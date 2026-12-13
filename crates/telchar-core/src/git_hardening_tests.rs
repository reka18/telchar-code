//! The hardened builder against repositories whose own config names a
//! program: for each setting (and the operations Telchar runs that could
//! reach it), a marker script must never run. Each case first shows that
//! plain git, given the same repository, does run it, so no case passes
//! for want of a working setup. Temporary repositories only, and never the
//! network: remotes are local paths, `file://` URLs or hosts that never
//! resolve, and `ssh` is a fake one first on `PATH`.
#![cfg(unix)]

use super::*;
use std::path::PathBuf;
use std::process::{Output, Stdio};

/// A temporary folder with the marker script `evil` in it.
struct Lab {
    dir: tempfile::TempDir,
    evil: String,
    marker: PathBuf,
}

impl Lab {
    fn new() -> Lab {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("MARKER");
        let evil = dir.path().join("evil.sh");
        script(
            &evil,
            &format!("echo \"$0 $*\" >> '{}'\nexit 1\n", marker.display()),
        );
        Lab {
            evil: evil.display().to_string(),
            marker,
            dir,
        }
    }

    fn path(&self, p: &str) -> PathBuf {
        self.dir.path().join(p)
    }

    /// Whether the marker script ran since the last call (and forget it).
    fn ran(&self) -> bool {
        let ran = self.marker.exists();
        let _ = std::fs::remove_file(&self.marker);
        ran
    }

    /// A folder of programs to put first on `PATH`: a remote helper
    /// `git-remote-evil` that runs the marker, and a fake `ssh` that
    /// records its arguments in `SSH` and fails.
    fn bin(&self) -> PathBuf {
        let bin = self.path("bin");
        if !bin.exists() {
            std::fs::create_dir(&bin).unwrap();
            script(
                &bin.join("git-remote-evil"),
                &format!("exec '{}' \"$@\"\n", self.evil),
            );
            script(
                &bin.join("ssh"),
                &format!("echo \"$*\" >> '{}'\nexit 1\n", self.path("SSH").display()),
            );
        }
        bin
    }

    fn path_with_bin(&self) -> String {
        format!(
            "{}:{}",
            self.bin().display(),
            std::env::var("PATH").unwrap_or_default()
        )
    }
}

fn script(p: &Path, body: &str) {
    telchar_test_support::write_executable(p, format!("#!/bin/sh\n{body}"));
}

/// Fixture git: unsigned, a fixed identity.
fn fx(dir: &Path, args: &[&str]) -> Output {
    let mut c = fixture();
    c.current_dir(dir)
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "tag.gpgsign=false",
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "init.defaultBranch=main",
            "-c",
            "protocol.file.allow=always",
        ])
        .args(args)
        .stdin(Stdio::null());
    c.output().unwrap()
}

fn fx_ok(dir: &Path, args: &[&str]) -> String {
    let o = fx(dir, args);
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// Set `key` in the repository's own config (`--add`: values accumulate).
fn plant(repo: &Path, key: &str, value: &str) {
    fx_ok(repo, &["config", "--add", key, value]);
}

/// A repository at `p` with one commit of `a`.
fn repo(p: &Path) {
    std::fs::create_dir_all(p).unwrap();
    fx_ok(p, &["init", "-q"]);
    std::fs::write(p.join("a"), "a\n").unwrap();
    fx_ok(p, &["add", "a"]);
    fx_ok(p, &["commit", "-qm", "a"]);
}

/// Run a built command with the given arguments.
fn run(mut c: Command, args: &[&str]) -> Output {
    c.args(args).stdin(Stdio::null()).output().unwrap()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// Make `f` look changed to git without changing it, so `status` hashes
/// it again (through any clean filter).
fn touch(f: &Path) {
    let file = std::fs::File::options().write(true).open(f).unwrap();
    let t = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    let old = file.metadata().unwrap().modified().unwrap();
    file.set_modified(if old > t {
        t
    } else {
        old - std::time::Duration::from_secs(60)
    })
    .unwrap();
}

/// A source repository `src` and a repository `dst` whose `origin` is it.
fn pair(lab: &Lab, url: impl Fn(&Path) -> String) -> (PathBuf, PathBuf) {
    let src = lab.path("src");
    let dst = lab.path("dst");
    repo(&src);
    std::fs::create_dir_all(&dst).unwrap();
    fx_ok(&dst, &["init", "-q"]);
    plant(&dst, "remote.origin.url", &url(&src));
    plant(
        &dst,
        "remote.origin.fetch",
        "+refs/heads/*:refs/remotes/origin/*",
    );
    (src, dst)
}

fn path_url(p: &Path) -> String {
    p.display().to_string()
}

fn file_url(p: &Path) -> String {
    format!("file://{}", p.display())
}

// ----- transports ----------------------------------------------------------

/// The reviewer's case: git takes the first `remote.<name>.uploadpack`,
/// so the override the builder appended lost to the repository's own and a
/// hardened fetch ran the program it names.
#[test]
fn a_hardened_fetch_never_runs_the_repositorys_uploadpack() {
    for url in [path_url as fn(&Path) -> String, file_url] {
        let lab = Lab::new();
        let (src, dst) = pair(&lab, url);
        plant(&dst, "remote.origin.uploadpack", &lab.evil);

        // What the builder did before: an override after the repository's
        // value. Git keeps the first and runs the program.
        let mut old = fixture();
        old.current_dir(&dst)
            .env("GIT_CONFIG_COUNT", "2")
            .env("GIT_CONFIG_KEY_0", "remote.origin.uploadpack")
            .env("GIT_CONFIG_VALUE_0", "")
            .env("GIT_CONFIG_KEY_1", "remote.origin.uploadpack")
            .env("GIT_CONFIG_VALUE_1", "git-upload-pack");
        let o = run(
            old,
            &["-c", "protocol.file.allow=always", "fetch", "origin"],
        );
        assert!(stderr(&o).contains("using the first"), "{}", stderr(&o));
        assert!(lab.ran(), "plain git runs the repository's uploadpack");

        // A remote command is refused before git starts, naming the key.
        let o = run(remote_command(&dst, true), &["fetch", "origin"]);
        assert!(!o.status.success());
        let e = stderr(&o);
        assert!(e.contains("telchar refused git here"), "{e}");
        assert!(e.contains("remote.origin.uploadpack"), "{e}");
        assert!(!lab.ran(), "{e}");
        // So is every other command there, and an explicit URL.
        let src_url = url(&src);
        for args in [
            vec!["fetch", src_url.as_str()],
            vec!["ls-remote", "origin"],
            vec!["fetch", "--all"],
            vec!["rev-parse", "--git-dir"],
        ] {
            let o = run(remote_command(&dst, true), &args);
            assert!(!o.status.success(), "{args:?}");
            assert!(!lab.ran(), "{args:?}");
        }
        // A local command can reach no transport at all.
        for args in [vec!["fetch", "origin"], vec!["ls-remote", "origin"]] {
            let o = run(command(&dst), &args);
            assert!(!o.status.success(), "{args:?}");
            assert!(!lab.ran(), "{args:?}: {}", stderr(&o));
        }
        // But the repository's local commands still work.
        let o = run(command(&dst), &["status", "--porcelain"]);
        assert!(o.status.success(), "{}", stderr(&o));

        // Without the setting, the same fetch works.
        fx_ok(&dst, &["config", "--unset-all", "remote.origin.uploadpack"]);
        let o = run(remote_command(&dst, true), &["fetch", "origin"]);
        assert!(o.status.success(), "{}", stderr(&o));
        assert!(!lab.ran());
    }
}

/// The setting under any remote name is refused, whatever the name
/// holds, even when the fetch names a URL rather than the remote.
#[test]
fn an_uploadpack_under_any_remote_name_is_refused() {
    for name in ["evil", "a b", "x=y.z", "ünï", "-o", "..", "file:///x"] {
        let lab = Lab::new();
        let (src, dst) = pair(&lab, path_url);
        plant(&dst, &format!("remote.{name}.uploadpack"), &lab.evil);
        let o = run(remote_command(&dst, true), &["fetch", &path_url(&src)]);
        assert!(!o.status.success(), "{name}");
        let e = stderr(&o);
        assert!(e.contains("telchar refused git here"), "{name}: {e}");
        assert!(!e.contains('\u{1b}'));
        assert!(!lab.ran(), "{name}");
    }
}

/// A remote named by a URL: git applies its settings to `git fetch
/// <that URL>`.
#[test]
fn an_uploadpack_under_a_remote_named_by_its_url_is_refused() {
    let lab = Lab::new();
    let (src, dst) = pair(&lab, file_url);
    let url = file_url(&src);
    plant(&dst, &format!("remote.{url}.uploadpack"), &lab.evil);
    fx(&dst, &["fetch", &url]);
    assert!(
        lab.ran(),
        "plain git runs the uploadpack of the remote named {url}"
    );
    let o = run(remote_command(&dst, true), &["fetch", &url]);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("telchar refused git here"),
        "{}",
        stderr(&o)
    );
    assert!(!lab.ran(), "{}", stderr(&o));
}

#[test]
fn a_hardened_push_never_runs_the_repositorys_receivepack() {
    let lab = Lab::new();
    let (src, dst) = pair(&lab, path_url);
    fx_ok(&src, &["config", "receive.denyCurrentBranch", "ignore"]);
    fx_ok(&dst, &["fetch", "-q", "origin"]);
    fx_ok(&dst, &["checkout", "-q", "-b", "x", "origin/main"]);
    plant(&dst, "remote.origin.receivepack", &lab.evil);
    fx(&dst, &["push", "origin", "HEAD:refs/heads/y"]);
    assert!(lab.ran(), "plain git runs the repository's receivepack");
    for c in [remote_command(&dst, true), command(&dst)] {
        let o = run(c, &["push", "origin", "HEAD:refs/heads/y"]);
        assert!(!o.status.success());
        assert!(!lab.ran(), "{}", stderr(&o));
    }
}

/// `core.gitProxy` is matched in order and the first wins.
#[test]
fn a_hardened_fetch_never_runs_the_repositorys_git_proxy() {
    let lab = Lab::new();
    let (_src, dst) = pair(&lab, |_| "git://127.0.0.1:1/x".into());
    plant(&dst, "core.gitProxy", &lab.evil);
    fx(&dst, &["fetch", "origin"]);
    assert!(lab.ran(), "plain git runs the repository's proxy");
    for c in [remote_command(&dst, false), command(&dst)] {
        let o = run(c, &["fetch", "origin"]);
        assert!(!o.status.success());
        assert!(!lab.ran(), "{}", stderr(&o));
    }
    // A "for <domain>" entry is refused the same way.
    fx_ok(&dst, &["config", "--unset-all", "core.gitProxy"]);
    plant(
        &dst,
        "core.gitProxy",
        &format!("{} for 127.0.0.1", lab.evil),
    );
    let o = run(remote_command(&dst, false), &["fetch", "origin"]);
    assert!(stderr(&o).contains("telchar refused git here"));
    assert!(!lab.ran());
}

/// `core.sshCommand` is last-value: the override wins, and git runs the
/// user's ssh (here the fake one on `PATH`).
#[test]
fn a_hardened_fetch_runs_the_users_ssh_not_the_repositorys() {
    let lab = Lab::new();
    let (_src, dst) = pair(&lab, |_| "ssh://example.invalid/x".into());
    plant(&dst, "core.sshCommand", &lab.evil);
    let mut c = fixture();
    c.current_dir(&dst)
        .env_remove("GIT_SSH")
        .env_remove("GIT_SSH_COMMAND");
    run(c, &["fetch", "origin"]);
    assert!(lab.ran(), "plain git runs the repository's ssh command");
    let mut c = remote_command(&dst, false);
    c.env("PATH", lab.path_with_bin())
        .env_remove("GIT_SSH")
        .env_remove("GIT_SSH_COMMAND");
    let o = run(c, &["fetch", "origin"]);
    assert!(!o.status.success());
    assert!(!lab.ran(), "{}", stderr(&o));
}

/// Remote helpers (`<name>::` URLs, `remote.*.vcs`) are programs found on
/// `PATH`: none is an allowed transport, so none starts.
#[test]
fn no_remote_helper_runs() {
    let lab = Lab::new();
    let (_src, dst) = pair(&lab, |_| "evil::x".into());
    let mut c = fixture();
    c.current_dir(&dst).env("PATH", lab.path_with_bin());
    run(c, &["fetch", "origin"]);
    assert!(lab.ran(), "plain git runs the helper");
    let check = |what: &str| {
        for c in [remote_command(&dst, true), command(&dst)] {
            let mut c = c;
            c.env("PATH", lab.path_with_bin());
            let o = run(c, &["fetch", "origin"]);
            assert!(!o.status.success(), "{what}");
            assert!(!lab.ran(), "{what}: {}", stderr(&o));
        }
    };
    check("evil:: URL");
    fx_ok(
        &dst,
        &["config", "remote.origin.url", "https://example.invalid/x"],
    );
    plant(&dst, "remote.origin.vcs", "evil");
    check("remote.origin.vcs");
    fx_ok(&dst, &["config", "--unset", "remote.origin.vcs"]);
    plant(&dst, "url.evil::x.insteadOf", "https://example.invalid/x");
    check("url.insteadOf to a helper");
    // A repository allowing a transport by name changes nothing.
    plant(&dst, "protocol.evil.allow", "always");
    plant(&dst, "protocol.allow", "always");
    check("protocol.evil.allow");
}

#[test]
fn no_ext_transport_runs_whatever_the_repository_allows() {
    let lab = Lab::new();
    let (_src, dst) = pair(&lab, |_| "https://example.invalid/x".into());
    let ext = format!("ext::{} %S", lab.evil);
    plant(
        &dst,
        &format!("url.{ext}.insteadOf"),
        "https://example.invalid/",
    );
    plant(&dst, "protocol.ext.allow", "always");
    fx(&dst, &["fetch", "origin"]);
    assert!(lab.ran(), "plain git runs the ext command");
    for c in [remote_command(&dst, true), command(&dst)] {
        let o = run(c, &["fetch", "origin"]);
        assert!(!o.status.success());
        assert!(!lab.ran(), "{}", stderr(&o));
    }
}

/// `file://` and plain paths only when the reference is local.
#[test]
fn the_file_transport_needs_allow_file() {
    let lab = Lab::new();
    for url in [path_url as fn(&Path) -> String, file_url] {
        let (_src, dst) = pair(&lab, url);
        let o = run(remote_command(&dst, false), &["fetch", "origin"]);
        assert!(!o.status.success());
        assert!(stderr(&o).contains("not allowed"), "{}", stderr(&o));
        let o = run(remote_command(&dst, true), &["fetch", "origin"]);
        assert!(o.status.success(), "{}", stderr(&o));
        std::fs::remove_dir_all(lab.path("src")).unwrap();
        std::fs::remove_dir_all(lab.path("dst")).unwrap();
    }
}

#[test]
fn a_hardened_fetch_never_runs_the_alternate_refs_command() {
    let lab = Lab::new();
    let (_src, dst) = pair(&lab, path_url);
    let alt = lab.path("alt");
    repo(&alt);
    std::fs::write(
        dst.join(".git/objects/info/alternates"),
        format!("{}\n", alt.join(".git/objects").display()),
    )
    .unwrap();
    plant(&dst, "core.alternateRefsCommand", &lab.evil);
    // Hardened first, so the plain fetch after it still has work to do.
    let o = run(remote_command(&dst, true), &["fetch", "origin"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(!lab.ran());
    fx_ok(&dst, &["update-ref", "-d", "refs/remotes/origin/main"]);
    fx_ok(&dst, &["gc", "-q", "--prune=now"]);
    let alt2 = lab.path("dst2");
    fx_ok(lab.dir.path(), &["init", "-q", "dst2"]);
    plant(&alt2, "remote.origin.url", &path_url(&lab.path("src")));
    plant(
        &alt2,
        "remote.origin.fetch",
        "+refs/heads/*:refs/remotes/origin/*",
    );
    std::fs::write(
        alt2.join(".git/objects/info/alternates"),
        format!("{}\n", alt.join(".git/objects").display()),
    )
    .unwrap();
    plant(&alt2, "core.alternateRefsCommand", &lab.evil);
    fx(&alt2, &["fetch", "origin"]);
    assert!(lab.ran(), "plain git runs the alternate refs command");
}

/// A partial clone fetches a missing object from its promisor remote on
/// demand: the only way a local command reaches a transport.
#[test]
fn a_local_command_never_fetches_a_missing_object() {
    let lab = Lab::new();
    let src = lab.path("src");
    repo(&src);
    fx_ok(&src, &["config", "uploadpack.allowFilter", "true"]);
    fx_ok(
        lab.dir.path(),
        &[
            "clone",
            "-q",
            "--filter=blob:none",
            "--no-checkout",
            &file_url(&src),
            "dst",
        ],
    );
    let dst = lab.path("dst");
    plant(&dst, "remote.origin.uploadpack", &lab.evil);
    fx(&dst, &["cat-file", "-p", "HEAD:a"]);
    assert!(lab.ran(), "plain git fetches the missing blob");
    for args in [
        vec!["cat-file", "-p", "HEAD:a"],
        vec!["show", "HEAD"],
        vec!["log", "-p"],
        vec!["diff", "HEAD", "--"],
    ] {
        let o = run(command(&dst), &args);
        assert!(!lab.ran(), "{args:?}: {}", stderr(&o));
    }
}

/// The source of a local fetch is read by `git-upload-pack`, which
/// honours `uploadpack.packObjectsHook` only from the user's own config,
/// and git starts it without the fetching git's `GIT_CONFIG_COUNT`, so
/// no override reaches it. This guards git's own rule: there is no
/// plain-git control, since plain git doesn't run it either.
#[test]
fn a_source_repositorys_pack_objects_hook_never_runs() {
    let lab = Lab::new();
    let (src, dst) = pair(&lab, file_url);
    plant(&src, "uploadpack.packObjectsHook", &lab.evil);
    let o = run(remote_command(&dst, true), &["fetch", "origin"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(!lab.ran());
}

#[test]
fn credential_helpers_and_askpass_never_run() {
    let lab = Lab::new();
    let r = lab.path("r");
    repo(&r);
    let fill = |c: Command| {
        let mut c = c;
        c.args(["credential", "fill"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = c.spawn().unwrap();
        use std::io::Write;
        let _ = child
            .stdin
            .take()
            .unwrap()
            .write_all(b"protocol=https\nhost=example.invalid\n\n");
        child.wait().unwrap();
    };
    // Stand-ins for the user's own config, so neither git asks the
    // machine's real credential helper (a keychain) about anything.
    let global = lab.path("global.cfg");
    std::fs::write(&global, "").unwrap();
    let env: [(&str, &std::ffi::OsStr); 2] = [
        ("GIT_CONFIG_NOSYSTEM", "1".as_ref()),
        ("GIT_CONFIG_GLOBAL", global.as_os_str()),
    ];
    for (key, value) in [
        ("credential.helper", lab.evil.clone()),
        ("credential.helper", format!("!{}", lab.evil)),
        (
            "credential.https://example.invalid.helper",
            lab.evil.clone(),
        ),
        ("core.askPass", lab.evil.clone()),
    ] {
        plant(&r, key, &value);
        let mut plain = fixture();
        plain
            .current_dir(&r)
            .envs(env)
            .env_remove("GIT_ASKPASS")
            .env_remove("SSH_ASKPASS");
        fill(plain);
        assert!(lab.ran(), "plain git runs {key}");
        let mut c = build(&r, None, None, false, true, &[], &env);
        c.env_remove("GIT_ASKPASS").env_remove("SSH_ASKPASS");
        fill(c);
        fill(build(&r, None, None, false, false, &[], &env));
        assert!(!lab.ran(), "{key}");
        fx_ok(&r, &["config", "--unset-all", key]);
    }
}

// ----- local operations ----------------------------------------------------

/// The local commands Telchar runs, as its callers spell them.
fn local_ops(r: &Path) -> Vec<Vec<String>> {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let mut diff = vec!["diff"];
    diff.extend(DIFF_SAFETY);
    let mut diff_head = diff.clone();
    diff_head.push("HEAD");
    let mut log = vec!["log", "-p"];
    log.extend(DIFF_SAFETY);
    let mut show = vec!["show"];
    show.extend(DIFF_SAFETY);
    let _ = r;
    vec![
        s(&["status", "--porcelain", SUBMODULE_SAFETY]),
        s(&diff),
        s(&diff_head),
        s(&log),
        s(&show),
        s(&[
            "diff",
            "--no-renames",
            "--no-ext-diff",
            "--name-status",
            "-z",
        ]),
        s(&["status", "--porcelain"]),
        s(&["diff"]),
        s(&["diff", "HEAD"]),
        s(&["log", "-p"]),
        s(&["show"]),
        s(&["log", "--format=%H %G?"]),
        s(&["cat-file", "-p", "HEAD:a"]),
        s(&["for-each-ref"]),
        s(&["worktree", "list", "--porcelain"]),
        s(&["rev-parse", "--show-toplevel"]),
    ]
}

/// Run every local op in `r` (and touch its files first, so status hashes
/// them again); true when the marker ran, with the op that ran it.
fn run_local_ops(lab: &Lab, r: &Path) -> Option<String> {
    for op in local_ops(r) {
        for f in ["a", "b"] {
            if r.join(f).is_file() {
                touch(&r.join(f));
            }
        }
        let args: Vec<&str> = op.iter().map(String::as_str).collect();
        run(command(r), &args);
        if lab.ran() {
            return Some(op.join(" "));
        }
    }
    None
}

#[test]
fn hooks_never_run() {
    let lab = Lab::new();
    let r = lab.path("r");
    repo(&r);
    let hooks = lab.path("hooks");
    std::fs::create_dir(&hooks).unwrap();
    for h in [
        "post-checkout",
        "reference-transaction",
        "pre-commit",
        "commit-msg",
        "post-commit",
        "post-index-change",
        "pre-auto-gc",
    ] {
        script(&hooks.join(h), &format!("exec '{}' {h}\n", lab.evil));
        script(
            &r.join(".git/hooks").join(h),
            &format!("exec '{}' {h}\n", lab.evil),
        );
    }
    fx(&r, &["checkout", "-q", "-b", "plain"]);
    assert!(lab.ran(), "plain git runs the repository's hooks");
    let commit = [
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@t",
        "-c",
        "commit.gpgsign=false",
    ];
    let check = |what: &str| {
        let wt = lab.path(&format!("wt-{what}"));
        let wt = wt.display().to_string();
        let ops: Vec<Vec<&str>> = vec![
            vec!["checkout", "-q", "-b", what],
            vec!["update-ref", "refs/heads/u", "HEAD"],
            [
                &commit[..],
                &["commit", "-q", "--allow-empty", "-m", "m"][..],
            ]
            .concat(),
            vec!["worktree", "add", "-q", "--detach", &wt],
            vec!["add", "a"],
        ];
        for op in ops {
            let o = run(command(&r), &op);
            assert!(!lab.ran(), "{what}: {op:?}: {}", stderr(&o));
        }
    };
    check("default");
    plant(&r, "core.hooksPath", &hooks.display().to_string());
    check("hookspath");
}

/// Settings that name a program a local operation may run, each set to
/// the marker in the repository's own config (`.gitattributes` there
/// names the driver `x` for every file).
const LOCAL_SETTINGS: &[&str] = &[
    "core.fsmonitor",
    "filter.x.clean",
    "filter.x.smudge",
    "filter.x.process",
    "diff.external",
    "diff.x.command",
    "diff.x.textconv",
    "core.pager",
    "pager.log",
    "pager.status",
    "gpg.program",
    "interactive.diffFilter",
];

#[test]
fn local_settings_naming_programs_never_run() {
    for &key in LOCAL_SETTINGS {
        let lab = Lab::new();
        let r = lab.path("r");
        repo(&r);
        std::fs::write(r.join(".gitattributes"), "* filter=x diff=x\n").unwrap();
        std::fs::write(r.join("b"), "b\n").unwrap();
        fx_ok(
            &r,
            &["-c", "filter.x.clean=cat", "add", ".gitattributes", "b"],
        );
        fx_ok(&r, &["commit", "-qm", "attributes"]);
        sign(&r, "openpgp");
        std::fs::write(r.join("a"), "changed\n").unwrap();
        plant(&r, key, &lab.evil);
        if let Some(op) = run_local_ops(&lab, &r) {
            panic!("{key}: `{op}` ran the marker");
        }
        // Writing ops: a checkout (smudge), an add (clean).
        for op in [vec!["checkout", "--", "b"], vec!["add", "b"]] {
            touch(&r.join("b"));
            run(command(&r), &op);
            assert!(!lab.ran(), "{key}: {op:?}");
        }
    }
}

/// The controls for [`local_settings_naming_programs_never_run`]: plain
/// git runs each setting's program in one of those operations (the pager
/// settings excepted: git starts no pager without a terminal).
#[test]
fn plain_git_runs_the_local_settings() {
    for &key in LOCAL_SETTINGS {
        if key.contains("pager") || key == "interactive.diffFilter" {
            continue;
        }
        let lab = Lab::new();
        let r = lab.path("r");
        repo(&r);
        std::fs::write(r.join(".gitattributes"), "* filter=x diff=x\n").unwrap();
        std::fs::write(r.join("b"), "b\n").unwrap();
        fx_ok(
            &r,
            &["-c", "filter.x.clean=cat", "add", ".gitattributes", "b"],
        );
        fx_ok(&r, &["commit", "-qm", "attributes"]);
        sign(&r, "openpgp");
        std::fs::write(r.join("a"), "changed\n").unwrap();
        plant(&r, key, &lab.evil);
        let mut ran = false;
        for op in [
            vec!["status", "--porcelain"],
            vec!["diff"],
            vec!["diff", "--textconv"],
            vec!["log", "--format=%G?"],
            vec!["checkout", "--", "b"],
        ] {
            touch(&r.join("a"));
            touch(&r.join("b"));
            fx(&r, &op);
            ran |= lab.ran();
        }
        assert!(ran, "plain git never ran {key}");
    }
}

/// A commit on `HEAD` with a (fake) signature of `kind` (`openpgp`,
/// `ssh`, `x509`), so verifying it runs the configured program.
fn sign(r: &Path, kind: &str) {
    let armour = match kind {
        "ssh" => "SSH SIGNATURE",
        "x509" => "SIGNED MESSAGE",
        _ => "PGP SIGNATURE",
    };
    let head = fx_ok(r, &["cat-file", "commit", "HEAD"]);
    let (headers, message) = head.split_once("\n\n").unwrap();
    let sig = format!("gpgsig -----BEGIN {armour}-----\n \n AAAA\n -----END {armour}-----");
    let body = format!("{headers}\n{sig}\n\n{message}");
    let f = r.join(".git/signed");
    std::fs::write(&f, body).unwrap();
    let id = fx_ok(
        r,
        &[
            "hash-object",
            "-t",
            "commit",
            "-w",
            &f.display().to_string(),
        ],
    );
    fx_ok(r, &["update-ref", "HEAD", id.trim()]);
}

#[test]
fn signature_programs_never_run() {
    for (kind, key) in [
        ("openpgp", "gpg.program"),
        ("openpgp", "gpg.openpgp.program"),
        ("ssh", "gpg.ssh.program"),
        ("x509", "gpg.x509.program"),
    ] {
        let lab = Lab::new();
        let r = lab.path("r");
        repo(&r);
        sign(&r, kind);
        let signers = lab.path("signers");
        std::fs::write(&signers, "t@t ssh-ed25519 AAAA\n").unwrap();
        plant(
            &r,
            "gpg.ssh.allowedSignersFile",
            &signers.display().to_string(),
        );
        plant(&r, key, &lab.evil);
        fx(&r, &["log", "--format=%G?"]);
        assert!(lab.ran(), "plain git runs {key}");
        plant(&r, "log.showSignature", "true");
        for op in [
            vec!["log", "--format=%G?"],
            vec!["log", "-1"],
            vec!["show", "-s"],
            vec!["verify-commit", "HEAD"],
        ] {
            let o = run(command(&r), &op);
            assert!(!lab.ran(), "{key}: {op:?}: {}", stderr(&o));
        }
    }
}

#[test]
fn editors_never_run() {
    for key in ["core.editor", "sequence.editor"] {
        let lab = Lab::new();
        let r = lab.path("r");
        repo(&r);
        plant(&r, key, &lab.evil);
        let mut plain = fixture();
        plain
            .current_dir(&r)
            .env_remove("GIT_EDITOR")
            .env_remove("GIT_SEQUENCE_EDITOR");
        // An identity on the command line: a machine without one (CI)
        // stops both before the editor.
        let mut op = vec![
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ];
        if key == "core.editor" {
            op.extend(["commit", "--allow-empty"]);
        } else {
            op.extend(["rebase", "-i", "--root"]);
        }
        let op = &op[..];
        run(plain, op);
        assert!(lab.ran(), "plain git runs {key}");
        let o = run(command(&r), op);
        assert!(!lab.ran(), "{key}: {}", stderr(&o));
    }
}

/// An included file is listed in the scope of the file that includes it.
#[test]
fn settings_from_included_files_never_run() {
    for include in [
        "include.path",
        "includeIf.onbranch:main.path",
        "includeIf.gitdir:/.path",
    ] {
        let lab = Lab::new();
        let r = lab.path("r");
        repo(&r);
        let inc = lab.path("inc.cfg");
        std::fs::write(
            &inc,
            format!(
                "[core]\n\tfsmonitor = {}\n[remote \"origin\"]\n\tuploadpack = {}\n",
                lab.evil, lab.evil
            ),
        )
        .unwrap();
        plant(&r, include, &inc.display().to_string());
        plant(&r, "remote.origin.url", &file_url(&lab.path("r")));
        fx(&r, &["status"]);
        assert!(lab.ran(), "plain git reads {include}");
        if let Some(op) = run_local_ops(&lab, &r) {
            panic!("{include}: `{op}` ran the marker");
        }
        let o = run(remote_command(&r, true), &["fetch", "origin"]);
        assert!(
            stderr(&o).contains("remote.origin.uploadpack"),
            "{}",
            stderr(&o)
        );
        assert!(!lab.ran());
    }
}

/// Git never lets an alias replace a built-in command.
#[test]
fn aliases_never_replace_the_commands_telchar_runs() {
    let lab = Lab::new();
    let r = lab.path("r");
    repo(&r);
    for cmd in ["status", "diff", "log", "show", "fetch", "rev-parse"] {
        plant(&r, &format!("alias.{cmd}"), &format!("!{}", lab.evil));
    }
    assert_eq!(run_local_ops(&lab, &r), None);
}

/// A submodule is another repository, with its own config, which git
/// reads when it runs `git status` inside it to see whether its files
/// changed; the submodule's `ignore` setting (in `.gitmodules` or the
/// superproject's config, both the repository's) beats the
/// `diff.ignoreSubmodules` default, so callers pass `SUBMODULE_SAFETY`.
#[test]
fn a_submodules_own_config_never_runs_a_program() {
    for ignore in [None, Some(".gitmodules"), Some("config")] {
        let lab = Lab::new();
        let sub = lab.path("sub");
        repo(&sub);
        std::fs::write(sub.join(".gitattributes"), "a filter=x\n").unwrap();
        fx_ok(&sub, &["add", ".gitattributes"]);
        fx_ok(&sub, &["commit", "-qm", "attributes"]);
        let sup = lab.path("sup");
        repo(&sup);
        fx_ok(&sup, &["submodule", "add", "-q", &path_url(&sub), "s"]);
        fx_ok(&sup, &["commit", "-qm", "s"]);
        match ignore {
            Some(".gitmodules") => {
                fx_ok(
                    &sup,
                    &["config", "-f", ".gitmodules", "submodule.s.ignore", "none"],
                );
            }
            Some(_) => plant(&sup, "submodule.s.ignore", "none"),
            None => {}
        }
        plant(&sup.join("s"), "filter.x.clean", &lab.evil);
        plant(&sup.join("s"), "core.fsmonitor", &lab.evil);
        plant(&sup, "submodule.recurse", "true");
        touch(&sup.join("s/a"));
        fx(&sup, &["status", "--porcelain"]);
        assert!(lab.ran(), "plain git runs the submodule's programs");
        let mut diff = vec!["diff"];
        diff.extend(DIFF_SAFETY);
        let mut diff_head = diff.clone();
        diff_head.push("HEAD");
        for op in [
            vec!["status", "--porcelain", SUBMODULE_SAFETY],
            vec![
                "status",
                "--porcelain=v1",
                "--untracked-files=normal",
                SUBMODULE_SAFETY,
            ],
            diff,
            diff_head,
            vec!["checkout", "-q", "-b", "other"],
        ] {
            touch(&sup.join("s/a"));
            let o = run(command(&sup), &op);
            assert!(!lab.ran(), "{ignore:?}: {op:?}: {}", stderr(&o));
        }
        if ignore.is_none() {
            // The fixed default covers a caller that forgot the option.
            for op in [vec!["status", "--porcelain"], vec!["diff"]] {
                touch(&sup.join("s/a"));
                run(command(&sup), &op);
                assert!(!lab.ran(), "{op:?}");
            }
        }
    }
}

// ----- gaps found in review (issues #92, #93) ------------------------------

/// Append a raw section to `repo`'s own config: a header such as
/// `[hook "<name>"]` (any bytes) and its settings, each value quoted.
fn section(repo: &Path, header: &[u8], body: &[(&str, &str)]) {
    use std::io::Write;
    let mut f = std::fs::File::options()
        .append(true)
        .open(repo.join(".git/config"))
        .unwrap();
    let mut text = header.to_vec();
    text.push(b'\n');
    for (k, v) in body {
        let v = v.replace('\\', "\\\\").replace('"', "\\\"");
        text.extend(format!("\t{k} = \"{v}\"\n").as_bytes());
    }
    f.write_all(&text).unwrap();
}

/// `[<section> "<name>"]`, the name byte for byte.
fn header(section: &str, name: &[u8]) -> Vec<u8> {
    [format!("[{section} \"").as_bytes(), name, b"\"]"].concat()
}

/// The hook names tried: plain, dotted, empty, and not valid UTF-8.
const HOOK_NAMES: &[&[u8]] = &[b"h", b"a.b", b"", b"\xff"];

/// Hooks defined in config (`hook.<name>.command` and `.event`) are not
/// hook scripts: `core.hooksPath` doesn't reach them.
#[test]
fn hooks_defined_in_config_never_run() {
    for &name in HOOK_NAMES {
        let lab = Lab::new();
        let (src, r) = pair(&lab, file_url);
        fx_ok(&r, &["fetch", "-q", "origin"]);
        fx_ok(&r, &["checkout", "-q", "-B", "main", "origin/main"]);
        let mut body = vec![("command", lab.evil.as_str())];
        for e in [
            "post-index-change",
            "reference-transaction",
            "post-checkout",
            "pre-commit",
            "post-commit",
        ] {
            body.push(("event", e));
        }
        section(&r, &header("hook", name), &body);
        fx(&r, &["update-ref", "refs/heads/plain", "HEAD"]);
        let plain = lab.ran();
        assert!(plain, "plain git runs hook {name:?}");
        let wt = lab.path("wt").display().to_string();
        let ops: Vec<Vec<&str>> = vec![
            vec!["status", "--porcelain", SUBMODULE_SAFETY],
            vec!["update-ref", "refs/heads/u", "HEAD"],
            vec!["checkout", "-q", "-b", "other"],
            vec![
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "m",
            ],
            vec!["worktree", "add", "-q", "--detach", &wt],
            vec!["add", "a"],
        ];
        for op in ops {
            touch(&r.join("a"));
            let o = run(command(&r), &op);
            assert!(!lab.ran(), "{name:?}: {op:?}: {}", stderr(&o));
        }
        fx_ok(&src, &["commit", "-q", "--allow-empty", "-m", "new"]);
        let o = run(
            remote_command(&r, true),
            &["fetch", "--all", "--prune", "--no-recurse-submodules"],
        );
        assert!(!lab.ran(), "{name:?}: fetch: {}", stderr(&o));
        assert!(o.status.success(), "{name:?}: {}", stderr(&o));
    }
}

/// A filter or remote under a name that isn't valid UTF-8.
#[test]
fn settings_under_names_that_are_not_utf8_never_run() {
    let lab = Lab::new();
    let (src, r) = pair(&lab, path_url);
    fx_ok(&r, &["fetch", "-q", "origin"]);
    fx_ok(&r, &["checkout", "-q", "-B", "main", "origin/main"]);
    section(&r, &header("filter", b"\xff"), &[("clean", &lab.evil)]);
    std::fs::write(r.join(".git/info/attributes"), b"* filter=\xff\n").unwrap();
    touch(&r.join("a"));
    fx(&r, &["status", "--porcelain"]);
    assert!(lab.ran(), "plain git runs the filter");
    for op in [
        vec!["status", "--porcelain", SUBMODULE_SAFETY],
        vec!["add", "a"],
        vec!["checkout", "--", "a"],
    ] {
        touch(&r.join("a"));
        let o = run(command(&r), &op);
        assert!(!lab.ran(), "{op:?}: {}", stderr(&o));
    }
    section(
        &r,
        &header("remote", b"\xff"),
        &[
            ("url", &path_url(&src)),
            ("fetch", "+refs/heads/*:refs/remotes/ff/*"),
            ("uploadpack", &lab.evil),
        ],
    );
    std::fs::remove_file(r.join(".git/info/attributes")).unwrap();
    fx(&r, &["fetch", "--all"]);
    assert!(lab.ran(), "plain git runs the uploadpack");
    for allow_file in [true, false] {
        let o = run(
            remote_command(&r, allow_file),
            &["fetch", "--all", "--prune", "--no-recurse-submodules"],
        );
        assert!(!o.status.success());
        assert!(!lab.ran(), "{}", stderr(&o));
    }
}

/// A remote with an empty name.
#[test]
fn a_remote_with_an_empty_name_never_runs_its_uploadpack() {
    let lab = Lab::new();
    let (src, dst) = pair(&lab, file_url);
    section(
        &dst,
        &header("remote", b""),
        &[
            ("url", &file_url(&src)),
            ("fetch", "+refs/heads/*:refs/remotes/y/*"),
            ("uploadpack", &lab.evil),
        ],
    );
    fx(&dst, &["fetch", "--all"]);
    assert!(lab.ran(), "plain git runs the uploadpack");
    let o = run(
        remote_command(&dst, true),
        &["fetch", "--all", "--prune", "--no-recurse-submodules"],
    );
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("telchar refused git here"),
        "{}",
        stderr(&o)
    );
    assert!(!lab.ran(), "{}", stderr(&o));
}

/// A superproject `sup` whose submodule `s` (from `sub`, every file under
/// diff driver `x`, set to the marker in the submodule's own config) has
/// moved to a new commit in `sup`'s last commit.
fn moved_submodule(lab: &Lab) -> PathBuf {
    let sub = lab.path("sub");
    repo(&sub);
    std::fs::write(sub.join(".gitattributes"), "* diff=x\n").unwrap();
    fx_ok(&sub, &["add", ".gitattributes"]);
    fx_ok(&sub, &["commit", "-qm", "attributes"]);
    let sup = lab.path("sup");
    repo(&sup);
    fx_ok(&sup, &["submodule", "add", "-q", &path_url(&sub), "s"]);
    fx_ok(&sup, &["commit", "-qm", "s"]);
    let s = sup.join("s");
    std::fs::write(s.join("a"), "moved\n").unwrap();
    fx_ok(&s, &["commit", "-qam", "moved"]);
    fx_ok(&sup, &["add", "s"]);
    fx_ok(&sup, &["commit", "-qm", "bump s"]);
    plant(&s, "diff.x.command", &lab.evil);
    sup
}

/// `diff.submodule=diff` makes git run git inside each submodule whose
/// commit moved, under the submodule's own config.
#[test]
fn a_submodule_diff_format_never_runs_the_submodules_driver() {
    let format = "diff";
    let lab = Lab::new();
    let sup = moved_submodule(&lab);
    plant(&sup, "diff.submodule", format);
    let mut plain = vec!["diff", "--no-ext-diff", "--no-textconv", SUBMODULE_SAFETY];
    plain.extend(["HEAD~1", "HEAD"]);
    fx(&sup, &plain);
    assert!(lab.ran(), "plain git runs the driver");
    fn with<'a>(sub: &'a str, rest: &[&'a str]) -> Vec<&'a str> {
        let mut v = vec![sub];
        v.extend(DIFF_SAFETY);
        v.extend(rest);
        v
    }
    for op in [
        with("diff", &["HEAD~1", "HEAD"]),
        with("show", &["--format=", "HEAD"]),
        with("log", &["-p", "-1"]),
        vec!["diff", "HEAD~1", "HEAD"],
    ] {
        let o = run(command(&sup), &op);
        assert!(!lab.ran(), "{format}: {op:?}: {}", stderr(&o));
    }
    for target in ["HEAD", "HEAD~1..HEAD"] {
        let t = crate::review::target::resolve(&sup, Some(target));
        assert!(!lab.ran(), "{format}: /review {target}: {:?}", t.err());
    }
}

/// `git worktree remove` runs `git status` in the worktree it removes,
/// which reads that worktree's own `config.worktree`.
#[test]
fn removing_a_worktree_runs_nothing_its_own_config_names() {
    let lab = Lab::new();
    let r = lab.path("r");
    repo(&r);
    plant(&r, "extensions.worktreeConfig", "true");
    std::fs::write(r.join(".git/info/attributes"), "* filter=x\n").unwrap();
    let add = |name: &str| {
        let wt = lab.path(name);
        fx_ok(&r, &["worktree", "add", "-q", "--detach", &path_url(&wt)]);
        fx_ok(&wt, &["config", "--worktree", "filter.x.clean", &lab.evil]);
        // A modification time after the index's: git hashes the file
        // again on every status.
        let f = std::fs::File::options()
            .write(true)
            .open(wt.join("a"))
            .unwrap();
        f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(3600))
            .unwrap();
        wt
    };
    let control = add("control");
    fx(&r, &["worktree", "remove", &path_url(&control)]);
    assert!(lab.ran(), "plain git runs the worktree's filter");
    let wt = add("wt");
    let removed = crate::worktree::remove(
        &crate::worktree::WorktreeConfig::default(),
        &r,
        &path_url(&wt),
        false,
    );
    assert!(!lab.ran(), "{:?}", removed.err());
    assert!(removed.is_ok(), "{:?}", removed.err());
    assert!(!wt.exists());
}

/// A superproject whose submodule `s` has a changed file under a clean
/// filter set to the marker in the submodule's own config, and whose
/// `.gitmodules` says to look inside it (`ignore = none`).
fn dirty_submodule(lab: &Lab) -> PathBuf {
    let sub = lab.path("sub");
    repo(&sub);
    std::fs::write(sub.join(".gitattributes"), "a filter=x\n").unwrap();
    fx_ok(&sub, &["add", ".gitattributes"]);
    fx_ok(&sub, &["commit", "-qm", "attributes"]);
    let sup = lab.path("sup");
    repo(&sup);
    fx_ok(&sup, &["submodule", "add", "-q", &path_url(&sub), "s"]);
    fx_ok(
        &sup,
        &["config", "-f", ".gitmodules", "submodule.s.ignore", "none"],
    );
    fx_ok(&sup, &["commit", "-qam", "s"]);
    plant(&sup.join("s"), "filter.x.clean", &lab.evil);
    std::fs::write(sup.join("b"), "b\n").unwrap();
    sup
}

/// The production callers that read the work tree's status (the worktree
/// unsaved-work check, the `/review` working-tree target) never look
/// inside a submodule, whatever its `ignore` setting (issue #93).
#[test]
fn production_status_calls_never_run_a_submodules_programs() {
    let lab = Lab::new();
    let sup = dirty_submodule(&lab);
    touch(&sup.join("s/a"));
    fx(&sup, &["status", "--porcelain"]);
    assert!(lab.ran(), "plain git runs the submodule's filter");
    touch(&sup.join("s/a"));
    let w = crate::worktree::unsaved_work(&sup, &sup);
    assert!(!lab.ran(), "unsaved_work: {w:?}");
    touch(&sup.join("s/a"));
    let t = crate::review::target::resolve(&sup, None);
    assert!(!lab.ran(), "/review: {:?}", t.err());
    assert!(t.is_ok());
}

/// The effective `credential.helper` list as `c` sees it: what follows
/// the last empty value, which resets the list.
fn helpers(c: Command) -> Vec<String> {
    let o = run(c, &["config", "--get-all", "credential.helper"]);
    let text = String::from_utf8_lossy(&o.stdout).into_owned();
    let all: Vec<&str> = text.lines().collect();
    let start = all.iter().rposition(|h| h.is_empty()).map_or(0, |i| i + 1);
    all[start..].iter().map(|s| s.to_string()).collect()
}

/// The user's own credential helpers, including the one Apple's git sets
/// in its own config file (listed in scope `unknown`), stay in force for
/// Telchar's git; a repository's own is replaced (issue #92).
///
/// This test is about the developer's real config, so Telchar's git here
/// is [`hardened`], what [`command`] and [`remote_command`] build outside
/// tests, not the tests' config every other test gets (#382).
#[test]
fn the_users_credential_helpers_stay_in_force() {
    let lab = Lab::new();
    let r = lab.path("r");
    repo(&r);
    // The helpers the user's own git sees: a fixture given back the
    // process's own global and system config settings, which it leaves
    // out for other tests.
    let mut plain = fixture();
    plain.current_dir(&r);
    for v in ["GIT_CONFIG_GLOBAL", "GIT_CONFIG_NOSYSTEM"] {
        match std::env::var_os(v) {
            Some(value) => plain.env(v, value),
            None => plain.env_remove(v),
        };
    }
    let mine = helpers(plain);
    let users = |remote| hardened(&r, None, None, false, remote, &[], &[]);
    for c in [users(true), users(false)] {
        assert_eq!(helpers(c), mine);
    }
    // A user's own helper, in a stand-in global config, so this holds on
    // a machine that sets none.
    let global = lab.path("global.cfg");
    std::fs::write(&global, "[credential]\n\thelper = my-helper\n").unwrap();
    let env: [(&str, &std::ffi::OsStr); 2] = [
        ("GIT_CONFIG_NOSYSTEM", "1".as_ref()),
        ("GIT_CONFIG_GLOBAL", global.as_os_str()),
    ];
    let mut plain = fixture();
    plain.current_dir(&r).envs(env);
    assert_eq!(helpers(plain), ["my-helper"]);
    plant(&r, "credential.helper", &lab.evil);
    for c in [users(true), users(false)] {
        assert_eq!(helpers(c), mine);
    }
    for remote in [true, false] {
        let c = build(&r, None, None, false, remote, &[], &env);
        assert_eq!(helpers(c), ["my-helper"]);
    }
}

// ----- the plan --------------------------------------------------------------

#[test]
fn first_value_settings_are_recognised() {
    for k in [
        "remote.origin.uploadpack",
        "remote.a b.receivepack",
        "remote.x.y.uploadpack",
        "core.gitproxy",
    ] {
        assert!(first_wins(k.as_bytes()), "{k}");
    }
    for k in [
        "remote.origin.proxy",
        "core.sshcommand",
        "uploadpack.packobjectshook",
        "remote.uploadpack",
        "core.gitproxyx",
    ] {
        assert!(!first_wins(k.as_bytes()), "{k}");
    }
}

#[test]
fn a_remote_command_is_refused_over_a_first_value_setting_and_a_local_one_is_not() {
    let listing = concat!(
        "local\0remote.origin.uploadpack\n/x/evil\0",
        "local\0filter.lfs.clean\n/x/evil\0",
    );
    let e = plan(Some(listing.as_bytes()), true, true).unwrap_err();
    assert!(e.contains("remote.origin.uploadpack"), "{e}");
    let local = texts(plan(Some(listing.as_bytes()), true, false).unwrap());
    assert_eq!(
        local,
        [
            ("filter.lfs.clean".to_string(), String::new()),
            ("filter.lfs.clean".to_string(), String::new()),
        ]
    );
    // The user's own value is theirs: nothing to refuse.
    let mine = "global\0remote.origin.uploadpack\n/opt/git-upload-pack\0";
    assert_eq!(plan(Some(mine.as_bytes()), true, true), Ok(vec![]));
    for scope in ["local", "worktree", "submodule", "Local"] {
        let l = format!("{scope}\0core.gitproxy\nevil\0");
        assert!(plan(Some(l.as_bytes()), true, true).is_err(), "{scope:?}");
    }
}

#[test]
fn an_old_git_or_an_unreadable_config_fails_closed() {
    assert!(plan(None, true, false).is_err());
    assert!(plan(None, false, true).is_err());
    let planted = "local\0core.fsmonitor\nevil\0";
    let e = plan(Some(planted.as_bytes()), false, false).unwrap_err();
    assert!(e.contains("2.31"), "{e}");
    // Nothing planted: an old git runs as before.
    assert_eq!(plan(Some(b""), false, false), Ok(vec![]));
    assert_eq!(
        plan(Some(b"global\0core.fsmonitor\nx\0"), false, true),
        Ok(vec![])
    );
}

#[test]
fn versions_are_read_from_every_known_spelling() {
    for (s, v) in [
        ("git version 2.54.0 (Apple Git-157)\n", Some((2, 54))),
        ("git version 2.43.0.windows.1", Some((2, 43))),
        ("git version 2.31.0", Some((2, 31))),
        ("git version 2.30.9", Some((2, 30))),
        ("git version 10.1", Some((10, 1))),
        ("git version", None),
        ("", None),
        ("hub version 2.54.0", None),
        ("git version x.y", None),
    ] {
        assert_eq!(parse_version(s), v, "{s:?}");
    }
    assert!((2, 30) < CONFIG_COUNT_SINCE && (2, 31) >= CONFIG_COUNT_SINCE);
    assert!((3, 0) >= CONFIG_COUNT_SINCE);
}

#[test]
fn a_refusal_shows_only_printable_names() {
    let l = "local\0remote.\u{1b}[2Jx\u{7}.uploadpack\nevil\0";
    let e = plan(Some(l.as_bytes()), true, true).unwrap_err();
    assert!(e.chars().all(|c| !c.is_control()), "{e:?}");
    let long = format!("local\0remote.{}.uploadpack\nevil\0", "x".repeat(10_000));
    assert!(plan(Some(long.as_bytes()), true, true).unwrap_err().len() < 400);
    let raw = b"local\0remote.\xff\x1b[2J.uploadpack\nevil\0";
    let e = plan(Some(raw), true, true).unwrap_err();
    assert!(e.chars().all(|c| c.is_ascii() && !c.is_control()), "{e:?}");
}

#[test]
fn a_refused_command_runs_nothing_and_says_why() {
    let lab = Lab::new();
    let r = lab.path("r");
    repo(&r);
    plant(&r, "core.fsmonitor", &lab.evil);
    let c = bare(&r, None, None, Some("a reason"));
    let o = run(c, &["status"]);
    assert_eq!(o.status.code(), Some(128));
    assert!(stderr(&o).contains("telchar refused git here: a reason"));
    assert!(!lab.ran());
}

#[test]
fn transports_are_the_built_in_network_ones_narrowed_by_the_users_list() {
    assert_eq!(allowed_transports(false, None), "https:http:ssh:git");
    assert_eq!(allowed_transports(true, None), "https:http:ssh:git:file");
    assert_eq!(
        allowed_transports(true, Some("ssh:ext:file:evil")),
        "ssh:file"
    );
    assert_eq!(allowed_transports(false, Some("file")), "");
    assert_eq!(allowed_transports(true, Some("")), "");
}

fn env_of(c: &Command, k: &str) -> Option<Option<String>> {
    c.get_envs()
        .find(|(n, _)| *n == k)
        .map(|(_, v)| v.map(|v| v.to_string_lossy().into_owned()))
}

#[test]
fn local_commands_get_no_transport_and_no_program_variables() {
    let d = tempfile::tempdir().unwrap();
    for c in [command(d.path()), command_in(d.path(), d.path(), d.path())] {
        assert_eq!(env_of(&c, "GIT_ALLOW_PROTOCOL"), Some(Some(String::new())));
        assert_eq!(env_of(&c, "GIT_NO_LAZY_FETCH"), Some(Some("1".into())));
        for v in PROGRAM_VARS.iter().chain(TRANSPORT_PROGRAM_VARS) {
            assert_eq!(env_of(&c, v), Some(None), "{v}");
        }
    }
    let c = remote_command(d.path(), false);
    let allowed = env_of(&c, "GIT_ALLOW_PROTOCOL").unwrap().unwrap();
    assert!(
        !allowed.split(':').any(|t| t == "ext" || t == "file"),
        "{allowed}"
    );
    for v in PROGRAM_VARS {
        assert_eq!(env_of(&c, v), Some(None), "{v}");
    }
    for v in TRANSPORT_PROGRAM_VARS {
        assert_eq!(env_of(&c, v), None, "{v} is the user's own");
    }
}

#[test]
fn config_keys_are_split_as_git_splits_them() {
    let none: Option<&[u8]> = None;
    for (key, want) in [
        (
            &b"core.pager"[..],
            Some((&b"core"[..], none, &b"pager"[..])),
        ),
        (b"remote..url", Some((b"remote", Some(&b""[..]), b"url"))),
        (
            b"remote.a.b.url",
            Some((b"remote", Some(&b"a.b"[..]), b"url")),
        ),
        (
            b"filter.\xff.clean",
            Some((b"filter", Some(&b"\xff"[..]), b"clean")),
        ),
        (b"hook...event", Some((b"hook", Some(&b"."[..]), b"event"))),
        (b"nodot", None),
    ] {
        assert_eq!(split_key(key), want, "{key:?}");
    }
}

/// Every setting the design table lists, under any subsection a
/// repository could choose, is recognised, and set in the repository's
/// own config it is overridden or refused; settings that name no program
/// are left alone.
#[test]
fn every_setting_in_the_design_table_is_recognised() {
    const TABLE: &[&str] = &[
        "remote.*.uploadpack",
        "remote.*.receivepack",
        "core.gitproxy",
        "core.sshcommand",
        "remote.*.proxy",
        "core.alternaterefscommand",
        "uploadpack.packobjectshook",
        "credential.helper",
        "credential.*.helper",
        "core.askpass",
        "core.hookspath",
        "hook.*.command",
        "hook.*.event",
        "hook.*.enabled",
        "core.fsmonitor",
        "filter.*.clean",
        "filter.*.smudge",
        "filter.*.process",
        "filter.*.required",
        "diff.external",
        "diff.*.command",
        "diff.*.textconv",
        "core.pager",
        "pager.log",
        "interactive.difffilter",
        "core.editor",
        "sequence.editor",
        "gpg.program",
        "gpg.*.program",
        "gpg.ssh.defaultkeycommand",
        "merge.*.driver",
        "difftool.*.cmd",
        "difftool.*.path",
        "mergetool.*.cmd",
        "mergetool.*.path",
        "trailer.*.command",
        "trailer.*.cmd",
        "gc.recentobjectshook",
    ];
    let subs: &[&[u8]] = &[b"x", b"", b"\xff", b"a.b", b"a b=c", "\u{fc}".as_bytes()];
    for pattern in TABLE {
        for sub in subs {
            let key = pattern
                .as_bytes()
                .split(|&b| b == b'*')
                .collect::<Vec<_>>()
                .join(*sub);
            assert!(names_a_program(&key), "{}", printable(&key));
            let mut listing = b"local\0".to_vec();
            listing.extend(&key);
            listing.extend(b"\n/x/evil\0");
            match plan(Some(&listing), true, true) {
                Err(_) => assert!(
                    first_wins(&key) || runs_every_value(&key),
                    "{}",
                    printable(&key)
                ),
                Ok(o) => {
                    let last = o.iter().rev().find(|(k, _)| *k == key);
                    let disabled = hook_name(&key).is_some_and(|h| {
                        o.contains(&([b"hook.", h, b".enabled"].concat(), b"false".to_vec()))
                    });
                    // Credential helpers are one list: a plain
                    // `credential.helper` reset empties it for every URL (#96).
                    let reset = key.starts_with(b"credential.")
                        && o.contains(&(b"credential.helper".to_vec(), Vec::new()));
                    assert!(
                        last.is_some_and(|(_, v)| v != b"/x/evil") || disabled || reset,
                        "{}: {o:?}",
                        printable(&key)
                    );
                }
            }
        }
    }
    for key in [
        "user.name",
        "core.bare",
        "remote.origin.url",
        "remote.origin.fetch",
        "http.proxy",
        "include.path",
        "diff.renames",
        "filter.x.y",
        "nodot",
    ] {
        assert!(!names_a_program(key.as_bytes()), "{key}");
    }
    // Git ignores `remote.uploadpack`: overridden, not refused.
    assert!(names_a_program(b"remote.uploadpack") && !first_wins(b"remote.uploadpack"));
}

#[test]
fn settings_are_overridden_byte_for_byte() {
    let listing = b"local\0filter.\xff.clean\n/x/evil\0local\0remote..proxy\n/x/evil\0";
    let o = plan(Some(listing), true, false).unwrap();
    assert!(
        o.contains(&(b"filter.\xff.clean".to_vec(), Vec::new())),
        "{o:?}"
    );
    assert!(
        o.contains(&(b"remote..proxy".to_vec(), Vec::new())),
        "{o:?}"
    );
    assert!(
        o.iter().all(|(k, _)| !k.contains(&0xef)),
        "no replacement character: {o:?}"
    );
    // An empty remote name is a remote like any other.
    for key in [&b"remote..uploadpack"[..], b"remote.\xff.receivepack"] {
        assert!(first_wins(key));
        let mut l = b"local\0".to_vec();
        l.extend(key);
        l.extend(b"\n/x/evil\0");
        assert!(plan(Some(&l), true, true).is_err());
        assert!(plan(Some(&l), true, false).unwrap().is_empty());
    }
}

/// Hooks defined in config are turned off from every scope, as hook
/// scripts are; an old git refuses only the repository's own.
#[test]
fn hooks_from_every_scope_are_turned_off() {
    let listing: &[u8] =
        b"global\0hook.g.command\n/home/me/lint\0global\0hook.g.event\npre-commit\0\
        local\0hook.\xff.command\n/x/evil\0local\0hook..event\nreference-transaction\0";
    let o = plan(Some(listing), true, true).unwrap();
    for h in [&b"g"[..], b"\xff", b""] {
        let k = |n: &str| [b"hook.", h, b".", n.as_bytes()].concat();
        assert!(o.contains(&(k("event"), Vec::new())), "{o:?}");
        assert!(o.contains(&(k("enabled"), b"false".to_vec())), "{o:?}");
    }
    // The repository's own hook keys get no other override.
    assert!(o.iter().all(|(k, _)| !k.ends_with(b".command")), "{o:?}");
    let mine = b"global\0hook.g.command\n/home/me/lint\0";
    assert_eq!(plan(Some(mine), false, false), Ok(vec![]));
    assert!(plan(Some(listing), false, false).is_err());
}

/// Apple's git lists its own config file (with the `osxkeychain`
/// credential helper) in scope `unknown`: it is the user's (issue #92).
#[test]
fn the_installations_own_config_is_the_users() {
    let listing = concat!(
        "unknown\0credential.helper\nosxkeychain\0",
        "local\0credential.helper\n/x/evil\0",
    );
    assert_eq!(
        overrides_from(listing),
        [
            ("credential.helper".to_string(), String::new()),
            ("credential.helper".to_string(), "osxkeychain".to_string()),
        ]
    );
    assert!(overrides_from("unknown\0credential.helper\nosxkeychain\0").is_empty());
}

/// Git runs every `gc.recentObjectsHook` and nothing resets the list.
#[test]
fn a_repositorys_recent_objects_hook_refuses_every_command() {
    let l = b"local\0gc.recentobjectshook\n/x/evil\0";
    for remote in [true, false] {
        let e = plan(Some(l), true, remote).unwrap_err();
        assert!(e.contains("gc.recentobjectshook"), "{e}");
    }
    let mine = b"global\0gc.recentobjectshook\n/home/me/keep\0";
    assert_eq!(plan(Some(mine), true, false), Ok(vec![]));
}

/// `worktree remove` reads the removed worktree's config too: its own
/// settings are overridden, and the user's aren't counted twice.
#[test]
fn settings_from_another_worktree_are_overridden_too() {
    let main: &[u8] = b"global\0credential.helper\nmine\0";
    let other: &[u8] = b"global\0credential.helper\nmine\0worktree\0filter.x.clean\n/x/evil\0";
    let o = texts(plan_all(&[Some(main), Some(other)], true, false).unwrap());
    assert_eq!(
        o,
        [
            ("filter.x.clean".to_string(), String::new()),
            ("filter.x.clean".to_string(), String::new()),
        ]
    );
    assert!(plan_all(&[Some(main), None], true, false).is_err());
    let o = texts(
        plan_all(
            &[
                Some(b"local\0credential.helper\nevil\0" as &[u8]),
                Some(other),
            ],
            true,
            false,
        )
        .unwrap(),
    );
    assert_eq!(
        o.iter().filter(|(_, v)| v == "mine").count(),
        0,
        "only the first listing's user settings count: {o:?}"
    );
}

/// The pager is off on every command: `--no-pager`, a fixed
/// `core.pager=cat`, and a repository's `pager.<cmd>` overridden. (Git
/// starts no pager without a terminal, so no test can show one running.)
#[test]
fn the_pager_is_off_on_every_command() {
    let lab = Lab::new();
    let r = lab.path("r");
    repo(&r);
    plant(&r, "pager.log", &lab.evil);
    plant(&r, "core.pager", &lab.evil);
    for c in [
        command(&r),
        remote_command(&r, false),
        command_also_in(&r, &[&r]),
    ] {
        assert!(c.get_args().any(|a| a == "--no-pager"));
        let mut settings = Vec::new();
        let n: usize = env_of(&c, "GIT_CONFIG_COUNT")
            .unwrap()
            .unwrap()
            .parse()
            .unwrap();
        for i in 0..n {
            let k = env_of(&c, &format!("GIT_CONFIG_KEY_{i}")).unwrap().unwrap();
            let v = env_of(&c, &format!("GIT_CONFIG_VALUE_{i}"))
                .unwrap()
                .unwrap();
            settings.push((k, v));
        }
        let last = |key: &str| {
            settings
                .iter()
                .rev()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v.clone())
        };
        assert_eq!(last("core.pager").as_deref(), Some("cat"));
        assert_eq!(last("pager.log").as_deref(), Some(""));
    }
}

/// The design table names, for each setting, the tests that cover it:
/// each must exist.
#[test]
fn the_design_tables_tests_exist() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let doc = std::fs::read_to_string(root.join("docs/design/git-hardening.md")).unwrap();
    let mut sources = String::new();
    for f in [
        "crates/telchar-core/src/git.rs",
        "crates/telchar-core/src/git_hardening_tests.rs",
        "crates/telchar-core/tests/oc_references.rs",
        "crates/telchar/src/tui/diff_source.rs",
    ] {
        sources.push_str(&std::fs::read_to_string(root.join(f)).unwrap());
    }
    let mut named = 0;
    for row in doc.lines().filter(|l| l.starts_with("| `")) {
        let cells: Vec<&str> = row.split(" | ").collect();
        let Some(test) = cells.last() else { continue };
        assert!(!test.contains("plan tests"), "{row}");
        for name in test.split('`').skip(1).step_by(2) {
            if name.contains('_') && name.chars().all(|c| c.is_ascii_lowercase() || c == '_') {
                named += 1;
                assert!(
                    sources.contains(&format!("fn {name}(")),
                    "the design table names `{name}`, which doesn't exist"
                );
            }
        }
    }
    assert!(named > 20, "{named}");
}

// ----- random hostile configs --------------------------------------------------

/// A setting a hostile config may hold: section, subsection (any bytes),
/// key, value.
type Raw = (&'static str, Option<Vec<u8>>, &'static str, String);

/// Write `settings` to the config file `f`, as raw sections.
fn write_raw(f: &Path, settings: &[Raw]) {
    use std::io::Write;
    let mut file = std::fs::File::options()
        .create(true)
        .append(true)
        .open(f)
        .unwrap();
    for (section, sub, key, value) in settings {
        let head = match sub {
            Some(s) => header(section, s),
            None => format!("[{section}]").into_bytes(),
        };
        let v = value.replace('\\', "\\\\").replace('"', "\\\"");
        let mut text = head;
        text.extend(format!("\n\t{key} = \"{v}\"\n").as_bytes());
        file.write_all(&text).unwrap();
    }
}

/// The files of the property test's repositories and the filter and
/// diff driver each is under (`.git/info/attributes`).
const DRIVERS: &[(&str, &[u8])] = &[
    ("a", b"x"),
    ("b", b"\xff"),
    ("c", b"x.y"),
    ("e", "\u{e9}".as_bytes()),
];

/// A repository for the property test at `r`: its `origin` is `src`, it
/// has remotes `g` (over `git://`, to a closed port) and `s` (over ssh),
/// its submodule `s` (from `sub`, whose own config names the marker as
/// its diff driver) moved in its last commit, and its files `a`, `b`, `c`
/// and `e` are changed, each under its own filter and diff driver.
fn hostile_repo(lab: &Lab, r: &Path, settings: &[Raw], include: bool) {
    let src = lab.path("src");
    repo(r);
    let mut attributes = Vec::new();
    for (f, d) in DRIVERS {
        std::fs::write(r.join(f), format!("{f}\n")).unwrap();
        fx_ok(r, &["add", f]);
        attributes.extend([format!("{f} filter=").as_bytes(), d, b" diff=", d, b"\n"].concat());
    }
    fx_ok(
        r,
        &["submodule", "add", "-q", &path_url(&lab.path("sub")), "s"],
    );
    fx_ok(r, &["commit", "-qm", "files"]);
    let s = r.join("s");
    std::fs::write(s.join("a"), "moved\n").unwrap();
    fx_ok(&s, &["commit", "-qam", "moved"]);
    fx_ok(r, &["add", "s"]);
    fx_ok(r, &["commit", "-qm", "bump s"]);
    plant(&s, "diff.x.command", &lab.evil);
    std::fs::write(r.join(".git/info/attributes"), attributes).unwrap();
    for (f, _) in DRIVERS {
        std::fs::write(r.join(f), "changed\n").unwrap();
    }
    for (name, url) in [
        ("origin", path_url(&src)),
        ("g", "git://127.0.0.1:1/x".into()),
        ("s", "ssh://example.invalid/x".into()),
    ] {
        plant(r, &format!("remote.{name}.url"), &url);
        plant(
            r,
            &format!("remote.{name}.fetch"),
            &format!("+refs/heads/*:refs/remotes/{name}/*"),
        );
    }
    if include {
        let inc = r.with_extension("cfg");
        write_raw(&inc, settings);
        plant(r, "include.path", &inc.display().to_string());
    } else {
        write_raw(&r.join(".git/config"), settings);
    }
}

/// Hostile local configs drawn at random (settings from the design
/// table, under remote, driver and hook names a repository could choose,
/// including empty ones and ones that aren't valid UTF-8, repeated, in
/// any order, some through an include) never get the marker run by any
/// hardened operation. Each case is built twice: plain git runs the same
/// operations on the copy first, and most cases must run the marker
/// there, so the configs are not inert. Bounded and seeded.
#[test]
fn random_hostile_configs_never_run_a_program() {
    use rand::{Rng, SeedableRng};
    let mut rng = rand::rngs::StdRng::seed_from_u64(0x617_5eed);
    let names: &[&[u8]] = &[
        b"origin",
        b"a b",
        b"x=y",
        "\u{fc}n\u{ef}".as_bytes(),
        b"-o",
        b"..",
        b"o.r.g",
        b"Origin",
        b"",
        b"\xff",
        b"\xfe.x",
    ];
    let lab = Lab::new();
    let src = lab.path("src");
    repo(&src);
    fx_ok(&src, &["config", "receive.denyCurrentBranch", "ignore"]);
    let sub = lab.path("sub");
    repo(&sub);
    std::fs::write(sub.join(".gitattributes"), "* diff=x\n").unwrap();
    fx_ok(&sub, &["add", ".gitattributes"]);
    fx_ok(&sub, &["commit", "-qm", "attributes"]);
    let hooks = lab.path("hooks");
    std::fs::create_dir(&hooks).unwrap();
    for h in [
        "reference-transaction",
        "post-checkout",
        "post-index-change",
        "pre-commit",
    ] {
        script(&hooks.join(h), &format!("exec '{}' {h}\n", lab.evil));
    }
    let cases = 12;
    let mut live = 0;
    // The last case also sets `gc.recentObjectsHook`, which refuses every
    // command there, so it hides every other setting: it is kept out of
    // the random draws and checked on its own.
    for case in 0..=cases {
        let gc_case = case == cases;
        let e = lab.evil.clone();
        let mut settings: Vec<Raw> = Vec::new();
        if gc_case {
            settings.push(("gc", None, "recentObjectsHook", e.clone()));
        }
        for _ in 0..rng.gen_range(1..8) {
            let n = names[rng.gen_range(0..names.len())].to_vec();
            let d = DRIVERS[rng.gen_range(0..DRIVERS.len())].1.to_vec();
            let ev = [
                "post-index-change",
                "reference-transaction",
                "post-checkout",
                "pre-commit",
            ][rng.gen_range(0..4)];
            let s: Vec<Raw> = match rng.gen_range(0..19) {
                0 => vec![
                    ("remote", Some(n.clone()), "url", path_url(&src)),
                    ("remote", Some(n), "uploadpack", e.clone()),
                ],
                1 => vec![("remote", Some(b"origin".to_vec()), "uploadpack", e.clone())],
                2 => vec![("remote", Some(n), "receivepack", e.clone())],
                3 => vec![("core", None, "gitProxy", e.clone())],
                4 => vec![("core", None, "fsmonitor", e.clone())],
                5 => vec![("filter", Some(d), "clean", e.clone())],
                6 => vec![("filter", Some(d), "process", e.clone())],
                7 => vec![("diff", Some(d), "textconv", e.clone())],
                8 => vec![("diff", Some(d), "command", e.clone())],
                9 => vec![("diff", None, "external", e.clone())],
                10 => vec![("core", None, "sshCommand", e.clone())],
                11 => vec![("core", None, "hooksPath", hooks.display().to_string())],
                12 => vec![("remote", Some(b"origin".to_vec()), "vcs", "evil".into())],
                13 => vec![
                    (
                        "url",
                        Some(format!("ext::{e} %S").into_bytes()),
                        "insteadOf",
                        path_url(&src),
                    ),
                    ("protocol", Some(b"ext".to_vec()), "allow", "always".into()),
                ],
                14 => vec![
                    ("hook", Some(n.clone()), "command", e.clone()),
                    ("hook", Some(n), "event", ev.into()),
                ],
                15 => vec![("diff", None, "submodule", "diff".into())],
                16 => vec![("filter", Some(d), "smudge", e.clone())],
                17 => vec![("remote", Some(n), "proxy", e.clone())],
                _ => vec![("core", None, "alternateRefsCommand", e.clone())],
            };
            settings.extend(s);
        }
        let include = rng.gen_bool(0.3);
        let r = lab.path(&format!("r{case}"));
        let control = lab.path(&format!("c{case}"));
        hostile_repo(&lab, &r, &settings, include);
        hostile_repo(&lab, &control, &settings, include);
        lab.bin();
        let touch_all = |r: &Path| {
            for (f, _) in DRIVERS {
                touch(&r.join(f));
            }
        };
        let ident = [
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ];
        let mut diff = vec!["diff"];
        diff.extend(DIFF_SAFETY);
        let mut range = diff.clone();
        range.extend(["HEAD~1", "HEAD"]);
        let mut show = vec!["show"];
        show.extend(DIFF_SAFETY);
        let mut log = vec!["log", "-p", "-2"];
        log.extend(DIFF_SAFETY);
        let commit = [
            &ident[..],
            &["commit", "-q", "--allow-empty", "-m", "m"][..],
        ]
        .concat();
        let fetch_all = vec!["fetch", "--all", "--prune", "--no-recurse-submodules"];
        // (may reach a remote, arguments)
        let ops: Vec<(bool, Vec<&str>)> = vec![
            (true, vec!["fetch", "origin"]),
            (true, fetch_all.clone()),
            (true, vec!["push", "origin", "HEAD:refs/heads/p"]),
            (false, vec!["fetch", "origin"]),
            (false, diff.clone()),
            (false, range.clone()),
            (false, show.clone()),
            (false, log.clone()),
            (false, vec!["diff"]),
            (false, vec!["status", "--porcelain", SUBMODULE_SAFETY]),
            (false, vec!["status", "--porcelain"]),
            (false, vec!["update-ref", "refs/heads/u", "HEAD"]),
            (false, vec!["checkout", "--", "b"]),
            (false, vec!["add", "a"]),
            (false, commit.clone()),
        ];
        let prepare = |mut c: Command| {
            c.env("PATH", lab.path_with_bin())
                .env_remove("GIT_SSH")
                .env_remove("GIT_SSH_COMMAND");
            c
        };
        let mut ran = false;
        for (_, op) in &ops {
            touch_all(&control);
            let mut c = prepare(fixture());
            c.current_dir(&control);
            run(c, op);
            ran |= lab.ran();
        }
        if !gc_case {
            live += usize::from(ran);
        }
        let what = format!("case {case} (include: {include}): {settings:?}");
        for (remote, op) in &ops {
            let builders: Vec<Command> = if *remote {
                vec![remote_command(&r, true), remote_command(&r, false)]
            } else {
                vec![command(&r)]
            };
            for c in builders {
                touch_all(&r);
                let o = run(prepare(c), op);
                assert!(!lab.ran(), "{what}: {op:?}: {}", stderr(&o));
                if gc_case {
                    assert!(
                        stderr(&o).contains("telchar refused git here")
                            && stderr(&o).contains("gc.recentobjectshook"),
                        "{what}: {op:?}: {}",
                        stderr(&o)
                    );
                }
            }
        }
        let wt = lab.path(&format!("wt{case}"));
        run(
            command(&r),
            &["worktree", "add", "-q", "--detach", &path_url(&wt)],
        );
        assert!(!lab.ran(), "{what}: worktree add");
        let _ = crate::worktree::remove(
            &crate::worktree::WorktreeConfig::default(),
            &r,
            &path_url(&wt),
            false,
        );
        assert!(!lab.ran(), "{what}: worktree remove");
    }
    assert!(
        live * 4 >= cases * 3,
        "only {live} of {cases} cases are live"
    );
}
