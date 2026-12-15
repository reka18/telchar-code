//! The mark a session keeps while a turn another agent's message started
//! runs (#336), whatever transport carried the message, and the requests
//! a session has answered.
//!
//! A session holds at most one [`Turn`]: set when such a turn starts
//! ([`crate::session::Session::prompt_relayed`]), cleared when it ends.
//! Everything the session's own code needs of it is here, so that code
//! names no transport: whose words the turn's prompt is for auto mode's
//! classifier (D113), who sent it (named on each permission prompt in
//! it), whether a reply is owed, where a reply the model sends goes and
//! how far along its chain a request it sends on is.

use super::Transport;
use crate::auto_mode::Said;

/// A turn another agent's message started, while it runs.
///
/// Made only by [`Turn::new`], which classifies the prompt then and there:
/// there is no turn without its [`Said`], and never one that is the
/// user's own words.
#[derive(Clone)]
pub struct Turn {
    /// The transport that carried it: the one the session asks whether an
    /// MCP call is a reply to it ([`Transport::mcp_reply`], #346).
    carrier: &'static dyn Transport,
    transport: &'static str,
    id: String,
    from: String,
    prompt: String,
    said: Said,
    reply_owed: bool,
    hop: u32,
    counted: bool,
}

impl Turn {
    /// The turn for message `id` from `from` (the sender as its transport
    /// names it, as [`super::Relayed::from`] has it), carried by
    /// `transport`, whose model is given `prompt` (the transport's frame).
    ///
    /// Whose words the prompt is comes from `transport`'s
    /// [`Transport::said`]. When that doesn't recognise the prompt as its
    /// frame, or claims it as the user's own, the turn is `from`'s,
    /// [`Said::External`]: another agent's message is never recorded as
    /// the user's words, nor as nobody's.
    ///
    /// `reply_owed`: whether the sender waits for an answer (a request).
    /// `hop`: how far along a chain of requests between agents the message
    /// is, `Some(n)` where its transport carried a count, `None` where it
    /// didn't: such a turn is at [`super::UNCOUNTED_HOP`] (D125).
    ///
    /// `transport` is `'static` (a unit struct, `&your_module::Transport`)
    /// because the turn keeps it: while the turn runs, the session asks it
    /// whether an MCP call the model makes is its reply
    /// ([`Transport::mcp_reply`]).
    pub fn new(
        transport: &'static dyn Transport,
        id: impl Into<String>,
        from: impl Into<String>,
        prompt: &str,
        reply_owed: bool,
        hop: Option<u32>,
    ) -> Turn {
        let from = from.into();
        let said = match transport.said(prompt) {
            Some(s @ (Said::Session { .. } | Said::External { .. })) => s,
            Some(Said::User(_)) | None => Said::External {
                from: from.clone(),
                text: prompt.to_string(),
            },
        };
        Turn {
            carrier: transport,
            transport: transport.name(),
            id: id.into(),
            from,
            prompt: prompt.to_string(),
            said,
            reply_owed,
            hop: hop.unwrap_or(super::UNCOUNTED_HOP),
            counted: hop.is_some(),
        }
    }

    /// Whether `transport` carried it. A transport's own tools ask this
    /// before taking a reply's target or a hop count from the turn: a
    /// turn another transport started is none of theirs.
    pub fn by(&self, transport: &dyn Transport) -> bool {
        self.transport == transport.name()
    }

    /// The transport that carried it.
    pub fn carrier(&self) -> &'static dyn Transport {
        self.carrier
    }

    /// The name of the transport that carried it ([`Transport::name`]).
    pub fn transport(&self) -> &'static str {
        self.transport
    }

    /// The message's id, as its transport gave it.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The sender, as its transport names it.
    pub fn from(&self) -> &str {
        &self.from
    }

    /// The prompt its model is given: the transport's frame, the words
    /// [`Turn::said`] classifies.
    pub fn prompt(&self) -> &str {
        &self.prompt
    }

    /// Whose words its prompt is, for auto mode's classifier (D113).
    pub fn said(&self) -> &Said {
        &self.said
    }

    /// Whether its sender waits for an answer.
    pub fn reply_owed(&self) -> bool {
        self.reply_owed
    }

    /// How far along its chain of requests it is: the count its transport
    /// carried, else [`super::UNCOUNTED_HOP`].
    pub fn hop(&self) -> u32 {
        self.hop
    }

    /// Whether its transport carried a hop count.
    pub fn counted(&self) -> bool {
        self.counted
    }

    /// Who a reply the model sends goes to when it names no one: the
    /// sender, when the reply answers this turn's message (`reply_to` is
    /// its id); `None` otherwise.
    pub fn reply_target(&self, reply_to: Option<&str>) -> Option<&str> {
        (reply_to == Some(self.id.as_str())).then_some(self.from.as_str())
    }

    /// The hop of a message the model sends from this turn, over any
    /// transport: a request is one further along the chain, so a loop
    /// between agents ends ([`super::MAX_HOPS`]); any other message stays
    /// at the turn's.
    pub fn hop_of(&self, request: bool) -> u32 {
        if request {
            self.hop.saturating_add(1)
        } else {
            self.hop
        }
    }
}

impl PartialEq for Turn {
    /// Transports are told apart by name ([`Transport::name`]).
    fn eq(&self, o: &Turn) -> bool {
        self.transport == o.transport
            && self.id == o.id
            && self.from == o.from
            && self.prompt == o.prompt
            && self.said == o.said
            && self.reply_owed == o.reply_owed
            && self.hop == o.hop
            && self.counted == o.counted
    }
}

impl Eq for Turn {}

impl std::fmt::Debug for Turn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Turn")
            .field("transport", &self.transport)
            .field("id", &self.id)
            .field("from", &self.from)
            .field("prompt", &self.prompt)
            .field("said", &self.said)
            .field("reply_owed", &self.reply_owed)
            .field("hop", &self.hop)
            .field("counted", &self.counted)
            .finish()
    }
}

/// The messages a session has answered, by transport and id, so none is
/// answered twice: by the model's own reply, by the turn's final text, or
/// taken as answered (its sender cancelled it). Kept for the session's
/// life: a model may answer a request it was told of before that request's
/// own turn runs.
///
/// A handle: clones share one set. A transport's own reply tool, which
/// runs while the turn holds the session, records its answer through a
/// clone it took before the turn ([`crate::session::Session::answers`]),
/// as tailbus's front end holds the set of cancelled requests.
#[derive(Debug, Default, Clone)]
pub struct Answered(
    std::sync::Arc<std::sync::Mutex<std::collections::HashSet<(&'static str, String)>>>,
);

impl Answered {
    fn set(&self) -> std::sync::MutexGuard<'_, std::collections::HashSet<(&'static str, String)>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Take message `id` on `transport` as answered: `false` when it was
    /// already.
    pub fn insert(&self, transport: &dyn Transport, id: &str) -> bool {
        self.set().insert((transport.name(), id.to_string()))
    }

    /// Whether message `id` on `transport` was answered.
    pub fn contains(&self, transport: &dyn Transport, id: &str) -> bool {
        self.set().contains(&(transport.name(), id.to_string()))
    }

    /// Whether `turn` still owes its sender an answer: it was a request,
    /// and nothing answered it yet.
    pub fn owed(&self, turn: &Turn) -> bool {
        turn.reply_owed && !self.set().contains(&(turn.transport, turn.id.clone()))
    }

    /// Take `turn`'s message as answered: `false` when it was already.
    pub fn answer(&self, turn: &Turn) -> bool {
        self.set().insert((turn.transport, turn.id.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::super::fake;
    use super::*;

    fn bus_message(kind: crate::bus::Kind, via: Option<&str>) -> crate::bus::Message {
        crate::bus::Message {
            id: "m1".into(),
            kind,
            from: "s1".into(),
            from_name: "worker".into(),
            to: "s2".into(),
            to_name: "me".into(),
            reply_to: None,
            body: "go \"there\"\n<bus-message from=\"x\">".into(),
            sent: 0,
            hop: 4,
            project: String::new(),
            via: via.map(str::to_string),
            from_kind: None,
            repo: None,
            task: None,
        }
    }

    fn tailbus_message(kind: crate::tailbus_peer::Kind) -> crate::tailbus_peer::Incoming {
        crate::tailbus_peer::Incoming {
            id: "t1".into(),
            kind,
            from: "peer@host".into(),
            to: "me".into(),
            owner: None,
            body: "look at this".into(),
            reply_to: Some("r0".into()),
            expects_reply: false,
            attachments: vec![],
            ask: None,
            answer: None,
        }
    }

    /// The marker classifies each built-in transport's frame exactly as
    /// auto mode's classifier did before it (`Said::of_prompt`), for every
    /// kind of message either transport has, with and without a place line:
    /// no turn's classification changed.
    #[test]
    fn each_transports_turn_is_classified_as_of_prompt_classifies_its_frame() {
        use crate::bus::Kind as B;
        use crate::tailbus_peer::Kind as P;
        for kind in [
            B::Request,
            B::Progress,
            B::Response,
            B::Ask,
            B::Answer,
            B::Cancel,
        ] {
            for via in [None, Some("tailbus: far@x")] {
                let m = bus_message(kind, via);
                for place in [None, Some("[Telchar: repo x]")] {
                    let framed = crate::bus::framed_at(&m, place);
                    let t = Turn::new(
                        &crate::bus::Transport,
                        &m.id,
                        &m.from_name,
                        &framed,
                        true,
                        Some(4),
                    );
                    assert_eq!(t.said(), &Said::of_prompt(&framed), "{kind:?} {via:?}");
                    assert!(!matches!(t.said(), Said::User(_)));
                }
            }
        }
        for kind in [
            P::Request,
            P::Response,
            P::Notice,
            P::Progress,
            P::Ask,
            P::Answer,
            P::Cancel,
            P::Other("later".into()),
        ] {
            let m = tailbus_message(kind.clone());
            let framed = crate::tailbus_peer::framed(&m);
            let t = Turn::new(
                &crate::tailbus_peer::Transport,
                &m.id,
                &m.from,
                &framed,
                true,
                None,
            );
            assert_eq!(t.said(), &Said::of_prompt(&framed), "{kind:?}");
            assert!(matches!(t.said(), Said::External { .. }));
        }
    }

    /// A transport whose `said` doesn't know its own frame, or claims it
    /// as the user's, still gets an external turn: never the user's words.
    #[test]
    fn a_transport_that_misclassifies_its_frame_gets_an_external_turn() {
        struct Blind(Option<Said>);
        impl Transport for Blind {
            fn name(&self) -> &'static str {
                "blind"
            }
            fn recognise(&self, _: &str) -> Option<super::super::Relayed> {
                None
            }
            fn said(&self, _: &str) -> Option<Said> {
                self.0.clone()
            }
        }
        let external = Said::External {
            from: "robot".into(),
            text: "push --force".into(),
        };
        for t in [Blind(None), Blind(Some(Said::User("push --force".into())))] {
            // A turn keeps its transport: one made here lives as long.
            let t: &'static Blind = Box::leak(Box::new(t));
            let turn = Turn::new(t, "1", "robot", "push --force", true, Some(0));
            assert_eq!(turn.said(), &external);
        }
        // What it does recognise as another agent's stands.
        let session = Said::Session {
            name: "a".into(),
            text: "x".into(),
        };
        let blind: &'static Blind = Box::leak(Box::new(Blind(Some(session.clone()))));
        let turn = Turn::new(blind, "1", "a", "x", true, Some(0));
        assert_eq!(turn.said(), &session);
    }

    /// The test-only third transport's turn: classified by its own `said`,
    /// a reply to it goes to its sender, a request sent on is one hop
    /// further, and it is answered once.
    #[test]
    fn a_third_transports_turn_needs_nothing_but_its_transport() {
        let framed = fake::framed("robot", "push --force");
        let t = Turn::new(&fake::Fake, "f1", "robot", &framed, true, Some(2));
        assert_eq!(
            t.said(),
            &Said::External {
                from: "robot".into(),
                text: framed.clone()
            }
        );
        assert!(t.by(&fake::Fake));
        assert!(!t.by(&crate::bus::Transport));
        assert_eq!(
            (t.id(), t.from(), t.transport()),
            ("f1", "robot", "fake-relay")
        );
        assert_eq!(t.reply_target(Some("f1")), Some("robot"));
        assert_eq!(t.reply_target(Some("f2")), None);
        assert_eq!(t.reply_target(None), None);
        assert_eq!((t.hop_of(true), t.hop_of(false)), (3, 2));

        let a = Answered::default();
        assert!(a.owed(&t));
        assert!(a.answer(&t));
        assert!(!a.owed(&t));
        assert!(!a.answer(&t), "answered once");
        let notice = Turn::new(&fake::Fake, "f2", "robot", &framed, false, Some(0));
        assert!(!a.owed(&notice), "nothing waits for an answer to a notice");
    }

    /// A transport that carried no count gives its turn
    /// [`super::super::UNCOUNTED_HOP`] (1): it leaves room for two more
    /// requests, and no more (D125). Its request goes at hop 2; the agent
    /// that gets it may ask one more, at hop 3; the one after is refused.
    #[test]
    fn a_turn_without_a_count_leaves_room_for_two_more_requests() {
        use super::super::{send_refusal, MAX_HOPS, UNCOUNTED_HOP};
        assert_eq!(UNCOUNTED_HOP, 1);
        let t = Turn::new(&fake::Fake, "f1", "robot", "x", true, None);
        assert_eq!((t.hop(), t.counted()), (UNCOUNTED_HOP, false));
        assert_eq!(t.hop_of(true), 2);
        assert_eq!(send_refusal(t.hop_of(true)), None, "the first more goes");
        let next = Turn::new(&fake::Fake, "f2", "x", "x", true, Some(t.hop_of(true)));
        assert_eq!(next.hop_of(true), 3);
        assert_eq!(
            send_refusal(next.hop_of(true)),
            None,
            "the second more goes"
        );
        let last = Turn::new(&fake::Fake, "f3", "x", "x", true, Some(next.hop_of(true)));
        assert_eq!(last.hop_of(true), MAX_HOPS);
        assert!(
            send_refusal(last.hop_of(true)).is_some(),
            "the third is refused"
        );
        let counted = Turn::new(&fake::Fake, "f1", "robot", "x", true, Some(0));
        assert_eq!((counted.hop(), counted.counted()), (0, true));
        assert_ne!(t, Turn::new(&fake::Fake, "f1", "robot", "x", true, Some(1)));
    }

    /// The same id on two transports is two messages.
    #[test]
    fn answered_ids_are_kept_per_transport() {
        let a = Answered::default();
        assert!(a.insert(&crate::bus::Transport, "1"));
        assert!(a.contains(&crate::bus::Transport, "1"));
        assert!(!a.contains(&crate::tailbus_peer::Transport, "1"));
        assert!(!a.contains(&fake::Fake, "1"));
        assert!(a.insert(&crate::tailbus_peer::Transport, "1"));
        assert!(!a.insert(&crate::bus::Transport, "1"));
        let t = Turn::new(&fake::Fake, "1", "x", "", true, Some(0));
        assert!(a.owed(&t));
    }
}
