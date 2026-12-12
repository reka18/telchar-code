//! A turn on an oMLX cluster (D122, review of #317), against fake heads on
//! 127.0.0.1 and fake cluster files in a temporary folder: a head that
//! can't be reached is looked for again only after the usual retries, and
//! a `507` says the head may be wrong without erasing a saved choice.
//!
//! Its own test binary: it points `OMLX_BASE_PATH` at its own folder.
//! Nothing here reads the real `~/.omlx`, `~/.ssh` or config, starts ssh,
//! or contacts anything but 127.0.0.1.

mod support;

use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use telchar_core::config::{Config, Loaded};
use telchar_core::permission::{Fixed, Reply};
use telchar_core::providers::omlx_cluster::{self as cluster, Route, Via, ID};
use telchar_core::session::{Options, Session, Sink};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const KEY: &str = "test-cluster-key";

/// Both tests use the process's route and cluster folder: they take turns.
static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A fake oMLX head answering chat with `status` (200 streams "ok"). The
/// paths of the requests it saw, with whether they had the key.
async fn head(status: u16) -> (u16, Arc<Mutex<Vec<(String, bool)>>>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let log = log.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 16384];
                loop {
                    let n = s.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    if let Some(i) = text.find("\r\n\r\n") {
                        let len: usize = text[..i]
                            .lines()
                            .find_map(|l| {
                                l.to_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse().unwrap())
                            })
                            .unwrap_or(0);
                        if buf.len() >= i + 4 + len {
                            break;
                        }
                    }
                }
                let text = String::from_utf8_lossy(&buf).to_string();
                let path = text.split_whitespace().nth(1).unwrap_or("").to_string();
                let keyed = text.contains(&format!("Bearer {KEY}"));
                log.lock().unwrap().push((path.clone(), keyed));
                let r = if path == "/health" {
                    let b = json!({"status": "healthy", "engine_pool": {}}).to_string();
                    format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{b}", b.len())
                } else if status == 200 {
                    let chunk =
                        json!({"choices": [{"delta": {"content": "ok"}, "finish_reason": "stop"}]});
                    let sse = format!("data: {chunk}\n\ndata: [DONE]\n\n");
                    format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{sse}", sse.len())
                } else {
                    let b = json!({"error": {"message": "not enough memory for the model"}})
                        .to_string();
                    format!("HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{b}", b.len())
                };
                let _ = s.write_all(r.as_bytes()).await;
            });
        }
    });
    (port, seen)
}

/// This worker's cluster files: its only peer, the head, at 127.0.0.1.
fn worker_files(port: u16) {
    let base = support::isolate().join("omlx");
    std::env::set_var("OMLX_BASE_PATH", &base);
    let dir = base.join("cluster");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("devices.json"),
        json!({"schema_version": 1, "devices": [{
            "node_id": "node-head", "friendly_name": "head-mac", "paired_at": 1.0,
            "caps": {}, "http_port": port, "last_addrs": ["127.0.0.1"]
        }]})
        .to_string(),
    )
    .unwrap();
}

fn session(settings: Value) -> Session {
    let dir = support::isolate();
    let v = json!({
        "model": format!("{ID}/m"), "snapshots": false, "title": false,
        "providers": {ID: {"settings": settings, "models": {"m": {}}}},
    });
    let l = Loaded {
        config: serde_json::from_value::<Config>(v).unwrap(),
        files: vec![],
        root: dir.clone(),
        ..Default::default()
    };
    let mut s = Session::new(
        &l,
        dir,
        Options {
            agent: None,
            model: None,
            resume: None,
            title: None,
            parent: None,
            id: None,
            questioner: None,
            mcp: None,
        },
        Arc::new(Fixed(Reply::Reject(None))),
        None,
    )
    .unwrap();
    s.set_retry_scale(0.001);
    s
}

/// What a turn showed: its retries.
#[derive(Default)]
struct Retries(Vec<String>);
impl Sink for Retries {
    fn text(&mut self, _: &str) {}
    fn retry(&mut self, _attempt: u32, error: &str, _wait: Duration) {
        self.0.push(error.to_string());
    }
}

/// A head that moved: the route in use stops answering. The request is
/// retried as usual first; only then is the head looked for again, found
/// at its new (confirmed) address, and the turn goes on there with the
/// key.
#[tokio::test]
async fn an_unreachable_head_is_looked_for_again_after_the_retries() {
    let _g = ONE.lock().await;
    cluster::accept_loopback_heads_for_tests();
    cluster::forget_route();
    let (port, seen) = head(200).await;
    worker_files(port);
    // The route this run used: the head's old port, where nothing listens.
    let gone = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let old = gone.local_addr().unwrap().port();
    drop(gone);
    let settings = json!({
        "apiKey": KEY,
        "vouched": [format!("127.0.0.1:{old}"), format!("127.0.0.1:{port}")],
    });
    let mut s = session(settings.clone());
    let c: Config =
        serde_json::from_value(json!({"providers": {ID: {"settings": settings}}})).unwrap();
    let peer = cluster::Peer {
        id: "node-head".into(),
        name: "head-mac".into(),
        http_port: port,
        addrs: vec![],
        skipped: vec![],
    };
    let r = Route {
        head: peer,
        at: format!("127.0.0.1:{old}"),
        via: Via::Direct,
        tunnel: None,
    };
    cluster::use_route(&c, &r).unwrap();

    let mut sink = Retries::default();
    s.prompt("hello", &mut sink).await.unwrap();
    assert!(
        !sink.0.is_empty(),
        "the usual retries come before looking again"
    );
    assert_eq!(
        cluster::current_base(),
        Some(format!("http://127.0.0.1:{port}/v1"))
    );
    let seen = seen.lock().unwrap().clone();
    assert!(
        seen.iter()
            .any(|(p, k)| p.ends_with("/chat/completions") && *k),
        "{seen:?}"
    );
    assert!(
        seen.iter().all(|(p, k)| p != "/health" || !k),
        "/health never gets the key"
    );
    cluster::forget_route();
}

/// A 507 from a head this Mac chose (no deployment file named it): the
/// turn says it may not be the head, and the choice is not erased; the
/// next `/provider` offers the peers again.
#[tokio::test]
async fn a_507_casts_doubt_and_erases_nothing() {
    let _g = ONE.lock().await;
    cluster::accept_loopback_heads_for_tests();
    cluster::forget_route();
    cluster::clear_doubt();
    let (port, _seen) = head(507).await;
    worker_files(port);
    let settings = json!({
        "apiKey": KEY, "head": "node-head",
        "vouched": [format!("127.0.0.1:{port}")],
    });
    let mut s = session(settings);
    let e = s
        .prompt("hello", &mut Retries::default())
        .await
        .unwrap_err();
    let e = format!("{e:#}");
    assert!(
        e.contains("head-mac may not be the head: choose again"),
        "{e}"
    );
    assert!(cluster::head_doubted());
    let config_dir = support::isolate().join("config");
    for f in ["telchar.json", "telchar.jsonc"] {
        assert!(
            !config_dir.join(f).exists(),
            "nothing is written to the config: the saved head stays"
        );
    }
    cluster::forget_route();
    cluster::clear_doubt();
}
