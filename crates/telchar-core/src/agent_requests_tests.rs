use super::*;
use crate::agents::{Answers, Layout, Repository};
use std::path::{Path, PathBuf};

/// A temp world: a home, two real git repositories (`repo-a`, `repo-b`)
/// with a commit on `main`, an agent `worker` listing both (`repo-a` the
/// default), and the agents' folder.
struct World {
    _dir: tempfile::TempDir,
    base: PathBuf,
    home: PathBuf,
    root: PathBuf,
    a: PathBuf,
    b: PathBuf,
    answers: Answers,
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = crate::git::fixture()
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["-c", "user.name=T", "-c", "user.email=t@example.invalid"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn repo(p: &Path) -> PathBuf {
    std::fs::create_dir_all(p.join("src/deep")).unwrap();
    std::fs::write(p.join("src/deep/f.txt"), "x\n").unwrap();
    git(p, &["init", "-q", "-b", "main"]);
    git(p, &["add", "-A"]);
    git(p, &["commit", "-q", "-m", "first"]);
    p.canonicalize().unwrap()
}

fn entry(name: &str, path: &Path) -> Repository {
    Repository {
        name: name.into(),
        path: path.to_path_buf(),
        leave_out: Vec::new(),
    }
}

fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let home = base.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let a = repo(&base.join("work/repo-a"));
    let b = repo(&base.join("work/repo-b"));
    let mut answers = Answers::new("worker");
    answers.add_repository(entry("repo-a", &a));
    answers.add_repository(entry("repo-b", &b));
    let root = base.join("data/agents");
    std::fs::create_dir_all(root.join("worker")).unwrap();
    World {
        _dir: dir,
        base,
        home,
        root,
        a,
        b,
        answers,
    }
}

impl World {
    fn resolve(&self, repo: Option<&str>) -> Result<Target, String> {
        resolve(
            &self.answers,
            repo,
            &self.root,
            std::slice::from_ref(&self.home),
        )
    }
    fn layout(&self) -> Layout {
        Layout::new(&self.root, "worker").unwrap()
    }
    fn open(&self, repo: Option<&str>, task: Option<&str>, body: &str) -> Result<Worktree, String> {
        let t = self.resolve(repo)?;
        open_worktree(
            &crate::sign_work::Git::new(),
            &self.layout(),
            &t,
            task,
            body,
        )
    }
}

// ---------------------------------------------------------------------------
// Which repository
// ---------------------------------------------------------------------------

#[test]
fn no_repo_is_the_default_and_a_name_matches_exactly() {
    let w = world();
    let t = w.resolve(None).unwrap();
    assert_eq!((t.repo.name.as_str(), t.by_default), ("repo-a", true));
    assert!(t.sub.as_os_str().is_empty());
    let t = w.resolve(Some("repo-b")).unwrap();
    assert_eq!((t.repo.name.as_str(), t.by_default), ("repo-b", false));
    // Not a prefix, another case, or with blanks.
    for v in ["repo", "Repo-B", "repo-b ", " repo-b", "repo-b\u{200b}"] {
        let e = w.resolve(Some(v)).unwrap_err();
        assert!(e.contains("isn't one of the repositories"), "{v:?}: {e}");
    }
}

#[test]
fn a_path_matches_an_entry_through_a_link_or_a_folder_inside_it() {
    let w = world();
    let t = w.resolve(Some(&w.b.display().to_string())).unwrap();
    assert_eq!(t.repo.name, "repo-b");
    assert!(t.sub.as_os_str().is_empty());
    // With `..` and a trailing slash.
    let v = format!("{}/src/../", w.b.display());
    assert_eq!(w.resolve(Some(&v)).unwrap().repo.name, "repo-b");
    // Through a link to it.
    let link = w.base.join("link-to-b");
    std::os::unix::fs::symlink(&w.b, &link).unwrap();
    assert_eq!(
        w.resolve(Some(&link.display().to_string()))
            .unwrap()
            .repo
            .name,
        "repo-b"
    );
    // A folder inside it: a worktree of the whole repository, starting
    // there (Q1).
    let t = w
        .resolve(Some(&w.a.join("src/deep").display().to_string()))
        .unwrap();
    assert_eq!(t.repo.name, "repo-a");
    assert_eq!(t.sub, PathBuf::from("src/deep"));
    assert!(!t.by_default);
    // A file inside it isn't a folder.
    let e = w
        .resolve(Some(&w.a.join("src/deep/f.txt").display().to_string()))
        .unwrap_err();
    assert!(e.contains("isn't a folder"), "{e}");
    // Inside its .git: refused.
    let e = w
        .resolve(Some(&w.a.join(".git/refs").display().to_string()))
        .unwrap_err();
    assert!(e.contains(".git"), "{e}");
}

#[test]
fn a_differently_cased_path_matches_on_a_disk_that_ignores_case() {
    let w = world();
    let upper = PathBuf::from(w.a.display().to_string().replace("repo-a", "REPO-A"));
    if !upper.exists() {
        // A case-sensitive disk: it's another (missing) folder.
        assert!(w.resolve(Some(&upper.display().to_string())).is_err());
        return;
    }
    assert_eq!(
        w.resolve(Some(&upper.display().to_string()))
            .unwrap()
            .repo
            .name,
        "repo-a"
    );
    let sub = upper.join("SRC");
    assert_eq!(
        w.resolve(Some(&sub.display().to_string()))
            .unwrap()
            .repo
            .name,
        "repo-a"
    );
}

/// Security: what isn't on the list, or isn't a plain name or absolute
/// path, is refused, and the refusal names the list.
#[test]
fn anything_else_is_refused_naming_the_list() {
    let w = world();
    let outside = w.base.join("work/stray");
    std::fs::create_dir_all(outside.join(".git")).unwrap();
    // A link inside a listed repository that leads out of it.
    let out_link = w.a.join("escape");
    std::os::unix::fs::symlink(&outside, &out_link).unwrap();
    let long = format!("/{}", "a".repeat(MAX_TARGET));
    let cases: Vec<String> = vec![
        outside.display().to_string(),
        out_link.display().to_string(),
        out_link.join("x").display().to_string(),
        "/".into(),
        w.home.display().to_string(),
        w.base.join("work").display().to_string(),
        "~/work/repo-a".into(),
        "~".into(),
        "work/repo-a".into(),
        "./repo-a".into(),
        "repo-a/..".into(),
        "../repo-a".into(),
        "repo-a/src".into(),
        "..".into(),
        ".".into(),
        "repo-a\nrepo-b".into(),
        "repo\u{7}-a".into(),
        long,
        String::new(),
        w.base.join("work/missing").display().to_string(),
    ];
    for v in &cases {
        let e = w.resolve(Some(v)).unwrap_err();
        let r = refusal(&w.answers, &e);
        assert!(r.starts_with("Refused: "), "{v:?}: {r}");
        assert!(
            r.ends_with("worker works in: repo-a (default), repo-b."),
            "{v:?}: {r}"
        );
    }
    // The agents' folder can't be listed, nor reached by path.
    let e = w
        .resolve(Some(&w.root.join("worker").display().to_string()))
        .unwrap_err();
    assert!(e.contains("isn't one of the repositories"), "{e}");
}

#[test]
fn an_agent_without_repositories_takes_none() {
    let w = world();
    let bare = Answers::new("solo");
    for v in [None, Some("repo-a")] {
        let e = resolve(&bare, v, &w.root, std::slice::from_ref(&w.home)).unwrap_err();
        assert!(e.contains("solo works in its own workspace"), "{e}");
        assert_eq!(refusal(&bare, &e), format!("Refused: {e}."));
    }
}

/// Security: each entry is checked again at every request, as when it
/// was added.
#[test]
fn an_entry_that_changed_since_it_was_added_is_refused() {
    let w = world();
    // `.git` replaced by a link to a git folder.
    let git_dir = w.b.join(".git");
    let moved = w.base.join("moved-git");
    std::fs::rename(&git_dir, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &git_dir).unwrap();
    let e = w.resolve(Some("repo-b")).unwrap_err();
    assert!(e.contains("repo-b") && e.contains("symlink"), "{e}");
    std::fs::remove_file(&git_dir).unwrap();
    // A `.git` file (a linked worktree's).
    std::fs::write(&git_dir, "gitdir: /elsewhere\n").unwrap();
    let e = w.resolve(Some("repo-b")).unwrap_err();
    assert!(e.contains(".git is a file"), "{e}");
    std::fs::remove_file(&git_dir).unwrap();
    std::fs::rename(&moved, &git_dir).unwrap();
    assert!(w.resolve(Some("repo-b")).is_ok());
    // The folder replaced by a link to the home folder, then to another
    // repository: its real path isn't the saved one.
    let kept = w.base.join("kept-b");
    std::fs::rename(&w.b, &kept).unwrap();
    std::os::unix::fs::symlink(&w.home, &w.b).unwrap();
    assert!(w.resolve(Some("repo-b")).is_err());
    std::fs::remove_file(&w.b).unwrap();
    std::os::unix::fs::symlink(&kept, &w.b).unwrap();
    let e = w.resolve(Some("repo-b")).unwrap_err();
    assert!(e.contains("moved or replaced by a symlink"), "{e}");
    // By path too.
    assert!(w.resolve(Some(&w.b.display().to_string())).is_err());
    // Gone.
    std::fs::remove_file(&w.b).unwrap();
    assert!(w.resolve(Some("repo-b")).is_err());
    // The default's problem refuses a request that names none.
    std::fs::rename(&w.a, w.base.join("kept-a")).unwrap();
    assert!(w.resolve(None).unwrap_err().contains("repo-a"));
}

/// Bounded property: random strings and paths for `repo` (dots, slashes,
/// links into and out of the entries, names) either resolve to a listed
/// entry (and, inside it, a real folder that is inside it), or are
/// refused; never anything else.
#[test]
fn any_repo_value_resolves_to_a_listed_entry_or_is_refused() {
    let w = world();
    let outside = w.base.join("out");
    std::fs::create_dir_all(outside.join("sub")).unwrap();
    std::os::unix::fs::symlink(&outside, w.a.join("out-link")).unwrap();
    std::os::unix::fs::symlink(&w.b, w.base.join("in-link")).unwrap();
    std::os::unix::fs::symlink(w.a.join("src"), w.b.join("cross")).unwrap();
    let parts = [
        "", ".", "..", "repo-a", "repo-b", "work", "src", "deep", ".git", "out-link", "in-link",
        "cross", "out", "sub", "~", "Repo-A", "x", "f.txt", "refs",
    ];
    let mut seed = 0x5eed_u64;
    let mut next = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) as usize
    };
    for _ in 0..600 {
        let n = next() % 6;
        let mut v = match next() % 4 {
            0 => w.base.display().to_string(),
            1 => w.base.join("work").display().to_string(),
            2 => String::new(),
            _ => "/".into(),
        };
        for _ in 0..n {
            if !v.is_empty() && !v.ends_with('/') {
                v.push('/');
            }
            v.push_str(parts[next() % parts.len()]);
        }
        match w.resolve(Some(&v)) {
            Err(e) => assert!(!e.is_empty()),
            Ok(t) => {
                assert!(w.answers.repositories.contains(&t.repo), "{v:?} gave {t:?}");
                if t.sub.as_os_str().is_empty() {
                    assert!(
                        v == t.repo.name || crate::agents::same_file(Path::new(&v), &t.repo.path),
                        "{v:?} gave {t:?}"
                    );
                } else {
                    let inside = t.repo.path.join(&t.sub);
                    assert!(inside.is_dir(), "{v:?} gave {t:?}");
                    let real = inside.canonicalize().unwrap();
                    assert!(real.starts_with(&t.repo.path), "{v:?} gave {real:?}");
                    assert!(
                        crate::agents::same_file(Path::new(&v), &inside),
                        "{v:?} gave {t:?}"
                    );
                    assert!(
                        !t.sub.components().any(|c| c.as_os_str() == ".git"),
                        "{v:?}"
                    );
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Task names
// ---------------------------------------------------------------------------

#[test]
fn task_names_come_from_the_requests_first_words() {
    assert_eq!(
        task_from("Fix the failing date test."),
        "fix-the-failing-date-test"
    );
    assert_eq!(task_from("  "), "task");
    assert_eq!(task_from("2026: bump deps"), "bump-deps");
    assert_eq!(task_from("ÄÖ ü"), "task");
    assert_eq!(task_from("../../etc/passwd"), "etc-passwd");
    let long = task_from("one two three four five six seven eight nine ten");
    assert!(
        long.len() <= TASK_MAX && agents::valid_name(&long),
        "{long}"
    );
    let one = task_from(&"x".repeat(100));
    assert_eq!(one.len(), TASK_MAX);
    // Bounded property: any body gives a valid name.
    let alphabet = ['a', 'Z', '9', ' ', '-', '.', '/', 'é', '\n', '\u{7}', '_'];
    let mut seed = 11u64;
    for _ in 0..2000 {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let len = (seed >> 33) as usize % 80;
        let body: String = (0..len)
            .map(|i| alphabet[((seed >> (i % 50)) as usize + i) % alphabet.len()])
            .collect();
        let t = task_from(&body);
        assert!(
            agents::valid_name(&t) && t.len() <= TASK_MAX,
            "{body:?} -> {t:?}"
        );
    }
    assert!(agents::valid_name(&numbered(&"a".repeat(MAX_NAME), 100)));
    assert_eq!(numbered("fix", 2), "fix-2");
}

/// Security: a task is one path component in the agent name rule.
#[test]
fn a_task_cant_leave_its_repositorys_folder() {
    for bad in [
        "..",
        ".",
        "../x",
        "a/b",
        "/abs",
        "a\\b",
        "A",
        "a b",
        "a\nb",
        "a\u{7}",
        "-a",
        "a-",
        "a--b",
        "",
        "é",
        &"a".repeat(MAX_NAME + 1),
    ] {
        assert!(check_task(bad).is_err(), "{bad:?}");
    }
    for ok in ["fix", "fix-date-2", "a1"] {
        assert!(check_task(ok).is_ok(), "{ok}");
    }
}

// ---------------------------------------------------------------------------
// Worktrees
// ---------------------------------------------------------------------------

#[test]
fn a_worktree_is_made_from_the_default_branch_named_from_the_request() {
    let w = world();
    // A commit on another branch checked out in the main checkout: the
    // worktree still starts from main.
    git(&w.a, &["checkout", "-q", "-b", "side"]);
    git(&w.a, &["commit", "-q", "--allow-empty", "-m", "side"]);
    let main = git(&w.a, &["rev-parse", "main"]);
    let wt = w.open(None, None, "Fix the date test").unwrap();
    assert_eq!(wt.task, "fix-the-date-test");
    assert_eq!(wt.branch, "worker/fix-the-date-test");
    assert_eq!(
        wt.dir,
        w.root
            .canonicalize()
            .unwrap()
            .join("worker/worktrees/repo-a/fix-the-date-test")
    );
    assert!(wt.made);
    assert_eq!(wt.base_ref, "main");
    assert_eq!(git(&wt.dir, &["rev-parse", "HEAD"]), main);
    assert_eq!(wt.start, wt.dir);
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(&wt.dir).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    // The same words again, while the first is there: `-2`.
    let wt2 = w.open(None, None, "Fix the date test").unwrap();
    assert_eq!(wt2.task, "fix-the-date-test-2");
    assert_eq!(wt2.branch, "worker/fix-the-date-test-2");
    // A branch left behind (signed, say) takes its name too.
    git(&w.b, &["branch", "worker/bump"]);
    let wt3 = w.open(Some("repo-b"), None, "bump").unwrap();
    assert_eq!(wt3.task, "bump-2");
}

#[test]
fn a_named_folder_inside_is_where_the_turn_starts() {
    let w = world();
    let sub = w.a.join("src/deep");
    let wt = w
        .open(Some(&sub.display().to_string()), None, "look")
        .unwrap();
    assert_eq!(wt.start, wt.dir.join("src/deep"));
    assert!(!wt.start_missing);
    // A folder that isn't committed isn't in the worktree: its top.
    std::fs::create_dir_all(w.a.join("scratch")).unwrap();
    let wt = w
        .open(
            Some(&w.a.join("scratch").display().to_string()),
            None,
            "look",
        )
        .unwrap();
    assert_eq!(wt.start, wt.dir);
    assert!(wt.start_missing);
}

#[test]
fn a_task_names_a_worktree_to_make_or_carry_on_in() {
    let w = world();
    let first = w.open(Some("repo-a"), Some("fix"), "anything").unwrap();
    assert_eq!((first.task.as_str(), first.made), ("fix", true));
    let dir = first.dir.clone();
    std::fs::write(dir.join("work.txt"), "w").unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "work"]);
    drop(first);
    // Carried on in, on its branch.
    let again = w.open(Some("repo-a"), Some("fix"), "more").unwrap();
    assert_eq!((again.dir.clone(), again.made), (dir.clone(), false));
    assert_eq!(again.branch, "worker/fix");
    assert!(again.dir.join("work.txt").exists());
    drop(again);
    // The same task name in another repository is another worktree.
    let other = w.open(Some("repo-b"), Some("fix"), "x").unwrap();
    assert_ne!(other.dir, dir);
    drop(other);
    // The agent's branch for a task, left with no worktree (D110's
    // confirmed departures, 2026-12-07): taken over in a new worktree, its work kept.
    let kept = git(&w.a, &["rev-parse", "HEAD"]);
    git(&w.a, &["branch", "worker/orphan"]);
    let orphan = w.open(Some("repo-a"), Some("orphan"), "x").unwrap();
    assert!(!orphan.made, "carried on in, not made");
    assert_eq!(orphan.branch, "worker/orphan");
    assert_eq!(
        git(&orphan.dir, &["symbolic-ref", "--short", "HEAD"]),
        "worker/orphan"
    );
    assert_eq!(git(&orphan.dir, &["rev-parse", "HEAD"]), kept);
    drop(orphan);
    // Checked out elsewhere (in the main checkout): git refuses, and so
    // does the request.
    git(&w.a, &["branch", "worker/busy"]);
    git(&w.a, &["checkout", "-q", "worker/busy"]);
    let e = w.open(Some("repo-a"), Some("busy"), "x").unwrap_err();
    assert!(e.contains("couldn't make the worktree"), "{e}");
    git(&w.a, &["checkout", "-q", "main"]);
}

/// A worktree a `task` names is carried on in only on the agent's own
/// branch for it, so tidying it never deletes another branch.
#[test]
fn a_task_carries_on_only_on_the_agents_own_branch() {
    let w = world();
    let wt = w.open(Some("repo-a"), Some("mine"), "x").unwrap();
    let dir = wt.dir.clone();
    drop(wt);
    // Switched to a branch of the user's (by the model, say).
    git(&dir, &["checkout", "-q", "-b", "users-branch"]);
    let e = w.open(Some("repo-a"), Some("mine"), "x").unwrap_err();
    assert!(
        e.contains("users-branch") && e.contains("worker/mine"),
        "{e}"
    );
    assert!(dir.is_dir());
    assert!(!git(&w.a, &["branch", "--list", "users-branch"]).is_empty());
}

/// Security: a `task` naming a folder that isn't this repository's
/// worktree there (another repository's, a plain folder, a link) is
/// refused.
#[test]
fn a_task_must_name_this_repositorys_own_worktree() {
    let w = world();
    let l = w.layout();
    let folder = l.repo_worktrees("repo-a");
    std::fs::create_dir_all(&folder).unwrap();
    // Another repository's worktree, put in repo-a's folder.
    git(
        &w.b,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "x",
            folder.join("foreign").to_str().unwrap(),
        ],
    );
    let e = w.open(Some("repo-a"), Some("foreign"), "x").unwrap_err();
    assert!(e.contains("another repository"), "{e}");
    // A plain folder.
    std::fs::create_dir_all(folder.join("plain")).unwrap();
    assert!(w.open(Some("repo-a"), Some("plain"), "x").is_err());
    // A link to repo-a's own main checkout.
    std::os::unix::fs::symlink(&w.a, folder.join("link")).unwrap();
    let e = w.open(Some("repo-a"), Some("link"), "x").unwrap_err();
    assert!(e.contains("link or a file"), "{e}");
    // Path traversal never gets as far as the disk.
    for bad in ["..", "../repo-b", "a/b", "."] {
        let e = w.open(Some("repo-a"), Some(bad), "x").unwrap_err();
        assert!(e.contains("can't name a worktree"), "{bad}: {e}");
    }
    // The repository's folder of worktrees replaced by a link: refused.
    std::fs::remove_dir_all(&folder).unwrap();
    std::os::unix::fs::symlink(&w.home, &folder).unwrap();
    let e = w.open(Some("repo-a"), None, "x").unwrap_err();
    assert!(e.contains("not a directory") || e.contains("unsafe"), "{e}");
}

#[test]
fn a_clean_worktree_is_removed_with_its_branch_and_one_with_work_kept() {
    let w = world();
    let g = crate::sign_work::Git::new();
    let t = w.resolve(None).unwrap();
    let wt = w.open(None, None, "nothing to do").unwrap();
    let (dir, branch) = (wt.dir.clone(), wt.branch.clone());
    assert!(locked(&g, &w.a, &dir).is_some(), "locked while it works");
    assert!(finish_worktree(&g, &t.repo, wt).unwrap());
    assert!(!dir.exists());
    assert!(git(&w.a, &["branch", "--list", &branch]).is_empty());
    // A commit: kept, and unlocked.
    let wt = w.open(None, None, "commit").unwrap();
    std::fs::write(wt.dir.join("n.txt"), "n").unwrap();
    git(&wt.dir, &["add", "-A"]);
    git(&wt.dir, &["commit", "-q", "-m", "n"]);
    let dir = wt.dir.clone();
    assert!(!finish_worktree(&g, &t.repo, wt).unwrap());
    assert!(dir.is_dir());
    assert!(locked(&g, &w.a, &dir).is_none());
    // An untracked file, or a change: kept.
    let wt = w.open(None, None, "untracked").unwrap();
    std::fs::write(wt.dir.join("u.txt"), "u").unwrap();
    assert!(!finish_worktree(&g, &t.repo, wt).unwrap());
    let wt = w.open(None, None, "changed").unwrap();
    std::fs::write(wt.dir.join("src/deep/f.txt"), "y").unwrap();
    let dir = wt.dir.clone();
    assert!(!finish_worktree(&g, &t.repo, wt).unwrap());
    assert!(dir.is_dir());
    // Swapped for a link meanwhile: left alone.
    let wt = w.open(None, None, "swapped").unwrap();
    let real = w.base.join("aside");
    std::fs::rename(&wt.dir, &real).unwrap();
    std::os::unix::fs::symlink(&real, &wt.dir).unwrap();
    assert!(!finish_worktree(&g, &t.repo, wt).unwrap());
    assert!(real.is_dir());
    // Locked by the user meanwhile: kept, and the lock stays.
    let wt = w.open(None, None, "user locks").unwrap();
    let dir = wt.dir.clone();
    drop(wt.in_use);
    git(
        &w.a,
        &[
            "worktree",
            "lock",
            "--reason",
            "mine",
            dir.to_str().unwrap(),
        ],
    );
    let wt = w.open(None, Some("user-locks"), "x").unwrap();
    assert!(!finish_worktree(&g, &t.repo, wt).unwrap());
    assert!(dir.is_dir());
    assert_eq!(locked(&g, &w.a, &dir).as_deref(), Some("mine"));
}

/// As Claude Code: a request's worktree is locked with `git worktree
/// lock` while it works, two requests may work in one worktree (it's
/// kept and locked until the last ends), and the lock goes at the end.
#[test]
fn a_worktree_is_locked_while_requests_work_in_it() {
    let w = world();
    let g = crate::sign_work::Git::new();
    let t = w.resolve(None).unwrap();
    let first = w.open(None, Some("both"), "x").unwrap();
    let dir = first.dir.clone();
    let reason = locked(&g, &w.a, &dir).unwrap();
    assert_eq!(reason, lock_reason("worker", "request"));
    assert_eq!(
        reason,
        format!("telchar worker request {}", std::process::id())
    );
    // `git worktree remove` refuses it, as Claude Code's cleanup does.
    assert!(crate::sign_work::remove_worktree(&g, &w.a, &dir).is_err());
    // A second request in it: allowed.
    let second = w.open(None, Some("both"), "y").unwrap();
    assert_eq!(second.dir, dir);
    assert_eq!(users(&dir), 2);
    // The first ends: kept (the second works there) and still locked.
    assert!(!finish_worktree(&g, &t.repo, first).unwrap());
    assert!(dir.is_dir() && locked(&g, &w.a, &dir).is_some());
    // The last ends: unlocked, and (clean) removed.
    assert!(finish_worktree(&g, &t.repo, second).unwrap());
    assert!(!dir.exists());
    assert_eq!(users(&dir), 0);
}

/// Locks an exited agent process left are released when it starts; a
/// running process's, another agent's and the user's are never touched.
#[test]
fn stale_locks_of_this_agent_are_swept_and_no_others() {
    let w = world();
    let g = crate::sign_work::Git::new();
    let mk = |name: &str| {
        let d = w.base.join("wts").join(name);
        git(
            &w.a,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                name,
                d.to_str().unwrap(),
                "main",
            ],
        );
        d.canonicalize().unwrap()
    };
    let lock = |d: &Path, r: &str| {
        git(
            &w.a,
            &["worktree", "lock", "--reason", r, d.to_str().unwrap()],
        );
    };
    // A process that has exited.
    let mut child = std::process::Command::new("/bin/sh")
        .args(["-c", "exit 0"])
        .spawn()
        .unwrap();
    let dead = child.id();
    child.wait().unwrap();
    let (stale, sign, live, other, user, bare) =
        (mk("s1"), mk("s2"), mk("s3"), mk("s4"), mk("s5"), mk("s6"));
    lock(&stale, &format!("telchar worker request {dead}"));
    lock(&sign, &format!("telchar worker sign {dead}"));
    lock(
        &live,
        &format!("telchar worker request {}", std::process::id()),
    );
    lock(&other, &format!("telchar someone request {dead}"));
    lock(&user, "keeping this one");
    git(&w.a, &["worktree", "lock", bare.to_str().unwrap()]);
    let said = sweep_locks(&g, "worker", &w.answers.repositories);
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(locked(&g, &w.a, &stale).is_none());
    assert!(locked(&g, &w.a, &sign).is_none());
    assert!(locked(&g, &w.a, &live).is_some());
    assert!(locked(&g, &w.a, &other).is_some());
    assert_eq!(locked(&g, &w.a, &user).as_deref(), Some("keeping this one"));
    assert_eq!(locked(&g, &w.a, &bare).as_deref(), Some(""));
    // Odd reasons are someone else's.
    for r in [
        "telchar worker request",
        "telchar worker request x",
        "telchar worker request -1",
        "telchar worker  request 1",
        "Telchar worker request 1",
        "telchar worker-2 request 1",
    ] {
        assert_eq!(lock_pid("worker", r), None, "{r}");
    }
}

/// Security (#240): a request writes only its own worktree and its
/// repository's `.git`, each checked to be the folder expected.
#[test]
fn a_requests_write_folders_are_its_worktree_and_its_repositorys_git() {
    let w = world();
    let t = w.resolve(Some("repo-b")).unwrap();
    let wt = w.open(Some("repo-b"), None, "w").unwrap();
    let write = write_folders(&t.repo, &wt).unwrap();
    assert_eq!(write, vec![wt.dir.clone(), w.b.join(".git")]);
    assert!(!write.iter().any(|p| p.starts_with(&w.a)), "{write:?}");
    // `.git` replaced by a link since it was checked: refused.
    let git_dir = w.b.join(".git");
    let moved = w.base.join("moved-git");
    std::fs::rename(&git_dir, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &git_dir).unwrap();
    let e = write_folders(&t.repo, &wt).unwrap_err();
    assert!(e.contains(".git"), "{e}");
    // ... and the sandbox leaves it out at a command.
    assert!(!crate::sandbox::still_folder(&git_dir));
    std::fs::remove_file(&git_dir).unwrap();
    std::fs::rename(&moved, &git_dir).unwrap();
    assert!(write_folders(&t.repo, &wt).is_ok());
}

// ---------------------------------------------------------------------------
// Sessions, notes, the bus
// ---------------------------------------------------------------------------

fn session(store: &crate::store::Store, id: &str, updated: i64, meta: &[(&str, &str)]) {
    store
        .create(&crate::store::Info {
            id: id.into(),
            directory: "/w".into(),
            title: None,
            agent: "build".into(),
            model: "m".into(),
            parent_id: None,
            created: updated,
            updated,
            usage: Default::default(),
        })
        .unwrap();
    for (k, v) in meta {
        store.set_meta(id, k, Some(v)).unwrap();
    }
}

#[test]
fn a_request_continues_its_repositorys_session() {
    let store = crate::store::Store::memory().unwrap();
    assert_eq!(
        session_for(&store, "worker", "repo-a", "t", true, &[]).unwrap(),
        None
    );
    // A migrated agent's one session: its default repository's, once.
    session(&store, "ses_old", 1, &[(AGENT_META, "worker")]);
    assert_eq!(
        session_for(&store, "worker", "repo-b", "t", false, &[]).unwrap(),
        None,
        "only the default repository adopts it"
    );
    assert_eq!(
        session_for(&store, "worker", "repo-a", "t", true, &[]).unwrap(),
        Some(("ses_old".into(), true))
    );
    store
        .set_meta("ses_old", REPO_META, Some("repo-a"))
        .unwrap();
    assert_eq!(
        session_for(&store, "worker", "repo-a", "t", true, &[]).unwrap(),
        Some(("ses_old".into(), false))
    );
    // The repository's most recent.
    session(
        &store,
        "ses_a2",
        5,
        &[
            (AGENT_META, "worker"),
            (REPO_META, "repo-a"),
            (WORKTREE_META, "repo-a/other"),
        ],
    );
    session(
        &store,
        "ses_b",
        9,
        &[(AGENT_META, "worker"), (REPO_META, "repo-b")],
    );
    session(
        &store,
        "ses_x",
        10,
        &[(AGENT_META, "someone"), (REPO_META, "repo-a")],
    );
    assert_eq!(
        session_for(&store, "worker", "repo-a", "t", true, &[]).unwrap(),
        Some(("ses_a2".into(), false))
    );
    assert_eq!(
        session_for(&store, "worker", "repo-b", "t", true, &[]).unwrap(),
        Some(("ses_b".into(), false))
    );
    // The one that last worked in the worktree a task names, first.
    store
        .set_meta("ses_old", WORKTREE_META, Some("repo-a/fix"))
        .unwrap();
    assert_eq!(
        session_for(&store, "worker", "repo-a", "fix", true, &[]).unwrap(),
        Some(("ses_old".into(), false))
    );
}

/// D110 stage 3: a session another request runs in isn't free, so a
/// second request to the same repository continues the next most recent
/// free one, or starts a new one when all are busy; the worktree's own
/// session first, if it's free; and the agent's old session is adopted
/// only when it's free.
#[test]
fn a_request_continues_a_free_session_only() {
    let store = crate::store::Store::memory().unwrap();
    let busy = |ids: &[&str]| ids.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    session(&store, "ses_old", 1, &[(AGENT_META, "worker")]);
    assert_eq!(
        session_for(&store, "worker", "repo-a", "t", true, &busy(&["ses_old"])).unwrap(),
        None,
        "the old session in use (the agent's own turn) isn't adopted"
    );
    for (id, at) in [("ses_a1", 5), ("ses_a2", 7), ("ses_a3", 9)] {
        session(
            &store,
            id,
            at,
            &[(AGENT_META, "worker"), (REPO_META, "repo-a")],
        );
    }
    store
        .set_meta("ses_a1", WORKTREE_META, Some("repo-a/fix"))
        .unwrap();
    let pick = |task: &str, b: &[&str]| {
        session_for(&store, "worker", "repo-a", task, true, &busy(b))
            .unwrap()
            .map(|(id, _)| id)
    };
    // The most recent, then the next free one as each is taken.
    assert_eq!(pick("t", &[]).as_deref(), Some("ses_a3"));
    assert_eq!(pick("t", &["ses_a3"]).as_deref(), Some("ses_a2"));
    assert_eq!(pick("t", &["ses_a3", "ses_a2"]).as_deref(), Some("ses_a1"));
    // All busy: the old unassigned session is the default repository's
    // fallback, then a new one.
    assert_eq!(
        pick("t", &["ses_a3", "ses_a2", "ses_a1"]).as_deref(),
        Some("ses_old")
    );
    assert_eq!(pick("t", &["ses_a3", "ses_a2", "ses_a1", "ses_old"]), None);
    // The worktree's own session first, if free; else the most recent free.
    assert_eq!(pick("fix", &[]).as_deref(), Some("ses_a1"));
    assert_eq!(pick("fix", &["ses_a1"]).as_deref(), Some("ses_a3"));
    // Another repository's never, busy or not.
    assert_eq!(
        session_for(&store, "worker", "repo-b", "t", false, &busy(&[])).unwrap(),
        None
    );
}

/// D110 stage 3: requests starting at once in one repository with the
/// same first words each get a worktree of their own (`-2`, `-3` …),
/// never one name twice; a handful of threads, no more.
#[test]
fn requests_starting_at_once_get_worktrees_of_their_own() {
    let w = std::sync::Arc::new(world());
    let opened: Vec<Worktree> = std::thread::scope(|sc| {
        let hs: Vec<_> = (0..4)
            .map(|_| {
                let w = w.clone();
                sc.spawn(move || w.open(Some("repo-a"), None, "fix the date test").unwrap())
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let mut tasks: Vec<&str> = opened.iter().map(|o| o.task.as_str()).collect();
    tasks.sort();
    assert_eq!(tasks.len(), 4);
    tasks.dedup();
    assert_eq!(tasks.len(), 4, "a name taken twice: {tasks:?}");
    for o in &opened {
        assert!(o.made && o.dir.is_dir(), "{o:?}");
        assert_eq!(users(&o.dir), 1);
    }
    let t = w.resolve(Some("repo-a")).unwrap();
    let g = crate::sign_work::Git::new();
    for o in opened {
        let dir = o.dir.clone();
        assert!(finish_worktree(&g, &t.repo, o).unwrap());
        assert!(!dir.exists());
    }
}

/// D110 stage 3: two requests naming one task while one finishes: the
/// worktree is never removed under the one still working there.
#[test]
fn a_shared_worktree_is_kept_while_any_request_works_there() {
    let w = std::sync::Arc::new(world());
    let t = w.resolve(Some("repo-a")).unwrap();
    let g = crate::sign_work::Git::new();
    for _ in 0..5 {
        let first = w.open(Some("repo-a"), Some("both"), "x").unwrap();
        let dir = first.dir.clone();
        let (removed, second) = std::thread::scope(|sc| {
            let w2 = w.clone();
            let h = sc.spawn(move || w2.open(Some("repo-a"), Some("both"), "y"));
            let removed = finish_worktree(&g, &t.repo, first).unwrap();
            (removed, h.join().unwrap())
        });
        match second {
            // Took it before the first finished: kept for it.
            Ok(second) if !removed => {
                assert!(dir.is_dir());
                assert!(finish_worktree(&g, &t.repo, second).unwrap());
            }
            // The first removed it first: the second made it again.
            Ok(second) => {
                assert!(second.made || second.dir.is_dir());
                assert!(second.dir.is_dir());
                let _ = finish_worktree(&g, &t.repo, second).unwrap();
            }
            Err(e) => panic!("the second request was refused: {e}"),
        }
        assert!(!dir.exists());
        assert_eq!(users(&dir), 0);
    }
}

#[test]
fn the_note_and_the_frame_say_where_the_request_runs() {
    let w = world();
    let t = w.resolve(None).unwrap();
    let wt = w.open(None, None, "fix it").unwrap();
    let note = progress_note(&w.answers, &t, &wt, Some(&w.base), false);
    assert!(
        note.starts_with(
            "Working in repo-a (~/work/repo-a), worker's default; name another with repo"
        ),
        "{note}"
    );
    assert!(
        note.contains("worktree ~/data/agents/worker/worktrees/repo-a/fix-it on worker/fix-it"),
        "{note}"
    );
    // On tailbus, with no `repo` field, it says how to name one (#436).
    let note = progress_note(&w.answers, &t, &wt, Some(&w.base), true);
    assert!(
        note.starts_with(
            "Working in repo-a (~/work/repo-a), worker's default; to name another, put `repo: NAME` on the request's first line"
        ),
        "{note}"
    );
    assert!(
        note.contains("worktree ~/data/agents/worker/worktrees/repo-a/fix-it on worker/fix-it"),
        "{note}"
    );
    let t = w
        .resolve(Some(&w.b.join("src/deep").display().to_string()))
        .unwrap();
    let wt = w
        .open(Some(&w.b.join("src/deep").display().to_string()), None, "x")
        .unwrap();
    let note = progress_note(&w.answers, &t, &wt, None, false);
    assert!(
        note.starts_with(&format!("Working in repo-b ({})", w.b.display())),
        "{note}"
    );
    assert!(!note.contains("default"), "{note}");
    assert!(note.ends_with("starting in src/deep"), "{note}");
    let place = place_line(&t, &wt);
    assert!(
        place.contains("repository repo-b") && place.contains(&wt.branch),
        "{place}"
    );
    assert!(place.contains(&wt.start.display().to_string()), "{place}");
    assert!(place.starts_with(crate::bus::PLACE_MARK), "{place}");
    // A transcript rebuilt from the stored frame shows the place line at
    // the top of the body, never hidden (#144).
    let msg = crate::bus::Message {
        id: "01P".into(),
        kind: crate::bus::Kind::Request,
        from: "s1".into(),
        from_name: "lead".into(),
        to: "s2".into(),
        to_name: "worker".into(),
        reply_to: None,
        body: "bump the version".into(),
        sent: 0,
        hop: 0,
        project: String::new(),
        via: None,
        from_kind: None,
        repo: Some("repo-b".into()),
        task: Some("x".into()),
    };
    let stored = crate::bus::framed_at(&msg, Some(&place));
    assert_eq!(
        crate::bus::unframe(&stored).unwrap().body,
        format!("{place}\nbump the version")
    );
    let peers = peer_repos(&w.answers);
    assert_eq!(peers.len(), 2);
    assert!(peers[0].default && !peers[1].default);
    assert_eq!(peers[1].path, w.b.display().to_string());
}

/// D117: the stop line is fixed text: the limit, singular for one step,
/// and the follow-up to send, naming the worktree when there is one.
#[test]
fn the_step_limit_line_says_how_to_carry_on() {
    assert_eq!(
        step_limit_line(200, Some("fix-login"), None),
        "Stopped at the step limit (200 steps). Send a follow-up with task fix-login to carry on."
    );
    // Not the agent's default repository: the follow-up names it too.
    assert_eq!(
        step_limit_line(200, Some("fix-login"), Some("lib")),
        "Stopped at the step limit (200 steps). Send a follow-up with task fix-login and repo lib to carry on."
    );
    assert_eq!(
        step_limit_line(200, None, None),
        "Stopped at the step limit (200 steps). Send a follow-up to carry on."
    );
    assert_eq!(
        step_limit_line(1, None, None),
        "Stopped at the step limit (1 step). Send a follow-up to carry on."
    );
}
