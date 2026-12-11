//! Tests for what protects the gateway's fixed port (D94), and the
//! refusal kinds and relay summaries the log gets from it (D121).

use super::*;
use std::net::{IpAddr, Ipv4Addr};

fn ip(n: u8) -> Source {
    Source::Ip(IpAddr::V4(Ipv4Addr::new(192, 0, 2, n)))
}

trait Addr {
    fn unwrap(&self) -> IpAddr;
}

impl Addr for Source {
    fn unwrap(&self) -> IpAddr {
        match self {
            Source::Ip(ip) => *ip,
            Source::Relay(r) => panic!("{r}"),
        }
    }
}

fn relay() -> Source {
    Source::Relay("relay:https://relay.example/".into())
}

fn limits() -> Limits {
    Limits {
        handshakes: 4,
        per_minute: 3,
        failures: 3,
        first_ban: Duration::from_secs(60),
        max_ban: Duration::from_secs(300),
        trust: Duration::from_secs(3600),
        remembered: 100,
    }
}

#[test]
fn an_unvalidated_address_is_asked_to_prove_itself_first() {
    let mut g = Guard::new(limits());
    let now = Instant::now();
    assert_eq!(g.check(&ip(1), false, now), Verdict::Retry);
    assert_eq!(g.in_flight(), 0, "a retry costs no handshake");
    assert_eq!(g.check(&ip(1), true, now), Verdict::Accept);
    assert_eq!(g.in_flight(), 1);
    g.done();
    assert_eq!(g.in_flight(), 0);
    g.done();
    assert_eq!(g.in_flight(), 0, "never below zero");
}

#[test]
fn an_address_a_paired_device_came_from_skips_the_retry_for_a_while() {
    let mut g = Guard::new(limits());
    let now = Instant::now();
    g.paired(&ip(1), now);
    assert_eq!(g.check(&ip(1), false, now), Verdict::Accept);
    g.done();
    let later = now + Duration::from_secs(3601);
    assert_eq!(
        g.check(&ip(1), false, later),
        Verdict::Retry,
        "trust runs out"
    );
    // Another address isn't trusted.
    assert_eq!(g.check(&ip(2), false, now), Verdict::Retry);
}

#[test]
fn the_rate_limit_is_per_address_per_minute() {
    let mut g = Guard::new(limits());
    let now = Instant::now();
    for _ in 0..3 {
        assert_eq!(g.check(&ip(1), true, now), Verdict::Accept);
        g.done();
    }
    assert_eq!(g.check(&ip(1), true, now), Verdict::Ignore);
    assert_eq!(
        g.check(&ip(2), true, now),
        Verdict::Accept,
        "another address is fine"
    );
    g.done();
    assert_eq!(
        g.check(&ip(1), true, now + Duration::from_secs(61)),
        Verdict::Accept
    );
    g.done();
    let s = g.summaries();
    assert_eq!(
        s,
        vec![(
            ip(1),
            Counts {
                limited: 1,
                ..Default::default()
            }
        )]
    );
    assert!(g.summaries().is_empty(), "drained");
}

#[test]
fn the_handshake_cap_holds_for_every_address_and_the_relay() {
    let mut g = Guard::new(limits());
    let now = Instant::now();
    for n in 1..=4 {
        assert_eq!(g.check(&ip(n), true, now), Verdict::Accept);
    }
    assert_eq!(g.check(&ip(9), true, now), Verdict::Ignore);
    assert_eq!(g.check(&relay(), true, now), Verdict::Ignore, "relay too");
    g.done();
    assert_eq!(
        g.check(&relay(), false, now),
        Verdict::Accept,
        "relay: no retry, cap only"
    );
}

#[test]
fn repeated_failures_back_an_address_off_longer_each_time() {
    let mut g = Guard::new(limits());
    let mut now = Instant::now();
    let a = ip(7);
    for _ in 0..3 {
        g.failed(&a, Refusal::UnknownKey, true, now);
    }
    assert!(g.banned(a.unwrap(), now));
    assert_eq!(g.check(&a, true, now), Verdict::Ignore);
    assert_eq!(
        g.check(&a, false, now),
        Verdict::Ignore,
        "no retry either: nothing sent"
    );
    now += Duration::from_secs(61);
    assert!(!g.banned(a.unwrap(), now));
    assert_eq!(g.check(&a, true, now), Verdict::Accept);
    g.done();
    // Again: twice as long.
    for _ in 0..3 {
        g.failed(&a, Refusal::TlsFailed, true, now);
    }
    assert!(g.banned(a.unwrap(), now + Duration::from_secs(119)));
    assert!(!g.banned(a.unwrap(), now + Duration::from_secs(121)));
    // Capped at the most.
    for _ in 0..5 {
        now += Duration::from_secs(1000);
        for _ in 0..3 {
            g.failed(&a, Refusal::UnknownKey, true, now);
        }
    }
    assert!(!g.banned(a.unwrap(), now + Duration::from_secs(301)));
    let s = g.summaries();
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].1.unknown_key, 18);
    assert_eq!(s[0].1.tls_failed, 3);
    assert_eq!(s[0].1.ignored, 2);
}

#[test]
fn failures_spread_out_dont_add_up_and_pairing_clears_them() {
    let mut g = Guard::new(limits());
    let mut now = Instant::now();
    let a = ip(3);
    for _ in 0..10 {
        g.failed(&a, Refusal::UnknownKey, true, now);
        now += Duration::from_secs(31);
    }
    assert!(
        !g.banned(a.unwrap(), now),
        "two a minute never reaches three"
    );
    g.failed(&a, Refusal::UnknownKey, true, now);
    g.failed(&a, Refusal::UnknownKey, true, now);
    g.paired(&a, now);
    g.failed(&a, Refusal::UnknownKey, true, now);
    assert!(!g.banned(a.unwrap(), now), "paired cleared them");
}

#[test]
fn the_relay_is_never_backed_off_but_its_refusals_are_summed() {
    let mut g = Guard::new(limits());
    let now = Instant::now();
    for _ in 0..10 {
        g.failed(&relay(), Refusal::UnknownKey, true, now);
    }
    g.failed(&relay(), Refusal::ProtocolMismatch, true, now);
    g.paired(&relay(), now);
    // Still let in: one bad key never shuts out every phone on the relay.
    assert_eq!(g.check(&relay(), false, now), Verdict::Accept);
    g.done();
    assert!(g.seen.is_empty(), "nothing per address");
    let s = g.summaries();
    assert_eq!(
        s,
        vec![(
            relay(),
            Counts {
                unknown_key: 10,
                protocol_mismatch: 1,
                ..Default::default()
            }
        )]
    );
    assert_eq!(s[0].0.text(), "relay:https://relay.example/");
    assert!(g.summaries().is_empty(), "drained");
}

#[test]
fn every_refusal_kind_has_its_own_counter() {
    let mut g = Guard::new(limits());
    let now = Instant::now();
    let kinds = [
        Refusal::UnknownKey,
        Refusal::RevokedKey,
        Refusal::NoCode,
        Refusal::TooMany,
        Refusal::TlsFailed,
        Refusal::ProtocolMismatch,
        Refusal::HandshakeTimeout,
        Refusal::PairingsUnreadable,
    ];
    for (n, k) in kinds.iter().enumerate() {
        for _ in 0..=n {
            g.failed(&ip(n as u8), *k, true, now);
        }
    }
    let s = g.summaries();
    assert_eq!(s.len(), kinds.len());
    for (n, (from, c)) in s.iter().enumerate() {
        assert_eq!(*from, ip(n as u8));
        let f = c.fields();
        // Only its own counter, n + 1 times.
        for (i, (_, v)) in f.iter().enumerate() {
            assert_eq!(*v, if i == n { n as u32 + 1 } else { 0 }, "{f:?}");
        }
    }
    let names: Vec<&str> = Counts::default().fields().iter().map(|f| f.0).collect();
    assert_eq!(
        names,
        [
            "unknown_key",
            "revoked_key",
            "no_code",
            "too_many",
            "tls_failed",
            "protocol_mismatch",
            "handshake_timeout",
            "pairings_unreadable",
            "limited",
            "ignored"
        ]
    );
}

#[test]
fn too_many_never_backs_an_address_off_and_uncounted_ones_still_do() {
    let mut g = Guard::new(limits());
    let now = Instant::now();
    for _ in 0..10 {
        g.failed(&ip(1), Refusal::TooMany, true, now);
        g.failed(&ip(1), Refusal::PairingsUnreadable, true, now);
    }
    assert!(
        !g.banned(ip(1).unwrap(), now),
        "the gateway was full, or couldn't read its pairings"
    );
    // A refusal with a line of its own isn't summed, but still backs off.
    for _ in 0..3 {
        g.failed(&ip(2), Refusal::RevokedKey, false, now);
    }
    assert!(g.banned(ip(2).unwrap(), now));
    let s = g.summaries();
    assert_eq!(s.len(), 1, "{s:?}");
    assert_eq!(s[0].1.too_many, 10);
    assert_eq!(s[0].1.pairings_unreadable, 10);
}

#[test]
fn a_full_gateway_counts_relay_attempts_as_limited() {
    let mut l = limits();
    l.handshakes = 1;
    let mut g = Guard::new(l);
    let now = Instant::now();
    assert_eq!(g.check(&relay(), true, now), Verdict::Accept);
    assert_eq!(g.check(&relay(), true, now), Verdict::Ignore);
    let s = g.summaries();
    assert_eq!(s[0].1.limited, 1);
}

#[test]
fn a_flood_from_many_addresses_stays_bounded() {
    let mut l = limits();
    l.remembered = 50;
    l.handshakes = 100_000;
    let mut g = Guard::new(l);
    let now = Instant::now();
    for n in 0..20_000u32 {
        let a = Source::Ip(IpAddr::V4(Ipv4Addr::from(0x0a00_0000 + n)));
        let _ = g.check(&a, true, now + Duration::from_secs(n as u64 * 2));
        g.done();
    }
    assert!(g.seen.len() <= 51, "{}", g.seen.len());
}

#[test]
fn backed_off_and_trusted_addresses_survive_forgetting() {
    let mut l = limits();
    l.remembered = 5;
    let mut g = Guard::new(l);
    let now = Instant::now();
    let bad = ip(200);
    for _ in 0..3 {
        g.failed(&bad, Refusal::UnknownKey, true, now);
    }
    let good = ip(201);
    g.paired(&good, now);
    for n in 0..50u8 {
        let _ = g.check(&ip(n), true, now + Duration::from_secs(10));
        g.done();
    }
    // Still backed off (its ban runs to 60 s), and still trusted.
    assert!(g.banned(bad.unwrap(), now + Duration::from_secs(30)));
    assert_eq!(
        g.check(&good, false, now + Duration::from_secs(20)),
        Verdict::Accept
    );
}
