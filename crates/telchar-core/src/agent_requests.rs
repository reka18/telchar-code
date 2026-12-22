//! A headless agent's requests in its repositories (D110, stage 2).
//!
//! Before any turn, a request's `repo` is resolved against the agent's
//! list ([`resolve`]): a name matches exactly; a path is canonicalized and
//! must be an entry (by device and inode) or a folder inside one; the entry
//! is then checked again as when it was added ([`agents::check_entry`]).
//! A refusal ([`refusal`]) starts nothing.
//!
//! Each request then works in a worktree Telchar makes for it
//! ([`open_worktree`]) under `agents/NAME/worktrees/<repo>/<task>`, on a
//! new branch `NAME/<task>` from the repository's default branch, or one a
//! `task` names again. While a request runs, its worktree is locked with
//! `git worktree lock` ([`InUse`]), as Claude Code locks a background
//! session's, so `telchar headless sign` and cleanup leave it alone; locks
//! an exited agent left are swept when it starts ([`sweep_locks`]). When
//! the turn ends, a worktree with no changes and no commits of its own is
//! removed with its branch ([`finish_worktree`]), unless another request
//! still works there.
//!
//! A request may write only its own worktree and its repository's `.git`
//! (plus the agent's extra write folders): [`write_folders`] checks both
//! now, and the sandbox checks them again at every command
//! ([`crate::sandbox::Settings::checked`]).
//!
//! Sessions are per repository ([`session_for`]): the repository's most
//! recent session (the one that last worked in the worktree a `task`
//! names, first), else a migrated agent's one session, else a new one.

use crate::agents::{self, Answers, Layout, Repository};
use crate::bus::protocol::{PeerRepo, MAX_NAME, MAX_TARGET};
use crate::sign_work::Git;
use std::path::{Component, Path, PathBuf};

/// The session meta key a headless agent's sessions are kept under: its
/// name (D91, D101).
pub const AGENT_META: &str = "tailbus_agent";
/// The session meta key naming the repository a session works in (D110).
pub const REPO_META: &str = "headless_repo";
/// The session meta key naming the worktree a session last worked in, as
/// `<repo>/<task>` (D110).
pub const WORKTREE_META: &str = "headless_worktree";
/// The session meta key on the session whose id an agent with
/// repositories is on the bus as, so its id stays the same across
/// restarts (messages waiting for it are kept under it).
pub const BUS_META: &str = "headless_bus";
/// The longest task name made from a request's words.
pub const TASK_MAX: usize = 32;

/// Which repository a request works in, and where in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub repo: Repository,
    /// The folder inside the repository the request named (relative, plain
    /// components only); empty for its top folder.
    pub sub: PathBuf,
    /// No `repo` was given: the agent's default.
    pub by_default: bool,
}

/// The agent's repositories' names, the default marked:
/// `repo-a (default), repo-b`.
pub fn listed(a: &Answers) -> String {
    a.repositories
        .iter()
        .map(|r| {
            if a.default_repository.as_deref() == Some(r.name.as_str()) {
                format!("{} (default)", r.name)
            } else {
                r.name.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// What a refused request is answered: `Refused: …` with the reason and
/// the list of names.
pub fn refusal(a: &Answers, why: &str) -> String {
    let why = why.trim_end_matches('.');
    if a.repositories.is_empty() {
        format!("Refused: {why}.")
    } else {
        format!("Refused: {why}. {} works in: {}.", a.name, listed(a))
    }
}

/// The repository (and folder in it) a request's `repo` names, checked
/// before any turn: none means the default; a name matches an entry
/// exactly; an absolute path must be an entry's folder (by device and
/// inode, so also through a symlink or in another case on a disk that
/// ignores it) or a folder inside one, judged on its canonical path (a
/// symlink inside a repository that leads out of it isn't inside). A `~/`
/// or relative path is refused: the sender resolves those. The entry is
/// then checked again ([`agents::check_entry`]). `Err` says why, without
/// the list ([`refusal`] adds it).
pub fn resolve(
    a: &Answers,
    repo: Option<&str>,
    root: &Path,
    homes: &[PathBuf],
) -> Result<Target, String> {
    if a.repositories.is_empty() {
        return Err(format!(
            "{} works in its own workspace and takes no repository",
            a.name
        ));
    }
    let (entry, sub, by_default) = match repo {
        None => (
            a.default_repo()
                .ok_or_else(|| format!("{} has no default repository", a.name))?,
            PathBuf::new(),
            true,
        ),
        Some(v) => {
            if v.is_empty() {
                return Err("the repository named is empty".into());
            }
            if v.len() > MAX_TARGET {
                return Err(format!(
                    "the repository named is {} bytes long; the most is {MAX_TARGET}",
                    v.len()
                ));
            }
            if v.chars().any(char::is_control) {
                return Err("the repository named has a control character".into());
            }
            if let Some(r) = a.repo(v) {
                (r, PathBuf::new(), false)
            } else if v.starts_with('~') {
                return Err(format!(
                    "{v:?} starts with ~, which the sending session should have expanded: name a repository, or give its absolute path"
                ));
            } else if !Path::new(v).is_absolute() {
                return Err(format!(
                    "{v:?} isn't one of the repositories' names, nor an absolute path"
                ));
            } else {
                let (r, sub) = by_path(a, Path::new(v))?;
                (r, sub, false)
            }
        }
    };
    agents::check_entry(entry, root, homes)?;
    Ok(Target {
        repo: entry.clone(),
        sub,
        by_default,
    })
}

/// The entry `path` (absolute) is, or is inside, and the folder inside it.
fn by_path<'a>(a: &'a Answers, path: &Path) -> Result<(&'a Repository, PathBuf), String> {
    let real = path.canonicalize().map_err(|e| {
        format!(
            "{} isn't one of the repositories, nor a folder inside one ({e})",
            path.display()
        )
    })?;
    for r in &a.repositories {
        for anc in real.ancestors() {
            if anc != r.path && !agents::same_file(anc, &r.path) {
                continue;
            }
            let sub = real
                .strip_prefix(anc)
                .unwrap_or(Path::new(""))
                .to_path_buf();
            if !sub.as_os_str().is_empty() {
                if !real.is_dir() {
                    return Err(format!("{} isn't a folder", path.display()));
                }
                if sub.components().any(|c| match c {
                    Component::Normal(n) => n.eq_ignore_ascii_case(".git"),
                    _ => true,
                }) {
                    return Err(format!(
                        "{} is inside {}'s .git, which isn't a folder to work in",
                        path.display(),
                        r.name
                    ));
                }
            }
            return Ok((r, sub));
        }
    }
    Err(format!(
        "{} isn't one of the repositories, nor a folder inside one",
        path.display()
    ))
}

/// Whether `task` can name a worktree: the agent name rule, so it's one
/// path component (no `/`, `.`, `..`, blanks or control characters).
pub fn check_task(task: &str) -> Result<(), String> {
    if agents::valid_name(task) {
        Ok(())
    } else {
        Err(format!(
            "{:?} can't name a worktree: use lowercase letters, digits and single dashes, starting with a letter (at most {MAX_NAME} characters)",
            task.chars().take(80).collect::<String>()
        ))
    }
}

/// A worktree's name made from a request's first words: lowercase words
/// joined by dashes, at most [`TASK_MAX`] characters; `task` when nothing
/// is left.
pub fn task_from(body: &str) -> String {
    let mut out = String::new();
    for word in body
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        let w = word.to_ascii_lowercase();
        let extra = if out.is_empty() { w.len() } else { w.len() + 1 };
        if out.len() + extra > TASK_MAX {
            if out.is_empty() {
                out = w.chars().take(TASK_MAX).collect();
            }
            break;
        }
        if !out.is_empty() {
            out.push('-');
        }
        out.push_str(&w);
    }
    let out = out
        .trim_start_matches(|c: char| c.is_ascii_digit() || c == '-')
        .to_string();
    if agents::valid_name(&out) {
        out
    } else {
        "task".into()
    }
}

/// `stem` with `-n` added, cut to fit a name.
fn numbered(stem: &str, n: usize) -> String {
    let suffix = format!("-{n}");
    let keep = stem.len().min(MAX_NAME - suffix.len());
    format!("{}{suffix}", stem[..keep].trim_end_matches('-'))
}

// ---------------------------------------------------------------------------
// Worktree locks, as Claude Code keeps them: `git worktree lock` while a
// request works in a worktree, so cleanup and `git worktree remove`
// refuse it; stale locks of exited processes swept on start, never one
// the user set.
// ---------------------------------------------------------------------------

/// The reason on a lock Telchar takes for agent `agent` (`what`: `request`
/// or `sign`), naming this process.
pub fn lock_reason(agent: &str, what: &str) -> String {
    format!("telchar {agent} {what} {}", std::process::id())
}

/// The process id a lock of agent `agent` names, when its reason is one of
/// Telchar's for that agent ([`lock_reason`]).
fn lock_pid(agent: &str, reason: &str) -> Option<i32> {
    let rest = reason.strip_prefix(&format!("telchar {agent} "))?;
    let pid = rest
        .strip_prefix("request ")
        .or_else(|| rest.strip_prefix("sign "))?;
    pid.parse().ok().filter(|p: &i32| *p > 0)
}

/// Every locked worktree of `repo`, with its lock's reason (empty when it
/// has none), from `git worktree list --porcelain`.
pub fn locks(git: &Git, repo: &Path) -> Vec<(PathBuf, String)> {
    let Ok(raw) = git.out(repo, &["worktree", "list", "--porcelain", "-z"]) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut path: Option<PathBuf> = None;
    for field in raw.split(|&b| b == 0) {
        let f = String::from_utf8_lossy(field);
        if let Some(p) = f.strip_prefix("worktree ") {
            path = Some(PathBuf::from(p));
        } else if f == "locked" || f.starts_with("locked ") {
            if let Some(p) = &path {
                let reason = f.strip_prefix("locked").unwrap_or("").trim_start();
                out.push((p.clone(), reason.to_string()));
            }
        } else if f.is_empty() {
            path = None;
        }
    }
    out
}

/// The reason worktree `dir` of `repo` is locked, if it is.
pub fn locked(git: &Git, repo: &Path, dir: &Path) -> Option<String> {
    locks(git, repo)
        .into_iter()
        .find(|(p, _)| p == dir || agents::same_file(p, dir))
        .map(|(_, r)| r)
}

/// Whether process `pid` is running.
#[cfg(unix)]
fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    let r = unsafe { libc::kill(pid, 0) };
    r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(not(unix))]
fn alive(_pid: i32) -> bool {
    true
}

/// Release the locks agent `agent`'s exited processes left on worktrees
/// of `repos` (the agent starting again after a crash, say). Locks of a
/// running process, of anything else, and the user's own are left alone.
/// A line for each one released.
pub fn sweep_locks(git: &Git, agent: &str, repos: &[Repository]) -> Vec<String> {
    let mut said = Vec::new();
    for r in repos {
        for (dir, reason) in locks(git, &r.path) {
            let Some(pid) = lock_pid(agent, &reason) else {
                continue;
            };
            if alive(pid) {
                continue;
            }
            let d = dir.to_string_lossy();
            if git.out(&r.path, &["worktree", "unlock", "--", &d]).is_ok() {
                said.push(format!("released the stale lock on {d} ({reason})"));
            }
        }
    }
    said
}

/// A `git worktree lock` this process took, released when dropped (when
/// it's still the one it took).
#[derive(Debug)]
pub struct WorktreeLock {
    git: Git,
    repo: PathBuf,
    dir: PathBuf,
    reason: String,
}

impl Drop for WorktreeLock {
    fn drop(&mut self) {
        if locked(&self.git, &self.repo, &self.dir).as_deref() == Some(self.reason.as_str()) {
            let d = self.dir.to_string_lossy();
            let _ = self.git.out(&self.repo, &["worktree", "unlock", "--", &d]);
        }
    }
}

/// Lock worktree `dir` of `repo` with `reason`: `Ok(None)` when it's
/// locked already (by a request, `sign` or the user).
pub fn lock_worktree(
    git: &Git,
    repo: &Path,
    dir: &Path,
    reason: &str,
) -> Result<Option<WorktreeLock>, String> {
    let d = dir.to_string_lossy();
    match git.out(repo, &["worktree", "lock", "--reason", reason, "--", &d]) {
        Ok(_) => Ok(Some(WorktreeLock {
            git: git.clone(),
            repo: repo.to_path_buf(),
            dir: dir.to_path_buf(),
            reason: reason.to_string(),
        })),
        Err(e) => match locked(git, repo, dir) {
            Some(_) => Ok(None),
            None => Err(format!("couldn't lock the worktree {d}: {e:#}")),
        },
    }
}

/// The requests of this process working in each worktree, and the lock
/// the first of them took.
static USERS: std::sync::Mutex<Vec<(PathBuf, usize, Option<WorktreeLock>)>> =
    std::sync::Mutex::new(Vec::new());

fn users_lock() -> std::sync::MutexGuard<'static, Vec<(PathBuf, usize, Option<WorktreeLock>)>> {
    USERS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Held while this process makes, takes or tidies a worktree (D110 stage
/// 3): two requests starting at once can't both pick the same new name,
/// and one can't take a worktree another is removing.
static WORKTREES: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn worktrees_lock() -> std::sync::MutexGuard<'static, ()> {
    WORKTREES.lock().unwrap_or_else(|e| e.into_inner())
}

/// How many of this process's requests work in worktree `dir`.
pub fn users(dir: &Path) -> usize {
    users_lock()
        .iter()
        .find(|(d, _, _)| d == dir)
        .map_or(0, |(_, n, _)| *n)
}

/// A request working in a worktree: the worktree is locked (`git worktree
/// lock`) while any request of this process works there, and unlocked
/// when the last one ends. Two requests may work in one worktree, as two
/// Claude Code sessions may.
#[derive(Debug)]
pub struct InUse {
    dir: PathBuf,
}

impl InUse {
    /// Start working in worktree `dir` of `repo` for agent `agent`.
    pub fn take(git: &Git, repo: &Path, dir: &Path, agent: &str) -> Result<InUse, String> {
        let mut u = users_lock();
        if let Some(e) = u.iter_mut().find(|(d, _, _)| d == dir) {
            e.1 += 1;
        } else {
            // Locked already (by `sign`, or by hand): worked in all the
            // same, and kept at the end while it's locked.
            let lock = lock_worktree(git, repo, dir, &lock_reason(agent, "request"))?;
            u.push((dir.to_path_buf(), 1, lock));
        }
        Ok(InUse {
            dir: dir.to_path_buf(),
        })
    }
}

impl Drop for InUse {
    fn drop(&mut self) {
        let mut u = users_lock();
        if let Some(i) = u.iter().position(|(d, _, _)| *d == self.dir) {
            u[i].1 -= 1;
            if u[i].1 == 0 {
                // Its lock, if it took one, is released as it drops.
                let gone = u.remove(i);
                drop(u);
                drop(gone);
            }
        }
    }
}

/// The worktree a request works in.
#[derive(Debug)]
pub struct Worktree {
    pub repo: String,
    pub task: String,
    /// Its folder's real path.
    pub dir: PathBuf,
    /// Where the turn starts: the folder the request named, inside the
    /// worktree, or the worktree.
    pub start: PathBuf,
    /// The folder named isn't in the worktree (not committed), so the turn
    /// starts at its top.
    pub start_missing: bool,
    pub branch: String,
    /// The ref it was branched from, or compared with when reused: the
    /// repository's default branch.
    pub base_ref: String,
    /// Made for this request on a new branch (not one a `task` named
    /// again, nor the agent's branch for it taken over).
    pub made: bool,
    pub in_use: InUse,
}

/// Make (or, for a `task` naming one, reuse) the worktree of `t`'s
/// repository a request works in, before its turn: under
/// `worktrees/<repo>/<task>`, on a new branch `NAME/<task>` from the
/// repository's default branch (`origin/HEAD`, else `main` or `master`),
/// its folder 0700 and never through a symlink. Without `task`, the name
/// comes from `body`'s first words, with `-2`, `-3` … when taken. A reused
/// one must be a worktree of that repository there, and not in use.
pub fn open_worktree(
    git: &Git,
    layout: &Layout,
    t: &Target,
    task: Option<&str>,
    body: &str,
) -> Result<Worktree, String> {
    let repo = &t.repo;
    // One at a time in this process, from the name's choice to the
    // worktree taken.
    let _making = worktrees_lock();
    agents::private_folder(&layout.worktrees())?;
    let folder = layout.repo_worktrees(&repo.name);
    agents::private_folder(&folder)?;
    let folder = folder
        .canonicalize()
        .map_err(|e| format!("{}: {e}", folder.display()))?;
    let base_ref = crate::sign_work::default_base(git, &repo.path)
        .map_err(|e| format!("{}: {e:#}", repo.name))?;
    let base = git
        .commit_id(&repo.path, &base_ref)
        .ok_or_else(|| format!("{}: its default branch {base_ref} has no commit", repo.name))?;
    let branch_of = |task: &str| format!("{}/{task}", layout.name);
    let branch_taken = |b: &str| {
        git.commit_id(&repo.path, &format!("refs/heads/{b}"))
            .is_some()
    };
    let (task, dir, branch, made) = match task {
        Some(task) => {
            check_task(task)?;
            let dir = folder.join(task);
            match std::fs::symlink_metadata(&dir) {
                Ok(m) if m.is_dir() && !m.file_type().is_symlink() => {
                    let branch = reusable(git, repo, &dir, &branch_of(task))?;
                    (task.to_string(), dir, branch, false)
                }
                Ok(_) => {
                    return Err(format!(
                        "{} isn't a worktree's folder: it's a link or a file",
                        dir.display()
                    ))
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    // The agent's branch for the task, left without a
                    // worktree (signed, say): carried on in a new one.
                    let branch = branch_of(task);
                    let made = !branch_taken(&branch);
                    let from = if made { Some(base.as_str()) } else { None };
                    make(git, repo, &dir, &branch, from)?;
                    (task.to_string(), dir, branch, made)
                }
                Err(e) => return Err(format!("{}: {e}", dir.display())),
            }
        }
        None => {
            let stem = task_from(body);
            let mut found = None;
            for n in 1..=100 {
                let task = if n == 1 {
                    stem.clone()
                } else {
                    numbered(&stem, n)
                };
                let dir = folder.join(&task);
                let branch = branch_of(&task);
                if std::fs::symlink_metadata(&dir).is_ok() || branch_taken(&branch) {
                    continue;
                }
                found = Some((task, dir, branch));
                break;
            }
            let (task, dir, branch) = found.ok_or_else(|| {
                format!(
                    "every worktree name from {stem} to {} is taken in {}",
                    numbered(&stem, 100),
                    repo.name
                )
            })?;
            make(git, repo, &dir, &branch, Some(&base))?;
            (task, dir, branch, true)
        }
    };
    let in_use = InUse::take(git, &repo.path, &dir, &layout.name)?;
    let (start, start_missing) = start_in(&dir, &t.sub);
    Ok(Worktree {
        repo: repo.name.clone(),
        task,
        dir,
        start,
        start_missing,
        branch,
        base_ref,
        made,
        in_use,
    })
}

/// `git worktree add -b BRANCH DIR BASE` in `repo` (with no `base`, on
/// the existing `BRANCH`), then check the folder git made: a real folder
/// at `dir`, made private.
fn make(
    git: &Git,
    repo: &Repository,
    dir: &Path,
    branch: &str,
    base: Option<&str>,
) -> Result<(), String> {
    let d = dir.to_string_lossy();
    let args: Vec<&str> = match base {
        Some(base) => vec!["worktree", "add", "-q", "-b", branch, "--", &d, base],
        None => vec!["worktree", "add", "-q", "--", &d, branch],
    };
    git.out(&repo.path, &args)
        .map_err(|e| format!("couldn't make the worktree {d}: {e:#}"))?;
    if !crate::sandbox::still_folder(dir) {
        return Err(format!(
            "{d} isn't the folder git was asked to make: refusing it"
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("{d}: {e}"))?;
    }
    Ok(())
}

/// Whether `dir` is a worktree of `repo` that a request may carry on in:
/// its top folder, with `repo`'s git folder, on the branch `want` (the
/// agent's `NAME/<task>`). The branch.
fn reusable(git: &Git, repo: &Repository, dir: &Path, want: &str) -> Result<String, String> {
    let not = |why: &str| {
        format!(
            "{} isn't a worktree of {} to carry on in: {why}",
            dir.display(),
            repo.name
        )
    };
    let top = git
        .text(dir, &["rev-parse", "--show-toplevel"])
        .map_err(|_| not("it isn't a git checkout"))?;
    if !agents::same_file(Path::new(&top), dir) {
        return Err(not("it's a folder inside another checkout"));
    }
    let common = git
        .text(
            dir,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )
        .map_err(|_| not("git can't read it"))?;
    if !agents::same_file(Path::new(&common), &repo.path.join(".git")) {
        return Err(not("it belongs to another repository"));
    }
    let branch = git
        .text(dir, &["symbolic-ref", "-q", "--short", "HEAD"])
        .ok()
        .filter(|b| !b.is_empty())
        .ok_or_else(|| not("no branch is checked out"))?;
    // Only the agent's own branch for it, so tidying it never deletes
    // another branch.
    if branch != want {
        return Err(not(&format!("it's on {branch}, not {want}")));
    }
    Ok(branch)
}

/// Where in worktree `dir` a turn starts for folder `sub` of its
/// repository: there when the worktree has it as a real folder, else the
/// worktree's top (and `true`).
fn start_in(dir: &Path, sub: &Path) -> (PathBuf, bool) {
    if sub.as_os_str().is_empty() {
        return (dir.to_path_buf(), false);
    }
    let p = dir.join(sub);
    match p.canonicalize() {
        Ok(real) if real == p && real.is_dir() => (real, false),
        _ => (dir.to_path_buf(), true),
    }
}

/// After the turn: a worktree with no changes (tracked or untracked) and no
/// commits beyond its base ref is removed with its branch, as Claude Code
/// removes a clean worktree; one with work stays for `telchar headless
/// sign`, as does one another request still works in, or that's locked.
/// Whether it was removed.
pub fn finish_worktree(git: &Git, repo: &Repository, wt: Worktree) -> Result<bool, String> {
    let Worktree {
        dir,
        branch,
        base_ref,
        in_use,
        ..
    } = wt;
    // Nothing takes it while it's looked at and removed.
    let _tidying = worktrees_lock();
    // This request is done there; kept while another one still works in
    // it, or it's locked (by another, by `sign`, or by hand).
    drop(in_use);
    if users(&dir) > 0 || locked(git, &repo.path, &dir).is_some() {
        return Ok(false);
    }
    if !crate::sandbox::still_folder(&dir) {
        return Ok(false);
    }
    let status = git
        .out(
            &dir,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                crate::git::SUBMODULE_SAFETY,
            ],
        )
        .map_err(|e| format!("{e:#}"))?;
    if !status.is_empty() {
        return Ok(false);
    }
    let range = format!("{base_ref}..refs/heads/{branch}");
    let ahead = git
        .text(&repo.path, &["rev-list", "--count", &range])
        .map_err(|e| format!("{e:#}"))?;
    if ahead.trim() != "0" {
        return Ok(false);
    }
    let d = dir.to_string_lossy();
    git.out(&repo.path, &["worktree", "remove", &d])
        .map_err(|e| format!("{e:#}"))?;
    git.out(&repo.path, &["branch", "-D", &branch])
        .map_err(|e| format!("{e:#}"))?;
    Ok(true)
}

/// The folders a request in worktree `wt` of `repo` may write, beyond the
/// agent's own: the worktree, and the repository's `.git` (which its
/// commits write), each checked now to be the folder expected (a real
/// folder, not a link, at its real path). The sandbox checks them again
/// at each command.
pub fn write_folders(repo: &Repository, wt: &Worktree) -> Result<Vec<PathBuf>, String> {
    let git = repo.path.join(".git");
    for (what, p) in [("the worktree", &wt.dir), ("the repository's .git", &git)] {
        if !crate::sandbox::still_folder(p) {
            return Err(format!(
                "{what} {} isn't the folder that was checked any more",
                p.display()
            ));
        }
    }
    Ok(vec![wt.dir.clone(), git])
}

/// The session a request for repository `repo` (in worktree `task`)
/// continues: of the sessions not in `busy` (those other requests run in
/// now, as Claude Code's `--continue` takes a free one, D110 stage 3), the
/// one that last worked in that worktree, else the repository's most
/// recent; else, with `adopt` (the agent's default repository), the
/// agent's session from before it had repositories, which is then this
/// repository's. `None`: a new one, as when every one of them is busy. The
/// `bool` says it was adopted.
pub fn session_for(
    store: &crate::store::Store,
    agent: &str,
    repo: &str,
    task: &str,
    adopt: bool,
    busy: &[String],
) -> anyhow::Result<Option<(String, bool)>> {
    let worktree = format!("{repo}/{task}");
    for with in [
        &[
            (AGENT_META, agent),
            (REPO_META, repo),
            (WORKTREE_META, worktree.as_str()),
        ][..],
        &[(AGENT_META, agent), (REPO_META, repo)][..],
    ] {
        if let Some(id) = store.latest_matching_except(with, &[], busy)? {
            return Ok(Some((id, false)));
        }
    }
    if adopt {
        if let Some(id) =
            store.latest_matching_except(&[(AGENT_META, agent)], &[REPO_META], busy)?
        {
            return Ok(Some((id, true)));
        }
    }
    Ok(None)
}

/// The agent's repositories as its member lists them on the bus.
pub fn peer_repos(a: &Answers) -> Vec<PeerRepo> {
    a.repositories
        .iter()
        .map(|r| PeerRepo {
            name: r.name.clone(),
            path: r.path.display().to_string(),
            default: a.default_repository.as_deref() == Some(r.name.as_str()),
        })
        .collect()
}

/// `p` with `home` shown as `~`.
pub fn shown(p: &Path, home: Option<&Path>) -> String {
    match home.and_then(|h| p.strip_prefix(h).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~/{}", rest.display()),
        None => p.display().to_string(),
    }
}

/// The progress note a request's sender gets first: the repository (and
/// that it's the default), the worktree and its branch, and the folder it
/// starts in. A tailbus request run in the default is told how to name
/// another in its body ([`crate::tailbus_peer::HOW_TO_NAME`], #436), since
/// tailbus has no `repo` field.
pub fn progress_note(
    a: &Answers,
    t: &Target,
    wt: &Worktree,
    home: Option<&Path>,
    tailbus: bool,
) -> String {
    let mut s = format!("Working in {} ({})", t.repo.name, shown(&t.repo.path, home));
    if t.by_default && tailbus {
        s.push_str(&format!(
            ", {}'s default; to name another, {}",
            a.name,
            crate::tailbus_peer::HOW_TO_NAME
        ));
    } else if t.by_default {
        s.push_str(&format!(", {}'s default; name another with repo", a.name));
    }
    s.push_str(&format!(
        ", {} worktree {} on {}",
        if wt.made {
            "in a new"
        } else {
            "carrying on in the"
        },
        shown(&wt.dir, home),
        wt.branch
    ));
    if wt.start != wt.dir {
        s.push_str(&format!(", starting in {}", t.sub.display()));
    } else if wt.start_missing {
        s.push_str(&format!(
            ", starting at its top ({} isn't committed, so the worktree hasn't it)",
            t.sub.display()
        ));
    }
    s
}

/// The line Telchar writes first in the framed request: where it runs. It
/// starts with [`crate::bus::PLACE_MARK`]; the frame's instructions name
/// the first line as Telchar's, and body lines like it are escaped as a
/// precaution (#311).
pub fn place_line(t: &Target, wt: &Worktree) -> String {
    format!(
        "{} this request works in the repository {} ({}), in the worktree {} on the branch {}, starting in {}. Work and commit only there, and don't push.]",
        crate::bus::PLACE_MARK,
        t.repo.name,
        t.repo.path.display(),
        wt.dir.display(),
        wt.branch,
        wt.start.display()
    )
}

/// The first line of the answer to a request whose turn stopped at the
/// step limit `limit` (D117): fixed text, outside the model's words, saying
/// how to carry on. With repositories, the follow-up names the request's
/// worktree, `task`, and its repository, `repo`, when that isn't the
/// agent's default (or the follow-up would land in the default); an agent
/// with none (its `workspace`) has no task.
pub fn step_limit_line(limit: u32, task: Option<&str>, repo: Option<&str>) -> String {
    let steps = if limit == 1 { "step" } else { "steps" };
    let stopped = format!("Stopped at the step limit ({limit} {steps}).");
    match (task, repo) {
        (Some(t), Some(r)) => {
            format!("{stopped} Send a follow-up with task {t} and repo {r} to carry on.")
        }
        (Some(t), None) => format!("{stopped} Send a follow-up with task {t} to carry on."),
        (None, _) => format!("{stopped} Send a follow-up to carry on."),
    }
}

#[cfg(test)]
#[path = "agent_requests_tests.rs"]
mod tests;
