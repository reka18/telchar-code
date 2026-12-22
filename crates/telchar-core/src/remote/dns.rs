//! The gateway's DNS lookups (#413): iroh's own resolver, with a bound on
//! how many lookups run at once, and a lookup that failed answered from
//! memory for a moment instead of being sent again.
//!
//! Each lookup can hold many sockets: iroh's resolver sends every retry from
//! a socket of its own and asks up to three nameservers at once, each for
//! six seconds. With the network down, the relay's reconnects and the
//! network probes start lookups faster than they end, and the gateway ran
//! out of file descriptors. Here at most [`AT_ONCE`] run at once: that's
//! what bounds the sockets.
//!
//! A lookup that ends in an error (no route, no answer in its own time, no
//! such name) is remembered for [`FAILED_FOR`], and the same name fails at
//! once until then, with the same kind of error. When the link is up but
//! nothing answers, iroh usually gives up on a lookup (its own 3 second
//! limit) before the resolver does, and a lookup given up on is not
//! remembered: there the bound alone holds the sockets down. A network
//! change (iroh resets the resolver, as when the network comes back)
//! forgets every failure, so the relay is looked up again at once.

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

/// The gateway's resolver: the system's nameservers, as iroh's default is,
/// with the TLS config iroh gives its default (the embedded web roots and
/// the ring crypto provider, iroh's `CaTlsConfig::default()`), for
/// nameservers spoken to over TLS or HTTPS.
pub fn resolver() -> DnsResolver {
    let mut b = DnsResolver::builder().with_system_defaults();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    if let Ok(tls) = iroh::tls::CaTlsConfig::default().client_config(provider) {
        b = b.tls_client_config(tls);
    }
    DnsResolver::custom(Bounded::new(
        Arc::new(System(b.build())),
        AT_ONCE,
        FAILED_FOR,
    ))
}

/// A lookup's error, kept to be said again: its kind, and for any other
/// kind its text.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Remembered {
    Timeout,
    NoResponse,
    NxDomain,
    InvalidResponse,
    Other(String),
}

impl Remembered {
    fn of(e: &DnsError) -> Remembered {
        match e {
            DnsError::Timeout { .. } => Remembered::Timeout,
            DnsError::NoResponse { .. } => Remembered::NoResponse,
            DnsError::NxDomain { .. } => Remembered::NxDomain,
            DnsError::InvalidResponse { .. } => Remembered::InvalidResponse,
            e => Remembered::Other(format!("{e:#}")),
        }
    }

    /// The error again, of the same kind.
    fn error(&self) -> DnsError {
        use n0_error::e;
        match self {
            Remembered::Timeout => e!(DnsError::Timeout),
            Remembered::NoResponse => e!(DnsError::NoResponse),
            Remembered::NxDomain => e!(DnsError::NxDomain),
            Remembered::InvalidResponse => e!(DnsError::InvalidResponse),
            Remembered::Other(why) => failed(why),
        }
    }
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
    /// Each name's last failure: when, and what. With the count of resets
    /// it was from: a lookup that ends after a reset is from the network
    /// before it, and isn't remembered.
    failed: Mutex<Failed>,
}

#[derive(Debug, Default)]
struct Failed {
    resets: u64,
    names: HashMap<(Kind, String), (Instant, Remembered)>,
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
                failed: Mutex::new(Failed::default()),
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
            if let Some(r) = shared.failed_lately(&key) {
                return Err(r.error());
            }
            let _turn = shared.turns.acquire().await.map_err(failed)?;
            // It may have failed while this one waited its turn.
            if let Some(r) = shared.failed_lately(&key) {
                return Err(r.error());
            }
            let resets = shared.lock().resets;
            let out = run.await;
            let mut f = shared.lock();
            match out {
                Ok(list) => {
                    f.names.remove(&key);
                    Ok(Box::new(list.into_iter()) as BoxIter<T>)
                }
                Err(e) => {
                    // Out of descriptors: the gateway's reserve goes (#438).
                    super::fds::saw_error(&e);
                    if f.resets == resets {
                        let now = Instant::now();
                        f.names
                            .retain(|_, (at, _)| now.duration_since(*at) < shared.failed_for);
                        f.names.insert(key, (now, Remembered::of(&e)));
                    }
                    Err(e)
                }
            }
        })
    }
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, Failed> {
        self.failed.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn failed_lately(&self, key: &(Kind, String)) -> Option<Remembered> {
        self.lock()
            .names
            .get(key)
            .filter(|(at, _)| at.elapsed() < self.failed_for)
            .map(|(_, r)| r.clone())
    }

    /// Forget every failure, and any lookup still running's.
    fn forget(&self) {
        let mut f = self.lock();
        f.resets += 1;
        f.names.clear();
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
        self.shared.forget();
    }

    /// The network changed (iroh resets its resolver then, as when the
    /// network comes back): the inner resolver reads its nameservers again,
    /// and every failure is forgotten, so the relay is looked up again at
    /// once. The bound carries over: lookups still running keep their
    /// turns, and however often the network changes no more than
    /// [`AT_ONCE`] run.
    fn reset(&self) -> Box<dyn Resolver> {
        self.inner.reset();
        self.shared.forget();
        Box::new(self.clone())
    }
}

#[cfg(test)]
#[path = "dns_tests.rs"]
mod tests;
