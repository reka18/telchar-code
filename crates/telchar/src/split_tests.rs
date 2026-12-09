//! Split installs (D85), with temporary `PATH` folders holding fake
//! `telchar`s: shell scripts that print a version line.

use super::*;
use std::ffi::OsString;

/// A fake `telchar` in `dir` that prints `telchar <version>`.
fn fake(dir: &Path, version: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join("telchar");
    telchar_test_support::write_executable(&p, format!("#!/bin/sh\necho 'telchar {version}'\n"));
    p.canonicalize().unwrap()
}

/// Places with no cargo folders and no dpkg lists.
fn none() -> Places {
    Places {
        cargo_bins: vec![],
        dpkg_info: "/nonexistent/dpkg/info".into(),
    }
}

fn path_of<P: AsRef<OsStr>>(dirs: &[P]) -> OsString {
    std::env::join_paths(dirs).unwrap()
}

#[test]
fn the_version_carries_the_build_when_there_is_one() {
    assert_eq!(with_build("0.8.0", ""), "0.8.0");
    assert_eq!(with_build("0.8.0", "1a2b3c4d5e6f"), "0.8.0 (1a2b3c4d5e6f)");
    assert!(version().starts_with(env!("CARGO_PKG_VERSION")));
}

#[test]
fn on_path_lists_executables_in_order_without_repeats() {
    let t = tempfile::tempdir().unwrap();
    let (a, b, c) = (t.path().join("a"), t.path().join("b"), t.path().join("c"));
    let pa = fake(&a, "1.0.0");
    let pb = fake(&b, "0.9.0");
    // Not executable: skipped.
    std::fs::create_dir_all(&c).unwrap();
    std::fs::write(c.join("telchar"), "x").unwrap();
    // A symlink to a: the same file, listed once.
    let d = t.path().join("d");
    std::fs::create_dir_all(&d).unwrap();
    std::os::unix::fs::symlink(&pa, d.join("telchar")).unwrap();
    let path = std::env::join_paths([
        b.as_path(),
        c.as_path(),
        Path::new(""),
        Path::new("relative"),
        d.as_path(),
        a.as_path(),
    ])
    .unwrap();
    assert_eq!(on_path(&path), vec![pb, pa]);
    assert!(on_path(OsStr::new("")).is_empty());
}

#[test]
fn another_copy_is_asked_its_version() {
    let t = tempfile::tempdir().unwrap();
    let p = fake(&t.path().join("a"), "0.7.0 (abc)");
    assert_eq!(version_of(&p).as_deref(), Some("0.7.0 (abc)"));
    // Something else that answers isn't a version.
    let q = t.path().join("q");
    std::fs::create_dir_all(&q).unwrap();
    let other = q.join("telchar");
    telchar_test_support::write_executable(&other, "#!/bin/sh\necho hello\n");
    assert_eq!(version_of(&other), None);
}

#[test]
fn a_copy_that_hangs_is_given_up_on() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path().join("a");
    std::fs::create_dir_all(&d).unwrap();
    let p = d.join("telchar");
    telchar_test_support::write_executable(&p, "#!/bin/sh\nsleep 30\n");
    let t0 = std::time::Instant::now();
    assert_eq!(version_of(&p), None);
    assert!(t0.elapsed() < PROBE_TIMEOUT + Duration::from_secs(2));
}

#[test]
fn the_probe_tells_the_copy_not_to_look_in_turn() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path().join("a");
    std::fs::create_dir_all(&d).unwrap();
    let p = d.join("telchar");
    telchar_test_support::write_executable(
        &p,
        format!("#!/bin/sh\necho \"telchar 1.0.0 (${{{NO_CHECK_VAR}:-unset}})\"\n"),
    );
    assert_eq!(version_of(&p).as_deref(), Some("1.0.0 (1)"));
}

#[test]
fn the_notice_names_both_paths_and_versions_and_what_path_runs() {
    let me = Copy {
        path: "/opt/telchar/bin/telchar".into(),
        version: "0.8.0 (aaa)".into(),
    };
    let other = Copy {
        path: "/home/u/.cargo/bin/telchar".into(),
        version: "0.7.0".into(),
    };
    let n = notice(
        &me,
        std::slice::from_ref(&other),
        Some(&other.path),
        &none(),
    )
    .unwrap();
    assert!(n.contains("/opt/telchar/bin/telchar (0.8.0 (aaa))"), "{n}");
    assert!(n.contains("/home/u/.cargo/bin/telchar (0.7.0; "), "{n}");
    assert!(n.contains("runs /home/u/.cargo/bin/telchar"), "{n}");
    let n = notice(&me, std::slice::from_ref(&other), Some(&me.path), &none()).unwrap();
    assert!(n.contains("runs this one"), "{n}");
    // The same version and build elsewhere: nothing to say.
    let same = Copy {
        version: me.version.clone(),
        ..other.clone()
    };
    assert_eq!(notice(&me, &[same], Some(&me.path), &none()), None);
    // Same version, another build: said.
    let rebuilt = Copy {
        version: "0.8.0 (bbb)".into(),
        ..other
    };
    assert!(notice(&me, &[rebuilt], None, &none()).is_some());
    assert_eq!(notice(&me, &[], None, &none()), None);
}

#[test]
fn check_runs_nothing_when_path_has_only_this_file() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path().join("a");
    std::fs::create_dir_all(&d).unwrap();
    // A script that would leave a mark if it ran.
    let mark = t.path().join("ran");
    let p = d.join("telchar");
    telchar_test_support::write_executable(
        &p,
        format!(
            "#!/bin/sh\ntouch '{}'\necho 'telchar 0.1.0'\n",
            mark.display()
        ),
    );
    assert_eq!(check(&p, &path_of(&[&d])), None);
    assert!(!mark.exists(), "the only copy was run");
    // Seen as another copy from elsewhere, it's run and differs.
    let n = check(Path::new("/nonexistent/telchar"), &path_of(&[&d])).unwrap();
    assert!(mark.exists());
    assert!(n.contains("0.1.0"), "{n}");
}

#[test]
fn check_finds_a_different_copy_on_path() {
    let t = tempfile::tempdir().unwrap();
    let mine = fake(&t.path().join("mine"), version());
    let old = fake(&t.path().join("old"), "0.1.0");
    // PATH runs the old one first.
    let n = check(
        &mine,
        &path_of(&[&t.path().join("old"), &t.path().join("mine")]),
    )
    .unwrap();
    assert!(n.contains(&old.display().to_string()), "{n}");
    assert!(n.contains(&format!("runs {}", old.display())), "{n}");
    // The same version and build twice: quiet.
    let twin = fake(&t.path().join("twin"), version());
    assert_eq!(
        check(
            &mine,
            &path_of(&[&t.path().join("twin"), &t.path().join("mine")])
        ),
        None,
        "{}",
        twin.display()
    );
}

#[test]
fn an_upgrade_says_when_path_runs_another_file() {
    let t = tempfile::tempdir().unwrap();
    let a = fake(&t.path().join("a"), "1.0.0");
    let b = fake(&t.path().join("b"), "0.9.0");
    let path = path_of(&[&t.path().join("b"), &t.path().join("a")]);
    let n = path_runs_other(&a, &path).unwrap();
    assert!(n.contains(&a.display().to_string()), "{n}");
    assert!(n.contains(&format!("runs {}", b.display())), "{n}");
    assert_eq!(path_runs_other(&b, &path), None);
    assert_eq!(path_runs_other(&a, OsStr::new("")), None);
}

/// Bounded property, exhaustive: for every version of this copy and every
/// list of up to three others, the notice comes exactly when one differs
/// from this one, and names every one that does.
#[test]
fn the_notice_comes_exactly_when_a_copy_differs() {
    let versions = ["0.8.0", "0.8.0 (aaa)", "0.8.0 (bbb)", "0.7.0", "1.0.0"];
    let k = versions.len();
    for mine in versions {
        let me = Copy {
            path: "/me/telchar".into(),
            version: mine.into(),
        };
        for len in 0..=3u32 {
            for code in 0..k.pow(len) {
                let others: Vec<Copy> = (0..len as usize)
                    .map(|i| Copy {
                        path: format!("/o{i}/telchar").into(),
                        version: versions[code / k.pow(i as u32) % k].into(),
                    })
                    .collect();
                let n = notice(
                    &me,
                    &others,
                    others.first().map(|c| c.path.as_path()),
                    &none(),
                );
                let differ: Vec<&Copy> =
                    others.iter().filter(|o| o.version != me.version).collect();
                assert_eq!(n.is_some(), !differ.is_empty(), "{me:?} {others:?}");
                if let Some(n) = n {
                    for o in differ {
                        assert!(n.contains(&o.path.display().to_string()), "{n}");
                    }
                }
            }
        }
    }
}

#[test]
fn each_installer_is_told_by_where_the_copy_is() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().canonicalize().unwrap();
    // Homebrew: in a Cellar, and through the prefix's link into it.
    let cellar = fake(&root.join("opt/homebrew/Cellar/telchar/1.0.0/bin"), "1.0.0");
    let linked = root.join("opt/homebrew/bin");
    std::fs::create_dir_all(&linked).unwrap();
    std::os::unix::fs::symlink(&cellar, linked.join("telchar")).unwrap();
    assert_eq!(installer_of(&cellar, &none()), Installer::Homebrew);
    assert_eq!(
        installer_of(&linked.join("telchar"), &none()),
        Installer::Homebrew
    );
    assert_eq!(
        installer_of(Path::new("/home/linuxbrew/.linuxbrew/bin/telchar"), &none()),
        Installer::Homebrew
    );
    // apt: a file dpkg lists for the telchar package, plain or per arch.
    let usr = fake(&root.join("usr/bin"), "0.9.0");
    let info = root.join("dpkg/info");
    std::fs::create_dir_all(&info).unwrap();
    let places = Places {
        cargo_bins: vec![root.join("home/.cargo/bin")],
        dpkg_info: info.clone(),
    };
    assert_eq!(
        installer_of(&usr, &places),
        Installer::Other,
        "not listed yet"
    );
    std::fs::write(info.join("other.list"), format!("{}\n", usr.display())).unwrap();
    assert_eq!(
        installer_of(&usr, &places),
        Installer::Other,
        "another package's"
    );
    std::fs::write(
        info.join("telchar:amd64.list"),
        format!("/.\n/usr\n{}\n", usr.display()),
    )
    .unwrap();
    assert_eq!(installer_of(&usr, &places), Installer::Apt);
    assert!(dpkg_owns(&usr, &info));
    assert!(!dpkg_owns(&usr, Path::new("/nonexistent")));
    // cargo: in a cargo folder.
    let cargo = fake(&root.join("home/.cargo/bin"), "0.8.0");
    assert_eq!(installer_of(&cargo, &places), Installer::Cargo);
    // Another system package manager's folder, not dpkg's: that package
    // manager, never rm.
    for p in [
        "/usr/bin/telchar",
        "/nix/store/abc-telchar/bin/telchar",
        "/opt/local/bin/telchar",
    ] {
        let p = Path::new(p);
        assert_eq!(
            installer_of(p, &places),
            Installer::System,
            "{}",
            p.display()
        );
        let how = Installer::System.how(p);
        assert_eq!(how, "upgrade or remove it with that package manager");
        assert!(!how.contains("rm "));
    }
    // Anything else: install.sh or by hand.
    let local = fake(&root.join("home/.local/bin"), "1.0.0");
    assert_eq!(installer_of(&local, &places), Installer::Other);
    assert_eq!(
        installer_of(Path::new("/nowhere/telchar"), &places),
        Installer::Other
    );
}

#[test]
fn each_installer_names_its_upgrade_and_remove_commands() {
    let p = Path::new("/home/u/.local/bin/telchar");
    let cases = [
        (
            Installer::Homebrew,
            "brew upgrade reka18/tap/telchar",
            "brew uninstall reka18/tap/telchar",
        ),
        (
            Installer::Apt,
            "sudo apt update && sudo apt install --only-upgrade telchar",
            "sudo apt remove telchar",
        ),
        (
            Installer::Cargo,
            "cargo install --locked --git https://github.com/reka18/telchar-code telchar",
            "cargo uninstall telchar",
        ),
        (
            Installer::Other,
            "/home/u/.local/bin/telchar upgrade",
            "rm /home/u/.local/bin/telchar",
        ),
    ];
    for (i, up, rm) in cases {
        assert_eq!(i.upgrade(p), up);
        assert_eq!(i.remove(p), rm);
    }
    // A path with spaces or quotes is one quoted shell word.
    let odd = Path::new("/Users/a b/it's/telchar");
    assert_eq!(
        Installer::Other.remove(odd),
        "rm '/Users/a b/it'\\''s/telchar'"
    );
    assert_eq!(
        Installer::Other.upgrade(Path::new("/x/$(boom)/telchar")),
        "'/x/$(boom)/telchar' upgrade"
    );
}

/// The maintainer's machine (2026-12-09): a copy in ~/.local/bin and a
/// Homebrew one. The notice says, in one line, how to upgrade or remove
/// the other.
#[test]
fn the_notice_says_how_to_upgrade_or_remove_each_other_copy() {
    let me = Copy {
        path: "/Users/u/.local/bin/telchar".into(),
        version: "1.0.0 (aaa)".into(),
    };
    let brew = Copy {
        path: "/opt/homebrew/Cellar/telchar/1.0.0/bin/telchar".into(),
        version: "1.0.0 (bbb)".into(),
    };
    let n = notice(&me, std::slice::from_ref(&brew), Some(&brew.path), &none()).unwrap();
    assert_eq!(
        n,
        "Telchar is installed twice: this is /Users/u/.local/bin/telchar (1.0.0 (aaa)), and PATH also has /opt/homebrew/Cellar/telchar/1.0.0/bin/telchar (1.0.0 (bbb); Homebrew: `brew upgrade reka18/tap/telchar`, or `brew uninstall reka18/tap/telchar`). `telchar` runs /opt/homebrew/Cellar/telchar/1.0.0/bin/telchar; remove the one you don't use."
    );
    assert_eq!(n.lines().count(), 1);
    // Seen from the Homebrew copy, the other is install.sh's or by hand.
    let n = notice(&brew, std::slice::from_ref(&me), Some(&brew.path), &none()).unwrap();
    assert!(
        n.contains("(1.0.0 (aaa); install.sh or by hand: `/Users/u/.local/bin/telchar upgrade`, or `rm /Users/u/.local/bin/telchar`)"),
        "{n}"
    );
}
