//! Finding an oMLX cluster from fake cluster files (D122): the parsers,
//! the role, the ssh config's tunnels, the route search against local fake
//! servers, and the rule that the key goes only to a confirmed address.
//! Nothing here reads the real `~/.omlx`, `~/.ssh` or config, or contacts
//! anything but `127.0.0.1`.

use super::*;
use serde_json::json;
use std::sync::Mutex;

/// The route in use is the process's: tests that set it take turns.
static ROUTE: Mutex<()> = Mutex::new(());

fn devices(list: Value) -> Vec<u8> {
    serde_json::to_vec(&json!({"schema_version": 1, "devices": list})).unwrap()
}

fn device(id: &str, name: &str, port: u16, addrs: &[&str]) -> Value {
    json!({
        "node_id": id,
        "friendly_name": name,
        "paired_at": 1.0,
        "caps": {},
        "http_port": port,
        "last_addrs": addrs,
    })
}

fn write(dir: &Path, name: &str, bytes: &[u8]) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(name), bytes).unwrap();
}

fn deployments(head: &str, worker: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "schema_version": 2,
        "deployments": [{
            "deployment_id": "d1",
            "model": "some-model",
            "hosts": [{"node_id": head, "ssh": "127.0.0.1"}, {"node_id": worker, "ssh": "w"}],
            "assignments": [
                {"node_id": worker, "rank": 1},
                {"node_id": head, "rank": 0},
            ],
        }],
    }))
    .unwrap()
}

fn peer(id: &str, name: &str, port: u16, addrs: &[&str]) -> Peer {
    Peer {
        id: id.into(),
        name: name.into(),
        http_port: port,
        addrs: addrs.iter().map(|a| a.parse().unwrap()).collect(),
        skipped: vec![],
    }
}

// ----------------------------------------------------------------- files

/// oMLX's own shape reads as peers with their ports and addresses.
#[test]
fn devices_in_omlx_shape_are_read() {
    let (peers, notes) = parse_devices(&devices(json!([
        device(
            "node-head",
            "head-mac",
            8000,
            &["192.0.2.10", "2001:db8::10"]
        ),
        device("node-b", "other-mac", 8100, &[]),
    ])))
    .unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(peers.len(), 2);
    assert_eq!(
        peers[0],
        peer(
            "node-head",
            "head-mac",
            8000,
            &["192.0.2.10", "2001:db8::10"]
        )
    );
    assert_eq!(peers[1].http_port, 8100);
    // No http_port: oMLX's default.
    let (p, _) = parse_devices(&devices(json!([{"node_id": "n1", "last_addrs": []}]))).unwrap();
    assert_eq!(p[0].http_port, DEFAULT_HTTP_PORT);
    assert_eq!(p[0].name, "n1", "no name: the id");
}

/// Security: an address must be an IP literal. A name, something shaped
/// like an ssh or curl option, spaces, a zone or a port are skipped, and
/// said so; none of them can reach ssh or curl.
#[test]
fn hostile_addresses_are_skipped() {
    let (peers, _) = parse_devices(&devices(json!([device(
        "node-a",
        "a",
        8000,
        &[
            "-oProxyCommand=touch /tmp/x",
            "--help",
            "head.local",
            " 192.0.2.1",
            "192.0.2.1 -p 1",
            "192.0.2.1:22",
            "fe80::1%en0",
            "",
            "192.0.2.7",
            "192.0.2.7",
        ]
    )])))
    .unwrap();
    assert_eq!(peers[0].addrs, vec!["192.0.2.7".parse::<IpAddr>().unwrap()]);
    assert_eq!(peers[0].skipped.len(), 8, "{:?}", peers[0].skipped);
    // A non-string address is skipped too.
    let (p, _) = parse_devices(&devices(
        json!([{"node_id": "n", "last_addrs": [1, null, {"a": 1}]}]),
    ))
    .unwrap();
    assert!(p[0].addrs.is_empty());
    assert_eq!(p[0].skipped.len(), 3);
}

/// Names are shown without control or format characters, capped.
#[test]
fn names_are_cleaned_and_capped() {
    let long = "x".repeat(500);
    let (p, _) = parse_devices(&devices(json!([
        device("n1", "evil\u{1b}[2J\u{202e}name\n", 8000, &[]),
        device("n2", &long, 8000, &[]),
        device("n3", "\u{200b}\u{0007}", 8000, &[]),
    ])))
    .unwrap();
    assert_eq!(p[0].name, "evil[2Jname");
    assert_eq!(p[1].name.chars().count(), MAX_NAME + 1);
    assert_eq!(p[2].name, "n3", "a name with nothing printable: the id");
}

/// Negative: a file that isn't the shape expected is no cluster, with why.
#[test]
fn malformed_devices_files_say_why() {
    let cases: &[(&[u8], &str)] = &[
        (b"", "not JSON"),
        (b"{", "not JSON"),
        (b"[]", "not a JSON object"),
        (b"{}", "no devices list"),
        (br#"{"devices": {}}"#, "no devices list"),
        (
            br#"{"schema_version": 2, "devices": []}"#,
            "schema version 2",
        ),
        (
            br#"{"schema_version": "1", "devices": []}"#,
            "schema version",
        ),
    ];
    for (bytes, why) in cases {
        let e = parse_devices(bytes).unwrap_err();
        assert!(
            e.contains(why),
            "{e} for {:?}",
            String::from_utf8_lossy(bytes)
        );
    }
    let twice = devices(json!([
        device("n", "a", 8000, &[]),
        device("n", "b", 8000, &[])
    ]));
    assert!(parse_devices(&twice).unwrap_err().contains("twice"));
}

/// Edge: a device without a valid node id is skipped; a bad port uses the
/// default; past 64 devices the rest are left out, with a note.
#[test]
fn odd_devices_are_skipped_or_defaulted() {
    let (p, notes) = parse_devices(&devices(json!([
        {"node_id": "../../etc", "last_addrs": []},
        {"node_id": 7},
        {"friendly_name": "no id"},
        "not an object",
        {"node_id": "ok", "http_port": 70000},
        {"node_id": "ok2", "http_port": true},
    ])))
    .unwrap();
    let ids: Vec<&str> = p.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["ok", "ok2"]);
    assert!(p.iter().all(|p| p.http_port == DEFAULT_HTTP_PORT));
    assert_eq!(notes.len(), 6, "{notes:?}");
    let many: Vec<Value> = (0..200)
        .map(|i| device(&format!("n{i}"), "x", 8000, &[]))
        .collect();
    let (p, notes) = parse_devices(&devices(Value::Array(many))).unwrap();
    assert_eq!(p.len(), MAX_PEERS);
    assert!(notes[0].contains("only the first 64"));
}

#[test]
fn node_ids_have_omlx_shape() {
    for ok in ["a", "node-1", "A.b_c-d", &"x".repeat(128)] {
        assert!(valid_node_id(ok), "{ok}");
    }
    for bad in [
        "",
        "-a",
        ".a",
        "..",
        "a/b",
        "a b",
        "a\0",
        "é",
        &"x".repeat(129),
    ] {
        assert!(!valid_node_id(bad), "{bad:?}");
    }
}

/// The head of each deployment is its rank 0, else its first host.
#[test]
fn deployments_name_the_head() {
    let d = parse_deployments(&deployments("node-head", "node-w")).unwrap();
    assert_eq!(d.heads.iter().collect::<Vec<_>>(), ["node-head"]);
    assert!(d.nodes.contains("node-w"));
    let hosts_only = json!({"deployments": [{"hosts": [{"node_id": "h"}, {"node_id": "w"}]}]});
    let d = parse_deployments(&serde_json::to_vec(&hosts_only).unwrap()).unwrap();
    assert_eq!(d.heads.iter().collect::<Vec<_>>(), ["h"]);
    assert!(parse_deployments(br#"{"schema_version": 9, "deployments": []}"#).is_err());
    assert!(parse_deployments(b"[1]").is_err());
    // Ranks that aren't numbers, and ids that aren't node ids, are ignored.
    let odd = json!({"deployments": [{"assignments": [
        {"node_id": "-bad", "rank": 0}, {"node_id": "w", "rank": "0"}
    ]}]});
    let d = parse_deployments(&serde_json::to_vec(&odd).unwrap()).unwrap();
    assert!(d.heads.is_empty());
}

/// Negative: missing folder, a FIFO, a file too large and a folder in the
/// file's place are no cluster, never a hang or a panic.
#[test]
fn unreadable_files_are_no_cluster() {
    let d = tempfile::tempdir().unwrap();
    let e = read_files(&d.path().join("nope")).unwrap_err();
    assert!(e.contains("no cluster files here"), "{e}");
    // Too large.
    let big = d.path().join("big");
    write(&big, "devices.json", &vec![b' '; MAX_FILE as usize + 1]);
    assert!(read_files(&big).unwrap_err().contains("larger than"));
    // A folder.
    let folder = d.path().join("folder");
    std::fs::create_dir_all(folder.join("devices.json")).unwrap();
    assert!(read_files(&folder)
        .unwrap_err()
        .contains("not a regular file"));
    // A FIFO: opening it would block.
    #[cfg(unix)]
    {
        let fifo = d.path().join("fifo");
        std::fs::create_dir_all(&fifo).unwrap();
        let p = std::ffi::CString::new(fifo.join("devices.json").to_str().unwrap()).unwrap();
        // SAFETY: a valid C string path in a temp folder.
        assert_eq!(unsafe { libc::mkfifo(p.as_ptr(), 0o600) }, 0);
        assert!(read_files(&fifo)
            .unwrap_err()
            .contains("not a regular file"));
    }
}

/// A broken helper file (identity, deployments) is a note, not the end.
#[test]
fn broken_helper_files_are_notes() {
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        "devices.json",
        &devices(json!([device("node-h", "h", 8000, &[])])),
    );
    write(d.path(), "deployments.json", b"{nope");
    write(
        d.path(),
        "identity.json",
        br#"{"schema_version": 1, "node_id": "../x"}"#,
    );
    let f = read_files(d.path()).unwrap();
    assert_eq!(f.peers.len(), 1);
    assert!(f.deployments.is_none() && f.own.is_none());
    assert_eq!(f.notes.len(), 2, "{:?}", f.notes);
}

// ------------------------------------------------------------------ role

fn files(dir: &Path) -> Files {
    read_files(dir).unwrap()
}

/// The head: its own deployment file names its id (from the identity
/// file) as rank 0.
#[test]
fn the_head_is_the_mac_its_deployment_names() {
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        "devices.json",
        &devices(json!([device("node-w", "worker-mac", 8000, &[])])),
    );
    write(
        d.path(),
        "deployments.json",
        &deployments("node-me", "node-w"),
    );
    write(
        d.path(),
        "identity.json",
        br#"{"schema_version": 1, "node_id": "node-me", "friendly_name": "me", "created_at": 1}"#,
    );
    assert_eq!(role(&files(d.path()), None), Role::Head);
    // Without an identity file, its own id is the ranked one that isn't a peer.
    std::fs::remove_file(d.path().join("identity.json")).unwrap();
    let f = files(d.path());
    assert_eq!(f.own.as_deref(), Some("node-me"));
    assert_eq!(role(&f, None), Role::Head);
}

/// A worker whose deployment file names a peer as head.
#[test]
fn a_worker_finds_its_head_in_the_deployment() {
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        "devices.json",
        &devices(json!([
            device("node-x", "x-mac", 8000, &[]),
            device("node-head", "head-mac", 8000, &["192.0.2.10"]),
        ])),
    );
    write(
        d.path(),
        "deployments.json",
        &deployments("node-head", "node-me"),
    );
    write(d.path(), "identity.json", br#"{"node_id": "node-me"}"#);
    let r = role(&files(d.path()), Some("node-x"));
    assert!(
        matches!(&r, Role::Worker(p, Source::Deployment) if p.id == "node-head"),
        "{r:?}"
    );
    assert_eq!(r.row_name().unwrap(), "oMLX cluster (head-mac)");
    assert!(r.worker());
}

/// One peer and no deployment file: probably the head. Two: the user
/// chooses, and the choice is used once saved; a saved id that isn't a
/// peer any more is ignored.
#[test]
fn without_a_deployment_the_head_is_probable_or_chosen() {
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        "devices.json",
        &devices(json!([device("node-a", "a-mac", 8000, &[])])),
    );
    let r = role(&files(d.path()), None);
    assert!(matches!(&r, Role::Worker(p, Source::Probable) if p.id == "node-a"));
    write(
        d.path(),
        "devices.json",
        &devices(json!([
            device("node-a", "a-mac", 8000, &[]),
            device("node-b", "b-mac", 8000, &[])
        ])),
    );
    let r = role(&files(d.path()), None);
    assert!(matches!(&r, Role::Choose(p) if p.len() == 2));
    assert_eq!(r.row_name().unwrap(), "oMLX cluster (choose the head)");
    let r = role(&files(d.path()), Some("node-b"));
    assert!(matches!(&r, Role::Worker(p, Source::Saved) if p.id == "node-b"));
    let r = role(&files(d.path()), Some("node-gone"));
    assert!(matches!(r, Role::Choose(_)));
}

/// Outside a cluster: no files, or no peers; the row isn't listed.
#[test]
fn outside_a_cluster_nothing_is_listed() {
    let d = tempfile::tempdir().unwrap();
    let c = crate::config::Config::default();
    let r = detect_in(&c, d.path());
    assert!(matches!(&r, Role::Outside(why) if why.contains("no cluster files")));
    assert!(!listed(&c, &r));
    assert!(r.row_name().is_none());
    write(d.path(), "devices.json", &devices(json!([])));
    assert!(
        matches!(detect_in(&c, d.path()), Role::Outside(why) if why.contains("no paired peers"))
    );
}

// ------------------------------------------------------------- ssh config

#[test]
fn local_forwards_are_read_from_the_ssh_config() {
    let text = "\
Host head
  HostName 192.0.2.10
  LocalForward 18000 127.0.0.1:8000
  localforward=localhost:18001 head-mac:8000
  LocalForward 192.0.2.99:18002 192.0.2.10:8000
  LocalForward [::1]:18003 [2001:db8::10]:8000
  LocalForward 18004 2001:db8::10/8000
  LocalForward /tmp/sock /tmp/other
  LocalForward 99999 192.0.2.10:8000
  LocalForward 18005
# LocalForward 18006 192.0.2.10:8000
";
    let fw = forwards(text);
    let got: Vec<(u16, &str, u16)> = fw
        .iter()
        .map(|f| (f.local_port, f.host.as_str(), f.port))
        .collect();
    assert_eq!(
        got,
        [
            (18000, "127.0.0.1", 8000),
            (18001, "head-mac", 8000),
            (18004, "2001:db8::10", 8000),
        ]
    );
    let head = peer("node-head", "head-mac", 8000, &["2001:db8::10"]);
    let to: Vec<u16> = forwards_to(&fw, &head)
        .iter()
        .map(|f| f.local_port)
        .collect();
    assert_eq!(to, [18001, 18004], "by name and by address, at its port");
    let other_port = peer("node-head", "head-mac", 9000, &["2001:db8::10"]);
    assert!(forwards_to(&fw, &other_port).is_empty());
}

// ------------------------------------------------------------- the route

/// A fake oMLX (or other) server on 127.0.0.1: what it answers `/health`
/// with, and every request line with its authorization header.
async fn fake(health: &'static str) -> (u16, std::sync::Arc<Mutex<Vec<String>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let log = log.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_string();
                let line = head.lines().next().unwrap_or("").to_string();
                let auth = head
                    .lines()
                    .find(|l| l.to_ascii_lowercase().starts_with("authorization:"))
                    .map(|l| l.to_string());
                log.lock()
                    .unwrap()
                    .push(format!("{line} {}", auth.unwrap_or_default()));
                let body = health;
                let r = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(r.as_bytes()).await;
            });
        }
    });
    (port, seen)
}

const OMLX_HEALTH: &str = r#"{"status": "healthy", "engine_pool": {}}"#;

fn places(dir: &Path, ssh_config: Option<PathBuf>) -> Places {
    Places {
        cluster: dir.to_path_buf(),
        ssh_config,
        state: dir.join("state"),
        curl: None,
        ssh: None,
    }
}

/// A port on 127.0.0.1 nothing listens on.
fn closed_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

/// The head's address that answers as oMLX is found; one where something
/// else answers isn't taken, and only `/health` is asked, with no key.
#[tokio::test]
async fn the_route_is_the_address_that_answers_as_omlx() {
    let (port, seen) = fake(OMLX_HEALTH).await;
    let d = tempfile::tempdir().unwrap();
    let head = peer("node-head", "head-mac", port, &["127.0.0.1"]);
    let r = find(&head, &places(d.path(), None)).await.unwrap();
    assert_eq!(r.at, format!("127.0.0.1:{port}"));
    assert_eq!(r.via, Via::Direct);
    assert_eq!(r.base(), format!("http://127.0.0.1:{port}/v1"));
    let seen = seen.lock().unwrap().clone();
    assert_eq!(
        seen,
        ["GET /health HTTP/1.1 ".to_string()],
        "no key, only /health"
    );
    // vLLM (or anything else) at the address: not a route.
    let (other, _) = fake(r#"{"status": "ok"}"#).await;
    let head = peer("node-head", "head-mac", other, &["127.0.0.1"]);
    assert_eq!(
        find(&head, &places(d.path(), None)).await.unwrap_err(),
        Blocked::NotAnswering
    );
}

/// Nothing answers: the plain reason; no address: said so.
#[tokio::test]
async fn nothing_answering_says_so() {
    let d = tempfile::tempdir().unwrap();
    let head = peer("node-head", "head-mac", closed_port(), &["127.0.0.1"]);
    let b = find(&head, &places(d.path(), None)).await.unwrap_err();
    assert_eq!(b, Blocked::NotAnswering);
    assert_eq!(
        b.message(&head),
        "the head (head-mac) isn't answering at its last known addresses; is oMLX running there?"
    );
    let none = peer("node-head", "head-mac", 8000, &[]);
    assert_eq!(
        find(&none, &places(d.path(), None)).await.unwrap_err(),
        Blocked::NoAddresses
    );
    assert!(Blocked::LocalNetwork
        .message(&head)
        .contains("Privacy & Security → Local Network"));
}

/// Step 2: a tunnel the user already has, from `~/.ssh/config`.
#[tokio::test]
async fn a_users_tunnel_is_the_second_route() {
    let (port, _) = fake(OMLX_HEALTH).await;
    let d = tempfile::tempdir().unwrap();
    let cfg = d.path().join("ssh_config");
    std::fs::write(
        &cfg,
        format!("Host head\n  LocalForward {port} head-mac:8000\n"),
    )
    .unwrap();
    let head = peer("node-head", "head-mac", 8000, &[]);
    let r = find(&head, &places(d.path(), Some(cfg))).await.unwrap();
    assert_eq!(r.via, Via::UserTunnel);
    assert_eq!(r.at, format!("127.0.0.1:{port}"));
}

// ------------------------------------------------------------ the key

fn config_with(vouched: &[&str]) -> crate::config::Config {
    serde_json::from_value(json!({"providers": {ID: {"settings": {"vouched": vouched}}}})).unwrap()
}

/// Security: a route the user hasn't confirmed is never used, so nothing
/// resolves to it and the key has nowhere to go; a confirmed one is, and
/// Telchar's own tunnel always is.
#[test]
fn only_a_confirmed_route_is_used() {
    let _g = ROUTE.lock().unwrap_or_else(|e| e.into_inner());
    forget_route();
    let route = Route {
        head: peer("node-head", "head-mac", 8000, &["192.0.2.10"]),
        at: "192.0.2.10:8000".into(),
        via: Via::Direct,
    };
    let c = config_with(&[]);
    assert_eq!(
        use_route(&c, &route),
        Err(NotVouched(Box::new(route.clone())))
    );
    assert_eq!(current_base(), None);
    assert_eq!(c.provider(ID).unwrap().settings.base_url, None);
    // Another address of the same head is not vouched by this one.
    let c = config_with(&["192.0.2.11:8000"]);
    assert!(use_route(&c, &route).is_err());
    let c = config_with(&["192.0.2.10:8000"]);
    assert_eq!(use_route(&c, &route).unwrap(), "http://192.0.2.10:8000/v1");
    assert_eq!(
        c.provider(ID).unwrap().settings.base_url.as_deref(),
        Some("http://192.0.2.10:8000/v1")
    );
    let own = Route {
        at: "127.0.0.1:41000".into(),
        via: Via::OwnTunnel,
        ..route.clone()
    };
    assert!(use_route(&config_with(&[]), &own).is_ok());
    forget_route();
    assert_eq!(current_base(), None);
}

/// The confirmation names the address and head, and the probable case.
#[test]
fn the_confirmation_says_where_the_key_goes() {
    let route = Route {
        head: peer("node-head", "head-mac", 8000, &["192.0.2.10"]),
        at: "192.0.2.10:8000".into(),
        via: Via::Direct,
    };
    assert_eq!(
        confirm_text(&route, Source::Deployment),
        "Send the cluster's key to 192.0.2.10:8000 (the head, head-mac)?"
    );
    assert!(confirm_text(&route, Source::Probable)
        .ends_with("Telchar thinks head-mac is the head; this Mac has no deployment file."));
}

/// The vouched list grows by one, without repeats, capped.
#[test]
fn vouching_adds_once_and_caps() {
    let mut c = config_with(&["192.0.2.1:8000"]);
    vouch_in_memory(&mut c, "192.0.2.1:8000");
    vouch_in_memory(&mut c, "192.0.2.2:8000");
    assert_eq!(vouched_list(&c), ["192.0.2.1:8000", "192.0.2.2:8000"]);
    for i in 0..100 {
        vouch_in_memory(&mut c, &format!("192.0.2.{i}:9000"));
    }
    let l = vouched_list(&c);
    assert_eq!(l.len(), MAX_VOUCHED);
    assert_eq!(l.last().unwrap(), "192.0.2.99:9000");
}

/// What is saved goes in the global config, comments kept: the vouched
/// list, the head's id and the tunnel's yes; a forgotten head is null.
#[test]
fn settings_are_saved_in_the_global_config() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(
        d.path().join("telchar.jsonc"),
        "{\n  // mine\n  \"model\": \"x/y\"\n}\n",
    )
    .unwrap();
    let c = config_with(&["192.0.2.1:8000"]);
    save_vouched(d.path(), &c, "192.0.2.2:8000").unwrap();
    save_head(d.path(), "node-head").unwrap();
    save_tunnel(d.path()).unwrap();
    assert!(save_head(d.path(), "../evil").is_err());
    let text = std::fs::read_to_string(d.path().join("telchar.jsonc")).unwrap();
    assert!(text.contains("// mine"));
    let v: Value = serde_json::from_str(&crate::config::strip_jsonc(&text)).unwrap();
    let s = &v["providers"][ID]["settings"];
    assert_eq!(s["vouched"], json!(["192.0.2.1:8000", "192.0.2.2:8000"]));
    assert_eq!(s["head"], "node-head");
    assert_eq!(s["tunnel"], true);
    assert!(s.get("baseURL").is_none(), "never an address to find it by");
    let mut c: crate::config::Config = serde_json::from_value(v.clone()).unwrap();
    forget_head(d.path(), &mut c).unwrap();
    let text = std::fs::read_to_string(d.path().join("telchar.jsonc")).unwrap();
    let v: Value = serde_json::from_str(&crate::config::strip_jsonc(&text)).unwrap();
    assert_eq!(v["providers"][ID]["settings"]["head"], Value::Null);
}

/// Security: a config other than the global file can't vouch for an
/// address, choose the head or turn the tunnel on.
#[test]
fn only_the_global_config_vouches() {
    let mut v = json!({"providers": {ID: {"settings": {
        "vouched": ["192.0.2.66:8000"], "head": "node-x", "tunnel": true, "baseURL": "http://x/v1"
    }}}});
    let mut warnings = vec![];
    crate::config::strip_cluster(&mut v, "a file", &mut warnings);
    let s = &v["providers"][ID]["settings"];
    assert!(s.get("vouched").is_none() && s.get("head").is_none() && s.get("tunnel").is_none());
    assert_eq!(
        s["baseURL"], "http://x/v1",
        "a baseURL set by hand stays, as for omlx"
    );
    assert_eq!(warnings.len(), 3);
}

/// Unconfirmed: `prepare` finds the head but uses nothing and sends no
/// key; it says what to do.
#[tokio::test]
async fn prepare_asks_before_a_new_address() {
    let (port, seen) = fake(OMLX_HEALTH).await;
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        "devices.json",
        &devices(json!([device("node-h", "head-mac", port, &["127.0.0.1"])])),
    );
    let c = config_with(&[]);
    // `Confirm` means `use_route` refused it: nothing resolves to it.
    let n = prepare(&c, &places(d.path(), None)).await.unwrap_err();
    assert!(
        matches!(&n, Needs::Confirm(r, Source::Probable) if r.at == format!("127.0.0.1:{port}"))
    );
    assert!(n.message().contains("haven't confirmed"), "{}", n.message());
    assert!(seen
        .lock()
        .unwrap()
        .iter()
        .all(|l| l.starts_with("GET /health") && !l.contains("uthorization")));
}

// ------------------------------------------------------- bounded property

/// A tiny deterministic generator.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn pick<'a, T>(&mut self, xs: &'a [T]) -> &'a T {
        &xs[(self.next() % xs.len() as u64) as usize]
    }
}

/// Bounded property: whatever the cluster files hold (random JSON built
/// from hostile pieces, and random bytes), the parsers never panic, and
/// every peer read has a node id of oMLX's shape, at most 16 IP-literal
/// addresses, a printable capped name; at most 64 peers.
#[test]
fn the_parsers_hold_on_any_input() {
    let strings = [
        "",
        "-oProxyCommand=x",
        "192.0.2.1",
        "::1",
        "fe80::1%lo0",
        "a b",
        "\u{1b}[0m",
        "\u{202e}",
        "node-1",
        "../..",
        "256.1.1.1",
        "2001:db8::1",
        "x".repeat(300).leak(),
    ];
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    fn value(r: &mut Rng, strings: &[&str], depth: u32) -> Value {
        match r.next() % if depth > 3 { 5 } else { 8 } {
            0 => Value::Null,
            1 => json!(r.next().is_multiple_of(3)),
            2 => json!((r.next() % 70000) as i64 - 10),
            3 => json!(f64::from_bits(r.next() % (1 << 62))),
            4 => json!(r.pick(strings)),
            5 => Value::Array(
                (0..r.next() % 20)
                    .map(|_| value(r, strings, depth + 1))
                    .collect(),
            ),
            _ => {
                let keys = [
                    "node_id",
                    "friendly_name",
                    "http_port",
                    "last_addrs",
                    "devices",
                    "deployments",
                    "assignments",
                    "hosts",
                    "rank",
                    "schema_version",
                ];
                let mut m = serde_json::Map::new();
                for _ in 0..r.next() % 8 {
                    m.insert(r.pick(&keys).to_string(), value(r, strings, depth + 1));
                }
                Value::Object(m)
            }
        }
    }
    for i in 0..3000 {
        let bytes = if i % 5 == 0 {
            (0..rng.next() % 512).map(|_| rng.next() as u8).collect()
        } else {
            let mut v = value(&mut rng, &strings, 0);
            if i % 2 == 0 {
                v = json!({"schema_version": 1, "devices": v});
            }
            serde_json::to_vec(&v).unwrap()
        };
        if let Ok((peers, _)) = parse_devices(&bytes) {
            assert!(peers.len() <= MAX_PEERS);
            for p in &peers {
                assert!(valid_node_id(&p.id), "{:?}", p.id);
                assert!(p.addrs.len() <= MAX_ADDRS);
                assert!(p.http_port >= 1);
                assert!(p.name.chars().count() <= MAX_NAME + 1);
                assert!(!p
                    .name
                    .chars()
                    .any(|c| c.is_control() || crate::unicode::format_char(c)));
                assert!(p.skipped.iter().all(|s| !s.chars().any(|c| c.is_control())));
            }
        }
        let _ = parse_deployments(&bytes);
        let _ = parse_identity(&bytes);
        let _ = forwards(&String::from_utf8_lossy(&bytes));
    }
}
