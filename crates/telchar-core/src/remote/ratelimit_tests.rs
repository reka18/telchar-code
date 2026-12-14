//! D124's limits, on a clock the tests move: never a sleep.

use super::*;

const D: &str = "device-a";

/// Admit `n` requests of `cost` at `now`, each over at once: how many were.
fn admit_n(l: &mut Limiter, cost: Cost, n: u32, now: Instant) -> u32 {
    let mut admitted = 0;
    for _ in 0..n {
        if l.admit(D, cost, now) == Verdict::Admit {
            admitted += 1;
            l.release(D, cost);
        }
    }
    admitted
}

fn refused(v: Verdict) -> (Limit, Duration) {
    match v {
        Verdict::Refused { limit, retry, .. } => (limit, retry),
        Verdict::Admit => panic!("admitted"),
    }
}

/// Each class: its burst at once, then one more each `every`, and the
/// refusal says when.
fn burst_then_refill(cost: Cost, class: Class, burst: u32, every: Duration) {
    let mut l = Limiter::new(Limits::default());
    let t0 = Instant::now();
    assert_eq!(admit_n(&mut l, cost, burst, t0), burst, "the burst");
    let (limit, retry) = refused(l.admit(D, cost, t0));
    assert_eq!(limit, Limit::Class(class));
    assert_eq!(retry, every, "the next token comes after one step");
    // Just short of a step: still refused.
    let almost = t0 + every - Duration::from_millis(1);
    assert!(matches!(l.admit(D, cost, almost), Verdict::Refused { .. }));
    // One step on: exactly one more.
    let t1 = t0 + every;
    assert_eq!(admit_n(&mut l, cost, 3, t1), 1, "one token a step");
    // A few steps on: as many more, the steady rate.
    let k = burst.min(10);
    let t2 = t1 + every * k;
    assert_eq!(admit_n(&mut l, cost, k + 10, t2), k);
    // Idle long enough to fill again: the whole burst, never more.
    let t3 = t2 + every * (burst + 50);
    assert_eq!(admit_n(&mut l, cost, burst + 5, t3), burst);
}

#[test]
fn reads_are_600_then_10_a_second() {
    burst_then_refill(Cost::Read, Class::Read, 600, Duration::from_millis(100));
}

#[test]
fn actions_are_120_then_1_a_second() {
    burst_then_refill(Cost::Action, Class::Action, 120, Duration::from_secs(1));
}

#[test]
fn starts_are_5_then_1_every_6_minutes() {
    burst_then_refill(Cost::Start, Class::Start, 5, Duration::from_secs(360));
}

#[test]
fn event_streams_take_read_tokens() {
    burst_then_refill(Cost::Stream, Class::Read, 600, Duration::from_millis(100));
}

#[test]
fn the_classes_are_separate_buckets() {
    let mut l = Limiter::new(Limits::default());
    let t = Instant::now();
    assert_eq!(admit_n(&mut l, Cost::Action, 120, t), 120);
    assert!(matches!(
        l.admit(D, Cost::Action, t),
        Verdict::Refused { .. }
    ));
    // Reads and starts are untouched, and so is another device.
    assert_eq!(admit_n(&mut l, Cost::Read, 600, t), 600);
    assert_eq!(admit_n(&mut l, Cost::Start, 5, t), 5);
    assert_eq!(l.admit("device-b", Cost::Action, t), Verdict::Admit);
}

#[test]
fn a_shared_file_piece_is_never_rate_limited() {
    let mut l = Limiter::new(Limits::default());
    let t = Instant::now();
    assert_eq!(admit_n(&mut l, Cost::Free, 10_000, t), 10_000);
}

#[test]
fn an_audited_read_takes_a_read_and_an_action_or_neither() {
    let mut l = Limiter::new(Limits::default());
    let t = Instant::now();
    // File opens can't write rows faster than actions can.
    assert_eq!(admit_n(&mut l, Cost::AuditedRead, 500, t), 120);
    let (limit, _) = refused(l.admit(D, Cost::AuditedRead, t));
    assert_eq!(limit, Limit::Class(Class::Action));
    // The refused ones took no read token: 600 - 120 are left.
    assert_eq!(admit_n(&mut l, Cost::Read, 1_000, t), 480);
    // With reads gone, an audited read is refused as a read, and takes
    // no action token either.
    let mut l = Limiter::new(Limits::default());
    assert_eq!(admit_n(&mut l, Cost::Read, 600, t), 600);
    let (limit, _) = refused(l.admit(D, Cost::AuditedRead, t));
    assert_eq!(limit, Limit::Class(Class::Read));
    assert_eq!(admit_n(&mut l, Cost::Action, 1_000, t), 120);
}

#[test]
fn at_most_64_in_flight_and_16_streams_at_once() {
    let mut l = Limiter::new(Limits::default());
    let t = Instant::now();
    for _ in 0..64 {
        assert_eq!(l.admit(D, Cost::Read, t), Verdict::Admit);
    }
    let (limit, retry) = refused(l.admit(D, Cost::Read, t));
    assert_eq!(limit, Limit::AtOnce);
    assert_eq!(retry, Duration::from_secs(1));
    // The pieces of a shared file are in flight too.
    assert_eq!(refused(l.admit(D, Cost::Free, t)).0, Limit::AtOnce);
    // Streams aren't counted in flight: 16 of their own.
    for _ in 0..16 {
        assert_eq!(l.admit(D, Cost::Stream, t), Verdict::Admit);
    }
    assert_eq!(refused(l.admit(D, Cost::Stream, t)).0, Limit::AtOnce);
    // One done frees one place.
    l.release(D, Cost::Read);
    assert_eq!(l.admit(D, Cost::Read, t), Verdict::Admit);
    l.release(D, Cost::Stream);
    assert_eq!(l.admit(D, Cost::Stream, t), Verdict::Admit);
    // At-once refusals took no read token: 65 reads and 17 streams did.
    for _ in 0..64 {
        l.release(D, Cost::Read);
    }
    assert_eq!(admit_n(&mut l, Cost::Read, 1_000, t), 600 - 65 - 17);
}

#[test]
fn more_than_600_refusals_in_a_minute_hold_the_device_off_for_60_seconds() {
    let limits = Limits::default();
    let mut l = Limiter::new(limits.clone());
    let t = Instant::now();
    assert_eq!(admit_n(&mut l, Cost::Start, 5, t), 5);
    let mut floods = 0;
    for i in 0..600 {
        match l.admit(D, Cost::Start, t + Duration::from_millis(i)) {
            Verdict::Refused { flood: true, .. } => floods += 1,
            Verdict::Refused { .. } => {}
            Verdict::Admit => panic!("admitted"),
        }
    }
    assert_eq!(floods, 0, "600 refusals are not more than 600");
    assert!(!l.held(D, t + Duration::from_secs(1)));
    let at = t + Duration::from_secs(1);
    assert!(matches!(
        l.admit(D, Cost::Start, at),
        Verdict::Refused { flood: true, .. }
    ));
    assert!(l.held(D, at));
    assert!(l.held(D, at + Duration::from_secs(59)));
    assert!(!l.held(D, at + limits.hold), "held 60 seconds");
    // Another device isn't held.
    assert!(!l.held("device-b", at));
    // The flood starts a new count: the next refusal isn't one.
    assert!(matches!(
        l.admit(D, Cost::Start, at + Duration::from_secs(61)),
        Verdict::Refused { flood: false, .. }
    ));
}

#[test]
fn refusals_spread_over_more_than_a_minute_are_no_flood() {
    let mut l = Limiter::new(Limits::default());
    let t = Instant::now();
    assert_eq!(admit_n(&mut l, Cost::Start, 5, t), 5);
    // 2,000 refusals, under 10 a second: under 601 in any minute.
    for i in 0..2_000u64 {
        let v = l.admit(D, Cost::Start, t + Duration::from_millis(i * 101));
        assert!(matches!(v, Verdict::Refused { flood: false, .. }), "{i}");
    }
    assert!(l.kept(D) <= 601, "the refusals kept are bounded");
}

#[test]
fn a_rate_limited_audit_row_at_most_once_an_hour() {
    let mut l = Limiter::new(Limits::default());
    let t = Instant::now();
    assert_eq!(admit_n(&mut l, Cost::Start, 5, t), 5);
    let audited = |v: Verdict| matches!(v, Verdict::Refused { audit: true, .. });
    assert!(audited(l.admit(D, Cost::Start, t)), "the first refusal");
    for m in 1..60 {
        let at = t + Duration::from_secs(m * 60);
        // A start token comes back every 6 minutes: use it up first.
        let _ = l.admit(D, Cost::Start, at);
        assert!(!audited(l.admit(D, Cost::Start, at)), "minute {m}");
    }
    let hour = t + Duration::from_secs(3600);
    let _ = l.admit(D, Cost::Start, hour);
    assert!(audited(l.admit(D, Cost::Start, hour)), "an hour on");
}

#[test]
fn the_minutes_counts_say_which_limits_refused_and_are_drained() {
    let mut l = Limiter::new(Limits::default());
    let t = Instant::now();
    assert_eq!(admit_n(&mut l, Cost::Start, 5, t), 5);
    assert_eq!(admit_n(&mut l, Cost::Read, 603, t), 600);
    for _ in 0..2 {
        let _ = l.admit(D, Cost::Start, t);
    }
    // Another device, never refused, has no line.
    assert_eq!(l.admit("device-b", Cost::Start, t), Verdict::Admit);
    assert_eq!(
        l.summaries(),
        vec![(
            D.to_string(),
            Counts {
                read: 3,
                action: 0,
                start: 2,
                at_once: 0
            }
        )]
    );
    assert!(l.summaries().is_empty(), "drained");
}

#[test]
fn a_device_is_forgotten_once_its_buckets_would_be_full_again() {
    let mut l = Limiter::new(Limits::default());
    let t = Instant::now();
    assert_eq!(admit_n(&mut l, Cost::Read, 10, t), 10);
    assert_eq!(admit_n(&mut l, Cost::Start, 1, t), 1);
    l.forget(t);
    assert_eq!(l.len(), 1, "kept while not full");
    // Reads fill in a second, the start token in 6 minutes.
    l.forget(t + Duration::from_secs(2));
    assert_eq!(l.len(), 1, "the start bucket isn't full yet");
    l.forget(t + Duration::from_secs(360));
    assert_eq!(l.len(), 0, "forgotten once full");
    // A new entry then is the same as the old one would have been.
    assert_eq!(
        admit_n(&mut l, Cost::Start, 10, t + Duration::from_secs(360)),
        5
    );
}

#[test]
fn a_device_in_flight_or_refused_within_the_hour_is_kept() {
    let limits = Limits::default();
    let t = Instant::now();
    let later = t + Duration::from_secs(1000);
    // In flight.
    let mut l = Limiter::new(limits.clone());
    assert_eq!(l.admit(D, Cost::Stream, t), Verdict::Admit);
    l.forget(later);
    assert_eq!(l.len(), 1, "a stream is still open");
    l.release(D, Cost::Stream);
    l.forget(later);
    assert_eq!(l.len(), 0);
    // Refused: kept for the hour of its audit row, so a device can't get
    // a second row by idling until its buckets are full.
    let mut l = Limiter::new(limits);
    assert_eq!(admit_n(&mut l, Cost::Start, 6, t), 5);
    let _ = l.summaries();
    l.forget(t + Duration::from_secs(3599));
    assert_eq!(l.len(), 1);
    l.forget(t + Duration::from_secs(3600));
    assert_eq!(l.len(), 0);
}

#[test]
fn memory_doesnt_grow_with_past_devices() {
    let mut l = Limiter::new(Limits::default());
    let t = Instant::now();
    for i in 0..5_000 {
        let d = format!("device-{i}");
        assert_eq!(l.admit(&d, Cost::Read, t), Verdict::Admit);
        l.release(&d, Cost::Read);
    }
    assert_eq!(l.len(), 5_000);
    l.forget(t + Duration::from_secs(1));
    assert!(l.is_empty(), "every one is full again");
}

#[test]
fn a_connection_refused_counts_as_at_once() {
    let mut l = Limiter::new(Limits::default());
    let t = Instant::now();
    let v = l.refuse_connection(D, t);
    assert!(matches!(
        v,
        Verdict::Refused {
            limit: Limit::AtOnce,
            audit: true,
            flood: false,
            ..
        }
    ));
    assert_eq!(l.summaries()[0].1.at_once, 1);
}
