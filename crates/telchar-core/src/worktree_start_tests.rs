//! A worktree's start command in the sandbox (see [`StartSandbox`]): it
//! gets what a shell command in the new worktree's session would get.
//! Package managers are played by stand-in scripts, never the network.

use super::*;
use crate::permission::{Effect, Rule};
use crate::sandbox::{support, Network, Settings, Support, Unsupported, RUN_SETTING};

fn supported() -> bool {
    support() == Support::Yes
}

/// A repository with one commit, and the folder its worktrees go in.
struct Repo {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    parent: PathBuf,
}

fn repo_in(base: &Path) -> Repo {
    let tmp = tempfile::tempdir_in(base).unwrap();
    let real = tmp.path().canonicalize().unwrap();
    let root = real.join("repo");
    std::fs::create_dir_all(root.join("scripts")).unwrap();
    for a in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.email", "t@t"],
        &["config", "user.name", "t"],
        &["config", "commit.gpgsign", "false"],
        &["config", "tag.gpgsign", "false"],
    ] {
        git(&root, a).unwrap();
    }
    std::fs::write(root.join("README"), "r").unwrap();
    // A package's own install script, as `npm install` would run it:
    // it writes where `escape-to.txt` (made by the test) says.
    std::fs::write(
        root.join("scripts/postinstall.sh"),
        "echo ran >> ran.txt\nif [ -f escape-to.txt ]; then echo escaped > \"$(cat escape-to.txt)\"; fi\n",
    )
    .unwrap();
    git(&root, &["add", "."]).unwrap();
    git(&root, &["commit", "-q", "-m", "first"]).unwrap();
    Repo {
        parent: real.join("worktrees"),
        root,
        _tmp: tmp,
    }
}

fn repo() -> Repo {
    repo_in(&std::env::temp_dir())
}

fn cfg(r: &Repo, start: &str) -> WorktreeConfig {
    WorktreeConfig {
        directory: Some(r.parent.display().to_string()),
        start: Some(start.into()),
    }
}

fn opts(name: &str, sandbox: StartSandbox) -> Create {
    Create {
        name: Some(name.into()),
        sandbox,
        ..Default::default()
    }
}

/// The defaults: sandboxed, on this machine as it is.
fn default_sandbox() -> StartSandbox {
    StartSandbox {
        settings: Some(Settings::default()),
        ..Default::default()
    }
}

/// A folder outside the repository and the worktree.
fn outside() -> (tempfile::TempDir, PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().canonicalize().unwrap();
    (d, p)
}

fn worktrees(r: &Repo) -> usize {
    list(&r.root).unwrap().len()
}

/// The regression: a start command running the repository's own script
/// (as `npm install` runs a package's) can't write outside the new
/// worktree. It fails, the message names `sandbox.write` and
/// `external_directory`, and it isn't run again outside the sandbox.
#[test]
fn a_start_command_cant_write_outside_the_worktree() {
    if !supported() {
        return;
    }
    let r = repo();
    let (_o, out) = outside();
    let target = out.join("escaped");
    // The path is computed by the script, where no analysis could see it.
    let start = format!(
        "echo {} > escape-to.txt && sh scripts/postinstall.sh",
        target.display()
    );
    let e = create(
        &cfg(&r, &start),
        &r.root,
        &opts("escape", default_sandbox()),
    )
    .unwrap_err()
    .to_string();
    assert!(!target.exists(), "the start command wrote outside: {e}");
    assert!(e.contains("the sandbox refused a write to"), "{e}");
    assert!(e.contains(&target.display().to_string()), "{e}");
    assert!(e.contains(r#""sandbox": {"write": [...]}"#), "{e}");
    assert!(e.contains(r#""external_directory""#), "{e}");
    assert!(e.contains("wasn't run again outside the sandbox"), "{e}");
    let wt = r.parent.join("escape");
    assert!(e.contains(&wt.display().to_string()), "{e}");
    // It ran once, in the sandbox.
    assert_eq!(
        std::fs::read_to_string(wt.join("ran.txt")).unwrap(),
        "ran\n"
    );
}

/// Writing the main checkout (`$TELCHAR_WORKTREE_BASE`) is outside the
/// new worktree too; reading it is fine.
#[test]
fn the_main_checkout_is_read_only_to_it() {
    if !supported() {
        return;
    }
    let r = repo();
    let ok = create(
        &cfg(&r, "cp \"$TELCHAR_WORKTREE_BASE/README\" copied"),
        &r.root,
        &opts("reads", default_sandbox()),
    );
    let (wt, _) = ok.unwrap();
    assert_eq!(std::fs::read_to_string(wt.join("copied")).unwrap(), "r");
    let e = create(
        &cfg(&r, "echo x > \"$TELCHAR_WORKTREE_BASE/planted\""),
        &r.root,
        &opts("writes", default_sandbox()),
    )
    .unwrap_err()
    .to_string();
    assert!(!r.root.join("planted").exists());
    assert!(e.contains("the sandbox refused a write"), "{e}");
}

/// What common setups do, played by stand-ins: `npm install` (packages in
/// `node_modules`, its scripts building, a temp file), `cargo fetch`
/// (`Cargo.lock`, `target/`), `pip install -e .` (a `.venv` and an
/// `.egg-info`), and git in the new worktree (which writes the main
/// checkout's git folder).
#[test]
fn common_setups_still_work() {
    if !supported() {
        return;
    }
    let r = repo();
    let npm = "mkdir -p node_modules/left-pad && echo 'module.exports = 1' > node_modules/left-pad/index.js && sh scripts/postinstall.sh && t=$(mktemp \"$TMPDIR/npm.XXXXXX\") && echo tmp > \"$t\" && mkdir -p build && cp \"$t\" build/from-tmp";
    let cargo = "echo '# lock' > Cargo.lock && mkdir -p target/debug/.fingerprint && echo f > target/debug/.fingerprint/x";
    let pip = "mkdir -p .venv/lib/site-packages src/pkg.egg-info && echo \"$PWD\" > .venv/lib/site-packages/__editable__.pkg.pth && echo PKG-INFO > src/pkg.egg-info/PKG-INFO";
    let commit = "git -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -q --allow-empty -m 'start'";
    let start = format!("{npm} && {cargo} && {pip} && {commit}");
    let (wt, _) = create(&cfg(&r, &start), &r.root, &opts("setup", default_sandbox()))
        .unwrap_or_else(|e| panic!("{e:#}"));
    for f in [
        "node_modules/left-pad/index.js",
        "ran.txt",
        "build/from-tmp",
        "Cargo.lock",
        "target/debug/.fingerprint/x",
        ".venv/lib/site-packages/__editable__.pkg.pth",
        "src/pkg.egg-info/PKG-INFO",
    ] {
        assert!(wt.join(f).exists(), "{f}");
    }
    assert_eq!(
        git(&wt, &["log", "-1", "--format=%s"]).unwrap(),
        "start",
        "the commit landed in the shared git folder"
    );
}

/// As for shell commands (D129): your own package caches aren't writable
/// by default, `"caches": true` makes them so and `false` doesn't
/// (checked on the policy: the tests don't write the real ones). The home
/// folder itself never is.
#[test]
fn your_package_caches_are_writable_only_with_caches_true() {
    let r = repo();
    let home = dirs::home_dir().unwrap();
    // The caches where this test process has them (a developer's
    // `CARGO_HOME` need not be `~/.cargo`), a Cargo target folder aside.
    let target = crate::sandbox::cargo_target_dir();
    let caches: Vec<PathBuf> = crate::sandbox::cache_dirs()
        .into_iter()
        .filter(|c| Some(c) != target.as_ref())
        .collect();
    assert!(!caches.is_empty());
    let policy =
        |s: &Settings| start_policy(&r.root, "worktree-start-test-caches", s, &[]).unwrap();
    let default = policy(&Settings::default());
    for c in &caches {
        assert!(!default.writes(&c.join("x")), "{}", c.display());
    }
    // Telchar's tools' folders, not the caches' folder itself.
    assert!(default.writes(&crate::build_caches::root().join("go/x")));
    assert!(!default.writes(&crate::build_caches::root().join("x")));
    assert!(!default.writes(&home.join("x")));
    assert!(default.writes(&r.root.join("x")));
    if !crate::build_caches::in_agent() {
        let on = policy(&Settings {
            caches: Some(true),
            ..Default::default()
        });
        for c in &caches {
            assert!(on.writes(&c.join("x")), "{}", c.display());
        }
    }
    let off = policy(&Settings {
        caches: Some(false),
        ..Default::default()
    });
    for c in &caches {
        assert!(!off.writes(&c.join("x")), "{}", c.display());
    }
    let _ = crate::sandbox::tmp::sweep_in(&crate::sandbox::tmp::root());
}

/// It gets the package caches' variables a shell command gets, and can
/// write there (D129); with `"caches": false`, none.
#[test]
fn it_gets_the_package_caches_variables() {
    if !supported() {
        return;
    }
    let r = repo();
    // A variable this test process sets for itself wins, as it would.
    let want = std::env::var("MAGEFILE_CACHE").unwrap_or_else(|_| {
        crate::sandbox::canonical(&crate::build_caches::root())
            .join("mage")
            .display()
            .to_string()
    });
    let (wt, _) = create(
        &cfg(
            &r,
            "printf %s \"$MAGEFILE_CACHE\" > mage.txt && mkdir -p \"$MAGEFILE_CACHE\" && touch \"$MAGEFILE_CACHE/x\"",
        ),
        &r.root,
        &opts("caches", default_sandbox()),
    )
    .unwrap();
    assert_eq!(std::fs::read_to_string(wt.join("mage.txt")).unwrap(), want);
    if std::env::var_os("MAGEFILE_CACHE").is_some() {
        return;
    }
    let off = StartSandbox {
        settings: Some(Settings {
            caches: Some(false),
            ..Default::default()
        }),
        ..Default::default()
    };
    let (wt, _) = create(
        &cfg(&r, "printf %s \"$MAGEFILE_CACHE\" > mage.txt"),
        &r.root,
        &opts("caches-off", off),
    )
    .unwrap();
    assert_eq!(std::fs::read_to_string(wt.join("mage.txt")).unwrap(), "");
}

/// The sandbox lets a start command's git read the tests' git config
/// and its empty global ignore and attributes files (#385): they are in
/// a per-user folder in the temporary folder (on Linux, `/tmp`), which no
/// protected path covers and the Landlock read rules reach. Were they
/// refused, git in the sandbox would fall back to the developer's own
/// files.
#[test]
fn the_sandbox_lets_git_read_the_tests_git_config() {
    let r = repo();
    let policy = start_policy(
        &r.root,
        "worktree-start-test-git-config",
        &Settings::default(),
        &[],
    )
    .unwrap();
    let [(_, global), _] =
        crate::git::test_config().expect("unit tests start in the tests' config");
    let global = std::path::Path::new(global).canonicalize().unwrap();
    let dir = global.parent().unwrap();
    let (reads, _) = crate::sandbox::landlock_paths(&policy);
    for f in [global.clone(), dir.join("ignore"), dir.join("attributes")] {
        assert!(f.is_file(), "{}", f.display());
        assert!(!policy.refuses_read(&f), "{}", f.display());
        assert!(
            reads.iter().any(|p| f.starts_with(p)),
            "{}: {reads:?}",
            f.display()
        );
    }
    let _ = crate::sandbox::tmp::sweep_in(&crate::sandbox::tmp::root());
}

/// A machine that can't sandbox refuses the start command before anything
/// is made, naming `"unsupported": "run"`; with that set, it runs without
/// the sandbox. Without a start command, nothing needs the sandbox.
#[test]
fn a_machine_that_cant_sandbox_refuses_it_before_anything_is_made() {
    let r = repo();
    let (_o, out) = outside();
    let target = out.join("unsandboxed");
    let start = format!("echo x > {}", target.display());
    let cant = |settings: Settings| StartSandbox {
        settings: Some(settings),
        rules: vec![],
        support: Some(Support::No("no sandbox in this test".into())),
    };
    let e = create(
        &cfg(&r, &start),
        &r.root,
        &opts("refused", cant(Settings::default())),
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("The worktree wasn't created"), "{e}");
    assert!(e.contains(RUN_SETTING), "{e}");
    assert!(e.contains("no sandbox in this test"), "{e}");
    assert!(!r.parent.join("refused").exists());
    assert_eq!(worktrees(&r), 1, "no worktree was added");
    assert!(!target.exists());
    // Opted out: it runs, unsandboxed.
    let run = Settings {
        unsupported: Some(Unsupported::Run),
        ..Default::default()
    };
    create(&cfg(&r, &start), &r.root, &opts("run", cant(run))).unwrap();
    assert!(target.exists());
    // No start command: the worktree is made.
    let none = WorktreeConfig {
        directory: Some(r.parent.display().to_string()),
        start: Some("   ".into()),
    };
    create(&none, &r.root, &opts("plain", cant(Settings::default()))).unwrap();
}

/// `"enabled": false` runs it without the sandbox, as it does commands.
#[test]
fn enabled_false_runs_it_unsandboxed() {
    let r = repo();
    let (_o, out) = outside();
    let target = out.join("off");
    let off = StartSandbox {
        settings: Some(Settings {
            enabled: Some(false),
            ..Default::default()
        }),
        ..Default::default()
    };
    create(
        &cfg(&r, &format!("echo x > {}", target.display())),
        &r.root,
        &opts("off", off),
    )
    .unwrap();
    assert!(target.exists());
}

/// `"network": "allowlist"` isn't available yet: refused before anything
/// is made, as commands are.
#[test]
fn allowlist_is_refused_before_anything_is_made() {
    let r = repo();
    let allow = StartSandbox {
        settings: Some(Settings {
            network: Some(Network::Allowlist),
            ..Default::default()
        }),
        support: Some(Support::Yes),
        ..Default::default()
    };
    let e = create(&cfg(&r, "true"), &r.root, &opts("allow", allow))
        .unwrap_err()
        .to_string();
    assert!(e.contains("allowlist"), "{e}");
    assert_eq!(worktrees(&r), 1);
}

/// `"network": "none"` is followed: a connection to this machine fails,
/// and the message says why. With the default (`all`) it connects.
#[test]
fn the_network_setting_is_followed() {
    if !supported() {
        return;
    }
    let r = repo();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let start = format!("exec 3<>/dev/tcp/127.0.0.1/{port} && echo hi >&3");
    let none = StartSandbox {
        settings: Some(Settings {
            network: Some(Network::None),
            ..Default::default()
        }),
        ..Default::default()
    };
    let e = create(&cfg(&r, &start), &r.root, &opts("offline", none))
        .unwrap_err()
        .to_string();
    assert!(e.contains(r#""network": "none""#), "{e}");
    match listener.accept() {
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
        other => panic!("it connected: {other:?}"),
    }
    create(
        &cfg(&r, &start),
        &r.root,
        &opts("online", default_sandbox()),
    )
    .unwrap();
    listener.set_nonblocking(false).unwrap();
    let (_conn, _) = listener.accept().unwrap();
}

/// Rules count: an `external_directory` allow and `sandbox.write` add
/// folders it may write; a `read` deny protects a path even inside an
/// allowed folder (the deny wins), and the message says so.
#[test]
fn rules_and_settings_add_folders_and_denies_win() {
    if !supported() {
        return;
    }
    let r = repo();
    let (_a, allowed) = outside();
    let (_b, extra) = outside();
    let secret = allowed.join("secret");
    // A folder that exists when the command starts: on Linux, Landlock
    // can't cover a file made later directly in a folder that holds a
    // protected path (see docs/sandbox.md, Limits).
    std::fs::create_dir(allowed.join("w")).unwrap();
    std::fs::write(&secret, "s").unwrap();
    let rules = vec![
        Rule::new(
            "external_directory",
            &format!("{}/*", allowed.display()),
            Effect::Allow,
        ),
        Rule::new("read", &secret.display().to_string(), Effect::Deny),
    ];
    let sandbox = StartSandbox {
        settings: Some(Settings {
            write: vec![extra.display().to_string()],
            ..Default::default()
        }),
        rules: rules.clone(),
        support: None,
    };
    let start = format!(
        "echo a > {}/w/a && echo b > {}/b",
        allowed.display(),
        extra.display()
    );
    create(&cfg(&r, &start), &r.root, &opts("granted", sandbox.clone())).unwrap();
    assert!(allowed.join("w/a").exists() && extra.join("b").exists());
    let e = create(
        &cfg(&r, &format!("cat {}", secret.display())),
        &r.root,
        &opts("denied", sandbox.clone()),
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("the sandbox protects"), "{e}");
    assert!(e.contains(&secret.display().to_string()), "{e}");
    let e = create(
        &cfg(&r, &format!("echo x > {}", secret.display())),
        &r.root,
        &opts("overwrite", sandbox),
    )
    .unwrap_err()
    .to_string();
    assert_eq!(std::fs::read_to_string(&secret).unwrap(), "s", "{e}");
}

/// It gets a temp folder of its own as `TMPDIR`, in the sandbox's root,
/// and the folder is removed once it ends.
#[test]
fn it_gets_its_own_temp_folder_which_goes_after() {
    if !supported() {
        return;
    }
    let r = repo();
    let (wt, _) = create(
        &cfg(
            &r,
            "printf %s \"$TMPDIR\" > tmpdir.txt && touch \"$TMPDIR/x\"",
        ),
        &r.root,
        &opts("tmp", default_sandbox()),
    )
    .unwrap();
    let tmp = PathBuf::from(std::fs::read_to_string(wt.join("tmpdir.txt")).unwrap());
    let root = crate::sandbox::canonical(&crate::sandbox::tmp::root());
    assert!(
        crate::sandbox::canonical(&tmp).starts_with(&root),
        "{} in {}",
        tmp.display(),
        root.display()
    );
    assert!(tmp
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("worktree-start-"));
    assert!(!tmp.exists(), "the temp folder is gone");
}

/// Unicode and spaces in the folders and the worktree's name.
#[test]
fn unicode_and_spaces_in_paths() {
    if !supported() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let odd = base.path().join("wörk trée ü");
    std::fs::create_dir_all(&odd).unwrap();
    let r = repo_in(&odd);
    let (wt, _) = create(
        &cfg(
            &r,
            "echo ok > \"ünï çødé.txt\" && mkdir -p 'node modules/ß'",
        ),
        &r.root,
        &opts("ünï-çødé", default_sandbox()),
    )
    .unwrap_or_else(|e| panic!("{e:#}"));
    assert!(wt.join("ünï çødé.txt").exists());
    assert!(wt.join("node modules/ß").is_dir());
}

/// A refusal is found at the end of a lot of error output, and a command
/// writing far more than is kept still finishes.
#[test]
fn a_refusal_after_a_flood_of_output_is_still_named() {
    if !supported() {
        return;
    }
    let r = repo();
    let (_o, out) = outside();
    let target = out.join("late");
    let start = format!(
        "head -c 300000 /dev/zero | tr '\\0' x >&2; echo >&2; echo x > {}",
        target.display()
    );
    let e = create(&cfg(&r, &start), &r.root, &opts("flood", default_sandbox()))
        .unwrap_err()
        .to_string();
    assert!(e.contains("the sandbox refused a write to"), "{e:.300}");
    assert!(!target.exists());
}

/// Every combination of the settings and support: the start command is
/// refused (and nothing made) exactly where the sandbox's own decision
/// refuses commands; otherwise the worktree is made and the command runs.
#[test]
fn every_setting_combination_decides_as_commands_do() {
    let r = repo();
    let mut n = 0;
    for enabled in [None, Some(true), Some(false)] {
        for network in [
            None,
            Some(Network::All),
            Some(Network::None),
            Some(Network::Allowlist),
        ] {
            for unsupported in [None, Some(Unsupported::Refuse), Some(Unsupported::Run)] {
                for sup in [Support::Yes, Support::No("test".into())] {
                    if sup == Support::Yes && !supported() {
                        continue;
                    }
                    let settings = Settings {
                        enabled,
                        network,
                        unsupported,
                        ..Default::default()
                    };
                    let refused = matches!(
                        crate::sandbox::decide(&settings, &sup),
                        crate::sandbox::Decision::Refuse { .. }
                    );
                    n += 1;
                    let name = format!("combo-{n}");
                    let sb = StartSandbox {
                        settings: Some(settings.clone()),
                        rules: vec![],
                        support: Some(sup.clone()),
                    };
                    let got = create(&cfg(&r, "echo ran > ran.txt"), &r.root, &opts(&name, sb));
                    let made = r.parent.join(&name);
                    if refused {
                        assert!(got.is_err(), "{settings:?} {sup:?}");
                        assert!(!made.exists(), "{settings:?} {sup:?}");
                    } else {
                        let (wt, _) = got.unwrap_or_else(|e| panic!("{settings:?} {sup:?}: {e:#}"));
                        assert!(wt.join("ran.txt").exists());
                    }
                }
            }
        }
    }
    assert!(n >= 36);
}

/// Stress: several repositories each make worktrees at once, every start
/// command sandboxed with its own temp folder.
#[test]
fn many_start_commands_at_once() {
    if !supported() {
        return;
    }
    let handles: Vec<_> = (0..4)
        .map(|i| {
            std::thread::spawn(move || {
                let r = repo();
                let mut tmps = Vec::new();
                for j in 0..3 {
                    let (wt, _) = create(
                        &cfg(&r, "printf %s \"$TMPDIR\" > t && mkdir -p node_modules/x"),
                        &r.root,
                        &opts(&format!("s{i}-{j}"), default_sandbox()),
                    )
                    .unwrap_or_else(|e| panic!("{e:#}"));
                    assert!(wt.join("node_modules/x").is_dir());
                    tmps.push(std::fs::read_to_string(wt.join("t")).unwrap());
                }
                tmps
            })
        })
        .collect();
    let mut seen: Vec<String> = handles
        .into_iter()
        .flat_map(|h| h.join().unwrap())
        .collect();
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), 12, "each had its own temp folder");
}

/// A start command that fails because GPG couldn't reach its agent says
/// so with the GPG note (start the agent outside Telchar, never sign
/// another way), not as a folder to add.
#[test]
fn a_gpg_failure_gets_the_gpg_note() {
    let home = PathBuf::from("/x/gnupg");
    let policy = crate::sandbox::Policy {
        gpg_homes: vec![home.clone()],
        ..Default::default()
    };
    let err = "gpg: signing failed: No agent running\nerror: gpg failed to sign the data\n";
    let msg = start_refusal(err, Path::new("/w"), &policy);
    assert_eq!(
        msg,
        format!(
            ": {} It wasn't run again outside the sandbox.",
            crate::sandbox::gpg_note(&home)
        )
    );
    assert!(!msg.contains("\"sandbox\": {\"write\""), "{msg}");
}
