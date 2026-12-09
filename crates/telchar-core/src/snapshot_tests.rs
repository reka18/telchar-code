//! Undo's file checkpoints (D111): what's tracked, undo and redo, links,
//! retention, diffs, resumes and old sessions. Temporary folders only.

use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

/// A project folder and a checkpoint store in a temporary folder, with a
/// session id no other test uses (the current checkpoints are global).
struct Fx {
    _dir: tempfile::TempDir,
    root: PathBuf,
    base: PathBuf,
    s: Snapshots,
    sid: String,
    /// Each turn's start point, and whether it's visible (not undone), as
    /// a session's records would say.
    turns: std::cell::RefCell<Vec<(String, bool)>>,
    /// Each redo point, and the start it undid.
    redos: std::cell::RefCell<HashMap<String, String>>,
}

fn fx() -> Fx {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("proj");
    std::fs::create_dir_all(&root).unwrap();
    let base = dir.path().canonicalize().unwrap().join("history");
    let s = Snapshots::new(&root, &base).unwrap();
    let sid = format!(
        "t{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    );
    Fx {
        _dir: dir,
        root,
        base,
        s,
        sid,
        turns: Default::default(),
        redos: Default::default(),
    }
}

impl Fx {
    fn p(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }
    /// What a tool does: save the copy, then change the file.
    fn tool_write(&self, rel: &str, text: &str) {
        let p = self.p(rel);
        track(&self.sid, &p);
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(&p, text).unwrap();
    }
    fn tool_delete(&self, rel: &str) {
        track(&self.sid, &self.p(rel));
        std::fs::remove_file(self.p(rel)).unwrap();
    }
    /// What a shell command does: change the file, untracked.
    fn shell_write(&self, rel: &str, text: &str) {
        let p = self.p(rel);
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(p, text).unwrap();
    }
    fn read(&self, rel: &str) -> Option<String> {
        std::fs::read_to_string(self.p(rel)).ok()
    }
    /// A turn: its start point, `body`, its end point.
    fn turn(&self, body: impl FnOnce(&Fx)) -> (String, String) {
        let start = self.s.begin(&self.sid).unwrap();
        self.turns.borrow_mut().push((start.clone(), true));
        body(self);
        let end = self.s.end(&self.sid).unwrap();
        (start, end)
    }
    fn chain(&self) -> Vec<String> {
        self.turns
            .borrow()
            .iter()
            .filter(|t| t.1)
            .map(|t| t.0.clone())
            .collect()
    }
    fn show(&self, start: &str, visible: bool) {
        for t in self.turns.borrow_mut().iter_mut() {
            if t.0 == start {
                t.1 = visible;
            }
        }
    }
    fn undo(&self, start: &str) -> (Restored, String) {
        let (r, redo) = self.s.undo(&self.sid, start).unwrap();
        self.show(start, false);
        self.redos
            .borrow_mut()
            .insert(redo.clone(), start.to_string());
        (r, redo)
    }
    fn redo(&self, redo: &str) -> Restored {
        let r = self.s.redo(&self.sid, redo).unwrap();
        if let Some(start) = self.redos.borrow().get(redo) {
            self.show(start, true);
        }
        r
    }
    fn changes(&self, from: &str, to: &str) -> Vec<Change> {
        self.s.changes(&self.chain(), from, to).unwrap()
    }
    fn files(&self, from: &str, to: &str) -> Vec<FileChange> {
        self.s.files(&self.chain(), from, to).unwrap()
    }
    fn diff(&self, from: &str, to: &str) -> String {
        self.s.diff(&self.chain(), from, to).unwrap()
    }
}

fn sorted(changes: &[Change]) -> Vec<(String, char)> {
    let mut v: Vec<(String, char)> = changes.iter().map(|c| (c.path.clone(), c.status)).collect();
    v.sort();
    v
}

fn git(dir: &Path, args: &[&str]) -> bool {
    crate::git::fixture()
        .arg("-C")
        .arg(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .is_ok_and(|o| o.status.success())
}

#[test]
fn undo_and_redo_new_edited_and_deleted_files_with_no_git() {
    let f = fx();
    f.shell_write("edited.txt", "one\n");
    f.shell_write("gone/deleted.txt", "keep me\n");
    f.shell_write("same.txt", "same\n");
    let (start, end) = f.turn(|f| {
        f.tool_write("edited.txt", "two\n");
        f.tool_write("new/dir/added.txt", "added\n");
        f.tool_delete("gone/deleted.txt");
    });
    assert!(!f.root.join(".git").exists(), "no repository anywhere");
    assert_eq!(
        sorted(&f.changes(&start, &end)),
        [
            ("edited.txt".into(), 'M'),
            ("gone/deleted.txt".into(), 'D'),
            ("new/dir/added.txt".into(), 'A'),
        ]
    );
    let (r, redo) = f.undo(&start);
    assert_eq!(r.note(), None);
    assert_eq!(
        sorted(&r),
        [
            ("edited.txt".into(), 'M'),
            ("gone/deleted.txt".into(), 'D'),
            ("new/dir/added.txt".into(), 'A'),
        ]
    );
    assert_eq!(f.read("edited.txt").as_deref(), Some("one\n"));
    assert_eq!(f.read("gone/deleted.txt").as_deref(), Some("keep me\n"));
    assert!(
        !f.p("new").exists(),
        "added files and their empty folders go"
    );
    assert_eq!(f.read("same.txt").as_deref(), Some("same\n"));
    let r = f.redo(&redo);
    assert_eq!(r.len(), 3);
    assert_eq!(f.read("edited.txt").as_deref(), Some("two\n"));
    assert_eq!(f.read("new/dir/added.txt").as_deref(), Some("added\n"));
    assert!(!f.p("gone/deleted.txt").exists());
}

#[cfg(unix)]
#[test]
fn undo_puts_back_a_files_mode() {
    use std::os::unix::fs::PermissionsExt;
    let f = fx();
    f.shell_write("run.sh", "echo hi\n");
    std::fs::set_permissions(f.p("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let (start, _) = f.turn(|f| f.tool_delete("run.sh"));
    f.undo(&start);
    let mode = std::fs::metadata(f.p("run.sh"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o755);
}

#[test]
fn a_shell_only_change_is_not_undone_but_a_later_shell_change_to_a_tracked_file_is() {
    let f = fx();
    f.shell_write("tracked.txt", "v1\n");
    f.shell_write("shell.txt", "s1\n");
    let (start, _) = f.turn(|f| {
        f.tool_write("tracked.txt", "v2\n");
        // The shell then changes the tracked file again, and another.
        f.shell_write("tracked.txt", "v3 by shell\n");
        f.shell_write("shell.txt", "s2\n");
        f.shell_write("shell-new.txt", "new\n");
    });
    let (r, _) = f.undo(&start);
    assert_eq!(sorted(&r), [("tracked.txt".into(), 'M')]);
    assert_eq!(f.read("tracked.txt").as_deref(), Some("v1\n"));
    assert_eq!(f.read("shell.txt").as_deref(), Some("s2\n"));
    assert_eq!(f.read("shell-new.txt").as_deref(), Some("new\n"));
}

#[test]
fn only_the_first_copy_of_a_turn_counts_and_each_turn_undoes_its_own() {
    let f = fx();
    f.shell_write("a.txt", "a0\n");
    let (t1, _) = f.turn(|f| {
        f.tool_write("a.txt", "a1\n");
        f.tool_write("a.txt", "a1b\n");
        f.tool_write("b.txt", "b1\n");
    });
    let (t2, _) = f.turn(|f| {
        f.tool_write("a.txt", "a2\n");
        f.tool_write("c.txt", "c2\n");
    });
    f.undo(&t2);
    assert_eq!(f.read("a.txt").as_deref(), Some("a1b\n"));
    assert_eq!(f.read("b.txt").as_deref(), Some("b1\n"));
    assert!(f.read("c.txt").is_none());
    f.undo(&t1);
    assert_eq!(f.read("a.txt").as_deref(), Some("a0\n"));
    assert!(f.read("b.txt").is_none());
}

#[test]
fn a_folder_full_of_other_repositories_captures_and_undoes_without_touching_them() {
    let f = fx();
    let have_git = git(&f.root, &["--version"]);
    // Checkouts: one with a commit, one with none, one deep down with
    // none, and one whose `.git` is a file. No git call is needed for any
    // of it.
    let repos = ["checkouts/a", "checkouts/empty", "deep/er/b"];
    for (repo, commit) in repos.iter().zip([true, false, false]) {
        let d = f.p(repo);
        std::fs::create_dir_all(&d).unwrap();
        if have_git {
            assert!(git(&d, &["init", "-q"]));
            std::fs::write(d.join("x"), "x\n").unwrap();
            if commit {
                assert!(git(&d, &["add", "x"]));
                assert!(git(&d, &["commit", "-qm", "x"]));
            }
        } else {
            std::fs::create_dir_all(d.join(".git")).unwrap();
            std::fs::write(d.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
            std::fs::write(d.join("x"), "x\n").unwrap();
        }
    }
    std::fs::create_dir_all(f.p("checkouts/gitfile")).unwrap();
    std::fs::write(f.p("checkouts/gitfile/.git"), "gitdir: /nowhere\n").unwrap();
    std::fs::write(f.p("checkouts/gitfile/g"), "g\n").unwrap();
    let heads = || repos.map(|d| std::fs::read(f.p(d).join(".git/HEAD")).ok());
    let before = heads();
    f.shell_write("top.txt", "top\n");
    for _ in 0..3 {
        let (start, end) = f.turn(|f| {
            f.tool_write("top.txt", "changed\n");
            f.tool_write("added.txt", "added\n");
            // A shell command working in a nested checkout.
            f.shell_write("checkouts/a/x", "shell work\n");
        });
        assert_eq!(
            sorted(&f.changes(&start, &end)),
            [("added.txt".into(), 'A'), ("top.txt".into(), 'M')]
        );
        let (r, _) = f.undo(&start);
        assert_eq!(r.len(), 2, "{r:?}");
        assert_eq!(f.read("top.txt").as_deref(), Some("top\n"));
        assert!(f.read("added.txt").is_none());
        assert_eq!(f.read("checkouts/a/x").as_deref(), Some("shell work\n"));
        assert_eq!(f.read("checkouts/gitfile/g").as_deref(), Some("g\n"));
        assert_eq!(
            f.read("checkouts/gitfile/.git").as_deref(),
            Some("gitdir: /nowhere\n")
        );
        assert_eq!(heads(), before);
    }
}

#[cfg(unix)]
#[test]
fn symlinks_and_hard_links_are_skipped_and_counted() {
    let f = fx();
    f.shell_write("real.txt", "real\n");
    std::os::unix::fs::symlink(f.p("real.txt"), f.p("link.txt")).unwrap();
    f.shell_write("hard.txt", "hard\n");
    std::fs::hard_link(f.p("hard.txt"), f.p("hard2.txt")).unwrap();
    f.shell_write("plain.txt", "plain\n");
    let (start, end) = f.turn(|f| {
        f.tool_write("link.txt", "through the link\n");
        f.tool_write("hard.txt", "hard edit\n");
        f.tool_write("plain.txt", "plain edit\n");
    });
    assert_eq!(
        sorted(&f.changes(&start, &end)),
        [("plain.txt".into(), 'M')]
    );
    let (r, redo) = f.undo(&start);
    assert_eq!(sorted(&r), [("plain.txt".into(), 'M')]);
    assert_eq!(r.skipped, 2);
    assert_eq!(
        r.note().as_deref(),
        Some("Restored the code, but skipped 2 files (symlinks or hard links).")
    );
    assert_eq!(f.read("real.txt").as_deref(), Some("through the link\n"));
    assert_eq!(f.read("hard2.txt").as_deref(), Some("hard edit\n"));
    assert!(f.p("link.txt").is_symlink(), "never replaced by a copy");
    let r = f.redo(&redo);
    assert_eq!(r.skipped, 2);
    assert_eq!(f.read("plain.txt").as_deref(), Some("plain edit\n"));
}

#[cfg(unix)]
#[test]
fn a_file_that_became_a_symlink_since_is_left_alone() {
    let f = fx();
    f.shell_write("a.txt", "a\n");
    f.shell_write("target.txt", "target\n");
    let (start, _) = f.turn(|f| f.tool_write("a.txt", "b\n"));
    std::fs::remove_file(f.p("a.txt")).unwrap();
    std::os::unix::fs::symlink(f.p("target.txt"), f.p("a.txt")).unwrap();
    let (r, _) = f.undo(&start);
    assert_eq!(r.skipped, 1);
    assert_eq!(f.read("target.txt").as_deref(), Some("target\n"));
}

#[test]
fn undo_works_after_a_resume_from_what_is_on_disk() {
    let f = fx();
    f.shell_write("a.txt", "before\n");
    let (start, _) = f.turn(|f| f.tool_write("a.txt", "after\n"));
    // A new process: no current checkpoint, a new handle.
    active().lock().unwrap().remove(&f.sid);
    track(&f.sid, &f.p("a.txt"));
    let s = Snapshots::new(&f.root, &f.base).unwrap();
    let (r, redo) = s.undo(&f.sid, &start).unwrap();
    assert_eq!(sorted(&r), [("a.txt".into(), 'M')]);
    assert_eq!(f.read("a.txt").as_deref(), Some("before\n"));
    s.redo(&f.sid, &redo).unwrap();
    assert_eq!(f.read("a.txt").as_deref(), Some("after\n"));
}

#[test]
fn a_session_keeps_its_newest_checkpoints_and_an_older_ones_undo_says_so() {
    let f = fx();
    f.shell_write("a.txt", "0\n");
    let (first, _) = f.turn(|f| f.tool_write("a.txt", "1\n"));
    for i in 0..KEEP {
        f.turn(|f| f.tool_write("a.txt", &format!("{}\n", i + 2)));
    }
    let numbers = f.s.numbers(&f.sid);
    assert_eq!(numbers.len(), KEEP);
    assert_eq!(numbers[0], 2, "the oldest went");
    let (r, redo) = f.undo(&first);
    assert!(r.gone && r.is_empty() && redo.is_empty());
    assert_eq!(
        r.note().as_deref(),
        Some("No files were restored: their copies are gone.")
    );
    assert_eq!(f.read("a.txt"), Some(format!("{}\n", KEEP + 1)));
}

#[test]
fn checkpoints_unused_for_the_retention_are_cleaned_up() {
    let f = fx();
    let (old, _) = f.turn(|f| f.tool_write("a.txt", "a\n"));
    let other = fx();
    let (kept, _) = other.turn(|o| o.tool_write("b.txt", "b\n"));
    let p = Point::parse(&old).unwrap();
    let manifest = f.s.dir_of(&p).join(MANIFEST);
    let long_ago = std::time::SystemTime::now() - RETENTION - std::time::Duration::from_secs(60);
    std::fs::File::options()
        .write(true)
        .open(&manifest)
        .unwrap()
        .set_modified(long_ago)
        .unwrap();
    cleanup(&f.base, RETENTION);
    assert!(!f.s.dir_of(&p).exists());
    assert!(
        !f.base.join(&f.sid).exists(),
        "an empty session folder goes"
    );
    cleanup(&other.base, RETENTION);
    assert!(other.s.dir_of(&Point::parse(&kept).unwrap()).exists());
}

#[test]
fn a_point_from_the_records_names_nothing_outside_the_store() {
    for bad in [
        "cp:../x:1",
        "cp:a/b:1",
        "cp::1",
        "cp:a:-1",
        "cp:a:1:other",
        "cp:a:1:end:x",
        "cp:a:",
        "0123456789abcdef0123456789abcdef01234567",
        "now",
    ] {
        assert_eq!(Point::parse(bad), None, "{bad}");
    }
    let p = Point::parse("cp:ses_1-a:12:end").unwrap();
    assert_eq!(
        (p.session.as_str(), p.n, p.side),
        ("ses_1-a", 12, Side::End)
    );
    assert_eq!(p.name(), "cp:ses_1-a:12:end");
    // An odd session id gets a folder of its own under the store.
    let f = fx();
    let start = f.s.begin("../escape").unwrap();
    assert_eq!(start, "cp:___escape:1");
    assert!(f.base.join("___escape").is_dir());
    assert!(f.s.begin("").is_err());
}

#[test]
fn a_git_tree_an_older_telchar_recorded_restores_nothing_and_says_so() {
    let f = fx();
    let (r, redo) = f.undo("0123456789abcdef0123456789abcdef01234567");
    assert!(r.gone && redo.is_empty());
    assert!(r.note().unwrap().starts_with("No files were restored"));
    assert!(f.redo("").gone);
    assert!(f.changes("0123456789abcdef", "fedcba9876543210").is_empty());
    assert_eq!(f.diff("0123", NOW), "");
}

#[test]
fn a_turn_that_changed_nothing_has_nothing_to_say() {
    let f = fx();
    let (start, end) = f.turn(|_| {});
    assert!(f.changes(&start, &end).is_empty());
    let (r, _) = f.undo(&start);
    assert!(r.is_empty() && !r.gone && r.note().is_none());
}

#[test]
fn diffs_show_the_tracked_files_between_points_and_against_now() {
    let f = fx();
    f.shell_write("a.txt", "one\ntwo\n");
    f.shell_write("bin.dat", "x");
    let (t1, e1) = f.turn(|f| {
        f.tool_write("a.txt", "one\nTWO\n");
        f.tool_write("new.txt", "fresh\n");
        f.tool_write("bin.dat", "\0\u{1}binary");
    });
    let d = f.diff(&t1, &e1);
    assert!(d.contains("diff --git a/a.txt b/a.txt\n"), "{d}");
    assert!(d.contains("-two\n+TWO\n"), "{d}");
    assert!(
        d.contains("new file mode 100644\n--- /dev/null\n+++ b/new.txt\n"),
        "{d}"
    );
    assert!(
        d.contains("Binary files a/bin.dat and b/bin.dat differ"),
        "{d}"
    );
    // Against now: a later edit to a tracked file shows; a shell-only file
    // doesn't.
    f.shell_write("a.txt", "one\nlater\n");
    f.shell_write("shell.txt", "s\n");
    let d = f.diff(&t1, NOW);
    assert!(d.contains("+later"), "{d}");
    assert!(!d.contains("shell.txt"), "{d}");
    // A range over two turns: first copy against last end.
    let (_, e2) = f.turn(|f| {
        f.tool_write("a.txt", "one\nthird\n");
        f.tool_delete("new.txt");
    });
    assert_eq!(
        sorted(&f.changes(&t1, &e2)),
        [("a.txt".into(), 'M'), ("bin.dat".into(), 'M')]
    );
    let files = f.files(&t1, &e2);
    let a = files.iter().find(|x| x.change.path == "a.txt").unwrap();
    assert_eq!(a.before, Some(Some("one\ntwo\n".into())));
    assert_eq!(a.after, Some(Some("one\nthird\n".into())));
}

#[test]
fn an_undone_turn_is_left_out_of_a_range() {
    let f = fx();
    f.shell_write("a.txt", "a0\n");
    let (t1, _) = f.turn(|f| f.tool_write("a.txt", "a1\n"));
    let (t2, _) = f.turn(|f| f.tool_write("b.txt", "b2\n"));
    let (r, redo) = f.undo(&t2);
    assert_eq!(r.len(), 1);
    let (_, e3) = f.turn(|f| f.tool_write("c.txt", "c3\n"));
    assert_eq!(
        sorted(&f.changes(&t1, &e3)),
        [("a.txt".into(), 'M'), ("c.txt".into(), 'A')]
    );
    f.redo(&redo);
    assert_eq!(f.changes(&t1, &e3).len(), 3);
}

#[test]
fn a_resumed_turns_edits_join_the_last_checkpoint_and_end_again() {
    let f = fx();
    let (start, end) = f.turn(|f| f.tool_write("a.txt", "a\n"));
    // A turn Claude Code started by itself: no new checkpoint.
    f.tool_write("b.txt", "b\n");
    let end2 = f.s.end(&f.sid).unwrap();
    assert_eq!(end, end2, "the same checkpoint's end");
    assert_eq!(f.changes(&start, &end2).len(), 2);
    let (r, _) = f.undo(&start);
    assert_eq!(r.len(), 2);
}

/// As Claude Code: a subagent's edits aren't tracked (it has no
/// checkpoint), so the parent's undo leaves them.
#[test]
fn a_subagents_edits_are_not_tracked_or_undone() {
    let f = fx();
    f.shell_write("a.txt", "a\n");
    f.shell_write("b.txt", "b\n");
    let child = format!("{}-child", f.sid);
    let (start, _) = f.turn(|f| {
        f.tool_write("a.txt", "by the parent\n");
        track(&child, &f.p("b.txt"));
        std::fs::write(f.p("b.txt"), "by the subagent\n").unwrap();
    });
    let (r, _) = f.undo(&start);
    assert_eq!(sorted(&r), [("a.txt".into(), 'M')]);
    assert_eq!(f.read("a.txt").as_deref(), Some("a\n"));
    assert_eq!(f.read("b.txt").as_deref(), Some("by the subagent\n"));
    assert!(f.s.numbers(&folder_name(&child)).is_empty());
    // Without a checkpoint, tracking does nothing.
    track("no-such-session", &f.p("a.txt"));
}

#[test]
fn a_file_outside_the_project_is_shown_by_its_full_path() {
    let f = fx();
    let outside = f.root.parent().unwrap().join("outside.txt");
    std::fs::write(&outside, "o\n").unwrap();
    let (start, _) = f.turn(|f| {
        track(&f.sid, &outside);
        std::fs::write(&outside, "changed\n").unwrap();
    });
    let (r, _) = f.undo(&start);
    assert_eq!(sorted(&r), [(outside.display().to_string(), 'M')]);
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "o\n");
}

#[test]
fn repeat_undo_and_redo_are_stable() {
    let f = fx();
    f.shell_write("a.txt", "a\n");
    let (start, _) = f.turn(|f| f.tool_write("a.txt", "b\n"));
    for _ in 0..3 {
        let (r, redo) = f.undo(&start);
        assert_eq!(r.len(), 1);
        assert_eq!(f.read("a.txt").as_deref(), Some("a\n"));
        let r = f.redo(&redo);
        assert_eq!(r.len(), 1);
        assert_eq!(f.read("a.txt").as_deref(), Some("b\n"));
    }
}

/// A tiny deterministic generator for the bounded property test.
struct Rng(u64);

impl Rng {
    fn next(&mut self, n: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) % n
    }
}

/// Bounded property: over random turns of tool writes and deletes,
/// undoing every turn newest first gives back the files as they began,
/// and redoing them all, oldest first, gives back the files as the turns
/// left them.
#[test]
fn undoing_every_turn_restores_the_start_and_redoing_them_the_end() {
    const FILES: [&str; 4] = ["a.txt", "dir/b.txt", "dir/sub/c.txt", "d.txt"];
    for seed in 1..=40u64 {
        let f = fx();
        let mut rng = Rng(seed);
        for name in FILES {
            if rng.next(2) == 0 {
                f.shell_write(name, &format!("start {name}\n"));
            }
        }
        let state = |f: &Fx| FILES.map(|n| f.read(n));
        let initial = state(&f);
        let turns = 1 + rng.next(4);
        let mut starts = Vec::new();
        for t in 0..turns {
            let ops = 1 + rng.next(5);
            let (start, _) = f.turn(|_| {});
            for o in 0..ops {
                let name = FILES[rng.next(FILES.len() as u64) as usize];
                match rng.next(3) {
                    0 if f.p(name).exists() => f.tool_delete(name),
                    _ => f.tool_write(name, &format!("turn {t} op {o}\n")),
                }
            }
            starts.push(start);
        }
        let last = state(&f);
        let mut redos = Vec::new();
        for start in starts.iter().rev() {
            redos.push(f.undo(start).1);
        }
        assert_eq!(state(&f), initial, "seed {seed}");
        for redo in redos.iter().rev() {
            f.redo(redo);
        }
        assert_eq!(state(&f), last, "seed {seed}");
    }
}

#[test]
fn an_old_session_with_git_snapshot_records_loads_and_its_undo_says_no_files() {
    use crate::store::{Info, Record, Store};
    let f = fx();
    let db = Store::open(&f.base.with_file_name("s.db")).unwrap();
    db.create(&Info {
        id: "old".into(),
        directory: f.root.display().to_string(),
        title: None,
        agent: "build".into(),
        model: "m".into(),
        parent_id: None,
        created: 0,
        updated: 0,
        usage: Default::default(),
    })
    .unwrap();
    let tree = "0123456789abcdef0123456789abcdef01234567".to_string();
    db.append("old", &Record::Snapshot { tree: tree.clone() })
        .unwrap();
    db.append(
        "old",
        &Record::Message {
            message: telchar_ai::Message::user("hi"),
        },
    )
    .unwrap();
    db.append("old", &Record::TurnEnd { tree }).unwrap();
    assert!(crate::session::turn_diff(&db, "old", &f.s)
        .unwrap()
        .unwrap()
        .is_empty());
    let r = crate::session::undo(&db, "old", &f.s).unwrap().unwrap();
    assert!(r.gone);
    assert!(r.note().unwrap().starts_with("No files were restored"));
    // The turn is hidden; redo brings it back, restoring nothing.
    assert!(crate::store::undo_target(&db.entries("old").unwrap()).is_none());
    let r = crate::session::redo(&db, "old", &f.s).unwrap().unwrap();
    assert!(r.gone);
}

fn db_session(db: &crate::store::Store, id: &str, root: &Path) {
    db.create(&crate::store::Info {
        id: id.into(),
        directory: root.display().to_string(),
        title: None,
        agent: "build".into(),
        model: "m".into(),
        parent_id: None,
        created: 0,
        updated: 0,
        usage: Default::default(),
    })
    .unwrap();
}

/// A stored turn of session `f.sid`: its records as a session writes them,
/// around `body`. Returns the seq of its user message.
fn stored_turn(f: &Fx, db: &crate::store::Store, body: impl FnOnce(&Fx)) -> i64 {
    use crate::store::Record;
    let tree = f.s.begin(&f.sid).unwrap();
    db.append(&f.sid, &Record::Snapshot { tree }).unwrap();
    let seq = db
        .append(
            &f.sid,
            &Record::Message {
                message: telchar_ai::Message::user("go"),
            },
        )
        .unwrap();
    body(f);
    if let Some(tree) = f.s.end(&f.sid) {
        db.append(&f.sid, &Record::TurnEnd { tree }).unwrap();
    }
    seq
}

fn manifest_bytes(f: &Fx, start: &str) -> Vec<u8> {
    std::fs::read(f.s.dir_of(&Point::parse(start).unwrap()).join(MANIFEST)).unwrap()
}

/// An undo marks its checkpoint undone on disk: a resumed turn's end (or
/// a tool) of a holder that still has the checkpoint as its current one,
/// in this process or another, never writes to it again.
#[test]
fn after_an_undo_a_resumed_turns_end_and_tools_leave_the_checkpoint_alone() {
    let f = fx();
    f.shell_write("a.txt", "a\n");
    let (start, _) = f.turn(|f| f.tool_write("a.txt", "b\n"));
    let before = manifest_bytes(&f, &start);
    f.undo(&start);
    // A resumed turn ends in this process: no end point for it.
    assert_eq!(f.s.end(&f.sid), None);
    f.tool_write("later.txt", "after the undo\n");
    assert_eq!(manifest_bytes(&f, &start), before);
    // Another holder still has it as current (a TUI while the CLI undid).
    let p = Point::parse(&start).unwrap();
    active().lock().unwrap().insert(
        f.sid.clone(),
        Arc::new(Active {
            dir: f.s.dir_of(&p),
            point: p,
        }),
    );
    f.tool_write("a.txt", "the holder's tool\n");
    assert_eq!(f.s.end(&f.sid), None);
    assert_eq!(manifest_bytes(&f, &start), before, "nothing written back");
    // The next turn's edits go to its own checkpoint.
    let (next, _) = f.turn(|f| f.tool_write("a.txt", "next\n"));
    assert_ne!(next, start);
    f.undo(&next);
    assert_eq!(f.read("a.txt").as_deref(), Some("the holder's tool\n"));
    // A redo of the first undo puts its end state back and unmarks it.
    let (_, redo) = {
        let r = f.redos.borrow();
        r.iter()
            .find(|(_, s)| **s == start)
            .map(|(k, v)| (v.clone(), k.clone()))
            .unwrap()
    };
    f.redo(&redo);
    assert_eq!(f.read("a.txt").as_deref(), Some("b\n"));
}

#[cfg(unix)]
#[test]
fn a_folder_swapped_for_a_symlink_before_an_undo_is_never_written_through() {
    let f = fx();
    let outside = f.root.parent().unwrap().join("elsewhere");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("a.txt"), "outside\n").unwrap();
    std::fs::write(outside.join("new.txt"), "outside new\n").unwrap();
    f.shell_write("dir/a.txt", "a\n");
    let (start, _) = f.turn(|f| {
        f.tool_write("dir/a.txt", "b\n");
        f.tool_write("dir/new.txt", "added\n");
    });
    std::fs::remove_dir_all(f.p("dir")).unwrap();
    std::os::unix::fs::symlink(&outside, f.p("dir")).unwrap();
    let (r, _) = f.undo(&start);
    assert!(r.changes.is_empty(), "{r:?}");
    assert_eq!(r.failed.len(), 2, "{r:?}");
    assert_eq!(r.skipped, 0, "a failure isn't a skipped link");
    assert_eq!(
        std::fs::read_to_string(outside.join("a.txt")).unwrap(),
        "outside\n"
    );
    assert_eq!(
        std::fs::read_to_string(outside.join("new.txt")).unwrap(),
        "outside new\n"
    );
    let note = r.note().unwrap();
    assert!(
        note.starts_with("Restored 0 files; couldn't restore 2: "),
        "{note}"
    );
}

#[cfg(unix)]
#[test]
fn a_file_swapped_for_a_symlink_is_never_written_or_removed_through() {
    let f = fx();
    let outside = f.root.parent().unwrap().join("target.txt");
    std::fs::write(&outside, "target\n").unwrap();
    let (start, _) = f.turn(|f| {
        f.tool_write("added.txt", "added\n");
        f.tool_write("edited.txt", "edited\n");
    });
    for name in ["added.txt", "edited.txt"] {
        std::fs::remove_file(f.p(name)).unwrap();
        std::os::unix::fs::symlink(&outside, f.p(name)).unwrap();
    }
    let (r, _) = f.undo(&start);
    assert!(r.changes.is_empty());
    assert_eq!(r.skipped, 2);
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "target\n");
    assert!(f.p("added.txt").is_symlink() && f.p("edited.txt").is_symlink());
}

#[cfg(unix)]
#[test]
fn a_file_that_cant_be_restored_is_reported_and_the_others_still_are() {
    use std::os::unix::fs::PermissionsExt;
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let f = fx();
    f.shell_write("ok.txt", "ok\n");
    f.shell_write("ro.txt", "ro\n");
    f.shell_write("locked/x.txt", "x\n");
    let (start, _) = f.turn(|f| {
        f.tool_write("ok.txt", "changed\n");
        f.tool_write("ro.txt", "changed\n");
        f.tool_write("locked/x.txt", "changed\n");
    });
    // A read-only file is still put back (and keeps its saved mode); a
    // folder nothing can be written in isn't.
    std::fs::set_permissions(f.p("ro.txt"), std::fs::Permissions::from_mode(0o444)).unwrap();
    std::fs::set_permissions(f.p("locked"), std::fs::Permissions::from_mode(0o555)).unwrap();
    let (r, _) = f.undo(&start);
    std::fs::set_permissions(f.p("locked"), std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(sorted(&r), [("ok.txt".into(), 'M'), ("ro.txt".into(), 'M')]);
    assert_eq!(f.read("ro.txt").as_deref(), Some("ro\n"));
    assert_eq!(r.failed.len(), 1);
    assert_eq!(r.failed[0].0, "locked/x.txt");
    assert_eq!(r.skipped, 0);
    let note = r.note().unwrap();
    assert!(
        note.starts_with("Restored 2 files; couldn't restore 1: locked/x.txt ("),
        "{note}"
    );
    assert_eq!(f.read("locked/x.txt").as_deref(), Some("changed\n"));
}

#[cfg(unix)]
#[test]
fn a_files_mode_is_put_back_even_when_its_text_is_the_same() {
    use std::os::unix::fs::PermissionsExt;
    let f = fx();
    f.shell_write("a.sh", "same\n");
    std::fs::set_permissions(f.p("a.sh"), std::fs::Permissions::from_mode(0o644)).unwrap();
    let (start, _) = f.turn(|f| {
        f.tool_write("a.sh", "same\n");
        std::fs::set_permissions(f.p("a.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    });
    let (r, _) = f.undo(&start);
    assert!(r.note().is_none());
    let mode = std::fs::metadata(f.p("a.sh")).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o644);
}

#[cfg(unix)]
#[test]
fn copies_are_private_and_a_copy_left_behind_is_replaced() {
    use std::os::unix::fs::PermissionsExt;
    let f = fx();
    f.shell_write("open.txt", "o\n");
    std::fs::set_permissions(f.p("open.txt"), std::fs::Permissions::from_mode(0o666)).unwrap();
    let (start, _) = f.turn(|f| f.tool_write("open.txt", "changed\n"));
    let dir = f.s.dir_of(&Point::parse(&start).unwrap());
    let mode = std::fs::metadata(dir.join("before-0"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    // A stale copy where a new one goes: replaced.
    let to = dir.join("stale");
    std::fs::write(&to, "old copy").unwrap();
    std::fs::set_permissions(&to, std::fs::Permissions::from_mode(0o444)).unwrap();
    copy_to_blob(&mut "new copy".as_bytes(), &to).unwrap();
    assert_eq!(std::fs::read_to_string(&to).unwrap(), "new copy");
    let (_, _) = f.undo(&start);
    let mode = std::fs::metadata(f.p("open.txt"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o666, "the file's own mode comes back");
}

#[cfg(unix)]
#[test]
fn one_file_named_through_a_symlinked_folder_and_its_real_path_is_tracked_once() {
    let f = fx();
    f.shell_write("real/a.txt", "a\n");
    std::os::unix::fs::symlink(f.p("real"), f.p("alias")).unwrap();
    let (start, _) = f.turn(|f| {
        f.tool_write("alias/a.txt", "via the alias\n");
        f.tool_write("real/a.txt", "via the real path\n");
        // A new file, twice, before it exists.
        f.tool_write("alias/n.txt", "n1\n");
        f.tool_write("real/n.txt", "n2\n");
    });
    let m = read_manifest(&f.s.dir_of(&Point::parse(&start).unwrap())).unwrap();
    assert_eq!(m.files.len(), 2, "{:?}", m.files);
    let (r, _) = f.undo(&start);
    assert_eq!(r.len(), 2, "{r:?}");
    assert_eq!(f.read("real/a.txt").as_deref(), Some("a\n"));
    assert!(f.read("real/n.txt").is_none());
}

#[test]
fn a_case_only_rename_is_undone_on_any_disk() {
    let f = fx();
    f.shell_write("readme.md", "text\n");
    let (start, _) = f.turn(|f| {
        track(&f.sid, &f.p("readme.md"));
        track(&f.sid, &f.p("README.md"));
        std::fs::rename(f.p("readme.md"), f.p("README.md")).unwrap();
    });
    f.undo(&start);
    let names: Vec<String> = std::fs::read_dir(&f.root)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(names.contains(&"readme.md".to_string()), "{names:?}");
    assert!(!names.contains(&"README.md".to_string()), "{names:?}");
}

#[test]
fn a_large_file_is_compared_and_restored_a_piece_at_a_time() {
    let f = fx();
    let big: String = "0123456789abcdef\n".repeat(200_000); // ~3.4 MB
    f.shell_write("big.txt", &big);
    let (start, end) = f.turn(|f| f.tool_write("big.txt", &format!("{big}more\n")));
    let files = f.files(&start, &end);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].before, Some(None), "too large to show");
    let (r, redo) = f.undo(&start);
    assert_eq!(r.len(), 1);
    assert_eq!(f.read("big.txt").as_deref(), Some(big.as_str()));
    f.redo(&redo);
    assert!(f.read("big.txt").unwrap().ends_with("more\n"));
}

#[test]
fn a_turns_end_state_is_the_next_turns_copy_then_the_file_now() {
    let f = fx();
    f.shell_write("a.txt", "0\n");
    let (t1, e1) = f.turn(|f| f.tool_write("a.txt", "1\n"));
    // Changed between turns, then by the next turn.
    f.shell_write("a.txt", "1 and a shell edit\n");
    let (_, _) = f.turn(|f| f.tool_write("a.txt", "2\n"));
    let a = f.files(&t1, &e1);
    assert_eq!(a[0].after, Some(Some("1 and a shell edit\n".into())));
    // Once the second turn is undone, the first's end is the file now.
    let (t2, _) = f.turns.borrow()[1].clone();
    f.undo(&t2);
    assert_eq!(
        f.files(&t1, &e1)[0].after,
        Some(Some("1 and a shell edit\n".into()))
    );
}

#[test]
fn a_ranges_turns_come_from_the_chain_not_from_checkpoint_numbers() {
    let f = fx();
    let (t1, _) = f.turn(|f| f.tool_write("a.txt", "a\n"));
    let (_, _) = f.turn(|f| f.tool_write("b.txt", "b\n"));
    let (_, e3) = f.turn(|f| f.tool_write("c.txt", "c\n"));
    // A chain that skips the second turn (as a fork's might).
    let chain = vec![t1.clone(), f.turns.borrow()[2].0.clone()];
    let got: Vec<String> =
        f.s.changes(&chain, &t1, &e3)
            .unwrap()
            .into_iter()
            .map(|c| c.path)
            .collect();
    assert_eq!(got, ["a.txt", "c.txt"]);
    // A point outside the chain compares nothing.
    assert!(f.s.changes(&chain[1..], &t1, &e3).unwrap().is_empty());
}

/// Forks: ranges come from the fork's own records, and an undo in a fork
/// never changes its parent's checkpoints or what the parent can undo.
#[test]
fn a_forks_diffs_and_undo_are_its_own() {
    use crate::session::{redo, turn_diff, undo};
    let f = fx();
    let mut db = crate::store::Store::open(&f.base.with_file_name("forks.db")).unwrap();
    db_session(&db, &f.sid, &f.root);
    f.shell_write("a.txt", "a0\n");
    stored_turn(&f, &db, |f| f.tool_write("a.txt", "a1\n"));
    stored_turn(&f, &db, |f| f.tool_write("b.txt", "b1\n"));
    let parent_dirs = |f: &Fx| -> Vec<(u64, Vec<u8>)> {
        f.s.numbers(&f.sid)
            .into_iter()
            .map(|n| {
                let p = Point {
                    session: f.sid.clone(),
                    n,
                    side: Side::Start,
                };
                (n, std::fs::read(f.s.dir_of(&p).join(MANIFEST)).unwrap())
            })
            .collect()
    };
    let before = parent_dirs(&f);
    let fork = format!("{}-fork", f.sid);
    db.fork(&f.sid, &fork).unwrap();
    assert_eq!(lineage(&db, &fork), [folder_name(&fork), f.sid.clone()]);
    let d = turn_diff(&db, &fork, &f.s).unwrap().unwrap();
    assert!(d.contains("b.txt") && !d.contains("a.txt"), "{d}");
    // The fork undoes the parent's second turn: files back, parent as was.
    let r = undo(&db, &fork, &f.s).unwrap().unwrap();
    assert_eq!(sorted(&r), [("b.txt".into(), 'A')]);
    assert!(f.read("b.txt").is_none());
    assert_eq!(
        parent_dirs(&f),
        before,
        "the parent's checkpoints unchanged"
    );
    assert!(crate::store::undo_target(&db.entries(&f.sid).unwrap()).is_some());
    let d = turn_diff(&db, &fork, &f.s).unwrap().unwrap();
    assert!(
        d.contains("a.txt"),
        "the fork's last turn is now the first: {d}"
    );
    // A fork of the fork has only the first turn.
    let again = format!("{}-fork2", f.sid);
    db.fork(&fork, &again).unwrap();
    let entries = db.entries(&again).unwrap();
    assert_eq!(session_chain(&db, &again, &entries).len(), 1);
    assert_eq!(lineage(&db, &again).len(), 3);
    // The fork redoes; the parent then undoes its own second turn itself.
    redo(&db, &fork, &f.s).unwrap().unwrap();
    assert_eq!(f.read("b.txt").as_deref(), Some("b1\n"));
    let r = undo(&db, &f.sid, &f.s).unwrap().unwrap();
    assert_eq!(sorted(&r), [("b.txt".into(), 'A')]);
}

#[test]
fn fork_at_before_a_turns_message_leaves_that_turn_out() {
    let f = fx();
    let mut db = crate::store::Store::open(&f.base.with_file_name("forkat.db")).unwrap();
    db_session(&db, &f.sid, &f.root);
    let (t1, _) = {
        stored_turn(&f, &db, |f| f.tool_write("a.txt", "a\n"));
        (f.s.numbers(&f.sid)[0], ())
    };
    let second = stored_turn(&f, &db, |f| f.tool_write("b.txt", "b\n"));
    let cut = format!("{}-cut", f.sid);
    db.fork_at(&f.sid, &cut, Some(second)).unwrap();
    let entries = db.entries(&cut).unwrap();
    let chain = session_chain(&db, &cut, &entries);
    assert_eq!(chain, [format!("cp:{}:{t1}", f.sid)]);
    let r = crate::session::undo(&db, &cut, &f.s).unwrap().unwrap();
    assert_eq!(sorted(&r), [("a.txt".into(), 'A')]);
    assert_eq!(
        f.read("b.txt").as_deref(),
        Some("b\n"),
        "not the fork's turn"
    );
}

/// An imported session can't reach another session's copies: names of
/// other sessions are blanked on import, and refused at undo anyway.
#[test]
fn an_imported_session_never_names_another_sessions_checkpoints() {
    use crate::store::{Export, Record};
    let f = fx();
    let mut db = crate::store::Store::open(&f.base.with_file_name("import.db")).unwrap();
    db_session(&db, &f.sid, &f.root);
    f.shell_write("a.txt", "mine\n");
    stored_turn(&f, &db, |f| f.tool_write("a.txt", "changed\n"));
    let mut e: Export = db.export(&f.sid).unwrap();
    let other = format!("{}-imported", f.sid);
    e.info.id = other.clone();
    // Stored as is (as an older Telchar would have): refused at undo.
    db.import(&e).unwrap();
    let r = crate::session::undo(&db, &other, &f.s).unwrap().unwrap();
    assert!(r.gone && r.is_empty());
    assert_eq!(f.read("a.txt").as_deref(), Some("changed\n"));
    assert!(session_chain(&db, &other, &db.entries(&other).unwrap()).is_empty());
    // Through the import path: the names are gone.
    let mut e2: Export = db.export(&f.sid).unwrap();
    e2.info.id = format!("{}-imported2", f.sid);
    drop_foreign(&mut e2.entries, &e2.info.id);
    assert!(e2.entries.iter().all(|x| match &x.record {
        Record::Snapshot { tree } | Record::TurnEnd { tree } => tree.is_empty(),
        _ => true,
    }));
    // Its own names stay.
    let mut own = db.export(&f.sid).unwrap();
    drop_foreign(&mut own.entries, &f.sid);
    assert!(own
        .entries
        .iter()
        .any(|x| matches!(&x.record, Record::Snapshot { tree } if !tree.is_empty())));
    assert!(!allowed(&format!("cp:{}:1", f.sid), &[other]));
}
