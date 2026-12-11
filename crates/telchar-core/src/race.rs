//! A prompt more than one place may answer: the terminal (or the editor
//! or `serve` client) that shows it, and the phones that have control of
//! its session (remote access, `docs/remote-protocol.md`, "Answering
//! prompts"). The first answer settles it; every later one is refused.
//!
//! The asker that shows the prompt waits on its own answer and on the
//! race at once ([`crate::permission::Asker::ask_racing`]), and stops
//! asking (closing its dialog) when the race is won elsewhere.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

/// Who answered a prompt, as `prompt_resolved.by` names them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answerer {
    /// `terminal`, `device`, `timeout` or `withdrawn` (or [`LOST`], which
    /// only takes an answer back).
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
    /// The answer never reached whoever asked (named): it stopped first,
    /// and writing the answer to it failed (Claude Code's input closed as
    /// it exited, #245). Only ever takes an answer back
    /// ([`Race::revoke`]); it never wins a race.
    pub fn lost(by: &str) -> Answerer {
        Answerer {
            kind: LOST,
            name: by.to_string(),
        }
    }
    /// Whether the answer never reached whoever asked.
    pub fn is_lost(&self) -> bool {
        self.kind == LOST
    }
    /// What a place that gave an answer says when this one took it back
    /// ([`Race::on_revoked`]): withdrawn by whoever asked, or lost on the
    /// way to it. Names are the caller's to make safe for display.
    pub fn unsent_notice(&self) -> String {
        if self.is_lost() {
            format!(
                "{} stopped before the answer reached it: nothing was answered.",
                self.name
            )
        } else {
            format!("{} withdrew the prompt: nothing was answered.", self.name)
        }
    }
}

/// `prompt_resolved.by.kind` for a prompt its asker withdrew.
pub const WITHDRAWN: &str = "withdrawn";

/// [`Answerer::kind`] for an answer that never reached whoever asked. Not
/// a `prompt_resolved.by.kind`: a phone or `serve` client is told
/// `withdrawn` for it, as for any answer that wasn't used.
pub const LOST: &str = "lost";

struct Inner<T> {
    won: Mutex<Option<(T, Answerer)>>,
    settled: Condvar,
    remote: bool,
    /// The race this one is part of ([`Race::under`]): it decides.
    parent: Option<Race<T>>,
    /// The races part of this one, which take its winner.
    children: Mutex<Vec<Weak<Inner<T>>>>,
    /// Won by an answer that didn't come through this race (its parent's
    /// own, or another part's).
    inherited: AtomicBool,
    /// Its answer taken back before it was used (kept at the top).
    revoked: Mutex<Revoked>,
}

/// Told who took a race's answer back.
type Told = Box<dyn FnOnce(&Answerer) + Send>;

/// Who took a race's answer back, and who waits to hear of it.
#[derive(Default)]
struct Revoked {
    by: Option<Answerer>,
    told: Vec<Told>,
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
            parent: None,
            children: Mutex::default(),
            inherited: AtomicBool::new(false),
            revoked: Mutex::default(),
        }))
    }

    /// A race that is part of `parent`, for an asker that adds answerers
    /// of its own (the phones): one answer settles both at once, under
    /// one lock, so an answer here and one to `parent` (Claude Code
    /// withdrawing the prompt, #238) can never both win. Whichever comes
    /// first wins both; one already given to `parent` is this one's from
    /// the start.
    pub fn under(parent: &Race<T>, remote: bool) -> Race<T> {
        let child = Race(Arc::new(Inner {
            won: Mutex::new(None),
            settled: Condvar::new(),
            remote,
            parent: Some(parent.clone()),
            children: Mutex::default(),
            inherited: AtomicBool::new(false),
            revoked: Mutex::default(),
        }));
        // Under the deciding lock, so no answer slips between the check
        // and the link.
        let root = child.root();
        let won = root.0.won.lock().unwrap();
        let given = if Arc::ptr_eq(&root.0, &parent.0) {
            won.clone()
        } else {
            // Locked after the root's, as everywhere.
            parent.0.won.lock().unwrap().clone()
        };
        match given {
            Some(v) => {
                *child.0.won.lock().unwrap() = Some(v);
                child.0.inherited.store(true, Ordering::SeqCst);
            }
            None => {
                let mut c = parent.0.children.lock().unwrap();
                c.retain(|w| w.strong_count() > 0);
                c.push(Arc::downgrade(&child.0));
            }
        }
        drop(won);
        child
    }

    /// The race that decides this one: the topmost it is part of.
    fn root(&self) -> Race<T> {
        let mut r = self.clone();
        while let Some(p) = r.0.parent.clone() {
            r = p;
        }
        r
    }

    /// Whether `origin` is this race or part of it.
    fn holds(&self, origin: &Arc<Inner<T>>) -> bool {
        let mut at = Some(Race(origin.clone()));
        while let Some(r) = at {
            if Arc::ptr_eq(&r.0, &self.0) {
                return true;
            }
            at = r.0.parent.clone();
        }
        false
    }

    /// Whether a phone may answer it.
    pub fn remote(&self) -> bool {
        self.0.remote
    }

    /// Answer it: true when this answer is the first, false when it was
    /// already answered (and this one is dropped). A race that is part of
    /// another ([`Race::under`]) is answered where it is decided, with the
    /// whole of it.
    pub fn settle(&self, value: T, by: Answerer) -> bool {
        let root = self.root();
        let mut w = root.0.won.lock().unwrap();
        if w.is_some() {
            return false;
        }
        *w = Some((value.clone(), by.clone()));
        root.0.settled.notify_all();
        // Still under the deciding lock: nobody sees one part won and
        // another not.
        root.spread(&value, &by, &self.0);
        true
    }

    /// Give every part of this race its winner, `origin` the race it was
    /// answered through.
    fn spread(&self, value: &T, by: &Answerer, origin: &Arc<Inner<T>>) {
        let children: Vec<Race<T>> = self
            .0
            .children
            .lock()
            .unwrap()
            .iter()
            .filter_map(|w| w.upgrade().map(Race))
            .collect();
        for c in children {
            {
                let mut cw = c.0.won.lock().unwrap();
                if cw.is_none() {
                    *cw = Some((value.clone(), by.clone()));
                    c.0.inherited.store(!c.holds(origin), Ordering::SeqCst);
                    c.0.settled.notify_all();
                }
            }
            c.spread(value, by, origin);
        }
    }

    /// The winning answer, once there is one.
    pub fn won(&self) -> Option<(T, Answerer)> {
        self.0.won.lock().unwrap().clone()
    }

    pub fn is_won(&self) -> bool {
        self.0.won.lock().unwrap().is_some()
    }

    /// Whether it was won by an answer that didn't come through it: one
    /// given to the race it is part of, or to another part of that.
    pub fn inherited(&self) -> bool {
        self.is_won() && self.0.inherited.load(Ordering::SeqCst)
    }

    /// Take back the answer that won (Claude Code withdrew the prompt
    /// after it was answered, but before the answer was sent, #238): it
    /// is not used, and whoever gave it is told ([`Race::on_revoked`]).
    /// False when it isn't won, its winner withdrew it already, or it was
    /// taken back already. Decided for the whole race, as an answer is.
    pub fn revoke(&self, by: Answerer) -> bool {
        let root = self.root();
        if root.won().is_none_or(|(_, w)| w.is_withdrawn()) {
            return false;
        }
        let told = {
            let mut r = root.0.revoked.lock().unwrap();
            if r.by.is_some() {
                return false;
            }
            r.by = Some(by.clone());
            std::mem::take(&mut r.told)
        };
        for f in told {
            f(&by);
        }
        true
    }

    /// Who took the winning answer back, if anyone did.
    pub fn revoked(&self) -> Option<Answerer> {
        self.root().0.revoked.lock().unwrap().by.clone()
    }

    /// Run `f` with who took the answer back, once anyone does: at once
    /// if it already was. For whoever showed the answer as given, so it
    /// can say it went nowhere.
    pub fn on_revoked(&self, f: impl FnOnce(&Answerer) + Send + 'static) {
        let root = self.root();
        let mut r = root.0.revoked.lock().unwrap();
        match r.by.clone() {
            Some(by) => {
                drop(r);
                f(&by);
            }
            None => r.told.push(Box::new(f)),
        }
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

    // #238: a race that is part of another is decided with it, under one
    // lock. An answer through the part wins both and is its own; one to
    // the whole (a withdrawal) wins the part too, inherited, and a later
    // answer there is refused.
    #[test]
    fn a_part_and_its_whole_have_one_winner() {
        let whole: Race<u32> = Race::new(false);
        let part = Race::under(&whole, true);
        assert!(part.remote() && !whole.remote());
        assert!(part.settle(1, Answerer::terminal()));
        assert_eq!(whole.won(), Some((1, Answerer::terminal())));
        assert!(!part.inherited(), "answered through it");
        assert!(
            !whole.settle(2, Answerer::withdrawn("Claude Code")),
            "already won"
        );
        assert_eq!(part.won(), Some((1, Answerer::terminal())));

        let whole: Race<u32> = Race::new(false);
        let part = Race::under(&whole, false);
        let sibling = Race::under(&whole, false);
        assert!(whole.settle(7, Answerer::withdrawn("Claude Code")));
        assert_eq!(part.won(), Some((7, Answerer::withdrawn("Claude Code"))));
        assert!(part.inherited() && sibling.inherited());
        assert!(!part.settle(8, Answerer::device("Phone")));
        assert!(!sibling.settle(9, Answerer::terminal()));
        assert!(!whole.inherited(), "nothing above it");

        // A sibling's answer is inherited by the other part.
        let whole: Race<u32> = Race::new(false);
        let a = Race::under(&whole, false);
        let b = Race::under(&whole, false);
        assert!(a.settle(3, Answerer::device("Phone")));
        assert!(!a.inherited() && b.inherited());
        assert_eq!(b.won(), Some((3, Answerer::device("Phone"))));

        // Joined after the whole was won: won from the start, inherited.
        let late = Race::under(&whole, false);
        assert_eq!(late.won(), Some((3, Answerer::device("Phone"))));
        assert!(late.inherited());
        assert!(!late.settle(4, Answerer::terminal()));
    }

    // A part of a part: the topmost decides, and waiting on any part
    // wakes when it does.
    #[test]
    fn nested_parts_are_decided_at_the_top_and_waiters_wake() {
        let top: Race<&'static str> = Race::new(false);
        let mid = Race::under(&top, false);
        let low = Race::under(&mid, false);
        let waiting = {
            let low = low.clone();
            std::thread::spawn(move || low.wait(Duration::from_secs(20)))
        };
        assert!(top.settle("gone", Answerer::withdrawn("Claude Code")));
        assert_eq!(
            waiting.join().unwrap(),
            Some(("gone", Answerer::withdrawn("Claude Code")))
        );
        assert!(mid.inherited() && low.inherited());

        let top: Race<&'static str> = Race::new(false);
        let mid = Race::under(&top, false);
        let low = Race::under(&mid, false);
        assert!(low.settle("yes", Answerer::terminal()));
        assert!(
            !low.inherited() && !mid.inherited(),
            "answered through both"
        );
        assert_eq!(top.won().unwrap().0, "yes");
    }

    // An answer through a part racing one to the whole: exactly one wins,
    // and both see the same winner (bounded: 4 threads, 50 rounds).
    #[test]
    fn a_part_racing_its_whole_has_exactly_one_winner() {
        for round in 0..50 {
            let whole: Race<usize> = Race::new(false);
            let part = Race::under(&whole, true);
            let threads: Vec<_> = (0..4)
                .map(|i| {
                    let (whole, part) = (whole.clone(), part.clone());
                    std::thread::spawn(move || {
                        if i % 2 == 0 {
                            part.settle(i, Answerer::terminal())
                        } else {
                            whole.settle(i, Answerer::withdrawn("Claude Code"))
                        }
                    })
                })
                .collect();
            let wins = threads
                .into_iter()
                .map(|t| t.join().unwrap())
                .filter(|w| *w)
                .count();
            assert_eq!(wins, 1, "round {round}");
            let (v, by) = whole.won().unwrap();
            assert_eq!(part.won(), Some((v, by.clone())), "round {round}");
            assert_eq!(by.is_withdrawn(), v % 2 == 1, "round {round}");
            assert_eq!(part.inherited(), by.is_withdrawn(), "round {round}");
        }
    }

    // #238: an answer taken back after it won is used by nobody, and
    // whoever showed it, through any part, hears of it once, even when
    // listening only afterwards. Nothing unanswered or withdrawn is taken
    // back.
    #[test]
    fn a_taken_back_answer_tells_whoever_gave_it() {
        use std::sync::atomic::AtomicUsize;
        let whole: Race<u32> = Race::new(false);
        let part = Race::under(&whole, true);
        assert!(!whole.revoke(Answerer::withdrawn("Claude Code")), "not won");
        let heard = Arc::new(Mutex::new(Vec::new()));
        let h = heard.clone();
        part.on_revoked(move |by| h.lock().unwrap().push(by.name.clone()));
        assert!(part.settle(1, Answerer::terminal()));
        assert!(whole.revoke(Answerer::withdrawn("Claude Code")));
        assert!(!whole.revoke(Answerer::withdrawn("Claude Code")), "once");
        assert_eq!(*heard.lock().unwrap(), vec!["Claude Code".to_string()]);
        assert_eq!(part.revoked(), Some(Answerer::withdrawn("Claude Code")));
        let late = Arc::new(AtomicUsize::new(0));
        let l = late.clone();
        whole.on_revoked(move |_| {
            l.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(late.load(Ordering::SeqCst), 1, "told at once");

        let whole: Race<u32> = Race::new(false);
        assert!(whole.settle(0, Answerer::withdrawn("Claude Code")));
        assert!(!whole.revoke(Answerer::withdrawn("Claude Code")));
        assert_eq!(whole.revoked(), None);
    }
}
