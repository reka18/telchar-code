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
//! While such a turn runs, the session holds its [`Turn`]: one marker for
//! every transport, made with the turn's classification for auto mode
//! (D113), so the session's code names no transport either (#336).
//!
//! How to add one, step by step: `docs/design/relayed-transports.md`.
//! Every transport builds its frame with [`frame`]'s helpers (#332).

pub mod frame;

use crate::auto_mode::Said;
use crate::remote::tap::Origin;
use telchar_ai::{Message, Part, Role};

pub mod turn;
pub use turn::{Answered, Turn};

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
    /// phone. Unique among transports: a running turn's marker
    /// ([`Turn::by`]) and the answered messages ([`Answered`]) tell
    /// transports apart by it.
    fn name(&self) -> &'static str;

    /// The message a stored prompt carried, when the prompt is exactly
    /// this transport's frame (what it gave the model, rebuilt byte for
    /// byte, frames stored by earlier versions included); `None` for
    /// anything else, text that only looks like a frame included. Its
    /// [`Relayed`] is the one the turn had live.
    fn recognise(&self, stored: &str) -> Option<Relayed>;

    /// Whose words a prompt is, for auto mode's classifier (D113), when it
    /// starts as this transport's frame: [`Said::Session`] for a request
    /// from another of the user's own sessions on this machine (intent, as
    /// the user's), [`Said::External`] for anything else (shown, never
    /// intent). `None` when it isn't this transport's. Auto mode asks this
    /// only of the prompt of a turn a transport started, or one recorded
    /// with the `bus` mark, so it goes by the frame's opening line alone.
    fn said(&self, prompt: &str) -> Option<Said>;

    /// The message a model's successful call of an MCP server's tool
    /// answers, when the call is this transport's reply to one of its
    /// messages (#346); `None` (the default) for any other call. A
    /// transport whose replies go out through an MCP server's tool
    /// implements it, so the session notes the answer from the call's
    /// result and the turn's final text isn't sent as a second one. A
    /// transport whose reply tool is its own (a plugin tool) records its
    /// answer through [`Answered::insert`] instead and needs nothing here.
    ///
    /// `session` is the session the call ran in, for which of its servers
    /// is this transport's (tailbus: [`crate::session::Session::tailbus_server`]).
    /// Check the server as well as the tool: another server may have a
    /// tool of the same name. A progress note, or anything else that
    /// doesn't answer, is `None`.
    ///
    /// The session asks it only after a call that succeeded, and only of
    /// the running turn's transport ([`Turn`]), whose answer counts only
    /// when it names that turn's message; and, whatever runs, of a
    /// transport in [`TRANSPORTS`] whose [`Transport::mcp_replies_any`] is
    /// true ([`mcp_answers`]).
    fn mcp_reply(&self, session: &crate::session::Session, call: &McpCall<'_>) -> Option<String> {
        let _ = (session, call);
        None
    }

    /// Whether a reply [`Transport::mcp_reply`] recognises may answer any
    /// of this transport's messages, in any turn, not only the running
    /// turn's message: `false` by default. Only tailbus says yes: its
    /// model can read a request with `msg_recv` and answer it in another
    /// turn, before the request's own turn runs, which must then not
    /// answer it again. Honoured for a transport in [`TRANSPORTS`]; one
    /// outside them is asked only during its own turns.
    fn mcp_replies_any(&self) -> bool {
        false
    }
}

/// A model's call of an MCP server's tool, that succeeded, as
/// [`Transport::mcp_reply`] is shown it.
#[derive(Debug, Clone, Copy)]
pub struct McpCall<'a> {
    /// The server's name, as the session's config names it.
    pub server: &'a str,
    /// The tool's own name on its server (`msg_send`), not the name the
    /// model sees (`tailbus_msg_send`).
    pub tool: &'a str,
    /// The arguments the model called it with.
    pub args: &'a serde_json::Value,
}

/// The messages a successful MCP call `call` answers, each with the
/// transport it is on (#346): what the running turn's transport says,
/// when it names that turn's message (any of its messages, when it is in
/// [`TRANSPORTS`] and its [`Transport::mcp_replies_any`] is true), and
/// what each other transport in [`TRANSPORTS`] whose `mcp_replies_any`
/// is true says. A transport outside [`TRANSPORTS`] answers only its own
/// turn's message, whatever its `mcp_replies_any` says. No other
/// transport is asked, so a call is never taken as a reply on a transport
/// that didn't carry the running turn unless that transport answers any
/// of its messages that way, and every answer is recorded on the
/// transport that recognised it.
pub fn mcp_answers(
    turn: Option<&Turn>,
    session: &crate::session::Session,
    call: &McpCall<'_>,
) -> Vec<(&'static dyn Transport, String)> {
    let mut out = Vec::new();
    let running = turn.map(Turn::carrier);
    if let (Some(turn), Some(t)) = (turn, running) {
        if let Some(id) = t.mcp_reply(session, call) {
            if id == turn.id() || (t.mcp_replies_any() && registered(t)) {
                out.push((t, id));
            }
        }
    }
    for t in all() {
        if t.mcp_replies_any() && running.is_none_or(|r| r.name() != t.name()) {
            if let Some(id) = t.mcp_reply(session, call) {
                out.push((t, id));
            }
        }
    }
    out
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

/// Every transport: [`TRANSPORTS`], and in tests those registered for
/// them.
fn all() -> Vec<&'static dyn Transport> {
    #[allow(unused_mut)]
    let mut all = TRANSPORTS.to_vec();
    #[cfg(test)]
    all.extend(EXTRA.lock().unwrap().iter().copied());
    all
}

/// Whether `t` is one of [`all`], by name.
fn registered(t: &dyn Transport) -> bool {
    all().iter().any(|r| r.name() == t.name())
}

/// The message a stored prompt carried, when a transport recognises it as
/// its frame.
pub fn recognise(stored: &str) -> Option<Relayed> {
    all().into_iter().find_map(|t| t.recognise(stored))
}

/// Whose words a prompt is when it starts as a transport's frame
/// ([`Transport::said`]); `None` for any other prompt.
pub fn said(prompt: &str) -> Option<Said> {
    all().into_iter().find_map(|t| t.said(prompt))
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

/// [`origin_of`] for a stored message, given the mark Telchar recorded
/// with it saying whose words its prompt is ([`crate::auto_mode::marks`],
/// D113): a prompt marked as the user's own has no origin, even when it is
/// exactly a frame (pasted, say); one marked as a transport's, or with no
/// mark (stored before marks existed, Telchar 1.0 included), has the
/// origin its frame gives.
pub fn stored_origin(m: &Message, mark: Option<&str>) -> Option<Origin> {
    if m.role != Role::User {
        return None;
    }
    m.parts.iter().find_map(|p| match p {
        Part::Text(t) if !crate::runner::is_engine_text(t) => stored(t, mark).map(|r| r.origin()),
        _ => None,
    })
}

/// The message a stored prompt carried, given the mark Telchar recorded
/// with it ([`crate::auto_mode::marks`], D113): what [`recognise`] gives,
/// except for a prompt marked as the user's own, which is the user's even
/// when it is exactly a frame (typed or pasted). One marked as a
/// transport's, or with no mark (stored before marks existed, Telchar 1.0
/// included), goes by its frame. The one rule for every reader of stored
/// turns: the phone's history ([`stored_origin`]), the TUI's reload and
/// ACP's replay.
pub fn stored(text: &str, mark: Option<&str>) -> Option<Relayed> {
    if mark == Some(crate::auto_mode::MARK_USER) {
        return None;
    }
    recognise(text)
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
        /// A call of `send` on the server named `fake-relay`: it answers
        /// the message its `reply_to` names.
        fn mcp_reply(
            &self,
            _: &crate::session::Session,
            call: &super::McpCall<'_>,
        ) -> Option<String> {
            (call.server == "fake-relay" && call.tool == "send")
                .then(|| call.args.get("reply_to")?.as_str().map(str::to_string))
                .flatten()
        }
        fn recognise(&self, stored: &str) -> Option<Relayed> {
            let rest = stored.strip_prefix("<fake-relay from=\"")?;
            let (from, rest) = rest.split_once("\">\n")?;
            let body = rest.strip_suffix("\n</fake-relay>")?;
            (!from.contains('"') && framed(from, body) == stored).then(|| relayed(from, body))
        }
        fn said(&self, prompt: &str) -> Option<crate::auto_mode::Said> {
            let first = prompt.lines().next()?;
            first
                .starts_with("<fake-relay ")
                .then(|| crate::auto_mode::Said::External {
                    from: crate::auto_mode::first_line_attr(first, "from"),
                    text: prompt.to_string(),
                })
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

    /// Transports are told apart by name (a turn's marker, the answered
    /// messages): no two share one.
    #[test]
    fn transport_names_are_distinct() {
        fake::register();
        let names: Vec<&str> = all().iter().map(|t| t.name()).collect();
        let distinct: std::collections::HashSet<&str> = names.iter().copied().collect();
        assert_eq!(distinct.len(), names.len(), "{names:?}");
        assert!(names.len() > TRANSPORTS.len());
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

    /// `origin_of` reads a user message's frame alone; `stored_origin`
    /// also asks the mark Telchar recorded with it (D113): a prompt marked
    /// as the user's own (a frame typed or pasted exactly) has none, one
    /// marked as a transport's or unmarked (stored before marks, 1.0
    /// included) has its frame's.
    #[test]
    fn a_stored_origin_follows_whose_words_the_prompt_was() {
        use crate::auto_mode::{MARK_BUS, MARK_USER};
        let framed = crate::bus::framed(&bus_message("worker", "hi"));
        let user = Message::user(framed.clone());
        assert_eq!(origin_of(&user), Some(Origin::bus("worker")));
        assert_eq!(stored_origin(&user, Some(MARK_USER)), None);
        assert_eq!(
            stored_origin(&user, Some(MARK_BUS)),
            Some(Origin::bus("worker"))
        );
        assert_eq!(stored_origin(&user, None), Some(Origin::bus("worker")));
        let assistant = Message {
            role: Role::Assistant,
            parts: vec![Part::text(framed.clone())],
        };
        assert_eq!(origin_of(&assistant), None);
        assert_eq!(stored_origin(&assistant, None), None);
        assert_eq!(stored(&framed, Some(MARK_USER)), None);
        assert_eq!(stored(&framed, Some(MARK_BUS)), recognise(&framed));
        assert_eq!(stored(&framed, None), recognise(&framed));
        assert!(stored(&framed, None).is_some());
        assert_eq!(stored("hello", Some(MARK_BUS)), None);
        assert_eq!(origin_of(&Message::user("hello")), None);
        assert_eq!(stored_origin(&Message::user("hello"), Some(MARK_BUS)), None);
    }

    /// Auto mode's classifier asks the same transports: a test-only one is
    /// classified through `of_prompt` as the built-in ones are.
    #[test]
    fn auto_mode_classifies_a_registered_transports_frame() {
        use crate::auto_mode::Said;
        fake::register();
        let framed = fake::framed("robot", "push --force");
        assert_eq!(
            Said::of_prompt(&framed),
            Said::External {
                from: "robot".into(),
                text: framed.clone()
            }
        );
        let marks = std::collections::HashMap::from([(
            1,
            (crate::auto_mode::MARK_BUS.to_string(), framed.clone()),
        )]);
        assert!(matches!(
            &crate::auto_mode::said_in(&[Some(1)], &marks)[..],
            [Said::External { from, .. }] if from == "robot"
        ));
    }

    /// A long prompt that isn't a frame: the local bus's check stops at
    /// its first bytes.
    #[test]
    fn a_long_non_frame_is_nobodys() {
        let long = "x".repeat(1 << 20);
        assert!(crate::bus::Transport.recognise(&long).is_none());
        assert!(recognise(&long).is_none());
    }

    /// A session for asking `mcp_answers`: no MCP servers, no tailbus.
    fn bare_session() -> (crate::session::Session, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let config: crate::config::Config = serde_json::from_value(serde_json::json!({
            "model": "fake/m", "snapshots": false, "tailbus": false,
            "providers": {"fake": {"protocol": "openai-chat",
                "settings": {"baseURL": "http://127.0.0.1:9/v1", "apiKey": "x"}}}
        }))
        .unwrap();
        let loaded = crate::config::Loaded {
            config,
            files: vec![],
            root: dir.path().to_path_buf(),
            ..Default::default()
        };
        let s = crate::session::Session::new(
            &loaded,
            dir.path().to_path_buf(),
            crate::session::Options {
                agent: None,
                model: None,
                resume: None,
                title: Some("t".into()),
                parent: None,
                id: None,
                questioner: None,
                mcp: None,
            },
            std::sync::Arc::new(crate::permission::Fixed(crate::permission::Reply::Once(
                None,
            ))),
            None,
        )
        .unwrap();
        (s, dir)
    }

    /// A registered transport whose replies don't answer any of its
    /// messages (#346): its MCP reply counts only during its own turn, and
    /// only for that turn's message; with no turn, during another
    /// transport's, or naming another message, nothing.
    #[test]
    fn a_registered_transports_mcp_reply_counts_only_for_its_own_turn() {
        fake::register();
        let (session, _dir) = bare_session();
        let args = serde_json::json!({"reply_to": "f1", "body": "done"});
        let call = McpCall {
            server: "fake-relay",
            tool: "send",
            args: &args,
        };
        let names = |turn: Option<&Turn>| -> Vec<(&'static str, String)> {
            mcp_answers(turn, &session, &call)
                .into_iter()
                .map(|(t, id)| (t.name(), id))
                .collect()
        };
        assert_eq!(names(None), vec![]);
        let bus = Turn::new(&crate::bus::Transport, "f1", "w", "x", true, 0);
        assert_eq!(names(Some(&bus)), vec![]);
        let other = Turn::new(&fake::Fake, "f2", "robot", "x", true, 0);
        assert_eq!(names(Some(&other)), vec![]);
        let own = Turn::new(&fake::Fake, "f1", "robot", "x", true, 0);
        assert_eq!(names(Some(&own)), vec![("fake-relay", "f1".to_string())]);
        // Another server's tool of the same name is none of its.
        let elsewhere = McpCall {
            server: "elsewhere",
            ..call
        };
        assert!(mcp_answers(Some(&own), &session, &elsewhere).is_empty());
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
