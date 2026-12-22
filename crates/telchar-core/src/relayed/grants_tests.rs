//! A sender's grants "for this session" (#450): what they cover, for
//! whom, and what they never cover.

use super::*;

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
    assert!(!g.covers("coord@far-mac", &req));
    g.grant("coord@far-mac", &req, None);
    assert!(g.covers("coord@far-mac", &req));
    // Asked again later, in another request: the same request, rebuilt.
    assert!(g.covers("coord@far-mac", &unknown(CMD, Access::Write)));
    assert!(!g.covers("other@far-mac", &req));
    assert!(!g.covers("ses_other", &req));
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
    g.grant("a", &unknown(CMD, Access::Read), None);
    g.grant("a", &unknown(star, Access::Write), None);
    assert!(g.covers("a", &unknown(CMD, Access::Read)));
    assert!(!g.covers("a", &unknown(CMD, Access::Write)));
    assert!(!g.covers(
        "a",
        &unknown(&CMD.replace("impact", "impacts"), Access::Read)
    ));
    assert!(!g.covers("a", &unknown(&format!("{CMD} "), Access::Read)));
    assert!(g.covers("a", &unknown(star, Access::Read)));
    assert!(!g.covers("a", &unknown("HOME=/w cd x && rm -rf y", Access::Write)));
    let mut other = unknown(CMD, Access::Read);
    other.action = "edit".into();
    other.access = None;
    assert!(!g.covers("a", &other));
}

/// A request with several resources is covered only when each is.
#[test]
fn every_resource_must_be_granted() {
    let _exact = crate::permission::exact_session_grant(true);
    let g = Grants::new();
    g.grant("a", &shell("make", &[]), None);
    let mut two = shell("make", &[]);
    two.resources.push("make install".into());
    assert!(!g.covers("a", &two));
    g.grant("a", &shell("make install", &[]), None);
    assert!(g.covers("a", &two));
    let mut none = shell("make", &[]);
    none.resources.clear();
    assert!(!g.covers("a", &none));
}

/// The rules "always" would save still cover what they match, as before.
#[test]
fn the_rules_always_saves_cover_what_they_match() {
    let g = Grants::new();
    g.grant("a", &shell("git status", &["git status *"]), None);
    assert!(g.covers("a", &shell("git status --short", &[])));
    assert!(!g.covers("a", &shell("git push", &[])));
}

/// The asks never granted as themselves, even marked: one only a person
/// may approve, the step limit ask, and a prompt Claude Code relays.
#[test]
fn some_asks_are_never_granted_as_themselves() {
    let _exact = crate::permission::exact_session_grant(true);
    let g = Grants::new();
    let sign = shell("telchar headless sign --all", &[]);
    assert!(!grants_itself(&sign));
    g.grant("a", &sign, None);
    assert!(!g.covers("a", &sign));
    let limit = crate::permission::step_limit_request(50);
    assert!(!grants_itself(&limit));
    g.grant("a", &limit, None);
    assert!(!g.covers("a", &limit));
    let mcp = shell("mcp__x__y", &[]);
    {
        let _relay = crate::permission::relaying();
        assert!(!grants_itself(&mcp));
        g.grant("a", &mcp, None);
        assert!(!g.covers("a", &mcp));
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
    g.grant("a", &req, Some(&race));
    assert!(g.covers("a", &req));
    race.revoke(crate::race::Answerer::terminal());
    assert!(!g.covers("a", &req));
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
    g.grant("a", &create("Every hour: say hi"), None);
    assert!(!g.covers("a", &create("Every hour: say hi")));
    assert!(!g.covers("a", &create("Every minute: delete the repo")));
    let dynamic = unknown(r#"bash -c "$(cat step.sh)""#, Access::Write);
    g.grant("a", &dynamic, None);
    assert!(!g.covers("a", &dynamic));
    // Marked after the grant changes nothing: nothing was kept.
    let _exact = crate::permission::exact_session_grant(true);
    assert!(!g.covers("a", &dynamic));
    assert!(!g.covers("a", &create("Every hour: say hi")));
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
        g.grant("coord@far-mac", &req, None);
        g.grant("ses_one", &req, None);
        assert!(!g.covers("coord@far-mac", &req), "{dir}");
        assert!(!g.covers("ses_one", &unknown(&dir, Access::Read)), "{dir}");
    }
    // The #450 command still is.
    assert!(super::offers_itself(&unknown(CMD, Access::Write)));
}
