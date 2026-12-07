//! The upgrade from CodeSmith 0.8 (D76, D104): its `codesmith upgrade`
//! refuses 1.0, and install.sh moves a 0.8 install to Telchar.

use super::*;

/// What CodeSmith 0.8's `codesmith upgrade` accepts, as its `verify_sums`
/// and `install` had it: `SHA256SUMS.minisig` by a pinned key with the
/// trusted comment `codesmith <version> SHA256SUMS`, and a
/// `codesmith-<version>-<target>.tar.gz` listed in `SHA256SUMS`.
fn codesmith_08_accepts(
    keys: &[minisign_verify::PublicKey],
    sums: &[u8],
    signature: &str,
    version: &str,
    target: &str,
) -> std::result::Result<(), String> {
    let signature = minisign_verify::Signature::decode(signature).map_err(|e| e.to_string())?;
    if !keys
        .iter()
        .any(|k| k.verify(sums, &signature, false).is_ok())
    {
        return Err("not signed by a CodeSmith release key".into());
    }
    let comment = signature.trusted_comment();
    let expected = format!("codesmith {version} SHA256SUMS");
    if comment != expected && !comment.starts_with(&format!("{expected} ")) {
        return Err(format!("the signed SHA256SUMS is for {comment:?}"));
    }
    let file = format!("codesmith-{version}-{target}.tar.gz");
    if !String::from_utf8_lossy(sums)
        .lines()
        .any(|l| l.split_whitespace().nth(1) == Some(file.as_str()))
    {
        return Err(format!("{file} is not listed in SHA256SUMS"));
    }
    Ok(())
}

/// A 0.8 `codesmith upgrade` can't take 1.0 (whose release, as release.sh
/// makes it, is Telchar's alone): it refuses before downloading anything,
/// so verification holds and nothing is changed, and the way across is a
/// reinstall (brew, apt or install.sh), as the changelog says. Telchar
/// itself takes the same release.
#[test]
fn a_codesmith_08_upgrade_refuses_the_telchar_release_and_changes_nothing() {
    let server = Server::start();
    server.publish("1.0.0", T, "1.0.0", None);
    let sums = sums_of(&server, "1.0.0");
    let signature = String::from_utf8(
        server.routes.lock().unwrap()["/releases/download/v1.0.0/SHA256SUMS.minisig"]
            .2
            .clone(),
    )
    .unwrap();
    let keys = match parse_keys(&test_key().public_line()).unwrap() {
        Trust::Keys(k) => k,
        Trust::Unsigned => unreachable!(),
    };
    let e = codesmith_08_accepts(&keys, &sums, &signature, "1.0.0", T).unwrap_err();
    assert!(e.contains("telchar 1.0.0 SHA256SUMS"), "{e}");
    verify_sums(&keys, &sums, signature.as_bytes(), "1.0.0").unwrap();
    // Even a release re-signed with the old comment lists no `codesmith`
    // tarball: the old updater never installs Telchar as `codesmith`.
    let resigned = test_key().sign(&sums, "codesmith 1.0.0 SHA256SUMS");
    let e = codesmith_08_accepts(&keys, &sums, &resigned, "1.0.0", T).unwrap_err();
    assert!(e.contains("codesmith-1.0.0-"), "{e}");
}

/// The way across for a 0.8 install from install.sh: running it again
/// installs `telchar` and removes the `codesmith` it put there (once that
/// says it is CodeSmith), so no `codesmith` command is left behind.
#[test]
fn install_sh_replaces_a_codesmith_08_install_and_leaves_no_codesmith_command() {
    if !Path::new("/usr/bin/curl").exists() || !Path::new("/usr/bin/tar").exists() {
        return; // install.sh needs curl and tar from the system.
    }
    #[cfg(unix)]
    let target = TARGET.unwrap_or(T);
    let server = Server::start();
    server.publish("1.0.0", target, "1.0.0", None);
    let key = test_key().public_line();
    let good = "echo 'telchar 1.0.0 SHA256SUMS timestamp:1'";
    let with_old = |text: &str| {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        telchar_test_support::write_executable(
            bin.join("codesmith"),
            format!("#!/bin/sh\necho '{text}'\n"),
        );
        dir
    };

    let (ok, err, dir) = run_install_sh_in(
        with_old("codesmith 0.8.0"),
        &server,
        &key,
        Some(good),
        "1.0.0",
    );
    assert!(ok, "{err}");
    assert!(dir.path().join("bin/telchar").exists(), "{err}");
    assert!(!dir.path().join("bin/codesmith").exists(), "{err}");
    assert!(err.contains("CodeSmith is now Telchar"), "{err}");

    // Something else called codesmith is someone's own: left, with a note.
    let (ok, err, dir) = run_install_sh_in(
        with_old("my own tool 1.0"),
        &server,
        &key,
        Some(good),
        "1.0.0",
    );
    assert!(ok, "{err}");
    assert!(dir.path().join("bin/codesmith").exists(), "{err}");
    assert!(err.contains("is not CodeSmith"), "{err}");

    // A failed install removes nothing.
    let (ok, err, dir) = run_install_sh_in(
        with_old("codesmith 0.8.0"),
        &server,
        &key,
        Some("exit 1"),
        "1.0.0",
    );
    assert!(!ok, "{err}");
    assert!(dir.path().join("bin/codesmith").exists(), "{err}");

    // A link named codesmith is never followed or removed.
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    std::fs::write(
        dir.path().join("target"),
        "#!/bin/sh\necho 'codesmith 0.8.0'\n",
    )
    .unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.path().join("target"), bin.join("codesmith")).unwrap();
    let (ok, err, dir) = run_install_sh_in(dir, &server, &key, Some(good), "1.0.0");
    assert!(ok, "{err}");
    assert!(dir.path().join("target").exists(), "{err}");
    assert!(std::fs::symlink_metadata(dir.path().join("bin/codesmith")).is_ok());
    assert!(err.contains("is a link, so it was left"), "{err}");

    // D104: the install folder's old variable is not read: the install
    // goes to the default folder, with a warning naming the new variable,
    // and the old folder is left as it is.
    let (ok, err, dir) = run_install_sh_with(
        with_old("codesmith 0.8.0"),
        &server,
        &key,
        Some(good),
        "1.0.0",
        "CODESMITH_INSTALL_DIR",
    );
    assert!(ok, "{err}");
    assert!(
        err.contains("CODESMITH_INSTALL_DIR is ignored since Telchar 1.0: use TELCHAR_INSTALL_DIR"),
        "{err}"
    );
    assert!(dir.path().join(".local/bin/telchar").exists(), "{err}");
    assert!(!dir.path().join("bin/telchar").exists(), "{err}");
    assert!(dir.path().join("bin/codesmith").exists(), "{err}");

    // One that never answers is stopped, and left.
    let dir = with_old("unused");
    telchar_test_support::write_executable(
        dir.path().join("bin/codesmith"),
        "#!/bin/sh\nsleep 60\necho 'codesmith 0.8.0'\n",
    );
    let started = std::time::Instant::now();
    let (ok, err, dir) = run_install_sh_in(dir, &server, &key, Some(good), "1.0.0");
    assert!(ok, "{err}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(40),
        "{err}"
    );
    assert!(dir.path().join("bin/codesmith").exists(), "{err}");
    assert!(err.contains("is not CodeSmith"), "{err}");
}
