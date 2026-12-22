//! Saving the wizard's plan, in temporary folders with a service runner
//! that only records: never the real launchd, systemd, data folder, GPG
//! home or git config. The signing paths use throwaway GPG homes and are
//! skipped without gpg (unless `TELCHAR_REQUIRE_GPG=1`).

use super::super::signing::tests::{base, have_gpg, home, primary};
use super::*;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::sync::Mutex;
use telchar_core::agent_service::{Cmd, Os};

#[derive(Default)]
pub(crate) struct Recorder {
    pub cmds: Mutex<Vec<String>>,
}

impl Runner for Recorder {
    fn run(&self, c: &Cmd) -> Result<String, String> {
        self.cmds.lock().unwrap().push(c.join(" "));
        Ok(String::new())
    }
}

pub(crate) struct World {
    pub _dir: tempfile::TempDir,
    pub base: PathBuf,
    pub root: PathBuf,
    pub home: PathBuf,
    pub repo: PathBuf,
    pub places: Places,
}

pub(crate) fn world() -> World {
    let dir = base();
    let b = dir.path().canonicalize().unwrap();
    let home = b.join("home");
    let repo = home.join("code/app");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::write(home.join("k.txt"), "file-secret\n").unwrap();
    World {
        // Short, so the agents' GPG homes fit gpg's sockets.
        root: b.join("a"),
        places: Places {
            os: Os::here(),
            dir: b.join("services"),
            uid: 501,
        },
        home,
        repo,
        base: b,
        _dir: dir,
    }
}

pub(crate) fn user(w: &World) -> UserSetup {
    UserSetup {
        providers: serde_json::from_value(json!({
            "gateway": {"settings": {"baseURL": "http://127.0.0.1:9/v1"}}
        }))
        .unwrap(),
        mcp: serde_json::from_value(json!({
            "tok": {"type": "remote", "url": "https://example.invalid/mcp", "headers": {"A": "Bearer {env:TELCHAR_TEST_MCP_TOKEN}"}},
            "filed": {"type": "local", "command": ["x"], "environment": {"K": "{file:~/k.txt}"}},
            "plain": {"type": "local", "command": ["y"]}
        }))
        .unwrap(),
        homes: vec![w.home.clone()],
        ..Default::default()
    }
}

pub(crate) fn dirs(w: &World) -> UserDirs {
    UserDirs {
        data: w.base.clone(),
        state: w.base.join("state"),
        services: w.places.dir.clone(),
        tailbus: w.home.join(".local/state/tailbus"),
    }
}

pub(crate) fn answers(w: &World, name: &str) -> Answers {
    let mut a = Answers::new(name);
    a.add_repository(agents::Repository::named_from(w.repo.clone()));
    a.provider = Some("gateway".into());
    a.model = Some("model".into());
    a.git.name = Some("Agent".into());
    a.git.email = Some("agent@example.invalid".into());
    a.path = Some("/usr/bin:/bin".into());
    a
}

pub(crate) async fn run(w: &World, r: &Recorder, gpg: Gpg, plan: &Plan) -> Result<Saved, String> {
    run_as(w, r, gpg, plan, user(w)).await
}

/// [`run`] for the user `user`.
pub(crate) async fn run_as(
    w: &World,
    r: &Recorder,
    gpg: Gpg,
    plan: &Plan,
    user: UserSetup,
) -> Result<Saved, String> {
    let said = Mutex::new(Vec::<String>::new());
    let env = |k: &str| match k {
        "TELCHAR_TEST_MCP_TOKEN" => Some("env-secret".to_string()),
        _ => None,
    };
    let pass = |_: &str| Ok("pw".to_string());
    let say = |m: &str| said.lock().unwrap().push(m.to_string());
    let ctx = Ctx {
        root: w.root.clone(),
        user,
        user_dirs: dirs(w),
        places: w.places.clone(),
        runner: r,
        cwd: w.base.clone(),
        user_gpg: gpg,
        terminal: false,
        env: &env,
        user_home: w.home.clone(),
        user_config_dir: w.home.join(".config/telchar"),
        passphrase: &pass,
        say: &say,
    };
    save(&ctx, plan).await
}

/// A made-up token of a real token's shape.
const TOKEN: &str = "sk-ant-oat01-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA-BBBBBBAA";

fn no_gpg() -> Gpg {
    Gpg::new("/nonexistent/gpg", None)
}

fn mode(p: &Path) -> u32 {
    std::fs::symlink_metadata(p).unwrap().permissions().mode() & 0o777
}

/// Every file under `dir`, with its text.
fn all_files(dir: &Path) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            if e.file_type().unwrap().is_dir() {
                stack.push(p);
            } else {
                let t = String::from_utf8_lossy(&std::fs::read(&p).unwrap()).into_owned();
                out.push((p, t));
            }
        }
    }
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_agent_is_saved_with_its_key_secrets_and_service() {
    let w = world();
    let r = Recorder::default();
    let mut a = answers(&w, "worker");
    a.mcp = vec!["tok".into(), "filed".into(), "plain".into()];
    a.mcp_secrets = vec!["tok".into(), "filed".into()];
    let plan = Plan {
        prune: Vec::new(),
        classifier: None,
        removes: Vec::new(),
        mode: Mode::New,
        answers: a,
        cred: Cred::Key(Secret("sk-test-SECRET-123".into())),
        sign: SignPlan::YouSign,
    };
    let s = run(&w, &r, no_gpg(), &plan).await.unwrap();
    let l = &s.layout;
    for f in [
        l.answers(),
        l.config_dir().join("telchar.json"),
        l.config_dir().join("AGENTS.md"),
        l.gitconfig(),
        l.log(),
    ] {
        assert!(f.is_file(), "{}", f.display());
        assert_eq!(mode(&f), 0o600, "{}", f.display());
    }
    // The key is in its auth store alone, owner-only.
    let auth = telchar_core::home::auth_file(&l.home());
    assert_eq!(mode(&auth), 0o600);
    let holders: Vec<PathBuf> = all_files(&l.dir())
        .into_iter()
        .filter(|(_, t)| t.contains("sk-test-SECRET-123"))
        .map(|(p, _)| p)
        .collect();
    assert_eq!(holders, vec![auth.clone()]);
    let entry = telchar_core::auth::entry_in(&auth, "gateway").unwrap();
    assert!(entry.to_string().contains("sk-test-SECRET-123"));
    // The MCP secrets chosen are copied, 0600, and its config reads them.
    let tok = l.secrets().join("mcp-tok-TELCHAR_TEST_MCP_TOKEN");
    assert_eq!(std::fs::read_to_string(&tok).unwrap(), "env-secret");
    assert_eq!(mode(&tok), 0o600);
    let filed = l.secrets().join("mcp-filed-k_txt");
    assert_eq!(std::fs::read_to_string(&filed).unwrap(), "file-secret");
    let cfg: serde_json::Value =
        serde_json::from_slice(&std::fs::read(l.config_dir().join("telchar.json")).unwrap())
            .unwrap();
    assert_eq!(
        cfg["mcp"]["servers"]["tok"]["headers"]["A"],
        format!("Bearer {{file:{}}}", tok.display())
    );
    assert_eq!(cfg["mcp"]["servers"]["plain"]["command"], json!(["y"]));
    // You sign: unsigned commits, and the rule.
    let git = std::fs::read_to_string(l.gitconfig()).unwrap();
    assert!(
        git.contains("gpgsign = false") && git.contains("gpgSign = false"),
        "{git}"
    );
    let md = std::fs::read_to_string(l.config_dir().join("AGENTS.md")).unwrap();
    assert!(md.contains("Commit unsigned"), "{md}");
    assert!(!l.gnupg().exists());
    // Its service, in the test's folder, through the recording runner.
    assert_eq!(s.service, w.places.file("worker"));
    let text = std::fs::read_to_string(&s.service).unwrap();
    assert!(text.contains(agents::CHILD_ARG) && text.contains("worker"));
    let cmds = r.cmds.lock().unwrap().clone();
    assert_eq!(
        cmds,
        w.places
            .install_cmds("worker")
            .iter()
            .map(|c| c.join(" "))
            .collect::<Vec<_>>()
    );
    // Saved again as new: refused.
    let e = run(&w, &r, no_gpg(), &plan).await.unwrap_err();
    assert!(e.contains("already an agent"), "{e}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_plan_writes_nothing() {
    let w = world();
    let r = Recorder::default();
    let plan = Plan {
        prune: Vec::new(),
        classifier: None,
        removes: Vec::new(),
        mode: Mode::New,
        answers: answers(&w, "worker"),
        cred: Cred::None,
        sign: SignPlan::YouSign,
    };
    // A secret file that can't be read.
    let mut p = plan.clone();
    p.answers.mcp = vec!["filed".into()];
    p.answers.mcp_secrets = vec!["filed".into()];
    std::fs::remove_file(w.home.join("k.txt")).unwrap();
    let e = run(&w, &r, no_gpg(), &p).await.unwrap_err();
    assert!(e.contains("k.txt"), "{e}");
    assert!(!w.root.exists(), "nothing written");
    // The home folder as its repository.
    let mut p = plan.clone();
    p.answers.repositories = vec![agents::Repository::named_from(w.home.clone())];
    p.answers.default_repository = Some(p.answers.repositories[0].name.clone());
    assert!(run(&w, &r, no_gpg(), &p).await.is_err());
    assert!(!w.root.exists());
    // Changing an agent that isn't there.
    let mut p = plan.clone();
    p.mode = Mode::Update;
    let e = run(&w, &r, no_gpg(), &p).await.unwrap_err();
    assert!(e.contains("no agent called"), "{e}");
    // Keeping a key it hasn't got.
    let mut p = plan.clone();
    p.sign = SignPlan::Keep;
    assert!(run(&w, &r, no_gpg(), &p).await.is_err());
    assert!(!w.root.exists());
    // A subkey with no gpg to make it: the staging home is cleared away.
    let mut p = plan.clone();
    p.answers = answers(&w, "wk");
    p.sign = SignPlan::Subkey {
        primary: "0123456789ABCDEF0123456789ABCDEF01234567".into(),
    };
    let e = run(&w, &r, no_gpg(), &p).await.unwrap_err();
    assert!(e.contains("/nonexistent/gpg"), "{e}");
    assert!(agents::list(&w.root).is_empty(), "no agent folder");
    assert!(
        std::fs::read_dir(&w.root).unwrap().next().is_none(),
        "nothing is left in the agents' folder"
    );
    assert!(r.cmds.lock().unwrap().is_empty(), "no service touched");
    // A name too long for gpg's sockets, with a key: refused first.
    let mut p = p.clone();
    p.answers = answers(&w, &"k".repeat(48));
    let runtime = Path::new(&format!("/run/user/{}", telchar_core::daemon::fs::euid())).is_dir();
    if !runtime {
        let e = run(&w, &r, no_gpg(), &p).await.unwrap_err();
        assert!(e.contains("too long for its sockets"), "{e}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_an_agent_restarts_its_service_and_keeps_its_sign_in() {
    let w = world();
    let r = Recorder::default();
    let plan = Plan {
        prune: Vec::new(),
        classifier: None,
        removes: Vec::new(),
        mode: Mode::New,
        answers: answers(&w, "worker"),
        cred: Cred::Token(Secret(TOKEN.into())),
        sign: SignPlan::YouSign,
    };
    let s = run(&w, &r, no_gpg(), &plan).await.unwrap();
    let auth = telchar_core::home::auth_file(&s.layout.home());
    let before = std::fs::read(&auth).unwrap();
    assert!(String::from_utf8_lossy(&before).contains(TOKEN));
    r.cmds.lock().unwrap().clear();
    // What went wrong before (#451) is gone once it's saved and restarted.
    agents::write_failure(
        &s.layout.last_failure(),
        &agents::Failure::Request {
            reason: "HTTP 403".into(),
        },
    )
    .unwrap();
    let mut a = s.answers.clone();
    a.read_only = true;
    a.steps = Some(9);
    let plan = Plan {
        prune: Vec::new(),
        classifier: None,
        removes: Vec::new(),
        mode: Mode::Update,
        answers: a,
        cred: Cred::Keep,
        sign: SignPlan::YouSign,
    };
    run(&w, &r, no_gpg(), &plan).await.unwrap();
    assert!(agents::load(&w.root, "worker").unwrap().read_only);
    assert_eq!(agents::read_failure(&s.layout.last_failure()), None);
    assert_eq!(std::fs::read(&auth).unwrap(), before, "its sign-in is kept");
    let cmds = r.cmds.lock().unwrap().clone();
    let mut want: Vec<String> = w
        .places
        .stop_cmds("worker")
        .iter()
        .map(|c| c.join(" "))
        .collect();
    want.extend(w.places.install_cmds("worker").iter().map(|c| c.join(" ")));
    assert_eq!(cmds, want);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subkey_is_made_checked_and_moved_into_the_agents_home() {
    if !have_gpg() {
        return;
    }
    let w = world();
    let r = Recorder::default();
    let user_home = home(&w.base, "u");
    let fpr = primary(&user_home);
    let plan = Plan {
        prune: Vec::new(),
        classifier: None,
        removes: Vec::new(),
        mode: Mode::New,
        answers: answers(&w, "sg"),
        cred: Cred::None,
        sign: SignPlan::Subkey {
            primary: fpr.clone(),
        },
    };
    let s = run(&w, &r, user_home.gpg.clone(), &plan).await.unwrap();
    let Signing::Agent { subkey } = &s.answers.signing else {
        panic!("{:?}", s.answers.signing)
    };
    assert_eq!(
        agents::load(&w.root, "sg").unwrap().signing,
        s.answers.signing
    );
    // Its GPG home: 0700, the subkey's secret alone, no passphrase, and
    // never a pinentry.
    let g = s.layout.gnupg();
    assert_eq!(mode(&g), 0o700);
    let agent = Gpg::new("gpg", Some(g.clone()));
    let keys = agent.secret_keys().unwrap();
    assert!(keys.iter().any(|k| !k.sub && !k.secret && k.fpr == fpr));
    let secret: Vec<&String> = keys.iter().filter(|k| k.secret).map(|k| &k.fpr).collect();
    assert_eq!(secret, vec![subkey]);
    assert!(agent.signs_unattended(subkey));
    assert!(std::fs::read_to_string(g.join("gpg.conf"))
        .unwrap()
        .contains("pinentry-mode error"));
    let git = std::fs::read_to_string(s.layout.gitconfig()).unwrap();
    assert!(
        git.contains(&format!("signingkey = \"{subkey}!\"")),
        "{git}"
    );
    assert!(git.contains("gpgsign = true") && git.contains("gpgSign = true"));
    assert!(s
        .notes
        .iter()
        .any(|n| n.contains(&format!("gpg --armor --export {fpr}"))));
    // Nothing staged is left beside the agents.
    let left: Vec<String> = std::fs::read_dir(&w.root)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left, vec!["sg".to_string()]);
    agent.kill_agent();

    // Back to "you sign": its key goes.
    let plan = Plan {
        prune: Vec::new(),
        classifier: None,
        removes: Vec::new(),
        mode: Mode::Update,
        answers: s.answers.clone(),
        cred: Cred::Keep,
        sign: SignPlan::YouSign,
    };
    let s = run(&w, &r, no_gpg(), &plan).await.unwrap();
    assert!(!s.layout.gnupg().exists());
    assert!(!s.answers.has_key());
    let git = std::fs::read_to_string(s.layout.gitconfig()).unwrap();
    assert!(git.contains("gpgsign = false"), "{git}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_file_is_imported_and_removed_only_when_asked() {
    if !have_gpg() {
        return;
    }
    let w = world();
    let r = Recorder::default();
    let user_home = home(&w.base, "u");
    let fpr = primary(&user_home);
    let sub = user_home.gpg.add_signing_subkey(&fpr, false).unwrap();
    let out = user_home
        .gpg
        .cmd()
        .args(&user_home.gpg.unlock)
        .args([
            "--batch",
            "--armor",
            "--export-secret-subkeys",
            &format!("{sub}!"),
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let file = w.base.join("key.asc");
    for (name, delete) in [("kp", false), ("rm", true)] {
        std::fs::write(&file, &out.stdout).unwrap();
        let plan = Plan {
            prune: Vec::new(),
            classifier: None,
            removes: Vec::new(),
            mode: Mode::New,
            answers: answers(&w, name),
            cred: Cred::None,
            sign: SignPlan::Import {
                file: file.clone(),
                delete,
            },
        };
        let s = run(&w, &r, Gpg::new("gpg", Some(w.base.join("none"))), &plan)
            .await
            .unwrap();
        assert_eq!(
            s.answers.signing,
            Signing::Agent {
                subkey: sub.clone()
            }
        );
        Gpg::new("gpg", Some(s.layout.gnupg())).kill_agent();
        assert_eq!(file.exists(), !delete, "{name}");
    }
    // A wrong file: refused, and no agent.
    let wrong = w.base.join("wrong.asc");
    std::fs::write(&wrong, "not a key").unwrap();
    let plan = Plan {
        prune: Vec::new(),
        classifier: None,
        removes: Vec::new(),
        mode: Mode::New,
        answers: answers(&w, "wr"),
        cred: Cred::None,
        sign: SignPlan::Import {
            file: wrong.clone(),
            delete: true,
        },
    };
    assert!(
        run(&w, &r, Gpg::new("gpg", Some(w.base.join("none"))), &plan)
            .await
            .is_err()
    );
    assert!(!agents::list(&w.root).contains(&"wr".to_string()));
    assert!(wrong.exists(), "a refused file is never removed");
}

#[test]
fn a_gpg_home_too_deep_for_its_sockets_is_caught() {
    assert!(gpg_home_fits(Path::new("/h/a/x/home/.gnupg")));
    let deep = PathBuf::from(format!("/{}/home/.gnupg", "d".repeat(100)));
    let runtime = Path::new(&format!("/run/user/{}", telchar_core::daemon::fs::euid())).is_dir();
    assert_eq!(gpg_home_fits(&deep), runtime);
}

#[test]
fn the_files_listed_for_review_follow_the_plan() {
    let w = world();
    let l = Layout::new(&w.root, "x").unwrap();
    let mut a = answers(&w, "x");
    a.mcp = vec!["tok".into()];
    a.mcp_secrets = vec!["tok".into()];
    let plan = Plan {
        prune: Vec::new(),
        classifier: None,
        removes: Vec::new(),
        mode: Mode::New,
        answers: a,
        cred: Cred::Key(Secret("the-key".into())),
        sign: SignPlan::Subkey {
            primary: "0123456789ABCDEF".into(),
        },
    };
    let f = files(&plan, &l, &w.places).join("\n");
    assert!(f.contains("agent.json") && f.contains("telchar.json") && f.contains("AGENTS.md"));
    assert!(f.contains("auth.json") && f.contains("mcp-tok-") && f.contains(".gnupg"));
    assert!(f.contains(&w.places.file("x").display().to_string()));
    assert!(!f.contains("the-key"));
    assert!(!plan.cred.describe().contains("the-key"));
    assert!(!format!("{plan:?}").contains("the-key"), "never in Debug");
    let plan = Plan {
        prune: Vec::new(),
        classifier: None,
        removes: Vec::new(),
        cred: Cred::Keep,
        sign: SignPlan::YouSign,
        ..plan
    };
    let f = files(&plan, &l, &w.places).join("\n");
    assert!(!f.contains("auth.json") && !f.contains(".gnupg"));
}

#[test]
fn the_log_tail_is_its_last_lines_without_control_characters() {
    let w = world();
    let p = w.base.join("agent.log");
    let text: String = (0..100).map(|i| format!("line {i}\x1b[31m\n")).collect();
    std::fs::write(&p, text).unwrap();
    assert_eq!(log_tail(&p, 3), "line 97[31m\nline 98[31m\nline 99[31m");
    assert_eq!(log_tail(&w.base.join("missing"), 3), "");
}

// ---------------------------------------------------------------------------
// D110: per-repo config copied at save; worktrees of a removed repository
// ---------------------------------------------------------------------------

fn per_repo_file(w: &World, name: &str, body: &str) {
    let projects = w.home.join(".config/telchar/projects");
    std::fs::create_dir_all(&projects).unwrap();
    for p in [w.home.join(".config/telchar"), projects.clone()] {
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let f = projects.join(name);
    std::fs::write(&f, body).unwrap();
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_users_per_repo_config_is_copied_when_saved_and_a_file_left_out_goes() {
    let w = world();
    let r = Recorder::default();
    per_repo_file(
        &w,
        "app.jsonc",
        &format!(
            r#"{{"path": "{}", "model": "v/repo", "sandbox": {{"write": ["/"]}}}}"#,
            w.repo.display()
        ),
    );
    per_repo_file(
        &w,
        "else.json",
        r#"{"path": "/nowhere", "model": "v/else"}"#,
    );
    let mut a = answers(&w, "worker");
    a.deny = vec![agents::Deny {
        action: "shell".into(),
        resource: "rm -rf *".into(),
    }];
    let mut plan = Plan {
        prune: Vec::new(),
        classifier: None,
        removes: Vec::new(),
        mode: Mode::New,
        answers: a,
        cred: Cred::None,
        sign: SignPlan::YouSign,
    };
    let s = run(&w, &r, no_gpg(), &plan).await.unwrap();
    let dir = s.layout.per_repo_dir();
    let names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["app--app_jsonc.json"]);
    let copy: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("app--app_jsonc.json")).unwrap()).unwrap();
    assert_eq!(copy["model"], "v/repo");
    assert_eq!(
        copy["path"],
        serde_json::json!([
            w.repo.display().to_string(),
            format!("{}/*", s.layout.repo_worktrees("app").display()),
            format!("{}/*", s.layout.worktrees().display()),
        ])
    );
    assert!(copy.get("sandbox").is_none());
    assert!(
        s.notes
            .iter()
            .any(|n| n.contains("app.jsonc") && n.contains("sandbox")),
        "{:?}",
        s.notes
    );
    let cfg: serde_json::Value =
        serde_json::from_slice(&std::fs::read(s.layout.config_dir().join("telchar.json")).unwrap())
            .unwrap();
    assert_eq!(cfg["policies"][0]["resource"], "shell:rm -rf *");
    // Left out at the review: saved again, the copy is gone.
    plan.mode = Mode::Update;
    plan.answers.repositories[0].leave_out = vec!["app.jsonc".into()];
    run(&w, &r, no_gpg(), &plan).await.unwrap();
    assert!(!dir.exists());
    // A file others could change stops the save before anything changes.
    plan.answers.repositories[0].leave_out.clear();
    std::fs::set_permissions(
        w.home.join(".config/telchar/projects/app.jsonc"),
        std::fs::Permissions::from_mode(0o666),
    )
    .unwrap();
    let before = std::fs::read(s.layout.answers()).unwrap();
    let e = run(&w, &r, no_gpg(), &plan).await.unwrap_err();
    assert!(e.contains("app.jsonc"), "{e}");
    assert_eq!(std::fs::read(s.layout.answers()).unwrap(), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_clean_worktrees_of_a_removed_repository_go_and_their_branches_stay() {
    let w = world();
    let r = Recorder::default();
    let repo = super::super::dash::tests::real_repo(&w.home.join("code/real"));
    let mut a = answers(&w, "worker");
    a.repositories.clear();
    a.default_repository = None;
    a.add_repository(agents::Repository::named_from(repo.clone()));
    let mut plan = Plan {
        prune: Vec::new(),
        classifier: None,
        removes: Vec::new(),
        mode: Mode::New,
        answers: a,
        cred: Cred::None,
        sign: SignPlan::YouSign,
    };
    let s = run(&w, &r, no_gpg(), &plan).await.unwrap();
    let git = |args: &[&str]| {
        let o = telchar_core::git::fixture()
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    let clean = s.layout.repo_worktrees("real").join("clean");
    let dirty = s.layout.repo_worktrees("real").join("dirty");
    for (wt, b) in [(&clean, "worker/clean"), (&dirty, "worker/dirty")] {
        git(&["worktree", "add", "-q", "-b", b, &wt.display().to_string()]);
    }
    std::fs::write(dirty.join("new.txt"), "work").unwrap();
    // The clean one's tip carries a real signature, by a throwaway key
    // nobody has (so git reads it as signed but can't check it: what
    // counts is that it isn't unsigned), on the same tree.
    const SIG: &str = "-----BEGIN PGP SIGNATURE-----
 
 iJEEABYKADkWIQQYj5+YfAu3IRl/wwi2KrDoA0QN9AUCaxdJQRsUgAAAAAAEAA5t
 YW51MiwyLjUrMS4xMiwwLDMACgkQtiqw6ANEDfQqLgD/f6YN5WaqQsoMIkPW4Jf/
 AG5Rx+SeYC7Lx2KTD84di3ABANT0cHF//ubMXO3h50PxYqkvbP9BdW607g/GzUao
 UqcE
 =7dRv
 -----END PGP SIGNATURE-----";
    let tree = git(&["rev-parse", "HEAD^{tree}"]);
    let head = git(&["rev-parse", "HEAD"]);
    let obj = w.home.join("signed-commit");
    std::fs::write(
        &obj,
        format!(
            "tree {}\nparent {}\nauthor T <t@example.invalid> 1 +0000\ncommitter T <t@example.invalid> 1 +0000\ngpgsig {SIG}\n\nsigned\n",
            tree.trim(),
            head.trim()
        ),
    )
    .unwrap();
    let signed = git(&[
        "hash-object",
        "-t",
        "commit",
        "-w",
        &obj.display().to_string(),
    ]);
    let c = clean.display().to_string();
    git(&["-C", &c, "reset", "-q", "--hard", signed.trim()]);
    // A third, clean but unsigned: it stays for you to sign.
    let unsigned = s.layout.repo_worktrees("real").join("unsigned");
    git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "worker/unsigned",
        &unsigned.display().to_string(),
    ]);
    // Seen as the wizard sees them.
    let rows = super::super::worktree_rows(&w.root, "worker", &repo);
    let state: Vec<(Option<&str>, bool, bool)> = rows
        .iter()
        .map(|r| (r.branch.as_deref(), r.clean, r.unsigned))
        .collect();
    assert_eq!(
        state,
        [
            (Some("worker/clean"), true, false),
            (Some("worker/dirty"), false, true),
            (Some("worker/unsigned"), true, true)
        ]
    );
    // Taken off the list, both asked to go (and one outside the agent's
    // folder): only the clean one goes; no branch is deleted.
    plan.mode = Mode::Update;
    plan.answers.repositories.clear();
    plan.answers.default_repository = None;
    plan.prune = vec![
        (repo.clone(), clean.clone()),
        (repo.clone(), dirty.clone()),
        (repo.clone(), unsigned.clone()),
        (repo.clone(), repo.clone()),
    ];
    let s = run(&w, &r, no_gpg(), &plan).await.unwrap();
    assert!(!clean.exists());
    assert!(dirty.join("new.txt").is_file());
    assert!(unsigned.is_dir(), "its last commit isn't signed");
    assert!(
        repo.join("f").is_file(),
        "the repository's own checkout is untouched"
    );
    let branches = git(&["branch", "--list"]);
    assert!(
        branches.contains("worker/clean") && branches.contains("worker/dirty"),
        "{branches}"
    );
    let notes = s.notes.join("\n");
    assert!(
        notes.contains("Removed the worktree") && notes.contains("Kept the worktree"),
        "{notes}"
    );
    assert!(notes.contains("Left") && notes.contains("alone"), "{notes}");
    assert!(notes.contains("last commit isn't signed"), "{notes}");
}

/// The test user with a classifier on a provider of its own, `judge`,
/// whose key in their config must never reach the agent.
fn judging_user(w: &World) -> UserSetup {
    let mut u = user(w);
    u.providers.insert(
        "judge".into(),
        json!({"protocol": "openai-chat",
               "settings": {"baseURL": "http://127.0.0.1:9/v1", "apiKey": "judge-USER-secret"},
               "models": {"small": {}}}),
    );
    u.auto_mode = Some(json!({"model": "judge/small"}));
    u
}

/// A plan for `worker` on `gateway` in auto mode, with `classifier` as
/// its classifier's sign-in for `judge`.
fn judged_plan(w: &World, mode: Mode, classifier: Option<Cred>) -> Plan {
    let mut a = answers(w, "worker");
    a.asks = agents::Asks::AutoMode;
    a.classifier_login = classifier
        .as_ref()
        .filter(|c| **c != Cred::None)
        .map(|_| "judge".to_string());
    Plan {
        prune: Vec::new(),
        classifier: classifier.map(|cred| ClassifierLogin {
            provider: "judge".into(),
            cred,
        }),
        removes: Vec::new(),
        mode,
        answers: a,
        cred: if mode == Mode::New {
            Cred::Key(Secret("gateway-AGENT-key".into()))
        } else {
            Cred::Keep
        },
        sign: SignPlan::YouSign,
    }
}

/// D113 (#273): the classifier's sign-in is saved in the agent's own auth
/// store under the classifier's provider, beside its main one, and in no
/// other file; its config holds the classifier's provider without any
/// key, and the user's own key for it is nowhere.
#[tokio::test(flavor = "multi_thread")]
async fn the_classifiers_signin_is_saved_in_the_agents_store_and_nowhere_else() {
    let w = world();
    let r = Recorder::default();
    let plan = judged_plan(
        &w,
        Mode::New,
        Some(Cred::Key(Secret("judge-AGENT-key".into()))),
    );
    let s = run_as(&w, &r, no_gpg(), &plan, judging_user(&w))
        .await
        .unwrap();
    let l = &s.layout;
    let auth = telchar_core::home::auth_file(&l.home());
    assert_eq!(mode(&auth), 0o600);
    assert_eq!(
        telchar_core::auth::key_in(&auth, "judge").as_deref(),
        Some("judge-AGENT-key")
    );
    assert_eq!(
        telchar_core::auth::key_in(&auth, "gateway").as_deref(),
        Some("gateway-AGENT-key")
    );
    let holders: Vec<PathBuf> = all_files(&l.dir())
        .into_iter()
        .filter(|(_, t)| t.contains("judge-AGENT-key"))
        .map(|(p, _)| p)
        .collect();
    assert_eq!(holders, vec![auth.clone()], "only its auth store holds it");
    assert!(all_files(&l.dir())
        .iter()
        .all(|(_, t)| !t.contains("judge-USER-secret")));
    let config = std::fs::read_to_string(l.config_dir().join("telchar.json")).unwrap();
    let cfg: serde_json::Value = serde_json::from_str(&config).unwrap();
    assert_eq!(cfg["autoMode"]["model"], "judge/small");
    assert_eq!(cfg["providers"]["judge"]["protocol"], "openai-chat");
    assert!(!config.contains("judge-AGENT-key"), "{config}");
    assert_eq!(
        agents::load(&w.root, "worker")
            .unwrap()
            .classifier_login
            .as_deref(),
        Some("judge")
    );
}

/// D113 (#273): saved again, the classifier's sign-in is kept as it is or
/// replaced; skipped, switched away from auto mode, or with the
/// classifier on the agent's own provider, it's removed from the store,
/// the agent's own sign-in staying; once it is the agent's own sign-in,
/// it stays.
#[tokio::test(flavor = "multi_thread")]
async fn the_classifiers_signin_is_kept_replaced_or_removed() {
    let w = world();
    let r = Recorder::default();
    let user = || judging_user(&w);
    let first = Some(Cred::Key(Secret("judge-AGENT-key".into())));
    let s = run_as(
        &w,
        &r,
        no_gpg(),
        &judged_plan(&w, Mode::New, first.clone()),
        user(),
    )
    .await
    .unwrap();
    let auth = telchar_core::home::auth_file(&s.layout.home());
    let judge = || telchar_core::auth::key_in(&auth, "judge");
    let gateway = || telchar_core::auth::key_in(&auth, "gateway");
    // Kept.
    let before = std::fs::read(&auth).unwrap();
    run_as(
        &w,
        &r,
        no_gpg(),
        &judged_plan(&w, Mode::Update, Some(Cred::Keep)),
        user(),
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(&auth).unwrap(), before);
    // Replaced.
    let new = Some(Cred::Key(Secret("judge-NEWER-key".into())));
    run_as(
        &w,
        &r,
        no_gpg(),
        &judged_plan(&w, Mode::Update, new),
        user(),
    )
    .await
    .unwrap();
    assert_eq!(judge().as_deref(), Some("judge-NEWER-key"));
    assert_eq!(gateway().as_deref(), Some("gateway-AGENT-key"));

    // Switched away from auto mode: removed, its own sign-in stays.
    let mut p = judged_plan(&w, Mode::Update, None);
    p.answers.asks = agents::Asks::Sender;
    let s = run_as(&w, &r, no_gpg(), &p, user()).await.unwrap();
    assert_eq!(judge(), None);
    assert_eq!(gateway().as_deref(), Some("gateway-AGENT-key"));
    assert!(
        s.notes
            .iter()
            .any(|n| n.contains("Removed its sign-in for judge")),
        "{:?}",
        s.notes
    );
    assert_eq!(
        agents::load(&w.root, "worker").unwrap().classifier_login,
        None
    );

    // Skipped on a re-run: removed.
    run_as(
        &w,
        &r,
        no_gpg(),
        &judged_plan(&w, Mode::Update, first.clone()),
        user(),
    )
    .await
    .unwrap();
    assert!(judge().is_some());
    run_as(
        &w,
        &r,
        no_gpg(),
        &judged_plan(&w, Mode::Update, Some(Cred::None)),
        user(),
    )
    .await
    .unwrap();
    assert_eq!(judge(), None);
    assert_eq!(gateway().as_deref(), Some("gateway-AGENT-key"));

    // The classifier on the agent's own provider now: removed.
    run_as(
        &w,
        &r,
        no_gpg(),
        &judged_plan(&w, Mode::Update, first.clone()),
        user(),
    )
    .await
    .unwrap();
    let mut u = user();
    u.auto_mode = Some(json!({"model": "gateway/model"}));
    run_as(&w, &r, no_gpg(), &judged_plan(&w, Mode::Update, None), u)
        .await
        .unwrap();
    assert_eq!(judge(), None);
    assert_eq!(gateway().as_deref(), Some("gateway-AGENT-key"));

    // The agent moved onto judge: that sign-in is its own now, and stays.
    run_as(
        &w,
        &r,
        no_gpg(),
        &judged_plan(&w, Mode::Update, first),
        user(),
    )
    .await
    .unwrap();
    let mut p = judged_plan(&w, Mode::Update, None);
    p.answers.provider = Some("judge".into());
    p.answers.model = Some("small".into());
    run_as(&w, &r, no_gpg(), &p, user()).await.unwrap();
    assert_eq!(judge().as_deref(), Some("judge-AGENT-key"));
}

/// The agent `worker` saved in auto mode with a sign-in for `judge`
/// recorded as its classifier's, beside its own for `gateway`; its auth
/// store.
async fn with_judge(w: &World, r: &Recorder) -> PathBuf {
    let first = Some(Cred::Key(Secret("judge-AGENT-key".into())));
    let s = run_as(
        w,
        r,
        no_gpg(),
        &judged_plan(w, Mode::New, first),
        judging_user(w),
    )
    .await
    .unwrap();
    telchar_core::home::auth_file(&s.layout.home())
}

/// No key stays in the store that the answers don't record as the
/// classifier's: either `provider` is gone from it, or it is recorded.
fn no_unrecorded_key(w: &World, auth: &Path, provider: &str) {
    let recorded = agents::load(&w.root, "worker").unwrap().classifier_login;
    let there = std::fs::read_to_string(auth)
        .unwrap_or_default()
        .contains(&format!("\"{provider}\""));
    assert!(
        !there || recorded.as_deref() == Some(provider),
        "{provider} is in its store, recorded: {recorded:?}"
    );
}

/// D113 (#273): a save that fails after the answers are written (the
/// main sign-in, or the classifier's, fails) has already removed the
/// classifier sign-in nothing uses now: no key is left that the answers
/// don't record.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_sign_in_leaves_no_unrecorded_classifier_key() {
    let w = world();
    let r = Recorder::default();
    let auth = with_judge(&w, &r).await;
    // Switched away from auto mode, and the main sign-in fails.
    let mut p = judged_plan(&w, Mode::Update, None);
    p.answers.asks = agents::Asks::Sender;
    p.cred = Cred::Key(Secret("   ".into()));
    let e = run_as(&w, &r, no_gpg(), &p, judging_user(&w))
        .await
        .unwrap_err();
    assert!(e.contains("saving its key"), "{e}");
    no_unrecorded_key(&w, &auth, "judge");
    assert_eq!(telchar_core::auth::key_in(&auth, "judge"), None);

    // The classifier moved to judge2, whose sign-in fails.
    let w = world();
    let auth = with_judge(&w, &r).await;
    let mut u = judging_user(&w);
    u.providers.insert(
        "judge2".into(),
        json!({"protocol": "openai-chat", "settings": {"baseURL": "http://127.0.0.1:9/v1"},
               "models": {"small": {}}}),
    );
    u.auto_mode = Some(json!({"model": "judge2/small"}));
    let mut p = judged_plan(&w, Mode::Update, None);
    p.classifier = Some(ClassifierLogin {
        provider: "judge2".into(),
        cred: Cred::Key(Secret("   ".into())),
    });
    p.answers.classifier_login = Some("judge2".into());
    let e = run_as(&w, &r, no_gpg(), &p, u).await.unwrap_err();
    assert!(e.contains("auto mode's classifier (judge2)"), "{e}");
    no_unrecorded_key(&w, &auth, "judge");
    assert_eq!(telchar_core::auth::key_in(&auth, "judge"), None);
}

/// D113 (#273): when the classifier sign-in nothing uses can't be removed
/// (its auth store unreadable), saving fails and the answers record it as
/// the classifier's again, so saving again retries.
#[tokio::test(flavor = "multi_thread")]
async fn a_removal_that_fails_fails_the_save_and_stays_recorded() {
    let w = world();
    let r = Recorder::default();
    let auth = with_judge(&w, &r).await;
    let good = std::fs::read_to_string(&auth).unwrap();
    // Unreadable: refused for any change, not overwritten.
    std::fs::write(&auth, format!("{good} not json")).unwrap();
    let mut p = judged_plan(&w, Mode::Update, None);
    p.answers.asks = agents::Asks::Sender;
    let e = run_as(&w, &r, no_gpg(), &p, judging_user(&w))
        .await
        .unwrap_err();
    assert!(e.contains("removing its sign-in for judge"), "{e}");
    assert!(e.contains("saving again removes it"), "{e}");
    assert_eq!(
        agents::load(&w.root, "worker")
            .unwrap()
            .classifier_login
            .as_deref(),
        Some("judge")
    );
    // Put right, saving again removes it.
    std::fs::write(&auth, good).unwrap();
    let s = run_as(&w, &r, no_gpg(), &p, judging_user(&w))
        .await
        .unwrap();
    assert_eq!(telchar_core::auth::key_in(&auth, "judge"), None);
    assert!(s
        .notes
        .iter()
        .any(|n| n == "Removed its sign-in for judge: auto mode's classifier no longer uses it."));
    assert_eq!(
        agents::load(&w.root, "worker").unwrap().classifier_login,
        None
    );
}

/// D113 (#273): removing a sign-in for the classifier's provider that the
/// answers didn't record (left from when it was the agent's own
/// provider) works from what the store has, and says so.
#[tokio::test(flavor = "multi_thread")]
async fn an_unrecorded_signin_the_user_removes_is_removed() {
    let w = world();
    let r = Recorder::default();
    let auth = with_judge(&w, &r).await;
    // As if it had been the agent's own: recorded as nobody's.
    let mut a = agents::load(&w.root, "worker").unwrap();
    a.classifier_login = None;
    agents::save_answers(&agents::Layout::new(&w.root, "worker").unwrap(), &a).unwrap();
    let s = run_as(
        &w,
        &r,
        no_gpg(),
        &judged_plan(&w, Mode::Update, Some(Cred::None)),
        judging_user(&w),
    )
    .await
    .unwrap();
    assert_eq!(telchar_core::auth::key_in(&auth, "judge"), None);
    assert!(
        s.notes.iter().any(|n| n
            == "Removed its sign-in for judge: you chose to remove it (it wasn't recorded as the classifier's)."),
        "{:?}",
        s.notes
    );
}

/// D113 (#273): the classifier moved from judge to judge2: judge2's
/// sign-in is saved and recorded, judge's removed.
#[tokio::test(flavor = "multi_thread")]
async fn a_classifier_moved_to_another_provider_swaps_its_signin() {
    let w = world();
    let r = Recorder::default();
    let auth = with_judge(&w, &r).await;
    let mut u = judging_user(&w);
    u.providers.insert(
        "judge2".into(),
        json!({"protocol": "openai-chat", "settings": {"baseURL": "http://127.0.0.1:9/v1"},
               "models": {"small": {}}}),
    );
    u.auto_mode = Some(json!({"model": "judge2/small"}));
    let mut p = judged_plan(&w, Mode::Update, None);
    p.classifier = Some(ClassifierLogin {
        provider: "judge2".into(),
        cred: Cred::Key(Secret("judge2-AGENT-key".into())),
    });
    p.answers.classifier_login = Some("judge2".into());
    run_as(&w, &r, no_gpg(), &p, u).await.unwrap();
    assert_eq!(telchar_core::auth::key_in(&auth, "judge"), None);
    assert_eq!(
        telchar_core::auth::key_in(&auth, "judge2").as_deref(),
        Some("judge2-AGENT-key")
    );
    assert_eq!(
        telchar_core::auth::key_in(&auth, "gateway").as_deref(),
        Some("gateway-AGENT-key")
    );
    assert_eq!(
        agents::load(&w.root, "worker")
            .unwrap()
            .classifier_login
            .as_deref(),
        Some("judge2")
    );
}

/// D113 (#273): a save that only removes a sign-in leaves its auth store
/// owner-only, even one that had been loosened.
#[tokio::test(flavor = "multi_thread")]
async fn a_removal_only_save_leaves_the_store_owner_only() {
    let w = world();
    let r = Recorder::default();
    let auth = with_judge(&w, &r).await;
    std::fs::set_permissions(&auth, std::fs::Permissions::from_mode(0o644)).unwrap();
    let mut p = judged_plan(&w, Mode::Update, None);
    p.answers.asks = agents::Asks::Sender;
    run_as(&w, &r, no_gpg(), &p, judging_user(&w))
        .await
        .unwrap();
    assert_eq!(telchar_core::auth::key_in(&auth, "judge"), None);
    assert_eq!(mode(&auth), 0o600);
}

/// #274: an agent saved before its provider entry went through the
/// allowlist has the user's key in its config. Saved again, with the key
/// from the user's config as its sign-in (what the wizard's default
/// gives an agent with none in its store), its config is rewritten
/// without the key or anything else of a credential, and the key is in
/// its auth store alone, where its Telchar reads it.
#[tokio::test(flavor = "multi_thread")]
async fn saving_again_rewrites_an_old_copied_entry_through_the_allowlist() {
    let w = world();
    let r = Recorder::default();
    let mut u = user(&w);
    u.providers = serde_json::from_value(json!({
        "gateway": {
            "env": ["GATEWAY_API_KEY"],
            "settings": {"baseURL": "http://127.0.0.1:9/v1", "apiKey": "lit-OLD-key",
                         "queryParams": {"sig": "lit-sig"}},
            "headers": {"Authorization": "Bearer lit-header"},
            "models": {"model": {"limit": {"context": 1000}}}
        }
    }))
    .unwrap();
    let a = answers(&w, "worker");
    // Saved as before #274: the user's entry copied whole.
    let l = agents::save(&w.root, &a, Mode::New, &u).unwrap();
    let config = l.config_dir().join("telchar.json");
    let mut old: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
    old["providers"]["gateway"] = u.providers["gateway"].clone();
    std::fs::write(&config, serde_json::to_vec_pretty(&old).unwrap()).unwrap();
    let auth = telchar_core::home::auth_file(&l.home());
    assert!(telchar_core::auth::entry_in(&auth, "gateway").is_none());

    let plan = Plan {
        prune: Vec::new(),
        classifier: None,
        removes: Vec::new(),
        mode: Mode::Update,
        answers: a,
        cred: Cred::Key(Secret("lit-OLD-key".into())),
        sign: SignPlan::YouSign,
    };
    let s = run_as(&w, &r, no_gpg(), &plan, u).await.unwrap();
    let text = std::fs::read_to_string(&config).unwrap();
    for secret in ["lit-OLD-key", "lit-sig", "lit-header"] {
        assert!(
            !text.contains(secret),
            "{secret} still in its config: {text}"
        );
    }
    let cfg: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        cfg["providers"]["gateway"],
        json!({
            "env": ["GATEWAY_API_KEY"],
            "settings": {"baseURL": "http://127.0.0.1:9/v1"},
            "models": {"model": {"limit": {"context": 1000}}}
        })
    );
    // The key is in its store, and nowhere else of the agent's.
    assert_eq!(
        telchar_core::auth::key_in(&auth, "gateway").as_deref(),
        Some("lit-OLD-key")
    );
    let holders: Vec<PathBuf> = all_files(&s.layout.dir())
        .into_iter()
        .filter(|(_, t)| t.contains("lit-OLD-key"))
        .map(|(p, _)| p)
        .collect();
    assert_eq!(holders, vec![auth]);
}
