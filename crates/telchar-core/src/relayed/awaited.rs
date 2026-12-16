//! The requests a session sent to other agents and waits to hear back
//! about (#397): a response to one of them is never turned away by the
//! cap on messages waiting ([`super::limit::MAX_WAITING`]). It still waits
//! its turn under the rate, in arrival order, like any other message.
//!
//! A transport whose carrier vouches that a response answers a request
//! this session sent ([`super::Transport::vouches_replies`]: the local
//! bus, whose broker sends a response only to the session the request came
//! from, and only once) needs nothing here. One that doesn't (tailbus,
//! where any peer can send a message with any `reply_to`) records each
//! request its session sends ([`super::Transport::mcp_sent`]), and a
//! response is the session's own only when its `reply_to` names one of
//! them, each taken once. So a peer can't skip the cap by sending things
//! marked as responses, and the responses that skip it are bounded by the
//! requests the session sent.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// The most requests remembered, the oldest forgotten first: a response
/// to one forgotten waits under the cap like any other message.
pub const MAX_AWAITED: usize = 1000;

/// The requests a session sent, by transport, whose responses haven't
/// come. A handle: clones share one list, so a front end holding a clone
/// sees what the session recorded, and a front end that shows several
/// sessions over one transport (the UI on tailbus) gives them one list.
#[derive(Clone, Default)]
pub struct Awaited(
    Arc<Mutex<VecDeque<(&'static str, String)>>>,
    /// Which session sent each request, when it said (D126, #410): kept
    /// after its response comes, at most [`MAX_AWAITED`].
    Arc<Mutex<VecDeque<SentBy>>>,
);

/// A request's transport, id and the session that sent it.
type SentBy = (&'static str, String, String);

impl std::fmt::Debug for Awaited {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Awaited")
            .field("requests", &self.len())
            .finish()
    }
}

impl Awaited {
    fn list(&self) -> std::sync::MutexGuard<'_, VecDeque<(&'static str, String)>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Request `id` went out on `transport`, sent by session `session`
    /// ([`Awaited::sender`]).
    pub fn sent_by(&self, transport: &dyn super::Transport, id: &str, session: &str) {
        self.sent(transport, id);
        let mut by = self.1.lock().unwrap_or_else(|e| e.into_inner());
        if by.len() >= MAX_AWAITED {
            by.pop_front();
        }
        by.push_back((transport.name(), id.to_string(), session.to_string()));
    }

    /// The session that sent request `id` on `transport`, when it was
    /// recorded with [`Awaited::sent_by`], its response come or not.
    pub fn sender(&self, transport: &dyn super::Transport, id: &str) -> Option<String> {
        self.1
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .rev()
            .find(|(t, i, _)| *t == transport.name() && i == id)
            .map(|(_, _, s)| s.clone())
    }

    /// Request `id` went out on `transport`.
    pub fn sent(&self, transport: &dyn super::Transport, id: &str) {
        let mut list = self.list();
        if list.iter().any(|(t, i)| *t == transport.name() && i == id) {
            return;
        }
        if list.len() >= MAX_AWAITED {
            list.pop_front();
        }
        list.push_back((transport.name(), id.to_string()));
    }

    /// Whether `id` is a request sent on `transport` whose response hasn't
    /// come: if so, it's forgotten, so a second response to it isn't.
    pub fn take(&self, transport: &dyn super::Transport, id: &str) -> bool {
        let mut list = self.list();
        match list
            .iter()
            .position(|(t, i)| *t == transport.name() && i == id)
        {
            Some(at) => {
                list.remove(at);
                true
            }
            None => false,
        }
    }

    /// How many requests wait for a response.
    pub fn len(&self) -> usize {
        self.list().len()
    }

    /// Whether none does.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each request admits one response, on its own transport only.
    #[test]
    fn a_request_is_taken_once_on_its_own_transport() {
        let a = Awaited::default();
        a.sent(&crate::tailbus_peer::Transport, "01REQ");
        a.sent(&crate::tailbus_peer::Transport, "01REQ");
        assert_eq!(a.len(), 1, "recorded once");
        assert!(
            !a.take(&crate::bus::Transport, "01REQ"),
            "another transport's"
        );
        assert!(!a.take(&crate::tailbus_peer::Transport, "01NOPE"));
        let clone = a.clone();
        assert!(clone.take(&crate::tailbus_peer::Transport, "01REQ"));
        assert!(
            !a.take(&crate::tailbus_peer::Transport, "01REQ"),
            "only once"
        );
        assert!(a.is_empty());
    }

    /// D126, #410: the session that sent a request is known after its
    /// response came, on its own transport only.
    #[test]
    fn the_sender_of_a_request_is_kept() {
        let a = Awaited::default();
        a.sent_by(&crate::tailbus_peer::Transport, "01REQ", "ses_r1");
        assert!(a.take(&crate::tailbus_peer::Transport, "01REQ"));
        assert_eq!(
            a.sender(&crate::tailbus_peer::Transport, "01REQ")
                .as_deref(),
            Some("ses_r1")
        );
        assert_eq!(a.sender(&crate::bus::Transport, "01REQ"), None);
        assert_eq!(a.sender(&crate::tailbus_peer::Transport, "01X"), None);
    }

    /// The list is bounded: the oldest is forgotten first.
    #[test]
    fn at_most_a_thousand_are_remembered() {
        let a = Awaited::default();
        for i in 0..MAX_AWAITED + 2 {
            a.sent(&crate::tailbus_peer::Transport, &format!("r{i}"));
        }
        assert_eq!(a.len(), MAX_AWAITED);
        assert!(!a.take(&crate::tailbus_peer::Transport, "r0"));
        assert!(!a.take(&crate::tailbus_peer::Transport, "r1"));
        assert!(a.take(&crate::tailbus_peer::Transport, "r2"));
        assert!(a.take(
            &crate::tailbus_peer::Transport,
            &format!("r{}", MAX_AWAITED + 1)
        ));
    }
}
