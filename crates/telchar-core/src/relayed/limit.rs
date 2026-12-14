//! The limit on turns other agents' messages start in one session (D125,
//! layer 3), over every transport: at most [`MAX_TURNS`] in any
//! [`WINDOW`]; a message past it waits, in order, and starts when there is
//! room; at most [`MAX_WAITING`] wait. It bounds every chain of agents
//! asking each other, counted or not, including one through an agent that
//! drops the hop count.
//!
//! The limit only counts. The front end that takes messages keeps those
//! waiting, in its own queues, as it already did while a turn ran: it asks
//! [`Limit::wait`] before it starts one and [`takes`] when one arrives.
//! The session records each turn as it starts
//! ([`crate::session::Session::prompt_relayed`],
//! [`crate::session::Session::prompt_from_bus`]), so a turn the person
//! starts is never counted, nor ever held up.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The most turns other agents' messages start in one session in any
/// [`WINDOW`].
pub const MAX_TURNS: usize = 30;

/// The window [`MAX_TURNS`] is counted over: 10 minutes. A fast loop slows
/// to 3 turns a minute.
pub const WINDOW: Duration = Duration::from_secs(600);

/// The most messages from other agents that wait for a turn in one
/// session, Claude Code's number. Past it, a request is answered at once
/// with [`FULL`].
pub const MAX_WAITING: usize = 50;

/// The answer a request gets when [`MAX_WAITING`] messages wait already.
pub const FULL: &str = "Not taken: this session has 50 messages from other agents waiting, which looks like a loop. Try again later.";

/// What the limit reads the time from: [`Instant::now`], or a test's own
/// clock, so no test sleeps on the rate.
pub type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

/// The turns other agents started in one session, over the last
/// [`WINDOW`]. A handle: clones share one count, so a front end holding a
/// clone sees what the session recorded.
#[derive(Clone)]
pub struct Limit {
    started: Arc<Mutex<VecDeque<Instant>>>,
    clock: Clock,
}

impl Default for Limit {
    fn default() -> Limit {
        Limit::with_clock(Arc::new(Instant::now))
    }
}

impl std::fmt::Debug for Limit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Limit")
            .field("started", &self.started().len())
            .finish()
    }
}

impl Limit {
    /// A limit that reads the time from `clock`.
    pub fn with_clock(clock: Clock) -> Limit {
        Limit {
            started: Arc::default(),
            clock,
        }
    }

    /// The turns started within the window, oldest first, older ones
    /// forgotten.
    fn started(&self) -> std::sync::MutexGuard<'_, VecDeque<Instant>> {
        let now = (self.clock)();
        let mut started = self.started.lock().unwrap_or_else(|e| e.into_inner());
        while started
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) >= WINDOW)
        {
            started.pop_front();
        }
        started
    }

    /// How long until another agent's message may start a turn: `None`
    /// when it may now.
    pub fn wait(&self) -> Option<Duration> {
        let now = (self.clock)();
        let started = self.started();
        if started.len() < MAX_TURNS {
            return None;
        }
        // Room comes when the oldest of the last MAX_TURNS leaves the window.
        let oldest = started[started.len() - MAX_TURNS];
        Some(
            (oldest + WINDOW)
                .saturating_duration_since(now)
                .max(Duration::from_millis(1)),
        )
    }

    /// Record a turn another agent's message started, now.
    pub fn start(&self) {
        let now = (self.clock)();
        self.started().push_back(now);
    }

    /// The turns other agents started within the window.
    pub fn count(&self) -> usize {
        self.started().len()
    }
}

/// Whether a message from another agent may wait for a turn, when
/// `waiting` already do: fewer than [`MAX_WAITING`].
pub fn takes(waiting: usize) -> bool {
    waiting < MAX_WAITING
}

/// The line a person sees when messages from other agents wait for the
/// limit: how many, and when the next starts.
pub fn waiting_line(waiting: usize, wait: Duration) -> String {
    let secs = wait.as_secs().max(1);
    let when = if secs < 90 {
        format!("{secs} s")
    } else {
        format!("{} min", secs.div_ceil(60))
    };
    format!(
        "⇄ {waiting} message(s) from other agents wait: this session took {MAX_TURNS} turns from other agents in the last {} minutes, the most. The next starts in {when}.",
        WINDOW.as_secs() / 60
    )
}

/// The line a person sees when a message from another agent wasn't taken
/// because [`MAX_WAITING`] wait already.
pub fn full_line(from: &str, what: &str) -> String {
    format!("⇄ not taken: a {what} from {from}, since {MAX_WAITING} messages from other agents wait already, which looks like a loop")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A clock a test moves by hand.
    pub(crate) fn hand_clock() -> (Clock, Arc<Mutex<Instant>>) {
        let now = Arc::new(Mutex::new(Instant::now()));
        let n = now.clone();
        (Arc::new(move || *n.lock().unwrap()), now)
    }

    fn advance(now: &Arc<Mutex<Instant>>, by: Duration) {
        *now.lock().unwrap() += by;
    }

    /// 30 turns start at once; the 31st waits until the first leaves the
    /// window, 10 minutes after it started, and the next ones as each
    /// leaves, so a loop runs at 3 turns a minute.
    #[test]
    fn thirty_turns_in_ten_minutes_then_waiting() {
        let (clock, now) = hand_clock();
        let l = Limit::with_clock(clock);
        for i in 0..MAX_TURNS {
            assert_eq!(l.wait(), None, "turn {i}");
            l.start();
            advance(&now, Duration::from_secs(10));
        }
        // 300 s passed since the first: 300 s more until it leaves.
        assert_eq!(l.count(), MAX_TURNS);
        assert_eq!(l.wait(), Some(Duration::from_secs(300)));
        advance(&now, Duration::from_secs(299));
        assert!(l.wait().is_some());
        advance(&now, Duration::from_secs(1));
        assert_eq!(l.wait(), None, "the first left the window");
        l.start();
        // The next room is when the second leaves: 10 s later.
        assert_eq!(l.wait(), Some(Duration::from_secs(10)));
    }

    /// Turns started all at once drain together once the window passes.
    #[test]
    fn a_burst_drains_as_time_passes() {
        let (clock, now) = hand_clock();
        let l = Limit::with_clock(clock);
        for _ in 0..MAX_TURNS {
            l.start();
        }
        assert_eq!(l.wait(), Some(WINDOW));
        advance(&now, WINDOW - Duration::from_secs(1));
        assert_eq!(l.wait(), Some(Duration::from_secs(1)));
        advance(&now, Duration::from_secs(1));
        assert_eq!((l.wait(), l.count()), (None, 0));
    }

    /// Clones share one count: what the session records, its front end
    /// sees.
    #[test]
    fn clones_share_the_count() {
        let (clock, _now) = hand_clock();
        let l = Limit::with_clock(clock);
        let other = l.clone();
        for _ in 0..MAX_TURNS {
            other.start();
        }
        assert!(l.wait().is_some());
    }

    #[test]
    fn at_most_fifty_wait() {
        assert!(takes(0));
        assert!(takes(MAX_WAITING - 1));
        assert!(!takes(MAX_WAITING));
        assert!(!takes(MAX_WAITING + 1));
        assert!(FULL.contains(&MAX_WAITING.to_string()));
    }

    #[test]
    fn the_lines_say_why() {
        assert_eq!(
            waiting_line(3, Duration::from_secs(300)),
            "⇄ 3 message(s) from other agents wait: this session took 30 turns from other agents in the last 10 minutes, the most. The next starts in 5 min."
        );
        assert!(waiting_line(1, Duration::from_millis(10)).ends_with("starts in 1 s."));
        assert_eq!(
            full_line("worker", "request"),
            "⇄ not taken: a request from worker, since 50 messages from other agents wait already, which looks like a loop"
        );
    }
}
