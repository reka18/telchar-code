//! The wizard, screen by screen, with keys and a fake backend: each
//! screen's checks, Esc going back, a new agent and a changed one (its
//! answers pre-filled), nothing written before the review, and the review
//! showing the command the service will run.

use super::*;
use ratatui::crossterm::event::{KeyEventKind, KeyEventState};
use std::cell::RefCell;
use std::collections::HashMap;
use telchar_core::agent_service::Os;

struct Fake {
    _dir: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    repo: PathBuf,
    agents: Vec<String>,
    providers: Vec<ProviderRow>,
    models: Vec<ModelRow>,
    efforts: Vec<String>,
    env: HashMap<String, String>,
    git: HashMap<String, String>,
    primaries: Vec<SecretKey>,
    logins: Vec<(String, String)>,
    mcp: Vec<(String, bool)>,
    secrets_fail: Option<String>,
    /// Each repository's worktrees, by its path.
    worktrees: HashMap<PathBuf, Vec<WorktreeRow>>,
    /// Each repository's per-repo config files, by its path.
    repo_files: HashMap<PathBuf, Vec<String>>,
    /// What `models` was asked with.
    asked: RefCell<Vec<(Answers, Cred)>>,
    /// The `claude` found, if Claude Code is installed.
    claude: Option<telchar_ai::claude_agent::Found>,
    /// Why that copy can't be used (too old), if it can't.
    claude_problem: Option<String>,
    /// The user's setup (their `autoMode` and providers), for the
    /// classifier.
    setup: agents::UserSetup,
    /// How each provider signs in for the classifier; any other is
    /// offered a key.
    classifier_signins: HashMap<String, ClassifierSignIn>,
    /// Why listing the models fails, when it does (#404).
    list_fail: RefCell<Option<String>>,
    /// Keys pressed: a test that presses more than [`KEY_BUDGET`] loops,
    /// and fails instead of hanging.
    pressed: std::cell::Cell<usize>,
    /// Ends the watchdog when the test is done ([`watchdog`]).
    _watchdog: Watchdog,
    /// Offer the drafts kept (#404): off where a test opens a second
    /// wizard on the same agent and expects to start afresh.
    offer_drafts: bool,
    /// How the gateway's API routes answer (#405).
    routes: RefCell<Vec<(String, Result<String, String>)>>,
    /// tailbus here, when it is (D126).
    tailbus: Option<telchar_core::tailbus_peer::Here>,
    /// The agents whose services run.
    running: Vec<String>,
    /// What checking a typed model id finds (#451).
    check: RefCell<ModelCheck>,
    /// What `check_model` was asked with: the id and the sign-in.
    checked: RefCell<Vec<(String, Cred)>>,
}

/// Keys a test may press.
const KEY_BUDGET: usize = 20_000;

/// How long a wizard test may take before the watchdog ends the run.
const TEST_LIMIT: std::time::Duration = std::time::Duration::from_secs(120);

/// Aborts the test binary when a test outlives [`TEST_LIMIT`]: a hang
/// fails in bounded time instead of running on (it waits on a channel,
/// using no CPU). Dropped with the test's [`Fake`].
struct Watchdog(Option<std::sync::mpsc::Sender<()>>);

impl Drop for Watchdog {
    fn drop(&mut self) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(());
        }
    }
}

fn watchdog() -> Watchdog {
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let name = std::thread::current()
        .name()
        .unwrap_or("a wizard test")
        .to_string();
    std::thread::spawn(move || {
        if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = rx.recv_timeout(TEST_LIMIT) {
            eprintln!("{name} took over {TEST_LIMIT:?}: it hangs; ending the run");
            std::process::abort();
        }
    });
    Watchdog(Some(tx))
}

fn fake() -> Fake {
    // Short, so an agent's GPG home fits gpg's sockets.
    let dir = tempfile::Builder::new().prefix("tw").tempdir().unwrap();
    let b = dir.path().canonicalize().unwrap();
    let home = b.join("home");
    let repo = home.join("code/app");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(home.join("code/notes")).unwrap();
    let key = |kind| MethodRow {
        label: "API key".into(),
        kind,
    };
    Fake {
        root: b.join("a"),
        home,
        repo,
        agents: vec![],
        providers: vec![
            ProviderRow {
                id: "gateway".into(),
                name: "A Gateway".into(),
                untested: true,
                methods: vec![key(Kind::Key)],
                key_page: Some("https://example.invalid/keys".into()),
                env_var: Some("GATEWAY_API_KEY".into()),
            },
            ProviderRow {
                id: "bifrost".into(),
                name: "Bifrost".into(),
                untested: false,
                methods: vec![key(Kind::Key)],
                key_page: None,
                env_var: Some("BIFROST_API_KEY".into()),
            },
            ProviderRow {
                id: "claude-agent".into(),
                name: "Claude Code".into(),
                untested: false,
                methods: vec![MethodRow {
                    label: "Claude Code token".into(),
                    kind: Kind::ClaudeToken { create: true },
                }],
                key_page: None,
                env_var: None,
            },
            ProviderRow {
                id: "oauthy".into(),
                name: "OAuth One".into(),
                untested: true,
                methods: vec![
                    MethodRow {
                        label: "Browser".into(),
                        kind: Kind::Browser { paste: true },
                    },
                    key(Kind::Key),
                ],
                key_page: None,
                env_var: None,
            },
        ],
        models: vec![
            ModelRow {
                id: "m-new".into(),
                detail: "Newest".into(),
            },
            ModelRow {
                id: "m-old".into(),
                detail: "Older".into(),
            },
        ],
        efforts: vec!["low".into(), "high".into()],
        env: HashMap::from([("MY_KEY".to_string(), "from-env-SECRET".to_string())]),
        git: HashMap::from([
            ("user.name".to_string(), "Some Owner".to_string()),
            (
                "user.email".to_string(),
                "owner@example.invalid".to_string(),
            ),
            (
                "user.signingkey".to_string(),
                "ABCDEF0123456789".to_string(),
            ),
        ]),
        primaries: vec![SecretKey {
            fpr: "0123456789ABCDEF0123456789ABCDEF01234567".into(),
            uid: "Some Owner <owner@example.invalid>".into(),
            sub: false,
            can_sign: false,
            secret: true,
            primary: "0123456789ABCDEF0123456789ABCDEF01234567".into(),
            unusable: false,
        }],
        logins: vec![],
        mcp: vec![("fs".into(), false), ("tok".into(), true)],
        secrets_fail: None,
        worktrees: HashMap::new(),
        repo_files: HashMap::new(),
        asked: RefCell::new(Vec::new()),
        claude: Some(telchar_ai::claude_agent::Found {
            path: PathBuf::from("/opt/bin/claude"),
            fallback: false,
        }),
        claude_problem: None,
        setup: agents::UserSetup::default(),
        classifier_signins: HashMap::new(),
        list_fail: RefCell::new(None),
        pressed: std::cell::Cell::new(0),
        _watchdog: watchdog(),
        offer_drafts: false,
        routes: RefCell::new(Vec::new()),
        tailbus: None,
        running: Vec::new(),
        check: RefCell::new(ModelCheck::Unchecked("the fake has no list".into())),
        checked: RefCell::new(Vec::new()),
        _dir: dir,
    }
}

impl Backend for Fake {
    fn tailbus(&self) -> Option<telchar_core::tailbus_peer::Here> {
        self.tailbus.clone()
    }
    fn running(&self, name: &str) -> bool {
        self.running.iter().any(|n| n == name)
    }
    fn agents(&self) -> Vec<String> {
        self.agents.clone()
    }
    fn root(&self) -> PathBuf {
        self.root.clone()
    }
    fn home(&self) -> PathBuf {
        self.home.clone()
    }
    fn check_repository(&self, p: &Path) -> Result<PathBuf, String> {
        agents::check_repository(p, &self.root, std::slice::from_ref(&self.home))?;
        Ok(p.canonicalize().unwrap())
    }
    fn complete(&self, query: &str) -> Vec<String> {
        ["~/code/app/", "~/code/notes/"]
            .iter()
            .filter(|c| c.starts_with(query))
            .map(|c| c.to_string())
            .collect()
    }
    fn providers(&self) -> Vec<ProviderRow> {
        self.providers.clone()
    }
    fn bifrost_url(&self) -> String {
        "http://127.0.0.1:8080".into()
    }
    fn models(&self, a: &Answers, cred: &Cred) -> Result<Vec<ModelRow>, String> {
        self.asked.borrow_mut().push((a.clone(), cred.clone()));
        if let Some(e) = self.list_fail.borrow().clone() {
            return Err(e);
        }
        Ok(self.models.clone())
    }
    fn efforts(&self, a: &Answers, _: &Cred) -> Vec<String> {
        if a.model.as_deref() == Some("m-old") {
            Vec::new()
        } else {
            self.efforts.clone()
        }
    }
    fn env(&self, var: &str) -> Option<String> {
        self.env.get(var).cloned()
    }
    fn check_token(&self, t: &str) -> Result<String, String> {
        if t.starts_with("sk-ant-") {
            Ok(t.to_string())
        } else {
            Err("That isn't a Claude Code token".into())
        }
    }
    fn agent_choices(&self) -> Vec<String> {
        vec![
            "build".into(),
            "plan".into(),
            "review".into(),
            "fixer".into(),
        ]
    }
    fn mcp(&self) -> Vec<(String, bool)> {
        self.mcp.clone()
    }
    fn skills(&self) -> Vec<String> {
        vec!["~/skills".into()]
    }
    fn git_default(&self, key: &str) -> Option<String> {
        self.git.get(key).cloned()
    }
    fn primaries(&self) -> Result<Vec<SecretKey>, String> {
        Ok(self.primaries.clone())
    }
    fn key_file(&self, p: &Path) -> Result<(), String> {
        if p.ends_with("key.asc") && p.is_file() {
            Ok(())
        } else {
            Err(format!("{} isn't an armored secret key", p.display()))
        }
    }
    fn places(&self) -> Places {
        Places {
            os: Os::Mac,
            dir: self.home.join("Library/LaunchAgents"),
            uid: 501,
        }
    }
    fn user_dirs(&self) -> agents::UserDirs {
        agents::UserDirs {
            data: self.root.parent().unwrap().to_path_buf(),
            state: self.home.join(".local/state/telchar"),
            services: self.home.join("Library/LaunchAgents"),
            tailbus: self.home.join(".local/state/tailbus"),
        }
    }
    fn path(&self) -> String {
        "/opt/bin:/usr/bin:/bin".into()
    }
    fn has_login(&self, name: &str, provider: &str) -> bool {
        self.logins.iter().any(|(n, p)| n == name && p == provider)
    }
    fn secrets_ok(&self, _server: &str) -> Result<(), String> {
        match &self.secrets_fail {
            Some(e) => Err(e.clone()),
            None => Ok(()),
        }
    }
    fn worktrees(&self, _agent: &str, repo: &Path) -> Vec<WorktreeRow> {
        self.worktrees.get(repo).cloned().unwrap_or_default()
    }
    fn repo_config(&self, repo: &Path) -> Result<Vec<String>, String> {
        Ok(self.repo_files.get(repo).cloned().unwrap_or_default())
    }
    fn claude(&self) -> Option<telchar_ai::claude_agent::Found> {
        self.claude.clone()
    }
    fn claude_problem(&self, _: &telchar_ai::claude_agent::Found) -> Option<String> {
        self.claude_problem.clone()
    }
    fn classifier_signin(&self, provider: &str) -> ClassifierSignIn {
        self.classifier_signins
            .get(provider)
            .cloned()
            .unwrap_or_else(|| {
                ClassifierSignIn::Offered(ProviderRow {
                    id: provider.into(),
                    name: format!("The {provider} provider"),
                    untested: true,
                    methods: vec![MethodRow {
                        label: "API key".into(),
                        kind: Kind::Key,
                    }],
                    key_page: None,
                    env_var: Some("JUDGE_API_KEY".into()),
                })
            })
    }
    fn config_key(&self, provider: &str) -> Option<agents::ConfigKey> {
        let def = self.setup.providers.get(provider)?;
        agents::config_key(
            provider,
            def,
            &self.home.join(".config/telchar"),
            &self.home,
            &|v| self.env.get(v).cloned(),
        )
    }
    fn own_copy(&self, provider: &str) -> Option<agents::OwnCopy> {
        self.setup
            .providers
            .get(provider)
            .map(|def| agents::own_copy(provider, def))
    }
    fn check_model(&self, a: &Answers, cred: &Cred) -> ModelCheck {
        self.checked
            .borrow_mut()
            .push((a.model.clone().unwrap_or_default(), cred.clone()));
        self.check.borrow().clone()
    }
    fn routes(&self, a: &Answers, _: &Cred) -> Vec<(String, Result<String, String>)> {
        if a.provider.as_deref() == Some("bifrost") {
            self.routes.borrow().clone()
        } else {
            Vec::new()
        }
    }
    fn draft(&self, name: &str) -> Option<Draft> {
        self.offer_drafts
            .then(|| draft::read(&self.root, name))
            .flatten()
    }
    fn classifier(&self, a: &Answers) -> ClassifierView {
        let l = Layout::new(&self.root, "worker").unwrap();
        ClassifierView {
            classifier: agents::classifier_of(a, &l, &self.setup),
            missing: self.setup.auto_mode_missing.clone(),
            copied: self.setup.auto_mode.is_some(),
        }
    }
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent {
        code,
        modifiers: KeyModifiers::NONE,
        kind: KeyEventKind::Press,
        state: KeyEventState::NONE,
    }
}

fn press(w: &mut Wizard, b: &Fake, code: KeyCode) -> Action {
    b.pressed.set(b.pressed.get() + 1);
    assert!(
        b.pressed.get() <= KEY_BUDGET,
        "over {KEY_BUDGET} keys: the test loops (on {:?}: {})",
        w.screen,
        w.note
    );
    w.key(key(code), b)
}

fn enter(w: &mut Wizard, b: &Fake) -> Action {
    press(w, b, KeyCode::Enter)
}

fn typed(w: &mut Wizard, b: &Fake, s: &str) {
    for c in s.chars() {
        press(w, b, KeyCode::Char(c));
    }
}

fn clear(w: &mut Wizard, b: &Fake) {
    w.key(
        KeyEvent {
            code: KeyCode::Char('u'),
            modifiers: KeyModifiers::CONTROL,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        },
        b,
    );
}

fn text(w: &Wizard, b: &Fake) -> String {
    w.lines(b)
        .iter()
        .map(|l| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Move the form cursor to the row `id`.
fn to_row(w: &mut Wizard, b: &Fake, id: RowId) {
    for _ in 0..80 {
        press(w, b, KeyCode::Up);
    }
    for _ in 0..80 {
        if w.rows().get(w.row).map(|r| r.id) == Some(id) {
            return;
        }
        press(w, b, KeyCode::Down);
    }
    panic!("no row {id:?} in {:?}", w.rows());
}

/// On the repositories screen: `a`, the path, Enter, then the name (the
/// one offered unless `name`), Enter.
fn add_repo(w: &mut Wizard, b: &Fake, path: &str, name: Option<&str>) {
    assert_eq!(w.repo_mode, RepoMode::List);
    press(w, b, KeyCode::Char('a'));
    typed(w, b, path);
    enter(w, b);
    assert!(
        matches!(w.repo_mode, RepoMode::Name(_)),
        "{path}: {}",
        w.note
    );
    if let Some(n) = name {
        clear(w, b);
        typed(w, b, n);
    }
    enter(w, b);
    assert_eq!(w.repo_mode, RepoMode::List, "{path}: {}", w.note);
}

/// A new agent's wizard walked to the review with every default.
fn to_review(w: &mut Wizard, b: &Fake, name: &str) {
    typed(w, b, name);
    assert_eq!(enter(w, b), Action::None);
    assert_eq!(w.screen, Screen::Folder, "{}", w.note);
    enter(w, b);
    assert_eq!(w.screen, Screen::Repository);
    add_repo(w, b, "~/code/app", None);
    enter(w, b);
    assert_eq!(w.screen, Screen::Provider, "{}", w.note);
    typed(w, b, "gate");
    enter(w, b);
    assert_eq!(w.screen, Screen::Credential);
    typed(w, b, "sk-pasted-SECRET");
    enter(w, b);
    assert_eq!(w.screen, Screen::Model, "{}", w.note);
    enter(w, b);
    assert_eq!(w.screen, Screen::Effort);
    press(w, b, KeyCode::Down);
    press(w, b, KeyCode::Down);
    enter(w, b);
    assert_eq!(w.screen, Screen::Mode);
    enter(w, b);
    assert_eq!(w.screen, Screen::Permissions);
    enter(w, b);
    assert_eq!(w.screen, Screen::Identity, "{}", w.note);
    enter(w, b);
    assert_eq!(w.screen, Screen::Review, "{}", w.note);
}

#[test]
fn a_new_agent_walks_eight_steps_and_writes_nothing_before_the_review() {
    let b = fake();
    let mut w = Wizard::new(&b, None, None);
    assert_eq!(w.mode, Mode::New);
    assert_eq!((w.screen, w.screen.step()), (Screen::Name, 1));
    to_review(&mut w, &b, "worker");
    assert_eq!(w.screen.step(), 8);
    // Nothing of the agent's before the review: only the wizard's draft
    // (#404).
    assert!(!b.root.join("worker").join(agents::FILE).exists());
    assert!(
        agents::list(&b.root).is_empty(),
        "nothing written before the review"
    );
    let shown = text(&w, &b);
    assert!(
        shown.contains("telchar --headless --name worker -m gateway/m-new#high"),
        "{shown}"
    );
    assert!(shown.contains("`telchar __agent worker`"), "{shown}");
    assert!(shown.contains("worktrees"), "{shown}");
    assert!(
        shown.contains("agent.json") && shown.contains("auth.json"),
        "{shown}"
    );
    assert!(
        !shown.contains("sk-pasted-SECRET"),
        "the key is never shown"
    );
    match enter(&mut w, &b) {
        Action::Save(p) => {
            assert_eq!(p.mode, Mode::New);
            assert_eq!(p.cred, Cred::Key(Secret("sk-pasted-SECRET".into())));
            assert_eq!(p.sign, SignPlan::YouSign);
            let a = &p.answers;
            assert_eq!(a.name, "worker");
            assert_eq!(
                a.repositories,
                vec![Repository {
                    name: "app".into(),
                    path: b.repo.clone(),
                    leave_out: vec![],
                }]
            );
            assert_eq!(a.default_repository.as_deref(), Some("app"));
            assert_eq!(a.parallel, Some(agents::PARALLEL_DEFAULT));
            assert_eq!(a.model_spec().as_deref(), Some("gateway/m-new#high"));
            assert_eq!(a.asks, Asks::Sender);
            assert_eq!(a.path.as_deref(), Some("/opt/bin:/usr/bin:/bin"));
            // The offered deny rules are on for a new agent.
            assert_eq!(a.deny.len(), OFFERED_DENY.len());
            // Git identity and the signing profile default to the user's.
            assert_eq!(a.git.name.as_deref(), Some("Some Owner"));
            let Signing::User { profile } = &a.signing else {
                panic!()
            };
            assert_eq!(profile.key.as_deref(), Some("ABCDEF0123456789"));
            // The exact command the review showed.
            let l = Layout::new(&b.root, "worker").unwrap();
            let args = agents::launch(a, &l, &b.user_dirs()).args().join(" ");
            assert!(shown.contains(&args), "{args}\n{shown}");
        }
        other => panic!("{other:?}"),
    }
    assert!(
        agents::list(&b.root).is_empty(),
        "the wizard itself never saves"
    );
    // Saved: the done screen.
    w.finished(
        &b,
        Outcome {
            saved: Ok(vec!["Its service: x.plist".into()]),
            answer: Some(Ok("Ready.".into())),
            log: String::new(),
            stop: None,
        },
    );
    assert_eq!(w.screen, Screen::Done);
    let shown = text(&w, &b);
    assert!(shown.contains("It answered the test request") && shown.contains("Ready."));
    assert_eq!(enter(&mut w, &b), Action::Close);
}

#[test]
fn the_done_screen_shows_a_failure_and_the_log() {
    let b = fake();
    let mut w = Wizard::new(&b, Some("worker"), None);
    w.finished(
        &b,
        Outcome {
            saved: Ok(vec![]),
            answer: Some(Err("worker didn't answer within 180 seconds".into())),
            log: "error: no key\nexiting".into(),
            stop: None,
        },
    );
    let shown = text(&w, &b);
    assert!(shown.contains("The test request FAILED"), "{shown}");
    assert!(shown.contains("worker didn't answer"), "{shown}");
    assert!(shown.contains("The end of its log") && shown.contains("error: no key"));
    w.finished(
        &b,
        Outcome {
            saved: Err("the signing check failed: bad".into()),
            answer: None,
            log: String::new(),
            stop: None,
        },
    );
    assert!(text(&w, &b).contains("It wasn't saved"));
}

#[test]
fn names_are_checked() {
    let mut b = fake();
    b.agents = vec!["taken".into()];
    let mut w = Wizard::new(&b, None, None);
    for bad in ["Bad Name", "-x", "1abc", "a--b", &"x".repeat(49)] {
        clear(&mut w, &b);
        typed(&mut w, &b, bad);
        enter(&mut w, &b);
        assert_eq!(w.screen, Screen::Name, "{bad}");
        assert!(w.note.contains("can't name an agent"), "{bad}: {}", w.note);
    }
    clear(&mut w, &b);
    typed(&mut w, &b, "taken");
    enter(&mut w, &b);
    assert!(
        w.note.contains("already an agent called taken"),
        "{}",
        w.note
    );
    clear(&mut w, &b);
    typed(&mut w, &b, "sign");
    enter(&mut w, &b);
    assert!(w.note.contains("telchar headless sign"), "{}", w.note);
    clear(&mut w, &b);
    typed(&mut w, &b, "ok-1");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Folder);
    // `telchar headless NAME` pre-fills it.
    let w = Wizard::new(&b, Some("given"), None);
    assert_eq!(w.input, "given");
}

#[test]
fn esc_goes_back_a_screen_and_leaving_the_first_cancels() {
    let b = fake();
    let mut w = Wizard::new(&b, None, None);
    typed(&mut w, &b, "worker");
    enter(&mut w, &b);
    enter(&mut w, &b);
    press(&mut w, &b, KeyCode::Char('a'));
    typed(&mut w, &b, "~/code/notes");
    // Esc while adding goes back to the list; what was typed is dropped.
    assert_eq!(press(&mut w, &b, KeyCode::Esc), Action::None);
    assert_eq!(
        (w.screen, &w.repo_mode),
        (Screen::Repository, &RepoMode::List)
    );
    assert_eq!(w.input, "");
    assert_eq!(press(&mut w, &b, KeyCode::Esc), Action::None);
    assert_eq!(w.screen, Screen::Folder);
    enter(&mut w, &b);
    assert!(
        w.a.repositories.is_empty(),
        "the draft has no repository yet"
    );
    add_repo(&mut w, &b, "~/code/app", None);
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Provider);
    press(&mut w, &b, KeyCode::Esc);
    assert_eq!(w.screen, Screen::Repository);
    assert!(
        text(&w, &b).contains("~/code/app"),
        "a committed answer is shown again"
    );
    press(&mut w, &b, KeyCode::Esc);
    press(&mut w, &b, KeyCode::Esc);
    assert_eq!(w.screen, Screen::Name);
    assert_eq!(w.input, "worker");
    // Leaving the first screen with answers given asks first (#404).
    assert_eq!(press(&mut w, &b, KeyCode::Esc), Action::None);
    assert!(w.leaving);
    assert_eq!(press(&mut w, &b, KeyCode::Char('y')), Action::Cancel);
    // Ctrl-C leaves at once with nothing answered.
    let mut w = Wizard::new(&b, None, None);
    let a = w.key(
        KeyEvent {
            code: KeyCode::Char('c'),
            modifiers: KeyModifiers::CONTROL,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        },
        &b,
    );
    assert_eq!(a, Action::Cancel);
    assert!(agents::list(&b.root).is_empty());
}

#[test]
fn esc_walks_back_from_the_review_through_every_screen() {
    let b = fake();
    let mut w = Wizard::new(&b, None, None);
    to_review(&mut w, &b, "worker");
    let mut seen = vec![w.screen];
    // Esc back to the first screen, where leaving asks first (#404).
    while press(&mut w, &b, KeyCode::Esc) == Action::None && !w.leaving {
        seen.push(w.screen);
    }
    assert!(w.leaving, "leaving asks first");
    assert_eq!(press(&mut w, &b, KeyCode::Char('y')), Action::Cancel);
    assert_eq!(
        seen,
        vec![
            Screen::Review,
            Screen::Identity,
            Screen::Permissions,
            Screen::Mode,
            Screen::Effort,
            Screen::Model,
            Screen::Credential,
            Screen::Provider,
            Screen::Repository,
            Screen::Folder,
            Screen::Name,
        ]
    );
}

#[test]
fn the_repository_refuses_home_root_and_non_repositories() {
    let b = fake();
    let mut w = Wizard::new(&b, Some("worker"), None);
    enter(&mut w, &b);
    enter(&mut w, &b);
    press(&mut w, &b, KeyCode::Char('a'));
    for bad in ["~", "/", "~/code/notes", "relative/path", "~/missing"] {
        clear(&mut w, &b);
        typed(&mut w, &b, bad);
        enter(&mut w, &b);
        assert_eq!(w.screen, Screen::Repository, "{bad}");
        assert_eq!(w.repo_mode, RepoMode::Path, "{bad}");
        assert!(!w.note.is_empty(), "{bad}");
    }
    clear(&mut w, &b);
    typed(&mut w, &b, "~");
    enter(&mut w, &b);
    assert!(w.note.contains("home folder"), "{}", w.note);
    clear(&mut w, &b);
    typed(&mut w, &b, "/");
    enter(&mut w, &b);
    assert!(w.note.contains("can't work in /"), "{}", w.note);
    // Tab completes.
    clear(&mut w, &b);
    typed(&mut w, &b, "~/code/");
    press(&mut w, &b, KeyCode::Tab);
    assert_eq!(w.offered.len(), 2);
    typed(&mut w, &b, "a");
    press(&mut w, &b, KeyCode::Tab);
    assert_eq!(w.input, "~/code/app/");
    // None: its workspace.
    clear(&mut w, &b);
    enter(&mut w, &b);
    assert_eq!(w.repo_mode, RepoMode::List);
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Provider);
    assert!(w.a.repositories.is_empty());
    assert_eq!(w.a.limit(), 1);
}

#[test]
fn bifrost_asks_its_url_then_its_key_and_lists_models_with_it() {
    let b = fake();
    let mut w = Wizard::new(&b, Some("worker"), None);
    enter(&mut w, &b);
    enter(&mut w, &b);
    enter(&mut w, &b);
    typed(&mut w, &b, "bifrost");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::BaseUrl);
    assert_eq!(w.input, "http://127.0.0.1:8080", "the configured URL");
    clear(&mut w, &b);
    typed(&mut w, &b, "ftp://gateway");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::BaseUrl);
    assert!(w.note.contains("isn't an http(s) URL"), "{}", w.note);
    clear(&mut w, &b);
    typed(&mut w, &b, "http://gateway.example.invalid:8080/");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Credential, "{}", w.note);
    assert_eq!(
        w.a.base_url.as_deref(),
        Some("http://gateway.example.invalid:8080")
    );
    typed(&mut w, &b, "vk-SECRET");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Model);
    let asked = b.asked.borrow();
    let (a, cred) = asked.last().unwrap();
    assert_eq!(a.provider.as_deref(), Some("bifrost"));
    assert_eq!(
        a.base_url.as_deref(),
        Some("http://gateway.example.invalid:8080")
    );
    assert_eq!(cred, &Cred::Key(Secret("vk-SECRET".into())));
}

#[test]
fn a_key_comes_from_an_environment_variable_or_a_paste_and_is_never_shown() {
    let b = fake();
    let mut w = Wizard::new(&b, Some("worker"), None);
    for _ in 0..3 {
        enter(&mut w, &b);
    }
    typed(&mut w, &b, "gate");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Credential);
    // Pasted: shown only as its length.
    typed(&mut w, &b, "sk-pasted-SECRET");
    let shown = text(&w, &b);
    assert!(!shown.contains("sk-pasted-SECRET"), "{shown}");
    assert!(shown.contains("16 characters, not shown"), "{shown}");
    // Switched to a variable: the paste is dropped.
    press(&mut w, &b, KeyCode::Up);
    press(&mut w, &b, KeyCode::Right);
    assert_eq!(w.source, Source::EnvVar);
    press(&mut w, &b, KeyCode::Down);
    assert!(text(&w, &b).contains("such as GATEWAY_API_KEY"));
    typed(&mut w, &b, "UNSET_VAR");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Credential);
    assert!(w.note.contains("isn't set here"), "{}", w.note);
    clear(&mut w, &b);
    typed(&mut w, &b, "not a name");
    enter(&mut w, &b);
    assert!(w.note.contains("variable's name"), "{}", w.note);
    clear(&mut w, &b);
    typed(&mut w, &b, "$MY_KEY");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Model);
    assert_eq!(w.cred, Cred::Key(Secret("from-env-SECRET".into())));
    assert!(!text(&w, &b).contains("from-env-SECRET"));
    // An empty paste is refused.
    press(&mut w, &b, KeyCode::Esc);
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Credential);
    assert!(w.note.contains("paste it first"), "{}", w.note);
}

#[test]
fn claude_code_takes_a_setup_token_and_offers_its_tools() {
    let b = fake();
    let mut w = Wizard::new(&b, Some("worker"), None);
    for _ in 0..3 {
        enter(&mut w, &b);
    }
    typed(&mut w, &b, "claude");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Credential);
    assert_eq!(w.source, Source::SetupToken);
    assert_eq!(enter(&mut w, &b), Action::SetupToken);
    // Claude Code printed nothing Telchar could read: paste it.
    w.token_made(&b, Ok(None));
    assert_eq!(w.source, Source::Paste);
    assert!(w.note.contains("paste it"), "{}", w.note);
    press(&mut w, &b, KeyCode::Down);
    typed(&mut w, &b, "not-a-token");
    enter(&mut w, &b);
    assert!(w.note.contains("isn't a Claude Code token"), "{}", w.note);
    press(&mut w, &b, KeyCode::Up);
    press(&mut w, &b, KeyCode::Left);
    assert_eq!(w.source, Source::SetupToken);
    w.token_made(&b, Ok(Some("sk-ant-made-token".into())));
    assert_eq!(w.screen, Screen::Model);
    assert_eq!(w.cred, Cred::Token(Secret("sk-ant-made-token".into())));
    enter(&mut w, &b);
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Mode);
    to_row(&mut w, &b, RowId::ClaudeTools);
    press(&mut w, &b, KeyCode::Right);
    assert_eq!(w.a.claude_tools, Some(ClaudeTools::Claude));
    press(&mut w, &b, KeyCode::Right);
    assert_eq!(w.a.claude_tools, Some(ClaudeTools::Telchar));
}

#[test]
fn an_oauth_provider_signs_in_when_saving() {
    let b = fake();
    let mut w = Wizard::new(&b, Some("worker"), None);
    for _ in 0..3 {
        enter(&mut w, &b);
    }
    typed(&mut w, &b, "oauth");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Method, "two ways in: it asks which");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Credential);
    assert_eq!(w.source, Source::OAuth);
    enter(&mut w, &b);
    assert_eq!(w.cred, Cred::OAuth(Kind::Browser { paste: true }));
}

#[test]
fn a_model_with_no_levels_skips_the_effort_and_one_can_be_typed() {
    let mut b = fake();
    let mut w = Wizard::new(&b, Some("worker"), None);
    for _ in 0..3 {
        enter(&mut w, &b);
    }
    typed(&mut w, &b, "gate");
    enter(&mut w, &b);
    typed(&mut w, &b, "k");
    enter(&mut w, &b);
    // Newest first; the filter narrows.
    let shown = text(&w, &b);
    assert!(shown.find("m-new").unwrap() < shown.find("m-old").unwrap());
    typed(&mut w, &b, "old");
    enter(&mut w, &b);
    assert_eq!(w.a.model.as_deref(), Some("m-old"));
    assert_eq!(w.screen, Screen::Mode, "no effort levels");
    assert_eq!(w.a.effort, None);
    // No list: the id typed is taken.
    b.models.clear();
    press(&mut w, &b, KeyCode::Esc);
    assert_eq!(w.screen, Screen::Model);
    assert!(w.note.contains("type the model's id"), "{}", w.note);
    clear(&mut w, &b);
    typed(&mut w, &b, "gateway/typed-model");
    enter(&mut w, &b);
    assert_eq!(w.a.model.as_deref(), Some("typed-model"));
}

#[test]
fn what_it_may_do_is_checked() {
    let mut b = fake();
    let mut w = Wizard::new(&b, Some("worker"), None);
    to_review_from(&mut w, &b);
    // Back to the permissions.
    press(&mut w, &b, KeyCode::Esc);
    press(&mut w, &b, KeyCode::Esc);
    assert_eq!(w.screen, Screen::Permissions);
    // Auto: a plain warning.
    to_row(&mut w, &b, RowId::Asks);
    press(&mut w, &b, KeyCode::Char(' '));
    assert_eq!(w.a.asks, Asks::Auto);
    assert!(text(&w, &b).contains(AUTO_WARNING));
    // A rule added, and one turned off.
    to_row(&mut w, &b, RowId::NewDeny);
    typed(&mut w, &b, "shell git reset --hard*");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Permissions, "Enter adds the rule");
    to_row(&mut w, &b, RowId::Deny(0));
    press(&mut w, &b, KeyCode::Char(' '));
    to_row(&mut w, &b, RowId::NewDeny);
    typed(&mut w, &b, "nopattern");
    enter(&mut w, &b);
    assert!(w.note.contains("an action and a pattern"), "{}", w.note);
    clear(&mut w, &b);
    // Steps.
    to_row(&mut w, &b, RowId::Steps);
    for bad in ["0", "abc", "-1"] {
        clear(&mut w, &b);
        typed(&mut w, &b, bad);
        enter(&mut w, &b);
        assert_eq!(w.screen, Screen::Permissions, "{bad}");
        assert!(w.note.contains("step limit"), "{bad}");
    }
    clear(&mut w, &b);
    typed(&mut w, &b, "300");
    // Sandbox folders.
    to_row(&mut w, &b, RowId::Sandbox);
    typed(&mut w, &b, "relative/dir");
    enter(&mut w, &b);
    assert!(w.note.contains("must be absolute"), "{}", w.note);
    clear(&mut w, &b);
    typed(&mut w, &b, "~/scratch, /tmp/x");
    // Web search cycles, from Telchar's default.
    to_row(&mut w, &b, RowId::WebSearch);
    press(&mut w, &b, KeyCode::Right);
    assert_eq!(w.a.websearch.as_deref(), Some("off"));
    // An MCP server with secrets, copied: checked before going on.
    to_row(&mut w, &b, RowId::Mcp(1));
    press(&mut w, &b, KeyCode::Char(' '));
    to_row(&mut w, &b, RowId::McpSecrets(1));
    press(&mut w, &b, KeyCode::Char(' '));
    assert_eq!(w.a.mcp_secrets, vec!["tok".to_string()]);
    b.secrets_fail = Some("tok's secret $TOK isn't set here".into());
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Permissions);
    assert!(w.note.contains("$TOK"), "{}", w.note);
    // Turning the server off drops its secrets too.
    to_row(&mut w, &b, RowId::Mcp(1));
    press(&mut w, &b, KeyCode::Char(' '));
    assert!(w.a.mcp_secrets.is_empty() && w.a.mcp.is_empty());
    to_row(&mut w, &b, RowId::Skill(0));
    press(&mut w, &b, KeyCode::Char(' '));
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Identity, "{}", w.note);
    let a = &w.a;
    assert_eq!(a.steps, Some(300));
    assert_eq!(a.sandbox_write, vec!["~/scratch", "/tmp/x"]);
    assert_eq!(a.skills, vec!["~/skills"]);
    assert_eq!(a.asks, Asks::Auto);
    assert!(a
        .deny
        .iter()
        .any(|d| d.action == "shell" && d.resource == "git reset --hard*"));
    assert!(!a.deny.iter().any(|d| d.resource == OFFERED_DENY[0].1));
}

/// D113: the Asks row cycles the sender, `--auto` (worded "approve
/// everything no rule denies", no checks) and auto mode, each said
/// beside it and on the review; auto mode on a provider that can't
/// classify says so.
#[test]
fn the_asks_row_offers_auto_mode_beside_auto() {
    let mut b = fake();
    b.setup = setup(&b, None);
    let mut w = Wizard::new(&b, Some("worker"), None);
    to_review_from(&mut w, &b);
    press(&mut w, &b, KeyCode::Esc);
    press(&mut w, &b, KeyCode::Esc);
    assert_eq!(w.screen, Screen::Permissions);
    to_row(&mut w, &b, RowId::Asks);
    press(&mut w, &b, KeyCode::Char(' '));
    assert_eq!(w.a.asks, Asks::Auto);
    let t = text(&w, &b);
    assert!(
        t.contains("approve everything no rule denies (no checks, --auto)"),
        "{t}"
    );
    press(&mut w, &b, KeyCode::Char(' '));
    assert_eq!(w.a.asks, Asks::AutoMode);
    let t = text(&w, &b);
    assert!(t.contains(asks_label(Asks::AutoMode)), "{t}");
    let hint = if w.auto_mode_possible() {
        AUTO_MODE_HINT
    } else {
        AUTO_MODE_NO_CLASSIFIER
    };
    assert!(t.contains(hint), "{t}");
    assert!(w.review(&b).iter().any(|l| l.contains("auto mode.")));
    // Round, and back.
    press(&mut w, &b, KeyCode::Char(' '));
    assert_eq!(w.a.asks, Asks::Sender);
    press(&mut w, &b, KeyCode::Left);
    assert_eq!(w.a.asks, Asks::AutoMode);
    // On a tested hosted provider, auto mode can classify; elsewhere not.
    w.a.effort = None;
    w.a.model = Some("vendor-model".into());
    w.a.provider = Some("anthropic".into());
    w.refresh_classifier(&b);
    assert!(w.auto_mode_possible());
    w.a.provider = Some("gateway".into());
    w.refresh_classifier(&b);
    assert!(!w.auto_mode_possible());
    assert!(text(&w, &b).contains(AUTO_MODE_NO_CLASSIFIER));
    w.a.provider = None;
    w.a.model = None;
    w.refresh_classifier(&b);
    assert!(w.auto_mode_possible());
}

/// The user's setup as the wizard reads it from their global config:
/// providers `gateway` (where the agent runs) and `judge` (a classifier
/// on a provider of its own), and `auto` as their `autoMode`.
fn setup(b: &Fake, auto: Option<serde_json::Value>) -> agents::UserSetup {
    let mut cfg = serde_json::json!({"providers": {
        "gateway": {"protocol": "openai-chat", "settings": {"baseURL": "https://gw.example.invalid/v1"},
                    "models": {"vendor-model": {}}},
        "judge": {"protocol": "openai-chat", "settings": {"baseURL": "https://judge.example.invalid/v1"},
                  "models": {"small": {}}},
        "nearby": {"protocol": "openai-chat", "local": true, "settings": {"baseURL": "http://127.0.0.1:9/v1"},
                   "models": {"small": {}}}
    }});
    if let Some(a) = auto {
        cfg["autoMode"] = a;
    }
    let base = b.home.join(".config/telchar");
    agents::UserSetup::from_config_text(&cfg.to_string(), &base, vec![b.home.clone()])
}

/// The review's lines, with the classifier worked out again.
fn reviewed(w: &mut Wizard, b: &Fake) -> Vec<String> {
    w.refresh_classifier(b);
    w.review(b)
}

fn classifier_line(w: &mut Wizard, b: &Fake) -> Option<String> {
    reviewed(w, b)
        .into_iter()
        .find(|l| l.starts_with("Classifier"))
}

/// A wizard at the review for an agent on `provider/model` in auto mode.
fn auto_mode_wizard(b: &Fake, provider: &str, model: &str) -> Wizard {
    let mut w = Wizard::new(b, Some("worker"), None);
    to_review_from(&mut w, b);
    w.a.asks = Asks::AutoMode;
    w.a.provider = Some(provider.into());
    w.a.model = Some(model.into());
    w.a.effort = None;
    w.a.claude_tools = None;
    w
}

/// D113: with the user's `autoMode.model` set, the wizard copies it, so
/// auto mode is available on a provider that can't classify itself, and
/// the review names the classifier, says when the classifier's provider
/// entry was copied and when the agent has no sign-in for it; without
/// one the warning says to set it and run the wizard again; the user's
/// `autoMode.disable` is copied and said too.
#[test]
fn the_review_names_the_copied_classifier_or_says_how_to_get_one() {
    let mut b = fake();
    b.setup = setup(&b, None);
    let mut w = auto_mode_wizard(&b, "gateway", "vendor-model");
    // No autoMode.model: the warning, worded to point at it.
    assert!(AUTO_MODE_NO_CLASSIFIER.contains("set autoMode.model in your global telchar.json"));
    assert!(AUTO_MODE_NO_CLASSIFIER.contains("run telchar headless again"));
    let r = reviewed(&mut w, &b);
    assert!(!w.auto_mode_possible());
    assert!(
        r.iter().any(|l| l.contains(AUTO_MODE_NO_CLASSIFIER)),
        "{r:?}"
    );
    assert_eq!(classifier_line(&mut w, &b), None);

    // The user's autoMode.model on a provider of its own.
    b.setup = setup(
        &b,
        Some(serde_json::json!({"model": "judge/small", "soft_deny": ["$defaults"]})),
    );
    let mut w = auto_mode_wizard(&b, "gateway", "vendor-model");
    let line = classifier_line(&mut w, &b).unwrap();
    assert!(w.auto_mode_possible());
    assert!(line.contains("judge/small, your autoMode.model"), "{line}");
    assert!(line.contains("your autoMode settings are copied"), "{line}");
    assert!(
        line.contains("its provider judge's entry is copied without its key"),
        "{line}"
    );
    assert!(
        line.contains("The agent has no sign-in for judge"),
        "{line}"
    );
    assert!(!reviewed(&mut w, &b)
        .iter()
        .any(|l| l.contains(AUTO_MODE_NO_CLASSIFIER)));
    let review = w.screen;
    w.screen = Screen::Permissions;
    assert!(w
        .rows()
        .iter()
        .any(|r| r.id == RowId::Asks && r.hint == AUTO_MODE_HINT));
    w.screen = review;
    // With a sign-in of its own for that provider: no caveat.
    b.logins.push(("worker".into(), "judge".into()));
    assert!(!classifier_line(&mut w, &b).unwrap().contains("no sign-in"));
    b.logins.clear();
    // On the agent's own provider: nothing copied, no caveat.
    w.a.provider = Some("judge".into());
    w.a.model = Some("small".into());
    let line = classifier_line(&mut w, &b).unwrap();
    assert!(!line.contains("no sign-in"), "{line}");
    assert!(!line.contains("entry is copied"), "{line}");
    // Only on auto mode.
    w.a.asks = Asks::Sender;
    assert_eq!(classifier_line(&mut w, &b), None);

    // Rules but no model, on a tested provider: its own model classifies.
    b.setup = setup(
        &b,
        Some(serde_json::json!({"allow": ["$defaults", "Mine"]})),
    );
    let mut w = auto_mode_wizard(&b, "anthropic", "some-model");
    let line = classifier_line(&mut w, &b).unwrap();
    assert!(
        line.contains("its own model, anthropic/some-model; your autoMode settings are copied"),
        "{line}"
    );

    // autoMode.disable: copied, and said.
    b.setup = setup(
        &b,
        Some(serde_json::json!({"model": "judge/small", "disable": true})),
    );
    let mut w = auto_mode_wizard(&b, "anthropic", "some-model");
    let r = reviewed(&mut w, &b);
    assert!(!w.auto_mode_possible());
    assert!(r.iter().any(|l| l.contains(AUTO_MODE_OFF)), "{r:?}");
    assert_eq!(classifier_line(&mut w, &b), None);
}

/// D113: the review resolves the classifier as the agent's Telchar will:
/// a model without a provider, or on a provider nobody configured, shows
/// the runtime's error; a built-in provider with no entry isn't said to be
/// copied; a local one needs no key; `autoMode.model` read from the
/// environment is refused, since the agent's environment won't have it.
#[test]
fn the_review_resolves_the_classifier_as_the_agent_will() {
    let mut b = fake();
    for (model, says) in [
        ("small", "autoMode.model \"small\" doesn't resolve"),
        (
            "nobody/small",
            "autoMode.model \"nobody/small\" doesn't resolve",
        ),
    ] {
        b.setup = setup(&b, Some(serde_json::json!({ "model": model })));
        let mut w = auto_mode_wizard(&b, "gateway", "vendor-model");
        let r = reviewed(&mut w, &b);
        assert!(!w.auto_mode_possible(), "{model}");
        assert!(r.iter().any(|l| l.contains(says)), "{model}: {r:?}");
        assert_eq!(classifier_line(&mut w, &b), None, "{model}");
    }
    // A built-in provider without an entry: nothing copied, the sign-in
    // still missing.
    b.setup = setup(
        &b,
        Some(serde_json::json!({"model": "anthropic/some-model"})),
    );
    let mut w = auto_mode_wizard(&b, "gateway", "vendor-model");
    let line = classifier_line(&mut w, &b).unwrap();
    assert!(!line.contains("entry is copied"), "{line}");
    assert!(line.contains("no sign-in for anthropic"), "{line}");
    // A local classifier needs no key.
    b.setup = setup(&b, Some(serde_json::json!({"model": "nearby/small"})));
    let mut w = auto_mode_wizard(&b, "gateway", "vendor-model");
    let line = classifier_line(&mut w, &b).unwrap();
    assert!(line.contains("entry is copied"), "{line}");
    assert!(!line.contains("no sign-in"), "{line}");
    // Read from the environment: refused, on the review and when saving.
    b.setup = setup(&b, Some(serde_json::json!({"model": "{env:JUDGE_MODEL}"})));
    let mut w = auto_mode_wizard(&b, "gateway", "vendor-model");
    let r = reviewed(&mut w, &b);
    assert!(
        r.iter()
            .any(|l| l.contains("autoMode.model is {env:JUDGE_MODEL}")),
        "{r:?}"
    );
    let e = w.plan(&b).unwrap_err();
    assert!(e.contains("the agent's environment won't fill in"), "{e}");
    w.a.asks = Asks::Sender;
    assert!(w.plan(&b).is_ok());
}

/// D113, #285: on Claude Code's own tools, Claude Code's own auto mode
/// decides on Claude Code's tools, and the copy of the user's `autoMode`
/// judges the agent's Telchar tools: the review says both, and names the
/// copied classifier, its provider's entry and its sign-in as on
/// Telchar's tools. Without a global `autoMode`, its own model judges
/// them; with `disable` only, auto mode is off.
#[test]
fn on_claude_codes_own_tools_the_review_says_what_judges_which_tools() {
    assert!(AUTO_MODE_CLAUDE.contains("Claude Code's own auto mode decides"));
    assert!(AUTO_MODE_CLAUDE.contains(
        "Telchar tools beside them (the bus, MCP servers) are judged by Telchar's auto mode."
    ));
    assert!(!AUTO_MODE_CLAUDE.contains("aren't copied"));
    let mut b = fake();
    b.setup = setup(&b, Some(serde_json::json!({"model": "judge/small"})));
    let mut w = auto_mode_wizard(&b, "claude-agent", "some-model");
    for tools in [None, Some(ClaudeTools::Claude)] {
        w.a.claude_tools = tools;
        let review = reviewed(&mut w, &b);
        let line = classifier_line(&mut w, &b).unwrap();
        assert!(line.contains(AUTO_MODE_CLAUDE), "{tools:?}: {line}");
        let at = review.iter().position(|l| *l == line).unwrap();
        assert_eq!(
            review[at + 1],
            "  Telchar tools: judge/small, your autoMode.model; your autoMode settings are copied into its config; its provider judge's entry is copied without its key. The agent has no sign-in for judge: unless judge needs no key, each check fails and the action is blocked",
            "{tools:?}: {review:?}"
        );
        assert!(
            review[at + 2].starts_with("  its sign-in for judge: none"),
            "{tools:?}: {review:?}"
        );
        assert!(w.auto_mode_possible());
    }
    w.a.claude_tools = Some(ClaudeTools::Telchar);
    let line = classifier_line(&mut w, &b).unwrap();
    assert!(
        line.starts_with("Classifier    judge/small, your autoMode.model"),
        "{line}"
    );
    assert!(!line.contains(AUTO_MODE_CLAUDE), "{line}");

    // No global autoMode: nothing copied, its own model judges.
    b.setup = setup(&b, None);
    w.a.claude_tools = None;
    let review = reviewed(&mut w, &b);
    let at = review
        .iter()
        .position(|l| l.starts_with("Classifier"))
        .unwrap();
    assert!(review[at].contains(AUTO_MODE_CLAUDE), "{review:?}");
    assert!(
        review[at + 1].starts_with("  Telchar tools: its own model, claude-agent/some-model"),
        "{review:?}"
    );
    assert!(!review[at + 1].contains("copied"), "{review:?}");
    assert!(w.classifier_signin.is_none());

    // `disable` only: auto mode is off, as on Telchar's tools.
    b.setup = setup(&b, Some(serde_json::json!({"disable": true})));
    w.refresh_classifier(&b);
    assert!(!w.auto_mode_possible());
    assert_eq!(w.auto_mode_hint(), AUTO_MODE_OFF);
}

/// #285 (review): on Claude Code's own tools the hint beside auto mode
/// says what judges the agent's Telchar tools, as the agent will work it
/// out: the copied model with the user's rules; the agent's own model
/// with the user's rules (rules but no model) or with Telchar's default
/// rules (no `autoMode`); or no classifier when `autoMode.model` doesn't
/// resolve, and then those calls ask the sender.
#[test]
fn on_claude_codes_own_tools_the_hint_follows_the_classifier() {
    let mut b = fake();
    let mut w = auto_mode_wizard(&b, "claude-agent", "some-model");
    let mut hint = |b: &mut Fake, auto: Option<serde_json::Value>| {
        b.setup = setup(b, auto);
        w.refresh_classifier(b);
        let h = w.auto_mode_hint();
        assert!(h.starts_with(AUTO_MODE_CLAUDE), "{h}");
        h
    };
    let h = hint(&mut b, Some(serde_json::json!({"model": "judge/small"})));
    assert!(
        h.ends_with("Their classifier is judge/small, your autoMode.model, with your rules."),
        "{h}"
    );
    let h = hint(
        &mut b,
        Some(serde_json::json!({"hard_deny": ["Never: touch the vault", "$defaults"]})),
    );
    assert!(
        h.ends_with("Their classifier is the agent's own model, claude-agent/some-model, with your rules (you have no autoMode.model)."),
        "{h}"
    );
    assert!(!h.contains("default rules"), "{h}");
    let h = hint(&mut b, None);
    assert!(
        h.ends_with("You have no autoMode to copy: their classifier is the agent's own model, claude-agent/some-model, with Telchar's default rules."),
        "{h}"
    );
    let h = hint(&mut b, Some(serde_json::json!({"model": "nowhere/none"})));
    assert!(
        h.contains("They have no classifier (autoMode.model \"nowhere/none\" doesn't resolve"),
        "{h}"
    );
    assert!(h.ends_with("what would ask goes to the sender."), "{h}");
    assert!(!h.contains("Their classifier is"), "{h}");
}

/// #285 (review): on Claude Code's own tools with an `autoMode.model`
/// that doesn't resolve, the model is still copied, auto mode stays
/// available (Claude Code's own decides on its tools), the review says
/// the Telchar tools have no classifier, no classifier sign-in is asked,
/// and saving isn't refused.
#[test]
fn on_claude_codes_own_tools_an_unresolvable_classifier_asks_the_sender() {
    let mut b = fake();
    b.setup = setup(&b, Some(serde_json::json!({"model": "nowhere/none"})));
    let mut w = auto_mode_wizard(&b, "claude-agent", "some-model");
    let l = Layout::new(&b.root, "worker").unwrap();
    assert_eq!(
        agents::config_json(&w.a, &l, &b.setup)["autoMode"]["model"],
        "nowhere/none"
    );
    let review = reviewed(&mut w, &b);
    match &w.classifier.as_ref().unwrap().classifier {
        agents::Classifier::ClaudeCode(c) => assert!(
            matches!(&**c, agents::Classifier::Unavailable(why) if why.contains("nowhere/none")),
            "{c:?}"
        ),
        other => panic!("{other:?}"),
    }
    assert!(w.auto_mode_possible());
    assert!(
        review.iter().any(|l| l.starts_with(
            "  Telchar tools: no classifier (autoMode.model \"nowhere/none\" doesn't resolve"
        ) && l.ends_with("): what would ask goes to the sender")),
        "{review:?}"
    );
    assert!(w.classifier_signin.is_none());
    assert!(
        !review.iter().any(|l| l.contains("sign-in for nowhere")),
        "{review:?}"
    );
    assert!(w.plan(&b).is_ok());
    // Through the screens too: no sign-in step.
    let mut b = b;
    let mut w = at_permissions(&mut b, None);
    w.a.provider = Some("claude-agent".into());
    w.a.model = Some("some-model".into());
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Identity, "{}", w.note);
}

/// D113: a `{file:…}` in the user's rules is read from their side when
/// copied; one that isn't there is copied empty and named in the review.
#[test]
fn the_review_names_rules_files_that_are_missing() {
    let mut b = fake();
    let base = b.home.join(".config/telchar");
    std::fs::create_dir_all(&base).unwrap();
    std::fs::write(base.join("rules.txt"), "Mine: from a file\n").unwrap();
    b.setup = setup(
        &b,
        Some(serde_json::json!({"model": "judge/small",
            "allow": ["{file:./rules.txt}", "{file:~/gone.txt}"]})),
    );
    assert_eq!(
        b.setup.auto_mode.as_ref().unwrap()["allow"][0],
        "Mine: from a file"
    );
    let mut w = auto_mode_wizard(&b, "gateway", "vendor-model");
    let r = reviewed(&mut w, &b);
    assert!(
        r.iter()
            .any(|l| l.contains("Rules files   not found, copied empty: ~/gone.txt")),
        "{r:?}"
    );
}

/// From the name screen of a wizard named already, to the review.
fn to_review_from(w: &mut Wizard, b: &Fake) {
    let name = w.input.clone();
    clear(w, b);
    to_review(w, b, &name);
}

#[test]
fn signing_choices_are_checked() {
    let mut b = fake();
    let mut w = Wizard::new(&b, Some("wk"), None);
    to_review_from(&mut w, &b);
    press(&mut w, &b, KeyCode::Esc);
    assert_eq!(w.screen, Screen::Identity);
    let shown = text(&w, &b);
    assert!(shown.contains("you sign: it commits unsigned"), "{shown}");
    assert!(
        shown.contains("ABCDEF0123456789"),
        "the profile's key: {shown}"
    );
    // A subkey: the key must be chosen.
    to_row(&mut w, &b, RowId::Sign);
    press(&mut w, &b, KeyCode::Right);
    assert_eq!(w.sign, SignChoice::Subkey);
    enter(&mut w, &b);
    assert!(w.note.contains("choose your key"), "{}", w.note);
    to_row(&mut w, &b, RowId::Primary);
    press(&mut w, &b, KeyCode::Right);
    assert_eq!(w.primary.as_deref(), Some(b.primaries[0].fpr.as_str()));
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Review, "{}", w.note);
    match enter(&mut w, &b) {
        Action::Save(p) => assert_eq!(
            p.sign,
            SignPlan::Subkey {
                primary: b.primaries[0].fpr.clone()
            }
        ),
        a => panic!("{a:?}"),
    }
    // A key file: it must be one.
    press(&mut w, &b, KeyCode::Esc);
    to_row(&mut w, &b, RowId::Sign);
    press(&mut w, &b, KeyCode::Right);
    assert_eq!(w.sign, SignChoice::Import);
    to_row(&mut w, &b, RowId::ImportFile);
    typed(&mut w, &b, "~/missing.asc");
    enter(&mut w, &b);
    assert!(w.note.contains("isn't an armored secret key"), "{}", w.note);
    std::fs::write(b.home.join("key.asc"), "x").unwrap();
    clear(&mut w, &b);
    typed(&mut w, &b, "~/key.asc");
    to_row(&mut w, &b, RowId::DeleteFile);
    press(&mut w, &b, KeyCode::Char(' '));
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Review, "{}", w.note);
    match enter(&mut w, &b) {
        Action::Save(p) => assert_eq!(
            p.sign,
            SignPlan::Import {
                file: b.home.join("key.asc"),
                delete: true
            }
        ),
        a => panic!("{a:?}"),
    }
    // No secret keys at all.
    b.primaries.clear();
    let mut w = Wizard::new(&b, Some("wk"), None);
    to_review_from(&mut w, &b);
    press(&mut w, &b, KeyCode::Esc);
    to_row(&mut w, &b, RowId::Sign);
    press(&mut w, &b, KeyCode::Right);
    assert!(text(&w, &b).contains("no secret keys in your GPG home"));
    // A name whose GPG home is too long for gpg's sockets (where they go
    // in the home): a key is refused before the review.
    let runtime = Path::new(&format!("/run/user/{}", telchar_core::daemon::fs::euid())).is_dir();
    if !runtime {
        b.primaries = fake().primaries;
        let long = "k".repeat(48);
        let mut w = Wizard::new(&b, Some(&long), None);
        to_review_from(&mut w, &b);
        press(&mut w, &b, KeyCode::Esc);
        to_row(&mut w, &b, RowId::Sign);
        press(&mut w, &b, KeyCode::Right);
        to_row(&mut w, &b, RowId::Primary);
        press(&mut w, &b, KeyCode::Right);
        enter(&mut w, &b);
        assert_eq!(w.screen, Screen::Identity);
        assert!(w.note.contains("too long for gpg's sockets"), "{}", w.note);
    }
}

#[test]
fn changing_an_agent_prefills_its_answers_and_keeps_its_key_and_sign_in() {
    let mut b = fake();
    b.agents = vec!["worker".into()];
    b.logins = vec![("worker".into(), "gateway".into())];
    let mut a = Answers::new("worker");
    a.add_repository(Repository::named_from(b.repo.clone()));
    a.provider = Some("gateway".into());
    a.model = Some("m-old".into());
    a.agent = Some("fixer".into());
    a.read_only = true;
    a.deny = vec![Deny {
        action: "edit".into(),
        resource: "secrets/*".into(),
    }];
    a.steps = Some(42);
    a.git.name = Some("Agent".into());
    a.git.signoff = true;
    a.signing = Signing::Agent {
        subkey: "FEDCBA9876543210FEDCBA9876543210FEDCBA98".into(),
    };
    a.path = Some("/saved/path".into());
    let mut w = Wizard::new(&b, Some("worker"), Some(a.clone()));
    assert_eq!(w.mode, Mode::Update);
    assert_eq!(w.input, "worker");
    // Its name can't change.
    typed(&mut w, &b, "x");
    assert_eq!(w.input, "worker");
    enter(&mut w, &b);
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Repository);
    let shown = text(&w, &b);
    assert!(
        shown.contains("app") && shown.contains("~/code/app") && shown.contains("default"),
        "{shown}"
    );
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Provider);
    assert_eq!(w.shown_providers()[w.cursor].id, "gateway");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Credential);
    assert_eq!(w.source, Source::Keep, "its saved sign-in is kept");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Model);
    assert_eq!(w.shown_models()[w.cursor].id, "m-old");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Mode);
    assert!(text(&w, &b).contains("< fixer >"));
    enter(&mut w, &b);
    // Its own deny rule is on; the offered ones it went without are off.
    assert!(w.deny[0].1 && w.deny[0].0.resource == "secrets/*");
    assert!(w.deny[1..].iter().all(|(_, on)| !on));
    assert_eq!(w.steps, "42");
    enter(&mut w, &b);
    assert!(text(&w, &b).contains("keep its key FEDCBA98"));
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Review);
    let Action::Save(p) = enter(&mut w, &b) else {
        panic!("{}", w.note)
    };
    assert_eq!(p.mode, Mode::Update);
    assert_eq!(p.cred, Cred::Keep);
    assert_eq!(p.sign, SignPlan::Keep);
    assert_eq!(p.answers, a, "nothing changed, nothing differs");
}

#[test]
fn the_screen_says_which_step_it_is() {
    let b = fake();
    let w = Wizard::new(&b, None, None);
    assert!(text(&w, &b).contains("Step 1 of 8: Name"));
    for (s, n) in [
        (Screen::BaseUrl, 4),
        (Screen::Effort, 4),
        (Screen::Mode, 5),
        (Screen::Permissions, 6),
        (Screen::Identity, 7),
        (Screen::Review, 8),
    ] {
        assert_eq!(s.step(), n, "{s:?}");
    }
}

#[test]
fn the_common_prefix_is_on_char_boundaries() {
    assert_eq!(common_prefix(&["~/añb".into(), "~/añc".into()]), "~/añ");
    assert_eq!(common_prefix(&[]), "");
    assert_eq!(common_prefix(&["x".into()]), "x");
}

// ---------------------------------------------------------------------------
// D110: the repositories screen
// ---------------------------------------------------------------------------

/// The wizard on the repositories screen, for a new agent.
fn on_repositories(b: &Fake) -> Wizard {
    let mut w = Wizard::new(b, Some("worker"), None);
    enter(&mut w, b);
    enter(&mut w, b);
    assert_eq!(w.screen, Screen::Repository);
    w
}

#[test]
fn the_repositories_screen_adds_names_and_moves_the_default_and_sets_the_limit() {
    let b = fake();
    std::fs::create_dir_all(b.home.join("code/lib/.git")).unwrap();
    let mut w = on_repositories(&b);
    assert!(text(&w, &b).contains("(none: its own workspace)"));
    add_repo(&mut w, &b, "~/code/app", None);
    // The name offered is the folder's; it can be changed, and must follow
    // the rule and be unique.
    press(&mut w, &b, KeyCode::Char('a'));
    typed(&mut w, &b, "~/code/lib");
    enter(&mut w, &b);
    assert_eq!(w.input, "lib");
    for bad in ["Bad Name", "app", "-x", ""] {
        clear(&mut w, &b);
        typed(&mut w, &b, bad);
        enter(&mut w, &b);
        assert!(matches!(w.repo_mode, RepoMode::Name(_)), "{bad}");
        assert!(!w.note.is_empty(), "{bad}");
    }
    clear(&mut w, &b);
    typed(&mut w, &b, "lib-x");
    enter(&mut w, &b);
    assert_eq!(w.repo_mode, RepoMode::List);
    let names: Vec<&str> = w.a.repositories.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["app", "lib-x"]);
    assert_eq!(
        w.a.default_repository.as_deref(),
        Some("app"),
        "the first one added"
    );
    let shown = text(&w, &b);
    assert!(
        shown.contains("* app") && shown.contains("default"),
        "{shown}"
    );
    assert!(shown.contains("Requests at once: 4"), "{shown}");
    // `*` moves the default.
    press(&mut w, &b, KeyCode::Down);
    press(&mut w, &b, KeyCode::Char('*'));
    assert_eq!(w.a.default_repository.as_deref(), Some("lib-x"));
    // `p`: 1 to 16.
    press(&mut w, &b, KeyCode::Char('p'));
    assert_eq!(w.input, "4");
    for bad in ["0", "17", "x", "-1"] {
        clear(&mut w, &b);
        typed(&mut w, &b, bad);
        enter(&mut w, &b);
        assert_eq!(w.repo_mode, RepoMode::Parallel, "{bad}");
        assert!(w.note.contains("1 to 16"), "{bad}: {}", w.note);
    }
    clear(&mut w, &b);
    typed(&mut w, &b, "16");
    enter(&mut w, &b);
    assert_eq!(w.a.parallel, Some(16));
    // Esc while typing the limit changes nothing.
    press(&mut w, &b, KeyCode::Char('p'));
    clear(&mut w, &b);
    typed(&mut w, &b, "2");
    press(&mut w, &b, KeyCode::Esc);
    assert_eq!((w.screen, w.a.parallel), (Screen::Repository, Some(16)));
    // Removing the default makes the first left the default.
    press(&mut w, &b, KeyCode::Char('d'));
    assert_eq!(w.a.default_repository.as_deref(), Some("app"));
    assert_eq!(w.a.repositories.len(), 1);
    assert!(
        !b.root.join("worker").join(agents::FILE).exists(),
        "nothing written"
    );
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Provider);
}

#[test]
fn adding_refuses_what_the_list_already_covers() {
    let b = fake();
    std::fs::create_dir_all(b.repo.join("vendor/x/.git")).unwrap();
    std::fs::create_dir_all(b.home.join("code/.git")).unwrap();
    std::fs::create_dir_all(b.home.join("links")).unwrap();
    std::os::unix::fs::symlink(&b.repo, b.home.join("links/app")).unwrap();
    let mut w = on_repositories(&b);
    add_repo(&mut w, &b, "~/code/app", None);
    for (path, says) in [
        ("~/code/app", "listed already"),
        ("~/links/app", "listed already"),
        ("~/code/app/vendor/x", "inside app"),
        ("~/code", "holds app"),
        ("~/code/app/.", "listed already"),
    ] {
        press(&mut w, &b, KeyCode::Char('a'));
        typed(&mut w, &b, path);
        enter(&mut w, &b);
        assert_eq!(w.repo_mode, RepoMode::Path, "{path}");
        assert!(w.note.contains(says), "{path}: {}", w.note);
        press(&mut w, &b, KeyCode::Esc);
    }
    // Another case, on a disk that ignores it.
    if b.home.join("code/APP").exists() {
        press(&mut w, &b, KeyCode::Char('a'));
        typed(&mut w, &b, "~/code/APP");
        enter(&mut w, &b);
        assert!(w.note.contains("listed already"), "{}", w.note);
        press(&mut w, &b, KeyCode::Esc);
    }
    assert_eq!(w.a.repositories.len(), 1);
}

/// A changed agent with repositories `app` (the default) and `lib`.
fn with_two(b: &mut Fake) -> Answers {
    std::fs::create_dir_all(b.home.join("code/lib/.git")).unwrap();
    b.agents = vec!["worker".into()];
    let mut a = Answers::new("worker");
    a.add_repository(Repository::named_from(b.repo.clone()));
    a.add_repository(Repository::named_from(
        b.home.join("code/lib").canonicalize().unwrap(),
    ));
    a.provider = Some("gateway".into());
    a.model = Some("m-old".into());
    a.path = Some("/saved/path".into());
    a
}

fn wt(b: &Fake, name: &str, clean: bool, unsigned: bool) -> WorktreeRow {
    WorktreeRow {
        path: b.root.join("worker/worktrees/app").join(name),
        branch: Some(format!("worker/{name}")),
        clean,
        unsigned,
    }
}

#[test]
fn removing_a_repository_with_worktrees_offers_keep_remove_clean_or_cancel() {
    let mut b = fake();
    let a = with_two(&mut b);
    let a2 = a.clone();
    b.worktrees.insert(
        b.repo.clone(),
        vec![
            wt(&b, "done", true, false),
            wt(&b, "wip", false, true),
            wt(&b, "tidy", true, true),
        ],
    );
    let mut w = Wizard::new(&b, Some("worker"), Some(a));
    w.open_repositories(&b);
    // n: it stays.
    press(&mut w, &b, KeyCode::Char('d'));
    let RepoMode::Remove { worktrees, .. } = &w.repo_mode else {
        panic!("{:?}", w.repo_mode)
    };
    let order: Vec<&str> = worktrees
        .iter()
        .map(|w| w.branch.as_deref().unwrap())
        .collect();
    assert_eq!(
        order,
        ["worker/tidy", "worker/wip", "worker/done"],
        "unsigned first"
    );
    let shown = text(&w, &b);
    assert!(
        shown.contains("worker/wip") && shown.contains("unsigned") && shown.contains("has changes"),
        "{shown}"
    );
    assert!(shown.contains("No branch is ever deleted"), "{shown}");
    press(&mut w, &b, KeyCode::Char('x'));
    assert!(
        matches!(w.repo_mode, RepoMode::Remove { .. }),
        "another key asks again"
    );
    press(&mut w, &b, KeyCode::Char('n'));
    assert_eq!(w.a.repositories.len(), 2);
    // Esc: it stays too.
    press(&mut w, &b, KeyCode::Char('d'));
    press(&mut w, &b, KeyCode::Esc);
    assert_eq!((w.a.repositories.len(), &w.repo_mode), (2, &RepoMode::List));
    // k: off the list, its worktrees kept.
    let mut k = Wizard::new(&b, Some("worker"), Some(a2.clone()));
    k.open_repositories(&b);
    press(&mut k, &b, KeyCode::Char('d'));
    press(&mut k, &b, KeyCode::Char('k'));
    assert_eq!(k.a.repositories.len(), 1);
    assert_eq!(k.a.default_repository.as_deref(), Some("lib"));
    assert!(k.prune.is_empty());
    // c: off the list, its clean, signed worktrees removed when saving;
    // never a branch, and never one with unsigned commits.
    press(&mut w, &b, KeyCode::Char('d'));
    press(&mut w, &b, KeyCode::Char('c'));
    assert_eq!(w.a.repositories.len(), 1);
    assert_eq!(
        w.prune,
        vec![(b.repo.clone(), wt(&b, "done", true, false).path)]
    );
    assert!(w.note.contains("No branch is deleted"), "{}", w.note);
    assert!(
        w.note.contains("2 with unsigned commits stay") && w.note.contains("--repo app"),
        "{}",
        w.note
    );
    // Added back before saving: its worktrees aren't removed after all.
    let mut again = Wizard::new(&b, Some("worker"), Some(a2.clone()));
    again.open_repositories(&b);
    press(&mut again, &b, KeyCode::Char('d'));
    press(&mut again, &b, KeyCode::Char('c'));
    assert_eq!(again.prune.len(), 1);
    add_repo(&mut again, &b, "~/code/app", None);
    assert!(again.prune.is_empty());
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Review);
    let shown = text(&w, &b);
    assert!(
        shown.contains("the clean worktree") && shown.contains("done") && !shown.contains("tidy"),
        "{shown}"
    );
    let Action::Save(p) = enter(&mut w, &b) else {
        panic!("{}", w.note)
    };
    assert_eq!(p.prune, w.prune);
    assert_eq!(p.answers.repositories.len(), 1);
    assert!(
        !b.root.join("worker").join(agents::FILE).exists(),
        "the wizard itself never writes"
    );
}

#[test]
fn r_opens_the_repositories_then_goes_straight_to_the_review() {
    let mut b = fake();
    let a = with_two(&mut b);
    let mut w = Wizard::new(&b, Some("worker"), Some(a.clone()));
    w.open_repositories(&b);
    assert_eq!(w.screen, Screen::Repository);
    assert_eq!(
        press(&mut w, &b, KeyCode::Esc),
        Action::Cancel,
        "Esc leaves"
    );
    let mut w = Wizard::new(&b, Some("worker"), Some(a.clone()));
    w.open_repositories(&b);
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Review);
    let shown = text(&w, &b);
    assert!(shown.contains("worktrees of these repositories"), "{shown}");
    assert!(
        shown.contains("app  ~/code/app, the default; worktrees in"),
        "{shown}"
    );
    assert!(shown.contains("/worker/worktrees/lib"), "{shown}");
    assert!(shown.contains("Requests at once 4"), "{shown}");
    press(&mut w, &b, KeyCode::Esc);
    assert_eq!(w.screen, Screen::Repository);
    enter(&mut w, &b);
    let Action::Save(p) = enter(&mut w, &b) else {
        panic!("{}", w.note)
    };
    assert_eq!(p.answers, a, "nothing changed, nothing differs");
}

#[test]
fn the_review_lists_each_repositorys_per_repo_files_and_one_can_be_left_out() {
    let mut b = fake();
    let a = with_two(&mut b);
    b.repo_files
        .insert(b.repo.clone(), vec!["app.jsonc".into(), "all.json".into()]);
    let mut w = Wizard::new(&b, Some("worker"), Some(a));
    w.open_repositories(&b);
    enter(&mut w, &b);
    let shown = text(&w, &b);
    assert!(
        shown.contains("[x] app: app.jsonc") && shown.contains("[x] app: all.json"),
        "{shown}"
    );
    assert!(shown.contains("leave a per-repo file out"), "{shown}");
    press(&mut w, &b, KeyCode::Down);
    press(&mut w, &b, KeyCode::Char(' '));
    assert!(text(&w, &b).contains("[ ] app: all.json"));
    let Action::Save(p) = enter(&mut w, &b) else {
        panic!("{}", w.note)
    };
    assert_eq!(p.answers.repositories[0].leave_out, ["all.json"]);
    // On again.
    press(&mut w, &b, KeyCode::Char(' '));
    assert!(w.a.repositories[0].leave_out.is_empty());
}

#[test]
fn a_version_1_agent_keeps_one_request_at_a_time_unless_changed() {
    let mut b = fake();
    b.agents = vec!["worker".into()];
    let a: Answers = serde_json::from_value(serde_json::json!({
        "version": 1,
        "name": "worker",
        "repository": b.repo,
        "provider": "gateway",
        "model": "m-old"
    }))
    .unwrap();
    let mut w = Wizard::new(&b, Some("worker"), Some(a));
    w.open_repositories(&b);
    assert!(text(&w, &b).contains("Requests at once: 1"));
    enter(&mut w, &b);
    let Action::Save(p) = enter(&mut w, &b) else {
        panic!("{}", w.note)
    };
    assert_eq!(p.answers.parallel, Some(1));
    assert_eq!(p.answers.repositories[0].name, "app");
}

#[test]
fn a_listed_repository_that_no_longer_passes_stops_the_screen() {
    let mut b = fake();
    let a = with_two(&mut b);
    std::fs::remove_dir_all(b.home.join("code/lib/.git")).unwrap();
    std::fs::write(b.home.join("code/lib/.git"), "gitdir: /x\n").unwrap();
    let mut w = Wizard::new(&b, Some("worker"), Some(a));
    w.open_repositories(&b);
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Repository);
    assert!(
        w.note.contains("lib") && w.note.contains(".git is a file"),
        "{}",
        w.note
    );
    press(&mut w, &b, KeyCode::Down);
    press(&mut w, &b, KeyCode::Char('d'));
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Review, "{}", w.note);
}

/// A fake with an Anthropic row (a key, and the Claude Code token rows an
/// agent can use) and no Claude Code installed.
fn without_claude() -> Fake {
    let mut b = fake();
    b.claude = None;
    b.providers.push(ProviderRow {
        id: "anthropic".into(),
        name: "Anthropic".into(),
        untested: false,
        methods: vec![
            MethodRow {
                label: "Claude Code token".into(),
                kind: Kind::ClaudeToken { create: true },
            },
            MethodRow {
                label: "API key".into(),
                kind: Kind::Key,
            },
        ],
        key_page: Some("https://console.anthropic.com/settings/keys".into()),
        env_var: Some("ANTHROPIC_API_KEY".into()),
    });
    b
}

fn to_providers(w: &mut Wizard, b: &Fake) {
    for _ in 0..3 {
        enter(w, b);
    }
    assert_eq!(w.screen, Screen::Provider, "{}", w.note);
}

#[test]
fn claude_without_claude_code_asks_the_api_or_a_subscription() {
    for provider in ["claude-agent", "anthropic"] {
        let b = without_claude();
        let mut w = Wizard::new(&b, Some("worker"), None);
        to_providers(&mut w, &b);
        typed(&mut w, &b, provider);
        enter(&mut w, &b);
        assert_eq!(w.screen, Screen::ClaudeChoice, "{provider}");
        assert_eq!(w.screen.step(), 4);
        let shown = text(&w, &b);
        for want in [
            "How do you want to use Claude?",
            "Use your Claude subscription",
            "(installs it)",
            "Use the API",
            "billed per token",
        ] {
            assert!(shown.contains(want), "{want:?} in {shown}");
        }
        // The subscription is the default, and only it asks to install.
        assert!(w.subscription_picked());
        assert_eq!(enter(&mut w, &b), Action::InstallClaude, "{provider}");
        // The API: Anthropic's key entry.
        press(&mut w, &b, KeyCode::Down);
        assert!(!w.subscription_picked());
        assert_eq!(enter(&mut w, &b), Action::None);
        assert_eq!(w.screen, Screen::Credential);
        assert_eq!(w.a.provider.as_deref(), Some("anthropic"));
        assert_eq!(w.source, Source::Paste);
        assert!(text(&w, &b).contains("Key"), "{}", text(&w, &b));
        // Esc goes back to the question.
        press(&mut w, &b, KeyCode::Esc);
        assert_eq!(w.screen, Screen::ClaudeChoice);
    }
}

#[test]
fn with_claude_code_installed_nothing_is_asked() {
    let b = fake();
    let mut w = Wizard::new(&b, Some("worker"), None);
    to_providers(&mut w, &b);
    typed(&mut w, &b, "claude");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Credential);
    assert!(!w.subscription_picked());
    // /opt/bin is on the saved PATH already: nothing to add.
    assert_eq!(w.claude_path(&b), ClaudePath::Fine);
}

fn found_at(path: PathBuf) -> Option<telchar_ai::claude_agent::Found> {
    Some(telchar_ai::claude_agent::Found {
        path,
        fallback: true,
    })
}

/// To the review on claude-agent with a pasted token.
fn claude_to_review(w: &mut Wizard, b: &Fake) {
    to_providers(w, b);
    typed(w, b, "claude");
    enter(w, b);
    assert_eq!(w.screen, Screen::Credential, "{}", w.note);
    w.token_made(b, Ok(Some("sk-ant-oat01-made".into())));
    assert_eq!(w.screen, Screen::Model, "{}", w.note);
    while w.screen != Screen::Review {
        let at = w.screen;
        enter(w, b);
        assert_ne!(w.screen, at, "stuck on {at:?}: {}", w.note);
    }
}

#[test]
fn a_claude_off_the_saved_path_is_added_at_saving_and_the_review_says_so() {
    let mut b = fake();
    b.claude = found_at(b.home.join(".local/bin/claude"));
    let mut w = Wizard::new(&b, Some("worker"), None);
    claude_to_review(&mut w, &b);
    let dir = b.home.join(".local/bin");
    assert_eq!(w.claude_path(&b), ClaudePath::Add(dir.clone()));
    let review = w.review(&b).join("\n");
    assert!(
        review.contains("PATH          adds ~/.local/bin, where Claude Code is"),
        "{review}"
    );
    // The draft is untouched; the plan saves the addition, once.
    assert_eq!(w.a.path.as_deref(), Some("/opt/bin:/usr/bin:/bin"));
    let plan = w.plan(&b).unwrap();
    assert_eq!(
        plan.answers.path,
        Some(format!("/opt/bin:/usr/bin:/bin:{}", dir.display()))
    );
}

#[test]
fn going_back_to_another_provider_adds_nothing_to_the_path() {
    let mut b = fake();
    b.claude = found_at(b.home.join(".local/bin/claude"));
    let mut w = Wizard::new(&b, Some("worker"), None);
    to_providers(&mut w, &b);
    typed(&mut w, &b, "claude");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Credential);
    // Esc to the providers, and another one.
    press(&mut w, &b, KeyCode::Esc);
    assert_eq!(w.screen, Screen::Provider);
    typed(&mut w, &b, "gate");
    enter(&mut w, &b);
    assert_eq!(w.a.provider.as_deref(), Some("gateway"));
    assert_eq!(w.claude_path(&b), ClaudePath::Fine);
    typed(&mut w, &b, "sk-pasted-SECRET");
    while w.screen != Screen::Review {
        let at = w.screen;
        enter(&mut w, &b);
        assert_ne!(w.screen, at, "stuck on {at:?}: {}", w.note);
    }
    let review = w.review(&b).join("\n");
    assert!(!review.contains("PATH  "), "{review}");
    assert_eq!(
        w.plan(&b).unwrap().answers.path.as_deref(),
        Some("/opt/bin:/usr/bin:/bin")
    );
}

#[test]
fn only_an_absolute_folder_holding_claude_without_a_colon_is_added() {
    // A $TELCHAR_CLAUDE_PATH copy with another name: said, not added.
    let mut b = fake();
    b.claude = found_at(b.home.join("tools/claude-code-2"));
    let mut w = Wizard::new(&b, Some("worker"), None);
    claude_to_review(&mut w, &b);
    let ClaudePath::Note(why) = w.claude_path(&b) else {
        panic!("{:?}", w.claude_path(&b));
    };
    assert!(why.contains("TELCHAR_CLAUDE_PATH"), "{why}");
    assert!(w
        .review(&b)
        .join("\n")
        .contains("PATH          not changed:"));
    assert_eq!(
        w.plan(&b).unwrap().answers.path.as_deref(),
        Some("/opt/bin:/usr/bin:/bin")
    );
    // A folder with a ':' can't go on PATH.
    let mut b = fake();
    b.claude = found_at(b.home.join("odd:dir/claude"));
    let mut w = Wizard::new(&b, Some("worker"), None);
    claude_to_review(&mut w, &b);
    assert!(matches!(w.claude_path(&b), ClaudePath::Note(n) if n.contains("':'")));
    // A relative path: nothing.
    let mut b = fake();
    b.claude = found_at(PathBuf::from("bin/claude"));
    let mut w = Wizard::new(&b, Some("worker"), None);
    claude_to_review(&mut w, &b);
    assert_eq!(w.claude_path(&b), ClaudePath::Fine);
}

#[test]
fn an_old_claude_already_there_goes_no_further_and_isnt_saved() {
    let mut b = fake();
    b.claude_problem = Some(
        "Claude Code 2.0.1 is too old; 2.1.248 or later is required. Run `claude update`.".into(),
    );
    let mut w = Wizard::new(&b, Some("worker"), None);
    to_providers(&mut w, &b);
    typed(&mut w, &b, "claude");
    assert_eq!(enter(&mut w, &b), Action::None);
    assert_eq!(w.screen, Screen::Provider, "no token is asked for");
    assert!(w.note.contains("Run `claude update`"), "{}", w.note);
    // An agent already on claude-agent can't be saved either.
    let mut b = fake();
    let mut w = Wizard::new(&b, Some("worker"), None);
    claude_to_review(&mut w, &b);
    b.claude_problem = Some("too old. Run `brew upgrade claude-code`.".into());
    let e = w.plan(&b).unwrap_err();
    assert!(e.contains("brew upgrade claude-code"), "{e}");
    assert_eq!(enter(&mut w, &b), Action::None);
    assert!(w.note.contains("brew upgrade claude-code"), "{}", w.note);
}

/// The token step checks the copy's version before `claude setup-token`
/// runs: a copy too old, or one whose check didn't finish (a Ctrl-C ended
/// it during the install, #368), gets no token, and the note says why.
#[test]
fn the_token_step_checks_the_version_before_any_token() {
    let b = without_claude();
    let mut w = Wizard::new(&b, Some("worker"), None);
    to_providers(&mut w, &b);
    typed(&mut w, &b, "claude");
    enter(&mut w, &b);
    let mut b = fake();
    w.claude_token_stopped(&b, "stopped".into());
    assert_eq!(w.source, Source::SetupToken);
    for why in [
        "Claude Code 2.0.1 is too old; 2.1.248 or later is required. Run `claude update`.",
        "Claude Code is installed at /h/.local/bin/claude, but its version check (/h/.local/bin/claude --version) was stopped. Run the same command again to finish setting it up.",
    ] {
        b.claude_problem = Some(why.into());
        assert_eq!(enter(&mut w, &b), Action::None, "{why}");
        assert_eq!(w.note, why);
        assert_eq!(w.screen, Screen::Credential);
    }
    // Once the copy is fine, the token step runs.
    b.claude_problem = None;
    assert_eq!(enter(&mut w, &b), Action::SetupToken);
}

#[test]
fn after_the_install_the_agent_takes_a_claude_code_token() {
    let b = without_claude();
    let mut w = Wizard::new(&b, Some("worker"), None);
    to_providers(&mut w, &b);
    typed(&mut w, &b, "anthropic");
    enter(&mut w, &b);
    assert_eq!(enter(&mut w, &b), Action::InstallClaude);
    // `claude setup-token` printed a token: the subscription through
    // claude-agent, with the token.
    w.claude_installed(&b, Ok(Some("sk-ant-oat01-made".into())));
    assert_eq!(w.a.provider.as_deref(), Some("claude-agent"));
    assert_eq!(w.screen, Screen::Model, "{}", w.note);
    assert_eq!(w.cred, Cred::Token(Secret("sk-ant-oat01-made".into())));
    // Esc from the model goes to the token's screen, the default source
    // being the token Claude Code makes; Esc again goes to the providers,
    // not back to the question about installing.
    press(&mut w, &b, KeyCode::Esc);
    assert_eq!(w.screen, Screen::Credential);
    assert_eq!(w.sources(&b).first(), Some(&Source::SetupToken));
    press(&mut w, &b, KeyCode::Esc);
    assert_eq!(w.screen, Screen::Provider);
    press(&mut w, &b, KeyCode::Esc);
    assert_eq!(w.screen, Screen::Repository);

    // No token Telchar could read: paste one.
    let mut w = Wizard::new(&b, Some("worker"), None);
    to_providers(&mut w, &b);
    typed(&mut w, &b, "claude");
    enter(&mut w, &b);
    w.claude_installed(&b, Ok(None));
    assert_eq!(w.screen, Screen::Credential);
    assert_eq!(w.source, Source::Paste);
    assert!(w.note.contains("paste it"), "{}", w.note);
}

/// A Ctrl-C stopped the install's token step (#368): Claude Code is
/// installed, so the wizard goes to the token's step, as after a token,
/// with "run claude setup-token now" first and the note saying where
/// Claude Code is and how to make the token; it never says Claude Code
/// wasn't installed.
#[test]
fn a_stopped_token_step_goes_to_the_token_with_its_note() {
    let b = without_claude();
    let mut w = Wizard::new(&b, Some("worker"), None);
    to_providers(&mut w, &b);
    typed(&mut w, &b, "anthropic");
    enter(&mut w, &b);
    assert_eq!(enter(&mut w, &b), Action::InstallClaude);
    let note = crate::claude_setup::token_stopped_message(Path::new("/h/.local/bin/claude"));
    w.claude_token_stopped(&b, note.clone());
    assert_eq!(w.a.provider.as_deref(), Some("claude-agent"));
    assert_eq!(w.screen, Screen::Credential);
    assert_eq!(w.cred, Cred::None);
    assert_eq!(w.source, Source::SetupToken);
    assert_eq!(w.note, note);
    // Enter there runs `claude setup-token`.
    assert_eq!(enter(&mut w, &b), Action::SetupToken);
    // Esc goes to the providers, not back to the question about
    // installing.
    let mut w = Wizard::new(&b, Some("worker"), None);
    to_providers(&mut w, &b);
    typed(&mut w, &b, "claude");
    enter(&mut w, &b);
    w.claude_token_stopped(&b, note);
    press(&mut w, &b, KeyCode::Esc);
    assert_eq!(w.screen, Screen::Provider);
}

#[test]
fn only_the_question_with_the_subscription_selected_can_install() {
    let b = without_claude();
    let mut w = Wizard::new(&b, Some("worker"), None);
    assert!(crate::claude_setup::picked_in_wizard(&w).is_none());
    to_providers(&mut w, &b);
    assert!(crate::claude_setup::picked_in_wizard(&w).is_none());
    typed(&mut w, &b, "claude");
    enter(&mut w, &b);
    assert!(crate::claude_setup::picked_in_wizard(&w).is_some());
    press(&mut w, &b, KeyCode::Down);
    assert!(crate::claude_setup::picked_in_wizard(&w).is_none());
}

/// The fake backend with the user's `autoMode.model` on `judge`.
fn judged() -> Fake {
    let mut b = fake();
    b.setup = setup(&b, Some(serde_json::json!({"model": "judge/small"})));
    b
}

/// A wizard for `worker` on `gateway` on the permissions screen, asks set
/// to auto mode.
fn at_permissions(b: &mut Fake, existing: Option<Answers>) -> Wizard {
    let mut w = Wizard::new(b, Some("worker"), existing.clone());
    if existing.is_some() {
        // Changing it: Enter through to the permissions.
        for _ in 0..40 {
            if w.screen == Screen::Permissions {
                break;
            }
            enter(&mut w, b);
        }
    } else {
        to_review_from(&mut w, b);
        press(&mut w, b, KeyCode::Esc);
        press(&mut w, b, KeyCode::Esc);
    }
    assert_eq!(w.screen, Screen::Permissions, "{}", w.note);
    w.a.asks = Asks::AutoMode;
    w
}

/// An agent `worker` on `gateway` in auto mode, saved with a sign-in for
/// its classifier's provider `judge`.
fn with_classifier_login(b: &mut Fake) -> Answers {
    b.agents = vec!["worker".into()];
    b.logins = vec![
        ("worker".into(), "gateway".into()),
        ("worker".into(), "judge".into()),
    ];
    let mut a = Answers::new("worker");
    a.add_repository(Repository::named_from(b.repo.clone()));
    a.provider = Some("gateway".into());
    a.model = Some("m-old".into());
    a.asks = Asks::AutoMode;
    a.classifier_login = Some("judge".into());
    a.path = Some("/saved/path".into());
    a
}

fn saved(w: &mut Wizard, b: &Fake) -> Box<Plan> {
    assert_eq!(w.screen, Screen::Review, "{}", w.note);
    match enter(w, b) {
        Action::Save(p) => p,
        other => panic!("{other:?}: {}", w.note),
    }
}

/// D113 (#273): the classifier's sign-in is asked only with asks
/// `auto-mode`, on Telchar's tools, with the classifier on a provider
/// other than the agent's, not local, that needs a sign-in; each
/// condition not met goes straight on to the identity.
#[test]
fn the_classifier_signin_step_appears_only_when_it_is_needed() {
    let mut b = judged();
    let mut w = at_permissions(&mut b, None);
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::ClassifierSignIn, "{}", w.note);
    let t = text(&w, &b);
    assert!(t.contains("judge/small (your autoMode.model)"), "{t}");
    assert!(t.contains("The judge provider"), "{t}");

    // Asks isn't auto mode.
    for asks in [Asks::Sender, Asks::Auto] {
        let mut w = at_permissions(&mut b, None);
        w.a.asks = asks;
        enter(&mut w, &b);
        assert_eq!(w.screen, Screen::Identity, "{asks:?}");
        assert!(w.classifier_signin.is_none());
    }
    // Claude Code's own tools (#285): the classifier judges the agent's
    // Telchar tools, so its sign-in is asked there too, and says so.
    for tools in [None, Some(ClaudeTools::Claude)] {
        let mut w = at_permissions(&mut b, None);
        w.a.provider = Some("claude-agent".into());
        w.a.model = Some("some-model".into());
        w.a.claude_tools = tools;
        enter(&mut w, &b);
        assert_eq!(w.screen, Screen::ClassifierSignIn, "{tools:?}");
        let t = text(&w, &b);
        assert!(
            t.contains("for the agent's Telchar tools (Claude Code's own auto mode judges Claude Code's), judge/small (your autoMode.model)"),
            "{tools:?}: {t}"
        );
    }
    // On Telchar's tools there, it is asked.
    let mut w = at_permissions(&mut b, None);
    w.a.provider = Some("claude-agent".into());
    w.a.model = Some("some-model".into());
    w.a.claude_tools = Some(ClaudeTools::Telchar);
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::ClassifierSignIn);
    assert!(!text(&w, &b).contains("Claude Code's own auto mode judges"));
    // The classifier on the agent's own provider: its sign-in serves.
    let mut w = at_permissions(&mut b, None);
    w.a.provider = Some("judge".into());
    w.a.model = Some("small".into());
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Identity);
    // A local classifier.
    b.setup = setup(&b, Some(serde_json::json!({"model": "nearby/small"})));
    let mut w = at_permissions(&mut b, None);
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Identity);
    // A provider that needs nothing to sign in to.
    b.setup = setup(&b, Some(serde_json::json!({"model": "judge/small"})));
    b.classifier_signins
        .insert("judge".into(), ClassifierSignIn::NotNeeded);
    let mut w = at_permissions(&mut b, None);
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Identity);
    assert!(!w.review(&b).iter().any(|l| l.contains("sign-in for judge")));
    // No classifier at all.
    b.classifier_signins.clear();
    b.setup = setup(&b, None);
    let mut w = at_permissions(&mut b, None);
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Identity);
}

/// D113 (#273): the step is step 7 of 9, the ones after it move up one,
/// and Esc walks back through it, its way-in screen included.
#[test]
fn the_classifier_signin_has_its_step_and_esc_goes_back_through_it() {
    let mut b = judged();
    let mut w = at_permissions(&mut b, None);
    assert!(text(&w, &b).contains("Step 6 of 8"));
    // Choosing auto mode counts it at once.
    w.a.asks = Asks::Auto;
    to_row(&mut w, &b, RowId::Asks);
    press(&mut w, &b, KeyCode::Right);
    assert_eq!(w.a.asks, Asks::AutoMode);
    assert!(text(&w, &b).contains("Step 6 of 9"), "{}", text(&w, &b));
    enter(&mut w, &b);
    assert!(text(&w, &b).contains("Step 7 of 9: Sign in for auto mode's classifier"));
    typed(&mut w, &b, "judge-SECRET-key");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Identity);
    assert!(text(&w, &b).contains("Step 8 of 9: Identity and signing"));
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Review);
    assert!(text(&w, &b).contains("Step 9 of 9: Review"));
    let mut seen = vec![w.screen];
    for _ in 0..3 {
        press(&mut w, &b, KeyCode::Esc);
        seen.push(w.screen);
    }
    assert_eq!(
        seen,
        vec![
            Screen::Review,
            Screen::Identity,
            Screen::ClassifierSignIn,
            Screen::Permissions
        ]
    );
    // Back on it, what was given is still the draft; Enter goes on.
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::ClassifierSignIn);
    assert_eq!(
        w.classifier_cred,
        Cred::Key(Secret("judge-SECRET-key".into()))
    );
    // Switched off, it's gone from the count and the way.
    press(&mut w, &b, KeyCode::Esc);
    to_row(&mut w, &b, RowId::Asks);
    press(&mut w, &b, KeyCode::Right);
    assert_eq!(w.a.asks, Asks::Sender);
    assert!(text(&w, &b).contains("Step 6 of 8"));
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Identity);
    assert!(text(&w, &b).contains("Step 7 of 8"));

    // A provider with more than one way in: its own way-in screen first,
    // then the sign-in, and back.
    let mut b = judged();
    let oauthy = b.providers[3].clone();
    b.classifier_signins
        .insert("judge".into(), ClassifierSignIn::Offered(oauthy));
    let mut w = at_permissions(&mut b, None);
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::ClassifierMethod);
    let t = text(&w, &b);
    assert!(t.contains("Step 7 of 9: Sign in for auto mode's classifier: how it signs in"));
    assert!(t.contains("Browser") && t.contains("API key"), "{t}");
    assert!(t.contains(Source::Skip.label()), "{t}");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::ClassifierSignIn);
    assert_eq!(w.source, Source::OAuth);
    assert!(text(&w, &b).contains("Step 7 of 9"));
    press(&mut w, &b, KeyCode::Esc);
    assert_eq!(w.screen, Screen::ClassifierMethod);
    press(&mut w, &b, KeyCode::Down);
    enter(&mut w, &b);
    assert_eq!(w.source, Source::Paste);
    typed(&mut w, &b, "judge-SECRET-key");
    enter(&mut w, &b);
    enter(&mut w, &b);
    let p = saved(&mut w, &b);
    assert_eq!(
        p.classifier,
        Some(ClassifierLogin {
            provider: "judge".into(),
            cred: Cred::Key(Secret("judge-SECRET-key".into()))
        })
    );
    // The browser's way: an OAuth login when saving, for judge.
    let mut w = at_permissions(&mut b, None);
    enter(&mut w, &b);
    enter(&mut w, &b);
    enter(&mut w, &b);
    enter(&mut w, &b);
    let p = saved(&mut w, &b);
    assert_eq!(
        p.classifier.unwrap().cred,
        Cred::OAuth(Kind::Browser { paste: true })
    );
    assert_eq!(p.answers.classifier_login.as_deref(), Some("judge"));
}

/// D113 (#273): the sign-in is the main step's: a key pasted (never
/// shown) or from a variable; saved as a second sign-in in the plan,
/// recorded in the answers, and the review's key warning gone.
#[test]
fn the_classifier_signin_takes_a_key_like_the_main_one() {
    let mut b = judged();
    b.env
        .insert("JUDGE_API_KEY".into(), "judge-from-env-SECRET".into());
    let mut w = at_permissions(&mut b, None);
    enter(&mut w, &b);
    assert_eq!(
        w.sources(&b),
        vec![Source::Paste, Source::EnvVar, Source::Skip]
    );
    assert_eq!(w.source, Source::Paste);
    // Nothing pasted: stays.
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::ClassifierSignIn);
    assert!(w.note.contains("paste it first"), "{}", w.note);
    to_row(&mut w, &b, RowId::CredSource);
    press(&mut w, &b, KeyCode::Right);
    assert_eq!(w.source, Source::EnvVar);
    press(&mut w, &b, KeyCode::Down);
    assert!(text(&w, &b).contains("such as JUDGE_API_KEY"));
    typed(&mut w, &b, "JUDGE_API_KEY");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Identity, "{}", w.note);
    enter(&mut w, &b);
    let review = w.review(&b).join("\n");
    assert!(!review.contains("judge-from-env-SECRET"), "{review}");
    assert!(
        review.contains("its sign-in for judge: an API key (not shown), saved in its auth store"),
        "{review}"
    );
    assert!(!review.contains("each check fails"), "{review}");
    let p = saved(&mut w, &b);
    assert_eq!(p.cred, Cred::Key(Secret("sk-pasted-SECRET".into())));
    assert_eq!(
        p.classifier,
        Some(ClassifierLogin {
            provider: "judge".into(),
            cred: Cred::Key(Secret("judge-from-env-SECRET".into()))
        })
    );
    assert_eq!(p.answers.classifier_login.as_deref(), Some("judge"));
    // Its auth store is among the files it writes, its config never
    // holds the key.
    let l = Layout::new(&b.root, "worker").unwrap();
    let mut q = (*p).clone();
    q.cred = Cred::Keep;
    let files = super::super::save::files(&q, &l, &b.places());
    assert!(files.iter().any(|f| f.ends_with("auth.json")), "{files:?}");
}

/// D113 (#273): the step can be skipped (from its form or its way-in
/// screen); the review then keeps the warning, and the plan has no
/// sign-in for it.
#[test]
fn skipping_the_classifier_signin_keeps_the_warning() {
    let mut b = judged();
    let mut w = at_permissions(&mut b, None);
    enter(&mut w, &b);
    to_row(&mut w, &b, RowId::CredSource);
    press(&mut w, &b, KeyCode::Left);
    assert_eq!(w.source, Source::Skip);
    assert!(text(&w, &b).contains(Source::Skip.label()));
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Identity, "{}", w.note);
    enter(&mut w, &b);
    let review = w.review(&b).join("\n");
    assert!(
        review.contains("The agent has no sign-in for judge: unless judge needs no key, each check fails and the action is blocked"),
        "{review}"
    );
    assert!(
        review.contains("its sign-in for judge: none, skipped"),
        "{review}"
    );
    let p = saved(&mut w, &b);
    assert_eq!(
        p.classifier,
        Some(ClassifierLogin {
            provider: "judge".into(),
            cred: Cred::None
        })
    );
    assert_eq!(p.answers.classifier_login, None);
    // Nothing is written for it: with no main key either, no auth store.
    let mut q = (*p).clone();
    q.cred = Cred::None;
    let l = Layout::new(&b.root, "worker").unwrap();
    let files = super::super::save::files(&q, &l, &b.places());
    assert!(!files.iter().any(|f| f.ends_with("auth.json")), "{files:?}");

    // Skipped from the way-in screen.
    let oauthy = b.providers[3].clone();
    b.classifier_signins
        .insert("judge".into(), ClassifierSignIn::Offered(oauthy));
    let mut w = at_permissions(&mut b, None);
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::ClassifierMethod);
    press(&mut w, &b, KeyCode::Down);
    press(&mut w, &b, KeyCode::Down);
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Identity);
    enter(&mut w, &b);
    assert!(w.review(&b).iter().any(|l| l.contains("each check fails")));
    assert_eq!(saved(&mut w, &b).classifier.unwrap().cred, Cred::None);
}

/// D113 (#273): a provider whose only ways in rest on the user's own
/// files isn't offered, as on the provider step: the step says so
/// plainly, and only skipping is left.
#[test]
fn a_classifier_provider_with_no_way_in_for_an_agent_says_so() {
    let mut b = judged();
    b.classifier_signins.insert(
        "judge".into(),
        ClassifierSignIn::NotOffered {
            name: "Judge Cloud".into(),
            ways: vec!["AWS profile".into()],
        },
    );
    let mut w = at_permissions(&mut b, None);
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::ClassifierSignIn);
    let t = text(&w, &b);
    assert!(
        t.contains(
            "Judge Cloud signs in only with AWS profile, which rests on files in your own home"
        ),
        "{t}"
    );
    assert_eq!(w.sources(&b), vec![Source::Skip]);
    assert_eq!(w.source, Source::Skip);
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Identity);
    enter(&mut w, &b);
    assert!(w.review(&b).iter().any(|l| l.contains("each check fails")));
    assert_eq!(saved(&mut w, &b).classifier.unwrap().cred, Cred::None);
}

/// D113 (#273): changing an agent whose store has a sign-in for the
/// classifier's provider offers exactly three choices, on the way-in
/// list and the sign-in screen: keep it (the default), replace it, or
/// remove it; straight to the review (the dashboard's `r`), it's kept.
#[test]
fn a_rerun_offers_to_keep_replace_or_remove_the_classifier_signin() {
    let mut b = judged();
    let a = with_classifier_login(&mut b);
    let mut w = at_permissions(&mut b, Some(a.clone()));
    assert!(
        text(&w, &b).contains("Step 6 of 9"),
        "counted from the start"
    );
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::ClassifierMethod);
    assert_eq!(
        w.classifier_choices(),
        vec![
            ClassifierChoice::Keep,
            ClassifierChoice::Way(0),
            ClassifierChoice::Remove
        ]
    );
    assert_eq!(w.cursor, 0, "keeping it is the default");
    let t = text(&w, &b);
    for row in [
        "keep its saved sign-in",
        "replace it: API key",
        "remove its saved sign-in for judge (each check then fails)",
    ] {
        assert!(t.contains(row), "{row}: {t}");
    }
    assert!(!t.contains(Source::Skip.label()), "{t}");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Identity);
    enter(&mut w, &b);
    let review = w.review(&b).join("\n");
    assert!(
        review.contains("its sign-in for judge: its saved sign-in, as it is"),
        "{review}"
    );
    assert!(!review.contains("each check fails"), "{review}");
    assert!(!review.contains("Removed       its sign-in"), "{review}");
    let p = saved(&mut w, &b);
    assert_eq!(p.classifier.unwrap().cred, Cred::Keep);
    assert!(p.removes.is_empty());
    assert_eq!(p.answers, a, "nothing changed, nothing differs");

    // Replaced: the way picked, its sign-in screen starts on it, and
    // offers the same three.
    let mut w = at_permissions(&mut b, Some(a.clone()));
    enter(&mut w, &b);
    press(&mut w, &b, KeyCode::Down);
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::ClassifierSignIn);
    assert_eq!(
        w.sources(&b),
        vec![Source::Keep, Source::Paste, Source::EnvVar, Source::Remove]
    );
    assert_eq!(w.source, Source::Paste);
    typed(&mut w, &b, "judge-NEW-key");
    enter(&mut w, &b);
    enter(&mut w, &b);
    let p = saved(&mut w, &b);
    assert_eq!(
        p.classifier.unwrap().cred,
        Cred::Key(Secret("judge-NEW-key".into()))
    );
    assert_eq!(p.answers.classifier_login.as_deref(), Some("judge"));

    // Removed, from the list.
    let mut w = at_permissions(&mut b, Some(a.clone()));
    enter(&mut w, &b);
    press(&mut w, &b, KeyCode::Down);
    press(&mut w, &b, KeyCode::Down);
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Identity);
    enter(&mut w, &b);
    let review = w.review(&b).join("\n");
    assert!(
        review.contains("Removed       its sign-in for judge: you chose to remove it"),
        "{review}"
    );
    assert!(
        review.contains("its sign-in for judge: none: its saved one is removed when saving"),
        "{review}"
    );
    assert!(review.contains("each check fails"), "{review}");
    let p = saved(&mut w, &b);
    assert_eq!(p.removes, vec![("judge".to_string(), Removal::Chosen)]);
    assert_eq!(p.answers.classifier_login, None);
    // Only removing changes its auth store: listed all the same.
    assert_eq!(p.cred, Cred::Keep);
    let l = Layout::new(&b.root, "worker").unwrap();
    let files = super::super::save::files(&p, &l, &b.places());
    assert!(files.iter().any(|f| f.ends_with("auth.json")), "{files:?}");

    // Removed, from the sign-in screen.
    let mut w = at_permissions(&mut b, Some(a.clone()));
    enter(&mut w, &b);
    press(&mut w, &b, KeyCode::Down);
    enter(&mut w, &b);
    to_row(&mut w, &b, RowId::CredSource);
    press(&mut w, &b, KeyCode::Left);
    press(&mut w, &b, KeyCode::Left);
    assert_eq!(w.source, Source::Remove);
    assert!(text(&w, &b).contains("remove its saved sign-in for judge"));
    enter(&mut w, &b);
    enter(&mut w, &b);
    let p = saved(&mut w, &b);
    assert_eq!(p.removes, vec![("judge".to_string(), Removal::Chosen)]);

    // Straight to the review: kept.
    let mut w = Wizard::new(&b, Some("worker"), Some(a.clone()));
    w.open_repositories(&b);
    enter(&mut w, &b);
    let p = saved(&mut w, &b);
    assert_eq!(p.classifier.unwrap().cred, Cred::Keep);
    assert_eq!(p.answers.classifier_login.as_deref(), Some("judge"));
}

/// #285: an agent on Claude Code's own tools, saved in auto mode with a
/// sign-in for its classifier's provider `judge`: a re-run offers to
/// keep, replace or remove it, as on Telchar's tools.
#[test]
fn a_rerun_on_claude_codes_own_tools_keeps_replaces_or_removes_the_classifier_signin() {
    let mut b = judged();
    let mut a = with_classifier_login(&mut b);
    a.provider = Some("claude-agent".into());
    a.model = Some("some-model".into());
    a.claude_tools = Some(ClaudeTools::Claude);
    b.logins = vec![
        ("worker".into(), "claude-agent".into()),
        ("worker".into(), "judge".into()),
    ];
    let to_method = |b: &mut Fake| {
        let mut w = at_permissions(b, Some(a.clone()));
        w.a = a.clone();
        enter(&mut w, b);
        assert_eq!(w.screen, Screen::ClassifierMethod, "{}", w.note);
        w
    };
    // Kept, the default.
    let mut w = to_method(&mut b);
    assert_eq!(
        w.classifier_choices(),
        vec![
            ClassifierChoice::Keep,
            ClassifierChoice::Way(0),
            ClassifierChoice::Remove
        ]
    );
    assert_eq!(w.cursor, 0);
    enter(&mut w, &b);
    enter(&mut w, &b);
    let review = w.review(&b).join("\n");
    assert!(
        review.contains("its sign-in for judge: its saved sign-in, as it is"),
        "{review}"
    );
    let p = saved(&mut w, &b);
    assert_eq!(p.classifier.unwrap().cred, Cred::Keep);
    assert!(p.removes.is_empty());
    assert_eq!(p.answers.classifier_login.as_deref(), Some("judge"));

    // Replaced.
    let mut w = to_method(&mut b);
    press(&mut w, &b, KeyCode::Down);
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::ClassifierSignIn);
    assert_eq!(w.source, Source::Paste);
    typed(&mut w, &b, "judge-NEW-key");
    enter(&mut w, &b);
    enter(&mut w, &b);
    let p = saved(&mut w, &b);
    assert_eq!(
        p.classifier.unwrap().cred,
        Cred::Key(Secret("judge-NEW-key".into()))
    );
    assert_eq!(p.answers.classifier_login.as_deref(), Some("judge"));

    // Removed.
    let mut w = to_method(&mut b);
    press(&mut w, &b, KeyCode::Down);
    press(&mut w, &b, KeyCode::Down);
    enter(&mut w, &b);
    enter(&mut w, &b);
    let p = saved(&mut w, &b);
    assert_eq!(p.removes, vec![("judge".to_string(), Removal::Chosen)]);
    assert_eq!(p.answers.classifier_login, None);
    // The agent's own sign-in, Claude Code's, is never touched.
    assert!(p.removes.iter().all(|(p, _)| p != "claude-agent"));
}

/// D113 (#273): a sign-in for the classifier's provider the answers
/// don't record (one left from when it was the agent's own provider) is
/// offered the same three choices, and removing it says it wasn't
/// recorded; the review never says the agent has none while its store
/// holds one.
#[test]
fn an_unrecorded_signin_for_the_classifiers_provider_can_be_kept_or_removed() {
    let mut b = judged();
    let mut a = with_classifier_login(&mut b);
    a.classifier_login = None;
    let mut w = at_permissions(&mut b, Some(a.clone()));
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::ClassifierMethod);
    assert_eq!(w.classifier_choices()[0], ClassifierChoice::Keep);
    assert!(!text(&w, &b).contains(Source::Skip.label()));
    press(&mut w, &b, KeyCode::Down);
    press(&mut w, &b, KeyCode::Down);
    enter(&mut w, &b);
    enter(&mut w, &b);
    let review = w.review(&b).join("\n");
    assert!(
        review.contains(
            "Removed       its sign-in for judge: you chose to remove it (it wasn't recorded as the classifier's)"
        ),
        "{review}"
    );
    assert!(!review.contains("none, skipped"), "{review}");
    let p = saved(&mut w, &b);
    assert_eq!(
        p.removes,
        vec![("judge".to_string(), Removal::ChosenUnrecorded)]
    );
    // Kept, it's recorded from now on.
    let mut w = at_permissions(&mut b, Some(a.clone()));
    enter(&mut w, &b);
    enter(&mut w, &b);
    enter(&mut w, &b);
    assert_eq!(
        saved(&mut w, &b).answers.classifier_login.as_deref(),
        Some("judge")
    );
}

/// D113 (#273): switching away from auto mode, or to a classifier on the
/// agent's own provider, drops the classifier's sign-in; one that's now
/// the agent's own sign-in stays.
#[test]
fn switching_away_drops_the_classifier_signin() {
    let mut b = judged();
    let a = with_classifier_login(&mut b);
    // Asks no longer auto mode.
    let mut w = at_permissions(&mut b, Some(a.clone()));
    w.a.asks = Asks::Sender;
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Identity);
    enter(&mut w, &b);
    let review = w.review(&b).join("\n");
    assert!(
        review.contains(
            "Removed       its sign-in for judge: auto mode's classifier no longer uses it"
        ),
        "{review}"
    );
    let p = saved(&mut w, &b);
    assert_eq!(p.classifier, None);
    assert_eq!(p.answers.classifier_login, None);
    assert_eq!(p.removes, vec![("judge".to_string(), Removal::Unused)]);
    // The classifier on the agent's own provider now.
    b.setup = setup(
        &b,
        Some(serde_json::json!({"model": "gateway/vendor-model"})),
    );
    let mut w = at_permissions(&mut b, Some(a.clone()));
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Identity);
    enter(&mut w, &b);
    assert!(w.review(&b).iter().any(|l| l.contains(
        "Removed       its sign-in for judge: auto mode's classifier no longer uses it"
    )));
    let p = saved(&mut w, &b);
    assert_eq!((p.classifier, p.answers.classifier_login), (None, None));
    // The agent moved onto judge itself: that sign-in is its own now.
    b.setup = setup(&b, Some(serde_json::json!({"model": "judge/small"})));
    let mut w = at_permissions(&mut b, Some(a.clone()));
    w.a.provider = Some("judge".into());
    w.a.model = Some("small".into());
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Identity);
    enter(&mut w, &b);
    assert!(!w.review(&b).iter().any(|l| l.contains("Removed")));
    let p = saved(&mut w, &b);
    assert_eq!(p.answers.classifier_login, None);
    assert!(p.removes.is_empty());
}

/// D113 (#273): a provider the sign-in picker doesn't list, and that
/// isn't local, isn't offered: the step says so and the review keeps its
/// warning, unless the agent has a sign-in for it.
#[test]
fn an_unlisted_classifier_provider_keeps_the_warning() {
    let mut b = judged();
    b.classifier_signins.insert(
        "judge".into(),
        ClassifierSignIn::NotOffered {
            name: "Judge on a cloud".into(),
            ways: vec![],
        },
    );
    let mut w = at_permissions(&mut b, None);
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::ClassifierSignIn);
    let t = text(&w, &b);
    assert!(
        t.contains(
            "Judge on a cloud isn't among the providers Telchar can sign an agent in to here"
        ),
        "{t}"
    );
    assert_eq!(w.sources(&b), vec![Source::Skip]);
    enter(&mut w, &b);
    enter(&mut w, &b);
    assert!(w.review(&b).iter().any(|l| l.contains("each check fails")));
    // With a sign-in for it: no warning, and keep or remove.
    b.logins.push(("worker".into(), "judge".into()));
    let mut w = at_permissions(&mut b, None);
    enter(&mut w, &b);
    assert_eq!(w.sources(&b), vec![Source::Keep, Source::Remove]);
    enter(&mut w, &b);
    enter(&mut w, &b);
    assert!(!w.review(&b).iter().any(|l| l.contains("each check fails")));
}

/// D113 (#273): the step count follows the answers as they change: a
/// re-run moved onto the classifier's provider counts again at once.
/// Whose tools Claude Code runs doesn't change it (#285): the classifier
/// judges the agent's Telchar tools on either.
#[test]
fn the_step_count_follows_the_provider_and_tools() {
    let mut b = judged();
    let a = with_classifier_login(&mut b);
    let mut w = Wizard::new(&b, Some("worker"), Some(a));
    assert!(text(&w, &b).contains("of 9"));
    for _ in 0..40 {
        if w.screen == Screen::Model {
            break;
        }
        enter(&mut w, &b);
    }
    assert_eq!(w.screen, Screen::Model, "{}", w.note);
    w.a.provider = Some("judge".into());
    w.a.model = Some("small".into());
    press(&mut w, &b, KeyCode::Esc);
    assert!(text(&w, &b).contains("Step 4 of 8"), "{}", text(&w, &b));
    // Claude Code's tools: Telchar's and Claude Code's own both ask it.
    w.a.provider = Some("claude-agent".into());
    w.a.model = Some("some-model".into());
    w.a.claude_tools = Some(ClaudeTools::Telchar);
    for _ in 0..40 {
        if w.screen == Screen::Mode {
            break;
        }
        enter(&mut w, &b);
    }
    assert_eq!(w.screen, Screen::Mode, "{}", w.note);
    assert!(text(&w, &b).contains("Step 5 of 9"), "{}", text(&w, &b));
    to_row(&mut w, &b, RowId::ClaudeTools);
    press(&mut w, &b, KeyCode::Right);
    assert_eq!(w.a.claude_tools, None);
    assert!(text(&w, &b).contains("Step 5 of 9"), "{}", text(&w, &b));
}

/// D113 (#273): straight to the review (the dashboard's `r`) with no
/// sign-in for the classifier, the review says it wasn't asked and how
/// to add one, beside the warning.
#[test]
fn straight_to_the_review_says_the_classifier_signin_wasnt_asked() {
    let mut b = judged();
    let mut a = with_classifier_login(&mut b);
    a.classifier_login = None;
    b.logins.retain(|(_, p)| p != "judge");
    let mut w = Wizard::new(&b, Some("worker"), Some(a));
    w.open_repositories(&b);
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Review);
    let review = w.review(&b).join("\n");
    assert!(
        review.contains("its sign-in for judge: none: not asked. To add one, change the agent (Enter on it in telchar headless) and sign it in at step 7"),
        "{review}"
    );
    assert!(review.contains("each check fails"), "{review}");
    assert!(!review.contains("none, skipped"), "{review}");
}

/// D113 (#273): a re-run of an agent in auto mode already, with no
/// sign-in for its classifier, starts on skipping, so Enter all the way
/// through schedules no browser login.
#[test]
fn a_rerun_without_a_classifier_signin_starts_on_skip() {
    let mut b = judged();
    let oauthy = b.providers[3].clone();
    b.classifier_signins
        .insert("judge".into(), ClassifierSignIn::Offered(oauthy));
    let mut a = with_classifier_login(&mut b);
    a.classifier_login = None;
    b.logins.retain(|(_, p)| p != "judge");
    let mut w = at_permissions(&mut b, Some(a.clone()));
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::ClassifierMethod);
    assert_eq!(
        w.classifier_choices().get(w.cursor),
        Some(&ClassifierChoice::Skip)
    );
    enter(&mut w, &b);
    enter(&mut w, &b);
    let p = saved(&mut w, &b);
    assert_eq!(p.classifier.unwrap().cred, Cred::None);
    // One way in: the sign-in screen starts on skipping too.
    b.classifier_signins.clear();
    let mut w = at_permissions(&mut b, Some(a.clone()));
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::ClassifierSignIn);
    assert_eq!(w.source, Source::Skip);
    // A new agent starts on the first way in.
    b.agents.clear();
    let mut w = at_permissions(&mut b, None);
    enter(&mut w, &b);
    assert_eq!(w.source, Source::Paste);
}

/// The user's setup with `settings` for the provider `gateway`, and a
/// provider `plainkey` with no way in the wizard offers.
fn keyed_setup(b: &Fake, settings: serde_json::Value) -> agents::UserSetup {
    let mut s = settings;
    s["baseURL"] = serde_json::json!("https://gw.example.invalid/v1");
    let cfg = serde_json::json!({"providers": {
        "gateway": {"protocol": "openai-chat", "settings": s.clone(), "models": {"m-new": {}}},
        "plainkey": {"protocol": "openai-chat", "settings": s, "models": {"m-new": {}}}
    }});
    let base = b.home.join(".config/telchar");
    agents::UserSetup::from_config_text(&cfg.to_string(), &base, vec![b.home.clone()])
}

/// From the model screen on, every default, to the review.
fn model_to_review(w: &mut Wizard, b: &Fake) {
    assert_eq!(w.screen, Screen::Model, "{}", w.note);
    enter(w, b);
    if w.screen == Screen::Effort {
        enter(w, b);
    }
    for s in [Screen::Mode, Screen::Permissions, Screen::Identity] {
        assert_eq!(w.screen, s, "{}", w.note);
        enter(w, b);
    }
    assert_eq!(w.screen, Screen::Review, "{}", w.note);
}

/// A new agent's wizard on the provider `provider`, at its sign-in.
fn to_signin(w: &mut Wizard, b: &Fake, provider: &str) {
    typed(w, b, "worker");
    enter(w, b);
    enter(w, b);
    add_repo(w, b, "~/code/app", None);
    enter(w, b);
    assert_eq!(w.screen, Screen::Provider, "{}", w.note);
    typed(w, b, provider);
    enter(w, b);
}

/// #274: the agent's config no longer gets the key the user's config
/// gives its provider. The sign-in step says so and offers that key for
/// the agent's own store, first and so by default: Enter saves it, and
/// the review says where it comes from and that its config holds none.
/// Pasting one instead is still there.
#[test]
fn a_key_in_your_config_is_offered_for_the_agents_store_by_default() {
    let mut b = fake();
    b.setup = keyed_setup(&b, serde_json::json!({"apiKey": "lit-CONFIG-key"}));
    let mut w = Wizard::new(&b, None, None);
    to_signin(&mut w, &b, "gate");
    assert_eq!(w.screen, Screen::Credential, "{}", w.note);
    assert_eq!(w.source, Source::Config);
    assert_eq!(
        w.sources(&b),
        [Source::Config, Source::Paste, Source::EnvVar]
    );
    let shown = text(&w, &b);
    assert!(
        shown.contains("Your telchar.json gives gateway a key, written in settings.apiKey")
            && shown.contains("The agent's config doesn't copy keys"),
        "{shown}"
    );
    assert!(!shown.contains("lit-CONFIG-key"), "{shown}");
    enter(&mut w, &b);
    assert_eq!(w.cred, Cred::Key(Secret("lit-CONFIG-key".into())));
    assert!(w.cred_from_config);
    model_to_review(&mut w, &b);
    let review = w.review(&b).join("\n");
    assert!(
        review.contains("Sign-in       the key your telchar.json gives it (written in settings.apiKey, not shown), saved in its own auth store: its config holds no key"),
        "{review}"
    );
    assert!(
        review.contains("Not copied    from your entry for gateway: settings.apiKey"),
        "{review}"
    );
    assert!(!review.contains("Its key"), "{review}");
    assert!(!review.contains("lit-CONFIG-key"), "{review}");
    let plan = w.plan(&b).unwrap();
    assert_eq!(plan.cred, Cred::Key(Secret("lit-CONFIG-key".into())));

    // Back at the sign-in: still that key; pasting one is a choice away,
    // and it then isn't said to be the config's.
    for _ in 0..8 {
        if w.screen == Screen::Credential {
            break;
        }
        press(&mut w, &b, KeyCode::Esc);
    }
    assert_eq!(w.screen, Screen::Credential);
    assert_eq!(w.source, Source::Config);
    to_row(&mut w, &b, RowId::CredSource);
    press(&mut w, &b, KeyCode::Right);
    assert_eq!(w.source, Source::Paste);
    to_row(&mut w, &b, RowId::CredValue);
    typed(&mut w, &b, "sk-pasted-SECRET");
    enter(&mut w, &b);
    assert!(!w.cred_from_config);
    model_to_review(&mut w, &b);
    let review = w.review(&b).join("\n");
    assert!(
        review.contains("Sign-in       an API key (not shown)"),
        "{review}"
    );
    assert_eq!(
        w.plan(&b).unwrap().cred,
        Cred::Key(Secret("sk-pasted-SECRET".into()))
    );
    // Back again: on pasting, as chosen, not on the config's key.
    for _ in 0..8 {
        if w.screen == Screen::Credential {
            break;
        }
        press(&mut w, &b, KeyCode::Esc);
    }
    assert_eq!(w.source, Source::Paste);
}

/// #274: a key read from a file is offered the same way, read here as
/// the user's own Telchar reads it. One read from a variable stays in the
/// agent's config as that variable, so saving the shell's current value
/// is only a choice, after the others and worded as a copy of it; one
/// that reads nothing here (a variable not set) isn't offered.
#[test]
fn a_key_your_config_reads_from_a_variable_or_a_file_is_offered_too() {
    let mut b = fake();
    b.setup = keyed_setup(&b, serde_json::json!({"apiKey": "{env:MY_KEY}"}));
    let mut w = Wizard::new(&b, None, None);
    to_signin(&mut w, &b, "gate");
    assert_eq!(w.source, Source::Paste, "not the default");
    assert_eq!(
        w.sources(&b),
        [Source::Paste, Source::EnvVar, Source::Config]
    );
    let shown = text(&w, &b);
    assert!(
        shown.contains("Your telchar.json reads gateway's key from $MY_KEY"),
        "{shown}"
    );
    to_row(&mut w, &b, RowId::CredSource);
    press(&mut w, &b, KeyCode::Left);
    assert_eq!(w.source, Source::Config);
    let shown = text(&w, &b);
    assert!(
        shown.contains("your shell's current $MY_KEY, saved in its own auth store"),
        "{shown}"
    );
    enter(&mut w, &b);
    assert_eq!(w.cred, Cred::Key(Secret("from-env-SECRET".into())));

    std::fs::write(b.home.join("gw.key"), "from-file-SECRET\n").unwrap();
    b.setup = keyed_setup(&b, serde_json::json!({"apiKey": "{file:~/gw.key}"}));
    let mut w = Wizard::new(&b, None, None);
    to_signin(&mut w, &b, "gate");
    assert_eq!(w.source, Source::Config);
    assert!(text(&w, &b).contains("in ~/gw.key (settings.apiKey reads it)"));
    enter(&mut w, &b);
    assert_eq!(w.cred, Cred::Key(Secret("from-file-SECRET".into())));

    b.setup = keyed_setup(&b, serde_json::json!({"apiKey": "{env:UNSET_KEY}"}));
    let mut w = Wizard::new(&b, None, None);
    to_signin(&mut w, &b, "gate");
    assert_eq!(w.source, Source::Paste);
    assert!(!w.sources(&b).contains(&Source::Config));
}

/// #274: an agent saved when its key was copied into its config, with
/// none in its store, opened straight to the review (the dashboard's
/// `r`): saving takes the key the user's config gives as its sign-in,
/// the default the sign-in step offers, and the review says so. With a
/// sign-in in its store, that is kept. With a key the user's config
/// reads from a variable not set here, the review says its config reads
/// that variable from its service's environment instead.
#[test]
fn an_agent_saved_with_a_copied_key_gets_it_in_its_store_when_saved_again() {
    let mut b = fake();
    b.setup = keyed_setup(&b, serde_json::json!({"apiKey": "lit-CONFIG-key"}));
    let mut a = Answers::new("worker");
    a.add_repository(agents::Repository::named_from(b.repo.clone()));
    a.provider = Some("gateway".into());
    a.model = Some("m-new".into());
    let reviewed = |b: &Fake| {
        let mut w = Wizard::new(b, Some("worker"), Some(a.clone()));
        w.open_repositories(b);
        enter(&mut w, b);
        assert_eq!(w.screen, Screen::Review, "{}", w.note);
        let review = w.review(b).join("\n");
        (w.plan(b).unwrap().cred, review)
    };
    let (cred, review) = reviewed(&b);
    assert_eq!(cred, Cred::Key(Secret("lit-CONFIG-key".into())));
    assert!(
        review.contains("Sign-in       the key your telchar.json gives it (written in settings.apiKey, not shown), saved in its own auth store"),
        "{review}"
    );
    assert!(!review.contains("lit-CONFIG-key"), "{review}");

    b.logins.push(("worker".into(), "gateway".into()));
    let (cred, review) = reviewed(&b);
    assert_eq!(cred, Cred::Keep);
    assert!(
        review.contains("Sign-in       its saved sign-in, as it is"),
        "{review}"
    );
    assert!(!review.contains("Its key"), "{review}");

    b.logins.clear();
    b.setup = keyed_setup(&b, serde_json::json!({"apiKey": "{env:UNSET_KEY}"}));
    let (cred, review) = reviewed(&b);
    assert_eq!(cred, Cred::Keep);
    assert!(
        review.contains("Its key       your telchar.json's settings.apiKey for gateway isn't copied into its config any more: its config reads $UNSET_KEY from its service's environment instead, and $UNSET_KEY isn't set here"),
        "{review}"
    );
}

/// #274: a provider with no way in the wizard offers, whose key is in the
/// user's config: the sign-in step is asked for that key alone, yes by
/// default; no leaves the agent without, and the review says so.
#[test]
fn a_provider_with_no_way_in_is_offered_its_config_key_or_none() {
    let mut b = fake();
    b.providers.push(ProviderRow {
        id: "plainkey".into(),
        name: "Plain Key".into(),
        untested: true,
        methods: Vec::new(),
        key_page: None,
        env_var: None,
    });
    b.setup = keyed_setup(&b, serde_json::json!({"apiKey": "lit-CONFIG-key"}));
    let mut w = Wizard::new(&b, None, None);
    to_signin(&mut w, &b, "plain");
    assert_eq!(w.screen, Screen::Credential, "{}", w.note);
    assert_eq!(w.sources(&b), [Source::Config, Source::NoKey]);
    assert_eq!(w.source, Source::Config);
    to_row(&mut w, &b, RowId::CredSource);
    press(&mut w, &b, KeyCode::Right);
    assert_eq!(w.source, Source::NoKey);
    enter(&mut w, &b);
    assert_eq!(w.cred, Cred::None);
    model_to_review(&mut w, &b);
    let review = w.review(&b).join("\n");
    assert!(
        review.contains("Its key       your telchar.json's settings.apiKey for plainkey isn't copied into its config any more: you chose not to save it in its store, so it has no key for it"),
        "{review}"
    );
    assert_eq!(w.plan(&b).unwrap().cred, Cred::None);
    // And with no key in the user's config, the step isn't asked.
    b.setup = agents::UserSetup::default();
    let mut w = Wizard::new(&b, None, None);
    to_signin(&mut w, &b, "plain");
    assert_eq!(w.screen, Screen::Model, "{}", w.note);
}

/// #274: straight to the review, a key the user's config reads from a
/// variable set in their shell is not saved in the agent's store: its
/// config reads that variable from its service's environment, as the
/// user's does, and the review says so.
#[test]
fn a_variable_key_is_never_saved_on_the_way_straight_to_the_review() {
    let mut b = fake();
    b.setup = keyed_setup(&b, serde_json::json!({"apiKey": "{env:MY_KEY}"}));
    assert!(b.env.contains_key("MY_KEY"));
    let mut a = Answers::new("worker");
    a.add_repository(agents::Repository::named_from(b.repo.clone()));
    a.provider = Some("gateway".into());
    a.model = Some("m-new".into());
    let mut w = Wizard::new(&b, Some("worker"), Some(a));
    w.open_repositories(&b);
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Review, "{}", w.note);
    assert_eq!(w.plan(&b).unwrap().cred, Cred::Keep);
    let review = w.review(&b).join("\n");
    assert!(
        review.contains(
            "its config reads $MY_KEY from its service's environment instead, as yours does"
        ),
        "{review}"
    );
    assert!(!review.contains("from-env-SECRET"), "{review}");
}

/// #274: SAP AI Core's service key, and Snowflake's token, are offered as
/// `apiKey` is: SAP (no way in the wizard offers) straight to the review
/// gets its `serviceKey` saved; Snowflake's sign-in step offers its
/// `token`, which it reads before `apiKey`.
#[test]
fn saps_service_key_and_snowflakes_token_are_offered() {
    let mut b = fake();
    let cfg = serde_json::json!({"providers": {
        "sap-ai-core": {"settings": {"serviceKey": "{\"clientid\": \"lit-SAP-key\"}"}},
        "snowflake-cortex": {"settings": {"account": "acct", "apiKey": "lit-SF-api",
                                          "token": "lit-SF-token"}}
    }});
    b.setup = agents::UserSetup::from_config_text(
        &cfg.to_string(),
        &b.home.join(".config/telchar"),
        vec![b.home.clone()],
    );
    let mut a = Answers::new("worker");
    a.add_repository(agents::Repository::named_from(b.repo.clone()));
    a.provider = Some("sap-ai-core".into());
    a.model = Some("m-new".into());
    let mut w = Wizard::new(&b, Some("worker"), Some(a));
    w.open_repositories(&b);
    enter(&mut w, &b);
    assert_eq!(
        w.plan(&b).unwrap().cred,
        Cred::Key(Secret("{\"clientid\": \"lit-SAP-key\"}".into()))
    );
    let review = w.review(&b).join("\n");
    assert!(
        review.contains("written in settings.serviceKey"),
        "{review}"
    );

    b.providers.push(ProviderRow {
        id: "snowflake-cortex".into(),
        name: "Snowflake Cortex".into(),
        untested: true,
        methods: vec![MethodRow {
            label: "API key".into(),
            kind: Kind::Key,
        }],
        key_page: None,
        env_var: None,
    });
    let mut w = Wizard::new(&b, None, None);
    to_signin(&mut w, &b, "snow");
    assert_eq!(w.screen, Screen::Credential, "{}", w.note);
    assert_eq!(w.source, Source::Config);
    assert!(text(&w, &b).contains("written in settings.token"));
    enter(&mut w, &b);
    assert_eq!(w.cred, Cred::Key(Secret("lit-SF-token".into())));
}

/// #274: the review lists the headers copied (names that don't look
/// secret) and, as credentials the provider may need, the ones left out.
#[test]
fn the_review_lists_headers_copied_and_left_out() {
    let mut b = fake();
    let mut setup = keyed_setup(&b, serde_json::json!({}));
    setup.providers["gateway"]["headers"] =
        serde_json::json!({"X-Title": "my agents", "X-Gateway-Key": "lit-H-key"});
    b.setup = setup;
    let mut w = Wizard::new(&b, Some("worker"), None);
    to_review_from(&mut w, &b);
    let review = w.review(&b).join("\n");
    assert!(
        review.contains("Headers       copied from your entry for gateway (their names don't look secret): X-Title"),
        "{review}"
    );
    assert!(
        review.contains("Its key       not copied, as each may hold a key: header X-Gateway-Key"),
        "{review}"
    );
    assert!(review.contains("headers.X-Gateway-Key"), "{review}");
    assert!(!review.contains("lit-H-key"), "{review}");
}

// ----- #404: no slip loses the answers ---------------------------------------

fn ctrl(c: char) -> KeyEvent {
    KeyEvent {
        code: KeyCode::Char(c),
        modifiers: KeyModifiers::CONTROL,
        kind: KeyEventKind::Press,
        state: KeyEventState::NONE,
    }
}

/// A new agent on the Bifrost gateway, walked to its key step.
fn to_gateway_key(w: &mut Wizard, b: &Fake, name: &str) {
    typed(w, b, name);
    enter(w, b);
    enter(w, b);
    add_repo(w, b, "~/code/app", None);
    enter(w, b);
    assert_eq!(w.screen, Screen::Provider, "{}", w.note);
    typed(w, b, "bifrost");
    enter(w, b);
    assert_eq!(w.screen, Screen::BaseUrl, "{}", w.note);
    enter(w, b);
    assert_eq!(w.screen, Screen::Credential, "{}", w.note);
    assert_eq!(w.source, Source::Paste);
}

fn draft_text(b: &Fake, name: &str) -> String {
    std::fs::read_to_string(b.root.join(name).join(agents::DRAFT)).unwrap_or_default()
}

/// The key that ended the wizard at the key step and the model step was
/// Ctrl-C (typed, or a 0x03 byte in a paste, which the terminal reads as
/// Ctrl-C): it left at once, saving nothing. Now no single key leaves
/// once there are answers; every candidate is tried at both steps.
#[test]
fn no_single_key_leaves_the_key_or_model_step_once_there_are_answers() {
    let b = fake();
    let mut w = Wizard::new(&b, None, None);
    to_gateway_key(&mut w, &b, "worker");
    let candidates = |w: &mut Wizard, enters: bool| {
        let screen = w.screen;
        // A second Enter with nothing pasted (on the key step; on the
        // model step Enter picks a choice), Ctrl-D, q, a pasted ESC byte
        // alone, and a paste's plain characters: none leaves.
        if enters {
            for _ in 0..2 {
                assert_ne!(enter(w, &b), Action::Cancel);
            }
        }
        for k in [ctrl('d'), key(KeyCode::Char('q')), key(KeyCode::Char('x'))] {
            assert_ne!(w.key(k, &b), Action::Cancel, "{k:?} on {screen:?}");
        }
        assert_eq!(w.screen, screen);
        // Ctrl-C asks; any key but y stays, a second Ctrl-C included.
        assert_eq!(w.key(ctrl('c'), &b), Action::None);
        assert!(w.leaving);
        assert!(w.note.contains("Leave without saving? (y/n)"), "{}", w.note);
        assert!(text(w, &b).contains("y leave  any other key stays"));
        assert_eq!(w.key(ctrl('c'), &b), Action::None);
        assert!(!w.leaving);
        assert_eq!(w.screen, screen);
        assert_eq!(w.key(ctrl('c'), &b), Action::None);
        assert_eq!(press(w, &b, KeyCode::Char('n')), Action::None);
        assert_eq!(w.screen, screen);
        // Esc then Ctrl-C (as a terminal sends Ctrl-Alt-C, split in two):
        // back a screen, then asked.
        for k in crate::tui::keymap::split_key(KeyEvent {
            code: KeyCode::Char('c'),
            modifiers: KeyModifiers::CONTROL | KeyModifiers::ALT,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        }) {
            assert_ne!(w.key(k, &b), Action::Cancel);
        }
        press(w, &b, KeyCode::Char('n'));
    };
    candidates(&mut w, true);
    assert_eq!(w.screen, Screen::BaseUrl, "Esc went back a screen");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Credential, "{}", w.note);
    // The model step, with a list that failed.
    *b.list_fail.borrow_mut() =
        Some("couldn't reach the gateway at http://127.0.0.1:8080/v1/models: refused".into());
    typed(&mut w, &b, "sk-SECRET-1");
    enter(&mut w, &b);
    assert!(w.note.contains("couldn't reach"), "{}", w.note);
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Model, "{} / {:?}", w.note, w.source);
    candidates(&mut w, false);
    assert_eq!(w.screen, Screen::Credential, "Esc went back a screen");
    typed(&mut w, &b, "sk-SECRET-2");
    enter(&mut w, &b);
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Model, "{}", w.note);
    // Only y, after the question, leaves; the answers stay as a draft.
    assert_eq!(w.key(ctrl('c'), &b), Action::None);
    assert_eq!(press(&mut w, &b, KeyCode::Char('y')), Action::Cancel);
    let d = draft_text(&b, "worker");
    assert!(d.contains("\"bifrost\"") && d.contains("code/app"), "{d}");
    // Esc on the first screen asks too, once there are answers.
    let mut w = Wizard::new(&b, None, None);
    typed(&mut w, &b, "other");
    assert_eq!(press(&mut w, &b, KeyCode::Esc), Action::None);
    assert!(w.leaving);
    assert_eq!(press(&mut w, &b, KeyCode::Char('y')), Action::Cancel);
    // With nothing answered, Ctrl-C and Esc leave at once.
    let mut w = Wizard::new(&b, None, None);
    assert_eq!(w.key(ctrl('c'), &b), Action::Cancel);
    let mut w = Wizard::new(&b, None, None);
    assert_eq!(press(&mut w, &b, KeyCode::Esc), Action::Cancel);
}

/// A rejected key: the key step stays, says why, and takes the key again.
#[test]
fn a_rejected_key_stays_on_the_key_step_with_the_reason() {
    let b = fake();
    let mut w = Wizard::new(&b, None, None);
    to_gateway_key(&mut w, &b, "worker");
    *b.list_fail.borrow_mut() =
        Some("the gateway refused this key (HTTP 401: authentication is required)".into());
    typed(&mut w, &b, "sk-wrong-SECRET");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Credential, "stays on the key step");
    assert!(
        w.note.contains("the gateway refused this key"),
        "{}",
        w.note
    );
    assert!(w.note.contains("Paste the key again"), "{}", w.note);
    assert_eq!(w.cred_text, "", "ready for the next paste");
    let asked = b.asked.borrow().last().cloned().unwrap();
    assert_eq!(asked.1, Cred::Key(Secret("sk-wrong-SECRET".into())));
    // The right key goes on, its list already fetched.
    *b.list_fail.borrow_mut() = None;
    typed(&mut w, &b, "sk-right-SECRET");
    let n = b.asked.borrow().len();
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Model, "{}", w.note);
    assert_eq!(
        b.asked.borrow().len(),
        n + 1,
        "listed once, at the key step"
    );
    assert_eq!(w.models.len(), 2);
    assert_eq!(w.cred, Cred::Key(Secret("sk-right-SECRET".into())));
}

/// An unreachable gateway or an empty list: the model screen says why and
/// offers re-entering the key, trying again, or typing the id; a paste
/// there doesn't land in the filter.
#[test]
fn a_failed_or_empty_list_says_why_and_offers_the_key_and_a_retry() {
    let b = fake();
    let mut w = Wizard::new(&b, None, None);
    to_gateway_key(&mut w, &b, "worker");
    for why in [
        "couldn't reach the gateway at http://127.0.0.1:9/v1/models: connection refused",
        "the gateway lists no models for this key (at http://127.0.0.1:8080/v1/models)",
    ] {
        *b.list_fail.borrow_mut() = Some(why.into());
        typed(&mut w, &b, "sk-SECRET");
        enter(&mut w, &b);
        assert_eq!(w.screen, Screen::Credential);
        assert!(w.note.starts_with(why), "{}", w.note);
        // Enter with nothing pasted goes on with that key.
        enter(&mut w, &b);
        assert_eq!(w.screen, Screen::Model, "{}", w.note);
        assert_eq!(w.list_failed.as_deref(), Some(why));
        let shown = text(&w, &b);
        assert!(shown.contains(why), "{shown}");
        for c in ["re-enter the key", "try again", "type the model's id"] {
            assert!(shown.contains(c), "{c}: {shown}");
        }
        // A paste (a key, say) doesn't go in the filter.
        typed(&mut w, &b, "sk-pasted");
        assert_eq!(w.filter, "");
        assert!(w.note.contains("nothing typed goes in"), "{}", w.note);
        // Re-enter the key: back on the key step.
        assert_eq!(w.list_choices()[0], ListChoice::ReKey);
        enter(&mut w, &b);
        assert_eq!(w.screen, Screen::Credential);
        assert_eq!(w.cred_text, "");
    }
    // Try again, once the gateway answers: the list.
    typed(&mut w, &b, "sk-SECRET");
    enter(&mut w, &b);
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Model);
    *b.list_fail.borrow_mut() = None;
    press(&mut w, &b, KeyCode::Down);
    assert_eq!(w.list_choices()[w.cursor], ListChoice::Retry);
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Model);
    assert_eq!(w.list_failed, None);
    assert_eq!(w.models.len(), 2);
    // Typing the id, when chosen.
    *b.list_fail.borrow_mut() = Some("the gateway lists no models for this key".into());
    press(&mut w, &b, KeyCode::Esc);
    assert_eq!(w.screen, Screen::Credential);
    typed(&mut w, &b, "sk-SECRET");
    enter(&mut w, &b);
    enter(&mut w, &b);
    press(&mut w, &b, KeyCode::Down);
    press(&mut w, &b, KeyCode::Down);
    enter(&mut w, &b);
    assert!(w.typing_id);
    typed(&mut w, &b, "my-model");
    enter(&mut w, &b);
    assert_eq!(w.a.model.as_deref(), Some("my-model"));
}

/// The answers so far are kept as a draft, never with the key, and the
/// next `telchar headless NAME` offers to resume it; saving deletes it.
#[test]
fn a_draft_keeps_the_answers_never_the_key_and_is_offered_again() {
    let mut b = fake();
    b.offer_drafts = true;
    let mut w = Wizard::new(&b, None, None);
    to_gateway_key(&mut w, &b, "worker");
    clear(&mut w, &b);
    typed(&mut w, &b, "sk-pasted-SECRET");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Model, "{}", w.note);
    enter(&mut w, &b);
    // A gateway URL with a user and password: those stay out too.
    w.a.base_url = Some("https://user:pw-SECRET@gw.example.invalid".into());
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Mode);
    let path = b.root.join("worker").join(agents::DRAFT);
    let d = std::fs::read_to_string(&path).unwrap();
    assert!(!d.contains("SECRET"), "never the key: {d}");
    assert!(
        d.contains("gw.example.invalid") && d.contains("m-new"),
        "{d}"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let m = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(m & 0o777, 0o600);
    }
    // A folder holding only a draft isn't an agent.
    assert!(agents::list(&b.root).is_empty());
    // A slip: Ctrl-C, y.
    w.key(ctrl('c'), &b);
    assert_eq!(press(&mut w, &b, KeyCode::Char('y')), Action::Cancel);
    // `telchar headless worker`: offered; n starts afresh, y resumes.
    let mut w = Wizard::new(&b, Some("worker"), None);
    assert!(w.offer.is_some());
    let shown = text(&w, &b);
    assert!(
        shown.contains("There's a draft of worker's answers"),
        "{shown}"
    );
    assert!(
        shown.contains("Resume it? (y/n; n deletes it, Esc leaves)"),
        "{shown}"
    );
    // Keys other than y, n and Esc wait for an answer.
    press(&mut w, &b, KeyCode::Enter);
    assert!(w.offer.is_some());
    press(&mut w, &b, KeyCode::Char('y'));
    assert!(w.offer.is_none());
    assert_eq!(w.mode, Mode::New);
    assert_eq!(w.a.provider.as_deref(), Some("bifrost"));
    assert_eq!(w.a.model.as_deref(), Some("m-new"));
    assert_eq!(w.a.base_url.as_deref(), Some("https://gw.example.invalid"));
    assert_eq!(w.a.repositories.len(), 1);
    assert_eq!(w.cred, Cred::None, "the key is asked again");
    assert!(w.note.contains("Resumed the draft"), "{}", w.note);
    // Typing the name of a drafted agent offers it too.
    let mut w2 = Wizard::new(&b, None, None);
    typed(&mut w2, &b, "worker");
    enter(&mut w2, &b);
    assert!(w2.offer.is_some());
    assert_eq!(w2.screen, Screen::Name);
    press(&mut w2, &b, KeyCode::Char('n'));
    assert!(w2.offer.is_none());
    enter(&mut w2, &b);
    assert_eq!(w2.screen, Screen::Folder);
    // Saving deletes it, and its folder when it held only the draft.
    w.finished(
        &b,
        Outcome {
            saved: Ok(vec![]),
            answer: None,
            log: String::new(),
            stop: None,
        },
    );
    assert!(!path.exists());
    assert!(!b.root.join("worker").exists());
}

/// Saving a new agent over a folder holding only its draft works, and
/// drops the draft.
#[test]
fn saving_a_new_agent_takes_its_draft_folder() {
    let b = fake();
    let mut a = Answers::new("worker");
    a.provider = Some("gateway".into());
    draft::write(&b.root, &Draft::new(false, 4, "Provider", &a)).unwrap();
    assert!(draft::read(&b.root, "worker").is_some());
    assert!(!agents::list(&b.root).contains(&"worker".to_string()));
    // A draft of another name, or a broken one, isn't offered.
    std::fs::create_dir_all(b.root.join("other")).unwrap();
    std::fs::write(b.root.join("other").join(agents::DRAFT), "{").unwrap();
    assert!(draft::read(&b.root, "other").is_none());
    draft::remove(&b.root, "worker");
    assert!(!b.root.join("worker").exists());
}

/// `--answers FILE`: an agent.json's answers, never a key; the wizard goes
/// to the key step, then the review.
#[test]
fn an_answers_file_prefills_and_goes_to_the_key_then_the_review() {
    let b = fake();
    let mut a = Answers::new("someone-else");
    a.provider = Some("gateway".into());
    a.model = Some("m-old".into());
    a.repositories = vec![Repository {
        name: "app".into(),
        path: b.repo.clone(),
        leave_out: vec![],
    }];
    a.default_repository = Some("app".into());
    let file = b.home.join("answers.json");
    std::fs::write(&file, serde_json::to_vec(&a).unwrap()).unwrap();
    let given = draft::answers_file(&file, "worker").unwrap();
    assert_eq!(given.name, "worker");
    let mut w = Wizard::from_file(&b, given, None);
    assert_eq!(w.screen, Screen::Credential, "{}", w.note);
    typed(&mut w, &b, "sk-SECRET");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Review, "{}", w.note);
    assert!(matches!(enter(&mut w, &b), Action::Save(_)));
    // Esc goes back to the key, then every screen again.
    press(&mut w, &b, KeyCode::Esc);
    assert_eq!(w.screen, Screen::Credential);
    // A file carrying anything else (a key) is refused.
    let mut v = serde_json::to_value(&a).unwrap();
    v["apiKey"] = serde_json::json!("sk-SECRET");
    std::fs::write(&file, serde_json::to_vec(&v).unwrap()).unwrap();
    let e = draft::answers_file(&file, "worker").unwrap_err();
    assert!(e.contains("apiKey") && e.contains("never a key"), "{e}");
}

// ----- #405: the gateway's API route, and a failed test request -----------

fn route(name: &str, ok: bool) -> (String, Result<String, String>) {
    (
        name.to_string(),
        if ok {
            Ok("answered".into())
        } else {
            Err("http://gw/v1/chat/completions answered HTTP 403: This hostname serves inference only".into())
        },
    )
}

/// The Bifrost walk to the model screen, a key given.
fn to_gateway_model(w: &mut Wizard, b: &Fake) {
    to_gateway_key(w, b, "worker");
    typed(w, b, "sk-SECRET");
    enter(w, b);
    assert_eq!(w.screen, Screen::Model, "{}", w.note);
}

#[test]
fn the_one_route_that_answers_is_used_and_shown_in_the_review() {
    let b = fake();
    *b.routes.borrow_mut() = vec![route("unified", false), route("openai", true)];
    let mut w = Wizard::new(&b, None, None);
    to_gateway_model(&mut w, &b);
    enter(&mut w, &b);
    assert_ne!(w.screen, Screen::Route, "one answered: nothing to ask");
    assert_eq!(w.a.api.as_deref(), Some("openai"));
    assert!(w.note.contains("openai API route only"), "{}", w.note);
    while w.screen != Screen::Review {
        let at = w.screen;
        enter(&mut w, &b);
        assert_ne!(w.screen, at, "stuck on {at:?}: {}", w.note);
    }
    assert!(text(&w, &b).contains("API route     openai"));
    let Action::Save(p) = enter(&mut w, &b) else {
        panic!("{}", w.note)
    };
    assert_eq!(p.answers.api.as_deref(), Some("openai"));
}

#[test]
fn two_routes_answering_or_none_ask_which() {
    let b = fake();
    *b.routes.borrow_mut() = vec![route("unified", true), route("openai", true)];
    let mut w = Wizard::new(&b, None, None);
    to_gateway_model(&mut w, &b);
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Route);
    assert!(text(&w, &b).contains("more than one API route"));
    press(&mut w, &b, KeyCode::Down);
    enter(&mut w, &b);
    assert_eq!(w.a.api.as_deref(), Some("openai"));
    assert_eq!(w.screen, Screen::Effort);
    // None: said plainly, with why; Esc goes back.
    *b.routes.borrow_mut() = vec![route("unified", false), route("openai", false)];
    press(&mut w, &b, KeyCode::Esc);
    press(&mut w, &b, KeyCode::Esc);
    assert_eq!(w.screen, Screen::Model);
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Route);
    let shown = text(&w, &b);
    assert!(shown.contains("none of its API routes"), "{shown}");
    assert!(shown.contains("serves inference only"), "{shown}");
    press(&mut w, &b, KeyCode::Esc);
    assert_eq!(w.screen, Screen::Model);
}

#[test]
fn a_failed_test_request_is_a_failure_and_offers_the_provider_step() {
    let b = fake();
    let mut w = Wizard::new(&b, None, None);
    to_review(&mut w, &b, "worker");
    w.finished(
        &b,
        Outcome {
            saved: Ok(vec![]),
            answer: Some(Err("HTTP 403: This hostname serves inference only".into())),
            log: String::new(),
            stop: Some(Ok(())),
        },
    );
    let shown = text(&w, &b);
    assert!(!shown.contains("It answered the test request"), "{shown}");
    assert!(shown.contains("The test request FAILED"), "{shown}");
    assert!(shown.contains("its service is stopped"), "{shown}");
    assert!(shown.contains("b back to the provider step"), "{shown}");
    assert!(shown.contains("s start its service anyway"), "{shown}");
    assert_eq!(press(&mut w, &b, KeyCode::Char('s')), Action::StartService);
    w.service_started(Ok(()));
    assert!(w.note.contains("Started its service"));
    press(&mut w, &b, KeyCode::Char('b'));
    assert_eq!(w.screen, Screen::Provider);
    assert_eq!(w.mode, Mode::Update, "it's saved now: changed from here");
    assert_eq!(w.cred, Cred::Keep);
    assert_eq!(press(&mut w, &b, KeyCode::Esc), Action::None);
    assert_eq!(w.screen, Screen::Repository);
}

#[test]
fn only_the_test_requests_own_failed_turn_counts_as_a_failure() {
    use super::super::save::judge_answer;
    let tried = |answer: Result<String, String>, answered: bool| agents::Tried {
        id: Some("msg_test".into()),
        answer,
        answered,
    };
    let own = "telchar: msg_test failed: HTTP 403: inference only\n";
    assert_eq!(
        judge_answer(&tried(Ok("HTTP 403: inference only".into()), true), own),
        (Err("HTTP 403: inference only".into()), true)
    );
    let (r, failed) = judge_answer(&tried(Ok(String::new()), true), own);
    assert!(r.unwrap_err().contains("its log says") && failed);
    // Another request's failure, a message quoting "failed: ", or a task
    // that failed: none is this request's turn.
    let others = "telchar: msg_other failed: HTTP 500\n\
                  telchar: a request's task failed: gone\n\
                  telchar: msg_test from a session: the build failed: see above\n";
    assert_eq!(
        judge_answer(&tried(Ok("Ready.".into()), true), others),
        (Ok("Ready.".into()), false)
    );
    // No answer in time, or no bus: a failure, but not of its turn (its
    // service isn't stopped).
    assert_eq!(
        judge_answer(
            &tried(Err("worker didn't answer within 180 seconds".into()), false),
            own
        ),
        (Err("worker didn't answer within 180 seconds".into()), false)
    );
}

// ----- PR #409's review ---------------------------------------------------

/// Ctrl-C or Esc on the draft offer leaves, and never writes over the
/// draft it offers; `n` deletes it.
#[test]
fn leaving_the_draft_offer_keeps_the_draft_and_n_deletes_it() {
    let mut b = fake();
    b.offer_drafts = true;
    let mut a = Answers::new("worker");
    a.provider = Some("gateway".into());
    a.model = Some("m-old".into());
    draft::write(&b.root, &Draft::new(false, 4, "Provider: model", &a)).unwrap();
    let path = b.root.join("worker").join(agents::DRAFT);
    let before = std::fs::read(&path).unwrap();
    for k in [ctrl('c'), key(KeyCode::Esc)] {
        let mut w = Wizard::new(&b, Some("worker"), None);
        assert!(w.offer.is_some());
        assert_eq!(w.key(k, &b), Action::Cancel, "{k:?} leaves");
        assert_eq!(
            std::fs::read(&path).unwrap(),
            before,
            "{k:?}: the draft is as it was"
        );
    }
    // Typing the name: the same.
    let mut w = Wizard::new(&b, None, None);
    typed(&mut w, &b, "worker");
    enter(&mut w, &b);
    assert!(w.offer.is_some());
    assert_eq!(w.key(ctrl('c'), &b), Action::Cancel);
    assert_eq!(std::fs::read(&path).unwrap(), before);
    // n: afresh, the draft deleted.
    let mut w = Wizard::new(&b, Some("worker"), None);
    press(&mut w, &b, KeyCode::Char('n'));
    assert!(w.offer.is_none());
    assert!(!path.exists());
    assert!(w.note.contains("deleted"), "{}", w.note);
}

/// A new agent's wizard with only its given name leaves on Ctrl-C without
/// asking: nothing is answered.
#[test]
fn a_named_new_agent_with_nothing_answered_leaves_at_once() {
    let b = fake();
    let mut w = Wizard::new(&b, Some("worker"), None);
    assert_eq!(w.key(ctrl('c'), &b), Action::Cancel);
}

/// A draft older than the agent's last save says so; an answers file
/// replacing a draft says so.
#[test]
fn a_stale_draft_and_an_answers_file_over_a_draft_are_said() {
    let mut b = fake();
    b.offer_drafts = true;
    let mut a = Answers::new("worker");
    a.provider = Some("gateway".into());
    draft::write(&b.root, &Draft::new(true, 4, "Provider", &a)).unwrap();
    // Saved after the draft.
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(b.root.join("worker").join(agents::FILE), "{}").unwrap();
    let d = draft::read(&b.root, "worker").unwrap();
    assert!(d.stale);
    assert!(
        offer_text(&d).contains("saved after it"),
        "{}",
        offer_text(&d)
    );
    std::fs::remove_file(b.root.join("worker").join(agents::FILE)).unwrap();
    // An answers file over a draft.
    a.model = Some("m-old".into());
    let w = Wizard::from_file(&b, a, None);
    assert!(
        w.note.contains("There was a draft of worker's answers"),
        "{}",
        w.note
    );
}

/// The route is found again when the gateway's URL changes.
#[test]
fn another_gateway_url_clears_the_route() {
    let b = fake();
    let mut w = Wizard::new(&b, None, None);
    to_gateway_key(&mut w, &b, "worker");
    w.a.api = Some("openai".into());
    press(&mut w, &b, KeyCode::Esc);
    assert_eq!(w.screen, Screen::BaseUrl);
    enter(&mut w, &b);
    assert_eq!(w.a.api.as_deref(), Some("openai"), "the same URL keeps it");
    press(&mut w, &b, KeyCode::Esc);
    clear(&mut w, &b);
    typed(&mut w, &b, "http://other.example.invalid");
    enter(&mut w, &b);
    assert_eq!(w.a.api, None);
}

/// An answers file's answers that let the agent do more are marked in
/// the review; a file that isn't plain, or is too big, is refused.
#[test]
fn an_answers_files_consents_are_marked_and_odd_files_refused() {
    let b = fake();
    let mut a = Answers::new("worker");
    a.provider = Some("gateway".into());
    a.model = Some("m-old".into());
    a.asks = Asks::Auto;
    a.sandbox_write = vec!["~/scratch".into()];
    a.mcp_secrets = vec!["tok".into()];
    a.mcp = vec!["tok".into()];
    let mut w = Wizard::from_file(&b, a.clone(), None);
    typed(&mut w, &b, "sk-SECRET");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Review, "{}", w.note);
    let shown = text(&w, &b);
    assert!(
        shown.contains("From the answers file, check these:"),
        "{shown}"
    );
    for g in ["asks:", "~/scratch", "tok"] {
        assert!(shown.contains(g), "{g}: {shown}");
    }
    // A symlink to a plain file is read; to a FIFO, refused; too big,
    // refused.
    let file = b.home.join("answers.json");
    std::fs::write(&file, serde_json::to_vec(&a).unwrap()).unwrap();
    let link = b.home.join("link.json");
    std::os::unix::fs::symlink(&file, &link).unwrap();
    assert!(draft::answers_file(&link, "worker").is_ok());
    let fifo = b.home.join("fifo.json");
    let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    let e = draft::answers_file(&fifo, "worker").unwrap_err();
    assert!(e.contains("isn't a plain file"), "{e}");
    let big = b.home.join("big.json");
    std::fs::write(&big, vec![b' '; 1024 * 1024 + 2]).unwrap();
    let e = draft::answers_file(&big, "worker").unwrap_err();
    assert!(e.contains("too big"), "{e}");
}

/// tailbus running here, with `live` names held by live sessions.
fn with_tailbus(b: &mut Fake, live: &[&str]) {
    b.tailbus = Some(telchar_core::tailbus_peer::Here {
        machine: "this-mac".into(),
        live: live.iter().map(|n| n.to_string()).collect(),
        ..Default::default()
    });
}

/// D126: without tailbus here, no "Also on tailbus" step: Identity goes
/// straight to the review, which says nothing of tailbus, and the agent
/// is saved off it.
#[test]
fn no_tailbus_step_without_tailbus_here() {
    let b = fake();
    let mut w = Wizard::new(&b, None, None);
    to_review(&mut w, &b, "worker");
    assert_eq!(w.step(), (8, 8));
    assert!(!w.review(&b).iter().any(|l| l.starts_with("Tailbus")));
    let Action::Save(p) = enter(&mut w, &b) else {
        panic!("{}", w.note)
    };
    assert!(!p.answers.tailbus);
}

/// D126: with tailbus here, a step after Identity offers "Also on tailbus
/// as NAME@machine?", off by default; turned on it's in the review and
/// saved. A name a live tailbus session holds here is refused, on the
/// step and at the review.
#[test]
fn the_tailbus_step_appears_with_tailbus_here_and_refuses_a_taken_name() {
    let mut b = fake();
    with_tailbus(&mut b, &["taken"]);
    for (name, taken) in [("worker", false), ("taken", true)] {
        let mut w = Wizard::new(&b, None, None);
        let mut walked = Vec::new();
        // As `to_review`, stopping at the tailbus step.
        typed(&mut w, &b, name);
        while w.screen != Screen::Tailbus {
            walked.push(w.screen);
            assert!(walked.len() < 40, "{walked:?} {}", w.note);
            match w.screen {
                Screen::Repository if w.a.repositories.is_empty() => {
                    add_repo(&mut w, &b, "~/code/app", None);
                }
                Screen::Provider => {
                    typed(&mut w, &b, "gate");
                    enter(&mut w, &b);
                }
                Screen::Credential => {
                    typed(&mut w, &b, "sk-pasted-SECRET");
                    enter(&mut w, &b);
                }
                _ => {
                    enter(&mut w, &b);
                }
            }
        }
        assert_eq!(walked.last(), Some(&Screen::Identity));
        assert_eq!(w.step(), (8, 9));
        let shown = text(&w, &b);
        assert!(
            shown.contains(&format!("Also on tailbus as {name}@this-mac?")),
            "{shown}"
        );
        assert!(shown.contains("[ ]"), "off by default: {shown}");
        assert!(!w.a.tailbus);
        to_row(&mut w, &b, RowId::Tailbus);
        press(&mut w, &b, KeyCode::Char(' '));
        assert!(w.a.tailbus);
        enter(&mut w, &b);
        if taken {
            assert_eq!(w.screen, Screen::Tailbus);
            assert!(w.note.contains("taken@this-mac is taken"), "{}", w.note);
            // Left off, it goes on.
            press(&mut w, &b, KeyCode::Char(' '));
            enter(&mut w, &b);
            assert_eq!(w.screen, Screen::Review, "{}", w.note);
            continue;
        }
        assert_eq!(w.screen, Screen::Review, "{}", w.note);
        assert_eq!(w.step(), (9, 9));
        let review = w.review(&b);
        assert!(
            review
                .iter()
                .any(|l| l.starts_with("Tailbus") && l.contains("worker@this-mac")),
            "{review:?}"
        );
        let Action::Save(p) = enter(&mut w, &b) else {
            panic!("{}", w.note)
        };
        assert!(p.answers.tailbus);
        // Esc goes back to the tailbus step.
        let mut w2 = Wizard::new(&b, None, None);
        to_review_tb(&mut w2, &b);
        press(&mut w2, &b, KeyCode::Esc);
        assert_eq!(w2.screen, Screen::Tailbus);
    }
}

/// As `to_review` for agent `name`, stopping at the tailbus step.
fn to_tailbus_step(w: &mut Wizard, b: &Fake, name: &str) {
    typed(w, b, name);
    for _ in 0..40 {
        match w.screen {
            Screen::Tailbus => return,
            Screen::Repository if w.a.repositories.is_empty() => {
                add_repo(w, b, "~/code/app", None);
            }
            Screen::Provider => {
                typed(w, b, "gate");
                enter(w, b);
            }
            Screen::Credential => {
                typed(w, b, "sk-pasted-SECRET");
                enter(w, b);
            }
            _ => {
                enter(w, b);
            }
        }
    }
    panic!("never reached the tailbus step: {:?} {}", w.screen, w.note);
}

/// #505: turned on, the tailbus step says what to do about tailbus's
/// handoff limit: the line to add and the restart command on a tailbus
/// that has the setting, that it needs 1.1.0 on an older one, nothing
/// when tailbus marks the agent exempt already or the step is off.
#[test]
fn the_tailbus_step_says_how_to_exempt_the_agent() {
    for (version, exempt, expect) in [
        (
            Some("1.1.0"),
            false,
            Some(r#"add handoff_limit_exempt = ["worker"] to tailbus's config.toml"#),
        ),
        (
            Some("1.0.1"),
            false,
            Some("needs tailbus 1.1.0 or later (this one is 1.0.1)"),
        ),
        (None, false, Some("needs tailbus 1.1.0 or later:")),
        (Some("1.1.0"), true, None),
    ] {
        let mut b = fake();
        b.tailbus = Some(telchar_core::tailbus_peer::Here {
            machine: "this-mac".into(),
            live: vec![],
            version: version.map(str::to_string),
            exempt: if exempt {
                vec!["worker".into()]
            } else {
                vec![]
            },
        });
        let mut w = Wizard::new(&b, None, None);
        to_tailbus_step(&mut w, &b, "worker");
        assert!(
            !text(&w, &b).contains("handoff_limit_exempt"),
            "off: nothing"
        );
        to_row(&mut w, &b, RowId::Tailbus);
        press(&mut w, &b, KeyCode::Char(' '));
        assert!(w.a.tailbus);
        let shown = text(&w, &b);
        match expect {
            Some(e) => {
                assert!(shown.contains(e), "{version:?}: {shown}");
                assert!(shown.contains("`tailbus service install`"), "{shown}");
            }
            None => assert!(!shown.contains("handoff_limit_exempt"), "{shown}"),
        }
    }
}

/// `to_review`, through the tailbus step.
fn to_review_tb(w: &mut Wizard, b: &Fake) {
    typed(w, b, "other");
    for _ in 0..40 {
        match w.screen {
            Screen::Review => return,
            Screen::Repository if w.a.repositories.is_empty() => add_repo(w, b, "~/code/app", None),
            Screen::Provider => {
                typed(w, b, "gate");
                enter(w, b);
            }
            Screen::Credential => {
                typed(w, b, "sk-pasted-SECRET");
                enter(w, b);
            }
            _ => {
                enter(w, b);
            }
        }
    }
    panic!("never reached the review: {:?} {}", w.screen, w.note);
}

/// D126: an answers file with `"tailbus": true` is shown as a consent to
/// check, and a taken name is refused at the review; an agent already on
/// tailbus may keep the name it holds itself.
#[test]
fn an_answers_files_tailbus_is_checked_at_the_review() {
    let mut b = fake();
    with_tailbus(&mut b, &["worker"]);
    let mut given = Answers::new("worker");
    given.provider = Some("gateway".into());
    given.model = Some("m".into());
    given.tailbus = true;
    let w = Wizard::from_file(&b, given.clone(), None);
    assert!(
        w.file_consents()
            .iter()
            .any(|c| c.contains("also on tailbus")),
        "{:?}",
        w.file_consents()
    );
    assert!(w.plan(&b).unwrap_err().contains("worker@this-mac is taken"));
    // The agent itself holds it while it runs on tailbus: no refusal.
    b.agents = vec!["worker".into()];
    let w = Wizard::new(&b, Some("worker"), Some(given.clone()));
    assert!(
        w.tailbus_problem(&b).is_some(),
        "stopped, the live session holding the name isn't it"
    );
    b.running = vec!["worker".into()];
    let w = Wizard::new(&b, Some("worker"), Some(given));
    assert_eq!(
        w.tailbus_problem(&b),
        None,
        "running, it holds its own name"
    );
}

// ----- #451: pre-filled fields, typed model ids --------------------------

/// An existing agent on the gateway, with its key saved and `model`.
fn gateway_agent(b: &mut Fake, model: &str) -> Answers {
    b.agents = vec!["worker".into()];
    b.logins = vec![("worker".into(), "bifrost".into())];
    let mut a = Answers::new("worker");
    a.add_repository(Repository::named_from(b.repo.clone()));
    a.provider = Some("bifrost".into());
    a.base_url = Some("http://gw.example.invalid:8080".into());
    a.model = Some(model.into());
    a
}

/// From the model step on, Enter on each screen until the review.
fn on_to_review(w: &mut Wizard, b: &Fake) {
    for _ in 0..12 {
        if w.screen == Screen::Review {
            return;
        }
        enter(w, b);
    }
    panic!("never reached the review: on {:?}: {}", w.screen, w.note);
}

/// Changing a gateway agent: up to its model step, where the list failed.
fn to_failed_list(b: &Fake, a: &Answers) -> Wizard {
    *b.list_fail.borrow_mut() = Some("the gateway couldn't be reached".into());
    let mut w = Wizard::new(b, Some("worker"), Some(a.clone()));
    assert_eq!(w.mode, Mode::Update);
    for _ in 0..3 {
        enter(&mut w, b);
    }
    assert_eq!(w.screen, Screen::Provider, "{}", w.note);
    enter(&mut w, b);
    assert_eq!(w.screen, Screen::BaseUrl, "{}", w.note);
    // The URL is kept with Enter: nothing typed.
    enter(&mut w, b);
    assert_eq!(
        w.a.base_url.as_deref(),
        Some("http://gw.example.invalid:8080")
    );
    assert_eq!(w.screen, Screen::Credential, "{}", w.note);
    assert_eq!(w.source, Source::Keep);
    enter(&mut w, b);
    assert_eq!(w.screen, Screen::Model, "{}", w.note);
    assert!(w.list_failed.is_some());
    w
}

/// The issue: changing a gateway agent whose list failed, "type the
/// model's id" pre-filled the current id and typing the same id appended
/// it (`fireworks/glm-5.3fireworks/glm-5.3`). Now the current id is
/// selected and typing replaces it; the list was asked with the agent's
/// saved sign-in (not a new key), and a typed id the gateway refuses is
/// never taken: the step says why and stays.
#[test]
fn typing_the_models_id_replaces_the_one_shown_and_a_refused_id_is_not_taken() {
    let mut b = fake();
    let a = gateway_agent(&mut b, "fireworks/glm-5.3");
    let mut w = to_failed_list(&b, &a);
    // Listed with the sign-in it has, which the backend reads from its
    // store (#451), never "only with a new key".
    let (_, cred) = b.asked.borrow().last().cloned().unwrap();
    assert_eq!(cred, Cred::Keep);
    // "type the model's id".
    while w.list_choices()[w.cursor] != ListChoice::TypeId {
        press(&mut w, &b, KeyCode::Down);
    }
    enter(&mut w, &b);
    assert!(w.typing_id);
    assert_eq!(w.filter, "fireworks/glm-5.3");
    assert!(w.selected, "the id shown is selected");
    assert!(
        text(&w, &b).contains("typing replaces the selected value"),
        "{}",
        text(&w, &b)
    );
    // A wrong id, typed over it: the gateway refuses it, and it isn't
    // taken.
    *b.check.borrow_mut() =
        ModelCheck::Refused("HTTP 403: Model 'fireworks/nope' is not allowed".into());
    typed(&mut w, &b, "fireworks/nope");
    assert_eq!(w.filter, "fireworks/nope", "replaced, not appended");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Model);
    assert_eq!(w.a.model.as_deref(), Some("fireworks/glm-5.3"));
    assert!(
        w.note.contains("The provider refused fireworks/nope") && w.note.contains("is not allowed"),
        "{}",
        w.note
    );
    assert!(w.selected, "the refused id is selected, to type over");
    // The id again: it replaces the refused one, and the gateway takes it.
    *b.check.borrow_mut() = ModelCheck::Answered;
    typed(&mut w, &b, "fireworks/glm-5.3");
    assert_eq!(w.filter, "fireworks/glm-5.3");
    enter(&mut w, &b);
    assert_ne!(w.screen, Screen::Model, "{}", w.note);
    assert_eq!(w.a.model.as_deref(), Some("fireworks/glm-5.3"));
    // Checked with the sign-in it has.
    let checked = b.checked.borrow().clone();
    assert_eq!(
        checked,
        vec![
            ("fireworks/nope".to_string(), Cred::Keep),
            ("fireworks/glm-5.3".to_string(), Cred::Keep),
        ]
    );
    on_to_review(&mut w, &b);
    let shown = text(&w, &b);
    assert!(shown.contains("bifrost/fireworks/glm-5.3"), "{shown}");
    assert!(!shown.contains("glm-5.3fireworks"), "{shown}");
    assert!(!shown.contains("NOT CHECKED"), "{shown}");
    let Action::Save(p) = enter(&mut w, &b) else {
        panic!("{}", w.note)
    };
    assert_eq!(p.answers.model.as_deref(), Some("fireworks/glm-5.3"));
}

/// A typed id the provider couldn't be asked about is taken, and the
/// step and the review say so plainly, the id in full; Enter alone keeps
/// the id shown.
#[test]
fn an_id_that_couldnt_be_checked_is_said_plainly_on_the_review() {
    let mut b = fake();
    let long = "fireworks/accounts/fireworks/models/glm-5.3-instruct-very-long-id";
    let a = gateway_agent(&mut b, long);
    let mut w = to_failed_list(&b, &a);
    while w.list_choices()[w.cursor] != ListChoice::TypeId {
        press(&mut w, &b, KeyCode::Down);
    }
    enter(&mut w, &b);
    *b.check.borrow_mut() =
        ModelCheck::Unchecked("the gateway answered a small request to it HTTP 503: down".into());
    // Enter: the id shown, as it is.
    enter(&mut w, &b);
    assert_ne!(w.screen, Screen::Model, "{}", w.note);
    assert_eq!(w.a.model.as_deref(), Some(long));
    assert!(
        w.note.contains("Couldn't check the model's id") && w.note.contains("HTTP 503"),
        "{}",
        w.note
    );
    on_to_review(&mut w, &b);
    let review = w.review(&b);
    let line = review
        .iter()
        .find(|l| l.contains("NOT CHECKED"))
        .unwrap_or_else(|| panic!("{review:?}"));
    assert!(line.contains(long), "the id in full: {line}");
    assert!(line.contains("HTTP 503: down"), "{line}");
    assert!(line.contains("every request fails"), "{line}");
    // Picked from a list instead: nothing to say.
    *b.list_fail.borrow_mut() = None;
    b.check.replace(ModelCheck::Unchecked("not asked".into()));
    while w.screen != Screen::Model {
        press(&mut w, &b, KeyCode::Esc);
    }
    enter(&mut w, &b);
    on_to_review(&mut w, &b);
    assert!(
        !w.review(&b).iter().any(|l| l.contains("NOT CHECKED")),
        "{:?}",
        w.review(&b)
    );
    assert_eq!(
        w.model_check.as_ref().map(|(_, c)| c),
        Some(&ModelCheck::Listed)
    );
}

/// No list at all (none, not a failure): the current id is pre-filled in
/// the filter, selected, so typing replaces it there too.
#[test]
fn with_no_list_the_current_id_is_selected_in_the_filter() {
    let mut b = fake();
    b.models.clear();
    let a = gateway_agent(&mut b, "fireworks/glm-5.3");
    let mut w = Wizard::new(&b, Some("worker"), Some(a));
    while w.screen != Screen::Model {
        enter(&mut w, &b);
    }
    assert_eq!(w.filter, "fireworks/glm-5.3");
    assert!(w.selected);
    typed(&mut w, &b, "fireworks/glm-5.3");
    assert_eq!(w.filter, "fireworks/glm-5.3");
    enter(&mut w, &b);
    assert_eq!(w.a.model.as_deref(), Some("fireworks/glm-5.3"));
}

/// Every pre-filled field in the wizard: typing replaces its value,
/// Backspace removes it whole, → keeps it to edit at its end, and Enter
/// keeps it.
#[test]
fn every_prefilled_field_is_replaced_by_typing_not_appended_to() {
    let b = fake();
    std::fs::create_dir_all(b.home.join("code/lib/.git")).unwrap();
    // The name (a new agent's, given on the command line).
    let mut w = Wizard::new(&b, Some("worker"), None);
    assert_eq!((w.input.as_str(), w.selected), ("worker", true));
    typed(&mut w, &b, "helper");
    assert_eq!(w.input, "helper");
    // Backspace removes the selected value whole; → keeps it to edit.
    let mut w = Wizard::new(&b, Some("worker"), None);
    press(&mut w, &b, KeyCode::Backspace);
    assert_eq!(w.input, "");
    let mut w = Wizard::new(&b, Some("worker"), None);
    press(&mut w, &b, KeyCode::Right);
    typed(&mut w, &b, "-2");
    assert_eq!(w.input, "worker-2");
    // Enter keeps it.
    let mut w = Wizard::new(&b, Some("worker"), None);
    enter(&mut w, &b);
    assert_eq!(w.a.name, "worker");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Repository);
    // A repository's name offered.
    press(&mut w, &b, KeyCode::Char('a'));
    typed(&mut w, &b, "~/code/lib");
    enter(&mut w, &b);
    assert_eq!((w.input.as_str(), w.selected), ("lib", true));
    typed(&mut w, &b, "web");
    enter(&mut w, &b);
    assert_eq!(w.a.repositories[0].name, "web");
    // Requests at once.
    press(&mut w, &b, KeyCode::Char('p'));
    assert_eq!((w.input.as_str(), w.selected), ("4", true));
    typed(&mut w, &b, "3");
    enter(&mut w, &b);
    assert_eq!(w.a.parallel, Some(3), "not 43");
    enter(&mut w, &b);
    // The gateway's URL.
    typed(&mut w, &b, "bifrost");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::BaseUrl);
    assert!(w.selected);
    typed(&mut w, &b, "http://gw.example.invalid:9");
    enter(&mut w, &b);
    assert_eq!(w.a.base_url.as_deref(), Some("http://gw.example.invalid:9"));
    // A form's text row: the git name, changing an agent that has one.
    let mut b = fake();
    b.agents = vec!["worker".into()];
    b.logins = vec![("worker".into(), "gateway".into())];
    let mut a = Answers::new("worker");
    a.provider = Some("gateway".into());
    a.model = Some("m-old".into());
    a.git.name = Some("Agent".into());
    let mut w = Wizard::new(&b, Some("worker"), Some(a));
    while w.screen != Screen::Identity {
        enter(&mut w, &b);
    }
    to_row(&mut w, &b, RowId::GitName);
    assert!(w.selected, "{:?}", w.rows()[w.row]);
    typed(&mut w, &b, "Bot");
    assert_eq!(w.a.git.name.as_deref(), Some("Bot"));
    // Off the row and back: selected again.
    press(&mut w, &b, KeyCode::Down);
    press(&mut w, &b, KeyCode::Up);
    assert_eq!(w.rows()[w.row].id, RowId::GitName);
    assert!(w.selected);
    press(&mut w, &b, KeyCode::Right);
    typed(&mut w, &b, "-2");
    assert_eq!(w.a.git.name.as_deref(), Some("Bot-2"));
}

/// #451: a model given in an answers file is checked as a typed one is,
/// before the review: one the provider refuses stops at the model step,
/// saying what the provider said; one that can't be checked reaches the
/// review with its NOT CHECKED line; one it takes, with none.
#[test]
fn an_answers_files_model_is_checked_before_the_review() {
    let b = fake();
    let given = |model: &str| {
        let mut a = Answers::new("worker");
        a.provider = Some("gateway".into());
        a.model = Some(model.into());
        let file = b.home.join("answers.json");
        std::fs::write(&file, serde_json::to_vec(&a).unwrap()).unwrap();
        draft::answers_file(&file, "worker").unwrap()
    };
    // Refused: the model step, with why; the review isn't reached.
    *b.check.borrow_mut() =
        ModelCheck::Refused("HTTP 403: Model 'fireworks/nope' is not allowed".into());
    let mut w = Wizard::from_file(&b, given("fireworks/nope"), None);
    typed(&mut w, &b, "sk-SECRET");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Model, "{}", w.note);
    assert!(
        w.note
            .contains("refused the answers file's model fireworks/nope")
            && w.note.contains("is not allowed"),
        "{}",
        w.note
    );
    assert!(!w.quick, "every screen from here");
    assert_eq!(
        b.checked.borrow().last().map(|(m, _)| m.as_str()),
        Some("fireworks/nope")
    );
    // Another model chosen from the list goes on.
    enter(&mut w, &b);
    assert_ne!(w.screen, Screen::Model, "{}", w.note);
    assert_eq!(w.a.model.as_deref(), Some("m-new"));
    // Not checkable: the review says so, the id in full.
    *b.check.borrow_mut() = ModelCheck::Unchecked("the gateway answered HTTP 503: down".into());
    let mut w = Wizard::from_file(&b, given("fireworks/glm-5.3"), None);
    typed(&mut w, &b, "sk-SECRET");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Review, "{}", w.note);
    let review = w.review(&b);
    let line = review
        .iter()
        .find(|l| l.contains("NOT CHECKED"))
        .unwrap_or_else(|| panic!("{review:?}"));
    assert!(
        line.contains("fireworks/glm-5.3") && line.contains("HTTP 503: down"),
        "{line}"
    );
    // Taken by the provider: no such line.
    *b.check.borrow_mut() = ModelCheck::Listed;
    let mut w = Wizard::from_file(&b, given("m-old"), None);
    typed(&mut w, &b, "sk-SECRET");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Review, "{}", w.note);
    assert!(!w.review(&b).iter().any(|l| l.contains("NOT CHECKED")));
}

/// #451: the key refused (not the model) stops the model step too, typed
/// or from an answers file, pointing to re-entering the key.
#[test]
fn a_refused_key_stops_the_model_step_and_points_to_the_key() {
    let mut b = fake();
    let a = gateway_agent(&mut b, "fireworks/glm-5.3");
    let mut w = to_failed_list(&b, &a);
    while w.list_choices()[w.cursor] != ListChoice::TypeId {
        press(&mut w, &b, KeyCode::Down);
    }
    enter(&mut w, &b);
    *b.check.borrow_mut() = ModelCheck::KeyRefused("HTTP 401: invalid virtual key".into());
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Model);
    assert!(
        w.note.contains("refused the key, not the model") && w.note.contains("re-enter the key"),
        "{}",
        w.note
    );
    // From an answers file: the same.
    let b = fake();
    *b.check.borrow_mut() = ModelCheck::KeyRefused("HTTP 401: invalid virtual key".into());
    let mut given = Answers::new("worker");
    given.provider = Some("gateway".into());
    given.model = Some("m-old".into());
    let mut w = Wizard::from_file(&b, given, None);
    typed(&mut w, &b, "sk-SECRET");
    enter(&mut w, &b);
    assert_eq!(w.screen, Screen::Model, "{}", w.note);
    assert!(w.note.contains("re-enter the key"), "{}", w.note);
}

/// #451: a model id that couldn't be checked stays said in the draft: a
/// resumed draft's review still says NOT CHECKED.
#[test]
fn a_resumed_draft_keeps_the_not_checked_line() {
    let mut b = fake();
    b.offer_drafts = true;
    let a = gateway_agent(&mut b, "fireworks/glm-5.3");
    let mut w = to_failed_list(&b, &a);
    while w.list_choices()[w.cursor] != ListChoice::TypeId {
        press(&mut w, &b, KeyCode::Down);
    }
    enter(&mut w, &b);
    *b.check.borrow_mut() = ModelCheck::Unchecked("the gateway answered HTTP 503: down".into());
    typed(&mut w, &b, "fireworks/glm-5.4");
    enter(&mut w, &b);
    assert_ne!(w.screen, Screen::Model, "{}", w.note);
    assert!(draft_text(&b, "worker").contains("uncheckedModel"));
    // Left, then resumed.
    let mut w = Wizard::new(&b, Some("worker"), Some(a));
    assert!(w.offer.is_some());
    press(&mut w, &b, KeyCode::Char('y'));
    assert_eq!(w.a.model.as_deref(), Some("fireworks/glm-5.4"));
    let review = w.review(&b);
    let line = review
        .iter()
        .find(|l| l.contains("NOT CHECKED"))
        .unwrap_or_else(|| panic!("{review:?}"));
    assert!(
        line.contains("fireworks/glm-5.4") && line.contains("HTTP 503: down"),
        "{line}"
    );
}
