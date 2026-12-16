//! `telchar headless`'s glue: which MCP secrets can be copied, and the
//! no-terminal error's exit code. (The no-terminal run itself is an e2e
//! test.)

use super::*;
use serde_json::json;

#[test]
fn mcp_secrets_can_be_copied_only_when_each_is_there() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().to_path_buf();
    let cfg = home.join(".config/telchar");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(home.join("token.txt"), "t").unwrap();
    std::fs::write(cfg.join("rel.txt"), "r").unwrap();
    let user = UserSetup {
        mcp: serde_json::from_value(json!({
            "env": {"headers": {"A": "{env:SET_VAR}"}},
            "unset": {"headers": {"A": "{env:UNSET_VAR}"}},
            "home": {"environment": {"K": "{file:~/token.txt}"}},
            "rel": {"environment": {"K": "{file:rel.txt}"}},
            "missing": {"environment": {"K": "{file:~/nope.txt}"}},
            "plain": {"command": ["x"]}
        }))
        .unwrap(),
        ..Default::default()
    };
    let env = |k: &str| (k == "SET_VAR").then(|| "v".to_string());
    for ok in ["env", "home", "rel", "plain"] {
        secrets_ok(&user, ok, &env, &home, &cfg).unwrap();
    }
    let e = secrets_ok(&user, "unset", &env, &home, &cfg).unwrap_err();
    assert!(e.contains("$UNSET_VAR isn't set"), "{e}");
    let e = secrets_ok(&user, "missing", &env, &home, &cfg).unwrap_err();
    assert!(e.contains("nope.txt"), "{e}");
    assert!(secrets_ok(&user, "nobody", &env, &home, &cfg).is_err());
}

#[test]
fn no_terminal_is_its_own_error_with_exit_code_two() {
    let e: anyhow::Error = NoTerminal.into();
    assert!(e.is::<NoTerminal>());
    assert!(e.to_string().contains("run it from one"));
    assert_eq!(NO_TERMINAL_CODE, 2);
}

#[test]
fn the_help_names_the_agent_argument() {
    let h = crate::cli::help(&["headless"]);
    assert!(h.contains("NAME"), "{h}");
    assert!(h.contains("dashboard"), "{h}");
}

/// D113 (#273): the classifier's provider signs in as the provider step
/// would offer it: a key or the browser where it has them, nothing for a
/// local server, and a provider whose only way in rests on the user's
/// files is said to be not offered, with that way.
#[test]
fn the_classifiers_provider_signs_in_as_the_provider_step_offers_it() {
    use telchar_core::providers::signin::Kind;
    use wizard::ClassifierSignIn;
    let dir = tempfile::tempdir().unwrap();
    let none = dir.path().join("auth.json");
    let cfg: config::Config = serde_json::from_value(json!({"providers": {
        "judge": {"protocol": "openai-chat", "env": ["JUDGE_API_KEY"],
                  "settings": {"baseURL": "https://judge.example.invalid/v1"}},
        "nearby": {"protocol": "openai-chat", "local": true,
                   "settings": {"baseURL": "http://127.0.0.1:9/v1"}}
    }}))
    .unwrap();
    let kinds = |s: ClassifierSignIn| match s {
        ClassifierSignIn::Offered(row) => row.methods.into_iter().map(|m| m.kind).collect(),
        other => panic!("{other:?}"),
    };
    let judge: Vec<Kind> = kinds(classifier_signin(&cfg, &none, "judge"));
    assert_eq!(judge, vec![Kind::Key]);
    let openai = kinds(classifier_signin(
        &cfg,
        &none,
        telchar_core::providers::chatgpt::ID,
    ));
    assert!(openai.contains(&Kind::Key), "{openai:?}");
    assert!(
        openai.iter().any(|k| matches!(k, Kind::Browser { .. })),
        "{openai:?}"
    );
    assert_eq!(
        classifier_signin(&cfg, &none, "nearby"),
        ClassifierSignIn::NotNeeded
    );
    match classifier_signin(&cfg, &none, telchar_core::providers::vertex::ID) {
        ClassifierSignIn::NotOffered { ways, .. } => {
            assert_eq!(
                ways,
                vec!["Use Application Default Credentials".to_string()]
            )
        }
        other => panic!("{other:?}"),
    }
    // Not listed, and not local (Claude on Vertex): not offered here, so
    // the review keeps its warning; a provider nobody configured too.
    for id in [telchar_core::providers::vertex::ANTHROPIC_ID, "nobody"] {
        match classifier_signin(&cfg, &none, id) {
            ClassifierSignIn::NotOffered { ways, .. } => assert!(ways.is_empty(), "{id}"),
            other => panic!("{id}: {other:?}"),
        }
    }
    assert!(!none.exists(), "nothing is written");
}

/// Each way the install for a subscription ends says what is true (#368):
/// a token step a Ctrl-C stopped says Claude Code is installed at its
/// path, that the token step was stopped, and the command that makes the
/// token, never that Claude Code wasn't installed.
#[test]
fn each_install_outcome_maps_to_what_the_wizard_says() {
    use crate::claude_setup::ForAgent;
    use telchar_ai::claude_agent::Found;
    let found = Found {
        path: PathBuf::from("/home/u/.local/bin/claude"),
        fallback: true,
    };
    let Installed::TokenStopped(note) = Installed::from(ForAgent::TokenStopped(found.clone()))
    else {
        panic!("not the stopped token step");
    };
    assert!(
        note.contains("Claude Code is installed at /home/u/.local/bin/claude."),
        "{note}"
    );
    assert!(note.contains("The token step was stopped"), "{note}");
    assert!(
        note.contains("run `/home/u/.local/bin/claude setup-token`"),
        "{note}"
    );
    assert!(note.contains("\"run claude setup-token now\""), "{note}");
    assert!(!note.contains("wasn't installed"), "{note}");
    assert_eq!(
        Installed::from(ForAgent::Ready(found, Ok(Some("t".into())))),
        Installed::Yes(Ok(Some("t".into())))
    );
    assert_eq!(Installed::from(ForAgent::UseApi), Installed::UseApi);
    assert_eq!(
        Installed::from(ForAgent::TooOld("old".into())),
        Installed::TooOld("old".into())
    );
    assert_eq!(Installed::from(ForAgent::Stopped), Installed::No);
}

// ----- #404: the key is checked against a fake gateway -----------------------

/// A fake gateway on this machine: every request is answered `status` with
/// `body`. Its address.
fn fake_gateway(status: &'static str, body: &'static str) -> String {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut l = String::new();
                if reader.read_line(&mut l).unwrap_or(0) == 0 || l == "\r\n" {
                    break;
                }
            }
            let mut s = stream;
            let _ = write!(
                s,
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    base
}

/// The agent's config with its Bifrost gateway at `url`, read from a
/// scratch folder (no one's config).
fn gateway_config(dir: &Path, url: &str) -> config::Config {
    let content = json!({"providers": {"bifrost": {"settings": {"baseURL": url}}}});
    let sources = config::Sources {
        global_dir: dir.to_path_buf(),
        file: None,
        content: Some(content.to_string()),
        project: false,
        per_repo: false,
    };
    config::load_from(dir, &sources).unwrap().config
}

#[tokio::test]
async fn a_rejected_key_an_unreachable_gateway_and_an_empty_list_each_say_why() {
    let dir = tempfile::tempdir().unwrap();
    let key = "sk-bad-SECRET";
    // Rejected.
    let url = fake_gateway(
        "401 Unauthorized",
        r#"{"error":{"message":"authentication is required"}}"#,
    );
    let e = gateway_models(&gateway_config(dir.path(), &url), key)
        .await
        .unwrap_err();
    assert!(
        e.starts_with("the gateway refused this key (HTTP 401"),
        "{e}"
    );
    assert!(e.contains("authentication is required"), "{e}");
    assert!(!e.contains("SECRET"), "{e}");
    // Empty.
    let url = fake_gateway("200 OK", r#"{"data":[]}"#);
    let e = gateway_models(&gateway_config(dir.path(), &url), key)
        .await
        .unwrap_err();
    assert!(
        e.starts_with("the gateway lists no models for this key"),
        "{e}"
    );
    // Unreachable: a port nothing listens on.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let e = gateway_models(&gateway_config(dir.path(), &url), key)
        .await
        .unwrap_err();
    assert!(
        e.starts_with(&format!("couldn't reach the gateway at {url}/v1/models")),
        "{e}"
    );
    assert!(!e.contains("SECRET"), "{e}");
    // Listed.
    let url = fake_gateway(
        "200 OK",
        r#"{"data":[{"id":"openai/gpt-x","object":"model"}]}"#,
    );
    let m = gateway_models(&gateway_config(dir.path(), &url), key)
        .await
        .unwrap();
    assert!(m.iter().any(|m| m.id.contains("gpt-x")), "{m:?}");
}

// ----- #405: the gateway's API routes, each tried ---------------------------

type Answer = (&'static str, &'static str);

/// A fake gateway answering its unified chat route (`/v1/...`) with
/// `unified` and its OpenAI route (`/openai/v1/...`) with `openai`, as
/// (status, body). Its address, and the request bodies it was sent.
fn route_gateway(
    unified: Answer,
    openai: Answer,
) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let kept = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            reader.read_line(&mut first).unwrap_or(0);
            let mut length = 0usize;
            loop {
                let mut l = String::new();
                if reader.read_line(&mut l).unwrap_or(0) == 0 || l == "\r\n" {
                    break;
                }
                if let Some(v) = l.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; length];
            let _ = reader.read_exact(&mut body);
            kept.lock()
                .unwrap()
                .push(String::from_utf8_lossy(&body).into_owned());
            let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
            let (status, text) = if path.starts_with("/openai/v1/") {
                openai
            } else {
                unified
            };
            let mut s = stream;
            let _ = write!(
                s,
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                text.len()
            );
        }
    });
    (base, seen)
}

const OK: Answer = (
    "200 OK",
    r#"{"choices":[{"message":{"role":"assistant","content":"ready"}}]}"#,
);
/// A refusal of the route itself (not an API's error): the gateway doesn't
/// serve inference here.
const NOT_HERE: Answer = (
    "403 Forbidden",
    r#"{"error":"This hostname serves inference only"}"#,
);

#[tokio::test]
async fn each_route_is_tried_and_only_a_refused_route_doesnt_count() {
    let dir = tempfile::tempdir().unwrap();
    // Served only on the OpenAI route.
    let (url, seen) = route_gateway(NOT_HERE, OK);
    let tried = probe_routes(
        &gateway_config(dir.path(), &url),
        "sk-SECRET",
        "openai/gpt-x",
    )
    .await;
    let names: Vec<&str> = tried.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["unified", "openai"]);
    let e = tried[0].1.as_ref().unwrap_err();
    assert!(
        e.contains("403") && e.contains("serves inference only"),
        "{e}"
    );
    assert!(!e.contains("SECRET"), "{e}");
    assert!(tried[1].1.is_ok(), "{:?}", tried[1]);
    // One token at most, each time.
    for b in seen.lock().unwrap().iter() {
        let v: serde_json::Value = serde_json::from_str(b).unwrap();
        assert_eq!(v["max_tokens"], 1, "{b}");
        assert_eq!(v["model"], "openai/gpt-x", "{b}");
    }
    // A 429 on one route: that route is there (rate-limited), so both are.
    let (url, _) = route_gateway(
        (
            "429 Too Many Requests",
            r#"{"error":{"type":"rate_limit","message":"slow down"}}"#,
        ),
        OK,
    );
    let tried = probe_routes(&gateway_config(dir.path(), &url), "k", "openai/gpt-x").await;
    assert!(tried.iter().all(|(_, r)| r.is_ok()), "{tried:?}");
    assert!(tried[0].1.as_ref().unwrap().contains("429"), "{tried:?}");
    // A 400 on both: both routes are served.
    let bad = (
        "400 Bad Request",
        r#"{"error":{"type":"invalid_request","message":"max_tokens"}}"#,
    );
    let (url, _) = route_gateway(bad, bad);
    let tried = probe_routes(&gateway_config(dir.path(), &url), "k", "openai/gpt-x").await;
    assert!(tried.iter().all(|(_, r)| r.is_ok()), "{tried:?}");
}

#[tokio::test]
async fn an_anthropic_model_skips_the_route_probe() {
    let dir = tempfile::tempdir().unwrap();
    let (url, seen) = route_gateway(OK, OK);
    let tried = probe_routes(&gateway_config(dir.path(), &url), "k", "anthropic/claude-x").await;
    assert!(tried.is_empty(), "{tried:?}");
    assert!(seen.lock().unwrap().is_empty(), "nothing sent");
}
