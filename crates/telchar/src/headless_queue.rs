//! A headless agent's requests at once (D110, stage 3): up to its limit
//! run, and the rest wait their turn in the order they came, as Claude
//! Code runs background sessions in parallel. A request over the limit is
//! never refused: a bus request already waits, and refusing it would make
//! every sender retry.
//!
//! [`Queue`] only keeps the books: which requests run, which wait and in
//! what order. `headless` starts, cancels and answers them.

use std::collections::{HashSet, VecDeque};

/// What became of a request that came in.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Arrived<T> {
    /// A place was free: it runs now.
    Start(T),
    /// Every place is taken: it waits, `place` in line (1 is next).
    Queued { place: usize },
}

/// The requests running and waiting, by id.
#[derive(Debug)]
pub(crate) struct Queue<T> {
    limit: usize,
    running: HashSet<String>,
    waiting: VecDeque<(String, T)>,
}

impl<T> Queue<T> {
    /// A queue running at most `limit` at once (at least one).
    pub(crate) fn new(limit: usize) -> Queue<T> {
        Queue {
            limit: limit.max(1),
            running: HashSet::new(),
            waiting: VecDeque::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn limit(&self) -> usize {
        self.limit
    }

    pub(crate) fn running(&self) -> usize {
        self.running.len()
    }

    pub(crate) fn queued(&self) -> usize {
        self.waiting.len()
    }

    /// Whether every place is taken.
    pub(crate) fn full(&self) -> bool {
        self.running.len() >= self.limit
    }

    pub(crate) fn is_running(&self, id: &str) -> bool {
        self.running.contains(id)
    }

    pub(crate) fn is_waiting(&self, id: &str) -> bool {
        self.waiting.iter().any(|(i, _)| i == id)
    }

    /// Request `id` came in: it starts when a place is free (and counts
    /// as running from now), else waits behind those already waiting. An
    /// id already here (a message delivered twice) is only said to wait
    /// where it is, so it never runs twice.
    pub(crate) fn arrive(&mut self, id: &str, item: T) -> Arrived<T> {
        if self.running.contains(id) {
            return Arrived::Queued { place: 0 };
        }
        if let Some(p) = self.waiting.iter().position(|(i, _)| i == id) {
            return Arrived::Queued { place: p + 1 };
        }
        if !self.full() && self.waiting.is_empty() {
            self.running.insert(id.to_string());
            return Arrived::Start(item);
        }
        self.waiting.push_back((id.to_string(), item));
        Arrived::Queued {
            place: self.waiting.len(),
        }
    }

    /// Request `id` ended (answered, called off or failed): its place goes
    /// to the requests that waited longest, as many as now fit. Those
    /// returned count as running.
    pub(crate) fn finish(&mut self, id: &str) -> Vec<(String, T)> {
        self.running.remove(id);
        let mut out = Vec::new();
        while !self.full() {
            let Some((i, item)) = self.waiting.pop_front() else {
                break;
            };
            self.running.insert(i.clone());
            out.push((i, item));
        }
        out
    }

    /// Request `id` ended while the agent stops: its place is handed to
    /// nobody, so nothing waiting starts now (each is answered instead).
    pub(crate) fn release(&mut self, id: &str) {
        self.running.remove(id);
    }

    /// Request `id`, still waiting, is called off: taken out of the line.
    /// `None` when it isn't waiting (running, or not here).
    #[cfg(test)]
    pub(crate) fn cancel(&mut self, id: &str) -> Option<T> {
        let p = self.waiting.iter().position(|(i, _)| i == id)?;
        self.waiting.remove(p).map(|(_, item)| item)
    }

    /// [`Queue::cancel`], only when the request waiting under `id` is one
    /// `which` takes (D126: a cancel over one transport calls off only its
    /// own transport's request).
    pub(crate) fn cancel_if(&mut self, id: &str, which: impl Fn(&T) -> bool) -> Option<T> {
        let p = self
            .waiting
            .iter()
            .position(|(i, item)| i == id && which(item))?;
        self.waiting.remove(p).map(|(_, item)| item)
    }

    /// Every request still waiting, in order, taken out (the agent is
    /// stopping: each is answered).
    pub(crate) fn drain(&mut self) -> Vec<(String, T)> {
        self.waiting.drain(..).collect()
    }
}

/// `n` as an ordinal: `1st`, `2nd`, `3rd`, `11th`, `22nd`.
pub(crate) fn ordinal(n: usize) -> String {
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

/// The progress note a request that waits gets: that it's queued, and
/// where in line.
pub(crate) fn queued_note(name: &str, running: usize, place: usize) -> String {
    let next = if place <= 1 {
        "next in line".to_string()
    } else {
        format!("{} in line", ordinal(place))
    };
    format!(
        "Queued: {name} is running {running} request{} already, as many as it runs at once. This one is {next}, and starts when one of them ends.",
        if running == 1 { "" } else { "s" }
    )
}

#[cfg(test)]
#[path = "headless_queue_tests.rs"]
mod tests;
