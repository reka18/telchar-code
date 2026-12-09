//! Ports of the snapshot tests in PARITY.md's porting backlog
//! (`packages/core/test/snapshot.test.ts`, MIT), adapted to undo's file
//! checkpoints (D111): OpenCode snapshots a Location inside its Git
//! worktree; Telchar keeps a copy of each file its tools change, in any
//! folder, so a "capture" here is a turn whose tools changed the files.

mod scripted;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use telchar_core::snapshot::{track, Change, Snapshots};

/// A temporary folder with a project and a checkpoint store, and a
/// session id of its own; the user's home is kept out.
struct Fixture {
    dir: tempfile::TempDir,
    sid: String,
    /// The start points of its turns, oldest first, as its records would
    /// name them.
    turns: std::cell::RefCell<Vec<String>>,
}

impl Fixture {
    fn new() -> Fixture {
        static N: AtomicU64 = AtomicU64::new(0);
        scripted::isolate();
        Fixture {
            dir: tempfile::tempdir().unwrap(),
            sid: format!(
                "oc-snap-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ),
            turns: Default::default(),
        }
    }
    fn chain(&self) -> Vec<String> {
        self.turns.borrow().clone()
    }
    fn path(&self, p: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(p)
    }
    fn snapshots(&self, root: &Path) -> Snapshots {
        Snapshots::new(root, &self.path("store")).unwrap()
    }
    /// A turn whose tools write `files` (`None` deletes): its start and
    /// end points.
    fn turn(&self, s: &Snapshots, files: &[(&Path, Option<&str>)]) -> (String, String) {
        let start = s.begin(&self.sid).unwrap();
        self.turns.borrow_mut().push(start.clone());
        for (p, text) in files {
            track(&self.sid, p);
            match text {
                Some(t) => write(p, t),
                None => std::fs::remove_file(p).unwrap(),
            }
        }
        (start, s.end(&self.sid).unwrap())
    }
}

fn write(p: &Path, text: &str) {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(p, text).unwrap();
}

fn read(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap()
}

fn paths(changes: &[Change]) -> Vec<String> {
    let mut p: Vec<String> = changes.iter().map(|c| c.path.clone()).collect();
    p.sort();
    p
}

/// "captures and restores Location-scoped changes". Adapted: what the
/// turn's tools changed is restored; a file changed otherwise is left.
#[test]
fn oc_snapshot_captures_and_restores_only_the_selected_paths() {
    let f = Fixture::new();
    let root = f.path("project");
    write(&root.join("tracked.txt"), "one\n");
    let outside = f.path("outside.txt");
    write(&outside, "outside\n");
    let s = f.snapshots(&root);
    let (before, after) = f.turn(
        &s,
        &[
            (&root.join("tracked.txt"), Some("two\n")),
            (&root.join("added.txt"), Some("added\n")),
        ],
    );
    write(&outside, "changed outside\n");
    assert_eq!(
        paths(&s.changes(&f.chain(), &before, &after).unwrap()),
        ["added.txt", "tracked.txt"]
    );
    s.undo(&f.sid, &before).unwrap();
    assert_eq!(read(&root.join("tracked.txt")), "one\n");
    assert!(!root.join("added.txt").exists());
    assert_eq!(read(&outside), "changed outside\n");
}

/// "captures a Location in a directory whose name starts with two dots"
#[test]
fn oc_snapshot_captures_a_root_whose_name_starts_with_two_dots() {
    let f = Fixture::new();
    let root = f.path("project/..scope");
    write(&root.join("tracked.txt"), "one\n");
    let s = f.snapshots(&root);
    let (before, after) = f.turn(&s, &[(&root.join("tracked.txt"), Some("two\n"))]);
    assert_eq!(
        paths(&s.changes(&f.chain(), &before, &after).unwrap()),
        ["tracked.txt"]
    );
    s.undo(&f.sid, &before).unwrap();
    assert_eq!(read(&root.join("tracked.txt")), "one\n");
}

/// "captures and restores a Location opened through a symlinked path"
#[cfg(unix)]
#[test]
fn oc_snapshot_captures_and_restores_a_root_opened_through_a_symlink() {
    let f = Fixture::new();
    let project = f.path("project");
    write(&project.join("scope/tracked.txt"), "one\n");
    let link = f.path("link");
    std::os::unix::fs::symlink(&project, &link).unwrap();
    let s = f.snapshots(&link.join("scope"));
    let (before, after) = f.turn(&s, &[(&link.join("scope/tracked.txt"), Some("two\n"))]);
    assert_eq!(
        paths(&s.changes(&f.chain(), &before, &after).unwrap()),
        ["tracked.txt"]
    );
    s.undo(&f.sid, &before).unwrap();
    assert_eq!(read(&project.join("scope/tracked.txt")), "one\n");
}

/// "restores many files from several trees and removes paths absent from
/// them". Adapted: one undo per turn, newest first, as undo restores each
/// turn's files from its own copies.
#[test]
fn oc_snapshot_restores_files_from_several_trees_and_removes_absent_ones() {
    let f = Fixture::new();
    let root = f.path("project");
    write(&root.join("a.txt"), "a1\n");
    write(&root.join("b[1].txt"), "b1\n");
    let s = f.snapshots(&root);
    let (first, _) = f.turn(
        &s,
        &[
            (&root.join("a.txt"), Some("a2\n")),
            (&root.join("c.txt"), Some("c2\n")),
        ],
    );
    let (second, _) = f.turn(
        &s,
        &[
            (&root.join("a.txt"), Some("a3\n")),
            (&root.join("b[1].txt"), Some("b3\n")),
            (&root.join("c.txt"), Some("c3\n")),
            (&root.join("d.txt"), Some("d3\n")),
        ],
    );
    s.undo(&f.sid, &second).unwrap();
    assert_eq!(read(&root.join("a.txt")), "a2\n");
    assert_eq!(read(&root.join("b[1].txt")), "b1\n");
    assert_eq!(read(&root.join("c.txt")), "c2\n");
    assert!(!root.join("d.txt").exists());
    s.undo(&f.sid, &first).unwrap();
    assert_eq!(read(&root.join("a.txt")), "a1\n");
    assert!(!root.join("c.txt").exists());
}

/// "restores and diffs a selection too long for one command line"
#[test]
fn oc_snapshot_restores_and_diffs_a_selection_too_long_for_one_command_line() {
    let f = Fixture::new();
    let root = f.path("project");
    let names: Vec<String> = (0..300)
        .map(|i| format!("deep/{}-{i}.txt", "n".repeat(90)))
        .collect();
    for n in &names {
        write(&root.join(n), "one\n");
    }
    let s = f.snapshots(&root);
    let full: Vec<PathBuf> = names.iter().map(|n| root.join(n)).collect();
    let files: Vec<(&Path, Option<&str>)> =
        full.iter().map(|p| (p.as_path(), Some("two\n"))).collect();
    let (first, second) = f.turn(&s, &files);
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(
        paths(&s.changes(&f.chain(), &first, &second).unwrap()),
        sorted
    );
    let diff = s.diff(&f.chain(), &first, &second).unwrap();
    assert_eq!(diff.matches("\n+two").count(), 300);
    let (r, _) = s.undo(&f.sid, &first).unwrap();
    assert_eq!(r.len(), 300);
    assert!(names.iter().all(|n| read(&root.join(n)) == "one\n"));
}

/// "restores the other files when removing one path fails". Fixed: the
/// first file that could not be removed stopped the restore, so files
/// after it kept the turn's changes.
#[cfg(unix)]
#[test]
fn oc_snapshot_restores_the_other_files_when_removing_one_fails() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let root = f.path("project");
    write(&root.join("c.txt"), "old\n");
    std::fs::create_dir_all(root.join("locked")).unwrap();
    let s = f.snapshots(&root);
    let (first, _) = f.turn(
        &s,
        &[
            (&root.join("locked/new.txt"), Some("new\n")),
            (&root.join("c.txt"), Some("changed\n")),
        ],
    );
    let locked = root.join("locked");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
    let r = s.undo(&f.sid, &first);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (r, _) = r.unwrap();
    // Run as root, the removal succeeds; either way c.txt is restored.
    if root.join("locked/new.txt").exists() {
        assert_eq!(paths(&r), ["c.txt"], "the failed removal isn't claimed");
    }
    assert_eq!(read(&root.join("c.txt")), "old\n");
}
