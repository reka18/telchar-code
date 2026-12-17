//! The gateway's bounded DNS lookups (#413), against a stand-in resolver
//! that never touches the network.

use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::watch;

/// A resolver that counts its lookups, holds each until `open` is true,
/// then fails the hosts named `down*` and answers the rest.
#[derive(Debug)]
struct Fake {
    started: Arc<AtomicUsize>,
    running: Arc<AtomicUsize>,
    most: Arc<AtomicUsize>,
    open: watch::Receiver<bool>,
    resets: AtomicUsize,
}

impl Fake {
    fn new(open: bool) -> (Arc<Fake>, watch::Sender<bool>) {
        let (tx, rx) = watch::channel(open);
        let f = Arc::new(Fake {
            started: Arc::new(AtomicUsize::new(0)),
            running: Arc::new(AtomicUsize::new(0)),
            most: Arc::new(AtomicUsize::new(0)),
            open: rx,
            resets: AtomicUsize::new(0),
        });
        (f, tx)
    }

    fn run<T: Send + 'static>(&self, host: String, ok: T) -> BoxFuture<Result<Vec<T>, DnsError>> {
        let (started, running, most, mut open) = (
            self.started.clone(),
            self.running.clone(),
            self.most.clone(),
            self.open.clone(),
        );
        Box::pin(async move {
            started.fetch_add(1, Ordering::SeqCst);
            let now = running.fetch_add(1, Ordering::SeqCst) + 1;
            most.fetch_max(now, Ordering::SeqCst);
            let _ = open.wait_for(|o| *o).await;
            running.fetch_sub(1, Ordering::SeqCst);
            if host.starts_with("down") {
                Err(failed("no route to host"))
            } else if host.starts_with("nx") {
                Err(n0_error::e!(DnsError::NxDomain))
            } else if host.starts_with("slow") {
                Err(n0_error::e!(DnsError::Timeout))
            } else {
                Ok(vec![ok])
            }
        })
    }
}

impl Lookups for Fake {
    fn ipv4(&self, host: String) -> BoxFuture<Result<Vec<Ipv4Addr>, DnsError>> {
        self.run(host, Ipv4Addr::new(192, 0, 2, 1))
    }

    fn ipv6(&self, host: String) -> BoxFuture<Result<Vec<Ipv6Addr>, DnsError>> {
        self.run(host, Ipv6Addr::LOCALHOST)
    }

    fn txt(&self, host: String) -> BoxFuture<Result<Vec<TxtRecordData>, DnsError>> {
        self.run(
            host,
            TxtRecordData::from(vec![b"x".to_vec().into_boxed_slice()]),
        )
    }

    fn clear_cache(&self) {}

    fn reset(&self) {
        self.resets.fetch_add(1, Ordering::SeqCst);
    }
}

/// Lookups past the bound wait their turn: however many are asked for at
/// once, no more than the bound run.
#[tokio::test]
async fn no_more_lookups_run_at_once_than_the_bound() {
    let (fake, open) = Fake::new(false);
    let r = Bounded::new(fake.clone(), 3, Duration::from_secs(5));
    let mut tasks = tokio::task::JoinSet::new();
    for i in 0..40 {
        let r = r.clone();
        tasks.spawn(async move { r.lookup_ipv4(format!("host{i}.example")).await.is_ok() });
    }
    // Every task has had its chance to start.
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    assert_eq!(fake.running.load(Ordering::SeqCst), 3);
    open.send(true).unwrap();
    while let Some(ok) = tasks.join_next().await {
        assert!(ok.unwrap());
    }
    assert_eq!(fake.started.load(Ordering::SeqCst), 40);
    assert_eq!(fake.most.load(Ordering::SeqCst), 3);
}

/// A name that just failed fails again at once, without a lookup, until
/// the time is up; then it's looked up again. Other names, and the other
/// record kinds, are looked up as usual.
#[tokio::test]
async fn a_failed_name_is_not_looked_up_again_at_once() {
    let (fake, _open) = Fake::new(true);
    let r = Bounded::new(fake.clone(), 4, Duration::from_millis(300));
    let e = r.lookup_ipv4("down.example".into()).await.err().unwrap();
    assert!(format!("{e:#}").contains("no route"), "{e:#} {e:?}");
    assert_eq!(fake.started.load(Ordering::SeqCst), 1);
    for _ in 0..100 {
        assert!(r.lookup_ipv4("down.example".into()).await.is_err());
    }
    assert_eq!(fake.started.load(Ordering::SeqCst), 1);
    // Another kind, and another name, still go out.
    assert!(r.lookup_ipv6("down.example".into()).await.is_err());
    assert!(r.lookup_ipv4("up.example".into()).await.is_ok());
    assert!(r.lookup_txt("up.example".into()).await.is_ok());
    assert_eq!(fake.started.load(Ordering::SeqCst), 4);
    // Once the time's up, it's asked again.
    tokio::time::sleep(Duration::from_millis(350)).await;
    assert!(r.lookup_ipv4("down.example".into()).await.is_err());
    assert_eq!(fake.started.load(Ordering::SeqCst), 5);
}

/// A network change (as when the network comes back) forgets every
/// failure, so the name is looked up again at once, and keeps the bound:
/// lookups still running keep their turns, and one of them that fails
/// afterwards, from the network before, isn't remembered.
#[tokio::test]
async fn a_reset_keeps_the_bound_and_forgets_what_failed() {
    let (fake, open) = Fake::new(true);
    let r = Bounded::new(fake.clone(), 2, Duration::from_secs(60));
    assert!(r.lookup_ipv4("down.example".into()).await.is_err());
    assert!(r.lookup_ipv4("down.example".into()).await.is_err());
    assert_eq!(fake.started.load(Ordering::SeqCst), 1);
    let after = r.reset();
    assert_eq!(fake.resets.load(Ordering::SeqCst), 1);
    assert!(after.lookup_ipv4("down.example".into()).await.is_err());
    assert_eq!(fake.started.load(Ordering::SeqCst), 2);

    // Two running, held; a reset; two more asked for: still two at once.
    open.send(false).unwrap();
    let mut tasks = tokio::task::JoinSet::new();
    for host in ["down1.example", "down2.example"] {
        let r = r.clone();
        tasks.spawn(async move { r.lookup_ipv4(host.into()).await.is_ok() });
    }
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert_eq!(fake.running.load(Ordering::SeqCst), 2);
    let after: Arc<dyn Resolver> = Arc::from(r.reset());
    for host in ["up1.example", "up2.example"] {
        let a = after.clone();
        tasks.spawn(async move { a.lookup_ipv4(host.into()).await.is_ok() });
    }
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert_eq!(fake.running.load(Ordering::SeqCst), 2);
    open.send(true).unwrap();
    let mut ok = 0;
    while let Some(r) = tasks.join_next().await {
        ok += usize::from(r.unwrap());
    }
    assert_eq!(ok, 2);
    assert_eq!(fake.most.load(Ordering::SeqCst), 2);
    // The two that failed across the reset weren't remembered.
    let before = fake.started.load(Ordering::SeqCst);
    assert!(r.lookup_ipv4("down1.example".into()).await.is_err());
    assert_eq!(fake.started.load(Ordering::SeqCst), before + 1);

    // Clearing the cache forgets too.
    r.clear_cache();
    assert!(r.lookup_ipv4("down1.example".into()).await.is_err());
    assert_eq!(fake.started.load(Ordering::SeqCst), before + 2);
}

/// A remembered failure is said again as the same kind of error.
#[tokio::test]
async fn a_remembered_failure_keeps_its_kind() {
    let (fake, _open) = Fake::new(true);
    let r = Bounded::new(fake.clone(), 4, Duration::from_secs(60));
    for _ in 0..2 {
        let e = r.lookup_ipv4("nx.example".into()).await.err().unwrap();
        assert!(matches!(e, DnsError::NxDomain { .. }), "{e:?}");
        let e = r.lookup_ipv6("slow.example".into()).await.err().unwrap();
        assert!(matches!(e, DnsError::Timeout { .. }), "{e:?}");
        let e = r.lookup_ipv4("down.example".into()).await.err().unwrap();
        assert!(format!("{e:#}").contains("no route"), "{e:#}");
    }
    assert_eq!(fake.started.load(Ordering::SeqCst), 3);
}

/// A lookup dropped while it waits for its turn, or while it runs, gives
/// its turn back.
#[tokio::test]
async fn a_dropped_lookup_gives_its_turn_back() {
    let (fake, open) = Fake::new(false);
    let r = Bounded::new(fake.clone(), 1, Duration::from_secs(5));
    let running = tokio::spawn({
        let r = r.clone();
        async move { r.lookup_ipv4("a.example".into()).await.is_ok() }
    });
    let waiting = tokio::spawn({
        let r = r.clone();
        async move { r.lookup_ipv4("b.example".into()).await.is_ok() }
    });
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert_eq!(fake.started.load(Ordering::SeqCst), 1);
    assert_eq!(fake.running.load(Ordering::SeqCst), 1);
    running.abort();
    waiting.abort();
    let _ = (running.await, waiting.await);
    open.send(true).unwrap();
    assert!(r.lookup_ipv4("c.example".into()).await.is_ok());
}

/// The gateway's resolver is built without any lookup (none happens until
/// one is asked for).
#[test]
fn the_gateway_resolver_builds_without_the_network() {
    let _ = resolver();
}
