//! What protects the gateway's fixed port (D94): the decision on each
//! incoming connection attempt, made before any handshake work.
//!
//! - **A cap on handshakes in flight** ([`Limits::handshakes`]).
//! - **Address validation:** an attempt from an address that hasn't
//!   proven it owns it (a QUIC retry) is sent a retry first, unless that
//!   address recently connected a paired device; a spoofed source never
//!   gets past that, so it costs one stateless packet.
//! - **A per-address rate limit** ([`Limits::per_minute`]).
//! - **Backoff:** an address that keeps failing (unpaired keys, failed
//!   handshakes) is ignored, with no packet sent back, for a while that
//!   doubles each time, up to [`Limits::max_ban`].
//! - **Summaries** for the log: per address, how many attempts were
//!   refused and why ([`Refusal`]), limited or ignored, drained once a
//!   minute, so a flood writes a line a minute, not one per packet.
//!
//! Connections through a relay have no address to key on: they get the
//! cap only (the relay itself admits only phones with a pass). Their
//! refusals are summed per relay for the log (D121), but never fed into
//! the rate limit or backoff: every phone off the home network shares
//! that relay, and one bad key would shut them all out.

use std::collections::HashMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};

/// What to do with an attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Go on with the handshake ([`Guard::done`] when it's over).
    Accept,
    /// Ask the sender to prove its address first.
    Retry,
    /// Drop it, sending nothing.
    Ignore,
}

#[derive(Debug, Clone)]
pub struct Limits {
    pub handshakes: usize,
    pub per_minute: usize,
    /// Failures within a minute before an address is ignored.
    pub failures: u32,
    pub first_ban: Duration,
    pub max_ban: Duration,
    /// How long an address stays trusted after a paired device connected
    /// from it.
    pub trust: Duration,
    /// The most addresses remembered; past it, the stalest go.
    pub remembered: usize,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            handshakes: 32,
            per_minute: 30,
            failures: 5,
            first_ban: Duration::from_secs(60),
            max_ban: Duration::from_secs(60 * 60),
            trust: Duration::from_secs(24 * 60 * 60),
            remembered: 4096,
        }
    }
}

/// Where an attempt came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// A direct address.
    Ip(IpAddr),
    /// Through a relay: its path as the log says it (`relay:<url>`).
    Relay(String),
}

impl Source {
    /// As the log's `from=` says it.
    pub fn text(&self) -> String {
        match self {
            Source::Ip(ip) => ip.to_string(),
            Source::Relay(r) => r.clone(),
        }
    }

    fn ip(&self) -> Option<IpAddr> {
        match self {
            Source::Ip(ip) => Some(*ip),
            Source::Relay(_) => None,
        }
    }
}

/// Why an attempt was refused (D121).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// A key that was never paired (or that the machine forgot).
    UnknownKey,
    /// A revoked device's key.
    RevokedKey,
    /// A pairing with no code live.
    NoCode,
    /// Too many connections were open.
    TooMany,
    /// The TLS handshake failed.
    TlsFailed,
    /// An app speaking a protocol this gateway doesn't serve (the TLS alert
    /// `no_application_protocol`, or an unknown ALPN).
    ProtocolMismatch,
    /// The handshake didn't finish in time.
    HandshakeTimeout,
    /// The pairings couldn't be read, so whether the key is paired can't
    /// be told (the ones past their own `refused` line's limits).
    PairingsUnreadable,
}

impl Refusal {
    /// Whether it counts towards backing the address off: not when it was
    /// the gateway that was full, or couldn't read its pairings.
    fn backs_off(self) -> bool {
        !matches!(self, Refusal::TooMany | Refusal::PairingsUnreadable)
    }
}

/// One address's counts since the last summary (D121's kinds).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Counts {
    pub unknown_key: u32,
    pub revoked_key: u32,
    pub no_code: u32,
    pub too_many: u32,
    pub tls_failed: u32,
    pub protocol_mismatch: u32,
    pub handshake_timeout: u32,
    pub pairings_unreadable: u32,
    /// Over the rate limit or the handshake cap.
    pub limited: u32,
    /// Dropped while backed off.
    pub ignored: u32,
}

impl Counts {
    fn is_empty(&self) -> bool {
        *self == Counts::default()
    }

    /// The counters as the log's `refusals` line names them, in its order.
    pub fn fields(&self) -> [(&'static str, u32); 10] {
        [
            ("unknown_key", self.unknown_key),
            ("revoked_key", self.revoked_key),
            ("no_code", self.no_code),
            ("too_many", self.too_many),
            ("tls_failed", self.tls_failed),
            ("protocol_mismatch", self.protocol_mismatch),
            ("handshake_timeout", self.handshake_timeout),
            ("pairings_unreadable", self.pairings_unreadable),
            ("limited", self.limited),
            ("ignored", self.ignored),
        ]
    }

    fn add(&mut self, why: Refusal) {
        let c = match why {
            Refusal::UnknownKey => &mut self.unknown_key,
            Refusal::RevokedKey => &mut self.revoked_key,
            Refusal::NoCode => &mut self.no_code,
            Refusal::TooMany => &mut self.too_many,
            Refusal::TlsFailed => &mut self.tls_failed,
            Refusal::ProtocolMismatch => &mut self.protocol_mismatch,
            Refusal::HandshakeTimeout => &mut self.handshake_timeout,
            Refusal::PairingsUnreadable => &mut self.pairings_unreadable,
        };
        *c = c.saturating_add(1);
    }
}

#[derive(Debug, Default)]
struct Seen {
    attempts: Vec<Instant>,
    failures: Vec<Instant>,
    banned_until: Option<Instant>,
    next_ban: Option<Duration>,
    trusted_until: Option<Instant>,
    counts: Counts,
    last: Option<Instant>,
}

/// The guard's state.
#[derive(Debug)]
pub struct Guard {
    limits: Limits,
    seen: HashMap<IpAddr, Seen>,
    /// Refusals through each relay, for the log only.
    relays: HashMap<String, Counts>,
    handshakes: usize,
}

const MINUTE: Duration = Duration::from_secs(60);

impl Guard {
    pub fn new(limits: Limits) -> Guard {
        Guard {
            limits,
            seen: HashMap::new(),
            relays: HashMap::new(),
            handshakes: 0,
        }
    }

    /// Decide on an attempt from `from`, whose address is `validated` or
    /// not, at `now`.
    pub fn check(&mut self, from: &Source, validated: bool, now: Instant) -> Verdict {
        let full = self.handshakes >= self.limits.handshakes;
        let Some(ip) = from.ip() else {
            if full {
                if let Some(c) = self.relay_counts(from) {
                    c.limited = c.limited.saturating_add(1);
                }
                return Verdict::Ignore;
            }
            self.handshakes += 1;
            return Verdict::Accept;
        };
        self.forget_stale(now);
        let limits = self.limits.clone();
        let s = self.seen.entry(ip).or_default();
        s.last = Some(now);
        if s.banned_until.is_some_and(|t| now < t) {
            s.counts.ignored += 1;
            return Verdict::Ignore;
        }
        let trusted = s.trusted_until.is_some_and(|t| now < t);
        if !validated && !trusted {
            return Verdict::Retry;
        }
        s.attempts.retain(|t| now.duration_since(*t) < MINUTE);
        if full || s.attempts.len() >= limits.per_minute {
            s.counts.limited += 1;
            return Verdict::Ignore;
        }
        s.attempts.push(now);
        self.handshakes += 1;
        Verdict::Accept
    }

    /// An accepted attempt's handshake is over, however it went.
    pub fn done(&mut self) {
        self.handshakes = self.handshakes.saturating_sub(1);
    }

    /// An attempt from `from` was refused, `why`; it's counted in the
    /// minute's summary when `counted` (not when it got a line of its own).
    /// Enough of them from one address within a minute back it off; a
    /// relay is never backed off.
    pub fn failed(&mut self, from: &Source, why: Refusal, counted: bool, now: Instant) {
        let Some(ip) = from.ip() else {
            if counted {
                if let Some(c) = self.relay_counts(from) {
                    c.add(why);
                }
            }
            return;
        };
        let limits = self.limits.clone();
        let s = self.seen.entry(ip).or_default();
        s.last = Some(now);
        if counted {
            s.counts.add(why);
        }
        if !why.backs_off() {
            return;
        }
        s.failures.retain(|t| now.duration_since(*t) < MINUTE);
        s.failures.push(now);
        if s.failures.len() as u32 >= limits.failures {
            let ban = s.next_ban.unwrap_or(limits.first_ban).min(limits.max_ban);
            s.banned_until = Some(now + ban);
            s.next_ban = Some((ban * 2).min(limits.max_ban));
            s.failures.clear();
        }
    }

    /// A paired device connected from `ip`: it's trusted for a while (no
    /// retry), and its failures are forgotten.
    pub fn paired(&mut self, from: &Source, now: Instant) {
        let Some(ip) = from.ip() else { return };
        let trust = self.limits.trust;
        let s = self.seen.entry(ip).or_default();
        s.last = Some(now);
        s.trusted_until = Some(now + trust);
        s.failures.clear();
        s.banned_until = None;
        s.next_ban = None;
    }

    /// The counts since the last call, per address with any (addresses
    /// first, then relays).
    pub fn summaries(&mut self) -> Vec<(Source, Counts)> {
        let mut out: Vec<(IpAddr, Counts)> = self
            .seen
            .iter_mut()
            .filter(|(_, s)| !s.counts.is_empty())
            .map(|(ip, s)| (*ip, std::mem::take(&mut s.counts)))
            .collect();
        out.sort_by_key(|(ip, _)| *ip);
        let mut relays: Vec<(String, Counts)> = self.relays.drain().collect();
        relays.sort_by(|a, b| a.0.cmp(&b.0));
        out.into_iter()
            .map(|(ip, c)| (Source::Ip(ip), c))
            .chain(relays.into_iter().map(|(r, c)| (Source::Relay(r), c)))
            .collect()
    }

    /// A relay's counts, made when new while there's room.
    fn relay_counts(&mut self, from: &Source) -> Option<&mut Counts> {
        let Source::Relay(r) = from else { return None };
        if !self.relays.contains_key(r) && self.relays.len() >= self.limits.remembered {
            return None;
        }
        Some(self.relays.entry(r.clone()).or_default())
    }

    /// Handshakes in flight.
    pub fn in_flight(&self) -> usize {
        self.handshakes
    }

    /// Whether `ip` is backed off at `now`.
    pub fn banned(&self, ip: IpAddr, now: Instant) -> bool {
        self.seen
            .get(&ip)
            .and_then(|s| s.banned_until)
            .is_some_and(|t| now < t)
    }

    /// Drop addresses that have nothing left to remember, and, past the
    /// most remembered, the stalest (never one backed off or trusted).
    fn forget_stale(&mut self, now: Instant) {
        if self.seen.len() < self.limits.remembered {
            return;
        }
        self.seen.retain(|_, s| {
            s.banned_until.is_some_and(|t| now < t)
                || s.trusted_until.is_some_and(|t| now < t)
                || s.last.is_some_and(|t| now.duration_since(t) < MINUTE)
                || !s.counts.is_empty()
        });
        if self.seen.len() >= self.limits.remembered {
            let mut by_age: Vec<(IpAddr, Option<Instant>)> =
                self.seen.iter().map(|(ip, s)| (*ip, s.last)).collect();
            by_age.sort_by_key(|(_, t)| *t);
            let drop = self.seen.len() + 1 - self.limits.remembered;
            for (ip, _) in by_age.into_iter().take(drop) {
                let keep = self.seen.get(&ip).is_some_and(|s| {
                    s.banned_until.is_some_and(|t| now < t)
                        || s.trusted_until.is_some_and(|t| now < t)
                });
                if !keep {
                    self.seen.remove(&ip);
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "guard_tests.rs"]
mod tests;
