//! A prompt more than one place may answer: the terminal (or the editor
//! or `serve` client) that shows it, and the phones that have control of
//! its session (remote access, `docs/remote-protocol.md`, "Answering
//! prompts"). The first answer settles it; every later one is refused.
//!
//! The asker that shows the prompt waits on its own answer and on the
//! race at once ([`crate::permission::Asker::ask_racing`]), and stops
//! asking (closing its dialog) when the race is won elsewhere.

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Who answered a prompt, as `prompt_resolved.by` names them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answerer {
    /// `terminal`, `device`, `timeout` or `withdrawn`.
    pub kind: &'static str,
    pub name: String,
}

impl Answerer {
    /// The process's own UI or client.
    pub fn terminal() -> Answerer {
        Answerer {
            kind: "terminal",
            name: String::new(),
        }
    }
    /// A paired device, by its name.
    pub fn device(name: &str) -> Answerer {
        Answerer {
            kind: "device",
            name: name.to_string(),
        }
    }
    /// Nobody answered in time (`remote.prompt_timeout`).
    pub fn timeout() -> Answerer {
        Answerer {
            kind: "timeout",
            name: String::new(),
        }
    }
    /// Nobody answered: whoever asked withdrew it (Claude Code cancelled
    /// its request, #203), named.
    pub fn withdrawn(by: &str) -> Answerer {
        Answerer {
            kind: WITHDRAWN,
            name: by.to_string(),
        }
    }
    /// Whether whoever asked withdrew it.
    pub fn is_withdrawn(&self) -> bool {
        self.kind == WITHDRAWN
    }
}

/// `prompt_resolved.by.kind` for a prompt its asker withdrew.
pub const WITHDRAWN: &str = "withdrawn";

struct Inner<T> {
    won: Mutex<Option<(T, Answerer)>>,
    settled: Condvar,
    remote: bool,
}

/// One prompt's race. Cheap to clone; clones share it.
pub struct Race<T>(Arc<Inner<T>>);

impl<T> Clone for Race<T> {
    fn clone(&self) -> Self {
        Race(self.0.clone())
    }
}

impl<T: Clone> Default for Race<T> {
    fn default() -> Self {
        Race::new(false)
    }
}

impl<T: Clone> Race<T> {
    /// A new race; `remote` when a phone may answer it, so the asker
    /// waits for one rather than refusing a prompt no local client sees.
    pub fn new(remote: bool) -> Race<T> {
        Race(Arc::new(Inner {
            won: Mutex::new(None),
            settled: Condvar::new(),
            remote,
        }))
    }

    /// Whether a phone may answer it.
    pub fn remote(&self) -> bool {
        self.0.remote
    }

    /// Answer it: true when this answer is the first, false when it was
    /// already answered (and this one is dropped).
    pub fn settle(&self, value: T, by: Answerer) -> bool {
        let mut w = self.0.won.lock().unwrap();
        if w.is_some() {
            return false;
        }
        *w = Some((value, by));
        self.0.settled.notify_all();
        true
    }

    /// The winning answer, once there is one.
    pub fn won(&self) -> Option<(T, Answerer)> {
        self.0.won.lock().unwrap().clone()
    }

    pub fn is_won(&self) -> bool {
        self.0.won.lock().unwrap().is_some()
    }

    /// Wait up to `timeout` for an answer.
    pub fn wait(&self, timeout: Duration) -> Option<(T, Answerer)> {
        let deadline = Instant::now() + timeout;
        let mut w = self.0.won.lock().unwrap();
        loop {
            if let Some(v) = w.as_ref() {
                return Some(v.clone());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            w = self.0.settled.wait_timeout(w, left).unwrap().0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_answer_wins_and_later_ones_are_dropped() {
        let r: Race<u32> = Race::new(true);
        assert!(r.remote());
        assert!(r.won().is_none());
        assert!(r.settle(1, Answerer::device("Phone")));
        assert!(!r.settle(2, Answerer::terminal()));
        assert_eq!(r.won(), Some((1, Answerer::device("Phone"))));
    }

    #[test]
    fn waiting_ends_when_it_is_answered_or_times_out() {
        let r: Race<&'static str> = Race::new(false);
        assert_eq!(r.wait(Duration::from_millis(10)), None);
        let r2 = r.clone();
        let t = std::thread::spawn(move || r2.wait(Duration::from_secs(20)));
        assert!(r.settle("once", Answerer::terminal()));
        assert_eq!(t.join().unwrap(), Some(("once", Answerer::terminal())));
    }

    // Many answerers at once: exactly one wins, and everyone sees the
    // same winner.
    #[test]
    fn concurrent_answers_have_exactly_one_winner() {
        for round in 0..50 {
            let r: Race<usize> = Race::new(true);
            let threads: Vec<_> = (0..8)
                .map(|i| {
                    let r = r.clone();
                    std::thread::spawn(move || r.settle(i, Answerer::device(&format!("p{i}"))))
                })
                .collect();
            let wins = threads
                .into_iter()
                .map(|t| t.join().unwrap())
                .filter(|w| *w)
                .count();
            assert_eq!(wins, 1, "round {round}");
            let (v, by) = r.won().unwrap();
            assert_eq!(by.name, format!("p{v}"));
        }
    }
}
