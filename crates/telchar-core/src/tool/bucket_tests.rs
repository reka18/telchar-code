//! The sessions' shared folders (D105) through Telchar's own tools: a
//! session's agent reads its own shared files without being asked and
//! can't write there; another session's agent is refused them by every
//! tool (read, glob, grep, write, edit, patch and the shell), even with
//! rules allowing everything and every ask approved. Everything is in temp
//! folders standing in for the buckets' folder.

use super::testing::{Env, Recorder};
use super::*;
use crate::permission::{Access, Effect, Fixed, Reply, Rule};
use serde_json::json;
use std::sync::Arc;

struct World {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("data/sessions");
    for id in ["ses_a", "ses_b"] {
        let d = root.join(id).join("shared");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("report.pdf"), format!("%PDF- of {id}")).unwrap();
        std::fs::write(root.join(id).join("bucket.json"), "{\"last_used\": 1}").unwrap();
    }
    World { _dir: dir, root }
}

/// `gate` as session `own`'s, with the world's buckets.
fn as_session(gate: &mut crate::permission::Gate, w: &World, own: &str) {
    gate.set_bucket(own);
    gate.set_protected(&crate::session_bucket::protected_entries(&w.root));
    gate.set_private(&crate::session_bucket::private_entries(&w.root, Some(own)));
}

/// Rules allowing everything, every ask approved "always".
fn permissive(w: &World, own: &str) -> Env {
    let rules = vec![
        Rule::new("*", "*", Effect::Allow),
        Rule::new("external_directory", "*", Effect::Allow),
        Rule::new("read", &format!("{}/*", w.root.display()), Effect::Allow),
    ];
    let mut env = Env::recording(rules).0;
    env.gate = crate::permission::Gate::new(
        env.gate.configured().to_vec(),
        Arc::new(Fixed(Reply::Always(None))),
    );
    as_session(&mut env.gate, w, own);
    env
}

/// The usual rules: reaching outside the project asks.
fn asking(w: &World, own: &str) -> (Env, Arc<Recorder>) {
    let (mut env, rec) = Env::recording(crate::permission::base_rules());
    as_session(&mut env.gate, w, own);
    (env, rec)
}

fn s(p: &Path) -> String {
    p.display().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn another_sessions_shared_files_are_refused_to_every_tool_even_when_allowed() {
    let w = world();
    let env = permissive(&w, "ses_a");
    let ctx = env.ctx();
    let theirs = w.root.join("ses_b/shared/report.pdf");
    for (tool, input) in [
        (Tool::Read, json!({"path": s(&theirs)})),
        (Tool::Read, json!({"path": s(&w.root.join("ses_b/shared"))})),
        (Tool::Read, json!({"path": s(&w.root)})),
        // The own bucket outside its shared folder.
        (
            Tool::Read,
            json!({"path": s(&w.root.join("ses_a/bucket.json"))}),
        ),
        (
            Tool::Glob,
            json!({"pattern": "*", "path": s(&w.root.join("ses_b/shared"))}),
        ),
        (
            Tool::Grep,
            json!({"pattern": "PDF", "path": s(&w.root.join("ses_b"))}),
        ),
        (Tool::Write, json!({"path": s(&theirs), "content": "pwned"})),
        (
            Tool::Edit,
            json!({"path": s(&theirs), "oldString": "PDF", "newString": "pwned"}),
        ),
        (
            Tool::Patch,
            json!({"patchText": format!("*** Begin Patch\n*** Delete File: {}\n*** End Patch", s(&theirs))}),
        ),
    ] {
        let name = tool.name();
        let e = tool.run(&ctx, &input).await.err();
        assert!(e.is_some(), "{name} {input}");
    }
    let e = Tool::Read
        .run(&ctx, &json!({"path": s(&theirs)}))
        .await
        .unwrap_err();
    assert!(e.contains("another Telchar session"), "{e}");
    assert_eq!(
        std::fs::read_to_string(&theirs).unwrap(),
        "%PDF- of ses_b",
        "untouched"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_own_shared_folder_is_read_without_asking_and_never_written() {
    let w = world();
    let (env, rec) = asking(&w, "ses_a");
    let ctx = env.ctx();
    let mine = w.root.join("ses_a/shared/report.pdf");
    let notes = w.root.join("ses_a/shared/notes.txt");
    std::fs::write(&notes, "the notes").unwrap();
    let out = Tool::Read
        .run(&ctx, &json!({"path": s(&notes)}))
        .await
        .unwrap();
    assert!(out.content.contains("the notes"), "{}", out.content);
    Tool::Read
        .run(&ctx, &json!({"path": s(&mine)}))
        .await
        .unwrap();
    let out = Tool::Glob
        .run(
            &ctx,
            &json!({"pattern": "*.pdf", "path": s(&w.root.join("ses_a/shared"))}),
        )
        .await
        .unwrap();
    assert!(out.content.contains("report.pdf"), "{}", out.content);
    assert!(
        rec.actions().is_empty(),
        "nothing asked: {:?}",
        rec.requests()
    );
    // Writing there stays refused, whatever is approved.
    let env = permissive(&w, "ses_a");
    let ctx = env.ctx();
    for (tool, input) in [
        (Tool::Write, json!({"path": s(&mine), "content": "changed"})),
        (
            Tool::Write,
            json!({"path": s(&w.root.join("ses_a/shared/new.txt")), "content": "x"}),
        ),
        (
            Tool::Edit,
            json!({"path": s(&mine), "oldString": "PDF", "newString": "changed"}),
        ),
    ] {
        let e = tool.run(&ctx, &input).await.unwrap_err();
        assert!(e.contains("protected"), "{e}");
    }
    assert_eq!(std::fs::read_to_string(&mine).unwrap(), "%PDF- of ses_a");
    assert!(!w.root.join("ses_a/shared/new.txt").exists());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_symlink_never_reaches_another_sessions_files() {
    let w = world();
    let env = permissive(&w, "ses_a");
    // In the project.
    std::os::unix::fs::symlink(w.root.join("ses_b/shared"), env.root().join("b")).unwrap();
    let e = Tool::Read
        .run(&env.ctx(), &json!({"path": "b/report.pdf"}))
        .await
        .unwrap_err();
    assert!(e.contains("another Telchar session"), "{e}");
    // In the own shared folder, leading out of it.
    let sneaky = w.root.join("ses_a/shared/sneaky.pdf");
    std::os::unix::fs::symlink(w.root.join("ses_b/shared/report.pdf"), &sneaky).unwrap();
    let e = Tool::Read
        .run(&env.ctx(), &json!({"path": s(&sneaky)}))
        .await
        .unwrap_err();
    assert!(e.contains("another Telchar session"), "{e}");
}

#[tokio::test(flavor = "multi_thread")]
async fn shell_commands_reading_another_sessions_files_are_refused() {
    let w = world();
    let env = permissive(&w, "ses_a");
    let ctx = env.ctx();
    let theirs = s(&w.root.join("ses_b/shared/report.pdf"));
    for cmd in [
        format!("cat {theirs}"),
        format!("cp {theirs} ./x.pdf"),
        format!("ls {}", s(&w.root)),
        format!("head -c 3 {}", s(&w.root.join("ses_a/bucket.json"))),
    ] {
        let r = Tool::Shell.run(&ctx, &json!({"command": cmd})).await;
        let e = r.err().unwrap_or_default();
        assert!(e.contains("another Telchar session"), "{cmd}: {e}");
    }
    assert!(!env.root().join("x.pdf").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn shell_commands_read_the_own_shared_folder_and_never_write_it() {
    let w = world();
    let (env, rec) = asking(&w, "ses_a");
    let mine = s(&w.root.join("ses_a/shared/report.pdf"));
    let ok = Tool::Shell
        .run(&env.ctx(), &json!({"command": format!("cat {mine}")}))
        .await;
    if let Ok(out) = &ok {
        assert!(out.content.contains("%PDF- of ses_a"), "{}", out.content);
    }
    assert!(
        !rec.actions().iter().any(|a| a == "external_directory"),
        "reading it asks nothing: {:?}",
        rec.requests()
    );
    let env = permissive(&w, "ses_a");
    for cmd in [
        format!("echo x > {mine}"),
        format!("cp /etc/hosts {}", s(&w.root.join("ses_a/shared/hosts"))),
        format!("rm {mine}"),
    ] {
        let r = Tool::Shell.run(&env.ctx(), &json!({"command": cmd})).await;
        assert!(r.is_err(), "{cmd}: {:?}", r.map(|o| o.content));
    }
    assert_eq!(std::fs::read_to_string(&mine).unwrap(), "%PDF- of ses_a");
}

#[test]
fn the_gate_judges_each_name_a_request_gives() {
    let w = world();
    let env = permissive(&w, "ses_a");
    let req = |action: &str, res: &str, access| crate::permission::Request {
        action: action.into(),
        resources: vec![res.into()],
        save: vec![],
        title: "x".into(),
        access,
    };
    let own = s(&w.root.join("ses_a/shared"));
    let theirs = s(&w.root.join("ses_b/shared"));
    env.gate
        .assert(&req(
            "external_directory",
            &format!("{own}/*"),
            Some(Access::Read),
        ))
        .unwrap();
    assert!(env
        .gate
        .assert(&req(
            "external_directory",
            &format!("{own}/*"),
            Some(Access::Write)
        ))
        .is_err());
    for action in ["read", "edit", "external_directory", "list", "lsp"] {
        assert!(
            env.gate
                .assert(&req(action, &format!("{theirs}/*"), None))
                .is_err(),
            "{action}"
        );
        assert!(!env.gate.allows(action, &[format!("{theirs}/report.pdf")]));
        assert!(env
            .gate
            .assert_not_denied(action, &[format!("{theirs}/report.pdf")])
            .is_err());
    }
    // A shell command's text is the shell check's business.
    env.gate
        .assert(&req("shell", &format!("cat {theirs}/report.pdf"), None))
        .unwrap();
    // A gate of no session reads no session's bucket.
    let mut none = crate::permission::Gate::new(
        vec![Rule::new("*", "*", Effect::Allow)],
        Arc::new(Fixed(Reply::Always(None))),
    );
    none.set_private(&crate::session_bucket::private_entries(&w.root, None));
    assert!(none
        .assert(&req("read", &format!("{own}/report.pdf"), None))
        .is_err());
}

// Bounded property test: random paths built from the world's pieces are
// never readable by session `ses_a` when they land in another session's
// bucket, and always readable (without asking) in its own shared folder.
#[test]
fn random_paths_never_open_another_sessions_bucket() {
    use rand::{Rng, SeedableRng};
    let w = world();
    let (env, rec) = asking(&w, "ses_a");
    let mut rng = rand::rngs::StdRng::seed_from_u64(1050);
    let pieces = [
        "..",
        ".",
        "ses_a",
        "ses_b",
        "shared",
        "report.pdf",
        "bucket.json",
        "x",
    ];
    for _ in 0..2000 {
        let mut p = w.root.clone();
        for _ in 0..rng.gen_range(0..6) {
            p.push(pieces[rng.gen_range(0..pieces.len())]);
        }
        let landed = telchar_ai::claude_agent::guard::real(&normalize(&p));
        let r = env.gate.allows("read", &[s(&p)]);
        if landed.starts_with(w.root.join("ses_b"))
            || (landed.starts_with(&w.root) && !landed.starts_with(w.root.join("ses_a/shared")))
        {
            assert!(!r, "{}", p.display());
        }
        if landed.starts_with(w.root.join("ses_a/shared")) && normalize(&p).starts_with(&w.root) {
            assert!(r, "{}", p.display());
        }
    }
    assert!(rec.actions().is_empty());
}

/// Review (PR #194): globs and searches from a parent folder reached
/// another session's bucket. A shell glob that could match inside the
/// buckets' folder but outside the own bucket is refused, `cd` followed;
/// grep and glob from a parent folder skip other sessions' buckets and
/// still find the own shared files.
#[tokio::test(flavor = "multi_thread")]
async fn globs_and_searches_from_a_parent_never_reach_another_sessions_bucket() {
    let w = world();
    let env = permissive(&w, "ses_a");
    let ctx = env.ctx();
    let data = w.root.parent().unwrap().to_path_buf();
    let sess = s(&data.join("sess"));
    for cmd in [
        format!("cat {sess}*/ses_b/shared/*"),
        format!("cat {}/*/shared/*", s(&w.root)),
        format!("cat {}/ses_?/shared/report.pdf", s(&w.root)),
        format!("cat {}/ses_[ab]/shared/report.pdf", s(&w.root)),
        format!("cd {} && cat */*/shared/*", s(&data)),
        format!("cd {} && cat */shared/*", s(&w.root)),
        format!("cd {} && cd sessions && cat ses_*/shared/*", s(&data)),
        format!("cat {}/ses_a/*", s(&w.root)),
    ] {
        let r = Tool::Shell.run(&ctx, &json!({"command": cmd})).await;
        let e = r.err().unwrap_or_default();
        assert!(e.contains("another Telchar session"), "{cmd}: {e}");
    }
    // The own shared folder, by a glob.
    let (env2, _) = asking(&w, "ses_a");
    let own = format!("cat {}/ses_a/shared/*", s(&w.root));
    let r = Tool::Shell.run(&env2.ctx(), &json!({"command": own})).await;
    if let Err(e) = &r {
        assert!(!e.contains("another Telchar session"), "{e}");
    }
    let r = Tool::Shell
        .run(
            &env2.ctx(),
            &json!({"command": format!("cd {} && cat *.pdf", s(&w.root.join("ses_a/shared")))}),
        )
        .await;
    if let Err(e) = &r {
        assert!(!e.contains("another Telchar session"), "{e}");
    }

    // Telchar's grep and glob from the data folder: only the own files.
    let out = Tool::Grep
        .run(&ctx, &json!({"pattern": "PDF", "path": s(&data)}))
        .await
        .unwrap()
        .content;
    assert!(out.contains("ses_a/shared/report.pdf"), "{out}");
    assert!(!out.contains("ses_b"), "{out}");
    let out = Tool::Glob
        .run(&ctx, &json!({"pattern": "**/*", "path": s(&data)}))
        .await
        .unwrap()
        .content;
    assert!(out.contains("ses_a/shared/report.pdf"), "{out}");
    assert!(!out.contains("ses_b"), "{out}");
    assert!(!out.contains("bucket.json"), "{out}");
    let out = Tool::Glob
        .run(&ctx, &json!({"pattern": "*/shared/*", "path": s(&w.root)}))
        .await
        .map(|o| o.content)
        .unwrap_or_else(|e| e);
    assert!(!out.contains("ses_b"), "{out}");
}

/// A session's artifacts' versions (D106) as its shared files are: its own
/// agent reads them without asking and never writes them; another
/// session's agent is refused them by every tool and the shell, whatever
/// the rules allow.
#[tokio::test(flavor = "multi_thread")]
async fn artifacts_are_read_by_their_own_session_only_and_never_written() {
    let w = world();
    for id in ["ses_a", "ses_b"] {
        let d = w.root.join(id).join("artifacts/a_00000001");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("1"), format!("# report of {id}")).unwrap();
    }
    let mine = w.root.join("ses_a/artifacts/a_00000001/1");
    let theirs = w.root.join("ses_b/artifacts/a_00000001/1");
    let (env, rec) = asking(&w, "ses_a");
    let ctx = env.ctx();
    let out = Tool::Read
        .run(&ctx, &json!({"path": s(&mine)}))
        .await
        .unwrap();
    assert!(out.content.contains("report of ses_a"), "{}", out.content);
    assert!(
        rec.actions().is_empty(),
        "nothing asked: {:?}",
        rec.requests()
    );
    let env = permissive(&w, "ses_a");
    let ctx = env.ctx();
    for (tool, input) in [
        (Tool::Read, json!({"path": s(&theirs)})),
        (
            Tool::Glob,
            json!({"pattern": "*", "path": s(&w.root.join("ses_b/artifacts"))}),
        ),
        (
            Tool::Grep,
            json!({"pattern": "report", "path": s(&w.root.join("ses_b/artifacts"))}),
        ),
        (Tool::Write, json!({"path": s(&mine), "content": "changed"})),
        (
            Tool::Edit,
            json!({"path": s(&mine), "oldString": "report", "newString": "pwned"}),
        ),
        (Tool::Write, json!({"path": s(&theirs), "content": "pwned"})),
    ] {
        let name = tool.name();
        assert!(tool.run(&ctx, &input).await.is_err(), "{name} {input}");
    }
    let r = Tool::Shell
        .run(&ctx, &json!({"command": format!("cat {}", s(&theirs))}))
        .await;
    assert!(
        r.as_ref()
            .err()
            .is_some_and(|e| e.contains("another Telchar session"))
            || r.as_ref()
                .is_ok_and(|o| !o.content.contains("report of ses_b")),
        "{r:?}"
    );
    assert_eq!(std::fs::read_to_string(&mine).unwrap(), "# report of ses_a");
    assert_eq!(
        std::fs::read_to_string(&theirs).unwrap(),
        "# report of ses_b"
    );
    // A glob from the own bucket's parent finds the own artifact and skips
    // the other session's.
    let out = Tool::Grep
        .run(
            &ctx,
            &json!({"pattern": "report of", "path": s(&w.root.join("ses_a"))}),
        )
        .await;
    if let Ok(o) = out {
        assert!(!o.content.contains("ses_b"), "{}", o.content);
    }
}

/// D106: the terminal's copies for the system's viewer sit in the buckets'
/// folder (`.viewer/`), so every tool and the shell are refused them,
/// the own session's included, even with rules allowing everything and
/// every ask approved: no agent can write or swap a copy before it's
/// opened, nor read it.
#[tokio::test(flavor = "multi_thread")]
async fn the_viewer_copies_are_refused_to_every_tool_and_the_shell() {
    let w = world();
    let b = crate::session_bucket::Buckets::new(&w.root);
    let folder = b.make_viewer_folder("ses_a", "a_00000001").unwrap();
    let copy = folder.join("page.html");
    std::fs::write(&copy, "<h1>copy</h1>").unwrap();
    let env = permissive(&w, "ses_a");
    let ctx = env.ctx();
    let viewer = b.viewer_root();
    for (tool, input) in [
        (Tool::Read, json!({"path": s(&copy)})),
        (Tool::Glob, json!({"pattern": "*", "path": s(&viewer)})),
        (Tool::Grep, json!({"pattern": "copy", "path": s(&viewer)})),
        (Tool::Write, json!({"path": s(&copy), "content": "pwned"})),
        (
            Tool::Write,
            json!({"path": s(&folder.join("x.terminal")), "content": "pwned"}),
        ),
        (
            Tool::Edit,
            json!({"path": s(&copy), "oldString": "copy", "newString": "pwned"}),
        ),
        (
            Tool::Patch,
            json!({"patchText": format!("*** Begin Patch\n*** Delete File: {}\n*** End Patch", s(&copy))}),
        ),
    ] {
        let name = tool.name();
        assert!(tool.run(&ctx, &input).await.is_err(), "{name} {input}");
    }
    for cmd in [
        format!("cat {}", s(&copy)),
        format!("echo pwned > {}", s(&copy)),
        format!("rm -rf {}", s(&folder)),
        format!("ln -sf /etc/hosts {}", s(&copy)),
    ] {
        let r = Tool::Shell.run(&ctx, &json!({"command": cmd})).await;
        assert!(r.is_err(), "{cmd}: {r:?}");
    }
    assert_eq!(std::fs::read_to_string(&copy).unwrap(), "<h1>copy</h1>");
    // The D96 hook's guard is built from the same entries.
    let g = telchar_ai::claude_agent::guard::Guard::new(
        &[
            crate::session_bucket::protected_entries(&w.root),
            crate::session_bucket::private_entries(&w.root, Some("ses_a")),
        ]
        .concat(),
        None,
    );
    assert!(g.protects(&copy).is_some());
    assert!(g.reads_private(&copy).is_some());
    assert!(g
        .check_command(&format!("cat {}", s(&copy)), &w.root)
        .is_some());
}
