//! Split installs (D85): `telchar --version` with a PATH of its own,
//! holding a fake `telchar`.

use crate::harness::Env;

/// D85: `telchar --version` names another `telchar` on PATH that's a
/// different version, on stderr, and says which one PATH runs; with only
/// itself on PATH, or the check off, stderr stays empty.
#[tokio::test]
async fn telchar_version_names_another_copy_on_path() {
    let e = Env::new();
    let other = e.root.join("otherbin");
    std::fs::create_dir_all(&other).unwrap();
    let fake = other.join("telchar");
    telchar_test_support::write_executable(&fake, "#!/bin/sh\necho 'telchar 0.0.1'\n");
    let mine = std::path::Path::new(crate::harness::BIN).parent().unwrap();
    let run = |path: String, check: bool| {
        let mut c = e.command(&["--version"]);
        c.env("PATH", path);
        if check {
            c.env_remove("TELCHAR_NO_SPLIT_CHECK");
        }
        c
    };
    let path = format!("{}:{}:/usr/bin:/bin", other.display(), mine.display());
    let out = crate::harness::finish(run(path.clone(), true).spawn().unwrap()).await;
    out.ok();
    assert!(out.stdout.starts_with("telchar "), "{}", out.both());
    assert!(out.stderr.contains("installed twice"), "{}", out.both());
    let fake = fake.canonicalize().unwrap();
    // The other copy, who installed it, and how to upgrade or remove it.
    assert!(
        out.stderr.contains(&format!(
            "{0} (0.0.1; install.sh or by hand: `{0} upgrade`, or `rm {0}`)",
            fake.display()
        )),
        "{}",
        out.both()
    );
    assert!(
        out.stderr.contains(&format!("runs {}", fake.display())),
        "{}",
        out.both()
    );
    // Off: nothing on stderr.
    let out = crate::harness::finish(run(path, false).spawn().unwrap()).await;
    assert!(out.stderr.is_empty(), "{}", out.both());
    // Only this copy on PATH: nothing either.
    let only = format!("{}:/usr/bin:/bin", mine.display());
    let out = crate::harness::finish(run(only, true).spawn().unwrap()).await;
    assert!(out.stderr.is_empty(), "{}", out.both());
}
