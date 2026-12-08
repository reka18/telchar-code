//! `telchar headless sign` (D101): sign a headless agent's work.
//!
//! A headless agent commits unsigned, on branches in git worktrees of the
//! user's repository, and never pushes. The sign command, run by the user
//! (or their foreground agent, behind a prompt that always asks), then:
//!
//! 1. finds the work ([`find_work`]): each worktree under the agent's
//!    folder, its branch and its base; a worktree with changes or leftover
//!    files, a branch already pushed, an empty one or one with merges is
//!    reported, not signed;
//! 2. shows it ([`summary`], [`diff`]);
//! 3. scans the diff and the messages ([`scan_work`]) for the user's
//!    forbidden terms and, always, AI attribution ([`attribution`]);
//! 4. squashes each branch into one commit, with a message the user edits
//!    ([`squash_message`], [`clean_message`]), unless told to keep them;
//! 5. re-signs every commit as the signing [`Profile`] ([`resign`]), with
//!    one sign-off for it when the agent signed off ([`rewrite_signoff`]);
//! 6. verifies it all ([`verify`]) and, on any failure, puts every branch
//!    back where it was ([`restore`]);
//! 7. prints the push and PR commands ([`next_commands`]) and runs neither.
//!
//! [`sign`] does all of it through an [`Io`], which the command line gives
//! a terminal, a pager and `$EDITOR`, and tests give scripted answers.
//!
//! Every git command comes from [`crate::git::command_env`] (hooks and
//! the repository's own programs are off: the worktrees are the agent's),
//! and every one that signs or verifies gets the profile's key, `gpg.program`
//! and `GNUPGHOME`, so nothing depends on the user's global config.
//! Nothing here fetches or pushes: no transport is allowed.

use anyhow::{anyhow, bail, Context, Result};
use regex::{Regex, RegexBuilder};
use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The remote the printed push command names.
pub const REMOTE: &str = "origin";

/// The trailer key of a sign-off, as `git commit -s` writes it.
const SIGNOFF_KEY: &str = "Signed-off-by:";

/// Who signs the work: name, email, key, GPG home and `gpg.program`.
///
/// The agents module (`agent.json`, being built on another branch) has an
/// `agents::Profile` with the same fields; the two become one when the
/// branches meet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    pub email: String,
    /// What `user.signingkey` takes: a key id or fingerprint.
    pub key: String,
    /// `GNUPGHOME` for every git and gpg command; `None` keeps the
    /// environment's (gpg's default home).
    pub gnupghome: Option<PathBuf>,
    /// `gpg.program`; `None` is `gpg`.
    pub program: Option<PathBuf>,
}

impl Profile {
    /// `Name <email>`.
    pub fn ident(&self) -> String {
        format!("{} <{}>", self.name, self.email)
    }

    /// The profile's sign-off line, without a newline.
    pub fn signoff(&self) -> String {
        format!("{SIGNOFF_KEY} {}", self.ident())
    }

    fn program(&self) -> &OsStr {
        self.program
            .as_deref()
            .map(Path::as_os_str)
            .unwrap_or(OsStr::new("gpg"))
    }

    /// Refuse a profile git would reject or misread: an empty or
    /// multi-line name or email, angle brackets in either, or a key that
    /// reads as an option.
    pub fn check(&self) -> Result<()> {
        for (what, v) in [("name", &self.name), ("email", &self.email)] {
            if v.trim().is_empty() {
                bail!("the signing profile has no {what}");
            }
            if v.contains(['<', '>', '\n', '\r', '\0']) {
                bail!("the signing profile's {what} can't hold <, > or a line break");
            }
        }
        if self.key.trim().is_empty() {
            bail!("the signing profile has no key");
        }
        if self.key.starts_with('-') || self.key.contains(char::is_whitespace) {
            bail!("the signing profile's key isn't a key id or fingerprint");
        }
        Ok(())
    }

    /// The `-c` settings every signing or verifying git command takes.
    fn config_args(&self) -> Vec<OsString> {
        let mut prog = OsString::from("gpg.program=");
        prog.push(self.program());
        let mut prog2 = OsString::from("gpg.openpgp.program=");
        prog2.push(self.program());
        let mut out = Vec::new();
        for kv in [
            OsString::from(format!("user.name={}", self.name)),
            OsString::from(format!("user.email={}", self.email)),
            OsString::from(format!("user.signingkey={}", self.key)),
            OsString::from("gpg.format=openpgp"),
            prog,
            prog2,
        ] {
            out.push("-c".into());
            out.push(kv);
        }
        out
    }
}

/// How git is run: [`crate::git::command_env`] with extra variables on
/// every command (tests point `GIT_CONFIG_GLOBAL` at `/dev/null`).
#[derive(Debug, Clone, Default)]
pub struct Git {
    env: Vec<(String, OsString)>,
}

impl Git {
    /// Git as the user has it (in this crate's own tests, with the user's
    /// git config kept out).
    pub fn new() -> Self {
        #[cfg(test)]
        {
            Git::with_env(
                [
                    ("GIT_CONFIG_GLOBAL", "/dev/null"),
                    ("GIT_CONFIG_NOSYSTEM", "1"),
                ]
                .iter()
                .map(|(k, v)| (k.to_string(), OsString::from(v)))
                .collect(),
            )
        }
        #[cfg(not(test))]
        Git::default()
    }

    /// Git with `env` set on every command.
    pub fn with_env(env: Vec<(String, OsString)>) -> Self {
        Git { env }
    }

    fn cmd(&self, dir: &Path) -> Command {
        let env: Vec<(&str, &OsStr)> = self
            .env
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_os_str()))
            .collect();
        let mut c = crate::git::command_env(dir, &env);
        c.stdin(Stdio::null());
        c
    }

    /// A git command with the profile's identity, key, program and home.
    fn signing(&self, dir: &Path, p: &Profile) -> Command {
        let mut c = self.cmd(dir);
        c.args(p.config_args());
        if let Some(h) = &p.gnupghome {
            c.env("GNUPGHOME", h);
        }
        c
    }

    /// A gpg command for the profile (its program and home).
    fn gpg(&self, p: &Profile) -> Command {
        let mut c = crate::child_env::scrubbed(p.program());
        for (k, v) in &self.env {
            c.env(k, v);
        }
        if let Some(h) = &p.gnupghome {
            c.env("GNUPGHOME", h);
        }
        c.stdin(Stdio::null());
        c
    }

    pub(crate) fn out(&self, dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
        output(self.cmd(dir).args(args), args)
    }

    pub(crate) fn text(&self, dir: &Path, args: &[&str]) -> Result<String> {
        Ok(String::from_utf8_lossy(&self.out(dir, args)?)
            .trim_end()
            .to_string())
    }

    /// `git rev-parse --verify -q REV^{commit}`, or `None`.
    pub(crate) fn commit_id(&self, dir: &Path, rev: &str) -> Option<String> {
        let spec = format!("{rev}^{{commit}}");
        self.text(
            dir,
            &["rev-parse", "--verify", "-q", "--end-of-options", &spec],
        )
        .ok()
        .filter(|s| !s.is_empty())
    }
}

/// Run `c`; its stdout when it succeeds, else an error with its stderr.
fn output(c: &mut Command, what: &[&str]) -> Result<Vec<u8>> {
    let o = c
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .with_context(|| format!("couldn't run git {}", what.join(" ")))?;
    if !o.status.success() {
        bail!(
            "git {} failed: {}",
            what.join(" "),
            String::from_utf8_lossy(&o.stderr).trim()
        );
    }
    Ok(o.stdout)
}

/// The user's own setting `key`: from the global config, else the
/// system's, never the repository's (an agent can write that one: a
/// `gpg.program` there would run its program with the user's key).
pub fn user_config(git: &Git, dir: &Path, key: &str) -> Option<String> {
    ["--global", "--system"].iter().find_map(|scope| {
        git.text(dir, &["config", scope, "--includes", "--get", key])
            .ok()
            .filter(|v| !v.is_empty())
    })
}

// ---------------------------------------------------------------------------
// Finding the work
// ---------------------------------------------------------------------------

/// A worktree of the repository, under the agent's folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    /// The branch checked out, without `refs/heads/`; `None` when detached.
    pub branch: Option<String>,
    /// Changed tracked files (`git status` lines).
    pub dirty: Vec<String>,
    /// Untracked files, and a `.commitmsg` even when ignored.
    pub leftovers: Vec<String>,
    /// Git lists it, but its folder is gone.
    pub missing: bool,
}

/// The worktrees of `repo` whose folders are under `folder`.
pub fn worktrees(git: &Git, repo: &Path, folder: &Path) -> Result<Vec<Worktree>> {
    let folder = folder
        .canonicalize()
        .with_context(|| format!("no worktrees folder at {}", folder.display()))?;
    let raw = git.out(repo, &["worktree", "list", "--porcelain", "-z"])?;
    let mut out = Vec::new();
    let mut path: Option<PathBuf> = None;
    let mut branch = None;
    let mut prunable = false;
    let mut flush =
        |path: &mut Option<PathBuf>, branch: &mut Option<String>, prunable: &mut bool| {
            if let Some(p) = path.take() {
                out.push((p, branch.take(), *prunable));
            }
            *branch = None;
            *prunable = false;
        };
    for field in raw.split(|&b| b == 0) {
        let f = String::from_utf8_lossy(field);
        if f.is_empty() {
            flush(&mut path, &mut branch, &mut prunable);
        } else if let Some(p) = f.strip_prefix("worktree ") {
            flush(&mut path, &mut branch, &mut prunable);
            path = Some(PathBuf::from(p));
        } else if let Some(b) = f.strip_prefix("branch ") {
            branch = Some(b.strip_prefix("refs/heads/").unwrap_or(b).to_string());
        } else if f.starts_with("prunable") {
            prunable = true;
        }
    }
    flush(&mut path, &mut branch, &mut prunable);
    let mut found = Vec::new();
    for (p, branch, prunable) in out {
        let real = p.canonicalize().unwrap_or_else(|_| p.clone());
        if !real.starts_with(&folder) || real == folder {
            continue;
        }
        let missing = prunable || !real.is_dir();
        let (dirty, leftovers) = if missing {
            (Vec::new(), Vec::new())
        } else {
            status(git, &real)?
        };
        found.push(Worktree {
            path: real,
            branch,
            dirty,
            leftovers,
            missing,
        });
    }
    found.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(found)
}

/// Whether the commit checked out in `dir` is unsigned (`%G?` is `N`):
/// work the user hasn't signed yet.
pub fn tip_unsigned(git: &Git, dir: &Path) -> bool {
    git.text(dir, &["log", "-1", "--format=%G?"])
        .is_ok_and(|s| s.trim() == "N")
}

/// Remove worktree `path` of `repo` with `git worktree remove`, which
/// refuses one with changes or untracked files. Its branch stays.
pub fn remove_worktree(git: &Git, repo: &Path, path: &Path) -> Result<()> {
    let p = path.to_string_lossy();
    git.out(repo, &["worktree", "remove", &p]).map(|_| ())
}

/// A worktree's changed tracked files and its leftovers.
fn status(git: &Git, dir: &Path) -> Result<(Vec<String>, Vec<String>)> {
    let raw = git.out(
        dir,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            crate::git::SUBMODULE_SAFETY,
        ],
    )?;
    let mut dirty = Vec::new();
    let mut leftovers = Vec::new();
    let mut fields = raw.split(|&b| b == 0);
    while let Some(f) = fields.next() {
        if f.len() < 4 {
            continue;
        }
        let xy = &f[..2];
        let name = String::from_utf8_lossy(&f[3..]).into_owned();
        if xy == b"??" {
            leftovers.push(name);
        } else {
            // A rename or copy names its source in the next field.
            if xy[0] == b'R' || xy[0] == b'C' {
                fields.next();
            }
            dirty.push(format!("{} {name}", String::from_utf8_lossy(xy)));
        }
    }
    // The agent's message file, even when the repository ignores it.
    if dir.join(".commitmsg").exists() && !leftovers.iter().any(|l| l == ".commitmsg") {
        leftovers.push(".commitmsg".into());
    }
    Ok((dirty, leftovers))
}

/// The ref a branch is compared with when no base is given: the remote's
/// default branch (`origin/HEAD`), else a local `main` or `master`, else
/// `init.defaultBranch`.
pub fn default_base(git: &Git, repo: &Path) -> Result<String> {
    if let Ok(r) = git.text(
        repo,
        &["symbolic-ref", "-q", "--short", "refs/remotes/origin/HEAD"],
    ) {
        if !r.is_empty() {
            return Ok(r);
        }
    }
    let mut names = vec!["main".to_string(), "master".to_string()];
    if let Some(d) = user_config(git, repo, "init.defaultBranch") {
        names.push(d);
    }
    for n in names {
        if git.commit_id(repo, &format!("refs/heads/{n}")).is_some() {
            return Ok(n);
        }
    }
    bail!("couldn't tell this repository's default branch: pass --base")
}

/// One of the agent's commits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    pub id: String,
    pub author_name: String,
    pub author_email: String,
    /// As git stores it: seconds and zone (`1700000000 +0100`).
    pub author_date: String,
    /// The message, byte for byte.
    pub message: Vec<u8>,
    /// Its `encoding` header, if any.
    pub encoding: Option<String>,
}

impl Commit {
    /// The first line, for display.
    pub fn subject(&self) -> String {
        let text = String::from_utf8_lossy(&self.message);
        text.lines().next().unwrap_or("").to_string()
    }
}

/// Why a worktree's branch isn't signed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Skip {
    /// Its folder is gone.
    Missing,
    /// No branch checked out.
    Detached,
    /// Changed tracked files.
    Dirty(Vec<String>),
    /// Untracked files, or a `.commitmsg`.
    Leftovers(Vec<String>),
    /// No commits since its base.
    Empty,
    /// Every commit is on a remote already.
    Pushed,
    /// Some commits are on a remote already: re-signing would mean
    /// rewriting pushed work.
    PartlyPushed,
    /// Merge commits, which re-signing would flatten.
    Merges(Vec<String>),
    /// A running request of the agent still works in it (D110).
    InUse,
}

impl std::fmt::Display for Skip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let list = |v: &[String]| v.join(", ");
        match self {
            Skip::Missing => write!(f, "its folder is gone (git worktree prune)"),
            Skip::Detached => write!(f, "no branch is checked out"),
            Skip::Dirty(v) => write!(f, "uncommitted changes: {}", list(v)),
            Skip::Leftovers(v) => write!(f, "leftover files: {}", list(v)),
            Skip::Empty => write!(f, "nothing to sign: no commits since its base"),
            Skip::Pushed => write!(f, "already pushed"),
            Skip::PartlyPushed => {
                write!(f, "partly pushed: re-signing would rewrite pushed commits")
            }
            Skip::Merges(v) => write!(
                f,
                "merge commits ({}): re-signing would flatten them; sign this branch by hand",
                list(v)
            ),
            Skip::InUse => write!(
                f,
                "a running request still works in it: sign it once that request is answered"
            ),
        }
    }
}

/// A worktree's branch, against its base.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Work {
    pub worktree: PathBuf,
    pub branch: Option<String>,
    /// The ref compared with (`origin/main`, `main`, or `--base`).
    pub base_ref: String,
    /// The merge-base: the commit the agent's work starts after.
    pub base: String,
    /// The branch's tip when found.
    pub tip: String,
    /// Its commits since the base, oldest first.
    pub commits: Vec<Commit>,
    /// Why it isn't signed, if it isn't.
    pub skip: Option<Skip>,
}

impl Work {
    pub fn ready(&self) -> bool {
        self.skip.is_none()
    }

    /// The branch name ("(detached)" when none).
    pub fn name(&self) -> &str {
        self.branch.as_deref().unwrap_or("(detached)")
    }
}

/// The work in `repo`'s worktrees under `folder`: every branch, or only
/// `branch`, against `base` (default: [`default_base`]).
pub fn find_work(
    git: &Git,
    repo: &Path,
    folder: &Path,
    branch: Option<&str>,
    base: Option<&str>,
) -> Result<Vec<Work>> {
    let base_ref = match base {
        Some(b) => b.to_string(),
        None => default_base(git, repo)?,
    };
    if git.commit_id(repo, &base_ref).is_none() {
        bail!("the base {base_ref} isn't a commit in {}", repo.display());
    }
    let mut out = Vec::new();
    for wt in worktrees(git, repo, folder)? {
        if branch.is_some() && wt.branch.as_deref() != branch {
            continue;
        }
        out.push(work_in(git, repo, wt, &base_ref)?);
    }
    if let Some(b) = branch {
        if out.is_empty() {
            bail!("no worktree under {} has the branch {b}", folder.display());
        }
    }
    Ok(out)
}

fn work_in(git: &Git, repo: &Path, wt: Worktree, base_ref: &str) -> Result<Work> {
    let mut w = Work {
        worktree: wt.path.clone(),
        branch: wt.branch.clone(),
        base_ref: base_ref.to_string(),
        base: String::new(),
        tip: String::new(),
        commits: Vec::new(),
        skip: None,
    };
    let Some(branch) = wt.branch.clone() else {
        w.skip = Some(if wt.missing {
            Skip::Missing
        } else {
            Skip::Detached
        });
        return Ok(w);
    };
    if wt.missing {
        w.skip = Some(Skip::Missing);
        return Ok(w);
    }
    let tip = git
        .commit_id(repo, &format!("refs/heads/{branch}"))
        .ok_or_else(|| anyhow!("the branch {branch} has no commit"))?;
    w.tip = tip.clone();
    w.base = git.text(repo, &["merge-base", "--end-of-options", base_ref, &tip])?;
    if !wt.dirty.is_empty() {
        w.skip = Some(Skip::Dirty(wt.dirty));
        return Ok(w);
    }
    if !wt.leftovers.is_empty() {
        w.skip = Some(Skip::Leftovers(wt.leftovers));
        return Ok(w);
    }
    let range = format!("{}..{tip}", w.base);
    let all = lines(&git.text(repo, &["rev-list", "--reverse", &range])?);
    if all.is_empty() {
        w.skip = Some(Skip::Empty);
        return Ok(w);
    }
    let unpushed = lines(&git.text(repo, &["rev-list", &range, "--not", "--remotes"])?);
    if unpushed.is_empty() {
        w.skip = Some(Skip::Pushed);
        return Ok(w);
    }
    if unpushed.len() < all.len() {
        w.skip = Some(Skip::PartlyPushed);
        return Ok(w);
    }
    let merges = lines(&git.text(repo, &["rev-list", "--merges", &range])?);
    if !merges.is_empty() {
        w.skip = Some(Skip::Merges(
            merges
                .iter()
                .map(|m| m[..m.len().min(12)].to_string())
                .collect(),
        ));
        return Ok(w);
    }
    for id in all {
        w.commits.push(read_commit(git, repo, &id)?);
    }
    Ok(w)
}

fn lines(s: &str) -> Vec<String> {
    s.lines()
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

/// A commit's author, date, encoding and message, from its raw object.
fn read_commit(git: &Git, repo: &Path, id: &str) -> Result<Commit> {
    let raw = git.out(repo, &["cat-file", "commit", id])?;
    let split = raw
        .windows(2)
        .position(|w| w == b"\n\n")
        .map(|i| (i, i + 2))
        .unwrap_or((raw.len(), raw.len()));
    let headers = String::from_utf8_lossy(&raw[..split.0]);
    let message = raw[split.1..].to_vec();
    let mut c = Commit {
        id: id.to_string(),
        author_name: String::new(),
        author_email: String::new(),
        author_date: String::new(),
        message,
        encoding: None,
    };
    for h in headers.lines() {
        if let Some(a) = h.strip_prefix("author ") {
            let (lt, gt) = (a.rfind('<'), a.rfind('>'));
            if let (Some(lt), Some(gt)) = (lt, gt) {
                c.author_name = a[..lt].trim().to_string();
                c.author_email = a[lt + 1..gt].to_string();
                c.author_date = a[gt + 1..].trim().to_string();
            }
        } else if let Some(e) = h.strip_prefix("encoding ") {
            c.encoding = Some(e.trim().to_string());
        }
    }
    Ok(c)
}

// ---------------------------------------------------------------------------
// Showing it
// ---------------------------------------------------------------------------

/// A branch's commits (oldest first) and `git diff --stat`, for display.
pub fn summary(git: &Git, repo: &Path, w: &Work) -> Result<String> {
    let mut s = String::new();
    for c in &w.commits {
        s.push_str(&format!(
            "  {} {}\n",
            &c.id[..c.id.len().min(12)],
            c.subject()
        ));
    }
    let mut args = vec!["diff", "--stat", "--no-color"];
    args.extend(crate::git::DIFF_SAFETY);
    args.extend([w.base.as_str(), w.tip.as_str(), "--"]);
    s.push_str(&String::from_utf8_lossy(&git.out(repo, &args)?));
    Ok(s)
}

/// A branch's whole diff against its base.
pub fn diff(git: &Git, repo: &Path, w: &Work) -> Result<Vec<u8>> {
    let mut args = vec!["diff", "--no-color"];
    args.extend(crate::git::DIFF_SAFETY);
    args.extend([w.base.as_str(), w.tip.as_str(), "--"]);
    git.out(repo, &args)
}

// ---------------------------------------------------------------------------
// The scan
// ---------------------------------------------------------------------------

/// Where a scan hit is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// A commit's message (the commit id, or `edited` for a squash
    /// message the user wrote).
    Message(String),
    /// A line the branch adds to a file.
    Diff(String),
}

/// A forbidden term or AI attribution found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub place: Place,
    /// The line, cut to [`HIT_LINE`] characters.
    pub line: String,
    /// The pattern that matched, or [`ATTRIBUTION`].
    pub rule: String,
}

/// What a hit's `rule` says for AI attribution.
pub const ATTRIBUTION: &str = "AI attribution";

/// How much of a line a hit keeps.
pub const HIT_LINE: usize = 200;

impl std::fmt::Display for Hit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let place = match &self.place {
            Place::Message(id) => format!("message of {}", &id[..id.len().min(12)]),
            Place::Diff(file) => format!("added to {file}"),
        };
        write!(f, "{place} ({}): {}", self.rule, self.line)
    }
}

/// Words naming an AI or a model, in an attribution line.
const AI_WORDS: &str = r"claude|anthropic|openai|chatgpt|gpt-?\d|codex|copilot|gemini|bard|llama|mistral|deepseek|qwen|grok|cursor|devin|aider|telchar|opencode|\bai\b|\bllm\b|\bbot\b|\[bot\]|assistant|\bmodel\b";

/// The AI attribution patterns every scan uses: a `Co-Authored-By` naming
/// an AI or a model, a "Generated with ..." line naming one, a
/// `Claude-Session:` trailer, and links to an AI session or chat.
pub fn attribution() -> &'static [Regex] {
    static RES: std::sync::OnceLock<Vec<Regex>> = std::sync::OnceLock::new();
    RES.get_or_init(|| {
        [
            format!(r"^\W*co-authored-by:.*({AI_WORDS})"),
            format!(r"^\W*(generated|written|created|made|authored)\s+(with|by|using)\b.*({AI_WORDS})"),
            r"^\W*claude-session:".to_string(),
            r"claude\.ai/(code/session|chat|share)|chatgpt\.com/(c|share|codex)/|chat\.openai\.com/(c|share)/".to_string(),
        ]
        .iter()
        .map(|p| {
            RegexBuilder::new(p)
                .case_insensitive(true)
                .build()
                .expect("built-in pattern")
        })
        .collect()
    })
}

/// The user's forbidden-term patterns, matched without regard to case.
pub fn compile_forbidden(patterns: &[String]) -> Result<Vec<Regex>> {
    patterns
        .iter()
        .map(|p| {
            RegexBuilder::new(p)
                .case_insensitive(true)
                .build()
                .with_context(|| format!("the forbidden pattern {p:?} isn't a valid pattern"))
        })
        .collect()
}

fn cut(line: &str) -> String {
    if line.chars().count() <= HIT_LINE {
        line.to_string()
    } else {
        let mut s: String = line.chars().take(HIT_LINE).collect();
        s.push('…');
        s
    }
}

/// The hits on one line: each forbidden pattern, then attribution (once).
fn scan_line(line: &str, place: &Place, forbidden: &[Regex], out: &mut Vec<Hit>) {
    for re in forbidden {
        if re.is_match(line) {
            out.push(Hit {
                place: place.clone(),
                line: cut(line.trim_end()),
                rule: re.as_str().to_string(),
            });
        }
    }
    if attribution().iter().any(|re| re.is_match(line)) {
        out.push(Hit {
            place: place.clone(),
            line: cut(line.trim_end()),
            rule: ATTRIBUTION.into(),
        });
    }
}

/// The hits in a commit message (`id` names it).
pub fn scan_message(id: &str, message: &[u8], forbidden: &[Regex]) -> Vec<Hit> {
    let mut out = Vec::new();
    let place = Place::Message(id.to_string());
    for line in String::from_utf8_lossy(message).lines() {
        scan_line(line, &place, forbidden, &mut out);
    }
    out
}

/// The hits in what a diff adds: its added lines and the names of the
/// files it adds or changes.
pub fn scan_diff(diff: &[u8], forbidden: &[Regex]) -> Vec<Hit> {
    let mut out = Vec::new();
    let mut file = String::new();
    for line in String::from_utf8_lossy(diff).lines() {
        if let Some(f) = line.strip_prefix("+++ ") {
            file = f.strip_prefix("b/").unwrap_or(f).to_string();
            if file != "/dev/null" {
                let place = Place::Diff(file.clone());
                for re in forbidden {
                    if re.is_match(&file) {
                        out.push(Hit {
                            place: place.clone(),
                            line: cut(&file),
                            rule: re.as_str().to_string(),
                        });
                    }
                }
            }
        } else if let Some(added) = line.strip_prefix('+') {
            scan_line(added, &Place::Diff(file.clone()), forbidden, &mut out);
        }
    }
    out
}

/// The hits in a branch's messages and diff.
pub fn scan_work(git: &Git, repo: &Path, w: &Work, forbidden: &[Regex]) -> Result<Vec<Hit>> {
    let mut out = Vec::new();
    for c in &w.commits {
        out.extend(scan_message(&c.id, &c.message, forbidden));
    }
    out.extend(scan_diff(&diff(git, repo, w)?, forbidden));
    Ok(out)
}

// ---------------------------------------------------------------------------
// Messages and sign-offs
// ---------------------------------------------------------------------------

fn is_signoff(line: &[u8]) -> bool {
    let t = trim_start(line);
    t.len() >= SIGNOFF_KEY.len()
        && t[..SIGNOFF_KEY.len()].eq_ignore_ascii_case(SIGNOFF_KEY.as_bytes())
}

fn trim_start(s: &[u8]) -> &[u8] {
    let n = s.iter().take_while(|b| b.is_ascii_whitespace()).count();
    &s[n..]
}

fn trim_end(s: &[u8]) -> &[u8] {
    let n = s
        .iter()
        .rev()
        .take_while(|b| b.is_ascii_whitespace())
        .count();
    &s[..s.len() - n]
}

/// Whether a message has a `Signed-off-by` line.
pub fn has_signoff(message: &[u8]) -> bool {
    message.split(|&b| b == b'\n').any(is_signoff)
}

/// The number of `Signed-off-by` lines in a message.
pub fn signoff_count(message: &[u8]) -> usize {
    message
        .split(|&b| b == b'\n')
        .filter(|l| is_signoff(l))
        .count()
}

/// Whether a line is a trailer (`Key: value`, the key a token).
fn is_trailer(line: &[u8]) -> bool {
    let Some(colon) = line.iter().position(|&b| b == b':') else {
        return false;
    };
    colon > 0
        && line[..colon]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
}

/// `message` with every `Signed-off-by` line taken out and, when given,
/// `signoff` added as its last trailer: the agent's own sign-off is
/// replaced, never added to. The bytes are kept as they are (a message
/// need not be UTF-8); trailing blank lines go, and it ends in a newline.
pub fn rewrite_signoff(message: &[u8], signoff: Option<&str>) -> Vec<u8> {
    let kept: Vec<&[u8]> = message
        .split(|&b| b == b'\n')
        .filter(|l| !is_signoff(l))
        .collect();
    let mut body: Vec<&[u8]> = kept;
    while body.last().is_some_and(|l| trim_end(l).is_empty()) {
        body.pop();
    }
    let mut out = Vec::new();
    for (i, l) in body.iter().enumerate() {
        if i > 0 {
            out.push(b'\n');
        }
        out.extend_from_slice(trim_end_cr(l));
    }
    if let Some(s) = signoff {
        if !body.is_empty() {
            // Join the trailer block the message ends with, if it has one
            // (and a subject above it); else start one.
            let last_par: Vec<&&[u8]> = body
                .iter()
                .rev()
                .take_while(|l| !trim_end(l).is_empty())
                .collect();
            let trailers = last_par.len() < body.len() && last_par.iter().all(|l| is_trailer(l));
            out.extend_from_slice(if trailers { b"\n" } else { b"\n\n" });
        }
        out.extend_from_slice(s.as_bytes());
    }
    if !out.is_empty() {
        out.push(b'\n');
    }
    out
}

fn trim_end_cr(l: &[u8]) -> &[u8] {
    l.strip_suffix(b"\r").unwrap_or(l)
}

/// What the editor opens with for a squash: the commits' messages,
/// oldest first, without their sign-offs, and a note in `#` lines.
pub fn squash_message(commits: &[Commit], branch: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for (i, c) in commits.iter().enumerate() {
        if i > 0 {
            out.push(b'\n');
        }
        out.extend(rewrite_signoff(&c.message, None));
    }
    out.extend_from_slice(
        format!(
            "\n# Squashing {} commit{} of {branch} into one. Write a message for the\n\
             # whole change. Lines starting with '#' are dropped, and an empty\n\
             # message stops the signing. The sign-off is added afterwards.\n",
            commits.len(),
            if commits.len() == 1 { "" } else { "s" }
        )
        .as_bytes(),
    );
    out
}

/// An edited message as git's `strip` cleanup leaves it: no `#` lines,
/// no trailing spaces, no blank lines at either end or more than one in
/// a row. Empty when nothing is left.
pub fn clean_message(edited: &[u8]) -> Vec<u8> {
    let mut lines: Vec<&[u8]> = Vec::new();
    for l in edited.split(|&b| b == b'\n') {
        if l.first() == Some(&b'#') {
            continue;
        }
        let l = trim_end(l);
        if l.is_empty() && lines.last().is_none_or(|p| p.is_empty()) {
            continue;
        }
        lines.push(l);
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    if lines.is_empty() {
        return Vec::new();
    }
    let mut out = lines.join(&b'\n');
    out.push(b'\n');
    out
}

/// Open `editor` (a shell command, as `$EDITOR` is) on a file holding
/// `initial`, and return what it holds afterwards. The file is in a new
/// private folder, removed afterwards.
pub fn edit_with(editor: &str, initial: &[u8]) -> Result<Vec<u8>> {
    let dir = std::env::temp_dir().join(format!("telchar-sign-{}", crate::paths::random_token(8)));
    let mut b = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(&dir)
        .with_context(|| format!("couldn't make {}", dir.display()))?;
    let file = dir.join("COMMIT_EDITMSG");
    let result = (|| {
        std::fs::write(&file, initial)?;
        let status = Command::new("/bin/sh")
            .arg("-c")
            .arg(format!("{editor} \"$@\""))
            .arg("sh")
            .arg(&file)
            .status()
            .with_context(|| format!("couldn't start the editor ({editor})"))?;
        if !status.success() {
            bail!("the editor ({editor}) failed: {status}");
        }
        Ok(std::fs::read(&file)?)
    })();
    let _ = std::fs::remove_dir_all(&dir);
    result
}

// ---------------------------------------------------------------------------
// Re-signing, verifying, restoring
// ---------------------------------------------------------------------------

/// Squash each branch into one commit, or keep its commits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Squash,
    Keep,
}

/// A branch re-signed: where it was and where it is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signed {
    pub branch: String,
    pub base: String,
    pub old_tip: String,
    pub new_tip: String,
    /// The commits made, oldest first.
    pub commits: Vec<String>,
    /// Whether each carries the profile's sign-off.
    pub signoff: bool,
    /// The author dates kept (keep mode), in order.
    pub author_dates: Vec<String>,
}

/// The fingerprints of the profile's key: its primary key and subkeys.
pub fn key_fingerprints(git: &Git, p: &Profile) -> Result<Vec<String>> {
    let key = p.key.trim_end_matches('!');
    let o = git
        .gpg(p)
        .args([
            "--batch",
            "--with-colons",
            "--fingerprint",
            "--fingerprint",
            "--",
            key,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .with_context(|| format!("couldn't run {}", p.program().to_string_lossy()))?;
    if !o.status.success() {
        bail!(
            "the signing key {} isn't in the GPG home: {}",
            p.key,
            String::from_utf8_lossy(&o.stderr).trim()
        );
    }
    let fprs: Vec<String> = String::from_utf8_lossy(&o.stdout)
        .lines()
        .filter(|l| l.starts_with("fpr:"))
        .filter_map(|l| l.split(':').nth(9))
        .filter(|f| !f.is_empty())
        .map(str::to_uppercase)
        .collect();
    if fprs.is_empty() {
        bail!("the signing key {} has no fingerprint", p.key);
    }
    Ok(fprs)
}

/// A commit to make: `tree` on `parent`.
struct NewCommit<'a> {
    tree: &'a str,
    parent: &'a str,
    message: &'a [u8],
    /// Kept from the agent's commit (keep mode); else now.
    author_date: Option<&'a str>,
    encoding: Option<&'a str>,
}

/// Make one signed commit as the profile.
fn commit_tree(git: &Git, repo: &Path, p: &Profile, n: NewCommit) -> Result<String> {
    let NewCommit {
        tree,
        parent,
        message,
        author_date,
        encoding,
    } = n;
    let mut c = git.signing(repo, p);
    if let Some(e) = encoding {
        c.arg("-c").arg(format!("i18n.commitEncoding={e}"));
    }
    let sign = format!("-S{}", p.key);
    c.args(["commit-tree", &sign, "-p", parent, "-F", "-", tree])
        .env("GIT_AUTHOR_NAME", &p.name)
        .env("GIT_AUTHOR_EMAIL", &p.email)
        .env("GIT_COMMITTER_NAME", &p.name)
        .env("GIT_COMMITTER_EMAIL", &p.email)
        .env_remove("GIT_COMMITTER_DATE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match author_date {
        Some(d) => c.env("GIT_AUTHOR_DATE", format!("@{d}")),
        None => c.env_remove("GIT_AUTHOR_DATE"),
    };
    let mut child = c.spawn().context("couldn't run git commit-tree")?;
    // Written from another thread: a long message must not fill the pipe
    // while git waits to write its output.
    let mut stdin = child.stdin.take().expect("piped");
    let msg = message.to_vec();
    let writer = std::thread::spawn(move || stdin.write_all(&msg));
    let o = child.wait_with_output()?;
    let _ = writer.join();
    if !o.status.success() {
        bail!(
            "signing failed: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        );
    }
    let id = String::from_utf8_lossy(&o.stdout).trim().to_string();
    if id.is_empty() {
        bail!("git commit-tree made no commit");
    }
    Ok(id)
}

/// Re-sign one branch as the profile: one commit with `message` (squash;
/// the edited message, cleaned), or each commit again (keep, author dates
/// kept). Each gets the profile's sign-off when the agent signed off any
/// of the branch's commits, and none of the agent's. The branch is moved
/// only if it is still where it was found.
pub fn resign(
    git: &Git,
    repo: &Path,
    p: &Profile,
    w: &Work,
    mode: Mode,
    message: Option<&[u8]>,
) -> Result<Signed> {
    let branch = w
        .branch
        .clone()
        .filter(|_| w.ready())
        .ok_or_else(|| anyhow!("{} isn't ready to sign", w.name()))?;
    let signoff = w.commits.iter().any(|c| has_signoff(&c.message));
    let line = p.signoff();
    let so = signoff.then_some(line.as_str());
    let tree = |rev: &str| git.text(repo, &["rev-parse", "--verify", &format!("{rev}^{{tree}}")]);
    let mut made = Vec::new();
    let mut dates = Vec::new();
    let mut parent = w.base.clone();
    match mode {
        Mode::Squash => {
            let m = message.ok_or_else(|| anyhow!("a squash needs a message"))?;
            if clean_message(m).is_empty() {
                bail!("the message for {branch} is empty");
            }
            let msg = rewrite_signoff(m, so);
            let enc = w.commits.iter().find_map(|c| c.encoding.as_deref());
            let t = tree(&w.tip)?;
            let id = commit_tree(
                git,
                repo,
                p,
                NewCommit {
                    tree: &t,
                    parent: &parent,
                    message: &msg,
                    author_date: None,
                    encoding: enc,
                },
            )?;
            made.push(id);
        }
        Mode::Keep => {
            for c in &w.commits {
                let msg = rewrite_signoff(&c.message, so);
                let t = tree(&c.id)?;
                let id = commit_tree(
                    git,
                    repo,
                    p,
                    NewCommit {
                        tree: &t,
                        parent: &parent,
                        message: &msg,
                        author_date: Some(&c.author_date),
                        encoding: c.encoding.as_deref(),
                    },
                )?;
                dates.push(c.author_date.clone());
                parent = id.clone();
                made.push(id);
            }
        }
    }
    let new_tip = made.last().cloned().expect("at least one commit");
    git.out(
        repo,
        &[
            "update-ref",
            "-m",
            "telchar headless sign",
            &format!("refs/heads/{branch}"),
            &new_tip,
            &w.tip,
        ],
    )
    .with_context(|| format!("{branch} moved while it was being signed"))?;
    Ok(Signed {
        branch,
        base: w.base.clone(),
        old_tip: w.tip.clone(),
        new_tip,
        commits: made,
        signoff,
        author_dates: dates,
    })
}

/// Everything wrong with a re-signed branch: each commit must have a good
/// signature (`G` or `U`) by the profile's key (`fprs`, a subkey's
/// included), the profile as author and committer, exactly one sign-off
/// (the profile's) when the agent signed off and none otherwise, and the
/// author dates kept (keep mode); the branch must be where it was put,
/// hold the same files as before, and its worktree must be clean.
pub fn verify(
    git: &Git,
    repo: &Path,
    p: &Profile,
    fprs: &[String],
    s: &Signed,
    w: &Work,
) -> Vec<String> {
    let mut problems = Vec::new();
    let mut bad = |m: String| problems.push(format!("{}: {m}", s.branch));
    match git.commit_id(repo, &format!("refs/heads/{}", s.branch)) {
        Some(t) if t == s.new_tip => {}
        Some(t) => bad(format!(
            "the branch is at {t}, not at the signed {}",
            s.new_tip
        )),
        None => bad("the branch is gone".into()),
    }
    let range = format!("{}..{}", s.base, s.new_tip);
    match git.text(repo, &["rev-list", "--reverse", "--parents", &range]) {
        Ok(list) => {
            let rows = lines(&list);
            let ids: Vec<&str> = rows.iter().filter_map(|r| r.split(' ').next()).collect();
            if ids != s.commits.iter().map(String::as_str).collect::<Vec<_>>() {
                bad("its commits aren't the ones signed".into());
            }
            if let Some(first) = rows.first() {
                if first.split(' ').nth(1) != Some(s.base.as_str()) {
                    bad("its first commit isn't on the base".into());
                }
            }
            if rows.iter().any(|r| r.split(' ').count() != 2) {
                bad("it has a merge commit".into());
            }
        }
        Err(e) => bad(e.to_string()),
    }
    let tree = |rev: &str| {
        git.text(repo, &["rev-parse", "--verify", &format!("{rev}^{{tree}}")])
            .ok()
    };
    if tree(&s.new_tip).is_none() || tree(&s.new_tip) != tree(&s.old_tip) {
        bad("its files differ from the agent's".into());
    }
    let want_signoff = p.signoff();
    for (i, id) in s.commits.iter().enumerate() {
        let short = &id[..id.len().min(12)];
        let mut c = git.signing(repo, p);
        c.args([
            "log",
            "-1",
            "--format=%G?%x00%GF%x00%GP%x00%an%x00%ae%x00%cn%x00%ce%x00%ad",
            "--date=raw",
            id,
        ]);
        let info = match output(&mut c, &["log", "-1", short]) {
            Ok(o) => String::from_utf8_lossy(&o).trim_end().to_string(),
            Err(e) => {
                bad(e.to_string());
                continue;
            }
        };
        let f: Vec<&str> = info.split('\0').collect();
        if f.len() < 8 {
            bad(format!("{short}: couldn't read its signature"));
            continue;
        }
        if f[0] != "G" && f[0] != "U" {
            bad(format!("{short}: the signature isn't good ({})", f[0]));
        }
        let signer = [f[1], f[2]]
            .iter()
            .any(|x| !x.is_empty() && fprs.iter().any(|k| k.eq_ignore_ascii_case(x)));
        if !signer {
            bad(format!(
                "{short}: signed by {}, not by the profile's key {}",
                if f[1].is_empty() { "no key" } else { f[1] },
                p.key
            ));
        }
        if f[3] != p.name || f[4] != p.email {
            bad(format!("{short}: the author is {} <{}>", f[3], f[4]));
        }
        if f[5] != p.name || f[6] != p.email {
            bad(format!("{short}: the committer is {} <{}>", f[5], f[6]));
        }
        if let Some(d) = s.author_dates.get(i) {
            if f[7] != d {
                bad(format!(
                    "{short}: the author date changed ({} for {d})",
                    f[7]
                ));
            }
        }
        match read_commit(git, repo, id) {
            Ok(c) => {
                let lines: Vec<String> = String::from_utf8_lossy(&c.message)
                    .lines()
                    .filter(|l| is_signoff(l.as_bytes()))
                    .map(|l| l.trim().to_string())
                    .collect();
                let ok = if s.signoff {
                    lines == [want_signoff.clone()]
                } else {
                    lines.is_empty()
                };
                if !ok {
                    bad(format!(
                        "{short}: its sign-offs are [{}], not [{}]",
                        lines.join("; "),
                        if s.signoff { want_signoff.as_str() } else { "" }
                    ));
                }
            }
            Err(e) => bad(e.to_string()),
        }
    }
    match status(git, &w.worktree) {
        Ok((d, l)) if d.is_empty() && l.is_empty() => {}
        Ok((d, l)) => bad(format!(
            "its worktree isn't clean: {}",
            d.into_iter().chain(l).collect::<Vec<_>>().join(", ")
        )),
        Err(e) => bad(e.to_string()),
    }
    problems
}

/// Put a re-signed branch back on its original tip, if it is still on the
/// signed one.
pub fn restore(git: &Git, repo: &Path, s: &Signed) -> Result<()> {
    git.out(
        repo,
        &[
            "update-ref",
            "-m",
            "telchar headless sign: restored",
            &format!("refs/heads/{}", s.branch),
            &s.old_tip,
            &s.new_tip,
        ],
    )
    .map(|_| ())
    .with_context(|| {
        format!(
            "couldn't put {} back on {}: reset it by hand",
            s.branch, s.old_tip
        )
    })
}

/// Why signing failed, after every branch was put back.
#[derive(Debug)]
pub struct Failed {
    pub problems: Vec<String>,
    /// Branches put back on their original tips.
    pub restored: Vec<String>,
    /// Branches that couldn't be put back, and why.
    pub unrestored: Vec<String>,
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "signing failed:")?;
        for p in &self.problems {
            writeln!(f, "  {p}")?;
        }
        if !self.restored.is_empty() {
            writeln!(f, "put back as they were: {}", self.restored.join(", "))?;
        }
        for u in &self.unrestored {
            writeln!(f, "NOT put back: {u}")?;
        }
        Ok(())
    }
}

impl std::error::Error for Failed {}

/// Re-sign every branch in `works` (each with its squash message, by
/// index, in squash mode), then verify them all; on any failure, put back
/// every branch already moved.
pub fn sign_all(
    git: &Git,
    repo: &Path,
    p: &Profile,
    works: &[&Work],
    mode: Mode,
    messages: &[Option<Vec<u8>>],
) -> std::result::Result<Vec<Signed>, Failed> {
    let fail = |problems: Vec<String>, done: &[Signed]| {
        let mut f = Failed {
            problems,
            restored: Vec::new(),
            unrestored: Vec::new(),
        };
        for s in done {
            match restore(git, repo, s) {
                Ok(()) => f.restored.push(s.branch.clone()),
                Err(e) => f.unrestored.push(format!("{e:#}")),
            }
        }
        f
    };
    let fprs = match p.check().and_then(|_| key_fingerprints(git, p)) {
        Ok(f) => f,
        Err(e) => return Err(fail(vec![format!("{e:#}")], &[])),
    };
    let mut done = Vec::new();
    for (i, w) in works.iter().enumerate() {
        let msg = messages.get(i).and_then(|m| m.as_deref());
        match resign(git, repo, p, w, mode, msg) {
            Ok(s) => done.push(s),
            Err(e) => return Err(fail(vec![format!("{}: {e:#}", w.name())], &done)),
        }
    }
    let mut problems = Vec::new();
    for (s, w) in done.iter().zip(works) {
        problems.extend(verify(git, repo, p, &fprs, s, w));
    }
    if problems.is_empty() {
        Ok(done)
    } else {
        Err(fail(problems, &done))
    }
}

// ---------------------------------------------------------------------------
// The commands printed
// ---------------------------------------------------------------------------

/// A word as a POSIX shell reads it back unchanged.
pub fn sh_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:@%+=,".contains(c))
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// The base's branch name on the remote, for `gh pr create --base`:
/// `origin/main` is `main`.
pub fn base_branch(base_ref: &str) -> &str {
    base_ref
        .strip_prefix(&format!("{REMOTE}/"))
        .or_else(|| base_ref.strip_prefix("refs/heads/"))
        .unwrap_or(base_ref)
}

/// What to run next for a signed branch (printed, never run): push it,
/// then open a draft pull request.
pub fn next_commands(repo: &Path, branch: &str, base_ref: &str) -> Vec<String> {
    let r = sh_quote(&repo.display().to_string());
    let b = sh_quote(branch);
    vec![
        format!("git -C {r} push -u {REMOTE} {b}"),
        format!(
            "cd {r} && gh pr create --draft --head {b} --base {} --fill",
            sh_quote(base_branch(base_ref))
        ),
    ]
}

// ---------------------------------------------------------------------------
// The arguments
// ---------------------------------------------------------------------------

/// `telchar headless sign`'s arguments, as both the command line and the
/// shell tool read them (the shell tool, to preview the plan a model's
/// command would carry out; see [`Args::parse`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Args {
    pub name: Option<String>,
    pub branch: Option<String>,
    /// `--branch`: the branch, when NAME is left out.
    pub branch_flag: Option<String>,
    pub repo: Option<PathBuf>,
    pub worktrees: Option<PathBuf>,
    pub keep: bool,
    pub base: Option<String>,
    pub forbid: Vec<String>,
    pub yes_forbidden: bool,
    pub signer_name: Option<String>,
    pub email: Option<String>,
    pub key: Option<String>,
    pub gnupghome: Option<PathBuf>,
    pub gpg_program: Option<PathBuf>,
    /// `-m`/`--message`: the squash message.
    pub message: Option<String>,
    /// `--message-file`: a file holding the squash message.
    pub message_file: Option<PathBuf>,
    /// `--preview`: show the plan and change nothing.
    pub preview: bool,
}

impl Args {
    /// The arguments after `telchar headless sign`, as the command line
    /// takes them (the shell tool's reading; the command line's own is
    /// clap's, and a test keeps the two the same). Anything else is an
    /// error, so a command this can't read gets no approval.
    pub fn parse(words: &[String]) -> Result<Args> {
        let mut a = Args::default();
        let mut positionals = Vec::new();
        let mut it = words.iter();
        let mut options = true;
        while let Some(w) = it.next() {
            if !options || !w.starts_with('-') || w == "-" {
                positionals.push(w.clone());
                continue;
            }
            if w == "--" {
                options = false;
                continue;
            }
            let (flag, inline) = match w.split_once('=') {
                Some((f, v)) if f.starts_with("--") => (f, Some(v.to_string())),
                _ => (w.as_str(), None),
            };
            let mut value = |name: &str| -> Result<String> {
                match &inline {
                    Some(v) => Ok(v.clone()),
                    None => it
                        .next()
                        .cloned()
                        .ok_or_else(|| anyhow!("{name} needs a value")),
                }
            };
            let no_value = |name: &str| -> Result<()> {
                match inline {
                    Some(_) => bail!("{name} takes no value"),
                    None => Ok(()),
                }
            };
            match flag {
                "--repo" => a.repo = Some(value(flag)?.into()),
                "--branch" => a.branch_flag = Some(value(flag)?),
                "--worktrees" => a.worktrees = Some(value(flag)?.into()),
                "--base" => a.base = Some(value(flag)?),
                "--forbid" => a.forbid.push(value(flag)?),
                "--name" => a.signer_name = Some(value(flag)?),
                "--email" => a.email = Some(value(flag)?),
                "--key" => a.key = Some(value(flag)?),
                "--gnupghome" => a.gnupghome = Some(value(flag)?.into()),
                "--gpg-program" => a.gpg_program = Some(value(flag)?.into()),
                "-m" | "--message" => a.message = Some(value(flag)?),
                "--message-file" => a.message_file = Some(value(flag)?.into()),
                "--keep" => {
                    no_value(flag)?;
                    a.keep = true
                }
                "--yes-forbidden" => {
                    no_value(flag)?;
                    a.yes_forbidden = true
                }
                "--preview" => {
                    no_value(flag)?;
                    a.preview = true
                }
                other => bail!("unknown option {other}"),
            }
        }
        if positionals.len() > 2 {
            bail!("too many arguments");
        }
        let mut p = positionals.into_iter();
        a.name = p.next();
        a.branch = p.next();
        if a.branch.is_some() && a.branch_flag.is_some() {
            bail!("give the branch once: BRANCH or --branch");
        }
        if a.message.is_some() && a.message_file.is_some() {
            bail!("give -m or --message-file, not both");
        }
        Ok(a)
    }

    /// The request these arguments make, run from `cwd` (relative paths
    /// are taken from there). `interactive`: a person is at a terminal.
    /// The profile is filled in from the user's own git config where
    /// flags leave it out ([`user_config`]), and `GNUPGHOME`.
    pub fn request(&self, git: &Git, cwd: &Path, interactive: bool) -> Result<Request> {
        self.request_in(git, cwd, interactive, &crate::agents::root())
    }

    /// The requests these arguments make (see [`Args::requests_in`]).
    pub fn requests(&self, git: &Git, cwd: &Path, interactive: bool) -> Result<Vec<Request>> {
        self.requests_in(git, cwd, interactive, &crate::agents::root())
    }

    /// [`Args::request`] with the agents in `agents` (tests): exactly one
    /// repository's request. An agent with several repositories and no
    /// `--repo` gives the one with work ready to sign, and is refused when
    /// several have some (a model's approval covers one plan, so one
    /// repository: D110).
    pub fn request_in(
        &self,
        git: &Git,
        cwd: &Path,
        interactive: bool,
        agents: &Path,
    ) -> Result<Request> {
        let w = self.whose(git, cwd, false, agents)?;
        let (repo, held) = w
            .repos
            .into_iter()
            .next()
            .ok_or_else(|| anyhow!("no repository to sign in"))?;
        self.build(git, cwd, interactive, repo, w.worktrees, &w.saved, held)
    }

    /// The requests these arguments make, one per repository, signed one
    /// after another: at a terminal (`interactive`), an agent with several
    /// repositories and no `--repo` (nor a `BRANCH` only one of them has)
    /// gives each of its repositories in turn (D110); otherwise one, as
    /// [`Args::request_in`].
    pub fn requests_in(
        &self,
        git: &Git,
        cwd: &Path,
        interactive: bool,
        agents: &Path,
    ) -> Result<Vec<Request>> {
        let w = self.whose(git, cwd, interactive, agents)?;
        w.repos
            .into_iter()
            .map(|(repo, held)| {
                self.build(
                    git,
                    cwd,
                    interactive,
                    repo,
                    w.worktrees.clone(),
                    &w.saved,
                    held,
                )
            })
            .collect()
    }

    /// Whose work: the repositories (each with the agent's folder and the
    /// repository's name, for worktrees a running request holds), the
    /// worktrees folder and the agent's saved profile.
    ///
    /// NAME is the agent: its `agent.json` gives the repositories, the
    /// worktrees folder (its `worktrees/`, any depth) and the signing
    /// profile, where flags don't. `--repo NAME|PATH` picks one of its
    /// repositories, as a request's `repo` is matched; a path that isn't
    /// one is refused unless `--worktrees` is given too (an override, which
    /// with `--repo` needs no agent at all). With several repositories and
    /// no `--repo`: a `BRANCH` picks the one whose worktrees have it (more
    /// than one is refused); at a terminal each repository comes in turn;
    /// otherwise the one with work ready to sign (more than one is
    /// refused).
    fn whose(&self, git: &Git, cwd: &Path, interactive: bool, agents: &Path) -> Result<Whose> {
        let at = |p: &Path| {
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                cwd.join(p)
            }
        };
        if self.branch.is_some() && self.branch_flag.is_some() {
            bail!("give the branch once: BRANCH or --branch");
        }
        let Some(n) = &self.name else {
            let Some(repo) = &self.repo else {
                bail!("say whose work to sign: NAME (an agent), or --repo PATH --worktrees DIR")
            };
            let Some(worktrees) = &self.worktrees else {
                bail!("say where the worktrees are: NAME (an agent), or --worktrees DIR")
            };
            return Ok(Whose {
                repos: vec![(at(repo), None)],
                worktrees: at(worktrees),
                saved: crate::agents::Profile::default(),
            });
        };
        let a = crate::agents::load(agents, n).map_err(|e| anyhow!("{e}"))?;
        let saved = match &a.signing {
            crate::agents::Signing::User { profile } => profile.clone(),
            crate::agents::Signing::Agent { subkey } => bail!(
                "the agent {n} signs its own commits, with its subkey {subkey}: there's nothing for you to re-sign"
            ),
        };
        let layout = crate::agents::Layout::new(agents, n).map_err(|e| anyhow!("{e}"))?;
        let worktrees = self
            .worktrees
            .as_deref()
            .map(at)
            .unwrap_or_else(|| layout.worktrees());
        let list = &a.repositories;
        let listed = || {
            list.iter()
                .map(|r| format!("{} ({})", r.name, r.path.display()))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let names = |rs: &[&crate::agents::Repository]| {
            let v: Vec<&str> = rs.iter().map(|r| r.name.as_str()).collect();
            match v.as_slice() {
                [] => String::new(),
                [one] => one.to_string(),
                [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
            }
        };
        let held = |r: &crate::agents::Repository| Some((layout.clone(), r.name.clone()));
        let one = |r: &crate::agents::Repository| Whose {
            repos: vec![(r.path.clone(), held(r))],
            worktrees: worktrees.clone(),
            saved: saved.clone(),
        };
        if let Some(what) = &self.repo {
            if let Some(r) = crate::agents::find_repository(list, what, cwd) {
                return Ok(one(r));
            }
            // Another repository's worktrees, named outright.
            if self.worktrees.is_some() {
                return Ok(Whose {
                    repos: vec![(at(what), None)],
                    worktrees,
                    saved,
                });
            }
            if list.is_empty() {
                bail!(
                    "the agent {n} works in its own workspace, not in worktrees of a repository: there's no branch to sign"
                );
            }
            bail!(
                "{} isn't one of the agent {n}'s repositories: {} (with --worktrees DIR too, it's signed as given)",
                what.display(),
                listed()
            );
        }
        match list.as_slice() {
            [] => bail!(
                "the agent {n} works in its own workspace, not in worktrees of a repository: there's no branch to sign"
            ),
            [r] => return Ok(one(r)),
            _ => {}
        }
        let branch = self.branch.as_deref().or(self.branch_flag.as_deref());
        if let Some(b) = branch {
            let has: Vec<&crate::agents::Repository> = list
                .iter()
                .filter(|r| {
                    worktrees_of(git, &r.path, &worktrees)
                        .is_ok_and(|ws| ws.iter().any(|w| w.branch.as_deref() == Some(b)))
                })
                .collect();
            return match has.as_slice() {
                [] => bail!(
                    "no worktree of the agent {n}'s repositories ({}) has the branch {b}",
                    listed()
                ),
                [r] => Ok(one(r)),
                more => bail!(
                    "the branch {b} is in more than one of the agent {n}'s repositories ({}): name one with --repo",
                    names(more)
                ),
            };
        }
        if interactive {
            return Ok(Whose {
                repos: list.iter().map(|r| (r.path.clone(), held(r))).collect(),
                worktrees,
                saved,
            });
        }
        let ready: Vec<&crate::agents::Repository> = list
            .iter()
            .filter(|r| {
                find_work(git, &r.path, &worktrees, None, self.base.as_deref()).is_ok_and(|ws| {
                    ws.iter()
                        .any(|w| w.ready() && !held_by_request(&layout, &r.name, w))
                })
            })
            .collect();
        match ready.as_slice() {
            [r] => Ok(one(r)),
            [] => bail!(
                "the agent {n} has no work ready to sign in its repositories ({}): sign one at a time with --repo NAME to see why",
                listed()
            ),
            more => bail!(
                "{n} has work in {}: sign them one at a time with --repo",
                names(more)
            ),
        }
    }

    /// One repository's request.
    #[allow(clippy::too_many_arguments)]
    fn build(
        &self,
        git: &Git,
        cwd: &Path,
        interactive: bool,
        repo: PathBuf,
        worktrees: PathBuf,
        saved: &crate::agents::Profile,
        held: Option<(crate::agents::Layout, String)>,
    ) -> Result<Request> {
        let at = |p: &Path| {
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                cwd.join(p)
            }
        };
        if self.branch.is_some() && self.branch_flag.is_some() {
            bail!("give the branch once: BRANCH or --branch");
        }
        let branch = self.branch.clone().or_else(|| self.branch_flag.clone());
        let from_config = |key: &str| user_config(git, &repo, key);
        let name = self
            .signer_name
            .clone()
            .or_else(|| saved.name.clone().filter(|s| !s.is_empty()))
            .or_else(|| from_config("user.name"))
            .ok_or_else(|| anyhow!("no signer name: pass --name or set git's user.name"))?;
        let email = self
            .email
            .clone()
            .or_else(|| saved.email.clone().filter(|s| !s.is_empty()))
            .or_else(|| from_config("user.email"))
            .ok_or_else(|| anyhow!("no signer email: pass --email or set git's user.email"))?;
        let key = self
            .key
            .clone()
            .or_else(|| saved.key.clone().filter(|s| !s.is_empty()))
            .or_else(|| from_config("user.signingkey"))
            .ok_or_else(|| anyhow!("no signing key: pass --key or set git's user.signingkey"))?;
        let gnupghome = self
            .gnupghome
            .clone()
            .map(|g| at(&g))
            .or_else(|| {
                saved
                    .gnupghome
                    .clone()
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
            })
            .or_else(|| std::env::var_os("GNUPGHOME").map(PathBuf::from))
            .filter(|p| !p.as_os_str().is_empty());
        let program = self
            .gpg_program
            .clone()
            .or_else(|| {
                saved
                    .program
                    .clone()
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
            })
            .or_else(|| from_config("gpg.program").map(PathBuf::from));
        let message =
            match (&self.message, &self.message_file) {
                (Some(m), _) => Some(m.clone().into_bytes()),
                (None, Some(f)) => {
                    let f = at(f);
                    Some(std::fs::read(&f).with_context(|| {
                        format!("couldn't read the message file {}", f.display())
                    })?)
                }
                (None, None) => None,
            };
        Ok(Request {
            repo,
            worktrees,
            branch,
            base: self.base.clone(),
            mode: if self.keep { Mode::Keep } else { Mode::Squash },
            forbidden: self.forbid.clone(),
            yes_forbidden: self.yes_forbidden,
            profile: Profile {
                name,
                email,
                key,
                gnupghome,
                program,
            },
            message,
            interactive,
            held,
        })
    }
}

/// Whose work a sign command signs (see [`Args::whose`]).
struct Whose {
    repos: Vec<(PathBuf, Option<(crate::agents::Layout, String)>)>,
    worktrees: PathBuf,
    saved: crate::agents::Profile,
}

/// [`worktrees`], for picking a repository: the same listing.
fn worktrees_of(git: &Git, repo: &Path, folder: &Path) -> Result<Vec<Worktree>> {
    worktrees(git, repo, folder)
}

/// The task of `w` when it's a request's worktree of the agent in
/// `layout`, in repository `repo` (D110): `worktrees/<repo>/<task>`.
fn request_task(layout: &crate::agents::Layout, repo: &str, w: &Work) -> Option<String> {
    let dir = layout.repo_worktrees(repo);
    let dir = dir.canonicalize().unwrap_or(dir);
    match (
        w.worktree.parent(),
        w.worktree.file_name().and_then(|t| t.to_str()),
    ) {
        (Some(p), Some(task)) if p == dir => Some(task.to_string()),
        _ => None,
    }
}

/// Whether `w` is a worktree a running request of the agent in `layout`
/// holds, in repository `repo` (D110): the request's lock on it is taken.
fn held_by_request(layout: &crate::agents::Layout, repo: &str, w: &Work) -> bool {
    request_task(layout, repo, w)
        .is_some_and(|task| crate::agent_requests::in_use(layout, repo, &task))
}

/// The arguments after `telchar headless sign` in a command's words, if
/// the command is exactly that program (by name or path) with those two
/// words first: `None` for anything else (an assignment before it, a
/// global flag, a wrapper), which then gets no approval.
pub fn sign_words(words: &[String]) -> Option<&[String]> {
    let prog = words.first()?;
    let name = Path::new(prog).file_name()?.to_str()?;
    (name == "telchar" && words.get(1)? == "headless" && words.get(2)? == "sign")
        .then(|| &words[3..])
}

/// Whether these arguments ask for `--preview` as a flag (not as an
/// option's value or after `--`), reading only the options: every other
/// argument may be anything, so a spelling with its quotes removed (the
/// shell tool checks those too) reads the same. An unknown option is no.
pub fn previews(words: &[String]) -> bool {
    const VALUED: &[&str] = &[
        "--repo",
        "--worktrees",
        "--branch",
        "--base",
        "--forbid",
        "--name",
        "--email",
        "--key",
        "--gnupghome",
        "--gpg-program",
        "-m",
        "--message",
        "--message-file",
    ];
    let mut it = words.iter();
    let mut found = false;
    while let Some(w) = it.next() {
        if w == "--" {
            break;
        }
        if !w.starts_with('-') || w == "-" {
            continue;
        }
        let flag = w.split_once('=').map_or(w.as_str(), |(f, _)| f);
        if VALUED.contains(&flag) {
            if !w.contains('=') || !w.starts_with("--") {
                it.next();
            }
        } else if w == "--preview" {
            found = true;
        } else if !matches!(w.as_str(), "--keep" | "--yes-forbidden") {
            return false;
        }
    }
    found
}

// ---------------------------------------------------------------------------
// The plan
// ---------------------------------------------------------------------------

/// What to sign and how.
#[derive(Debug, Clone)]
pub struct Request {
    pub repo: PathBuf,
    pub worktrees: PathBuf,
    pub branch: Option<String>,
    pub base: Option<String>,
    pub mode: Mode,
    pub forbidden: Vec<String>,
    /// Go on despite scan hits (`--yes-forbidden`).
    pub yes_forbidden: bool,
    pub profile: Profile,
    /// The squash message given (`-m` or `--message-file`), as written.
    pub message: Option<Vec<u8>>,
    /// A person is at a terminal: the squash message may come from the
    /// editor, and the confirmation is theirs. Otherwise the message must
    /// be given, and only an approval bound to the plan signs.
    pub interactive: bool,
    /// The agent's folder and this repository's name in its list, when
    /// it's one of an agent's (D110): a worktree a running request holds
    /// is reported, not signed.
    pub held: Option<(crate::agents::Layout, String)>,
}

/// What a run would do, worked out without changing anything: the
/// branches, the scan, the exact messages, the text a person approves,
/// and its hash, which an approval is bound to.
#[derive(Debug, Clone)]
pub struct Plan {
    pub repo: PathBuf,
    pub works: Vec<Work>,
    pub hits: Vec<Hit>,
    /// For each ready branch (in order), the message its one commit gets
    /// (squash, when given), sign-off included; `None` otherwise.
    pub messages: Vec<Option<Vec<u8>>>,
    /// What the person approves.
    pub preview: String,
    /// SHA-256 of everything the run depends on (see [`plan`]).
    pub hash: String,
}

impl Plan {
    pub fn ready(&self) -> Vec<&Work> {
        self.works.iter().filter(|w| w.ready()).collect()
    }

    /// Whether the scan stops it.
    pub fn blocked(&self, req: &Request) -> bool {
        !self.hits.is_empty() && !req.yes_forbidden
    }
}

/// Work out the plan for `req`, read-only: find the work, scan it, settle
/// the squash messages (a given message is cleaned, scanned and gets the
/// sign-off), and write the preview. Only git runs (hardened); never the
/// profile's gpg program, so the shell tool can preview a model's command
/// safely. The hash covers the repository, the folder, the mode, the
/// base, each ready branch's base and tip, the messages, the profile and
/// the scan settings.
pub fn plan(git: &Git, req: &Request) -> Result<Plan> {
    req.profile.check()?;
    let forbidden = compile_forbidden(&req.forbidden)?;
    let repo = req
        .repo
        .canonicalize()
        .with_context(|| format!("no repository at {}", req.repo.display()))?;
    let mut works = find_work(
        git,
        &repo,
        &req.worktrees,
        req.branch.as_deref(),
        req.base.as_deref(),
    )?;
    // A worktree a running request still works in is reported, not
    // signed (D110).
    if let Some((layout, name)) = &req.held {
        for w in works.iter_mut() {
            if w.skip.is_none() && held_by_request(layout, name, w) {
                w.skip = Some(Skip::InUse);
            }
        }
    }
    let ready: Vec<&Work> = works.iter().filter(|w| w.ready()).collect();
    let mut hits = Vec::new();
    let mut summaries = Vec::new();
    for w in &ready {
        summaries.push(summary(git, &repo, w)?);
        hits.extend(scan_work(git, &repo, w, &forbidden)?);
    }
    let p = &req.profile;
    let mut messages = Vec::new();
    for w in &ready {
        let msg = match (req.mode, &req.message) {
            (Mode::Squash, Some(m)) => {
                if ready.len() > 1 {
                    bail!("one message can't be every branch's: name the branch to sign");
                }
                let cleaned = clean_message(m);
                if cleaned.is_empty() {
                    bail!("the message for {} is empty: nothing was changed", w.name());
                }
                hits.extend(scan_message("message", &cleaned, &forbidden));
                let so = w.commits.iter().any(|c| has_signoff(&c.message));
                let line = p.signoff();
                Some(rewrite_signoff(&cleaned, so.then_some(line.as_str())))
            }
            (Mode::Squash, None) if !req.interactive => bail!(
                "with no terminal, the squash message must be given: --message-file FILE or -m MESSAGE (or --keep)"
            ),
            _ => None,
        };
        messages.push(msg);
    }
    // The preview.
    let mut s = String::from("Signing plan: approving signs exactly this.\n");
    s.push_str(&format!(
        "Repository {}, worktrees in {}\n",
        repo.display(),
        req.worktrees.display()
    ));
    s.push_str(&format!(
        "Sign as {}, key {}{}{}\n",
        p.ident(),
        p.key,
        p.gnupghome
            .as_ref()
            .map(|h| format!(", GPG home {}", h.display()))
            .unwrap_or_default(),
        p.program
            .as_ref()
            .map(|g| format!(", gpg program {}", g.display()))
            .unwrap_or_default(),
    ));
    s.push_str(match req.mode {
        Mode::Squash => "Each branch becomes one commit.\n",
        Mode::Keep => "The commits are kept as they are (author dates too).\n",
    });
    for w in &works {
        if let Some(why) = &w.skip {
            s.push_str(&format!("\n{}: not signed: {why}\n", w.name()));
        }
    }
    for ((w, sum), msg) in ready.iter().zip(&summaries).zip(&messages) {
        s.push_str(&format!(
            "\n{} ({}), {} commit{} on {} ({}):\n{sum}",
            w.name(),
            w.worktree.display(),
            w.commits.len(),
            if w.commits.len() == 1 { "" } else { "s" },
            w.base_ref,
            &w.base[..w.base.len().min(12)],
        ));
        match (req.mode, msg) {
            (Mode::Squash, Some(m)) => {
                s.push_str("The commit's message:\n");
                for l in String::from_utf8_lossy(m).lines() {
                    s.push_str(&format!("  | {l}\n"));
                }
            }
            (Mode::Squash, None) => s.push_str("The message is written in the editor.\n"),
            (Mode::Keep, _) => {}
        }
    }
    if ready.is_empty() {
        s.push_str("\nNothing to sign.\n");
    } else if hits.is_empty() {
        s.push_str("\nScan: no forbidden terms or AI attribution found.\n");
    } else {
        s.push_str("\nScan: forbidden terms or AI attribution found:\n");
        for h in &hits {
            s.push_str(&format!("  {h}\n"));
        }
        s.push_str(if req.yes_forbidden {
            "Signing goes on anyway (--yes-forbidden).\n"
        } else {
            "These stop the signing (unless --yes-forbidden).\n"
        });
    }
    // The hash.
    use sha2::Digest;
    let mut h = sha2::Sha256::new();
    let mut put = |b: &[u8]| {
        h.update((b.len() as u64).to_be_bytes());
        h.update(b);
    };
    put(b"telchar-headless-sign-plan-v1");
    put(repo.as_os_str().as_encoded_bytes());
    put(req.worktrees.as_os_str().as_encoded_bytes());
    put(req.branch.as_deref().unwrap_or("").as_bytes());
    put(match req.mode {
        Mode::Squash => b"squash",
        Mode::Keep => b"keep",
    });
    for (w, msg) in ready.iter().zip(&messages) {
        put(w.name().as_bytes());
        put(w.worktree.as_os_str().as_encoded_bytes());
        put(w.base_ref.as_bytes());
        put(w.base.as_bytes());
        put(w.tip.as_bytes());
        put(msg.as_deref().unwrap_or(b"-"));
    }
    put(p.name.as_bytes());
    put(p.email.as_bytes());
    put(p.key.as_bytes());
    put(p
        .gnupghome
        .as_deref()
        .map(|g| g.as_os_str().as_encoded_bytes())
        .unwrap_or(b""));
    put(p
        .program
        .as_deref()
        .map(|g| g.as_os_str().as_encoded_bytes())
        .unwrap_or(b""));
    for f in &req.forbidden {
        put(f.as_bytes());
    }
    put(if req.yes_forbidden { b"y" } else { b"n" });
    let hash = h
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    Ok(Plan {
        repo,
        works,
        hits,
        messages,
        preview: s,
        hash,
    })
}

// ---------------------------------------------------------------------------
// Approvals
// ---------------------------------------------------------------------------

/// The variable carrying an approval's id to the one command it is for.
pub const APPROVAL_VAR: &str = "TELCHAR_SIGN_APPROVAL";

/// Set by the shell tool on every command it runs: a command that sees it
/// is a model's, so a terminal it has isn't a person's.
pub const SHELL_TOOL_VAR: &str = "TELCHAR_SHELL_TOOL";

/// How long an approval lasts, at most (the shell tool also removes it
/// when the command ends).
pub const APPROVAL_TTL: std::time::Duration = std::time::Duration::from_secs(600);

static HEADLESS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Make this process a headless agent's (`telchar --headless`): it never
/// gives out a signing approval, so the agent can't sign its own work.
pub fn set_headless_process() {
    HEADLESS.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Whether [`set_headless_process`] was called.
pub fn headless_process() -> bool {
    HEADLESS.load(std::sync::atomic::Ordering::SeqCst)
}

/// Single-use approvals for model-run signings, each bound to a plan's
/// hash: written by Telchar's shell tool once the person approves the
/// plan in its prompt, read by the sign command it runs. They live in
/// Telchar's state folder, which the sandbox keeps commands from writing;
/// the sign command refuses them when it could write there itself (no
/// sandbox), as a model could then forge one.
#[derive(Debug, Clone)]
pub struct Approvals {
    dir: PathBuf,
}

impl Approvals {
    /// The approvals in Telchar's state folder.
    pub fn system() -> Approvals {
        // Never the real state folder from this crate's own tests.
        #[cfg(test)]
        {
            static DIR: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
            Approvals {
                dir: DIR
                    .get_or_init(|| tempfile::tempdir().unwrap())
                    .path()
                    .join("sign-approvals"),
            }
        }
        #[cfg(not(test))]
        Approvals {
            dir: crate::paths::state_dir().join("sign-approvals"),
        }
    }

    /// The approvals in `dir` (tests).
    pub fn at(dir: PathBuf) -> Approvals {
        Approvals { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Record an approval of the plan with `hash`; its id. Refused in a
    /// headless agent's process.
    pub fn mint(&self, hash: &str) -> Result<String> {
        self.mint_in(hash, headless_process())
    }

    /// [`Approvals::mint`], `headless` saying whether this is a headless
    /// agent's process.
    pub fn mint_in(&self, hash: &str, headless: bool) -> Result<String> {
        if headless {
            bail!("a headless agent can't approve a signing");
        }
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("not a plan hash");
        }
        crate::paths::private_dir(&self.dir)
            .with_context(|| format!("couldn't make {}", self.dir.display()))?;
        let id = crate::paths::random_token(24);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        let mut f = o.open(self.dir.join(&id))?;
        writeln!(f, "{hash} {}", now + APPROVAL_TTL.as_secs())?;
        Ok(id)
    }

    /// Take an approval back (the command it was for ended).
    pub fn remove(&self, id: &str) {
        if valid_id(id) {
            let _ = std::fs::remove_file(self.dir.join(id));
        }
    }

    /// Check that approval `id` is for the plan with `hash`, then use it
    /// up: once, by recording its id in the repository's git folder (the
    /// one place the sign command must be able to write). Refused: no
    /// such approval, another plan's, an expired or used one, or a store
    /// this process could write (see [`Approvals`]).
    pub fn claim(&self, git: &Git, repo: &Path, id: &str, hash: &str) -> Result<()> {
        if !valid_id(id) {
            bail!("the approval isn't one Telchar gave");
        }
        self.trusted()?;
        let file = self.dir.join(id);
        let meta = std::fs::symlink_metadata(&file)
            .map_err(|_| anyhow!("no such approval (it was used, expired or never given)"))?;
        if !meta.file_type().is_file() || !owned_by_me(&meta) {
            bail!("the approval isn't one Telchar gave");
        }
        let text = std::fs::read_to_string(&file)?;
        let mut parts = text.split_whitespace();
        let (Some(want), Some(until)) = (parts.next(), parts.next()) else {
            bail!("the approval can't be read");
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        if until.parse::<u64>().map(|u| now > u).unwrap_or(true) {
            bail!("the approval expired");
        }
        if want != hash {
            bail!(
                "the plan changed since it was approved (a branch moved, or the message, profile or arguments differ): approve it again"
            );
        }
        let common = git.text(repo, &["rev-parse", "--git-common-dir"])?;
        let common = if Path::new(&common).is_absolute() {
            PathBuf::from(common)
        } else {
            repo.join(common)
        };
        let used = common.join("telchar-sign-approvals-used");
        std::fs::create_dir_all(&used)?;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(used.join(id))
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::AlreadyExists => anyhow!("the approval was used already"),
                _ => anyhow!("couldn't use the approval up: {e}"),
            })?;
        Ok(())
    }

    /// The store is a private folder of this user that this process
    /// can't write.
    fn trusted(&self) -> Result<()> {
        let meta = std::fs::symlink_metadata(&self.dir)
            .map_err(|_| anyhow!("no approvals here (no approval was given)"))?;
        if !meta.file_type().is_dir() || !owned_by_me(&meta) {
            bail!("the approval store isn't Telchar's");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o077 != 0 {
                bail!("the approval store isn't private");
            }
        }
        let probe = self
            .dir
            .join(format!(".probe-{}", crate::paths::random_token(8)));
        if std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)
            .is_ok()
        {
            let _ = std::fs::remove_file(&probe);
            bail!(
                "this command could write the approval store itself (the sandbox is off?), so an approval in it proves nothing: run `telchar headless sign` in your own terminal"
            );
        }
        Ok(())
    }
}

fn valid_id(id: &str) -> bool {
    id.len() == 48 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(unix)]
fn owned_by_me(m: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: geteuid has no preconditions.
    m.uid() == unsafe { libc::geteuid() }
}

#[cfg(not(unix))]
fn owned_by_me(_: &std::fs::Metadata) -> bool {
    true
}

/// Whether this process runs inside a sandbox (Telchar's: a model's
/// command), so a terminal it has may be one the model made (`script`).
pub fn sandboxed() -> bool {
    #[cfg(target_os = "macos")]
    {
        extern "C" {
            fn sandbox_check(pid: libc::pid_t, operation: *const libc::c_char, kind: i32) -> i32;
        }
        // SAFETY: a null operation asks only whether the process is
        // sandboxed; getpid has no preconditions.
        unsafe { sandbox_check(libc::getpid(), std::ptr::null(), 0) != 0 }
    }
    #[cfg(target_os = "linux")]
    {
        // Telchar's sandbox marks every process in it with a seccomp
        // filter the process can't take off.
        crate::sandbox::linux::marked()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        false
    }
}

/// The profile with gpg run as `gpg --lock-never`, for a sign command in
/// the sandbox (D15, D101). GnuPG 2.4 on Linux takes its keyring's lock
/// by creating a temporary file in the GPG home's folder, which the
/// sandbox never lets a command write (it may write only `trustdb.gpg`
/// and `random_seed` there, and keeps the private keys from it); so
/// listing the key and signing failed. Signing and verifying only read
/// the keyring, so the sign command's own gpg skips the locks instead,
/// and the sandbox stays as it is for every command, this one included.
/// git takes `gpg.program` as one program, so the flag goes in a
/// two-line wrapper in a new private temporary folder, removed after.
pub struct LockFree {
    profile: Profile,
    dir: Option<PathBuf>,
}

impl LockFree {
    /// `p` as is, or (`lock_never`) through the wrapper.
    pub fn new(p: &Profile, lock_never: bool) -> Result<LockFree> {
        if !lock_never {
            return Ok(LockFree {
                profile: p.clone(),
                dir: None,
            });
        }
        let dir =
            std::env::temp_dir().join(format!("telchar-gpg-{}", crate::paths::random_token(8)));
        let mut b = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
        b.create(&dir)
            .with_context(|| format!("couldn't make {}", dir.display()))?;
        let wrapper = dir.join("gpg");
        let program = p.program().to_string_lossy().into_owned();
        // Written by a child process, so git can run it at once (#233).
        crate::paths::create_private_script(
            &wrapper,
            &format!(
                "#!/bin/sh\nexec {} --lock-never \"$@\"\n",
                sh_quote(&program)
            ),
        )?;
        let mut profile = p.clone();
        profile.program = Some(wrapper);
        Ok(LockFree {
            profile,
            dir: Some(dir),
        })
    }

    pub fn profile(&self) -> &Profile {
        &self.profile
    }
}

impl Drop for LockFree {
    fn drop(&mut self) {
        if let Some(d) = &self.dir {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

// ---------------------------------------------------------------------------
// The whole command
// ---------------------------------------------------------------------------

/// What the sign command talks to: the person running it.
pub trait Io {
    /// Show text (already safe to print is the implementer's job).
    fn say(&mut self, text: &str);
    /// Show a branch's diff (the command line pages it).
    fn show_diff(&mut self, branch: &str, diff: &[u8]);
    /// Get the go-ahead for `plan`: a person at a terminal answers, or an
    /// approval bound to the plan is used up ([`Approvals::claim`]).
    fn confirm(&mut self, question: &str, plan: &Plan) -> Result<bool>;
    /// Let the person edit a squash message.
    fn edit(&mut self, initial: &[u8]) -> Result<Vec<u8>>;
}

/// How a run ended without an error.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// No branch was ready.
    Nothing,
    /// The person said no.
    Declined,
    /// Only the plan was shown (`--preview`).
    Previewed,
    /// Signed and verified: each branch with the commands to run next.
    Signed(Vec<(String, Vec<String>)>),
}

/// The sign command: plan (find, scan, settle the messages), show it,
/// confirm, squash or keep, re-sign, verify (restoring on failure), and
/// return the commands to run next. With `preview`, only show the plan.
pub fn sign(git: &Git, req: &Request, io: &mut dyn Io, preview: bool) -> Result<Outcome> {
    sign_with(git, req, io, preview, sandboxed())
}

/// [`sign`], with `lock_never` saying whether gpg runs without taking
/// locks (see [`LockFree`]): in the sandbox.
pub fn sign_with(
    git: &Git,
    req: &Request,
    io: &mut dyn Io,
    preview: bool,
    lock_never: bool,
) -> Result<Outcome> {
    let plan = plan(git, req)?;
    io.say(&plan.preview);
    let ready = plan.ready();
    if preview {
        return Ok(Outcome::Previewed);
    }
    if ready.is_empty() {
        return Ok(Outcome::Nothing);
    }
    for w in &ready {
        io.show_diff(w.name(), &diff(git, &plan.repo, w)?);
    }
    if plan.blocked(req) {
        bail!("nothing was signed: fix these, or run again with --yes-forbidden to sign anyway")
    }
    // The profile as gpg runs here: in the sandbox, through a wrapper that
    // takes no locks. The plan (and its hash) keeps the profile as given.
    let lock_free = LockFree::new(&req.profile, lock_never)?;
    let p = lock_free.profile();
    // A key that isn't there fails now, before anyone is asked or edits.
    key_fingerprints(git, p)?;
    let names: Vec<&str> = ready.iter().map(|w| w.name()).collect();
    if !io.confirm(&format!("Sign {}?", names.join(", ")), &plan)? {
        io.say("Nothing was changed.\n");
        return Ok(Outcome::Declined);
    }
    let mut messages = plan.messages.clone();
    if req.mode == Mode::Squash && req.message.is_none() {
        let forbidden = compile_forbidden(&req.forbidden)?;
        let mut hits = Vec::new();
        messages.clear();
        for w in &ready {
            let edited = clean_message(&io.edit(&squash_message(&w.commits, w.name()))?);
            if edited.is_empty() {
                bail!("the message for {} is empty: nothing was changed", w.name());
            }
            hits.extend(scan_message("edited", &edited, &forbidden));
            messages.push(Some(edited));
        }
        stop_on_hits(io, &hits, req.yes_forbidden)?;
    }
    // Each request's worktree held while it's re-signed, so no request
    // starts in it meanwhile (D110).
    let mut holding = Vec::new();
    if let Some((layout, name)) = &req.held {
        for w in &ready {
            let Some(task) = request_task(layout, name, w) else {
                continue;
            };
            match crate::agent_requests::hold(layout, name, &task).map_err(|e| anyhow!(e))? {
                Some(h) => holding.push(h),
                None => bail!(
                    "a request started working in {} meanwhile: nothing was changed",
                    w.worktree.display()
                ),
            }
        }
    }
    let signed = sign_all(git, &plan.repo, p, &ready, req.mode, &messages)?;
    drop(holding);
    let mut out = Vec::new();
    io.say("\nSigned and verified. Nothing was pushed; when you're ready:\n");
    for (s, w) in signed.iter().zip(&ready) {
        let cmds = next_commands(&plan.repo, &s.branch, &w.base_ref);
        for c in &cmds {
            io.say(&format!("  {c}\n"));
        }
        out.push((s.branch.clone(), cmds));
    }
    Ok(Outcome::Signed(out))
}

fn stop_on_hits(io: &mut dyn Io, hits: &[Hit], go_on: bool) -> Result<()> {
    if hits.is_empty() {
        return Ok(());
    }
    io.say("\nForbidden terms or AI attribution found:\n");
    for h in hits {
        io.say(&format!("  {h}\n"));
    }
    if go_on {
        io.say("Going on anyway (--yes-forbidden).\n");
        Ok(())
    } else {
        bail!("nothing was signed: fix these, or run again with --yes-forbidden to sign anyway")
    }
}

#[cfg(test)]
#[path = "sign_work_tests.rs"]
pub(crate) mod tests;
