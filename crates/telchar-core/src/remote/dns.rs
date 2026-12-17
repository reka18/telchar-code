//! The gateway's DNS lookups (#413): iroh's own resolver, with a bound on
//! how many lookups run at once, and a failed lookup answered from memory
//! for a moment instead of being sent again.
//!
//! Each lookup can hold many sockets: iroh's resolver sends every retry from
//! a socket of its own and asks up to three nameservers at once, each for
//! six seconds. With the network down, the relay's reconnects and the
//! network probes start lookups faster than they end, and the gateway ran
//! out of file descriptors. Here at most [`AT_ONCE`] run, and a name that
//! just failed fails again at once, for [`FAILED_FOR`], without the network.

use iroh::dns::{BoxIter, DnsError, DnsResolver, Resolver, TxtRecordData};
use std::collections::HashMap;
use std::future::Future;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

/// A boxed future, as iroh's [`Resolver`] takes them.
pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// The most lookups in flight at once.
pub const AT_ONCE: usize = 4;

/// How long a failed lookup is answered from memory.
pub const FAILED_FOR: Duration = Duration::from_secs(5);

/// How long one lookup may take, waiting its turn included: longer than
/// any caller of iroh's waits, which drops it sooner.
const LOOKUP: Duration = Duration::from_secs(10);

/// The gateway's resolver: the system's nameservers, as iroh's default.
pub fn resolver() -> DnsResolver {
    DnsResolver::custom(Bounded::new(
        Arc::new(System(
            DnsResolver::builder().with_system_defaults().build(),
        )),
        AT_ONCE,
        FAILED_FOR,
    ))
}

/// Which records a lookup asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    V4,
    V6,
    Txt,
}

/// What a [`Bounded`] resolver asks: a resolver's three lookups and its
/// reset, by host.
pub trait Lookups: std::fmt::Debug + Send + Sync + 'static {
    fn ipv4(&self, host: String) -> BoxFuture<Result<Vec<Ipv4Addr>, DnsError>>;
    fn ipv6(&self, host: String) -> BoxFuture<Result<Vec<Ipv6Addr>, DnsError>>;
    fn txt(&self, host: String) -> BoxFuture<Result<Vec<TxtRecordData>, DnsError>>;
    fn clear_cache(&self);
    /// After a network change: the nameservers read again.
    fn reset(&self);
}

/// iroh's own resolver, reading the system's nameservers.
#[derive(Debug)]
struct System(DnsResolver);

impl Lookups for System {
    fn ipv4(&self, host: String) -> BoxFuture<Result<Vec<Ipv4Addr>, DnsError>> {
        let r = self.0.clone();
        Box::pin(async move {
            let list = r.lookup_ipv4(host, LOOKUP).await?;
            Ok(list
                .filter_map(|a| match a {
                    std::net::IpAddr::V4(a) => Some(a),
                    std::net::IpAddr::V6(_) => None,
                })
                .collect())
        })
    }

    fn ipv6(&self, host: String) -> BoxFuture<Result<Vec<Ipv6Addr>, DnsError>> {
        let r = self.0.clone();
        Box::pin(async move {
            let list = r.lookup_ipv6(host, LOOKUP).await?;
            Ok(list
                .filter_map(|a| match a {
                    std::net::IpAddr::V6(a) => Some(a),
                    std::net::IpAddr::V4(_) => None,
                })
                .collect())
        })
    }

    fn txt(&self, host: String) -> BoxFuture<Result<Vec<TxtRecordData>, DnsError>> {
        let r = self.0.clone();
        Box::pin(async move { Ok(r.lookup_txt(host, LOOKUP).await?.collect()) })
    }

    fn clear_cache(&self) {
        self.0.clear_cache();
    }

    fn reset(&self) {
        self.0.reset();
    }
}

/// A resolver whose lookups are bounded: see the module's docs.
#[derive(Debug, Clone)]
pub struct Bounded {
    inner: Arc<dyn Lookups>,
    shared: Arc<Shared>,
}

#[derive(Debug)]
struct Shared {
    turns: Semaphore,
    failed_for: Duration,
    /// Each name's last failure: when, and why.
    failed: Mutex<HashMap<(Kind, String), (Instant, String)>>,
}

impl Bounded {
    /// `inner`'s lookups, `at_once` at a time, a failure remembered for
    /// `failed_for`.
    pub fn new(inner: Arc<dyn Lookups>, at_once: usize, failed_for: Duration) -> Bounded {
        Bounded {
            inner,
            shared: Arc::new(Shared {
                turns: Semaphore::new(at_once.max(1)),
                failed_for,
                failed: Mutex::new(HashMap::new()),
            }),
        }
    }

    fn lookup<T: Send + 'static>(
        &self,
        kind: Kind,
        host: String,
        run: impl Future<Output = Result<Vec<T>, DnsError>> + Send + 'static,
    ) -> BoxFuture<Result<BoxIter<T>, DnsError>> {
        let shared = self.shared.clone();
        Box::pin(async move {
            let key = (kind, host);
            if let Some(why) = shared.failed_lately(&key) {
                return Err(failed(why));
            }
            let _turn = shared.turns.acquire().await.map_err(failed)?;
            // It may have failed while this one waited its turn.
            if let Some(why) = shared.failed_lately(&key) {
                return Err(failed(why));
            }
            let out = run.await;
            let mut f = shared.failed.lock().unwrap_or_else(|e| e.into_inner());
            match out {
                Ok(list) => {
                    f.remove(&key);
                    Ok(Box::new(list.into_iter()) as BoxIter<T>)
                }
                Err(e) => {
                    let now = Instant::now();
                    f.retain(|_, (at, _)| now.duration_since(*at) < shared.failed_for);
                    f.insert(key, (now, format!("{e:#}")));
                    Err(e)
                }
            }
        })
    }
}

impl Shared {
    fn failed_lately(&self, key: &(Kind, String)) -> Option<String> {
        let f = self.failed.lock().unwrap_or_else(|e| e.into_inner());
        f.get(key)
            .filter(|(at, _)| at.elapsed() < self.failed_for)
            .map(|(_, why)| why.clone())
    }
}

/// A failed lookup's error, said again.
fn failed(why: impl std::fmt::Display) -> DnsError {
    DnsError::from(n0_error::AnyError::from_display(format!(
        "failed a moment ago: {why}"
    )))
}

impl Resolver for Bounded {
    fn lookup_ipv4(&self, host: String) -> BoxFuture<Result<BoxIter<Ipv4Addr>, DnsError>> {
        let run = self.inner.ipv4(host.clone());
        self.lookup(Kind::V4, host, run)
    }

    fn lookup_ipv6(&self, host: String) -> BoxFuture<Result<BoxIter<Ipv6Addr>, DnsError>> {
        let run = self.inner.ipv6(host.clone());
        self.lookup(Kind::V6, host, run)
    }

    fn lookup_txt(&self, host: String) -> BoxFuture<Result<BoxIter<TxtRecordData>, DnsError>> {
        let run = self.inner.txt(host.clone());
        self.lookup(Kind::Txt, host, run)
    }

    fn clear_cache(&self) {
        self.inner.clear_cache();
        self.shared
            .failed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    /// The network changed: the inner resolver reads its nameservers again.
    /// The bound and what failed carry over, so a network that keeps
    /// changing while it's down never sets lookups loose.
    fn reset(&self) -> Box<dyn Resolver> {
        self.inner.reset();
        Box::new(self.clone())
    }
}

#[cfg(test)]
#[path = "dns_tests.rs"]
mod tests;
