//! Requests their senders called off, over any transport (D126): keyed by
//! transport and id, as [`super::Answered`] is, so a cancel that came over
//! one transport never calls off a request that came over another, and a
//! wake-up for whoever waits on one (a turn, an ask).

use super::Transport;
use std::collections::HashSet;
use std::sync::Mutex;

/// The requests called off, by transport and id.
#[derive(Default)]
pub struct Cancels {
    set: Mutex<HashSet<(&'static str, String)>>,
    notify: tokio::sync::Notify,
}

impl Cancels {
    fn key(t: &dyn Transport, id: &str) -> (&'static str, String) {
        (t.name(), id.to_string())
    }

    /// Request `id` on `t` was called off.
    pub fn cancel(&self, t: &dyn Transport, id: &str) {
        self.set.lock().unwrap().insert(Self::key(t, id));
        self.notify.notify_waiters();
    }

    pub fn is_cancelled(&self, t: &dyn Transport, id: &str) -> bool {
        self.set.lock().unwrap().contains(&Self::key(t, id))
    }

    /// Forget request `id` on `t` (it's dealt with).
    pub fn forget(&self, t: &dyn Transport, id: &str) {
        self.set.lock().unwrap().remove(&Self::key(t, id));
    }

    /// Wait until request `id` on `t` is called off.
    pub async fn wait(&self, t: &dyn Transport, id: &str) {
        loop {
            let n = self.notify.notified();
            tokio::pin!(n);
            n.as_mut().enable();
            if self.is_cancelled(t, id) {
                return;
            }
            n.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cancel over one transport never calls off a request over another
    /// with the same id.
    #[test]
    fn a_cancel_is_for_its_own_transport_only() {
        let c = Cancels::default();
        c.cancel(&crate::tailbus_peer::Transport, "01X");
        assert!(c.is_cancelled(&crate::tailbus_peer::Transport, "01X"));
        assert!(!c.is_cancelled(&crate::bus::Transport, "01X"));
        c.forget(&crate::tailbus_peer::Transport, "01X");
        assert!(!c.is_cancelled(&crate::tailbus_peer::Transport, "01X"));
    }
}
