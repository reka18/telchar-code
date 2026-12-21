//! The install's checks against a fake release server (a test key, a fake
//! installer that writes a fake `claude` into a temp home), the pinned
//! key against a real release's manifest, and the questions' answers.
//! Nothing reaches the network or the real home, PATH or Claude Code.

use super::*;
use std::collections::BTreeMap;
use telchar_test_support::claude_release::{self as fake, Route, Server, TestKey};

const REAL_MANIFEST: &[u8] =
    include_bytes!("../../tests/fixtures/claude-code-release/manifest.json");
const REAL_SIGNATURE: &str =
    include_str!("../../tests/fixtures/claude-code-release/manifest.json.sig");

/// Answers typed in turn (`None`: Ctrl-C or end of input), and what was
/// said.
struct FakeTerm {
    answers: Vec<Option<String>>,
    said: String,
    asked: Vec<String>,
}

impl FakeTerm {
    fn new(answers: &[Option<&str>]) -> FakeTerm {
        FakeTerm {
            answers: answers
                .iter()
                .rev()
                .map(|a| a.map(str::to_string))
                .collect(),
            said: String::new(),
            asked: Vec::new(),
        }
    }
}

impl Term for FakeTerm {
    fn say(&mut self, text: &str) {
        self.said.push_str(text);
        self.said.push('\n');
    }

    fn ask(&mut self, prompt: &str) -> Option<String> {
        self.asked.push(prompt.to_string());
        self.answers.pop().flatten()
    }
}

/// A world: a temp home and a PATH of its own (with no `claude` or
/// `brew`, only links to the few system tools the fakes run), the fake
/// server with one release signed by the test key, and a setup pointing
/// at them. The setup's children get that home and PATH (#376).
struct World {
    _dir: tempfile::TempDir,
    home: PathBuf,
    server: Server,
    key: TestKey,
    setup: Setup,
    marker: String,
    codesign_log: PathBuf,
}

const VERSION: &str = "2.1.300";

fn linux() -> release::System {
    release::System {
        os: "linux",
        arch: "x86_64",
        rosetta: false,
        musl: false,
    }
}

fn rand_marker() -> String {
    use rand::Rng;
    format!("{:016x}", rand::thread_rng().gen::<u64>())
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let home = root.join("home");
        let bin = root.join("bin");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        #[cfg(unix)]
        for tool in ["cat", "chmod", "cp", "grep", "ln", "mkdir", "rm", "sleep"] {
            let at = ["/bin", "/usr/bin"]
                .iter()
                .map(|d| Path::new(d).join(tool))
                .find(|p| p.exists());
            let Some(at) = at else {
                panic!("{tool} isn't in /bin or /usr/bin: the fakes need it");
            };
            std::os::unix::fs::symlink(at, bin.join(tool)).unwrap();
        }
        let key = TestKey::new("Test Release Signing");
        let key_file = root.join("key.asc");
        std::fs::write(&key_file, key.public_armored()).unwrap();
        let codesign_log = root.join("codesign.log");
        let codesign = fake::fake_codesign(&root, &codesign_log, true);
        let server = Server::start();
        let marker = format!("marker-{}", rand_marker());
        server.release(&key, VERSION, &fake::installer(VERSION, VERSION, &marker));
        let mut env = BTreeMap::new();
        env.insert("HOME".to_string(), home.display().to_string());
        env.insert("PATH".to_string(), bin.display().to_string());
        let setup = Setup {
            base: server.url.clone(),
            home: home.clone(),
            lock: root.join("state/claude-install.lock"),
            system: linux(),
            root: false,
            read_only: false,
            env,
            brew: None,
            hooks: Hooks {
                base: Some(server.url.clone()),
                key: Some(key_file),
                codesign: Some(codesign),
                root: false,
                stop_file: Some(root.join("ctrl-c")),
            },
        };
        World {
            _dir: dir,
            home,
            server,
            key,
            setup,
            marker,
            codesign_log,
        }
    }

    fn installer_ran(&self) -> Option<String> {
        std::fs::read_to_string(self.home.join("installer-ran")).ok()
    }

    /// No download is left behind: the private download folders are gone
    /// (and nothing of this world's is in the temporary folder).
    fn nothing_left(&self) {
        let downloads = self.home.join(".claude/downloads");
        if let Ok(rd) = std::fs::read_dir(&downloads) {
            let left: Vec<_> = rd.flatten().map(|e| e.path()).collect();
            assert!(left.is_empty(), "a download was left behind: {left:?}");
        }
        for e in std::fs::read_dir(std::env::temp_dir()).unwrap().flatten() {
            if let Ok(b) = std::fs::read(e.path().join("claude")) {
                assert!(
                    !String::from_utf8_lossy(&b).contains(&self.marker),
                    "a download was left in {}",
                    e.path().display()
                );
            }
        }
    }

    /// The install was refused before running anything.
    fn refused(&self, r: Result<Found, Failure>, why: &str) {
        let e = match r {
            Err(Failure::Failed(e)) | Err(Failure::Refused(e)) => e,
            other => panic!("expected a failure ({why}), got {other:?}"),
        };
        assert!(e.contains(why), "{e}");
        assert_eq!(self.installer_ran(), None, "the installer ran");
        assert!(!self.home.join(".local/bin/claude").exists());
        self.nothing_left();
    }

    fn bin_path(&self) -> String {
        format!("/{VERSION}/linux-x64/claude")
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn yes_installs_the_verified_release_as_the_installer_does() {
    let w = World::new();
    let mut t = FakeTerm::new(&[Some("y")]);
    let found = install(&mut t, &w.setup, &Picked(())).await.unwrap();
    assert_eq!(found.path, w.home.join(".local/bin/claude"));
    assert!(found.fallback, "~/.local/bin isn't on this PATH");
    let ran = w.installer_ran().unwrap();
    assert!(ran.contains("args=install 2.1.300"), "{ran}");
    // Run from a private folder in ~/.claude/downloads, as install.sh
    // runs it from there (not the temporary folder, maybe noexec).
    let downloads = w.home.join(".claude/downloads");
    assert!(
        ran.contains(&format!("self={}/telchar-", downloads.display())),
        "{ran}"
    );
    assert!(
        ran.contains(&format!("cwd={}/telchar-", downloads.display())),
        "{ran}"
    );
    // The confirmation showed everything, and its default is no.
    for want in [
        "Install Claude Code",
        &format!("Claude Code {VERSION} for linux-x64"),
        &format!("{}/{VERSION}/linux-x64/claude", w.server.url),
        "31DD DE24 DDFA B679 F42D  7BD2 BAA9 29FF 1A7E CACE",
        "claude install 2.1.300",
        "as you, not as root",
        "~/.local/bin/claude -> ~/.local/share/claude/versions/2.1.300",
        "Claude Code updates itself (claude update)",
        "rm -f ~/.local/bin/claude && rm -rf ~/.local/share/claude",
        "512 MB of free memory",
    ] {
        assert!(t.said.contains(want), "{want:?} not in:\n{}", t.said);
    }
    assert_eq!(t.asked, ["Install it? [y/N] "]);
    // The last lines name the copy and the PATH note.
    assert!(
        t.said.contains(&format!(
            "Claude Code {VERSION} at {}",
            found.path.display()
        )),
        "{}",
        t.said
    );
    assert!(t.said.contains("isn't on your PATH"), "{}", t.said);
    // Every request stayed on the release server's paths.
    assert_eq!(
        w.server.hits(),
        [
            "/claude-code-releases/latest".to_string(),
            format!("/claude-code-releases/{VERSION}/manifest.json"),
            format!("/claude-code-releases/{VERSION}/manifest.json.sig"),
            format!("/claude-code-releases/{VERSION}/linux-x64/claude"),
        ]
    );
    // The macOS check runs only on macOS, requiring Anthropic's team.
    assert_eq!(w.codesign_log.exists(), cfg!(target_os = "macos"));
    if cfg!(target_os = "macos") {
        let log = std::fs::read_to_string(&w.codesign_log).unwrap();
        assert!(log.contains("--verify --strict"), "{log}");
        assert!(log.contains("Q6L2SF6YDW"), "{log}");
    }
    w.nothing_left();
}

#[tokio::test(flavor = "multi_thread")]
async fn no_enter_and_ctrl_c_at_the_question_install_nothing() {
    for answer in [Some("n"), Some(""), Some("yess"), Some("  no "), None] {
        let w = World::new();
        let mut t = FakeTerm::new(&[answer]);
        let r = install(&mut t, &w.setup, &Picked(())).await;
        assert_eq!(r, Err(Failure::Declined), "{answer:?}");
        assert_eq!(w.installer_ran(), None, "{answer:?}");
        assert!(
            !w.server.binary_fetched(),
            "{answer:?}: downloaded before yes"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_signature_stops_before_any_download() {
    let w = World::new();
    w.server.route(
        &format!("/{VERSION}/manifest.json.sig"),
        Route::Body(w.key.sign(b"another manifest").into_bytes()),
    );
    let mut t = FakeTerm::new(&[Some("y")]);
    let r = install(&mut t, &w.setup, &Picked(())).await;
    w.refused(r, "isn't signed by the key Telchar knows");
    assert!(!w.server.binary_fetched());
    assert!(t.asked.is_empty(), "asked before verifying: {:?}", t.asked);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_signature_by_another_key_is_refused() {
    let w = World::new();
    let other = TestKey::new("Someone Else");
    w.server.release(
        &other,
        VERSION,
        &fake::installer(VERSION, VERSION, &w.marker),
    );
    let r = install(&mut FakeTerm::new(&[Some("y")]), &w.setup, &Picked(())).await;
    w.refused(r, "isn't signed by the key Telchar knows");
    assert!(!w.server.binary_fetched());
}

#[tokio::test(flavor = "multi_thread")]
async fn garbage_for_a_signature_is_refused() {
    let w = World::new();
    w.server.route(
        &format!("/{VERSION}/manifest.json.sig"),
        Route::Body(
            b"-----BEGIN PGP SIGNATURE-----\n\nAAAA\n-----END PGP SIGNATURE-----\n".to_vec(),
        ),
    );
    let r = install(&mut FakeTerm::new(&[Some("y")]), &w.setup, &Picked(())).await;
    w.refused(r, "isn't signed by the key Telchar knows");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_binary_that_doesnt_match_the_manifest_is_refused() {
    let w = World::new();
    w.server.route(
        &w.bin_path(),
        // The same size, one byte different.
        Route::Body(fake::installer(
            VERSION,
            VERSION,
            &w.marker.replace("marker-", "MARKER-"),
        )),
    );
    let r = install(&mut FakeTerm::new(&[Some("y")]), &w.setup, &Picked(())).await;
    w.refused(r, "SHA256 doesn't match");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_binary_reporting_another_version_is_refused() {
    let w = World::new();
    w.server.release(
        &w.key,
        VERSION,
        &fake::installer(VERSION, "2.1.299", &w.marker),
    );
    let r = install(&mut FakeTerm::new(&[Some("y")]), &w.setup, &Picked(())).await;
    w.refused(r, "it reports \"2.1.299\", not 2.1.300");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_manifest_naming_another_version_is_refused() {
    let w = World::new();
    let m = fake::manifest("2.1.299", &fake::installer(VERSION, VERSION, &w.marker));
    w.server.route(
        &format!("/{VERSION}/manifest.json.sig"),
        Route::Body(w.key.sign(&m).into_bytes()),
    );
    w.server
        .route(&format!("/{VERSION}/manifest.json"), Route::Body(m));
    let r = install(&mut FakeTerm::new(&[Some("y")]), &w.setup, &Picked(())).await;
    w.refused(r, "not 2.1.300");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_redirect_to_another_host_is_refused() {
    let w = World::new();
    w.server.route(
        &w.bin_path(),
        Route::Redirect("http://localhost.invalid/claude".into()),
    );
    let r = install(&mut FakeTerm::new(&[Some("y")]), &w.setup, &Picked(())).await;
    w.refused(r, "another host");
    // The version pointer redirected elsewhere too.
    let w = World::new();
    w.server.route(
        "/latest",
        Route::Redirect("https://example.com/latest".into()),
    );
    let r = install(&mut FakeTerm::new(&[Some("y")]), &w.setup, &Picked(())).await;
    w.refused(r, "another host");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_same_host_redirect_is_followed() {
    let w = World::new();
    let body = fake::installer(VERSION, VERSION, &w.marker);
    w.server.route("/moved/claude", Route::Body(body));
    w.server.route(
        &w.bin_path(),
        Route::Redirect(format!("{}/moved/claude", w.server.url)),
    );
    install(&mut FakeTerm::new(&[Some("y")]), &w.setup, &Picked(()))
        .await
        .unwrap();
    assert!(w.installer_ran().is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_oversized_download_is_refused() {
    let w = World::new();
    let mut big = fake::installer(VERSION, VERSION, &w.marker);
    big.extend_from_slice(&[b'#'; 4096]);
    w.server.route(&w.bin_path(), Route::Body(big));
    let r = install(&mut FakeTerm::new(&[Some("y")]), &w.setup, &Picked(())).await;
    w.refused(r, "larger than the manifest says");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_interrupted_download_is_refused_and_removed() {
    let w = World::new();
    let body = fake::installer(VERSION, VERSION, &w.marker);
    w.server.route(
        &w.bin_path(),
        Route::Truncated {
            declared: body.len(),
            body: body[..body.len() / 2].to_vec(),
        },
    );
    let r = install(&mut FakeTerm::new(&[Some("y")]), &w.setup, &Picked(())).await;
    w.refused(r, "interrupted");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_oversized_or_bogus_manifest_or_version_is_refused() {
    let w = World::new();
    w.server.route("/latest", Route::Body(vec![b'1'; 4096]));
    let r = install(&mut FakeTerm::new(&[Some("y")]), &w.setup, &Picked(())).await;
    w.refused(r, "larger than expected");
    let w = World::new();
    w.server
        .route("/latest", Route::Body(b"<html>blocked</html>".to_vec()));
    let r = install(&mut FakeTerm::new(&[Some("y")]), &w.setup, &Picked(())).await;
    w.refused(r, "didn't name a version");
    let w = World::new();
    w.server.route(
        &format!("/{VERSION}/manifest.json"),
        Route::Body(vec![b' '; 300 * 1024]),
    );
    let r = install(&mut FakeTerm::new(&[Some("y")]), &w.setup, &Picked(())).await;
    w.refused(r, "larger than expected");
    let w = World::new();
    w.server
        .route(&format!("/{VERSION}/manifest.json.sig"), Route::Status(404));
    let r = install(&mut FakeTerm::new(&[Some("y")]), &w.setup, &Picked(())).await;
    w.refused(r, "HTTP 404");
}

#[tokio::test(flavor = "multi_thread")]
async fn no_server_says_so_and_offers_retry_the_api_and_the_manual_steps() {
    let mut w = World::new();
    w.setup.base = "http://127.0.0.1:9/claude-code-releases".into();
    let r = install(&mut FakeTerm::new(&[Some("y")]), &w.setup, &Picked(())).await;
    w.refused(r, "finding the newest release");
    let mut t = FakeTerm::new(&[Some("2")]);
    let o = install_with_retry(&mut t, &w.setup, &Picked(())).await;
    assert_eq!(o, Some(Err(Outcome::UseApi)));
    for want in ["Try again", "Use the API instead", "Show the manual steps"] {
        assert!(t.said.contains(want), "{}", t.said);
    }
    let mut t = FakeTerm::new(&[Some("1"), Some("3")]);
    assert_eq!(
        install_with_retry(&mut t, &w.setup, &Picked(())).await,
        None
    );
    assert_eq!(t.said.matches("wasn't installed").count(), 2, "{}", t.said);
    assert!(
        t.said
            .contains("curl -fsSL https://claude.ai/install.sh | bash"),
        "{}",
        t.said
    );
    // Enter (or Ctrl-C) at the menu stops.
    let mut t = FakeTerm::new(&[Some("")]);
    assert_eq!(
        install_with_retry(&mut t, &w.setup, &Picked(())).await,
        None
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_claude_install_says_so_and_leaves_nothing() {
    let w = World::new();
    std::fs::write(w.home.join("fail-install"), "").unwrap();
    let r = install(&mut FakeTerm::new(&[Some("y")]), &w.setup, &Picked(())).await;
    match r {
        Err(Failure::Failed(e)) => assert!(e.contains("claude install exited"), "{e}"),
        other => panic!("{other:?}"),
    }
    assert!(w.installer_ran().is_some());
    assert!(!w.home.join(".local/bin/claude").exists());
    w.nothing_left();
}

#[tokio::test(flavor = "multi_thread")]
async fn root_read_only_and_unsupported_systems_are_refused_first() {
    let mut w = World::new();
    w.setup.root = true;
    let r = install(&mut FakeTerm::new(&[Some("y")]), &w.setup, &Picked(())).await;
    w.refused(r, "Run Telchar as yourself");
    assert!(w.server.hits().is_empty(), "nothing is fetched as root");

    let mut w = World::new();
    w.setup.read_only = true;
    let r = install(&mut FakeTerm::new(&[Some("y")]), &w.setup, &Picked(())).await;
    w.refused(r, "--read-only");
    assert!(w.server.hits().is_empty());
    // The retry wrapper shows the manual steps, and asks nothing.
    let mut t = FakeTerm::new(&[Some("y")]);
    assert_eq!(
        install_with_retry(&mut t, &w.setup, &Picked(())).await,
        None
    );
    assert!(
        t.said
            .contains("curl -fsSL https://claude.ai/install.sh | bash"),
        "{}",
        t.said
    );
    assert!(t.asked.is_empty());

    let mut w = World::new();
    w.setup.system = release::System {
        os: "freebsd",
        arch: "x86_64",
        rosetta: false,
        musl: false,
    };
    let mut t = FakeTerm::new(&[Some("y")]);
    let o = install_with_retry(&mut t, &w.setup, &Picked(())).await;
    assert_eq!(o, Some(Err(Outcome::UseApi)), "the API is offered");
    assert!(t.said.contains("doesn't support this system"), "{}", t.said);
    assert!(w.server.hits().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_musl_system_gets_the_musl_build() {
    let mut w = World::new();
    w.setup.system.musl = true;
    if !has_shell() {
        let r = install(&mut FakeTerm::new(&[Some("y")]), &w.setup, &Picked(())).await;
        w.refused(r, "apk add bash");
        return;
    }
    install(&mut FakeTerm::new(&[Some("y")]), &w.setup, &Picked(()))
        .await
        .unwrap();
    assert!(
        w.server
            .hits()
            .iter()
            .any(|h| h.ends_with("/linux-x64-musl/claude")),
        "{:?}",
        w.server.hits()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_claude_already_found_is_used_without_installing() {
    let w = World::new();
    let p = w.home.join(".local/bin/claude");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    telchar_test_support::write_executable(&p, fake::fake_claude(VERSION));
    let f = install(&mut FakeTerm::new(&[]), &w.setup, &Picked(()))
        .await
        .unwrap();
    assert_eq!(f.path, p);
    assert!(w.server.hits().is_empty());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_second_install_waits_for_the_first_then_finds_claude() {
    use std::os::unix::io::AsRawFd;
    let w = World::new();
    std::fs::create_dir_all(w.setup.lock.parent().unwrap()).unwrap();
    let held = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&w.setup.lock)
        .unwrap();
    // SAFETY: flock on a descriptor this test owns.
    assert_eq!(unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_EX) }, 0);
    let setup = w.setup.clone();
    let second = tokio::spawn(async move {
        let mut t = FakeTerm::new(&[]);
        let r = install(&mut t, &setup, &Picked(())).await;
        (r, t.said)
    });
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    assert!(!second.is_finished(), "the second didn't wait");
    // The first finishes: claude is in place, and the lock is let go.
    let p = w.home.join(".local/bin/claude");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    telchar_test_support::write_executable(&p, fake::fake_claude(VERSION));
    drop(held);
    let (r, said) = tokio::time::timeout(std::time::Duration::from_secs(10), second)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(r.unwrap().path, p);
    assert!(
        said.contains("Another Telchar is installing Claude Code"),
        "{said}"
    );
    assert!(w.server.hits().is_empty(), "the second downloaded nothing");
}

#[test]
fn the_pinned_key_is_anthropics_and_verifies_a_real_release() {
    let key = pinned_key().unwrap();
    assert_eq!(
        key.fingerprint(),
        "31DDDE24DDFAB679F42D7BD2BAA929FF1A7ECACE"
    );
    assert_eq!(
        fingerprint_shown(),
        "31DD DE24 DDFA B679 F42D  7BD2 BAA9 29FF 1A7E CACE"
    );
    key.verify(REAL_MANIFEST, REAL_SIGNATURE).unwrap();
    // Without a test key swapped in, the pinned one is used.
    assert_eq!(
        trusted_key(&Hooks::default()).unwrap().fingerprint(),
        FINGERPRINT
    );
}

#[test]
fn a_changed_manifest_or_signature_fails_against_the_pinned_key() {
    let key = pinned_key().unwrap();
    let mut changed = REAL_MANIFEST.to_vec();
    let at = changed.windows(5).position(|w| w == b"d8764").unwrap();
    changed[at] = b'e';
    assert!(key.verify(&changed, REAL_SIGNATURE).is_err());
    let mut longer = REAL_MANIFEST.to_vec();
    longer.push(b'\n');
    assert!(key.verify(&longer, REAL_SIGNATURE).is_err());
    // The signature's body with one character changed.
    let mut sig: Vec<String> = REAL_SIGNATURE.lines().map(str::to_string).collect();
    let i = sig.iter().position(|l| l.len() > 40).unwrap();
    let flipped = if sig[i].starts_with('A') { "B" } else { "A" };
    sig[i].replace_range(0..1, flipped);
    assert!(key.verify(REAL_MANIFEST, &sig.join("\n")).is_err());
    // A test key's signature over the real manifest isn't Anthropic's.
    let other = TestKey::new("Not Anthropic");
    assert!(key
        .verify(REAL_MANIFEST, &other.sign(REAL_MANIFEST))
        .is_err());
    assert!(key.verify(REAL_MANIFEST, "").is_err());
    assert!(key.verify(REAL_MANIFEST, &"x".repeat(70_000)).is_err());
}

/// Bounded property: a one-byte change anywhere in the real manifest
/// fails verification (64 positions spread over it).
#[test]
fn any_one_byte_change_to_the_manifest_fails() {
    let key = pinned_key().unwrap();
    let n = REAL_MANIFEST.len();
    for k in 0..64usize {
        let at = (k * 7919 + 13) % n;
        let mut m = REAL_MANIFEST.to_vec();
        m[at] ^= 1 + (k as u8 % 127);
        assert!(key.verify(&m, REAL_SIGNATURE).is_err(), "byte {at} changed");
    }
}

/// Bounded property: whatever text `latest` returns, an accepted version
/// makes URLs that stay in the release folder. Half the inputs are
/// version-shaped (`N.N.N`, maybe a suffix), half hostile; both kinds must
/// occur, and some must be accepted.
#[test]
fn accepted_versions_never_leave_the_release_folder() {
    let hostile: Vec<char> = "0123456789.-/a%?#\\ \n~bZ".chars().collect();
    let suffix: Vec<char> = "0123456789.-abcrZ/%?#\\ ~".chars().collect();
    let mut seed: u64 = 0x5eed;
    let mut next = |m: usize| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) as usize % m
    };
    let (mut accepted, mut refused) = (0, 0);
    for i in 0..5000 {
        let v = if i % 2 == 0 {
            let mut v = format!("{}.{}.{}", next(20), next(300), next(1000));
            if next(2) == 0 {
                v.push(if next(2) == 0 { '-' } else { '.' });
                for _ in 0..next(6) + 1 {
                    v.push(suffix[next(suffix.len())]);
                }
            }
            v
        } else {
            (0..next(16) + 1)
                .map(|_| hostile[next(hostile.len())])
                .collect()
        };
        if release::valid_version(&v) {
            accepted += 1;
            let u = release::manifest_url(release::DOWNLOADS, &v);
            let rest = u.strip_prefix(release::DOWNLOADS).unwrap();
            assert_eq!(rest.matches('/').count(), 2, "{u}");
            assert!(
                !v.contains(['/', '\\', '?', '#', '%', ' ', '\n', '~']),
                "{v:?}"
            );
            assert!(!v.starts_with('.') && !v.contains(".."), "{v:?}");
        } else {
            refused += 1;
        }
    }
    assert!(accepted > 1000, "only {accepted} accepted");
    assert!(refused > 1000, "only {refused} refused");
}

fn picked(c: Option<Choice>) -> Option<&'static str> {
    c.map(|c| match c {
        Choice::Subscription(_) => "subscription",
        Choice::Api => "api",
        Choice::SignOut => "sign out",
    })
}

#[test]
fn the_choice_defaults_to_the_subscription_and_can_be_left() {
    let mut t = FakeTerm::new(&[Some("")]);
    assert_eq!(picked(choose_on(&mut t, false)), Some("subscription"));
    assert!(t.said.contains(CHOICE_TITLE));
    assert!(
        t.said.contains("1. Use your Claude subscription"),
        "{}",
        t.said
    );
    assert!(t.said.contains("2. Use the API"), "{}", t.said);
    assert!(!t.said.contains("Sign out"), "{}", t.said);
    assert!(t.said.contains("(installs it)"));
    assert!(t.said.contains("billed per token"));
    let ask = |a: &str, sign_out| picked(choose_on(&mut FakeTerm::new(&[Some(a)]), sign_out));
    assert_eq!(ask("2", false), Some("api"));
    assert_eq!(ask(" 1 ", false), Some("subscription"));
    // A saved login adds "Sign out" as a third row.
    assert_eq!(ask("3", true), Some("sign out"));
    let mut t = FakeTerm::new(&[Some("3"), Some("2")]);
    assert_eq!(picked(choose_on(&mut t, false)), Some("api"));
    let mut t = FakeTerm::new(&[Some("")]);
    choose_on(&mut t, true);
    assert!(t.said.contains("3. Sign out"), "{}", t.said);
    // A wrong answer asks again; Ctrl-C leaves.
    let mut t = FakeTerm::new(&[Some("7"), Some("x"), Some("2")]);
    assert_eq!(picked(choose_on(&mut t, false)), Some("api"));
    assert_eq!(t.said.matches("Type a number from 1 to 2").count(), 2);
    assert_eq!(picked(choose_on(&mut FakeTerm::new(&[None]), false)), None);
}

#[test]
fn the_login_after_the_install_puts_claude_codes_own_first() {
    assert!(LOGIN_ROWS[0].0.contains("Claude Code's own login"));
    assert!(LOGIN_ROWS[0].1.contains("claude auth login"));
    assert!(LOGIN_ROWS[1].0.contains("token"));
}

#[test]
fn a_logged_in_claude_goes_straight_through_and_an_old_one_is_told_to_update() {
    let w = World::new();
    let p = w.home.join("claude");
    telchar_test_support::write_executable(
        &p,
        format!(
            "#!/bin/sh\ncase \"$1 $2\" in\n'--version ') echo '{VERSION} (Claude Code)';;\n'auth status') exit 0;;\nesac\n"
        ),
    );
    let f = Found {
        path: p.clone(),
        fallback: false,
    };
    let mut t = FakeTerm::new(&[]);
    assert_eq!(
        login(&mut t, &f, &|| false, w.setup.vars()),
        Outcome::SignedIn(f.clone())
    );
    assert!(t.asked.is_empty());
    telchar_test_support::write_executable(&p, "#!/bin/sh\necho '2.0.1 (Claude Code)'\n");
    let mut t = FakeTerm::new(&[]);
    assert_eq!(
        login(&mut t, &f, &|| false, w.setup.vars()),
        Outcome::Stopped
    );
    assert!(t.said.contains("Run `claude update`"), "{}", t.said);
}

#[test]
fn the_manual_steps_name_anthropics_line_and_homebrew_only_with_brew() {
    let s = manual_steps(false);
    assert!(s.contains("curl -fsSL https://claude.ai/install.sh | bash"));
    assert!(s.contains(SETUP_URL));
    assert!(!s.contains("brew"));
    assert!(manual_steps(true).contains("brew install --cask claude-code"));
    assert!(read_only_steps().contains("--read-only"));
}

#[test]
fn with_no_hooks_set_the_real_server_and_key_are_used() {
    let h = Hooks::default();
    assert!(h.base.is_none() && h.key.is_none() && h.codesign.is_none() && !h.root);
    assert!(h.stop_file.is_none());
    assert_eq!(trusted_key(&h).unwrap().fingerprint(), FINGERPRINT);
}

/// [`install`] needs a [`Picked`], and only the pick makes one: in this
/// module, only `choose_on` (behind [`choose`], which needs the real
/// terminal), [`picked_in_wizard`] and [`picked_in_dialog`] construct it;
/// outside it, only `telchar auth login`'s code (cli.rs) calls `choose`,
/// only the headless wizard's terminal loop calls `picked_in_wizard`, and
/// only the TUI's host calls `picked_in_dialog`.
#[test]
fn only_the_sign_in_picks_make_the_install_token() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let module = std::fs::read_to_string(here.join("claude_setup/mod.rs")).unwrap();
    // Each construction, by the function it's in.
    let mut makers = Vec::new();
    let mut current = String::new();
    for line in module.lines() {
        let t = line.trim_start();
        for kw in ["pub fn ", "fn ", "pub async fn ", "async fn "] {
            if let Some(rest) = t.strip_prefix(kw) {
                current = rest.split(['(', '<']).next().unwrap_or("").to_string();
            }
        }
        if t.contains("Picked(())") && !t.starts_with("//") && !t.contains("struct Picked") {
            makers.push(current.clone());
        }
    }
    assert_eq!(
        makers,
        ["choose_on", "picked_in_wizard", "picked_in_dialog"]
    );
    assert!(
        module.contains("pub struct Picked(());"),
        "its field is private"
    );
    // Who calls the two outside this module.
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }
    let mut files = Vec::new();
    walk(&here, &mut files);
    let mut callers = Vec::new();
    for f in &files {
        let rel = f.strip_prefix(&here).unwrap().display().to_string();
        // This module, and tests (which only check what the functions
        // return).
        if rel.starts_with("claude_setup/") || rel.ends_with("_tests.rs") {
            continue;
        }
        let text = std::fs::read_to_string(f).unwrap();
        for call in [
            "claude_setup::choose(",
            "claude_setup::picked_in_dialog(",
            "claude_setup::picked_in_wizard(",
        ] {
            if text.contains(call) {
                callers.push(format!("{rel}: {call}"));
            }
        }
        assert!(
            !text.contains("Picked(())"),
            "{rel} names the token's constructor"
        );
    }
    callers.sort();
    assert_eq!(
        callers,
        [
            "cli.rs: claude_setup::choose(",
            "headless_wizard/mod.rs: claude_setup::picked_in_wizard(",
            "tui/mod.rs: claude_setup::picked_in_dialog(",
        ]
    );
}

/// The signatures Telchar takes are Anthropic's kind only: v4, binary,
/// SHA-2. A text signature and a SHA-1 one by the trusted key are refused.
#[test]
fn only_binary_sha2_signatures_are_accepted() {
    use fake::HashAlgorithm;
    let key = TestKey::new("Kinds");
    let trusted = pgp::Key::from_armored(&key.public_armored()).unwrap();
    let data = b"{\"version\":\"2.1.300\"}";
    for h in [
        HashAlgorithm::Sha256,
        HashAlgorithm::Sha384,
        HashAlgorithm::Sha512,
    ] {
        trusted.verify(data, &key.sign_as(data, false, h)).unwrap();
    }
    let text = trusted
        .verify(data, &key.sign_as(data, true, HashAlgorithm::Sha256))
        .unwrap_err();
    assert!(text.contains("not a binary document signature"), "{text}");
    // Ed25519 can't sign with SHA-1, so an RSA key does.
    let rsa = TestKey::rsa("Kinds RSA", 2048);
    let trusted = pgp::Key::from_armored(&rsa.public_armored()).unwrap();
    trusted
        .verify(data, &rsa.sign_as(data, false, HashAlgorithm::Sha256))
        .unwrap();
    let sha1 = trusted
        .verify(data, &rsa.sign_as(data, false, HashAlgorithm::Sha1))
        .unwrap_err();
    assert!(sha1.contains("isn't SHA-256"), "{sha1}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_newest_release_below_the_minimum_is_refused_before_asking() {
    let w = World::new();
    w.server.release(
        &w.key,
        "2.0.1",
        &fake::installer("2.0.1", "2.0.1", &w.marker),
    );
    let mut t = FakeTerm::new(&[Some("y")]);
    let r = install(&mut t, &w.setup, &Picked(())).await;
    w.refused(r, "2.0.1, which Telchar can't use");
    assert!(t.asked.is_empty(), "{:?}", t.asked);
    assert_eq!(w.server.hits(), ["/claude-code-releases/latest"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_home_is_refused_first() {
    for home in ["", "relative/home"] {
        let mut w = World::new();
        w.setup.home = PathBuf::from(home);
        let r = install(&mut FakeTerm::new(&[Some("y")]), &w.setup, &Picked(())).await;
        w.refused(r, "HOME isn't set");
        assert!(w.server.hits().is_empty());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stalled_fetch_stops_at_ctrl_c() {
    let w = World::new();
    w.server.route("/latest", Route::Stall);
    let client = release::client(&w.setup.base).unwrap();
    let pressed = std::sync::Arc::new(AtomicBool::new(false));
    let p = pressed.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        p.store(true, Ordering::SeqCst);
    });
    let started = std::time::Instant::now();
    let stop = move || pressed.load(Ordering::SeqCst);
    let e = release::latest(&client, &w.setup.base, &stop)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("stopped"), "{e}");
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_download_folder_others_can_write_to_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let w = World::new();
    let downloads = w.home.join(".claude/downloads");
    std::fs::create_dir_all(&downloads).unwrap();
    std::fs::set_permissions(&downloads, std::fs::Permissions::from_mode(0o777)).unwrap();
    let r = install(&mut FakeTerm::new(&[Some("y")]), &w.setup, &Picked(())).await;
    w.refused(r, "only you can write to");
    // A symlink in its place is refused too.
    let w = World::new();
    std::fs::create_dir_all(w.home.join(".claude")).unwrap();
    let elsewhere = w.home.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, w.home.join(".claude/downloads")).unwrap();
    let r = install(&mut FakeTerm::new(&[Some("y")]), &w.setup, &Picked(())).await;
    w.refused(r, "only you can write to");
}

/// A check that hangs (`claude --version`, `auth status`, codesign) is
/// killed at its limit instead of holding the setup up (#363); one that
/// ends gives its output.
#[cfg(unix)]
#[test]
fn a_hung_check_is_killed_at_its_limit() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let script = |name: &str, body: &str| {
        let p = dir.path().join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    };
    let hung = script("hung", "echo started; exec sleep 30");
    let started = std::time::Instant::now();
    let e = output_within(
        &mut std::process::Command::new(&hung),
        std::time::Duration::from_millis(300),
    )
    .unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::TimedOut, "{e}");
    assert!(e.to_string().contains("didn't finish within"), "{e}");
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    // A grandchild left holding the pipes doesn't hold the caller up past
    // the limit (it ends on its own, 3 seconds in).
    let parent = script("parent", "sleep 3 & exec sleep 30");
    let started = std::time::Instant::now();
    let e = output_within(
        &mut std::process::Command::new(&parent),
        std::time::Duration::from_millis(300),
    )
    .unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::TimedOut, "{e}");
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    // Nor once the child itself has exited.
    let leaves = script("leaves", "sleep 3 & exit 0");
    let started = std::time::Instant::now();
    let out = output_within(
        &mut std::process::Command::new(&leaves),
        std::time::Duration::from_secs(20),
    )
    .unwrap();
    assert!(out.status.success());
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    let quick = script(
        "quick",
        "echo \"2.1.300 (Claude Code)\"; echo warn >&2; exit 0",
    );
    let out = output_within(
        std::process::Command::new(&quick).arg("--version"),
        std::time::Duration::from_secs(20),
    )
    .unwrap();
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "2.1.300 (Claude Code)\n"
    );
    assert_eq!(String::from_utf8_lossy(&out.stderr), "warn\n");
    assert_eq!(
        reported_version_within(&quick, CHECK_LIMIT, Vars::Process).unwrap(),
        "2.1.300"
    );
    // Standard input is closed: a check that reads it ends.
    let reads = script("reads", "cat; echo done");
    let out = output_within(
        &mut std::process::Command::new(&reads),
        std::time::Duration::from_secs(20),
    )
    .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "done\n");
}

/// A check a Ctrl-C ended (killed by SIGINT, or exiting 130 as one that
/// caught it does) is handed back only once this process has seen that
/// Ctrl-C, even when its handler runs after the check is gone (#423); one
/// ended by a SIGINT this process never gets waits only up to the limit,
/// and one ended otherwise isn't held up. (The only test touching the real Ctrl-C flag: the rest
/// use the stop file.)
#[cfg(unix)]
#[test]
fn a_check_a_ctrl_c_ended_waits_until_the_ctrl_c_is_seen_here() {
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    let sh = |script: &'static str| {
        let mut c = std::process::Command::new("/bin/sh");
        c.args(["-c", script]);
        // SIGINT's default back, even when this test process was started
        // with it ignored (nohup, `&` in a script), which the child would
        // inherit and `kill -INT $$` then do nothing.
        // SAFETY: only an async-signal-safe call between fork and exec.
        unsafe {
            c.pre_exec(|| {
                libc::signal(libc::SIGINT, libc::SIG_DFL);
                Ok(())
            });
        }
        c
    };
    let interrupted = || sh("kill -INT $$");
    let caught = Interrupts::catch();
    for (check, why) in [(interrupted(), "killed by SIGINT"), (sh("exit 130"), "130")] {
        let mut check = check;
        // The handler running late: 300 ms after the check is gone.
        let late = std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(300));
            on_interrupt(libc::SIGINT);
        });
        let out = output_within(&mut check, CHECK_LIMIT).unwrap();
        assert!(!out.status.success(), "{why}");
        assert!(
            stopped(),
            "{why}: handed back before the Ctrl-C was seen here"
        );
        late.join().unwrap();
        clear_stop();
    }
    // A SIGINT (or 130) the check alone got: handed back after the limit.
    for (check, why) in [(interrupted(), "killed by SIGINT"), (sh("exit 130"), "130")] {
        let mut check = check;
        let started = std::time::Instant::now();
        let out = output_within(&mut check, CHECK_LIMIT).unwrap();
        assert!(!out.status.success(), "{why}");
        assert!(!stopped(), "{why}");
        let waited = started.elapsed();
        assert!(waited >= INTERRUPT_LIMIT, "{why}: {waited:?}");
        assert!(waited < INTERRUPT_LIMIT * 3, "{why}: {waited:?}");
    }
    // Any other end isn't waited on.
    let started = std::time::Instant::now();
    let out = output_within(
        std::process::Command::new("/bin/sh").args(["-c", "exit 1"]),
        CHECK_LIMIT,
    )
    .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(started.elapsed() < INTERRUPT_LIMIT);
    drop(caught);
    // Nor a SIGINT while Ctrl-C isn't caught here.
    let started = std::time::Instant::now();
    let out = output_within(&mut interrupted(), CHECK_LIMIT).unwrap();
    assert_eq!(out.status.signal(), Some(libc::SIGINT));
    assert!(started.elapsed() < INTERRUPT_LIMIT);
}

/// The test's stand-in for a pending Ctrl-C.
fn stop_file(w: &World) -> PathBuf {
    w.setup.hooks.stop_file.clone().unwrap()
}

/// A Ctrl-C while the downloaded binary's `--version` runs (it ends that
/// check too) stops the install: nothing is installed, and it isn't
/// reported as a version failure (#363).
#[tokio::test(flavor = "multi_thread")]
async fn a_ctrl_c_during_the_version_check_stops_without_a_failure() {
    let w = World::new();
    let pressed = stop_file(&w);
    let binary = format!(
        "#!/bin/sh\n# {}\ncase \"$1\" in --version) : > '{}'; exit 130 ;; *) : > \"$HOME/installer-ran\" ;; esac\n",
        w.marker,
        pressed.display()
    );
    w.server.release(&w.key, VERSION, binary.as_bytes());
    let r = install(&mut FakeTerm::new(&[Some("y")]), &w.setup, &Picked(())).await;
    assert_eq!(r, Err(Failure::Declined));
    assert_eq!(w.installer_ran(), None, "the installer ran");
    // With no Ctrl-C, the same failing check is a failure, as before.
    std::fs::remove_file(&pressed).unwrap();
    let binary = format!("#!/bin/sh\n# {}\nexit 1\n", w.marker);
    w.server.release(&w.key, VERSION, binary.as_bytes());
    let r = install(&mut FakeTerm::new(&[Some("y")]), &w.setup, &Picked(())).await;
    w.refused(r, "running it");
}

/// On a Mac, a Ctrl-C while `codesign` checks the download (it ends
/// codesign, which then says nothing) stops: it's never reported as a
/// bad signature. A real bad signature still is.
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread")]
async fn a_ctrl_c_during_codesign_is_no_signature_alarm() {
    let mut w = World::new();
    let pressed = stop_file(&w);
    let interrupted = w.home.join("codesign-interrupted");
    telchar_test_support::write_executable(
        &interrupted,
        format!("#!/bin/sh\n: > '{}'\nexit 1\n", pressed.display()),
    );
    w.setup.hooks.codesign = Some(interrupted);
    let r = install(&mut FakeTerm::new(&[Some("y")]), &w.setup, &Picked(())).await;
    assert_eq!(r, Err(Failure::Declined));
    assert_eq!(w.installer_ran(), None, "the installer ran");
    std::fs::remove_file(&pressed).unwrap();
    let bad = fake::fake_codesign(&w.home, &w.home.join("bad.log"), false);
    w.setup.hooks.codesign = Some(bad);
    let r = install(&mut FakeTerm::new(&[Some("y")]), &w.setup, &Picked(())).await;
    w.refused(r, "isn't signed by Anthropic PBC");
}

/// A `claude` on PATH whose `--version` is ended by a Ctrl-C.
fn claude_stopped_at_version(w: &World) {
    telchar_test_support::write_executable(
        w.setup.env["PATH"].clone() + "/claude",
        format!(
            "#!/bin/sh\ncase \"$1\" in --version) : > '{}'; exit 130 ;; esac\nexit 1\n",
            stop_file(w).display()
        ),
    );
}

/// A Ctrl-C during the final version check stops with what is true (the
/// copy is installed; run the command again) and leaves no Ctrl-C
/// pending, so "Press Enter to go back" afterwards still waits (#363).
#[tokio::test(flavor = "multi_thread")]
async fn the_subscription_and_the_agent_install_leave_no_ctrl_c_pending() {
    let w = World::new();
    claude_stopped_at_version(&w);
    let mut t = FakeTerm::new(&[]);
    assert_eq!(
        subscription(&mut t, &w.setup, Picked(())).await,
        Outcome::Stopped
    );
    assert!(t.said.contains("Claude Code is installed at"), "{}", t.said);
    assert!(t.said.contains("was stopped"), "{}", t.said);
    assert!(!t.said.contains("did not report"), "{}", t.said);
    assert!(!stop_file(&w).exists(), "a Ctrl-C was left pending");
    // For an agent, a Ctrl-C that ended the check stopped before the
    // token: the copy is installed, and no token step runs (#368).
    let mut t = FakeTerm::new(&[]);
    let mut tokens = Tokens::default();
    let r = install_for_agent(&mut t, &w.setup, Picked(()), &mut tokens.run()).await;
    assert!(matches!(&r, ForAgent::TokenStopped(_)), "{r:?}");
    assert_eq!(tokens.runs, 0, "the token step ran");
    assert!(t.said.contains("The token step was stopped"), "{}", t.said);
    assert!(!stop_file(&w).exists(), "a Ctrl-C was left pending");
}

/// An installed copy whose `--version` doesn't finish isn't said to have
/// reported no version: it's installed, and the check is to be run again.
#[cfg(unix)]
#[test]
fn an_unfinished_version_check_says_the_copy_is_installed() {
    let dir = tempfile::tempdir().unwrap();
    let slow = dir.path().join("claude");
    telchar_test_support::write_executable(&slow, "#!/bin/sh\nexec sleep 30\n");
    let found = Found {
        path: slow.clone(),
        fallback: false,
    };
    let why = version_problem_in(
        &found,
        std::time::Duration::from_millis(300),
        &|| false,
        Vars::Process,
    )
    .unwrap();
    assert!(
        why.contains(&format!("installed at {}", slow.display())),
        "{why}"
    );
    assert!(why.contains("didn't finish within"), "{why}");
    assert!(why.contains("Run the same command again"), "{why}");
    // One that fails outright reported no version, as before.
    telchar_test_support::write_executable(&slow, "#!/bin/sh\nexit 1\n");
    let why = version_problem_in(
        &found,
        std::time::Duration::from_secs(20),
        &|| false,
        Vars::Process,
    )
    .unwrap();
    assert!(why.contains("did not report its version"), "{why}");
}

#[test]
fn a_refused_exec_is_explained() {
    let e = anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
    let m = format!("{:#}", noexec(e, Path::new("/x/downloads")));
    assert!(m.contains("mounted noexec"), "{m}");
    let e = anyhow!("something else");
    assert!(!format!("{:#}", noexec(e, Path::new("/x"))).contains("noexec"));
}

impl World {
    /// A fake `brew` (D114 Q3) that installs a cask reporting `version`
    /// into this world's PATH folder; the setup is a Mac with it.
    fn with_brew(&mut self, version: &str) -> (PathBuf, PathBuf) {
        let root = self.home.parent().unwrap().to_path_buf();
        let bin = PathBuf::from(self.setup.env["PATH"].clone());
        let log = root.join("brew.log");
        let brew_dir = root.join("homebrew/bin");
        std::fs::create_dir_all(&brew_dir).unwrap();
        let brew = fake::fake_brew(&brew_dir, version, &log, &root.join("homebrew"), &bin);
        self.setup.system.os = "macos";
        self.setup.brew = Some(brew.clone());
        (brew, log)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_homebrew_row_runs_exactly_brew_install_cask_after_yes() {
    let mut w = World::new();
    let (_, log) = w.with_brew(VERSION);
    let mut t = FakeTerm::new(&[Some("2"), Some("y")]);
    let found = match install_with_retry(&mut t, &w.setup, &Picked(())).await {
        Some(Ok(f)) => f,
        other => panic!("{other:?}: {}", t.said),
    };
    // Exactly one run, with exactly these arguments.
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        "install --cask claude-code\n"
    );
    assert!(telchar_ai::claude_agent::probe::homebrew_copy(&found.path));
    // The native installer is first, and Homebrew's copy doesn't update
    // itself.
    for want in [
        "1. Claude Code's installer",
        "recommended by Anthropic; updates itself",
        "2. Homebrew",
        "Install Claude Code with Homebrew",
        "Telchar will run, as you:\n  brew install --cask claude-code",
        "Homebrew's copy doesn't update itself",
        "brew upgrade claude-code",
    ] {
        assert!(t.said.contains(want), "{want:?} not in:\n{}", t.said);
    }
    assert_eq!(t.asked[1], "Install it? [y/N] ");
    // Nothing came from downloads.claude.ai.
    assert!(w.server.hits().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_homebrew_row_defaults_to_no_and_is_refused_as_root() {
    for answer in [Some(""), Some("n"), None] {
        let mut w = World::new();
        let (_, log) = w.with_brew(VERSION);
        let mut t = FakeTerm::new(&[Some("2"), answer]);
        assert_eq!(
            install_with_retry(&mut t, &w.setup, &Picked(())).await,
            None
        );
        assert!(!log.exists(), "{answer:?}: brew ran");
        assert!(t.said.contains("Nothing was installed."), "{}", t.said);
    }
    let mut w = World::new();
    let (_, log) = w.with_brew(VERSION);
    w.setup.root = true;
    let r = brew_install(&mut FakeTerm::new(&[Some("y")]), &w.setup, &Picked(())).await;
    assert_eq!(r, Err(Failure::Refused(ROOT.into())));
    assert!(!log.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_brew_offers_retry_the_api_and_the_manual_steps() {
    let mut w = World::new();
    let (_, log) = w.with_brew(VERSION);
    std::fs::write(&log, "fail\n").unwrap();
    let mut t = FakeTerm::new(&[Some("2"), Some("y"), Some("3")]);
    assert_eq!(
        install_with_retry(&mut t, &w.setup, &Picked(())).await,
        None
    );
    assert!(
        t.said.contains("brew install --cask claude-code exited"),
        "{}",
        t.said
    );
    // The manual steps name Homebrew's line, since brew is here.
    assert!(
        t.said
            .contains("or, with Homebrew:\n  brew install --cask claude-code\n"),
        "{}",
        t.said
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_native_row_is_still_the_default_with_brew() {
    let mut w = World::new();
    let (_, log) = w.with_brew(VERSION);
    // Back on Linux's platform for the fake release, keeping brew set.
    w.setup.system.os = "linux";
    let mut t = FakeTerm::new(&[Some(""), Some("y")]);
    assert!(matches!(
        install_with_retry(&mut t, &w.setup, &Picked(())).await,
        Some(Ok(_))
    ));
    assert!(!log.exists(), "brew ran");
    assert!(w.server.binary_fetched());
}

#[tokio::test(flavor = "multi_thread")]
async fn without_brew_there_is_no_homebrew_row() {
    let w = World::new();
    let mut t = FakeTerm::new(&[Some("y")]);
    assert!(matches!(
        install_with_retry(&mut t, &w.setup, &Picked(())).await,
        Some(Ok(_))
    ));
    assert!(!t.said.contains("Homebrew"), "{}", t.said);
    assert_eq!(t.asked, ["Install it? [y/N] "]);
}

#[test]
fn brew_is_looked_for_only_on_a_mac() {
    let w = World::new();
    let root = w.home.parent().unwrap().to_path_buf();
    let bin = PathBuf::from(w.setup.env["PATH"].clone());
    telchar_test_support::write_executable(bin.join("brew"), "#!/bin/sh\nexit 0\n");
    let mut mac = w.setup.clone();
    mac.system.os = "macos";
    assert_eq!(mac.with_brew().brew, Some(bin.join("brew")));
    let mut linux = w.setup.clone();
    linux.system.os = "linux";
    assert_eq!(linux.with_brew().brew, None);
    // Not on PATH: none.
    let mut elsewhere = w.setup.clone();
    elsewhere.system.os = "macos";
    elsewhere
        .env
        .insert("PATH".into(), root.join("nothing").display().to_string());
    assert_eq!(elsewhere.with_brew().brew, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cask_below_the_minimum_is_told_to_brew_upgrade() {
    let mut w = World::new();
    w.with_brew("2.0.1");
    let mut t = FakeTerm::new(&[Some("2"), Some("y")]);
    let found = match install_with_retry(&mut t, &w.setup, &Picked(())).await {
        Some(Ok(f)) => f,
        other => panic!("{other:?}"),
    };
    let mut t = FakeTerm::new(&[]);
    assert_eq!(
        login(&mut t, &found, &|| false, w.setup.vars()),
        Outcome::Stopped
    );
    assert!(t.said.contains("2.0.1 is too old"), "{}", t.said);
    assert!(
        t.said.contains("Run `brew upgrade claude-code`."),
        "{}",
        t.said
    );
    assert!(!t.said.contains("claude update"), "{}", t.said);
}

#[tokio::test(flavor = "multi_thread")]
async fn for_an_agent_a_cask_below_the_minimum_is_refused_before_any_token() {
    let mut w = World::new();
    w.with_brew("2.0.1");
    let mut t = FakeTerm::new(&[Some("2"), Some("y")]);
    let mut tokens = Tokens::default();
    let r = install_for_agent(&mut t, &w.setup, Picked(()), &mut tokens.run()).await;
    let ForAgent::TooOld(why) = r else {
        panic!("{r:?}: {}", t.said);
    };
    assert_eq!(tokens.runs, 0, "a token was made for a copy too old");
    assert!(why.contains("2.0.1 is too old"), "{why}");
    assert!(why.contains("Run `brew upgrade claude-code`."), "{why}");
    assert!(t.said.contains(&why), "{}", t.said);
}

#[tokio::test(flavor = "multi_thread")]
async fn for_an_agent_an_old_copy_already_there_is_refused_and_a_new_one_used() {
    let w = World::new();
    let p = w.home.join(".local/bin/claude");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    telchar_test_support::write_executable(&p, fake::fake_claude("2.0.1"));
    let mut t = FakeTerm::new(&[]);
    let r = install_for_agent(&mut t, &w.setup, Picked(()), &mut Tokens::default().run()).await;
    let ForAgent::TooOld(why) = r else {
        panic!("{r:?}");
    };
    assert!(why.contains("Run `claude update`."), "{why}");
    assert!(w.server.hits().is_empty(), "nothing is installed over it");
    // A copy new enough is used as it is, asking nothing.
    telchar_test_support::write_executable(&p, fake::fake_claude(VERSION));
    let mut t = FakeTerm::new(&[]);
    let r = install_for_agent(&mut t, &w.setup, Picked(()), &mut claude_setup_token(&w)).await;
    let ForAgent::Ready(f, token) = r else {
        panic!("{r:?}");
    };
    assert_eq!(f.path, p);
    assert!(token.unwrap().is_some());
    assert!(t.asked.is_empty());
}

/// The token step of a test that expects none to run: counts its runs.
#[derive(Default)]
struct Tokens {
    runs: usize,
}

impl Tokens {
    fn run(&mut self) -> impl FnMut(&Path) -> Result<Option<String>, String> + '_ {
        |_| {
            self.runs += 1;
            Ok(None)
        }
    }
}

/// The wizard's token step, without a terminal: the fake `claude
/// setup-token` run with only `w`'s `$HOME` and `PATH` (it records the run
/// in `$HOME/claude-calls`), and the token it prints.
fn claude_setup_token(w: &World) -> impl FnMut(&Path) -> Result<Option<String>, String> + '_ {
    |claude| {
        let out = std::process::Command::new(claude)
            .arg("setup-token")
            .env_clear()
            .envs(&w.setup.env)
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| e.to_string())?;
        Ok(telchar_ai::claude_agent::token::parse(
            &String::from_utf8_lossy(&out.stdout),
        ))
    }
}

/// A release whose `claude install` ends with a Ctrl-C pressed (the
/// test's stop file made) once Claude Code is in place.
fn release_ctrl_c_after_install(w: &World) {
    let installer = String::from_utf8(fake::installer(VERSION, VERSION, &w.marker)).unwrap();
    let done = "  echo \"Claude Code successfully installed!\"\n";
    assert!(installer.contains(done));
    let installer = installer.replacen(
        done,
        &format!("{done}  : > '{}'\n", stop_file(w).display()),
        1,
    );
    w.server.release(&w.key, VERSION, installer.as_bytes());
}

/// The `claude setup-token` runs the fake `claude` recorded.
fn setup_token_runs(w: &World) -> usize {
    std::fs::read_to_string(w.home.join("claude-calls"))
        .unwrap_or_default()
        .lines()
        .filter(|l| *l == "setup-token")
        .count()
}

/// A Ctrl-C pressed after Claude Code is installed and before `claude
/// setup-token` starts stops there (#368): the token step never runs,
/// what is said is that Claude Code is installed at its path and how to
/// make the token, and no Ctrl-C is left pending.
#[tokio::test(flavor = "multi_thread")]
async fn for_an_agent_a_ctrl_c_after_the_install_stops_before_the_token() {
    let w = World::new();
    release_ctrl_c_after_install(&w);
    let mut t = FakeTerm::new(&[Some("y")]);
    let r = install_for_agent(&mut t, &w.setup, Picked(()), &mut claude_setup_token(&w)).await;
    let launcher = w.home.join(".local/bin/claude");
    assert_eq!(
        r,
        ForAgent::TokenStopped(Found {
            path: launcher.clone(),
            fallback: true
        }),
        "{}",
        t.said
    );
    assert!(w.installer_ran().is_some(), "nothing was installed");
    assert_eq!(setup_token_runs(&w), 0, "claude setup-token ran");
    let said = token_stopped_message(&launcher);
    assert!(t.said.contains(&said), "{}", t.said);
    assert!(
        said.contains(&format!(
            "Claude Code is installed at {}.",
            launcher.display()
        )),
        "{said}"
    );
    assert!(said.contains("The token step was stopped"), "{said}");
    assert!(
        said.contains(&format!("run `{} setup-token`", launcher.display())),
        "{said}"
    );
    assert!(
        said.contains(&format!("\"{TOKEN_SOURCE_LABEL}\"")),
        "{said}"
    );
    assert!(!t.said.contains("wasn't installed"), "{}", t.said);
    assert!(!t.said.contains("Nothing was installed"), "{}", t.said);
    assert!(!t.said.contains("Now a Claude Code token"), "{}", t.said);
    assert!(!stop_file(&w).exists(), "a Ctrl-C was left pending");
}

/// With no Ctrl-C, the same install goes on to `claude setup-token`, as
/// before, and gives the token it printed.
#[tokio::test(flavor = "multi_thread")]
async fn for_an_agent_with_no_ctrl_c_the_install_goes_on_to_the_token() {
    let w = World::new();
    let mut t = FakeTerm::new(&[Some("y")]);
    let r = install_for_agent(&mut t, &w.setup, Picked(()), &mut claude_setup_token(&w)).await;
    let ForAgent::Ready(found, token) = r else {
        panic!("{r:?}: {}", t.said);
    };
    assert_eq!(found.path, w.home.join(".local/bin/claude"));
    let token = token.unwrap().expect("the token setup-token printed");
    assert!(token.starts_with("sk-ant-oat01-"), "{token}");
    assert_eq!(setup_token_runs(&w), 1);
    assert!(t.said.contains("Now a Claude Code token"), "{}", t.said);
    assert!(!t.said.contains("token step was stopped"), "{}", t.said);
}

/// A copy already here: a Ctrl-C pending when its check ends stops
/// before the token too, and one pressed at the install's question still
/// installs nothing and makes no token.
#[tokio::test(flavor = "multi_thread")]
async fn for_an_agent_a_ctrl_c_before_the_token_stops_it_for_a_copy_already_here() {
    let w = World::new();
    let p = w.home.join(".local/bin/claude");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    telchar_test_support::write_executable(&p, fake::fake_claude(VERSION));
    std::fs::write(stop_file(&w), "").unwrap();
    let mut t = FakeTerm::new(&[]);
    let r = install_for_agent(&mut t, &w.setup, Picked(()), &mut claude_setup_token(&w)).await;
    assert!(
        matches!(&r, ForAgent::TokenStopped(f) if f.path == p),
        "{r:?}"
    );
    assert_eq!(setup_token_runs(&w), 0, "claude setup-token ran");
    assert!(t.said.contains(&token_stopped_message(&p)), "{}", t.said);
    assert!(!stop_file(&w).exists(), "a Ctrl-C was left pending");
    // Nothing here, and the install's question stopped by a Ctrl-C (the
    // terminal gives no answer): nothing installed, no token.
    let w = World::new();
    let mut t = FakeTerm::new(&[None]);
    let mut tokens = Tokens::default();
    let r = install_for_agent(&mut t, &w.setup, Picked(()), &mut tokens.run()).await;
    assert_eq!(r, ForAgent::Stopped, "{}", t.said);
    assert_eq!(tokens.runs, 0);
    assert_eq!(w.installer_ran(), None);
}

#[test]
fn one_brew_lookup_serves_the_row_and_the_manual_steps() {
    let w = World::new();
    let bin = PathBuf::from(w.setup.env["PATH"].clone());
    telchar_test_support::write_executable(bin.join("brew"), "#!/bin/sh\nexit 0\n");
    assert_eq!(find_brew(&w.setup.env, "macos"), Some(bin.join("brew")));
    assert_eq!(find_brew(&w.setup.env, "linux"), None);
}

/// What each child recorded in `seen` (`what|HOME|PATH` lines): each of
/// `want` ran, and every run saw the world's own home and PATH.
#[cfg(unix)]
fn saw_the_worlds_home(w: &World, seen: &Path, want: &[&str]) {
    let lines = std::fs::read_to_string(seen).unwrap_or_default();
    let mut ran = Vec::new();
    for line in lines.lines() {
        let mut parts = line.split('|');
        let (what, home, path) = (
            parts.next().unwrap_or_default(),
            parts.next().unwrap_or_default(),
            parts.next().unwrap_or_default(),
        );
        assert_eq!(home, w.home.display().to_string(), "{what}'s HOME");
        assert_eq!(path, w.setup.env["PATH"], "{what}'s PATH");
        ran.push(what.trim().to_string());
    }
    for what in want {
        assert!(ran.iter().any(|r| r == what), "{what} didn't run: {ran:?}");
    }
}

/// #376: every child the setup runs (the download's `--version` and
/// `codesign` check, `claude install`, the installed copy's `--version`,
/// `claude auth status`, `claude auth login`, `brew`) gets the setup's
/// own HOME and PATH, here the test's, never the test process's. Each
/// records them in a file named by its absolute path, so one that saw
/// another HOME writes nothing there.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn every_child_the_setup_runs_gets_its_home_and_path() {
    let mut w = World::new();
    let root = w.home.parent().unwrap().to_path_buf();
    let seen = root.join("seen");
    let record = |what: &str| format!("echo \"{what}|$HOME|$PATH\" >> '{}'", seen.display());
    // The copy the installer (and below, `brew`) puts in place.
    let logged_in = root.join("logged-in");
    let claude = root.join("claude-src");
    telchar_test_support::write_executable(
        &claude,
        format!(
            "#!/bin/sh\n{}\ncase \"$1 $2\" in\n'--version ') echo '{VERSION} (Claude Code)' ;;\n'auth status') [ -f '{li}' ] ;;\n'auth login') : > '{li}' ;;\nesac\n",
            record("claude $1 $2"),
            li = logged_in.display(),
        ),
    );
    let launcher = w.home.join(".local/bin/claude");
    let binary = format!(
        "#!/bin/sh\n# {}\n{}\ncase \"$1\" in\n--version) echo '{VERSION} (Claude Code)' ;;\ninstall) mkdir -p '{dir}' && cp '{src}' '{to}' ;;\nesac\n",
        w.marker,
        record("download $1"),
        dir = launcher.parent().unwrap().display(),
        src = claude.display(),
        to = launcher.display(),
    );
    w.server.release(&w.key, VERSION, binary.as_bytes());
    let codesign = root.join("codesign-records");
    telchar_test_support::write_executable(
        &codesign,
        format!("#!/bin/sh\n{}\n", record("codesign")),
    );
    w.setup.hooks.codesign = Some(codesign);
    // The install, the check, and Claude Code's own login (row 1).
    let mut t = FakeTerm::new(&[Some("y"), Some("1")]);
    let found = match subscription(&mut t, &w.setup, Picked(())).await {
        Outcome::SignedIn(f) => f,
        other => panic!("{other:?}: {}", t.said),
    };
    assert_eq!(found.path, launcher);
    // The agent's install, with Claude Code there: its version check,
    // then `claude setup-token` in the command the wizard runs (through
    // `script`, given the setup's HOME and PATH as the wizard's
    // `create_on_terminal_at` gives them), where `script` can run it. Its
    // input stays open until it ends: `script` stops at the end of input.
    let mut t = FakeTerm::new(&[]);
    let setup = w.setup.clone();
    let record = root.join("record");
    let r = install_for_agent(&mut t, &w.setup, Picked(()), &mut |claude| {
        let Some(mut cmd) = telchar_ai::claude_agent::token::command(claude, &record) else {
            return Ok(None);
        };
        setup.child_env(&mut cmd);
        let mut child = cmd
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let input = child.stdin.take();
        child.wait().map_err(|e| e.to_string())?;
        drop(input);
        Ok(None)
    })
    .await;
    assert!(matches!(r, ForAgent::Ready(..)), "{r:?}: {}", t.said);
    let mut want = vec![
        "download --version",
        "download install",
        "claude --version",
        "claude auth status",
        "claude auth login",
    ];
    if telchar_ai::claude_agent::token::command(&launcher, &root.join("record")).is_some() {
        want.push("claude setup-token");
    }
    if cfg!(target_os = "macos") {
        want.push("codesign");
    }
    saw_the_worlds_home(&w, &seen, &want);
    let runs = std::fs::read_to_string(&seen).unwrap();
    // The setup's `--version`, then the agent's.
    assert_eq!(runs.matches("claude --version").count(), 2, "{runs}");

    // Homebrew's row: `brew` itself.
    let mut w = World::new();
    let root = w.home.parent().unwrap().to_path_buf();
    let seen = root.join("seen");
    let record = |what: &str| format!("echo \"{what}|$HOME|$PATH\" >> '{}'", seen.display());
    let brew = root.join("brew");
    telchar_test_support::write_executable(
        &brew,
        format!(
            "#!/bin/sh\n{}\ncp '{}' '{}/claude'\n",
            record("brew $1"),
            claude.display(),
            w.setup.env["PATH"],
        ),
    );
    w.setup.system.os = "macos";
    w.setup.brew = Some(brew);
    let mut t = FakeTerm::new(&[Some("2"), Some("y")]);
    let r = install_with_retry(&mut t, &w.setup, &Picked(())).await;
    assert!(matches!(r, Some(Ok(_))), "{r:?}: {}", t.said);
    saw_the_worlds_home(&w, &seen, &["brew install"]);
}

/// The setup's children get exactly what they inherit (#376): a setup
/// made here ([`Setup::here`], as `telchar auth login`, `/login` and the
/// headless wizard make theirs) gives a child the same environment as
/// this process's own, every variable and value. Only whether they match
/// is said, never the values.
#[cfg(unix)]
#[test]
fn a_real_setups_children_get_this_process_environment() {
    let setup = Setup::here();
    // The variables, one per line in any order: setting a variable makes
    // std pass the environment sorted, whatever order this process has.
    let env = |vars: Vars| {
        let mut cmd = std::process::Command::new("/usr/bin/env");
        vars.apply(&mut cmd);
        let out = cmd.output().unwrap();
        assert!(out.status.success());
        let mut lines: Vec<Vec<u8>> = out
            .stdout
            .split(|b| *b == b'\n')
            .filter(|l| !l.is_empty())
            .map(<[u8]>::to_vec)
            .collect();
        lines.sort();
        lines
    };
    let inherited = env(Vars::Process);
    let of_setup = env(setup.vars());
    assert!(
        inherited == of_setup,
        "a real setup's child got another environment"
    );
    assert!(!inherited.is_empty());
}
