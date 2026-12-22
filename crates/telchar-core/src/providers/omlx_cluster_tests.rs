//! Finding an oMLX cluster from fake cluster files (D122): the parsers,
//! the role, the ssh config's tunnels, the route search against local fake
//! servers, and the rule that the key goes only to a confirmed address.
//! Nothing here reads the real `~/.omlx`, `~/.ssh` or config, or contacts
//! anything but `127.0.0.1`.

use super::*;
use serde_json::json;
use std::sync::Mutex;

/// The route in use is the process's: tests that set it take turns.
pub(crate) static ROUTE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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

/// Review of #317: a head's address is never this Mac's loopback, the
/// unspecified address, multicast or broadcast, also IPv4-mapped; each is
/// skipped with a note.
#[test]
fn addresses_that_cant_be_the_head_are_skipped() {
    let bytes = devices(json!([device(
        "node-a",
        "a",
        8000,
        &[
            "127.0.0.1",
            "127.1.2.3",
            "::1",
            "::ffff:127.0.0.1",
            "0.0.0.0",
            "::",
            "224.0.0.1",
            "ff02::1",
            "255.255.255.255",
            "::ffff:0.0.0.0",
            "192.0.2.7",
        ]
    )]));
    let (p, notes) = parse_devices_with(&bytes, false).unwrap();
    assert_eq!(p[0].addrs, vec!["192.0.2.7".parse::<IpAddr>().unwrap()]);
    assert_eq!(notes.len(), 10, "{notes:?}");
    assert!(notes[0].contains("loopback"), "{notes:?}");
    // The test seam takes loopback only, nothing else.
    let (p, _) = parse_devices_with(&bytes, true).unwrap();
    assert_eq!(p[0].addrs.len(), 5);
}

/// Review of #317: a symlinked cluster file isn't followed.
#[cfg(unix)]
#[test]
fn a_symlinked_file_isnt_read() {
    let d = tempfile::tempdir().unwrap();
    let real = d.path().join("elsewhere.json");
    std::fs::write(&real, devices(json!([device("n", "a", 8000, &[])]))).unwrap();
    let dir = d.path().join("cluster");
    std::fs::create_dir_all(&dir).unwrap();
    std::os::unix::fs::symlink(&real, dir.join("devices.json")).unwrap();
    let e = read_files(&dir).unwrap_err();
    assert!(e.contains("symlink"), "{e}");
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
    let _g = ROUTE.blocking_lock();
    forget_route();
    let route = Route {
        head: peer("node-head", "head-mac", 8000, &["192.0.2.10"]),
        at: "192.0.2.10:8000".into(),
        via: Via::Direct,
        tunnel: None,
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
    // Telchar's own tunnel is vouched for by its ssh, and only while that
    // runs as started: one whose ssh is gone is forgotten before use.
    let own = Route {
        at: "127.0.0.1:41000".into(),
        via: Via::OwnTunnel,
        tunnel: None,
        ..route.clone()
    };
    assert!(
        use_route(&config_with(&[]), &own).is_err(),
        "no tunnel, no route"
    );
    let gone = super::super::omlx_tunnel::Registration {
        ssh_pid: i32::MAX as u32 - 7,
        ssh_start: 1,
        local_port: 41000,
        http_port: 8000,
        owner_pid: std::process::id(),
        owner_start: 1,
    };
    // Issue #444: the ssh check refuses the gone ssh before any lsof runs;
    // the fake (which would even name the gone ssh) only keeps the real
    // lsof out, and is never called.
    #[cfg(target_os = "macos")]
    let lsof_dir = tempfile::tempdir().unwrap();
    #[cfg(target_os = "macos")]
    let _f = {
        let fake = fake_lsof(lsof_dir.path());
        lsof_answer(lsof_dir.path(), &[gone.ssh_pid]);
        FakeLsof::set(&fake, std::time::Duration::from_secs(5))
    };
    let own = Route {
        tunnel: Some(gone),
        ..own
    };
    assert!(use_route(&config_with(&[]), &own).is_ok());
    assert!(!check_current(), "its ssh isn't running");
    #[cfg(target_os = "macos")]
    assert_eq!(lsof_calls(lsof_dir.path()), 0, "refused before lsof");
    assert_eq!(current_base(), None, "so it is forgotten");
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
        tunnel: None,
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
    // Another Telchar saved an address since this one loaded its config:
    // it is kept.
    std::fs::write(
        d.path().join("telchar.jsonc"),
        format!("{{\n  // mine\n  \"model\": \"x/y\", \"providers\": {{\"{ID}\": {{\"settings\": {{\"vouched\": [\"192.0.2.1:8000\"]}}}}}}\n}}\n"),
    )
    .unwrap();
    save_vouched(d.path(), "192.0.2.2:8000").unwrap();
    save_vouched(d.path(), "192.0.2.2:8000").unwrap();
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
}

/// Security: a config other than the global file can't vouch for an
/// address, choose the head or turn the tunnel on.
#[test]
fn only_the_global_config_vouches() {
    let mut v = json!({"providers": {ID: {"local": true, "name": "kept", "settings": {
        "vouched": ["192.0.2.66:8000"], "head": "node-x", "tunnel": true, "baseURL": "http://x/v1",
        "base_url": "http://y/v1"
    }}}});
    let mut warnings = vec![];
    crate::config::strip_cluster(&mut v, "a file", &mut warnings);
    let p = &v["providers"][ID];
    let s = &p["settings"];
    for k in ["vouched", "head", "tunnel", "baseURL", "base_url"] {
        assert!(s.get(k).is_none(), "{k}");
    }
    assert!(p.get("local").is_none());
    assert_eq!(p["name"], "kept", "the rest stays");
    assert_eq!(warnings.len(), 6);
}

/// Unconfirmed: `prepare` finds the head but uses nothing and sends no
/// key; it says what to do.
#[tokio::test]
async fn prepare_asks_before_a_new_address() {
    accept_loopback_heads_for_tests();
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

// ------------------------------------------------------ Telchar's tunnel

/// A fake `ssh` (Python, run directly so its pid is the listener's): it
/// takes `-L 127.0.0.1:<port>:…`, listens there and answers as oMLX,
/// noting each start in `spawns` and each request's head in `seen`, both
/// beside it. `None` without Python.
#[cfg(target_os = "macos")]
fn fake_ssh(dir: &Path) -> Option<PathBuf> {
    let o = std::process::Command::new("python3")
        .args(["-c", "import sys; print(sys.executable)"])
        .output()
        .ok()?;
    let py = String::from_utf8_lossy(&o.stdout).trim().to_string();
    if !o.status.success() || py.is_empty() {
        return None;
    }
    let p = dir.join("fake-ssh");
    std::fs::write(
        &p,
        format!(
            r#"#!{py}
import os, socket, sys
args = sys.argv[1:]
spec = args[args.index("-L") + 1]
port = int(spec.split(":")[1])
here = os.path.dirname(os.path.abspath(__file__))
with open(os.path.join(here, "spawns"), "a") as f:
    f.write(spec + "\n")
with open(os.path.join(here, "pids"), "a") as f:
    f.write("%d\n" % os.getpid())
try:
    mode = open(os.path.join(here, "mode")).read().strip()
except OSError:
    mode = ""
if mode == "fork" and os.fork() != 0:
    # Like ssh that hasn't bound yet, while another process holds the port.
    import time
    while True:
        time.sleep(1)
s = socket.socket()
s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
s.bind(("127.0.0.1", port))
s.listen(16)
body = b'{{"status": "healthy", "engine_pool": {{}}}}'
while True:
    c, _ = s.accept()
    data = c.recv(65536)
    with open(os.path.join(here, "seen"), "ab") as f:
        f.write(data.split(b"\r\n\r\n")[0] + b"\n--\n")
    c.sendall(b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: %d\r\nconnection: close\r\n\r\n" % len(body) + body)
    c.close()
"#
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    Some(p)
}

/// Stops this process's tunnels however the test ends.
#[cfg(target_os = "macos")]
struct StopTunnels;
#[cfg(target_os = "macos")]
impl Drop for StopTunnels {
    fn drop(&mut self) {
        super::super::omlx_tunnel::stop_owned();
        forget_route();
    }
}

#[cfg(target_os = "macos")]
fn spawns(dir: &Path) -> usize {
    std::fs::read_to_string(dir.join("spawns"))
        .map(|s| s.lines().count())
        .unwrap_or(0)
}

/// Review of #317: what listens on a port is known by its pid; another
/// process's listener isn't taken for it. Issue #355: a failure says what
/// lsof answered. macOS sets close-on-exec on a new socket only after
/// creating it, so a child another test spawns in between holds the
/// listener too, and lsof rightly names both: that, and only that, is
/// tried again with a fresh listener.
#[cfg(target_os = "macos")]
#[test]
fn a_listener_is_known_by_its_pid() {
    use super::super::omlx_tunnel::{listener, Listener};
    let me = std::process::id();
    let mut answers = Vec::new();
    for _ in 0..3 {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let a = listener(port, me);
        if a == Listener::Is {
            assert!(
                matches!(listener(port, me + 1), Listener::Other(p) if p.contains(&me)),
                "another pid's question"
            );
            drop(l);
            assert_eq!(listener(port, me), Listener::Other(vec![]), "closed");
            return;
        }
        let shared = matches!(&a, Listener::Other(p) if p.contains(&me));
        let others = match &a {
            Listener::Other(pids) => pids
                .iter()
                .filter(|p| **p != me)
                .filter_map(|p| {
                    let o = std::process::Command::new("/bin/ps")
                        .args(["-o", "pid=,ppid=,command=", "-p", &p.to_string()])
                        .output()
                        .ok()?;
                    Some(String::from_utf8_lossy(&o.stdout).trim().to_string())
                })
                .collect::<Vec<_>>(),
            _ => vec![],
        };
        answers.push(format!("lsof: {a:?}, the others: {others:?}"));
        if !shared {
            break;
        }
    }
    panic!("lsof didn't name this process (pid {me}) alone: {answers:#?}");
}

/// A fake `lsof` in `dir` that does what the file `lsof-mode` there says,
/// counting its calls in `calls`: `fail` (an error, always), `fail N` (an
/// error for the first N calls), `slow` (never answers, nor does the child
/// it starts; both pids go to `slow-pids`, as `lsof <pid>` and
/// `child <pid>`), `nonzero` (the answer, exit
/// 1), `extra` (the answer and pid 1), `extra N` (that for the first N
/// calls), `flood` (the answer, 20000 times). The answer is the file
/// `answer-port-<port>` there for the port asked about if there is one
/// (see [`lsof_answer_port`]), else the file `answer` there if there is
/// one (see [`lsof_answer`]), else the fake ssh's started last if the
/// file `answer-ssh` is there (see [`lsof_answer_last_ssh`]), else the
/// real lsof's.
///
/// Issue #442: a call is recorded first, and a slow one's pids next, with
/// shell builtins only, so a fake stopped at a short timeout has already
/// been counted (a `$(...)` before them forks and can take that long on a
/// busy Mac).
#[cfg(target_os = "macos")]
fn fake_lsof(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join("lsof");
    std::fs::write(
        &p,
        r#"#!/bin/sh
here=${0%/*}
echo x >> "$here/calls"
mode=
if [ -f "$here/lsof-mode" ]; then read -r mode < "$here/lsof-mode"; fi
if [ "$mode" = slow ]; then echo "lsof $$" >> "$here/slow-pids"; /bin/sleep 30 & echo "child $!" >> "$here/slow-pids"; wait; exit 0; fi
n=$(wc -l < "$here/calls" | tr -d ' ')
answer() {
  asked=
  for a in "$@"; do
    case "$a" in -iTCP@127.0.0.1:*) asked=${a#-iTCP@127.0.0.1:};; esac
  done
  if [ -n "$asked" ] && [ -f "$here/answer-port-$asked" ]; then cat "$here/answer-port-$asked"
  elif [ -f "$here/answer" ]; then cat "$here/answer"
  elif [ -f "$here/answer-ssh" ]; then
    ssh=$(cat "$here/answer-ssh")
    port=$(tail -n 1 "$ssh/spawns" | cut -d: -f2)
    for a in "$@"; do
      if [ "$a" = "-iTCP@127.0.0.1:$port" ]; then tail -n 1 "$ssh/pids"; fi
    done
  else /usr/sbin/lsof "$@"; fi
}
case "$mode" in
  fail) echo "lsof: something failed" >&2; exit 2;;
  "fail "*) if [ "$n" -le "${mode#fail }" ]; then echo "lsof: something failed" >&2; exit 2; fi;;
  nonzero) answer "$@"; echo "lsof: WARNING: something else" >&2; exit 1;;
  extra) answer "$@"; echo 1; exit 0;;
  "extra "*) if [ "$n" -le "${mode#extra }" ]; then answer "$@"; echo 1; exit 0; fi;;
  flood) answer "$@" > "$here/flood-one"; awk '{ l[NR] = $0 } END { for (i = 0; i < 20000; i++) for (j = 1; j <= NR; j++) print l[j] }' "$here/flood-one"; exit 0;;
esac
answer "$@"
"#,
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

/// Writes `text` to `dir`/`name` whole: a fake lsof reading it at any
/// moment sees the old contents or the new, never a file cut short (issue
/// #444).
#[cfg(target_os = "macos")]
fn write_whole(dir: &Path, name: &str, text: &str) {
    let tmp = dir.join(format!(".{name}.tmp"));
    std::fs::write(&tmp, text).unwrap();
    std::fs::rename(&tmp, dir.join(name)).unwrap();
}

/// Sets the fake lsof's mode and its call count to 0.
#[cfg(target_os = "macos")]
fn lsof_mode(dir: &Path, mode: &str) {
    write_whole(dir, "lsof-mode", mode);
    let _ = std::fs::remove_file(dir.join("calls"));
}

/// Makes the fake lsof in `dir` answer `pids`, one per line, whatever
/// listens on the port: what the real one names can include another
/// process that holds the listener for a moment (a child of another test,
/// between its fork and exec).
#[cfg(target_os = "macos")]
fn lsof_answer(dir: &Path, pids: &[u32]) {
    let out: String = pids.iter().map(|p| format!("{p}\n")).collect();
    write_whole(dir, "answer", &out);
}

/// Makes the fake lsof in `dir` answer `pids` about `port` alone, before
/// any other answer it has (issue #444).
#[cfg(target_os = "macos")]
fn lsof_answer_port(dir: &Path, port: u16, pids: &[u32]) {
    let out: String = pids.iter().map(|p| format!("{p}\n")).collect();
    write_whole(dir, &format!("answer-port-{port}"), &out);
}

/// Makes the fake lsof in `dir` answer, about the port of the fake ssh in
/// `ssh_dir` started last, that ssh's pid, whatever listens there, and
/// nothing about any other port: [`lsof_answer`] for a pid known only once
/// a test's code has started it (the fake ssh writes its forward and pid
/// before it listens).
#[cfg(target_os = "macos")]
fn lsof_answer_last_ssh(dir: &Path, ssh_dir: &Path) {
    write_whole(dir, "answer-ssh", ssh_dir.to_str().unwrap());
}

#[cfg(target_os = "macos")]
fn lsof_calls(dir: &Path) -> usize {
    std::fs::read_to_string(dir.join("calls"))
        .map(|s| s.lines().count())
        .unwrap_or(0)
}

/// Runs this thread's lsof as `fake`, until dropped.
#[cfg(target_os = "macos")]
struct FakeLsof;
#[cfg(target_os = "macos")]
impl FakeLsof {
    fn set(fake: &Path, timeout: std::time::Duration) -> FakeLsof {
        super::super::omlx_tunnel::test_lsof(Some((fake.to_path_buf(), timeout)));
        FakeLsof
    }
}
#[cfg(target_os = "macos")]
impl Drop for FakeLsof {
    fn drop(&mut self) {
        super::super::omlx_tunnel::test_lsof(None);
    }
}

/// Whether `pid` runs (a zombie doesn't).
#[cfg(target_os = "macos")]
fn runs(pid: u32) -> bool {
    std::process::Command::new("/bin/ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .is_ok_and(|o| {
            let s = String::from_utf8_lossy(&o.stdout);
            o.status.success() && !s.trim().is_empty() && !s.trim().starts_with('Z')
        })
}

/// Issue #355: an lsof that fails once is asked once more, and its second
/// answer counts; one that names another pid is never asked again; one
/// that exits non-zero but names the listener is read; one that prints
/// more than is read can't tell; one that can't be run, or has no time
/// left, isn't run again.
#[cfg(target_os = "macos")]
#[test]
fn lsof_failing_once_is_asked_again_and_another_pid_never() {
    use super::super::omlx_tunnel::{listener, Listener};
    let d = tempfile::tempdir().unwrap();
    let fake = fake_lsof(d.path());
    let _f = FakeLsof::set(&fake, std::time::Duration::from_secs(5));
    let me = std::process::id();
    // Issue #403: the fake answers this process alone, whatever the real
    // lsof would name (see the test above for why that can include
    // another pid), so only the fake's mode tells the cases below apart.
    lsof_answer(d.path(), &[me]);
    let port = 1;
    lsof_mode(d.path(), "");
    assert_eq!(listener(port, me), Listener::Is);
    assert_eq!(lsof_calls(d.path()), 1);

    lsof_mode(d.path(), "fail 1");
    assert_eq!(listener(port, me), Listener::Is, "asked again");
    assert_eq!(lsof_calls(d.path()), 2);

    lsof_mode(d.path(), "fail");
    let a = listener(port, me);
    assert!(
        matches!(&a, Listener::Unknown(w) if w.contains("something failed")),
        "{a:?}"
    );
    assert_eq!(lsof_calls(d.path()), 2, "once more, not more");

    lsof_mode(d.path(), "extra");
    assert_eq!(listener(port, me), Listener::Other(vec![1, me]));
    assert_eq!(
        lsof_calls(d.path()),
        1,
        "another process is never asked again"
    );

    lsof_mode(d.path(), "nonzero");
    assert_eq!(listener(port, me), Listener::Is);

    lsof_mode(d.path(), "flood");
    let a = listener(port, me);
    assert!(
        matches!(&a, Listener::Unknown(w) if w.contains("bytes")),
        "{a:?}"
    );

    // No time left: no lsof runs.
    lsof_mode(d.path(), "");
    let a = super::super::omlx_tunnel::listener_until(port, me, Some(std::time::Instant::now()));
    assert!(matches!(a, Listener::Unknown(_)), "{a:?}");
    assert_eq!(lsof_calls(d.path()), 0);

    // An lsof that can't be run isn't tried again after the pause.
    let _f = FakeLsof::set(&d.path().join("nowhere"), std::time::Duration::from_secs(5));
    let t = std::time::Instant::now();
    let a = listener(port, me);
    assert!(
        matches!(&a, Listener::Unknown(w) if w.contains("can't run")),
        "{a:?}"
    );
    assert!(
        t.elapsed() < std::time::Duration::from_millis(200),
        "no retry"
    );
}

/// Issue #355: an lsof that doesn't answer is stopped at its timeout,
/// asked once more, and then can't tell; nothing of it is left running,
/// not even a child it started (its whole process group is stopped).
#[cfg(target_os = "macos")]
#[test]
fn a_slow_lsof_is_stopped_and_cant_tell() {
    use super::super::omlx_tunnel::{listener, Listener};
    let d = tempfile::tempdir().unwrap();
    let fake = fake_lsof(d.path());
    lsof_mode(d.path(), "slow");
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let me = std::process::id();
    let (tx, rx) = std::sync::mpsc::channel();
    let started = std::time::Instant::now();
    std::thread::spawn(move || {
        // Issue #442: long enough for a busy Mac to start the fake's shell,
        // which records the call before anything else.
        let _f = FakeLsof::set(&fake, std::time::Duration::from_secs(1));
        let _ = tx.send(listener(port, me));
    });
    let answer = rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("lsof's wait is bounded");
    assert!(
        matches!(&answer, Listener::Unknown(w) if w.contains("took over")),
        "{answer:?}"
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    assert_eq!(lsof_calls(d.path()), 2, "asked once more");
    // Each lsof records itself first, then its child: one stopped between
    // starting the child and recording it leaves the child unrecorded, but
    // stopped all the same (its process group is).
    let recorded = std::fs::read_to_string(d.path().join("slow-pids")).unwrap();
    let pid_of = |kind: &str| -> Vec<u32> {
        recorded
            .lines()
            .filter_map(|l| l.strip_prefix(kind))
            .filter_map(|p| p.trim().parse().ok())
            .collect()
    };
    let (lsofs, children) = (pid_of("lsof "), pid_of("child "));
    assert_eq!(lsofs.len(), 2, "two lsofs: {recorded}");
    assert!(children.len() <= 2, "{recorded}");
    let pids: Vec<u32> = lsofs.into_iter().chain(children).collect();
    let mut left = pids.clone();
    for _ in 0..40 {
        left.retain(|p| runs(*p));
        if left.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(left.is_empty(), "still running: {left:?} of {pids:?}");
    drop(l);
}

/// Issue #355: when lsof can't tell whether Telchar's own tunnel is still
/// its ssh's, the key never goes there, and the tunnel, which may be
/// carrying a turn, is neither stopped nor doubled: a check that fails
/// once is asked again and the route kept; one that keeps failing gives no
/// route and starts no ssh, and once lsof answers the same tunnel is used
/// again. Another caller's check that can't tell doesn't stop a tunnel in
/// use. Only a positive "another process listens" replaces it, with one
/// new ssh.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_tunnel_lsof_cant_check_never_gets_the_key_or_a_second_ssh() {
    use super::super::omlx_tunnel as tunnel;
    let _g = ROUTE.lock().await;
    let _stop = StopTunnels;
    let d = tempfile::tempdir().unwrap();
    let Some(ssh) = fake_ssh(d.path()) else {
        eprintln!("no python3: skipped");
        return;
    };
    let lsof_dir = d.path().join("fake-lsof");
    let fake = fake_lsof(&lsof_dir);
    let _f = FakeLsof::set(&fake, std::time::Duration::from_secs(5));
    lsof_mode(&lsof_dir, "");
    let places = Places {
        cluster: d.path().join("cluster"),
        ssh_config: None,
        state: d.path().join("state"),
        curl: None,
        ssh: Some(ssh),
    };
    let head = peer("node-h", "head-mac", 8000, &["192.0.2.10"]);
    let c = config_with(&[]);
    let pids = d.path().join("pids");
    // Issue #441: the fake answers the fake ssh started last, about its
    // port, whatever the real lsof would name (a child of another test, between its fork and
    // exec, can hold the listener too), so only the fake's mode tells the
    // cases below apart.
    lsof_answer_last_ssh(&lsof_dir, d.path());
    // The fake ssh that run, once a stopped one had a moment to go.
    let live = |want: usize| {
        let pids = pids.clone();
        async move {
            let mut n = vec![];
            for _ in 0..40 {
                n = std::fs::read_to_string(&pids)
                    .unwrap_or_default()
                    .lines()
                    .filter_map(|l| l.trim().parse::<u32>().ok())
                    .filter(|p| runs(*p))
                    .collect::<Vec<_>>();
                if n.len() <= want {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            n
        }
    };
    let no_key = || {
        let seen = std::fs::read_to_string(d.path().join("seen")).unwrap_or_default();
        assert!(
            !seen.to_ascii_lowercase().contains("authorization"),
            "{seen}"
        );
    };

    let first = own_tunnel(&c, &places, &head).await.unwrap();
    let reg = first.tunnel.clone().unwrap();
    assert!(check_current());
    assert_eq!(spawns(d.path()), 1);

    // Fails once: asked again, the route is kept.
    lsof_mode(&lsof_dir, "fail 1");
    assert!(check_current(), "a check that failed once is asked again");
    assert_eq!(current_base(), Some(first.base()));

    // Another caller can't tell while the tunnel is in use: it gets no
    // tunnel, and the one in use isn't stopped.
    lsof_mode(&lsof_dir, "fail");
    let e = own_tunnel(&c, &places, &head).await.unwrap_err();
    assert!(e.contains("couldn't check"), "{e}");
    assert_eq!(current_base(), Some(first.base()), "still in use");
    assert!(
        tunnel::answers(reg.local_port).await,
        "still carrying turns"
    );
    assert_eq!(live(1).await, vec![reg.ssh_pid]);

    // Can't tell at use, again and again: no route, nothing sent, no new
    // ssh, the old one left running.
    assert!(!check_current(), "not known to be the tunnel: not used");
    assert_eq!(current_base(), None);
    for _ in 0..3 {
        let e = own_tunnel(&c, &places, &head).await.unwrap_err();
        assert!(e.contains("couldn't check"), "{e}");
        assert_eq!(current_base(), None, "nothing to send the key to");
    }
    assert_eq!(spawns(d.path()), 1, "no second ssh");
    assert_eq!(live(1).await, vec![reg.ssh_pid]);
    no_key();

    // lsof answers again: the same tunnel.
    lsof_mode(&lsof_dir, "");
    let again = own_tunnel(&c, &places, &head).await.unwrap();
    assert_eq!(again.tunnel, Some(reg.clone()));
    assert!(check_current());
    assert_eq!(spawns(d.path()), 1);

    // Another process listens too: the route is forgotten and the tunnel
    // replaced by one new ssh.
    lsof_mode(&lsof_dir, "extra 2");
    assert!(!check_current());
    assert_eq!(current_base(), None);
    let fresh = own_tunnel(&c, &places, &head).await.unwrap();
    let fresh_reg = fresh.tunnel.clone().unwrap();
    assert_ne!(fresh_reg.local_port, reg.local_port);
    assert_eq!(spawns(d.path()), 2);
    assert_eq!(
        live(1).await,
        vec![fresh_reg.ssh_pid],
        "the old ssh was stopped"
    );
    assert!(check_current());
    no_key();
}

/// Review of #317: Telchar's own tunnel starts, is reused, and stops with
/// Telchar. When its ssh dies and something else takes its port, that
/// listener is never taken for the tunnel: the route is forgotten before
/// the key goes there, and a new tunnel is started instead.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn own_tunnel_starts_is_reused_and_never_trusts_a_squatter() {
    use super::super::omlx_tunnel as tunnel;
    let _g = ROUTE.lock().await;
    let _stop = StopTunnels;
    let d = tempfile::tempdir().unwrap();
    let Some(ssh) = fake_ssh(d.path()) else {
        eprintln!("no python3: skipped");
        return;
    };
    let places = Places {
        cluster: d.path().join("cluster"),
        ssh_config: None,
        state: d.path().join("state"),
        curl: None,
        ssh: Some(ssh),
    };
    let head = peer("node-h", "head-mac", 8000, &["192.0.2.10"]);
    let c = config_with(&[]);
    // Issue #444: the fake answers the fake ssh started last, about its
    // port, whatever the real lsof would name (a child of another test,
    // between its fork and exec, can hold the listener too).
    let lsof_dir = d.path().join("fake-lsof");
    let fake = fake_lsof(&lsof_dir);
    let f = FakeLsof::set(&fake, std::time::Duration::from_secs(5));
    lsof_mode(&lsof_dir, "");
    lsof_answer_last_ssh(&lsof_dir, d.path());

    // Started, registered and used.
    let r = own_tunnel(&c, &places, &head).await.unwrap();
    let reg = r.tunnel.clone().unwrap();
    assert_eq!(r.via, Via::OwnTunnel);
    assert_eq!(r.at, format!("127.0.0.1:{}", reg.local_port));
    assert_eq!(current_base(), Some(r.base()));
    assert!(check_current());
    let file = tunnel::registration_path(&places.state, "node-h").unwrap();
    assert!(file.exists());
    assert_eq!(spawns(d.path()), 1);

    // Reused.
    let again = own_tunnel(&c, &places, &head).await.unwrap();
    assert_eq!(again.tunnel.as_ref().unwrap().local_port, reg.local_port);
    assert_eq!(spawns(d.path()), 1, "no second ssh");

    // ssh dies; a squatter takes its port and answers as oMLX.
    // SAFETY: a signal to the fake ssh this test started.
    unsafe { libc::kill(reg.ssh_pid as i32, libc::SIGKILL) };
    let sock = tokio::net::TcpSocket::new_v4().unwrap();
    sock.set_reuseaddr(true).unwrap();
    let mut bound = None;
    for _ in 0..50 {
        if sock
            .bind(format!("127.0.0.1:{}", reg.local_port).parse().unwrap())
            .is_ok()
        {
            bound = Some(());
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    bound.expect("the squatter takes the port");
    let squatter = sock.listen(16).unwrap();
    // The ssh check refuses the dead ssh before any lsof runs; the fake
    // only keeps the real lsof out. Were it asked, it would name the
    // squatter (this process) for its port.
    lsof_answer_port(&lsof_dir, reg.local_port, &[std::process::id()]);
    lsof_mode(&lsof_dir, "");
    let seen = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        while let Ok((mut s, _)) = squatter.accept().await {
            let mut buf = vec![0u8; 8192];
            let n = s.read(&mut buf).await.unwrap_or(0);
            log.lock()
                .unwrap()
                .push(String::from_utf8_lossy(&buf[..n]).to_string());
            let body = OMLX_HEALTH;
            let _ = s
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await;
        }
    });
    assert!(!check_current(), "a dead ssh's port is not the tunnel");
    assert_eq!(lsof_calls(&lsof_dir), 0, "refused before lsof");
    assert_eq!(current_base(), None, "the route is forgotten");
    // Neither reused nor sent anything with a key.
    let fresh = own_tunnel(&c, &places, &head).await.unwrap();
    let fresh_reg = fresh.tunnel.clone().unwrap();
    assert_ne!(fresh_reg.local_port, reg.local_port);
    assert_eq!(spawns(d.path()), 2, "a new ssh was started");
    assert!(seen
        .lock()
        .unwrap()
        .iter()
        .all(|r| !r.to_ascii_lowercase().contains("authorization")));

    // Stopped with Telchar, registration removed. The real lsof checks
    // that: another pid it may name only makes the listener not ssh's.
    drop(f);
    tunnel::stop_owned();
    for _ in 0..40 {
        if !tunnel::listener_is(fresh_reg.local_port, fresh_reg.ssh_pid) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(!tunnel::listener_is(
        fresh_reg.local_port,
        fresh_reg.ssh_pid
    ));
    assert!(!file.exists());
}

/// Review of #317: a port that answers as oMLX but whose listener isn't
/// the ssh Telchar started (something took it first, or ssh hasn't bound
/// it) is never taken for the tunnel: neither when it starts nor when a
/// registration is reused. Nothing there gets the key.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_port_another_process_listens_on_is_never_the_tunnel() {
    use super::super::omlx_tunnel as tunnel;
    let _g = ROUTE.lock().await;
    let _stop = StopTunnels;
    let d = tempfile::tempdir().unwrap();
    let Some(ssh) = fake_ssh(d.path()) else {
        eprintln!("no python3: skipped");
        return;
    };
    let places = Places {
        cluster: d.path().join("cluster"),
        ssh_config: None,
        state: d.path().join("state"),
        curl: None,
        ssh: Some(ssh.clone()),
    };
    let head = peer("node-h", "head-mac", 8000, &["192.0.2.10"]);
    let c = config_with(&[]);
    let file = tunnel::registration_path(&places.state, "node-h").unwrap();

    // Starting: the port answers, but from another process than ssh.
    std::fs::write(d.path().join("mode"), "fork").unwrap();
    let e = own_tunnel(&c, &places, &head).await.unwrap_err();
    assert!(e.contains("didn't open the tunnel"), "{e}");
    assert!(!file.exists(), "nothing registered");
    assert_eq!(current_base(), None);

    // Reusing: a registration whose ssh still runs as registered, while
    // another process listens on its port.
    let port = tunnel::free_port().unwrap();
    let spec = format!("127.0.0.1:{port}:127.0.0.1:8000");
    use std::os::unix::process::CommandExt;
    let mut ssh_like = std::process::Command::new(&ssh)
        .args(["-N", "-L", &spec, "--", "192.0.2.10"])
        .process_group(0)
        .spawn()
        .unwrap();
    let pid = ssh_like.id();
    struct Kill(u32);
    impl Drop for Kill {
        fn drop(&mut self) {
            // SAFETY: the group of the fake ssh this test started.
            unsafe { libc::killpg(self.0 as i32, libc::SIGKILL) };
        }
    }
    let _kill = Kill(pid);
    let mut up = false;
    for _ in 0..60 {
        if tunnel::answers(port).await {
            up = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(up, "the other process listens");
    let me = std::process::id();
    let reg = tunnel::Registration {
        ssh_pid: pid,
        ssh_start: crate::claude_agents::start_time(pid).unwrap(),
        local_port: port,
        http_port: 8000,
        owner_pid: me,
        owner_start: crate::claude_agents::start_time(me).unwrap(),
    };
    assert!(tunnel::ssh_matches(&reg), "its ssh runs as registered");
    crate::paths::owned_private_dir(&tunnel::folder(&places.state)).unwrap();
    std::fs::write(&file, serde_json::to_vec(&reg).unwrap()).unwrap();
    assert!(!tunnel::still_good(&reg));
    std::fs::write(d.path().join("mode"), "").unwrap();
    let r = own_tunnel(&c, &places, &head).await.unwrap();
    assert_ne!(r.tunnel.unwrap().local_port, port, "not reused");
    let _ = ssh_like.kill();
    let _ = ssh_like.wait();
}

/// Review of #317: the Local Network check runs curl once at most, on the
/// first private address macOS refused, however many there are.
#[test]
fn the_local_network_check_tries_one_address() {
    let ip = |s: &str| s.parse::<IpAddr>().unwrap();
    let answers = [
        (ip("192.0.2.1"), Answer::Unreachable),
        (ip("10.0.0.2"), Answer::Refused),
        (ip("10.0.0.3"), Answer::Unreachable),
        (ip("192.168.1.4"), Answer::Unreachable),
    ];
    assert_eq!(curl_candidate(&answers), Some(ip("10.0.0.3")));
    assert_eq!(curl_candidate(&answers[..2]), None);
}

/// Review of #317: after a 507 casts doubt on a head this Mac chose, the
/// peers are offered again; the saved choice stays saved. A head a
/// deployment file names isn't doubted.
#[test]
fn a_doubted_head_offers_the_peers_again() {
    let _g = ROUTE.blocking_lock();
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        "devices.json",
        &devices(json!([
            device("node-a", "a-mac", 8000, &["192.0.2.1"]),
            device("node-b", "b-mac", 8000, &["192.0.2.2"]),
        ])),
    );
    let c: crate::config::Config =
        serde_json::from_value(json!({"providers": {ID: {"settings": {"head": "node-a"}}}}))
            .unwrap();
    clear_doubt();
    assert_eq!(rechoose_in(&c, d.path()), None, "not doubted");
    DOUBTED.store(true, std::sync::atomic::Ordering::SeqCst);
    let peers = rechoose_in(&c, d.path()).unwrap();
    assert_eq!(peers.len(), 2);
    assert_eq!(saved_head(&c).as_deref(), Some("node-a"));
    write(
        d.path(),
        "deployments.json",
        json!({"schema_version": 2, "deployments": [{
            "hosts": [{"node_id": "node-a"}, {"node_id": "node-me"}],
            "assignments": [{"node_id": "node-a", "rank": 0}, {"node_id": "node-me", "rank": 1}]
        }]})
        .to_string()
        .as_bytes(),
    );
    assert_eq!(rechoose_in(&c, d.path()), None, "the deployment's head");
    clear_doubt();
}
