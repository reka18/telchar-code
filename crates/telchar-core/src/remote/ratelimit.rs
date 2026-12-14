//! A paired device's requests, limited per device (D124): keyed by its
//! node id and shared by all its connections, so reconnecting resets
//! nothing.
//!
//! - **Token buckets** per class of request ([`Class`], from the method
//!   and path alone: [`super::route_table`]): a burst, then a steady rate.
//! - **At once:** requests in flight (event streams not counted), and event
//!   streams open.
//! - **A device that ignores its 429s:** more than [`Limits::flood`]
//!   refusals within [`Limits::flood_window`] and it's held off for
//!   [`Limits::hold`]: the gateway closes its connections with code 4,
//!   and new ones at once until then.
//! - **Bounded logging:** each device's refusals are counted for one
//!   `limited` line a minute, and [`Verdict::Refused::audit`] says when to
//!   write a `rate_limited` audit row: at most one an hour per device.
//!
//! Time is given to every call, so tests set it. A device's entry goes
//! once nothing about it differs from a new one's (buckets full again,
//! nothing in flight or held, no refusals in the window, no counts to log,
//! no audit row within the hour): memory grows with the devices active in
//! the last hour, never with every device seen.

use super::route_table::{Class, Cost};
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

/// A token bucket's size: `burst` at once, then one token every `every`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rate {
    pub burst: u32,
    pub every: Duration,
}

impl Rate {
    /// How long a full bucket takes to fill from empty.
    fn span(self) -> Duration {
        self.every.saturating_mul(self.burst)
    }
}

/// D124's numbers: constants, set by tests only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    pub read: Rate,
    pub action: Rate,
    pub start: Rate,
    /// Requests in flight at once, event streams not counted.
    pub in_flight: usize,
    /// Event streams open at once.
    pub streams: usize,
    /// Connections open at once.
    pub connections: usize,
    /// More refusals than this within [`Limits::flood_window`] holds the
    /// device off.
    pub flood: usize,
    pub flood_window: Duration,
    /// How long a flooding device's new connections are closed at once.
    pub hold: Duration,
    /// At most one `rate_limited` audit row per device this often.
    pub audit_every: Duration,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            read: Rate {
                burst: 600,
                every: Duration::from_millis(100),
            },
            action: Rate {
                burst: 120,
                every: Duration::from_secs(1),
            },
            start: Rate {
                burst: 5,
                every: Duration::from_secs(6 * 60),
            },
            in_flight: 64,
            streams: 16,
            connections: 8,
            flood: 600,
            flood_window: Duration::from_secs(60),
            hold: Duration::from_secs(60),
            audit_every: Duration::from_secs(60 * 60),
        }
    }
}

impl Limits {
    fn rate(&self, c: Class) -> Rate {
        match c {
            Class::Read => self.read,
            Class::Action => self.action,
            Class::Start => self.start,
        }
    }
}

/// Which limit refused a request: a bucket's class, or `at_once`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    Class(Class),
    AtOnce,
}

impl Limit {
    /// As the 429's `class`, the audit row's detail and the log say it.
    pub fn name(self) -> &'static str {
        match self {
            Limit::Class(c) => c.name(),
            Limit::AtOnce => "at_once",
        }
    }
}

/// A device's refusals since the last `limited` line, by limit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub read: u32,
    pub action: u32,
    pub start: u32,
    pub at_once: u32,
}

impl Counts {
    fn add(&mut self, l: Limit) {
        let c = match l {
            Limit::Class(Class::Read) => &mut self.read,
            Limit::Class(Class::Action) => &mut self.action,
            Limit::Class(Class::Start) => &mut self.start,
            Limit::AtOnce => &mut self.at_once,
        };
        *c = c.saturating_add(1);
    }

    fn is_empty(&self) -> bool {
        *self == Counts::default()
    }

    /// The counts as the `limited` line names them, in its order.
    pub fn fields(&self) -> [(&'static str, u32); 4] {
        [
            ("read", self.read),
            ("action", self.action),
            ("start", self.start),
            ("at_once", self.at_once),
        ]
    }
}

/// A request's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Go on; it's counted in flight (or among the streams) until
    /// [`Limiter::release`].
    Admit,
    /// 429: `limit` refused it; try again after `retry`.
    Refused {
        limit: Limit,
        retry: Duration,
        /// Write a `rate_limited` audit row (the first refusal in an hour).
        audit: bool,
        /// This refusal made it a flood: close the device's connections
        /// with code 4; it's held off now.
        flood: bool,
    },
}

#[derive(Debug)]
struct Device {
    /// Each bucket's theoretical arrival time (GCRA): the bucket is full
    /// at or after it, and holds `(span - (tat - now)) / every` tokens.
    read: Instant,
    action: Instant,
    start: Instant,
    in_flight: usize,
    streams: usize,
    /// Refusals within the flood window, at most `flood + 1`.
    refusals: VecDeque<Instant>,
    held_until: Option<Instant>,
    counts: Counts,
    audited: Option<Instant>,
}

impl Device {
    fn new(now: Instant) -> Device {
        Device {
            read: now,
            action: now,
            start: now,
            in_flight: 0,
            streams: 0,
            refusals: VecDeque::new(),
            held_until: None,
            counts: Counts::default(),
            audited: None,
        }
    }

    fn tat(&mut self, c: Class) -> &mut Instant {
        match c {
            Class::Read => &mut self.read,
            Class::Action => &mut self.action,
            Class::Start => &mut self.start,
        }
    }

    /// Whether it's no different from a new device's entry at `now`.
    fn forgettable(&self, limits: &Limits, now: Instant) -> bool {
        self.read <= now
            && self.action <= now
            && self.start <= now
            && self.in_flight == 0
            && self.streams == 0
            && self.held_until.is_none_or(|t| t <= now)
            && self
                .refusals
                .back()
                .is_none_or(|t| now.saturating_duration_since(*t) >= limits.flood_window)
            && self.counts.is_empty()
            && self
                .audited
                .is_none_or(|t| now.saturating_duration_since(t) >= limits.audit_every)
    }
}

/// Every device's limits.
#[derive(Debug)]
pub struct Limiter {
    limits: Limits,
    devices: HashMap<String, Device>,
}

impl Limiter {
    pub fn new(limits: Limits) -> Limiter {
        Limiter {
            limits,
            devices: HashMap::new(),
        }
    }

    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    /// Admit a request of `cost` from `device` at `now`, or refuse it.
    pub fn admit(&mut self, device: &str, cost: Cost, now: Instant) -> Verdict {
        let limits = self.limits.clone();
        let d = self
            .devices
            .entry(device.to_string())
            .or_insert_with(|| Device::new(now));
        let full = if cost.stream() {
            d.streams >= limits.streams
        } else {
            d.in_flight >= limits.in_flight
        };
        if full {
            return refuse(d, &limits, Limit::AtOnce, Duration::from_secs(1), now);
        }
        // Every bucket is checked before any token is taken, so a refusal
        // costs none.
        let mut next = [(Class::Read, now); 2];
        for (i, c) in cost.classes().iter().enumerate() {
            let rate = limits.rate(*c);
            let tat = (*d.tat(*c)).max(now) + rate.every;
            let ahead = tat.saturating_duration_since(now);
            if ahead > rate.span() {
                return refuse(d, &limits, Limit::Class(*c), ahead - rate.span(), now);
            }
            next[i] = (*c, tat);
        }
        for (c, tat) in next.iter().take(cost.classes().len()) {
            *d.tat(*c) = *tat;
        }
        if cost.stream() {
            d.streams += 1;
        } else {
            d.in_flight += 1;
        }
        Verdict::Admit
    }

    /// An admitted request of `cost` from `device` is over.
    pub fn release(&mut self, device: &str, cost: Cost) {
        if let Some(d) = self.devices.get_mut(device) {
            if cost.stream() {
                d.streams = d.streams.saturating_sub(1);
            } else {
                d.in_flight = d.in_flight.saturating_sub(1);
            }
        }
    }

    /// A connection from `device` refused because it had as many open as
    /// it may: counted as an `at_once` refusal (`Refused`, never `Admit`).
    pub fn refuse_connection(&mut self, device: &str, now: Instant) -> Verdict {
        let limits = self.limits.clone();
        let d = self
            .devices
            .entry(device.to_string())
            .or_insert_with(|| Device::new(now));
        refuse(d, &limits, Limit::AtOnce, Duration::from_secs(1), now)
    }

    /// Whether `device` is held off at `now` (its connections are closed
    /// with code 4 at once).
    pub fn held(&self, device: &str, now: Instant) -> bool {
        self.devices
            .get(device)
            .and_then(|d| d.held_until)
            .is_some_and(|t| now < t)
    }

    /// The refusals since the last call, per device with any, by id.
    pub fn summaries(&mut self) -> Vec<(String, Counts)> {
        let mut out: Vec<(String, Counts)> = self
            .devices
            .iter_mut()
            .filter(|(_, d)| !d.counts.is_empty())
            .map(|(id, d)| (id.clone(), std::mem::take(&mut d.counts)))
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// Drop the entries no different from a new one's at `now`.
    pub fn forget(&mut self, now: Instant) {
        let limits = &self.limits;
        self.devices.retain(|_, d| !d.forgettable(limits, now));
    }

    /// How many devices have an entry.
    pub fn len(&self) -> usize {
        self.devices.len()
    }

    pub fn is_empty(&self) -> bool {
        self.devices.is_empty()
    }

    /// `device`'s requests in flight (tests).
    #[cfg(test)]
    pub fn in_flight(&self, device: &str) -> usize {
        self.devices.get(device).map_or(0, |d| d.in_flight)
    }

    /// The most refusal times one device keeps (tests).
    #[cfg(test)]
    fn kept(&self, device: &str) -> usize {
        self.devices.get(device).map_or(0, |d| d.refusals.len())
    }
}

fn refuse(d: &mut Device, limits: &Limits, limit: Limit, retry: Duration, now: Instant) -> Verdict {
    d.counts.add(limit);
    let audit = d
        .audited
        .is_none_or(|t| now.saturating_duration_since(t) >= limits.audit_every);
    if audit {
        d.audited = Some(now);
    }
    while d
        .refusals
        .front()
        .is_some_and(|t| now.saturating_duration_since(*t) >= limits.flood_window)
    {
        d.refusals.pop_front();
    }
    d.refusals.push_back(now);
    let flood = d.refusals.len() > limits.flood;
    if flood {
        d.refusals.clear();
        d.held_until = Some(now + limits.hold);
    }
    Verdict::Refused {
        limit,
        retry,
        audit,
        flood,
    }
}

#[cfg(test)]
#[path = "ratelimit_tests.rs"]
mod tests;
