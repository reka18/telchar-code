//! An oMLX cluster found from fake cluster files (D122), against a fake
//! oMLX head on 127.0.0.1: the key goes nowhere until the head's address
//! is confirmed, and then only there; outside a cluster, today's `omlx`
//! with a `host:port` works as before.
//!
//! Nothing here reads the real `~/.omlx`, `~/.ssh` or config, starts ssh
//! or curl, or contacts anything but 127.0.0.1.

use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};
use telchar_core::config::Config;
use telchar_core::providers::local::{self, Probe};
use telchar_core::providers::omlx_cluster::{self as cluster, Needs, Places, Source, Via, ID};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const KEY: &str = "test-cluster-key";

/// The route in use is the process's: these tests take turns.
static ROUTE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A fake oMLX: `/health` open, `/v1/models` with the key only. Every
/// request's path and authorization header, as seen.
async fn head() -> (u16, Arc<Mutex<Vec<(String, Option<String>)>>>) {
    // The fake head is on this machine (a real cluster's never is).
    cluster::accept_loopback_heads_for_tests();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let log = log.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 16384];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]).to_string();
                let path = text.split_whitespace().nth(1).unwrap_or("").to_string();
                let auth = text.lines().find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case("authorization")
                        .then(|| v.trim().to_string())
                });
                log.lock().unwrap().push((path.clone(), auth.clone()));
                let (status, body) = match (path.as_str(), auth.as_deref()) {
                    ("/health", _) => (200, json!({"status": "healthy", "engine_pool": {}})),
                    ("/v1/models", Some(a)) if a == format!("Bearer {KEY}") => (
                        200,
                        json!({"object": "list", "data": [
                            {"id": "cluster-model", "object": "model", "owned_by": "omlx", "max_model_len": 65536}
                        ]}),
                    ),
                    _ => (401, json!({"detail": "API key required"})),
                };
                let body = body.to_string();
                let r = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(r.as_bytes()).await;
            });
        }
    });
    (port, seen)
}

/// A worker's cluster files whose only peer is the head at 127.0.0.1.
fn worker_files(dir: &Path, port: u16) {
    std::fs::create_dir_all(dir).unwrap();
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

fn places(dir: &Path) -> Places {
    Places {
        cluster: dir.to_path_buf(),
        ssh_config: None,
        state: dir.join("state"),
        curl: None,
        ssh: None,
    }
}

fn config(settings: Value) -> Config {
    serde_json::from_value(json!({"providers": {ID: {"settings": settings}}})).unwrap()
}

/// Security (D122's rule): the head is found and asked only `/health`,
/// with no key, until the user confirms its address. Nothing resolves to
/// it, so neither a listing nor a turn can send the key there. Once
/// confirmed, the key goes there, and only there.
#[tokio::test]
async fn the_key_waits_for_the_address_to_be_confirmed() {
    let _g = ROUTE.lock().await;
    cluster::forget_route();
    let (port, seen) = head().await;
    let d = tempfile::tempdir().unwrap();
    worker_files(&d.path().join("cluster"), port);
    let p = places(&d.path().join("cluster"));
    let at = format!("127.0.0.1:{port}");

    let c = config(json!({"apiKey": KEY}));
    let n = cluster::prepare(&c, &p).await.unwrap_err();
    assert!(
        matches!(&n, Needs::Confirm(r, Source::Probable) if r.at == at && r.via == Via::Direct),
        "{n:?}"
    );
    assert_eq!(cluster::current_base(), None);
    // The model resolves with no address: nothing can be sent.
    let m = c.resolve_model(&format!("{ID}/cluster-model")).unwrap();
    assert_eq!(m.provider.base_url, "");
    // A listing finds nothing to ask.
    let live = d.path().join("live.json");
    assert!(local::discover_providers(&c, &live, &[ID.to_string()])
        .await
        .is_empty());
    {
        let s = seen.lock().unwrap();
        assert!(!s.is_empty());
        assert!(
            s.iter()
                .all(|(path, auth)| path == "/health" && auth.is_none()),
            "{s:?}"
        );
    }

    // Confirmed: the route is used, and the key goes there.
    let mut c = c;
    cluster::vouch_in_memory(&mut c, &at);
    let r = cluster::prepare(&c, &p).await.unwrap().unwrap();
    assert_eq!(r.base(), format!("http://{at}/v1"));
    assert_eq!(cluster::current_base().as_deref(), Some(r.base().as_str()));
    let m = c.resolve_model(&format!("{ID}/cluster-model")).unwrap();
    assert_eq!(m.provider.base_url, r.base());
    let found = local::discover_providers(&c, &live, &[ID.to_string()]).await;
    assert_eq!(found, [ID.to_string()]);
    assert!(seen
        .lock()
        .unwrap()
        .iter()
        .any(|(path, auth)| path == "/v1/models"
            && auth.as_deref() == Some(&format!("Bearer {KEY}")[..])));
    cluster::forget_route();
}

/// The head moved: a confirmed address doesn't vouch for its new one,
/// which asks again before any key goes there.
#[tokio::test]
async fn a_new_address_asks_again() {
    let _g = ROUTE.lock().await;
    cluster::forget_route();
    let (port, seen) = head().await;
    let d = tempfile::tempdir().unwrap();
    worker_files(d.path(), port);
    // Confirmed: the head's old port.
    let c = config(json!({"apiKey": KEY, "vouched": ["127.0.0.1:1"], "head": "node-head"}));
    let n = cluster::prepare(&c, &places(d.path())).await.unwrap_err();
    assert!(matches!(&n, Needs::Confirm(_, Source::Saved)), "{n:?}");
    assert!(seen.lock().unwrap().iter().all(|(_, a)| a.is_none()));
    assert_eq!(cluster::current_base(), None);
}

/// A `baseURL` set by hand wins: nothing is looked for.
#[tokio::test]
async fn a_base_url_by_hand_wins() {
    let d = tempfile::tempdir().unwrap();
    let c = config(json!({"baseURL": "http://127.0.0.1:1/v1"}));
    assert_eq!(cluster::prepare(&c, &places(d.path())).await, Ok(None));
    let m = c.resolve_model(&format!("{ID}/m")).unwrap();
    assert_eq!(m.provider.base_url, "http://127.0.0.1:1/v1");
}

/// Outside a cluster nothing changes: no cluster row, and `omlx` at a
/// typed `host:port` is asked with its key and lists its models.
#[tokio::test]
async fn host_port_still_works_outside_a_cluster() {
    let (port, seen) = head().await;
    let d = tempfile::tempdir().unwrap();
    // This test process has no cluster files (OMLX_BASE_PATH is under
    // target/), so the cluster isn't listed.
    let c = Config::default();
    assert!(!local::providers(&c).iter().any(|p| p == ID));
    assert!(local::providers(&c).iter().any(|p| p == "omlx"));
    // Its files elsewhere say nothing about this Mac.
    let n = cluster::prepare(&c, &places(&d.path().join("none")))
        .await
        .unwrap_err();
    assert!(matches!(n, Needs::NoCluster(_)), "{n:?}");
    let base = local::base_from_port(&format!("127.0.0.1:{port}")).unwrap();
    let live = d.path().join("live.json");
    let p = local::connect(&c, &live, "omlx", &base, Some(KEY)).await;
    assert_eq!(p, Probe::Listed(1));
    assert!(seen
        .lock()
        .unwrap()
        .iter()
        .any(|(path, a)| path == "/v1/models" && a.is_some()));
}
