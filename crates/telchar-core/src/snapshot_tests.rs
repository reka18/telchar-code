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
        body(self);
        let end = self.s.end(&self.sid).unwrap();
        (start, end)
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
        sorted(&f.s.changes(&start, &end).unwrap()),
        [
            ("edited.txt".into(), 'M'),
            ("gone/deleted.txt".into(), 'D'),
            ("new/dir/added.txt".into(), 'A'),
        ]
    );
    let (r, redo) = f.s.undo(&start).unwrap();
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
    let r = f.s.redo(&redo).unwrap();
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
    f.s.undo(&start).unwrap();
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
    let (r, _) = f.s.undo(&start).unwrap();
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
    f.s.undo(&t2).unwrap();
    assert_eq!(f.read("a.txt").as_deref(), Some("a1b\n"));
    assert_eq!(f.read("b.txt").as_deref(), Some("b1\n"));
    assert!(f.read("c.txt").is_none());
    f.s.undo(&t1).unwrap();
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
            sorted(&f.s.changes(&start, &end).unwrap()),
            [("added.txt".into(), 'A'), ("top.txt".into(), 'M')]
        );
        let (r, _) = f.s.undo(&start).unwrap();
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
        sorted(&f.s.changes(&start, &end).unwrap()),
        [("plain.txt".into(), 'M')]
    );
    let (r, redo) = f.s.undo(&start).unwrap();
    assert_eq!(sorted(&r), [("plain.txt".into(), 'M')]);
    assert_eq!(r.skipped, 2);
    assert_eq!(
        r.note().as_deref(),
        Some("Restored the code, but skipped 2 files (symlinks or hard links).")
    );
    assert_eq!(f.read("real.txt").as_deref(), Some("through the link\n"));
    assert_eq!(f.read("hard2.txt").as_deref(), Some("hard edit\n"));
    assert!(f.p("link.txt").is_symlink(), "never replaced by a copy");
    let r = f.s.redo(&redo).unwrap();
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
    let (r, _) = f.s.undo(&start).unwrap();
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
    let (r, redo) = s.undo(&start).unwrap();
    assert_eq!(sorted(&r), [("a.txt".into(), 'M')]);
    assert_eq!(f.read("a.txt").as_deref(), Some("before\n"));
    s.redo(&redo).unwrap();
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
    let (r, redo) = f.s.undo(&first).unwrap();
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
    let (r, redo) =
        f.s.undo("0123456789abcdef0123456789abcdef01234567")
            .unwrap();
    assert!(r.gone && redo.is_empty());
    assert!(r.note().unwrap().starts_with("No files were restored"));
    assert!(f.s.redo("").unwrap().gone);
    assert!(f
        .s
        .changes("0123456789abcdef", "fedcba9876543210")
        .unwrap()
        .is_empty());
    assert_eq!(f.s.diff("0123", NOW).unwrap(), "");
}

#[test]
fn a_turn_that_changed_nothing_has_nothing_to_say() {
    let f = fx();
    let (start, end) = f.turn(|_| {});
    assert!(f.s.changes(&start, &end).unwrap().is_empty());
    let (r, _) = f.s.undo(&start).unwrap();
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
    let d = f.s.diff(&t1, &e1).unwrap();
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
    let d = f.s.diff(&t1, NOW).unwrap();
    assert!(d.contains("+later"), "{d}");
    assert!(!d.contains("shell.txt"), "{d}");
    // A range over two turns: first copy against last end.
    let (_, e2) = f.turn(|f| {
        f.tool_write("a.txt", "one\nthird\n");
        f.tool_delete("new.txt");
    });
    assert_eq!(
        sorted(&f.s.changes(&t1, &e2).unwrap()),
        [("a.txt".into(), 'M'), ("bin.dat".into(), 'M')]
    );
    let files = f.s.files(&t1, &e2).unwrap();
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
    let (r, redo) = f.s.undo(&t2).unwrap();
    assert_eq!(r.len(), 1);
    let (_, e3) = f.turn(|f| f.tool_write("c.txt", "c3\n"));
    assert_eq!(
        sorted(&f.s.changes(&t1, &e3).unwrap()),
        [("a.txt".into(), 'M'), ("c.txt".into(), 'A')]
    );
    f.s.redo(&redo).unwrap();
    assert_eq!(f.s.changes(&t1, &e3).unwrap().len(), 3);
}

#[test]
fn a_resumed_turns_edits_join_the_last_checkpoint_and_end_again() {
    let f = fx();
    let (start, end) = f.turn(|f| f.tool_write("a.txt", "a\n"));
    // A turn Claude Code started by itself: no new checkpoint.
    f.tool_write("b.txt", "b\n");
    let end2 = f.s.end(&f.sid).unwrap();
    assert_eq!(end, end2, "the same checkpoint's end");
    assert_eq!(f.s.changes(&start, &end2).unwrap().len(), 2);
    let (r, _) = f.s.undo(&start).unwrap();
    assert_eq!(r.len(), 2);
}

#[test]
fn a_subagent_saves_its_copies_in_its_parents_checkpoint() {
    let f = fx();
    f.shell_write("a.txt", "a\n");
    let child = format!("{}-child", f.sid);
    let (start, _) = f.turn(|f| {
        share(&child, &f.sid);
        track(&child, &f.p("a.txt"));
        std::fs::write(f.p("a.txt"), "by the subagent\n").unwrap();
    });
    let (r, _) = f.s.undo(&start).unwrap();
    assert_eq!(sorted(&r), [("a.txt".into(), 'M')]);
    assert_eq!(f.read("a.txt").as_deref(), Some("a\n"));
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
    let (r, _) = f.s.undo(&start).unwrap();
    assert_eq!(sorted(&r), [(outside.display().to_string(), 'M')]);
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "o\n");
}

#[test]
fn repeat_undo_and_redo_are_stable() {
    let f = fx();
    f.shell_write("a.txt", "a\n");
    let (start, _) = f.turn(|f| f.tool_write("a.txt", "b\n"));
    for _ in 0..3 {
        let (r, redo) = f.s.undo(&start).unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(f.read("a.txt").as_deref(), Some("a\n"));
        let r = f.s.redo(&redo).unwrap();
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
            let start = f.s.begin(&f.sid).unwrap();
            for o in 0..ops {
                let name = FILES[rng.next(FILES.len() as u64) as usize];
                match rng.next(3) {
                    0 if f.p(name).exists() => f.tool_delete(name),
                    _ => f.tool_write(name, &format!("turn {t} op {o}\n")),
                }
            }
            f.s.end(&f.sid).unwrap();
            starts.push(start);
        }
        let last = state(&f);
        let mut redos = Vec::new();
        for start in starts.iter().rev() {
            redos.push(f.s.undo(start).unwrap().1);
        }
        assert_eq!(state(&f), initial, "seed {seed}");
        for redo in redos.iter().rev() {
            f.s.redo(redo).unwrap();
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
