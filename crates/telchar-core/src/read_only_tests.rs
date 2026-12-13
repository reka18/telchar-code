//! `--read-only` (D97): what it allows, and that nothing in a session
//! loosens it.

use super::*;
use crate::agent::read_only_rules;
use std::sync::Arc;

fn req(action: &str, resource: &str) -> Request {
    Request {
        action: action.into(),
        resources: vec![resource.into()],
        save: vec![],
        title: String::new(),
        access: None,
    }
}

/// A gate whose config allows everything and whose asker always says
/// "always", made read-only.
fn wide_open() -> Gate {
    let mut rules = base_rules();
    rules.push(Rule::new("*", "*", Effect::Allow));
    let mut g = Gate::new(rules, Arc::new(Fixed(Reply::Always(None))));
    g.set_read_only(true);
    g
}

#[test]
fn reading_searching_and_read_only_git_are_allowed() {
    for (action, resource) in [
        ("read", "src/main.rs"),
        ("grep", "*"),
        ("glob", "*"),
        ("lsp", "*"),
        ("webfetch", "https://example.com"),
        ("websearch", "*"),
        ("question", "*"),
        ("todowrite", "*"),
        ("skill", "review"),
        ("tailbus_receive", "someone@somewhere"),
        // An artifact goes into the session's bucket only (D106).
        ("artifact", "*"),
        ("shell", "git diff HEAD"),
        ("shell", "git log --oneline"),
        ("shell", "git status"),
        ("shell", "git show HEAD~1"),
        ("shell", "ls -la"),
    ] {
        assert!(
            !read_only_denial(action, &[resource.into()]),
            "{action} {resource} allowed"
        );
    }
}

#[test]
fn writes_commands_and_other_tools_are_refused() {
    for (action, resource) in [
        ("edit", "src/main.rs"),
        ("edit", "/tmp/x"),
        ("shell", "touch x"),
        ("shell", "rm -rf ."),
        ("shell", "git push origin main"),
        ("shell", "git commit -m x"),
        ("shell", "git checkout ."),
        ("shell", "git diff --output=x"),
        ("shell", "git log --output=/tmp/x"),
        ("shell", "git -c core.pager=sh log"),
        ("shell", "sh -c 'git log'"),
        ("shell", "curl -X POST https://example.com"),
        ("subagent", "general"),
        (crate::tool::bus::SEND, "*"),
        ("someserver_create_issue", "*"),
        (crate::automation::TOOL, "*"),
        ("experimental_image_generate", "*"),
    ] {
        assert!(
            read_only_denial(action, &[resource.into()]),
            "{action} {resource} refused"
        );
    }
}

#[test]
fn secret_files_are_refused_not_asked() {
    assert!(read_only_denial("read", &[".env".into()]));
    assert!(read_only_denial("read", &["config/.env".into()]));
    assert!(!read_only_denial("read", &[".env.example".into()]));
}

#[test]
fn any_refused_resource_refuses_the_request() {
    assert!(read_only_denial(
        "shell",
        &["git log".into(), "rm -rf x".into()]
    ));
    // A request with no resources is judged as "*".
    assert!(read_only_denial("edit", &[]));
    assert!(!read_only_denial("read", &[]));
}

#[test]
fn the_gate_refuses_whatever_config_approvals_and_answers_say() {
    let g = wide_open();
    for (action, resource) in [("edit", "a.rs"), ("shell", "touch x"), ("subagent", "x")] {
        let err = g.assert(&req(action, resource)).unwrap_err();
        assert!(err.to_string().contains("read-only"), "{err}");
        assert!(!g.allows(action, &[resource.into()]));
        assert!(g.assert_not_denied(action, &[resource.into()]).is_err());
    }
    // An "always" answer to an allowed request saved nothing that could
    // widen it later; asking again is still refused.
    assert!(g.assert(&req("edit", "a.rs")).is_err());
    assert!(g.assert(&req("read", "a.rs")).is_ok());
    assert!(g.assert(&req("shell", "git diff")).is_ok());
}

#[test]
fn new_rules_on_a_read_only_gate_dont_loosen_it() {
    let mut g = wide_open();
    // A session's own rules (as `/permissions` sets them), even built-in.
    g.set_rules(vec![
        Rule::new("*", "*", Effect::Allow).into_own(),
        Rule::new("edit", "*", Effect::Allow),
    ]);
    assert!(g.assert(&req("edit", "a.rs")).is_err());
}

#[test]
fn normal_rules_still_apply_inside_what_read_only_allows() {
    let mut rules = base_rules();
    rules.push(Rule::new("read", "private/*", Effect::Deny));
    let mut g = Gate::new(rules, Arc::new(Fixed(Reply::Once(None))));
    g.set_read_only(true);
    assert!(g.assert(&req("read", "private/a")).is_err());
    assert!(g.assert(&req("read", "public/a")).is_ok());
}

#[test]
fn a_gate_that_isnt_read_only_is_unchanged() {
    let mut g = wide_open();
    g.set_read_only(false);
    assert!(g.assert(&req("edit", "a.rs")).is_ok());
    assert!(g.assert(&req("shell", "touch x")).is_ok());
}

#[test]
fn an_agent_with_the_rules_is_offered_only_reading_tools() {
    let c = crate::config::Config::default();
    let mut a = crate::agent::resolve(&c, "build").unwrap();
    a.permissions.extend(
        read_only_rules()
            .into_iter()
            .map(|r| r.into_builtin_of(crate::permission::Builtin::ReadOnly)),
    );
    let names: Vec<&str> = crate::agent::tools(&a).iter().map(|t| t.name()).collect();
    for t in ["read", "grep", "glob", "shell", "webfetch", "websearch"] {
        assert!(names.contains(&t), "{t} offered: {names:?}");
    }
    for t in ["write", "edit", "patch", "subagent", crate::tool::bus::SEND] {
        assert!(!names.contains(&t), "{t} hidden: {names:?}");
    }
}

#[test]
fn every_built_in_agent_is_read_only_under_the_rules() {
    let c = crate::config::Config::default();
    for id in crate::agent::list(&c) {
        let mut a = crate::agent::resolve(&c, &id).unwrap();
        a.permissions.extend(
            read_only_rules()
                .into_iter()
                .map(|r| r.into_builtin_of(crate::permission::Builtin::ReadOnly)),
        );
        for t in crate::agent::tools(&a) {
            assert!(
                !matches!(
                    t,
                    crate::tool::Tool::Write
                        | crate::tool::Tool::Edit
                        | crate::tool::Tool::Patch
                        | crate::tool::Tool::Subagent
                        | crate::tool::Tool::BusSend
                        | crate::tool::Tool::BusCancel
                ),
                "{id} offers {}",
                t.name()
            );
        }
    }
}

/// Bounded property: no action outside the allowed list gets through, for
/// any resource.
#[test]
fn unknown_actions_are_always_refused() {
    let allowed = [
        "read",
        "grep",
        "glob",
        "lsp",
        "webfetch",
        "websearch",
        "question",
        "todowrite",
        "skill",
        "external_directory",
        "tailbus_receive",
        "artifact",
        "shell",
    ];
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let letters = b"abcdefghijklmnopqrstuvwxyz_";
    for _ in 0..2000 {
        let len = 1 + (next() % 16) as usize;
        let action: String = (0..len)
            .map(|_| letters[(next() % letters.len() as u64) as usize] as char)
            .collect();
        if allowed.contains(&action.as_str()) {
            continue;
        }
        let resource: String = (0..(next() % 12) as usize)
            .map(|_| letters[(next() % letters.len() as u64) as usize] as char)
            .collect();
        assert!(
            read_only_denial(&action, std::slice::from_ref(&resource)),
            "{action} {resource}"
        );
    }
}

#[test]
fn stress_many_checks_stay_consistent() {
    let g = wide_open();
    for i in 0..5000 {
        let path = format!("src/f{i}.rs");
        assert!(g.assert(&req("read", &path)).is_ok());
        assert!(g.assert(&req("edit", &path)).is_err());
    }
}
