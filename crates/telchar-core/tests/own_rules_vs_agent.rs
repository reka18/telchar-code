//! A session's own rules (#371) against a built-in agent's own
//! restrictions: the session's rules only restrict, so an own `allow`
//! never lifts what plan, general, explore or review deny themselves, while
//! an own `deny` still adds to them.

mod support;

use serde_json::json;
use std::sync::Arc;
use support::H;
use telchar_core::permission::{Effect, Fixed, Gate, Reply, Rule};
use telchar_core::session::{Options, Session};

/// A new session of `agent` in `h`'s project with `own` as its own rules,
/// set as a client of the local server sets them.
fn session(h: &H, agent: &str, own: Vec<Rule>) -> Session {
    let mut s = Session::new(
        &h.loaded,
        h.loaded.root.clone(),
        Options {
            agent: Some(agent.into()),
            model: None,
            resume: None,
            title: Some(agent.into()),
            parent: None,
            id: None,
            questioner: None,
            mcp: None,
        },
        Arc::new(Fixed(Reply::Once(None))),
        Some(h.store()),
    )
    .unwrap();
    s.set_permissions(own).unwrap();
    s
}

/// What the gate answers `action` on `resource` with, by rules alone.
fn answer(g: &Gate, action: &str, resource: &str) -> Effect {
    let r = [resource.to_string()];
    if g.assert_not_denied(action, &r).is_err() {
        Effect::Deny
    } else if g.allows(action, &r) {
        Effect::Allow
    } else {
        Effect::Ask
    }
}

fn rule(action: &str, resource: &str, effect: Effect) -> Rule {
    Rule::new(action, resource, effect)
}

/// (agent, own rule, action, resource, answer wanted).
type Case = (&'static str, Rule, &'static str, String, Effect);

fn cases(h: &H) -> Vec<Case> {
    let root = h.root().display().to_string();
    let file = format!("{root}/src/main.rs");
    let plan_file = telchar_core::plugin::plan::directory()
        .join("work.md")
        .display()
        .to_string();
    let outside = h.outside.path().join("x").display().to_string();
    use Effect::*;
    vec![
        // plan: no edits but plan files, no asking other sessions to act.
        ("plan", rule("edit", "*", Allow), "edit", file.clone(), Deny),
        (
            "plan",
            rule("edit", &format!("{root}/src/*"), Allow),
            "edit",
            file.clone(),
            Deny,
        ),
        ("plan", rule("*", "*", Allow), "edit", file.clone(), Deny),
        ("plan", rule("*", "*", Allow), "bus_send", "x".into(), Deny),
        (
            "plan",
            rule("bus_send", "*", Allow),
            "bus_send",
            "x".into(),
            Deny,
        ),
        // general: no questions, no subagents of its own.
        (
            "general",
            rule("question", "*", Allow),
            "question",
            "*".into(),
            Deny,
        ),
        (
            "general",
            rule("subagent", "*", Allow),
            "subagent",
            "explore".into(),
            Deny,
        ),
        // explore: reading tools and read-only commands only.
        (
            "explore",
            rule("edit", "*", Allow),
            "edit",
            file.clone(),
            Deny,
        ),
        (
            "explore",
            rule("shell", "*", Allow),
            "shell",
            "touch x".into(),
            Deny,
        ),
        (
            "explore",
            rule("shell", "touch *", Allow),
            "shell",
            "touch x".into(),
            Deny,
        ),
        ("explore", rule("*", "*", Allow), "edit", file.clone(), Deny),
        (
            "explore",
            rule("subagent", "*", Allow),
            "subagent",
            "general".into(),
            Deny,
        ),
        // review: the same, no secret files, nothing outside the project.
        (
            "review",
            rule("edit", "*", Allow),
            "edit",
            file.clone(),
            Deny,
        ),
        (
            "review",
            rule("shell", "*", Allow),
            "shell",
            "touch x".into(),
            Deny,
        ),
        (
            "review",
            rule("read", "*.env", Allow),
            "read",
            format!("{root}/.env"),
            Deny,
        ),
        (
            "review",
            rule("external_directory", "*", Allow),
            "external_directory",
            outside,
            Deny,
        ),
        // An own allow still leaves what the agent allows alone...
        (
            "plan",
            rule("edit", "*", Allow),
            "edit",
            plan_file.clone(),
            Allow,
        ),
        (
            "explore",
            rule("read", "*", Allow),
            "read",
            file.clone(),
            Allow,
        ),
        // ...and an own deny still restricts it.
        ("plan", rule("edit", "*", Deny), "edit", plan_file, Deny),
        (
            "explore",
            rule("read", "*", Deny),
            "read",
            file.clone(),
            Deny,
        ),
        ("build", rule("edit", "*", Deny), "edit", file.clone(), Deny),
        ("build", rule("edit", "*", Ask), "edit", file, Ask),
    ]
}

fn run(h: &H) -> Vec<String> {
    let mut wrong = Vec::new();
    for (agent, own, action, resource, want) in cases(h) {
        let s = session(h, agent, vec![own.clone()]);
        let got = answer(&s.gate_for_bus(), action, &resource);
        let line = format!(
            "{agent} | own {} {} {:?} | {action} {resource} | {got:?} (want {want:?})",
            own.action, own.resource, own.effect
        );
        eprintln!("{line}");
        if got != want {
            wrong.push(line);
        }
    }
    wrong
}

/// With the default rules (everything allowed but what the agent denies).
#[tokio::test(flavor = "multi_thread")]
async fn a_sessions_own_allow_never_lifts_a_built_in_agents_deny() {
    let h = H::new().await;
    let wrong = run(&h);
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// With a configured allow too: neither it nor the session's allow, nor
/// both, widen the agent.
#[tokio::test(flavor = "multi_thread")]
async fn nor_does_it_with_a_configured_allow() {
    let h = H::with(
        json!({"permissions": [
            {"action": "*", "resource": "*", "effect": "allow"},
            {"action": "external_directory", "resource": "*", "effect": "allow"}
        ]}),
        None,
    )
    .await;
    let wrong = run(&h);
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A subagent child starts with its parent's own rules: an allow set for a
/// build session doesn't widen the explore or review child it starts.
#[tokio::test(flavor = "multi_thread")]
async fn a_childs_inherited_allow_doesnt_widen_its_agent() {
    let mut h = H::new().await;
    h.s.set_permissions(vec![rule("*", "*", Effect::Allow)])
        .unwrap();
    h.prompt("x").await;
    let parent = h.s.id.clone();
    let file = h.root().join("src/main.rs").display().to_string();
    for agent in ["explore", "review", "plan"] {
        let c = Session::new(
            &h.loaded,
            h.loaded.root.clone(),
            Options {
                agent: Some(agent.into()),
                model: None,
                resume: None,
                title: Some("child".into()),
                parent: Some(parent.clone()),
                id: None,
                questioner: None,
                mcp: None,
            },
            Arc::new(Fixed(Reply::Once(None))),
            Some(h.store()),
        )
        .unwrap();
        assert_eq!(c.permissions(), [rule("*", "*", Effect::Allow)]);
        assert_eq!(
            answer(&c.gate_for_bus(), "edit", &file),
            Effect::Deny,
            "{agent}"
        );
    }
}
