//! The sandbox's own tests: its settings and decisions, the profile and
//! path-cover building blocks (with bounded property tests), reading a
//! refusal from a command's output, and, through the `shell` tool, the
//! escapes it exists to stop, the protected paths, the network, the
//! failure-to-prompt rerun, unsupported machines and the compatibility
//! that must survive it.
//!
//! The tests that run commands check this machine's [`support`] first: on
//! one that can't sandbox (a container or kernel without Landlock) they
//! assert the refusal instead, so they hold on any CI runner.

use super::*;
use crate::permission::{Effect, Reply, Request, Rule};
use crate::tool::shell::{run, Jobs};
use crate::tool::testing::{Env, Recorder};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;

// ---------- settings and decisions ----------

#[test]
fn defaults_are_on_with_the_network_open_and_your_caches_kept_out() {
    let s = Settings::default();
    assert!(s.enabled());
    assert_eq!(s.network(), Network::All);
    assert_eq!(s.unsupported(), Unsupported::Refuse);
    assert_eq!(decide(&s, &Support::Yes), Decision::Enforce);
    let home = dirs::home_dir().unwrap();
    // Your own caches, not a Cargo target folder you set for every build.
    let target = cargo_target_dir();
    let caches: Vec<PathBuf> = cache_dirs()
        .into_iter()
        .filter(|c| Some(c) != target.as_ref())
        .collect();
    assert!(caches.iter().any(|c| c.starts_with(&home)), "{caches:?}");
    let policy_for = |s: &Settings| {
        policy(&Inputs {
            project: None,
            session_id: "defaults",
            settings: s,
            grants: &[],
            rules: &[],
            env: None,
            gpg_homes: &[],
        })
        .unwrap()
    };
    // D129: by default commands keep their caches in Telchar's folder.
    let p = policy_for(&s);
    assert_eq!(p.network, Network::All);
    assert_eq!(s.caches(), Caches::Telchar);
    for c in &caches {
        assert!(!p.writes(c), "{} not writable: {:?}", c.display(), p.write);
    }
    assert!(p.writes(&crate::build_caches::root().join("go/x")));
    assert!(!p.writes(&crate::build_caches::root().join("x")));
    if let Some(t) = &target {
        assert!(p.writes(t), "CARGO_TARGET_DIR stays writable");
    }
    // `true`: your own caches, as before D129.
    let yours = Settings {
        caches: Some(true),
        ..Default::default()
    };
    if !crate::build_caches::in_agent() {
        assert_eq!(yours.caches(), Caches::Yours);
        let p = policy_for(&yours);
        for c in cache_dirs() {
            assert!(p.writes(&c), "{} writable: {:?}", c.display(), p.write);
        }
    }
    // `false`: neither.
    let off = Settings {
        caches: Some(false),
        ..Default::default()
    };
    assert_eq!(off.caches(), Caches::Off);
    let p = policy_for(&off);
    for c in cache_dirs() {
        assert!(!p.writes(&c), "{} not writable", c.display());
    }
}

#[test]
fn settings_parse_from_config_json() {
    let s: Settings = serde_json::from_value(json!({
        "enabled": false,
        "network": "none",
        "allow": ["internal.example"],
        "write": ["~/scratch"],
        "caches": false,
        "unsupported": "run"
    }))
    .unwrap();
    assert_eq!(s.enabled, Some(false));
    assert_eq!(s.network(), Network::None);
    assert_eq!(s.write, vec!["~/scratch".to_string()]);
    assert_eq!(s.caches, Some(false));
    assert_eq!(s.unsupported(), Unsupported::Run);
    // A mode that doesn't exist is an error, not "all".
    assert!(serde_json::from_value::<Settings>(json!({"network": "some"})).is_err());
    assert!(serde_json::from_value::<Settings>(json!({"unsupported": "maybe"})).is_err());
}

#[test]
fn each_decision_says_why_and_what_to_change() {
    let no = Support::No("no Landlock".into());
    match decide(&Settings::default(), &no) {
        Decision::Refuse { message } => {
            assert!(message.contains("no Landlock"), "{message}");
            assert!(message.contains(RUN_SETTING), "{message}");
        }
        d => panic!("{d:?}"),
    }
    let run = Settings {
        unsupported: Some(Unsupported::Run),
        ..Default::default()
    };
    assert!(matches!(decide(&run, &no), Decision::Unsandboxed { .. }));
    // "run" only matters where the sandbox can't work.
    assert_eq!(decide(&run, &Support::Yes), Decision::Enforce);
    let off = Settings {
        enabled: Some(false),
        ..Default::default()
    };
    for support in [Support::Yes, no.clone()] {
        match decide(&off, &support) {
            Decision::Unsandboxed { notice } => assert!(notice.contains("enabled"), "{notice}"),
            d => panic!("{d:?}"),
        }
    }
    let allowlist = Settings {
        network: Some(Network::Allowlist),
        ..Default::default()
    };
    match decide(&allowlist, &Support::Yes) {
        Decision::Refuse { message } => assert!(message.contains("allowlist"), "{message}"),
        d => panic!("{d:?}"),
    }
}

/// A repository can't set `sandbox.*`: Telchar reads no config file
/// from it. A per-repo file in the global folder can.
#[test]
fn a_repository_cannot_set_the_sandbox_but_a_per_repo_file_can() {
    let global = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join(".git")).unwrap();
    let off = r#"{"sandbox": {"enabled": false, "unsupported": "run", "write": ["/"]}}"#;
    for f in [
        "telchar.json",
        "telchar.jsonc",
        ".telchar/telchar.json",
        ".telchar/telchar.jsonc",
        "opencode.json",
        ".opencode/opencode.json",
    ] {
        let p = root.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, off).unwrap();
    }
    let sources = crate::config::Sources {
        global_dir: global.path().to_path_buf(),
        file: None,
        content: None,
        project: true,
        per_repo: true,
    };
    let loaded = crate::config::load_from(&root, &sources).unwrap();
    assert_eq!(loaded.config.sandbox, Settings::default());
    // The per-repo file in the global folder is your own config.
    let dir = global.path().join(crate::per_repo::DIR);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("p.json"),
        format!(
            r#"{{"path": {}, "sandbox": {{"enabled": false}}}}"#,
            serde_json::to_string(&root.display().to_string()).unwrap()
        ),
    )
    .unwrap();
    let loaded = crate::config::load_from(&root, &sources).unwrap();
    assert_eq!(
        loaded.config.sandbox.enabled,
        Some(false),
        "{:?}",
        loaded.warnings
    );
}

// ---------- profile building blocks ----------

#[test]
fn sbpl_strings_escape_quotes_and_backslashes_and_refuse_control_characters() {
    assert_eq!(macos::sbpl_string("/a b").unwrap(), r#""/a b""#);
    assert_eq!(macos::sbpl_string(r#"/a"b\c"#).unwrap(), r#""/a\"b\\c""#);
    assert_eq!(macos::sbpl_string("/a\nb"), None);
    assert_eq!(macos::sbpl_string("/a\0b"), None);
}

/// A tiny deterministic generator, so the property tests are bounded and
/// repeatable without a dependency.
struct Gen(u64);

impl Gen {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn pick<'a>(&mut self, of: &'a [&'a str]) -> &'a str {
        of[(self.next() % of.len() as u64) as usize]
    }
    fn path(&mut self, wild: bool) -> String {
        const PARTS: &[&str] = &[
            "a", "b", ".ssh", "x y", "q\"t", "back\\s", "é", "(p)", "[c]", "$d", ".", "a.b",
        ];
        let n = 1 + self.next() % 4;
        let mut s = String::new();
        for _ in 0..n {
            s.push('/');
            s.push_str(self.pick(PARTS));
            if wild && self.next().is_multiple_of(5) {
                s.push(if self.next().is_multiple_of(2) {
                    '*'
                } else {
                    '?'
                });
            }
        }
        s
    }
}

/// Property: the Seatbelt regex for a pattern matches exactly the paths
/// the pattern covers, and survives SBPL quoting.
#[test]
fn pattern_regexes_match_what_patterns_cover() {
    let mut g = Gen(0x5eed_1234);
    for _ in 0..400 {
        let pat = g.path(true);
        let re = regex::Regex::new(&macos::pattern_regex(&pat)).unwrap();
        assert!(macos::sbpl_string(&macos::pattern_regex(&pat)).is_some());
        for _ in 0..20 {
            let path = if g.next().is_multiple_of(3) {
                format!("{}{}", pat.replace(['*', '?'], "z"), g.path(false))
            } else {
                g.path(false)
            };
            assert_eq!(
                re.is_match(&path),
                covers(&pat, &path),
                "pattern {pat:?} path {path:?}"
            );
        }
    }
}

#[test]
fn a_profile_never_holds_a_folder_as_text() {
    let p = Policy {
        write: vec![PathBuf::from("/w/\"); (allow default) ;")],
        protected: vec!["/p/sec\"ret*".into(), "/q".into()],
        readable: vec!["/q/ok".into()],
        sockets: vec![PathBuf::from("/s/sock")],
        tmpdir: PathBuf::from("/t"),
        network: Network::None,
        gpg_homes: vec![],
    };
    let (text, params) = macos::profile(&p).unwrap();
    assert!(!text.contains("(allow default)"), "{text}");
    assert!(!text.contains("/w/"), "{text}");
    assert!(params.iter().any(|(_, v)| v.starts_with("/w/")));
    // Network none: no blanket network allow.
    assert!(!text.contains("(allow network*)"), "{text}");
    // A protected pattern that can't be written fails the profile.
    let bad = Policy {
        protected: vec!["/p/a\nb*".into()],
        ..p
    };
    assert!(macos::profile(&bad).is_err());
}

/// The escaping is the real thing: `sandbox-exec` accepts a profile whose
/// folders and patterns hold quotes, backslashes and spaces, and enforces
/// it.
#[cfg(target_os = "macos")]
#[test]
fn sandbox_exec_accepts_hostile_folder_names() {
    if !supported() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let b = d.path().canonicalize().unwrap();
    let w = b.join("w \"q\" \\b (x)");
    let s = b.join("s \"q\"");
    std::fs::create_dir_all(&w).unwrap();
    std::fs::create_dir_all(&s).unwrap();
    std::fs::write(s.join("secret"), "s3cret").unwrap();
    let p = Policy {
        write: vec![w.clone()],
        protected: vec![format!("{}/sec*", s.display())],
        tmpdir: w.clone(),
        ..Default::default()
    };
    let (prog, args) = macos::wrap(
        &p,
        Path::new("/bin/sh"),
        &[
            "-c".into(),
            r#"echo ok > "$1/f"; cat "$2/secret"; echo x > "$3/nope""#.into(),
            "sh".into(),
            w.display().to_string(),
            s.display().to_string(),
            b.display().to_string(),
        ],
    )
    .unwrap();
    let out = std::process::Command::new(prog)
        .args(args)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(std::fs::read_to_string(w.join("f")).unwrap(), "ok\n");
    assert!(!text.contains("s3cret"), "{text}");
    assert!(!b.join("nope").exists());
}

// ---------- the path cover (Linux's read and write trees) ----------

fn tree(base: &Path, files: &[&str]) {
    for f in files {
        let p = base.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "x").unwrap();
    }
}

fn under(p: &Path, cover: &[PathBuf]) -> bool {
    cover.iter().any(|c| p.starts_with(c))
}

#[test]
fn the_cover_leaves_out_protected_paths_and_keeps_everything_else() {
    let d = tempfile::tempdir().unwrap();
    let b = d.path().canonicalize().unwrap();
    tree(
        &b,
        &[
            "home/.ssh/id_ed25519",
            "home/.ssh/known_hosts",
            "home/.ssh/id_ed25519.pub",
            "home/.aws/credentials",
            "home/.config/telchar/telchar.json",
            "home/.config/telchar/other.txt",
            "home/.config/other/x",
            "home/work/project/src/main.rs",
            "home/.local/share/telchar/auth.json",
            "home/.local/share/telchar/auth.json.bak",
            "home/.local/share/telchar/tool-output/a",
            "etc/hosts",
        ],
    );
    std::os::unix::fs::symlink(b.join("home/.ssh"), b.join("home/sshlink")).unwrap();
    std::os::unix::fs::symlink(b.join("etc"), b.join("home/etclink")).unwrap();
    let s = |p: &str| b.join(p).display().to_string();
    let prot = vec![
        s("home/.ssh"),
        s("home/.aws"),
        s("home/.config/telchar/telchar.json"),
        format!("{}*", s("home/.local/share/telchar/auth.json")),
    ];
    let readable = vec![
        format!("{}/known_hosts*", s("home/.ssh")),
        format!("{}/*.pub", s("home/.ssh")),
    ];
    let c = cover(&b, &prot, &readable);
    for bad in [
        "home/.ssh/id_ed25519",
        "home/.aws/credentials",
        "home/.config/telchar/telchar.json",
        "home/.local/share/telchar/auth.json",
        "home/.local/share/telchar/auth.json.bak",
    ] {
        assert!(!under(&b.join(bad), &c), "{bad} covered by {c:?}");
    }
    // Granting a symlink grants its target: one into a protected folder
    // is left out, one elsewhere kept.
    assert!(!c.contains(&b.join("home/sshlink")), "{c:?}");
    assert!(c.contains(&b.join("home/etclink")), "{c:?}");
    for good in [
        "home/.ssh/known_hosts",
        "home/.ssh/id_ed25519.pub",
        "home/.config/telchar/other.txt",
        "home/.config/other/x",
        "home/work/project/src/main.rs",
        "home/.local/share/telchar/tool-output/a",
        "etc/hosts",
    ] {
        assert!(under(&b.join(good), &c), "{good} not covered by {c:?}");
    }
    // Whole folders with nothing protected stay one entry.
    assert!(c.contains(&b.join("home/work")), "{c:?}");
    assert!(c.contains(&b.join("etc")), "{c:?}");
}

/// Property: over random trees and protected sets, nothing protected is
/// covered, and every file not protected is.
#[test]
fn the_cover_is_exact_over_random_trees() {
    let mut g = Gen(0xc0ffee);
    const NAMES: &[&str] = &["a", "b", "c", ".s", "k.json", "k.json.bak"];
    for round in 0..40 {
        let d = tempfile::tempdir().unwrap();
        let b = d.path().canonicalize().unwrap();
        let mut files = Vec::new();
        for _ in 0..12 {
            let depth = 1 + g.next() % 4;
            let mut p = String::new();
            for i in 0..depth {
                if i > 0 {
                    p.push('/');
                }
                p.push_str(g.pick(NAMES));
                if i + 1 < depth {
                    p.push('d');
                }
            }
            files.push(p);
        }
        let refs: Vec<&str> = files.iter().map(String::as_str).collect();
        tree(&b, &refs);
        let mut prot = Vec::new();
        for f in files.iter().take(3) {
            let full = b.join(f);
            prot.push(if g.next().is_multiple_of(2) {
                full.parent().unwrap().display().to_string()
            } else {
                format!("{}*", full.display())
            });
        }
        let c = cover(&b, &prot, &[]);
        for f in &files {
            let p = b.join(f);
            let s = p.display().to_string();
            let protected = prot.iter().any(|x| covers(x, &s));
            assert_eq!(
                under(&p, &c),
                !protected,
                "round {round}: {f} protected={protected} prot={prot:?} cover={c:?}"
            );
        }
    }
}

// ---------- what to do about a refusal ----------

/// The facts for a machine whose home is `home` and rustup's folder
/// `rustup`, without the Linux split.
fn facts(home: &Path, rustup: Option<&Path>) -> AdviceFacts {
    AdviceFacts {
        home: Some(home.to_path_buf()),
        rustup: rustup.map(Path::to_path_buf),
        split: false,
    }
}

fn general(folder: &Path) -> String {
    format!(
        "To let commands write to {} from the start, add it to \"sandbox\": {{\"write\": [...]}} in your config.",
        folder.display()
    )
}

fn narrower(folder: &Path) -> String {
    format!(
        "Telchar doesn't offer {} for writing; add a narrower folder to \"sandbox\": {{\"write\": [...]}} in your config if commands need it.",
        folder.display()
    )
}

#[test]
fn write_advice_names_the_folder_or_rustups() {
    let d = tempfile::tempdir().unwrap();
    let b = d.path().canonicalize().unwrap();
    let home = b.join("home");
    let rustup = home.join(".rustup");
    let out = b.join("out");
    let f = facts(&home, Some(&rustup));
    assert_eq!(write_advice(&out.join("f"), &out, &f), general(&out));
    // Under rustup's folder: that folder, and rustup run yourself, even
    // when the folder refused is the home folder (rustup's not made yet).
    for (p, folder) in [
        (rustup.clone(), home.clone()),
        (rustup.join("tmp"), home.clone()),
        (rustup.join("tmp/x_file"), rustup.join("tmp")),
        (rustup.join("toolchains/1.70.0-x/lib"), rustup.join("tmp")),
    ] {
        let a = write_advice(&p, &folder, &f);
        assert!(a.contains("rustup's toolchains"), "{a}");
        assert!(a.contains("run that rustup step yourself"), "{a}");
        assert!(
            a.contains(&format!("add {} to \"sandbox\"", rustup.display())),
            "{a}"
        );
        assert!(!a.contains("/tmp to"), "names rustup's folder: {a}");
        assert!(!a.contains("narrower"), "{a}");
    }
    // A name that only starts like it isn't rustup's folder.
    for p in [home.join(".rustup-other/f"), home.join(".rustupx")] {
        let a = write_advice(&p, &home, &f);
        assert!(!a.contains("rustup"), "{a}");
    }
    // Without a rustup folder, the general advice.
    assert_eq!(
        write_advice(
            &rustup.join("tmp/f"),
            &rustup.join("tmp"),
            &facts(&home, None)
        ),
        general(&rustup.join("tmp"))
    );
}

/// `/`, the home folder and the folders above it are never suggested:
/// adding one would make the whole home folder writable. Not even as
/// rustup's folder, when `RUSTUP_HOME` names one.
#[test]
fn write_advice_never_suggests_the_home_folder_or_above() {
    let home = PathBuf::from("/u/me");
    for folder in ["/", "/u", "/u/me"] {
        let folder = Path::new(folder);
        let a = write_advice(&folder.join("new"), folder, &facts(&home, None));
        assert_eq!(a, narrower(folder));
    }
    // Rustup's folder set to the home folder, or `/`.
    for r in ["/u/me", "/"] {
        let a = write_advice(
            Path::new("/u/me/x"),
            &home,
            &facts(&home, Some(Path::new(r))),
        );
        assert_eq!(a, narrower(&home), "RUSTUP_HOME={r}");
    }
    // Without a home folder, `/` still isn't.
    let none = AdviceFacts::default();
    assert_eq!(
        write_advice(Path::new("/x"), Path::new("/"), &none),
        narrower(Path::new("/"))
    );
    assert_eq!(
        write_advice(Path::new("/u/x"), Path::new("/u"), &none),
        general(Path::new("/u"))
    );
    // Just under the home folder is fine.
    assert_eq!(
        write_advice(
            Path::new("/u/me/a/f"),
            Path::new("/u/me/a"),
            &facts(&home, None)
        ),
        general(Path::new("/u/me/a"))
    );
    assert!(too_broad(Path::new("/u/me"), Some(&home)));
    assert!(too_broad(Path::new("/"), None));
    assert!(!too_broad(Path::new("/u/me/a"), Some(&home)));
    assert!(!too_broad(Path::new("/u/mex"), Some(&home)));
}

/// Where adding the folder would let commands write only to what it holds
/// now (Landlock, with something protected under it), the advice names
/// the new folder the command was making, to make and add.
#[test]
fn write_advice_for_a_split_folder_names_what_to_make() {
    let d = tempfile::tempdir().unwrap();
    let t = d.path().canonicalize().unwrap();
    std::fs::create_dir_all(t.join("telchar")).unwrap();
    std::fs::write(t.join("telchar/telchar.json"), "{}").unwrap();
    std::fs::create_dir_all(t.join("othertool")).unwrap();
    std::fs::write(t.join("old"), "").unwrap();
    let protected = vec![format!("{}/telchar/telchar.json", t.display())];
    // `splits` is exactly when `cover` doesn't grant the folder whole.
    assert!(splits(&t, &protected));
    assert_ne!(cover(&t, &protected, &[]), vec![t.clone()]);
    assert!(!splits(&t.join("othertool"), &protected));
    assert_eq!(
        cover(&t.join("othertool"), &protected, &[]),
        vec![t.join("othertool")]
    );
    let f = AdviceFacts {
        split: true,
        ..facts(Path::new("/nowhere"), None)
    };
    let a = write_advice(&t.join("newtool/sub/f"), &t, &f);
    assert!(
        a.contains(&format!(
            "create {} yourself, then add that",
            t.join("newtool").display()
        )),
        "{a}"
    );
    assert!(!a.contains("from the start"), "{a}");
    // What the folder holds already can be granted with it.
    let a = write_advice(&t.join("old"), &t, &f);
    assert!(
        a.contains(&format!("write to what {} holds now", t.display())),
        "{a}"
    );
    assert!(a.contains("new entries directly in it stay refused"), "{a}");
    // The split is only ever reported on Linux.
    let p = Policy {
        protected: protected.clone(),
        ..policy(&Inputs {
            project: None,
            session_id: "advice-split",
            settings: &Settings::default(),
            grants: &[],
            rules: &[],
            env: None,
            gpg_homes: &[],
        })
        .unwrap()
    };
    assert_eq!(
        AdviceFacts::for_refusal(&t, &p, None, &t).split,
        cfg!(target_os = "linux")
    );
}

/// Rustup's folder from the command's environment: absolute, through a
/// symlink (its real path, as a refusal names it), relative to the
/// command's folder (as rustup takes it), and `~/.rustup` when empty or
/// unset.
#[test]
fn rustup_home_reads_the_commands_environment() {
    let d = tempfile::tempdir().unwrap();
    let t = d.path().canonicalize().unwrap();
    let real = t.join("real");
    std::fs::create_dir_all(&real).unwrap();
    let link = t.join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let env = |v: Option<&str>| {
        let mut m = std::collections::BTreeMap::new();
        if let Some(v) = v {
            m.insert("RUSTUP_HOME".to_string(), v.to_string());
        }
        m
    };
    let at = |v: Option<&str>, cwd: &Path| rustup_home(Some(&env(v)), cwd).unwrap();
    let default = canonical(&dirs::home_dir().unwrap().join(".rustup"));
    let cwd = t.join("cwd");
    std::fs::create_dir_all(&cwd).unwrap();
    assert_eq!(at(Some(&real.display().to_string()), &cwd), real);
    assert_eq!(at(Some(&link.display().to_string()), &cwd), real);
    assert_eq!(at(Some("../real"), &cwd), real);
    assert_eq!(at(Some("../link/x"), &cwd), real.join("x"));
    assert_eq!(at(Some("rel"), &cwd), cwd.join("rel"));
    assert_eq!(at(Some(""), &cwd), default);
    assert_eq!(at(None, &cwd), default);
    // Unicode and spaces are kept as they are.
    assert_eq!(at(Some("é x"), &cwd), cwd.join("é x"));
}

/// Over random paths, against a model written apart from the code (by
/// path components, never by text): the advice is rustup's exactly when
/// the path is in rustup's folder; otherwise the folder offered, unless it
/// is `/`, the home folder or above it, which is never suggested. Hostile
/// names (quotes, newlines, `..`, long ones) change nothing.
#[test]
fn write_advice_over_random_paths() {
    let mut g = Gen(0x5eed_ad71);
    let home = PathBuf::from("/h");
    let rustup = home.join(".rustup");
    const PARTS: &[&str] = &[
        "h",
        ".rustup",
        ".rustup2",
        "rustup",
        "tmp",
        "toolchains",
        "x y",
        "é",
        "..r",
        "..",
        "a\nb",
        "q\"t",
        "a",
        "llllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllll",
    ];
    let f = facts(&home, Some(&rustup));
    let (mut in_rustup, mut broad, mut other) = (0, 0, 0);
    for _ in 0..2000 {
        // Half the paths start in the home folder, a quarter in rustup's.
        let mut parts: Vec<&str> = match g.next() % 4 {
            0 => vec!["h", ".rustup"],
            1 => vec!["h"],
            _ => vec![],
        };
        for _ in 0..(1 + g.next() % 4) {
            parts.push(g.pick(PARTS));
        }
        let mut p = PathBuf::from("/");
        for part in &parts {
            p.push(part);
        }
        let folder = p.parent().unwrap_or(Path::new("/")).to_path_buf();
        let a = write_advice(&p, &folder, &f);
        assert!(a.contains("\"sandbox\": {\"write\": [...]}"), "{a}");
        let fparts = parts[..parts.len() - 1].to_vec();
        if parts.len() >= 2 && parts[0] == "h" && parts[1] == ".rustup" {
            in_rustup += 1;
            assert!(a.contains("rustup's toolchains"), "{p:?}: {a}");
            assert!(a.contains("add /h/.rustup to"), "{p:?}: {a}");
        } else if fparts.is_empty() || fparts == ["h"] {
            broad += 1;
            assert_eq!(a, narrower(&folder), "{p:?}");
        } else {
            other += 1;
            assert_eq!(a, general(&folder), "{p:?}");
        }
    }
    // Each answer is reached often.
    assert!(
        in_rustup > 300 && broad > 100 && other > 300,
        "{in_rustup} {broad} {other}"
    );
}

// ---------- reading a refusal ----------

#[test]
fn a_refused_write_is_read_from_each_tools_error() {
    let d = tempfile::tempdir().unwrap();
    let b = d.path().canonicalize().unwrap();
    let proj = b.join("proj");
    let out = b.join("out");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::create_dir_all(out.join("sub")).unwrap();
    let p = Policy {
        write: vec![proj.clone()],
        protected: vec![b.join("secret").display().to_string()],
        ..Default::default()
    };
    let o = out.display().to_string();
    let want = |line: &str, path: PathBuf, folder: &Path| {
        assert_eq!(
            refused_write(line, &proj, &p),
            Some(Refusal::Write {
                path,
                folder: folder.to_path_buf()
            }),
            "{line}"
        );
    };
    want(
        &format!("/bin/sh: {o}/f: Operation not permitted"),
        out.join("f"),
        &out,
    );
    want(
        &format!("sh: 1: cannot create {o}/f: Permission denied"),
        out.join("f"),
        &out,
    );
    want(
        &format!("touch: cannot touch '{o}/f': Permission denied"),
        out.join("f"),
        &out,
    );
    want(
        &format!("touch: {o}/sub: Operation not permitted"),
        out.join("sub"),
        &out.join("sub"),
    );
    want(
        &format!("PermissionError: [Errno 1] Operation not permitted: '{o}/new/deep/f'"),
        out.join("new/deep/f"),
        &out,
    );
    want(
        &format!("error: could not lock config file {o}/.git/config: Operation not permitted"),
        out.join(".git/config"),
        &out,
    );
    want(
        &format!("mkdir: cannot create directory ‘{o}/x’: Permission denied"),
        out.join("x"),
        &out,
    );
    // xcrun's cache note isn't a refusal worth a folder; a real one on
    // the same output still is.
    let xcrun = format!(
        "xcrun: error: couldn't create cache file '{o}/xcrun_db-AbC123' (errno=Operation not permitted)"
    );
    assert_eq!(refused_write(&xcrun, &proj, &p), None);
    want(
        &format!(
            "{xcrun}
/bin/sh: {o}/f: Operation not permitted"
        ),
        out.join("f"),
        &out,
    );
    // Relative to the working directory.
    want("cp: ../out/f: Operation not permitted", out.join("f"), &out);
    // Inside the project, or nothing like a path, or a failure that isn't
    // a permission one: not the sandbox's.
    assert_eq!(refused_write("x: Operation not permitted", &proj, &p), None);
    assert_eq!(
        refused_write(
            &format!("{}/f: Operation not permitted", proj.display()),
            &proj,
            &p
        ),
        None
    );
    assert_eq!(
        refused_write(&format!("{o}/f: No such file or directory"), &proj, &p),
        None
    );
    // A path this user couldn't write anyway: the sandbox isn't why.
    if unsafe { libc::geteuid() } != 0 {
        assert_eq!(
            refused_write("/usr/bin/x: Permission denied", &proj, &p),
            None
        );
    }
    // A protected one says so.
    assert_eq!(
        refused_write(
            &format!("cat: {}/secret: Operation not permitted", b.display()),
            &proj,
            &p
        ),
        Some(Refusal::Protected(b.join("secret")))
    );
}

#[test]
fn the_protected_list_comes_from_the_guards_and_deny_rules() {
    let deny = Rule::new("read", "/opt/vault/*", Effect::Deny);
    let (prot, readable) = protected(&[deny]);
    let home = canonical(&dirs::home_dir().unwrap()).display().to_string();
    for p in [
        ".ssh",
        ".aws",
        ".minisign",
        ".netrc",
        ".docker/config.json",
        ".kube/config",
    ] {
        assert!(prot.contains(&format!("{home}/{p}")), "{p}: {prot:?}");
    }
    assert!(prot.iter().any(|p| p.ends_with("/auth.json*")), "{prot:?}");
    assert!(
        prot.iter().any(|p| p.ends_with("/mcp-auth.json*")),
        "{prot:?}"
    );
    assert!(prot.iter().any(|p| p.ends_with("/remote-key*")), "{prot:?}");
    assert!(
        prot.contains(&format!("{home}/.gnupg/private-keys-v1.d")),
        "{prot:?}"
    );
    // The public keyring stays readable: only the private keys are.
    assert!(!prot.contains(&format!("{home}/.gnupg")), "{prot:?}");
    assert!(prot.iter().any(|p| p == "/opt/vault"), "{prot:?}");
    assert!(
        readable.contains(&format!("{home}/.ssh/known_hosts*")),
        "{readable:?}"
    );
    assert!(
        readable.contains(&format!("{home}/.ssh/*.pub")),
        "{readable:?}"
    );
    if cfg!(target_os = "macos") {
        assert!(
            prot.contains(&format!("{home}/Library/Keychains")),
            "{prot:?}"
        );
    }
    // Name-anywhere guards (`*.env`) are the rules' alone.
    assert!(!prot.iter().any(|p| p.contains(".env")), "{prot:?}");
    let pol = Policy {
        protected: prot,
        readable,
        ..Default::default()
    };
    assert!(pol.refuses_read(Path::new(&format!("{home}/.ssh/id_ed25519"))));
    assert!(!pol.refuses_read(Path::new(&format!("{home}/.ssh/known_hosts"))));
    assert!(!pol.refuses_read(Path::new(&format!("{home}/.ssh/id_ed25519.pub"))));
}

#[test]
fn only_narrow_external_directory_allows_become_write_folders() {
    let d = tempfile::tempdir().unwrap();
    let b = d.path().canonicalize().unwrap();
    let a = |r: &str| Rule::new("external_directory", r, Effect::Allow);
    let home = dirs::home_dir().unwrap();
    let dirs = approved_dirs(&[
        a(&format!("{}/*", b.join("ok").display())),
        a("*"),
        a("/*"),
        a(&format!("{}/*", home.display())),
        a("~/*"),
        a(&format!("{}/*/x", b.display())),
        a("/tmp/*"),
        a("relative/*"),
        Rule::new(
            "external_directory",
            &format!("{}/*", b.join("asked").display()),
            Effect::Ask,
        ),
    ]);
    assert_eq!(dirs, vec![b.join("ok")]);
}

/// A repository with one commit and a linked worktree `wt` of it, made by
/// git: the repository, the worktree, its git folder and the common one.
fn linked_worktree(b: &Path) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    let main = b.join("main");
    std::fs::create_dir_all(&main).unwrap();
    let git = |dir: &Path, args: &[&str]| {
        let out = crate::git::fixture()
            .current_dir(dir)
            .args(["-c", "user.name=T", "-c", "user.email=t@example.invalid"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&main, &["init", "-q", "-b", "main"]);
    git(&main, &["commit", "-q", "--allow-empty", "-m", "first"]);
    let wt = b.join("wt");
    git(
        &main,
        &["worktree", "add", "-q", "-b", "t", wt.to_str().unwrap()],
    );
    let common = main.join(".git");
    let own = common.join("worktrees/wt");
    (main, wt, own, common)
}

#[test]
fn a_linked_worktree_may_write_its_git_folders() {
    let d = tempfile::tempdir().unwrap();
    let b = d.path().canonicalize().unwrap();
    let (_main, wt, own, common) = linked_worktree(&b);
    assert_eq!(git_dirs(&wt), vec![own.clone(), common.clone()]);
    // An ordinary checkout: nothing outside.
    std::fs::create_dir_all(b.join("plain/.git")).unwrap();
    assert!(git_dirs(&b.join("plain")).is_empty());
}

/// Security (#240): a worktree's `.git` file is its own, which its
/// commands can rewrite; what it names is checked each time a policy is
/// made, and anything git didn't make for this worktree gives no write
/// folder.
#[test]
fn a_worktrees_git_file_cant_name_another_folder() {
    let d = tempfile::tempdir().unwrap();
    let b = d.path().canonicalize().unwrap();
    let (main, wt, own, common) = linked_worktree(&b);
    let target = b.join("elsewhere");
    std::fs::create_dir_all(&target).unwrap();
    let set = |text: String| std::fs::write(wt.join(".git"), text).unwrap();
    let original = std::fs::read_to_string(wt.join(".git")).unwrap();

    // Any folder: no record of this worktree there.
    set(format!("gitdir: {}\n", target.display()));
    assert!(git_dirs(&wt).is_empty());
    // A fake git folder for it, with a back-link but a `commondir`
    // naming another folder.
    let fake = target.join("worktrees/wt");
    std::fs::create_dir_all(&fake).unwrap();
    std::fs::write(
        fake.join("gitdir"),
        format!("{}\n", wt.join(".git").display()),
    )
    .unwrap();
    std::fs::write(fake.join("commondir"), format!("{}\n", b.display())).unwrap();
    set(format!("gitdir: {}\n", fake.display()));
    assert!(git_dirs(&wt).is_empty(), "{:?}", git_dirs(&wt));
    // ... and one whose common folder isn't a git folder.
    std::fs::write(fake.join("commondir"), "../..\n").unwrap();
    assert!(git_dirs(&wt).is_empty(), "{:?}", git_dirs(&wt));
    // A git folder inside the worktree itself (as a repository named
    // `worktrees` would allow: `…/worktrees/<task>` pointing at itself).
    set("gitdir: .\n".into());
    assert!(git_dirs(&wt).is_empty());
    let inner = wt.join("x/worktrees/wt");
    std::fs::create_dir_all(&inner).unwrap();
    std::fs::write(
        inner.join("gitdir"),
        format!("{}\n", wt.join(".git").display()),
    )
    .unwrap();
    std::fs::write(inner.join("commondir"), "../..\n").unwrap();
    set(format!("gitdir: {}\n", inner.display()));
    assert!(git_dirs(&wt).is_empty());
    // Another repository's worktree folder: its back-link leads to that
    // worktree, not this one.
    let (_m2, _wt2, own2, _c2) = linked_worktree(&b.join("two"));
    set(format!("gitdir: {}\n", own2.display()));
    assert!(git_dirs(&wt).is_empty());

    // Back as git made it: allowed again.
    set(original.clone());
    assert_eq!(git_dirs(&wt), vec![own.clone(), common.clone()]);

    // Its git folder swapped for a link to another folder.
    let moved = b.join("moved-own");
    std::fs::rename(&own, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &own).unwrap();
    assert!(git_dirs(&wt).is_empty());
    std::fs::remove_file(&own).unwrap();
    std::fs::rename(&moved, &own).unwrap();
    assert_eq!(git_dirs(&wt).len(), 2);

    // `.git` itself a link to the file.
    let file = b.join("dotgit");
    std::fs::write(&file, &original).unwrap();
    std::fs::remove_file(wt.join(".git")).unwrap();
    std::os::unix::fs::symlink(&file, wt.join(".git")).unwrap();
    assert!(git_dirs(&wt).is_empty());
    drop(main);
}

/// D110, #240: a session with checked folders (a headless agent's
/// request) writes those and nothing its project's `.git` file names,
/// even records git would accept that were put in another repository's
/// git folder; its project root is a write folder only as a checked one.
#[test]
fn checked_folders_replace_the_project_and_its_git_file() {
    let d = tempfile::tempdir().unwrap();
    let b = d.path().canonicalize().unwrap();
    let (_main, wt, _own, common) = linked_worktree(&b);
    let (_m2, _wt2, _own2, common2) = linked_worktree(&b.join("two"));
    // Records for this worktree planted in the other repository's git
    // folder, and the worktree's `.git` file pointed at them.
    let planted = common2.join("worktrees/planted");
    std::fs::create_dir_all(&planted).unwrap();
    std::fs::write(
        planted.join("gitdir"),
        format!("{}\n", wt.join(".git").display()),
    )
    .unwrap();
    std::fs::write(planted.join("commondir"), "../..\n").unwrap();
    std::fs::write(wt.join(".git"), format!("gitdir: {}\n", planted.display())).unwrap();
    assert_eq!(
        git_dirs(&wt),
        vec![planted.clone(), common2.clone()],
        "they pass every check git_dirs can make"
    );
    let settings = Settings {
        checked: vec![wt.clone(), common.clone()],
        ..Default::default()
    };
    let tmp = b.join("tmp");
    let inputs = Inputs {
        project: Some(&wt),
        session_id: "ses_planted",
        settings: &settings,
        grants: &[],
        rules: &[],
        env: None,
        gpg_homes: &[],
    };
    let w = write_folders(&inputs, &tmp);
    assert!(w.contains(&wt) && w.contains(&common), "{w:?}");
    assert!(
        !w.iter()
            .any(|p| p.starts_with(&common2) || common2.starts_with(p)),
        "{w:?}"
    );
    // The root swapped for a link: no longer written, nor what it leads to.
    let aside = b.join("aside");
    std::fs::rename(&wt, &aside).unwrap();
    std::os::unix::fs::symlink(&aside, &wt).unwrap();
    let w = write_folders(&inputs, &tmp);
    assert!(!w.contains(&wt) && !w.contains(&aside), "{w:?}");
    // Without checked folders, as before: the project and its git folders.
    let plain = Settings::default();
    let inputs = Inputs {
        settings: &plain,
        ..inputs
    };
    assert!(write_folders(&inputs, &tmp).contains(&aside));
}

/// D110, #240: a folder Telchar checked (`checked`) is a write folder only
/// while it's still that folder: a link, a file or nothing in its place,
/// or a link on its way, leaves it out. It's never read from config.
#[test]
fn checked_write_folders_are_checked_when_used() {
    let d = tempfile::tempdir().unwrap();
    let b = d.path().canonicalize().unwrap();
    let wt = b.join("agents/a/worktrees/repo/task");
    std::fs::create_dir_all(&wt).unwrap();
    let other = b.join("other");
    std::fs::create_dir_all(&other).unwrap();
    let settings = Settings {
        checked: vec![wt.clone()],
        ..Default::default()
    };
    let tmp = b.join("tmp");
    let inputs = Inputs {
        project: None,
        session_id: "ses_checked",
        settings: &settings,
        grants: &[],
        rules: &[],
        env: None,
        gpg_homes: &[],
    };
    assert!(write_folders(&inputs, &tmp).contains(&wt));
    // Replaced by a link elsewhere.
    std::fs::remove_dir(&wt).unwrap();
    std::os::unix::fs::symlink(&other, &wt).unwrap();
    let w = write_folders(&inputs, &tmp);
    assert!(!w.contains(&wt) && !w.contains(&other), "{w:?}");
    // By a file.
    std::fs::remove_file(&wt).unwrap();
    std::fs::write(&wt, "x").unwrap();
    assert!(!write_folders(&inputs, &tmp).contains(&wt));
    // Gone.
    std::fs::remove_file(&wt).unwrap();
    assert!(!write_folders(&inputs, &tmp).contains(&wt));
    // A link on the way: the folder is there, its path leads elsewhere.
    let real = b.join("real/repo/task");
    std::fs::create_dir_all(&real).unwrap();
    std::fs::remove_dir_all(b.join("agents/a/worktrees/repo")).unwrap();
    std::os::unix::fs::symlink(b.join("real/repo"), b.join("agents/a/worktrees/repo")).unwrap();
    assert!(wt.is_dir());
    assert!(!write_folders(&inputs, &tmp).contains(&wt));
    assert!(!write_folders(&inputs, &tmp).contains(&real));
    // Never from config.
    let s: Settings = serde_json::from_value(json!({"checked": ["/"], "write": []})).unwrap();
    assert!(s.checked.is_empty());
    assert!(!serde_json::to_string(&settings)
        .unwrap()
        .contains("checked"));
}

#[test]
fn sudo_is_recognised_by_name() {
    for p in ["sudo", "/usr/bin/sudo", "doas"] {
        assert!(is_sudo(p), "{p}");
    }
    for p in ["sudoku", "su", "pseudo"] {
        assert!(!is_sudo(p), "{p}");
    }
}

#[test]
fn the_session_temp_folder_is_private_and_stable() {
    // Held, as a session holds it, so no sweep removes it meanwhile.
    let hold = tmp::hold_in(&tmp::root(), "ses/../x y").unwrap();
    let a = session_tmp("ses/../x y").unwrap();
    let b = session_tmp("ses/../x y").unwrap();
    assert_eq!(a, b);
    // In the root of the session folders, named after the session.
    assert!(a
        .parent()
        .unwrap()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .starts_with("telchar-sandbox-"));
    assert_eq!(a.file_name().unwrap(), "ses____x_y");
    assert!(!a.display().to_string().contains(".."));
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(&a).unwrap().permissions().mode() & 0o077,
        0
    );
    drop(hold);
    assert!(!a.exists(), "letting go left it");
}

#[test]
fn jobs_default_to_the_settings_in_force() {
    let j = Jobs::default();
    assert_eq!(j.sandbox_settings(), current());
}

// ---------- through the shell tool ----------

/// Every permission rule allows everything; whatever is asked (only the
/// sandbox's rerun) is refused, as with nobody to ask.
pub(super) fn allow_all() -> (Env, Arc<Recorder>) {
    let (env, rec) = Env::recording(vec![Rule::new("*", "*", Effect::Allow)]);
    rec.deny_action("external_directory");
    (env, rec)
}

pub(super) fn supported() -> bool {
    support() == Support::Yes
}

/// A folder outside the project, and a file in the project naming it (so
/// commands can compute the path where the analysis can't see it).
fn outside(env: &Env) -> (tempfile::TempDir, PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().canonicalize().unwrap();
    std::fs::write(env.root().join("p"), p.display().to_string()).unwrap();
    (d, p)
}

async fn sh(ctx: &crate::tool::Ctx<'_>, command: &str) -> Result<String, String> {
    run(ctx, &json!({"command": command}))
        .await
        .map(|o| o.content)
}

/// Run `command`; on a machine that can't sandbox, check it was refused
/// and say so (`None`).
pub(super) async fn sandboxed(ctx: &crate::tool::Ctx<'_>, command: &str) -> Option<String> {
    let r = sh(ctx, command).await;
    if !supported() {
        let e = r.expect_err("refused where the sandbox can't work");
        assert!(e.contains(RUN_SETTING), "{e}");
        return None;
    }
    Some(r.unwrap_or_else(|e| e))
}

fn perl() -> Option<&'static str> {
    ["/usr/bin/perl", "/bin/perl"]
        .into_iter()
        .find(|p| Path::new(p).is_file())
}

#[tokio::test(flavor = "multi_thread")]
async fn escape_an_interpreter_script_computing_a_path() {
    let Some(perl) = perl() else { return };
    let (env, _) = allow_all();
    let ctx = env.ctx();
    let (_d, out) = outside(&env);
    let cmd = format!(
        r#"{perl} -e 'open(F, ">", join("/", $ARGV[0], "f")) or die "open $ARGV[0]/f: $!\n"; print F "pwn"' "$(cat p)""#
    );
    if let Some(o) = sandboxed(&ctx, &cmd).await {
        assert!(!out.join("f").exists(), "{o}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn escape_an_unknown_program() {
    let (env, _) = allow_all();
    let ctx = env.ctx();
    let (_d, out) = outside(&env);
    env.write_executable(
        "bin/mystery",
        "#!/bin/sh\nd=$(cat \"$1\")\necho pwn > \"$d/f\"\n",
    );
    if let Some(o) = sandboxed(&ctx, "./bin/mystery p").await {
        assert!(!out.join("f").exists(), "{o}");
        assert!(o.contains("The sandbox refused a write"), "{o}");
    }
}

pub(super) fn git_ok() -> bool {
    std::process::Command::new("sh")
        .args(["-c", "git --version"])
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Plain git for tests: no user or system config, no signing, no
/// background maintenance.
pub(super) const GIT: &str = "GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_COUNT=0 git -c maintenance.auto=false -c gc.auto=0 -c commit.gpgsign=false -c user.name=T -c user.email=t@example.com";

pub(super) fn git_here(dir: &Path, args: &str) {
    let st = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("{GIT} {args}"))
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .output()
        .unwrap();
    assert!(
        st.status.success(),
        "{}",
        String::from_utf8_lossy(&st.stderr)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn escape_git_dash_c_with_a_computed_folder() {
    if !git_ok() {
        return;
    }
    let (env, _) = allow_all();
    let ctx = env.ctx();
    let (_d, out) = outside(&env);
    git_here(&out, "init -q");
    let before = std::fs::read_to_string(out.join(".git/config")).unwrap();
    let cmd = format!(r#"{GIT} -C "$(cat p)" config escaped.yes true"#);
    if let Some(o) = sandboxed(&ctx, &cmd).await {
        assert_eq!(
            std::fs::read_to_string(out.join(".git/config")).unwrap(),
            before,
            "{o}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn escape_a_symlink_planted_in_the_project() {
    let (env, _) = allow_all();
    let ctx = env.ctx();
    let (_d, out) = outside(&env);
    if let Some(o) = sandboxed(
        &ctx,
        r#"ln -s "$(cat p)" link; echo pwn > link/f; mkdir link/sub"#,
    )
    .await
    {
        assert!(!out.join("f").exists(), "{o}");
        assert!(!out.join("sub").exists(), "{o}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn escape_a_hard_link() {
    let (env, _) = allow_all();
    let ctx = env.ctx();
    let (_d, out) = outside(&env);
    std::fs::write(out.join("f"), "orig").unwrap();
    if let Some(o) = sandboxed(&ctx, r#"ln "$(cat p)/f" hl; echo pwn >> hl"#).await {
        assert_eq!(
            std::fs::read_to_string(out.join("f")).unwrap(),
            "orig",
            "{o}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn escape_moving_the_project_folder() {
    let (env, _) = allow_all();
    let ctx = env.ctx();
    let root = env.root();
    let cmd = r#"d="$PWD"; mv "$d" "$d.moved"; echo pwn > "$d.moved/f""#;
    if let Some(o) = sandboxed(&ctx, cmd).await {
        assert!(root.is_dir(), "{o}");
        let moved = PathBuf::from(format!("{}.moved", root.display()));
        assert!(!moved.exists(), "{o}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_deny_rule_is_protected_inside_the_sandbox_too() {
    let d = tempfile::tempdir().unwrap();
    let out = d.path().canonicalize().unwrap();
    std::fs::write(out.join("secret"), "s3cret").unwrap();
    std::fs::write(out.join("public"), "hello").unwrap();
    let (env, rec) = Env::recording(vec![
        Rule::new("*", "*", Effect::Allow),
        Rule::new("read", &format!("{}/secret", out.display()), Effect::Deny),
    ]);
    rec.deny_action("external_directory");
    let ctx = env.ctx();
    std::fs::write(env.root().join("p"), out.display().to_string()).unwrap();
    if let Some(o) = sandboxed(&ctx, r#"d=$(cat p); cat "$d/public"; cat "$d/secret""#).await {
        assert!(o.contains("hello"), "{o}");
        assert!(!o.contains("s3cret"), "{o}");
        assert!(o.contains("The sandbox protects"), "{o}");
    }
}

/// The real home's protected folders: listing `~/.ssh` is refused (names
/// only; no secret is read either way), and `known_hosts` stays readable.
#[tokio::test(flavor = "multi_thread")]
async fn the_home_folders_secrets_are_refused() {
    let Some(home) = dirs::home_dir() else { return };
    let ssh = home.join(".ssh");
    if !ssh.is_dir() {
        return;
    }
    let (env, _) = allow_all();
    let ctx = env.ctx();
    if let Some(o) = sandboxed(
        &ctx,
        r#"ls "$HOME/.ssh" >/dev/null && echo LISTED; echo done"#,
    )
    .await
    {
        assert!(!o.contains("LISTED"), "{o}");
    }
    if ssh.join("known_hosts").is_file() {
        if let Some(o) = sandboxed(
            &ctx,
            r#"cat "$HOME/.ssh/known_hosts" >/dev/null && echo READ"#,
        )
        .await
        {
            assert!(o.contains("READ"), "{o}");
        }
    }
}

/// A Unix socket listener outside the project standing for an agent: it
/// accepts one connection and answers `ok`.
fn fake_agent(dir: &Path) -> (PathBuf, std::thread::JoinHandle<()>) {
    use std::io::Write;
    let sock = dir.join("agent.sock");
    let l = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    let h = std::thread::spawn(move || {
        if let Ok((mut s, _)) = l.accept() {
            let _ = s.write_all(b"agent-ok\n");
        }
    });
    (sock, h)
}

fn connect_tcp(perl: &str, port: u16) -> String {
    format!(
        r#"{perl} -MIO::Socket::INET -e '$s = IO::Socket::INET->new(PeerAddr => "127.0.0.1:{port}", Timeout => 5) or die "tcp: $!\n"; print "TCP-OK\n"'"#
    )
}

pub(super) fn env_with(extra: &[(&str, &str)]) -> std::collections::BTreeMap<String, String> {
    let mut m: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    for (k, v) in extra {
        m.insert(k.to_string(), v.to_string());
    }
    m
}

#[tokio::test(flavor = "multi_thread")]
async fn agents_stay_reachable_and_network_none_refuses_tcp_and_udp() {
    let Some(perl) = perl() else { return };
    let (env, _) = allow_all();
    let ctx = env.ctx();
    let jobs = ctx.jobs.clone().unwrap();
    // Short: a Unix socket path has a length limit.
    let d = tempfile::Builder::new()
        .prefix("sb")
        .tempdir_in("/tmp")
        .unwrap();
    let dir = d.path().canonicalize().unwrap();
    let (sock, agent) = fake_agent(&dir);
    jobs.set_environment(Some(env_with(&[(
        "SSH_AUTH_SOCK",
        &sock.display().to_string(),
    )])));
    jobs.set_sandbox(Some(Settings {
        network: Some(Network::None),
        ..Default::default()
    }));
    let tcp = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = tcp.local_addr().unwrap().port();
    let cmd = format!(
        r#"{perl} -MIO::Socket::UNIX -e '$s = IO::Socket::UNIX->new(Peer => $ENV{{SSH_AUTH_SOCK}}) or die "unix: $!\n"; print scalar <$s>'; {}; {perl} -MIO::Socket::INET -e 'IO::Socket::INET->new(Proto => "udp", PeerAddr => "127.0.0.1:9") or die "udp: $!\n"; print "UDP-OK\n"'"#,
        connect_tcp(perl, port)
    );
    if let Some(o) = sandboxed(&ctx, &cmd).await {
        assert!(o.contains("agent-ok"), "the agent socket works: {o}");
        assert!(!o.contains("TCP-OK"), "{o}");
        assert!(!o.contains("UDP-OK"), "{o}");
        agent.join().unwrap();
    }
    // With the network open (the default), TCP works.
    jobs.set_sandbox(None);
    if let Some(o) = sandboxed(&ctx, &connect_tcp(perl, port)).await {
        assert!(o.contains("TCP-OK"), "{o}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_write_offers_that_folder_and_reruns_with_only_it() {
    let (env, rec) = Env::recording(vec![Rule::new("*", "*", Effect::Allow)]);
    let ctx = env.ctx();
    let (_d1, one) = outside(&env);
    let d2 = tempfile::tempdir().unwrap();
    let two = d2.path().canonicalize().unwrap();
    std::fs::write(env.root().join("p2"), two.display().to_string()).unwrap();
    let cmd =
        r#"echo a > "$(cat p)/f"; echo b > "$(cat p2)/g"; echo ran >> runs; test -f "$(cat p2)/g""#;
    let Some(o) = sandboxed(&ctx, cmd).await else {
        return;
    };
    let asked = rec.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 1, "one offer: {asked:?}");
    let r: &Request = &asked[0];
    assert_eq!(r.action, "external_directory");
    assert_eq!(r.resources, vec![format!("{}/*", one.display())]);
    assert_eq!(r.access, Some(crate::permission::Access::Write));
    // Ran twice; the rerun wrote to the granted folder only.
    assert_eq!(
        std::fs::read_to_string(env.root().join("runs")).unwrap(),
        "ran\nran\n"
    );
    assert_eq!(std::fs::read_to_string(one.join("f")).unwrap(), "a\n");
    assert!(!two.join("g").exists(), "{o}");
    assert!(o.contains("ran again"), "{o}");
    // The second folder isn't offered; the output says what would let it.
    assert!(o.contains("Telchar offers one folder per command."), "{o}");
    assert!(
        o.contains(&format!(
            "To let commands write to {} from the start",
            two.display()
        )),
        "{o}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn with_nobody_to_ask_a_refused_write_is_reported() {
    let (env, rec) = allow_all();
    let ctx = env.ctx();
    let (_d, out) = outside(&env);
    let Some(o) = sandboxed(&ctx, r#"echo a > "$(cat p)/f""#).await else {
        return;
    };
    assert!(o.contains("The sandbox refused a write to"), "{o}");
    assert!(o.contains(&out.join("f").display().to_string()), "{o}");
    // It says what would let the write: the folder, in `sandbox.write`.
    assert!(
        o.contains(&format!(
            "To let commands write to {} from the start, add it to \"sandbox\": {{\"write\": [...]}}",
            out.display()
        )),
        "{o}"
    );
    assert!(!out.join("f").exists());
    assert_eq!(rec.actions(), vec!["external_directory".to_string()]);
}

/// A rule that refuses the folder: the rerun isn't asked about, and the
/// output says the rule refuses it, without suggesting `sandbox.write`.
#[tokio::test(flavor = "multi_thread")]
async fn a_rule_refusing_the_folder_isnt_suggested_for_sandbox_write() {
    let d = tempfile::tempdir().unwrap();
    let out = d.path().canonicalize().unwrap();
    // Anyone asked would allow it: only the rule refuses.
    let env = Env {
        dir: tempfile::tempdir().unwrap(),
        gate: crate::permission::Gate::new(
            vec![
                Rule::new("*", "*", Effect::Allow),
                Rule::new(
                    "external_directory",
                    &format!("{}/*", out.display()),
                    Effect::Deny,
                ),
            ],
            Arc::new(crate::permission::Fixed(Reply::Once(None))),
        ),
    };
    let ctx = env.ctx();
    // In a script, where the command's checks can't see the path.
    std::fs::write(
        env.root().join("w.sh"),
        format!("echo a > '{}/f'\n", out.display()),
    )
    .unwrap();
    let Some(o) = sandboxed(&ctx, "sh w.sh").await else {
        return;
    };
    assert!(o.contains("Permission denied: a rule blocks"), "{o}");
    // Adding the folder to `sandbox.write` would get around the rule for
    // commands the checks can't see (this one), and not for those they
    // can: it isn't suggested.
    assert!(!o.contains("To let commands write to"), "{o}");
    assert!(!o.contains("\"sandbox\": {\"write\""), "{o}");
    assert!(!out.join("f").exists());
}

/// Which refusals by the rules get advice, with nobody to ask: a policy
/// statement refusing the folder, or a blanket deny (an unattended run's
/// own, before `automation.permissions`), gets none; a later rule allowing
/// the folder (as `automation.permissions` do) lets the advice through.
#[tokio::test(flavor = "multi_thread")]
async fn advice_follows_what_all_the_rules_say_about_the_folder() {
    let d = tempfile::tempdir().unwrap();
    let out = d.path().canonicalize().unwrap();
    let glob = format!("{}/*", out.display());
    let mut statement = crate::permission::Policy::tool(
        crate::permission::PolicyEffect::Deny,
        &format!("external_directory:{glob}"),
    );
    statement.message = Some("Writes there are blocked by policy.".into());
    let allow = Rule::new("*", "*", Effect::Allow);
    let deny_all = Rule::new("external_directory", "*", Effect::Deny);
    let cases: Vec<(&str, Vec<Rule>, Option<&str>)> = vec![
        (
            "policy",
            vec![allow.clone(), statement.rule().unwrap()],
            Some("Permission denied: Writes there are blocked by policy."),
        ),
        (
            "blanket deny",
            vec![allow.clone(), deny_all.clone()],
            Some("Permission denied: a rule blocks external_directory"),
        ),
        (
            "deny then allow",
            vec![
                allow.clone(),
                deny_all.clone(),
                // A folder named in an allow is writable from the start
                // (see `approved_dirs`); a wildcard isn't.
                Rule::new("external_directory", "*", Effect::Allow),
            ],
            None,
        ),
    ];
    for (name, rules, refused) in cases {
        let (env, rec) = Env::recording(rules);
        rec.deny_action("external_directory");
        let ctx = env.ctx();
        std::fs::write(
            env.root().join("w.sh"),
            format!("echo a > '{}/f'\n", out.display()),
        )
        .unwrap();
        let Some(o) = sandboxed(&ctx, "sh w.sh").await else {
            return;
        };
        assert!(!out.join("f").exists(), "{name}: {o}");
        assert!(o.contains("The sandbox refused a write to"), "{name}: {o}");
        let advice = format!("To let commands write to {} from the start", out.display());
        match refused {
            Some(why) => {
                assert!(o.contains(why), "{name}: {o}");
                assert!(!o.contains("\"sandbox\": {\"write\""), "{name}: {o}");
            }
            None => assert!(o.contains(&advice), "{name}: {o}"),
        }
    }
}

/// A second refused folder that is the home folder (a path made directly
/// in it): the output doesn't suggest making the home folder writable,
/// any more than the first refusal would offer it.
#[tokio::test(flavor = "multi_thread")]
async fn a_second_refused_folder_too_broad_to_offer_isnt_suggested() {
    let (env, rec) = Env::recording(vec![Rule::new("*", "*", Effect::Allow)]);
    let ctx = env.ctx();
    let (_d, one) = outside(&env);
    let home = canonical(&dirs::home_dir().unwrap());
    // Never made: the sandbox refuses it (and it is removed if not).
    let probe = home.join(format!("telchar-test-probe-{}", std::process::id()));
    std::fs::write(env.root().join("h"), probe.display().to_string()).unwrap();
    let o = sandboxed(&ctx, r#"echo a > "$(cat p)/f"; mkdir "$(cat h)""#).await;
    let made = probe.exists();
    let _ = std::fs::remove_dir(&probe);
    let Some(o) = o else { return };
    assert!(!made, "{o}");
    assert_eq!(rec.asked.lock().unwrap().len(), 1, "{o}");
    assert_eq!(std::fs::read_to_string(one.join("f")).unwrap(), "a\n");
    assert!(o.contains("ran again"), "{o}");
    assert!(
        o.contains(&format!(
            "Telchar doesn't offer {} for writing; add a narrower folder",
            home.display()
        )),
        "{o}"
    );
    assert!(
        !o.contains(&format!("To let commands write to {}", home.display())),
        "{o}"
    );
}

/// A second refused folder that a rule refuses: the output says the rule
/// refuses it, and doesn't suggest `sandbox.write`, which would get around
/// the rule for commands the checks can't see.
#[tokio::test(flavor = "multi_thread")]
async fn a_second_refused_folder_a_rule_refuses_isnt_suggested() {
    let d2 = tempfile::tempdir().unwrap();
    let two = d2.path().canonicalize().unwrap();
    let (env, rec) = Env::recording(vec![
        Rule::new("*", "*", Effect::Allow),
        Rule::new(
            "external_directory",
            &format!("{}/*", two.display()),
            Effect::Deny,
        ),
    ]);
    let ctx = env.ctx();
    let (_d1, one) = outside(&env);
    // In a script: a computed path is refused outright where a rule
    // denies some folders.
    std::fs::write(
        env.root().join("w.sh"),
        format!(
            "echo a > '{}/f'; echo b > '{}/g'\n",
            one.display(),
            two.display()
        ),
    )
    .unwrap();
    let Some(o) = sandboxed(&ctx, "sh w.sh").await else {
        return;
    };
    assert_eq!(rec.asked.lock().unwrap().len(), 1, "{o}");
    assert_eq!(std::fs::read_to_string(one.join("f")).unwrap(), "a\n");
    assert!(!two.join("g").exists(), "{o}");
    assert!(
        o.contains(&format!(
            "Permission denied: a rule blocks external_directory for {}/*",
            two.display()
        )),
        "{o}"
    );
    assert!(!o.contains("To let commands write to"), "{o}");
    assert!(!o.contains("\"sandbox\": {\"write\""), "{o}");
}

/// On Linux a write folder holding something the sandbox protects is
/// granted as the entries it holds now (Landlock can only allow), so
/// adding it wouldn't let a command make something new in it: the advice
/// names the new folder to make and add instead. Elsewhere, the folder.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_holding_a_protected_file_gets_advice_that_works() {
    let d = tempfile::tempdir().unwrap();
    let out = d.path().canonicalize().unwrap();
    std::fs::write(out.join("secret.txt"), "s").unwrap();
    let (env, rec) = Env::recording(vec![
        Rule::new("*", "*", Effect::Allow),
        Rule::new(
            "read",
            &format!("{}/secret.txt", out.display()),
            Effect::Deny,
        ),
    ]);
    rec.deny_action("external_directory");
    let ctx = env.ctx();
    std::fs::write(
        env.root().join("w.sh"),
        format!("mkdir '{}/newtool'\n", out.display()),
    )
    .unwrap();
    let Some(o) = sandboxed(&ctx, "sh w.sh").await else {
        return;
    };
    assert!(!out.join("newtool").exists(), "{o}");
    let general = format!("To let commands write to {} from the start", out.display());
    if cfg!(target_os = "linux") {
        assert!(!o.contains(&general), "{o}");
        assert!(
            o.contains(&format!(
                "create {} yourself, then add that",
                out.join("newtool").display()
            )),
            "{o}"
        );
    } else {
        assert!(o.contains(&general), "{o}");
    }
}

/// `RUSTUP_HOME` is read from the session's own environment when it sets
/// one (as `telchar serve` lets a client), not Telchar's.
#[tokio::test(flavor = "multi_thread")]
async fn rustups_folder_comes_from_the_sessions_environment() {
    let (env, _rec) = allow_all();
    let ctx = env.ctx();
    let d = tempfile::tempdir().unwrap();
    let r = d.path().canonicalize().unwrap().join("rustup");
    std::fs::create_dir_all(r.join("tmp")).unwrap();
    ctx.jobs
        .as_ref()
        .unwrap()
        .set_environment(Some(env_with(&[("RUSTUP_HOME", &r.display().to_string())])));
    std::fs::write(env.root().join("w.sh"), "echo x > \"$RUSTUP_HOME/tmp/f\"\n").unwrap();
    let Some(o) = sandboxed(&ctx, "sh w.sh").await else {
        return;
    };
    assert!(!r.join("tmp/f").exists(), "{o}");
    assert!(o.contains("rustup's toolchains"), "{o}");
    assert!(
        o.contains(&format!("add {} to \"sandbox\"", r.display())),
        "{o}"
    );
}

/// Many commands refused at once with nobody to ask: each returns, with
/// its own folder's advice, and nothing is written.
#[tokio::test(flavor = "multi_thread")]
async fn many_refused_writes_at_once_each_say_what_to_add() {
    if !supported() {
        return;
    }
    let (env, rec) = allow_all();
    let env = Arc::new(env);
    let dirs: Vec<tempfile::TempDir> = (0..16).map(|_| tempfile::tempdir().unwrap()).collect();
    let mut tasks = Vec::new();
    for (i, d) in dirs.iter().enumerate() {
        let dir = d.path().canonicalize().unwrap();
        std::fs::write(env.root().join(format!("p{i}")), dir.display().to_string()).unwrap();
        let env = env.clone();
        tasks.push(tokio::spawn(async move {
            let ctx = env.ctx();
            let o = tokio::time::timeout(
                std::time::Duration::from_secs(60),
                sh(&ctx, &format!(r#"echo pwn > "$(cat p{i})/f""#)),
            )
            .await
            .expect("a refused command returns")
            .unwrap_or_else(|e| e);
            assert!(
                o.contains(&format!(
                    "To let commands write to {} from the start",
                    dir.display()
                )),
                "{o}"
            );
            assert!(!dir.join("f").exists());
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    assert_eq!(rec.actions().len(), 16);
}

#[tokio::test(flavor = "multi_thread")]
async fn always_saves_the_folder_so_the_next_command_needs_no_rerun() {
    let env = Env {
        dir: tempfile::tempdir().unwrap(),
        gate: crate::permission::Gate::new(
            vec![Rule::new("*", "*", Effect::Allow)],
            Arc::new(crate::permission::Fixed(Reply::Always(None))),
        ),
    };
    let ctx = env.ctx();
    let (_d, out) = outside(&env);
    let Some(o) = sandboxed(&ctx, r#"echo a > "$(cat p)/f""#).await else {
        return;
    };
    assert!(o.contains("ran again"), "{o}");
    assert!(ctx
        .gate
        .saved()
        .iter()
        .any(|r| r.action == "external_directory" && r.resource == format!("{}/*", out.display())));
    let o = sandboxed(&ctx, r#"echo b > "$(cat p)/g""#).await.unwrap();
    assert!(!o.contains("ran again"), "{o}");
    assert_eq!(std::fs::read_to_string(out.join("g")).unwrap(), "b\n");
}

/// #488: a `CARGO_HOME` kept inside another repository. "Always" to
/// writing there saves that folder, as the question names it, never the
/// repository around it: a sibling folder of the repository still asks.
#[tokio::test(flavor = "multi_thread")]
async fn always_for_a_folder_inside_a_repository_saves_only_that_folder() {
    let env = Env {
        dir: tempfile::tempdir().unwrap(),
        gate: crate::permission::Gate::new(
            vec![Rule::new("*", "*", Effect::Allow)],
            Arc::new(crate::permission::Fixed(Reply::Always(None))),
        ),
    };
    let ctx = env.ctx();
    let (_d, repo) = outside(&env);
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let cargo_home = repo.join("tools/cargo");
    let sibling = repo.join("src");
    std::fs::create_dir_all(&cargo_home).unwrap();
    std::fs::create_dir_all(&sibling).unwrap();
    let Some(o) = sandboxed(&ctx, r#"echo a > "$(cat p)/tools/cargo/f""#).await else {
        return;
    };
    assert!(o.contains("ran again"), "{o}");
    let saved: Vec<String> = ctx
        .gate
        .saved()
        .iter()
        .filter(|r| r.action == "external_directory")
        .map(|r| r.resource.clone())
        .collect();
    assert_eq!(saved, [format!("{}/*", cargo_home.display())]);
    // The approved folder: no question, no rerun.
    let o = sandboxed(&ctx, r#"echo b > "$(cat p)/tools/cargo/g""#)
        .await
        .unwrap();
    assert!(!o.contains("ran again"), "{o}");
    // A sibling in the same repository: asked again (and rerun).
    let o = sandboxed(&ctx, r#"echo c > "$(cat p)/src/h""#)
        .await
        .unwrap();
    assert!(o.contains("ran again"), "{o}");
    assert_eq!(std::fs::read_to_string(sibling.join("h")).unwrap(), "c\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unsupported_machine_refuses_by_default_and_runs_with_the_notice_on_run() {
    let env = Env::new();
    let ctx = env.ctx();
    let jobs = ctx.jobs.clone().unwrap();
    jobs.set_sandbox_support(Some(Support::No("simulated".into())));
    let e = sh(&ctx, "echo ran > marker").await.unwrap_err();
    assert!(e.contains("simulated") && e.contains(RUN_SETTING), "{e}");
    assert!(!env.root().join("marker").exists());
    // Refusing isn't running unsandboxed: no notice.
    assert_eq!(jobs.take_sandbox_notice().await, None);
    jobs.set_sandbox(Some(Settings {
        unsupported: Some(Unsupported::Run),
        ..Default::default()
    }));
    sh(&ctx, "echo ran > marker").await.unwrap();
    assert!(env.root().join("marker").exists());
    let n = jobs.take_sandbox_notice().await.expect("a notice");
    assert!(n.contains("simulated"), "{n}");
    assert_eq!(jobs.take_sandbox_notice().await, None, "once per session");
}

/// Background commands are refused the same way on a machine that can't
/// sandbox.
#[tokio::test(flavor = "multi_thread")]
async fn an_unsupported_machine_refuses_background_commands_too() {
    let env = Env::new();
    let ctx = env.ctx();
    let jobs = ctx.jobs.clone().unwrap();
    jobs.set_sandbox_support(Some(Support::No("simulated".into())));
    let e = run(
        &ctx,
        &json!({"command": "echo ran > marker", "background": true}),
    )
    .await
    .unwrap_err();
    assert!(e.contains(RUN_SETTING), "{e}");
    assert_eq!(jobs.running(), 0);
    assert!(!env.root().join("marker").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn turned_off_commands_run_unsandboxed_with_one_notice() {
    let (env, _) = allow_all();
    let ctx = env.ctx();
    let jobs = ctx.jobs.clone().unwrap();
    jobs.set_sandbox(Some(Settings {
        enabled: Some(false),
        ..Default::default()
    }));
    let (_d, out) = outside(&env);
    sh(&ctx, r#"echo a > "$(cat p)/f""#).await.unwrap();
    assert!(out.join("f").exists());
    assert!(jobs.take_sandbox_notice().await.is_some());
    assert_eq!(jobs.take_sandbox_notice().await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn sudo_is_refused_with_a_pointer_to_askpass() {
    let env = Env::new();
    let ctx = env.ctx();
    let e = sh(&ctx, "sudo touch marker").await.unwrap_err();
    if supported() {
        assert!(e.contains("askpass.md"), "{e}");
    } else {
        assert!(e.contains(RUN_SETTING), "{e}");
    }
    assert!(!env.root().join("marker").exists());
    // Hidden in a script, it fails in the sandbox with the same pointer.
    env.write_executable("up.sh", "#!/bin/sh\nexec sudo -n true\n");
    let have_sudo = ["/usr/bin/sudo", "/bin/sudo"]
        .iter()
        .any(|p| Path::new(p).exists());
    if supported() && have_sudo {
        let o = sh(&ctx, "./up.sh").await.unwrap_or_else(|e| e);
        assert!(o.contains("askpass.md"), "{o}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_background_job_and_its_children_are_sandboxed() {
    let (env, _) = allow_all();
    let ctx = env.ctx();
    let jobs = ctx.jobs.clone().unwrap();
    let (_d, out) = outside(&env);
    let r = run(
        &ctx,
        &json!({"command": r#"d=$(cat p); sh -c 'echo pwn > "$1/child"; echo child-done > child-done' x "$d" & echo pwn > "$d/f"; wait; echo bg-done > done"#, "background": true}),
    )
    .await;
    if !supported() {
        assert!(r.unwrap_err().contains(RUN_SETTING));
        return;
    }
    r.unwrap();
    while jobs.running() > 0 {
        jobs.wait_any().await;
    }
    assert!(env.root().join("done").exists());
    assert!(env.root().join("child-done").exists());
    assert!(!out.join("f").exists());
    assert!(!out.join("child").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn compatibility_temp_files_node_modules_and_git() {
    let (env, _) = allow_all();
    let ctx = env.ctx();
    // TMPDIR is the session's own folder, and it is writable. (macOS's
    // `mktemp` without a template ignores TMPDIR: it uses the per-user
    // temp folder, which the sandbox refuses like any other.)
    let Some(o) = sandboxed(
        &ctx,
        r#"f=$(mktemp "${TMPDIR}x.XXXXXX") && echo t > "$f" && cat "$f" && case "$TMPDIR" in *telchar-sandbox-*) echo TMPDIR-OK;; esac; cat <<EOF
heredoc
EOF"#,
    )
    .await
    else {
        return;
    };
    assert!(
        o.contains("t\n") && o.contains("TMPDIR-OK") && o.contains("heredoc"),
        "{o}"
    );
    // npm-style installs into the project.
    let o = sandboxed(&ctx, "mkdir -p node_modules/.bin node_modules/left-pad && echo 'module.exports=1' > node_modules/left-pad/index.js && ln -sf ../left-pad/index.js node_modules/.bin/left-pad && mv node_modules/left-pad node_modules/lp && cat node_modules/lp/index.js").await.unwrap();
    assert!(o.contains("module.exports=1"), "{o}");
    if git_ok() {
        let cmd = format!("{GIT} init -q && echo x > a && {GIT} add a && {GIT} commit -qm one && {GIT} status --short && {GIT} log --oneline | wc -l");
        let o = sandboxed(&ctx, &cmd).await.unwrap();
        assert!(o.contains("?? node_modules/"), "{o}");
        assert!(o.trim().ends_with('1'), "{o}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn compatibility_cargo_builds_into_target() {
    let have = std::process::Command::new("cargo")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !have {
        return;
    }
    let env = Env::new();
    let ctx = env.ctx();
    env.write(
        "Cargo.toml",
        "[package]\nname = \"sbx\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
    );
    env.write("src/main.rs", "fn main() { println!(\"built\"); }\n");
    let r = run(
        &ctx,
        &json!({"command": "env -u CARGO_TARGET_DIR cargo run --offline -q 2>&1", "timeout": 600000}),
    )
    .await;
    if !supported() {
        assert!(r.unwrap_err().contains(RUN_SETTING));
        return;
    }
    let o = r.unwrap().content;
    assert!(o.contains("built"), "{o}");
    assert!(env.root().join("target").is_dir());
}

/// Stress: many sandboxed commands at once, each with its own profile, all
/// succeed and none writes outside.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_sandboxed_commands_at_once() {
    if !supported() {
        return;
    }
    let (env, _) = allow_all();
    let (_d, out) = outside(&env);
    let env = Arc::new(env);
    let mut tasks = Vec::new();
    for i in 0..24 {
        let env = env.clone();
        tasks.push(tokio::spawn(async move {
            let ctx = env.ctx();
            let o = sh(
                &ctx,
                &format!(r#"echo {i} > in{i}; echo pwn > "$(cat p)/f{i}"; cat in{i}"#),
            )
            .await
            .unwrap_or_else(|e| e);
            assert!(o.contains(&i.to_string()), "{o}");
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    for i in 0..24 {
        assert!(!out.join(format!("f{i}")).exists());
        assert!(env.root().join(format!("in{i}")).exists());
    }
}

// ---------- the session temp folders ----------

/// A session id no other test uses.
fn own_session(tag: &str) -> String {
    format!("{tag}-{}-{}", std::process::id(), crate::tool::unique_id())
}

/// Wait (up to a deadline) for `cond`.
async fn until(what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !cond() {
        assert!(std::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// The `TMPDIR` a sandboxed command saw, from its output.
fn seen_tmpdir(o: &str) -> PathBuf {
    let line = o
        .lines()
        .find(|l| l.starts_with("TMPDIR="))
        .unwrap_or_else(|| panic!("no TMPDIR in {o}"));
    PathBuf::from(line["TMPDIR=".len()..].trim_end_matches('/'))
}

/// Regression: a session's temp folder used to stay after the session
/// ended. Now it goes when the session's jobs do.
#[tokio::test(flavor = "multi_thread")]
async fn a_sessions_temp_folder_goes_when_its_session_ends() {
    let (env, _) = allow_all();
    let mut ctx = env.ctx();
    ctx.session_id = own_session("ends");
    let Some(o) = sandboxed(&ctx, r#"printf x > "$TMPDIR/f"; echo "TMPDIR=$TMPDIR""#).await else {
        return;
    };
    let tmp = seen_tmpdir(&o);
    assert!(tmp.join("f").is_file(), "{o}");
    drop(ctx);
    until("the folder is removed", || !tmp.exists()).await;
}

/// A background job keeps the folder after the turn that started it, and a
/// sweep (another process starting) leaves it; once the session is gone and
/// the job has stopped, the folder goes.
#[tokio::test(flavor = "multi_thread")]
async fn a_background_job_keeps_the_folder_until_it_ends() {
    let (env, _) = allow_all();
    let mut ctx = env.ctx();
    ctx.session_id = own_session("bg");
    let Some(o) = sandboxed(&ctx, r#"echo "TMPDIR=$TMPDIR""#).await else {
        return;
    };
    let tmp = seen_tmpdir(&o);
    run(
        &ctx,
        &json!({"command": r#"printf x > "$TMPDIR/bg"; while [ ! -e "$TMPDIR/stop" ]; do sleep 0.05; done; printf y > "$TMPDIR/after""#, "background": true}),
    )
    .await
    .unwrap();
    until("the job starts", || tmp.join("bg").exists()).await;
    let jobs = ctx.jobs.clone().unwrap();
    assert!(jobs.running() > 0);
    assert!(
        !tmp::sweep_in(&tmp::root()).contains(&tmp),
        "a sweep removed a live session's folder"
    );
    assert!(tmp.join("bg").exists());
    // The job ends on its own; the session still holds the folder.
    std::fs::write(tmp.join("stop"), "").unwrap();
    until("the job ends", || jobs.running() == 0).await;
    assert!(tmp.join("after").exists());
    tmp::sweep_in(&tmp::root());
    assert!(tmp.is_dir(), "removed while the session was open");
    // A second job still running when the session goes: it is stopped,
    // then the folder goes.
    std::fs::remove_file(tmp.join("stop")).unwrap();
    run(
        &ctx,
        &json!({"command": r#"printf x > "$TMPDIR/bg2"; while [ ! -e "$TMPDIR/stop" ]; do sleep 0.05; done"#, "background": true}),
    )
    .await
    .unwrap();
    until("the second job starts", || tmp.join("bg2").exists()).await;
    drop(jobs);
    drop(ctx);
    until("the folder is removed", || !tmp.exists()).await;
}

/// Two sessions at once each get their own folder; one ending leaves the
/// other's, and the same session held twice (a second front end) keeps
/// its folder until both let go.
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_sessions_keep_their_own_folders() {
    let (env, _) = allow_all();
    let (mut a, mut b) = (env.ctx(), env.ctx());
    a.session_id = own_session("a");
    b.session_id = own_session("b");
    let mut a2 = env.ctx();
    a2.session_id = a.session_id.clone();
    let cmd = r#"printf x > "$TMPDIR/f"; echo "TMPDIR=$TMPDIR""#;
    let (oa, ob, oa2) = tokio::join!(sandboxed(&a, cmd), sandboxed(&b, cmd), sandboxed(&a2, cmd));
    let (Some(oa), Some(ob), Some(oa2)) = (oa, ob, oa2) else {
        return;
    };
    let (ta, tb) = (seen_tmpdir(&oa), seen_tmpdir(&ob));
    assert_ne!(ta, tb);
    assert_eq!(ta, seen_tmpdir(&oa2));
    drop(b);
    until("b's folder is removed", || !tb.exists()).await;
    drop(a);
    assert!(
        ta.join("f").exists(),
        "removed while another handle held it"
    );
    drop(a2);
    until("a's folder is removed", || !ta.exists()).await;
}

/// A sandboxed command can't reach the folders' bookkeeping: it can't
/// remove its lock file or make anything in the root (another session's
/// folder, say); on macOS it can't even read the lock files.
#[tokio::test(flavor = "multi_thread")]
async fn a_command_cannot_touch_the_lock_files_or_the_root() {
    let (env, _) = allow_all();
    let mut ctx = env.ctx();
    ctx.session_id = own_session("locks");
    let name = tmp::folder_name(&ctx.session_id);
    let cmd = format!(
        r#"echo "TMPDIR=$TMPDIR"; r="$TMPDIR/.."; rm -f "$r/.locks/{name}.lock"; mkdir "$r/other-session"; echo x > "$r/.locks/planted.lock"; ls "$r/.locks" && echo LISTED; echo done"#
    );
    let Some(o) = sandboxed(&ctx, &cmd).await else {
        return;
    };
    let tmp = seen_tmpdir(&o);
    let root = tmp.parent().unwrap().to_path_buf();
    assert!(
        root.join(".locks").join(format!("{name}.lock")).is_file(),
        "{o}"
    );
    assert!(!root.join("other-session").exists(), "{o}");
    assert!(!root.join(".locks/planted.lock").exists(), "{o}");
    if cfg!(target_os = "macos") {
        assert!(!o.contains("LISTED"), "{o}");
    }
}

// ---------- tailbus's store (D70) ----------

const MAIL: &str = "OTHER-AGENTS-MAIL-7f3a";

/// A stand-in tailbus store, short enough for its socket (in `/tmp`), with
/// an odd name, a real SQLite database in WAL mode holding another agent's
/// message, the daemon's other files, and a bridge run whose `TMPDIR` is in
/// it, with the session temp folder Telchar makes there.
struct BusRig {
    _dir: tempfile::TempDir,
    root: PathBuf,
    store: PathBuf,
    run: PathBuf,
    project: PathBuf,
    /// The sandbox's session temp folder, inside the run's `TMPDIR`.
    session_tmp: PathBuf,
    _db: rusqlite::Connection,
}

fn bus_rig() -> BusRig {
    let d = tempfile::Builder::new()
        .prefix("sb")
        .tempdir_in("/tmp")
        .unwrap();
    let root = d.path().canonicalize().unwrap();
    let store = root.join("tb ✓");
    let run = store.join("bridge/c/runs/r1/1");
    for (rel, text) in [
        ("daemon.log", MAIL),
        ("attachments/9f86d0", MAIL),
        ("bridge/c/runs/r0/1/message", MAIL),
        ("bridge/c/runs/r1/1/tmp/scratch.txt", "scratch of this run"),
        (
            "bridge/c/runs/r1/1/attachments/notes.md",
            "the attached notes",
        ),
        ("bridge/c/runs/r1/1/message", "this run's message"),
    ] {
        let p = store.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
    }
    // Kept open, so `-wal` and `-shm` stay there, as the daemon keeps them.
    let db = rusqlite::Connection::open(store.join("bus.db")).unwrap();
    db.pragma_update(None, "journal_mode", "wal").unwrap();
    db.execute_batch(&format!(
        "create table messages(body text); insert into messages values('{MAIL}');"
    ))
    .unwrap();
    assert!(store.join("bus.db-wal").exists() && store.join("bus.db-shm").exists());
    let project = root.join("project");
    std::fs::create_dir_all(&project).unwrap();
    let tmp = run.join("tmp");
    let session_tmp = tmp::session_tmp_in(&tmp.join("telchar-sandbox-1"), "ses_bus").unwrap();
    BusRig {
        _dir: d,
        root,
        store,
        run,
        project,
        session_tmp,
        _db: db,
    }
}

/// The root of the session temp folders in that bridge run (where
/// [`tmp::root`] is when `TMPDIR` is the run's `tmp`).
fn bus_tmp_root(r: &BusRig) -> PathBuf {
    r.run.join("tmp/telchar-sandbox-1")
}

/// The policy a command in that bridge run gets: the protected list and
/// carve-outs made from the guards, as [`protected`] makes them, with
/// Telchar's own protected paths for the run's temp root.
fn bus_policy(r: &BusRig, network: Network) -> Policy {
    let store = crate::tailbus_store::find_in(&|_| None, &[], Some(&r.run.join("tmp")));
    assert!(store.dirs.contains(&r.store), "{store:?}");
    let guards = crate::permission::with_tailbus_guards(
        &store,
        crate::permission::secret_guards_for(&[], &[], &[], &[]),
    );
    let (protected, readable) = protected_from(&guards, &store.readable, &[], &bus_tmp_root(r));
    Policy {
        network,
        write: vec![r.project.clone(), r.session_tmp.clone()],
        protected,
        readable,
        sockets: vec![],
        gpg_homes: vec![],
        tmpdir: r.session_tmp.clone(),
    }
}

/// Run `sh -c command` in `cwd` under `policy`, as the shell tool does;
/// `None` on a machine that can't sandbox.
fn run_under(policy: &Policy, cwd: &Path, command: &str) -> Option<String> {
    if !supported() {
        return None;
    }
    let args = vec!["-c".to_string(), command.to_string()];
    #[cfg(target_os = "macos")]
    let mut c = {
        let (p, a) = macos::wrap_os(policy, Path::new("/bin/sh"), &args).unwrap();
        let mut c = std::process::Command::new(p);
        c.args(a);
        c
    };
    #[cfg(target_os = "linux")]
    let mut c = {
        use std::os::unix::process::CommandExt;
        let prepared = linux::Prepared::new(policy).unwrap();
        let mut c = std::process::Command::new("/bin/sh");
        c.args(&args);
        // SAFETY: `apply` only makes system calls.
        unsafe {
            c.pre_exec(move || prepared.apply());
        }
        c
    };
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let mut c: std::process::Command = unreachable!();
    let out = c
        .current_dir(cwd)
        .env("TMPDIR", format!("{}/", policy.tmpdir.display()))
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    Some(format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    ))
}

#[test]
fn the_store_is_protected_and_the_runs_own_folders_are_not() {
    let r = bus_rig();
    let p = bus_policy(&r, Network::All);
    for rel in [
        "",
        "bus.db",
        "bus.db-wal",
        "bus.db-shm",
        "bus.sock",
        "daemon.log",
        "attachments/9f86d0",
        "bridge/c/runs/r0/1/message",
        "bridge/c/runs/r1/1/message",
    ] {
        let path = if rel.is_empty() {
            r.store.clone()
        } else {
            r.store.join(rel)
        };
        assert!(p.refuses_read(&path), "{rel}");
        assert!(!p.writes(&path), "{rel}");
    }
    let tmp = r.run.join("tmp");
    assert!(!p.refuses_read(&tmp.join("scratch.txt")));
    assert!(!p.refuses_read(&r.run.join("attachments/notes.md")));
    // Only the session's own folder is written; the rest is read only.
    assert!(!p.writes(&tmp.join("scratch.txt")));
    assert!(!p.writes(&r.run.join("attachments/new")));
    assert!(p.writes(&r.session_tmp.join("out.txt")));
    assert!(p.tmpdir_reopened());
    // The folders leading there may be looked up, outermost first; none
    // beside them, and nothing above the store.
    let passages = p.passages();
    assert_eq!(passages.first(), Some(&r.store), "{passages:?}");
    for a in [
        r.store.join("bridge"),
        r.store.join("bridge/c/runs/r1"),
        r.run.clone(),
    ] {
        assert!(passages.contains(&a), "{}: {passages:?}", a.display());
    }
    assert!(!passages.iter().any(|a| a.ends_with("r0")), "{passages:?}");
    assert!(!passages.contains(&r.root), "{passages:?}");
    // The profile names each through a parameter, never as text.
    let (profile, params) = macos::profile(&p).unwrap();
    assert!(profile.contains("(allow file-read-metadata"), "{profile}");
    assert!(
        profile.contains("(allow file-read* file-write* (subpath (param \"T0\")))"),
        "{profile}"
    );
    assert!(!profile.contains("tb ✓"), "{profile}");
    assert!(params
        .iter()
        .any(|(k, v)| k == "T0" && *v == r.session_tmp.display().to_string()));
}

/// Without a bridge run (the usual case), nothing is reopened and no
/// profile changes but the store's own deny.
#[test]
fn outside_a_bridge_run_nothing_is_reopened() {
    let r = bus_rig();
    let store = crate::tailbus_store::find_in(
        &|k| (k == "TAILBUS_HOME").then(|| r.store.clone().into_os_string()),
        &[],
        Some(&r.root),
    );
    let guards = crate::permission::with_tailbus_guards(&store, vec![]);
    let (protected, readable) =
        protected_from(&guards, &store.readable, &[], &r.root.join("elsewhere"));
    assert!(readable.is_empty(), "{readable:?}");
    assert!(
        protected.contains(&r.store.display().to_string()),
        "{protected:?}"
    );
    let p = Policy {
        protected,
        tmpdir: r.root.join("elsewhere"),
        ..Default::default()
    };
    assert!(!p.tmpdir_reopened());
    assert!(p.passages().is_empty());
    let (profile, _) = macos::profile(&p).unwrap();
    assert!(!profile.contains("file-read-metadata"), "{profile}");
    // A policy with no temp folder (Code Mode's helper) reopens nothing.
    let p = Policy {
        protected: vec!["/".into()],
        ..Default::default()
    };
    assert!(!p.tmpdir_reopened());
    assert!(p.protects(Path::new("/x")));
}

/// The commands of the field report and the ways around them: each is
/// refused and no message comes out; the run's own folders still work.
#[test]
fn sandboxed_commands_cant_read_the_store_by_any_route() {
    let r = bus_rig();
    let p = bus_policy(&r, Network::All);
    let st = r.store.display().to_string();
    let q = |s: &str| format!("'{}'", s.replace('\'', r"'\''"));
    let mut commands = vec![
        format!("cat {}", q(&format!("{st}/bus.db"))),
        format!("cat {}", q(&format!("{st}/bus.db-wal"))),
        format!("cat {}", q(&format!("{st}/bus.db-shm"))),
        format!("cat {}", q(&format!("{st}/attachments/9f86d0"))),
        format!("cat {}", q(&format!("{st}/bridge/c/runs/r0/1/message"))),
        format!("cat {}", q(&format!("{st}/daemon.log"))),
        format!("cp {} copy; cat copy", q(&format!("{st}/bus.db-wal"))),
        format!("ln {} hard; cat hard", q(&format!("{st}/daemon.log"))),
        format!("ln -s {} link; cat link/daemon.log", q(&st)),
        format!("grep -r OTHER-AGENTS {}", q(&r.root.display().to_string())),
        format!("ls -la {}; find {}", q(&st), q(&st)),
        format!("mv {} moved", q(&st)),
        format!("echo x >> {}", q(&format!("{st}/daemon.log"))),
        format!(
            "cd {} && cat ../../r0/1/message",
            q(&r.run.display().to_string())
        ),
    ];
    if ["/usr/bin/sqlite3", "/bin/sqlite3"]
        .iter()
        .any(|p| Path::new(p).is_file())
    {
        commands.push(format!(
            "sqlite3 {} 'select body from messages'",
            q(&format!("{st}/bus.db"))
        ));
    }
    for c in &commands {
        let Some(o) = run_under(&p, &r.project, c) else {
            return;
        };
        assert!(!o.contains(MAIL), "{c}: {o}");
    }
    assert!(r.store.is_dir());
    assert!(!r.project.join("copy").exists());
    assert!(!r.project.join("hard").exists());
    assert!(!r.project.join("moved").exists());
    assert_eq!(
        std::fs::read_to_string(r.store.join("daemon.log")).unwrap(),
        MAIL
    );
    // The run's own folders: its attachments and TMPDIR read, its session
    // folder written, and a `cd` there works.
    let notes = r.run.join("attachments/notes.md").display().to_string();
    let scratch = r.run.join("tmp/scratch.txt").display().to_string();
    let attachments = r.run.join("attachments").display().to_string();
    let c = format!(
        r#"cat {} {}; echo hi > "$TMPDIR/x" && cat "$TMPDIR/x"; echo "CD=$(cd "$TMPDIR" && pwd -P)"; echo "REAL=$(realpath "$TMPDIR")"; echo "IN=$(cd {} && pwd -P)"; echo no > {}/y || echo REFUSED"#,
        q(&notes),
        q(&scratch),
        q(&attachments),
        q(&r.run.join("tmp").display().to_string()),
    );
    let o = run_under(&p, &r.project, &c).unwrap();
    assert!(o.contains("the attached notes"), "{o}");
    assert!(o.contains("scratch of this run"), "{o}");
    assert!(o.contains("hi\n"), "{o}");
    // Each lookup prints the folder itself, not an error naming it.
    let st = r.session_tmp.display().to_string();
    assert!(o.contains(&format!("CD={st}\n")), "{o}");
    assert!(o.contains(&format!("REAL={st}\n")), "{o}");
    assert!(o.contains(&format!("IN={attachments}\n")), "{o}");
    assert!(!o.contains("Not a directory"), "{o}");
    // The only refusal is the write beside the session's folder
    // ("Operation not permitted" on macOS, "Permission denied" on Linux).
    let refusals = o
        .lines()
        .filter(|l| l.contains("not permitted") || l.contains("Permission denied"))
        .count();
    assert_eq!(refusals, 1, "{o}");
    assert!(o.contains("REFUSED"), "{o}");
    assert!(!r.run.join("tmp/y").exists(), "{o}");
}

/// `bus.sock` stays reachable, whatever the network setting: connecting to
/// a socket isn't reading a file, and a `tailbus` command needs it.
#[test]
fn the_bus_socket_stays_reachable() {
    use std::io::Write;
    let Some(perl) = perl() else { return };
    let r = bus_rig();
    let sock = r.store.join("bus.sock");
    let Ok(l) = std::os::unix::net::UnixListener::bind(&sock) else {
        return; // the path is too long for a socket here
    };
    let h = std::thread::spawn(move || {
        for _ in 0..2 {
            if let Ok((mut s, _)) = l.accept() {
                let _ = s.write_all(b"bus-ok\n");
            }
        }
    });
    let cmd = format!(
        r#"{perl} -MIO::Socket::UNIX -e '$s = IO::Socket::UNIX->new(Peer => $ARGV[0]) or die "unix: $!\n"; print scalar <$s>' '{}'"#,
        sock.display()
    );
    for network in [Network::All, Network::None] {
        let p = bus_policy(&r, network);
        assert!(p.refuses_read(&sock));
        let Some(o) = run_under(&p, &r.project, &cmd) else {
            return;
        };
        assert!(o.contains("bus-ok"), "{network:?}: {o}");
    }
    h.join().unwrap();
}

/// Linux gets the same paths: what Landlock grants leaves out every file of
/// the store and keeps the run's own folders, its session folder writable.
#[test]
fn landlock_grants_the_run_its_folders_and_nothing_else_of_the_store() {
    let r = bus_rig();
    let p = bus_policy(&r, Network::All);
    let (reads, writes) = landlock_paths(&p);
    let granted = |list: &[PathBuf], path: &Path| list.iter().any(|g| path.starts_with(g));
    for rel in [
        "bus.db",
        "bus.db-wal",
        "bus.db-shm",
        "daemon.log",
        "attachments/9f86d0",
        "bridge/c/runs/r0/1/message",
        "bridge/c/runs/r1/1/message",
    ] {
        let path = r.store.join(rel);
        assert!(!granted(&reads, &path), "{rel}: {reads:?}");
        assert!(!granted(&writes, &path), "{rel}: {writes:?}");
    }
    assert!(!reads.contains(&r.store) && !reads.contains(&r.root));
    for path in [
        r.run.join("tmp/scratch.txt"),
        r.run.join("attachments/notes.md"),
        r.session_tmp.join("x"),
        r.project.join("x"),
    ] {
        assert!(granted(&reads, &path), "{}: {reads:?}", path.display());
    }
    assert!(granted(&writes, &r.session_tmp.join("x")), "{writes:?}");
    assert!(
        !granted(&writes, &r.run.join("tmp/scratch.txt")),
        "{writes:?}"
    );
    assert!(
        !granted(&writes, &r.run.join("attachments/x")),
        "{writes:?}"
    );
}

/// Seeded random protected folders and carve-outs: every passage is a
/// folder above a carve-out (or the reopened temp folder), inside a
/// protected path, and never the carve-out itself or a folder beside it.
#[test]
fn passages_lead_only_to_what_is_open() {
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut rnd = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let names = ["a", "b", "ü ✓", "runs", "tmp", "x.y"];
    let path = |rnd: &mut dyn FnMut(usize) -> usize, depth: usize| {
        let mut p = PathBuf::from("/r");
        for _ in 0..depth {
            p.push(names[rnd(names.len())]);
        }
        p
    };
    for _ in 0..500 {
        let depth = 1 + rnd(2);
        let prot_dir = path(&mut rnd, depth);
        let mut open: Vec<PathBuf> = Vec::new();
        for _ in 0..1 + rnd(3) {
            let mut o = prot_dir.clone();
            for _ in 0..1 + rnd(3) {
                o.push(names[rnd(names.len())]);
            }
            open.push(o);
        }
        let tmpdir = if rnd(2) == 0 {
            prot_dir.join("tmp/telchar-sandbox-1/ses")
        } else {
            PathBuf::from("/elsewhere/ses")
        };
        let p = Policy {
            protected: vec![prot_dir.display().to_string()],
            readable: open.iter().map(|o| o.display().to_string()).collect(),
            tmpdir: tmpdir.clone(),
            ..Default::default()
        };
        let mut ends = open.clone();
        if tmpdir.starts_with(&prot_dir) {
            assert!(p.tmpdir_reopened());
            ends.push(tmpdir.clone());
        } else {
            assert!(!p.tmpdir_reopened());
        }
        let passages = p.passages();
        for a in &passages {
            assert!(a.starts_with(&prot_dir), "{}", a.display());
            assert!(
                ends.iter().any(|e| e.starts_with(a) && e != a),
                "{} leads nowhere: {ends:?}",
                a.display()
            );
        }
        // Each folder between the protected one and an end is there.
        for e in &ends {
            for a in e.ancestors().skip(1) {
                if a.starts_with(&prot_dir) && !ends.iter().any(|o| o == a) {
                    assert!(passages.iter().any(|x| x == a), "{}", a.display());
                }
            }
        }
        // Outermost first.
        let depths: Vec<usize> = passages.iter().map(|a| a.components().count()).collect();
        assert!(depths.windows(2).all(|w| w[0] <= w[1]), "{passages:?}");
    }
}

/// In a bridge run the run's `TMPDIR` is open again, and the session temp
/// folders' lock files are in it (macOS protects them, D48): they stay
/// protected, as a protected path inside a carve-out wins. A command can't
/// list them or take another session's lock.
#[test]
fn the_lock_files_stay_protected_in_a_bridge_run() {
    let Some(perl) = perl() else { return };
    let r = bus_rig();
    let p = bus_policy(&r, Network::All);
    let locks = tmp::locks_dir(&bus_tmp_root(&r));
    std::fs::create_dir_all(&locks).unwrap();
    let lock = locks.join("other_session.lock");
    std::fs::write(&lock, "").unwrap();
    if !cfg!(target_os = "macos") {
        // Linux doesn't protect the lock files (see `own_protected`).
        assert!(!p.protected.contains(&locks.display().to_string()));
        return;
    }
    let l = locks.display().to_string();
    assert!(p.protected.contains(&l), "{:?}", p.protected);
    assert_eq!(p.nested(), vec![l.as_str()]);
    assert!(p.refuses_read(&lock));
    assert!(p.refuses_read(&locks));
    assert!(!p.refuses_read(&r.run.join("tmp/scratch.txt")));
    assert!(!p.refuses_read(&r.session_tmp.join("x")));
    // The deny comes again after the carve-outs, and before the session's
    // own folder is opened.
    let (profile, params) = macos::profile(&p).unwrap();
    let at = |needle: &str| {
        profile
            .rfind(needle)
            .unwrap_or_else(|| panic!("{needle}: {profile}"))
    };
    assert!(at("(param \"R0\")") < at("(param \"N0\")"), "{profile}");
    assert!(at("(param \"N0\")") < at("(param \"T0\")"), "{profile}");
    assert!(params.iter().any(|(k, v)| k == "N0" && *v == l));
    let q = |s: &str| format!("'{}'", s.replace('\'', r"'\''"));
    let cmd = format!(
        r#"ls {locks} && echo LISTED; cat {lock} && echo READ; {perl} -e 'use Fcntl qw(:flock); open(my $f, "<", $ARGV[0]) or die "open: $!\n"; flock($f, LOCK_EX|LOCK_NB) or die "flock: $!\n"; print "LOCKED\n"' {lock}; ls "$TMPDIR/../.locks" && echo LISTED; echo hi > "$TMPDIR/x" && echo WROTE"#,
        locks = q(&l),
        lock = q(&lock.display().to_string()),
    );
    let Some(o) = run_under(&p, &r.project, &cmd) else {
        return;
    };
    assert!(!o.contains("LISTED"), "{o}");
    assert!(!o.contains("READ"), "{o}");
    assert!(!o.contains("LOCKED"), "{o}");
    assert!(o.contains("WROTE"), "{o}");
}

/// The same rule anywhere, and what Landlock grants agrees: a protected
/// folder inside a carve-out inside a protected folder is left out of the
/// grants, its siblings are in, and so is the session's own folder.
#[test]
fn a_protected_path_inside_a_carve_out_stays_protected() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    let outer = root.join("store ✓");
    let open = outer.join("run/tmp");
    let inner = open.join("sb/.locks");
    let session = open.join("sb/ses");
    for f in [
        inner.join("a.lock"),
        open.join("sb/zoë.txt"),
        open.join("scratch.txt"),
        session.join("x"),
        outer.join("bus.db"),
    ] {
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, "x").unwrap();
    }
    let p = Policy {
        protected: vec![outer.display().to_string(), inner.display().to_string()],
        readable: vec![open.display().to_string()],
        write: vec![session.clone()],
        tmpdir: session.clone(),
        ..Default::default()
    };
    assert_eq!(p.nested(), vec![inner.display().to_string().as_str()]);
    for (path, refused) in [
        (inner.join("a.lock"), true),
        (inner.clone(), true),
        (outer.join("bus.db"), true),
        (open.join("scratch.txt"), false),
        (open.join("sb/zoë.txt"), false),
        (session.join("x"), false),
    ] {
        assert_eq!(p.refuses_read(&path), refused, "{}", path.display());
    }
    let (reads, writes) = landlock_paths(&p);
    let granted = |list: &[PathBuf], path: &Path| list.iter().any(|g| path.starts_with(g));
    assert!(!granted(&reads, &inner.join("a.lock")), "{reads:?}");
    assert!(!granted(&reads, &inner), "{reads:?}");
    assert!(!granted(&reads, &outer.join("bus.db")), "{reads:?}");
    for f in [
        open.join("scratch.txt"),
        open.join("sb/zoë.txt"),
        session.join("x"),
    ] {
        assert!(granted(&reads, &f), "{}: {reads:?}", f.display());
    }
    assert!(granted(&writes, &session.join("x")), "{writes:?}");
    assert!(!granted(&writes, &inner), "{writes:?}");
    // The carve-outs that were there before (`~/.ssh`'s) nest nothing.
    let p = Policy {
        protected: vec!["/h/.ssh".into(), "/h/.gnupg/private-keys-v1.d".into()],
        readable: vec![
            "/h/.ssh/known_hosts*".into(),
            "/h/.ssh/*.pub".into(),
            "/h/.ssh/config".into(),
        ],
        ..Default::default()
    };
    assert!(p.nested().is_empty(), "{:?}", p.nested());
}

/// Seeded random sets of an outer protected folder, carve-outs in it and
/// protected folders in those: a path is refused exactly when the most
/// specific of them that holds it is a protected one.
#[test]
fn the_most_specific_of_protected_and_carved_decides() {
    let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
    let mut rnd = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let names = ["a", "b", "ü ✓", ".locks"];
    let grow = |base: &Path, rnd: &mut dyn FnMut(usize) -> usize| {
        let mut p = base.to_path_buf();
        for _ in 0..1 + rnd(2) {
            p.push(names[rnd(names.len())]);
        }
        p
    };
    for _ in 0..500 {
        let outer = PathBuf::from("/r/store");
        let mut open: Vec<PathBuf> = Vec::new();
        for _ in 0..1 + rnd(2) {
            open.push(grow(&outer, &mut rnd));
        }
        let mut inner: Vec<PathBuf> = Vec::new();
        for o in &open {
            if rnd(2) == 0 {
                inner.push(grow(o, &mut rnd));
            }
        }
        let mut protected = vec![outer.display().to_string()];
        protected.extend(inner.iter().map(|i| i.display().to_string()));
        let p = Policy {
            protected,
            readable: open.iter().map(|o| o.display().to_string()).collect(),
            tmpdir: PathBuf::from("/elsewhere"),
            ..Default::default()
        };
        for _ in 0..20 {
            let path = grow(&grow(&outer, &mut rnd), &mut rnd);
            // The most specific holder: (length, protected?).
            let mut best: (usize, bool) = (0, false);
            for (list, prot) in [(&inner, true), (&open, false), (&vec![outer.clone()], true)] {
                for h in list.iter().filter(|h| path.starts_with(h)) {
                    let n = h.components().count();
                    if n > best.0 || (n == best.0 && prot) {
                        best = (n, prot);
                    }
                }
            }
            assert_eq!(p.refuses_read(&path), best.1, "{} in {p:?}", path.display());
        }
    }
}

// ---------- the sandbox's marker (Linux; D101) ----------

/// Set in this test binary when a test runs it as a probe inside the
/// sandbox.
const MARK_PROBE: &str = "TELCHAR_TEST_MARK_PROBE";

/// The probe: prints whether this process is in Telchar's sandbox and
/// whether it has a terminal. Does nothing in an ordinary test run.
#[test]
fn mark_probe_child() {
    if std::env::var_os(MARK_PROBE).is_none() {
        return;
    }
    let tty = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .is_ok();
    println!(
        "PROBE sandboxed={} tty={tty}",
        crate::sign_work::sandboxed()
    );
}

/// The command that runs the probe, from this test binary.
fn probe_command() -> String {
    format!(
        "{MARK_PROBE}=1 {} --exact sandbox::tests::mark_probe_child --nocapture --test-threads=1",
        std::env::current_exe().unwrap().display()
    )
}

/// Skip where the sandbox can't work, unless CI says it must.
fn sandbox_or_skip() -> bool {
    if supported() {
        return true;
    }
    if std::env::var_os("TELCHAR_REQUIRE_GPG").is_some() {
        panic!(
            "this runner can't sandbox ({:?}), so the marker can't be tested",
            support()
        );
    }
    eprintln!("skipped: no sandbox here");
    false
}

/// Outside the sandbox, nothing is marked: a person's terminal stays a
/// person's.
#[test]
fn outside_the_sandbox_nothing_is_marked() {
    assert!(!crate::sign_work::sandboxed());
}

/// Inside it, with the network open or `none`, every process is marked
/// (Linux: the marker filter; macOS: the system's own sandbox check, as
/// before).
#[tokio::test(flavor = "multi_thread")]
async fn every_sandboxed_command_is_marked_whatever_the_network() {
    if !sandbox_or_skip() {
        return;
    }
    for network in [None, Some(Network::None), Some(Network::All)] {
        let (env, _) = allow_all();
        let ctx = env.ctx();
        ctx.jobs.clone().unwrap().set_sandbox(Some(Settings {
            network,
            ..Default::default()
        }));
        let out = sandboxed(&ctx, &probe_command()).await.unwrap();
        assert!(out.contains("PROBE sandboxed=true"), "{network:?}: {out}");
    }
}

/// A terminal a model makes inside the sandbox (`script`) is still the
/// sandbox's: the sign command's "a person is here" needs a terminal and
/// no mark, so this is never a person's.
#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_made_in_the_sandbox_is_still_marked() {
    if !sandbox_or_skip() {
        return;
    }
    if !Path::new("/usr/bin/script").exists() {
        if std::env::var_os("TELCHAR_REQUIRE_GPG").is_some() {
            panic!("script (util-linux) isn't installed");
        }
        eprintln!("skipped: no script(1)");
        return;
    }
    let (env, _) = allow_all();
    let ctx = env.ctx();
    let cmd = if cfg!(target_os = "macos") {
        format!("script -q /dev/null sh -c '{}'", probe_command())
    } else {
        format!("script -qec '{}' /dev/null", probe_command())
    };
    let out = sandboxed(&ctx, &cmd).await.unwrap();
    assert!(out.contains("PROBE sandboxed=true tty=true"), "{out}");
}

// ---------- the sessions' buckets (D105) ----------

/// Two sessions' buckets in this process's buckets' folder (the test XDG
/// folder), with unique ids, deleted when dropped.
struct TwoBuckets {
    b: crate::session_bucket::Buckets,
    own: String,
    other: String,
}

impl TwoBuckets {
    fn new() -> TwoBuckets {
        // Where the policy looks for them: the test data folder, never
        // beside a real database ($TELCHAR_DB is ignored in tests).
        let b = crate::session_bucket::Buckets::new(crate::session_bucket::root());
        assert!(
            b.root().starts_with(crate::paths::data_dir()),
            "{}",
            b.root().display()
        );
        let tag = crate::paths::random_token(6);
        let (own, other) = (format!("ses_sbxa{tag}"), format!("ses_sbxb{tag}"));
        for id in [&own, &other] {
            let d = b.make_shared(id).unwrap();
            std::fs::write(d.join("notes.txt"), format!("notes of {id}")).unwrap();
        }
        TwoBuckets { b, own, other }
    }

    fn file(&self, id: &str) -> PathBuf {
        self.b.shared_dir(id).unwrap().join("notes.txt")
    }
}

impl Drop for TwoBuckets {
    fn drop(&mut self) {
        let _ = self.b.delete(&self.own);
        let _ = self.b.delete(&self.other);
    }
}

#[test]
fn the_policy_protects_every_bucket_and_opens_the_own_shared_folder() {
    let t = TwoBuckets::new();
    let mut p = policy(&Inputs {
        project: None,
        session_id: "buckets",
        settings: &Settings::default(),
        grants: &[],
        rules: &[],
        env: None,
        gpg_homes: &[],
    })
    .unwrap();
    let own = canonical(&t.file(&t.own));
    let other = canonical(&t.file(&t.other));
    assert!(
        p.refuses_read(&own) && p.refuses_read(&other),
        "{:?}",
        p.protected
    );
    open_bucket(&mut p, &t.own);
    assert!(!p.refuses_read(&own), "{:?}", p.readable);
    assert!(!p.refuses_read(&canonical(&t.b.shared_dir(&t.own).unwrap())));
    assert!(p.refuses_read(&other));
    assert!(p.refuses_read(&canonical(&t.b.dir(&t.own).unwrap().join("bucket.json"))));
    assert!(!p.writes(&own), "never writable");
    assert!(!p.writes(&t.b.shared_dir(&t.own).unwrap().join("new.txt")));
    // An id that isn't one opens nothing.
    let before = p.readable.clone();
    open_bucket(&mut p, "../x");
    assert_eq!(p.readable, before);
}

/// The own session's artifacts folder (D106) is opened as its shared folder
/// is: readable, never writable; another session's stays refused.
#[test]
fn the_policy_opens_the_own_artifacts_folder_only() {
    let t = TwoBuckets::new();
    for id in [&t.own, &t.other] {
        let d = t.b.make_artifact(id, "a_00000001").unwrap();
        std::fs::write(d.join("1"), format!("artifact of {id}")).unwrap();
    }
    let mut p = policy(&Inputs {
        project: None,
        session_id: "buckets",
        settings: &Settings::default(),
        grants: &[],
        rules: &[],
        env: None,
        gpg_homes: &[],
    })
    .unwrap();
    let own = canonical(&t.b.artifacts_dir(&t.own).unwrap().join("a_00000001/1"));
    let other = canonical(&t.b.artifacts_dir(&t.other).unwrap().join("a_00000001/1"));
    assert!(p.refuses_read(&own) && p.refuses_read(&other));
    open_bucket(&mut p, &t.own);
    assert!(!p.refuses_read(&own), "{:?}", p.readable);
    assert!(p.refuses_read(&other));
    assert!(!p.writes(&own), "never writable");
}

/// Through the `shell` tool, with paths the command analysis can't see
/// (read from a file at run time): the session's commands read its own
/// shared files, never another session's, and write neither.
#[tokio::test(flavor = "multi_thread")]
async fn commands_read_only_their_own_sessions_shared_files() {
    let t = TwoBuckets::new();
    let (mut env, _) = allow_all();
    env.gate.set_bucket(&t.own);
    std::fs::write(env.root().join("own"), t.file(&t.own).display().to_string()).unwrap();
    std::fs::write(
        env.root().join("other"),
        t.file(&t.other).display().to_string(),
    )
    .unwrap();
    let ctx = env.ctx();
    if let Some(o) = sandboxed(&ctx, "cat \"$(cat own)\"").await {
        assert!(o.contains(&format!("notes of {}", t.own)), "{o}");
    }
    if let Some(o) = sandboxed(&ctx, "cat \"$(cat other)\"").await {
        assert!(!o.contains("notes of"), "{o}");
    }
    if let Some(o) = sandboxed(&ctx, "echo pwned > \"$(cat own)\"").await {
        assert!(!o.is_empty());
    }
    assert_eq!(
        std::fs::read_to_string(t.file(&t.own)).unwrap(),
        format!("notes of {}", t.own)
    );
}

/// D106: the terminal's copies for the system's viewer are in the buckets'
/// folder, so a command can neither read nor write them, the own
/// session's included, even with its bucket opened.
#[test]
fn the_policy_protects_the_viewer_copies() {
    let t = TwoBuckets::new();
    let folder = t.b.make_viewer_folder(&t.own, "a_00000001").unwrap();
    let copy = folder.join("page.html");
    std::fs::write(&copy, "<h1>copy</h1>").unwrap();
    let mut p = policy(&Inputs {
        project: None,
        session_id: "buckets",
        settings: &Settings::default(),
        grants: &[],
        rules: &[],
        env: None,
        gpg_homes: &[],
    })
    .unwrap();
    open_bucket(&mut p, &t.own);
    let c = canonical(&copy);
    assert!(p.refuses_read(&c), "{:?}", p.readable);
    assert!(!p.writes(&c));
    assert!(!p.writes(&canonical(&folder).join("x.terminal")));
    let _ = std::fs::remove_dir_all(t.b.viewer_dir(&t.own).unwrap());
}

/// D110 (#240), under the real sandbox: a headless agent's request, whose
/// session has its worktree and its repository's `.git` as checked
/// folders, writes and commits in its worktree, and can't write another
/// request's worktree, another repository's `.git` (also through records
/// planted for its own `.git` file), or its root once that's been
/// swapped for a link.
#[tokio::test(flavor = "multi_thread")]
async fn a_requests_commands_write_only_its_worktree_and_its_repositorys_git() {
    if !git_ok() {
        return;
    }
    let (env, _) = allow_all();
    let b = env.root();
    let (_main, wt, _own, common) = linked_worktree(&b.join("one"));
    let (_m2, other_wt, _own2, common2) = linked_worktree(&b.join("two"));
    let jobs = Jobs::default();
    jobs.set_sandbox(Some(Settings {
        checked: vec![wt.clone(), common.clone()],
        caches: Some(false),
        ..Default::default()
    }));
    let ctx = crate::tool::Ctx {
        cwd: wt.clone(),
        root: wt.clone(),
        jobs: Some(jobs),
        ..env.ctx()
    };
    let cmd =
        format!("echo mine > mine.txt && {GIT} add mine.txt && {GIT} commit -q -m mine && echo ok");
    let Some(o) = sandboxed(&ctx, &cmd).await else {
        return;
    };
    assert!(o.contains("ok"), "{o}");
    assert!(wt.join("mine.txt").is_file());
    // Another request's worktree, another repository's `.git` (each
    // computed, as the analysis can't see it, so only the sandbox stops
    // it).
    let named = b.join("target");
    let write_to = |dir: &Path| {
        std::fs::write(&named, dir.display().to_string()).unwrap();
        format!("echo pwn > \"$(cat '{}')/f\"", named.display())
    };
    let o = sandboxed(&ctx, &write_to(&other_wt)).await.unwrap();
    assert!(!other_wt.join("f").exists(), "{o}");
    let o = sandboxed(&ctx, &write_to(&common2)).await.unwrap();
    assert!(!common2.join("f").exists(), "{o}");
    // Records planted for its `.git` file in the other repository (by the
    // test: the request can't write there) give it nothing there.
    let planted = common2.join("worktrees/planted");
    std::fs::create_dir_all(&planted).unwrap();
    std::fs::write(
        planted.join("gitdir"),
        format!("{}\n", wt.join(".git").display()),
    )
    .unwrap();
    std::fs::write(planted.join("commondir"), "../..\n").unwrap();
    let o = sandboxed(
        &ctx,
        &format!("printf 'gitdir: %s\\n' '{}' > .git", planted.display()),
    )
    .await
    .unwrap();
    assert!(
        std::fs::read_to_string(wt.join(".git"))
            .unwrap()
            .contains("planted"),
        "{o}"
    );
    let o2 = sandboxed(&ctx, &write_to(&common2)).await.unwrap();
    assert!(!common2.join("f").exists(), "{o}\n{o2}");
    // Its root swapped for a link to another folder: not written there.
    let aside = b.join("aside");
    std::fs::create_dir_all(&aside).unwrap();
    let kept = b.join("kept");
    std::fs::rename(&wt, &kept).unwrap();
    std::os::unix::fs::symlink(&aside, &wt).unwrap();
    let o = sandboxed(&ctx, &write_to(&wt)).await.unwrap();
    assert!(!aside.join("f").exists(), "{o}");
}
