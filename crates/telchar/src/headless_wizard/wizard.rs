//! The `telchar headless` wizard's state, keys and drawing (D101), apart
//! from the terminal and the system so it can be tested: what it asks the
//! system goes through [`Backend`], and saving is handed back to the
//! terminal loop as [`Action::Save`] with the settled [`Plan`]. Nothing is
//! written before that: every screen only changes the wizard's draft.
//!
//! Eight steps, one screen each (the provider step has a screen for each
//! of its questions): name, folder, repositories (D110: a list, its
//! default and how many requests run at once), provider (its URL, how it
//! signs in, the credential, the model and the effort), agent and mode,
//! what it may do without asking, identity and signing, and the review.
//! A ninth, after what it may do, signs it in for auto mode's classifier
//! when the classifier is on another provider that needs a sign-in
//! (D113, [`classifier_step`]). Another, before the review, offers to put
//! it on tailbus too, shown only when tailbus is here (D126,
//! [`Screen::Tailbus`]).
//! Esc goes back a screen; Enter checks the screen's answers and goes on.
//! Leaving with answers given (Ctrl-C anywhere, Esc on the first screen)
//! asks first, and the answers so far are kept as a draft in the agent's
//! folder, never with a key ([`super::draft`], #404).

use super::draft::{self, Draft};
use super::save::{ClassifierLogin, Cred, Plan, Removal, SignPlan};
use super::signing::SecretKey;
use crate::cli::Secret;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use std::path::{Path, PathBuf};
use telchar_core::agent_service::Places;
use telchar_core::agents::{
    self, Answers, Asks, ClaudeTools, Deny, Layout, Mode, Profile, Repository, Signing,
};
use telchar_core::providers::signin::Kind;

/// A provider as the wizard offers it.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderRow {
    pub id: String,
    pub name: String,
    /// Not tested with Telchar yet.
    pub untested: bool,
    /// The ways in an agent can use (ones that rest on files in the
    /// user's own home are left out).
    pub methods: Vec<MethodRow>,
    /// Where its keys are made, when well known.
    pub key_page: Option<String>,
    /// The variable its key is usually in.
    pub env_var: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MethodRow {
    pub label: String,
    pub kind: Kind,
}

/// A model as the wizard offers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRow {
    /// Its id at the provider.
    pub id: String,
    pub detail: String,
}

/// Whether the provider takes a model id typed on the model step (#451).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelCheck {
    /// The provider lists it.
    Listed,
    /// The provider answered a small request to it.
    Answered,
    /// The provider refused it: what it said. The step doesn't take it.
    Refused(String),
    /// The provider refused the key, not the model: what it said. The
    /// step doesn't take it, and points to re-entering the key.
    KeyRefused(String),
    /// It couldn't be checked: why. The step takes it, and the review
    /// says so.
    Unchecked(String),
}

/// A worktree of a repository under the agent's folder, as the wizard
/// lists it when the repository is taken off the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeRow {
    pub path: PathBuf,
    pub branch: Option<String>,
    /// No changes and no leftover files: `git worktree remove` takes it.
    pub clean: bool,
    /// Its commit isn't signed: work the user hasn't signed yet.
    pub unsigned: bool,
}

/// What the wizard asks of the system.
pub trait Backend {
    /// The agents there are.
    fn agents(&self) -> Vec<String>;
    /// The agents' folder.
    fn root(&self) -> PathBuf;
    /// The user's home folder (for `~/`).
    fn home(&self) -> PathBuf;
    /// `Ok` with the repository's real path, or why it can't be one.
    fn check_repository(&self, p: &Path) -> Result<PathBuf, String>;
    /// Folders `query` completes to.
    fn complete(&self, query: &str) -> Vec<String>;
    fn providers(&self) -> Vec<ProviderRow>;
    /// Bifrost's gateway URL to offer.
    fn bifrost_url(&self) -> String;
    /// The provider's models for these answers and sign-in, newest first.
    fn models(&self, a: &Answers, cred: &Cred) -> Result<Vec<ModelRow>, String>;
    /// The model's own effort levels.
    fn efforts(&self, a: &Answers, cred: &Cred) -> Vec<String>;
    /// A variable of the user's environment.
    fn env(&self, var: &str) -> Option<String>;
    /// A Claude Code token, checked; the token as it's saved.
    fn check_token(&self, t: &str) -> Result<String, String>;
    /// The agents the agent may run as.
    fn agent_choices(&self) -> Vec<String>;
    /// The user's MCP servers: name, and whether its definition reads a
    /// secret.
    fn mcp(&self) -> Vec<(String, bool)>;
    /// The user's skills.
    fn skills(&self) -> Vec<String>;
    /// A value of the user's global (else system) git config.
    fn git_default(&self, key: &str) -> Option<String>;
    /// The user's secret primary keys.
    fn primaries(&self) -> Result<Vec<SecretKey>, String>;
    /// Whether `p` is a file an armored secret key can be read from.
    fn key_file(&self, p: &Path) -> Result<(), String>;
    /// Where the service files go.
    fn places(&self) -> Places;
    /// The user's folders, for the command the service runs.
    fn user_dirs(&self) -> agents::UserDirs;
    /// The `PATH` saved with the agent.
    fn path(&self) -> String;
    /// Whether agent `name` has a saved sign-in for `provider`.
    fn has_login(&self, name: &str, provider: &str) -> bool;
    /// Whether every secret the user's MCP server `server` reads can be
    /// copied now (its variables set, its files readable).
    fn secrets_ok(&self, server: &str) -> Result<(), String>;
    /// Agent `agent`'s worktrees of repository `repo`.
    fn worktrees(&self, agent: &str, repo: &Path) -> Vec<WorktreeRow>;
    /// The `claude` Telchar would run, if Claude Code is installed (D114).
    fn claude(&self) -> Option<telchar_ai::claude_agent::Found>;
    /// Why that copy can't be used: its version below Telchar's minimum,
    /// with how it updates.
    fn claude_problem(&self, found: &telchar_ai::claude_agent::Found) -> Option<String>;
    /// The user's per-repo config files that match repository `repo`, by
    /// file name.
    fn repo_config(&self, repo: &Path) -> Result<Vec<String>, String>;
    /// What would classify for the agent with answers `a` in auto mode
    /// (D113), from the copy of the user's `autoMode` its config gets.
    fn classifier(&self, a: &Answers) -> ClassifierView;
    /// How an agent can sign in to `provider` for auto mode's classifier
    /// (D113): the ways in the provider step would offer for it.
    fn classifier_signin(&self, provider: &str) -> ClassifierSignIn;
    /// The key the user's config gives `provider` (`apiKey`), read as
    /// their own Telchar reads it, which the agent's copy of the entry
    /// leaves out (#274).
    fn config_key(&self, provider: &str) -> Option<agents::ConfigKey>;
    /// What the user's entry for `provider` has that the agent's copy
    /// leaves out, by name (#274).
    fn own_copy(&self, provider: &str) -> Option<agents::OwnCopy>;
    /// Whether the provider takes the model id `a.model`, typed on the
    /// model step because the list couldn't be had (#451): against the
    /// provider's list when it can be fetched, else by one small request.
    fn check_model(&self, a: &Answers, cred: &Cred) -> ModelCheck;
    /// Each of the gateway's API routes tried with one small request to
    /// the chosen model: the route, and whether it answered (#405). Empty:
    /// nothing to try (not a gateway, or no key).
    fn routes(&self, _a: &Answers, _cred: &Cred) -> Vec<(String, Result<String, String>)> {
        Vec::new()
    }
    /// tailbus on this machine (D126): `Some` when `tailbus` is installed
    /// and its daemon answers, with this machine's name on it and the
    /// names live sessions hold here. The "Also on tailbus" step is shown
    /// only then.
    fn tailbus(&self) -> Option<telchar_core::tailbus_peer::Here> {
        None
    }
    /// Whether agent `name`'s service runs now.
    fn running(&self, _name: &str) -> bool {
        false
    }
    /// Agent `name`'s wizard draft, if there's one (#404).
    fn draft(&self, name: &str) -> Option<Draft> {
        draft::read(&self.root(), name)
    }
    /// Keep `d` as its agent's draft.
    fn keep_draft(&self, d: &Draft) -> Result<(), String> {
        draft::write(&self.root(), d)
    }
    /// Remove agent `name`'s draft.
    fn drop_draft(&self, name: &str) {
        draft::remove(&self.root(), name)
    }
}

/// How an agent signs in to auto mode's classifier's provider (D113).
#[derive(Debug, Clone, PartialEq)]
pub enum ClassifierSignIn {
    /// It needs nothing to sign in to (a local server, say).
    NotNeeded,
    /// The ways in an agent can use on its own, as the provider step
    /// offers them.
    Offered(ProviderRow),
    /// Not offered here: only ways in that rest on files in the user's
    /// own home (an AWS profile, Google's or the Azure CLI's login), which
    /// the provider step doesn't offer either, or (`ways` empty) none the
    /// sign-in picker lists at all. The provider's name and those ways.
    NotOffered { name: String, ways: Vec<String> },
}

/// What the keys on the repositories screen go to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepoMode {
    /// The list: `a`, `d`, `*`, `p`, Enter.
    List,
    /// Typing a repository's path to add.
    Path,
    /// Naming the repository at this real path.
    Name(PathBuf),
    /// Typing how many requests run at once.
    Parallel,
    /// Removing this repository, which has these worktrees: keep them,
    /// remove the clean ones, or don't remove it.
    Remove {
        name: String,
        worktrees: Vec<WorktreeRow>,
    },
}

/// A screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Name,
    Folder,
    Repository,
    Provider,
    /// Claude with no Claude Code here: the API or a subscription (D114).
    ClaudeChoice,
    BaseUrl,
    Method,
    Credential,
    Model,
    /// A gateway's API route, when more than one answered or none did
    /// (#405).
    Route,
    Effort,
    Mode,
    Permissions,
    /// Auto mode's classifier's provider: how it signs in (D113).
    ClassifierMethod,
    /// Auto mode's classifier's provider: its sign-in (D113).
    ClassifierSignIn,
    Identity,
    /// Also on tailbus as `NAME@machine` (D126), shown only when tailbus
    /// is here.
    Tailbus,
    Review,
    Done,
}

impl Screen {
    /// Its step, of eight, without the classifier's sign-in
    /// ([`Wizard::step`] counts it).
    pub fn step(self) -> usize {
        match self {
            Screen::Name => 1,
            Screen::Folder => 2,
            Screen::Repository => 3,
            Screen::Provider
            | Screen::ClaudeChoice
            | Screen::BaseUrl
            | Screen::Method
            | Screen::Credential
            | Screen::Model
            | Screen::Route
            | Screen::Effort => 4,
            Screen::Mode => 5,
            Screen::Permissions => 6,
            Screen::ClassifierMethod | Screen::ClassifierSignIn | Screen::Identity => 7,
            Screen::Tailbus | Screen::Review | Screen::Done => 8,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Screen::Name => "Name",
            Screen::Folder => "Its folder",
            Screen::Repository => "Where it works",
            Screen::Provider => "Provider",
            Screen::ClaudeChoice => "Provider: how you use Claude",
            Screen::BaseUrl => "Provider: the gateway's URL",
            Screen::Method => "Provider: how it signs in",
            Screen::Credential => "Provider: its sign-in",
            Screen::Model => "Provider: model",
            Screen::Route => "Provider: the gateway's API route",
            Screen::Effort => "Provider: effort",
            Screen::Mode => "Agent and mode",
            Screen::Permissions => "What it may do without asking",
            Screen::ClassifierMethod => "Sign in for auto mode's classifier: how it signs in",
            Screen::ClassifierSignIn => "Sign in for auto mode's classifier",
            Screen::Identity => "Identity and signing",
            Screen::Tailbus => "Also on tailbus",
            Screen::Review => "Review",
            Screen::Done => "Done",
        }
    }
}

/// What the terminal loop does after a key.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    None,
    /// Leave the wizard, saving nothing.
    Cancel,
    /// Run `claude setup-token` on the terminal, then
    /// [`Wizard::token_made`].
    SetupToken,
    /// Install Claude Code on the terminal (the user picked their
    /// subscription with no Claude Code here), then create a token: see
    /// [`Wizard::claude_installed`].
    InstallClaude,
    /// Save this, then [`Wizard::finished`].
    Save(Box<Plan>),
    /// Leave the done screen.
    Close,
    /// Start its service, stopped after its test request failed (#405):
    /// then [`Wizard::service_started`].
    StartService,
}

/// Where the credential comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Keep,
    Paste,
    EnvVar,
    SetupToken,
    OAuth,
    /// No sign-in (auto mode's classifier's step only, when it has none
    /// saved).
    Skip,
    /// Remove the saved one (auto mode's classifier's step only).
    Remove,
    /// The key the user's config gives the provider, saved in the
    /// agent's own store (#274).
    Config,
    /// Not that key: the agent goes without one (a provider with no other
    /// way in, #274).
    NoKey,
}

impl Source {
    fn label(self) -> &'static str {
        match self {
            Source::Skip => "skip: the agent gets no sign-in for it (each check fails)",
            Source::Remove => "remove its saved sign-in (each check then fails)",
            Source::Keep => "keep its saved sign-in",
            Source::Paste => "paste it (not shown)",
            Source::EnvVar => "from an environment variable",
            Source::SetupToken => crate::claude_setup::TOKEN_SOURCE_LABEL,
            Source::OAuth => "sign in in the browser when saving",
            Source::Config => "the key your telchar.json gives it, saved in its own auth store",
            Source::NoKey => "no: don't save it (the agent has no key for it)",
        }
    }
}

/// How the agent's commits are signed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignChoice {
    Keep,
    YouSign,
    Subkey,
    Import,
}

/// A row of a form screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowId {
    /// Also on tailbus (D126).
    Tailbus,
    CredSource,
    CredValue,
    Agent,
    ReadOnly,
    ClaudeTools,
    Asks,
    Deny(usize),
    NewDeny,
    Steps,
    WebSearch,
    Sandbox,
    Mcp(usize),
    McpSecrets(usize),
    Skill(usize),
    GitName,
    GitEmail,
    Signoff,
    Sign,
    ProfName,
    ProfEmail,
    ProfKey,
    ProfGnupg,
    ProfProgram,
    Primary,
    ImportFile,
    DeleteFile,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowKind {
    Toggle(bool),
    Cycle(String),
    Text { value: String, masked: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowView {
    pub id: RowId,
    pub label: String,
    pub kind: RowKind,
    /// Said beside it, dimmed.
    pub hint: String,
}

/// "How do you want to use Claude?" in step 4 (D114).
pub const CLAUDE_ROWS: [(&str, &str); 2] =
    [crate::claude_setup::SUBSCRIPTION, crate::claude_setup::API];

/// The deny rules offered to every agent.
pub const OFFERED_DENY: &[(&str, &str)] = &[
    ("shell", "git push --force*"),
    ("shell", "git push -f*"),
    ("shell", "rm -rf *"),
    ("shell", "sudo *"),
];

/// The web search choices: `default` is Telchar's (no setting).
pub const WEBSEARCH: &[&str] = &[
    "default",
    "off",
    "provider",
    "auto",
    "duckduckgo",
    "wikipedia",
    "exa",
    "parallel",
];

/// A name `telchar headless` can't take for a new agent: `telchar headless
/// sign` is its subcommand.
pub const RESERVED: &[&str] = &["sign"];

/// The warning shown with "approve everything no rule denies".
pub const AUTO_WARNING: &str = "Warning: it then does whatever no deny rule forbids, without asking anyone, for any request a session sends it.";

/// Who may send an agent on tailbus work, where its asks go, the risk
/// (D126): said by the wizard's step and the dashboard's `t` (#426).
macro_rules! tailbus_risk {
    () => {
        "any peer on your tailnet can send it work, and that sender answers its asks, with nobody watching here. Deny rules are never asked, and it works only in its own repositories."
    };
}

/// Said beside the "Also on tailbus" choice (D126): who may send, where
/// asks go, the risk.
pub const TAILBUS_HINT: &str = concat!("Off by default. On: ", tailbus_risk!());

/// What the dashboard's `t` asks before putting an agent on tailbus
/// (#426): the same words as the wizard's step.
pub const TAILBUS_RISK: &str = tailbus_risk!();

/// The asks choices, as the Asks row cycles them.
pub const ASKS: [Asks; 3] = [Asks::Sender, Asks::Auto, Asks::AutoMode];

/// The Asks row's value for `asks`.
pub fn asks_label(asks: Asks) -> &'static str {
    match asks {
        Asks::Sender => "ask the session that sent the request",
        Asks::Auto => "approve everything no rule denies (no checks, --auto)",
        Asks::AutoMode => "auto mode: a model decides (--permission-mode auto)",
    }
}

/// Said beside auto mode's choice (D113).
pub const AUTO_MODE_HINT: &str = "A classifier model judges what the rules would ask: a blocked action isn't run and the agent carries on; after too many blocks, the sender is asked.";

/// Said beside auto mode's choice when there's no classifier: no
/// `autoMode.model` in the user's global config to copy, and the agent's
/// own model can't be one. Auto mode then isn't available, and what would
/// ask goes to the sender.
pub const AUTO_MODE_NO_CLASSIFIER: &str = "This agent has no classifier model: set autoMode.model in your global telchar.json and run telchar headless again to copy it, or give the agent a model from Anthropic, Claude Code (claude-agent) or Fireworks. Until then auto mode isn't available and what would ask goes to the sender.";

/// Said beside auto mode's choice when the user's `autoMode.disable` is
/// set: the copy turns it off for the agent too.
pub const AUTO_MODE_OFF: &str = "Your global autoMode.disable is set, and it's copied: auto mode isn't available and what would ask goes to the sender.";

/// Said beside auto mode's choice on Claude Code's own tools, and in its
/// review: Claude Code's own auto mode judges Claude Code's tools, and
/// Telchar's the agent's Telchar tools (#270, #285). What judges those is
/// said after it ([`claude_route_detail`] and the review's `Telchar
/// tools:` line), from the classifier the agent will work out.
pub const AUTO_MODE_CLAUDE: &str = "On Claude Code's own tools, Claude Code's own auto mode decides, with your Claude settings. The agent's Telchar tools beside them (the bus, MCP servers) are judged by Telchar's auto mode.";

/// What judges the agent's Telchar tools on Claude Code's own tools, for
/// the hint beside auto mode's choice: `telchar`, the classifier inside
/// [`agents::Classifier::ClaudeCode`], and whether the user has an
/// `autoMode` to copy.
pub fn claude_route_detail(telchar: &agents::Classifier, copied: bool) -> String {
    match telchar {
        agents::Classifier::Copied { spec, .. } => {
            format!("Their classifier is {spec}, your autoMode.model, with your rules.")
        }
        agents::Classifier::Own(spec) if copied => format!(
            "Their classifier is the agent's own model, {spec}, with your rules (you have no autoMode.model)."
        ),
        agents::Classifier::Own(spec) => format!(
            "You have no autoMode to copy: their classifier is the agent's own model, {spec}, with Telchar's default rules."
        ),
        agents::Classifier::Unavailable(why) => {
            format!("They have no classifier ({why}): what would ask goes to the sender.")
        }
        _ => String::new(),
    }
}

/// What would classify for an agent in auto mode, as the review says it.
#[derive(Debug, Clone, PartialEq)]
pub struct ClassifierView {
    pub classifier: agents::Classifier,
    /// The `{file:…}` in the user's `autoMode` rules that couldn't be
    /// read (copied empty).
    pub missing: Vec<String>,
    /// Whether the user has an `autoMode` block to copy.
    pub copied: bool,
}

/// What saving and the test request came to, for the last screen.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub saved: Result<Vec<String>, String>,
    /// The agent's answer to the test request, or why there's none.
    pub answer: Option<Result<String, String>>,
    /// Its log's tail, when something failed.
    pub log: String,
    /// The test request's own turn failed, so its service was stopped:
    /// whether that worked (#405). None: not stopped (it answered, or no
    /// answer came, which isn't its turn failing).
    pub stop: Option<Result<(), String>>,
}

impl Outcome {
    /// Its service is stopped now.
    pub fn stopped(&self) -> bool {
        matches!(self.stop, Some(Ok(())))
    }
}

pub struct Wizard {
    pub mode: Mode,
    pub a: Answers,
    /// tailbus on this machine (D126), once looked at (after the identity
    /// screen, when the backend has had time to find it): the "Also on
    /// tailbus" step is shown only when it's here.
    pub tailbus_here: Option<telchar_core::tailbus_peer::Here>,
    /// Whether [`Wizard::tailbus_here`] was looked at yet.
    tailbus_checked: bool,
    /// The agent was on tailbus already: a live session holding its name
    /// is the agent itself.
    had_tailbus: bool,
    pub screen: Screen,
    history: Vec<Screen>,
    /// What went wrong, or a hint, on this screen.
    pub note: String,
    /// The text being typed on a text screen, and what Tab offered.
    pub input: String,
    pub offered: Vec<String>,
    /// A pick screen's filter and cursor.
    pub filter: String,
    pub cursor: usize,
    /// A form screen's cursor.
    pub row: usize,
    providers: Vec<ProviderRow>,
    pub models: Vec<ModelRow>,
    pub efforts: Vec<String>,
    keys: Option<Result<Vec<SecretKey>, String>>,
    agent_choices: Vec<String>,
    mcp: Vec<(String, bool)>,
    skills: Vec<String>,
    // The draft beyond the answers.
    pub cred: Cred,
    pub source: Source,
    pub cred_text: String,
    pub method: usize,
    pub sign: SignChoice,
    /// The key the agent has now (changing one that has one).
    pub had_key: Option<String>,
    pub primary: Option<String>,
    pub import_file: String,
    pub delete_file: bool,
    pub deny: Vec<(Deny, bool)>,
    pub new_deny: String,
    pub steps: String,
    pub sandbox: String,
    pub outcome: Option<Outcome>,
    pub repo_mode: RepoMode,
    /// Opened from the dashboard's `r`: the repositories screen goes
    /// straight to the review.
    pub to_review: bool,
    /// Worktrees removed when saving, with their repositories: the clean
    /// ones of a repository taken off the list.
    pub prune: Vec<(PathBuf, PathBuf)>,
    /// The review's per-repo config files: repository, file name, and
    /// whether it's copied.
    pub repo_files: Vec<(String, String, bool)>,
    /// What would classify in auto mode (D113), worked out on entering
    /// the permissions and review screens.
    pub classifier: Option<ClassifierView>,
    /// Auto mode's classifier's provider and how it signs in, when the
    /// wizard asks a sign-in for it (D113): worked out with
    /// [`Wizard::classifier`] ([`classifier_step`]).
    pub classifier_signin: Option<(String, ClassifierSignIn)>,
    /// The classifier's sign-in drafted, and the provider it was given
    /// for.
    pub classifier_cred: Cred,
    /// The provider `classifier_cred` was chosen for on the step.
    classifier_for: Option<String>,
    classifier_method: usize,
    /// Whether the agent's store has a sign-in for the classifier's
    /// provider (worked out with [`Wizard::classifier_signin`]).
    classifier_has: bool,
    /// The sign-in screen was reached by picking a way in to replace it.
    classifier_way_picked: bool,
    /// The provider its classifier's sign-in was saved for (changing an
    /// agent).
    had_classifier: Option<String>,
    /// Changing an agent that was in auto mode already.
    had_auto_mode: bool,
    /// The key the user's config gives the agent's provider (#274),
    /// worked out on entering each screen.
    own_key: Option<agents::ConfigKey>,
    /// The sign-in drafted is that key, saved in its store (#274).
    pub cred_from_config: bool,
    /// The answers it started with: a draft is kept once they change.
    start: Answers,
    /// Asking "Leave without saving? (y/n)" (#404).
    pub leaving: bool,
    /// A draft of this agent's answers, offered for resuming (#404).
    pub offer: Option<Draft>,
    /// The draft offer was answered (or there was none to make).
    draft_answered: bool,
    /// The agent this wizard keeps its draft for.
    pub drafted: Option<String>,
    /// Why the model list failed, on the model screen: its choices are
    /// then re-entering the key, trying again, or typing the id (#404).
    pub list_failed: Option<String>,
    /// Typing the model's id after the list failed.
    pub typing_id: bool,
    /// The pre-filled value of the field being edited is selected (#451):
    /// the first character typed replaces it, Backspace or Delete removes
    /// it, and any other key (→, say) keeps it to edit at its end, as a
    /// selected value in Telchar's other text fields would.
    pub selected: bool,
    /// The model id chosen on the model step, and whether the provider
    /// takes it (#451): the review says when it couldn't be checked.
    pub model_check: Option<(String, ModelCheck)>,
    /// The key the list failed for on the key step: Enter with nothing
    /// pasted goes on with it.
    failed_cred: Option<Cred>,
    /// The list fetched when the key was checked, for the model screen.
    prefetched: Option<Vec<ModelRow>>,
    /// Pre-filled from an answers file (`--answers`): straight to the
    /// sign-in, then the review. Esc ends it.
    pub quick: bool,
    /// The answers file's answers, when it was given (#404).
    from_file: Option<Answers>,
    /// The gateway's API routes as tried, and whether each answered
    /// (#405).
    pub routes: Vec<(String, Result<String, String>)>,
}

/// A choice on the model screen after the list failed (#404).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListChoice {
    ReKey,
    Retry,
    TypeId,
}

impl ListChoice {
    pub fn label(self) -> &'static str {
        match self {
            ListChoice::ReKey => "re-enter the key",
            ListChoice::Retry => "try again",
            ListChoice::TypeId => "type the model's id",
        }
    }
}

/// A row of the classifier's way-in list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClassifierChoice {
    Keep,
    Way(usize),
    Remove,
    Skip,
}

/// The provider auto mode's classifier needs a sign-in of its own for, and
/// how it signs in (D113): only with asks `auto-mode`, with the classifier
/// on a provider other than the agent's, not local, that needs a sign-in.
/// On Claude Code's own tools too, where it judges the agent's Telchar
/// tools (#285).
pub fn classifier_step(
    a: &Answers,
    view: &ClassifierView,
    b: &dyn Backend,
) -> Option<(String, ClassifierSignIn)> {
    if a.asks != Asks::AutoMode {
        return None;
    }
    let agents::Classifier::Copied {
        provider,
        own_provider: false,
        local: false,
        ..
    } = view.classifier.telchar_tools()
    else {
        return None;
    };
    match b.classifier_signin(provider) {
        ClassifierSignIn::NotNeeded => None,
        how => Some((provider.clone(), how)),
    }
}

/// What the agent's saved `PATH` needs for its service to find Claude
/// Code (D114), worked out from the final answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaudePath {
    /// Nothing to change.
    Fine,
    /// Add this folder.
    Add(PathBuf),
    /// It can't be put right on `PATH`: why, for the review.
    Note(String),
}

fn key_is(k: &KeyEvent, code: KeyCode) -> bool {
    k.code == code
}

/// `p` with `~/` for the home folder.
pub fn shown(p: &Path, home: &Path) -> String {
    telchar_core::hosting::shown(&p.display().to_string(), home)
}

/// `t` with a leading `~/` made the home folder.
pub fn expand(t: &str, home: &Path) -> PathBuf {
    match t.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None if t == "~" => home.to_path_buf(),
        None => PathBuf::from(t),
    }
}

fn edit_text(s: &mut String, k: &KeyEvent) -> bool {
    match k.code {
        KeyCode::Backspace => {
            s.pop();
            true
        }
        KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => {
            s.clear();
            true
        }
        KeyCode::Char(c) if !c.is_control() && !k.modifiers.contains(KeyModifiers::CONTROL) => {
            s.push(c);
            true
        }
        _ => false,
    }
}

/// Edit `s` with key `k` as [`edit_text`] does, except while its
/// pre-filled value is `selected` (#451): then a character typed takes its
/// place, Backspace or Delete removes it, and any other key keeps it to
/// edit. Either way it's no longer selected.
fn edit_field(s: &mut String, selected: &mut bool, k: &KeyEvent) -> bool {
    if std::mem::take(selected) && !s.is_empty() {
        match k.code {
            KeyCode::Char(c) if !c.is_control() && !k.modifiers.contains(KeyModifiers::CONTROL) => {
                s.clear();
                s.push(c);
                return true;
            }
            KeyCode::Backspace | KeyCode::Delete => {
                s.clear();
                return true;
            }
            _ => {}
        }
    }
    edit_text(s, k)
}

fn opt(s: &str) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_string())
}

impl Wizard {
    /// Whether auto mode is available for these answers (D113), as the
    /// agent's Telchar will decide it from its copy of the user's
    /// `autoMode`: [`Wizard::refresh_classifier`] works it out. Not known
    /// yet counts as available.
    #[cfg(test)]
    pub fn auto_mode_possible(&self) -> bool {
        !matches!(
            self.classifier.as_ref().map(|v| &v.classifier),
            Some(agents::Classifier::Unavailable(_) | agents::Classifier::Refused(_))
        )
    }

    /// Work out [`Wizard::classifier`] again for the current answers.
    pub fn refresh_classifier(&mut self, b: &dyn Backend) {
        let view = b.classifier(&self.a);
        self.classifier_signin = classifier_step(&self.a, &view, b);
        self.classifier_has = self
            .classifier_signin
            .as_ref()
            .is_some_and(|(p, _)| b.has_login(&self.a.name, p));
        self.classifier = Some(view);
    }

    /// This screen's step, and how many there are: eight, one more when
    /// the classifier's sign-in is asked (step 7), and one more when
    /// tailbus is here to offer (D126, before the review).
    pub fn step(&self) -> (usize, usize) {
        let extra = usize::from(self.classifier_signin.is_some());
        let tb = usize::from(self.tailbus_here.is_some());
        let n = match self.screen {
            Screen::Identity => 7 + extra,
            Screen::Tailbus => 8 + extra,
            Screen::Review | Screen::Done => 8 + extra + tb,
            s => s.step(),
        };
        (n, 8 + extra + tb)
    }

    /// Why the agent can't be on tailbus under its name (D126): a live
    /// tailbus session on this machine holds it. The agent itself holds
    /// it while it runs, when it was on tailbus already.
    pub fn tailbus_problem(&self, b: &dyn Backend) -> Option<String> {
        // Its own name, held by itself while it runs on tailbus already.
        if !self.a.tailbus || (self.had_tailbus && b.running(&self.a.name)) {
            return None;
        }
        let here = self.here(b)?;
        here.taken(&self.a.name).then(|| {
            format!(
                "{} is taken: a live tailbus session on this machine holds that name. Stop it, or leave this agent off tailbus.",
                here.address(&self.a.name)
            )
        })
    }

    /// tailbus here: what was found, or (not looked at yet) found now.
    fn here(&self, b: &dyn Backend) -> Option<telchar_core::tailbus_peer::Here> {
        if self.tailbus_checked {
            self.tailbus_here.clone()
        } else {
            b.tailbus()
        }
    }

    /// Look for tailbus here, once.
    fn check_tailbus(&mut self, b: &dyn Backend) {
        if !self.tailbus_checked {
            self.tailbus_here = b.tailbus();
            self.tailbus_checked = true;
        }
    }

    /// After the identity screen: tailbus when it's here, else the review.
    fn after_identity(&mut self, b: &dyn Backend) {
        self.check_tailbus(b);
        if self.tailbus_here.is_some() {
            self.go(b, Screen::Tailbus);
        } else {
            self.go(b, Screen::Review);
        }
    }

    /// Whether this screen asks the classifier's sign-in, not the agent's.
    fn for_classifier(&self) -> bool {
        matches!(
            self.screen,
            Screen::ClassifierMethod | Screen::ClassifierSignIn
        )
    }

    /// The provider whose sign-in this screen asks, as offered.
    fn signin_row(&self) -> Option<&ProviderRow> {
        if !self.for_classifier() {
            return self.provider();
        }
        match &self.classifier_signin {
            Some((_, ClassifierSignIn::Offered(row))) => Some(row),
            _ => None,
        }
    }

    /// The classifier's sign-in as saving takes it (D113), for answers
    /// `a`: none when the classifier needs none of its own. What was
    /// drafted for another provider doesn't count; never asked, a sign-in
    /// the agent has for it is kept.
    pub fn classifier_plan(&self, b: &dyn Backend, a: &Answers) -> Option<ClassifierLogin> {
        let (provider, _) = classifier_step(a, &b.classifier(a), b)?;
        let has = b.has_login(&a.name, &provider);
        let cred = if self.classifier_asked(&provider) {
            self.classifier_cred.clone()
        } else if has {
            Cred::Keep
        } else {
            Cred::None
        };
        let cred = match cred {
            Cred::Keep if !has => Cred::None,
            c => c,
        };
        Some(ClassifierLogin { provider, cred })
    }

    /// Whether the step asked the classifier's sign-in for `provider`.
    fn classifier_asked(&self, provider: &str) -> bool {
        self.classifier_for.as_deref() == Some(provider)
    }

    /// The answers `a` with their `classifier_login` as saving records it,
    /// and the classifier's sign-in.
    fn with_classifier(
        &self,
        b: &dyn Backend,
        mut a: Answers,
    ) -> (Answers, Option<ClassifierLogin>) {
        let classifier = self.classifier_plan(b, &a);
        a.classifier_login = classifier
            .as_ref()
            .filter(|c| c.cred != Cred::None)
            .map(|c| c.provider.clone());
        (a, classifier)
    }

    /// The sign-ins saving removes from the agent's store, and why: what
    /// the store has, not only what was recorded ([`super::save::removals`]).
    fn classifier_dropped(&self, b: &dyn Backend) -> Vec<(String, Removal)> {
        let (a, classifier) = self.with_classifier(b, self.a.clone());
        super::save::removals(
            &a,
            classifier.as_ref(),
            self.had_classifier.as_deref(),
            &|p| b.has_login(&a.name, p),
        )
    }

    /// The classifier step's choice to start on: what was chosen, else
    /// keeping a saved sign-in, else skipping for an agent that was in
    /// auto mode already without one, else the first way in.
    fn classifier_start(&self) -> ClassifierChoice {
        let p = self.classifier_signin.as_ref().map(|(p, _)| p.as_str());
        if p.is_some_and(|p| self.classifier_asked(p)) {
            match &self.classifier_cred {
                Cred::Keep if self.classifier_has => return ClassifierChoice::Keep,
                Cred::None if self.classifier_has => return ClassifierChoice::Remove,
                Cred::None => return ClassifierChoice::Skip,
                Cred::Keep => {}
                _ => return ClassifierChoice::Way(self.classifier_method),
            }
        }
        if self.classifier_has {
            ClassifierChoice::Keep
        } else if self.mode == Mode::Update && self.had_auto_mode {
            ClassifierChoice::Skip
        } else {
            ClassifierChoice::Way(0)
        }
    }

    /// The classifier's way-in list: keep, the ways in, remove (with one
    /// saved); the ways in, skip (without).
    pub fn classifier_choices(&self) -> Vec<ClassifierChoice> {
        let n = self.signin_row().map_or(0, |p| p.methods.len());
        let mut v = Vec::new();
        if self.classifier_has {
            v.push(ClassifierChoice::Keep);
        }
        v.extend((0..n).map(ClassifierChoice::Way));
        v.push(if self.classifier_has {
            ClassifierChoice::Remove
        } else {
            ClassifierChoice::Skip
        });
        v
    }

    /// What a credential source's row says.
    fn source_label(&self, s: Source) -> String {
        match (s, &self.classifier_signin) {
            (Source::Remove, Some((p, _))) => {
                format!("remove its saved sign-in for {p} (each check then fails)")
            }
            (Source::Config, _) => match &self.own_key {
                Some(agents::ConfigKey {
                    from: agents::KeyRef::Env(v),
                    ..
                }) => format!(
                    "your shell's current ${v}, saved in its own auth store (a copy: changing ${v} later doesn't change it)"
                ),
                Some(k) => format!(
                    "the key your telchar.json gives it ({}), saved in its own auth store",
                    Self::own_key_where(k)
                ),
                None => s.label().to_string(),
            },
            (Source::NoKey, _) if self.own_key_from_env() => {
                let v = match self.own_key.as_ref().map(|k| &k.from) {
                    Some(agents::KeyRef::Env(v)) => v.clone(),
                    _ => String::new(),
                };
                format!("no: it reads ${v} from its service's environment, as your config does")
            }
            _ => s.label().to_string(),
        }
    }

    /// After the permissions: the classifier's sign-in when it needs one
    /// (D113), else the identity.
    fn after_permissions(&mut self, b: &dyn Backend) {
        self.refresh_classifier(b);
        let Some((p, how)) = self.classifier_signin.clone() else {
            self.go(b, Screen::Identity);
            return;
        };
        if !self.classifier_asked(&p) {
            // Another provider: its sign-in is asked again.
            self.classifier_method = 0;
        }
        self.classifier_way_picked = false;
        match how {
            ClassifierSignIn::Offered(row) if row.methods.len() > 1 || self.classifier_has => {
                self.go(b, Screen::ClassifierMethod)
            }
            _ => {
                self.classifier_method = 0;
                self.go(b, Screen::ClassifierSignIn)
            }
        }
    }

    /// What the classifier's sign-in screens say first.
    fn classifier_intro(&self) -> Vec<String> {
        let Some((p, how)) = &self.classifier_signin else {
            return Vec::new();
        };
        let classifier = self.classifier.as_ref().map(|v| &v.classifier);
        let spec = match classifier.map(agents::Classifier::telchar_tools) {
            Some(agents::Classifier::Copied { spec, .. }) => spec.clone(),
            _ => p.clone(),
        };
        // On Claude Code's own tools it judges only the Telchar tools.
        let judges = if matches!(classifier, Some(agents::Classifier::ClaudeCode(_))) {
            " for the agent's Telchar tools (Claude Code's own auto mode judges Claude Code's)"
        } else {
            ""
        };
        let name = match how {
            ClassifierSignIn::Offered(r) => r.name.clone(),
            ClassifierSignIn::NotOffered { name, .. } => name.clone(),
            ClassifierSignIn::NotNeeded => p.clone(),
        };
        let mut out = vec![format!(
            "Auto mode's classifier{judges}, {spec} (your autoMode.model), is on {name}, not the agent's own provider: the agent needs a sign-in of its own for it, saved in its auth store beside its main one. Skipped, each check fails and the action is blocked."
        )];
        if let ClassifierSignIn::NotOffered { ways, .. } = how.clone() {
            if ways.is_empty() {
                out.push(format!(
                    "{name} isn't among the providers Telchar can sign an agent in to here, so the wizard can't give it a sign-in. Skip this, or set autoMode.model to a model on a provider that signs in with a key or in the browser and run telchar headless again."
                ));
                return out;
            }
            out.push(format!(
                "{name} signs in only with {}, which rests on files in your own home, so an agent can't use it on its own and the wizard can't sign it in, as for the agent's own provider. Skip this, or set autoMode.model to a model on a provider that signs in with a key or in the browser and run telchar headless again.",
                ways.join(" or ")
            ));
        }
        out
    }

    /// The hint beside auto mode's choice.
    fn auto_mode_hint(&self) -> String {
        match self.classifier.as_ref().map(|v| &v.classifier) {
            Some(agents::Classifier::ClaudeCode(telchar)) => {
                let copied = self.classifier.as_ref().is_some_and(|v| v.copied);
                let detail = claude_route_detail(telchar, copied);
                if detail.is_empty() {
                    AUTO_MODE_CLAUDE.into()
                } else {
                    format!("{AUTO_MODE_CLAUDE} {detail}")
                }
            }
            Some(agents::Classifier::Refused(why)) => format!("{why}."),
            Some(agents::Classifier::Unavailable(why))
                if why == telchar_core::auto_mode::DISABLED =>
            {
                AUTO_MODE_OFF.into()
            }
            Some(agents::Classifier::Unavailable(why))
                if why == telchar_core::auto_mode::NO_CLASSIFIER =>
            {
                AUTO_MODE_NO_CLASSIFIER.into()
            }
            Some(agents::Classifier::Unavailable(why)) => {
                format!("Auto mode isn't available: {why}. What would ask goes to the sender.")
            }
            _ => AUTO_MODE_HINT.into(),
        }
    }

    /// The review's lines on auto mode's classifier.
    fn classifier_lines(&self, b: &dyn Backend) -> Vec<String> {
        let Some(view) = self
            .classifier
            .as_ref()
            .filter(|_| self.a.asks == Asks::AutoMode)
        else {
            return Vec::new();
        };
        let mut out = Vec::new();
        match &view.classifier {
            agents::Classifier::ClaudeCode(telchar) => {
                // Claude Code's own auto mode judges Claude Code's tools;
                // the copy judges the agent's Telchar tools (#285).
                out.push(format!("Classifier    {AUTO_MODE_CLAUDE}"));
                if let agents::Classifier::Unavailable(why) = &**telchar {
                    out.push(format!(
                        "  Telchar tools: no classifier ({why}): what would ask goes to the sender"
                    ));
                } else {
                    out.extend(self.telchar_lines(b, view, telchar, "  Telchar tools: "));
                }
            }
            c => out.extend(self.telchar_lines(b, view, c, "Classifier    ")),
        }
        if !view.missing.is_empty() {
            out.push(format!(
                "Rules files   not found, copied empty: {}",
                view.missing.join(", ")
            ));
        }
        out
    }

    /// The review's lines on what judges the agent's Telchar tools,
    /// `classifier`, the first one starting `label`.
    fn telchar_lines(
        &self,
        b: &dyn Backend,
        view: &ClassifierView,
        classifier: &agents::Classifier,
        label: &str,
    ) -> Vec<String> {
        let mut out = Vec::new();
        let rules = if view.copied {
            "; your autoMode settings are copied into its config"
        } else {
            ""
        };
        match classifier {
            agents::Classifier::Copied {
                spec,
                provider,
                own_provider,
                entry_copied,
                local,
            } => {
                let entry = if *entry_copied {
                    format!("; its provider {provider}'s entry is copied without its key")
                } else {
                    String::new()
                };
                // Signed in, or none needed: no warning. Only a skipped or
                // missing sign-in leaves the checks failing.
                let signed_in = self
                    .classifier_plan(b, &self.a)
                    .is_none_or(|c| c.cred != Cred::None);
                let key = if *own_provider || *local || signed_in {
                    String::new()
                } else {
                    format!(". The agent has no sign-in for {provider}: unless {provider} needs no key, each check fails and the action is blocked")
                };
                out.push(format!(
                    "{label}{spec}, your autoMode.model{rules}{entry}{key}"
                ));
                if let Some(c) = self.classifier_plan(b, &self.a) {
                    let removed = self
                        .classifier_dropped(b)
                        .into_iter()
                        .any(|(p, _)| p == c.provider);
                    let how = match &c.cred {
                        Cred::None if removed => "none: its saved one is removed when saving".to_string(),
                        Cred::None if self.classifier_asked(&c.provider) => {
                            "none, skipped".to_string()
                        }
                        Cred::None => "none: not asked. To add one, change the agent (Enter on it in telchar headless) and sign it in at step 7, Sign in for auto mode's classifier".to_string(),
                        cred => cred.describe(),
                    };
                    out.push(format!("  its sign-in for {}: {how}", c.provider));
                }
            }
            agents::Classifier::Own(spec) => {
                out.push(format!("{label}its own model, {spec}{rules}"));
            }
            agents::Classifier::ClaudeCode(_)
            | agents::Classifier::Unavailable(_)
            | agents::Classifier::Refused(_)
            | agents::Classifier::Unknown => {}
        }
        out
    }

    /// A wizard for a new agent (`name` pre-filled when given), or for
    /// changing `existing`.
    pub fn new(b: &dyn Backend, name: Option<&str>, existing: Option<Answers>) -> Wizard {
        let mode = if existing.is_some() {
            Mode::Update
        } else {
            Mode::New
        };
        let a = existing.unwrap_or_else(|| Answers::new(name.unwrap_or("")));
        let had = a.clone();
        let mut w = Wizard::build(b, mode, a, &had, None);
        // A draft of this agent's answers: offered first (#404).
        if let Some(n) = name {
            w.offer_draft(b, n);
        }
        w
    }

    /// Agent `given.name`, its answers pre-filled from an answers file
    /// (`--answers FILE`, the agent's `existing` answers when it's saved
    /// already): straight to its sign-in, when it needs one, then the
    /// review. Nothing is saved before the review.
    pub fn from_file(b: &dyn Backend, mut given: Answers, existing: Option<Answers>) -> Wizard {
        let mode = if existing.is_some() {
            Mode::Update
        } else {
            Mode::New
        };
        let had = existing
            .clone()
            .unwrap_or_else(|| Answers::new(&given.name));
        if mode == Mode::New {
            // What another agent's file records of its own saved state
            // isn't this one's.
            given.classifier_login = None;
            if matches!(given.signing, Signing::Agent { .. }) {
                given.signing = Signing::default();
            }
        }
        let file = given.clone();
        let mut w = Wizard::build(b, mode, given, &had, Some(Screen::Review.step()));
        w.from_file = Some(file);
        w.start = had;
        w.draft_answered = true;
        w.quick = true;
        let Some(p) = w.provider().cloned() else {
            w.quick = false;
            w.note =
                "The answers file names no provider offered here: choose one at step 4.".into();
            return w;
        };
        let had_draft = b.draft(&w.a.name).is_some();
        if p.id == telchar_core::providers::bifrost::ID && w.a.base_url.is_none() {
            // The gateway's URL first: the key is checked against it.
            w.go(b, Screen::BaseUrl);
        } else {
            w.after_url(b, Some(p));
        }
        // A draft kept before is replaced by these answers: said (#404).
        let name = w.a.name.clone();
        if had_draft {
            let said = format!(
                "There was a draft of {name}'s answers: the answers file's replace it as you go on."
            );
            w.note = if w.note.is_empty() {
                said
            } else {
                format!("{} {said}", w.note)
            };
        }
        w
    }

    /// The wizard for answers `a` (`had`: the agent's saved answers, or
    /// `a`), resumed from a draft that had reached step `resumed`.
    fn build(
        b: &dyn Backend,
        mode: Mode,
        mut a: Answers,
        had: &Answers,
        resumed: Option<usize>,
    ) -> Wizard {
        let had_classifier = had.classifier_login.clone();
        let had_key = match &had.signing {
            Signing::Agent { subkey } => Some(subkey.clone()),
            _ => None,
        };
        let had_auto_mode = mode == Mode::Update && had.asks == Asks::AutoMode;
        // A resumed draft has its own identity answers, and its deny rules
        // once it got past them.
        let permissions_done = resumed.is_some_and(|s| s > Screen::Permissions.step());
        if mode == Mode::New && resumed.is_none() {
            a.git.name = b.git_default("user.name");
            a.git.email = b.git_default("user.email");
            a.signing = Signing::User {
                profile: Profile {
                    name: b.git_default("user.name"),
                    email: b.git_default("user.email"),
                    key: b.git_default("user.signingkey"),
                    gnupghome: b.env("GNUPGHOME"),
                    program: b.git_default("gpg.program"),
                },
            };
        }
        let mut deny: Vec<(Deny, bool)> = a.deny.iter().map(|d| (d.clone(), true)).collect();
        for (action, resource) in OFFERED_DENY {
            if !deny
                .iter()
                .any(|(d, _)| d.action == *action && d.resource == *resource)
            {
                // Offered on for a new agent; off when changing one that
                // went without.
                deny.push((
                    Deny {
                        action: action.to_string(),
                        resource: resource.to_string(),
                    },
                    mode == Mode::New && !permissions_done,
                ));
            }
        }
        let mut skills = b.skills();
        for s in &a.skills {
            if !skills.contains(s) {
                skills.push(s.clone());
            }
        }
        let mut mcp = b.mcp();
        for m in &a.mcp {
            if !mcp.iter().any(|(n, _)| n == m) {
                mcp.push((m.clone(), false));
            }
        }
        let mut agent_choices = b.agent_choices();
        if let Some(ag) = &a.agent {
            if !agent_choices.contains(ag) {
                agent_choices.push(ag.clone());
            }
        }
        let steps = a.steps.map(|n| n.to_string()).unwrap_or_default();
        let sandbox = a.sandbox_write.join(", ");
        let mut w = Wizard {
            mode,
            tailbus_here: None,
            tailbus_checked: false,
            had_tailbus: mode == Mode::Update && had.tailbus,
            screen: Screen::Name,
            history: Vec::new(),
            note: String::new(),
            input: String::new(),
            offered: Vec::new(),
            filter: String::new(),
            cursor: 0,
            row: 0,
            providers: b.providers(),
            models: Vec::new(),
            efforts: Vec::new(),
            keys: None,
            agent_choices,
            mcp,
            skills,
            cred: if mode == Mode::Update {
                Cred::Keep
            } else {
                Cred::None
            },
            source: Source::Paste,
            cred_text: String::new(),
            method: 0,
            sign: if had_key.is_some() {
                SignChoice::Keep
            } else {
                SignChoice::YouSign
            },
            had_key,
            primary: None,
            import_file: String::new(),
            delete_file: false,
            deny,
            new_deny: String::new(),
            steps,
            sandbox,
            outcome: None,
            repo_mode: RepoMode::List,
            to_review: false,
            prune: Vec::new(),
            repo_files: Vec::new(),
            classifier: None,
            classifier_signin: None,
            classifier_cred: Cred::None,
            classifier_for: None,
            classifier_method: 0,
            classifier_has: false,
            classifier_way_picked: false,
            had_classifier,
            had_auto_mode,
            own_key: None,
            cred_from_config: false,
            start: a.clone(),
            leaving: false,
            offer: None,
            draft_answered: false,
            drafted: None,
            list_failed: None,
            typing_id: false,
            selected: false,
            model_check: None,
            failed_cred: None,
            prefetched: None,
            quick: false,
            from_file: None,
            routes: Vec::new(),
            a,
        };
        if w.a.path.is_none() {
            w.a.path = Some(b.path());
        }
        w.start = w.a.clone();
        w.enter(b, Screen::Name);
        w
    }

    /// Offer agent `name`'s draft, when there's one of this kind (#404).
    fn offer_draft(&mut self, b: &dyn Backend, name: &str) {
        if self.draft_answered {
            return;
        }
        let update = self.mode == Mode::Update;
        match b.draft(name).filter(|d| d.update == update) {
            Some(d) => {
                self.note = offer_text(&d);
                self.offer = Some(d);
            }
            None => self.draft_answered = true,
        }
    }

    /// A key while the draft is offered: `y` resumes it, `n` or Esc
    /// starts afresh, Ctrl-C leaves; anything else waits for an answer.
    fn offer_key(&mut self, k: KeyEvent, b: &dyn Backend) -> Action {
        // Ctrl-C or Esc: leave, the draft kept as it is (nothing is
        // answered yet, and nothing is written while it's offered).
        let ctrl_c = k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c');
        if ctrl_c || k.code == KeyCode::Esc {
            return Action::Cancel;
        }
        match k.code {
            KeyCode::Char('y') | KeyCode::Char('Y') => self.resume(b),
            // n: start afresh, and the draft goes (the dashboard can't
            // remove a new agent's draft).
            KeyCode::Char('n') | KeyCode::Char('N') => {
                if let Some(d) = self.offer.take() {
                    b.drop_draft(&d.answers.name);
                }
                self.draft_answered = true;
                self.note = "Starting afresh: the draft is deleted.".into();
            }
            _ => {}
        }
        Action::None
    }

    /// Take up the offered draft: its answers on each screen, from the
    /// first; the sign-in is asked again.
    fn resume(&mut self, b: &dyn Backend) {
        let Some(d) = self.offer.take() else {
            return;
        };
        let had = if self.mode == Mode::Update {
            self.start.clone()
        } else {
            Answers::new(&d.answers.name)
        };
        let mut w = Wizard::build(b, self.mode, d.answers.clone(), &had, Some(d.step));
        w.start = self.start.clone();
        w.draft_answered = true;
        w.drafted = Some(d.answers.name.clone());
        w.model_check = d
            .unchecked
            .clone()
            .map(|(m, why)| (m, ModelCheck::Unchecked(why)));
        if self.to_review {
            w.open_repositories(b);
        }
        w.note = format!(
            "Resumed the draft (it had reached step {}: {}). Its answers are on each screen: Enter goes on. The sign-in is asked again.",
            d.step, d.screen
        );
        *self = w;
    }

    /// Whether leaving now would lose answers.
    fn has_answers(&self) -> bool {
        self.a != self.start
            || !self.history.is_empty()
            || (self.mode == Mode::New && self.input.trim() != self.start.name)
    }

    /// Leave, or, with answers given, ask first (#404): staying is the
    /// default.
    fn ask_leave(&mut self, b: &dyn Backend) -> Action {
        if !self.has_answers() {
            return Action::Cancel;
        }
        self.keep_draft(b);
        self.leaving = true;
        self.note = match &self.drafted {
            Some(n) => format!(
                "Leave without saving? (y/n)  Your answers so far stay as a draft (never the key): telchar headless {n} offers it."
            ),
            None => "Leave without saving? (y/n)  Your answers so far are lost.".into(),
        };
        Action::None
    }

    /// Keep the answers so far as the agent's draft, once they differ
    /// from what it started with (#404). Never the key: a draft is the
    /// answers alone ([`super::draft`]).
    fn keep_draft(&mut self, b: &dyn Backend) {
        if self.offer.is_some() || self.screen == Screen::Done {
            return;
        }
        let name = self.a.name.clone();
        if !agents::valid_name(&name) || RESERVED.contains(&name.as_str()) {
            return;
        }
        if self.mode == Mode::New && b.agents().contains(&name) {
            return;
        }
        if self.a == self.start && self.drafted.is_none() {
            return;
        }
        if let Some(old) = self.drafted.clone().filter(|o| *o != name) {
            b.drop_draft(&old);
            self.drafted = None;
        }
        let (step, _) = self.step();
        let mut d = Draft::new(
            self.mode == Mode::Update,
            step,
            self.screen.title(),
            &self.a,
        );
        // A model id that couldn't be checked stays said (#451).
        d.unchecked = match &self.model_check {
            Some((m, ModelCheck::Unchecked(why))) => Some((m.clone(), why.clone())),
            _ => None,
        };
        if b.keep_draft(&d).is_ok() {
            self.drafted = Some(name);
        }
    }

    /// Open on the repositories screen, then straight to the review (the
    /// dashboard's `r`); Esc there leaves.
    pub fn open_repositories(&mut self, b: &dyn Backend) {
        self.to_review = true;
        self.history.clear();
        self.enter(b, Screen::Repository);
    }

    fn provider(&self) -> Option<&ProviderRow> {
        let id = self.a.provider.as_deref()?;
        self.providers.iter().find(|p| p.id == id)
    }

    fn method_kind(&self) -> Option<Kind> {
        let i = if self.for_classifier() {
            self.classifier_method
        } else {
            self.method
        };
        self.signin_row()
            .and_then(|p| p.methods.get(i))
            .map(|m| m.kind)
    }

    /// The credential sources the current way in offers.
    pub fn sources(&self, b: &dyn Backend) -> Vec<Source> {
        let mut v = Vec::new();
        if self.for_classifier() {
            if self.classifier_has {
                v.push(Source::Keep);
            }
        } else {
            if self.mode == Mode::Update {
                if let Some(p) = &self.a.provider {
                    if b.has_login(&self.a.name, p) {
                        v.push(Source::Keep);
                    }
                }
            }
            // The config's key, first (the default) when it moved out of
            // its config; one read from a variable stays in its config as
            // that variable, so saving your shell's value is a choice
            // after the others.
            if self.config_key_offered() && !self.own_key_from_env() {
                v.push(Source::Config);
            }
        }
        match self.method_kind() {
            Some(Kind::Key) => v.extend([Source::Paste, Source::EnvVar]),
            Some(Kind::ClaudeToken { create }) => {
                if create {
                    v.push(Source::SetupToken);
                }
                v.push(Source::Paste);
            }
            Some(Kind::Browser { .. } | Kind::Device) => v.push(Source::OAuth),
            _ => {}
        }
        if self.for_classifier() {
            v.push(if self.classifier_has {
                Source::Remove
            } else {
                Source::Skip
            });
        } else if self.config_key_offered() && self.own_key_from_env() {
            if self.method_kind().is_none() {
                v.push(Source::NoKey);
            }
            v.push(Source::Config);
        } else if self.method_kind().is_none() && v.contains(&Source::Config) {
            v.push(Source::NoKey);
        }
        v
    }

    /// Whether the user's config reads the provider's key from a variable
    /// (`{env:VAR}`), which the agent's config names in its `env` instead.
    fn own_key_from_env(&self) -> bool {
        matches!(
            self.own_key.as_ref().map(|k| &k.from),
            Some(agents::KeyRef::Env(_))
        )
    }

    /// Whether the agent's sign-in step offers the key the user's config
    /// gives its provider (#274): one that reads a value here, on any
    /// provider but Claude Code's.
    fn config_key_offered(&self) -> bool {
        self.a.provider.as_deref() != Some(telchar_core::providers::claude_agent::ID)
            && self.own_key.as_ref().is_some_and(|k| k.value.is_some())
    }

    /// Where the user's config gives the key, for the screens.
    fn own_key_where(k: &agents::ConfigKey) -> String {
        match &k.from {
            agents::KeyRef::Literal => format!("written in settings.{}", k.setting),
            agents::KeyRef::Env(v) => format!("in ${v} (settings.{} reads it)", k.setting),
            agents::KeyRef::File(f) => format!("in {f} (settings.{} reads it)", k.setting),
            agents::KeyRef::Mixed => format!("in settings.{}", k.setting),
        }
    }

    /// The agent's own sign-in as saving takes it, and whether it's the
    /// key the user's config gives (#274): what was drafted, except that
    /// keeping a sign-in the store doesn't have, with that key written in
    /// or read from a file here (changing an agent saved when keys were
    /// copied, straight to the review, or a provider with no other way
    /// in), saves that key, as the sign-in step's default does. A key read
    /// from a variable never is: its config reads that variable still.
    pub fn main_cred(&self, b: &dyn Backend) -> (Cred, bool) {
        if self.cred == Cred::Keep {
            if let Some(p) = self.a.provider.as_deref().filter(|p| {
                *p != telchar_core::providers::claude_agent::ID && !b.has_login(&self.a.name, p)
            }) {
                if let Some(v) = b
                    .config_key(p)
                    .filter(|k| !matches!(k.from, agents::KeyRef::Env(_)))
                    .and_then(|k| k.value)
                {
                    return (Cred::Key(Secret(v)), true);
                }
            }
        }
        (self.cred.clone(), self.cred_from_config)
    }

    /// Go to `s`, remembering this screen for Esc.
    fn go(&mut self, b: &dyn Backend, s: Screen) {
        // From an answers file: past the sign-in, straight on (#404).
        if self.quick {
            match s {
                Screen::Model if self.a.model.is_some() => {
                    // The file's model id is checked as a typed one is
                    // (#451): refused, the model step says why; not
                    // checked, the review says so.
                    let check = b.check_model(&self.a, &self.main_cred(b).0);
                    let model = self.a.model.clone().unwrap_or_default();
                    if let Some(said) = refusal(&check, &model, true) {
                        self.quick = false;
                        self.history.push(self.screen);
                        self.enter(b, Screen::Model);
                        self.keep_draft(b);
                        self.note = said;
                        return;
                    }
                    self.model_check = Some((model, check));
                    return self.after_permissions(b);
                }
                Screen::Mode => return self.after_permissions(b),
                Screen::Identity => return self.go(b, Screen::Review),
                _ => {}
            }
        }
        self.history.push(self.screen);
        self.enter(b, s);
        self.keep_draft(b);
    }

    /// Show `s`, with the draft's answers in its fields.
    fn enter(&mut self, b: &dyn Backend, s: Screen) {
        // The step count and the classifier's sign-in follow the answers
        // (provider, model, tools, asks) as they change.
        self.refresh_classifier(b);
        self.own_key = self.a.provider.as_deref().and_then(|p| b.config_key(p));
        self.screen = s;
        self.note.clear();
        self.list_failed = None;
        self.typing_id = false;
        self.selected = false;
        let prefetched = self.prefetched.take();
        self.offered.clear();
        self.filter.clear();
        self.cursor = 0;
        self.row = 0;
        match s {
            Screen::Name => self.input = self.a.name.clone(),
            Screen::Repository => {
                self.repo_mode = RepoMode::List;
                self.input.clear();
            }
            Screen::Review => self.repo_files = self.find_repo_files(b),
            Screen::BaseUrl => {
                self.input = self.a.base_url.clone().unwrap_or_else(|| b.bifrost_url())
            }
            Screen::Provider => {
                if let Some(p) = &self.a.provider {
                    self.cursor = self.providers.iter().position(|r| &r.id == p).unwrap_or(0);
                }
            }
            Screen::Method => self.cursor = self.method,
            Screen::ClassifierMethod => {
                let start = self.classifier_start();
                self.cursor = self
                    .classifier_choices()
                    .iter()
                    .position(|c| *c == start)
                    .unwrap_or(0);
            }
            Screen::Credential | Screen::ClassifierSignIn => {
                let sources = self.sources(b);
                self.source = if s == Screen::Credential {
                    match &self.cred {
                        Cred::Keep if sources.contains(&Source::Keep) => Source::Keep,
                        Cred::OAuth(_) if sources.contains(&Source::OAuth) => Source::OAuth,
                        // A key given here before: where it came from.
                        Cred::Key(_) | Cred::Token(_) if !self.cred_from_config => sources
                            .iter()
                            .copied()
                            .find(|s| !matches!(s, Source::Keep | Source::Config))
                            .unwrap_or(Source::Paste),
                        Cred::Key(_) if sources.contains(&Source::Config) => Source::Config,
                        // Else the key the user's config gives, when it
                        // does (#274): yes by default.
                        _ => sources.first().copied().unwrap_or(Source::Paste),
                    }
                } else {
                    let way = sources
                        .iter()
                        .copied()
                        .find(|s| !matches!(s, Source::Keep | Source::Remove | Source::Skip));
                    let start = if self.classifier_way_picked {
                        ClassifierChoice::Way(self.classifier_method)
                    } else {
                        self.classifier_start()
                    };
                    match start {
                        ClassifierChoice::Keep => Source::Keep,
                        ClassifierChoice::Remove => Source::Remove,
                        ClassifierChoice::Skip => Source::Skip,
                        ClassifierChoice::Way(_) => match &self.classifier_cred {
                            Cred::OAuth(_) if sources.contains(&Source::OAuth) => Source::OAuth,
                            _ => way.or(sources.first().copied()).unwrap_or(Source::Skip),
                        },
                    }
                };
                self.cred_text.clear();
                self.failed_cred = None;
                // Ready to paste or type the variable.
                if matches!(self.source, Source::Paste | Source::EnvVar) {
                    self.row = 1;
                }
            }
            Screen::Model => {
                // The new key, else the sign-in the agent has (#451).
                let cred = self.main_cred(b).0;
                match prefetched.map_or_else(|| b.models(&self.a, &cred), Ok) {
                    Ok(m) => self.models = m,
                    Err(e) => {
                        // Why, and what to do: re-enter the key, try
                        // again, or type the id (#404).
                        self.models = Vec::new();
                        self.list_failed = Some(shown_error(&e));
                    }
                }
                if self.models.is_empty() && self.list_failed.is_none() {
                    self.note = "No models listed: type the model's id and press Enter.".into();
                }
                if let Some(m) = &self.a.model {
                    match self.models.iter().position(|r| &r.id == m) {
                        Some(i) => self.cursor = i,
                        None if self.models.is_empty() && self.list_failed.is_none() => {
                            self.filter = m.clone()
                        }
                        None => {}
                    }
                }
            }
            Screen::Effort => {
                self.efforts = b.efforts(&self.a, &self.cred);
                if let Some(e) = &self.a.effort {
                    self.cursor = self
                        .efforts
                        .iter()
                        .position(|x| x == e)
                        .map(|i| i + 1)
                        .unwrap_or(0);
                }
            }
            Screen::Identity if self.sign == SignChoice::Subkey && self.keys.is_none() => {
                self.keys = Some(b.primaries());
            }
            _ => {}
        }
        self.select_prefilled();
    }

    /// Select the pre-filled value of the field now edited, when it has
    /// one (#451): typing replaces it, never adds to it.
    fn select_prefilled(&mut self) {
        let text = |r: Option<&RowView>| {
            r.is_some_and(|r| matches!(&r.kind, RowKind::Text { value, .. } if !value.is_empty()))
        };
        self.selected = match self.screen {
            // The name is fixed once the agent exists.
            Screen::Name => self.mode == Mode::New && !self.input.is_empty(),
            Screen::BaseUrl => !self.input.is_empty(),
            Screen::Repository => {
                matches!(self.repo_mode, RepoMode::Name(_) | RepoMode::Parallel)
                    && !self.input.is_empty()
            }
            Screen::Model => !self.filter.is_empty(),
            Screen::Credential
            | Screen::ClassifierSignIn
            | Screen::Mode
            | Screen::Permissions
            | Screen::Identity
            | Screen::Tailbus => text(self.rows().get(self.row)),
            _ => false,
        };
    }

    /// Back a screen; leaving the first one cancels.
    fn back(&mut self, b: &dyn Backend) -> Action {
        // Going back from an answers file's shortcut: every screen again.
        self.quick = false;
        match self.history.pop() {
            Some(s) => {
                self.enter(b, s);
                Action::None
            }
            None => Action::Cancel,
        }
    }

    /// The screen after the provider's, as far as it asks.
    fn after_provider(&mut self, b: &dyn Backend) {
        let p = self.provider().cloned();
        let bifrost = self.a.provider.as_deref() == Some(telchar_core::providers::bifrost::ID);
        if bifrost {
            self.go(b, Screen::BaseUrl);
        } else {
            self.after_url(b, p);
        }
    }

    fn after_url(&mut self, b: &dyn Backend, p: Option<ProviderRow>) {
        match p {
            Some(p) if p.methods.len() > 1 => self.go(b, Screen::Method),
            Some(p) if p.methods.len() == 1 => {
                self.method = 0;
                self.go(b, Screen::Credential)
            }
            _ => {
                self.cred = if self.mode == Mode::Update {
                    Cred::Keep
                } else {
                    Cred::None
                };
                self.cred_from_config = false;
                // No way in, but a key in the user's config (#274): offered
                // for its own store.
                let key = self
                    .a
                    .provider
                    .as_deref()
                    .filter(|p| *p != telchar_core::providers::claude_agent::ID)
                    .and_then(|p| b.config_key(p))
                    .is_some_and(|k| k.value.is_some());
                if key {
                    self.method = 0;
                    self.go(b, Screen::Credential)
                } else {
                    self.go(b, Screen::Model)
                }
            }
        }
    }

    fn after_model(&mut self, b: &dyn Backend) {
        let levels = b.efforts(&self.a, &self.cred);
        if levels.is_empty() {
            self.a.effort = None;
            self.go(b, Screen::Mode);
        } else {
            self.go(b, Screen::Effort);
        }
    }

    /// Try the gateway's API routes with the chosen model (#405): one that
    /// answers alone is used; with more than one, or none, the route
    /// screen asks. True when it went there.
    fn try_routes(&mut self, b: &dyn Backend) -> bool {
        self.routes = b.routes(&self.a, &self.main_cred(b).0);
        let ok: Vec<String> = self
            .routes
            .iter()
            .filter(|(_, r)| r.is_ok())
            .map(|(n, _)| n.clone())
            .collect();
        match ok.as_slice() {
            _ if self.routes.is_empty() => false,
            [one] => {
                self.a.api = Some(one.clone());
                false
            }
            _ => {
                self.go(b, Screen::Route);
                let start = self
                    .a
                    .api
                    .as_ref()
                    .and_then(|a| ok.iter().position(|o| o == a))
                    .or_else(|| (!ok.is_empty()).then_some(0));
                if let Some(i) =
                    start.and_then(|i| self.routes.iter().position(|(n, _)| *n == ok[i]))
                {
                    self.cursor = i;
                }
                true
            }
        }
    }

    /// Why the model's id chosen couldn't be checked, when it couldn't
    /// (#451), shown safe.
    pub fn model_unchecked(&self) -> Option<String> {
        match &self.model_check {
            Some((m, ModelCheck::Unchecked(why))) if self.a.model.as_deref() == Some(m) => {
                Some(shown_error(why))
            }
            _ => None,
        }
    }

    /// What the route found says, when one answered alone.
    fn route_said(&self) -> Option<String> {
        let ok: Vec<&String> = self
            .routes
            .iter()
            .filter(|(_, r)| r.is_ok())
            .map(|(n, _)| n)
            .collect();
        match ok.as_slice() {
            [one] => Some(format!(
                "The gateway answered on its {one} API route only: the agent uses it."
            )),
            _ => None,
        }
    }

    /// The choices on the model screen after the list failed: re-entering
    /// the key when it was given on a screen before, trying again, and
    /// typing the model's id.
    pub fn list_choices(&self) -> Vec<ListChoice> {
        let mut v = Vec::new();
        if self.history.contains(&Screen::Credential) {
            v.push(ListChoice::ReKey);
        }
        v.extend([ListChoice::Retry, ListChoice::TypeId]);
        v
    }

    /// The models matching the filter.
    pub fn shown_models(&self) -> Vec<&ModelRow> {
        let f = self.filter.to_lowercase();
        self.models
            .iter()
            .filter(|m| m.id.to_lowercase().contains(&f) || m.detail.to_lowercase().contains(&f))
            .collect()
    }

    pub fn shown_providers(&self) -> Vec<&ProviderRow> {
        let f = self.filter.to_lowercase();
        self.providers
            .iter()
            .filter(|p| p.id.to_lowercase().contains(&f) || p.name.to_lowercase().contains(&f))
            .collect()
    }

    pub fn key(&mut self, k: KeyEvent, b: &dyn Backend) -> Action {
        let ctrl_c = k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c');
        if self.screen == Screen::Done {
            // A failed test request (#405): back to the provider step, or
            // start its service anyway.
            let stopped = self.outcome.as_ref().is_some_and(Outcome::stopped);
            return match k.code {
                KeyCode::Char('b') if self.failed_test() => {
                    self.back_to_provider(b);
                    Action::None
                }
                KeyCode::Char('s') if stopped => Action::StartService,
                KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q') => Action::Close,
                _ if ctrl_c => Action::Close,
                _ => Action::None,
            };
        }
        if self.offer.is_some() {
            return self.offer_key(k, b);
        }
        // Asking whether to leave: only `y` leaves; any other key stays.
        if self.leaving {
            self.leaving = false;
            if matches!(k.code, KeyCode::Char('y') | KeyCode::Char('Y'))
                && !k.modifiers.contains(KeyModifiers::CONTROL)
            {
                return Action::Cancel;
            }
            self.note = "Still here: nothing was lost.".into();
            return Action::None;
        }
        // No single key leaves with answers given, a pasted Ctrl-C
        // included: it asks first (#404).
        if ctrl_c {
            return self.ask_leave(b);
        }
        if key_is(&k, KeyCode::Esc) {
            if self.screen == Screen::Model && self.typing_id {
                self.typing_id = false;
                self.selected = false;
                self.filter.clear();
                self.cursor = 0;
                self.note.clear();
                return Action::None;
            }
            if self.screen == Screen::Repository && self.repo_mode != RepoMode::List {
                self.repo_mode = RepoMode::List;
                self.selected = false;
                self.input.clear();
                self.offered.clear();
                self.note.clear();
                return Action::None;
            }
            return match self.back(b) {
                Action::Cancel => self.ask_leave(b),
                a => a,
            };
        }
        match self.screen {
            Screen::Name | Screen::BaseUrl => self.text_key(k, b),
            Screen::Repository => self.repo_key(k, b),
            Screen::Folder => {
                if key_is(&k, KeyCode::Enter) {
                    self.go(b, Screen::Repository);
                }
                Action::None
            }
            Screen::Provider
            | Screen::ClaudeChoice
            | Screen::Method
            | Screen::ClassifierMethod
            | Screen::Model
            | Screen::Route
            | Screen::Effort => self.pick_key(k, b),
            Screen::Credential
            | Screen::ClassifierSignIn
            | Screen::Mode
            | Screen::Permissions
            | Screen::Identity
            | Screen::Tailbus => self.form_key(k, b),
            Screen::Review => {
                match k.code {
                    KeyCode::Enter => {
                        return match self.plan(b) {
                            Ok(p) => Action::Save(Box::new(p)),
                            Err(e) => {
                                self.note = e;
                                Action::None
                            }
                        };
                    }
                    // The per-repo config files: one can be left out.
                    KeyCode::Up => self.cursor = self.cursor.saturating_sub(1),
                    KeyCode::Down => {
                        self.cursor = (self.cursor + 1).min(self.repo_files.len().saturating_sub(1))
                    }
                    KeyCode::Char(' ') => self.toggle_repo_file(),
                    _ => {}
                }
                Action::None
            }
            Screen::Done => Action::None,
        }
    }

    fn text_key(&mut self, k: KeyEvent, b: &dyn Backend) -> Action {
        match k.code {
            KeyCode::Enter => {
                self.commit_text(b);
            }
            KeyCode::Tab
                if self.screen == Screen::Repository && self.repo_mode == RepoMode::Path =>
            {
                let found = b.complete(&self.input);
                match found.as_slice() {
                    [] => self.offered.clear(),
                    [one] => {
                        self.input = one.clone();
                        self.offered.clear();
                    }
                    many => {
                        let common = common_prefix(many);
                        if common.len() > self.input.len() {
                            self.input = common;
                        }
                        self.offered = many.to_vec();
                    }
                }
            }
            _ => {
                // The name is fixed once the agent exists.
                if !(self.screen == Screen::Name && self.mode == Mode::Update)
                    && edit_field(&mut self.input, &mut self.selected, &k)
                {
                    self.offered.clear();
                }
            }
        }
        Action::None
    }

    fn commit_text(&mut self, b: &dyn Backend) {
        match self.screen {
            Screen::Repository => self.commit_repo_text(b),
            Screen::Name => {
                let n = self.input.trim().to_string();
                if self.mode == Mode::New {
                    if let Err(e) = Layout::new(&b.root(), &n) {
                        self.note = e;
                        return;
                    }
                    if RESERVED.contains(&n.as_str()) {
                        self.note =
                            format!("{n:?} is taken by `telchar headless {n}`: pick another name");
                        return;
                    }
                    if b.agents().contains(&n) {
                        self.note = format!(
                            "there's already an agent called {n}: Esc and Enter on it in the list to change it"
                        );
                        return;
                    }
                    self.a.name = n.clone();
                    // A draft kept under this name: offered first (#404).
                    self.offer_draft(b, &n);
                    if self.offer.is_some() {
                        return;
                    }
                }
                self.go(b, Screen::Folder);
            }
            Screen::BaseUrl => {
                let u = telchar_core::providers::bifrost::normalize_root(self.input.trim());
                let host = u
                    .strip_prefix("https://")
                    .or_else(|| u.strip_prefix("http://"))
                    .and_then(|r| r.split('/').next())
                    .filter(|h| !h.is_empty() && !h.contains(char::is_whitespace));
                if host.is_none() {
                    self.note = format!("{u} isn't an http(s) URL");
                    return;
                }
                // Another gateway: its route is found again (#405).
                if self.a.base_url.as_deref() != Some(u.as_str()) {
                    self.a.api = None;
                }
                self.a.base_url = Some(u);
                let p = self.provider().cloned();
                self.after_url(b, p);
            }
            _ => {}
        }
    }

    /// A key on the repositories screen.
    fn repo_key(&mut self, k: KeyEvent, b: &dyn Backend) -> Action {
        match self.repo_mode.clone() {
            RepoMode::List => self.repo_list_key(k, b),
            RepoMode::Path => self.text_key(k, b),
            RepoMode::Name(_) | RepoMode::Parallel => {
                if key_is(&k, KeyCode::Enter) {
                    self.commit_text(b);
                } else if edit_field(&mut self.input, &mut self.selected, &k) {
                    self.note.clear();
                }
                Action::None
            }
            RepoMode::Remove { name, worktrees } => {
                match k.code {
                    KeyCode::Char('k') | KeyCode::Char('K') => {
                        self.a.remove_repository(&name);
                        self.note =
                            format!("{name} is off the list; its worktrees stay where they are.");
                    }
                    KeyCode::Char('c') | KeyCode::Char('C') => {
                        if let Some(r) = self.a.remove_repository(&name) {
                            // Clean and signed: a worktree whose tip
                            // isn't signed holds work still to sign, so
                            // it stays.
                            let clean: Vec<&WorktreeRow> = worktrees
                                .iter()
                                .filter(|w| w.clean && !w.unsigned)
                                .collect();
                            for w in &clean {
                                self.prune.push((r.path.clone(), w.path.clone()));
                            }
                            let unsigned = worktrees.iter().filter(|w| w.unsigned).count();
                            let kept = if unsigned > 0 {
                                format!(
                                    " {unsigned} with unsigned commits stay, for you to sign (telchar sign {} --repo {name}).",
                                    self.a.name
                                )
                            } else {
                                String::new()
                            };
                            self.note = format!(
                                "{name} is off the list; {} clean worktree(s) are removed when you save, the others stay.{kept} No branch is deleted.",
                                clean.len()
                            );
                        }
                    }
                    KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Enter => {
                        self.note = format!("{name} stays on the list.");
                    }
                    _ => return Action::None,
                }
                self.repo_mode = RepoMode::List;
                self.cursor = self.cursor.min(self.a.repositories.len().saturating_sub(1));
                Action::None
            }
        }
    }

    fn repo_list_key(&mut self, k: KeyEvent, b: &dyn Backend) -> Action {
        let n = self.a.repositories.len();
        let selected = self.a.repositories.get(self.cursor).cloned();
        match k.code {
            KeyCode::Up => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Down => self.cursor = (self.cursor + 1).min(n.saturating_sub(1)),
            KeyCode::Char('a') => {
                self.repo_mode = RepoMode::Path;
                self.input.clear();
                self.offered.clear();
                self.note.clear();
            }
            KeyCode::Char('d') => {
                let Some(r) = selected else {
                    return Action::None;
                };
                let mut worktrees = b.worktrees(&self.a.name, &r.path);
                if worktrees.is_empty() || self.mode == Mode::New {
                    self.a.remove_repository(&r.name);
                    self.cursor = self.cursor.min(n.saturating_sub(2));
                    self.note = format!("{} is off the list.", r.name);
                } else {
                    // Unsigned work first.
                    worktrees.sort_by_key(|w| (!w.unsigned, w.path.clone()));
                    self.repo_mode = RepoMode::Remove {
                        name: r.name,
                        worktrees,
                    };
                }
            }
            KeyCode::Char('*') => {
                if let Some(r) = selected {
                    self.note = format!("{} is the default now.", r.name);
                    self.a.default_repository = Some(r.name);
                }
            }
            KeyCode::Char('p') => {
                self.repo_mode = RepoMode::Parallel;
                self.input = self
                    .a
                    .parallel
                    .unwrap_or(agents::PARALLEL_DEFAULT)
                    .to_string();
                self.note.clear();
                self.select_prefilled();
            }
            KeyCode::Enter => {
                if let Err(e) =
                    agents::check_repositories(&self.a.repositories, &b.root(), &[b.home()])
                {
                    self.note = e;
                    return Action::None;
                }
                if self.to_review {
                    self.go(b, Screen::Review);
                } else {
                    self.go(b, Screen::Provider);
                }
            }
            _ => {}
        }
        Action::None
    }

    fn commit_repo_text(&mut self, b: &dyn Backend) {
        match self.repo_mode.clone() {
            RepoMode::Path => {
                let t = self.input.trim();
                if t.is_empty() {
                    self.repo_mode = RepoMode::List;
                    return;
                }
                let p = expand(t, &b.home());
                if !p.is_absolute() {
                    self.note = "give the repository's whole path (or ~/…)".into();
                    return;
                }
                let real = match b.check_repository(&p) {
                    Ok(real) => real,
                    Err(e) => {
                        self.note = e;
                        return;
                    }
                };
                if let Some(e) = agents::overlap(&real, &self.a.repositories) {
                    self.note = e;
                    return;
                }
                self.input = agents::repo_name(&real);
                self.offered.clear();
                self.note.clear();
                self.repo_mode = RepoMode::Name(real);
                self.select_prefilled();
            }
            RepoMode::Name(path) => {
                let name = self.input.trim().to_string();
                if let Err(e) = agents::check_repo_name(&name, &self.a.repositories) {
                    self.note = e;
                    return;
                }
                // Back on the list: none of its worktrees are removed.
                self.prune.retain(|(r, _)| r != &path);
                self.a.add_repository(Repository {
                    name: name.clone(),
                    path,
                    leave_out: Vec::new(),
                });
                self.cursor = self.a.repositories.len() - 1;
                self.input.clear();
                self.note = format!("Added {name}.");
                self.repo_mode = RepoMode::List;
            }
            RepoMode::Parallel => match self.input.trim().parse::<u32>() {
                Ok(n) if (1..=agents::PARALLEL_MAX).contains(&n) => {
                    self.a.parallel = Some(n);
                    self.input.clear();
                    self.note.clear();
                    self.repo_mode = RepoMode::List;
                }
                _ => {
                    self.note = format!(
                        "requests at once: a number from 1 to {}",
                        agents::PARALLEL_MAX
                    )
                }
            },
            _ => {}
        }
    }

    /// The per-repo config files that match each repository, for the
    /// review, with whether each is copied.
    fn find_repo_files(&mut self, b: &dyn Backend) -> Vec<(String, String, bool)> {
        let mut out = Vec::new();
        for r in &self.a.repositories {
            match b.repo_config(&r.path) {
                Ok(files) => {
                    for f in files {
                        let on = !r.leave_out.contains(&f);
                        out.push((r.name.clone(), f, on));
                    }
                }
                Err(e) => self.note = format!("{}'s per-repo config: {e}", r.name),
            }
        }
        self.cursor = 0;
        out
    }

    fn toggle_repo_file(&mut self) {
        let Some((repo, file, on)) = self.repo_files.get_mut(self.cursor) else {
            return;
        };
        *on = !*on;
        if let Some(r) = self.a.repositories.iter_mut().find(|r| &r.name == repo) {
            if *on {
                r.leave_out.retain(|f| f != file);
            } else if !r.leave_out.contains(file) {
                r.leave_out.push(file.clone());
            }
        }
    }

    fn pick_len(&self) -> usize {
        match self.screen {
            Screen::Provider => self.shown_providers().len(),
            Screen::ClaudeChoice => CLAUDE_ROWS.len(),
            Screen::Method => self.provider().map_or(0, |p| p.methods.len()),
            // Its ways in, then skipping it.
            Screen::ClassifierMethod => self.classifier_choices().len(),
            Screen::Model if self.list_failed.is_some() && !self.typing_id => {
                self.list_choices().len()
            }
            Screen::Route => self.routes.len(),
            Screen::Model => self.shown_models().len(),
            Screen::Effort => self.efforts.len() + 1,
            _ => 0,
        }
    }

    fn pick_key(&mut self, k: KeyEvent, b: &dyn Backend) -> Action {
        let n = self.pick_len();
        match k.code {
            KeyCode::Up => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Down => self.cursor = (self.cursor + 1).min(n.saturating_sub(1)),
            KeyCode::PageUp => self.cursor = self.cursor.saturating_sub(10),
            KeyCode::PageDown => self.cursor = (self.cursor + 10).min(n.saturating_sub(1)),
            KeyCode::Enter => return self.choose(b),
            // The list failed: nothing typed (a pasted key, say) goes in
            // the filter until "type the model's id" is chosen (#404).
            _ if self.screen == Screen::Model && self.list_failed.is_some() && !self.typing_id => {
                if matches!(k.code, KeyCode::Char(_)) {
                    self.note = "Choose with ↑↓ and Enter: nothing typed goes in here until you choose \"type the model's id\".".into();
                }
            }
            _ => {
                let filters = matches!(self.screen, Screen::Provider | Screen::Model);
                if filters && edit_field(&mut self.filter, &mut self.selected, &k) {
                    self.cursor = 0;
                }
            }
        }
        Action::None
    }

    fn choose(&mut self, b: &dyn Backend) -> Action {
        match self.screen {
            Screen::Provider => {
                let Some(p) = self
                    .shown_providers()
                    .get(self.cursor)
                    .map(|p| (*p).clone())
                else {
                    self.note = "no provider matches".into();
                    return Action::None;
                };
                if self.a.provider.as_deref() != Some(&p.id) {
                    // Another provider: its model, effort, URL and sign-in
                    // are asked again.
                    self.a.provider = Some(p.id.clone());
                    self.a.model = None;
                    self.a.effort = None;
                    self.a.base_url = None;
                    self.a.api = None;
                    self.method = 0;
                    self.cred = Cred::None;
                    self.cred_from_config = false;
                    if p.id != telchar_core::providers::claude_agent::ID {
                        self.a.claude_tools = None;
                    }
                }
                let claude =
                    p.id == "anthropic" || p.id == telchar_core::providers::claude_agent::ID;
                match b.claude() {
                    // Claude with no Claude Code here: ask first (D114).
                    None if claude => self.go(b, Screen::ClaudeChoice),
                    Some(found) if p.id == telchar_core::providers::claude_agent::ID => {
                        // Too old to run: say how to update it, and go no
                        // further (no token is made, nothing is saved).
                        if let Some(why) = b.claude_problem(&found) {
                            self.note = why;
                            return Action::None;
                        }
                        self.after_provider(b);
                    }
                    _ => self.after_provider(b),
                }
            }
            Screen::ClaudeChoice => {
                if self.cursor == 0 {
                    return Action::InstallClaude;
                }
                self.use_api(b);
            }
            Screen::Method => {
                self.method = self.cursor;
                self.go(b, Screen::Credential);
            }
            Screen::ClassifierMethod => match self.classifier_choices().get(self.cursor) {
                Some(ClassifierChoice::Way(i)) => {
                    self.classifier_method = *i;
                    self.classifier_way_picked = true;
                    self.go(b, Screen::ClassifierSignIn);
                }
                Some(ClassifierChoice::Keep) => self.credential_given(b, Cred::Keep),
                Some(ClassifierChoice::Remove | ClassifierChoice::Skip) | None => {
                    self.credential_given(b, Cred::None)
                }
            },
            Screen::Model if self.list_failed.is_some() && !self.typing_id => {
                match self.list_choices().get(self.cursor) {
                    Some(ListChoice::ReKey) => {
                        // Back to the key step, as Esc would get there.
                        while let Some(s) = self.history.pop() {
                            if s == Screen::Credential {
                                self.enter(b, s);
                                break;
                            }
                        }
                    }
                    Some(ListChoice::Retry) => self.enter(b, Screen::Model),
                    Some(ListChoice::TypeId) | None => {
                        self.typing_id = true;
                        self.cursor = 0;
                        // The current id, selected: typing replaces it
                        // (#451), Enter keeps it.
                        self.filter = self.a.model.clone().unwrap_or_default();
                        self.select_prefilled();
                    }
                }
            }
            Screen::Model => {
                let (chosen, listed) = match self.shown_models().get(self.cursor) {
                    Some(m) => (m.id.clone(), true),
                    None => {
                        let typed = self.filter.trim();
                        let typed = typed
                            .strip_prefix(&format!("{}/", self.a.provider.as_deref().unwrap_or("")))
                            .unwrap_or(typed);
                        if self.models.is_empty() && !typed.is_empty() {
                            (typed.to_string(), false)
                        } else {
                            self.note = "no model matches".into();
                            return Action::None;
                        }
                    }
                };
                if chosen.is_empty() || chosen.chars().any(|c| c.is_whitespace() || c.is_control())
                {
                    self.note = "a model's id has no blanks".into();
                    return Action::None;
                }
                // A typed id is checked before it's taken (#451): against
                // the provider's list, else with one small request.
                let check = if listed {
                    ModelCheck::Listed
                } else {
                    let mut a = self.a.clone();
                    a.model = Some(chosen.clone());
                    b.check_model(&a, &self.main_cred(b).0)
                };
                if let Some(said) = refusal(&check, &chosen, false) {
                    self.note = said;
                    self.selected = true;
                    return Action::None;
                }
                if self.a.model.as_deref() != Some(&chosen) {
                    self.a.effort = None;
                }
                self.model_check = Some((chosen.clone(), check));
                self.a.model = Some(chosen);
                // A gateway: its API routes, tried (#405).
                if !self.try_routes(b) {
                    let said = self.route_said();
                    self.after_model(b);
                    let unchecked = self.model_unchecked().map(|why| {
                        format!("Couldn't check the model's id: {why}. The review says so.")
                    });
                    let notes: Vec<String> = said.into_iter().chain(unchecked).collect();
                    if !notes.is_empty() {
                        self.note = notes.join(" ");
                    }
                }
            }
            Screen::Route => {
                if let Some((name, _)) = self.routes.get(self.cursor) {
                    self.a.api = Some(name.clone());
                }
                if self.quick {
                    self.after_permissions(b);
                } else {
                    self.after_model(b);
                }
            }
            Screen::Effort => {
                self.a.effort = match self.cursor {
                    0 => None,
                    i => self.efforts.get(i - 1).cloned(),
                };
                self.go(b, Screen::Mode);
            }
            _ => {}
        }
        Action::None
    }

    /// The rows of the form on this screen.
    pub fn rows(&self) -> Vec<RowView> {
        let mut out = Vec::new();
        let mut push = |id: RowId, label: &str, kind: RowKind, hint: &str| {
            out.push(RowView {
                id,
                label: label.to_string(),
                kind,
                hint: hint.to_string(),
            })
        };
        let text = |v: &str| RowKind::Text {
            value: v.to_string(),
            masked: false,
        };
        let o = |v: &Option<String>| v.clone().unwrap_or_default();
        match self.screen {
            Screen::Credential | Screen::ClassifierSignIn => {
                push(
                    RowId::CredSource,
                    "Sign-in",
                    RowKind::Cycle(self.source_label(self.source)),
                    "← → change",
                );
                match self.source {
                    Source::Paste => push(
                        RowId::CredValue,
                        if matches!(self.method_kind(), Some(Kind::ClaudeToken { .. })) {
                            "Token"
                        } else {
                            "Key"
                        },
                        RowKind::Text {
                            value: self.cred_text.clone(),
                            masked: true,
                        },
                        "paste it; it isn't shown",
                    ),
                    Source::EnvVar => push(
                        RowId::CredValue,
                        "Variable",
                        text(&self.cred_text),
                        &self
                            .signin_row()
                            .and_then(|p| p.env_var.clone())
                            .map(|v| format!("such as {v}"))
                            .unwrap_or_default(),
                    ),
                    _ => {}
                }
            }
            Screen::Tailbus => {
                let address = match &self.tailbus_here {
                    Some(h) => h.address(&self.a.name),
                    None => format!("{}@this machine", self.a.name),
                };
                push(
                    RowId::Tailbus,
                    &format!("Also on tailbus as {address}?"),
                    RowKind::Toggle(self.a.tailbus),
                    TAILBUS_HINT,
                );
            }
            Screen::Mode => {
                push(
                    RowId::Agent,
                    "Agent",
                    RowKind::Cycle(self.a.agent.clone().unwrap_or_else(|| "build".into())),
                    "← → change",
                );
                push(
                    RowId::ReadOnly,
                    "Read-only",
                    RowKind::Toggle(self.a.read_only),
                    "it may only read, search and fetch (D97)",
                );
                if self.a.provider.as_deref() == Some(telchar_core::providers::claude_agent::ID) {
                    push(
                        RowId::ClaudeTools,
                        "Tools",
                        RowKind::Cycle(
                            match self.a.claude_tools {
                                None => "the provider's default",
                                Some(ClaudeTools::Claude) => "Claude Code's own",
                                Some(ClaudeTools::Telchar) => "Telchar's",
                            }
                            .into(),
                        ),
                        "whose tools Claude Code runs (D96)",
                    );
                }
            }
            Screen::Permissions => {
                let auto_mode = self.auto_mode_hint();
                push(
                    RowId::Asks,
                    "Asks",
                    RowKind::Cycle(asks_label(self.a.asks).into()),
                    match self.a.asks {
                        Asks::Auto => AUTO_WARNING,
                        Asks::AutoMode => &auto_mode,
                        Asks::Sender => "← → change",
                    },
                );
                for (i, (d, on)) in self.deny.iter().enumerate() {
                    push(
                        RowId::Deny(i),
                        &format!("Never: {} {}", d.action, d.resource),
                        RowKind::Toggle(*on),
                        "",
                    );
                }
                push(
                    RowId::NewDeny,
                    "Never also",
                    text(&self.new_deny),
                    "ACTION PATTERN, such as: shell git reset --hard*  (Enter adds it)",
                );
                push(
                    RowId::Steps,
                    "Step limit",
                    text(&self.steps),
                    "model calls per request; empty: Telchar's (200)",
                );
                push(
                    RowId::WebSearch,
                    "Web search",
                    RowKind::Cycle(self.a.websearch.clone().unwrap_or_else(|| "default".into())),
                    "← → change",
                );
                push(
                    RowId::Sandbox,
                    "Sandbox writes",
                    text(&self.sandbox),
                    "more folders its commands may write, comma-separated (absolute or ~/)",
                );
                for (i, (n, secret)) in self.mcp.iter().enumerate() {
                    let on = self.a.mcp.contains(n);
                    push(
                        RowId::Mcp(i),
                        &format!("MCP server {n}"),
                        RowKind::Toggle(on),
                        "",
                    );
                    if on && *secret {
                        push(
                            RowId::McpSecrets(i),
                            &format!("  copy {n}'s secrets into its secrets folder"),
                            RowKind::Toggle(self.a.mcp_secrets.contains(n)),
                            "off: its {env:…} and {file:…} stay as written, and read the agent's own",
                        );
                    }
                }
                for (i, s) in self.skills.iter().enumerate() {
                    push(
                        RowId::Skill(i),
                        &format!("Skills {s}"),
                        RowKind::Toggle(self.a.skills.contains(s)),
                        "",
                    );
                }
            }
            Screen::Identity => {
                push(RowId::GitName, "Git name", text(&o(&self.a.git.name)), "");
                push(
                    RowId::GitEmail,
                    "Git email",
                    text(&o(&self.a.git.email)),
                    "",
                );
                push(
                    RowId::Signoff,
                    "Sign-off (-s)",
                    RowKind::Toggle(self.a.git.signoff),
                    "a Signed-off-by line on its commits",
                );
                let sign = match self.sign {
                    SignChoice::Keep => {
                        format!("keep its key {}", self.had_key.clone().unwrap_or_default())
                    }
                    SignChoice::YouSign => "you sign: it commits unsigned".into(),
                    SignChoice::Subkey => "make a subkey of my key".into(),
                    SignChoice::Import => "import a key file".into(),
                };
                push(RowId::Sign, "Signing", RowKind::Cycle(sign), "← → change");
                match self.sign {
                    SignChoice::YouSign => {
                        let p = match &self.a.signing {
                            Signing::User { profile } => profile.clone(),
                            _ => Profile::default(),
                        };
                        push(
                            RowId::ProfName,
                            "  Signs as",
                            text(&o(&p.name)),
                            "who signs its work (telchar headless sign)",
                        );
                        push(RowId::ProfEmail, "  Email", text(&o(&p.email)), "");
                        push(RowId::ProfKey, "  Key", text(&o(&p.key)), "");
                        push(
                            RowId::ProfGnupg,
                            "  GPG home",
                            text(&o(&p.gnupghome)),
                            "empty: gpg's own",
                        );
                        push(
                            RowId::ProfProgram,
                            "  gpg.program",
                            text(&o(&p.program)),
                            "empty: gpg",
                        );
                    }
                    SignChoice::Subkey => {
                        let label = match &self.keys {
                            Some(Ok(k)) if !k.is_empty() => self
                                .primary
                                .as_ref()
                                .and_then(|f| k.iter().find(|x| &x.fpr == f))
                                .map(|x| format!("{} {}", x.fpr, x.uid))
                                .unwrap_or_else(|| "choose one (← →)".into()),
                            Some(Ok(_)) => "no secret keys in your GPG home".into(),
                            Some(Err(e)) => e.clone(),
                            None => "…".into(),
                        };
                        push(
                            RowId::Primary,
                            "  Your key",
                            RowKind::Cycle(label),
                            "a new signing subkey of it goes to the agent alone",
                        );
                    }
                    SignChoice::Import => {
                        push(
                            RowId::ImportFile,
                            "  Key file",
                            text(&self.import_file),
                            "an armored secret key (gpg --armor --export-secret-subkeys KEY!)",
                        );
                        push(
                            RowId::DeleteFile,
                            "  Remove the file after",
                            RowKind::Toggle(self.delete_file),
                            "",
                        );
                    }
                    SignChoice::Keep => {}
                }
            }
            _ => {}
        }
        out
    }

    fn sign_choices(&self) -> Vec<SignChoice> {
        let mut v = Vec::new();
        if self.had_key.is_some() {
            v.push(SignChoice::Keep);
        }
        v.extend([SignChoice::YouSign, SignChoice::Subkey, SignChoice::Import]);
        v
    }

    fn profile_mut(&mut self) -> &mut Profile {
        if !matches!(self.a.signing, Signing::User { .. }) {
            self.a.signing = Signing::default();
        }
        match &mut self.a.signing {
            Signing::User { profile } => profile,
            _ => unreachable!(),
        }
    }

    /// Change a toggle or cycle row by `by` (±1).
    fn change(&mut self, id: RowId, by: isize, b: &dyn Backend) {
        fn cycle<T: PartialEq + Clone>(v: &[T], cur: &T, by: isize) -> T {
            let n = v.len() as isize;
            let i = v.iter().position(|x| x == cur).unwrap_or(0) as isize;
            v[((i + by) % n + n) as usize % v.len()].clone()
        }
        match id {
            RowId::CredSource => {
                let s = self.sources(b);
                if !s.is_empty() {
                    self.source = cycle(&s, &self.source, by);
                    self.cred_text.clear();
                }
            }
            RowId::Agent => {
                if !self.agent_choices.is_empty() {
                    let cur = self.a.agent.clone().unwrap_or_else(|| "build".into());
                    self.a.agent = Some(cycle(&self.agent_choices, &cur, by));
                }
            }
            RowId::ReadOnly => self.a.read_only = !self.a.read_only,
            RowId::Tailbus => self.a.tailbus = !self.a.tailbus,
            RowId::ClaudeTools => {
                let v = [None, Some(ClaudeTools::Claude), Some(ClaudeTools::Telchar)];
                self.a.claude_tools = cycle(&v, &self.a.claude_tools, by);
                self.refresh_classifier(b);
            }
            RowId::Asks => {
                self.a.asks = cycle(&ASKS, &self.a.asks, by);
                // The hint and the step count follow.
                self.refresh_classifier(b);
            }
            RowId::Deny(i) => {
                if let Some(d) = self.deny.get_mut(i) {
                    d.1 = !d.1;
                }
            }
            RowId::WebSearch => {
                let v: Vec<String> = WEBSEARCH.iter().map(|s| s.to_string()).collect();
                let cur = self.a.websearch.clone().unwrap_or_else(|| "default".into());
                let next = cycle(&v, &cur, by);
                self.a.websearch = (next != "default").then_some(next);
            }
            RowId::Mcp(i) => {
                if let Some((n, _)) = self.mcp.get(i).cloned() {
                    if let Some(p) = self.a.mcp.iter().position(|m| *m == n) {
                        self.a.mcp.remove(p);
                        self.a.mcp_secrets.retain(|m| *m != n);
                    } else {
                        self.a.mcp.push(n);
                    }
                }
            }
            RowId::McpSecrets(i) => {
                if let Some((n, _)) = self.mcp.get(i).cloned() {
                    if let Some(p) = self.a.mcp_secrets.iter().position(|m| *m == n) {
                        self.a.mcp_secrets.remove(p);
                    } else {
                        self.a.mcp_secrets.push(n);
                    }
                }
            }
            RowId::Skill(i) => {
                if let Some(s) = self.skills.get(i).cloned() {
                    if let Some(p) = self.a.skills.iter().position(|m| *m == s) {
                        self.a.skills.remove(p);
                    } else {
                        self.a.skills.push(s);
                    }
                }
            }
            RowId::Signoff => self.a.git.signoff = !self.a.git.signoff,
            RowId::Sign => {
                self.sign = cycle(&self.sign_choices(), &self.sign, by);
                if self.sign == SignChoice::Subkey && self.keys.is_none() {
                    self.keys = Some(b.primaries());
                }
            }
            RowId::Primary => {
                if let Some(Ok(keys)) = &self.keys {
                    if !keys.is_empty() {
                        let fprs: Vec<String> = keys.iter().map(|k| k.fpr.clone()).collect();
                        self.primary = Some(match &self.primary {
                            // The first press picks the first key.
                            None => fprs[0].clone(),
                            Some(cur) => cycle(&fprs, cur, by),
                        });
                    }
                }
            }
            RowId::DeleteFile => self.delete_file = !self.delete_file,
            _ => {}
        }
    }

    /// The text a text row edits.
    fn text_mut(&mut self, id: RowId) -> Option<&mut String> {
        Some(match id {
            RowId::CredValue => &mut self.cred_text,
            RowId::NewDeny => &mut self.new_deny,
            RowId::Steps => &mut self.steps,
            RowId::Sandbox => &mut self.sandbox,
            RowId::ImportFile => &mut self.import_file,
            RowId::GitName => self.a.git.name.get_or_insert_with(String::new),
            RowId::GitEmail => self.a.git.email.get_or_insert_with(String::new),
            RowId::ProfName => self.profile_mut().name.get_or_insert_with(String::new),
            RowId::ProfEmail => self.profile_mut().email.get_or_insert_with(String::new),
            RowId::ProfKey => self.profile_mut().key.get_or_insert_with(String::new),
            RowId::ProfGnupg => self.profile_mut().gnupghome.get_or_insert_with(String::new),
            RowId::ProfProgram => self.profile_mut().program.get_or_insert_with(String::new),
            _ => return None,
        })
    }

    fn form_key(&mut self, k: KeyEvent, b: &dyn Backend) -> Action {
        let rows = self.rows();
        if rows.is_empty() {
            if key_is(&k, KeyCode::Enter) {
                return self.commit_form(b);
            }
            return Action::None;
        }
        self.row = self.row.min(rows.len() - 1);
        let r = rows[self.row].clone();
        match k.code {
            KeyCode::Up | KeyCode::Down => {
                self.row = if k.code == KeyCode::Up {
                    self.row.saturating_sub(1)
                } else {
                    (self.row + 1).min(rows.len() - 1)
                };
                // On another row: its value, selected (#451).
                self.select_prefilled();
            }
            KeyCode::Enter => {
                if r.id == RowId::NewDeny && !self.new_deny.trim().is_empty() {
                    self.add_deny();
                    return Action::None;
                }
                return self.commit_form(b);
            }
            KeyCode::Left | KeyCode::Right | KeyCode::Char(' ')
                if !matches!(r.kind, RowKind::Text { .. }) =>
            {
                let by = if k.code == KeyCode::Left { -1 } else { 1 };
                self.change(r.id, by, b);
                self.note.clear();
            }
            _ => {
                if let RowKind::Text { .. } = r.kind {
                    let mut selected = std::mem::take(&mut self.selected);
                    if let Some(t) = self.text_mut(r.id) {
                        if edit_field(t, &mut selected, &k) {
                            self.note.clear();
                        }
                    }
                } else {
                    self.selected = false;
                }
            }
        }
        // Rows come and go with the answers; keep the cursor on one.
        let n = self.rows().len();
        self.row = self.row.min(n.saturating_sub(1));
        Action::None
    }

    fn add_deny(&mut self) {
        let t = self.new_deny.trim().to_string();
        let Some((action, resource)) = t.split_once(char::is_whitespace) else {
            self.note =
                "a rule is an action and a pattern, such as: shell git reset --hard*".into();
            return;
        };
        let d = Deny {
            action: action.to_string(),
            resource: resource.trim().to_string(),
        };
        if d.resource.is_empty() || t.chars().any(char::is_control) {
            self.note = "a rule needs a pattern".into();
            return;
        }
        match self.deny.iter_mut().find(|(x, _)| *x == d) {
            Some(x) => x.1 = true,
            None => self.deny.push((d, true)),
        }
        self.new_deny.clear();
        self.note = "Added.".into();
    }

    fn commit_form(&mut self, b: &dyn Backend) -> Action {
        match self.screen {
            Screen::Credential | Screen::ClassifierSignIn => return self.commit_credential(b),
            Screen::Mode => self.go(b, Screen::Permissions),
            Screen::Permissions => {
                if !self.new_deny.trim().is_empty() {
                    self.add_deny();
                    if !self.new_deny.is_empty() {
                        return Action::None;
                    }
                }
                let steps = self.steps.trim();
                self.a.steps = if steps.is_empty() {
                    None
                } else {
                    match steps.parse::<u32>() {
                        Ok(n) if n >= 1 => Some(n),
                        _ => {
                            self.note = "the step limit is a number, at least 1".into();
                            return Action::None;
                        }
                    }
                };
                let mut write = Vec::new();
                for w in self
                    .sandbox
                    .split(',')
                    .map(str::trim)
                    .filter(|w| !w.is_empty())
                {
                    if !(w.starts_with('/') || w.starts_with("~/")) {
                        self.note = format!("{w} must be absolute or start with ~/");
                        return Action::None;
                    }
                    write.push(w.to_string());
                }
                self.a.sandbox_write = write;
                self.a.deny = self
                    .deny
                    .iter()
                    .filter(|(_, on)| *on)
                    .map(|(d, _)| d.clone())
                    .collect();
                for n in self.a.mcp_secrets.clone() {
                    if let Err(e) = self.secrets_available(b, &n) {
                        self.note = e;
                        return Action::None;
                    }
                }
                self.after_permissions(b);
            }
            Screen::Identity => {
                for v in [&mut self.a.git.name, &mut self.a.git.email] {
                    *v = v.as_deref().and_then(opt);
                }
                if let Signing::User { profile } = &mut self.a.signing {
                    for v in [
                        &mut profile.name,
                        &mut profile.email,
                        &mut profile.key,
                        &mut profile.gnupghome,
                        &mut profile.program,
                    ] {
                        *v = v.as_deref().and_then(opt);
                    }
                }
                match self.sign {
                    SignChoice::Subkey => {
                        if self.primary.is_none() {
                            self.note = "choose your key to make the subkey of (← →)".into();
                            return Action::None;
                        }
                        if let Some(e) = self.gpg_home_problem(b) {
                            self.note = e;
                            return Action::None;
                        }
                    }
                    SignChoice::Import => {
                        let p = expand(self.import_file.trim(), &b.home());
                        if let Some(e) = self.gpg_home_problem(b) {
                            self.note = e;
                            return Action::None;
                        }
                        if self.import_file.trim().is_empty() || !p.is_absolute() {
                            self.note = "give the key file's whole path (or ~/…)".into();
                            return Action::None;
                        }
                        if let Err(e) = b.key_file(&p) {
                            self.note = e;
                            return Action::None;
                        }
                    }
                    _ => {}
                }
                self.after_identity(b);
            }
            Screen::Tailbus => {
                if let Some(e) = self.tailbus_problem(b) {
                    self.note = e;
                    return Action::None;
                }
                self.go(b, Screen::Review);
            }
            _ => {}
        }
        Action::None
    }

    /// Why gpg couldn't use the agent's GPG home, if it couldn't.
    fn gpg_home_problem(&self, b: &dyn Backend) -> Option<String> {
        let l = Layout::new(&b.root(), &self.a.name).ok()?;
        (!super::save::gpg_home_fits(&l.gnupg())).then(|| {
            format!(
                "gpg can't use {} for its key: the path is too long for gpg's sockets here. Use you sign, or a shorter name.",
                shown(&l.gnupg(), &b.home())
            )
        })
    }

    /// Whether every secret MCP server `n` reads can be copied now.
    fn secrets_available(&self, b: &dyn Backend, n: &str) -> Result<(), String> {
        b.secrets_ok(n)
    }

    fn commit_credential(&mut self, b: &dyn Backend) -> Action {
        let token = matches!(self.method_kind(), Some(Kind::ClaudeToken { .. }));
        let from_config = self.source == Source::Config;
        let cred = match self.source {
            Source::Keep => Cred::Keep,
            Source::Skip | Source::Remove | Source::NoKey => Cred::None,
            Source::Config => match self.own_key.as_ref().and_then(|k| k.value.clone()) {
                Some(v) => Cred::Key(Secret(v)),
                None => {
                    self.note = "your telchar.json's key can't be read here".into();
                    return Action::None;
                }
            },
            Source::OAuth => Cred::OAuth(self.method_kind().unwrap_or(Kind::Device)),
            Source::SetupToken => {
                // No token is made for a copy Telchar can't use (D114):
                // its version is checked first, also when it was never
                // checked because a Ctrl-C ended that check (#368).
                if let Some(why) = b.claude().and_then(|f| b.claude_problem(&f)) {
                    self.note = why;
                    return Action::None;
                }
                return Action::SetupToken;
            }
            Source::Paste => {
                let v = self.cred_text.trim().to_string();
                if v.is_empty() {
                    // The key that failed its check: on with it anyway.
                    if let Some(c) = self.failed_cred.take() {
                        self.cred_text.clear();
                        self.credential_given(b, c);
                        return Action::None;
                    }
                    self.note = "paste it first".into();
                    return Action::None;
                }
                if token {
                    match b.check_token(&v) {
                        Ok(t) => Cred::Token(Secret(t)),
                        Err(e) => {
                            self.note = e;
                            return Action::None;
                        }
                    }
                } else {
                    Cred::Key(Secret(v))
                }
            }
            Source::EnvVar => {
                let name = self.cred_text.trim().trim_start_matches('$').to_string();
                let plain = !name.is_empty()
                    && !name.starts_with(|c: char| c.is_ascii_digit())
                    && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
                if !plain {
                    self.note = "type the variable's name, such as PROVIDER_API_KEY".into();
                    return Action::None;
                }
                match b.env(&name).filter(|v| !v.trim().is_empty()) {
                    Some(v) => {
                        let c = Cred::Key(Secret(v.trim().to_string()));
                        self.note = format!("Took the key from ${name} (not shown).");
                        c
                    }
                    None => {
                        self.note = format!("${name} isn't set here, or is empty");
                        return Action::None;
                    }
                }
            }
        };
        let main = !self.for_classifier();
        // A gateway's key is checked as it's given: its models are listed
        // with it (#404). When that fails, the step stays, says why, and
        // takes the key again; Enter with nothing pasted goes on with it.
        if main
            && matches!(cred, Cred::Key(_))
            && self.a.provider.as_deref() == Some(telchar_core::providers::bifrost::ID)
            && self.failed_cred.as_ref() != Some(&cred)
        {
            match b.models(&self.a, &cred) {
                Ok(m) => self.prefetched = Some(m),
                Err(e) => {
                    let e = shown_error(&e);
                    self.note = match self.source {
                        Source::Paste => format!(
                            "{e}. Paste the key again, or press Enter with nothing pasted to go on with this one."
                        ),
                        _ => format!(
                            "{e}. Choose another key, or press Enter again to go on with this one."
                        ),
                    };
                    if self.source == Source::Paste {
                        self.cred_text.clear();
                    }
                    self.failed_cred = Some(cred);
                    return Action::None;
                }
            }
        }
        self.cred_text.clear();
        self.failed_cred = None;
        self.credential_given(b, cred);
        if main {
            self.cred_from_config = from_config;
        }
        Action::None
    }

    /// The sign-in this screen asked is `cred`: on to the next screen.
    fn credential_given(&mut self, b: &dyn Backend, cred: Cred) {
        if self.for_classifier() {
            self.classifier_cred = cred;
            self.classifier_for = self.classifier_signin.as_ref().map(|(p, _)| p.clone());
            self.go(b, Screen::Identity);
        } else {
            self.cred = cred;
            self.cred_from_config = false;
            self.go(b, Screen::Model);
        }
    }

    /// `claude setup-token` ran: the token it printed, if any.
    pub fn token_made(&mut self, b: &dyn Backend, r: Result<Option<String>, String>) {
        match r {
            Ok(Some(t)) => match b.check_token(&t) {
                Ok(t) => self.credential_given(b, Cred::Token(Secret(t))),
                Err(e) => self.note = e,
            },
            Ok(None) => {
                self.source = Source::Paste;
                self.note =
                    "Telchar couldn't find the token in Claude Code's output: paste it.".into();
            }
            Err(e) => {
                self.source = Source::Paste;
                self.note = e;
            }
        }
    }

    /// Whether step 4 asks "How do you want to use Claude?" with the
    /// subscription selected: what [`crate::claude_setup::picked_in_wizard`]
    /// requires before an install.
    pub fn subscription_picked(&self) -> bool {
        self.screen == Screen::ClaudeChoice && self.cursor == 0
    }

    /// The API instead of a subscription: Anthropic's key entry.
    pub fn use_api(&mut self, b: &dyn Backend) {
        let Some(p) = self.providers.iter().find(|p| p.id == "anthropic").cloned() else {
            self.note = "Anthropic isn't offered here".into();
            return;
        };
        if self.a.provider.as_deref() != Some("anthropic") {
            self.a.provider = Some(p.id.clone());
            self.a.model = None;
            self.a.effort = None;
            self.a.claude_tools = None;
            self.cred = Cred::None;
            self.cred_from_config = false;
        }
        self.method = p
            .methods
            .iter()
            .position(|m| m.kind == Kind::Key)
            .unwrap_or(0);
        self.go(b, Screen::Credential);
    }

    /// What the agent's saved `PATH` needs so its service finds the
    /// `claude` Telchar uses, from the final provider: only for
    /// `claude-agent`, only an absolute folder holding a file named
    /// `claude`, and never a folder with a `:` (it can't go on `PATH`).
    pub fn claude_path(&self, b: &dyn Backend) -> ClaudePath {
        if self.a.provider.as_deref() != Some(telchar_core::providers::claude_agent::ID) {
            return ClaudePath::Fine;
        }
        let Some(found) = b.claude() else {
            return ClaudePath::Fine;
        };
        let (Some(dir), true) = (found.path.parent(), found.path.is_absolute()) else {
            return ClaudePath::Fine;
        };
        let home = b.home();
        if found.path.file_name().is_none_or(|n| n != "claude") {
            return ClaudePath::Note(format!(
                "Claude Code here is {}, not a file named claude, so the agent's service won't find it on PATH; set TELCHAR_CLAUDE_PATH for it",
                shown(&found.path, &home)
            ));
        }
        if dir.to_string_lossy().contains(':') {
            return ClaudePath::Note(format!(
                "Claude Code's folder {} has a ':' in its name, so it can't go on PATH",
                shown(dir, &home)
            ));
        }
        let path = self.a.path.clone().unwrap_or_default();
        if std::env::split_paths(&path).any(|d| d == dir) {
            return ClaudePath::Fine;
        }
        ClaudePath::Add(dir.to_path_buf())
    }

    /// Claude Code was installed for the subscription: the agent uses
    /// `claude-agent` with a Claude Code token (the default for headless
    /// agents, D114 Q4), from `token` (`claude setup-token` run after the
    /// install). Its saved `PATH` gets the copy's folder at the review
    /// ([`Wizard::claude_path`]).
    pub fn claude_installed(&mut self, b: &dyn Backend, token: Result<Option<String>, String>) {
        if self.go_to_claude_token(b) {
            self.token_made(b, token);
        }
    }

    /// Claude Code was installed for the subscription, but a Ctrl-C
    /// stopped before `claude setup-token` started (#368): the token's
    /// step, as after [`Wizard::claude_installed`], with no token yet and
    /// `note` (where Claude Code is, and how to make the token).
    pub fn claude_token_stopped(&mut self, b: &dyn Backend, note: String) {
        if self.go_to_claude_token(b) {
            self.note = note;
        }
    }

    /// The agent on `claude-agent`, at its Claude Code token step; false
    /// (with a note) when that provider isn't offered.
    fn go_to_claude_token(&mut self, b: &dyn Backend) -> bool {
        let id = telchar_core::providers::claude_agent::ID;
        let Some(p) = self.providers.iter().find(|p| p.id == id).cloned() else {
            self.note = "Claude Code is installed, but its provider isn't offered here".into();
            return false;
        };
        if self.a.provider.as_deref() != Some(id) {
            self.a.provider = Some(id.to_string());
            self.a.model = None;
            self.a.effort = None;
            self.a.base_url = None;
            self.a.api = None;
        }
        self.cred = Cred::None;
        self.cred_from_config = false;
        self.method = p
            .methods
            .iter()
            .position(|m| m.kind == Kind::ClaudeToken { create: true })
            .or_else(|| {
                p.methods
                    .iter()
                    .position(|m| matches!(m.kind, Kind::ClaudeToken { .. }))
            })
            .unwrap_or(0);
        // Esc from here goes back to the provider, not to the question
        // about installing.
        if self.screen == Screen::ClaudeChoice {
            if self.history.last() == Some(&Screen::Provider) {
                self.history.pop();
            }
            self.screen = Screen::Provider;
        }
        self.go(b, Screen::Credential);
        true
    }

    /// The plan the review screen saves, checked.
    pub fn plan(&self, b: &dyn Backend) -> Result<Plan, String> {
        if let Some(e) = self.tailbus_problem(b) {
            return Err(e);
        }
        let mut a = self.a.clone();
        if a.asks == Asks::AutoMode {
            if let agents::Classifier::Refused(why) = b.classifier(&a).classifier {
                return Err(why);
            }
        }
        if a.provider.as_deref() == Some(telchar_core::providers::claude_agent::ID) {
            if let Some(why) = b.claude().and_then(|f| b.claude_problem(&f)) {
                return Err(why);
            }
        }
        if let ClaudePath::Add(dir) = self.claude_path(b) {
            let path = a.path.clone().unwrap_or_default();
            a.path = Some(if path.is_empty() {
                dir.display().to_string()
            } else {
                format!("{path}:{}", dir.display())
            });
        }
        let sign = match self.sign {
            SignChoice::Keep => SignPlan::Keep,
            SignChoice::YouSign => SignPlan::YouSign,
            SignChoice::Subkey => SignPlan::Subkey {
                primary: self
                    .primary
                    .clone()
                    .ok_or("no key chosen to make the subkey of")?,
            },
            SignChoice::Import => SignPlan::Import {
                file: expand(self.import_file.trim(), &b.home()),
                delete: self.delete_file,
            },
        };
        match self.sign {
            SignChoice::Keep => {
                a.signing = Signing::Agent {
                    subkey: self.had_key.clone().unwrap_or_default(),
                }
            }
            SignChoice::YouSign => {
                if !matches!(a.signing, Signing::User { .. }) {
                    a.signing = Signing::default();
                }
            }
            // The key's fingerprint is known once it's made.
            _ => a.signing = Signing::default(),
        }
        let (a, classifier) = self.with_classifier(b, a);
        let removes = super::save::removals(
            &a,
            classifier.as_ref(),
            self.had_classifier.as_deref(),
            &|p| b.has_login(&a.name, p),
        );
        a.check(&b.root(), &[b.home()])?;
        Ok(Plan {
            mode: self.mode,
            answers: a,
            cred: self.main_cred(b).0,
            sign,
            prune: self.prune.clone(),
            classifier,
            removes,
        })
    }

    /// What the review says of the user's entry for the agent's provider
    /// (#274): its key, when the agent's config would lose it and it
    /// isn't saved in the agent's store; and what of the entry isn't
    /// copied.
    fn own_key_lines(&self, b: &dyn Backend, cred: &Cred, from_config: bool) -> Vec<String> {
        let mut out = Vec::new();
        let Some(p) = self.a.provider.as_deref() else {
            return out;
        };
        let has = b.has_login(&self.a.name, p);
        if let Some(k) = self.own_key.as_ref().filter(|_| !from_config) {
            let signed_in = match cred {
                Cred::Keep => has,
                Cred::None => false,
                _ => true,
            };
            if !signed_in {
                let s = &k.setting;
                let why = match (&k.from, &k.value) {
                    (agents::KeyRef::Env(v), None) => format!(
                        "its config reads ${v} from its service's environment instead, and ${v} isn't set here, so nothing was saved for it"
                    ),
                    (_, None) => "and it couldn't be read here, so nothing was saved for it: sign it in at step 4".to_string(),
                    (agents::KeyRef::Env(v), Some(_)) => format!(
                        "its config reads ${v} from its service's environment instead, as yours does; your shell's value isn't saved in its store unless you choose so at step 4"
                    ),
                    (_, Some(_)) => "you chose not to save it in its store, so it has no key for it".to_string(),
                };
                out.push(format!(
                    "Its key       your telchar.json's settings.{s} for {p} isn't copied into its config any more: {why}"
                ));
            }
        }
        let Some(copy) = b.own_copy(p) else {
            return out;
        };
        if !copy.credentials.is_empty() {
            out.push(format!(
                "Its key       not copied, as each may hold a key: {}. If {p} needs one, its key must come from its own sign-in: sign it in at step 4, and for a header of its own set apiKeyHeader in your telchar.json",
                copy.credentials.join(", ")
            ));
        }
        if !copy.headers.is_empty() {
            out.push(format!(
                "Headers       copied from your entry for {p} (their names don't look secret): {}",
                copy.headers.join(", ")
            ));
        }
        if !copy.left_out.is_empty() {
            out.push(format!(
                "Not copied    from your entry for {p}: {} (keys, secret-looking headers and query parameters stay out of its config; its key comes from its own sign-in)",
                copy.left_out.join(", ")
            ));
        }
        out
    }

    /// The review screen's lines: the answers, the files, the command.
    pub fn review(&self, b: &dyn Backend) -> Vec<String> {
        let a = &self.a;
        let home = b.home();
        let root = b.root();
        let Ok(layout) = Layout::new(&root, &a.name) else {
            return vec!["(no valid name)".into()];
        };
        let mut out = Vec::new();
        let yes = |v: bool| if v { "yes" } else { "no" };
        // Answers from an answers file that let it do more, or copy
        // secrets: shown first, to check (#404).
        let given = self.file_consents();
        if !given.is_empty() {
            out.push("From the answers file, check these:".into());
            for g in given {
                out.push(format!("  ! {g}"));
            }
            out.push(String::new());
        }
        out.push(format!("Name          {}", a.name));
        out.push(format!("Folder        {}", shown(&layout.dir(), &home)));
        if a.repositories.is_empty() {
            out.push("Works in      its own workspace, one request at a time".into());
        } else {
            out.push("Works in      worktrees of these repositories:".into());
            for r in &a.repositories {
                let default = if a.default_repository.as_deref() == Some(r.name.as_str()) {
                    ", the default"
                } else {
                    ""
                };
                out.push(format!(
                    "  {}  {}{default}; worktrees in {}",
                    r.name,
                    shown(&r.path, &home),
                    shown(&layout.repo_worktrees(&r.name), &home)
                ));
            }
            out.push(format!("Requests at once {}", a.limit()));
            if !self.repo_files.is_empty() {
                out.push("Per-repo config (yours, copied for it; it can only tighten):".into());
                for (i, (repo, file, on)) in self.repo_files.iter().enumerate() {
                    let mark = if *on { "[x]" } else { "[ ]" };
                    let here = if i == self.cursor { ">" } else { " " };
                    out.push(format!("{here} {mark} {repo}: {file}"));
                }
            }
            for (repo, wt) in &self.prune {
                out.push(format!(
                    "Removed       the clean worktree {} of {}",
                    shown(wt, &home),
                    shown(repo, &home)
                ));
            }
        }
        out.push(format!(
            "Model         {}",
            a.model_spec().unwrap_or_else(|| "Telchar's default".into())
        ));
        // A typed id the provider couldn't be asked about: said plainly,
        // with the id in full (#451).
        if let (Some(why), Some(m)) = (self.model_unchecked(), &a.model) {
            out.push(format!(
                "  ! NOT CHECKED: Telchar couldn't check that the provider takes the id {} ({why}). If it doesn't, every request fails: the test request after saving tells.",
                crate::render::safe(m)
            ));
        }
        if let Some(u) = &a.base_url {
            out.push(format!("Gateway       {u}"));
        }
        if let Some(r) = &a.api {
            out.push(format!("API route     {r}"));
        }
        let (cred, from_config) = self.main_cred(b);
        match (&self.own_key, from_config) {
            (Some(k), true) => out.push(format!(
                "Sign-in       the key your telchar.json gives it ({}, not shown), saved in its own auth store: its config holds no key",
                Self::own_key_where(k)
            )),
            _ => out.push(format!("Sign-in       {}", cred.describe())),
        }
        out.extend(self.own_key_lines(b, &cred, from_config));
        match self.claude_path(b) {
            ClaudePath::Add(d) => out.push(format!(
                "PATH          adds {}, where Claude Code is, to its saved PATH",
                shown(&d, &home)
            )),
            ClaudePath::Note(why) => out.push(format!("PATH          not changed: {why}")),
            ClaudePath::Fine => {}
        }
        out.push(format!(
            "Agent         {}{}",
            a.agent.clone().unwrap_or_else(|| "build".into()),
            if a.read_only { ", read-only" } else { "" }
        ));
        if let Some(t) = a.claude_tools {
            out.push(format!(
                "Tools         {}",
                match t {
                    ClaudeTools::Claude => "Claude Code's own",
                    ClaudeTools::Telchar => "Telchar's",
                }
            ));
        }
        out.push(format!(
            "Asks          {}",
            match a.asks {
                Asks::Sender => "go to the session that sent the request".to_string(),
                Asks::Auto =>
                    format!("approved unless a rule denies them, with no checks. {AUTO_WARNING}"),
                Asks::AutoMode => format!("auto mode. {}", self.auto_mode_hint()),
            }
        ));
        let here = self.here(b);
        if self.a.tailbus || here.is_some() {
            out.push(format!(
                "Tailbus       {}",
                match (&here, self.a.tailbus) {
                    (Some(h), true) => format!(
                        "also on tailbus as {}: any peer on your tailnet can send it work and answer its asks",
                        h.address(&a.name)
                    ),
                    (None, true) => format!(
                        "also on tailbus as {}@this machine (tailbus isn't running here now): any peer on your tailnet can send it work and answer its asks",
                        a.name
                    ),
                    (_, false) => "off: the local bus only".to_string(),
                }
            ));
        }
        out.extend(self.classifier_lines(b));
        for (p, why) in self.classifier_dropped(b) {
            out.push(format!("Removed       its sign-in for {p}: {}", why.why()));
        }
        let deny: Vec<String> = self
            .deny
            .iter()
            .filter(|(_, on)| *on)
            .map(|(d, _)| format!("{} {}", d.action, d.resource))
            .collect();
        out.push(format!(
            "Never         {}",
            if deny.is_empty() {
                "(no deny rules)".into()
            } else {
                deny.join("; ")
            }
        ));
        out.push(format!(
            "Step limit    {}",
            a.steps
                .map(|n| n.to_string())
                .unwrap_or_else(|| "Telchar's".into())
        ));
        out.push(format!(
            "Web search    {}",
            a.websearch
                .clone()
                .unwrap_or_else(|| "Telchar's default".into())
        ));
        if !a.sandbox_write.is_empty() {
            out.push(format!("Writes also   {}", a.sandbox_write.join(", ")));
        }
        if !a.mcp.is_empty() {
            out.push(format!("MCP servers   {}", a.mcp.join(", ")));
        }
        if !a.mcp_secrets.is_empty() {
            out.push(format!("  secrets of  {} copied", a.mcp_secrets.join(", ")));
        }
        if !a.skills.is_empty() {
            out.push(format!("Skills        {}", a.skills.join(", ")));
        }
        out.push(format!(
            "Git           {} <{}>, sign-off {}",
            a.git.name.clone().unwrap_or_else(|| "(none)".into()),
            a.git.email.clone().unwrap_or_default(),
            yes(a.git.signoff)
        ));
        out.push(format!(
            "Signing       {}",
            match self.sign {
                SignChoice::Keep =>
                    format!("its own key {}", self.had_key.clone().unwrap_or_default()),
                SignChoice::YouSign => {
                    let p = match &a.signing {
                        Signing::User { profile } => profile.clone(),
                        _ => Profile::default(),
                    };
                    format!(
                        "unsigned, you sign as {} <{}>{}",
                        p.name.unwrap_or_else(|| "your git name".into()),
                        p.email.unwrap_or_else(|| "your git email".into()),
                        p.key.map(|k| format!(" with {k}")).unwrap_or_default()
                    )
                }
                SignChoice::Subkey => format!(
                    "a new subkey of {}, checked with a signed test commit",
                    self.primary.clone().unwrap_or_default()
                ),
                SignChoice::Import => format!(
                    "the key in {}{}, checked with a signed test commit",
                    self.import_file.trim(),
                    if self.delete_file {
                        " (the file is removed after)"
                    } else {
                        ""
                    }
                ),
            }
        ));
        out.push(String::new());
        out.push("Files it writes:".into());
        if let Ok(p) = self.plan(b) {
            for f in super::save::files(&p, &layout, &b.places()) {
                out.push(format!("  {}", shown(Path::new(&f), &home)));
            }
        }
        out.push(String::new());
        let l = agents::launch(a, &layout, &b.user_dirs());
        out.push(format!(
            "Its login service runs `telchar {} {}`, which runs:",
            agents::CHILD_ARG,
            a.name
        ));
        out.push(format!("  telchar {}", l.args().join(" ")));
        out.push(format!("  in {}", shown(&l.cwd, &home)));
        out
    }

    /// The answers an answers file gave that bear on what the agent may
    /// do or copy (#404): its asks, read-only, more folders to write, and
    /// MCP secrets copied. Empty when not from a file.
    pub fn file_consents(&self) -> Vec<String> {
        let Some(f) = &self.from_file else {
            return Vec::new();
        };
        let mut v = Vec::new();
        if f.asks != Asks::default() {
            v.push(format!("asks: {}", asks_label(f.asks)));
        }
        if f.read_only {
            v.push("read-only: on".into());
        }
        if f.tailbus {
            v.push(
                "also on tailbus: any peer on your tailnet can send it work and answer its asks"
                    .into(),
            );
        }
        if !f.sandbox_write.is_empty() {
            v.push(format!(
                "more folders it may write: {}",
                f.sandbox_write.join(", ")
            ));
        }
        if !f.mcp_secrets.is_empty() {
            v.push(format!(
                "MCP servers whose secrets are copied into its folder: {}",
                f.mcp_secrets.join(", ")
            ));
        }
        v
    }

    /// Saved, and its test request failed (#405).
    pub fn failed_test(&self) -> bool {
        self.outcome
            .as_ref()
            .is_some_and(|o| o.saved.is_ok() && matches!(o.answer, Some(Err(_))))
    }

    /// Back from the done screen to the provider step, the agent saved:
    /// changing it from there, its answers on each screen (#405).
    fn back_to_provider(&mut self, b: &dyn Backend) {
        self.mode = Mode::Update;
        self.cred = Cred::Keep;
        self.cred_from_config = false;
        self.start = self.a.clone();
        self.outcome = None;
        self.history = vec![Screen::Name, Screen::Folder, Screen::Repository];
        self.enter(b, Screen::Provider);
    }

    /// Its service was started after all (or why not).
    pub fn service_started(&mut self, r: Result<(), String>) {
        if let Some(o) = &mut self.outcome {
            o.stop = r.is_err().then_some(Ok(()));
        }
        self.note = match r {
            Ok(()) => "Started its service.".into(),
            Err(e) => format!("Couldn't start its service: {e}"),
        };
    }

    /// Saving (and the test request) came to `o`.
    pub fn finished(&mut self, b: &dyn Backend, o: Outcome) {
        // Saved: the draft has served (#404). Not saved: it's kept.
        if o.saved.is_ok() {
            b.drop_draft(&self.a.name);
            self.drafted = None;
        } else {
            self.keep_draft(b);
        }
        self.outcome = Some(o);
        self.history.clear();
        self.screen = Screen::Done;
        self.note.clear();
    }

    /// Every line the wizard shows.
    pub fn lines(&self, b: &dyn Backend) -> Vec<Line<'static>> {
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let dim = Style::default().add_modifier(Modifier::DIM);
        let rev = Style::default().add_modifier(Modifier::REVERSED);
        // A pre-filled value, selected: typing replaces it (#451).
        let field = |v: &str| {
            if self.selected && !v.is_empty() {
                Span::styled(v.to_string(), rev)
            } else {
                Span::raw(v.to_string())
            }
        };
        let mut out: Vec<Line<'static>> = Vec::new();
        let what = match self.mode {
            Mode::New => "a new headless agent".to_string(),
            Mode::Update => format!("changing {}", self.a.name),
        };
        out.push(Line::from(vec![
            Span::styled("Telchar headless", bold),
            Span::styled(format!("  {what}"), dim),
        ]));
        let (step, steps) = self.step();
        out.push(Line::from(vec![Span::styled(
            format!("Step {step} of {steps}: {}", self.screen.title()),
            bold,
        )]));
        out.push(Line::from(""));
        let plain = |s: String| Line::from(s);
        match self.screen {
            Screen::Name => {
                out.push(plain(
                    "Its name on the local bus: lowercase letters, digits and single dashes, starting with a letter.".into(),
                ));
                if self.mode == Mode::Update {
                    out.push(Line::styled(
                        "An agent's name can't change.".to_string(),
                        dim,
                    ));
                }
                out.push(Line::from(vec![
                    Span::styled("Name: ", bold),
                    field(&self.input),
                ]));
            }
            Screen::Folder => {
                let root = b.root();
                let home = b.home();
                if let Ok(l) = Layout::new(&root, &self.a.name) {
                    out.push(plain(format!(
                        "Everything about it lives in {}, readable only by you:",
                        shown(&l.dir(), &home)
                    )));
                    for (p, what) in [
                        (
                            "home/",
                            "its HOME: config, auth, sessions, git config, GPG home",
                        ),
                        ("secrets/", "keys kept for it"),
                        ("workspace/", "where it works with no repositories"),
                        (
                            "worktrees/",
                            "git worktrees of its repositories, one per task, in a folder per repository",
                        ),
                        ("agent.log", "its service's output"),
                    ] {
                        out.push(plain(format!("  {p:<12}{what}")));
                    }
                }
            }
            Screen::Repository => {
                let home = b.home();
                out.push(Line::styled(
                    "Where it works: repositories (each request names one)".to_string(),
                    bold,
                ));
                out.push(plain(
                    "It works in a git worktree per task, on a branch of its own. With none, it works in its own workspace, one request at a time.".into(),
                ));
                out.push(Line::from(""));
                if self.a.repositories.is_empty() {
                    out.push(Line::styled("  (none: its own workspace)".to_string(), dim));
                }
                let width = self
                    .a
                    .repositories
                    .iter()
                    .map(|r| r.name.chars().count())
                    .max()
                    .unwrap_or(0);
                for (i, r) in self.a.repositories.iter().enumerate() {
                    let default = self.a.default_repository.as_deref() == Some(r.name.as_str());
                    let s = format!(
                        "  {} {:<width$}  {}{}",
                        if default { "*" } else { " " },
                        r.name,
                        shown(&r.path, &home),
                        if default { "   default" } else { "" },
                    );
                    out.push(if i == self.cursor && self.repo_mode == RepoMode::List {
                        Line::styled(s, rev)
                    } else {
                        Line::from(s)
                    });
                }
                if !self.a.repositories.is_empty() {
                    out.push(Line::from(""));
                    out.push(plain(format!("  Requests at once: {}", self.a.limit())));
                }
                match &self.repo_mode {
                    RepoMode::List => {}
                    RepoMode::Path => {
                        out.push(Line::from(""));
                        out.push(Line::from(vec![
                            Span::styled("Add the repository at: ", bold),
                            field(&self.input),
                        ]));
                        if !self.offered.is_empty() {
                            out.push(Line::styled(self.offered.join("  "), dim));
                        }
                    }
                    RepoMode::Name(p) => {
                        out.push(Line::from(""));
                        out.push(plain(format!(
                            "Its name, which requests use and its worktrees' folder is called (it can't change later): {}",
                            shown(p, &home)
                        )));
                        out.push(Line::from(vec![
                            Span::styled("Name: ", bold),
                            field(&self.input),
                        ]));
                    }
                    RepoMode::Parallel => {
                        out.push(Line::from(""));
                        out.push(Line::from(vec![
                            Span::styled(
                                format!("Requests at once (1 to {}): ", agents::PARALLEL_MAX),
                                bold,
                            ),
                            field(&self.input),
                        ]));
                    }
                    RepoMode::Remove { name, worktrees } => {
                        out.push(Line::from(""));
                        out.push(Line::styled(
                            format!("{name} has worktrees under the agent's folder:"),
                            bold,
                        ));
                        for w in worktrees {
                            out.push(plain(format!(
                                "  {}  {}{}{}",
                                w.branch.clone().unwrap_or_else(|| "(no branch)".into()),
                                shown(&w.path, &home),
                                if w.unsigned { ", unsigned" } else { "" },
                                if w.clean { "" } else { ", has changes" },
                            )));
                        }
                        out.push(plain(
                            "No branch is ever deleted: they're in your repository.".into(),
                        ));
                    }
                }
            }
            Screen::BaseUrl => {
                out.push(plain(
                    "The Bifrost gateway's URL (http://HOST:PORT).".into(),
                ));
                out.push(Line::from(vec![
                    Span::styled("URL: ", bold),
                    field(&self.input),
                ]));
            }
            Screen::Provider => {
                out.push(Line::from(vec![
                    Span::styled("Which provider? ", bold),
                    field(&self.filter),
                ]));
                let shown = self.shown_providers();
                let start = self.cursor.saturating_sub(14);
                for (i, p) in shown.iter().enumerate().skip(start).take(15) {
                    let tag = if p.untested {
                        format!(" · {}", telchar_core::providers::verified::TAG)
                    } else {
                        String::new()
                    };
                    let s = format!("  {:<28}{}{tag}", p.id, p.name);
                    out.push(if i == self.cursor {
                        Line::styled(s, rev)
                    } else {
                        Line::from(s)
                    });
                }
            }
            Screen::ClaudeChoice => {
                out.push(Line::styled(
                    crate::claude_setup::CHOICE_TITLE.to_string(),
                    bold,
                ));
                out.push(Line::from(
                    "Claude Code isn't installed here. A subscription needs it; the agent then signs in with a Claude Code token.",
                ));
                out.push(Line::from(""));
                for (i, (label, detail)) in CLAUDE_ROWS.iter().enumerate() {
                    let s = format!("  {label:<30}{detail}");
                    out.push(if i == self.cursor {
                        Line::styled(s, rev)
                    } else {
                        Line::from(s)
                    });
                }
            }
            Screen::Method => {
                out.push(Line::styled("How should it sign in?".to_string(), bold));
                if let Some(p) = self.provider() {
                    for (i, m) in p.methods.iter().enumerate() {
                        let s = format!("  {}", m.label);
                        out.push(if i == self.cursor {
                            Line::styled(s, rev)
                        } else {
                            Line::from(s)
                        });
                    }
                }
            }
            Screen::ClassifierMethod => {
                for l in self.classifier_intro() {
                    out.push(plain(l));
                }
                out.push(Line::from(""));
                out.push(Line::styled(
                    "How should it sign in for the classifier?".to_string(),
                    bold,
                ));
                let labels: Vec<String> = self
                    .classifier_choices()
                    .into_iter()
                    .map(|c| match c {
                        ClassifierChoice::Keep => Source::Keep.label().to_string(),
                        ClassifierChoice::Way(i) => {
                            let l = self
                                .signin_row()
                                .and_then(|p| p.methods.get(i))
                                .map(|m| m.label.clone())
                                .unwrap_or_default();
                            if self.classifier_has {
                                format!("replace it: {l}")
                            } else {
                                l
                            }
                        }
                        ClassifierChoice::Remove => self.source_label(Source::Remove),
                        ClassifierChoice::Skip => Source::Skip.label().to_string(),
                    })
                    .collect();
                for (i, l) in labels.iter().enumerate() {
                    let s = format!("  {l}");
                    out.push(if i == self.cursor {
                        Line::styled(s, rev)
                    } else {
                        Line::from(s)
                    });
                }
            }
            Screen::Model if self.list_failed.is_some() && !self.typing_id => {
                out.push(Line::styled(
                    "Telchar couldn't list the models:".to_string(),
                    bold,
                ));
                out.push(Line::from(format!(
                    "  {}",
                    self.list_failed.clone().unwrap_or_default()
                )));
                out.push(Line::from(""));
                for (i, c) in self.list_choices().iter().enumerate() {
                    let s = format!("  {}", c.label());
                    out.push(if i == self.cursor {
                        Line::styled(s, rev)
                    } else {
                        Line::from(s)
                    });
                }
            }
            Screen::Model => {
                if let Some(why) = &self.list_failed {
                    out.push(Line::styled(format!("The list failed: {why}"), dim));
                }
                out.push(Line::from(vec![
                    Span::styled("Which model? (newest first) ", bold),
                    field(&self.filter),
                ]));
                let shown = self.shown_models();
                let start = self.cursor.saturating_sub(14);
                for (i, m) in shown.iter().enumerate().skip(start).take(15) {
                    let s = format!("  {:<40}{}", m.id, m.detail);
                    out.push(if i == self.cursor {
                        Line::styled(s, rev)
                    } else {
                        Line::from(s)
                    });
                }
            }
            Screen::Route => {
                let any = self.routes.iter().any(|(_, r)| r.is_ok());
                out.push(Line::styled(
                    if any {
                        "The gateway answered a small request on more than one API route: which should the agent use?".to_string()
                    } else {
                        "The gateway answered a small request on none of its API routes: the agent's requests would fail. Esc goes back to change the key or the model; or choose one to use anyway.".to_string()
                    },
                    bold,
                ));
                for (i, (name, r)) in self.routes.iter().enumerate() {
                    let s = match r {
                        Ok(said) => format!("  {name:<10}{}", shown_error(said)),
                        Err(e) => format!("  {name:<10}failed: {}", shown_error(e)),
                    };
                    out.push(if i == self.cursor {
                        Line::styled(s, rev)
                    } else {
                        Line::from(s)
                    });
                }
            }
            Screen::Effort => {
                out.push(Line::styled(
                    format!(
                        "Which effort for {}?",
                        self.a.model.clone().unwrap_or_default()
                    ),
                    bold,
                ));
                let mut all = vec!["default (the provider's own)".to_string()];
                all.extend(self.efforts.iter().cloned());
                for (i, e) in all.iter().enumerate() {
                    let s = format!("  {e}");
                    out.push(if i == self.cursor {
                        Line::styled(s, rev)
                    } else {
                        Line::from(s)
                    });
                }
            }
            Screen::Credential
            | Screen::ClassifierSignIn
            | Screen::Mode
            | Screen::Permissions
            | Screen::Identity
            | Screen::Tailbus => {
                if self.screen == Screen::Tailbus {
                    out.push(plain(
                        "tailbus is running here. It can put this agent on tailbus too, so agents on other machines can send it work directly (D126).".to_string(),
                    ));
                    out.push(plain(TAILBUS_HINT.to_string()));
                    // On: what to do about tailbus's handoff limit, unless
                    // it's exempt already (#505).
                    if let Some(advice) = self
                        .tailbus_here
                        .as_ref()
                        .filter(|_| self.a.tailbus)
                        .and_then(|h| h.exempt_advice(&self.a.name))
                    {
                        out.push(plain(advice));
                    }
                    out.push(plain(String::new()));
                }
                if self.screen == Screen::ClassifierSignIn {
                    for l in self.classifier_intro() {
                        out.push(plain(l));
                    }
                }
                if self.screen == Screen::Credential || self.screen == Screen::ClassifierSignIn {
                    if let Some(p) = self.signin_row() {
                        let what = if self.for_classifier() {
                            "the agent's classifier"
                        } else {
                            "the agent"
                        };
                        let mut s = format!("How {} signs in for {what} alone.", p.name);
                        if let Some(page) = &p.key_page {
                            s.push_str(&format!(" Keys are made at {page}."));
                        }
                        out.push(plain(s));
                    }
                }
                if self.screen == Screen::Credential
                    && self.config_key_offered()
                    && !self.own_key_from_env()
                {
                    if let Some(k) = &self.own_key {
                        out.push(plain(format!(
                            "Your telchar.json gives {} a key, {}. The agent's config doesn't copy keys: save it in the agent's own auth store, and it signs in with it.",
                            self.a.provider.clone().unwrap_or_default(),
                            Self::own_key_where(k)
                        )));
                    }
                }
                if self.screen == Screen::Credential
                    && self.config_key_offered()
                    && self.own_key_from_env()
                {
                    if let Some(agents::ConfigKey {
                        from: agents::KeyRef::Env(v),
                        ..
                    }) = &self.own_key
                    {
                        out.push(plain(format!(
                            "Your telchar.json reads {}'s key from ${v}: the agent's config reads ${v} from its service's environment the same way. Saving your shell's current value in its own store is a choice below.",
                            self.a.provider.clone().unwrap_or_default()
                        )));
                    }
                }
                let rows = self.rows();
                let start = self.row.saturating_sub(16);
                for (i, r) in rows.iter().enumerate().skip(start).take(18) {
                    let value = match &r.kind {
                        RowKind::Toggle(on) => (if *on { "[x]" } else { "[ ]" }).to_string(),
                        RowKind::Cycle(v) => format!("< {v} >"),
                        RowKind::Text { value, masked } => {
                            if *masked && !value.is_empty() {
                                format!("({} characters, not shown)", value.chars().count())
                            } else {
                                value.clone()
                            }
                        }
                    };
                    let chosen = i == self.row && self.selected && !value.is_empty();
                    let mut spans = vec![
                        Span::raw(format!("  {:<34}", r.label)),
                        if chosen {
                            // Selected on a highlighted row: underlined.
                            Span::styled(value, Style::default().add_modifier(Modifier::UNDERLINED))
                        } else {
                            Span::raw(value)
                        },
                    ];
                    if !r.hint.is_empty() && i == self.row {
                        spans.push(Span::styled(format!("   {}", r.hint), dim));
                    }
                    let line = Line::from(spans);
                    out.push(if i == self.row { line.style(rev) } else { line });
                }
            }
            Screen::Review => {
                for l in self.review(b) {
                    out.push(plain(l));
                }
            }
            Screen::Done => {
                if let Some(o) = &self.outcome {
                    match &o.saved {
                        Ok(notes) => {
                            out.push(Line::styled(
                                match &o.stop {
                                    Some(Ok(())) => format!("Saved {}, but its test request failed: its service is stopped (until you start it, or your next login).", self.a.name),
                                    Some(Err(e)) => format!("Saved {}, but its test request failed, and stopping its service failed too ({e}): it may still be running.", self.a.name),
                                    None => format!("Saved {}, and started its service.", self.a.name),
                                },
                                bold,
                            ));
                            for n in notes {
                                out.push(plain(n.clone()));
                            }
                        }
                        Err(e) => {
                            out.push(Line::styled("It wasn't saved:".to_string(), bold));
                            for l in e.lines() {
                                out.push(plain(format!("  {l}")));
                            }
                        }
                    }
                    match &o.answer {
                        Some(Ok(ans)) => {
                            out.push(Line::from(""));
                            out.push(Line::styled(
                                "It answered the test request:".to_string(),
                                bold,
                            ));
                            for l in ans.lines().take(20) {
                                out.push(plain(format!("  {}", crate::render::safe(l))));
                            }
                        }
                        Some(Err(e)) => {
                            out.push(Line::from(""));
                            out.push(Line::styled(
                                "The test request FAILED: the agent can't work like this."
                                    .to_string(),
                                bold,
                            ));
                            for l in e.lines().take(20) {
                                out.push(plain(format!("  {}", crate::render::safe(l))));
                            }
                        }
                        None => {}
                    }
                    if !o.log.is_empty() {
                        out.push(Line::from(""));
                        out.push(Line::styled("The end of its log:".to_string(), bold));
                        for l in o.log.lines() {
                            out.push(Line::styled(format!("  {l}"), dim));
                        }
                    }
                }
            }
        }
        out.push(Line::from(""));
        if let Some(d) = &self.offer {
            out.push(Line::from(offer_text(d)));
        } else if !self.note.is_empty() {
            out.push(Line::from(self.note.clone()));
        }
        let keys = match self.screen {
            Screen::Name | Screen::BaseUrl => "Enter next  Esc back",
            Screen::Repository => match self.repo_mode {
                RepoMode::List => {
                    "a add  d remove  * default  p requests at once  ↑↓ move  Enter next  Esc back"
                }
                RepoMode::Path => "Tab completes  Enter next  Esc back to the list",
                RepoMode::Name(_) | RepoMode::Parallel => "Enter saves it  Esc back to the list",
                RepoMode::Remove { .. } => {
                    "k keep the worktrees  c remove the clean, signed ones  n don't remove it"
                }
            },
            Screen::Folder => "Enter next  Esc back",
            Screen::Provider | Screen::Model => "type to filter  ↑↓ move  Enter choose  Esc back",
            Screen::Method
            | Screen::ClassifierMethod
            | Screen::Route
            | Screen::Effort
            | Screen::ClaudeChoice => {
                "↑↓ move  Enter choose  Esc back"
            }
            Screen::Credential
            | Screen::ClassifierSignIn
            | Screen::Mode
            | Screen::Permissions
            | Screen::Identity
            | Screen::Tailbus => {
                "↑↓ move  Space or ← → change  type to edit  Enter next  Esc back"
            }
            Screen::Review if !self.repo_files.is_empty() => {
                "Enter saves it, installs and starts its service  ↑↓ Space leave a per-repo file out  Esc back"
            }
            Screen::Review => "Enter saves it, installs and starts its service  Esc back",
            Screen::Done if self.failed_test() => {
                if self.outcome.as_ref().is_some_and(Outcome::stopped) {
                    "b back to the provider step  s start its service anyway  Enter or Esc leave it stopped"
                } else {
                    "b back to the provider step  Enter or Esc to go on"
                }
            }
            Screen::Done => "Enter or Esc to go on",
        };
        let keys = if self.offer.is_some() {
            "y resume the draft  n start afresh"
        } else if self.leaving {
            "y leave  any other key stays"
        } else if self.screen == Screen::Model && self.list_failed.is_some() {
            if self.typing_id {
                "type the model's id  Enter choose  Esc back to the choices"
            } else {
                "↑↓ move  Enter choose  Esc back"
            }
        } else {
            keys
        };
        let keys = if self.selected && self.offer.is_none() && !self.leaving {
            format!("typing replaces the selected value  → edits it  {keys}")
        } else {
            keys.to_string()
        };
        out.push(Line::styled(keys, dim));
        out
    }

    pub fn draw(&self, f: &mut Frame, b: &dyn Backend) {
        let p = Paragraph::new(self.lines(b)).wrap(ratatui::widgets::Wrap { trim: false });
        f.render_widget(p, f.area());
    }
}

/// What the model step says when `check` refuses `model` (#451), from an
/// answers file (`from_file`) or typed; `None` when it doesn't.
pub fn refusal(check: &ModelCheck, model: &str, from_file: bool) -> Option<String> {
    let model = crate::render::safe(model);
    match check {
        ModelCheck::Refused(why) if from_file => Some(format!(
            "The provider refused the answers file's model {model}: {}. Choose or type another.",
            shown_error(why)
        )),
        ModelCheck::Refused(why) => Some(format!(
            "The provider refused {model}: {}. Check the id; typing replaces it.",
            shown_error(why)
        )),
        ModelCheck::KeyRefused(why) => Some(format!(
            "The provider refused the key, not the model ({}): re-enter the key (Esc back to the key step), then choose the model again.",
            shown_error(why)
        )),
        _ => None,
    }
}

/// A gateway's error text as the wizard shows it: without control
/// characters or escapes, and cut short (#404).
pub fn shown_error(e: &str) -> String {
    let cut: String = e.chars().take(600).collect();
    crate::render::safe(&cut)
}

/// What the wizard says when it offers draft `d` (#404).
pub fn offer_text(d: &Draft) -> String {
    let stale = if d.stale {
        " The agent was saved after it, so it may undo those changes."
    } else {
        ""
    };
    format!(
        "There's a draft of {}'s answers, kept when the wizard was left at step {} ({}).{stale} Resume it? (y/n; n deletes it, Esc leaves)",
        d.answers.name, d.step, d.screen
    )
}

/// The longest start every one of `v` shares (on char boundaries).
pub fn common_prefix(v: &[String]) -> String {
    let Some(first) = v.first() else {
        return String::new();
    };
    let mut end = first.len();
    for s in &v[1..] {
        end = first
            .char_indices()
            .zip(s.chars())
            .take_while(|((_, a), b)| a == b)
            .last()
            .map(|((i, a), _)| i + a.len_utf8())
            .unwrap_or(0)
            .min(end);
    }
    first[..end].to_string()
}

#[cfg(test)]
#[path = "wizard_tests.rs"]
mod tests;
