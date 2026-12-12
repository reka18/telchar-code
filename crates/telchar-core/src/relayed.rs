//! Turns started by a message from another agent (D123), whatever carried
//! it: the local bus ([`crate::bus`]), tailbus ([`crate::tailbus_peer`]),
//! or a transport added later.
//!
//! This is the one place that says who started such a turn. A transport
//! gives a [`Relayed`] for each message that starts a turn, live, and
//! recognises its own stored prompt (the frame the model was given) to
//! give the same [`Relayed`] back when the session is opened again. Every
//! reader of turns goes through it: the phone protocol's `origin` (live
//! `turn_start` and `user_message`, stored history), the TUI's reload and
//! ACP's replay (`⇄ Request from NAME`). None of them names a transport,
//! so a new one needs no change there: it implements [`Transport`] and is
//! added to [`TRANSPORTS`].
//!
//! How to add one, step by step: `docs/design/relayed-transports.md`.

use crate::remote::tap::Origin;
use telchar_ai::{Message, Part, Role};

/// The `kind` of every relayed turn's origin, on every transport: "a
/// message from another agent". `name` says who, as its transport names
/// the sender. The phone app labels it "Request from NAME" without
/// knowing which transport carried it.
pub const KIND: &str = "bus";

/// A message from another agent that started a turn, as the transcript
/// shows it and the phones are told of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relayed {
    /// What it was, as its heading says it: `Request`, `Response`, or the
    /// transport's own word for another kind.
    pub what: String,
    /// The sender, as its transport names it: the origin's `name`.
    pub from: String,
    /// A line Telchar wrote about where the turn works (a headless agent's
    /// place line, D110), shown on the heading, apart from the sender's
    /// text.
    pub place: Option<String>,
    /// The message as the transcript shows it under the heading.
    pub body: String,
}

impl Relayed {
    /// The turn's origin (`turn_start.origin`, `user_message.origin`):
    /// `{kind: "bus", name: <sender>}`.
    pub fn origin(&self) -> Origin {
        Origin::bus(&self.from)
    }

    /// How the transcript shows it, live and after a reload:
    /// `⇄ Request from NAME`, the place line after ` · ` when there is one,
    /// then the body.
    pub fn shown(&self) -> String {
        let place = self
            .place
            .as_deref()
            .map(|p| format!(" · {p}"))
            .unwrap_or_default();
        format!("⇄ {} from {}{place}\n{}", self.what, self.from, self.body)
    }
}

/// A transport that carries messages from other agents into a session.
pub trait Transport: Sync {
    /// Its name, for logs and tests (`bus`, `tailbus`). Never sent to a
    /// phone.
    fn name(&self) -> &'static str;

    /// The message a stored prompt carried, when the prompt is exactly
    /// this transport's frame (what it gave the model, rebuilt byte for
    /// byte, frames stored by earlier versions included); `None` for
    /// anything else, text that only looks like a frame included. Its
    /// [`Relayed`] is the one the turn had live.
    fn recognise(&self, stored: &str) -> Option<Relayed>;
}

/// Every transport, in the order they're asked. Add a new one here.
pub static TRANSPORTS: &[&dyn Transport] =
    &[&crate::bus::Transport, &crate::tailbus_peer::Transport];

#[cfg(test)]
static EXTRA: std::sync::Mutex<Vec<&'static dyn Transport>> = std::sync::Mutex::new(Vec::new());

/// Add a transport for tests, after [`TRANSPORTS`], for the rest of the
/// test process: a fake recognises only its own frames, so other tests
/// see no difference.
#[cfg(test)]
pub(crate) fn register_for_tests(t: &'static dyn Transport) {
    let mut extra = EXTRA.lock().unwrap();
    if !extra.iter().any(|e| e.name() == t.name()) {
        extra.push(t);
    }
}

/// The message a stored prompt carried, when a transport recognises it as
/// its frame.
pub fn recognise(stored: &str) -> Option<Relayed> {
    if let Some(r) = TRANSPORTS.iter().find_map(|t| t.recognise(stored)) {
        return Some(r);
    }
    #[cfg(test)]
    {
        let extra = EXTRA.lock().unwrap().clone();
        if let Some(r) = extra.iter().find_map(|t| t.recognise(stored)) {
            return Some(r);
        }
    }
    None
}

/// The origin of a stored user message whose prompt a transport
/// recognises: its first text part that does, as the TUI's reload reads
/// it. `None` for any other message.
pub fn origin_of(m: &Message) -> Option<Origin> {
    if m.role != Role::User {
        return None;
    }
    m.parts.iter().find_map(|p| match p {
        Part::Text(t) if !crate::runner::is_engine_text(t) => recognise(t).map(|r| r.origin()),
        _ => None,
    })
}

#[cfg(test)]
pub(crate) mod fake {
    //! A third transport for tests (D123): its frame is
    //! `<fake-relay from="NAME">\nBODY\n</fake-relay>`, nothing else.

    use super::{Relayed, Transport};

    pub struct Fake;

    /// The frame the fake gives its model.
    pub fn framed(from: &str, body: &str) -> String {
        format!("<fake-relay from=\"{from}\">\n{body}\n</fake-relay>")
    }

    /// What the fake says of a message, live.
    pub fn relayed(from: &str, body: &str) -> Relayed {
        Relayed {
            what: "Request".into(),
            from: from.into(),
            place: None,
            body: body.into(),
        }
    }

    impl Transport for Fake {
        fn name(&self) -> &'static str {
            "fake-relay"
        }
        fn recognise(&self, stored: &str) -> Option<Relayed> {
            let rest = stored.strip_prefix("<fake-relay from=\"")?;
            let (from, rest) = rest.split_once("\">\n")?;
            let body = rest.strip_suffix("\n</fake-relay>")?;
            (!from.contains('"') && framed(from, body) == stored).then(|| relayed(from, body))
        }
    }

    /// Register the fake (once per test process).
    pub fn register() {
        super::register_for_tests(&Fake);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bus_message(from: &str, body: &str) -> crate::bus::Message {
        crate::bus::Message {
            id: "m1".into(),
            kind: crate::bus::Kind::Request,
            from: "s1".into(),
            from_name: from.into(),
            to: "s2".into(),
            to_name: "me".into(),
            reply_to: None,
            body: body.into(),
            sent: 0,
            hop: 0,
            project: String::new(),
            via: None,
            from_kind: None,
            repo: None,
            task: None,
        }
    }

    fn tailbus_message(from: &str, body: &str) -> crate::tailbus_peer::Incoming {
        crate::tailbus_peer::Incoming {
            id: "t1".into(),
            kind: crate::tailbus_peer::Kind::Request,
            from: from.into(),
            to: "me".into(),
            owner: None,
            body: body.into(),
            reply_to: None,
            expects_reply: false,
            attachments: vec![],
            ask: None,
            answer: None,
        }
    }

    #[test]
    fn each_transport_gives_back_the_origin_it_had_live() {
        let m = bus_message("worker", "run the tests");
        let live = crate::bus::relayed(&m);
        assert_eq!(live.origin(), Origin::bus("worker"));
        let stored = recognise(&crate::bus::framed(&m)).unwrap();
        assert_eq!(stored.origin(), live.origin());
        assert_eq!(stored, live);

        let t = tailbus_message("peer@host", "look at this");
        let live = crate::tailbus_peer::relayed(&t);
        assert_eq!(live.origin(), Origin::bus("peer@host"));
        let stored = recognise(&crate::tailbus_peer::framed(&t)).unwrap();
        assert_eq!(stored.origin(), live.origin());
        assert_eq!(stored, live);
    }

    #[test]
    fn the_origin_kind_is_the_same_on_every_transport() {
        let a = crate::bus::relayed(&bus_message("a", "x")).origin();
        let b = crate::tailbus_peer::relayed(&tailbus_message("b", "x")).origin();
        assert_eq!(a.kind, KIND);
        assert_eq!(b.kind, KIND);
    }

    #[test]
    fn text_that_only_looks_like_a_frame_is_nobodys() {
        let framed = crate::bus::framed(&bus_message("worker", "hi"));
        assert!(recognise("hi").is_none());
        assert!(recognise(&format!("see this: {framed}")).is_none());
        assert!(recognise(&framed.replace("hi", "hj")[..framed.len() - 3]).is_none());
        let tail = crate::tailbus_peer::framed(&tailbus_message("p", "hi"));
        assert!(recognise(&format!("{tail} and more")).is_none());
        assert!(recognise("<fake-relay from=\"x\">\nhi").is_none());
    }

    #[test]
    fn a_registered_transport_is_recognised_like_the_built_in_ones() {
        fake::register();
        let r = recognise(&fake::framed("robot", "do it")).unwrap();
        assert_eq!(r, fake::relayed("robot", "do it"));
        assert_eq!(r.origin(), Origin::bus("robot"));
        let m = Message::user(fake::framed("robot", "do it"));
        assert_eq!(origin_of(&m), Some(Origin::bus("robot")));
    }

    #[test]
    fn only_a_user_message_has_an_origin() {
        let framed = crate::bus::framed(&bus_message("worker", "hi"));
        assert_eq!(
            origin_of(&Message::user(framed.clone())),
            Some(Origin::bus("worker"))
        );
        let assistant = Message {
            role: Role::Assistant,
            parts: vec![Part::text(framed)],
        };
        assert_eq!(origin_of(&assistant), None);
        assert_eq!(origin_of(&Message::user("hello")), None);
    }

    #[test]
    fn shown_puts_the_place_on_the_heading() {
        let r = Relayed {
            what: "Request".into(),
            from: "w".into(),
            place: Some("[Telchar: repo x]".into()),
            body: "go".into(),
        };
        assert_eq!(r.shown(), "⇄ Request from w · [Telchar: repo x]\ngo");
    }
}
