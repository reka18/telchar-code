//! The books of requests at once (D110, stage 3).

use super::*;

fn start<T: std::fmt::Debug>(a: Arrived<T>) -> T {
    match a {
        Arrived::Start(t) => t,
        other => panic!("not started: {other:?}"),
    }
}

fn place<T: std::fmt::Debug>(a: Arrived<T>) -> usize {
    match a {
        Arrived::Queued { place } => place,
        other => panic!("not queued: {other:?}"),
    }
}

/// Up to the limit start at once; the next waits, then runs when one
/// ends.
#[test]
fn n_run_at_once_and_the_next_waits_then_runs() {
    let mut q = Queue::new(2);
    assert_eq!(start(q.arrive("a", 1)), 1);
    assert_eq!(start(q.arrive("b", 2)), 2);
    assert!(q.full());
    assert_eq!(place(q.arrive("c", 3)), 1);
    assert_eq!((q.running(), q.queued()), (2, 1));
    assert!(q.is_running("a") && q.is_waiting("c") && !q.is_running("c"));
    // One ends: the one waiting runs.
    assert_eq!(q.finish("b"), vec![("c".to_string(), 3)]);
    assert_eq!((q.running(), q.queued()), (2, 0));
    assert!(q.is_running("c") && !q.is_running("b"));
    // The rest end: nothing more to start.
    assert!(q.finish("a").is_empty());
    assert!(q.finish("c").is_empty());
    assert_eq!((q.running(), q.queued()), (0, 0));
    assert!(!q.full());
}

/// The line keeps the order requests came in; each is told its place.
#[test]
fn the_queue_keeps_arrival_order() {
    let mut q = Queue::new(1);
    start(q.arrive("r0", 0));
    for (i, id) in ["r1", "r2", "r3", "r4"].iter().enumerate() {
        assert_eq!(place(q.arrive(id, i + 1)), i + 1);
    }
    let mut order = Vec::new();
    let mut current = "r0".to_string();
    loop {
        let next = q.finish(&current);
        if next.is_empty() {
            break;
        }
        assert_eq!(next.len(), 1, "one place frees one request");
        order.push(next[0].1);
        current = next[0].0.clone();
    }
    assert_eq!(order, vec![1, 2, 3, 4]);
}

/// A request that comes while others wait waits behind them, even when a
/// place has just come free and not been handed out yet: nothing jumps
/// the line.
#[test]
fn nothing_jumps_the_line() {
    let mut q = Queue::new(1);
    start(q.arrive("a", "a"));
    place(q.arrive("b", "b"));
    // `a` ends and `b` is handed its place.
    assert_eq!(q.finish("a"), vec![("b".to_string(), "b")]);
    assert_eq!(place(q.arrive("c", "c")), 1);
}

/// A cancel takes a waiting request out of the line, and the others move
/// up; one that runs isn't the queue's to cancel.
#[test]
fn a_cancel_takes_a_waiting_request_out_of_the_line() {
    let mut q = Queue::new(1);
    start(q.arrive("a", 'a'));
    place(q.arrive("b", 'b'));
    place(q.arrive("c", 'c'));
    place(q.arrive("d", 'd'));
    assert_eq!(q.cancel("c"), Some('c'));
    assert_eq!(q.queued(), 2);
    assert!(!q.is_waiting("c"));
    // Running, or unknown: nothing.
    assert_eq!(q.cancel("a"), None);
    assert_eq!(q.cancel("zz"), None);
    assert_eq!(q.cancel("c"), None, "only once");
    assert!(q.is_running("a"));
    // The line moved up: b, then d.
    assert_eq!(q.finish("a"), vec![("b".to_string(), 'b')]);
    assert_eq!(q.finish("b"), vec![("d".to_string(), 'd')]);
}

/// Stopping: every waiting request comes out, in order, to be answered;
/// nothing is left to start.
#[test]
fn stopping_drains_the_line_in_order() {
    let mut q = Queue::new(2);
    start(q.arrive("a", 0));
    start(q.arrive("b", 0));
    place(q.arrive("c", 1));
    place(q.arrive("d", 2));
    let drained: Vec<String> = q.drain().into_iter().map(|(i, _)| i).collect();
    assert_eq!(drained, ["c", "d"]);
    assert_eq!(q.queued(), 0);
    assert!(q.finish("a").is_empty());
}

/// Stopping: a request that ends hands its place to nobody, and those
/// waiting stay in line to be answered.
#[test]
fn a_request_ending_while_stopping_starts_nothing() {
    let mut q = Queue::new(1);
    start(q.arrive("a", 0));
    place(q.arrive("b", 1));
    q.release("a");
    assert_eq!((q.running(), q.queued()), (0, 1));
    assert!(!q.is_running("b") && q.is_waiting("b"));
    let drained: Vec<String> = q.drain().into_iter().map(|(i, _)| i).collect();
    assert_eq!(drained, ["b"]);
}

/// A request delivered twice never runs twice nor waits twice.
#[test]
fn a_request_delivered_twice_is_kept_once() {
    let mut q = Queue::new(1);
    start(q.arrive("a", 1));
    assert_eq!(place(q.arrive("a", 1)), 0);
    place(q.arrive("b", 2));
    assert_eq!(place(q.arrive("b", 2)), 1);
    assert_eq!((q.running(), q.queued()), (1, 1));
}

/// A limit of 0 is taken as 1: something always runs.
#[test]
fn the_limit_is_at_least_one() {
    let mut q = Queue::new(0);
    assert_eq!(q.limit(), 1);
    start(q.arrive("a", ()));
    place(q.arrive("b", ()));
}

/// Bounded property: for a few hundred seeded sequences of arrivals,
/// ends and cancels with limits 1 to 16, the books stay right: never more
/// running than the limit, nobody waits while a place is free, each
/// request runs at most once, and they start in the order they came
/// (cancelled ones left out).
#[test]
fn any_sequence_keeps_the_books_right() {
    // A small fixed-seed generator: no dependency, the same every run.
    let mut seed: u64 = 0x5eed_d110;
    let mut next = move |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    for _ in 0..300 {
        let limit = 1 + next(16) as usize;
        let mut q: Queue<usize> = Queue::new(limit);
        let mut arrived = 0usize;
        let mut running: Vec<String> = Vec::new();
        let mut started: Vec<usize> = Vec::new();
        let mut cancelled: HashSet<usize> = HashSet::new();
        for _ in 0..60 {
            match next(3) {
                0 => {
                    let id = format!("r{arrived}");
                    match q.arrive(&id, arrived) {
                        Arrived::Start(n) => {
                            started.push(n);
                            running.push(id);
                        }
                        Arrived::Queued { place } => assert_eq!(place, q.queued()),
                    }
                    arrived += 1;
                }
                1 if !running.is_empty() => {
                    let i = next(running.len() as u64) as usize;
                    let id = running.remove(i);
                    for (nid, n) in q.finish(&id) {
                        started.push(n);
                        running.push(nid);
                    }
                }
                2 if arrived > 0 => {
                    let n = next(arrived as u64) as usize;
                    if q.cancel(&format!("r{n}")).is_some() {
                        cancelled.insert(n);
                    }
                }
                _ => {}
            }
            assert!(q.running() <= limit);
            assert_eq!(q.running(), running.len());
            assert!(q.queued() == 0 || q.full(), "waiting with a free place");
        }
        let mut seen = HashSet::new();
        for n in &started {
            assert!(seen.insert(*n), "{n} ran twice");
            assert!(!cancelled.contains(n), "{n} ran after its cancel");
        }
        assert!(started.windows(2).all(|w| w[0] < w[1]), "{started:?}");
    }
}

#[test]
fn the_queued_note_says_where_in_line() {
    let n = queued_note("worker", 4, 1);
    assert!(n.starts_with("Queued: worker is running 4 requests"), "{n}");
    assert!(n.contains("next in line"), "{n}");
    assert!(!n.contains("4/"), "no N/LIMIT: {n}");
    let n = queued_note("worker", 1, 3);
    assert!(n.contains("running 1 request already"), "{n}");
    assert!(n.contains("3rd in line"), "{n}");
    for (i, s) in [
        (1, "1st"),
        (2, "2nd"),
        (3, "3rd"),
        (4, "4th"),
        (11, "11th"),
        (12, "12th"),
        (13, "13th"),
        (21, "21st"),
        (22, "22nd"),
        (101, "101st"),
        (111, "111th"),
    ] {
        assert_eq!(ordinal(i), s);
    }
}
