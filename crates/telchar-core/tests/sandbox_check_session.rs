//! The check whether the sandbox works (#523), as a session meets it: a
//! check that didn't answer refuses a Code Mode program, even with
//! `"unsupported": "run"`, and brings no notice that commands run
//! unsandboxed; a failed one brings it as before. The session's jobs
//! stand for the check's answer; nothing here runs the real check.

mod support;

use serde_json::json;
use support::{Collect, H};
use telchar_core::sandbox::Support;

fn unanswered() -> Support {
    Support::Unanswered("the check didn't answer (simulated)".into())
}

/// What the model got back from its tool call.
fn tool_result(h: &H) -> String {
    let log = h.log.lock().unwrap().clone();
    let messages = log.last().unwrap()["messages"].as_array().unwrap().clone();
    messages
        .iter()
        .rev()
        .find(|m| m["role"] == "tool")
        .map(|m| m["content"].to_string())
        .unwrap_or_default()
}

/// Config with Code Mode's `execute` offered: an OpenAPI source gives it
/// something to call (nothing here does).
fn codemode(sandbox: serde_json::Value) -> serde_json::Value {
    let spec = json!({
        "openapi": "3.1.0",
        "paths": {"/ping": {"get": {
            "operationId": "ping",
            "responses": {"200": {"description": "ok"}}
        }}}
    });
    json!({
        "openapi": {"api": {"spec": spec, "base_url": "http://127.0.0.1:9"}},
        "sandbox": sandbox,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unanswered_check_refuses_a_code_mode_program() {
    let mut h = H::with(codemode(json!({"unsupported": "run"})), None).await;
    h.s.jobs().set_sandbox_support(Some(unanswered()));
    let prompt = format!(
        "call execute {}",
        json!({"code": "return 'the program ' + 'ran'"})
    );
    let mut sink = Collect::default();
    h.s.prompt(&prompt, &mut sink).await.unwrap();
    let sent = tool_result(&h);
    assert!(
        sent.contains("couldn't tell whether this machine can sandbox Code Mode"),
        "{sent}"
    );
    assert!(sent.contains("simulated"), "{sent}");
    assert!(!sent.contains("the program ran"), "{sent}");
    // Refused, not run unsandboxed: no notice says commands are.
    assert!(sink.notices.is_empty(), "{:?}", sink.notices);
}

/// With the sandbox off, Code Mode runs its program without any check.
#[tokio::test(flavor = "multi_thread")]
async fn with_the_sandbox_off_code_mode_runs_whatever_the_check() {
    let mut h = H::with(codemode(json!({"enabled": false})), None).await;
    h.s.jobs().set_sandbox_support(Some(unanswered()));
    let prompt = format!(
        "call execute {}",
        json!({"code": "return 'the program ' + 'ran'"})
    );
    h.prompt(&prompt).await;
    let sent = tool_result(&h);
    assert!(sent.contains("the program ran"), "{sent}");
}

/// The turn's notice: with `"unsupported": "run"`, a failed check brings
/// it once, an unanswered one doesn't.
#[tokio::test(flavor = "multi_thread")]
async fn the_turn_notice_comes_for_a_failed_check_only() {
    let mut h = H::with(json!({"sandbox": {"unsupported": "run"}}), None).await;
    h.s.jobs().set_sandbox_support(Some(unanswered()));
    let mut sink = Collect::default();
    h.s.prompt("hello", &mut sink).await.unwrap();
    assert!(sink.notices.is_empty(), "{:?}", sink.notices);
    h.s.jobs()
        .set_sandbox_support(Some(Support::No("simulated".into())));
    let mut sink = Collect::default();
    h.s.prompt("again", &mut sink).await.unwrap();
    assert!(
        sink.notices
            .iter()
            .any(|n| n.contains("can't sandbox") && n.contains("simulated")),
        "{:?}",
        sink.notices
    );
}
