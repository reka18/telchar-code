//! A sender's grants "for this session" (#450): what they cover, for
//! whom, and what they never cover.

use super::*;

/// No secret's guard covers anything.
const OPEN: Guard<'static> = &|_, _| false;

/// The command from #450: assignments in front, a redirect and `$?`.
const CMD: &str = r#"HOME=/w/home PATH=/w/bin:/usr/bin GOTOOLCHAIN=local GOPATH=/w/go GOCACHE=/w/cache go tool mage docs impact 2>&1; echo "exit: $?""#;

/// The request a shell command whose folder is only known when it runs
/// makes: the command itself, nothing "always" could save.
fn unknown(cmd: &str, access: Access) -> Request {
    Request {
        action: "external_directory".into(),
        resources: vec![cmd.into()],
        save: Vec::new(),
        title: format!("$ {cmd} (changes to a directory only known when it runs)"),
        access: Some(access),
    }
}

fn shell(cmd: &str, save: &[&str]) -> Request {
    Request {
        action: "shell".into(),
        resources: vec![cmd.into()],
        save: save.iter().map(|s| s.to_string()).collect(),
        title: cmd.into(),
        access: None,
    }
}

/// #450: a request "always" saves nothing for, marked by its asking site
/// as fully decided by its text, is granted as itself: the identical
/// request from the same sender is covered, for as long as the grants
/// live; another sender's isn't.
#[test]
fn a_request_that_saves_nothing_is_granted_as_itself_for_its_sender() {
    let _exact = crate::permission::exact_session_grant(true);
    let g = Grants::new();
    let req = unknown(CMD, Access::Write);
    assert!(crate::permission::always_saves(&req).is_empty());
    assert!(!g.covers("coord@far-mac", &req, OPEN));
    g.grant("coord@far-mac", &req, None, OPEN);
    assert!(g.covers("coord@far-mac", &req, OPEN));
    // Asked again later, in another request: the same request, rebuilt.
    assert!(g.covers("coord@far-mac", &unknown(CMD, Access::Write), OPEN));
    assert!(!g.covers("other@far-mac", &req, OPEN));
    assert!(!g.covers("ses_other", &req, OPEN));
}

/// Granted as written, not as a pattern: another command, one differing
/// by a character, or a command that is the granted one's text with `*`
/// or `?` in it, isn't covered; nor is another action, or writing where
/// reading was granted. Writing covers reading.
#[test]
fn an_exact_grant_is_matched_as_written() {
    let _exact = crate::permission::exact_session_grant(true);
    let g = Grants::new();
    let star = "HOME=/w cd * && rm -rf ?";
    g.grant("a", &unknown(CMD, Access::Read), None, OPEN);
    g.grant("a", &unknown(star, Access::Write), None, OPEN);
    assert!(g.covers("a", &unknown(CMD, Access::Read), OPEN));
    assert!(!g.covers("a", &unknown(CMD, Access::Write), OPEN));
    assert!(!g.covers(
        "a",
        &unknown(&CMD.replace("impact", "impacts"), Access::Read),
        OPEN
    ));
    assert!(!g.covers("a", &unknown(&format!("{CMD} "), Access::Read), OPEN));
    assert!(g.covers("a", &unknown(star, Access::Read), OPEN));
    assert!(!g.covers(
        "a",
        &unknown("HOME=/w cd x && rm -rf y", Access::Write),
        OPEN
    ));
    let mut other = unknown(CMD, Access::Read);
    other.action = "edit".into();
    other.access = None;
    assert!(!g.covers("a", &other, OPEN));
}

/// A request with several resources is covered only when each is.
#[test]
fn every_resource_must_be_granted() {
    let _exact = crate::permission::exact_session_grant(true);
    let g = Grants::new();
    g.grant("a", &shell("make", &[]), None, OPEN);
    let mut two = shell("make", &[]);
    two.resources.push("make install".into());
    assert!(!g.covers("a", &two, OPEN));
    g.grant("a", &shell("make install", &[]), None, OPEN);
    assert!(g.covers("a", &two, OPEN));
    let mut none = shell("make", &[]);
    none.resources.clear();
    assert!(!g.covers("a", &none, OPEN));
}

/// The rules "always" would save still cover what they match, as before.
#[test]
fn the_rules_always_saves_cover_what_they_match() {
    let g = Grants::new();
    g.grant("a", &shell("git status", &["git status *"]), None, OPEN);
    assert!(g.covers("a", &shell("git status --short", &[]), OPEN));
    assert!(!g.covers("a", &shell("git push", &[]), OPEN));
}

/// The asks never granted as themselves, even marked: one only a person
/// may approve, the step limit ask, and a prompt Claude Code relays.
#[test]
fn some_asks_are_never_granted_as_themselves() {
    let _exact = crate::permission::exact_session_grant(true);
    let g = Grants::new();
    let sign = shell("telchar headless sign --all", &[]);
    assert!(!grants_itself(&sign));
    g.grant("a", &sign, None, OPEN);
    assert!(!g.covers("a", &sign, OPEN));
    let limit = crate::permission::step_limit_request(50);
    assert!(!grants_itself(&limit));
    g.grant("a", &limit, None, OPEN);
    assert!(!g.covers("a", &limit, OPEN));
    let mcp = shell("mcp__x__y", &[]);
    {
        let _relay = crate::permission::relaying();
        assert!(!grants_itself(&mcp));
        g.grant("a", &mcp, None, OPEN);
        assert!(!g.covers("a", &mcp, OPEN));
    }
    assert!(grants_itself(&mcp));
}

/// A grant whose answer was taken back (#238, #245) covers nothing.
#[test]
fn a_grant_taken_back_covers_nothing() {
    let _exact = crate::permission::exact_session_grant(true);
    let g = Grants::new();
    let race: Race<Reply> = Race::new(false);
    assert!(race.settle(Reply::Session(None), crate::race::Answerer::terminal()));
    let req = unknown(CMD, Access::Write);
    g.grant("a", &req, Some(&race), OPEN);
    assert!(g.covers("a", &req, OPEN));
    race.revoke(crate::race::Answerer::terminal());
    assert!(!g.covers("a", &req, OPEN));
}

/// Off by default: a request its asking site didn't mark (a dynamic shell
/// command, an automation, a watch event, a plugin's ask) is never
/// granted as itself, and keeps asking each time. One "session" on an
/// automation create covers no later create, whatever its title says.
#[test]
fn an_unmarked_request_is_never_granted_as_itself() {
    let g = Grants::new();
    let create = |title: &str| Request {
        action: crate::automation::TOOL.into(),
        resources: vec!["create".into()],
        save: Vec::new(),
        title: title.into(),
        access: None,
    };
    assert!(!grants_itself(&create("Every hour: say hi")));
    g.grant("a", &create("Every hour: say hi"), None, OPEN);
    assert!(!g.covers("a", &create("Every hour: say hi"), OPEN));
    assert!(!g.covers("a", &create("Every minute: delete the repo"), OPEN));
    let dynamic = unknown(r#"bash -c "$(cat step.sh)""#, Access::Write);
    g.grant("a", &dynamic, None, OPEN);
    assert!(!g.covers("a", &dynamic, OPEN));
    // Marked after the grant changes nothing: nothing was kept.
    let _exact = crate::permission::exact_session_grant(true);
    assert!(!g.covers("a", &dynamic, OPEN));
    assert!(!g.covers("a", &create("Every hour: say hi"), OPEN));
}

/// #453: a folder or folder pattern is never granted as written, marked
/// or not, for any sender: neither transport's grant can allow every
/// later command in home, `/` or `/tmp`.
#[test]
fn a_folder_is_never_granted_as_itself() {
    let _exact = crate::permission::exact_session_grant(true);
    let home = dirs::home_dir().unwrap().display().to_string();
    for dir in [
        format!("{home}/*"),
        "/*".into(),
        "/tmp/*".into(),
        home,
        "/tmp/".into(),
    ] {
        let g = Grants::new();
        let req = unknown(&dir, Access::Write);
        assert!(!super::offers_itself(&req), "{dir}");
        g.grant("coord@far-mac", &req, None, OPEN);
        g.grant("ses_one", &req, None, OPEN);
        assert!(!g.covers("coord@far-mac", &req, OPEN), "{dir}");
        assert!(
            !g.covers("ses_one", &unknown(&dir, Access::Read), OPEN),
            "{dir}"
        );
    }
    // The #450 command still is.
    assert!(super::offers_itself(&unknown(CMD, Access::Write)));
}

fn read(path: &str) -> Request {
    Request {
        action: "read".into(),
        resources: vec![path.into()],
        save: vec!["*".into()],
        title: format!("Read {path}"),
        access: None,
    }
}

/// #454: a request a secret's guard covers is never covered by a grant,
/// however wide the rule a plain request's grant kept (`read *`), and
/// keeps no grant itself; the plain request stays covered.
#[test]
fn a_grant_never_covers_a_guarded_request() {
    let env: Guard = &|_, r| r.iter().any(|r| r.ends_with(".env"));
    let g = Grants::new();
    g.grant("a", &read("/w/notes.txt"), None, env);
    assert!(g.covers("a", &read("/w/other.txt"), env));
    assert!(!g.covers("a", &read("/w/.env"), env));
    // A guarded request's own grant keeps nothing, for it or anything.
    let g = Grants::new();
    g.grant("a", &read("/w/.env"), None, env);
    assert!(!g.covers("a", &read("/w/other.txt"), OPEN));
    // Marked as granted as written: nothing kept either.
    let _exact = crate::permission::exact_session_grant(true);
    let secret = unknown("HOME=/w cat .env", Access::Read);
    g.grant("a", &secret, None, env);
    assert!(!g.covers("a", &secret, OPEN));
}

/// #454: an asker with no guard set yet fails closed: nothing is covered
/// and nothing kept, until the guard is there.
#[test]
fn with_no_guard_set_nothing_is_covered_or_kept() {
    let none: Option<Guarded> = None;
    let closed = or_closed(&none);
    let g = Grants::new();
    g.grant("a", &read("/w/notes.txt"), None, &closed);
    assert!(!g.covers("a", &read("/w/notes.txt"), OPEN));
    g.grant("a", &read("/w/notes.txt"), None, OPEN);
    assert!(!g.covers("a", &read("/w/notes.txt"), &closed));
    assert!(g.covers("a", &read("/w/notes.txt"), OPEN));
    let set: Option<Guarded> = Some(Box::new(|_, _| false));
    assert!(g.covers("a", &read("/w/notes.txt"), &or_closed(&set)));
}

/// #454: a grant given by an answer that can be taken back doesn't keep
/// the grants alive through its race (no reference cycle), and is still
/// dropped when the answer is taken back while they live (#238, #245).
#[test]
fn a_race_never_keeps_its_grants_alive() {
    let race: Race<Reply> = Race::new(false);
    assert!(race.settle(Reply::Session(None), crate::race::Answerer::terminal()));
    let g = Grants::new();
    g.grant("a", &read("/w/notes.txt"), Some(&race), OPEN);
    let weak = Arc::downgrade(&g);
    drop(g);
    assert!(weak.upgrade().is_none(), "the race kept the grants alive");
    // Taken back after they're gone: nothing to do, nothing breaks.
    assert!(race.revoke(crate::race::Answerer::terminal()));
    // While they live, taking it back drops the grant.
    let race: Race<Reply> = Race::new(false);
    assert!(race.settle(Reply::Session(None), crate::race::Answerer::terminal()));
    let g = Grants::new();
    g.grant("a", &read("/w/notes.txt"), Some(&race), OPEN);
    assert!(g.covers("a", &read("/w/notes.txt"), OPEN));
    assert!(race.revoke(crate::race::Answerer::terminal()));
    assert!(!g.covers("a", &read("/w/notes.txt"), OPEN));
    assert!(g.by.lock().unwrap().values().all(|k| k.is_empty()));
}
