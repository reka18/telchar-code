//! Headless agents ([D101](../../../DECISIONLOG.md#d101)): the folder each
//! one lives in, its saved answers (`agent.json`), the files generated from
//! them, and how `telchar __agent NAME` runs it.
//!
//! An agent's folder is `agents/NAME` in the user's data folder:
//!
//! - `agent.json`: the answers the wizard saved ([`Answers`]);
//! - `home/`: the agent's `HOME`. Its Telchar config
//!   (`home/.config/telchar/telchar.json` and `AGENTS.md`), its git config
//!   (`home/.gitconfig`), its saved keys and sessions, and its GPG home
//!   (`home/.gnupg`) when it has a key;
//! - `secrets/`: keys kept for it;
//! - `workspace/`: where it works when it has no repositories;
//! - `worktrees/`: git worktrees of its repositories, one per task, under
//!   `worktrees/<repository>/` (D110; a version 1 agent's are directly in
//!   it);
//! - `agent.log`: its login service's output.
//!
//! Every folder is 0700 and every file 0600, and nothing is written through
//! a symlink: each folder is checked to be a real folder of this user's,
//! and files are replaced by renaming a new file over them.
//!
//! The settings are applied when the answers are saved ([`save`]), by
//! generating the agent's own config, `AGENTS.md` and git config, so
//! `telchar __agent` only sets the environment ([`launch`]) and runs.
//!
//! No agent may change any of it, the agent itself included: the folder
//! (but each agent's `workspace` and `worktrees`, where it works) and the
//! login services are among [`crate::host::protected_paths`].

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

/// The hidden subcommand the login service runs: `telchar __agent NAME`.
pub const CHILD_ARG: &str = "__agent";
/// The saved answers' file in an agent's folder.
pub const FILE: &str = "agent.json";
/// The wizard's draft of an agent's answers, in its folder (#404): the
/// answers given so far, never a key. A folder holding a draft and no
/// [`FILE`] isn't an agent yet ([`list`]).
pub const DRAFT: &str = "wizard-draft.json";
/// The answers' format. Version 2 (D110) has a list of repositories
/// instead of version 1's one `repository`; version 1 is still read
/// ([`Answers`]'s deserializer turns it into a list of one).
pub const VERSION: u32 = 2;
/// How many requests run at once by default, for an agent with
/// repositories (D110).
pub const PARALLEL_DEFAULT: u32 = 4;
/// The most requests that may run at once.
pub const PARALLEL_MAX: u32 = 16;

/// Set by `telchar __agent` for the agent's own Telchar, whose `HOME` is
/// the agent's: the user's data folder, where `agents/` and the hosting
/// settings are, so they stay protected from the agent.
pub const USER_DATA_VAR: &str = "TELCHAR_USER_DATA_DIR";
/// The same for the user's state folder (the host's list).
pub const USER_STATE_VAR: &str = "TELCHAR_USER_STATE_DIR";
/// The same for the folder the login services are in.
pub const USER_SERVICE_VAR: &str = "TELCHAR_USER_SERVICE_DIR";
/// The same for the user's tailbus folder (#426): where the tailbus
/// daemon's socket and store are, resolved as the user when the agent's
/// service is written ([`UserDirs::here`]). The tailbus MCP server the
/// agent starts gets it as `TAILBUS_HOME`, as its own `HOME` is the
/// agent's; the agent's sandbox guards it as tailbus's store.
pub const USER_TAILBUS_VAR: &str = "TELCHAR_USER_TAILBUS_HOME";
/// Set by `telchar __agent` to the agent's name.
pub const NAME_VAR: &str = "TELCHAR_AGENT";

/// The environment `telchar __agent` removes, besides what it sets: the
/// agent joins tailbus only when it's on there (D126, [`launch`] then sets
/// `TAILBUS_AGENT` to its name), and finds its config, data and database
/// under its own `HOME`.
pub const REMOVED_VARS: &[&str] = &[
    "TAILBUS_AGENT",
    "TELCHAR_RELAY_HOME",
    "TELCHAR_CONFIG_DIR",
    "TELCHAR_DB",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
];

/// `var` as an absolute folder without `..`, when set.
fn env_dir(var: &str) -> Option<PathBuf> {
    let v = std::env::var_os(var).filter(|v| !v.is_empty())?;
    let p = PathBuf::from(v);
    (p.is_absolute() && !p.components().any(|c| c == Component::ParentDir)).then_some(p)
}

/// The user's data folder: [`USER_DATA_VAR`] in an agent's own Telchar,
/// else [`crate::paths::data_dir`].
pub fn user_data_dir() -> PathBuf {
    env_dir(USER_DATA_VAR).unwrap_or_else(crate::paths::data_dir)
}

/// The user's state folder: [`USER_STATE_VAR`] in an agent's own Telchar,
/// else [`crate::paths::state_dir`].
pub fn user_state_dir() -> PathBuf {
    env_dir(USER_STATE_VAR).unwrap_or_else(crate::paths::state_dir)
}

/// The folder every agent's folder is in: `agents/` in the user's data
/// folder.
pub fn root() -> PathBuf {
    user_data_dir().join("agents")
}

/// Whether `name` can name an agent: its name on the local bus, so the
/// bus's rule (lowercase letters, digits and single `-`, starting with a
/// letter, at most 48 characters).
pub fn valid_name(name: &str) -> bool {
    crate::bus::protocol::valid_name(name)
}

/// Where one agent's things are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub root: PathBuf,
    pub name: String,
}

impl Layout {
    /// Agent `name`'s folder in `root`; `Err` for a name that can't be one.
    pub fn new(root: &Path, name: &str) -> Result<Layout, String> {
        if !valid_name(name) {
            return Err(format!(
                "{name:?} can't name an agent: use lowercase letters, digits and single dashes, starting with a letter (at most {} characters)",
                crate::bus::protocol::MAX_NAME
            ));
        }
        Ok(Layout {
            root: root.to_path_buf(),
            name: name.to_string(),
        })
    }

    pub fn dir(&self) -> PathBuf {
        self.root.join(&self.name)
    }
    pub fn answers(&self) -> PathBuf {
        self.dir().join(FILE)
    }
    pub fn home(&self) -> PathBuf {
        self.dir().join("home")
    }
    pub fn workspace(&self) -> PathBuf {
        self.dir().join("workspace")
    }
    pub fn secrets(&self) -> PathBuf {
        self.dir().join("secrets")
    }
    pub fn worktrees(&self) -> PathBuf {
        self.dir().join("worktrees")
    }
    pub fn log(&self) -> PathBuf {
        self.dir().join("agent.log")
    }
    /// Whether it's on tailbus, as the agent last said ([`TailbusStatus`]).
    pub fn tailbus_status(&self) -> PathBuf {
        self.dir().join(TAILBUS_STATUS)
    }
    /// Why its last request failed, or why it stopped, as the agent last
    /// said ([`Failure`], #451).
    pub fn last_failure(&self) -> PathBuf {
        self.dir().join(LAST_FAILURE)
    }
    /// The agent's GPG home, when it has a key.
    pub fn gnupg(&self) -> PathBuf {
        self.home().join(".gnupg")
    }
    /// The agent's Telchar config folder.
    pub fn config_dir(&self) -> PathBuf {
        self.home().join(".config").join("telchar")
    }
    pub fn gitconfig(&self) -> PathBuf {
        self.home().join(".gitconfig")
    }
    /// The folder of repository `repo`'s worktrees (D110).
    pub fn repo_worktrees(&self, repo: &str) -> PathBuf {
        self.worktrees().join(repo)
    }
    /// Where the agent's per-repo config copies are (D110): `projects/`
    /// in its config folder, where its Telchar looks for per-repo files.
    pub fn per_repo_dir(&self) -> PathBuf {
        self.config_dir().join(crate::per_repo::DIR)
    }
    /// Where the agent's session runs: the folder of its worktrees when it
    /// has repositories, else its workspace.
    pub fn working_folder(&self, a: &Answers) -> PathBuf {
        if !a.repositories.is_empty() {
            self.worktrees()
        } else {
            self.workspace()
        }
    }
}

/// What the agent does with a permission request no rule decides.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Asks {
    /// Ask the session that sent the request (refused when nobody can be
    /// asked).
    #[default]
    Sender,
    /// Approve everything no rule denies, with no checks (`--auto`).
    Auto,
    /// Auto mode (D113, `--permission-mode auto`): a classifier model
    /// decides what the rules would ask; a block isn't run and the turn
    /// carries on; after too many blocks, the sender is asked.
    #[serde(rename = "auto-mode")]
    AutoMode,
}

/// Whose tools Claude Code runs on the `claude-agent` provider (D96).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClaudeTools {
    Claude,
    Telchar,
}

/// A path or command the agent must never touch: a `deny` rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deny {
    pub action: String,
    pub resource: String,
}

/// The agent's git identity.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Git {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// Commits carry a `Signed-off-by` line (`git commit -s`).
    #[serde(default)]
    pub signoff: bool,
}

/// Who signs the agent's work as the user, for `telchar headless sign`.
/// Empty fields fall back to the user's own git config.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// The signing key (`user.signingkey`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gnupghome: Option<String>,
    /// `gpg.program`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<String>,
}

/// How the agent's commits are signed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "by", rename_all = "lowercase")]
pub enum Signing {
    /// The default: the agent commits unsigned, and the user signs its
    /// work as `profile`.
    User {
        #[serde(default)]
        profile: Profile,
    },
    /// The agent signs with a key in its own GPG home: this subkey's
    /// fingerprint.
    Agent { subkey: String },
}

impl Default for Signing {
    fn default() -> Self {
        Signing::User {
            profile: Profile::default(),
        }
    }
}

fn version() -> u32 {
    VERSION
}

/// One of the repositories an agent works in (D110).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repository {
    /// What requests name it by, and the folder of its worktrees: the
    /// agent name rule ([`valid_name`]).
    pub name: String,
    /// Its top folder's real path, as the wizard checked it.
    pub path: PathBuf,
    /// The user's per-repo config files (by file name in `projects/`)
    /// that match it but are left out of the agent's copy.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub leave_out: Vec<String>,
}

impl Repository {
    /// `path`, named after its folder ([`repo_name`]).
    pub fn named_from(path: PathBuf) -> Repository {
        Repository {
            name: repo_name(&path),
            path,
            leave_out: Vec::new(),
        }
    }
}

/// A repository's name made from its folder's name: lowercased, every
/// character but a letter or digit made `-`, dashes collapsed and trimmed,
/// at most [`crate::bus::protocol::MAX_NAME`] characters; `repo` when that
/// can't be a name (it starts with a digit, say, or nothing is left).
pub fn repo_name(path: &Path) -> String {
    let folder = path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let mut out = String::new();
    for c in folder.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let mut out: String = out.chars().take(crate::bus::protocol::MAX_NAME).collect();
    while out.ends_with('-') {
        out.pop();
    }
    if valid_name(&out) {
        out
    } else {
        "repo".into()
    }
}

/// An agent's saved answers (`agent.json`). Everything but the name is
/// optional, with Telchar's defaults. Fields this Telchar doesn't know
/// (from a newer one) are kept as they are when the answers are saved
/// again.
///
/// A version 1 file's `"repository"` is read as a list of one
/// repository, named from its folder, its default, with a limit of one
/// request at a time (D110); the file is rewritten (as version 2) only
/// when the answers are saved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct Answers {
    #[serde(default = "version")]
    pub version: u32,
    pub name: String,
    /// The repositories it works in (in worktrees of them, D110); none:
    /// its workspace.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repositories: Vec<Repository>,
    /// The repository a request that names none works in: one of
    /// `repositories`' names, required with a list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_repository: Option<String>,
    /// How many requests run at once ([`Answers::limit`]), 1 to
    /// [`PARALLEL_MAX`]; none: [`PARALLEL_DEFAULT`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// The provider's URL, for one with no default host (Bifrost's
    /// gateway): `providers.PROVIDER.settings.baseURL` in its config.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// The gateway's API route (Bifrost's `unified` or `openai`):
    /// `providers.PROVIDER.settings.api` in its config, found by trying
    /// each at the provider step (#405).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api: Option<String>,
    /// The model's id at the provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// The agent it runs as (build, plan, review, or one of the user's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// `--read-only` (D97).
    #[serde(default)]
    pub read_only: bool,
    /// On `claude-agent`: Claude Code's own tools or Telchar's (D96).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_tools: Option<ClaudeTools>,
    #[serde(default)]
    pub asks: Asks,
    /// Also on tailbus as `NAME@machine` (D126): its service runs with
    /// `TAILBUS_AGENT=NAME`, and it takes requests from any peer on the
    /// tailnet, whose senders answer its asks. Off unless chosen; left out
    /// of the file when off, and an older Telchar keeps it as an answer it
    /// doesn't know ([`Answers::extra`]) and stays off tailbus.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tailbus: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deny: Vec<Deny>,
    /// The step limit of the agent it runs as.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps: Option<u32>,
    /// The web search mode (`websearch.mode`), or `off`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub websearch: Option<String>,
    /// More folders its commands may write (`sandbox.write`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sandbox_write: Vec<String>,
    /// The user's MCP servers it gets, by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp: Vec<String>,
    /// The MCP servers whose secrets were copied into its `secrets`
    /// folder: their `{env:…}` and `{file:…}` read the copies
    /// ([`secret_refs`]). The others' are left as written.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_secrets: Vec<String>,
    /// Skill folders or catalog URLs it gets (`skills`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    #[serde(default)]
    pub git: Git,
    #[serde(default)]
    pub signing: Signing,
    /// The `PATH` of the terminal it was set up from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The provider whose sign-in in its auth store is there for auto
    /// mode's classifier (D113), not for its own model: removed from the
    /// store once the classifier no longer needs it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub classifier_login: Option<String>,
    /// Answers a newer Telchar saved, kept as they are.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// What version 2 writes as `"repository"`: an object, so that an older
/// Telchar, which reads `"repository"` as a path and doesn't check the
/// version when it loads, fails to read the file instead of running the
/// agent in its workspace. It's taken off again when read.
pub fn moved_marker() -> Value {
    json!({"moved_to": "repositories", "by": "D110", "version": VERSION})
}

impl Serialize for Answers {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::Error;
        let mut v =
            Answers::serialize(self, serde_json::value::Serializer).map_err(S::Error::custom)?;
        if self.version >= 2 {
            if let Some(o) = v.as_object_mut() {
                o.insert("repository".into(), moved_marker());
            }
        }
        v.serialize(s)
    }
}

impl<'de> Deserialize<'de> for Answers {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Answers, D::Error> {
        let mut v = Value::deserialize(d)?;
        migrate_v1(&mut v).map_err(serde::de::Error::custom)?;
        Answers::deserialize(v).map_err(serde::de::Error::custom)
    }
}

/// Turn a version 1 document's `"repository"` into version 2's list of
/// one, its default, and a limit of 1 (as version 1 ran one request at a
/// time). A document without `version` is taken as version 1; one of
/// version 2 or newer is left as it is (a newer one's fields are kept).
fn migrate_v1(v: &mut Value) -> Result<(), String> {
    let Some(o) = v.as_object_mut() else {
        return Ok(());
    };
    let version = o.get("version").and_then(Value::as_u64).unwrap_or(1);
    if version >= 2 {
        // The marker version 2 writes for older Telchars; written again
        // whenever the answers are.
        if o.get("repository").is_some_and(Value::is_object) {
            o.remove("repository");
        }
        return Ok(());
    }
    let path = match o.remove("repository") {
        None | Some(Value::Null) => return Ok(()),
        Some(Value::String(p)) => p,
        Some(other) => return Err(format!("the repository {other} isn't a path")),
    };
    let r = Repository::named_from(PathBuf::from(path));
    o.insert("default_repository".into(), json!(r.name));
    o.insert("repositories".into(), json!([r]));
    o.insert("parallel".into(), json!(1));
    Ok(())
}

impl Answers {
    /// An agent called `name` with every default.
    pub fn new(name: &str) -> Answers {
        Answers {
            version: VERSION,
            name: name.into(),
            repositories: Vec::new(),
            default_repository: None,
            parallel: None,
            provider: None,
            base_url: None,
            api: None,
            model: None,
            effort: None,
            agent: None,
            read_only: false,
            claude_tools: None,
            asks: Asks::default(),
            tailbus: false,
            deny: Vec::new(),
            steps: None,
            websearch: None,
            sandbox_write: Vec::new(),
            mcp: Vec::new(),
            mcp_secrets: Vec::new(),
            skills: Vec::new(),
            git: Git::default(),
            signing: Signing::default(),
            path: None,
            classifier_login: None,
            extra: BTreeMap::new(),
        }
    }

    /// The model as `provider/model#effort`, when one is chosen.
    pub fn model_spec(&self) -> Option<String> {
        let model = self.model.as_deref()?;
        let mut s = match &self.provider {
            Some(p) => format!("{p}/{model}"),
            None => model.to_string(),
        };
        if let Some(e) = &self.effort {
            s.push('#');
            s.push_str(e);
        }
        Some(s)
    }

    /// How many requests run at once: one with no repositories (its
    /// workspace keeps no two apart), else `parallel` or
    /// [`PARALLEL_DEFAULT`].
    pub fn limit(&self) -> u32 {
        if self.repositories.is_empty() {
            1
        } else {
            self.parallel.unwrap_or(PARALLEL_DEFAULT)
        }
    }

    /// The repository a request that names none works in.
    pub fn default_repo(&self) -> Option<&Repository> {
        let d = self.default_repository.as_deref()?;
        self.repositories.iter().find(|r| r.name == d)
    }

    /// The repository called `name`.
    pub fn repo(&self, name: &str) -> Option<&Repository> {
        self.repositories.iter().find(|r| r.name == name)
    }

    /// Add `r` to the list: the first one added is the default, and the
    /// limit starts at [`PARALLEL_DEFAULT`]. Not checked: see
    /// [`check_new_repository`].
    pub fn add_repository(&mut self, r: Repository) {
        if self.repositories.is_empty() {
            self.default_repository = Some(r.name.clone());
            if self.parallel.is_none() {
                self.parallel = Some(PARALLEL_DEFAULT);
            }
        }
        self.repositories.push(r);
    }

    /// Take repository `name` off the list; removing the default makes the
    /// first one left the default (none when the list is empty).
    pub fn remove_repository(&mut self, name: &str) -> Option<Repository> {
        let i = self.repositories.iter().position(|r| r.name == name)?;
        let r = self.repositories.remove(i);
        if self.default_repository.as_deref() == Some(name) {
            self.default_repository = self.repositories.first().map(|r| r.name.clone());
        }
        Some(r)
    }

    /// Whether the agent signs with a key of its own.
    pub fn has_key(&self) -> bool {
        matches!(self.signing, Signing::Agent { .. })
    }

    /// Whether these answers can be saved, with `homes` the home folders a
    /// repository may not be (see [`crate::folder::homes`]) and `root`
    /// the agents' folder. `Err` says what's wrong.
    pub fn check(&self, root: &Path, homes: &[PathBuf]) -> Result<(), String> {
        Layout::new(root, &self.name)?;
        if self.version > VERSION {
            return Err(format!(
                "{} was saved by a newer Telchar (format {}); upgrade Telchar to change it",
                self.name, self.version
            ));
        }
        check_repositories(&self.repositories, root, homes)?;
        // The gateway's route (#405): one Bifrost knows, for Bifrost only.
        if let Some(api) = &self.api {
            if crate::providers::bifrost::Api::parse(api).is_none() {
                return Err(format!(
                    "{api:?} isn't a gateway API route: use \"unified\" or \"openai\""
                ));
            }
            if self.provider.as_deref() != Some(crate::providers::bifrost::ID) {
                return Err("an API route (api) is for the bifrost provider only".into());
            }
        }
        match (&self.default_repository, self.repositories.is_empty()) {
            (None, false) => return Err("an agent with repositories needs a default one".into()),
            (Some(d), true) => {
                return Err(format!(
                    "the default repository {d:?} isn't among its repositories: it has none"
                ))
            }
            (Some(d), false) if self.repo(d).is_none() => {
                return Err(format!(
                    "the default repository {d:?} isn't among its repositories"
                ))
            }
            _ => {}
        }
        if let Some(n) = self.parallel {
            if !(1..=PARALLEL_MAX).contains(&n) {
                return Err(format!(
                    "requests at once must be 1 to {PARALLEL_MAX}, not {n}"
                ));
            }
        }
        for (what, v) in [
            ("provider", &self.provider),
            ("model", &self.model),
            ("effort", &self.effort),
            ("agent", &self.agent),
            ("web search mode", &self.websearch),
        ] {
            if let Some(v) = v {
                if v.is_empty() || v.chars().any(|c| c.is_whitespace() || c.is_control()) {
                    return Err(format!("the {what} {v:?} has blanks or control characters"));
                }
            }
        }
        if self.provider.as_deref().is_some_and(|p| p.contains('/')) {
            return Err("the provider can't have a /".into());
        }
        if self
            .effort
            .as_deref()
            .is_some_and(|e| e.contains(['/', '#']))
        {
            return Err("the effort can't have a / or #".into());
        }
        if self.effort.is_some() && self.model.is_none() {
            return Err("an effort needs a model".into());
        }
        if self.steps == Some(0) {
            return Err("the step limit must be at least 1".into());
        }
        for d in &self.deny {
            if d.action.trim().is_empty() || d.resource.trim().is_empty() {
                return Err("a deny rule needs an action and a resource".into());
            }
            line("a deny rule", &d.action)?;
            line("a deny rule", &d.resource)?;
        }
        for w in &self.sandbox_write {
            line("a sandbox write folder", w)?;
            if !(w.starts_with('/') || w.starts_with("~/")) {
                return Err(format!(
                    "the sandbox write folder {w:?} must be absolute or start with ~/"
                ));
            }
        }
        for m in &self.mcp {
            line("an MCP server name", m)?;
        }
        for m in &self.mcp_secrets {
            if !self.mcp.contains(m) {
                return Err(format!(
                    "the secrets of {m:?} are copied, but it isn't among its MCP servers"
                ));
            }
        }
        if let Some(u) = &self.base_url {
            line("the provider's URL", u)?;
            if !(u.starts_with("http://") || u.starts_with("https://"))
                || u.contains(char::is_whitespace)
            {
                return Err(format!("the provider's URL {u:?} isn't an http(s) URL"));
            }
            if self.provider.is_none() {
                return Err("a provider URL needs a provider".into());
            }
        }
        for s in &self.skills {
            line("a skill", s)?;
        }
        for v in [&self.git.name, &self.git.email].into_iter().flatten() {
            line("the git identity", v)?;
        }
        match &self.signing {
            Signing::User { profile } => {
                for v in [
                    &profile.name,
                    &profile.email,
                    &profile.key,
                    &profile.gnupghome,
                    &profile.program,
                ]
                .into_iter()
                .flatten()
                {
                    line("the signing profile", v)?;
                }
            }
            Signing::Agent { subkey } => {
                let hex = subkey.trim_end_matches('!');
                if !(16..=40).contains(&hex.len()) || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
                    return Err(format!(
                        "{subkey:?} isn't a key fingerprint (16 to 40 hex digits)"
                    ));
                }
            }
        }
        if let Some(p) = &self.path {
            line("the PATH", p)?;
        }
        Ok(())
    }
}

/// `Err` when `v` has a line break or another control character.
fn line(what: &str, v: &str) -> Result<(), String> {
    if v.chars().any(char::is_control) {
        Err(format!("{what} has a line break or control character"))
    } else {
        Ok(())
    }
}

/// The same file or folder (by device and inode, so also through a
/// symlink, another case on a case-insensitive disk or another Unicode
/// normalization on a disk that ignores it).
pub(crate) fn same_file(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (std::fs::metadata(a), std::fs::metadata(b)) {
            (Ok(x), Ok(y)) => x.dev() == y.dev() && x.ino() == y.ino(),
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        match (a.canonicalize(), b.canonicalize()) {
            (Ok(x), Ok(y)) => x == y,
            _ => false,
        }
    }
}

/// Whether folder `dir` holds `home` in fact, though its path may not say
/// so (a firmlink such as `/System/Volumes/Data`, a mount, another case
/// or spelling): `dir` followed by some tail of home's own path is the
/// same file as `home` (`/System/Volumes/Data` + `Users/me` is
/// `/Users/me`). Not `home` itself.
fn holds(dir: &Path, home: &Path) -> bool {
    let steps: Vec<_> = home
        .components()
        .filter(|c| matches!(c, Component::Normal(_)))
        .collect();
    (0..steps.len()).any(|i| {
        // Each step down from `dir` must be a real folder, not a symlink:
        // a link in `dir` named like a folder of home's path, leading to
        // home, doesn't make `dir` hold it.
        let mut at = dir.to_path_buf();
        for step in &steps[i..] {
            at.push(step);
            if !std::fs::symlink_metadata(&at).is_ok_and(|m| m.is_dir()) {
                return false;
            }
        }
        same_file(&at, home)
    })
}

/// Whether `inner` is `outer` or inside it, judged on `inner`'s real path
/// folder by folder (each one compared to `outer` as [`same_file`]), so a
/// symlink inside `outer` that leads out of it isn't inside.
fn within(inner: &Path, outer: &Path) -> bool {
    let Ok(real) = inner.canonicalize() else {
        return false;
    };
    let outer_real = outer.canonicalize().unwrap_or_else(|_| outer.to_path_buf());
    real.starts_with(&outer_real) || real.ancestors().any(|a| same_file(a, outer))
}

/// Whether `repo` can be an agent's repository (D101, D110): an existing
/// git repository's top folder, with `.git` a real folder (not a linked
/// worktree's or a submodule's `.git` file, nor a symlink: the sandbox
/// opens it for writing), and by its real path neither `/`, a home folder
/// nor a folder above one (as `telchar run` refuses them), nor in the
/// agents' folder.
pub fn check_repository(repo: &Path, root: &Path, homes: &[PathBuf]) -> Result<(), String> {
    if !repo.is_absolute() {
        return Err(format!(
            "the repository {} must be absolute",
            repo.display()
        ));
    }
    let real = repo
        .canonicalize()
        .map_err(|e| format!("the repository {}: {e}", repo.display()))?;
    for p in [repo, real.as_path()] {
        if p.parent().is_none() {
            return Err("an agent can't work in /: pick a repository".into());
        }
    }
    for h in homes {
        let h_real = h.canonicalize().unwrap_or_else(|_| h.clone());
        if same_file(h, &real) || [h, &h_real].iter().any(|h| *h == repo || *h == &real) {
            return Err(format!(
                "an agent can't work in your home folder ({}): pick a repository",
                repo.display()
            ));
        }
        let above = [h, &h_real]
            .iter()
            .any(|h| h.starts_with(&real) || h.starts_with(repo) || holds(&real, h));
        if above {
            return Err(format!(
                "an agent can't work in {}, a folder above your home folder: pick a repository",
                repo.display()
            ));
        }
    }
    if repo.starts_with(root) || within(&real, root) {
        return Err("an agent's repository can't be in the agents' folder".into());
    }
    let root_real = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    if root_real.starts_with(&real) || root.starts_with(repo) || within(root, &real) {
        return Err(format!(
            "{} holds the agents' folder, so it can't be an agent's repository",
            repo.display()
        ));
    }
    if !real.is_dir() {
        return Err(format!("{} isn't a folder", repo.display()));
    }
    match std::fs::symlink_metadata(real.join(".git")) {
        Err(_) => Err(format!(
            "{} isn't a git repository's top folder (it has no .git)",
            repo.display()
        )),
        Ok(m) if m.file_type().is_symlink() => Err(format!(
            "{}'s .git is a symlink: give the repository it leads to",
            repo.display()
        )),
        Ok(m) if !m.is_dir() => Err(format!(
            "{}'s .git is a file, so it's a linked worktree or a submodule: give its repository's top folder",
            repo.display()
        )),
        Ok(_) => Ok(()),
    }
}

/// [`check_repository`] for a saved entry, and that its path is still its
/// real path: it wasn't moved, or replaced by a symlink, since it was
/// checked.
pub fn check_entry(r: &Repository, root: &Path, homes: &[PathBuf]) -> Result<(), String> {
    check_repository(&r.path, root, homes).map_err(|e| format!("{}: {e}", r.name))?;
    let real = r
        .path
        .canonicalize()
        .map_err(|e| format!("{}: {e}", r.name))?;
    if real != r.path {
        return Err(format!(
            "{}: {} now leads to {}: it was moved or replaced by a symlink since it was added",
            r.name,
            r.path.display(),
            real.display()
        ));
    }
    Ok(())
}

/// Why repository `r` can't be used now, for the dashboard: `missing`
/// when its folder is gone, else what [`check_entry`] says.
pub fn repository_problem(r: &Repository, root: &Path, homes: &[PathBuf]) -> Option<String> {
    if std::fs::symlink_metadata(&r.path).is_err() {
        return Some(format!("{} missing", r.name));
    }
    check_entry(r, root, homes).err()
}

/// Why `path` (a checked repository's real path) can't join `list`: it's
/// already listed (also through a symlink, or in another case or
/// normalization the disk ignores), inside a listed one, or holds one.
pub fn overlap(path: &Path, list: &[Repository]) -> Option<String> {
    for r in list {
        if r.path == path || same_file(&r.path, path) {
            return Some(format!(
                "{} is listed already, as {}",
                path.display(),
                r.name
            ));
        }
        if within(path, &r.path) {
            return Some(format!(
                "{} is inside {} ({}): list repositories' top folders",
                path.display(),
                r.name,
                r.path.display()
            ));
        }
        if within(&r.path, path) {
            return Some(format!(
                "{} holds {} ({}), which is listed",
                path.display(),
                r.name,
                r.path.display()
            ));
        }
    }
    None
}

/// The entry of `list` that `what` names, as a request's `repo` is matched
/// (D110): a name, exactly; else a path (relative to `cwd`) to an entry's
/// folder, as [`same_file`] (so also through a symlink or in another case
/// on a disk that ignores it), or to a folder inside one, judged on its
/// real path.
pub fn find_repository<'a>(
    list: &'a [Repository],
    what: &Path,
    cwd: &Path,
) -> Option<&'a Repository> {
    if let Some(n) = what.to_str() {
        if let Some(r) = list.iter().find(|r| r.name == n) {
            return Some(r);
        }
    }
    let p = if what.is_absolute() {
        what.to_path_buf()
    } else {
        cwd.join(what)
    };
    if let Some(r) = list.iter().find(|r| same_file(&r.path, &p)) {
        return Some(r);
    }
    let real = p.canonicalize().ok()?;
    list.iter().find(|r| {
        real.ancestors()
            .any(|a| a == r.path || same_file(a, &r.path))
    })
}

/// Whether `name` can name a new entry in `list`: the agent name rule,
/// and not taken.
pub fn check_repo_name(name: &str, list: &[Repository]) -> Result<(), String> {
    if !valid_name(name) {
        return Err(format!(
            "{name:?} can't name a repository: use lowercase letters, digits and single dashes, starting with a letter (at most {} characters)",
            crate::bus::protocol::MAX_NAME
        ));
    }
    if list.iter().any(|r| r.name == name) {
        return Err(format!("there's a repository called {name} already"));
    }
    Ok(())
}

/// Whether `path` can be added to `list` (the wizard's `a`):
/// [`check_repository`] and [`overlap`]. `Ok` with its real path.
pub fn check_new_repository(
    path: &Path,
    list: &[Repository],
    root: &Path,
    homes: &[PathBuf],
) -> Result<PathBuf, String> {
    check_repository(path, root, homes)?;
    let real = path
        .canonicalize()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    match overlap(&real, list) {
        Some(e) => Err(e),
        None => Ok(real),
    }
}

/// Whether `list` can be an agent's repositories: each entry by
/// [`check_entry`], names by the agent name rule and unique, and no entry
/// the same as, inside or holding another.
pub fn check_repositories(
    list: &[Repository],
    root: &Path,
    homes: &[PathBuf],
) -> Result<(), String> {
    for (i, r) in list.iter().enumerate() {
        check_repo_name(&r.name, &list[..i])?;
        for f in &r.leave_out {
            line("a per-repo file left out", f)?;
            if f.is_empty() || f.contains(['/', '\\']) || f == ".." {
                return Err(format!("{f:?} isn't a per-repo file's name"));
            }
        }
        check_entry(r, root, homes)?;
        if let Some(e) = overlap(&r.path, &list[..i]) {
            return Err(e);
        }
    }
    Ok(())
}

/// What a user has that an agent may be given a copy of: their provider,
/// MCP server and agent definitions and skills (from their own
/// `telchar.json`, and agents from its folder's Markdown files), and their
/// home folders (which can't be a repository).
#[derive(Debug, Clone, Default)]
pub struct UserSetup {
    pub providers: Map<String, Value>,
    pub mcp: Map<String, Value>,
    /// Agent definitions by id; the chosen one is copied.
    pub agents: Map<String, Value>,
    /// The user's own `skills` entries, to pick from.
    pub skills: Vec<String>,
    pub homes: Vec<PathBuf>,
    /// The user's per-repo config files copied for the agent's
    /// repositories (D110), read when its answers are saved
    /// ([`read_per_repo`]).
    pub per_repo: Vec<RepoConfig>,
    /// The user's own `autoMode` block (D113), as written (`"$defaults"`
    /// kept, `{env:…}` left as it is), each `{file:…}` in its rules lists
    /// read from the user's side ([`read_rule_files`]): copied into an
    /// agent whose asks are `auto-mode` ([`auto_mode_copy`]).
    pub auto_mode: Option<Value>,
    /// The `{file:…}` in those lists that couldn't be read (filled in
    /// empty, as Telchar does), to say so in the review.
    pub auto_mode_missing: Vec<String>,
}

/// One of the user's per-repo config files (`projects/*.json[c]`, see
/// [`crate::per_repo`]), copied for one of an agent's repositories (D110).
#[derive(Debug, Clone, PartialEq)]
pub struct RepoConfig {
    /// The repository's name in the agent's list.
    pub repository: String,
    /// The user's file name in `projects/`.
    pub file: String,
    /// Its document, `{env:…}` and `{file:…}` as written, made
    /// tighten-only ([`tighten_per_repo`]).
    pub doc: Value,
    /// What [`tighten_per_repo`] took out of it.
    pub dropped: Vec<String>,
    /// The relative `{file:…}` it made absolute.
    pub rewritten: Vec<String>,
    /// The files of its `agents/`, `modes/` and `commands/` folders
    /// (`projects/<name>/`), by their path in that folder.
    pub folder: Vec<(PathBuf, Vec<u8>)>,
}

impl RepoConfig {
    /// The copy's name in the agent's `projects/` (its folder's, without
    /// `.json`): the repository's name and the file's.
    /// Unique for each file, as the files' names are (`app.json` and
    /// `app.jsonc` give `app--app_json` and `app--app_jsonc`).
    pub fn copy_name(&self) -> String {
        let file: String = self
            .file
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        format!("{}--{file}", self.repository)
    }
}

/// The settings a per-repo copy can't carry, because each could loosen
/// what the agent may do, or put it on the network (D110): the sandbox
/// (its write folders), the buses, remote access, the folder warning, and
/// what only the user's global file may set.
pub const PER_REPO_DROPPED: &[&str] = &[
    "sandbox",
    "bus",
    "tailbus",
    "remote",
    "repo_warning",
    "update",
    "autoupdate",
    "claude_agent",
    "worktree",
];

/// Where a per-repo copy for repository `r` applies: its own folder, its
/// worktrees' folders (`worktrees/<repo>/*`, where the agent works in it),
/// and, for an agent with this repository alone (`flat`), the worktrees an
/// older Telchar's agent made directly in `worktrees/`. A per-repo file is
/// matched against the project root, which in a linked worktree is the
/// worktree's folder, not the main checkout.
pub fn per_repo_paths(r: &Repository, layout: &Layout, flat: bool) -> Vec<String> {
    let mut out = vec![
        r.path.display().to_string(),
        format!("{}/*", layout.repo_worktrees(&r.name).display()),
    ];
    if flat {
        out.push(format!("{}/*", layout.worktrees().display()));
    }
    out
}

/// Make per-repo document `doc` a copy for the agent: `path` becomes
/// `paths` ([`per_repo_paths`]), and every setting that could loosen the
/// agent ([`PER_REPO_DROPPED`], a provider's `swap`, `shell.env.pass`) is
/// taken out. What was taken out is returned. The agent's deny rules
/// can't be lifted by its permission rules either: with per-repo copies
/// they're policy statements as well ([`config_json`]). Read-only, the
/// asks setting and the protected paths aren't config at all.
pub fn tighten_per_repo(doc: &mut Value, paths: &[String]) -> Vec<String> {
    let mut dropped = Vec::new();
    let Some(o) = doc.as_object_mut() else {
        *doc = json!({"path": paths});
        return dropped;
    };
    for k in PER_REPO_DROPPED {
        if o.remove(*k).is_some() {
            dropped.push(k.to_string());
        }
    }
    if let Some(Value::Object(providers)) = o.get_mut("providers") {
        for (id, p) in providers.iter_mut() {
            if let Some(p) = p.as_object_mut() {
                if p.remove("swap").is_some() {
                    dropped.push(format!("providers.{id}.swap"));
                }
            }
        }
    }
    if let Some(Value::Object(env)) = o.get_mut("shell").and_then(|s| s.get_mut("env")) {
        if env.remove("pass").is_some() {
            dropped.push("shell.env.pass".into());
        }
    }
    o.insert("path".into(), json!(paths));
    dropped
}

/// Parse per-repo file text as a copy's: `{env:…}` and `{file:…}` left as
/// written, except a `{file:…}` relative to `base` (the user's file's
/// folder, where the user's Telchar reads it from), which is made
/// absolute, so the copy reads the same file. An absolute or `~/` one
/// stays (`~` is then the agent's home). Returns the document and the
/// references made absolute.
fn parse_per_repo(text: &str, base: &Path) -> anyhow::Result<(Value, Vec<String>)> {
    let rewritten = std::cell::RefCell::new(Vec::new());
    let substituted = crate::config::substitute_using(
        text,
        base,
        &|name| format!("{{env:{name}}}"),
        &|raw, p| {
            if raw.starts_with("~/") || Path::new(raw).is_absolute() {
                format!("{{file:{raw}}}")
            } else {
                rewritten
                    .borrow_mut()
                    .push(format!("{{file:{raw}}} (as {{file:{}}})", p.display()));
                format!("{{file:{}}}", p.display())
            }
        },
    );
    let doc = serde_json::from_str(&crate::config::strip_jsonc(&substituted))?;
    Ok((doc, rewritten.into_inner()))
}

/// The most bytes of a per-repo file's folder copied for an agent.
const PER_REPO_FOLDER_MAX: u64 = 4 * 1024 * 1024;

/// The files of `dir`'s `agents/`, `modes/` and `commands/` folders, by
/// their path in `dir`: regular files only (symlinks are left out), to a
/// sane depth and size.
fn per_repo_folder(dir: &Path) -> Result<Vec<(PathBuf, Vec<u8>)>, String> {
    fn walk(
        base: &Path,
        rel: &Path,
        depth: usize,
        total: &mut u64,
        out: &mut Vec<(PathBuf, Vec<u8>)>,
    ) -> Result<(), String> {
        let here = base.join(rel);
        let Ok(rd) = std::fs::read_dir(&here) else {
            return Ok(());
        };
        let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let Ok(t) = e.file_type() else { continue };
            let rel = rel.join(e.file_name());
            if t.is_dir() && depth > 0 {
                walk(base, &rel, depth - 1, total, out)?;
            } else if t.is_file() {
                let p = base.join(&rel);
                let bytes = read_nofollow(&p)?;
                *total += bytes.len() as u64;
                if *total > PER_REPO_FOLDER_MAX {
                    return Err(format!(
                        "{} holds more than {} MiB: too much to copy for an agent",
                        base.display(),
                        PER_REPO_FOLDER_MAX / 1024 / 1024
                    ));
                }
                out.push((rel, bytes));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    let mut total = 0;
    for sub in ["agents", "modes", "commands"] {
        let m = std::fs::symlink_metadata(dir.join(sub));
        if m.is_ok_and(|m| m.is_dir()) {
            walk(dir, Path::new(sub), 5, &mut total, &mut out)?;
        }
    }
    Ok(out)
}

/// The user's per-repo files (in config folder `global_dir`, `~` being
/// `home`) that match the repository at `path`, by file name, in the
/// order they apply.
pub fn per_repo_files(global_dir: &Path, home: &Path, path: &Path) -> Result<Vec<String>, String> {
    let found = crate::per_repo::find_in(global_dir, path, home).map_err(|e| format!("{e:#}"))?;
    Ok(found
        .matches
        .iter()
        .filter_map(|m| m.file.file_name().map(|n| n.to_string_lossy().into_owned()))
        .collect())
}

/// Read the user's per-repo files for each of `repos` (but those it
/// leaves out), as their copies for the agent: see [`RepoConfig`].
pub fn read_per_repo(
    global_dir: &Path,
    home: &Path,
    layout: &Layout,
    repos: &[Repository],
) -> Result<Vec<RepoConfig>, String> {
    let mut out = Vec::new();
    let flat = repos.len() == 1;
    for r in repos {
        let paths = per_repo_paths(r, layout, flat);
        let found =
            crate::per_repo::find_in(global_dir, &r.path, home).map_err(|e| format!("{e:#}"))?;
        for m in found.matches {
            let Some(file) = m.file.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                continue;
            };
            if r.leave_out.contains(&file) {
                continue;
            }
            let text = String::from_utf8(read_nofollow(&m.file)?)
                .map_err(|e| format!("{}: {e}", m.file.display()))?;
            let base = m.file.parent().unwrap_or(global_dir);
            let (mut doc, rewritten) =
                parse_per_repo(&text, base).map_err(|e| format!("{}: {e:#}", m.file.display()))?;
            let dropped = tighten_per_repo(&mut doc, &paths);
            let folder = match &m.dir {
                Some(d) => per_repo_folder(d)?,
                None => Vec::new(),
            };
            out.push(RepoConfig {
                repository: r.name.clone(),
                file,
                doc,
                dropped,
                rewritten,
                folder,
            });
        }
    }
    Ok(out)
}

impl UserSetup {
    /// From the user's own global config file's text (JSON(C), in folder
    /// `base`). `{env:…}` and `{file:…}` are kept as written: no secret is
    /// copied.
    pub fn from_config_text(text: &str, base: &Path, homes: Vec<PathBuf>) -> UserSetup {
        let v: Value = crate::config::parse_as(text, base, crate::config::Fill::Literal)
            .unwrap_or(Value::Null);
        let obj = |v: &Value| v.as_object().cloned().unwrap_or_default();
        let mut agents = obj(&crate::agent::documents(base)["agents"]);
        for (k, def) in obj(&v["agents"]) {
            agents.insert(k, def);
        }
        UserSetup {
            providers: obj(&v["providers"]),
            mcp: obj(&v["mcp"]["servers"]),
            agents,
            skills: v["skills"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|s| s.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
            per_repo: Vec::new(),
            auto_mode: None,
            auto_mode_missing: Vec::new(),
            homes,
        }
        .with_auto_mode(v.get("autoMode").filter(|a| a.is_object()).cloned(), base)
    }

    /// With `block` as the user's `autoMode`, its rules lists' `{file:…}`
    /// read from the user's side: `~/` is the user's home, any other path
    /// is relative to their config folder `base`.
    pub fn with_auto_mode(mut self, block: Option<Value>, base: &Path) -> UserSetup {
        let home = self
            .homes
            .first()
            .cloned()
            .or_else(dirs::home_dir)
            .unwrap_or_default();
        self.auto_mode = block.map(|mut b| {
            self.auto_mode_missing = read_rule_files(&mut b, base, &home);
            b
        });
        self
    }

    /// The classifier model the user's `autoMode` names
    /// (`provider/model`), if any.
    pub fn auto_mode_model(&self) -> Option<String> {
        auto_mode_model(self.auto_mode.as_ref())
    }
}

/// The classifier model an `autoMode` block names (`provider/model`), if
/// any.
pub fn auto_mode_model(block: Option<&Value>) -> Option<String> {
    block?
        .get("model")?
        .as_str()
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(str::to_string)
}

/// The `autoMode` lists of prose rules.
pub const AUTO_MODE_LISTS: &[&str] = &["environment", "allow", "soft_deny", "hard_deny"];

/// Fill in each `{file:PATH}` in `block`'s rules lists with the file's
/// contents, trimmed, as Telchar's config loading would for the user
/// (`~/` is `home`, other paths are relative to `base`); these are rules,
/// not secrets, and the agent's `HOME` has no such files. A file that
/// can't be read is filled in empty and returned, as written.
pub fn read_rule_files(block: &mut Value, base: &Path, home: &Path) -> Vec<String> {
    let re = regex::Regex::new(r"\{file:([^}]+)\}").unwrap();
    let mut missing = Vec::new();
    for list in AUTO_MODE_LISTS {
        let Some(entries) = block.get_mut(*list).and_then(Value::as_array_mut) else {
            continue;
        };
        for e in entries.iter_mut() {
            let Some(text) = e.as_str() else { continue };
            if !text.contains("{file:") {
                continue;
            }
            let filled = re.replace_all(text, |c: &regex::Captures| {
                let raw = &c[1];
                let p = match raw.strip_prefix("~/") {
                    Some(rest) => home.join(rest),
                    None => base.join(raw),
                };
                match std::fs::read_to_string(&p) {
                    Ok(t) => t.trim().to_string(),
                    Err(_) => {
                        missing.push(raw.to_string());
                        String::new()
                    }
                }
            });
            *e = Value::String(filled.into_owned());
        }
    }
    missing
}

/// Whether the agent with answers `a` runs on Claude Code's own tools
/// (D96), where Claude Code's own auto mode decides on Claude Code's
/// tools and Telchar's auto mode only on Telchar's own tools beside them
/// (#270): its provider is Claude Code's, and its tools aren't set to
/// Telchar's (here, or in the provider entry copied from the user).
pub fn claude_code_decides(a: &Answers, user: &UserSetup) -> bool {
    let Some(p) = a.provider.as_deref() else {
        return false;
    };
    let def = user.providers.get(p);
    let claude = p == telchar_ai::claude_agent::ID
        || def.and_then(|d| d["protocol"].as_str()) == Some(telchar_ai::claude_agent::ID);
    if !claude {
        return false;
    }
    match a.claude_tools {
        Some(ClaudeTools::Telchar) => false,
        Some(ClaudeTools::Claude) => true,
        None => {
            def.and_then(|d| d["settings"]["tools"].as_str())
                .map(str::trim)
                != Some(telchar_ai::claude_agent::TELCHAR_TOOLS)
        }
    }
}

/// The `autoMode` settings copied into an agent's config (D113): the
/// classifier model, the four rules lists as written (`"$defaults"`
/// where the user put it) and `disable`. Anything else in the block is
/// left out.
pub const AUTO_MODE_KEYS: &[&str] = &[
    "model",
    "environment",
    "allow",
    "soft_deny",
    "hard_deny",
    "disable",
];

/// The copy of the user's `autoMode` an agent whose asks are
/// `auto-mode` gets (D113), or `None` for any other agent or a user with
/// none. Its config is the agent's own global `telchar.json` (in its
/// `HOME`, which no agent may write), so the copy is read like the user's
/// own; a per-repo file, `$TELCHAR_CONFIG` and `$TELCHAR_CONFIG_CONTENT`
/// still can't set it.
pub fn auto_mode_copy(a: &Answers, user: &UserSetup) -> Option<Value> {
    if a.asks != Asks::AutoMode {
        return None;
    }
    let src = user.auto_mode.as_ref()?.as_object()?;
    let out: Map<String, Value> = src
        .iter()
        .filter(|(k, _)| AUTO_MODE_KEYS.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    (!out.is_empty()).then_some(Value::Object(out))
}

/// The classifier's provider whose entry the agent's config gets (D113):
/// the one the user's `autoMode.model` names, when it isn't the agent's
/// own provider and the user has an entry for it. On Claude Code's own
/// tools too (#285): the classifier judges the agent's Telchar tools.
pub fn classifier_provider(a: &Answers, user: &UserSetup) -> Option<String> {
    if a.asks != Asks::AutoMode {
        return None;
    }
    let m = user.auto_mode_model()?;
    let (p, _) = m.split_once('/')?;
    (a.provider.as_deref() != Some(p) && user.providers.contains_key(p)).then(|| p.to_string())
}

/// What classifies for an auto mode agent (D113), as its Telchar will
/// work it out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Classifier {
    /// Claude Code's own auto mode, on Claude Code's own tools, with what
    /// judges the agent's Telchar tools beside them (#270, #285): the
    /// copied `autoMode.model` ([`Classifier::Copied`]), its own model
    /// ([`Classifier::Own`]), none ([`Classifier::Unavailable`]: those
    /// calls ask the sender), or [`Classifier::Unknown`].
    ClaudeCode(Box<Classifier>),
    /// The user's `autoMode.model`, copied.
    Copied {
        spec: String,
        provider: String,
        /// The provider is the agent's own (its sign-in serves).
        own_provider: bool,
        /// The provider's entry was copied (without its key).
        entry_copied: bool,
        /// A local model: no key needed.
        local: bool,
    },
    /// The agent's own model.
    Own(String),
    /// Auto mode isn't available, and why (its Telchar's words).
    Unavailable(String),
    /// The user's `autoMode.model` can't be copied as written, and why:
    /// saving is refused.
    Refused(String),
    /// Not known yet (no model chosen).
    Unknown,
}

impl Classifier {
    /// What judges the agent's Telchar tools: on Claude Code's own tools,
    /// the classifier beside Claude Code's auto mode; else this.
    pub fn telchar_tools(&self) -> &Classifier {
        match self {
            Classifier::ClaudeCode(c) => c,
            c => c,
        }
    }
}

/// What classifies for the agent `a` would be in auto mode, given `cfg`,
/// its config as [`config_json`] writes it (for `a` in auto mode), parsed
/// without substitution: the same checks its Telchar makes
/// ([`crate::permission_mode::auto_unavailable`],
/// [`crate::auto_mode::classifier_spec`]). An `autoMode.model` that reads
/// the environment or a file is refused: the agent's own won't fill it.
pub fn classifier(a: &Answers, user: &UserSetup, cfg: &crate::config::Config) -> Classifier {
    use crate::permission_mode::{auto_unavailable, Route};
    let mut a = a.clone();
    a.asks = Asks::AutoMode;
    let copied = user.auto_mode_model();
    if let Some(m) = copied.as_deref().filter(|m| substituted(m)) {
        return Classifier::Refused(format!(
            "autoMode.model is {m}, which the agent's environment won't fill in: write the provider/model itself in your global telchar.json"
        ));
    }
    // On Claude Code's own tools, the classifier judges only the agent's
    // Telchar tools (#270), and is worked out the same way (#285).
    let claude = claude_code_decides(&a, user);
    let spec: Option<Result<(String, bool), String>> = if let Some(c) = &copied {
        Some(
            cfg.resolve_model(c)
                .map(|m| (c.clone(), m.local))
                .map_err(|e| format!("autoMode.model {c:?} doesn't resolve: {e:#}")),
        )
    } else {
        a.model_spec().map(|own| {
            cfg.resolve_model(&own)
                .map_err(|e| format!("{e:#}"))
                .and_then(|m| {
                    crate::auto_mode::classifier_spec(cfg, &own, &m).map(|s| (s, m.local))
                })
        })
    };
    if spec.is_none() && !claude {
        return Classifier::Unknown;
    }
    let route = if claude {
        Route::ClaudeCode
    } else {
        Route::Telchar
    };
    if let Some(why) = auto_unavailable(
        route,
        a.read_only,
        crate::auto_mode::disabled(cfg),
        spec.as_ref()
            .and_then(|s| s.as_ref().err())
            .map(String::as_str),
    ) {
        return Classifier::Unavailable(why);
    }
    let telchar = match spec {
        None => Classifier::Unknown,
        // Only on Claude Code's route: its Telchar tools ask the sender.
        Some(Err(why)) => Classifier::Unavailable(why),
        Some(Ok((spec, local))) => match copied {
            Some(c) => {
                let provider = c.split_once('/').map(|(p, _)| p).unwrap_or(&c).to_string();
                Classifier::Copied {
                    own_provider: a.provider.as_deref() == Some(provider.as_str()),
                    entry_copied: classifier_provider(&a, user).is_some(),
                    provider,
                    spec,
                    local,
                }
            }
            None => Classifier::Own(spec),
        },
    };
    if claude {
        Classifier::ClaudeCode(Box::new(telchar))
    } else {
        telchar
    }
}

/// [`classifier`] for answers `a`, reading the config [`config_json`]
/// writes for them in auto mode.
pub fn classifier_of(a: &Answers, layout: &Layout, user: &UserSetup) -> Classifier {
    classifier_with(a, layout, user, |c| c)
}

/// [`classifier_of`], with `prepare` given the config first (the
/// wizard adds the models.dev catalog).
pub fn classifier_with(
    a: &Answers,
    layout: &Layout,
    user: &UserSetup,
    prepare: impl FnOnce(crate::config::Config) -> crate::config::Config,
) -> Classifier {
    let mut am = a.clone();
    am.asks = Asks::AutoMode;
    match serde_json::from_value::<crate::config::Config>(config_json(&am, layout, user)) {
        Ok(cfg) => classifier(&am, user, &prepare(cfg)),
        Err(e) => Classifier::Unavailable(format!("the agent's config wouldn't load: {e}")),
    }
}

/// The provider settings the classifier's provider entry keeps (D113),
/// by field ([`crate::config::ProviderSettings`] and
/// [`crate::providers::Settings`]) with every spelling it is read under:
/// where to reach the provider and how, never a credential. The URL
/// fields lose their userinfo, query and fragment.
pub const SETTINGS_KEPT: &[(&str, &[&str])] = &[
    ("base_url", &["base_url", "baseURL", "baseUrl"]),
    ("encoding", &["encoding"]),
    ("resource_name", &["resource_name", "resourceName"]),
    ("api_version", &["api_version", "apiVersion"]),
    (
        "use_deployment_based_urls",
        &["use_deployment_based_urls", "useDeploymentBasedUrls"],
    ),
    ("transport", &["transport"]),
    ("discovery", &["discovery"]),
    ("region", &["region"]),
    ("profile", &["profile"]),
    ("endpoint", &["endpoint"]),
    ("auth_mode", &["auth"]),
    ("project", &["project"]),
    ("location", &["location"]),
    ("account_id", &["account_id", "accountId"]),
    ("gateway_id", &["gateway_id", "gatewayId"]),
    ("account", &["account"]),
    ("deployment_id", &["deployment_id", "deploymentId"]),
    ("resource_group", &["resource_group", "resourceGroup"]),
    ("header_timeout", &["header_timeout", "headerTimeout"]),
    ("chunk_timeout", &["chunk_timeout", "chunkTimeout"]),
    ("tools", &["tools"]),
    ("api", &["api"]),
    (
        "openai_base_url",
        &["openai_base_url", "openaiBaseURL", "openaiBaseUrl"],
    ),
    (
        "anthropic_base_url",
        &["anthropic_base_url", "anthropicBaseURL", "anthropicBaseUrl"],
    ),
    (
        "gemini_base_url",
        &["gemini_base_url", "geminiBaseURL", "geminiBaseUrl"],
    ),
    ("models_url", &["models_url", "modelsURL", "modelsUrl"]),
    ("quota_url", &["quota_url", "quotaURL", "quotaUrl"]),
];

/// The provider settings fields the classifier's copy leaves out: the
/// credentials (`api_key`, `access_token`, `token`, `service_key`), what
/// may carry one (`query_params`, `api_key_header`), and what only
/// signing in or the user's own runs use. A settings field on neither
/// list fails a test, so a new one is classified before it's copied.
pub const SETTINGS_DROPPED: &[&str] = &[
    "api_key",
    "access_token",
    "token",
    "service_key",
    "query_params",
    "api_key_header",
    "client_id",
    "oauth_scope",
    "register",
    "quota",
    "cache",
    "plugin",
    // An oMLX cluster's head, confirmed addresses and tunnel yes (D122):
    // only the user's own runs find and use the head.
    "head",
    "vouched",
    "tunnel",
];

/// Settings that hold a URL.
const URL_SETTINGS: &[&str] = &[
    "base_url",
    "endpoint",
    "openai_base_url",
    "anthropic_base_url",
    "gemini_base_url",
    "models_url",
    "quota_url",
];

/// The parts of a provider entry the classifier's copy keeps, besides
/// `settings`: its name, whether it is local, its protocol, the names of
/// the variables its key may be in, and its models.
const ENTRY_KEPT: &[&str] = &["name", "local", "protocol", "env", "models"];

/// What a model's entry loses in the copy: what may carry a key or a
/// header (its request body, its options, its variants).
const MODEL_DROPPED: &[&str] = &["body", "options", "settings", "variants"];

/// `u` without userinfo, query or fragment, or `None` if it isn't a URL.
fn bare_url(u: &str) -> Option<String> {
    let mut url = url::Url::parse(u.trim()).ok()?;
    url.set_username("").ok()?;
    url.set_password(None).ok()?;
    url.set_query(None);
    url.set_fragment(None);
    Some(url.to_string())
}

/// Whether `s` reads the environment or a file when loaded.
fn substituted(s: &str) -> bool {
    s.contains("{env:") || s.contains("{file:")
}

/// `v` without any string that reads the environment or a file (an
/// entry whose value is one, or that holds one, goes).
fn without_substitutions(v: &mut Value) -> bool {
    match v {
        Value::String(s) => !substituted(s),
        Value::Array(a) => {
            a.retain_mut(without_substitutions);
            true
        }
        Value::Object(o) => {
            o.retain(|k, v| !substituted(k) && without_substitutions(v));
            true
        }
        _ => true,
    }
}

/// The user's provider entry `def` as the classifier's provider gets it
/// (D113): an allowlist. Kept: `name`, `local`, `protocol`, `env` (the
/// variables' names), `models` without their `body`, `options` and
/// `variants`, and the settings in [`SETTINGS_KEPT`], URLs without
/// userinfo or query. Everything else goes (`headers`, `queryParams`,
/// `body`, `options`, `swap`, any credential), and so does every string
/// that reads the environment or a file. The key stays where it is: the
/// agent gets one only from its own sign-in.
pub fn without_secrets(def: &Value) -> Value {
    let mut out = Map::new();
    let Some(o) = def.as_object() else {
        return json!({});
    };
    for k in ENTRY_KEPT {
        let Some(v) = o.get(*k) else { continue };
        let v = match *k {
            "env" => Value::Array(
                v.as_array()
                    .into_iter()
                    .flatten()
                    .filter(|e| {
                        e.as_str().is_some_and(|n| {
                            !n.is_empty()
                                && !n.starts_with(|c: char| c.is_ascii_digit())
                                && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                        })
                    })
                    .cloned()
                    .collect(),
            ),
            "models" => {
                let Some(models) = v.as_object() else {
                    continue;
                };
                Value::Object(
                    models
                        .iter()
                        .map(|(id, m)| {
                            let mut m = m.clone();
                            if let Some(m) = m.as_object_mut() {
                                m.retain(|k, _| !MODEL_DROPPED.contains(&k.as_str()));
                            }
                            (id.clone(), m)
                        })
                        .collect(),
                )
            }
            _ => v.clone(),
        };
        out.insert(k.to_string(), v);
    }
    if let Some(settings) = o.get("settings").and_then(Value::as_object) {
        let mut kept = Map::new();
        for (k, v) in settings {
            let Some((field, _)) = SETTINGS_KEPT
                .iter()
                .find(|(_, names)| names.contains(&k.as_str()))
            else {
                continue;
            };
            let v = if URL_SETTINGS.contains(field) {
                match v.as_str().filter(|s| !substituted(s)).and_then(bare_url) {
                    Some(u) => Value::String(u),
                    None => continue,
                }
            } else {
                v.clone()
            };
            kept.insert(k.clone(), v);
        }
        if !kept.is_empty() {
            out.insert("settings".into(), Value::Object(kept));
        }
    }
    let mut out = Value::Object(out);
    without_substitutions(&mut out);
    out
}

/// The settings the agent's own provider entry keeps besides
/// [`SETTINGS_KEPT`] (#274), by field with every spelling it is read
/// under: none holds a credential. `api_key_header` names the header the
/// key from its own store goes in (a header name only); `client_id`,
/// `oauth_scope` and `register` shape its own browser or device sign-in,
/// which reads its config; `quota` and `cache` are switches.
pub const OWN_SETTINGS_KEPT: &[(&str, &[&str])] = &[
    ("api_key_header", &["api_key_header", "apiKeyHeader"]),
    ("client_id", &["client_id", "clientId"]),
    ("oauth_scope", &["oauth_scope", "oauthScope"]),
    ("register", &["register"]),
    ("quota", &["quota"]),
    ("cache", &["cache"]),
];

/// The settings the agent's own provider entry drops, as the
/// classifier's does (#274): the credentials and `query_params`, which may
/// carry one. With [`OWN_SETTINGS_KEPT`] they are [`SETTINGS_DROPPED`]; a
/// test holds them to it.
pub const OWN_SETTINGS_DROPPED: &[&str] = &[
    "api_key",
    "access_token",
    "token",
    "service_key",
    "query_params",
    "plugin",
    // An oMLX cluster's head, confirmed addresses and tunnel yes (D122):
    // an agent can't use the cluster yet, so they stay out of its copy.
    "head",
    "vouched",
    "tunnel",
];

/// The parts of the agent's own provider entry kept besides
/// [`ENTRY_KEPT`], scrubbed ([`Scrub`]): how requests are shaped (`body`,
/// `options`), cached, compacted, and the Chat overrides. `headers` are
/// kept one by one ([`header_kept`]), `swap` only whole ([`swap_kept`]).
const OWN_ENTRY_KEPT: &[&str] = &["body", "options", "cache", "compaction", "compatibility"];

/// What a model's entry keeps in the agent's own copy, scrubbed: its
/// request body, options (also spelled `settings`) and variants (its
/// effort levels).
const OWN_MODEL_KEPT: &[&str] = &["body", "options", "settings", "variants"];

/// Names ending in `key` that hold no credential.
const NOT_SECRET_KEYS: &[&str] = &[
    "promptcachekey",
    "cachekey",
    "idempotencykey",
    "partitionkey",
    "sortkey",
    "groupkey",
    "routingkey",
];

/// A field name, lowercased, without `_`, `-` or `.`.
fn normalized(k: &str) -> String {
    k.to_ascii_lowercase().replace(['_', '-', '.'], "")
}

/// Whether the field name `k` says it holds a credential: `apiKey`,
/// `accessToken`, `secret`, `password`, `authorization`, `credential`,
/// `cookie`, any name ending in `key` or `token` (not `prompt_cache_key`
/// and the like, [`NOT_SECRET_KEYS`]; never a count such as `max_tokens`).
pub fn secret_name(k: &str) -> bool {
    let n = normalized(k);
    [
        "apikey",
        "secret",
        "password",
        "passwd",
        "authorization",
        "credential",
        "cookie",
        "bearer",
    ]
    .iter()
    .any(|w| n.contains(w))
        || n.ends_with("token")
        || (n.ends_with("key") && !NOT_SECRET_KEYS.contains(&n.as_str()))
        || n == "auth"
}

/// Whether a header named `k` may carry a credential: [`secret_name`],
/// and any name with `auth` in it (`Authorization`,
/// `cf-aig-authorization`, `X-Auth-…`), or ending in `secret`.
pub fn secret_header(k: &str) -> bool {
    let n = normalized(k);
    secret_name(k) || n.contains("auth") || n.ends_with("secret") || n == "apikey"
}

/// Whether the text `s` looks like it holds a key: `sk-…`, a run of 32
/// or more hex digits, or of 40 or more base64 characters with a digit,
/// a capital and a small letter.
pub fn token_like(s: &str) -> bool {
    if s.contains("sk-") {
        return true;
    }
    let hex = regex::Regex::new(r"[0-9a-fA-F]{32,}").unwrap();
    let b64 = regex::Regex::new(r"[A-Za-z0-9+/=_-]{40,}").unwrap();
    hex.is_match(s)
        || b64.find_iter(s).any(|m| {
            let t = m.as_str();
            t.chars().any(|c| c.is_ascii_digit())
                && t.chars().any(|c| c.is_ascii_uppercase())
                && t.chars().any(|c| c.is_ascii_lowercase())
        })
}

/// Whether a header `name: value` is copied: a plain header name that
/// doesn't look secret ([`secret_header`]) and isn't the entry's key
/// header (`apiKeyHeader`, `key_header`), and a value that reads neither
/// the environment nor a file, isn't `Bearer …` or `Basic …`, and doesn't
/// look like a key.
fn header_kept(name: &str, value: &Value, key_header: Option<&str>) -> bool {
    header_name(name)
        && !secret_header(name)
        && key_header.is_none_or(|k| !k.eq_ignore_ascii_case(name))
        && value.as_str().is_some_and(|v| {
            let lower = v.trim_start().to_ascii_lowercase();
            !substituted(v)
                && !token_like(v)
                && !lower.starts_with("bearer ")
                && !lower.starts_with("basic ")
        })
}

/// Whether the swap commands `swap` are copied: nothing in them reads
/// the environment or a file, mentions a key (`key`, `pass`, `token`,
/// `secret`, `auth`, `bearer`), passes `-u user:password`, or looks like
/// a key ([`token_like`]).
fn swap_kept(swap: &Value) -> bool {
    let text = swap.to_string();
    let lower = text.to_ascii_lowercase();
    let user = regex::Regex::new(r"-u\s*\S*:").unwrap();
    let joined: String = swap
        .as_object()
        .into_iter()
        .flat_map(|o| o.values())
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(" ");
    !substituted(&text)
        && !["key", "pass", "token", "secret", "auth", "bearer"]
            .iter()
            .any(|w| lower.contains(w))
        && !user.is_match(&joined)
        && !token_like(&text)
}

/// Scrubbing a kept part of the entry, noting what goes.
struct Scrub {
    /// What went, by path (`body.user_token`), never a value.
    gone: Vec<String>,
    /// Headers that went, by name.
    headers: Vec<String>,
    /// The entry's `apiKeyHeader`, never copied as a header.
    key_header: Option<String>,
}

impl Scrub {
    /// `v` at `path` without credential-named fields ([`secret_name`]),
    /// headers that aren't kept ([`header_kept`], as an object or a list
    /// of pairs), strings that read the environment or a file or look
    /// like a key, and with URLs bare ([`bare_url`]).
    fn clean(&mut self, v: &Value, path: &str) -> Option<Value> {
        let at = |k: &str| {
            if path.is_empty() {
                k.to_string()
            } else {
                format!("{path}.{k}")
            }
        };
        match v {
            Value::String(s) if substituted(s) => {
                self.gone.push(path.to_string());
                None
            }
            Value::String(s) if s.contains("://") => match bare_url(s) {
                Some(u) => {
                    if u != *s && u.trim_end_matches('/') != s.trim_end_matches('/') {
                        self.gone
                            .push(format!("{path} (its URL's userinfo, query or fragment)"));
                    }
                    Some(Value::String(u))
                }
                None => {
                    self.gone.push(path.to_string());
                    None
                }
            },
            Value::Object(o) => {
                let mut out = Map::new();
                for (k, x) in o {
                    if normalized(k) == "headers" {
                        if let Some(h) = self.headers(x, &at(k)) {
                            out.insert(k.clone(), h);
                        }
                    } else if secret_name(k) || substituted(k) {
                        self.gone.push(at(k));
                    } else if let Some(x) = self.clean(x, &at(k)) {
                        out.insert(k.clone(), x);
                    }
                }
                Some(Value::Object(out))
            }
            Value::Array(a) => Some(Value::Array(
                a.iter()
                    .enumerate()
                    .filter_map(|(i, x)| self.clean(x, &format!("{path}[{i}]")))
                    .collect(),
            )),
            _ => Some(v.clone()),
        }
    }

    /// The headers `v` at `path` keeps ([`header_kept`]): an object of
    /// names and values, or a list of `[name, value]` pairs.
    fn headers(&mut self, v: &Value, path: &str) -> Option<Value> {
        match v {
            Value::Object(o) => Some(Value::Object(
                o.iter()
                    .filter(|(k, x)| {
                        let keep = header_kept(k, x, self.key_header.as_deref());
                        if !keep {
                            self.gone.push(format!("{path}.{k}"));
                            self.headers.push(k.to_string());
                        }
                        keep
                    })
                    .map(|(k, x)| (k.clone(), x.clone()))
                    .collect(),
            )),
            Value::Array(a) => Some(Value::Array(
                a.iter()
                    .filter(|pair| {
                        let (name, value) = match pair.as_array().map(Vec::as_slice) {
                            Some([Value::String(n), x]) => (n.clone(), x.clone()),
                            _ => (String::new(), Value::Null),
                        };
                        let keep = header_kept(&name, &value, self.key_header.as_deref());
                        if !keep {
                            let shown = if header_name(&name) { name } else { "?".into() };
                            self.gone.push(format!("{path}.{shown}"));
                            self.headers.push(shown);
                        }
                        keep
                    })
                    .cloned()
                    .collect(),
            )),
            _ => {
                self.gone.push(path.to_string());
                None
            }
        }
    }
}

/// Whether `s` is a plain HTTP header name.
fn header_name(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c))
}

/// Whether `s` may be an environment variable's name.
fn var_name(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with(|c: char| c.is_ascii_digit())
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The settings of `provider` the agent's own sign-in can stand in for
/// (#274), in the order its Telchar reads them: `apiKey`, read as a key
/// by every provider before its key variables and its saved key;
/// Snowflake's `token`, which it reads before `apiKey` and the saved
/// key; and SAP AI Core's `serviceKey`, which it reads after
/// `AICORE_SERVICE_KEY` and before a service key saved as its key.
fn key_settings(provider: &str) -> &'static [&'static str] {
    if provider == crate::providers::snowflake::ID {
        &["token", "apiKey", "api_key"]
    } else if provider == crate::providers::sap::ID {
        &["serviceKey", "service_key", "apiKey", "api_key"]
    } else {
        &["apiKey", "api_key"]
    }
}

/// The agent's own copy of the user's provider entry (#274), and what it
/// leaves out.
#[derive(Debug, Clone, PartialEq)]
pub struct OwnCopy {
    /// The entry its config gets ([`own_provider_entry`]).
    pub entry: Value,
    /// What of the user's entry it leaves out, by name or path
    /// (`headers.Authorization`, `settings.apiKey`, `body.user_token`),
    /// never a value.
    pub left_out: Vec<String>,
    /// The headers it copies, by name, wherever they are.
    pub headers: Vec<String>,
    /// What it leaves out that may be a credential the provider needs,
    /// besides the key the wizard offers for the agent's store: headers,
    /// query parameters, Vertex's `accessToken`.
    pub credentials: Vec<String>,
}

/// The user's provider entry `def` as the agent's own provider gets it
/// (#274), and what it leaves out: [`without_secrets`], the classifier's
/// allowlist, and besides it [`OWN_SETTINGS_KEPT`]; `body`, `options`,
/// `cache`, `compaction` and `compatibility`, and each model's `body`,
/// `options` and `variants`, scrubbed ([`Scrub`]); the headers that
/// don't look secret ([`header_kept`]); and `swap` when nothing in it
/// looks like a key ([`swap_kept`]). `queryParams` and every credential
/// go. A key `{env:VAR}` becomes `VAR` in `env`, the variables its key is
/// read from, so a service environment that sets it still serves: no
/// secret is copied, and the agent's key comes from its own environment
/// or its own store.
pub fn own_copy(provider: &str, def: &Value) -> OwnCopy {
    let mut out = without_secrets(def);
    let mut scrub = Scrub {
        gone: Vec::new(),
        headers: Vec::new(),
        key_header: ["apiKeyHeader", "api_key_header"]
            .iter()
            .find_map(|k| def["settings"][*k].as_str().map(str::to_string)),
    };
    let mut credentials = Vec::new();
    let Some(o) = def.as_object() else {
        return OwnCopy {
            entry: out,
            left_out: Vec::new(),
            headers: Vec::new(),
            credentials,
        };
    };
    let out_o = out.as_object_mut().unwrap();
    if let Some(settings) = o.get("settings").and_then(Value::as_object) {
        let mut kept = Map::new();
        for (k, v) in settings {
            let Some((field, _)) = OWN_SETTINGS_KEPT
                .iter()
                .find(|(_, names)| names.contains(&k.as_str()))
            else {
                continue;
            };
            let keep = match *field {
                "api_key_header" => v.as_str().is_some_and(header_name),
                _ => !matches!(v, Value::String(s) if substituted(s)),
            };
            if keep {
                if let Some(v) = scrub.clean(v, &format!("settings.{k}")) {
                    kept.insert(k.clone(), v);
                }
            }
        }
        if !kept.is_empty() {
            let s = out_o.entry("settings").or_insert_with(|| json!({}));
            if let Some(s) = s.as_object_mut() {
                s.extend(kept);
            }
        }
        for k in ["accessToken", "access_token"] {
            if settings.contains_key(k) {
                credentials.push(format!("settings.{k}"));
            }
        }
        for k in ["queryParams", "query_params"] {
            if let Some(q) = settings.get(k).and_then(Value::as_object) {
                credentials.extend(q.keys().map(|n| format!("query parameter {n}")));
            }
        }
    }
    for k in OWN_ENTRY_KEPT {
        if let Some(v) = o.get(*k) {
            if let Some(v) = scrub.clean(v, k) {
                out_o.insert(k.to_string(), v);
            }
        }
    }
    if let Some(h) = o.get("headers") {
        if let Some(h) = scrub.headers(h, "headers") {
            if h.as_object().is_some_and(|m| !m.is_empty())
                || h.as_array().is_some_and(|a| !a.is_empty())
            {
                out_o.insert("headers".into(), h);
            }
        }
    }
    if let Some(swap) = o.get("swap") {
        if swap_kept(swap) {
            out_o.insert("swap".into(), swap.clone());
        }
    }
    if let (Some(models), Some(Value::Object(out_models))) = (
        o.get("models").and_then(Value::as_object),
        out_o.get_mut("models"),
    ) {
        for (id, m) in models {
            let (Some(m), Some(Value::Object(dst))) = (m.as_object(), out_models.get_mut(id))
            else {
                continue;
            };
            for k in OWN_MODEL_KEPT {
                if let Some(v) = m.get(*k) {
                    if let Some(v) = scrub.clean(v, &format!("models.{id}.{k}")) {
                        dst.insert(k.to_string(), v);
                    }
                }
            }
        }
    }
    let vars: Vec<String> = o
        .get("settings")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|s| {
            key_settings(provider)
                .iter()
                .filter_map(|k| s.get(*k).and_then(Value::as_str))
        })
        .filter_map(|v| {
            v.trim()
                .strip_prefix("{env:")
                .and_then(|r| r.strip_suffix('}'))
                .filter(|n| var_name(n))
                .map(str::to_string)
        })
        .collect();
    if !vars.is_empty() {
        let env = out_o.entry("env").or_insert_with(|| json!([]));
        if !env.is_array() {
            *env = json!([]);
        }
        let env = env.as_array_mut().unwrap();
        for v in vars {
            if !env.iter().any(|e| e.as_str() == Some(v.as_str())) {
                env.push(Value::String(v));
            }
        }
    }
    // What's gone: whole fields and settings, then what scrubbing took.
    let mut left_out: Vec<String> = o
        .keys()
        .filter(|k| *k != "settings" && out.get(k.as_str()).is_none())
        .cloned()
        .collect();
    if let Some(s) = o.get("settings").and_then(Value::as_object) {
        left_out.extend(
            s.keys()
                .filter(|k| out["settings"].get(k.as_str()).is_none())
                .map(|k| format!("settings.{k}")),
        );
    }
    for g in scrub.gone {
        if !left_out.contains(&g) {
            left_out.push(g);
        }
    }
    credentials.extend(scrub.headers.iter().map(|h| format!("header {h}")));
    let mut headers = Vec::new();
    collect_headers(&out, &mut headers);
    OwnCopy {
        entry: out,
        left_out,
        headers,
        credentials,
    }
}

/// The names of every header in `v`, wherever they are.
fn collect_headers(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(o) => {
            for (k, x) in o {
                if normalized(k) == "headers" {
                    let names: Vec<String> = match x {
                        Value::Object(h) => h.keys().cloned().collect(),
                        Value::Array(a) => a
                            .iter()
                            .filter_map(|p| p.get(0).and_then(Value::as_str).map(str::to_string))
                            .collect(),
                        _ => Vec::new(),
                    };
                    for n in names {
                        if !out.contains(&n) {
                            out.push(n);
                        }
                    }
                } else {
                    collect_headers(x, out);
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|x| collect_headers(x, out)),
        _ => {}
    }
}

/// The user's provider entry `def` as the agent's own provider gets it
/// ([`own_copy`]).
pub fn own_provider_entry(provider: &str, def: &Value) -> Value {
    own_copy(provider, def).entry
}

/// What the user's provider entry `def` has that the agent's own copy
/// leaves out, by name ([`OwnCopy::left_out`]).
pub fn own_entry_left_out(provider: &str, def: &Value) -> Vec<String> {
    own_copy(provider, def).left_out
}

/// Where the user's config gives a provider's key (#274).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyRef {
    /// Written in the file.
    Literal,
    /// `{env:VAR}`: read from the variable.
    Env(String),
    /// `{file:PATH}`: read from the file, as written.
    File(String),
    /// Text and references together.
    Mixed,
}

/// The key the user's provider entry gives in their config, which the
/// agent's own copy leaves out (#274).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigKey {
    /// The setting, as written (`apiKey`, `api_key`, Snowflake's `token`,
    /// SAP's `serviceKey`).
    pub setting: String,
    pub from: KeyRef,
    /// Its value as the user's own Telchar reads it here, if it reads one.
    pub value: Option<String>,
}

/// The key the user's entry `def` for `provider` gives ([`key_settings`],
/// the first set), read as the user's own Telchar reads it: `{env:}`
/// through `env`, `{file:}` with `~/` the user's `home` and other paths
/// relative to their config folder `base`. `None` when it gives none.
pub fn config_key(
    provider: &str,
    def: &Value,
    base: &Path,
    home: &Path,
    env: &dyn Fn(&str) -> Option<String>,
) -> Option<ConfigKey> {
    let settings = def.get("settings")?.as_object()?;
    let (setting, raw) = key_settings(provider).iter().find_map(|k| {
        settings
            .get(*k)
            .and_then(Value::as_str)
            .filter(|v| !v.trim().is_empty())
            .map(|v| (k.to_string(), v.trim().to_string()))
    })?;
    let re = regex::Regex::new(r"\{(env|file):([^}]+)\}").unwrap();
    let refs: Vec<_> = re.captures_iter(&raw).collect();
    let from = match refs.as_slice() {
        [] => KeyRef::Literal,
        [c] if c[0].len() == raw.len() && &c[1] == "env" => KeyRef::Env(c[2].to_string()),
        [c] if c[0].len() == raw.len() => KeyRef::File(c[2].to_string()),
        _ => KeyRef::Mixed,
    };
    let value = re
        .replace_all(&raw, |c: &regex::Captures| {
            if &c[1] == "env" {
                env(&c[2]).unwrap_or_default()
            } else {
                let p = match c[2].strip_prefix("~/") {
                    Some(rest) => home.join(rest),
                    None => base.join(&c[2]),
                };
                std::fs::read_to_string(p)
                    .map(|t| t.trim().to_string())
                    .unwrap_or_default()
            }
        })
        .trim()
        .to_string();
    Some(ConfigKey {
        setting,
        from,
        value: (!value.is_empty()).then_some(value),
    })
}

/// Where an MCP server's secret comes from, as its definition writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretSource {
    /// `{env:VAR}`: the variable, in the user's environment.
    Env(String),
    /// `{file:PATH}`: the file (`~/` is the user's home; relative to the
    /// user's config folder otherwise).
    File(String),
}

/// One secret an MCP server's definition reads, and the file in the
/// agent's `secrets` folder a copy of it goes in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretRef {
    /// As written: `{env:VAR}` or `{file:PATH}`.
    pub placeholder: String,
    pub source: SecretSource,
    /// The copy's file name in `secrets/`.
    pub file: String,
}

/// The secrets MCP server `server`'s definition `def` reads, each once, in
/// the order written.
pub fn secret_refs(server: &str, def: &Value) -> Vec<SecretRef> {
    let text = def.to_string();
    let re = regex::Regex::new(r"\{(env|file):([^}]+)\}").unwrap();
    let mut out: Vec<SecretRef> = Vec::new();
    let safe = |s: &str| -> String {
        s.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    };
    for c in re.captures_iter(&text) {
        let placeholder = c[0].to_string();
        if out.iter().any(|r| r.placeholder == placeholder) {
            continue;
        }
        let (source, file) = if &c[1] == "env" {
            let var = c[2].to_string();
            let file = format!("mcp-{}-{}", safe(server), safe(&var));
            (SecretSource::Env(var), file)
        } else {
            let raw = c[2].to_string();
            let base = Path::new(&raw)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "file".into());
            let mut file = format!("mcp-{}-{}", safe(server), safe(&base));
            let mut n = 2;
            while out.iter().any(|r| r.file == file) {
                file = format!("mcp-{}-{}-{n}", safe(server), safe(&base));
                n += 1;
            }
            (SecretSource::File(raw), file)
        };
        out.push(SecretRef {
            placeholder,
            source,
            file,
        });
    }
    out
}

/// `def` with every secret it reads replaced by a `{file:…}` of its copy in
/// `secrets` ([`secret_refs`]).
pub fn with_copied_secrets(server: &str, def: &Value, secrets: &Path) -> Value {
    let mut text = def.to_string();
    for r in secret_refs(server, def) {
        let to = format!("{{file:{}}}", secrets.join(&r.file).display());
        // The placeholder sits inside a JSON string, so the path is escaped
        // as one.
        let to = serde_json::to_string(&to).unwrap();
        text = text.replace(&r.placeholder, &to[1..to.len() - 1]);
    }
    serde_json::from_str(&text).unwrap_or_else(|_| def.clone())
}

/// The agent's own `telchar.json`, from its answers and the user's setup:
/// the chosen provider's definition is copied in without its key
/// ([`own_provider_entry`]), and the MCP servers' definitions.
pub fn config_json(a: &Answers, layout: &Layout, user: &UserSetup) -> Value {
    let mut c = Map::new();
    c.insert(
        "$comment".into(),
        json!(format!(
            "Written by telchar headless for the agent {} from its agent.json; changes here are replaced when it's saved again.",
            a.name
        )),
    );
    if let Some(m) = a.model_spec() {
        c.insert("model".into(), json!(m));
    }
    if let Some(ag) = &a.agent {
        c.insert("default_agent".into(), json!(ag));
    }
    // On the local bus; never on tailbus through its config, whatever a
    // session's environment says: an agent on tailbus (D126) joins it
    // itself, from its answers. No folder warning for its own folders.
    c.insert("bus".into(), json!(true));
    c.insert("tailbus".into(), json!(false));
    c.insert("repo_warning".into(), json!(false));
    let mut providers = Map::new();
    // Auto mode's settings, the user's own (D113), and the classifier's
    // provider when it isn't the agent's, without its key. On Claude
    // Code's own tools too (#285): there they judge the agent's Telchar
    // tools, and Claude Code's own auto mode judges Claude Code's.
    if let Some(copy) = auto_mode_copy(a, user) {
        if let Some(p) = classifier_provider(a, user) {
            providers.insert(p.clone(), without_secrets(&user.providers[&p]));
        }
        c.insert("autoMode".into(), copy);
    }
    if let Some(p) = &a.provider {
        // Through the allowlist (#274): its key comes from its own
        // sign-in, never from text in this file.
        if let Some(def) = user.providers.get(p) {
            providers.insert(p.clone(), own_provider_entry(p, def));
        }
        if let Some(url) = &a.base_url {
            let entry = providers.entry(p.clone()).or_insert_with(|| json!({}));
            if !entry.is_object() {
                *entry = json!({});
            }
            let settings = entry
                .as_object_mut()
                .unwrap()
                .entry("settings".to_string())
                .or_insert_with(|| json!({}));
            if !settings.is_object() {
                *settings = json!({});
            }
            settings
                .as_object_mut()
                .unwrap()
                .insert("baseURL".into(), json!(url));
        }
        if let Some(api) = a
            .api
            .as_ref()
            .filter(|_| p == crate::providers::bifrost::ID)
        {
            let entry = providers.entry(p.clone()).or_insert_with(|| json!({}));
            if !entry.is_object() {
                *entry = json!({});
            }
            let settings = entry
                .as_object_mut()
                .unwrap()
                .entry("settings".to_string())
                .or_insert_with(|| json!({}));
            if !settings.is_object() {
                *settings = json!({});
            }
            settings
                .as_object_mut()
                .unwrap()
                .insert("api".into(), json!(api));
        }
    }
    if let Some(t) = a.claude_tools {
        let entry = providers
            .entry("claude-agent".to_string())
            .or_insert_with(|| json!({}));
        if !entry.is_object() {
            *entry = json!({});
        }
        let settings = entry
            .as_object_mut()
            .unwrap()
            .entry("settings".to_string())
            .or_insert_with(|| json!({}));
        if !settings.is_object() {
            *settings = json!({});
        }
        settings.as_object_mut().unwrap().insert(
            "tools".into(),
            json!(match t {
                ClaudeTools::Claude => "claude",
                ClaudeTools::Telchar => "telchar",
            }),
        );
    }
    if !providers.is_empty() {
        c.insert("providers".into(), Value::Object(providers));
    }
    if !a.deny.is_empty() {
        c.insert(
            "permissions".into(),
            Value::Array(
                a.deny
                    .iter()
                    .map(|d| json!({"action": d.action, "resource": d.resource, "effect": "deny"}))
                    .collect(),
            ),
        );
        // With per-repo copies, the deny rules are policy statements too:
        // a policy deny wins whatever the rules say, and this file's
        // statements have the final say over a per-repo file's (D110), so
        // a repository's config can't lift them.
        if !user.per_repo.is_empty() {
            c.insert(
                "policies".into(),
                Value::Array(
                    a.deny
                        .iter()
                        .map(|d| {
                            // A policy's pattern is matched as written, so
                            // `~` is the agent's home here, as rules have it.
                            let resource = match d.resource.strip_prefix("~/") {
                                Some(rest) => format!("{}/{rest}", layout.home().display()),
                                None if d.resource == "~" => layout.home().display().to_string(),
                                None => d.resource.clone(),
                            };
                            json!({
                                "action": "tool.use",
                                "resource": format!("{}:{resource}", d.action),
                                "effect": "deny",
                                "message": format!("{} must never do this: a deny rule of the agent's own", a.name),
                            })
                        })
                        .collect(),
                ),
            );
        }
    }
    // The user's own agent it runs as is copied in; a built-in one needs
    // nothing.
    let mut agents = Map::new();
    if let Some(ag) = &a.agent {
        if !crate::agent::BUILTIN.contains(&ag.as_str()) {
            if let Some(def) = user.agents.get(ag).filter(|d| d.is_object()) {
                agents.insert(ag.clone(), def.clone());
            }
        }
    }
    if let Some(n) = a.steps {
        let agent = a.agent.clone().unwrap_or_else(|| "build".into());
        let entry = agents.entry(agent).or_insert_with(|| json!({}));
        if let Some(o) = entry.as_object_mut() {
            o.insert("steps".into(), json!(n));
        }
    }
    if !agents.is_empty() {
        c.insert("agents".into(), Value::Object(agents));
    }
    if let Some(w) = &a.websearch {
        c.insert("websearch".into(), json!({"mode": w}));
    }
    // Only the agent's own extra folders: a request's worktree and its
    // repository's `.git` are given to that request alone, when it's
    // served, and checked at each command (D110, `agent_requests`).
    if !a.sandbox_write.is_empty() {
        c.insert("sandbox".into(), json!({"write": a.sandbox_write}));
    }
    let servers: Map<String, Value> = a
        .mcp
        .iter()
        .filter_map(|n| {
            user.mcp.get(n).map(|d| {
                let d = if a.mcp_secrets.contains(n) {
                    with_copied_secrets(n, d, &layout.secrets())
                } else {
                    d.clone()
                };
                (n.clone(), d)
            })
        })
        .collect();
    if !servers.is_empty() {
        c.insert("mcp".into(), json!({"servers": servers}));
    }
    if !a.skills.is_empty() {
        c.insert("skills".into(), json!(a.skills));
    }
    Value::Object(c)
}

/// The agent's own `AGENTS.md`: how it works in worktrees, how it commits
/// and signs.
pub fn agents_md(a: &Answers, layout: &Layout) -> String {
    let mut out = format!(
        "# Headless agent {}\n\nWritten by `telchar headless` from this agent's answers; changes here are replaced when they're saved again.\n\nYou are a headless agent: you take requests from the user's own Telchar sessions on this machine, over the local bus. Answer each request with what you did, what you didn't and why.\n",
        a.name
    );
    if a.repositories.is_empty() {
        out.push_str(&format!(
            "\n## Where you work\n\nYou work in `{}`.\n",
            layout.workspace().display()
        ));
    } else {
        out.push_str(
            "\n## Where you work\n\nYou work in these repositories, and in no other folder:\n\n",
        );
        for r in &a.repositories {
            let default = if a.default_repository.as_deref() == Some(r.name.as_str()) {
                " (the default)"
            } else {
                ""
            };
            out.push_str(&format!(
                "- `{}`: `{}`{default}\n",
                r.name,
                r.path.display()
            ));
        }
        out.push_str(&format!(
            "\n- Telchar makes a git worktree for each request, under `{wt}/REPOSITORY/TASK` on a new branch `{name}/TASK`, and starts you in it: the request's first line says which repository, worktree, branch and folder. Work and commit only there. Never change a repository's own checkout, and don't make worktrees yourself.\n- A request names its repository in Telchar's `repo` field, not in its text (no field: the default). If its text asks for another repository, don't do it there: say the request must be sent with `repo`.\n- A worktree you leave with no changes and no commits is removed when you're done.\n- Name the repository and the branch in your answer.\n",
            wt = layout.worktrees().display(),
            name = a.name,
        ));
    }
    out.push_str("\n## Builds\n\n- Build caches are set up for your shell commands: Go, npm, pip, uv and Maven keep theirs in Telchar's own caches folder, through the variables your commands get (`GOPATH`, `GOMODCACHE`, `GOCACHE`, `npm_config_cache`, `PIP_CACHE_DIR`, `UV_CACHE_DIR`, `MAVEN_OPTS`). `HOME=` in front of a command isn't needed: don't add it.\n");
    out.push_str("\n## Commits\n\n");
    if a.git.signoff {
        out.push_str("- Sign off every commit: `git commit -s`.\n");
    }
    match &a.signing {
        Signing::User { .. } => out.push_str(
            "- Commit unsigned: your git config sets `commit.gpgsign false`, and the user signs your work afterwards. Don't try to sign.\n- Commit on your task's branch, never push it, and name the branch in your answer.\n",
        ),
        Signing::Agent { .. } => out.push_str(
            "- Your commits and tags are signed with your own key, as your git config sets. If signing fails, stop and say what failed.\n- Never push unless the request asks you to.\n",
        ),
    }
    out
}

/// `v` as a git config value: quoted, `\` and `"` escaped.
fn git_value(v: &str) -> String {
    format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The agent's own git config: its identity and how it signs.
pub fn gitconfig(a: &Answers) -> String {
    let mut out = String::from("# Written by telchar headless from this agent's answers.\n");
    let mut user = Vec::new();
    if let Some(n) = &a.git.name {
        user.push(format!("\tname = {}\n", git_value(n)));
    }
    if let Some(e) = &a.git.email {
        user.push(format!("\temail = {}\n", git_value(e)));
    }
    if let Signing::Agent { subkey } = &a.signing {
        let k = subkey.trim_end_matches('!');
        user.push(format!("\tsigningkey = {}\n", git_value(&format!("{k}!"))));
    }
    if !user.is_empty() {
        out.push_str("[user]\n");
        out.extend(user);
    }
    let sign = if a.has_key() { "true" } else { "false" };
    out.push_str(&format!(
        "[commit]\n\tgpgsign = {sign}\n[tag]\n\tgpgSign = {sign}\n"
    ));
    out
}

/// Whether to make a new agent or change an existing one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    New,
    Update,
}

/// Make `dir` a private (0700) folder of this user's that isn't a
/// symlink, creating it; its parent must exist.
#[cfg(unix)]
pub(crate) fn private_folder(dir: &Path) -> Result<(), String> {
    crate::daemon::fs::secure_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))
}

#[cfg(not(unix))]
pub(crate) fn private_folder(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))
}

/// Replace `path` with `bytes` (0600), never through a symlink: a new file
/// renamed over it.
fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
        return Err(format!("{} is a folder", path.display()));
    }
    crate::paths::write_private(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
}

/// Make `path` an empty 0600 file if it isn't there; refuse a symlink or
/// anything but a file.
fn touch_private(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let m = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        if !m.is_file() {
            return Err(format!("{} isn't a file", path.display()));
        }
        crate::paths::tighten(path).map_err(|e| e.to_string())
    }
    #[cfg(not(unix))]
    {
        std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)
            .map(|_| ())
            .map_err(|e| format!("{}: {e}", path.display()))
    }
}

/// The config the answers made last, in an agent's folder: what its
/// `telchar.json` has beyond it was set by hand (#405).
pub const GENERATED: &str = "config.generated.json";

/// Provider settings the answers own: never kept from a hand edit (the
/// answers say them, or that there's none).
const OWNED_SETTINGS: &[&str] = &["api", "baseURL", "openaiBaseURL", "tools"];

/// The config agent `layout` gets: `generated` from its answers, and,
/// changing one that's saved (`update`), the provider settings set by
/// hand in its `telchar.json` since ([`keep_provider_settings`]).
pub fn config_to_save(layout: &Layout, mut generated: Value, update: bool) -> Value {
    if !update {
        return generated;
    }
    let read = |p: PathBuf| {
        std::fs::read(p)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
    };
    if let Some(old) = read(layout.config_dir().join("telchar.json")) {
        let made = read(layout.dir().join(GENERATED));
        keep_provider_settings(&mut generated, &old, made.as_ref());
    }
    generated
}

/// What `old` has that `made` doesn't, or has otherwise: its hand edits.
fn hand_set(old: &Value, made: &Value) -> Option<Value> {
    match (old, made) {
        (Value::Object(o), Value::Object(m)) => {
            let mut out = Map::new();
            for (k, v) in o {
                match m.get(k) {
                    None => {
                        out.insert(k.clone(), v.clone());
                    }
                    Some(mv) => {
                        if let Some(d) = hand_set(v, mv) {
                            out.insert(k.clone(), d);
                        }
                    }
                }
            }
            (!out.is_empty()).then_some(Value::Object(out))
        }
        (o, m) if o == m => None,
        (o, _) => Some(o.clone()),
    }
}

/// Into the agent's newly made config `new`, the provider settings set by
/// hand in its previous config `old` (#405): what differs from `made`, the
/// config its answers made last (all of `old` when there's no such copy,
/// an agent saved before it was kept), for a provider `new` also has.
/// They pass the allowlist the user's own entry does, so a key or a
/// secret-looking header is never kept, and settings the answers own
/// (`api`, `baseURL`, `openaiBaseURL`, `tools`) never are. What the
/// answers give wins; a setting the answers or the user's entry dropped
/// is gone, since it was in `made`.
pub fn keep_provider_settings(new: &mut Value, old: &Value, made: Option<&Value>) {
    fn fill(new: &mut Value, old: &Value) {
        let (Some(n), Some(o)) = (new.as_object_mut(), old.as_object()) else {
            return;
        };
        for (k, v) in o {
            match n.get_mut(k) {
                None => {
                    n.insert(k.clone(), v.clone());
                }
                Some(x) if x.is_object() && v.is_object() => fill(x, v),
                Some(_) => {}
            }
        }
    }
    let Some(old_providers) = old["providers"].as_object() else {
        return;
    };
    let Some(new_providers) = new.get_mut("providers").and_then(Value::as_object_mut) else {
        return;
    };
    for (id, entry) in new_providers.iter_mut() {
        let Some(o) = old_providers.get(id) else {
            continue;
        };
        let by_hand = match made.map(|m| &m["providers"][id]) {
            Some(m) if !m.is_null() => hand_set(o, m),
            _ => Some(o.clone()),
        };
        let Some(by_hand) = by_hand else {
            continue;
        };
        let mut kept = own_provider_entry(id, &by_hand);
        if let Some(s) = kept.get_mut("settings").and_then(Value::as_object_mut) {
            for k in OWNED_SETTINGS {
                s.remove(*k);
            }
        }
        fill(entry, &kept);
    }
}

/// The names of the agents in `root`, sorted.
pub fn list(root: &Path) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out: Vec<String> = rd
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| valid_name(n))
        .filter(|n| !draft_only(&root.join(n)))
        .collect();
    out.sort();
    out
}

/// Whether the folder `dir` holds a wizard's draft and no answers: an
/// agent not saved yet (#404).
fn draft_only(dir: &Path) -> bool {
    std::fs::symlink_metadata(dir.join(FILE)).is_err()
        && std::fs::symlink_metadata(dir.join(DRAFT)).is_ok_and(|m| m.is_file())
}

/// Write agent `name`'s wizard draft in its folder in `root` (0600, never
/// through a symlink), making the folder (0700) when it isn't there yet.
pub fn write_draft(root: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    let layout = Layout::new(root, name)?;
    if let Some(parent) = root.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    private_folder(root)?;
    let dir = layout.dir();
    if std::fs::symlink_metadata(&dir).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(format!("{} is a symlink; refusing it", dir.display()));
    }
    private_folder(&dir)?;
    write_file(&dir.join(DRAFT), bytes)
}

/// Agent `name`'s wizard draft in `root`, if there's one.
pub fn read_draft(root: &Path, name: &str) -> Option<Vec<u8>> {
    let layout = Layout::new(root, name).ok()?;
    let dir = layout.dir();
    if std::fs::symlink_metadata(&dir)
        .ok()?
        .file_type()
        .is_symlink()
    {
        return None;
    }
    read_nofollow(&dir.join(DRAFT)).ok()
}

/// Remove agent `name`'s wizard draft in `root`, and its folder when the
/// draft was all it held.
pub fn remove_draft(root: &Path, name: &str) {
    let Ok(layout) = Layout::new(root, name) else {
        return;
    };
    let dir = layout.dir();
    if std::fs::symlink_metadata(&dir).is_ok_and(|m| m.file_type().is_symlink()) {
        return;
    }
    let _ = std::fs::remove_file(dir.join(DRAFT));
    // Only an empty folder goes.
    let _ = std::fs::remove_dir(&dir);
}

/// Save `a` in `root` (new, or changing an existing agent), with its
/// folders, log and generated files, and the answers last. Nothing is
/// written when the answers can't be saved.
pub fn save(root: &Path, a: &Answers, mode: Mode, user: &UserSetup) -> Result<Layout, String> {
    a.check(root, &user.homes)?;
    let layout = Layout::new(root, &a.name)?;
    let text = gitconfig(a);
    let md = agents_md(a, &layout);
    let generated = config_json(a, &layout, user);
    let cfg = config_to_save(&layout, generated.clone(), mode == Mode::Update);
    let cfg = serde_json::to_vec_pretty(&cfg).map_err(|e| e.to_string())?;
    let generated = serde_json::to_vec_pretty(&generated).map_err(|e| e.to_string())?;
    // Written in this Telchar's format: a version 1 agent becomes version
    // 2 only now, when it's saved.
    let mut current = a.clone();
    current.version = VERSION;
    let answers = serde_json::to_vec_pretty(&current).map_err(|e| e.to_string())?;
    let copies: Vec<(String, Vec<u8>, &RepoConfig)> = user
        .per_repo
        .iter()
        .map(|c| {
            serde_json::to_vec_pretty(&c.doc)
                .map(|b| (c.copy_name(), b, c))
                .map_err(|e| e.to_string())
        })
        .collect::<Result<_, _>>()?;
    // Names that would meet (in any case: the disk may ignore it) are
    // refused, never one copy written over another.
    let mut seen = std::collections::HashMap::new();
    for (name, _, c) in &copies {
        if let Some(first) = seen.insert(name.to_lowercase(), *c) {
            return Err(format!(
                "your per-repo files {} (for {}) and {} (for {}) would both be copied as {name}: rename one of them",
                first.file, first.repository, c.file, c.repository
            ));
        }
    }
    if let Some(parent) = root.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    private_folder(root)?;
    let dir = layout.dir();
    match mode {
        Mode::New => {
            // A folder holding only the wizard's draft (#404) isn't an
            // agent: it goes, and the folder is made below as for any
            // new agent.
            if draft_only(&dir) {
                remove_draft(root, &a.name);
            }
            // Made here and only here: two wizards making the same name
            // can't both succeed.
            #[cfg(unix)]
            let made = {
                use std::os::unix::fs::DirBuilderExt;
                std::fs::DirBuilder::new().mode(0o700).create(&dir)
            };
            #[cfg(not(unix))]
            let made = std::fs::create_dir(&dir);
            match made {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    return Err(format!("there's already an agent called {}", a.name))
                }
                Err(e) => return Err(format!("{}: {e}", dir.display())),
            }
        }
        Mode::Update => {
            if std::fs::symlink_metadata(layout.answers()).is_err() {
                return Err(format!("there's no agent called {}", a.name));
            }
        }
    }
    private_folder(&dir)?;
    for d in [
        layout.home(),
        layout.workspace(),
        layout.secrets(),
        layout.worktrees(),
        layout.home().join(".config"),
        layout.config_dir(),
    ] {
        private_folder(&d)?;
    }
    if a.has_key() {
        private_folder(&layout.gnupg())?;
    }
    touch_private(&layout.log())?;
    write_per_repo(&layout, &copies)?;
    write_file(&layout.config_dir().join("telchar.json"), &cfg)?;
    // What the answers made, beside it: what differs from it later was
    // set by hand ([`config_to_save`]).
    write_file(&layout.dir().join(GENERATED), &generated)?;
    write_file(&layout.config_dir().join("AGENTS.md"), md.as_bytes())?;
    write_file(&layout.gitconfig(), text.as_bytes())?;
    write_file(&layout.answers(), &answers)?;
    Ok(layout)
}

/// Write agent `layout`'s answers `a` alone, as [`save`] writes them.
pub fn save_answers(layout: &Layout, a: &Answers) -> Result<(), String> {
    let mut current = a.clone();
    current.version = VERSION;
    let bytes = serde_json::to_vec_pretty(&current).map_err(|e| e.to_string())?;
    write_file(&layout.answers(), &bytes)
}

/// Replace the agent's per-repo copies (its config folder's `projects/`)
/// with `copies`: the old ones go, so a file left out or no longer
/// matching is gone too. Never through a symlink.
fn write_per_repo(
    layout: &Layout,
    copies: &[(String, Vec<u8>, &RepoConfig)],
) -> Result<(), String> {
    let dir = layout.per_repo_dir();
    match std::fs::symlink_metadata(&dir) {
        Ok(m) if m.is_dir() => {
            std::fs::remove_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?
        }
        Ok(_) => {
            return Err(format!(
                "{} isn't a folder; Telchar leaves it alone",
                dir.display()
            ))
        }
        Err(_) => {}
    }
    if copies.is_empty() {
        return Ok(());
    }
    private_folder(&dir)?;
    for (name, bytes, c) in copies {
        write_file(&dir.join(format!("{name}.json")), bytes)?;
        if c.folder.is_empty() {
            continue;
        }
        let base = dir.join(name);
        private_folder(&base)?;
        for (rel, bytes) in &c.folder {
            if rel.components().any(|p| !matches!(p, Component::Normal(_))) {
                return Err(format!("{} isn't a path inside a folder", rel.display()));
            }
            let mut at = base.clone();
            let parts: Vec<_> = rel.components().collect();
            for p in &parts[..parts.len().saturating_sub(1)] {
                at.push(p);
                private_folder(&at)?;
            }
            write_file(&base.join(rel), bytes)?;
        }
    }
    Ok(())
}

/// Agent `name`'s answers in `root`. Refused when its folder or file is a
/// symlink, or the file names another agent.
pub fn load(root: &Path, name: &str) -> Result<Answers, String> {
    let layout = Layout::new(root, name)?;
    for p in [root.to_path_buf(), layout.dir(), layout.answers()] {
        let m = std::fs::symlink_metadata(&p).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => format!("there's no agent called {name}"),
            _ => format!("{}: {e}", p.display()),
        })?;
        if m.file_type().is_symlink() {
            return Err(format!("{} is a symlink; refusing it", p.display()));
        }
    }
    let bytes = read_nofollow(&layout.answers())?;
    let a: Answers = serde_json::from_slice(&bytes)
        .map_err(|e| format!("{}: {e}", layout.answers().display()))?;
    if a.name != name {
        return Err(format!(
            "{} names the agent {:?}, not {name}",
            layout.answers().display(),
            a.name
        ));
    }
    Ok(a)
}

fn read_nofollow(path: &Path) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    let mut f = o
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = Vec::new();
    f.by_ref()
        .take(1024 * 1024)
        .read_to_end(&mut out)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(out)
}

/// The user's folders an agent's own Telchar is told about, so it keeps
/// them protected (its own `HOME` is the agent's).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserDirs {
    pub data: PathBuf,
    pub state: PathBuf,
    pub services: PathBuf,
    /// The user's tailbus folder (#426, [`USER_TAILBUS_VAR`]).
    pub tailbus: PathBuf,
}

impl UserDirs {
    /// This process's: the user's, as the wizard and the dashboard run.
    /// The tailbus folder is [`USER_TAILBUS_VAR`] when set, else where
    /// tailbus itself looks from this environment
    /// ([`crate::tailbus_store::home_for`]).
    pub fn here() -> Option<UserDirs> {
        let home = dirs::home_dir().or_else(crate::paths::account_home)?;
        Some(UserDirs {
            data: user_data_dir(),
            state: user_state_dir(),
            services: crate::agent_service::user_dir()?,
            tailbus: env_dir(USER_TAILBUS_VAR)
                .unwrap_or_else(|| crate::tailbus_store::home_for(&|k| std::env::var_os(k), &home)),
        })
    }

    /// As `telchar __agent` finds them in its service's environment,
    /// before it becomes the agent's. A service written before #426 names
    /// no tailbus folder: tailbus's rules over the service's own variables
    /// and the account's own home ([`agent_tailbus_home`]).
    pub fn for_agent() -> Option<UserDirs> {
        let mut u = UserDirs::here()?;
        u.tailbus = agent_tailbus_home(
            env_dir(USER_TAILBUS_VAR),
            &|k| std::env::var_os(k),
            crate::bus::user_home(),
        );
        Some(u)
    }
}

/// The user's tailbus folder for `telchar __agent`: the one its service
/// names (`named`), else where tailbus looks by the service's own
/// variables (`var`) in the account's own home (`account`), never in the
/// agent's.
pub fn agent_tailbus_home(
    named: Option<PathBuf>,
    var: &dyn Fn(&str) -> Option<std::ffi::OsString>,
    account: Option<PathBuf>,
) -> PathBuf {
    named.unwrap_or_else(|| {
        crate::tailbus_store::home_for(var, &account.unwrap_or_else(|| PathBuf::from("/")))
    })
}

/// Where an agent's status on tailbus is kept, in its folder.
pub const TAILBUS_STATUS: &str = "tailbus-status.json";

/// Whether an agent on tailbus got on it (#426), as the agent says when it
/// starts, and whether tailbus paused it since (#505), for the dashboard to
/// show. Written by the agent's runtime,
/// never by its tools (its folder is protected from them).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum TailbusStatus {
    /// On tailbus: tailbus answered a call as the agent.
    On,
    /// On tailbus, but tailbus's handoff limit paused its messages
    /// (#505): they wait there until the pause ends, when it says
    /// [`TailbusStatus::On`] again.
    Paused,
    /// Not on it, and why.
    Off { reason: String },
}

/// Say `st` at `path` (an agent's [`Layout::tailbus_status`]).
pub fn write_tailbus_status(path: &Path, st: &TailbusStatus) -> Result<(), String> {
    let bytes = serde_json::to_vec(st).map_err(|e| e.to_string())?;
    write_file(path, &bytes)
}

/// What the agent last said at `path`; `None` when nothing (yet), or
/// what's there can't be read.
pub fn read_tailbus_status(path: &Path) -> Option<TailbusStatus> {
    let bytes = read_nofollow(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Forget what the agent said at `path`: it's starting again.
pub fn clear_tailbus_status(path: &Path) {
    if std::fs::symlink_metadata(path).is_ok_and(|m| !m.is_dir()) {
        let _ = std::fs::remove_file(path);
    }
}

/// Where an agent says why its last request failed, or why it stopped, in
/// its folder (#451).
pub const LAST_FAILURE: &str = "last-failure.json";

/// What last went wrong for an agent (#451), as the agent says it, for the
/// dashboard to show beside its log: a request whose turn failed (a
/// model the provider refuses, say), or the agent stopping. Gone once a
/// request's turn ends well, and when it starts again. Written by the
/// agent's runtime, never by its tools (its folder is protected from
/// them).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "what", rename_all = "kebab-case")]
pub enum Failure {
    /// A request's turn failed: what its sender was answered.
    Request { reason: String },
    /// The agent stopped, and why.
    Stopped { reason: String },
}

/// Say `f` at `path` (an agent's [`Layout::last_failure`]).
pub fn write_failure(path: &Path, f: &Failure) -> Result<(), String> {
    let bytes = serde_json::to_vec(f).map_err(|e| e.to_string())?;
    write_file(path, &bytes)
}

/// What the agent last said went wrong at `path`; `None` when nothing,
/// or what's there can't be read.
pub fn read_failure(path: &Path) -> Option<Failure> {
    let bytes = read_nofollow(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Forget what went wrong at `path`: a request went well, or it's
/// starting again.
pub fn clear_failure(path: &Path) {
    if std::fs::symlink_metadata(path).is_ok_and(|m| !m.is_dir()) {
        let _ = std::fs::remove_file(path);
    }
}

/// Forget what went wrong at `path` only when it was said before `t`
/// (#451): a request that ends well clears a failure from before it
/// started, never one a request running beside it said since.
pub fn clear_failure_before(path: &Path, t: std::time::SystemTime) {
    let Ok(m) = std::fs::symlink_metadata(path) else {
        return;
    };
    if !m.is_dir() && m.modified().is_ok_and(|w| w <= t) {
        let _ = std::fs::remove_file(path);
    }
}

/// How `telchar __agent` runs an agent: the environment it sets and
/// removes, the folder, and the headless session's settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub name: String,
    pub cwd: PathBuf,
    pub set: BTreeMap<String, String>,
    pub remove: Vec<String>,
    /// Start the agent's `gpg-agent` (`gpg-connect-agent /bye`) first.
    pub gpg_first: bool,
    /// `-m`: `provider/model#effort`.
    pub model: Option<String>,
    /// `--agent`.
    pub agent: Option<String>,
    pub read_only: bool,
    /// `--auto`: approve everything no rule denies, with no checks.
    pub auto: bool,
    /// `--permission-mode auto`: auto mode's classifier decides (D113).
    pub auto_mode: bool,
    /// Also on tailbus under its name (D126): `TAILBUS_AGENT` is set.
    pub tailbus: bool,
    /// The user's tailbus folder (#426), `TAILBUS_HOME` for the tailbus
    /// MCP server it starts.
    pub tailbus_home: PathBuf,
    /// Where it says whether it got on tailbus ([`TailbusStatus`]).
    pub tailbus_status: PathBuf,
    /// Where it says why its last request failed, or why it stopped
    /// ([`Failure`], #451).
    pub last_failure: PathBuf,
    /// On the local bus whatever config or `TELCHAR_BUS` say (this process
    /// only: the variable is left for its commands). Always.
    pub bus_forced: bool,
}

impl Launch {
    /// The `telchar --headless` flags it amounts to (for the log and the
    /// wizard's review screen). `--name` is the agent's name: which session
    /// it continues after a restart, its title and its name on the local
    /// bus.
    pub fn args(&self) -> Vec<String> {
        let mut out = vec![
            "--headless".to_string(),
            "--name".to_string(),
            self.name.clone(),
        ];
        if let Some(m) = &self.model {
            out.extend(["-m".into(), m.clone()]);
        }
        if let Some(a) = &self.agent {
            out.extend(["--agent".into(), a.clone()]);
        }
        if self.read_only {
            out.push("--read-only".into());
        }
        if self.auto {
            out.push("--auto".into());
        }
        if self.auto_mode {
            out.extend(["--permission-mode".into(), "auto".into()]);
        }
        out
    }
}

/// How agent `a` in `layout` runs, for a user with folders `user`. Pure:
/// [`apply`] makes it so.
pub fn launch(a: &Answers, layout: &Layout, user: &UserDirs) -> Launch {
    let mut set = BTreeMap::new();
    let mut remove: Vec<String> = REMOVED_VARS.iter().map(|s| s.to_string()).collect();
    set.insert("HOME".into(), layout.home().display().to_string());
    if a.has_key() {
        set.insert("GNUPGHOME".into(), layout.gnupg().display().to_string());
    } else {
        // Never the user's own GPG home.
        remove.push("GNUPGHOME".into());
    }
    if let Some(p) = &a.path {
        set.insert("PATH".into(), p.clone());
    }
    set.insert(NAME_VAR.into(), a.name.clone());
    // On tailbus under its own name, and only then (D126).
    if a.tailbus {
        set.insert(crate::tailbus_peer::AGENT_ENV.into(), a.name.clone());
    }
    set.insert(USER_DATA_VAR.into(), user.data.display().to_string());
    set.insert(USER_STATE_VAR.into(), user.state.display().to_string());
    set.insert(USER_SERVICE_VAR.into(), user.services.display().to_string());
    set.insert(USER_TAILBUS_VAR.into(), user.tailbus.display().to_string());
    remove.retain(|r| !set.contains_key(r));
    Launch {
        name: a.name.clone(),
        cwd: layout.working_folder(a),
        set,
        remove,
        gpg_first: a.has_key(),
        model: a.model_spec(),
        agent: a.agent.clone(),
        read_only: a.read_only,
        auto: a.asks == Asks::Auto,
        auto_mode: a.asks == Asks::AutoMode,
        tailbus: a.tailbus,
        tailbus_home: user.tailbus.clone(),
        tailbus_status: layout.tailbus_status(),
        last_failure: layout.last_failure(),
        bus_forced: true,
    }
}

/// Make this process's environment `l`'s. Only before any other thread
/// starts (`telchar __agent` does it first thing).
pub fn apply(l: &Launch) {
    for k in &l.remove {
        std::env::remove_var(k);
    }
    for (k, v) in &l.set {
        std::env::set_var(k, v);
    }
}

/// Start the agent's `gpg-agent` with `gpg-connect-agent /bye` (in the
/// environment [`apply`] set). A failure is reported, not fatal: signing
/// then fails and says why.
pub fn start_gpg_agent() -> Result<(), String> {
    let out = std::process::Command::new("gpg-connect-agent")
        .arg("/bye")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("running gpg-connect-agent: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "gpg-connect-agent failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// The request `telchar headless` sends a new or changed agent, to show
/// it answers.
pub const TRY_BODY: &str = "This is a test from `telchar headless`, which just set you up. Reply with one short sentence saying you're ready; don't use any tools.";

/// Send agent `name` a request on the local bus, as the user's foreground
/// session at the terminal (`telchar headless` is run by the user there,
/// so it joins as an interactive session, which the agent serves), and
/// wait for its answer: first up to `join` for the agent to be on the
/// bus, then up to `answer` for the response. `dir`: the bus folder
/// (tests), where a broker must run already: none is started there. On a
/// timeout the request is called off.
#[cfg(unix)]
pub async fn try_request(
    name: &str,
    body: &str,
    dir: Option<PathBuf>,
    join: std::time::Duration,
    answer: std::time::Duration,
) -> Result<String, String> {
    send_try(name, body, dir, join, answer).await.answer
}

/// What [`send_try`] came to (#405).
#[derive(Debug, Clone, PartialEq)]
pub struct Tried {
    /// The request's id on the bus, once the bus took it.
    pub id: Option<String>,
    /// Its answer, or why there's none.
    pub answer: Result<String, String>,
    /// The agent answered (as opposed to: the bus couldn't be joined,
    /// didn't take the request, or no answer came in time).
    pub answered: bool,
}

/// [`try_request`], with the request's id and whether an answer came, so
/// the caller can tell the agent's own failed turn (its log names the id)
/// from a request that never got one.
pub async fn send_try(
    name: &str,
    body: &str,
    dir: Option<PathBuf>,
    join: std::time::Duration,
    answer: std::time::Duration,
) -> Tried {
    let mut id = None;
    let r = send_try_inner(name, body, dir, join, answer, &mut id).await;
    Tried {
        answered: r.is_ok(),
        id,
        answer: r,
    }
}

async fn send_try_inner(
    name: &str,
    body: &str,
    dir: Option<PathBuf>,
    join: std::time::Duration,
    answer: std::time::Duration,
    sent_id: &mut Option<String>,
) -> Result<String, String> {
    use crate::bus::{client, Kind, SessionKind};
    use std::time::{Duration, Instant};
    let session = client::transient_id("ses_headless");
    let mut m = client::session_member(&session, Some("telchar headless"), "", "build", "", false);
    m.kind = Some(SessionKind::Interactive);
    let b = client::Bus::join(
        m,
        client::Options {
            start: dir.is_none(),
            reconnect: false,
            dir,
            state_home: user_state_dir().parent().map(Path::to_path_buf),
            ..Default::default()
        },
    );
    if !matches!(
        b.ready(Duration::from_secs(10)).await,
        client::Joined::On(_)
    ) {
        return Err(format!("couldn't join the local bus ({:?})", b.status()));
    }
    let start = Instant::now();
    loop {
        let peers = b.peers().await.unwrap_or_default();
        if peers.iter().any(|p| p.name == name) {
            break;
        }
        if start.elapsed() > join {
            return Err(format!(
                "{name} didn't come on the local bus within {} seconds",
                join.as_secs()
            ));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let sent = b.send(name, Kind::Request, body, None, 0).await?;
    let id = sent
        .first()
        .and_then(|s| s["id"].as_str())
        .ok_or("the bus didn't take the request")?
        .to_string();
    *sent_id = Some(id.clone());
    let start = Instant::now();
    while start.elapsed() < answer {
        if let Some(r) = b.wait(Duration::from_secs(2), Some(&id)).await {
            if r.kind == Kind::Response {
                return Ok(r.body);
            }
        }
    }
    let _ = b.send(name, Kind::Cancel, "", Some(&id), 0).await;
    Err(format!(
        "{name} didn't answer within {} seconds",
        answer.as_secs()
    ))
}

/// What no agent may change of the agents' (see the module docs), as
/// [`crate::host::protected_paths`] entries: the agents' folder whole, a
/// carve-out (`!…/*`) for each agent's `workspace` and `worktrees`, and
/// the login services by name. For the agents' folders in `roots` and the
/// service folders in `services`.
pub fn protected_in(roots: &[PathBuf], services: &[PathBuf]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |s: String| {
        if !out.contains(&s) {
            out.push(s);
        }
    };
    for root in roots {
        let r = root.display().to_string();
        push(r.clone());
        push(format!("{r}/*"));
        for name in list(root) {
            push(format!("!{r}/{name}/workspace/*"));
            push(format!("!{r}/{name}/worktrees/*"));
        }
    }
    for s in services {
        push(
            s.join(crate::agent_service::file_pattern(
                crate::agent_service::Os::here(),
            ))
            .display()
            .to_string(),
        );
    }
    out
}

/// [`protected_in`] for this process: the user's agents' folder (and this
/// `HOME`'s, when it differs) and the user's service folders.
pub fn protected_paths() -> Vec<String> {
    protected_in(&protected_roots(), &crate::agent_service::user_dirs())
}

/// The agents' folders [`protected_paths`] covers: the user's ([`root`])
/// and this `HOME`'s, when it differs.
pub fn protected_roots() -> Vec<PathBuf> {
    let mut roots = vec![root()];
    let own = crate::paths::data_dir().join("agents");
    if !roots.contains(&own) {
        roots.push(own);
    }
    roots
}

/// The headless agent this Telchar runs as ([`NAME_VAR`], set by
/// `telchar __agent`), in the user's agents' folder; `None` for any other
/// Telchar, or a name that can't be an agent's.
pub fn running() -> Option<Layout> {
    let name = std::env::var(NAME_VAR).ok()?;
    Layout::new(&root(), &name).ok()
}

/// Protected entries ([`protected_in`]'s, among others) as Claude Code's
/// own tools take them (D96, #282), the same whatever agents there are,
/// so an agent made or removed between two turns doesn't start a new
/// Claude Code process (#257). In each agents' folder in `roots`:
///
/// - every agent's carve-outs as one wildcard entry each,
///   `!<root>/*/workspace/*` and `!<root>/*/worktrees/*`, in place of
///   one per agent: Telchar's hook keeps D101's carve-outs for every
///   agent, one made later included, as Telchar's own tools do;
/// - for agent `me`, the one running, if any: its own carve-outs by name,
///   and its own `agent.json`, `agent.log`, `tailbus-status.json`,
///   `last-failure.json`, `home` and `secrets` whether they're there yet or not.
///
/// Claude Code's rules (`telchar_ai::claude_agent::query::Own::rules`)
/// read only the carve-outs by name, since Claude Code has no exception
/// to a deny rule: the paths around `me`'s are named one by one, every
/// other agent's folder is denied whole, and so is the whole agents'
/// folder in a session that isn't an agent's. The wildcard entries are
/// the hook's alone.
pub fn for_claude(entries: Vec<String>, roots: &[PathBuf], me: Option<&Layout>) -> Vec<String> {
    let in_root = |e: &str| {
        roots
            .iter()
            .any(|r| Path::new(e).starts_with(r) && Path::new(e) != r.as_path())
    };
    let mut out: Vec<String> = entries
        .into_iter()
        .filter(|e| !e.strip_prefix('!').is_some_and(in_root))
        .collect();
    let mut push = |e: String| {
        if !out.contains(&e) {
            out.push(e);
        }
    };
    for r in roots {
        for work in ["workspace", "worktrees"] {
            push(format!("!{}/*/{work}/*", r.display()));
        }
    }
    if let Some(me) = me {
        for open in [me.workspace(), me.worktrees()] {
            push(format!("!{}/*", open.display()));
        }
        for file in [
            me.answers(),
            me.log(),
            me.tailbus_status(),
            me.last_failure(),
        ] {
            push(file.display().to_string());
        }
        for dir in [me.home(), me.secrets()] {
            push(dir.display().to_string());
            push(format!("{}/*", dir.display()));
        }
    }
    out
}

/// [`for_claude`] for this process: its agents' folders and the agent it
/// runs as ([`running`]).
pub fn claude_protected(entries: Vec<String>) -> Vec<String> {
    for_claude(entries, &protected_roots(), running().as_ref())
}

#[cfg(test)]
#[path = "agents_tests.rs"]
mod tests;
