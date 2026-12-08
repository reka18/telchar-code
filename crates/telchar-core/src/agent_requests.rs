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
//! `task` names again. While a request runs, its worktree is held
//! ([`InUse`]), so `telchar headless sign` reports it instead of signing
//! it. When the turn ends, a worktree with no changes and no commits of
//! its own is removed with its branch ([`finish_worktree`]).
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

/// The lock file that says worktree `task` of repository `repo` is in use.
/// In the agent's own folder, which no agent can write (D101's protected
/// paths); names can't meet, as neither has `--`.
pub fn in_use_file(layout: &Layout, repo: &str, task: &str) -> PathBuf {
    layout.dir().join("in-use").join(format!("{repo}--{task}"))
}

/// A worktree held by a running request (or by `telchar headless sign`
/// while it re-signs it): released when dropped (or when the process
/// ends).
#[derive(Debug)]
pub struct InUse {
    file: std::fs::File,
    path: PathBuf,
}

impl InUse {
    /// Remove its lock file (the worktree is gone), while still holding
    /// it: anyone who opened the old file then finds it isn't the one at
    /// the path any more ([`hold`]). Released when dropped, as ever.
    pub fn remove_file(&self) {
        if same_inode(&self.file, &self.path) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn open_lock(path: &Path, create: bool) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    if create {
        o.write(true).create(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    o.open(path)
}

#[cfg(unix)]
fn try_lock(f: &std::fs::File, exclusive: bool) -> bool {
    use std::os::fd::AsRawFd;
    let op = if exclusive {
        libc::LOCK_EX
    } else {
        libc::LOCK_SH
    };
    // SAFETY: a valid descriptor; flock has no other preconditions.
    unsafe { libc::flock(f.as_raw_fd(), op | libc::LOCK_NB) == 0 }
}

#[cfg(not(unix))]
fn try_lock(_f: &std::fs::File, _exclusive: bool) -> bool {
    true
}

/// Hold worktree `task` of `repo` for a request: `None` when another
/// request (or `sign`) holds it. A moment's wait rides over [`in_use`]'s
/// probe, which takes a shared lock for an instant; a lock file removed
/// meanwhile is opened again.
pub fn hold(layout: &Layout, repo: &str, task: &str) -> Result<Option<InUse>, String> {
    let path = in_use_file(layout, repo, task);
    if let Some(dir) = path.parent() {
        agents::private_folder(dir)?;
    }
    for _ in 0..40 {
        let f = open_lock(&path, true).map_err(|e| format!("{}: {e}", path.display()))?;
        if !try_lock(&f, true) {
            std::thread::sleep(std::time::Duration::from_millis(5));
            continue;
        }
        if same_inode(&f, &path) {
            return Ok(Some(InUse { file: f, path }));
        }
    }
    Ok(None)
}

/// Whether open file `f` is still the file at `path`.
#[cfg(unix)]
fn same_inode(f: &std::fs::File, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (f.metadata(), std::fs::symlink_metadata(path)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    }
}

#[cfg(not(unix))]
fn same_inode(_f: &std::fs::File, _path: &Path) -> bool {
    true
}

/// Whether a running request (or `sign`) holds worktree `task` of `repo`.
/// It probes with a shared lock, released at once; [`hold`] waits that
/// out.
pub fn in_use(layout: &Layout, repo: &str, task: &str) -> bool {
    match open_lock(&in_use_file(layout, repo, task), false) {
        Ok(f) => !try_lock(&f, false),
        Err(_) => false,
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
    let (task, dir, branch, made, in_use) = match task {
        Some(task) => {
            check_task(task)?;
            let in_use = hold(layout, &repo.name, task)?.ok_or_else(|| {
                format!(
                    "the worktree {task} of {} is in use by another request",
                    repo.name
                )
            })?;
            let dir = folder.join(task);
            match std::fs::symlink_metadata(&dir) {
                Ok(m) if m.is_dir() && !m.file_type().is_symlink() => {
                    let branch = reusable(git, repo, &dir, &branch_of(task))?;
                    (task.to_string(), dir, branch, false, in_use)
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
                    (task.to_string(), dir, branch, made, in_use)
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
                let Some(in_use) = hold(layout, &repo.name, &task)? else {
                    continue;
                };
                found = Some((task, dir, branch, in_use));
                break;
            }
            let (task, dir, branch, in_use) = found.ok_or_else(|| {
                format!(
                    "every worktree name from {stem} to {} is taken in {}",
                    numbered(&stem, 100),
                    repo.name
                )
            })?;
            make(git, repo, &dir, &branch, Some(&base))?;
            (task, dir, branch, true, in_use)
        }
    };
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
/// sign`. Whether it was removed.
pub fn finish_worktree(git: &Git, repo: &Repository, wt: &Worktree) -> Result<bool, String> {
    if !crate::sandbox::still_folder(&wt.dir) {
        return Ok(false);
    }
    let status = git
        .out(
            &wt.dir,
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
    let range = format!("{}..refs/heads/{}", wt.base_ref, wt.branch);
    let ahead = git
        .text(&repo.path, &["rev-list", "--count", &range])
        .map_err(|e| format!("{e:#}"))?;
    if ahead.trim() != "0" {
        return Ok(false);
    }
    let d = wt.dir.to_string_lossy();
    git.out(&repo.path, &["worktree", "remove", &d])
        .map_err(|e| format!("{e:#}"))?;
    wt.in_use.remove_file();
    git.out(&repo.path, &["branch", "-D", &wt.branch])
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
/// continues: the one that last worked in that worktree, else the
/// repository's most recent; else, with `adopt` (the agent's default
/// repository), the agent's session from before it had repositories,
/// which is then this repository's. `None`: a new one. Requests run one at
/// a time (stage 2), so every session is free. The `bool` says it was
/// adopted.
pub fn session_for(
    store: &crate::store::Store,
    agent: &str,
    repo: &str,
    task: &str,
    adopt: bool,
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
        if let Some(id) = store.latest_matching(with, &[])? {
            return Ok(Some((id, false)));
        }
    }
    if adopt {
        if let Some(id) = store.latest_matching(&[(AGENT_META, agent)], &[REPO_META])? {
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
/// starts in.
pub fn progress_note(a: &Answers, t: &Target, wt: &Worktree, home: Option<&Path>) -> String {
    let mut s = format!("Working in {} ({})", t.repo.name, shown(&t.repo.path, home));
    if t.by_default {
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

/// The line Telchar writes first in the framed request: where it runs.
pub fn place_line(t: &Target, wt: &Worktree) -> String {
    format!(
        "[Telchar: this request works in the repository {} ({}), in the worktree {} on the branch {}, starting in {}. Work and commit only there, and don't push.]",
        t.repo.name,
        t.repo.path.display(),
        wt.dir.display(),
        wt.branch,
        wt.start.display()
    )
}

#[cfg(test)]
#[path = "agent_requests_tests.rs"]
mod tests;
