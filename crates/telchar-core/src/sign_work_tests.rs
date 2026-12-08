//! Tests for `telchar headless sign` (D101). Every repository is a
//! throwaway one, every git command runs with `GIT_CONFIG_GLOBAL=/dev/null`
//! and `GIT_CONFIG_NOSYSTEM=1`, and every key is made in a throwaway GPG
//! home (never `~/.gnupg`). The tests that sign are skipped, saying so,
//! when `gpg` isn't installed.

use super::*;
use rand::{Rng, SeedableRng};
use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

const ISOLATED: [(&str, &str); 3] = [
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
    ("GIT_TERMINAL_PROMPT", "0"),
];

const AGENT_SIGNOFF: &str = "Signed-off-by: Agent Bot <agent@example.invalid>";

pub(crate) fn test_git() -> Git {
    Git::with_env(
        ISOLATED
            .iter()
            .map(|(k, v)| (k.to_string(), OsString::from(v)))
            .collect(),
    )
}

/// Plain git for building fixtures, as the agent: isolated config, the
/// agent's identity, never signing. Panics on failure.
pub(crate) fn fx_in(
    dir: &Path,
    args: &[&str],
    stdin: Option<&[u8]>,
    env: &[(&str, &str)],
) -> String {
    let mut c = crate::git::fixture();
    for (k, v) in ISOLATED.iter().chain(env) {
        c.env(k, v);
    }
    c.current_dir(dir)
        .args([
            "-c",
            "user.name=Agent Bot",
            "-c",
            "user.email=agent@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = c.spawn().unwrap();
    if let Some(input) = stdin {
        let mut i = child.stdin.take().unwrap();
        let input = input.to_vec();
        std::thread::spawn(move || i.write_all(&input));
    }
    let o = child.wait_with_output().unwrap();
    assert!(
        o.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim_end().to_string()
}

pub(crate) fn fx(dir: &Path, args: &[&str]) -> String {
    fx_in(dir, args, None, &[])
}

/// A repository on `main` with one commit, and an empty folder for the
/// agent's worktrees beside it.
pub(crate) struct Fixture {
    _tmp: tempfile::TempDir,
    pub(crate) root: PathBuf,
    pub(crate) repo: PathBuf,
    pub(crate) wts: PathBuf,
}

impl Fixture {
    pub(crate) fn new() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        let wts = root.join("agent-worktrees");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&wts).unwrap();
        fx(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("README.md"), "hello\n").unwrap();
        fx(&repo, &["add", "README.md"]);
        fx(&repo, &["commit", "-q", "-m", "Start"]);
        Fixture {
            _tmp: tmp,
            root,
            repo,
            wts,
        }
    }

    /// A worktree for `branch` under the agent's folder, from `main`.
    pub(crate) fn worktree(&self, branch: &str) -> PathBuf {
        let p = self.wts.join(branch);
        fx(
            &self.repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                branch,
                p.to_str().unwrap(),
                "main",
            ],
        );
        p
    }

    /// The agent commits `content` to `file` in worktree `wt`.
    pub(crate) fn commit(&self, wt: &Path, file: &str, content: &str, message: &[u8]) -> String {
        self.commit_at(wt, file, content, message, None)
    }

    fn commit_at(
        &self,
        wt: &Path,
        file: &str,
        content: &str,
        message: &[u8],
        date: Option<&str>,
    ) -> String {
        std::fs::write(wt.join(file), content).unwrap();
        fx(wt, &["add", file]);
        let env: Vec<(&str, &str)> = date
            .map(|d| vec![("GIT_AUTHOR_DATE", d), ("GIT_COMMITTER_DATE", d)])
            .unwrap_or_default();
        fx_in(
            wt,
            &["commit", "-q", "--cleanup=verbatim", "-F", "-"],
            Some(message),
            &env,
        );
        fx(wt, &["rev-parse", "HEAD"])
    }

    pub(crate) fn tip(&self, branch: &str) -> String {
        fx(&self.repo, &["rev-parse", &format!("refs/heads/{branch}")])
    }

    fn request(&self, profile: Profile) -> Request {
        Request {
            repo: self.repo.clone(),
            worktrees: self.wts.clone(),
            branch: None,
            base: None,
            mode: Mode::Squash,
            forbidden: Vec::new(),
            yes_forbidden: false,
            profile,
            message: None,
            interactive: true,
            held: None,
        }
    }
}

// ---------------------------------------------------------------------------
// Throwaway GPG homes
// ---------------------------------------------------------------------------

/// A throwaway GPG home with two keys: the profile's (`main`) and another
/// (`other`), for the wrong-key cases.
pub(crate) struct Keys {
    _tmp: tempfile::TempDir,
    pub(crate) home: PathBuf,
    pub(crate) main: String,
    pub(crate) other: String,
}

impl Drop for Keys {
    fn drop(&mut self) {
        let _ = Command::new("gpgconf")
            .args(["--kill", "all"])
            .env("GNUPGHOME", &self.home)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn gpg_in(home: &Path, args: &[&str]) -> Option<String> {
    let o = Command::new("gpg")
        .args(args)
        .env("GNUPGHOME", home)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

fn new_key(home: &Path, uid: &str) -> Option<String> {
    gpg_in(
        home,
        &[
            "--batch",
            "--pinentry-mode",
            "loopback",
            "--passphrase",
            "",
            "--quick-gen-key",
            uid,
            "ed25519",
            "sign",
            "never",
        ],
    )?;
    let list = gpg_in(
        home,
        &["--batch", "--with-colons", "--fingerprint", "--", uid],
    )?;
    list.lines()
        .find(|l| l.starts_with("fpr:"))
        .and_then(|l| l.split(':').nth(9))
        .map(str::to_string)
}

/// Two throwaway keys, or `None` (the test is skipped) without gpg.
pub(crate) fn keys() -> Option<Keys> {
    if Command::new("gpg")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| !s.success())
        .unwrap_or(true)
    {
        if std::env::var_os("TELCHAR_REQUIRE_GPG").is_some() {
            panic!("gpg isn't installed, and TELCHAR_REQUIRE_GPG says the signing tests must run");
        }
        eprintln!("skipped: gpg isn't installed");
        return None;
    }
    // A short path: gpg-agent's socket path has a length limit on macOS.
    let tmp = tempfile::Builder::new()
        .prefix("tsg")
        .tempdir_in("/tmp")
        .ok()?;
    let home = tmp.path().canonicalize().ok()?.join("g");
    std::fs::create_dir(&home).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).ok()?;
    }
    let main = new_key(&home, "Signer Person <signer@example.invalid>");
    let other = new_key(&home, "Other Person <other@example.invalid>");
    match (main, other) {
        (Some(main), Some(other)) => Some(Keys {
            _tmp: tmp,
            home,
            main,
            other,
        }),
        _ => {
            if std::env::var_os("TELCHAR_REQUIRE_GPG").is_some() {
                panic!("gpg couldn't make a throwaway key, and TELCHAR_REQUIRE_GPG is set");
            }
            eprintln!("skipped: gpg couldn't make a throwaway key");
            None
        }
    }
}

pub(crate) fn profile(k: &Keys) -> Profile {
    Profile {
        name: "Signer Person".into(),
        email: "signer@example.invalid".into(),
        key: k.main.clone(),
        gnupghome: Some(k.home.clone()),
        program: None,
    }
}

/// A script in `dir` named `name`, made executable.
pub(crate) fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let p = dir.join(name);
    telchar_test_support::write_executable(&p, format!("#!/bin/sh\n{body}"));
    p
}

fn real_gpg() -> String {
    let o = Command::new("/bin/sh")
        .args(["-c", "command -v gpg"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

// ---------------------------------------------------------------------------
// A scripted person
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Person {
    said: String,
    diffs: Vec<String>,
    answers: VecDeque<bool>,
    questions: Vec<String>,
    /// A fake `$EDITOR` (a script), else the message is left as it is.
    editor: Option<String>,
    edited: Vec<Vec<u8>>,
}

impl Io for Person {
    fn say(&mut self, text: &str) {
        self.said.push_str(text);
    }
    fn show_diff(&mut self, _branch: &str, diff: &[u8]) {
        self.diffs.push(String::from_utf8_lossy(diff).into_owned());
    }
    fn confirm(&mut self, question: &str, _plan: &Plan) -> Result<bool> {
        self.questions.push(question.to_string());
        self.answers
            .pop_front()
            .ok_or_else(|| anyhow!("no terminal to confirm on"))
    }
    fn edit(&mut self, initial: &[u8]) -> Result<Vec<u8>> {
        self.edited.push(initial.to_vec());
        match &self.editor {
            Some(e) => edit_with(e, initial),
            None => Ok(initial.to_vec()),
        }
    }
}

fn says_yes() -> Person {
    Person {
        answers: VecDeque::from([true]),
        ..Default::default()
    }
}

/// `%G?`, `%GF`, author, committer and message of `rev`, verified with
/// the profile's home.
struct Shown {
    status: String,
    signer: String,
    author: String,
    committer: String,
    author_date: String,
    message: String,
}

fn show(f: &Fixture, k: &Keys, rev: &str) -> Shown {
    let mut c = crate::git::fixture();
    for (key, v) in ISOLATED {
        c.env(key, v);
    }
    let o = c
        .current_dir(&f.repo)
        .env("GNUPGHOME", &k.home)
        .args([
            "-c",
            "gpg.format=openpgp",
            "-c",
            &format!("gpg.program={}", real_gpg()),
            "-c",
            &format!("gpg.openpgp.program={}", real_gpg()),
            "log",
            "-1",
            "--date=raw",
            "--format=%G?%x00%GF%x00%an <%ae>%x00%cn <%ce>%x00%ad%x00%B",
            rev,
        ])
        .output()
        .unwrap();
    let s = String::from_utf8_lossy(&o.stdout).into_owned();
    let p: Vec<&str> = s.splitn(6, '\0').collect();
    Shown {
        status: p[0].into(),
        signer: p[1].into(),
        author: p[2].into(),
        committer: p[3].into(),
        author_date: p[4].into(),
        message: p[5].into(),
    }
}

fn log_ids(f: &Fixture, range: &str) -> Vec<String> {
    lines(&fx(&f.repo, &["rev-list", "--reverse", range]))
}

// ---------------------------------------------------------------------------
// Finding the work
// ---------------------------------------------------------------------------

#[test]
fn finds_each_worktrees_branch_and_reports_dirty_ones_and_leftovers() {
    let f = Fixture::new();
    let git = test_git();
    let a = f.worktree("task-a");
    f.commit(&a, "a.txt", "a\n", b"Add a\n");
    f.commit(&a, "a2.txt", "a2\n", b"Add a2\n");
    let b = f.worktree("task-b");
    f.commit(&b, "b.txt", "b\n", b"Add b\n");
    std::fs::write(b.join("README.md"), "changed\n").unwrap();
    let c = f.worktree("task-c");
    f.commit(&c, "c.txt", "c\n", b"Add c\n");
    std::fs::write(c.join("notes.tmp"), "x").unwrap();
    // An ignored `.commitmsg` is still a leftover.
    let d = f.worktree("task-d");
    f.commit(
        &d,
        ".gitignore",
        ".commitmsg\n",
        b"Ignore the message file\n",
    );
    std::fs::write(d.join(".commitmsg"), "Half a message").unwrap();
    // A worktree outside the agent's folder is not the agent's.
    fx(
        &f.repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "mine",
            f.root.join("elsewhere").to_str().unwrap(),
            "main",
        ],
    );
    let work = find_work(&git, &f.repo, &f.wts, None, None).unwrap();
    let by: Vec<(&str, Option<&Skip>)> = work.iter().map(|w| (w.name(), w.skip.as_ref())).collect();
    assert_eq!(
        by,
        [
            ("task-a", None),
            ("task-b", Some(&Skip::Dirty(vec![" M README.md".into()]))),
            ("task-c", Some(&Skip::Leftovers(vec!["notes.tmp".into()]))),
            ("task-d", Some(&Skip::Leftovers(vec![".commitmsg".into()]))),
        ]
    );
    let a = &work[0];
    assert_eq!(a.base_ref, "main");
    assert_eq!(a.base, fx(&f.repo, &["rev-parse", "main"]));
    assert_eq!(a.tip, f.tip("task-a"));
    let subjects: Vec<String> = a.commits.iter().map(Commit::subject).collect();
    assert_eq!(subjects, ["Add a", "Add a2"]);
    assert_eq!(a.commits[0].author_email, "agent@example.invalid");
    // One branch by name; an unknown one is an error.
    let only = find_work(&git, &f.repo, &f.wts, Some("task-c"), None).unwrap();
    assert_eq!(only.len(), 1);
    let e = find_work(&git, &f.repo, &f.wts, Some("nope"), None).unwrap_err();
    assert!(e.to_string().contains("no worktree"), "{e}");
}

#[test]
fn the_base_is_origin_head_else_main_else_what_is_given() {
    let f = Fixture::new();
    let git = test_git();
    assert_eq!(default_base(&git, &f.repo).unwrap(), "main");
    // A remote's default branch wins.
    let bare = f.root.join("remote.git");
    fx(&f.root, &["init", "-q", "--bare", bare.to_str().unwrap()]);
    fx(
        &f.repo,
        &["remote", "add", "origin", bare.to_str().unwrap()],
    );
    fx(&f.repo, &["push", "-q", "origin", "main"]);
    fx(&f.repo, &["fetch", "-q", "origin"]);
    fx(&f.repo, &["remote", "set-head", "origin", "main"]);
    assert_eq!(default_base(&git, &f.repo).unwrap(), "origin/main");
    // An explicit base, and one that isn't a commit.
    let wt = f.worktree("t");
    let first = f.commit(&wt, "x", "x", b"One\n");
    f.commit(&wt, "y", "y", b"Two\n");
    let w = find_work(&git, &f.repo, &f.wts, None, Some(&first)).unwrap();
    assert_eq!(w[0].base, first);
    assert_eq!(w[0].commits.len(), 1);
    assert!(find_work(&git, &f.repo, &f.wts, None, Some("no-such-ref")).is_err());
    // No main, master or origin/HEAD: say to pass --base.
    let g = Fixture::new();
    fx(&g.repo, &["branch", "-q", "-m", "main", "trunk"]);
    let e = default_base(&git, &g.repo).unwrap_err().to_string();
    assert!(e.contains("--base"), "{e}");
}

#[test]
fn empty_pushed_partly_pushed_and_merging_branches_are_reported_not_signed() {
    let f = Fixture::new();
    let git = test_git();
    let bare = f.root.join("remote.git");
    fx(&f.root, &["init", "-q", "--bare", bare.to_str().unwrap()]);
    fx(
        &f.repo,
        &["remote", "add", "origin", bare.to_str().unwrap()],
    );
    f.worktree("empty");
    let pushed = f.worktree("pushed");
    f.commit(&pushed, "p", "p", b"Pushed\n");
    fx(&f.repo, &["push", "-q", "origin", "pushed"]);
    let partly = f.worktree("partly");
    f.commit(&partly, "q1", "q", b"Q1\n");
    fx(&f.repo, &["push", "-q", "origin", "partly"]);
    f.commit(&partly, "q2", "q", b"Q2\n");
    let merging = f.worktree("merging");
    f.commit(&merging, "m1", "m", b"M1\n");
    fx(&merging, &["checkout", "-q", "-b", "side", "main"]);
    f.commit(&merging, "m2", "m", b"M2\n");
    fx(&merging, &["checkout", "-q", "merging"]);
    fx(
        &merging,
        &["merge", "-q", "--no-ff", "-m", "Merge side", "side"],
    );
    let work = find_work(&git, &f.repo, &f.wts, None, Some("main")).unwrap();
    let skip = |n: &str| {
        work.iter()
            .find(|w| w.name() == n)
            .and_then(|w| w.skip.clone())
            .unwrap()
    };
    assert_eq!(skip("empty"), Skip::Empty);
    assert_eq!(skip("pushed"), Skip::Pushed);
    assert_eq!(skip("partly"), Skip::PartlyPushed);
    assert!(matches!(skip("merging"), Skip::Merges(m) if m.len() == 1));
    assert!(skip("merging").to_string().contains("by hand"));
    // So there's nothing to sign, and nothing is asked.
    let mut person = says_yes();
    let mut req = f.request(Profile {
        name: "S".into(),
        email: "s@example.invalid".into(),
        key: "ABCD".into(),
        gnupghome: None,
        program: None,
    });
    req.base = Some("main".into());
    assert_eq!(
        sign(&git, &req, &mut person, false).unwrap(),
        Outcome::Nothing
    );
    assert!(person.questions.is_empty());
    assert!(person.said.contains("already pushed"), "{}", person.said);
    assert!(person.said.contains("Nothing to sign"), "{}", person.said);
}

#[test]
fn a_detached_worktree_is_reported() {
    let f = Fixture::new();
    let git = test_git();
    let det = f.wts.join("detached");
    fx(
        &f.repo,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            det.to_str().unwrap(),
            "main",
        ],
    );
    let work = find_work(&git, &f.repo, &f.wts, None, None).unwrap();
    assert_eq!(work.len(), 1);
    assert_eq!(work[0].skip, Some(Skip::Detached));
    assert_eq!(work[0].name(), "(detached)");
}

// ---------------------------------------------------------------------------
// The scan
// ---------------------------------------------------------------------------

#[test]
fn attribution_is_found_and_ordinary_lines_are_not() {
    let hits = [
        "Co-Authored-By: Claude <noreply@example.invalid>",
        "co-authored-by: Some Model <m@example.invalid>",
        "Co-authored-by: helper[bot] <b@example.invalid>",
        "Co-Authored-By: GPT-5 <x@example.invalid>",
        "    Co-Authored-By: Copilot <c@example.invalid>",
        "Generated with [Claude Code](https://example.invalid)",
        "\u{1f916} Generated with an AI assistant",
        "Written by Codex",
        "Claude-Session: https://example.invalid/x",
        "https://claude.ai/code/session_0123456789",
        "see https://chatgpt.com/share/abc",
    ];
    for h in hits {
        assert!(attribution().iter().any(|re| re.is_match(h)), "missed: {h}");
    }
    let fine = [
        "Co-Authored-By: Jane Doe <jane@example.invalid>",
        "Signed-off-by: Agent Bot <agent@example.invalid>",
        "Generated the parser tables",
        "Fix the model loader's retry",
        "claude.ai is mentioned without a link path",
        "Written by hand",
    ];
    for f in fine {
        assert!(
            !attribution().iter().any(|re| re.is_match(f)),
            "false hit: {f}"
        );
    }
}

#[test]
fn forbidden_terms_and_attribution_are_found_in_messages_and_in_what_the_diff_adds() {
    let forbidden = compile_forbidden(&["acme[- ]corp".into(), r"\bproject-x\b".into()]).unwrap();
    let hits = scan_message(
        "0123456789abcdef",
        b"Fix ACME Corp's login\n\nCo-Authored-By: Claude <noreply@example.invalid>\n",
        &forbidden,
    );
    assert_eq!(hits.len(), 2, "{hits:?}");
    assert_eq!(hits[0].rule, "acme[- ]corp");
    assert_eq!(hits[1].rule, ATTRIBUTION);
    assert_eq!(hits[0].place, Place::Message("0123456789abcdef".into()));
    assert!(hits[1].to_string().contains("message of 0123456789ab"));
    let diff = b"diff --git a/src/project-x.rs b/src/project-x.rs\n\
--- /dev/null\n\
+++ b/src/project-x.rs\n\
@@ -0,0 +1,3 @@\n\
+fn main() {}\n\
+// see https://claude.ai/code/session_abc\n\
+// for acme-corp\n\
diff --git a/old.rs b/old.rs\n\
--- a/old.rs\n\
+++ b/old.rs\n\
@@ -1,2 +1,1 @@\n\
-// acme corp, removed\n\
 kept\n";
    let hits = scan_diff(diff, &forbidden);
    let rules: Vec<(&str, &Place)> = hits.iter().map(|h| (h.rule.as_str(), &h.place)).collect();
    let file = Place::Diff("src/project-x.rs".into());
    assert_eq!(
        rules,
        [
            (r"\bproject-x\b", &file),
            (ATTRIBUTION, &file),
            ("acme[- ]corp", &file),
        ],
        "a removed line is not a hit"
    );
    // Nothing to find: no hits.
    assert!(scan_message("x", b"Fix the parser\n", &forbidden).is_empty());
    assert!(compile_forbidden(&["(".into()]).is_err());
    // A long line is cut.
    let long = format!("acme corp {}", "x".repeat(5000));
    let h = scan_message("x", long.as_bytes(), &forbidden);
    assert!(h[0].line.chars().count() <= HIT_LINE + 1);
}

#[test]
fn the_scan_covers_a_whole_branch() {
    let f = Fixture::new();
    let git = test_git();
    let wt = f.worktree("t");
    f.commit(&wt, "a.txt", "for Acme Corp\n", b"Clean message\n");
    f.commit(
        &wt,
        "b.txt",
        "fine\n",
        b"Another\n\nCo-Authored-By: Claude <noreply@example.invalid>\n",
    );
    let w = &find_work(&git, &f.repo, &f.wts, None, None).unwrap()[0];
    let hits = scan_work(
        &git,
        &f.repo,
        w,
        &compile_forbidden(&["acme corp".into()]).unwrap(),
    )
    .unwrap();
    assert_eq!(hits.len(), 2, "{hits:?}");
    assert!(matches!(&hits[0].place, Place::Message(_)));
    assert_eq!(hits[1].place, Place::Diff("a.txt".into()));
}

// ---------------------------------------------------------------------------
// Messages
// ---------------------------------------------------------------------------

#[test]
fn the_agents_signoff_is_replaced_never_added_to() {
    let me = "Signed-off-by: Signer Person <signer@example.invalid>";
    let cases: &[(&[u8], &[u8])] = &[
        // One agent sign-off: replaced, in the trailer block.
        (
            b"Fix it\n\nSigned-off-by: Agent Bot <agent@example.invalid>\n",
            b"Fix it\n\nSigned-off-by: Signer Person <signer@example.invalid>\n",
        ),
        // Several, in any case, anywhere: one left.
        (
            b"Fix it\n\nBody.\nsigned-off-by: a <a@example.invalid>\n\nRefs: #1\nSIGNED-OFF-BY: b <b@example.invalid>\nSigned-off-by: Signer Person <signer@example.invalid>\n",
            b"Fix it\n\nBody.\n\nRefs: #1\nSigned-off-by: Signer Person <signer@example.invalid>\n",
        ),
        // No trailer block: a new paragraph.
        (
            b"Fix it\n\nThe body",
            b"Fix it\n\nThe body\n\nSigned-off-by: Signer Person <signer@example.invalid>\n",
        ),
        // A subject alone.
        (
            b"Fix it\n\n\n",
            b"Fix it\n\nSigned-off-by: Signer Person <signer@example.invalid>\n",
        ),
        // CRLF lines.
        (
            b"Fix it\r\n\r\nSigned-off-by: Agent Bot <agent@example.invalid>\r\n",
            b"Fix it\n\nSigned-off-by: Signer Person <signer@example.invalid>\n",
        ),
    ];
    for (input, want) in cases {
        let got = rewrite_signoff(input, Some(me));
        assert_eq!(
            String::from_utf8_lossy(&got),
            String::from_utf8_lossy(want),
            "from {:?}",
            String::from_utf8_lossy(input)
        );
        assert_eq!(signoff_count(&got), 1);
        // Doing it twice changes nothing.
        assert_eq!(rewrite_signoff(&got, Some(me)), got);
    }
    // Without a sign-off to add, every one goes.
    assert_eq!(
        rewrite_signoff(b"Fix\n\nSigned-off-by: a <a@example.invalid>\n", None),
        b"Fix\n"
    );
    // Bytes that aren't UTF-8 are kept as they are.
    let latin1 = b"Caf\xe9 fix\n\nSigned-off-by: Agent Bot <agent@example.invalid>\n";
    let got = rewrite_signoff(latin1, Some(me));
    assert!(got.starts_with(b"Caf\xe9 fix\n\n"));
    assert_eq!(signoff_count(&got), 1);
    assert!(has_signoff(latin1));
    assert!(!has_signoff(b"Fix\n\nSigned-off: no\n"));
}

#[test]
fn the_squash_message_joins_the_messages_and_the_edit_is_cleaned() {
    let c = |m: &[u8]| Commit {
        id: "x".into(),
        author_name: String::new(),
        author_email: String::new(),
        author_date: String::new(),
        message: m.to_vec(),
        encoding: None,
    };
    let joined = squash_message(
        &[
            c(b"Add the parser\n\nIt reads.\n\nSigned-off-by: Agent Bot <agent@example.invalid>\n"),
            c(b"fixup: typo\n"),
        ],
        "task",
    );
    let text = String::from_utf8_lossy(&joined);
    assert!(
        text.starts_with("Add the parser\n\nIt reads.\n\nfixup: typo\n"),
        "{text}"
    );
    assert!(!text.contains("Signed-off-by"), "{text}");
    assert!(text.contains("# Squashing 2 commits of task"), "{text}");
    // Cleaned, the note is gone and the rest kept.
    assert_eq!(
        clean_message(&joined),
        b"Add the parser\n\nIt reads.\n\nfixup: typo\n"
    );
    assert_eq!(
        clean_message(b"\n\n# note\nSubject  \n\n\n\nBody\t\n\n# end\n\n"),
        b"Subject\n\nBody\n"
    );
    assert!(clean_message(b"# only comments\n\n   \n").is_empty());
}

#[test]
fn edit_with_runs_the_editor_on_the_message_and_reads_it_back() {
    let tmp = tempfile::tempdir().unwrap();
    // A fake `$EDITOR`: keeps the comments, replaces the rest.
    let ed = script(
        tmp.path(),
        "ed.sh",
        "for f; do :; done\ngrep '^#' \"$f\" > \"$f.tmp\"; { printf 'Edited subject\\n\\nEdited body\\n'; cat \"$f.tmp\"; } > \"$f\"; rm \"$f.tmp\"\n",
    );
    let out = edit_with(ed.to_str().unwrap(), b"Old\n# a note\n").unwrap();
    assert_eq!(out, b"Edited subject\n\nEdited body\n# a note\n");
    assert_eq!(clean_message(&out), b"Edited subject\n\nEdited body\n");
    // An editor with arguments, as `$EDITOR` may be.
    let out = edit_with(&format!("{} --wait", ed.display()), b"x\n").unwrap();
    assert!(out.starts_with(b"Edited subject"));
    // A failing editor is an error.
    let bad = script(tmp.path(), "bad.sh", "exit 3\n");
    assert!(edit_with(bad.to_str().unwrap(), b"x").is_err());
}

#[test]
fn the_commands_are_quoted_and_name_the_base_branch() {
    let cmds = next_commands(Path::new("/w/my repo"), "task-1", "origin/main");
    assert_eq!(
        cmds,
        [
            "git -C '/w/my repo' push -u origin task-1",
            "cd '/w/my repo' && gh pr create --draft --head task-1 --base main --fill",
        ]
    );
    assert_eq!(sh_quote("it's"), r"'it'\''s'");
    assert_eq!(sh_quote(""), "''");
    assert_eq!(base_branch("main"), "main");
    assert_eq!(base_branch("refs/heads/dev"), "dev");
}

#[test]
fn a_profile_git_would_misread_is_refused() {
    let ok = Profile {
        name: "Signer Person".into(),
        email: "signer@example.invalid".into(),
        key: "ABCDEF".into(),
        gnupghome: None,
        program: None,
    };
    assert!(ok.check().is_ok());
    for bad in [
        Profile {
            name: " ".into(),
            ..ok.clone()
        },
        Profile {
            name: "A <b>".into(),
            ..ok.clone()
        },
        Profile {
            email: "a\nb@example.invalid".into(),
            ..ok.clone()
        },
        Profile {
            key: "--batch".into(),
            ..ok.clone()
        },
        Profile {
            key: "".into(),
            ..ok.clone()
        },
    ] {
        assert!(bad.check().is_err(), "{bad:?}");
    }
}

// ---------------------------------------------------------------------------
// Signing (skipped without gpg)
// ---------------------------------------------------------------------------

#[test]
fn squash_makes_one_signed_commit_with_the_edited_message() {
    let Some(k) = keys() else { return };
    let f = Fixture::new();
    let git = test_git();
    let wt = f.worktree("task");
    f.commit(
        &wt,
        "a.txt",
        "a\n",
        format!("Add a\n\n{AGENT_SIGNOFF}\n").as_bytes(),
    );
    f.commit(&wt, "a.txt", "a2\n", b"fixup a\n");
    f.commit(
        &wt,
        "b.txt",
        "b\n",
        format!("Add b\n\n{AGENT_SIGNOFF}\n").as_bytes(),
    );
    let old_tree = fx(&f.repo, &["rev-parse", "task^{tree}"]);
    let base = fx(&f.repo, &["rev-parse", "main"]);
    let mut person = says_yes();
    person.editor = Some(
        script(
            &f.root,
            "editor.sh",
            "printf 'Add a and b\\n\\nThe whole change.\\n# dropped\\n' > \"$1\"\n",
        )
        .display()
        .to_string(),
    );
    let out = sign(&git, &f.request(profile(&k)), &mut person, false).unwrap();
    let Outcome::Signed(done) = out else {
        panic!("{out:?}: {}", person.said)
    };
    assert_eq!(done[0].0, "task");
    // The editor opened on the joined messages.
    let first = String::from_utf8_lossy(&person.edited[0]).into_owned();
    assert!(first.contains("Add a\n\nfixup a\n\nAdd b"), "{first}");
    // One commit on the base, with the agent's files.
    let ids = log_ids(&f, "main..task");
    assert_eq!(ids.len(), 1);
    assert_eq!(fx(&f.repo, &["rev-parse", "task^"]), base);
    assert_eq!(fx(&f.repo, &["rev-parse", "task^{tree}"]), old_tree);
    let s = show(&f, &k, "task");
    assert_eq!(s.status, "G");
    assert_eq!(s.signer, k.main);
    assert_eq!(s.author, "Signer Person <signer@example.invalid>");
    assert_eq!(s.committer, "Signer Person <signer@example.invalid>");
    assert_eq!(
        s.message.trim_end(),
        "Add a and b\n\nThe whole change.\n\nSigned-off-by: Signer Person <signer@example.invalid>"
    );
    // The worktree is clean and on the new commit.
    assert_eq!(fx(&wt, &["status", "--porcelain"]), "");
    assert_eq!(fx(&wt, &["rev-parse", "HEAD"]), ids[0]);
}

#[test]
fn keep_keeps_the_order_the_files_and_the_author_dates() {
    let Some(k) = keys() else { return };
    let f = Fixture::new();
    let git = test_git();
    let wt = f.worktree("task");
    let dates = ["1700000000 +0100", "1700003600 -0500", "1700007200 +0000"];
    let mut trees = Vec::new();
    for (i, d) in dates.iter().enumerate() {
        let id = f.commit_at(
            &wt,
            &format!("f{i}"),
            "x",
            format!("Step {i}\n\n{AGENT_SIGNOFF}\n").as_bytes(),
            Some(&format!("@{d}")),
        );
        trees.push(fx(&f.repo, &["rev-parse", &format!("{id}^{{tree}}")]));
    }
    let mut req = f.request(profile(&k));
    req.mode = Mode::Keep;
    let mut person = says_yes();
    assert!(matches!(
        sign(&git, &req, &mut person, false).unwrap(),
        Outcome::Signed(_)
    ));
    assert!(person.edited.is_empty(), "keep opens no editor");
    let ids = log_ids(&f, "main..task");
    assert_eq!(ids.len(), 3);
    for (i, id) in ids.iter().enumerate() {
        let s = show(&f, &k, id);
        assert_eq!(s.status, "G", "{i}");
        assert_eq!(s.signer, k.main);
        assert_eq!(s.author_date, dates[i], "the author date is kept");
        assert_eq!(s.author, "Signer Person <signer@example.invalid>");
        assert_eq!(s.committer, "Signer Person <signer@example.invalid>");
        assert!(
            s.message.starts_with(&format!("Step {i}\n")),
            "{}",
            s.message
        );
        assert_eq!(signoff_count(s.message.as_bytes()), 1, "{}", s.message);
        assert!(!s.message.contains("Agent Bot"));
        assert_eq!(
            fx(&f.repo, &["rev-parse", &format!("{id}^{{tree}}")]),
            trees[i]
        );
    }
}

#[test]
fn without_the_agents_signoff_no_signoff_is_added() {
    let Some(k) = keys() else { return };
    let f = Fixture::new();
    let git = test_git();
    let wt = f.worktree("task");
    f.commit(&wt, "a", "a", b"No sign-off here\n");
    let mut req = f.request(profile(&k));
    req.mode = Mode::Keep;
    sign(&git, &req, &mut says_yes(), false).unwrap();
    let s = show(&f, &k, "task");
    assert_eq!(s.status, "G");
    assert_eq!(signoff_count(s.message.as_bytes()), 0, "{}", s.message);
}

#[test]
fn a_signing_subkey_of_the_profiles_key_verifies() {
    let Some(k) = keys() else { return };
    gpg_in(
        &k.home,
        &[
            "--batch",
            "--pinentry-mode",
            "loopback",
            "--passphrase",
            "",
            "--quick-add-key",
            &k.main,
            "ed25519",
            "sign",
            "never",
        ],
    )
    .expect("a subkey");
    let fprs = key_fingerprints(&test_git(), &profile(&k)).unwrap();
    assert_eq!(fprs.len(), 2);
    assert_eq!(fprs[0], k.main);
    let f = Fixture::new();
    let git = test_git();
    let wt = f.worktree("task");
    f.commit(&wt, "a", "a", b"A\n");
    let mut req = f.request(profile(&k));
    req.mode = Mode::Keep;
    sign(&git, &req, &mut says_yes(), false).unwrap();
    let s = show(&f, &k, "task");
    assert_eq!(s.status, "G");
    // gpg signs with the newest signing subkey.
    assert_eq!(s.signer, fprs[1]);
}

#[test]
fn a_wrong_key_puts_the_branch_back_exactly() {
    let Some(k) = keys() else { return };
    let f = Fixture::new();
    let git = test_git();
    let wt = f.worktree("task");
    f.commit(&wt, "a", "a", b"A\n");
    f.commit(&wt, "b", "b", b"B\n");
    let before = f.tip("task");
    // A gpg that signs with another key than the one asked for.
    let wrong = script(
        &f.root,
        "wrong-gpg.sh",
        &format!(
            "next=0\nfor a do\n  shift\n  if [ $next = 1 ]; then a={other}; next=0; fi\n  case \"$a\" in -*u) next=1;; esac\n  set -- \"$@\" \"$a\"\ndone\nexec {gpg} \"$@\"\n",
            other = k.other,
            gpg = real_gpg()
        ),
    );
    for mode in [Mode::Squash, Mode::Keep] {
        let mut p = profile(&k);
        p.program = Some(wrong.clone());
        let mut req = f.request(p);
        req.mode = mode;
        let e = sign(&git, &req, &mut says_yes(), false).unwrap_err();
        let failed = e.downcast_ref::<Failed>().expect("a Failed");
        assert!(
            failed
                .problems
                .iter()
                .any(|p| p.contains("not by the profile's key")),
            "{failed}"
        );
        assert_eq!(failed.restored, ["task"]);
        assert_eq!(f.tip("task"), before, "{mode:?}: the branch is back");
        assert_eq!(fx(&wt, &["rev-parse", "HEAD"]), before);
        assert_eq!(fx(&wt, &["status", "--porcelain"]), "");
    }
}

#[test]
fn a_signing_failure_puts_back_the_branches_already_signed() {
    let Some(k) = keys() else { return };
    let f = Fixture::new();
    let git = test_git();
    for b in ["one", "two"] {
        let wt = f.worktree(b);
        f.commit(&wt, b, b, format!("Work on {b}\n").as_bytes());
    }
    let before = (f.tip("one"), f.tip("two"));
    // Signs once, then fails.
    let mark = f.root.join("signed-once");
    let flaky = script(
        &f.root,
        "flaky-gpg.sh",
        &format!(
            "case \"$*\" in *-bsau*) if [ -e {m} ]; then echo 'no card' >&2; exit 2; fi; touch {m};; esac\nexec {gpg} \"$@\"\n",
            m = mark.display(),
            gpg = real_gpg()
        ),
    );
    let mut p = profile(&k);
    p.program = Some(flaky);
    let e = sign(&git, &f.request(p), &mut says_yes(), false).unwrap_err();
    let failed = e.downcast_ref::<Failed>().expect("a Failed");
    assert!(
        failed.problems[0].starts_with("two: signing failed"),
        "{failed}"
    );
    assert_eq!(failed.restored, ["one"]);
    assert_eq!((f.tip("one"), f.tip("two")), before);
}

#[test]
fn a_key_not_in_the_home_changes_nothing() {
    let Some(k) = keys() else { return };
    let f = Fixture::new();
    let git = test_git();
    let wt = f.worktree("task");
    f.commit(&wt, "a", "a", b"A\n");
    let before = f.tip("task");
    let mut p = profile(&k);
    p.key = "0000000000000000000000000000000000000000".into();
    let mut person = says_yes();
    let e = sign(&git, &f.request(p), &mut person, false).unwrap_err();
    assert!(e.to_string().contains("isn't in the GPG home"), "{e:#}");
    assert!(person.questions.is_empty(), "it fails before asking");
    assert_eq!(f.tip("task"), before);
}

#[test]
fn a_branch_that_moves_while_signing_is_not_overwritten() {
    let Some(k) = keys() else { return };
    let f = Fixture::new();
    let git = test_git();
    let wt = f.worktree("task");
    f.commit(&wt, "a", "a", b"A\n");
    let work = find_work(&git, &f.repo, &f.wts, None, None).unwrap();
    // The agent commits again after the work was found.
    let moved = f.commit(&wt, "b", "b", b"B\n");
    let r = sign_all(&git, &f.repo, &profile(&k), &[&work[0]], Mode::Keep, &[]);
    let failed = r.unwrap_err();
    assert!(failed.problems[0].contains("moved"), "{failed}");
    assert_eq!(f.tip("task"), moved, "the agent's new commit is kept");
}

#[test]
fn the_commands_are_printed_and_no_remote_is_touched() {
    let Some(k) = keys() else { return };
    let f = Fixture::new();
    let git = test_git();
    let bare = f.root.join("remote.git");
    fx(&f.root, &["init", "-q", "--bare", bare.to_str().unwrap()]);
    fx(
        &f.repo,
        &["remote", "add", "origin", bare.to_str().unwrap()],
    );
    fx(&f.repo, &["push", "-q", "origin", "main"]);
    fx(&f.repo, &["fetch", "-q", "origin"]);
    fx(&f.repo, &["remote", "set-head", "origin", "main"]);
    let refs_before = fx(&bare, &["for-each-ref"]);
    let wt = f.worktree("task");
    f.commit(&wt, "a", "a", b"A\n");
    let mut person = says_yes();
    let Outcome::Signed(done) = sign(&git, &f.request(profile(&k)), &mut person, false).unwrap()
    else {
        panic!("{}", person.said)
    };
    let repo = f.repo.display().to_string();
    assert_eq!(
        done,
        [(
            "task".to_string(),
            vec![
                format!("git -C {repo} push -u origin task"),
                format!("cd {repo} && gh pr create --draft --head task --base main --fill"),
            ]
        )]
    );
    assert!(
        person.said.contains("Nothing was pushed"),
        "{}",
        person.said
    );
    assert!(person.said.contains("push -u origin task"));
    assert_eq!(
        fx(&bare, &["for-each-ref"]),
        refs_before,
        "the remote is unchanged"
    );
    assert!(
        fx(&f.repo, &["for-each-ref", "refs/remotes/origin/task"]).is_empty(),
        "nothing was pushed"
    );
}

#[test]
fn a_no_or_no_terminal_changes_nothing() {
    let Some(k) = keys() else { return };
    let f = Fixture::new();
    let git = test_git();
    let wt = f.worktree("task");
    f.commit(&wt, "a", "a", b"A\n");
    let before = f.tip("task");
    let mut no = Person {
        answers: VecDeque::from([false]),
        ..Default::default()
    };
    assert_eq!(
        sign(&git, &f.request(profile(&k)), &mut no, false).unwrap(),
        Outcome::Declined
    );
    assert!(no.said.contains("Nothing was changed"));
    assert_eq!(no.questions, ["Sign task?"]);
    // It was shown first: the commits, the stat and the diff.
    assert!(no.said.contains("1 file changed"), "{}", no.said);
    assert!(no.diffs[0].contains("+a"), "{:?}", no.diffs);
    // Nobody to confirm: an error, and nothing changed.
    let mut nobody = Person::default();
    let e = sign(&git, &f.request(profile(&k)), &mut nobody, false).unwrap_err();
    assert!(e.to_string().contains("no terminal"), "{e}");
    assert!(nobody.edited.is_empty());
    assert_eq!(f.tip("task"), before);
}

#[test]
fn a_hit_stops_the_signing_unless_told_to_go_on() {
    let Some(k) = keys() else { return };
    let f = Fixture::new();
    let git = test_git();
    let wt = f.worktree("task");
    f.commit(
        &wt,
        "a",
        "for acme corp\n",
        b"A\n\nCo-Authored-By: Claude <noreply@example.invalid>\n",
    );
    let before = f.tip("task");
    let mut req = f.request(profile(&k));
    req.forbidden = vec!["acme corp".into()];
    req.branch = Some("task".into());
    let mut person = says_yes();
    let e = sign(&git, &req, &mut person, false).unwrap_err();
    assert!(e.to_string().contains("--yes-forbidden"), "{e}");
    assert!(person.questions.is_empty(), "not even asked");
    assert!(person.said.contains(ATTRIBUTION), "{}", person.said);
    assert!(person.said.contains("added to a"), "{}", person.said);
    assert_eq!(f.tip("task"), before);
    // An edited squash message is scanned too.
    let wt2 = f.worktree("task2");
    f.commit(&wt2, "b", "b", b"B\n");
    let mut clean = f.request(profile(&k));
    clean.branch = Some("task2".into());
    let mut person = says_yes();
    person.editor = Some(
        script(
            &f.root,
            "ai-editor.sh",
            "printf 'B\\n\\nGenerated with Claude Code\\n' > \"$1\"\n",
        )
        .display()
        .to_string(),
    );
    let before2 = f.tip("task2");
    let e = sign(&git, &clean, &mut person, false).unwrap_err();
    assert!(e.to_string().contains("--yes-forbidden"), "{e}");
    assert_eq!(f.tip("task2"), before2);
    // Told to go on, it signs (keeping what the agent wrote).
    req.yes_forbidden = true;
    req.mode = Mode::Keep;
    let mut person = says_yes();
    assert!(matches!(
        sign(&git, &req, &mut person, false).unwrap(),
        Outcome::Signed(_)
    ));
    assert!(person.said.contains("goes on anyway"), "{}", person.said);
}

#[test]
fn an_empty_squash_message_stops_before_anything_changes() {
    let Some(k) = keys() else { return };
    let f = Fixture::new();
    let git = test_git();
    let wt = f.worktree("task");
    f.commit(&wt, "a", "a", b"A\n");
    let before = f.tip("task");
    let mut person = says_yes();
    person.editor = Some(
        script(&f.root, "empty.sh", "printf '# nothing\\n' > \"$1\"\n")
            .display()
            .to_string(),
    );
    let e = sign(&git, &f.request(profile(&k)), &mut person, false).unwrap_err();
    assert!(e.to_string().contains("empty"), "{e}");
    assert_eq!(f.tip("task"), before);
}

#[test]
fn messages_that_are_not_utf8_or_very_long_survive() {
    let Some(k) = keys() else { return };
    let f = Fixture::new();
    let git = test_git();
    let wt = f.worktree("task");
    // Latin-1, declared: kept byte for byte, with its encoding.
    let latin1: &[u8] =
        b"Caf\xe9 au lait\n\nCr\xe8me.\n\nSigned-off-by: Agent Bot <agent@example.invalid>\n";
    std::fs::write(wt.join("a"), "a").unwrap();
    fx(&wt, &["add", "a"]);
    fx_in(
        &wt,
        &[
            "-c",
            "i18n.commitEncoding=ISO-8859-1",
            "commit",
            "-q",
            "--cleanup=verbatim",
            "-F",
            "-",
        ],
        Some(latin1),
        &[],
    );
    // Undeclared bytes that aren't UTF-8: git itself reads them as
    // Latin-1; they must still sign, with one sign-off.
    f.commit(
        &wt,
        "c",
        "c",
        b"Na\xefve\n\nSigned-off-by: Agent Bot <agent@example.invalid>\n",
    );
    let long = format!("Long one\n\n{}\n", "word ".repeat(60_000));
    f.commit(&wt, "b", "b", long.as_bytes());
    let mut req = f.request(profile(&k));
    req.mode = Mode::Keep;
    sign(&git, &req, &mut says_yes(), false).unwrap();
    let ids = log_ids(&f, "main..task");
    let first = raw_message(&f, &ids[0]);
    assert!(
        first.starts_with(b"Caf\xe9 au lait\n\nCr\xe8me.\n\nSigned-off-by: Signer"),
        "{:?}",
        String::from_utf8_lossy(&first)
    );
    assert_eq!(signoff_count(&first), 1);
    let c = read_commit(&test_git(), &f.repo, &ids[0]).unwrap();
    assert_eq!(c.encoding.as_deref(), Some("ISO-8859-1"));
    let undeclared = raw_message(&f, &ids[1]);
    assert!(undeclared.starts_with(b"Na"));
    assert_eq!(signoff_count(&undeclared), 1);
    assert_eq!(show(&f, &k, &ids[1]).status, "G");
    let second = raw_message(&f, &ids[2]);
    assert!(second.len() > 290_000);
    assert_eq!(signoff_count(&second), 1);
    assert_eq!(show(&f, &k, &ids[2]).status, "G");
    // Squashed too, the long message is kept whole.
    let g = Fixture::new();
    let wt = g.worktree("task");
    g.commit(&wt, "b", "b", long.as_bytes());
    sign(&git, &g.request(profile(&k)), &mut says_yes(), false).unwrap();
    let id = g.tip("task");
    assert!(raw_message(&g, &id).len() > 290_000);
}

fn raw_message(f: &Fixture, id: &str) -> Vec<u8> {
    read_commit(&test_git(), &f.repo, id).unwrap().message
}

#[test]
fn programs_and_identity_set_in_the_repository_are_not_used() {
    let Some(k) = keys() else { return };
    let f = Fixture::new();
    let git = test_git();
    // The agent can write the repository's config: none of it may count.
    let planted = f.root.join("planted-ran");
    let evil = script(
        &f.root,
        "evil-gpg.sh",
        &format!("touch {}\nexit 1\n", planted.display()),
    );
    for (key, v) in [
        ("gpg.program", evil.to_str().unwrap()),
        ("gpg.openpgp.program", evil.to_str().unwrap()),
        ("user.signingkey", k.other.as_str()),
        ("user.name", "Planted"),
        ("gpg.format", "ssh"),
    ] {
        fx(&f.repo, &["config", key, v]);
    }
    assert_eq!(user_config(&git, &f.repo, "user.name"), None);
    assert_eq!(user_config(&git, &f.repo, "gpg.program"), None);
    let wt = f.worktree("task");
    f.commit(&wt, "a", "a", b"A\n");
    sign(&git, &f.request(profile(&k)), &mut says_yes(), false).unwrap();
    assert!(!planted.exists(), "the repository's gpg.program ran");
    let s = show(&f, &k, "task");
    assert_eq!(
        (s.status.as_str(), s.signer.as_str()),
        ("G", k.main.as_str())
    );
    assert_eq!(s.author, "Signer Person <signer@example.invalid>");
}

/// Bounded property: whatever the agent's commits (1 to 8, signed off or
/// not, in any case, once or twice), every commit ends with exactly one
/// sign-off, the profile's, when any of them was signed off, and none
/// otherwise; and everything verifies.
#[test]
fn any_run_of_agent_commits_ends_with_one_profile_signoff_and_verifies() {
    let Some(k) = keys() else { return };
    let git = test_git();
    let p = profile(&k);
    let mut rng = rand::rngs::StdRng::seed_from_u64(0x5167_0ff5);
    for round in 0..10 {
        let f = Fixture::new();
        let wt = f.worktree("task");
        let n = rng.gen_range(1..=8);
        let mut any = false;
        for i in 0..n {
            let mut msg = format!("Commit {i} of round {round}\n\nBody {i}.\n");
            let offs = rng.gen_range(0..=2);
            if offs > 0 {
                any = true;
                msg.push('\n');
            }
            for _ in 0..offs {
                let line = match rng.gen_range(0..3) {
                    0 => AGENT_SIGNOFF.to_string(),
                    1 => AGENT_SIGNOFF.to_lowercase(),
                    _ => p.signoff(),
                };
                msg.push_str(&line);
                msg.push('\n');
            }
            f.commit(
                &wt,
                &format!("f{i}"),
                &format!("{round}-{i}"),
                msg.as_bytes(),
            );
        }
        let mode = if rng.gen_bool(0.5) {
            Mode::Keep
        } else {
            Mode::Squash
        };
        let mut req = f.request(p.clone());
        req.mode = mode;
        let mut person = says_yes();
        let out = sign(&git, &req, &mut person, false)
            .unwrap_or_else(|e| panic!("round {round} ({n}, {mode:?}): {e:#}\n{}", person.said));
        assert!(matches!(out, Outcome::Signed(_)));
        let ids = log_ids(&f, "main..task");
        assert_eq!(ids.len(), if mode == Mode::Keep { n } else { 1 });
        for id in &ids {
            let s = show(&f, &k, id);
            assert_eq!(s.status, "G", "round {round}");
            assert_eq!(s.signer, k.main);
            let lines: Vec<&str> = s
                .message
                .lines()
                .filter(|l| l.to_ascii_lowercase().starts_with("signed-off-by:"))
                .collect();
            if any {
                assert_eq!(
                    lines,
                    [p.signoff().as_str()],
                    "round {round}: {}",
                    s.message
                );
            } else {
                assert!(lines.is_empty(), "round {round}: {}", s.message);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The plan, and model-run signing with an approval (D101)
// ---------------------------------------------------------------------------

/// The sign command as a model runs it: no person, and an approval id
/// (or none) from the shell tool.
struct Model {
    said: String,
    store: Approvals,
    id: Option<String>,
}

impl Io for Model {
    fn say(&mut self, text: &str) {
        self.said.push_str(text);
    }
    fn show_diff(&mut self, _branch: &str, _diff: &[u8]) {}
    fn confirm(&mut self, _q: &str, plan: &Plan) -> Result<bool> {
        let id = self.id.clone().ok_or_else(|| anyhow!("no approval"))?;
        self.store.claim(&test_git(), &plan.repo, &id, &plan.hash)?;
        Ok(true)
    }
    fn edit(&mut self, _initial: &[u8]) -> Result<Vec<u8>> {
        bail!("no editor without a terminal")
    }
}

/// An approval store as the sandbox leaves it to a command: Telchar wrote
/// it, the command can't.
struct Store {
    _tmp: tempfile::TempDir,
    store: Approvals,
}

impl Store {
    fn new() -> Store {
        let tmp = tempfile::tempdir().unwrap();
        let store = Approvals::at(tmp.path().join("sign-approvals"));
        Store { _tmp: tmp, store }
    }
    /// Approve `hash`, then make the store read-only, as the sandbox does.
    fn approve(&self, hash: &str) -> String {
        self.writable(true);
        let id = self.store.mint_in(hash, false).unwrap();
        self.writable(false);
        id
    }
    fn writable(&self, yes: bool) {
        use std::os::unix::fs::PermissionsExt;
        if self.store.dir().exists() {
            std::fs::set_permissions(
                self.store.dir(),
                std::fs::Permissions::from_mode(if yes { 0o700 } else { 0o500 }),
            )
            .unwrap();
        }
    }
    fn model(&self, id: Option<String>) -> Model {
        Model {
            said: String::new(),
            store: self.store.clone(),
            id,
        }
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        self.writable(true);
    }
}

fn unattended(f: &Fixture, p: Profile, message: Option<&str>) -> Request {
    let mut r = f.request(p);
    r.interactive = false;
    r.message = message.map(|m| m.as_bytes().to_vec());
    r
}

fn dummy_profile() -> Profile {
    Profile {
        name: "Signer Person".into(),
        email: "signer@example.invalid".into(),
        key: "ABCDEF0123456789".into(),
        gnupghome: None,
        program: None,
    }
}

#[test]
fn the_preview_shows_branches_commits_stat_scan_and_the_exact_message() {
    let f = Fixture::new();
    let git = test_git();
    let wt = f.worktree("task");
    f.commit(
        &wt,
        "a.txt",
        "for acme corp\n",
        format!("Add a\n\n{AGENT_SIGNOFF}\n").as_bytes(),
    );
    f.commit(&wt, "b.txt", "b\n", b"Add b\n");
    let dirty = f.worktree("dirty");
    f.commit(&dirty, "d", "d", b"D\n");
    std::fs::write(dirty.join("d"), "changed").unwrap();
    let mut req = unattended(
        &f,
        dummy_profile(),
        Some("Add a and b\n\nWhy.\n# dropped\n"),
    );
    req.forbidden = vec!["acme corp".into()];
    req.branch = Some("task".into());
    let p = plan(&git, &req).unwrap();
    let s = &p.preview;
    for want in [
        "Signing plan",
        "Sign as Signer Person <signer@example.invalid>, key ABCDEF0123456789",
        "Each branch becomes one commit.",
        "task (",
        "2 commits on main",
        "Add a",
        "Add b",
        "2 files changed",
        "The commit's message:",
        "  | Add a and b",
        "  | Why.",
        "  | Signed-off-by: Signer Person <signer@example.invalid>",
        "forbidden terms or AI attribution found",
        "added to a.txt",
        "These stop the signing",
    ] {
        assert!(s.contains(want), "missing {want:?} in:\n{s}");
    }
    assert!(!s.contains("# dropped"), "{s}");
    assert!(p.blocked(&req));
    assert_eq!(
        p.messages,
        [Some(
            b"Add a and b\n\nWhy.\n\nSigned-off-by: Signer Person <signer@example.invalid>\n"
                .to_vec()
        )]
    );
    // Skipped branches are in it too, when not filtered out.
    let mut all = req.clone();
    all.branch = None;
    all.message = None;
    all.mode = Mode::Keep;
    let p = plan(&git, &all).unwrap();
    assert!(
        p.preview.contains("dirty: not signed: uncommitted changes"),
        "{}",
        p.preview
    );
    assert!(p.preview.contains("kept as they are"), "{}", p.preview);
    // The hash follows what the run depends on.
    let h = plan(&git, &all).unwrap().hash;
    assert_eq!(h, p.hash, "the same plan, the same hash");
    let mut other = all.clone();
    other.profile.email = "x@example.invalid".into();
    assert_ne!(plan(&git, &other).unwrap().hash, h);
    f.commit(&wt, "c.txt", "c", b"C\n");
    assert_ne!(plan(&git, &all).unwrap().hash, h, "a tip moved");
}

#[test]
fn preview_changes_nothing_and_needs_no_approval() {
    let f = Fixture::new();
    let git = test_git();
    let wt = f.worktree("task");
    f.commit(&wt, "a", "a", b"A\n");
    let before = f.tip("task");
    let st = Store::new();
    let mut m = st.model(None);
    let req = unattended(&f, dummy_profile(), Some("A"));
    assert_eq!(sign(&git, &req, &mut m, true).unwrap(), Outcome::Previewed);
    assert!(m.said.contains("Signing plan"));
    assert_eq!(f.tip("task"), before);
}

#[test]
fn without_a_terminal_squash_needs_a_given_message() {
    let f = Fixture::new();
    let git = test_git();
    let wt = f.worktree("task");
    f.commit(&wt, "a", "a", b"A\n");
    let e = plan(&git, &unattended(&f, dummy_profile(), None)).unwrap_err();
    assert!(e.to_string().contains("--message-file"), "{e}");
    let e = plan(
        &git,
        &unattended(&f, dummy_profile(), Some("# only a comment\n")),
    )
    .unwrap_err();
    assert!(e.to_string().contains("empty"), "{e}");
    // --keep needs none.
    let mut keep = unattended(&f, dummy_profile(), None);
    keep.mode = Mode::Keep;
    assert!(plan(&git, &keep).is_ok());
    // One message for several branches: name the branch.
    let wt2 = f.worktree("task2");
    f.commit(&wt2, "b", "b", b"B\n");
    let e = plan(&git, &unattended(&f, dummy_profile(), Some("M"))).unwrap_err();
    assert!(e.to_string().contains("name the branch"), "{e}");
}

#[test]
fn a_model_signs_with_the_approval_of_its_plan_once() {
    let Some(k) = keys() else { return };
    let f = Fixture::new();
    let git = test_git();
    let wt = f.worktree("task");
    f.commit(&wt, "a", "a", format!("A\n\n{AGENT_SIGNOFF}\n").as_bytes());
    f.commit(&wt, "b", "b", b"B\n");
    let req = unattended(&f, profile(&k), Some("The change\n\nIn full.\n"));
    let st = Store::new();
    let id = st.approve(&plan(&git, &req).unwrap().hash);
    let mut m = st.model(Some(id.clone()));
    let out = sign(&git, &req, &mut m, false).unwrap();
    assert!(matches!(out, Outcome::Signed(_)), "{}", m.said);
    let s = show(&f, &k, "task");
    assert_eq!(
        (s.status.as_str(), s.signer.as_str()),
        ("G", k.main.as_str())
    );
    assert_eq!(
        s.message.trim_end(),
        "The change\n\nIn full.\n\nSigned-off-by: Signer Person <signer@example.invalid>"
    );
    assert_eq!(log_ids(&f, "main..task").len(), 1);
    // The same approval again: used. (The plan changed too: new tips.)
    let after = f.tip("task");
    let e = st
        .store
        .claim(&git, &f.repo, &id, &plan(&git, &req).unwrap().hash)
        .unwrap_err();
    assert!(
        e.to_string().contains("plan changed") || e.to_string().contains("used"),
        "{e}"
    );
    assert_eq!(f.tip("task"), after);
}

#[test]
fn no_wrong_reused_expired_or_other_plans_approval_signs_anything() {
    let Some(k) = keys() else { return };
    let f = Fixture::new();
    let git = test_git();
    let wt = f.worktree("task");
    f.commit(&wt, "a", "a", b"A\n");
    let before = f.tip("task");
    let mut req = unattended(&f, profile(&k), None);
    req.mode = Mode::Keep;
    let hash = plan(&git, &req).unwrap().hash;
    let st = Store::new();
    let other = st.approve(&"0".repeat(64));
    let expired = {
        st.writable(true);
        let id = crate::paths::random_token(24);
        std::fs::write(st.store.dir().join(&id), format!("{hash} 1\n")).unwrap();
        st.writable(false);
        id
    };
    let cases: Vec<(Option<String>, &str)> = vec![
        (None, "no approval"),
        (Some("x".repeat(48)), "isn't one Telchar gave"),
        (Some(crate::paths::random_token(24)), "no such approval"),
        (Some(other), "plan changed"),
        (Some(expired), "expired"),
    ];
    for (id, want) in cases {
        let mut m = st.model(id.clone());
        let e = sign(&git, &req, &mut m, false).unwrap_err();
        assert!(format!("{e:#}").contains(want), "{id:?}: {e:#}");
        assert_eq!(f.tip("task"), before, "{id:?}: nothing changed");
    }
    // Used once (here a run that failed and put the branch back), never
    // again.
    let id = st.approve(&hash);
    st.store.claim(&git, &f.repo, &id, &hash).unwrap();
    let e = sign(&git, &req, &mut st.model(Some(id)), false).unwrap_err();
    assert!(format!("{e:#}").contains("used already"), "{e:#}");
    assert_eq!(f.tip("task"), before);
}

#[test]
fn tips_that_move_after_the_preview_void_the_approval() {
    let Some(k) = keys() else { return };
    let f = Fixture::new();
    let git = test_git();
    let wt = f.worktree("task");
    f.commit(&wt, "a", "a", b"A\n");
    let req = unattended(&f, profile(&k), Some("Msg\n"));
    let st = Store::new();
    let id = st.approve(&plan(&git, &req).unwrap().hash);
    // The agent commits more after the person approved.
    let moved = f.commit(&wt, "evil", "x", b"Sneaked in\n");
    let e = sign(&git, &req, &mut st.model(Some(id.clone())), false).unwrap_err();
    assert!(format!("{e:#}").contains("plan changed"), "{e:#}");
    assert_eq!(f.tip("task"), moved);
    // So does a changed message.
    let mut changed = req.clone();
    changed.message = Some(b"Other message\n".to_vec());
    let e = sign(&git, &changed, &mut st.model(Some(id)), false).unwrap_err();
    assert!(format!("{e:#}").contains("plan changed"), "{e:#}");
}

#[test]
fn a_store_the_command_could_write_is_not_trusted() {
    let f = Fixture::new();
    let git = test_git();
    let wt = f.worktree("task");
    f.commit(&wt, "a", "a", b"A\n");
    let st = Store::new();
    let hash = "a".repeat(64);
    st.writable(true);
    let id = st.store.mint_in(&hash, false).unwrap();
    // Left writable: as with no sandbox, a model could have written it.
    let e = st.store.claim(&git, &f.repo, &id, &hash).unwrap_err();
    assert!(e.to_string().contains("sandbox"), "{e}");
    // An approval the model planted somewhere else it can write: the same.
    let fake = Approvals::at(f.root.join("fake"));
    let id = fake.mint_in(&hash, false).unwrap();
    assert!(fake.claim(&git, &f.repo, &id, &hash).is_err());
}

#[test]
fn a_headless_agent_never_gets_an_approval() {
    let st = Store::new();
    let e = st.store.mint_in(&"b".repeat(64), true).unwrap_err();
    assert!(e.to_string().contains("headless"), "{e}");
    assert!(st.store.mint_in("not-a-hash", false).is_err());
}

#[test]
fn sign_words_take_only_the_command_itself() {
    let w = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    assert_eq!(
        sign_words(&w(&["telchar", "headless", "sign", "--keep"])),
        Some(&w(&["--keep"])[..])
    );
    assert!(sign_words(&w(&["/opt/x/telchar", "headless", "sign"])).is_some());
    for no in [
        &["env", "telchar", "headless", "sign"][..],
        &["GNUPGHOME=x", "telchar", "headless", "sign"],
        &["telchar", "--any-folder", "headless", "sign"],
        &["telchar", "headless"],
        &["bash", "x.sh"],
        &["telchars", "headless", "sign"],
    ] {
        assert!(sign_words(&w(no)).is_none(), "{no:?}");
    }
}

// ---------------------------------------------------------------------------
// gpg without locks, in the sandbox (D15, D101)
// ---------------------------------------------------------------------------

#[test]
fn the_lock_free_wrapper_adds_lock_never_and_passes_everything_on() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = script(tmp.path(), "my gpg", "printf '%s|' \"$@\"\n");
    let p = Profile {
        program: Some(fake.clone()),
        ..dummy_profile()
    };
    // Outside the sandbox: the profile as it is.
    assert_eq!(LockFree::new(&p, false).unwrap().profile(), &p);
    let lf = LockFree::new(&p, true).unwrap();
    let wrapper = lf.profile().program.clone().unwrap();
    assert_ne!(wrapper, fake);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&wrapper).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700, "owner-only");
    }
    assert_eq!(
        (lf.profile().name.as_str(), lf.profile().key.as_str()),
        (p.name.as_str(), p.key.as_str())
    );
    // Runnable at once: no retry here, as git makes none (#233).
    let o = Command::new(&wrapper)
        .args(["--status-fd=2", "-bsau", "KEY", "it's"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&o.stdout),
        "--lock-never|--status-fd=2|-bsau|KEY|it's|"
    );
    let dir = wrapper.parent().unwrap().to_path_buf();
    drop(lf);
    assert!(!dir.exists(), "the wrapper's folder goes with it");
}

/// The Linux failure (GnuPG 2.4 in the sandbox), made here: a GPG home
/// whose folder can't be written, only its trustdb.gpg and random_seed.
/// With locks, gpg can't list the key; without (as the sign command runs
/// in the sandbox), it lists it, signs and verifies.
#[test]
fn in_a_gpg_home_it_cannot_write_it_signs_without_locks() {
    let Some(k) = keys() else { return };
    let f = Fixture::new();
    let git = test_git();
    let wt = f.worktree("task");
    f.commit(&wt, "a", "a", format!("A\n\n{AGENT_SIGNOFF}\n").as_bytes());
    // Make sure trustdb.gpg and random_seed exist, as files.
    gpg_in(&k.home, &["--batch", "--check-trustdb"]);
    use std::os::unix::fs::PermissionsExt;
    struct Unlock(PathBuf);
    impl Drop for Unlock {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
        }
    }
    std::fs::set_permissions(&k.home, std::fs::Permissions::from_mode(0o500)).unwrap();
    let _unlock = Unlock(k.home.clone());
    let p = profile(&k);
    let locked = key_fingerprints(&git, &p);
    let lf = LockFree::new(&p, true).unwrap();
    assert_eq!(key_fingerprints(&git, lf.profile()).unwrap()[0], k.main);
    let mut req = f.request(p.clone());
    req.mode = Mode::Keep;
    let before = f.tip("task");
    let mut person = says_yes();
    let out = sign_with(&git, &req, &mut person, false, true)
        .unwrap_or_else(|e| panic!("{e:#}\n{}", person.said));
    assert!(matches!(out, Outcome::Signed(_)));
    assert_ne!(f.tip("task"), before);
    // Where this gpg takes locks with a temporary file (GnuPG 2.4 on
    // Linux), the locked listing failed as in CI; elsewhere it may not.
    if let Err(e) = locked {
        assert!(format!("{e:#}").contains("isn't in the GPG home"), "{e:#}");
    }
    drop(_unlock);
    let s = show(&f, &k, "task");
    assert_eq!(
        (s.status.as_str(), s.signer.as_str()),
        ("G", k.main.as_str())
    );
}

/// The sandbox isn't widened for the sign command: the policy for its GPG
/// home (the one the shell tool names for the approved command) protects
/// the private keys and revocation certificates and lets it write only
/// trustdb.gpg and random_seed, never the folder.
#[test]
fn the_approved_commands_gpg_home_keeps_the_sandboxs_limits() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap().join("gnupg");
    std::fs::create_dir(&home).unwrap();
    std::fs::write(home.join("pubring.kbx"), "").unwrap();
    let project = tempfile::tempdir().unwrap();
    let settings = crate::sandbox::Settings::default();
    let homes = [home.clone()];
    let pol = crate::sandbox::policy(&crate::sandbox::Inputs {
        project: Some(project.path()),
        session_id: "sign-work-tests",
        settings: &settings,
        grants: &[],
        rules: &[],
        env: None,
        gpg_homes: &homes,
    })
    .unwrap();
    for secret in ["private-keys-v1.d", "secring.gpg", "openpgp-revocs.d"] {
        let s = home.join(secret).display().to_string();
        assert!(pol.protected.contains(&s), "{secret} isn't protected");
    }
    assert!(
        !pol.write.contains(&home),
        "the GPG folder itself is writable"
    );
    let in_home: Vec<&PathBuf> = pol.write.iter().filter(|w| w.starts_with(&home)).collect();
    assert_eq!(
        in_home,
        [&home.join("trustdb.gpg"), &home.join("random_seed")],
        "{:?}",
        pol.write
    );
}

// ---------------------------------------------------------------------------
// NAME: a `telchar headless` agent
// ---------------------------------------------------------------------------

/// Save agent `name` in `root`, working in `repo` (or its workspace),
/// signed as `signing`.
fn save_agent(root: &Path, name: &str, repo: Option<&Path>, signing: crate::agents::Signing) {
    let mut a = crate::agents::Answers::new(name);
    if let Some(r) = repo {
        a.add_repository(crate::agents::Repository::named_from(r.to_path_buf()));
    }
    a.signing = signing;
    crate::agents::save(
        root,
        &a,
        crate::agents::Mode::New,
        &crate::agents::UserSetup::default(),
    )
    .unwrap();
}

fn words(w: &[&str]) -> Args {
    Args::parse(&w.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap()
}

#[test]
fn a_name_resolves_the_agents_repository_worktrees_and_profile() {
    let f = Fixture::new();
    let git = test_git();
    let agents = f.root.join("agents");
    save_agent(
        &agents,
        "sk-work",
        Some(&f.repo),
        crate::agents::Signing::User {
            profile: crate::agents::Profile {
                name: Some("Client Signer".into()),
                email: Some("client@example.invalid".into()),
                key: Some("0123456789ABCDEF".into()),
                gnupghome: Some("/somewhere/gnupg".into()),
                program: Some("/somewhere/gpg".into()),
            },
        },
    );
    let r = words(&["sk-work", "task-7"])
        .request_in(&git, &f.root, false, &agents)
        .unwrap();
    assert_eq!(r.repo, f.repo);
    assert_eq!(r.worktrees, agents.join("sk-work").join("worktrees"));
    assert_eq!(r.branch.as_deref(), Some("task-7"));
    assert_eq!(
        r.profile,
        Profile {
            name: "Client Signer".into(),
            email: "client@example.invalid".into(),
            key: "0123456789ABCDEF".into(),
            gnupghome: Some("/somewhere/gnupg".into()),
            program: Some("/somewhere/gpg".into()),
        }
    );
    // Flags win over what the agent saved; --repo and --worktrees too.
    let r = words(&[
        "sk-work",
        "--email",
        "other@example.invalid",
        "--worktrees",
        "/elsewhere",
    ])
    .request_in(&git, &f.root, false, &agents)
    .unwrap();
    assert_eq!(r.profile.email, "other@example.invalid");
    assert_eq!(r.profile.name, "Client Signer");
    assert_eq!(r.worktrees, PathBuf::from("/elsewhere"));
    assert_eq!(r.branch, None);
    // An empty saved profile falls back to the user's git config (none
    // here) and flags.
    save_agent(
        &agents,
        "plain",
        Some(&f.repo),
        crate::agents::Signing::default(),
    );
    let e = words(&["plain"])
        .request_in(&git, &f.root, false, &agents)
        .unwrap_err();
    assert!(e.to_string().contains("no signer name"), "{e}");
}

#[test]
fn a_named_agents_work_is_found_in_its_worktrees_folder() {
    let f = Fixture::new();
    let git = test_git();
    let agents = f.root.join("agents");
    save_agent(
        &agents,
        "sk-work",
        Some(&f.repo),
        crate::agents::Signing::User {
            profile: crate::agents::Profile {
                name: Some("Signer Person".into()),
                email: Some("signer@example.invalid".into()),
                key: Some("ABCDEF0123456789".into()),
                ..Default::default()
            },
        },
    );
    // The agent's worktree, in its own folder.
    let wts = agents.join("sk-work").join("worktrees");
    std::fs::create_dir_all(&wts).unwrap();
    let wt = wts.join("task");
    fx(
        &f.repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "task",
            wt.to_str().unwrap(),
            "main",
        ],
    );
    f.commit(&wt, "a", "a", b"A\n");
    let mut req = words(&["sk-work", "task", "--keep"])
        .request_in(&git, &f.root, false, &agents)
        .unwrap();
    req.interactive = false;
    let p = plan(&git, &req).unwrap();
    assert_eq!(p.ready().len(), 1);
    assert!(p
        .preview
        .contains("Sign as Signer Person <signer@example.invalid>"));
    assert!(p.preview.contains("task ("), "{}", p.preview);
}

#[test]
fn an_agent_with_its_own_key_or_none_or_no_repository_is_refused() {
    let f = Fixture::new();
    let git = test_git();
    let agents = f.root.join("agents");
    save_agent(
        &agents,
        "keyed",
        Some(&f.repo),
        crate::agents::Signing::Agent {
            subkey: "FEDCBA9876543210".into(),
        },
    );
    let e = words(&["keyed"])
        .request_in(&git, &f.root, false, &agents)
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("signs its own commits") && e.contains("FEDCBA9876543210"),
        "{e}"
    );
    // Unknown, or not a name at all.
    let e = words(&["nobody"])
        .request_in(&git, &f.root, false, &agents)
        .unwrap_err()
        .to_string();
    assert!(e.contains("no agent called nobody"), "{e}");
    let e = words(&["Not_A_Name"])
        .request_in(&git, &f.root, false, &agents)
        .unwrap_err()
        .to_string();
    assert!(e.contains("can't name an agent"), "{e}");
    // An agent in its workspace has no branches to sign.
    save_agent(&agents, "loner", None, crate::agents::Signing::default());
    let e = words(&["loner"])
        .request_in(&git, &f.root, false, &agents)
        .unwrap_err()
        .to_string();
    assert!(e.contains("workspace"), "{e}");
}

#[test]
fn an_agent_with_several_repositories_is_signed_one_repository_at_a_time() {
    let f = Fixture::new();
    let git = test_git();
    let agents = f.root.join("agents");
    let other = f.root.join("other");
    std::fs::create_dir_all(other.join("sub")).unwrap();
    fx(&other, &["init", "-q", "-b", "main"]);
    fx(&other, &["commit", "-q", "--allow-empty", "-m", "Start"]);
    let mut a = crate::agents::Answers::new("multi");
    a.add_repository(crate::agents::Repository::named_from(f.repo.clone()));
    a.add_repository(crate::agents::Repository::named_from(other.clone()));
    a.signing = crate::agents::Signing::User {
        profile: crate::agents::Profile {
            name: Some("S".into()),
            email: Some("s@example.invalid".into()),
            key: Some("0123456789ABCDEF".into()),
            ..Default::default()
        },
    };
    let layout = crate::agents::save(
        &agents,
        &a,
        crate::agents::Mode::New,
        &crate::agents::UserSetup::default(),
    )
    .unwrap();
    let model = |w: &[&str]| words(w).request_in(&git, &f.root, false, &agents);
    let err = |w: &[&str]| model(w).unwrap_err().to_string();
    // A worktree of `repo` at agents/multi/worktrees/<repo>/<task>, as a
    // request makes it.
    let add = |repo: &Path, name: &str, task: &str, branch: &str| {
        let p = layout.repo_worktrees(name).join(task);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        fx(
            repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                branch,
                p.to_str().unwrap(),
                "main",
            ],
        );
        p
    };

    // Nothing ready anywhere: refused, saying how to see why.
    let e = err(&["multi"]);
    assert!(
        e.contains("no work ready to sign") && e.contains("--repo NAME"),
        "{e}"
    );
    assert!(e.contains("repo (") && e.contains("other ("), "{e}");
    // Work in one: that one, for a model too.
    let wt = add(&f.repo, "repo", "fix", "multi/fix");
    f.commit(&wt, "a.txt", "a", b"Fix it");
    let r = model(&["multi"]).unwrap();
    assert_eq!(r.repo, f.repo);
    assert_eq!(r.worktrees, agents.join("multi").join("worktrees"));
    assert!(r.held.as_ref().is_some_and(|(_, n)| n == "repo"));
    // Work in both: a model's approval covers one plan, so it's refused.
    let wt2 = add(&other, "other", "fix", "multi/fix");
    f.commit(&wt2, "b.txt", "b", b"Other fix");
    let e = err(&["multi"]);
    assert_eq!(
        e,
        "multi has work in repo and other: sign them one at a time with --repo"
    );
    // The same branch in both: refused naming them; in one: that one.
    let e = err(&["multi", "multi/fix"]);
    assert!(
        e.contains("more than one") && e.contains("repo and other"),
        "{e}"
    );
    let wt3 = add(&other, "other", "only", "multi/only");
    f.commit(&wt3, "c.txt", "c", b"Only here");
    assert_eq!(model(&["multi", "multi/only"]).unwrap().repo, other);
    assert!(err(&["multi", "nowhere"]).contains("has the branch nowhere"));
    // At a terminal, each in turn, each its own request.
    let rs = words(&["multi"])
        .requests_in(&git, &f.root, true, &agents)
        .unwrap();
    let repos: Vec<&PathBuf> = rs.iter().map(|r| &r.repo).collect();
    assert_eq!(repos, [&f.repo, &other]);
    assert!(rs.iter().all(|r| r.interactive && r.held.is_some()));
    // ... and one with --repo, or for a model.
    let rs = words(&["multi", "--repo", "other"])
        .requests_in(&git, &f.root, true, &agents)
        .unwrap();
    assert_eq!(rs.len(), 1);

    // --repo by name, path, relative path or a folder inside one.
    for what in [
        "other".to_string(),
        other.display().to_string(),
        "other/".into(),
        other.join("sub").display().to_string(),
    ] {
        let r = model(&["multi", "--repo", &what]).unwrap();
        assert_eq!(r.repo, other, "{what}");
        assert!(r.held.as_ref().is_some_and(|(_, n)| n == "other"));
    }
    // Not one of its repositories: refused, by name or path...
    let stray = f.root.join("stray");
    std::fs::create_dir_all(stray.join(".git")).unwrap();
    for what in [
        "nope".to_string(),
        stray.display().to_string(),
        "../other".into(),
    ] {
        let e = err(&["multi", "--repo", &what]);
        assert!(
            e.contains("isn't one of the agent multi's repositories"),
            "{e}"
        );
        assert!(e.contains("other ("), "{e}");
    }
    // ... unless --worktrees names the worktrees outright too.
    let r = model(&[
        "multi",
        "--repo",
        &stray.display().to_string(),
        "--worktrees",
        "w",
    ])
    .unwrap();
    assert_eq!((r.repo, r.worktrees), (stray.clone(), f.root.join("w")));
    assert!(r.held.is_none());

    // A locked worktree (a request working in it) is reported, not signed.
    let lock = |task: &str| {
        crate::agent_requests::lock_worktree(
            &git,
            &other,
            &layout.repo_worktrees("other").join(task),
            "telchar multi request 1",
        )
        .unwrap()
        .unwrap()
    };
    let held = lock("only");
    let r = model(&["multi", "--repo", "other", "--keep"]).unwrap();
    let p = plan(&git, &r).unwrap();
    let only = p
        .works
        .iter()
        .find(|w| w.branch.as_deref() == Some("multi/only"))
        .unwrap();
    assert_eq!(
        only.skip,
        Some(Skip::Locked("telchar multi request 1".into()))
    );
    assert!(
        p.preview.contains("a request may be working in it"),
        "{}",
        p.preview
    );
    let fix = p
        .works
        .iter()
        .find(|w| w.branch.as_deref() == Some("multi/fix"))
        .unwrap();
    assert!(fix.skip.is_none(), "another worktree is still signed");
    drop(held);
    let p = plan(
        &git,
        &model(&["multi", "--repo", "other", "--keep"]).unwrap(),
    )
    .unwrap();
    assert!(p.works.iter().all(|w| w.skip.is_none()));
    // While both of other's are locked, only repo has work a model may sign.
    let (h1, h2) = (lock("only"), lock("fix"));
    assert_eq!(model(&["multi"]).unwrap().repo, f.repo);
    drop((h1, h2));
}

/// D110: `sign` locks a worktree while it re-signs it; one a request
/// locked after the plan was made is left alone.
#[test]
fn a_worktree_a_request_starts_in_meanwhile_isnt_signed() {
    let Some(k) = keys() else { return };
    let f = Fixture::new();
    let git = test_git();
    let layout = crate::agents::Layout::new(&f.root.join("agents"), "w").unwrap();
    let dir = layout.repo_worktrees("repo");
    std::fs::create_dir_all(&dir).unwrap();
    let wt = dir.join("t");
    fx(
        &f.repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "w/t",
            wt.to_str().unwrap(),
            "main",
        ],
    );
    f.commit(&wt, "a", "a", b"A\n");
    let before = f.tip("w/t");
    let mut req = f.request(profile(&k));
    req.worktrees = layout.worktrees();
    req.mode = Mode::Keep;
    req.held = Some((layout.clone(), "repo".into()));

    /// Says yes, and a request takes the worktree as it does.
    struct Racing {
        layout: crate::agents::Layout,
        repo: PathBuf,
        wt: PathBuf,
        taken: Option<crate::agent_requests::WorktreeLock>,
    }
    impl Io for Racing {
        fn say(&mut self, _: &str) {}
        fn show_diff(&mut self, _: &str, _: &[u8]) {}
        fn confirm(&mut self, _: &str, _: &Plan) -> Result<bool> {
            let _ = &self.layout;
            self.taken = crate::agent_requests::lock_worktree(
                &test_git(),
                &self.repo,
                &self.wt,
                "telchar w request 1",
            )
            .unwrap();
            assert!(self.taken.is_some());
            Ok(true)
        }
        fn edit(&mut self, initial: &[u8]) -> Result<Vec<u8>> {
            Ok(initial.to_vec())
        }
    }
    let mut io = Racing {
        layout: layout.clone(),
        repo: f.repo.clone(),
        wt: wt.canonicalize().unwrap(),
        taken: None,
    };
    let e = sign(&git, &req, &mut io, false).unwrap_err();
    assert!(e.to_string().contains("meanwhile"), "{e}");
    assert_eq!(f.tip("w/t"), before);
    // Released: signed, and the request can't take it while that runs
    // (it's free again after).
    drop(io.taken.take());
    let mut yes = says_yes();
    assert!(matches!(
        sign(&git, &req, &mut yes, false).unwrap(),
        Outcome::Signed(_)
    ));
    assert_ne!(f.tip("w/t"), before);
    assert!(crate::agent_requests::locked(&git, &f.repo, &wt).is_none());
}
