//! A person's "for this session" for a request "always" would save no
//! rule for (#453): the identical request, as written, isn't asked again
//! while the session runs, wherever the answer came from (the terminal, a
//! phone, `telchar run`). Only a request its asking site marked
//! ([`exact_session_grant`]) is ever granted so.

use super::*;
use std::sync::Arc;

/// Records each request asked and whether, asked, it offered "for this
/// session" as written; answers with `reply`.
struct Person {
    asked: Mutex<Vec<(Request, bool)>>,
    reply: Reply,
}

impl Person {
    fn answering(reply: Reply) -> Arc<Person> {
        Arc::new(Person {
            asked: Mutex::default(),
            reply,
        })
    }

    fn take(&self) -> Vec<(Request, bool)> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }
}

impl Asker for Person {
    fn ask(&self, req: &Request) -> Reply {
        let offered = crate::relayed::grants::offers_itself(req);
        self.asked.lock().unwrap().push((req.clone(), offered));
        self.reply.clone()
    }
}

/// An `external_directory` ask about a command whose folder is only known
/// when it runs: "always" saves nothing for it.
fn unknown_folder(cmd: &str, access: Access) -> Request {
    Request {
        action: "external_directory".into(),
        resources: vec![cmd.into()],
        save: vec![],
        title: format!("$ {cmd}"),
        access: Some(access),
    }
}

/// `req` asserted on a thread whose asking site marked it (`marked`) as
/// fully decided by its text, as the shell marks a literal command.
fn assert_marked(g: &Gate, req: &Request, marked: bool) -> Result<(), Denied> {
    let _mark = exact_session_grant(marked);
    g.assert(req)
}

const CMD: &str = "HOME=/w CDPATH=/w cd sub && make docs";

#[test]
fn a_session_answer_allows_the_identical_marked_request_for_the_session() {
    let person = Person::answering(Reply::Session(None));
    let g = Gate::new(vec![], person.clone());
    let req = unknown_folder(CMD, Access::Write);
    assert!(always_saves(&req).is_empty());
    assert_marked(&g, &req, true).unwrap();
    assert_marked(&g, &req, true).unwrap();
    let asked = person.take();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(asked[0].1, "the prompt offered it");
    // Narrower access is covered too; nothing was saved as a rule.
    assert_marked(&g, &unknown_folder(CMD, Access::Read), true).unwrap();
    assert!(person.take().is_empty());
    assert!(g.saved().is_empty(), "{:?}", g.saved());
    // A different command is asked.
    let other = unknown_folder(&CMD.replace("docs", "all"), Access::Write);
    assert_marked(&g, &other, true).unwrap();
    assert_eq!(person.take().len(), 1);
    // The identical text, unmarked (its asking site can't vouch for it):
    // asked, and not offered.
    assert_marked(&g, &req, false).unwrap();
    let asked = person.take();
    assert_eq!(asked.len(), 1);
    assert!(!asked[0].1);
}

#[test]
fn a_read_grant_does_not_cover_a_write() {
    let person = Person::answering(Reply::Session(None));
    let g = Gate::new(vec![], person.clone());
    assert_marked(&g, &unknown_folder(CMD, Access::Read), true).unwrap();
    assert_marked(&g, &unknown_folder(CMD, Access::Write), true).unwrap();
    assert_eq!(person.take().len(), 2);
}

#[test]
fn the_grant_lasts_only_while_the_session_runs() {
    let person = Person::answering(Reply::Session(None));
    let req = unknown_folder(CMD, Access::Write);
    let first = Gate::new(vec![], person.clone());
    assert_marked(&first, &req, true).unwrap();
    assert_eq!(person.take().len(), 1);
    // The session reloaded (an interrupt, an agent switch): it holds.
    let mut reloaded = Gate::new(vec![], person.clone());
    reloaded.share_approvals(first.approvals());
    assert_marked(&reloaded, &req, true).unwrap();
    assert!(person.take().is_empty());
    // A subagent's gate (a clone) shares it.
    assert_marked(&first.clone(), &req, true).unwrap();
    assert!(person.take().is_empty());
    // Restarted: nothing was saved, so it is asked again.
    let restarted = Gate::new(vec![], person.clone());
    assert_marked(&restarted, &req, true).unwrap();
    assert_eq!(person.take().len(), 1);
}

#[test]
fn approvals_kept_before_a_reload_are_kept_after_it() {
    // The reloaded session's own grant, given before it shared the
    // earlier one's approvals, is kept too.
    let person = Person::answering(Reply::Session(None));
    let req = unknown_folder(CMD, Access::Write);
    let kept = Approvals::default();
    let mut g = Gate::new(vec![], person.clone());
    assert_marked(&g, &req, true).unwrap();
    g.share_approvals(kept.clone());
    let mut again = Gate::new(vec![], person.clone());
    again.share_approvals(kept);
    assert_marked(&again, &req, true).unwrap();
    assert_eq!(person.take().len(), 1);
}

#[test]
fn once_grants_nothing() {
    let person = Person::answering(Reply::Once(None));
    let g = Gate::new(vec![], person.clone());
    let req = unknown_folder(CMD, Access::Write);
    assert_marked(&g, &req, true).unwrap();
    assert_marked(&g, &req, true).unwrap();
    assert_eq!(person.take().len(), 2);
}

/// `telchar run`'s "a" (always) on a request "always" saves nothing for:
/// it does what "for this session" does, and saves no rule.
#[test]
fn always_with_nothing_to_save_allows_it_as_written_for_the_session() {
    let person = Person::answering(Reply::Always(None));
    let g = Gate::new(vec![], person.clone());
    let req = unknown_folder(CMD, Access::Write);
    assert_marked(&g, &req, true).unwrap();
    assert_marked(&g, &req, true).unwrap();
    assert_eq!(person.take().len(), 1);
    assert!(g.saved().is_empty());
    assert_eq!(
        {
            let _m = exact_session_grant(true);
            always_summary(&req)
        },
        "always: saves nothing, but this exact request is not asked again this session"
    );
    assert_eq!(always_summary(&req), "always: saves nothing (same as once)");
}

/// A request a secret's guard covers keeps nothing, and its prompt
/// doesn't offer it.
#[test]
fn a_guarded_request_is_never_allowed_as_written() {
    let person = Person::answering(Reply::Session(None));
    let g = Gate::new(secret_guards(), person.clone());
    let req = Request {
        action: "read".into(),
        resources: vec!["/w/.env".into()],
        save: vec![],
        title: "Read /w/.env".into(),
        access: None,
    };
    assert!(g.guarded(&req.action, &req.resources));
    assert_marked(&g, &req, true).unwrap();
    assert_marked(&g, &req, true).unwrap();
    let asked = person.take();
    assert_eq!(asked.len(), 2);
    assert!(asked.iter().all(|(_, offered)| !offered), "{asked:?}");
}

/// Only a person may approve `telchar headless sign`, the step limit ask
/// is answered each time, and a prompt Claude Code relays goes by its own
/// suggestions: none is allowed as written, even marked.
#[test]
fn excluded_asks_are_never_allowed_as_written() {
    let person = Person::answering(Reply::Session(None));
    let g = Gate::new(vec![], person.clone());
    let sign = Request {
        action: "shell".into(),
        resources: vec!["telchar headless sign abc".into()],
        save: vec![],
        title: "$ telchar headless sign abc".into(),
        access: None,
    };
    assert!(person_only(&sign.action, &sign.resources));
    for _ in 0..2 {
        assert_marked(&g, &sign, true).unwrap();
    }
    let asked = person.take();
    assert_eq!(asked.len(), 2);
    assert!(asked.iter().all(|(_, offered)| !offered));
    let req = unknown_folder(CMD, Access::Write);
    for _ in 0..2 {
        let _limit = asking_step_limit();
        assert_marked(&g, &req, true).unwrap();
    }
    assert_eq!(person.take().len(), 2);
    for _ in 0..2 {
        let _relay = relaying();
        let _mark = exact_session_grant(true);
        assert!(!crate::relayed::grants::offers_itself(&req));
        g.ask_user(&req);
        assert!(!g.allowed_as_written(&req));
    }
}

/// What a phone is offered for it: Yes, "for this session" for the
/// request itself (answered "session"), and No; unmarked, Yes and No.
#[test]
fn a_phone_is_offered_it_for_a_marked_request_only() {
    let req = unknown_folder(CMD, Access::Write);
    let label = format!("Yes, for this session: external_directory: {CMD}");
    for peer in [false, true] {
        let marked = {
            let _m = exact_session_grant(true);
            phone_options(&req, false, peer, false)
        };
        assert_eq!(
            marked,
            [
                ("Yes".to_string(), "once"),
                (label.clone(), "session"),
                ("No".to_string(), "reject")
            ],
            "peer {peer}"
        );
        assert_eq!(
            phone_options(&req, false, peer, false),
            [("Yes".to_string(), "once"), ("No".to_string(), "reject")]
        );
    }
    // A relayed prompt goes by Claude Code's suggestions only.
    let _relay = relaying();
    let _m = exact_session_grant(true);
    assert_eq!(phone_options(&req, true, false, false).len(), 2);
}

/// Folders a grant as written must never name: patterns "always" refused
/// to save (home, `/`, `/tmp`), and folder paths.
fn folders() -> Vec<String> {
    let home = dirs::home_dir().unwrap().display().to_string();
    vec![
        format!("{home}/*"),
        "/*".into(),
        "/tmp/*".into(),
        home.clone(),
        "/tmp".into(),
        "/tmp/".into(),
        "*".into(),
    ]
}

/// A folder (or folder pattern) is never offered nor kept as written,
/// even marked: not at the terminal ("for this session"), nor on a phone,
/// nor by `telchar run`'s "always".
#[test]
fn a_folder_is_never_allowed_as_written() {
    for reply in [Reply::Session(None), Reply::Always(None)] {
        for dir in folders() {
            let person = Person::answering(reply.clone());
            let g = Gate::new(vec![], person.clone());
            // Read: writing to the home folder is refused before any ask.
            let req = unknown_folder(&dir, Access::Read);
            assert_marked(&g, &req, true).unwrap();
            assert_marked(&g, &req, true).unwrap();
            let asked = person.take();
            assert_eq!(asked.len(), 2, "{dir} {reply:?}");
            assert!(asked.iter().all(|(_, offered)| !offered), "{dir}");
            let _m = exact_session_grant(true);
            assert_eq!(
                phone_options(&req, false, false, false).len(),
                2,
                "{dir}: Yes and No only"
            );
            assert!(!always_summary(&req).contains("exact request"), "{dir}");
        }
    }
}
