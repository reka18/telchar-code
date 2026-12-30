//! What "always" saves for a path outside the project: exactly the
//! folders the question names, never the repository they are in (#488),
//! as Claude Code saves only what its prompt showed. Some cases started as
//! ports of OpenCode's `file-access-path.test.ts` and `tool-write.test.ts`,
//! which save the enclosing repository instead.

use serde_json::json;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use telchar_core::config::ToolOutputConfig;
use telchar_core::permission::{always_saves, Asker, Effect, Gate, Reply, Request, Rule};
use telchar_core::tool::{self, Access, Ctx};

struct Recorder(Mutex<Vec<Request>>, Reply);

impl Default for Recorder {
    fn default() -> Self {
        Recorder(Mutex::new(Vec::new()), Reply::Once(None))
    }
}

impl Asker for Recorder {
    fn ask(&self, req: &Request) -> Reply {
        self.0.lock().unwrap().push(req.clone());
        self.1.clone()
    }
}

struct Env {
    dir: tempfile::TempDir,
    gate: Gate,
    rec: Arc<Recorder>,
}

impl Env {
    fn new() -> Env {
        Env::answering(Reply::Once(None))
    }
    /// Every question answered `reply`.
    fn answering(reply: Reply) -> Env {
        let rec = Arc::new(Recorder(Mutex::new(Vec::new()), reply));
        Env {
            dir: tempfile::tempdir().unwrap(),
            gate: Gate::new(vec![Rule::new("read", "*", Effect::Allow)], rec.clone()),
            rec,
        }
    }
    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }
    async fn call(&self, name: &str, input: serde_json::Value) -> (String, bool) {
        tool::execute(&self.ctx(), name, &input).await
    }
    fn ctx(&self) -> Ctx<'_> {
        Ctx {
            cwd: self.root(),
            root: self.root(),
            gate: &self.gate,
            shell: "/bin/sh".into(),
            session_id: "test".into(),
            limits: ToolOutputConfig::default(),
            client: reqwest::Client::new(),
            jobs: None,
            websearch: None,
            format: None,
            lsp: None,
            progress: None,
        }
    }
    fn first(&self) -> Request {
        self.rec.0.lock().unwrap()[0].clone()
    }
    fn asked(&self) -> usize {
        self.rec.0.lock().unwrap().len()
    }
    /// Ask about `path` outside the project as the file tools do, without
    /// opening it.
    fn ask_file(&self, path: &std::path::Path) -> Result<(), String> {
        let ctx = self.ctx();
        let t = ctx.resolve(&path.display().to_string());
        ctx.authorize_external(&t, false, Access::Read)
    }
    /// The `external_directory` rules saved for this session.
    fn saved(&self) -> Vec<String> {
        self.gate
            .saved()
            .into_iter()
            .filter(|r| r.action == "external_directory")
            .map(|r| r.resource)
            .collect()
    }
}

// file-access-path.test.ts

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_inside_another_repository_saves_that_folder_not_the_repository() {
    let env = Env::new();
    let outside = tempfile::tempdir().unwrap();
    let outside = outside.path().canonicalize().unwrap();
    let src = outside.join("src");
    std::fs::create_dir(outside.join(".git")).unwrap();
    std::fs::create_dir(&src).unwrap();
    std::fs::write(src.join("a.txt"), "a\n").unwrap();
    let (out, err) = env
        .call(
            "glob",
            json!({"path": src.display().to_string(), "pattern": "*.txt"}),
        )
        .await;
    assert!(!err, "{out}");
    let req = env.first();
    assert_eq!(req.action, "external_directory");
    assert_eq!(req.resources, [format!("{}/*", src.display())]);
    // #488: before, the repository (`outside/*`).
    assert_eq!(req.save, [format!("{}/*", src.display())]);
    assert_eq!(always_saves(&req), [format!("{}/*", src.display())]);
}

// tool-write.test.ts

#[tokio::test(flavor = "multi_thread")]
async fn a_file_inside_another_repository_saves_the_folder_in_the_title() {
    let env = Env::new();
    let outside = tempfile::tempdir().unwrap();
    let outside = outside.path().canonicalize().unwrap();
    let repo = outside.join("repo");
    let nested = repo.join("packages").join("app");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(&nested).unwrap();
    let target = nested.join("external.txt");
    let (out, err) = env
        .call(
            "write",
            json!({"path": target.display().to_string(), "content": "external"}),
        )
        .await;
    assert!(!err, "{out}");
    let req = env.first();
    assert_eq!(req.action, "external_directory");
    // Telchar names the file; OpenCode its folder.
    assert_eq!(req.resources, [target.display().to_string()]);
    assert_eq!(
        req.title,
        format!("Access outside the project: {}", nested.display())
    );
    // #488: before, the repository (`repo/*`).
    assert_eq!(req.save, [format!("{}/*", nested.display())]);
    assert_eq!(always_saves(&req), [format!("{}/*", nested.display())]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_external_folder_outside_any_repository_saves_itself() {
    let env = Env::new();
    let outside = tempfile::tempdir().unwrap();
    let outside = outside.path().canonicalize().unwrap();
    let target = outside.join("x.txt");
    let (out, err) = env
        .call(
            "write",
            json!({"path": target.display().to_string(), "content": "x"}),
        )
        .await;
    assert!(!err, "{out}");
    assert_eq!(env.first().save, [format!("{}/*", outside.display())]);
}

/// #488 end to end: "always" to a file in a repository's subfolder keeps
/// that subfolder only. Another file there isn't asked about; a sibling
/// folder and the repository's root are.
#[tokio::test(flavor = "multi_thread")]
async fn always_covers_the_named_folder_and_a_sibling_still_asks() {
    let env = Env::answering(Reply::Always(None));
    let outside = tempfile::tempdir().unwrap();
    let repo = outside.path().canonicalize().unwrap();
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let (cargo, sibling) = (repo.join("cargo"), repo.join("cargo-other"));
    std::fs::create_dir_all(cargo.join("registry")).unwrap();
    std::fs::create_dir_all(&sibling).unwrap();
    env.ask_file(&cargo.join("config.toml")).unwrap();
    assert_eq!(env.saved(), [format!("{}/*", cargo.display())]);
    // Covered: the same folder, and below it.
    env.ask_file(&cargo.join("credentials.toml")).unwrap();
    env.ask_file(&cargo.join("registry/index")).unwrap();
    assert_eq!(env.asked(), 1);
    // Not covered: a sibling whose name starts the same, and the root.
    env.ask_file(&sibling.join("x")).unwrap();
    assert_eq!(env.asked(), 2);
    env.ask_file(&repo.join("README.md")).unwrap();
    assert_eq!(env.asked(), 3);
}

/// "For this session" saves the same folders as "always" (#488).
#[tokio::test(flavor = "multi_thread")]
async fn for_this_session_covers_the_named_folder_only() {
    let env = Env::answering(Reply::Session(None));
    let outside = tempfile::tempdir().unwrap();
    let repo = outside.path().canonicalize().unwrap();
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(repo.join("a")).unwrap();
    std::fs::create_dir_all(repo.join("b")).unwrap();
    env.ask_file(&repo.join("a/f")).unwrap();
    assert_eq!(env.saved(), [format!("{}/*", repo.join("a").display())]);
    env.ask_file(&repo.join("b/f")).unwrap();
    assert_eq!(env.asked(), 2);
}

/// Several folders in one question, in two repositories: "always" saves
/// each folder named, and nothing above them.
#[tokio::test(flavor = "multi_thread")]
async fn several_folders_in_one_question_save_each_folder() {
    let env = Env::answering(Reply::Always(None));
    let outside = tempfile::tempdir().unwrap();
    let base = outside.path().canonicalize().unwrap();
    let (one, two) = (base.join("one"), base.join("two"));
    for r in [&one, &two] {
        std::fs::create_dir_all(r.join(".git")).unwrap();
        std::fs::create_dir_all(r.join("src")).unwrap();
    }
    let dirs = [one.join("src"), two.join("src")];
    env.ctx()
        .authorize_external_dirs(&dirs, Access::Read)
        .unwrap();
    let want: Vec<String> = dirs.iter().map(|d| format!("{}/*", d.display())).collect();
    assert_eq!(env.first().save, want);
    assert_eq!(env.first().resources, want);
    assert_eq!(env.saved(), want);
    env.ask_file(&one.join("Cargo.toml")).unwrap();
    env.ask_file(&two.join("Cargo.toml")).unwrap();
    assert_eq!(env.asked(), 3);
}

/// The narrowing that was there stays: a file directly in `/tmp` (a folder
/// other users can write to) or in the home folder saves only the file,
/// even when the home folder is a repository.
#[tokio::test(flavor = "multi_thread")]
async fn a_shared_or_home_folder_still_saves_only_the_file() {
    let env = Env::new();
    // Nothing here is opened or written: only asked about.
    let tmp_file = std::path::Path::new("/tmp").join("telchar-488-never-written.txt");
    env.ask_file(&tmp_file).unwrap();
    let req = env.first();
    let real_tmp = std::path::Path::new("/tmp").canonicalize().unwrap();
    let file = real_tmp.join("telchar-488-never-written.txt");
    // The file, by each name it was asked under (`/private/tmp` on macOS);
    // never a folder.
    let saves = always_saves(&req);
    assert!(saves.contains(&file.display().to_string()), "{saves:?}");
    assert!(
        saves
            .iter()
            .all(|s| s.ends_with("telchar-488-never-written.txt")),
        "{saves:?}"
    );
    // The home folder, and `/`, as a question would name them.
    let home = dirs::home_dir().unwrap();
    for (dir, file) in [
        (home.clone(), home.join(".zshrc")),
        (
            std::path::PathBuf::from("/"),
            std::path::PathBuf::from("/etc-x"),
        ),
    ] {
        let req = Request {
            action: "external_directory".into(),
            resources: vec![file.display().to_string()],
            save: vec![format!(
                "{}/*",
                dir.display().to_string().trim_end_matches('/')
            )],
            title: String::new(),
            access: Some(Access::Read),
        };
        assert_eq!(always_saves(&req), [file.display().to_string()], "{dir:?}");
    }
}

/// A rule saved before #488 for a whole repository (`<repo>/*`) keeps
/// covering every folder in it.
#[tokio::test(flavor = "multi_thread")]
async fn a_repository_rule_saved_before_keeps_working() {
    let d = tempfile::tempdir().unwrap();
    let book =
        Arc::new(telchar_core::approvals::Book::open(&d.path().join("sessions.db")).unwrap());
    let mut env = Env::new();
    let outside = tempfile::tempdir().unwrap();
    let repo = outside.path().canonicalize().unwrap();
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(repo.join("a/b")).unwrap();
    let key = telchar_core::approvals::project_key(&env.root());
    book.add(
        &key,
        "external_directory",
        &[format!("{}/*", repo.display())],
    )
    .unwrap();
    env.gate.set_durable(book, key);
    env.ask_file(&repo.join("a/b/f")).unwrap();
    env.ask_file(&repo.join("x")).unwrap();
    assert_eq!(env.asked(), 0);
}

/// A file reached through a symlinked folder: "always" saves the real
/// folder and the link's, and the title names both, so it names
/// everything an answer saves.
#[tokio::test(flavor = "multi_thread")]
async fn through_a_symlinked_folder_the_title_names_every_folder_saved() {
    let env = Env::new();
    let outside = tempfile::tempdir().unwrap();
    let base = outside.path().canonicalize().unwrap();
    let (real, link) = (base.join("real"), base.join("link"));
    std::fs::create_dir_all(&real).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    env.ask_file(&link.join("f.txt")).unwrap();
    let req = env.first();
    let saved = [
        format!("{}/*", real.display()),
        format!("{}/*", link.display()),
    ];
    assert_eq!(always_saves(&req), saved);
    assert_eq!(
        req.title,
        format!(
            "Access outside the project: {}, {}",
            real.display(),
            link.display()
        )
    );
}
