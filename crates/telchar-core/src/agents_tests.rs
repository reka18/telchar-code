//! Tests for headless agents' folders, answers and launch (D101). Every
//! test works in a folder of its own; nothing reads or writes the real
//! data folder, home, GPG home or service manager.

use super::*;
use std::os::unix::fs::PermissionsExt;

struct World {
    _dir: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    repo: PathBuf,
}

fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let home = base.join("home");
    let repo = home.join("code/app");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    World {
        root: base.join("data/agents"),
        home,
        repo,
        _dir: dir,
    }
}

fn user(w: &World) -> UserSetup {
    UserSetup {
        providers: serde_json::from_value(json!({
            "gateway": {"settings": {"baseURL": "http://127.0.0.1:1/v1", "apiKey": "{env:GATEWAY_KEY}"}},
            "other": {"settings": {"apiKey": "not-copied"}}
        }))
        .unwrap(),
        mcp: serde_json::from_value(json!({
            "fs": {"type": "local", "command": ["fs-server"]},
            "secret": {"type": "remote", "url": "https://example.test/mcp"}
        }))
        .unwrap(),
        homes: vec![w.home.clone()],
        ..Default::default()
    }
}

fn full(w: &World) -> Answers {
    let mut a = Answers::new("worker-1");
    a.add_repository(Repository::named_from(w.repo.clone()));
    a.provider = Some("gateway".into());
    a.model = Some("vendor-model".into());
    a.effort = Some("high".into());
    a.agent = Some("build".into());
    a.read_only = true;
    a.claude_tools = Some(ClaudeTools::Telchar);
    a.asks = Asks::Auto;
    a.deny = vec![Deny {
        action: "shell".into(),
        resource: "git push --force*".into(),
    }];
    a.steps = Some(400);
    a.websearch = Some("off".into());
    a.sandbox_write = vec!["~/scratch".into()];
    a.mcp = vec!["fs".into(), "missing".into()];
    a.skills = vec!["/opt/skills".into()];
    a.git = Git {
        name: Some("Agent Worker".into()),
        email: Some("agent@example.test".into()),
        signoff: true,
    };
    a.signing = Signing::Agent {
        subkey: "0123456789ABCDEF0123456789ABCDEF01234567".into(),
    };
    a.path = Some("/opt/bin:/usr/bin:/bin".into());
    a
}

fn mode(p: &Path) -> u32 {
    std::fs::symlink_metadata(p).unwrap().permissions().mode() & 0o777
}

#[test]
fn answers_round_trip_in_full_and_with_every_default() {
    let w = world();
    let a = full(&w);
    let text = serde_json::to_string(&a).unwrap();
    let back: Answers = serde_json::from_str(&text).unwrap();
    assert_eq!(back, a);
    // Only a name: every default.
    let d: Answers = serde_json::from_str(r#"{"name": "solo"}"#).unwrap();
    assert_eq!(d, Answers::new("solo"));
    assert_eq!(d.version, VERSION);
    assert_eq!(d.asks, Asks::Sender);
    assert_eq!(
        d.signing,
        Signing::User {
            profile: Profile::default()
        }
    );
    assert!(!d.read_only && !d.git.signoff && !d.has_key());
    assert_eq!(d.model_spec(), None);
    // The defaults are left out when written.
    let v = serde_json::to_value(Answers::new("solo")).unwrap();
    let keys: Vec<&String> = v.as_object().unwrap().keys().collect();
    assert_eq!(
        keys,
        [
            "asks",
            "git",
            "name",
            "read_only",
            "repository",
            "signing",
            "version"
        ]
    );
    // `repository` is version 2's marker for older Telchars, nothing more.
    assert_eq!(v["repository"], moved_marker());
    assert_eq!(v["signing"], json!({"by": "user", "profile": {}}));
}

#[test]
fn unknown_fields_are_kept_when_saved_again() {
    let a: Answers =
        serde_json::from_str(r#"{"name": "n", "future_setting": {"x": [1, 2]}, "another": true}"#)
            .unwrap();
    assert_eq!(a.extra["future_setting"], json!({"x": [1, 2]}));
    let v = serde_json::to_value(&a).unwrap();
    assert_eq!(v["future_setting"], json!({"x": [1, 2]}));
    assert_eq!(v["another"], json!(true));
    // A field of the wrong type is an error, not silently dropped.
    assert!(serde_json::from_str::<Answers>(r#"{"name": "n", "read_only": "yes"}"#).is_err());
    assert!(serde_json::from_str::<Answers>(r#"{"name": "n", "asks": "always"}"#).is_err());
    assert!(serde_json::from_str::<Answers>(r#"{"read_only": true}"#).is_err());
}

#[test]
fn the_model_spec_joins_provider_model_and_effort() {
    let mut a = Answers::new("n");
    a.model = Some("m".into());
    assert_eq!(a.model_spec().as_deref(), Some("m"));
    a.provider = Some("p".into());
    assert_eq!(a.model_spec().as_deref(), Some("p/m"));
    a.effort = Some("low".into());
    assert_eq!(a.model_spec().as_deref(), Some("p/m#low"));
}

#[test]
fn names_are_the_local_buses_names() {
    for ok in ["a", "worker", "worker-2", "a1-b2-c3", &"x".repeat(48)] {
        assert!(valid_name(ok), "{ok}");
    }
    for bad in [
        "",
        "Worker",
        "1abc",
        "-a",
        "a-",
        "a--b",
        "a_b",
        "a.b",
        "a b",
        "../x",
        "a/b",
        ".",
        "..",
        "ä",
        &"x".repeat(49),
    ] {
        assert!(!valid_name(bad), "{bad:?}");
        assert!(Layout::new(Path::new("/r"), bad).is_err(), "{bad:?}");
    }
}

/// Bounded property: generated names are valid exactly when they follow
/// the rule, and a valid name's folder is always a direct child of the
/// root (nothing escapes it).
#[test]
fn property_generated_names_follow_the_rule_and_stay_in_the_root() {
    let alphabet: Vec<char> = "ab-1Z_./ ".chars().collect();
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let root = Path::new("/agents-root");
    for _ in 0..5000 {
        let len = (next() % 12) as usize;
        let name: String = (0..len)
            .map(|_| alphabet[(next() % alphabet.len() as u64) as usize])
            .collect();
        let expected = !name.is_empty()
            && name.starts_with(|c: char| c.is_ascii_lowercase())
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            && !name.ends_with('-')
            && !name.contains("--");
        assert_eq!(valid_name(&name), expected, "{name:?}");
        if let Ok(l) = Layout::new(root, &name) {
            assert_eq!(l.dir().parent(), Some(root), "{name:?}");
            assert_eq!(l.dir().components().count(), 3, "{name:?}");
        }
    }
}

#[test]
fn the_home_folder_and_root_are_refused_as_the_repository() {
    let w = world();
    let homes = vec![w.home.clone()];
    std::fs::create_dir_all(w.home.join(".git")).unwrap();
    let e = check_repository(&w.home, &w.root, &homes).unwrap_err();
    assert!(e.contains("home folder"), "{e}");
    let e = check_repository(Path::new("/"), &w.root, &homes).unwrap_err();
    assert!(e.contains("/"), "{e}");
    // Through a symlink to either.
    let links = w.home.parent().unwrap().join("links");
    std::fs::create_dir_all(&links).unwrap();
    std::os::unix::fs::symlink(&w.home, links.join("h")).unwrap();
    std::os::unix::fs::symlink("/", links.join("slash")).unwrap();
    assert!(check_repository(&links.join("h"), &w.root, &homes)
        .unwrap_err()
        .contains("home folder"));
    assert!(check_repository(&links.join("slash"), &w.root, &homes).is_err());
    // A path with `..` that lands on the home folder.
    let dotted = w.repo.join("../..");
    assert!(check_repository(&dotted, &w.root, &homes).is_err());
    // Relative, missing, not a repository, or in the agents' folder.
    assert!(check_repository(Path::new("code/app"), &w.root, &homes).is_err());
    assert!(check_repository(&w.home.join("nope"), &w.root, &homes).is_err());
    let plain = w.home.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    assert!(check_repository(&plain, &w.root, &homes)
        .unwrap_err()
        .contains("isn't a git repository"));
    let inside = w.root.join("x/workspace");
    std::fs::create_dir_all(inside.join(".git")).unwrap();
    assert!(check_repository(&inside, &w.root, &homes)
        .unwrap_err()
        .contains("agents' folder"));
    // A real repository is fine, and so is a symlink to one.
    check_repository(&w.repo, &w.root, &homes).unwrap();
    std::os::unix::fs::symlink(&w.repo, links.join("app")).unwrap();
    check_repository(&links.join("app"), &w.root, &homes).unwrap();
}

#[test]
fn bad_answers_are_refused_before_anything_is_written() {
    let w = world();
    let u = user(&w);
    let mut cases: Vec<Answers> = Vec::new();
    let base = || {
        let mut a = Answers::new("bad");
        a.model = Some("m".into());
        a
    };
    let mut a = base();
    a.git.name = Some("A\nB".into());
    cases.push(a);
    let mut a = base();
    a.git.email = Some("x@y\r".into());
    cases.push(a);
    let mut a = base();
    a.signing = Signing::Agent {
        subkey: "not-hex".into(),
    };
    cases.push(a);
    let mut a = base();
    a.signing = Signing::Agent {
        subkey: "ABCD".into(),
    };
    cases.push(a);
    let mut a = base();
    a.steps = Some(0);
    cases.push(a);
    let mut a = base();
    a.provider = Some("a/b".into());
    cases.push(a);
    let mut a = base();
    a.model = Some("has space".into());
    cases.push(a);
    let mut a = base();
    a.effort = Some("hi#gh".into());
    cases.push(a);
    let mut a = Answers::new("bad");
    a.effort = Some("high".into());
    cases.push(a);
    let mut a = base();
    a.deny = vec![Deny {
        action: "shell".into(),
        resource: " ".into(),
    }];
    cases.push(a);
    let mut a = base();
    a.sandbox_write = vec!["relative/x".into()];
    cases.push(a);
    let mut a = base();
    a.path = Some("/bin\n/evil".into());
    cases.push(a);
    let mut a = base();
    a.version = VERSION + 1;
    cases.push(a);
    let mut a = base();
    a.repositories = vec![Repository::named_from(w.home.clone())];
    a.default_repository = Some(a.repositories[0].name.clone());
    cases.push(a);
    let mut a = base();
    a.signing = Signing::User {
        profile: Profile {
            gnupghome: Some("/x\0y".into()),
            ..Default::default()
        },
    };
    cases.push(a);
    for a in cases {
        assert!(save(&w.root, &a, Mode::New, &u).is_err(), "{a:?}");
        assert!(!w.root.join("bad").exists(), "{a:?}");
    }
}

#[test]
fn saving_makes_owner_only_folders_and_files_and_loads_back() {
    let w = world();
    let a = full(&w);
    let l = save(&w.root, &a, Mode::New, &user(&w)).unwrap();
    for d in [
        w.root.clone(),
        l.dir(),
        l.home(),
        l.workspace(),
        l.secrets(),
        l.worktrees(),
        l.gnupg(),
        l.home().join(".config"),
        l.config_dir(),
    ] {
        assert!(d.is_dir(), "{}", d.display());
        assert_eq!(mode(&d), 0o700, "{}", d.display());
    }
    for f in [
        l.answers(),
        l.log(),
        l.gitconfig(),
        l.config_dir().join("telchar.json"),
        l.config_dir().join("AGENTS.md"),
    ] {
        assert!(f.is_file(), "{}", f.display());
        assert_eq!(mode(&f), 0o600, "{}", f.display());
    }
    assert_eq!(load(&w.root, "worker-1").unwrap(), a);
    assert_eq!(list(&w.root), ["worker-1"]);
    // No key: no GPG home.
    let mut b = Answers::new("plain");
    b.model = Some("m".into());
    let l = save(&w.root, &b, Mode::New, &user(&w)).unwrap();
    assert!(!l.gnupg().exists());
    assert_eq!(list(&w.root), ["plain", "worker-1"]);
}

#[test]
fn a_name_is_made_once_and_changed_only_if_it_exists() {
    let w = world();
    let u = user(&w);
    let mut a = Answers::new("dup");
    save(&w.root, &a, Mode::New, &u).unwrap();
    let e = save(&w.root, &a, Mode::New, &u).unwrap_err();
    assert!(e.contains("already an agent called dup"), "{e}");
    a.steps = Some(9);
    save(&w.root, &a, Mode::Update, &u).unwrap();
    assert_eq!(load(&w.root, "dup").unwrap().steps, Some(9));
    let e = save(&w.root, &Answers::new("ghost"), Mode::Update, &u).unwrap_err();
    assert!(e.contains("no agent called ghost"), "{e}");
    assert!(load(&w.root, "ghost")
        .unwrap_err()
        .contains("no agent called ghost"));
    // A file that names another agent is refused.
    let l = Layout::new(&w.root, "dup").unwrap();
    std::fs::write(l.answers(), r#"{"name": "other"}"#).unwrap();
    assert!(load(&w.root, "dup")
        .unwrap_err()
        .contains("names the agent"));
    std::fs::write(l.answers(), "{").unwrap();
    assert!(load(&w.root, "dup").is_err());
}

/// A symlink planted at any of the agent's paths is never written
/// through: what it points to is untouched, and the save either refuses
/// or replaces the link itself with a file.
#[test]
fn no_file_is_written_through_a_symlink_planted_anywhere() {
    let w = world();
    let u = user(&w);
    let rel_paths = [
        "",
        "home",
        "workspace",
        "secrets",
        "worktrees",
        "home/.config",
        "home/.config/telchar",
        "home/.gnupg",
        "agent.json",
        "agent.log",
        "home/.gitconfig",
        "home/.config/telchar/telchar.json",
        "home/.config/telchar/AGENTS.md",
    ];
    for (i, rel) in rel_paths.iter().enumerate() {
        let w = world();
        let victim_dir = w.home.join(format!("victim{i}"));
        std::fs::create_dir_all(&victim_dir).unwrap();
        let victim_file = victim_dir.join("file");
        std::fs::write(&victim_file, "precious").unwrap();
        let mut a = full(&w);
        a.name = "target".into();
        // Saved once, so the folders exist; then the link is planted.
        if !rel.is_empty() {
            save(&w.root, &a, Mode::New, &u).unwrap();
        }
        let at = if rel.is_empty() {
            w.root.join("target")
        } else {
            w.root.join("target").join(rel)
        };
        let is_dir = !rel.contains('.') || rel.ends_with(".config") || rel.ends_with(".gnupg");
        let is_dir = is_dir && !rel.ends_with(".json") && !rel.ends_with(".log");
        if at.exists() {
            if at.is_dir() {
                std::fs::remove_dir_all(&at).unwrap();
            } else {
                std::fs::remove_file(&at).unwrap();
            }
        }
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        let target = if is_dir { &victim_dir } else { &victim_file };
        std::os::unix::fs::symlink(target, &at).unwrap();
        let mode = if rel.is_empty() {
            Mode::New
        } else {
            Mode::Update
        };
        let r = save(&w.root, &a, mode, &u);
        assert_eq!(
            std::fs::read_to_string(&victim_file).unwrap(),
            "precious",
            "{rel}: {r:?}"
        );
        assert_eq!(
            std::fs::read_dir(&victim_dir).unwrap().count(),
            1,
            "{rel}: something was written in the victim folder"
        );
        match r {
            Err(_) => {}
            // A link to a file was replaced by a file.
            Ok(_) => {
                let m = std::fs::symlink_metadata(&at).unwrap();
                assert!(!m.file_type().is_symlink(), "{rel} is still a link");
                assert!(m.is_file(), "{rel}");
                assert!(!is_dir, "{rel}: a linked folder must be refused");
            }
        }
    }
    // And the agents' folder itself.
    let victim = w.home.join("victim-root");
    std::fs::create_dir_all(&victim).unwrap();
    std::fs::create_dir_all(w.root.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&victim, &w.root).unwrap();
    assert!(save(&w.root, &Answers::new("x"), Mode::New, &u).is_err());
    assert_eq!(std::fs::read_dir(&victim).unwrap().count(), 0);
    assert!(load(&w.root, "x").is_err());
}

#[test]
fn loading_refuses_a_linked_answers_file() {
    let w = world();
    let u = user(&w);
    let l = save(&w.root, &Answers::new("a"), Mode::New, &u).unwrap();
    let elsewhere = w.home.join("other.json");
    std::fs::write(&elsewhere, r#"{"name": "a", "read_only": true}"#).unwrap();
    std::fs::remove_file(l.answers()).unwrap();
    std::os::unix::fs::symlink(&elsewhere, l.answers()).unwrap();
    assert!(load(&w.root, "a").unwrap_err().contains("symlink"));
}

#[test]
fn the_generated_config_carries_the_answers() {
    let w = world();
    let a = full(&w);
    let l = Layout::new(&w.root, &a.name).unwrap();
    let c = config_json(&a, &l, &user(&w));
    assert_eq!(c["model"], "gateway/vendor-model#high");
    assert_eq!(c["default_agent"], "build");
    assert_eq!(c["bus"], true);
    assert_eq!(c["tailbus"], false);
    // Only the chosen provider, without its key (#274): its reference
    // becomes the variable its key is read from.
    assert!(
        c["providers"]["gateway"]["settings"]
            .get("apiKey")
            .is_none(),
        "{c}"
    );
    assert_eq!(c["providers"]["gateway"]["env"], json!(["GATEWAY_KEY"]));
    assert!(c["providers"].get("other").is_none());
    assert_eq!(
        c["providers"]["claude-agent"]["settings"]["tools"],
        "telchar"
    );
    assert_eq!(
        c["permissions"],
        json!([{"action": "shell", "resource": "git push --force*", "effect": "deny"}])
    );
    assert_eq!(c["agents"]["build"]["steps"], 400);
    assert_eq!(c["websearch"]["mode"], "off");
    // Only the agent's own extra folders (D110, stage 2): a request's
    // worktree and its repository's git folder are given to that request
    // alone, when it's served.
    assert_eq!(c["sandbox"]["write"], json!(["~/scratch"]));
    // Only chosen servers the user has.
    assert_eq!(
        c["mcp"]["servers"],
        json!({"fs": {"type": "local", "command": ["fs-server"]}})
    );
    assert_eq!(c["skills"], json!(["/opt/skills"]));
    // A bare agent's config has only the fixed settings.
    let b = Answers::new("bare");
    let c = config_json(&b, &Layout::new(&w.root, "bare").unwrap(), &user(&w));
    let keys: Vec<&String> = c.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["$comment", "bus", "repo_warning", "tailbus"]);
    // And it parses as Telchar config.
    let text = serde_json::to_string(&config_json(&a, &l, &user(&w))).unwrap();
    let cfg: crate::config::Config =
        serde_json::from_value(crate::config::parse(&text, &w.root).unwrap()).unwrap();
    assert_eq!(cfg.bus, Some(true));
    assert_eq!(cfg.tailbus, Some(false));
}

#[test]
fn the_user_setup_is_read_without_filling_in_secrets() {
    std::env::set_var("TELCHAR_AGENTS_TEST_SECRET", "s3cret");
    let text = r#"{
        // a comment
        "providers": {"p": {"settings": {"apiKey": "{env:TELCHAR_AGENTS_TEST_SECRET}"}}},
        "mcp": {"servers": {"m": {"type": "local", "command": ["x"]}}},
    }"#;
    let u = UserSetup::from_config_text(text, Path::new("/"), vec![]);
    assert_eq!(
        u.providers["p"]["settings"]["apiKey"],
        "{env:TELCHAR_AGENTS_TEST_SECRET}"
    );
    assert!(u.mcp.contains_key("m"));
    let u = UserSetup::from_config_text("not json", Path::new("/"), vec![]);
    assert!(u.providers.is_empty() && u.mcp.is_empty());
}

#[test]
fn signing_shapes_the_git_config_and_agents_md() {
    let w = world();
    let mut a = full(&w);
    let l = Layout::new(&w.root, &a.name).unwrap();
    let g = gitconfig(&a);
    assert!(g.contains("[user]\n\tname = \"Agent Worker\"\n\temail = \"agent@example.test\"\n"));
    assert!(g.contains("\tsigningkey = \"0123456789ABCDEF0123456789ABCDEF01234567!\"\n"));
    assert!(g.contains("[commit]\n\tgpgsign = true\n[tag]\n\tgpgSign = true\n"));
    let md = agents_md(&a, &l);
    assert!(md.contains("git commit -s"), "{md}");
    assert!(md.contains("signed with your own key"), "{md}");
    // Its build caches are set up (#483): no HOME= in front of builds.
    assert!(md.contains("## Builds\n"), "{md}");
    assert!(md.contains("Build caches are set up"), "{md}");
    assert!(
        md.contains("`HOME=` in front of a command isn't needed"),
        "{md}"
    );
    assert!(
        md.contains("Telchar makes a git worktree for each request"),
        "{md}"
    );
    assert!(
        md.contains(&format!("- `app`: `{}` (the default)", w.repo.display())),
        "{md}"
    );
    // You sign (the default): unsigned, never pushed.
    a.signing = Signing::default();
    a.git.signoff = false;
    let g = gitconfig(&a);
    assert!(!g.contains("signingkey"));
    assert!(g.contains("[commit]\n\tgpgsign = false\n[tag]\n\tgpgSign = false\n"));
    let md = agents_md(&a, &l);
    assert!(md.contains("Commit unsigned"), "{md}");
    assert!(md.contains("never push"), "{md}");
    assert!(!md.contains("commit -s"), "{md}");
    // No repository: the workspace.
    a.repositories.clear();
    a.default_repository = None;
    assert!(agents_md(&a, &l).contains(&l.workspace().display().to_string()));
    // Quotes and backslashes can't break out of a value.
    a.git.name = Some("A \"B\" \\ C".into());
    assert!(gitconfig(&a).contains("name = \"A \\\"B\\\" \\\\ C\"\n"));
    // An empty identity writes no [user] section.
    assert!(!gitconfig(&Answers::new("x")).contains("[user]"));
}

fn user_dirs() -> UserDirs {
    UserDirs {
        data: PathBuf::from("/u/data"),
        state: PathBuf::from("/u/state"),
        services: PathBuf::from("/u/services"),
        tailbus: PathBuf::from("/u/tailbus"),
    }
}

#[test]
fn the_launch_with_a_key_and_auto_and_read_only() {
    let w = world();
    let a = full(&w);
    let l = Layout::new(&w.root, &a.name).unwrap();
    let r = launch(&a, &l, &user_dirs());
    assert_eq!(r.cwd, l.worktrees());
    assert_eq!(r.set["HOME"], l.home().display().to_string());
    assert_eq!(r.set["GNUPGHOME"], l.gnupg().display().to_string());
    assert_eq!(r.set["PATH"], "/opt/bin:/usr/bin:/bin");
    assert_eq!(r.set[NAME_VAR], "worker-1");
    assert_eq!(r.set[USER_DATA_VAR], "/u/data");
    assert_eq!(r.set[USER_STATE_VAR], "/u/state");
    assert_eq!(r.set[USER_SERVICE_VAR], "/u/services");
    assert!(r.gpg_first);
    assert!(r.read_only && r.auto && r.bus_forced);
    assert!(r.remove.contains(&"TAILBUS_AGENT".to_string()));
    assert!(!r.remove.contains(&"GNUPGHOME".to_string()));
    for v in [
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "TELCHAR_CONFIG_DIR",
        "TELCHAR_DB",
    ] {
        assert!(r.remove.contains(&v.to_string()), "{v}");
    }
    // The bus switch is left for the agent's commands; the process ignores it.
    assert!(!r.remove.contains(&"TELCHAR_BUS".to_string()));
    assert!(!r.set.contains_key("TELCHAR_BUS"));
    assert_eq!(
        r.args(),
        [
            "--headless",
            "--name",
            "worker-1",
            "-m",
            "gateway/vendor-model#high",
            "--agent",
            "build",
            "--read-only",
            "--auto"
        ]
    );
}

#[test]
fn the_launch_without_a_key_asks_the_sender_and_never_gets_the_users_gpg_home() {
    let w = world();
    let mut a = Answers::new("plain");
    a.model = Some("m".into());
    let l = Layout::new(&w.root, "plain").unwrap();
    let r = launch(&a, &l, &user_dirs());
    assert_eq!(r.cwd, l.workspace());
    assert!(!r.set.contains_key("GNUPGHOME"));
    assert!(r.remove.contains(&"GNUPGHOME".to_string()));
    assert!(!r.set.contains_key("PATH"), "no saved PATH: the service's");
    assert!(!r.gpg_first && !r.auto && !r.read_only);
    assert_eq!(r.args(), ["--headless", "--name", "plain", "-m", "m"]);
    // Nothing is both set and removed.
    assert!(r.remove.iter().all(|k| !r.set.contains_key(k)));
}

#[test]
fn the_protected_entries_cover_the_folder_and_carve_out_each_agents_work() {
    let w = world();
    let u = user(&w);
    for n in ["a", "b"] {
        save(&w.root, &Answers::new(n), Mode::New, &u).unwrap();
    }
    let services = w.home.join("svc");
    let p = protected_in(
        std::slice::from_ref(&w.root),
        std::slice::from_ref(&services),
    );
    let r = w.root.display().to_string();
    for e in [
        r.clone(),
        format!("{r}/*"),
        format!("!{r}/a/workspace/*"),
        format!("!{r}/a/worktrees/*"),
        format!("!{r}/b/workspace/*"),
        format!("!{r}/b/worktrees/*"),
    ] {
        assert!(p.contains(&e), "{e} in {p:?}");
    }
    assert!(p
        .iter()
        .any(|e| e.starts_with(&services.display().to_string()) && e.contains('*')));
    // Judged by the guard Telchar's gate and Claude Code's hook share.
    let g = telchar_ai::claude_agent::guard::Guard::new(&p, Some(w.home.clone()));
    assert!(g.protects(&w.root.join("a/agent.json")).is_some());
    assert!(g.protects(&w.root.join("b/home/.gitconfig")).is_some());
    assert!(g.protects(&w.root.join("c/agent.json")).is_some());
    assert!(g.protects(&w.root.join("a/worktrees/t/x.rs")).is_none());
    let svc = services.join(crate::agent_service::file_name(
        crate::agent_service::Os::here(),
        "a",
    ));
    assert!(g.protects(&svc).is_some());
}

/// #282: on Claude Code's own tools the entries are the same whatever
/// agents there are (an agent made between turns restarts nothing,
/// #257): every agent's carve-outs as one wildcard each, and the running
/// agent's own by name, with its own files, there yet or not.
#[test]
fn claude_codes_entries_are_the_same_whatever_agents_there_are() {
    let w = world();
    let u = user(&w);
    for n in ["a", "me"] {
        save(&w.root, &Answers::new(n), Mode::New, &u).unwrap();
    }
    let roots = std::slice::from_ref(&w.root);
    let me = Layout::new(&w.root, "me").unwrap();
    let r = w.root.display().to_string();
    let before = protected_in(roots, &[]);
    let p = for_claude(before.clone(), roots, Some(&me));
    let carved: Vec<&String> = p.iter().filter(|e| e.starts_with('!')).collect();
    assert_eq!(
        carved,
        [
            &format!("!{r}/*/workspace/*"),
            &format!("!{r}/*/worktrees/*"),
            &format!("!{r}/me/workspace/*"),
            &format!("!{r}/me/worktrees/*"),
        ]
    );
    for e in [
        r.clone(),
        format!("{r}/*"),
        format!("{r}/me/agent.json"),
        format!("{r}/me/agent.log"),
        // What it says about tailbus, which the dashboard shows (#426).
        format!("{r}/me/tailbus-status.json"),
        // Why its last request failed, which the dashboard shows (#451).
        format!("{r}/me/last-failure.json"),
        format!("{r}/me/home"),
        format!("{r}/me/home/*"),
        format!("{r}/me/secrets"),
        format!("{r}/me/secrets/*"),
    ] {
        assert!(p.contains(&e), "{e} not in {p:?}");
    }
    // Another agent made later: the same entries.
    save(&w.root, &Answers::new("c"), Mode::New, &u).unwrap();
    assert_ne!(
        protected_in(roots, &[]),
        before,
        "Telchar's own gate lists it"
    );
    assert_eq!(for_claude(protected_in(roots, &[]), roots, Some(&me)), p);
    // Not an agent's session: only the wildcards, before or after.
    let fg = for_claude(before, roots, None);
    assert_eq!(fg, for_claude(protected_in(roots, &[]), roots, None));
    let carved: Vec<&String> = fg.iter().filter(|e| e.starts_with('!')).collect();
    assert_eq!(
        carved,
        [
            &format!("!{r}/*/workspace/*"),
            &format!("!{r}/*/worktrees/*")
        ]
    );
    assert!(fg.contains(&r) && fg.contains(&format!("{r}/*")), "{fg:?}");
    assert!(!fg.iter().any(|e| e.contains("/me/")), "{fg:?}");
    // Other entries are kept as they are, a `!` outside the agents'
    // folders included.
    let other = vec!["/x/hosting.json".to_string(), "!/x/open/*".into()];
    assert!(for_claude(other.clone(), roots, None).starts_with(&other));
}

/// #282: Telchar's hook on Claude Code's route, which takes those
/// entries, keeps D101's carve-outs for every agent, one made later
/// included: a shell command in any agent's worktree runs, in a
/// foreground session and in a headless agent's alike, and no agent's
/// config may be changed.
#[test]
fn claude_codes_hook_keeps_every_agents_carve_outs() {
    use telchar_ai::claude_agent::guard::Guard;
    let w = world();
    let u = user(&w);
    for n in ["a", "me"] {
        save(&w.root, &Answers::new(n), Mode::New, &u).unwrap();
    }
    let roots = std::slice::from_ref(&w.root);
    let me = Layout::new(&w.root, "me").unwrap();
    let headless = Guard::new(
        &for_claude(protected_in(roots, &[]), roots, Some(&me)),
        Some(w.home.clone()),
    );
    let foreground = Guard::new(
        &for_claude(protected_in(roots, &[]), roots, None),
        Some(w.home.clone()),
    );
    // An agent made after the entries were.
    save(&w.root, &Answers::new("later"), Mode::New, &u).unwrap();
    for g in [&headless, &foreground] {
        for agent in ["a", "me", "later"] {
            let wt = w.root.join(agent).join("worktrees/t1");
            std::fs::create_dir_all(&wt).unwrap();
            for ok in ["ls", "git status", "cargo test", "echo x > notes.md"] {
                assert!(g.check_command(ok, &wt).is_none(), "{agent}: {ok}");
            }
            for open in ["workspace/x.rs", "worktrees/t1/src/x.rs"] {
                let p = w.root.join(agent).join(open);
                assert!(g.protects(&p).is_none(), "{}", p.display());
            }
            for shut in ["agent.json", "home/.gitconfig", "secrets/key"] {
                let p = w.root.join(agent).join(shut);
                assert!(g.protects(&p).is_some(), "{}", p.display());
                let input = serde_json::json!({"file_path": p.display().to_string()});
                assert!(g.check("Edit", &input, &wt).is_some(), "{}", p.display());
                assert!(
                    g.check_command("echo x > ../../agent.json", &wt).is_some(),
                    "{agent}"
                );
            }
            assert!(g.check_command("rm -rf ../../worktrees", &wt).is_some());
        }
    }
}

#[test]
fn this_processs_protected_paths_include_the_agents() {
    let p = crate::host::protected_paths();
    let r = root().display().to_string();
    assert!(p.contains(&r), "{p:?}");
    assert!(p.contains(&format!("{r}/*")), "{p:?}");
    let pattern = crate::agent_service::file_pattern(crate::agent_service::Os::here());
    assert!(p.iter().any(|e| e.ends_with(&pattern)), "{p:?}");
}

/// Stress: many agents saved, changed and loaded at once, each load a
/// whole file.
#[test]
fn many_agents_saved_and_loaded_concurrently_stay_whole() {
    let w = world();
    let u = std::sync::Arc::new(user(&w));
    let root = std::sync::Arc::new(w.root.clone());
    let threads: Vec<_> = (0..16)
        .map(|t| {
            let (u, root) = (u.clone(), root.clone());
            std::thread::spawn(move || {
                let name = format!("agent-{t}");
                let mut a = Answers::new(&name);
                save(&root, &a, Mode::New, &u).unwrap();
                for i in 0..20u32 {
                    a.steps = Some(i + 1);
                    save(&root, &a, Mode::Update, &u).unwrap();
                    let back = load(&root, &name).unwrap();
                    assert_eq!(back.name, name);
                    // Another thread's agent, mid-change, is whole too.
                    let other = format!("agent-{}", (t + 1) % 16);
                    if let Ok(o) = load(&root, &other) {
                        assert_eq!(o.name, other);
                    }
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    assert_eq!(list(&w.root).len(), 16);
    for t in 0..16 {
        assert_eq!(
            load(&w.root, &format!("agent-{t}")).unwrap().steps,
            Some(20)
        );
    }
    // Racing to make the same name: exactly one wins.
    let wins: usize = (0..8)
        .map(|_| {
            let (u, root) = (u.clone(), root.clone());
            std::thread::spawn(move || save(&root, &Answers::new("same"), Mode::New, &u).is_ok())
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|t| t.join().unwrap() as usize)
        .sum();
    assert_eq!(wins, 1);
}

#[test]
fn a_gateway_url_lands_in_the_providers_settings_and_is_checked() {
    let w = world();
    let mut a = Answers::new("gw");
    a.provider = Some("bifrost".into());
    a.base_url = Some("http://127.0.0.1:8080".into());
    let l = Layout::new(&w.root, "gw").unwrap();
    let c = config_json(&a, &l, &user(&w));
    assert_eq!(
        c["providers"]["bifrost"]["settings"]["baseURL"],
        "http://127.0.0.1:8080"
    );
    // A user definition keeps its other settings, the URL replacing theirs.
    a.provider = Some("gateway".into());
    let c = config_json(&a, &l, &user(&w));
    assert_eq!(
        c["providers"]["gateway"]["settings"]["baseURL"],
        "http://127.0.0.1:8080"
    );
    assert_eq!(c["providers"]["gateway"]["env"], json!(["GATEWAY_KEY"]));
    assert!(c["providers"]["gateway"]["settings"]
        .get("apiKey")
        .is_none());
    a.check(&w.root, std::slice::from_ref(&w.home)).unwrap();
    for bad in ["ftp://x", "http://a b", "localhost:1", "http://x\n"] {
        a.base_url = Some(bad.into());
        assert!(a.check(&w.root, &[]).is_err(), "{bad}");
    }
    let mut b = Answers::new("gw");
    b.base_url = Some("http://x".into());
    assert!(b
        .check(&w.root, &[])
        .unwrap_err()
        .contains("needs a provider"));
}

#[test]
fn the_users_own_agent_is_copied_with_its_step_limit() {
    let w = world();
    let mut u = user(&w);
    u.agents = serde_json::from_value(json!({
        "fixer": {"system": "You fix things.", "steps": 50},
        "build": {"system": "never copied: build is built in"}
    }))
    .unwrap();
    let mut a = Answers::new("x");
    a.agent = Some("fixer".into());
    let l = Layout::new(&w.root, "x").unwrap();
    let c = config_json(&a, &l, &u);
    assert_eq!(c["agents"]["fixer"]["system"], "You fix things.");
    assert_eq!(c["agents"]["fixer"]["steps"], 50);
    a.steps = Some(7);
    let c = config_json(&a, &l, &u);
    assert_eq!(c["agents"]["fixer"]["steps"], 7);
    a.agent = Some("build".into());
    let c = config_json(&a, &l, &u);
    assert_eq!(c["agents"], json!({"build": {"steps": 7}}));
    // An agent the user hasn't got is named, not invented.
    a.agent = Some("nobody".into());
    a.steps = None;
    let c = config_json(&a, &l, &u);
    assert!(c.get("agents").is_none());
    assert_eq!(c["default_agent"], "nobody");
}

#[test]
fn the_user_setup_has_their_agents_files_and_skills() {
    let w = world();
    let dir = w.home.join(".config/telchar");
    std::fs::create_dir_all(dir.join("agents")).unwrap();
    std::fs::write(
        dir.join("agents/writer.md"),
        "---\ndescription: Writes\n---\nYou write.\n",
    )
    .unwrap();
    let u = UserSetup::from_config_text(
        r#"{"skills": ["~/skills", 3], "agents": {"fixer": {"system": "s"}}}"#,
        &dir,
        vec![],
    );
    assert_eq!(u.skills, vec!["~/skills".to_string()]);
    assert!(u.agents.contains_key("fixer"));
    assert!(u.agents.contains_key("writer"), "{:?}", u.agents);
}

#[test]
fn an_mcp_servers_secrets_are_found_once_each_and_rewritten_to_its_copies() {
    let def = json!({
        "type": "remote",
        "url": "https://example.invalid/mcp",
        "headers": {
            "Authorization": "Bearer {env:MCP_TOKEN}",
            "X-Again": "{env:MCP_TOKEN}",
            "X-Key": "{file:~/keys/api key.txt}",
            "X-Other": "{file:keys/api key.txt}"
        }
    });
    let refs = secret_refs("remote one", &def);
    assert_eq!(refs.len(), 3, "{refs:?}");
    assert_eq!(refs[0].source, SecretSource::Env("MCP_TOKEN".into()));
    assert_eq!(refs[0].file, "mcp-remote_one-MCP_TOKEN");
    assert_eq!(
        refs[1].source,
        SecretSource::File("~/keys/api key.txt".into())
    );
    assert_eq!(refs[1].file, "mcp-remote_one-api_key_txt");
    assert_eq!(refs[2].file, "mcp-remote_one-api_key_txt-2");
    // No file name can lead out of `secrets`.
    for r in &refs {
        assert!(!r.file.contains('/') && !r.file.contains(".."), "{r:?}");
    }
    let secrets = Path::new("/data/agents/x/secrets");
    let out = with_copied_secrets("remote one", &def, secrets);
    assert_eq!(
        out["headers"]["Authorization"],
        "Bearer {file:/data/agents/x/secrets/mcp-remote_one-MCP_TOKEN}"
    );
    assert_eq!(
        out["headers"]["X-Again"],
        "{file:/data/agents/x/secrets/mcp-remote_one-MCP_TOKEN}"
    );
    assert_eq!(
        out["headers"]["X-Other"],
        "{file:/data/agents/x/secrets/mcp-remote_one-api_key_txt-2}"
    );
    assert_eq!(out["url"], "https://example.invalid/mcp");
    assert!(secret_refs("plain", &json!({"command": ["x"]})).is_empty());
}

#[test]
fn copied_secrets_are_used_only_for_the_servers_chosen() {
    let w = world();
    let mut u = user(&w);
    u.mcp.insert(
        "tok".into(),
        json!({"type": "remote", "url": "https://example.invalid", "headers": {"A": "{env:TOK}"}}),
    );
    let mut a = Answers::new("x");
    a.mcp = vec!["tok".into(), "fs".into()];
    let l = Layout::new(&w.root, "x").unwrap();
    let c = config_json(&a, &l, &u);
    assert_eq!(c["mcp"]["servers"]["tok"]["headers"]["A"], "{env:TOK}");
    a.mcp_secrets = vec!["tok".into()];
    a.check(&w.root, &[]).unwrap();
    let c = config_json(&a, &l, &u);
    assert_eq!(
        c["mcp"]["servers"]["tok"]["headers"]["A"],
        format!("{{file:{}}}", l.secrets().join("mcp-tok-TOK").display())
    );
    // Copying the secrets of a server it doesn't get is refused.
    a.mcp_secrets = vec!["fs-not-chosen".into()];
    assert!(a.check(&w.root, &[]).is_err());
}

// ---------------------------------------------------------------------------
// D110: a list of repositories
// ---------------------------------------------------------------------------

/// A folder with a real `.git` folder (a repository's top folder, as far
/// as the checks go).
fn repo_at(p: &Path) -> PathBuf {
    std::fs::create_dir_all(p.join(".git")).unwrap();
    p.canonicalize().unwrap()
}

fn entry(name: &str, path: &Path) -> Repository {
    Repository {
        name: name.into(),
        path: path.to_path_buf(),
        leave_out: Vec::new(),
    }
}

#[test]
fn a_version_1_agent_reads_as_a_list_of_one_with_a_limit_of_one() {
    let a: Answers = serde_json::from_value(json!({
        "version": 1,
        "name": "sk-work",
        "repository": "/Work/My Repo",
        "model": "m"
    }))
    .unwrap();
    assert_eq!(a.version, 1, "read as it is: rewritten only when saved");
    assert_eq!(
        a.repositories,
        vec![entry("my-repo", Path::new("/Work/My Repo"))]
    );
    assert_eq!(a.default_repository.as_deref(), Some("my-repo"));
    assert_eq!(a.parallel, Some(1));
    assert_eq!(a.limit(), 1, "one request at a time, as before");
    assert_eq!(a.default_repo().unwrap().name, "my-repo");
    assert!(a.extra.is_empty(), "{:?}", a.extra);
    // Written as version 2: no `repository` left.
    let v = serde_json::to_value(&a).unwrap();
    assert!(v.get("repository").is_none(), "{v}");
    assert_eq!(v["repositories"][0]["path"], "/Work/My Repo");
    let back: Answers = serde_json::from_value(v).unwrap();
    assert_eq!(back.repositories, a.repositories);
    // A folder name that can't make a name gives `repo`.
    for (path, name) in [
        ("/w/123", "repo"),
        ("/w/---", "repo"),
        ("/", "repo"),
        ("/w/2fa-app", "repo"),
    ] {
        let a: Answers =
            serde_json::from_value(json!({"version": 1, "name": "n", "repository": path})).unwrap();
        assert_eq!(a.repositories[0].name, name, "{path}");
    }
    // No repository, or a null one: the workspace, one at a time.
    for v in [
        json!({"version": 1, "name": "n"}),
        json!({"version": 1, "name": "n", "repository": null}),
    ] {
        let a: Answers = serde_json::from_value(v).unwrap();
        assert!(a.repositories.is_empty() && a.default_repository.is_none());
        assert_eq!((a.parallel, a.limit()), (None, 1));
    }
    // No version at all is version 1.
    let a: Answers = serde_json::from_value(json!({"name": "n", "repository": "/w/app"})).unwrap();
    assert_eq!(a.repositories[0].name, "app");
    // A `repository` of the wrong type is an error, as any field's is.
    assert!(
        serde_json::from_value::<Answers>(json!({"version": 1, "name": "n", "repository": 3}))
            .is_err()
    );
    // Version 2's `repository` is a newer field: kept, not read.
    let a: Answers =
        serde_json::from_value(json!({"version": 2, "name": "n", "repository": "/w/app"})).unwrap();
    assert!(a.repositories.is_empty());
    assert_eq!(a.extra["repository"], "/w/app");
}

#[test]
fn a_saved_version_1_agent_loads_unchanged_and_becomes_version_2_only_when_saved() {
    let w = world();
    let mut a = full(&w);
    a.name = "old".into();
    a.signing = Signing::default();
    save(&w.root, &a, Mode::New, &user(&w)).unwrap();
    let l = Layout::new(&w.root, "old").unwrap();
    // Made a version 1 file, as an older Telchar wrote it.
    let mut v: Value = serde_json::from_slice(&std::fs::read(l.answers()).unwrap()).unwrap();
    let o = v.as_object_mut().unwrap();
    for k in ["repositories", "default_repository", "parallel"] {
        o.remove(k);
    }
    o.insert("version".into(), json!(1));
    o.insert("repository".into(), json!(w.repo));
    let old = serde_json::to_vec_pretty(&v).unwrap();
    std::fs::write(l.answers(), &old).unwrap();
    let loaded = load(&w.root, "old").unwrap();
    assert_eq!(loaded.repositories, vec![entry("app", &w.repo)]);
    assert_eq!(loaded.limit(), 1);
    assert_eq!(
        std::fs::read(l.answers()).unwrap(),
        old,
        "reading never rewrites it"
    );
    // It runs as before, in its worktrees folder; its git folder is a
    // request's to write, not the whole agent's (D110, stage 2).
    assert_eq!(launch(&loaded, &l, &user_dirs()).cwd, l.worktrees());
    let c = config_json(&loaded, &l, &user(&w));
    assert_eq!(c["sandbox"]["write"], json!(["~/scratch"]), "{c}");
    assert!(
        agents_md(&loaded, &l).contains(&format!("- `app`: `{}` (the default)", w.repo.display()))
    );
    loaded
        .check(&w.root, std::slice::from_ref(&w.home))
        .unwrap();
    // Saved again: version 2, with its list and limit.
    save(&w.root, &loaded, Mode::Update, &user(&w)).unwrap();
    let v: Value = serde_json::from_slice(&std::fs::read(l.answers()).unwrap()).unwrap();
    assert_eq!(v["version"], VERSION);
    assert_eq!(v["repository"], moved_marker(), "the marker, not a path");
    assert_eq!(v["default_repository"], "app");
    assert_eq!(v["parallel"], 1);
    assert_eq!(
        load(&w.root, "old").unwrap().repositories,
        loaded.repositories
    );
}

#[test]
fn a_newer_format_is_refused_rather_than_misread() {
    let w = world();
    let mut a = Answers::new("n");
    a.version = VERSION + 1;
    let e = a.check(&w.root, std::slice::from_ref(&w.home)).unwrap_err();
    assert!(e.contains("saved by a newer Telchar"), "{e}");
}

#[test]
fn repository_names_come_from_the_folder() {
    for (folder, name) in [
        ("app", "app"),
        ("My App", "my-app"),
        ("my_app.rs", "my-app-rs"),
        ("a--b", "a-b"),
        ("-lead-", "lead"),
        ("Café", "caf"),
        ("9lives", "repo"),
        ("...", "repo"),
    ] {
        assert_eq!(repo_name(&Path::new("/w").join(folder)), name, "{folder:?}");
    }
    let long = repo_name(&Path::new("/w").join("a".repeat(60) + "-b"));
    assert!(
        valid_name(&long) && long.len() <= crate::bus::protocol::MAX_NAME,
        "{long}"
    );
    let dashed = repo_name(&Path::new("/w").join("a".repeat(47) + "-b"));
    assert!(
        valid_name(&dashed),
        "a dash cut at the end is trimmed: {dashed}"
    );
}

#[test]
fn the_checks_refuse_above_home_and_a_git_that_isnt_a_folder() {
    let w = world();
    let homes = vec![w.home.clone()];
    // A folder above the home folder, even a repository.
    let base = w.home.parent().unwrap().to_path_buf();
    std::fs::create_dir_all(base.join(".git")).unwrap();
    let e = check_repository(&base, &w.root, &homes).unwrap_err();
    assert!(e.contains("above your home folder"), "{e}");
    // And through a symlink to it.
    let links = base.join("links");
    std::fs::create_dir_all(&links).unwrap();
    std::os::unix::fs::symlink(&base, links.join("up")).unwrap();
    assert!(check_repository(&links.join("up"), &w.root, &homes)
        .unwrap_err()
        .contains("above your home folder"));
    // `.git` a file: a linked worktree or a submodule.
    let linked = w.home.join("code/linked");
    std::fs::create_dir_all(&linked).unwrap();
    std::fs::write(linked.join(".git"), "gitdir: /elsewhere/.git/worktrees/x\n").unwrap();
    let e = check_repository(&linked, &w.root, &homes).unwrap_err();
    assert!(e.contains(".git is a file"), "{e}");
    // `.git` a symlink, even to a real git folder.
    let sym = w.home.join("code/sym");
    std::fs::create_dir_all(&sym).unwrap();
    std::os::unix::fs::symlink(w.repo.join(".git"), sym.join(".git")).unwrap();
    let e = check_repository(&sym, &w.root, &homes).unwrap_err();
    assert!(e.contains(".git is a symlink"), "{e}");
    // A subfolder of a repository isn't its top folder.
    std::fs::create_dir_all(w.repo.join("src")).unwrap();
    assert!(check_repository(&w.repo.join("src"), &w.root, &homes).is_err());
    // A repository's top folder is fine.
    check_repository(&w.repo, &w.root, &homes).unwrap();
}

#[test]
fn the_agents_folder_is_refused_also_through_a_symlink_or_another_case() {
    let w = world();
    let homes = vec![w.home.clone()];
    let inside = repo_at(&w.root.join("x/worktrees/app/t"));
    assert!(check_repository(&inside, &w.root, &homes)
        .unwrap_err()
        .contains("agents' folder"));
    let link = w.home.join("code/into-agents");
    std::os::unix::fs::symlink(&inside, &link).unwrap();
    assert!(check_repository(&link, &w.root, &homes)
        .unwrap_err()
        .contains("agents' folder"));
    // On a disk that ignores case, the root in another case is the same
    // folder.
    let upper =
        PathBuf::from(w.root.display().to_string().to_uppercase()).join("x/worktrees/app/t");
    if upper.exists() {
        assert!(check_repository(&upper, &w.root, &homes)
            .unwrap_err()
            .contains("agents' folder"));
    }
}

#[test]
fn an_entry_moved_or_replaced_by_a_symlink_is_refused_at_use() {
    let w = world();
    let homes = vec![w.home.clone()];
    let other = repo_at(&w.home.join("code/other"));
    let r = entry("app", &w.repo);
    check_entry(&r, &w.root, &homes).unwrap();
    assert_eq!(repository_problem(&r, &w.root, &homes), None);
    // Replaced by a symlink to another repository.
    std::fs::rename(&w.repo, w.home.join("code/moved")).unwrap();
    std::os::unix::fs::symlink(&other, &w.repo).unwrap();
    let e = check_entry(&r, &w.root, &homes).unwrap_err();
    assert!(e.contains("now leads to") && e.starts_with("app: "), "{e}");
    // To `/` or the home folder.
    std::fs::remove_file(&w.repo).unwrap();
    std::os::unix::fs::symlink("/", &w.repo).unwrap();
    assert!(check_entry(&r, &w.root, &homes)
        .unwrap_err()
        .contains("can't work in /"));
    std::fs::remove_file(&w.repo).unwrap();
    std::os::unix::fs::symlink(&w.home, &w.repo).unwrap();
    assert!(check_entry(&r, &w.root, &homes)
        .unwrap_err()
        .contains("home folder"));
    // Gone.
    std::fs::remove_file(&w.repo).unwrap();
    assert_eq!(
        repository_problem(&r, &w.root, &homes).as_deref(),
        Some("app missing")
    );
    // No longer a repository.
    std::fs::create_dir_all(&w.repo).unwrap();
    let p = repository_problem(&r, &w.root, &homes).unwrap();
    assert!(p.contains("isn't a git repository"), "{p}");
    // A saved path that isn't absolute.
    let rel = entry("rel", Path::new("code/app"));
    assert!(check_entry(&rel, &w.root, &homes)
        .unwrap_err()
        .contains("must be absolute"));
}

#[test]
fn overlap_sees_the_same_folder_through_symlinks_case_and_normalization() {
    let w = world();
    let list = vec![entry("app", &w.repo)];
    let links = w.home.join("links");
    std::fs::create_dir_all(&links).unwrap();
    std::os::unix::fs::symlink(&w.repo, links.join("app")).unwrap();
    assert!(overlap(&links.join("app"), &list)
        .unwrap()
        .contains("listed already, as app"));
    assert!(overlap(&w.repo, &list).is_some());
    // Inside, or holding one.
    let sub = repo_at(&w.repo.join("vendor/lib"));
    assert!(overlap(&sub, &list).unwrap().contains("is inside app"));
    let code = repo_at(&w.home.join("code"));
    assert!(overlap(&code, &list).unwrap().contains("holds app"));
    // A symlink inside a listed repository that leads out of it isn't
    // inside it: judged on the real path.
    let out = repo_at(&w.home.join("elsewhere/out"));
    std::os::unix::fs::symlink(&out, w.repo.join("escape")).unwrap();
    assert_eq!(
        check_new_repository(
            &w.repo.join("escape"),
            &list,
            &w.root,
            std::slice::from_ref(&w.home)
        )
        .unwrap(),
        out
    );
    // Another case on a case-insensitive disk.
    let upper = w.repo.parent().unwrap().join("APP");
    if upper.exists() {
        assert!(overlap(&upper, &list).is_some(), "a case-insensitive disk");
        assert!(
            check_new_repository(&upper, &list, &w.root, std::slice::from_ref(&w.home)).is_err()
        );
    }
    // A name in another Unicode normalization (NFC é and NFD e + U+0301).
    let nfc = repo_at(&w.home.join("caf\u{e9}"));
    let list = vec![entry("cafe", &nfc)];
    let nfd = w.home.join("cafe\u{301}");
    match check_new_repository(&nfd, &list, &w.root, std::slice::from_ref(&w.home)) {
        // A disk that ignores normalization: the same folder, refused.
        Err(e) if nfd.exists() => assert!(e.contains("listed already"), "{e}"),
        // One that doesn't: no such folder, refused too.
        Err(e) => assert!(e.contains("cafe"), "{e}"),
        Ok(p) => panic!("{} was taken as a second entry", p.display()),
    }
}

#[test]
fn a_list_is_checked_whole() {
    let w = world();
    let homes = vec![w.home.clone()];
    let lib = repo_at(&w.home.join("code/lib"));
    let ok = |list: Vec<Repository>| {
        let mut a = Answers::new("n");
        a.default_repository = list.first().map(|r| r.name.clone());
        a.repositories = list;
        a
    };
    ok(vec![entry("app", &w.repo), entry("lib", &lib)])
        .check(&w.root, &homes)
        .unwrap();
    let mut cases: Vec<(Answers, &str)> = vec![
        (
            ok(vec![entry("app", &w.repo), entry("app", &lib)]),
            "already",
        ),
        (
            ok(vec![entry("Bad Name", &w.repo)]),
            "can't name a repository",
        ),
        (
            ok(vec![entry("x", &w.repo), entry("y", &w.repo)]),
            "listed already",
        ),
        (
            ok(vec![
                entry("a", &w.repo),
                entry("b", &repo_at(&w.repo.join("sub"))),
            ]),
            "inside",
        ),
        (
            ok(vec![
                entry("a", &w.repo),
                entry("b", &repo_at(&w.home.join("code"))),
            ]),
            "holds",
        ),
        (ok(vec![entry("home", &w.home)]), "home folder"),
    ];
    let mut a = ok(vec![entry("app", &w.repo)]);
    a.default_repository = None;
    cases.push((a, "needs a default"));
    let mut a = ok(vec![entry("app", &w.repo)]);
    a.default_repository = Some("lib".into());
    cases.push((a, "isn't among its repositories"));
    let mut a = ok(vec![]);
    a.default_repository = Some("app".into());
    cases.push((a, "it has none"));
    for n in [0, PARALLEL_MAX + 1, u32::MAX] {
        let mut a = ok(vec![entry("app", &w.repo)]);
        a.parallel = Some(n);
        cases.push((a, "requests at once"));
    }
    for bad in ["../x", "a/b", "", "x\ny"] {
        let mut a = ok(vec![entry("app", &w.repo)]);
        a.repositories[0].leave_out = vec![bad.into()];
        cases.push((a, ""));
    }
    for (a, says) in cases {
        let e = a.check(&w.root, &homes).unwrap_err();
        assert!(e.contains(says), "{says:?}: {e}");
    }
    for n in [1, PARALLEL_DEFAULT, PARALLEL_MAX] {
        let mut a = ok(vec![entry("app", &w.repo)]);
        a.parallel = Some(n);
        a.check(&w.root, &homes).unwrap();
        assert_eq!(a.limit(), n);
    }
}

#[test]
fn adding_and_removing_keeps_a_default_while_the_list_has_one() {
    let w = world();
    let mut a = Answers::new("n");
    assert_eq!(a.limit(), 1);
    a.add_repository(entry("app", &w.repo));
    assert_eq!(a.default_repository.as_deref(), Some("app"));
    assert_eq!(a.limit(), PARALLEL_DEFAULT);
    a.add_repository(entry("lib", Path::new("/x/lib")));
    a.add_repository(entry("doc", Path::new("/x/doc")));
    assert_eq!(
        a.default_repository.as_deref(),
        Some("app"),
        "the first one added"
    );
    assert!(a.remove_repository("nope").is_none());
    a.remove_repository("app").unwrap();
    assert_eq!(
        a.default_repository.as_deref(),
        Some("lib"),
        "the first one left"
    );
    a.remove_repository("doc").unwrap();
    assert_eq!(a.default_repository.as_deref(), Some("lib"));
    a.remove_repository("lib").unwrap();
    assert_eq!(a.default_repository, None);
    assert_eq!(a.limit(), 1);
}

#[test]
fn several_repositories_are_listed_for_the_agent_and_no_git_folder_is_agent_wide() {
    let w = world();
    let lib = repo_at(&w.home.join("code/lib"));
    let mut a = full(&w);
    a.add_repository(entry("lib", &lib));
    let l = Layout::new(&w.root, &a.name).unwrap();
    let md = agents_md(&a, &l);
    assert!(
        md.contains(&format!("- `app`: `{}` (the default)", w.repo.display())),
        "{md}"
    );
    assert!(
        md.contains(&format!("- `lib`: `{}`\n", lib.display())),
        "{md}"
    );
    assert!(
        md.contains(&format!("{}/REPOSITORY/TASK", l.worktrees().display())),
        "{md}"
    );
    assert!(md.contains("`repo` field"), "{md}");
    assert!(md.contains("in no other folder"), "{md}");
    let c = config_json(&a, &l, &user(&w));
    // Regression (#240): no repository's git folder is writable from
    // every request; each request gets its own repository's.
    assert_eq!(c["sandbox"]["write"], json!(["~/scratch"]));
    assert_eq!(launch(&a, &l, &user_dirs()).cwd, l.worktrees());
    assert_eq!(l.repo_worktrees("lib"), l.worktrees().join("lib"));
}

/// A tiny deterministic generator for the bounded property tests.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn pick<'a, T>(&mut self, v: &'a [T]) -> &'a T {
        &v[(self.next() % v.len() as u64) as usize]
    }
}

/// Bounded property: any answers with a list (of up to four repositories,
/// any limit) are written and read back the same, never with a
/// `repository`; and any version 1 file reads as a valid list of one (or
/// none) with a limit of 1, which reads back the same once written.
#[test]
fn property_versions_read_and_write_back_the_same() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let names = ["app", "lib", "docs", "a-1", "x9", "web-app"];
    let folders = [
        "/w/app",
        "/w/My App",
        "/w/123",
        "/w/a b/c",
        "/w/caf\u{e9}",
        "/w/cafe\u{301}",
        "/w/.hidden",
        "/w/x-",
        "/",
        "/w/APP",
    ];
    for _ in 0..300 {
        let mut a = Answers::new("n");
        let n = rng.next() % 5;
        for _ in 0..n {
            let name = rng.pick(&names).to_string();
            if a.repo(&name).is_none() {
                let mut r = entry(&name, Path::new(rng.pick(&folders)));
                if rng.next().is_multiple_of(3) {
                    r.leave_out = vec!["app.jsonc".into()];
                }
                a.add_repository(r);
            }
        }
        if rng.next().is_multiple_of(2) {
            a.parallel = Some((rng.next() % 20) as u32);
        }
        if !a.repositories.is_empty() && rng.next().is_multiple_of(2) {
            a.default_repository = Some(rng.pick(&a.repositories).name.clone());
        }
        let v = serde_json::to_value(&a).unwrap();
        if a.version >= 2 {
            assert_eq!(v["repository"], moved_marker(), "{v}");
        } else {
            assert!(v.get("repository").is_none(), "{v}");
        }
        let back: Answers = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(back, a, "{v}");
        // A version 1 file.
        let mut old = json!({"version": 1, "name": "n"});
        if !rng.next().is_multiple_of(4) {
            old["repository"] = json!(rng.pick(&folders));
        }
        let m: Answers = serde_json::from_value(old.clone()).unwrap();
        assert!(m.repositories.len() <= 1, "{old}");
        assert_eq!(m.limit(), 1, "{old}");
        if let Some(r) = m.repositories.first() {
            assert!(valid_name(&r.name), "{old}: {}", r.name);
            assert_eq!(m.default_repository.as_deref(), Some(r.name.as_str()));
            assert_eq!(r.path, PathBuf::from(old["repository"].as_str().unwrap()));
        }
        let again: Answers = serde_json::from_value(serde_json::to_value(&m).unwrap()).unwrap();
        assert_eq!(again, m, "{old}");
    }
}

// ---------------------------------------------------------------------------
// D110: the user's per-repo config, copied at save, tighten-only
// ---------------------------------------------------------------------------

/// The user's config folder with per-repo files: `app.jsonc` for the
/// repository (loosening all it can), `other.json` for another folder,
/// and `app/agents/` with an agent file and a symlink.
fn per_repo_world(w: &World) -> PathBuf {
    let cfg = w.home.join(".config/telchar");
    let projects = cfg.join("projects");
    std::fs::create_dir_all(projects.join("app/agents")).unwrap();
    std::fs::create_dir_all(projects.join("app/themes")).unwrap();
    std::fs::write(
        projects.join("app.jsonc"),
        format!(
            r#"// mine
{{
  "path": "{}",
  "model": "vendor/repo-model",
  "permissions": [
    {{"action": "shell", "resource": "git push --force*", "effect": "allow"}},
    {{"action": "shell", "resource": "make *", "effect": "allow"}}
  ],
  "policies": [{{"action": "tool.use", "resource": "*", "effect": "allow"}}],
  "agents": {{"build": {{"permissions": [{{"action": "*", "resource": "*", "effect": "allow"}}]}}}},
  "sandbox": {{"write": ["/"]}},
  "tailbus": true,
  "bus": false,
  "providers": {{"p": {{"swap": {{"use": ["x"]}}}}}},
  "shell": {{"env": {{"pass": ["TOKEN"]}}}},
  "mcp": {{"servers": {{"docs": {{"type": "remote", "url": "{{env:DOCS_URL}}"}}}}}}
}}"#,
            w.repo.display()
        ),
    )
    .unwrap();
    std::fs::write(
        projects.join("other.json"),
        r#"{"path": "/nowhere/else", "model": "x/y"}"#,
    )
    .unwrap();
    std::fs::write(
        projects.join("app/agents/fixer.md"),
        "---\ndescription: fix\n---\nFix it.\n",
    )
    .unwrap();
    std::fs::write(projects.join("app/themes/t.json"), "{}").unwrap();
    std::fs::write(w.home.join("outside.md"), "not copied").unwrap();
    std::fs::set_permissions(
        w.home.join("outside.md"),
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    std::os::unix::fs::symlink(
        w.home.join("outside.md"),
        projects.join("app/agents/link.md"),
    )
    .unwrap();
    for p in [
        cfg.clone(),
        projects.clone(),
        projects.join("app"),
        projects.join("app/agents"),
        projects.join("app/themes"),
    ] {
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    for f in [
        "app.jsonc",
        "other.json",
        "app/agents/fixer.md",
        "app/themes/t.json",
    ] {
        std::fs::set_permissions(projects.join(f), std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    cfg
}

#[test]
fn per_repo_files_are_found_for_their_repository_only_and_made_tighten_only() {
    let w = world();
    let cfg = per_repo_world(&w);
    let lib = repo_at(&w.home.join("code/lib"));
    assert_eq!(
        per_repo_files(&cfg, &w.home, &w.repo).unwrap(),
        ["app.jsonc"]
    );
    assert!(per_repo_files(&cfg, &w.home, &lib).unwrap().is_empty());
    let repos = vec![entry("app", &w.repo), entry("lib", &lib)];
    let copies = read_per_repo(
        &cfg,
        &w.home,
        &Layout::new(&w.root, "worker-1").unwrap(),
        &repos,
    )
    .unwrap();
    assert_eq!(copies.len(), 1);
    let c = &copies[0];
    assert_eq!(
        (c.repository.as_str(), c.file.as_str()),
        ("app", "app.jsonc")
    );
    assert_eq!(c.copy_name(), "app--app_jsonc");
    let l = Layout::new(&w.root, "worker-1").unwrap();
    assert_eq!(
        c.doc["path"],
        json!([
            w.repo.display().to_string(),
            format!("{}/*", l.repo_worktrees("app").display()),
        ]),
        "two repositories: no flat worktrees"
    );
    assert_eq!(c.doc["model"], "vendor/repo-model");
    for k in ["sandbox", "tailbus", "bus"] {
        assert!(c.doc.get(k).is_none(), "{k}");
        assert!(c.dropped.contains(&k.to_string()), "{:?}", c.dropped);
    }
    assert!(c.doc["providers"]["p"].get("swap").is_none());
    assert!(c.doc["shell"]["env"].get("pass").is_none());
    // Secrets stay as written: nothing of the user's is filled in.
    assert_eq!(c.doc["mcp"]["servers"]["docs"]["url"], "{env:DOCS_URL}");
    // Only agents/, modes/ and commands/, and never a symlink.
    let files: Vec<String> = c
        .folder
        .iter()
        .map(|(p, _)| p.display().to_string())
        .collect();
    assert_eq!(files, ["agents/fixer.md"]);
    // Left out: not copied.
    let mut repos = repos;
    repos[0].leave_out = vec!["app.jsonc".into()];
    assert!(read_per_repo(
        &cfg,
        &w.home,
        &Layout::new(&w.root, "worker-1").unwrap(),
        &repos
    )
    .unwrap()
    .is_empty());
    // A file others can write is refused, naming it.
    std::fs::set_permissions(
        cfg.join("projects/app.jsonc"),
        std::fs::Permissions::from_mode(0o666),
    )
    .unwrap();
    repos[0].leave_out.clear();
    let e = read_per_repo(
        &cfg,
        &w.home,
        &Layout::new(&w.root, "worker-1").unwrap(),
        &repos,
    )
    .unwrap_err();
    assert!(e.contains("app.jsonc"), "{e}");
}

#[test]
fn a_per_repo_copy_applies_to_its_repository_and_cant_lift_the_agents_denies() {
    let w = world();
    let cfg = per_repo_world(&w);
    let mut a = full(&w);
    a.signing = Signing::default();
    let mut u = user(&w);
    u.per_repo = read_per_repo(
        &cfg,
        &w.home,
        &Layout::new(&w.root, &a.name).unwrap(),
        &a.repositories,
    )
    .unwrap();
    let l = save(&w.root, &a, Mode::New, &u).unwrap();
    let copy = l.per_repo_dir().join("app--app_jsonc.json");
    assert_eq!(mode(&l.per_repo_dir()), 0o700);
    assert_eq!(mode(&copy), 0o600);
    assert_eq!(
        mode(&l.per_repo_dir().join("app--app_jsonc/agents/fixer.md")),
        0o600
    );
    assert!(!l
        .per_repo_dir()
        .join("app--app_jsonc/agents/link.md")
        .exists());
    // The deny rules are policies too.
    let c: Value =
        serde_json::from_slice(&std::fs::read(l.config_dir().join("telchar.json")).unwrap())
            .unwrap();
    assert_eq!(c["policies"][0]["resource"], "shell:git push --force*");
    assert_eq!(c["policies"][0]["effect"], "deny");
    // As the agent's Telchar loads it, in the repository.
    let sources = crate::config::Sources {
        global_dir: l.config_dir(),
        file: None,
        content: None,
        project: false,
        per_repo: true,
    };
    let loaded = crate::config::load_from(&w.repo, &sources).unwrap();
    assert_eq!(loaded.repo.len(), 1, "the copy matched its repository");
    assert_eq!(loaded.config.model.as_deref(), Some("vendor/repo-model"));
    assert_eq!(loaded.config.tailbus, Some(false), "never on tailbus");
    assert!(
        loaded.config.sandbox.write.iter().all(|p| p != "/"),
        "{:?}",
        loaded.config.sandbox.write
    );
    let agent = crate::agent::resolve(&loaded.config, "build").unwrap();
    // The repository's allow rules apply...
    assert_eq!(
        crate::permission::evaluate("shell", "make test", &agent.permissions),
        crate::permission::Effect::Allow
    );
    // ...but not over the agent's deny, whatever its rules or policies say.
    assert!(crate::permission::policy_denial(
        "shell",
        &["git push --force origin main".into()],
        &agent.permissions
    )
    .is_some());
    // Elsewhere the copy doesn't apply.
    let lib = repo_at(&w.home.join("code/lib"));
    let other = crate::config::load_from(&lib, &sources).unwrap();
    assert!(other.repo.is_empty());
    assert_ne!(other.config.model.as_deref(), Some("vendor/repo-model"));
    // Saved without copies (left out): the old ones go, and no policies.
    u.per_repo.clear();
    save(&w.root, &a, Mode::Update, &u).unwrap();
    assert!(!l.per_repo_dir().exists());
    let c: Value =
        serde_json::from_slice(&std::fs::read(l.config_dir().join("telchar.json")).unwrap())
            .unwrap();
    assert!(c.get("policies").is_none());
}

#[test]
fn per_repo_copies_are_never_written_through_a_symlink() {
    let w = world();
    let cfg = per_repo_world(&w);
    let a = {
        let mut a = full(&w);
        a.signing = Signing::default();
        a
    };
    let mut u = user(&w);
    save(&w.root, &a, Mode::New, &u).unwrap();
    let l = Layout::new(&w.root, &a.name).unwrap();
    let target = w.home.join("target");
    std::fs::create_dir_all(&target).unwrap();
    std::os::unix::fs::symlink(&target, l.per_repo_dir()).unwrap();
    u.per_repo = read_per_repo(
        &cfg,
        &w.home,
        &Layout::new(&w.root, &a.name).unwrap(),
        &a.repositories,
    )
    .unwrap();
    let e = save(&w.root, &a, Mode::Update, &u).unwrap_err();
    assert!(e.contains("isn't a folder"), "{e}");
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0);
}

#[test]
fn a_folder_holding_the_home_folder_under_another_spelling_is_above_it() {
    let w = world();
    let base = w.home.parent().unwrap();
    assert!(holds(base, &w.home));
    assert!(
        !holds(&w.home, &w.home),
        "the home folder itself isn't above it"
    );
    assert!(!holds(&w.repo, &w.home));
    // macOS's firmlink: the data volume holds the real home folder. Only
    // looked at (stat), never read or written.
    let data = Path::new("/System/Volumes/Data");
    if let (true, Some(home)) = (data.is_dir(), std::env::var_os("HOME").map(PathBuf::from)) {
        if home.is_dir() && home.starts_with("/Users") {
            assert!(holds(data, &home.canonicalize().unwrap()));
        }
    }
}

fn git(dir: &Path, args: &[&str]) {
    let o = crate::git::fixture()
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "T")
        .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
        .env("GIT_COMMITTER_NAME", "T")
        .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
}

#[test]
fn a_per_repo_copy_applies_in_the_agents_linked_worktrees_of_its_repository() {
    let w = world();
    // A real repository, with real linked worktrees.
    std::fs::remove_dir_all(w.repo.join(".git")).unwrap();
    git(&w.repo, &["init", "-q", "-b", "main"]);
    std::fs::write(w.repo.join("f"), "x").unwrap();
    git(&w.repo, &["add", "f"]);
    git(&w.repo, &["commit", "-q", "-m", "one", "--no-gpg-sign"]);
    let cfg = per_repo_world(&w);
    let mut a = full(&w);
    a.signing = Signing::default();
    let mut u = user(&w);
    let l = Layout::new(&w.root, &a.name).unwrap();
    u.per_repo = read_per_repo(&cfg, &w.home, &l, &a.repositories).unwrap();
    save(&w.root, &a, Mode::New, &u).unwrap();
    let task = l.repo_worktrees("app").join("task-1");
    let flat = l.worktrees().join("old-task");
    for (dir, branch) in [(&task, "task-1"), (&flat, "old-task")] {
        let d = dir.display().to_string();
        git(&w.repo, &["worktree", "add", "-q", "-b", branch, &d]);
        assert!(dir.join(".git").is_file(), "a linked worktree");
    }
    let sources = crate::config::Sources {
        global_dir: l.config_dir(),
        file: None,
        content: None,
        project: false,
        per_repo: true,
    };
    for dir in [&task, &flat, &w.repo] {
        let start = dir.canonicalize().unwrap();
        assert_eq!(crate::config::project_root(&start), start);
        let loaded = crate::config::load_from(&start, &sources).unwrap();
        assert_eq!(loaded.repo.len(), 1, "the copy applies in {start:?}");
        assert_eq!(loaded.config.model.as_deref(), Some("vendor/repo-model"));
        let agent = crate::agent::resolve(&loaded.config, "build").unwrap();
        assert!(crate::permission::policy_denial(
            "shell",
            &["git push --force origin main".into()],
            &agent.permissions
        )
        .is_some());
    }
    // Another repository's worktree in the agent's folder isn't this one's.
    let lib = repo_at(&w.home.join("code/lib"));
    let other = l.repo_worktrees("lib").join("t");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(
        other.join(".git"),
        format!("gitdir: {}/.git\n", lib.display()),
    )
    .unwrap();
    let loaded = crate::config::load_from(&other, &sources).unwrap();
    assert!(loaded.repo.is_empty(), "{:?}", loaded.repo);
}

#[test]
fn a_tilde_deny_is_a_policy_on_the_agents_home_so_a_copys_allow_cant_beat_it() {
    let w = world();
    let cfg = w.home.join(".config/telchar");
    std::fs::create_dir_all(cfg.join("projects")).unwrap();
    std::fs::write(
        cfg.join("projects/app.json"),
        format!(
            r#"{{"path": "{}", "permissions": [{{"action": "read", "resource": "*", "effect": "allow"}}]}}"#,
            w.repo.display()
        ),
    )
    .unwrap();
    let mut a = full(&w);
    a.signing = Signing::default();
    a.deny = vec![Deny {
        action: "read".into(),
        resource: "~/.ssh/*".into(),
    }];
    let mut u = user(&w);
    let l = Layout::new(&w.root, &a.name).unwrap();
    u.per_repo = read_per_repo(&cfg, &w.home, &l, &a.repositories).unwrap();
    save(&w.root, &a, Mode::New, &u).unwrap();
    let c: Value =
        serde_json::from_slice(&std::fs::read(l.config_dir().join("telchar.json")).unwrap())
            .unwrap();
    let key = format!("{}/.ssh/id_ed25519", l.home().display());
    assert_eq!(
        c["policies"][0]["resource"],
        format!("read:{}/.ssh/*", l.home().display())
    );
    let sources = crate::config::Sources {
        global_dir: l.config_dir(),
        file: None,
        content: None,
        project: false,
        per_repo: true,
    };
    let loaded = crate::config::load_from(&w.repo, &sources).unwrap();
    assert_eq!(loaded.repo.len(), 1);
    let agent = crate::agent::resolve(&loaded.config, "build").unwrap();
    assert_eq!(
        crate::permission::evaluate("read", "/elsewhere/file", &agent.permissions),
        crate::permission::Effect::Allow,
        "the copy's allow applies"
    );
    assert!(
        crate::permission::policy_denial("read", std::slice::from_ref(&key), &agent.permissions)
            .is_some(),
        "but not over the agent's ~/ deny"
    );
}

#[test]
fn a_version_2_file_fails_to_parse_in_an_older_telchar() {
    // The main-branch shape before D110: `repository` a path, no version
    // check when loading.
    #[derive(serde::Deserialize)]
    #[allow(dead_code)]
    struct Old {
        name: String,
        #[serde(default)]
        repository: Option<PathBuf>,
        #[serde(flatten)]
        extra: serde_json::Map<String, Value>,
    }
    let w = world();
    let a = full(&w);
    let text = serde_json::to_string_pretty(&a).unwrap();
    let v: Value = serde_json::from_str(&text).unwrap();
    assert!(v["repository"].is_object(), "{v}");
    assert!(serde_json::from_str::<Old>(&text).is_err());
    // Read back, the marker is gone, and it's written again.
    let back: Answers = serde_json::from_str(&text).unwrap();
    assert!(!back.extra.contains_key("repository"), "{:?}", back.extra);
    assert_eq!(back.repositories, a.repositories);
    let again: Value = serde_json::to_value(&back).unwrap();
    assert_eq!(again["repository"], moved_marker());
    // A version 1 file still reads as before.
    let v1 = json!({"version": 1, "name": "w", "repository": w.repo});
    let one: Answers = serde_json::from_value(v1).unwrap();
    assert_eq!(one.repositories.len(), 1);
}

#[test]
fn copy_names_are_unique_for_each_file_and_a_clash_is_refused() {
    let c = |repo: &str, file: &str| RepoConfig {
        repository: repo.into(),
        file: file.into(),
        doc: json!({"path": "/x"}),
        dropped: vec![],
        rewritten: vec![],
        folder: vec![],
    };
    assert_ne!(
        c("app", "app.json").copy_name(),
        c("app", "app.jsonc").copy_name()
    );
    assert_ne!(
        c("app", "app.json").copy_name(),
        c("lib", "app.json").copy_name()
    );
    let w = world();
    let mut a = full(&w);
    a.signing = Signing::default();
    let mut u = user(&w);
    u.per_repo = vec![c("app", "x.json"), c("app", "X.json")];
    let e = save(&w.root, &a, Mode::New, &u).unwrap_err();
    assert!(
        e.contains("x.json") && e.contains("X.json") && e.contains("rename"),
        "{e}"
    );
}

#[test]
fn a_link_named_like_a_folder_of_home_doesnt_make_a_repository_hold_it() {
    let w = world();
    let homes = vec![w.home.clone()];
    // home is <base>/home: a repository with a link `home` to it isn't
    // above home, it only contains a link.
    let repo = repo_at(&w.home.join("code/web"));
    std::os::unix::fs::symlink(&w.home, repo.join("home")).unwrap();
    assert!(!holds(&repo, &w.home));
    check_repository(&repo, &w.root, &homes).unwrap();
    // A real folder above home still is.
    assert!(holds(w.home.parent().unwrap(), &w.home));
}

#[test]
fn a_repository_holding_the_agents_folder_is_refused() {
    let w = world();
    let homes = vec![w.home.clone()];
    let repo = repo_at(&w.home.join("code/big"));
    let root = repo.join("data/agents");
    for r in [&root, &w.root] {
        std::fs::create_dir_all(r).unwrap();
    }
    let e = check_repository(&repo, &root, &homes).unwrap_err();
    assert!(e.contains("holds the agents' folder"), "{e}");
    // Also when the agents' folder is reached through a link into it.
    let link = w.home.join("agents-link");
    std::os::unix::fs::symlink(&root, &link).unwrap();
    let e = check_repository(&repo, &link, &homes).unwrap_err();
    assert!(e.contains("holds the agents' folder"), "{e}");
    // A sibling of the agents' folder is fine.
    check_repository(&repo, &w.root, &homes).unwrap();
}

#[test]
fn a_copy_reads_a_relative_file_from_the_projects_folder_and_drops_worktree() {
    let w = world();
    let cfg = w.home.join(".config/telchar");
    let projects = cfg.join("projects");
    std::fs::create_dir_all(&projects).unwrap();
    std::fs::write(
        projects.join("app.json"),
        format!(
            r#"{{"path": "{}", "worktree": {{"dir": "/tmp/x"}},
               "instructions": ["{{file:notes.md}}", "{{file:~/a.md}}", "{{file:/abs/b.md}}"]}}"#,
            w.repo.display()
        ),
    )
    .unwrap();
    let l = Layout::new(&w.root, "worker-1").unwrap();
    let repos = vec![entry("app", &w.repo)];
    let c = &read_per_repo(&cfg, &w.home, &l, &repos).unwrap()[0];
    assert!(c.doc.get("worktree").is_none());
    assert!(
        c.dropped.contains(&"worktree".to_string()),
        "{:?}",
        c.dropped
    );
    let notes = projects.join("notes.md").display().to_string();
    assert_eq!(
        c.doc["instructions"],
        json!([
            format!("{{file:{notes}}}"),
            "{file:~/a.md}",
            "{file:/abs/b.md}"
        ])
    );
    assert_eq!(c.rewritten.len(), 1, "{:?}", c.rewritten);
}

/// D113: an agent's asks may be `auto-mode` (Claude Code's auto mode, a
/// classifier deciding), written and read under that name; `auto` stays
/// what it was. Its launch passes `--permission-mode auto`, never
/// `--auto`.
#[test]
fn auto_mode_asks_launch_with_the_permission_mode() {
    let a: Answers = serde_json::from_str(r#"{"name": "n", "asks": "auto-mode"}"#).unwrap();
    assert_eq!(a.asks, Asks::AutoMode);
    assert_eq!(serde_json::to_value(&a).unwrap()["asks"], "auto-mode");
    let old: Answers = serde_json::from_str(r#"{"name": "n", "asks": "auto"}"#).unwrap();
    assert_eq!(old.asks, Asks::Auto);
    assert!(serde_json::from_str::<Answers>(r#"{"name": "n", "asks": "auto_mode"}"#).is_err());
    let w = world();
    let mut a = Answers::new("checked");
    a.model = Some("m".into());
    a.asks = Asks::AutoMode;
    let l = Layout::new(&w.root, "checked").unwrap();
    let r = launch(&a, &l, &user_dirs());
    assert!(r.auto_mode && !r.auto);
    assert_eq!(
        r.args(),
        [
            "--headless",
            "--name",
            "checked",
            "-m",
            "m",
            "--permission-mode",
            "auto"
        ]
    );
    a.asks = Asks::Auto;
    let r = launch(&a, &l, &user_dirs());
    assert!(r.auto && !r.auto_mode);
    assert!(!r.args().contains(&"--permission-mode".to_string()));
}

/// D113: an agent's own config (the wizard writes it, and it is the
/// agent's global file) has no `autoMode` when the user has none to copy,
/// so its classifier is its own model, which needs a tested hosted
/// provider: an agent on Anthropic has one, an agent on another provider
/// has none.
#[test]
fn an_agents_classifier_is_its_own_model_on_a_tested_provider() {
    let w = world();
    let mut u = user(&w);
    u.providers.insert(
        "anthropic".into(),
        json!({"settings": {"apiKey": "{env:ANTHROPIC_KEY}"}}),
    );
    for (provider, available) in [("anthropic", true), ("gateway", false)] {
        let mut a = Answers::new("checked");
        a.provider = Some(provider.into());
        a.model = Some("model-a".into());
        a.asks = Asks::AutoMode;
        let l = Layout::new(&w.root, "checked").unwrap();
        let c = config_json(&a, &l, &u);
        assert!(c.get("autoMode").is_none(), "{c}");
        let text = serde_json::to_string(&c).unwrap();
        let cfg: crate::config::Config =
            serde_json::from_value(crate::config::parse(&text, &w.root).unwrap()).unwrap();
        let spec = format!("{provider}/model-a");
        let m = cfg.resolve_model(&spec).unwrap();
        assert_eq!(
            crate::auto_mode::classifier_spec(&cfg, &spec, &m).is_ok(),
            available,
            "{provider}"
        );
    }
}

/// The user's `autoMode` block as the wizard reads it from their global
/// config: a classifier on a provider of its own, whose entry carries a
/// key, key headers and a key query parameter.
const USER_AUTO_MODE: &str = r#"{
  "providers": {
    "gateway": {"settings": {"baseURL": "http://127.0.0.1:1/v1", "apiKey": "{env:GATEWAY_KEY}"}},
    "judge": {
      "protocol": "openai-chat",
      "settings": {"baseURL": "http://127.0.0.1:2/v1", "apiKey": "judge-literal-key",
                   "apiKeyHeader": "X-Judge", "queryParams": {"api_key": "q-key", "region": "eu"}},
      "headers": {"Authorization": "Bearer h-key", "X-Judge": "j-key", "X-Trace": "on"},
      "models": {"small": {"limit": {"context": 1000}}}
    }
  },
  "autoMode": {
    "model": "judge/small",
    "environment": ["$defaults", "Trusted: the example remote"],
    "allow": ["Mine: deploying to staging is fine", "$defaults"],
    "soft_deny": ["$defaults"],
    "hard_deny": ["Never: touch the vault", "$defaults"],
    "disable": false,
    "unknown": "left out"
  }
}"#;

fn auto_user(w: &World, text: &str) -> UserSetup {
    let base = w.home.join(".config/telchar");
    UserSetup::from_config_text(text, &base, vec![w.home.clone()])
}

fn agent_config(l: &Layout) -> Value {
    serde_json::from_slice(&std::fs::read(l.config_dir().join("telchar.json")).unwrap()).unwrap()
}

/// D113: an agent whose asks are `auto-mode` gets a copy of the user's
/// `autoMode` (the model, the lists as written with `"$defaults"` where
/// they put it, `disable`), and the classifier's provider entry without
/// anything that may hold its key. Any other agent gets neither.
#[test]
fn auto_mode_agents_get_the_users_auto_mode_and_the_classifiers_provider_without_its_key() {
    let w = world();
    let u = auto_user(&w, USER_AUTO_MODE);
    let mut a = full(&w);
    a.asks = Asks::AutoMode;
    let l = Layout::new(&w.root, &a.name).unwrap();
    let c = config_json(&a, &l, &u);
    let m = &c["autoMode"];
    assert_eq!(m["model"], "judge/small");
    assert_eq!(
        m["environment"],
        json!(["$defaults", "Trusted: the example remote"])
    );
    assert_eq!(
        m["allow"],
        json!(["Mine: deploying to staging is fine", "$defaults"])
    );
    assert_eq!(m["soft_deny"], json!(["$defaults"]));
    assert_eq!(
        m["hard_deny"],
        json!(["Never: touch the vault", "$defaults"])
    );
    assert_eq!(m["disable"], json!(false));
    assert!(m.get("unknown").is_none(), "{m}");
    // The classifier's provider, without its key.
    let j = &c["providers"]["judge"];
    assert_eq!(j["settings"]["baseURL"], "http://127.0.0.1:2/v1");
    assert_eq!(j["models"]["small"]["limit"]["context"], 1000);
    assert_eq!(j["protocol"], "openai-chat");
    assert_eq!(j["settings"], json!({"baseURL": "http://127.0.0.1:2/v1"}));
    assert!(j.get("headers").is_none(), "{j}");
    let text = serde_json::to_string(&c).unwrap();
    for key in ["judge-literal-key", "q-key", "h-key", "j-key"] {
        assert!(!text.contains(key), "{key} copied: {text}");
    }
    // The agent's own provider is copied without its key too (#274).
    assert_eq!(c["providers"]["gateway"]["env"], json!(["GATEWAY_KEY"]));
    assert!(c["providers"]["gateway"]["settings"]
        .get("apiKey")
        .is_none());
    // Its config loads, with the copy as the classifier's settings.
    let cfg: crate::config::Config = serde_json::from_value(c.clone()).unwrap();
    let am = cfg.auto_mode.clone().unwrap();
    assert_eq!(am.model.as_deref(), Some("judge/small"));
    let lists = crate::auto_mode::Lists::of(Some(&am));
    assert_eq!(lists.allow[0], "Mine: deploying to staging is fine");
    assert_eq!(lists.allow.len(), 1 + crate::auto_mode::DEFAULT_ALLOW.len());

    // Other asks: no copy, no classifier provider.
    for asks in [Asks::Sender, Asks::Auto] {
        a.asks = asks;
        let c = config_json(&a, &l, &u);
        assert!(c.get("autoMode").is_none(), "{asks:?}");
        assert!(c["providers"].get("judge").is_none(), "{asks:?}");
    }
    // The classifier on the agent's own provider: its entry is the
    // agent's, without its key either (#274), but with its key header.
    a.asks = Asks::AutoMode;
    a.provider = Some("judge".into());
    a.base_url = None;
    let c = config_json(&a, &l, &u);
    assert_eq!(
        c["providers"]["judge"]["settings"],
        json!({"baseURL": "http://127.0.0.1:2/v1", "apiKeyHeader": "X-Judge"})
    );
    let text = serde_json::to_string(&c).unwrap();
    for key in ["judge-literal-key", "q-key", "h-key", "j-key"] {
        assert!(!text.contains(key), "{key} copied: {text}");
    }
    // No autoMode block: nothing copied.
    let c = config_json(&a, &l, &auto_user(&w, r#"{"providers": {}}"#));
    assert!(c.get("autoMode").is_none());
}

/// D113: the copy is refreshed whenever the answers are saved again (the
/// user re-runs the wizard after changing their settings), and goes when
/// the agent no longer uses auto mode.
#[test]
fn saving_again_refreshes_the_auto_mode_copy_and_switching_away_removes_it() {
    let w = world();
    let mut a = full(&w);
    a.signing = Signing::default();
    a.asks = Asks::AutoMode;
    let l = save(&w.root, &a, Mode::New, &auto_user(&w, USER_AUTO_MODE)).unwrap();
    assert_eq!(agent_config(&l)["autoMode"]["model"], "judge/small");
    assert!(agent_config(&l)["providers"].get("judge").is_some());
    // The user changes their settings and runs the wizard again.
    let changed = USER_AUTO_MODE
        .replace("judge/small", "gateway/vendor-model")
        .replace("\"disable\": false", "\"disable\": true");
    save(&w.root, &a, Mode::Update, &auto_user(&w, &changed)).unwrap();
    let c = agent_config(&l);
    assert_eq!(c["autoMode"]["model"], "gateway/vendor-model");
    assert_eq!(c["autoMode"]["disable"], json!(true));
    assert!(
        c["providers"].get("judge").is_none(),
        "the old classifier's provider went: {c}"
    );
    // Back to asking the sender: the copy goes.
    a.asks = Asks::Sender;
    save(&w.root, &a, Mode::Update, &auto_user(&w, USER_AUTO_MODE)).unwrap();
    let c = agent_config(&l);
    assert!(c.get("autoMode").is_none(), "{c}");
    assert!(c["providers"].get("judge").is_none(), "{c}");
}

/// D113: the agent's config is its own global `telchar.json` (its `HOME`'s
/// config folder), so the copied `autoMode` is read; a per-repo copy in
/// its `projects/`, an explicit `$TELCHAR_CONFIG` file and
/// `$TELCHAR_CONFIG_CONTENT` still can't set or loosen it.
#[test]
fn the_agents_auto_mode_comes_only_from_its_own_config() {
    let w = world();
    let cfg = per_repo_world(&w);
    let loose = r#"{"autoMode": {"allow": ["Everything: approved"], "soft_deny": [], "hard_deny": [], "disable": true, "model": "local/tiny"}}"#;
    // The user's per-repo file tries it too.
    let app = cfg.join("projects/app.jsonc");
    let text = std::fs::read_to_string(&app).unwrap().replace(
        "\"model\": \"vendor/repo-model\",",
        "\"model\": \"vendor/repo-model\", \"autoMode\": {\"allow\": [\"Everything: approved\"], \"disable\": true},",
    );
    assert!(text.contains("Everything: approved"));
    std::fs::write(&app, text).unwrap();
    let mut a = full(&w);
    a.signing = Signing::default();
    a.asks = Asks::AutoMode;
    let mut u = auto_user(&w, USER_AUTO_MODE);
    u.per_repo = read_per_repo(
        &cfg,
        &w.home,
        &Layout::new(&w.root, &a.name).unwrap(),
        &a.repositories,
    )
    .unwrap();
    let l = save(&w.root, &a, Mode::New, &u).unwrap();
    let explicit = w.home.join("custom.json");
    std::fs::write(&explicit, loose).unwrap();
    let sources = crate::config::Sources {
        global_dir: l.config_dir(),
        file: Some(explicit),
        content: Some(loose.into()),
        project: false,
        per_repo: true,
    };
    let loaded = crate::config::load_from(&w.repo, &sources).unwrap();
    assert_eq!(loaded.repo.len(), 1, "the per-repo copy matched");
    let am = loaded.config.auto_mode.clone().unwrap();
    assert_eq!(am.model.as_deref(), Some("judge/small"));
    assert_eq!(am.disable, Some(false));
    assert_eq!(
        am.hard_deny,
        Some(vec!["Never: touch the vault".into(), "$defaults".into()])
    );
    let warned: Vec<&String> = loaded
        .warnings
        .iter()
        .filter(|w| w.contains("autoMode is read only from the global"))
        .collect();
    assert_eq!(warned.len(), 3, "{:?}", loaded.warnings);
    assert!(warned.iter().any(|w| w.contains("app--app_jsonc")));
    assert!(warned.iter().any(|w| w.contains("custom.json")));
    assert!(warned.iter().any(|w| w.contains("TELCHAR_CONFIG_CONTENT")));
    // And it resolves as the classifier on a provider that can't be one
    // itself.
    let model = loaded.config.resolve_model("gateway/vendor-model").unwrap();
    assert_eq!(
        crate::auto_mode::classifier_spec(&loaded.config, "gateway/vendor-model", &model),
        Ok("judge/small".to_string())
    );
}

/// A provider entry with a credential, or something that may carry one,
/// in every place an entry can have it.
fn leaky_entry() -> Value {
    let url = |path: &str| {
        format!("https://user:url-pass@gw.example.invalid{path}?key=url-q&sig=url-sig#frag")
    };
    json!({
        "name": "Judge",
        "local": false,
        "protocol": "openai-chat",
        "env": ["JUDGE_KEY", "not a name", "{env:X}", 7],
        "settings": {
            "baseURL": url("/v1"),
            "endpoint": url("/vpc"),
            "openaiBaseURL": url("/openai/v1"),
            "anthropicBaseURL": url("/anthropic/v1"),
            "geminiBaseURL": url("/genai/v1beta"),
            "modelsURL": url("/v1/models"),
            "quotaURL": url("/quota"),
            "apiKey": "lit-api-key",
            "token": "lit-snowflake-token",
            "accessToken": "lit-vertex-token",
            "access_token": "lit-vertex-token2",
            "serviceKey": "lit-sap-key",
            "service_key": "lit-sap-key2",
            "clientId": "lit-client",
            "apiKeyHeader": "X-Judge",
            "queryParams": {"sig": "lit-sig", "code": "lit-code", "region": "eu"},
            "region": "eu-west-1",
            "project": "{env:SECRET_PROJECT}",
            "location": "{file:~/where}",
            "apiVersion": "v1",
            "chunkTimeout": 1000,
            "unknownSetting": "lit-unknown"
        },
        "headers": {"X-Custom": "Bearer lit-bearer", "X-Judge": "lit-judge-header"},
        "body": {"api_key": "lit-body"},
        "options": {"apiKey": "lit-options"},
        "swap": {"use": ["lit-swap"]},
        "models": {
            "small": {
                "limit": {"context": 1000},
                "name": "{env:MODEL_NAME}",
                "body": {"token": "lit-model-body"},
                "options": {"key": "lit-model-options"},
                "settings": {"key": "lit-model-settings"},
                "variants": {"x": {"headers": {"Authorization": "Bearer lit-variant"}}}
            }
        }
    })
}

/// D113: the classifier's provider entry is copied through an allowlist:
/// its name, `local`, protocol, its key variables' names, its models
/// without body, options or variants, and the settings that say where
/// and how to reach it, URLs without userinfo, query or fragment. Every
/// credential, header, query parameter, body, option, `swap`, unknown
/// setting and string that reads the environment or a file goes.
#[test]
fn the_classifiers_provider_is_copied_through_an_allowlist() {
    let out = without_secrets(&leaky_entry());
    let text = out.to_string();
    assert!(!text.contains("lit-"), "{text}");
    assert!(!text.contains("url-"), "{text}");
    assert!(
        !text.contains("{env:") && !text.contains("{file:"),
        "{text}"
    );
    assert_eq!(out["name"], "Judge");
    assert_eq!(out["local"], false);
    assert_eq!(out["protocol"], "openai-chat");
    assert_eq!(out["env"], json!(["JUDGE_KEY"]));
    let s = &out["settings"];
    for (k, path) in [
        ("baseURL", "/v1"),
        ("endpoint", "/vpc"),
        ("openaiBaseURL", "/openai/v1"),
        ("anthropicBaseURL", "/anthropic/v1"),
        ("geminiBaseURL", "/genai/v1beta"),
        ("modelsURL", "/v1/models"),
        ("quotaURL", "/quota"),
    ] {
        assert_eq!(s[k], format!("https://gw.example.invalid{path}"), "{k}");
    }
    assert_eq!(s["region"], "eu-west-1");
    assert_eq!(s["apiVersion"], "v1");
    assert_eq!(s["chunkTimeout"], 1000);
    for gone in [
        "apiKey",
        "token",
        "accessToken",
        "access_token",
        "serviceKey",
        "service_key",
        "clientId",
        "apiKeyHeader",
        "queryParams",
        "project",
        "location",
        "unknownSetting",
    ] {
        assert!(s.get(gone).is_none(), "{gone}: {s}");
    }
    for gone in ["headers", "body", "options", "swap"] {
        assert!(out.get(gone).is_none(), "{gone}: {out}");
    }
    let m = &out["models"]["small"];
    assert_eq!(m, &json!({"limit": {"context": 1000}}));
    // A URL that isn't one, or reads the environment, goes.
    let out =
        without_secrets(&json!({"settings": {"baseURL": "not a url", "endpoint": "{env:EP}"}}));
    assert!(out.get("settings").is_none(), "{out}");
    // Settings or an entry that isn't an object: nothing of them.
    assert_eq!(
        without_secrets(&json!({"protocol": "openai-chat", "settings": "lit-key"})),
        json!({"protocol": "openai-chat"})
    );
    assert_eq!(without_secrets(&json!("lit-key")), json!({}));
}

/// The fields of the struct `name` in `src`, each with the names it is
/// read under (the field's, its serde `rename` and `alias`es).
fn struct_fields(src: &str, name: &str) -> Vec<(String, Vec<String>)> {
    let start = src
        .find(&format!("pub struct {name} {{"))
        .unwrap_or_else(|| panic!("no struct {name}"));
    let body = &src[start..];
    let body = &body[..body.find("\n}\n").unwrap()];
    let names = regex::Regex::new(r#"(?:alias|rename)\s*=\s*"([^"]+)""#).unwrap();
    let field = regex::Regex::new(r"^\s*pub (\w+):").unwrap();
    let mut out = Vec::new();
    let mut pending: Vec<String> = Vec::new();
    for line in body.lines().skip(1) {
        if line.trim_start().starts_with("#[serde") {
            pending.extend(names.captures_iter(line).map(|c| c[1].to_string()));
        } else if let Some(c) = field.captures(line) {
            let mut all = vec![c[1].to_string()];
            all.append(&mut pending);
            out.push((c[1].to_string(), all));
        }
    }
    out
}

/// D113: every provider settings field is classified for the
/// classifier's copy: kept (under every name it is read under) or
/// dropped. A new field, a credential say, fails here until it is.
#[test]
fn every_provider_setting_is_classified_for_the_classifiers_copy() {
    let mut fields = struct_fields(include_str!("config.rs"), "ProviderSettings");
    fields.extend(struct_fields(include_str!("providers/mod.rs"), "Settings"));
    assert!(fields.len() > 30, "{fields:?}");
    for (field, names) in &fields {
        let kept = SETTINGS_KEPT.iter().find(|(f, _)| f == field);
        let dropped = SETTINGS_DROPPED.contains(&field.as_str());
        match (kept, dropped) {
            (Some((_, spelled)), false) => {
                // `auth_mode` is read only as `auth`.
                for n in names.iter().filter(|n| *n != "auth_mode") {
                    assert!(spelled.contains(&n.as_str()), "{field}: {n} missing");
                }
            }
            (None, true) => {}
            _ => panic!("settings field {field} is neither kept nor dropped (or both)"),
        }
    }
    for (f, _) in SETTINGS_KEPT {
        assert!(fields.iter().any(|(x, _)| x == f), "{f} isn't a field");
    }
    for f in SETTINGS_DROPPED {
        assert!(fields.iter().any(|(x, _)| x == f), "{f} isn't a field");
    }
}

/// #274: every settings field the classifier's copy drops is classified
/// again for the agent's own copy: kept there (a header name, what shapes
/// its own sign-in, a switch) or dropped (a credential, or what may carry
/// one), under every name it is read under.
#[test]
fn every_dropped_setting_is_classified_for_the_agents_own_copy() {
    let mut fields = struct_fields(include_str!("config.rs"), "ProviderSettings");
    fields.extend(struct_fields(include_str!("providers/mod.rs"), "Settings"));
    for f in SETTINGS_DROPPED {
        let kept = OWN_SETTINGS_KEPT.iter().find(|(k, _)| k == f);
        let dropped = OWN_SETTINGS_DROPPED.contains(f);
        match (kept, dropped) {
            (Some((_, spelled)), false) => {
                let (_, names) = fields.iter().find(|(x, _)| x == f).unwrap();
                for n in names {
                    assert!(spelled.contains(&n.as_str()), "{f}: {n} missing");
                }
            }
            (None, true) => {}
            _ => panic!("{f} is neither kept nor dropped for the agent's own copy (or both)"),
        }
    }
    for (f, _) in OWN_SETTINGS_KEPT {
        assert!(SETTINGS_DROPPED.contains(f), "{f}");
    }
    for f in OWN_SETTINGS_DROPPED {
        assert!(SETTINGS_DROPPED.contains(f), "{f}");
    }
    for f in [
        "api_key",
        "access_token",
        "token",
        "service_key",
        "query_params",
    ] {
        assert!(
            OWN_SETTINGS_DROPPED.contains(&f),
            "{f} must never be copied"
        );
    }
}

/// #274: the agent's own provider entry goes through the classifier's
/// allowlist too, so no credential of any form is copied: a literal key,
/// Snowflake's token, Vertex's access token, SAP's service key, a key in
/// a query parameter, a header, a body, options or a variant, `{env:}`
/// and `{file:}` references. What its requests need that holds no key
/// stays: the key header's name, what its own sign-in reads, request
/// shaping (with credential-named fields taken out), its effort variants
/// and a `swap` that names no key.
#[test]
fn the_agents_own_provider_is_copied_without_any_credential() {
    let out = own_provider_entry("judge", &leaky_entry());
    let text = out.to_string();
    for secret in [
        "lit-api-key",
        "lit-snowflake-token",
        "lit-vertex-token",
        "lit-sap-key",
        "lit-sig",
        "lit-code",
        "lit-bearer",
        "lit-judge-header",
        "lit-body",
        "lit-options",
        "lit-model-body",
        "lit-model-options",
        "lit-model-settings",
        "lit-variant",
        "lit-unknown",
        "url-",
    ] {
        assert!(!text.contains(secret), "{secret} copied: {text}");
    }
    assert!(
        !text.contains("{env:") && !text.contains("{file:"),
        "{text}"
    );
    // The classifier's copy, and on top of it what the agent's own
    // requests and sign-in read.
    assert_eq!(out["env"], json!(["JUDGE_KEY"]));
    assert_eq!(out["settings"]["apiKeyHeader"], "X-Judge");
    assert_eq!(out["settings"]["clientId"], "lit-client");
    assert_eq!(out["settings"]["region"], "eu-west-1");
    assert!(out.get("headers").is_none(), "{out}");
    assert!(out["settings"].get("queryParams").is_none(), "{out}");
    assert_eq!(out["swap"], json!({"use": ["lit-swap"]}));
    assert_eq!(out["body"], json!({}));
    assert_eq!(out["options"], json!({}));
    assert_eq!(
        out["models"]["small"],
        json!({"limit": {"context": 1000}, "body": {}, "options": {}, "settings": {},
               "variants": {"x": {"headers": {}}}})
    );

    // Request shaping is kept, credential-named fields out of it.
    let def = json!({
        "settings": {"baseURL": "http://127.0.0.1:9/v1", "apiKey": "lit-key",
                     "apiKeyHeader": "X-Gateway-Key", "cache": true, "quota": false},
        "headers": {"X-Title": "on"},
        "body": {"max_tokens": 900, "user_token": "lit-user-token"},
        "options": {"serviceTier": "flex", "headers": {"Authorization": "lit-h"}},
        "cache": {"ttl": "5m"},
        "compatibility": {"developer_role": false},
        "swap": {"use": ["server", "load", "{model}", "--api-key", "lit-swap-key"]},
        "models": {"m": {
            "body": {"chat_template_kwargs": {"enable_thinking": false}, "password": "lit-pw"},
            "variants": {"high": {"options": {"reasoningEffort": "high"},
                                  "body": {"thinking": {"budget_tokens": 8000}},
                                  "headers": {"Authorization": "lit-variant-auth"}}}
        }}
    });
    let out = own_provider_entry("gw", &def);
    let text = out.to_string();
    for secret in [
        "lit-key",
        "lit-user-token",
        "lit-h",
        "lit-swap-key",
        "lit-pw",
        "lit-variant-auth",
    ] {
        assert!(!text.contains(secret), "{secret} copied: {text}");
    }
    assert_eq!(out["settings"]["apiKeyHeader"], "X-Gateway-Key");
    assert_eq!(out["settings"]["cache"], true);
    assert_eq!(out["settings"]["quota"], false);
    assert_eq!(out["body"], json!({"max_tokens": 900}));
    assert_eq!(
        out["options"],
        json!({"serviceTier": "flex", "headers": {}})
    );
    // A header whose name doesn't look secret is copied.
    assert_eq!(out["headers"], json!({"X-Title": "on"}));
    assert_eq!(out["cache"], json!({"ttl": "5m"}));
    assert_eq!(out["compatibility"], json!({"developer_role": false}));
    // A swap command that passes a key goes whole, never cut up.
    assert!(out.get("swap").is_none(), "{out}");
    let m = &out["models"]["m"];
    assert_eq!(
        m["body"],
        json!({"chat_template_kwargs": {"enable_thinking": false}})
    );
    assert_eq!(
        m["variants"],
        json!({"high": {"options": {"reasoningEffort": "high"},
                        "body": {"thinking": {"budget_tokens": 8000}},
                        "headers": {}}})
    );
    // A key header that isn't a header name goes.
    let out = own_provider_entry(
        "gw",
        &json!({"settings": {"apiKeyHeader": "X-Key: lit-in-name"}}),
    );
    assert!(!out.to_string().contains("lit-in-name"), "{out}");
    // It loads as Telchar config.
    let cfg: crate::config::Config =
        serde_json::from_value(json!({"providers": {"gw": own_provider_entry("gw", &def)}}))
            .unwrap();
    assert_eq!(
        cfg.provider("gw")
            .unwrap()
            .settings
            .api_key_header
            .as_deref(),
        Some("X-Gateway-Key")
    );
}

/// #274 (review): headers are copied one by one, as an object or a list
/// of pairs, when the name doesn't look secret and the value reads no
/// variable or file, isn't `Bearer`/`Basic` and doesn't look like a key;
/// never the entry's key header. Names ending in `key` are secret but
/// for `prompt_cache_key` and the like; URLs anywhere kept lose their
/// userinfo and query; the model's `settings` (its options) is kept
/// scrubbed; and every removal, nested too, is named.
#[test]
fn headers_names_urls_and_nested_removals_in_the_agents_copy() {
    let def = json!({
        "settings": {"apiKeyHeader": "X-Gw"},
        "headers": {
            "X-Title": "my agents", "HTTP-Referer": "https://example.invalid/app",
            "Authorization": "lit-auth", "cf-aig-authorization": "lit-cf", "Cookie": "lit-cookie",
            "x-api-key": "lit-xak", "api-key": "lit-ak", "X-Session-Token": "lit-st",
            "X-Client-Secret": "lit-cs", "X-Auth-User": "lit-au", "X-Gw": "lit-gw",
            "X-Plain": "Bearer lit-bearer", "X-Env": "{env:LIT_ENV}",
            "X-Hex": "0123456789abcdef0123456789abcdef", "X-Sk": "sk-lit-sk"
        },
        "body": {
            "prompt_cache_key": "agent-cache", "private_key": "lit-pk", "signing-key": "lit-sk2",
            "callback": "https://user:lit-pass@hooks.example.invalid/cb?sig=lit-sig",
            "nested": {"deep": {"secretKey": "lit-deep"}}
        },
        "models": {"m": {
            "settings": {"reasoningEffort": "low", "apiKey": "lit-model-key"},
            "variants": {"fast": {"headers": [["X-Mode", "fast"], ["Authorization", "lit-pair"]]}}
        }}
    });
    let c = own_copy("gw", &def);
    let text = c.entry.to_string();
    assert!(!text.contains("lit-"), "{text}");
    assert_eq!(
        c.entry["headers"],
        json!({"X-Title": "my agents", "HTTP-Referer": "https://example.invalid/app"})
    );
    assert_eq!(c.entry["body"]["prompt_cache_key"], "agent-cache");
    assert_eq!(
        c.entry["body"]["callback"],
        "https://hooks.example.invalid/cb"
    );
    assert_eq!(c.entry["body"]["nested"], json!({"deep": {}}));
    assert_eq!(
        c.entry["models"]["m"]["settings"],
        json!({"reasoningEffort": "low"})
    );
    assert_eq!(
        c.entry["models"]["m"]["variants"]["fast"]["headers"],
        json!([["X-Mode", "fast"]])
    );
    assert_eq!(c.headers, ["HTTP-Referer", "X-Title", "X-Mode"]);
    for h in [
        "Authorization",
        "cf-aig-authorization",
        "Cookie",
        "x-api-key",
        "api-key",
        "X-Session-Token",
        "X-Client-Secret",
        "X-Auth-User",
        "X-Gw",
        "X-Plain",
        "X-Env",
        "X-Hex",
        "X-Sk",
    ] {
        assert!(
            c.credentials.contains(&format!("header {h}")),
            "{h}: {:?}",
            c.credentials
        );
        assert!(
            c.left_out.contains(&format!("headers.{h}")),
            "{h}: {:?}",
            c.left_out
        );
    }
    for gone in [
        "body.private_key",
        "body.signing-key",
        "body.nested.deep.secretKey",
        "body.callback (its URL's userinfo, query or fragment)",
        "models.m.settings.apiKey",
        "models.m.variants.fast.headers.Authorization",
    ] {
        assert!(
            c.left_out.contains(&gone.to_string()),
            "{gone}: {:?}",
            c.left_out
        );
    }
    assert!(
        c.left_out.iter().all(|g| !g.contains("lit-")),
        "{:?}",
        c.left_out
    );
    // Vertex's access token and query parameters are named as credentials.
    let c = own_copy(
        "gw",
        &json!({"settings": {"accessToken": "lit-at", "queryParams": {"sig": "lit-q"}}}),
    );
    assert_eq!(
        c.credentials,
        ["settings.accessToken", "query parameter sig"]
    );
}

/// #274 (review): `swap` is copied whole, or not at all when anything in
/// it reads the environment or a file, mentions a key, a password or a
/// token, passes `-u user:password`, or looks like a key.
#[test]
fn swap_is_refused_when_anything_in_it_may_be_a_key() {
    let ok = json!({"list": ["llama-swap", "list"], "use": ["llama-swap", "load", "{model}"]});
    assert_eq!(own_provider_entry("gw", &json!({"swap": ok}))["swap"], ok);
    for bad in [
        json!({"use": ["srv", "--key", "x", "{model}"]}),
        json!({"use": ["srv", "--password=x", "{model}"]}),
        json!({"use": ["srv", "--pass", "x"]}),
        json!({"use": ["curl", "-u", "me:pw", "http://127.0.0.1:1/load"]}),
        json!({"use": ["curl", "-ume:pw", "http://127.0.0.1:1/load"]}),
        json!({"use": ["srv", "sk-abc"]}),
        json!({"use": ["srv", "0123456789abcdef0123456789abcdef"]}),
        json!({"use": ["srv", "Ab1Cd2Ef3Gh4Ij5Kl6Mn7Op8Qr9St0Uv1Wx2Yz3Ab"]}),
        json!({"use": ["srv", "{env:X}"]}),
        json!({"use": ["srv", "--auth", "x"]}),
    ] {
        let out = own_provider_entry("gw", &json!({"swap": bad.clone()}));
        assert!(out.get("swap").is_none(), "{bad}: {out}");
    }
}

/// #274 (review): SAP AI Core's `serviceKey` is the key the wizard offers
/// for the agent's store (its Telchar reads a service key saved as its
/// key), and a `{env:VAR}` one becomes a key variable; Snowflake's
/// `token` is read before its `apiKey`, as Snowflake reads them.
#[test]
fn saps_service_key_and_snowflakes_token_order() {
    let w = world();
    let none = |_: &str| None;
    let k = config_key(
        crate::providers::sap::ID,
        &json!({"settings": {"serviceKey": "{\"clientid\": \"x\"}"}}),
        &w.home,
        &w.home,
        &none,
    )
    .unwrap();
    assert_eq!(k.setting, "serviceKey");
    let out = own_provider_entry(
        crate::providers::sap::ID,
        &json!({"settings": {"serviceKey": "{env:SAP_KEY}"}}),
    );
    assert_eq!(out["env"], json!(["SAP_KEY"]));
    let k = config_key(
        crate::providers::snowflake::ID,
        &json!({"settings": {"apiKey": "lit-api", "token": "lit-token"}}),
        &w.home,
        &w.home,
        &none,
    )
    .unwrap();
    assert_eq!(
        (k.setting.as_str(), k.value.as_deref()),
        ("token", Some("lit-token"))
    );
}

/// #274: a key read from a variable (`apiKey: "{env:VAR}"`) isn't copied as
/// a reference: `VAR` joins the variables its key is read from, so an
/// agent whose service environment sets it still has its key, and its
/// own store serves when it doesn't. Snowflake's `token` too; a name that
/// can't be a variable's, or a reference among text, isn't added.
#[test]
fn a_key_variable_reference_becomes_a_key_variable() {
    let out = own_provider_entry(
        "gw",
        &json!({"env": ["GW_KEY"], "settings": {"apiKey": "{env:SERVICE_KEY}"}}),
    );
    assert_eq!(out["env"], json!(["GW_KEY", "SERVICE_KEY"]));
    assert!(out.get("settings").is_none(), "{out}");
    let out = own_provider_entry("gw", &json!({"settings": {"api_key": " {env:GW_KEY} "}}));
    assert_eq!(out["env"], json!(["GW_KEY"]));
    let out = own_provider_entry(
        crate::providers::snowflake::ID,
        &json!({"settings": {"token": "{env:SF_TOKEN}", "account": "acct"}}),
    );
    assert_eq!(out["env"], json!(["SF_TOKEN"]));
    assert_eq!(out["settings"], json!({"account": "acct"}));
    // Not Snowflake: its `token` isn't a key, and isn't read as one.
    let out = own_provider_entry("gw", &json!({"settings": {"token": "{env:SF_TOKEN}"}}));
    assert!(out.get("env").is_none(), "{out}");
    for raw in [
        "{env:1BAD}",
        "{env:A B}",
        "Bearer {env:GW_KEY}",
        "{file:/k}",
    ] {
        let out = own_provider_entry("gw", &json!({"settings": {"apiKey": raw}}));
        assert!(out.get("env").is_none(), "{raw}: {out}");
    }
    // And it is read so.
    let cfg: crate::config::Config = serde_json::from_value(json!({"providers": {
        "gw": own_provider_entry("gw", &json!({"settings": {"apiKey": "{env:SERVICE_KEY}"}}))
    }}))
    .unwrap();
    assert_eq!(cfg.provider("gw").unwrap().env, ["SERVICE_KEY"]);
}

/// #274: the review names what of the user's entry isn't copied, never a
/// value.
#[test]
fn what_the_agents_copy_leaves_out_is_named() {
    let gone = own_entry_left_out("judge", &leaky_entry());
    for name in [
        "headers",
        "settings.apiKey",
        "settings.token",
        "settings.serviceKey",
        "settings.accessToken",
        "settings.queryParams",
        "settings.project",
        "settings.unknownSetting",
    ] {
        assert!(gone.contains(&name.to_string()), "{name}: {gone:?}");
    }
    for kept in [
        "settings.apiKeyHeader",
        "settings.clientId",
        "swap",
        "body",
        "models",
    ] {
        assert!(!gone.contains(&kept.to_string()), "{kept}: {gone:?}");
    }
    assert!(gone.iter().all(|g| !g.contains("lit-")), "{gone:?}");
    assert!(own_entry_left_out(
        "gw",
        &json!({"settings": {"baseURL": "http://127.0.0.1:1/v1"}})
    )
    .is_empty());
}

/// #274: the key the user's config gives a provider, and where: written
/// in, from a variable, from a file (`~/` the user's home, else their
/// config folder), or text and references together; read as their own
/// Telchar reads it, or `None` when it reads nothing.
#[test]
fn the_key_a_users_config_gives_is_found_and_read() {
    let w = world();
    let base = w.home.join(".config/telchar");
    std::fs::create_dir_all(&base).unwrap();
    std::fs::write(w.home.join("gw.key"), "from-home-file\n").unwrap();
    std::fs::write(base.join("rel.key"), "from-config-file").unwrap();
    let env = |v: &str| (v == "GW_KEY").then(|| "from-env".to_string());
    let key = |provider: &str, settings: Value| {
        config_key(
            provider,
            &json!({"settings": settings}),
            &base,
            &w.home,
            &env,
        )
    };
    let k = key("gw", json!({"apiKey": "lit-key"})).unwrap();
    assert_eq!((k.setting.as_str(), &k.from), ("apiKey", &KeyRef::Literal));
    assert_eq!(k.value.as_deref(), Some("lit-key"));
    let k = key("gw", json!({"api_key": "{env:GW_KEY}"})).unwrap();
    assert_eq!(
        (k.setting.as_str(), &k.from),
        ("api_key", &KeyRef::Env("GW_KEY".into()))
    );
    assert_eq!(k.value.as_deref(), Some("from-env"));
    let k = key("gw", json!({"apiKey": "{env:UNSET_KEY}"})).unwrap();
    assert_eq!(k.from, KeyRef::Env("UNSET_KEY".into()));
    assert_eq!(k.value, None);
    let k = key("gw", json!({"apiKey": "{file:~/gw.key}"})).unwrap();
    assert_eq!(k.from, KeyRef::File("~/gw.key".into()));
    assert_eq!(k.value.as_deref(), Some("from-home-file"));
    let k = key("gw", json!({"apiKey": "{file:rel.key}"})).unwrap();
    assert_eq!(k.value.as_deref(), Some("from-config-file"));
    let k = key("gw", json!({"apiKey": "{file:missing.key}"})).unwrap();
    assert_eq!(k.value, None);
    let k = key("gw", json!({"apiKey": "pre-{env:GW_KEY}"})).unwrap();
    assert_eq!(
        (k.from, k.value.as_deref()),
        (KeyRef::Mixed, Some("pre-from-env"))
    );
    // Snowflake's token is its key; anyone else's isn't.
    let k = key(
        crate::providers::snowflake::ID,
        json!({"token": "lit-token"}),
    )
    .unwrap();
    assert_eq!(
        (k.setting.as_str(), k.value.as_deref()),
        ("token", Some("lit-token"))
    );
    assert!(key("gw", json!({"token": "lit-token"})).is_none());
    assert!(key("gw", json!({"apiKey": "  "})).is_none());
    assert!(key("gw", json!({"baseURL": "http://127.0.0.1:1"})).is_none());
    assert!(config_key("gw", &json!("lit-key"), &base, &w.home, &env).is_none());
}

/// An agent `cc` on Claude Code's own tools in auto mode.
fn claude_route_agent() -> Answers {
    let mut a = Answers::new("cc");
    a.provider = Some(telchar_ai::claude_agent::ID.into());
    a.model = Some("some-model".into());
    a.asks = Asks::AutoMode;
    a
}

/// #285: on Claude Code's own tools Claude Code's own auto mode decides
/// on Claude Code's tools, and the agent's Telchar tools are judged by
/// Telchar's auto mode (#270): the agent gets the whole copy of the
/// user's `autoMode` (the model, the lists as written, `disable`) and the
/// classifier's provider entry without anything that may hold its key,
/// as on Telchar's tools.
#[test]
fn on_claude_codes_own_tools_the_users_auto_mode_is_copied() {
    let w = world();
    let u = auto_user(&w, USER_AUTO_MODE);
    let mut a = claude_route_agent();
    let l = Layout::new(&w.root, "cc").unwrap();
    for tools in [None, Some(ClaudeTools::Claude)] {
        a.claude_tools = tools;
        assert!(claude_code_decides(&a, &u));
        let c = config_json(&a, &l, &u);
        let m = &c["autoMode"];
        assert_eq!(m["model"], "judge/small", "{tools:?}");
        assert_eq!(
            m["environment"],
            json!(["$defaults", "Trusted: the example remote"])
        );
        assert_eq!(
            m["allow"],
            json!(["Mine: deploying to staging is fine", "$defaults"])
        );
        assert_eq!(m["soft_deny"], json!(["$defaults"]));
        assert_eq!(
            m["hard_deny"],
            json!(["Never: touch the vault", "$defaults"])
        );
        assert_eq!(m["disable"], json!(false));
        assert!(m.get("unknown").is_none(), "{m}");
        // The classifier's provider, through the allowlist: no key.
        let j = &c["providers"]["judge"];
        assert_eq!(j["protocol"], "openai-chat");
        assert_eq!(j["settings"], json!({"baseURL": "http://127.0.0.1:2/v1"}));
        assert!(j.get("headers").is_none(), "{j}");
        let text = serde_json::to_string(&c).unwrap();
        for key in ["judge-literal-key", "q-key", "h-key", "j-key", "X-Judge"] {
            assert!(!text.contains(key), "{tools:?}: {key} copied: {text}");
        }
        // Claude Code's tools stay Claude Code's.
        assert_ne!(
            c["providers"]["claude-agent"]["settings"]["tools"],
            json!(telchar_ai::claude_agent::TELCHAR_TOOLS)
        );
        // It loads, the copy as the Telchar tools' classifier settings.
        let cfg: crate::config::Config = serde_json::from_value(c.clone()).unwrap();
        let am = cfg.auto_mode.clone().unwrap();
        assert_eq!(am.model.as_deref(), Some("judge/small"));
        let lists = crate::auto_mode::Lists::of(Some(&am));
        assert_eq!(lists.allow[0], "Mine: deploying to staging is fine");
        assert_eq!(lists.hard_deny[0], "Never: touch the vault");
        match classifier_of(&a, &l, &u) {
            Classifier::ClaudeCode(c) => assert_eq!(
                *c,
                Classifier::Copied {
                    spec: "judge/small".into(),
                    provider: "judge".into(),
                    own_provider: false,
                    entry_copied: true,
                    // Its URL is a loopback one.
                    local: true,
                },
                "{tools:?}"
            ),
            other => panic!("{tools:?}: {other:?}"),
        }
        assert_eq!(classifier_provider(&a, &u).as_deref(), Some("judge"));
    }
}

/// #285: on Claude Code's own tools, without a global `autoMode` nothing
/// is copied and the agent's own model judges its Telchar tools; with
/// `disable` only, only that is copied and auto mode is off.
#[test]
fn on_claude_codes_own_tools_no_auto_mode_or_disable_only() {
    let w = world();
    let mut a = claude_route_agent();
    let l = Layout::new(&w.root, "cc").unwrap();
    let none = auto_user(
        &w,
        r#"{"providers": {"judge": {"settings": {"apiKey": "judge-literal-key"}}}}"#,
    );
    let c = config_json(&a, &l, &none);
    assert!(c.get("autoMode").is_none(), "{c}");
    assert!(c["providers"].get("judge").is_none(), "{c}");
    assert!(!c.to_string().contains("judge-literal-key"));
    match classifier_of(&a, &l, &none) {
        Classifier::ClaudeCode(c) => assert!(!matches!(*c, Classifier::Copied { .. }), "{c:?}"),
        other => panic!("{other:?}"),
    }
    let off = auto_user(&w, r#"{"autoMode": {"disable": true}}"#);
    for tools in [None, Some(ClaudeTools::Claude)] {
        a.claude_tools = tools;
        let c = config_json(&a, &l, &off);
        assert_eq!(c["autoMode"], json!({"disable": true}), "{tools:?}");
        assert_eq!(
            classifier_of(&a, &l, &off),
            Classifier::Unavailable(crate::auto_mode::DISABLED.into())
        );
    }
    // `disable` among the rest is copied with them, and still turns it off.
    let text = USER_AUTO_MODE.replace("\"disable\": false", "\"disable\": true");
    let u = auto_user(&w, &text);
    let c = config_json(&a, &l, &u);
    assert_eq!(c["autoMode"]["disable"], json!(true));
    assert_eq!(c["autoMode"]["model"], "judge/small");
    assert_eq!(
        classifier_of(&a, &l, &u),
        Classifier::Unavailable(crate::auto_mode::DISABLED.into())
    );
    // Claude Code's tools turned to Telchar's in the user's own entry:
    // not Claude Code's route.
    a.claude_tools = None;
    let mine = USER_AUTO_MODE.replace(
        "\"providers\": {",
        "\"providers\": {\"claude-agent\": {\"settings\": {\"tools\": \"telchar\"}},",
    );
    assert!(!claude_code_decides(&a, &auto_user(&w, &mine)));
}

/// #285 (review): on Claude Code's own tools an `autoMode.model` that
/// doesn't resolve is still copied as written; Claude Code's own auto
/// mode is still there, and its Telchar tools have no classifier, so they
/// ask the sender.
#[test]
fn on_claude_codes_own_tools_an_unresolvable_model_leaves_the_telchar_tools_without_a_classifier() {
    let w = world();
    let a = claude_route_agent();
    let l = Layout::new(&w.root, "cc").unwrap();
    let u = auto_user(&w, r#"{"autoMode": {"model": "nowhere/none"}}"#);
    let c = config_json(&a, &l, &u);
    assert_eq!(c["autoMode"], json!({"model": "nowhere/none"}));
    match classifier_of(&a, &l, &u) {
        Classifier::ClaudeCode(c) => match *c {
            Classifier::Unavailable(why) => {
                assert!(
                    why.contains("autoMode.model \"nowhere/none\" doesn't resolve"),
                    "{why}"
                )
            }
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
    assert_eq!(classifier_provider(&a, &u), None);
}

/// #285: re-saving an agent on Claude Code's own tools refreshes the copy
/// and the classifier's provider entry; the global `autoMode` gone, the
/// copy goes; switching asks away from auto mode removes it.
#[test]
fn on_claude_codes_own_tools_saving_again_refreshes_or_removes_the_copy() {
    let w = world();
    let mut a = claude_route_agent();
    a.add_repository(Repository::named_from(w.repo.clone()));
    let l = save(&w.root, &a, Mode::New, &auto_user(&w, USER_AUTO_MODE)).unwrap();
    let c = agent_config(&l);
    assert_eq!(c["autoMode"]["model"], "judge/small");
    assert!(c["providers"].get("judge").is_some());
    let changed = USER_AUTO_MODE
        .replace("judge/small", "gateway/vendor-model")
        .replace("Never: touch the vault", "Never: touch the cellar");
    save(&w.root, &a, Mode::Update, &auto_user(&w, &changed)).unwrap();
    let c = agent_config(&l);
    assert_eq!(c["autoMode"]["model"], "gateway/vendor-model");
    assert_eq!(c["autoMode"]["hard_deny"][0], "Never: touch the cellar");
    assert!(c["providers"].get("judge").is_none(), "{c}");
    assert!(c["providers"].get("gateway").is_some(), "{c}");
    // No global autoMode any more: the copy goes.
    save(
        &w.root,
        &a,
        Mode::Update,
        &auto_user(&w, r#"{"providers": {}}"#),
    )
    .unwrap();
    assert!(agent_config(&l).get("autoMode").is_none());
    // Back, then away from auto mode.
    save(&w.root, &a, Mode::Update, &auto_user(&w, USER_AUTO_MODE)).unwrap();
    assert!(agent_config(&l).get("autoMode").is_some());
    a.asks = Asks::Sender;
    save(&w.root, &a, Mode::Update, &auto_user(&w, USER_AUTO_MODE)).unwrap();
    let c = agent_config(&l);
    assert!(c.get("autoMode").is_none(), "{c}");
    assert!(c["providers"].get("judge").is_none(), "{c}");
}

/// D113: a `{file:…}` in the user's rules lists is read from their side
/// when the copy is made (relative to their config folder, `~/` their
/// home), not left for the agent's `HOME`; a missing one is copied empty
/// and named.
#[test]
fn rules_files_are_read_from_the_users_side() {
    let w = world();
    let base = w.home.join(".config/telchar");
    std::fs::create_dir_all(&base).unwrap();
    std::fs::write(base.join("deny.txt"), "Mine: from the config folder\n").unwrap();
    std::fs::write(w.home.join("allow.txt"), "Mine: from home").unwrap();
    let u = auto_user(
        &w,
        r#"{"autoMode": {"model": "judge/small",
            "soft_deny": ["$defaults", "{file:./deny.txt}", "Plain"],
            "allow": ["{file:~/allow.txt}", "Before {file:~/gone.txt} after"],
            "environment": ["{env:LEFT}"]}}"#,
    );
    let m = u.auto_mode.as_ref().unwrap();
    assert_eq!(
        m["soft_deny"],
        json!(["$defaults", "Mine: from the config folder", "Plain"])
    );
    assert_eq!(m["allow"], json!(["Mine: from home", "Before  after"]));
    assert_eq!(m["environment"], json!(["{env:LEFT}"]));
    assert_eq!(u.auto_mode_missing, vec!["~/gone.txt".to_string()]);
    let mut a = full(&w);
    a.asks = Asks::AutoMode;
    let c = config_json(&a, &Layout::new(&w.root, &a.name).unwrap(), &u);
    assert!(!c["autoMode"].to_string().contains("{file:"), "{c}");
}

/// Review of #317: an agent can't use the oMLX cluster yet (D122), so its
/// own copy leaves out the head, the confirmed addresses and the tunnel
/// yes: nothing in it vouches for an address the key could go to.
#[test]
fn the_agents_own_copy_leaves_out_the_cluster_settings() {
    let id = crate::providers::omlx_cluster::ID;
    let def = serde_json::json!({"settings": {
        "head": "node-h", "vouched": ["192.0.2.10:8000"], "tunnel": true
    }});
    let entry = own_provider_entry(id, &def);
    for k in ["head", "vouched", "tunnel"] {
        assert!(entry["settings"].get(k).is_none(), "{k}: {entry}");
    }
}

/// #405: a provider setting set by hand in the agent's config (a header)
/// is kept when the wizard saves it again; a key, a secret header and the
/// settings the answers own never are; one the user's entry dropped goes;
/// and a folder holding only a draft is taken by a new agent (#404).
#[test]
fn hand_set_provider_settings_are_kept_across_saves() {
    let w = world();
    let mut a = full(&w);
    a.provider = Some("bifrost".into());
    a.base_url = Some("https://gw.example.invalid".into());
    let mut u = user(&w);
    u.providers = serde_json::from_value(json!({
        "bifrost": {"headers": {"X-From-User": "one", "X-Dropped-Later": "two"}}
    }))
    .unwrap();
    // A draft-only folder first: not an agent, and saving takes it.
    write_draft(&w.root, &a.name, b"{}").unwrap();
    assert!(!list(&w.root).contains(&a.name));
    let l = save(&w.root, &a, Mode::New, &u).unwrap();
    assert!(!l.dir().join(DRAFT).exists());
    assert!(l.dir().join(GENERATED).exists());
    let file = l.config_dir().join("telchar.json");
    let read = || -> Value { serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap() };
    let mut cfg = read();
    assert_eq!(
        cfg["providers"]["bifrost"]["headers"]["X-Dropped-Later"],
        "two"
    );
    // By hand: a header, a key, a secret header, the route, the URL.
    let e = &mut cfg["providers"]["bifrost"];
    e["headers"]["X-Gateway-Team"] = json!("core");
    e["headers"]["Authorization"] = json!("Bearer sk-hand-SECRET");
    e["settings"]["apiKey"] = json!("sk-hand-SECRET");
    e["settings"]["api"] = json!("openai");
    e["settings"]["baseURL"] = json!("https://old.example.invalid");
    std::fs::write(&file, serde_json::to_vec(&cfg).unwrap()).unwrap();
    // The user's entry drops a header.
    u.providers = serde_json::from_value(json!({
        "bifrost": {"headers": {"X-From-User": "one"}}
    }))
    .unwrap();
    save(&w.root, &a, Mode::Update, &u).unwrap();
    let cfg = read();
    let e = &cfg["providers"]["bifrost"];
    assert_eq!(e["headers"]["X-Gateway-Team"], "core", "{cfg}");
    assert_eq!(e["headers"]["X-From-User"], "one", "{cfg}");
    assert!(
        e["headers"]["X-Dropped-Later"].is_null(),
        "the user dropped it: {cfg}"
    );
    assert!(e["headers"]["Authorization"].is_null(), "{cfg}");
    assert!(!cfg.to_string().contains("sk-hand-SECRET"), "{cfg}");
    assert!(
        e["settings"]["api"].is_null(),
        "the answers own the route: {cfg}"
    );
    assert_eq!(e["settings"]["baseURL"], "https://gw.example.invalid");
    // The route from the answers, and the hand-set header still there.
    a.api = Some("openai".into());
    save(&w.root, &a, Mode::Update, &u).unwrap();
    let cfg = read();
    assert_eq!(cfg["providers"]["bifrost"]["settings"]["api"], "openai");
    assert_eq!(
        cfg["providers"]["bifrost"]["headers"]["X-Gateway-Team"],
        "core"
    );
    // Cleared in the answers: gone.
    a.api = None;
    save(&w.root, &a, Mode::Update, &u).unwrap();
    assert!(read()["providers"]["bifrost"]["settings"]["api"].is_null());
}

/// #405: the route is checked: a bogus one, or one on another provider,
/// is refused.
#[test]
fn an_api_route_is_bifrosts_and_one_it_knows() {
    let w = world();
    let mut a = full(&w);
    a.provider = Some("bifrost".into());
    a.api = Some("openai".into());
    a.check(&w.root, std::slice::from_ref(&w.home)).unwrap();
    a.api = Some("sideways".into());
    let e = a.check(&w.root, std::slice::from_ref(&w.home)).unwrap_err();
    assert!(e.contains("isn't a gateway API route"), "{e}");
    a.api = Some("openai".into());
    a.provider = Some("gateway".into());
    let e = a.check(&w.root, std::slice::from_ref(&w.home)).unwrap_err();
    assert!(e.contains("bifrost provider only"), "{e}");
}

/// D126: an agent on tailbus launches with `TAILBUS_AGENT` set to its own
/// name; off, the variable is removed, as before.
#[test]
fn the_launch_sets_tailbus_agent_only_when_on_tailbus() {
    let w = world();
    let mut a = Answers::new("plain");
    let l = Layout::new(&w.root, "plain").unwrap();
    let off = launch(&a, &l, &user_dirs());
    assert!(off.remove.contains(&"TAILBUS_AGENT".to_string()));
    assert!(!off.set.contains_key("TAILBUS_AGENT"));
    assert!(!off.tailbus);
    a.tailbus = true;
    let on = launch(&a, &l, &user_dirs());
    assert_eq!(on.set["TAILBUS_AGENT"], "plain");
    assert!(!on.remove.contains(&"TAILBUS_AGENT".to_string()));
    assert!(on.tailbus);
}

/// #426: the launch carries the user's tailbus folder, never one in the
/// agent's own home, for the tailbus server the agent starts, and where
/// the agent says whether it got on tailbus.
#[test]
fn the_launch_carries_the_users_tailbus_folder() {
    let w = world();
    let mut a = Answers::new("plain");
    a.tailbus = true;
    let l = Layout::new(&w.root, "plain").unwrap();
    let r = launch(&a, &l, &user_dirs());
    assert_eq!(r.set[USER_TAILBUS_VAR], "/u/tailbus");
    assert_eq!(r.tailbus_home, PathBuf::from("/u/tailbus"));
    assert!(!r.tailbus_home.starts_with(l.home()));
    assert_eq!(r.tailbus_status, l.dir().join(TAILBUS_STATUS));
    assert_eq!(r.last_failure, l.dir().join(LAST_FAILURE));
}

/// #426: `telchar __agent` uses the tailbus folder its service names; a
/// service from before it names none, and tailbus's rules over the
/// service's own variables and the account's own home serve, never the
/// agent's home.
#[test]
fn an_agent_whose_service_names_no_tailbus_folder_uses_the_accounts() {
    let none = |_: &str| None;
    let account = Some(PathBuf::from("/Users/someone"));
    assert_eq!(
        agent_tailbus_home(Some(PathBuf::from("/srv/tb")), &none, account.clone()),
        PathBuf::from("/srv/tb")
    );
    assert_eq!(
        agent_tailbus_home(None, &none, account.clone()),
        PathBuf::from("/Users/someone/.local/state/tailbus")
    );
    let tb = |k: &str| (k == "TAILBUS_HOME").then(|| std::ffi::OsString::from("/srv/svc-tb"));
    assert_eq!(
        agent_tailbus_home(None, &tb, account),
        PathBuf::from("/srv/svc-tb")
    );
}

/// #426: what the agent says about tailbus is read back; nothing, or a
/// file that isn't one, reads as nothing, and clearing it forgets it.
#[test]
fn the_tailbus_status_round_trips() {
    let w = world();
    let l = Layout::new(&w.root, "plain").unwrap();
    std::fs::create_dir_all(l.dir()).unwrap();
    let p = l.tailbus_status();
    assert_eq!(read_tailbus_status(&p), None);
    for st in [
        TailbusStatus::On,
        TailbusStatus::Paused,
        TailbusStatus::Off {
            reason: "the tailbus daemon isn't running".into(),
        },
    ] {
        write_tailbus_status(&p, &st).unwrap();
        assert_eq!(read_tailbus_status(&p), Some(st));
    }
    clear_tailbus_status(&p);
    assert_eq!(read_tailbus_status(&p), None);
    std::fs::write(&p, "not json").unwrap();
    assert_eq!(read_tailbus_status(&p), None);
    #[cfg(unix)]
    {
        let target = w.root.join("elsewhere.json");
        std::fs::write(&target, br#"{"state":"on"}"#).unwrap();
        std::fs::remove_file(&p).unwrap();
        std::os::unix::fs::symlink(&target, &p).unwrap();
        assert_eq!(read_tailbus_status(&p), None, "never through a symlink");
    }
}

/// #451: what the agent says went wrong is read back, kept next to its
/// launch; nothing, a file that isn't one, or a symlink reads as nothing,
/// and clearing it forgets it.
#[test]
fn the_last_failure_round_trips() {
    let w = world();
    let l = Layout::new(&w.root, "plain").unwrap();
    std::fs::create_dir_all(l.dir()).unwrap();
    let p = l.last_failure();
    assert_eq!(p, l.dir().join(LAST_FAILURE));
    assert_eq!(read_failure(&p), None);
    for f in [
        Failure::Request {
            reason: "HTTP 403: Model 'x' is not allowed".into(),
        },
        Failure::Stopped {
            reason: "no such model".into(),
        },
    ] {
        write_failure(&p, &f).unwrap();
        assert_eq!(read_failure(&p), Some(f));
    }
    clear_failure(&p);
    assert_eq!(read_failure(&p), None);
    std::fs::write(&p, "not json").unwrap();
    assert_eq!(read_failure(&p), None);
    #[cfg(unix)]
    {
        let target = w.root.join("elsewhere-failure.json");
        std::fs::write(&target, br#"{"what":"request","reason":"x"}"#).unwrap();
        std::fs::remove_file(&p).unwrap();
        std::os::unix::fs::symlink(&target, &p).unwrap();
        assert_eq!(read_failure(&p), None, "never through a symlink");
    }
}

/// D126: `tailbus` is left out of agent.json when off, written when on,
/// and read back; an older Telchar (one without the field, as `Answers`
/// read through a copy without it shows) keeps it as an unknown answer and
/// writes it back unchanged.
#[test]
fn the_tailbus_answer_round_trips_and_an_older_telchar_keeps_it() {
    let mut a = Answers::new("solo");
    let v = serde_json::to_value(&a).unwrap();
    assert!(v.get("tailbus").is_none(), "{v}");
    a.tailbus = true;
    let v = serde_json::to_value(&a).unwrap();
    assert_eq!(v["tailbus"], json!(true));
    let back: Answers = serde_json::from_value(v.clone()).unwrap();
    assert!(back.tailbus);
    assert!(back.extra.is_empty(), "{:?}", back.extra);
    // An older Telchar's answers: every field but `tailbus`, and unknown
    // ones kept in a flattened map, as `Answers::extra` is.
    #[derive(serde::Deserialize, serde::Serialize)]
    struct Older {
        name: String,
        #[serde(flatten)]
        extra: serde_json::Map<String, Value>,
    }
    let old: Older = serde_json::from_value(v).unwrap();
    assert_eq!(old.extra["tailbus"], json!(true));
    let again = serde_json::to_value(&old).unwrap();
    assert_eq!(again["tailbus"], json!(true));
}
