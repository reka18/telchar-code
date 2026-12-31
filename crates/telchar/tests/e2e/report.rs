//! The report a failing test's world prints (#498): what its model servers
//! received and when, and what the session store holds, without a key, a
//! header or an environment variable.

use crate::harness::Env;
use crate::model::{Model, Reply, Script, M};
use crate::need_git;
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn the_report_lists_requests_and_records_and_never_a_key() {
    need_git!();
    let e = Env::new();
    let m = Model::start(Script::new().titled("Greeting").then(
        "hi",
        M::tools().and(M::prompt("say hi")),
        Reply::text("Hi there."),
    ))
    .await;
    e.config(&m.url, json!({}));
    e.run(&["run", "say hi"]).await.ok();
    // A second prompt nothing answers: the run fails on the 400.
    let _ = e.run(&["run", "something unscripted"]).await;
    let report = e.report();
    // Every request, with the rule that answered it.
    assert!(report.contains("title  answered by \"title\""), "{report}");
    assert!(report.contains("step   answered by \"hi\""), "{report}");
    assert!(report.contains("prompt \"say hi\""), "{report}");
    assert!(report.contains("step   UNSCRIPTED (400)"), "{report}");
    assert!(
        report.contains("prompt \"something unscripted\""),
        "{report}"
    );
    // Times count from the world's start, so none comes before it.
    let lines: Vec<&str> = report.lines().filter(|l| l.contains("answered")).collect();
    assert!(
        lines.iter().all(|l| l.trim_start().starts_with('+')),
        "{report}"
    );
    // The store's sessions and their records.
    assert!(
        report.contains("in \"project\", title \"Greeting\""),
        "{report}"
    );
    assert!(
        report.contains("message user [text] \"say hi\""),
        "{report}"
    );
    assert!(
        report.contains("message assistant [text] \"Hi there.\""),
        "{report}"
    );
    assert!(
        report.contains("#") && report.contains(" step {"),
        "{report}"
    );
    // Never a key, a header or the world's environment.
    for secret in ["test-key", "Bearer", "authorization", "PATH"] {
        assert!(
            !report.to_lowercase().contains(&secret.to_lowercase()),
            "{secret} in {report}"
        );
    }
    assert!(!report.contains(&e.home.display().to_string()), "{report}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_report_before_anything_ran_says_so() {
    let e = Env::new();
    let report = e.report();
    assert!(
        report.contains("no scripted model server is named in the global telchar.json"),
        "{report}"
    );
    assert!(report.contains("(no store: nothing was saved)"), "{report}");
    // A model the config names that was never asked.
    let m = Model::start(Script::new()).await;
    e.config(&m.url, json!({}));
    let report = e.report();
    assert!(report.contains(": 0 request(s)"), "{report}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_report_names_only_the_worlds_own_model_and_cuts_long_lists() {
    let e = Env::new();
    let other = Env::new();
    let m = Model::start(Script::new().always("any", M::f(|_| true), Reply::text("ok"))).await;
    let theirs = Model::start(Script::new()).await;
    e.config(&m.url, json!({}));
    other.config(&theirs.url, json!({}));
    let http = reqwest::Client::new();
    let long = "word ".repeat(100);
    for i in 0..40 {
        let prompt = if i == 0 {
            long.clone()
        } else {
            format!("request {i}")
        };
        http.post(format!("{}/chat/completions", m.url))
            .header("authorization", "Bearer test-key")
            .json(&json!({"messages": [{"role": "user", "content": prompt}]}))
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
    }
    let report = e.report();
    assert!(report.contains(": 40 request(s)"), "{report}");
    assert!(
        !report.contains(": 0 request(s)"),
        "the other world's model: {report}"
    );
    // The first 15 and the last 15, with the gap said.
    assert!(report.contains("... 10 more ..."), "{report}");
    assert!(report.contains("\"request 14\""), "{report}");
    assert!(!report.contains("\"request 15\""), "{report}");
    assert!(!report.contains("\"request 24\""), "{report}");
    assert!(report.contains("\"request 25\""), "{report}");
    assert!(report.contains("\"request 39\""), "{report}");
    // A long prompt is cut to 80 characters.
    assert!(
        report.contains(&format!("\"{}…\"", &long[..80])),
        "{report}"
    );
    assert!(!report.contains(&long[..100]), "{report}");
    assert!(!report.to_lowercase().contains("bearer"), "{report}");
}
