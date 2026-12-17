//! The gateway's UDP ports, kept across restarts (D94), so a phone's saved
//! direct routes (LAN, tailnet) still reach it after Telchar or the Mac
//! restarts. The first start takes free ports and saves them; each later
//! start binds the same ones, and only takes fresh ones (saving those)
//! when they're taken, after waiting [`super::gateway::PORT_WAIT`] for
//! them to be let go.

use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

/// Where the ports are kept, by default: the state folder, which survives
/// a reboot (the gateway's own folder is a temporary one).
pub fn default_path() -> PathBuf {
    crate::paths::state_dir().join("remote").join("ports.json")
}

/// The saved ports: `0` for a family with none.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ports {
    #[serde(default)]
    pub v4: u16,
    #[serde(default)]
    pub v6: u16,
}

impl Ports {
    /// The ports `bound` uses (the first of each family that isn't
    /// loopback-only).
    pub fn of(bound: &[SocketAddr]) -> Ports {
        let pick = |v6: bool| {
            bound
                .iter()
                .find(|a| a.is_ipv6() == v6 && a.port() != 0)
                .map(|a| a.port())
                .unwrap_or(0)
        };
        Ports {
            v4: pick(false),
            v6: pick(true),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.v4 == 0 && self.v6 == 0
    }
}

/// The ports saved at `path`; none when it's missing or unreadable.
pub fn load(path: &Path) -> Ports {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Save `ports` at `path` (only readable by you).
pub fn save(path: &Path, ports: Ports) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        #[cfg(unix)]
        crate::daemon::fs::secure_dir(dir)?;
        #[cfg(not(unix))]
        std::fs::create_dir_all(dir)?;
    }
    crate::paths::write_private(
        path,
        &serde_json::to_vec(&ports).map_err(std::io::Error::other)?,
    )
}

/// Whether no other socket holds `port` on every address of its family:
/// only "in use" counts as held, so a family this machine doesn't have
/// (no IPv6, say) never waits.
fn free(v6: bool, port: u16) -> bool {
    if port == 0 {
        return true;
    }
    let addr: SocketAddr = if v6 {
        (std::net::Ipv6Addr::UNSPECIFIED, port).into()
    } else {
        (std::net::Ipv4Addr::UNSPECIFIED, port).into()
    };
    !matches!(
        std::net::UdpSocket::bind(addr),
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse
    )
}

/// Wait up to `wait`, looking every `every`, for `ports` to be free: a
/// gateway replacing one that's still closing waits for it to let them go,
/// rather than move to new ones at once (#413). Whether they are.
pub async fn wait_free(
    ports: Ports,
    wait: std::time::Duration,
    every: std::time::Duration,
) -> bool {
    let until = tokio::time::Instant::now() + wait;
    loop {
        if free(false, ports.v4) && free(true, ports.v6) {
            return true;
        }
        if tokio::time::Instant::now() >= until {
            return false;
        }
        tokio::time::sleep(every).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn the_ports_of_the_bound_sockets() {
        let a: Vec<SocketAddr> = ["0.0.0.0:5000", "[::]:6000"]
            .iter()
            .map(|s| s.parse().unwrap())
            .collect();
        assert_eq!(Ports::of(&a), Ports { v4: 5000, v6: 6000 });
        let a: Vec<SocketAddr> = vec!["0.0.0.0:5000".parse().unwrap()];
        assert_eq!(Ports::of(&a), Ports { v4: 5000, v6: 0 });
        assert!(Ports::of(&[]).is_empty());
    }

    /// A free port is free at once; one held for a moment is waited for;
    /// one held all along is given up on after the wait (#413).
    #[tokio::test]
    async fn the_saved_ports_are_waited_for() {
        let every = Duration::from_millis(20);
        let held = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
        let port = held.local_addr().unwrap().port();
        let ports = Ports { v4: port, v6: 0 };
        let t = std::time::Instant::now();
        assert!(!wait_free(ports, Duration::from_millis(200), every).await);
        assert!(t.elapsed() >= Duration::from_millis(200));
        let let_go = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(held);
        });
        let t = std::time::Instant::now();
        assert!(wait_free(ports, Duration::from_secs(20), every).await);
        let waited = t.elapsed();
        let_go.join().unwrap();
        assert!(waited >= Duration::from_millis(250), "{waited:?}");
        assert!(waited < Duration::from_secs(20), "{waited:?}");
        let t = std::time::Instant::now();
        assert!(wait_free(ports, Duration::from_secs(20), every).await);
        assert!(wait_free(Ports::default(), Duration::ZERO, every).await);
        assert!(t.elapsed() < Duration::from_secs(5));
    }

    /// An IPv6 port held while the IPv4 one is free is still waited for.
    #[tokio::test]
    async fn an_ipv6_port_held_is_waited_for() {
        let Ok(held) = std::net::UdpSocket::bind("[::]:0") else {
            return; // No IPv6 here.
        };
        let port = held.local_addr().unwrap().port();
        let ports = Ports { v4: 0, v6: port };
        assert!(!wait_free(ports, Duration::from_millis(100), Duration::from_millis(20)).await);
        drop(held);
        assert!(wait_free(ports, Duration::from_millis(100), Duration::from_millis(20)).await);
    }

    #[test]
    fn saved_ports_load_back_and_bad_files_are_none() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("remote").join("ports.json");
        assert!(load(&p).is_empty());
        save(&p, Ports { v4: 5000, v6: 6000 }).unwrap();
        assert_eq!(load(&p), Ports { v4: 5000, v6: 6000 });
        for bad in [&b"{"[..], b"[]", b"{\"v4\": 70000}", b"\"x\""] {
            std::fs::write(&p, bad).unwrap();
            assert!(load(&p).is_empty(), "{}", String::from_utf8_lossy(bad));
        }
        std::fs::write(&p, b"{\"v4\": 5000}").unwrap();
        assert_eq!(load(&p), Ports { v4: 5000, v6: 0 });
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            save(&p, Ports { v4: 1, v6: 2 }).unwrap();
            assert_eq!(
                std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }
}
