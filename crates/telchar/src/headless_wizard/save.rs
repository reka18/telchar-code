//! What the wizard's last screen does (D101): with the answers settled,
//! give the agent its key (checked by a signed test commit before
//! anything of the agent's is written), save its answers and generated
//! files ([`agents::save`]) with the copies of the user's per-repo config
//! for its repositories (D110), its sign-in and the MCP secrets the user
//! chose to copy, remove the clean worktrees of a repository taken off
//! its list when the user said so, then install and start its login
//! service.
//!
//! Everything it touches comes through [`Ctx`]: the agents' folder, the
//! service folder and the service manager's [`Runner`], so tests run it in
//! temporary folders with a runner that only records.

use super::signing::{self, Gpg};
use crate::cli::Secret;
use std::path::{Path, PathBuf};
use telchar_core::agent_service::{self, Places, Runner};
use telchar_core::agents::{self, Answers, Layout, Mode, Signing, UserDirs, UserSetup};
use telchar_core::providers::signin::Kind;

/// The sign-in the agent gets.
#[derive(Debug, Clone, PartialEq)]
pub enum Cred {
    /// Whatever its auth store has (changing an agent).
    Keep,
    /// None: the provider needs none, or the user signs it in later.
    None,
    /// An API key, saved in its auth store.
    Key(Secret),
    /// A Claude Code token (`claude setup-token`), saved in its auth
    /// store.
    Token(Secret),
    /// An OAuth login into its own auth store, run when saving.
    OAuth(Kind),
}

impl Cred {
    /// What the review screen says of it (never the secret).
    pub fn describe(&self) -> String {
        match self {
            Cred::Keep => "its saved sign-in, as it is".into(),
            Cred::None => "none".into(),
            Cred::Key(_) => "an API key (not shown), saved in its auth store".into(),
            Cred::Token(_) => "a Claude Code token (not shown), saved in its auth store".into(),
            Cred::OAuth(_) => "an OAuth login in the browser, when saving".into(),
        }
    }
}

impl Cred {
    /// Whether saving writes it into the auth store.
    pub fn writes(&self) -> bool {
        matches!(self, Cred::Key(_) | Cred::Token(_) | Cred::OAuth(_))
    }
}

/// The sign-in for auto mode's classifier (D113), when its provider isn't
/// the agent's own and needs one: saved in the agent's own auth store
/// under that provider, as its main sign-in is, never in its config.
#[derive(Debug, Clone, PartialEq)]
pub struct ClassifierLogin {
    pub provider: String,
    /// [`Cred::None`]: skipped, so the agent goes without (and an earlier
    /// one for it is removed).
    pub cred: Cred,
}

/// Why a sign-in in the agent's auth store is removed when saving (D113).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removal {
    /// The user chose to remove the classifier's sign-in.
    Chosen,
    /// The same, for a sign-in the answers didn't record as the
    /// classifier's (one left from an earlier provider, say).
    ChosenUnrecorded,
    /// The one recorded for the classifier, which no longer uses it.
    Unused,
}

impl Removal {
    /// Why, as the review and saving's notes say it.
    pub fn why(self) -> &'static str {
        match self {
            Removal::Chosen => "you chose to remove it",
            Removal::ChosenUnrecorded => {
                "you chose to remove it (it wasn't recorded as the classifier's)"
            }
            Removal::Unused => "auto mode's classifier no longer uses it",
        }
    }

    fn note(self, provider: &str) -> String {
        format!("Removed its sign-in for {provider}: {}.", self.why())
    }
}

/// The sign-ins saving removes from the agent's store (D113), for the
/// final answers `a` (their `classifier_login` set) and the classifier's
/// sign-in `classifier`: the classifier's provider's, when the user chose
/// none for it and the store `has` one; and the one recorded before,
/// `old`, once the classifier no longer uses it. Never the agent's own
/// provider's.
pub fn removals(
    a: &Answers,
    classifier: Option<&ClassifierLogin>,
    old: Option<&str>,
    has: &dyn Fn(&str) -> bool,
) -> Vec<(String, Removal)> {
    let main = a.provider.as_deref();
    let mut out = Vec::new();
    if let Some(c) = classifier
        .filter(|c| c.cred == Cred::None && Some(c.provider.as_str()) != main && has(&c.provider))
    {
        let why = if old == Some(c.provider.as_str()) {
            Removal::Chosen
        } else {
            Removal::ChosenUnrecorded
        };
        out.push((c.provider.clone(), why));
    }
    if let Some(q) = old.filter(|q| {
        Some(*q) != a.classifier_login.as_deref()
            && Some(*q) != main
            && !out.iter().any(|(p, _)| p == q)
            && has(q)
    }) {
        out.push((q.to_string(), Removal::Unused));
    }
    out
}

/// How the agent's signing is set up when saving.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignPlan {
    /// Its key, as it is (changing an agent that has one).
    Keep,
    /// None: it commits unsigned and the user signs (its old key, if it
    /// had one, is removed).
    YouSign,
    /// A new signing subkey of the user's key `primary`.
    Subkey { primary: String },
    /// The armored secret key in `file`; `delete`: remove the file after.
    Import { file: PathBuf, delete: bool },
}

/// Everything the wizard settled.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub mode: Mode,
    pub answers: Answers,
    pub cred: Cred,
    pub sign: SignPlan,
    /// Worktrees to remove, with their repositories: the clean ones of a
    /// repository taken off the list (D110). Their branches stay.
    pub prune: Vec<(PathBuf, PathBuf)>,
    /// Auto mode's classifier's sign-in, when the classifier needs one of
    /// its own (D113).
    pub classifier: Option<ClassifierLogin>,
    /// The sign-ins saving removes from its store, as the wizard worked
    /// them out ([`removals`]); saving works them out again from what's
    /// there.
    pub removes: Vec<(String, Removal)>,
}

/// Where and how saving works.
pub struct Ctx<'a> {
    pub root: PathBuf,
    pub user: UserSetup,
    pub user_dirs: UserDirs,
    pub places: Places,
    pub runner: &'a dyn Runner,
    /// The folder `telchar headless` runs in.
    pub cwd: PathBuf,
    /// The user's own gpg (their GPG home), for making a subkey.
    pub user_gpg: Gpg,
    /// Whether gpg and logins share this terminal (the user's pinentry,
    /// the browser login's messages).
    pub terminal: bool,
    /// The user's environment, for MCP secrets read from it.
    pub env: &'a dyn Fn(&str) -> Option<String>,
    /// The user's home and config folder, for `{file:…}` MCP secrets.
    pub user_home: PathBuf,
    pub user_config_dir: PathBuf,
    /// Asks the passphrase of the key being given to the agent, once, to
    /// remove it from the agent's copy.
    pub passphrase: &'a dyn Fn(&str) -> Result<String, String>,
    /// Says what's happening.
    pub say: &'a dyn Fn(&str),
}

/// What saving did.
#[derive(Debug, Clone)]
pub struct Saved {
    pub layout: Layout,
    pub answers: Answers,
    /// The service file.
    pub service: PathBuf,
    /// What to tell the user (the republish command, say).
    pub notes: Vec<String>,
}

/// The files saving writes, as the review screen lists them.
pub fn files(plan: &Plan, layout: &Layout, places: &Places) -> Vec<String> {
    let a = &plan.answers;
    let mut out = vec![
        layout.answers().display().to_string(),
        layout
            .config_dir()
            .join("telchar.json")
            .display()
            .to_string(),
        layout.config_dir().join("AGENTS.md").display().to_string(),
        layout.gitconfig().display().to_string(),
    ];
    if plan.cred.writes()
        || plan.classifier.as_ref().is_some_and(|c| c.cred.writes())
        || !plan.removes.is_empty()
    {
        out.push(
            telchar_core::home::auth_file(&layout.home())
                .display()
                .to_string(),
        );
    }
    for n in &a.mcp_secrets {
        out.push(format!(
            "{} (the secrets of the MCP server {n})",
            layout.secrets().join(format!("mcp-{n}-*")).display()
        ));
    }
    match &plan.sign {
        SignPlan::Subkey { .. } | SignPlan::Import { .. } => {
            out.push(format!("{} (its key)", layout.gnupg().display()))
        }
        SignPlan::YouSign if layout.gnupg().exists() => out.push(format!(
            "{} (removed: it signs no more)",
            layout.gnupg().display()
        )),
        _ => {}
    }
    out.push(places.file(&a.name).display().to_string());
    out
}

/// A key being made ready for the agent in a GPG home of its own, beside
/// the agents' folders until it moves into the agent's home.
struct Staged {
    dir: PathBuf,
    key: String,
}

impl Staged {
    fn discard(&self) {
        Gpg::new("gpg", Some(self.dir.clone())).kill_agent();
        let _ = std::fs::remove_dir_all(self.dir.parent().unwrap_or(&self.dir));
    }
}

/// Whether gpg can use `home` as a GPG home here: its sockets go in it
/// unless the system has a runtime folder for them (`/run/user/UID`), and
/// a socket's path holds at most 103 bytes.
pub fn gpg_home_fits(home: &Path) -> bool {
    let long = home.join("S.gpg-agent.browser").as_os_str().len() > 103;
    !long || {
        #[cfg(unix)]
        {
            Path::new(&format!("/run/user/{}", telchar_core::daemon::fs::euid())).is_dir()
        }
        #[cfg(not(unix))]
        {
            true
        }
    }
}

/// Move folder `from` to `to` (which mustn't exist): a rename, else a copy
/// keeping each file's mode, then `from` removed.
fn move_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
        telchar_core::paths::private_dir(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            let t = e.file_type()?;
            let dest = to.join(e.file_name());
            if t.is_dir() {
                copy(&e.path(), &dest)?;
            } else if t.is_file() {
                let bytes = std::fs::read(e.path())?;
                telchar_core::paths::write_private(&dest, &bytes)?;
            }
            // Sockets and links are left behind: gpg makes its sockets anew.
        }
        Ok(())
    }
    copy(from, to)?;
    std::fs::remove_dir_all(from)
}

/// Give the key `plan` asks for a GPG home in `root`, without a
/// passphrase, and check it with a signed test commit. Nothing of the
/// agent's is written.
fn stage_key(ctx: &Ctx, plan: &Plan, notes: &mut Vec<String>) -> Result<Option<Staged>, String> {
    let a = &plan.answers;
    let (subkey_of, file) = match &plan.sign {
        SignPlan::Subkey { primary } => (Some(primary.clone()), None),
        SignPlan::Import { file, .. } => (None, Some(file.clone())),
        _ => return Ok(None),
    };
    // A short private folder: gpg's sockets go in the home on macOS, and a
    // long path doesn't fit them. It moves into the agent's home after.
    let dir = telchar_core::paths::new_private_temp_dir("tg")
        .map_err(|e| format!("making a GPG home for its key: {e}"))?
        .join("gnupg");
    let mut staging = signing::new_home(&dir)?;
    staging.program = ctx.user_gpg.program.clone();
    let staged = Staged {
        dir: dir.clone(),
        key: String::new(),
    };
    let r = (|| -> Result<(String, String), String> {
        let (key, primary) = match (&subkey_of, &file) {
            (Some(primary), _) => {
                (ctx.say)(&format!(
                    "Making a signing subkey of {primary} in your GPG home (gpg may ask your passphrase)…"
                ));
                let sub = ctx.user_gpg.add_signing_subkey(primary, ctx.terminal)?;
                (ctx.say)(&format!(
                    "Made the subkey {sub}. Copying only it to the agent…"
                ));
                if let Err(e) = ctx
                    .user_gpg
                    .export_subkey_into(&sub, &staging, ctx.terminal)
                {
                    return Err(format!(
                        "{e}\nThe subkey {sub} stays in your keyring; remove it with gpg --edit-key {primary} if you don't want it."
                    ));
                }
                notes.push(format!(
                    "Your key has a new signing subkey, {sub}. Forges check it through your public key, so publish that again: {} (paste it where your forge keeps GPG keys).",
                    signing::republish_command(primary)
                ));
                (sub, primary.clone())
            }
            (None, Some(f)) => {
                (ctx.say)(&format!("Importing {}…", f.display()));
                let key = staging.import_file(f)?;
                let primary = staging
                    .secret_keys()?
                    .into_iter()
                    .find(|k| k.fpr == key)
                    .map(|k| k.primary)
                    .unwrap_or_else(|| key.clone());
                (key, primary)
            }
            _ => unreachable!(),
        };
        if !staging.signs_unattended(&key) {
            let mut tries = 0;
            loop {
                let p = (ctx.passphrase)(&format!(
                    "The passphrase of {key}, once more, to leave the agent's copy without one (not shown): "
                ))?;
                match staging.remove_passphrase(&key, &p) {
                    Ok(()) => break,
                    Err(e) if tries < 2 && e.contains("wrong") => {
                        (ctx.say)(&e);
                        tries += 1;
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        let _ = staging.trust(&primary);
        if let Some(h) = &staging.home {
            telchar_core::paths::write_private(
                &h.join("gpg.conf"),
                signing::AGENT_GPG_CONF.as_bytes(),
            )
            .map_err(|e| format!("writing the agent's gpg.conf: {e}"))?;
        }
        staging.kill_agent();
        (ctx.say)("Checking it: signing a test commit with no terminal…");
        let name = a.git.name.clone().unwrap_or_else(|| a.name.clone());
        let email = a
            .git
            .email
            .clone()
            .unwrap_or_else(|| format!("{}@example.invalid", a.name));
        signing::test_commit(&staging, &dir, &key, &name, &email)
            .map_err(|e| format!("the signing check failed: {e}"))?;
        Ok((key, primary))
    })();
    match r {
        Ok((key, _)) => Ok(Some(Staged { key, ..staged })),
        Err(e) => {
            staged.discard();
            Err(e)
        }
    }
}

/// Read every MCP secret the user chose to copy, before anything is
/// written: the file names in `secrets/` and their values.
fn mcp_secrets(ctx: &Ctx, a: &Answers) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    for n in &a.mcp_secrets {
        let def = ctx
            .user
            .mcp
            .get(n)
            .ok_or_else(|| format!("there's no MCP server {n} in your config"))?;
        for r in agents::secret_refs(n, def) {
            let value = match &r.source {
                agents::SecretSource::Env(var) => (ctx.env)(var)
                    .filter(|v| !v.trim().is_empty())
                    .ok_or_else(|| {
                    format!("{n}: ${var} isn't set here, so it can't be copied")
                })?,
                agents::SecretSource::File(raw) => {
                    let p = match raw.strip_prefix("~/") {
                        Some(rest) => ctx.user_home.join(rest),
                        None => ctx.user_config_dir.join(raw),
                    };
                    std::fs::read_to_string(&p)
                        .map_err(|e| format!("{n}: {}: {e}", p.display()))?
                        .trim()
                        .to_string()
                }
            };
            out.push((r.file, value));
        }
    }
    Ok(out)
}

/// A private folder chain under `base`: each of `parts` in turn.
fn private_chain(base: &Path, parts: &[&str]) -> Result<PathBuf, String> {
    let mut p = base.to_path_buf();
    for part in parts {
        p.push(part);
        telchar_core::paths::owned_private_dir(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    Ok(p)
}

/// Save `plan`: see the module docs. On an `Err` before the answers are
/// saved, nothing of the agent's was written.
pub async fn save(ctx: &Ctx<'_>, plan: &Plan) -> Result<Saved, String> {
    let mut a = plan.answers.clone();
    let mut notes = Vec::new();
    // Checked as far as can be before any key is made.
    let mut checked = a.clone();
    if !matches!(plan.sign, SignPlan::Keep) {
        checked.signing = match &a.signing {
            Signing::User { profile } => Signing::User {
                profile: profile.clone(),
            },
            Signing::Agent { .. } => Signing::default(),
        };
    }
    checked.check(&ctx.root, &ctx.user.homes)?;
    let layout = Layout::new(&ctx.root, &a.name)?;
    match plan.mode {
        Mode::New if std::fs::symlink_metadata(layout.dir()).is_ok() => {
            return Err(format!("there's already an agent called {}", a.name))
        }
        Mode::Update if std::fs::symlink_metadata(layout.answers()).is_err() => {
            return Err(format!("there's no agent called {}", a.name))
        }
        _ => {}
    }
    if let SignPlan::Keep = plan.sign {
        if !a.has_key() {
            return Err("there's no key to keep".into());
        }
    }
    if matches!(plan.sign, SignPlan::Subkey { .. } | SignPlan::Import { .. })
        && !gpg_home_fits(&layout.gnupg())
    {
        return Err(format!(
            "gpg can't use {} as the agent's GPG home: the path is too long for its sockets on this system. Pick a shorter name.",
            layout.gnupg().display()
        ));
    }
    let secrets = mcp_secrets(ctx, &a)?;
    // The user's per-repo config for its repositories, read (and made
    // tighten-only) before anything is written.
    let mut user = ctx.user.clone();
    user.per_repo = agents::read_per_repo(
        &ctx.user_config_dir,
        &ctx.user_home,
        &layout,
        &a.repositories,
    )?;
    for c in &user.per_repo {
        if !c.rewritten.is_empty() {
            notes.push(format!(
                "Your per-repo file {}'s copy for {} reads {} from your projects folder.",
                c.file,
                c.repository,
                c.rewritten.join(", ")
            ));
        }
        if !c.dropped.is_empty() {
            notes.push(format!(
                "Your per-repo file {} is copied for {} without {}: an agent's repository config can only tighten.",
                c.file,
                c.repository,
                c.dropped.join(", ")
            ));
        }
    }
    if let Some(parent) = ctx.root.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    telchar_core::paths::owned_private_dir(&ctx.root)
        .map_err(|e| format!("{}: {e}", ctx.root.display()))?;
    let staged = stage_key(ctx, plan, &mut notes)?;
    match (&plan.sign, &staged) {
        (_, Some(s)) => {
            a.signing = Signing::Agent {
                subkey: s.key.clone(),
            }
        }
        (SignPlan::YouSign, _) if a.has_key() => a.signing = Signing::default(),
        _ => {}
    }
    // The classifier's sign-in saved last time, if any: removed below
    // once nothing uses it.
    let old_classifier = match plan.mode {
        Mode::Update => agents::load(&ctx.root, &a.name)
            .ok()
            .and_then(|o| o.classifier_login),
        Mode::New => None,
    };
    (ctx.say)(&format!("Saving {}…", a.name));
    let saved = agents::save(&ctx.root, &a, plan.mode, &user);
    let layout = match saved {
        Ok(l) => l,
        Err(e) => {
            if let Some(s) = &staged {
                s.discard();
            }
            return Err(e);
        }
    };
    // Its key moves in, replacing what was there; or goes, when the user
    // signs from now on.
    let gnupg = layout.gnupg();
    if let Some(s) = &staged {
        let old = layout.home().join(format!(
            ".gnupg-old-{}",
            telchar_core::paths::random_token(4)
        ));
        if std::fs::symlink_metadata(&gnupg).is_ok() {
            std::fs::rename(&gnupg, &old).map_err(|e| format!("{}: {e}", gnupg.display()))?;
        }
        if let Err(e) = move_dir(&s.dir, &gnupg) {
            let _ = std::fs::rename(&old, &gnupg);
            s.discard();
            return Err(format!("moving its key into {}: {e}", gnupg.display()));
        }
        if std::fs::symlink_metadata(&old).is_ok() {
            Gpg::new("gpg", Some(old.clone())).kill_agent();
            let _ = std::fs::remove_dir_all(&old);
        }
        let _ = std::fs::remove_dir_all(s.dir.parent().unwrap_or(&s.dir));
    } else if matches!(plan.sign, SignPlan::YouSign)
        && std::fs::symlink_metadata(&gnupg).is_ok_and(|m| m.is_dir())
    {
        Gpg::new("gpg", Some(gnupg.clone())).kill_agent();
        std::fs::remove_dir_all(&gnupg).map_err(|e| format!("{}: {e}", gnupg.display()))?;
    }
    if let SignPlan::Import { file, delete: true } = &plan.sign {
        match std::fs::remove_file(file) {
            Ok(()) => notes.push(format!("Removed {}.", file.display())),
            Err(e) => notes.push(format!("Couldn't remove {}: {e}", file.display())),
        }
    }
    // Its sign-in, in its own auth store (what its Telchar reads, with its
    // HOME).
    let home = layout.home();
    let auth = telchar_core::home::auth_file(&home);
    let login = |provider: &str, kind: Kind, key: Option<Secret>| crate::cli::LoginRequest {
        provider: provider.to_string(),
        kind,
        key,
        answers: Default::default(),
        client_id: None,
    };
    let io = || {
        if ctx.terminal {
            crate::cli::LoginIo::terminal()
        } else {
            quiet_io()
        }
    };
    // A classifier sign-in nothing uses or wants now, removed before the
    // sign-ins that can fail are saved, so a failure never leaves a key
    // the answers don't record. One that can't be removed stays recorded
    // (saving again retries), and saving stops.
    // A store that can't be read may hold anything: removing is tried, and
    // fails the save rather than leave a key nothing records.
    let unreadable = std::fs::read_to_string(&auth).is_ok_and(|t| {
        serde_json::from_str::<serde_json::Value>(&t).map_or(true, |v| !v.is_object())
    });
    let has = |p: &str| unreadable || telchar_core::auth::entry_in(&auth, p).is_some();
    for (p, why) in removals(
        &a,
        plan.classifier.as_ref(),
        old_classifier.as_deref(),
        &has,
    ) {
        if let Err(e) = telchar_core::auth::remove_in(&auth, &p) {
            let mut kept = a.clone();
            kept.classifier_login = Some(p.clone());
            let recorded = agents::save_answers(&layout, &kept);
            return Err(format!(
                "removing its sign-in for {p} from {}: {e:#}{}",
                auth.display(),
                match recorded {
                    Ok(()) => " (it's still recorded as auto mode's classifier's, so saving again removes it)".to_string(),
                    Err(r) => format!(" (and recording it failed too: {r})"),
                }
            ));
        }
        notes.push(why.note(&p));
    }
    let main = a.provider.clone().unwrap_or_default();
    save_cred(ctx, &home, &auth, &main, &plan.cred, &login, &io)
        .await
        .map_err(CredError::main)?;
    // Auto mode's classifier's sign-in, beside it under its own provider
    // (D113).
    if let Some(c) = &plan.classifier {
        save_cred(ctx, &home, &auth, &c.provider, &c.cred, &login, &io)
            .await
            .map_err(|e| e.classifier(&c.provider))?;
    }
    for (file, value) in &secrets {
        let p = layout.secrets().join(file);
        telchar_core::paths::write_private(&p, value.as_bytes())
            .map_err(|e| format!("{}: {e}", p.display()))?;
    }
    // The clean worktrees of a repository taken off its list; git refuses
    // one with changes, and no branch is deleted.
    let git = git();
    for (repo, wt) in &plan.prune {
        let inside = wt
            .canonicalize()
            .ok()
            .zip(layout.worktrees().canonicalize().ok())
            .is_some_and(|(w, root)| w.starts_with(&root) && w != root);
        if !inside {
            notes.push(format!(
                "Left {} alone: it isn't under the agent's worktrees folder.",
                wt.display()
            ));
            continue;
        }
        // Looked at again: work committed since the wizard showed it,
        // and not signed, keeps it.
        if telchar_core::sign_work::tip_unsigned(&git, wt) {
            notes.push(format!(
                "Kept the worktree {}: its last commit isn't signed.",
                wt.display()
            ));
            continue;
        }
        // A locked worktree (a request working in it, or the user's
        // lock) is kept, as Claude Code's cleanup keeps one (D110).
        if let Some(reason) = telchar_core::agent_requests::locked(&git, repo, wt) {
            let why = if reason.is_empty() {
                "it's locked".to_string()
            } else {
                format!("it's locked ({reason})")
            };
            notes.push(format!("Kept the worktree {}: {why}.", wt.display()));
            continue;
        }
        match telchar_core::sign_work::remove_worktree(&git, repo, wt) {
            Ok(()) => notes.push(format!("Removed the worktree {}.", wt.display())),
            Err(e) => notes.push(format!("Kept the worktree {}: {e:#}", wt.display())),
        }
    }
    // Its login service, (re)started with the new answers.
    (ctx.say)("Installing and starting its login service…");
    let spec = agent_service::Spec::for_agent(&a, &layout, ctx.user_dirs.clone())?;
    if plan.mode == Mode::Update {
        let _ = agent_service::stop(&ctx.places, &a.name, ctx.runner);
    }
    // What it said about tailbus last time is gone (#426): it says again,
    // and so what went wrong (#451).
    agents::clear_tailbus_status(&layout.tailbus_status());
    agents::clear_failure(&layout.last_failure());
    let service = agent_service::install(&ctx.places, &spec, ctx.runner)?;
    Ok(Saved {
        layout,
        answers: a,
        service,
        notes,
    })
}

/// Why saving a sign-in failed, worded for the main one or the
/// classifier's.
struct CredError(String, &'static str);

impl CredError {
    fn main(self) -> String {
        format!("{} {}", self.1, self.0)
    }

    fn classifier(self, provider: &str) -> String {
        format!(
            "{} for auto mode's classifier ({provider}): {}",
            self.1.trim_end_matches(':'),
            self.0
        )
    }
}

/// Save `cred` for `provider` in the agent's auth store `auth` (in its
/// `home`), through the logins `telchar auth login` uses.
async fn save_cred(
    ctx: &Ctx<'_>,
    home: &Path,
    auth: &Path,
    provider: &str,
    cred: &Cred,
    login: &dyn Fn(&str, Kind, Option<Secret>) -> crate::cli::LoginRequest,
    io: &dyn Fn() -> crate::cli::LoginIo,
) -> Result<(), CredError> {
    let chain = || {
        private_chain(home, &[".local", "share", "telchar"]).map_err(|e| CredError(e, "saving:"))
    };
    match cred {
        Cred::Keep | Cred::None => {}
        Cred::Key(k) => {
            chain()?;
            crate::cli::run_login(
                auth,
                &ctx.cwd,
                Some(home),
                login(provider, Kind::Key, Some(k.clone())),
                io(),
            )
            .await
            .map_err(|e| CredError(format!("{e:#}"), "saving its key:"))?;
        }
        Cred::Token(t) => {
            chain()?;
            crate::claude_token::save(auth, &t.0)
                .map_err(|e| CredError(format!("{e:#}"), "saving its token:"))?;
        }
        Cred::OAuth(kind) => {
            chain()?;
            (ctx.say)(&format!("Signing it in to {provider}, in the browser…"));
            let done = crate::cli::run_login(
                auth,
                &ctx.cwd,
                Some(home),
                login(provider, *kind, None),
                io(),
            )
            .await
            .map_err(|e| CredError(format!("{e:#}"), "signing it in:"))?;
            (ctx.say)(&done);
        }
    }
    Ok(())
}

/// Git for the wizard's worktree commands (in tests, with the user's git
/// config kept out).
pub(crate) fn git() -> telchar_core::sign_work::Git {
    #[cfg(test)]
    {
        // An empty GPG home, so checking a signature never reads yours.
        static GNUPG: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
        let gnupg = GNUPG.get_or_init(|| tempfile::tempdir().unwrap());
        telchar_core::sign_work::Git::with_env(vec![
            ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
            ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
            ("GNUPGHOME".into(), gnupg.path().into()),
        ])
    }
    #[cfg(not(test))]
    telchar_core::sign_work::Git::new()
}

/// A login that says nothing and asks nothing (no terminal).
fn quiet_io() -> crate::cli::LoginIo {
    use std::sync::Arc;
    crate::cli::LoginIo {
        open: Arc::new(|_, _| {}),
        device: Arc::new(|_, _, _| {}),
        note: Arc::new(|_| {}),
        pasted: crate::cli::Pasted::None,
        terminal: false,
    }
}

/// What agent's log `log` got from byte `from` on (at most 256 KiB).
pub fn log_since(log: &Path, from: u64) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(log) else {
        return String::new();
    };
    let _ = f.seek(SeekFrom::Start(from));
    let mut bytes = Vec::new();
    let _ = f.take(256 * 1024).read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The test request's outcome (#405), and whether its own turn failed.
/// An answer to request `id` whose turn the agent's log, written meanwhile
/// (`logged`), says failed (its own line, `telchar: ID failed: …`) is a
/// failure, not an answer: an agent answers a failed turn with its error.
/// Any other line (another request's, a message quoting "failed: ")
/// counts for nothing. No answer at all (the bus, or the wait, ran out)
/// is a failure too, but not of its turn.
pub fn judge_answer(tried: &agents::Tried, logged: &str) -> (Result<String, String>, bool) {
    let own = tried.id.as_ref().and_then(|id| {
        let mark = format!("telchar: {id} failed: ");
        logged
            .lines()
            .find(|l| l.contains(&mark))
            .map(|l| l.chars().filter(|c| !c.is_control()).collect::<String>())
    });
    match (&tried.answer, own) {
        (Ok(text), Some(line)) if tried.answered => (
            Err(if text.trim().is_empty() {
                format!("its log says: {}", line.trim())
            } else {
                text.trim().to_string()
            }),
            true,
        ),
        (r, _) => (r.clone(), false),
    }
}

/// The last `lines` lines of `log`, without control characters.
pub fn log_tail(log: &Path, lines: usize) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(log) else {
        return String::new();
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let from = len.saturating_sub(256 * 1024);
    let _ = f.seek(SeekFrom::Start(from));
    let mut bytes = Vec::new();
    let _ = f.take(256 * 1024).read_to_end(&mut bytes);
    let text = String::from_utf8_lossy(&bytes);
    let all: Vec<String> = text
        .lines()
        .map(|l| {
            l.chars()
                .filter(|c| !c.is_control() || *c == '\t')
                .collect()
        })
        .collect();
    let start = all.len().saturating_sub(lines);
    all[start..].join("\n")
}

#[cfg(test)]
#[path = "save_tests.rs"]
pub(crate) mod tests;
