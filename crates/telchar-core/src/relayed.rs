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

pub mod asks;
pub mod awaited;
pub mod cancels;
pub mod grants;
pub mod limit;
pub mod turn;
pub use awaited::Awaited;
pub use cancels::Cancels;
pub use grants::Grants;
pub use limit::Limit;
pub use turn::{Answered, Turn};

/// The most requests in a chain of agents asking each other (D125): a
/// request whose hop would be this or more is refused before it is sent,
/// whatever transport it would use, and a message that carries this or
/// more starts no turn. A turn's hop is how many requests came before it
/// in its chain; the request the person's own turn sends is hop 0, so the
/// fifth request in a chain is refused. The local bus's broker checks the
/// same number (`bus::protocol::MAX_HOPS`).
pub const MAX_HOPS: u32 = 4;

/// The hop of a turn whose transport carried no count (D125): the message
/// may be part of a chain already, so it starts near the limit, leaving
/// room for two more requests (a session hands work to a headless agent,
/// at hop 2, which asks one more, at hop 3), and no more: the next, hop 4,
/// is refused. 1 since 2026-12-15 (it was 2, which left room for only
/// one).
pub const UNCOUNTED_HOP: u32 = MAX_HOPS - 3;

/// "5th": `n` as an ordinal, for the chain's refusals.
fn ordinal(n: u32) -> String {
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

/// Why a request with hop `hop` isn't sent, when it would be [`MAX_HOPS`]
/// or more along its chain: what the model is told, in place of the
/// call's result. `None` when it may go.
pub fn send_refusal(hop: u32) -> Option<String> {
    (hop >= MAX_HOPS).then(|| {
        format!(
            "refused: this request would be the {} in a chain of requests between agents (the most is {MAX_HOPS}), which looks like a loop. Answer the request you were given instead.",
            ordinal(hop.saturating_add(1))
        )
    })
}

/// Why a message that carried hop `hop` starts no turn, when it is
/// [`MAX_HOPS`] or more along its chain: the answer a request gets at
/// once. `None` (always, for a message whose transport carried no count)
/// when it may start one.
pub fn arrival_refusal(hop: Option<u32>) -> Option<String> {
    hop.filter(|h| *h >= MAX_HOPS).map(|h| {
        format!(
            "Not taken: this request is the {} in a chain of requests between agents (the most is {MAX_HOPS}), which looks like a loop.",
            ordinal(h.saturating_add(1))
        )
    })
}

/// Whether a message from another agent that would start a turn is
/// taken when it arrives (D125): `None` when it may wait for its turn;
/// otherwise the answer a request gets at once and the line the person
/// sees. Refused when it came [`MAX_HOPS`] or more along its chain (`hop`,
/// `None` where its transport carried no count), or when
/// [`limit::MAX_WAITING`] messages from other agents wait already
/// (`waiting`, over every transport), unless it is a response to a
/// request this session sent (`own`, [`own_response`]: #397), which the
/// session waits for and so never turns away; it still waits its turn
/// under the rate. `from` names the sender and `what` the message's kind,
/// for the line.
pub fn refuse_arrival(
    from: &str,
    what: &str,
    hop: Option<u32>,
    waiting: usize,
    own: bool,
) -> Option<(String, String)> {
    if let Some(why) = arrival_refusal(hop) {
        return Some((why, arrival_line(from, hop.unwrap_or_default())));
    }
    (!own && !limit::takes(waiting))
        .then(|| (limit::FULL.to_string(), limit::full_line(from, what)))
}

/// Whether a response that arrived on `transport`, answering `reply_to`,
/// answers a request this session sent (#397): always, with a `reply_to`,
/// when the transport vouches for it ([`Transport::vouches_replies`]);
/// otherwise only when `awaited` holds that request
/// ([`Transport::mcp_sent`]), which is then taken, so one request lets
/// one response through. The caller asks only of a response, never of a
/// request or a notice.
pub fn own_response(
    transport: &dyn Transport,
    awaited: Option<&Awaited>,
    reply_to: Option<&str>,
) -> bool {
    let Some(r) = reply_to.filter(|r| !r.is_empty()) else {
        return false;
    };
    transport.vouches_replies() || awaited.is_some_and(|a| a.take(transport, r))
}

/// The answer a request still waiting for its turn gets when the session
/// closes (#397), so its sender isn't left waiting.
pub const CLOSED: &str =
    "Not taken: this session closed before this request's turn came. Try again when it is back.";

/// The hop to answer a request with that carried `hop`: its own, but
/// below [`MAX_HOPS`], so an answer to a request refused for coming too
/// far along its chain isn't itself turned away by the session that asked
/// ([`arrival_refusal`]).
pub fn answer_hop(hop: u32) -> u32 {
    hop.min(MAX_HOPS - 1)
}

/// The line a person sees when a message from `from` started no turn
/// because it came too far along its chain ([`arrival_refusal`]).
pub fn arrival_line(from: &str, hop: u32) -> String {
    format!(
        "⇄ not taken: a message from {from}, the {} in a chain of requests between agents (the most is {MAX_HOPS}), which looks like a loop",
        ordinal(hop.saturating_add(1))
    )
}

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

    /// Whether a model's MCP call `call`, about to be made, sends a new
    /// request to another agent over this transport (D125): `false` (the
    /// default) for anything else, a reply or a progress note included.
    /// The session asks every transport before each MCP call, and refuses
    /// the call when its hop would be [`MAX_HOPS`] or more
    /// ([`mcp_outgoing`]). Tailbus: `msg_send` on its server with no
    /// `reply_to`.
    ///
    /// Unlike [`Transport::mcp_reply`], `call` hasn't run yet.
    fn mcp_request(&self, session: &crate::session::Session, call: &McpCall<'_>) -> bool {
        let _ = (session, call);
        false
    }

    /// The arguments of `call`, a request [`Transport::mcp_request`] said
    /// yes to, with hop count `hop` added, when this transport's server
    /// takes one; `None` (the default) sends the call as the model made it,
    /// and the agent that gets it counts it as [`UNCOUNTED_HOP`]. Never
    /// put the count in the text the model wrote.
    fn mcp_stamp(
        &self,
        session: &crate::session::Session,
        call: &McpCall<'_>,
        hop: u32,
    ) -> Option<serde_json::Value> {
        let _ = (session, call, hop);
        None
    }

    /// Whether this transport's carrier vouches that a response it
    /// delivers to a session answers a request that session sent, and
    /// delivers at most one per request (#397): `false` by default. The
    /// local bus says yes: its broker sends a response only to the session
    /// the request came from, once. A transport that says no records the
    /// requests its session sends ([`Transport::mcp_sent`]), and a
    /// response is the session's own only when it names one
    /// ([`own_response`]).
    fn vouches_replies(&self) -> bool {
        false
    }

    /// The ids of the requests a model's successful MCP call `call` sent
    /// over this transport, read from the call's result `result` (#397):
    /// empty (the default) for anything else. The session records them in
    /// its [`Awaited`], so a response to one is never turned away by the
    /// cap on messages waiting. Tailbus: `msg_send` on its server, whose
    /// result says "Sent ID to …" and, for a request, "It's a request".
    fn mcp_sent(
        &self,
        session: &crate::session::Session,
        call: &McpCall<'_>,
        result: &serde_json::Value,
    ) -> Vec<String> {
        let _ = (session, call, result);
        Vec::new()
    }

    /// The tool, as the model calls it, that looks up where a message this
    /// session sent over this transport is now (#408), with how to name
    /// the message: `None` (the default) when there is none. A send's
    /// result says where the message was then, a snapshot; the model is
    /// pointed here ([`sent_note`]) so it looks again before telling its
    /// user whether the message arrived. The local bus: `bus_inbox` with
    /// its id. Tailbus: its server's `msg_thread`.
    fn state_lookup(&self, session: &crate::session::Session) -> Option<String> {
        let _ = session;
        None
    }

    /// Whether a model's successful MCP call `call` sent a message, of
    /// any kind, over this transport (#408): `false` by default. Its
    /// result gets [`sent_note`], with [`Transport::state_lookup`]. A
    /// transport whose send is a tool of Telchar's own adds the note to
    /// that tool's result itself. Tailbus: `msg_send` on its server.
    fn mcp_sends(&self, session: &crate::session::Session, call: &McpCall<'_>) -> bool {
        let _ = (session, call);
        false
    }
}

/// What the model is told after it sends a message to another agent
/// (#408), whatever carried it: the status the send reported is as of
/// sending, so before telling its user whether the message arrived it
/// looks up where it is now with `lookup` ([`Transport::state_lookup`]).
/// A response gets no reply, but is still acknowledged, which a model
/// waiting for one took as never coming.
pub fn sent_note(lookup: &str) -> String {
    format!(
        "That status is a snapshot from sending: before telling your user whether a message arrived, look up its current state with {lookup} (a response gets no reply, but is acknowledged once read)."
    )
}

/// The note for the result of a successful MCP call `call` that sent a
/// message over a transport in [`TRANSPORTS`] (#408): [`sent_note`] with
/// that transport's [`Transport::state_lookup`]; `None` for any other
/// call, or a transport with no lookup.
pub fn mcp_send_note(session: &crate::session::Session, call: &McpCall<'_>) -> Option<String> {
    all()
        .into_iter()
        .filter(|t| t.mcp_sends(session, call))
        .find_map(|t| t.state_lookup(session))
        .map(|l| sent_note(&l))
}

/// A model's call of an MCP server's tool, as [`Transport::mcp_reply`]
/// is shown it after it succeeded, and [`Transport::mcp_request`] and
/// [`Transport::mcp_stamp`] before it is made.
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

/// What happens to an MCP call `call` the model is about to make (D125):
/// `Ok(None)` sends it as the model made it; `Ok(Some(args))` sends it with
/// these arguments, its hop count added; `Err` is why it isn't sent, what
/// the model is told instead.
///
/// A call any transport in [`TRANSPORTS`] takes as a new request
/// ([`Transport::mcp_request`]) is one hop further along the running
/// relayed turn's chain ([`Turn::hop_of`]), whatever transport carried
/// that turn; hop 0 in the person's own turn. At [`MAX_HOPS`] or more it
/// is refused ([`send_refusal`]); otherwise the first of those transports
/// that adds the count ([`Transport::mcp_stamp`]) gives the arguments.
pub fn mcp_outgoing(
    turn: Option<&Turn>,
    session: &crate::session::Session,
    call: &McpCall<'_>,
) -> Result<Option<serde_json::Value>, String> {
    let carriers: Vec<&'static dyn Transport> = all()
        .into_iter()
        .filter(|t| t.mcp_request(session, call))
        .collect();
    if carriers.is_empty() {
        return Ok(None);
    }
    let hop = turn.map_or(0, |t| t.hop_of(true));
    if let Some(why) = send_refusal(hop) {
        return Err(why);
    }
    Ok(carriers
        .into_iter()
        .find_map(|t| t.mcp_stamp(session, call, hop)))
}

/// The requests a successful MCP call `call` sent to other agents, each
/// with its transport (#397): what every transport in [`TRANSPORTS`]
/// reads from the call's `result` ([`Transport::mcp_sent`]).
pub fn mcp_sent(
    session: &crate::session::Session,
    call: &McpCall<'_>,
    result: &serde_json::Value,
) -> Vec<(&'static dyn Transport, String)> {
    all()
        .into_iter()
        .flat_map(|t| {
            t.mcp_sent(session, call, result)
                .into_iter()
                .map(move |id| (t, id))
        })
        .collect()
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
        /// A call of `send` on the server named `fake-relay` with no
        /// `reply_to`: a new request (D125).
        fn mcp_request(&self, _: &crate::session::Session, call: &super::McpCall<'_>) -> bool {
            call.server == "fake-relay"
                && call.tool == "send"
                && call.args.get("reply_to").is_none_or(|v| v.is_null())
        }
        /// The fake's server takes a `hop` argument: it carries the count.
        fn mcp_stamp(
            &self,
            _: &crate::session::Session,
            call: &super::McpCall<'_>,
            hop: u32,
        ) -> Option<serde_json::Value> {
            let mut args = call.args.clone();
            args.as_object_mut()?.insert("hop".into(), hop.into());
            Some(args)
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
        let bus = Turn::new(&crate::bus::Transport, "f1", "w", "x", true, Some(0));
        assert_eq!(names(Some(&bus)), vec![]);
        let other = Turn::new(&fake::Fake, "f2", "robot", "x", true, Some(0));
        assert_eq!(names(Some(&other)), vec![]);
        let own = Turn::new(&fake::Fake, "f1", "robot", "x", true, Some(0));
        assert_eq!(names(Some(&own)), vec![("fake-relay", "f1".to_string())]);
        // Another server's tool of the same name is none of its.
        let elsewhere = McpCall {
            server: "elsewhere",
            ..call
        };
        assert!(mcp_answers(Some(&own), &session, &elsewhere).is_empty());
    }

    /// D125's numbers and words: the fifth request is refused, on sending
    /// and on arrival, in the words the decision gives.
    #[test]
    fn the_chain_limit_and_its_words() {
        assert_eq!((MAX_HOPS, UNCOUNTED_HOP), (4, 1));
        assert_eq!(crate::bus::protocol::MAX_HOPS, MAX_HOPS);
        assert_eq!(send_refusal(MAX_HOPS - 1), None);
        assert_eq!(
            send_refusal(MAX_HOPS).as_deref(),
            Some("refused: this request would be the 5th in a chain of requests between agents (the most is 4), which looks like a loop. Answer the request you were given instead.")
        );
        assert_eq!(
            arrival_refusal(None),
            None,
            "an uncounted message is never refused"
        );
        assert_eq!(arrival_refusal(Some(MAX_HOPS - 1)), None);
        assert_eq!(
            arrival_refusal(Some(MAX_HOPS)).as_deref(),
            Some("Not taken: this request is the 5th in a chain of requests between agents (the most is 4), which looks like a loop.")
        );
        assert!(arrival_refusal(Some(u32::MAX)).is_some());
        // A refused request is answered below the limit, so the session
        // that asked takes the answer.
        assert_eq!(answer_hop(2), 2);
        assert_eq!(answer_hop(MAX_HOPS), MAX_HOPS - 1);
        assert_eq!(answer_hop(u32::MAX), MAX_HOPS - 1);
        assert_eq!(
            arrival_line("worker", 4),
            "⇄ not taken: a message from worker, the 5th in a chain of requests between agents (the most is 4), which looks like a loop"
        );
        let ords: Vec<String> = [1, 2, 3, 4, 11, 12, 13, 21, 22, 103].map(ordinal).to_vec();
        assert_eq!(
            ords,
            ["1st", "2nd", "3rd", "4th", "11th", "12th", "13th", "21st", "22nd", "103rd"]
        );
    }

    /// A message that would start a turn is refused on arrival when it
    /// came too far along its chain, or when 50 wait already, over every
    /// transport; the person's line names the sender.
    #[test]
    fn a_message_is_refused_on_arrival_too_far_along_or_with_fifty_waiting() {
        use limit::{FULL, MAX_WAITING};
        assert_eq!(refuse_arrival("w", "request", Some(0), 0, false), None);
        assert_eq!(
            refuse_arrival("w", "request", None, MAX_WAITING - 1, false),
            None
        );
        let (why, line) = refuse_arrival("w", "request", Some(MAX_HOPS), 0, false).unwrap();
        assert_eq!(Some(why), arrival_refusal(Some(MAX_HOPS)));
        assert_eq!(line, arrival_line("w", MAX_HOPS));
        let (why, line) = refuse_arrival("p@m", "response", None, MAX_WAITING, false).unwrap();
        assert_eq!(why, FULL);
        assert_eq!(line, limit::full_line("p@m", "response"));
    }

    /// #397: a response to a request this session sent is never turned
    /// away by the cap, however many wait; it is still refused when it
    /// came too far along its chain.
    #[test]
    fn a_response_the_session_waits_for_is_taken_past_the_cap() {
        use limit::MAX_WAITING;
        for waiting in [0, MAX_WAITING, MAX_WAITING + 40] {
            assert_eq!(
                refuse_arrival("p@m", "response", None, waiting, true),
                None,
                "{waiting} waiting"
            );
        }
        assert!(refuse_arrival("p@m", "response", Some(MAX_HOPS), 0, true).is_some());
        assert!(CLOSED.starts_with("Not taken: "), "D125's style");
    }

    /// #397: which responses are the session's own. The bus's broker
    /// vouches for every response with a `reply_to`. On a transport that
    /// doesn't (tailbus), only a response naming a request the session
    /// recorded as sent, each once: a forged one, or a second one, isn't.
    #[test]
    fn a_response_is_the_sessions_own_only_when_it_names_a_request_it_sent() {
        let bus = &crate::bus::Transport;
        let tailbus = &crate::tailbus_peer::Transport;
        assert!(bus.vouches_replies() && !tailbus.vouches_replies());
        assert!(own_response(bus, None, Some("01ANY")));
        assert!(!own_response(bus, None, None));
        assert!(!own_response(bus, None, Some("")));
        let awaited = Awaited::default();
        awaited.sent(tailbus, "01SENT");
        assert!(!own_response(tailbus, Some(&awaited), Some("01FORGED")));
        assert!(!own_response(tailbus, Some(&awaited), None));
        assert!(!own_response(tailbus, None, Some("01SENT")));
        assert!(own_response(tailbus, Some(&awaited), Some("01SENT")));
        assert!(
            !own_response(tailbus, Some(&awaited), Some("01SENT")),
            "one request lets one response through"
        );
    }

    /// D125, layers 1 and 2, through the test transport: a new request
    /// from a turn is one hop past it, whatever carried the turn, with the
    /// count added by the transport that takes one; at the limit it is
    /// refused before it goes; a reply, or another server's call, is left
    /// as the model made it.
    #[test]
    fn an_mcp_request_carries_the_count_and_is_refused_at_the_limit() {
        fake::register();
        let (session, _dir) = bare_session();
        let args = serde_json::json!({"to": "robot", "body": "go"});
        let call = McpCall {
            server: "fake-relay",
            tool: "send",
            args: &args,
        };
        let hop_of = |turn: Option<&Turn>| {
            mcp_outgoing(turn, &session, &call).map(|a| a.map(|a| a["hop"].clone()))
        };
        assert_eq!(hop_of(None), Ok(Some(serde_json::json!(0))));
        let bus = Turn::new(&crate::bus::Transport, "b1", "w", "x", true, Some(1));
        assert_eq!(hop_of(Some(&bus)), Ok(Some(serde_json::json!(2))));
        let uncounted = Turn::new(&fake::Fake, "f1", "robot", "x", true, None);
        assert_eq!(hop_of(Some(&uncounted)), Ok(Some(serde_json::json!(2))));
        let last = Turn::new(&fake::Fake, "f1", "robot", "x", true, Some(MAX_HOPS - 1));
        assert_eq!(hop_of(Some(&last)), Err(send_refusal(MAX_HOPS).unwrap()));
        // A reply from the same turn goes as it was made.
        let reply = serde_json::json!({"reply_to": "f1", "body": "done"});
        let call = McpCall {
            args: &reply,
            ..call
        };
        assert_eq!(mcp_outgoing(Some(&last), &session, &call), Ok(None));
        // Another server's tool of the same name is none of its.
        let elsewhere = McpCall {
            server: "elsewhere",
            args: &args,
            ..call
        };
        assert_eq!(mcp_outgoing(Some(&last), &session, &elsewhere), Ok(None));
    }

    /// A transport that says which calls are requests but carries no count
    /// (no `mcp_stamp`) still has its requests checked; they go as the
    /// model made them, and the turn they start elsewhere is uncounted.
    #[test]
    fn a_transport_that_carries_no_count_is_still_checked() {
        struct Mute;
        impl Transport for Mute {
            fn name(&self) -> &'static str {
                "mute-relay"
            }
            fn recognise(&self, _: &str) -> Option<Relayed> {
                None
            }
            fn said(&self, _: &str) -> Option<Said> {
                None
            }
            fn mcp_request(&self, _: &crate::session::Session, call: &McpCall<'_>) -> bool {
                call.server == "mute-relay"
            }
        }
        register_for_tests(&Mute);
        let (session, _dir) = bare_session();
        let args = serde_json::json!({"body": "go"});
        let call = McpCall {
            server: "mute-relay",
            tool: "send",
            args: &args,
        };
        let turn = Turn::new(&Mute, "1", "x", "x", true, None);
        assert_eq!(turn.hop(), UNCOUNTED_HOP);
        assert_eq!(mcp_outgoing(Some(&turn), &session, &call), Ok(None));
        let far = Turn::new(&Mute, "1", "x", "x", true, Some(MAX_HOPS - 1));
        assert!(mcp_outgoing(Some(&far), &session, &call).is_err());
    }

    /// D125: the test transport looping with itself is ended by each
    /// layer. Counted, the hop it carries ends the loop on arrival (and the
    /// send before it); uncounted, every turn is at hop 1 and no hop ends
    /// it, so the per-session limit does: 30 turns, then messages wait, at
    /// most 50, the rest answered at once.
    #[test]
    fn a_transport_looping_with_itself_is_ended_by_each_layer() {
        fake::register();
        let (session, _dir) = bare_session();
        let args = serde_json::json!({"to": "robot", "body": "again"});
        let call = McpCall {
            server: "fake-relay",
            tool: "send",
            args: &args,
        };
        // Layer 1, counted: each turn sends one more request, stamped.
        let mut hop = Some(0);
        let mut turns = 0;
        loop {
            if arrival_refusal(hop).is_some() {
                break;
            }
            let turn = Turn::new(&fake::Fake, "f", "robot", "x", true, hop);
            turns += 1;
            match mcp_outgoing(Some(&turn), &session, &call) {
                Ok(Some(a)) => hop = a["hop"].as_u64().map(|h| h as u32),
                Ok(None) => unreachable!("the fake stamps every request"),
                Err(_) => break,
            }
        }
        assert_eq!(turns, MAX_HOPS as usize, "ended by the count");

        // Layer 3, uncounted: the hop never ends it; the limit does.
        let now = std::sync::Arc::new(std::sync::Mutex::new(std::time::Instant::now()));
        let n = now.clone();
        let limit = Limit::with_clock(std::sync::Arc::new(move || *n.lock().unwrap()));
        let (mut started, mut waiting, mut refused) = (0, 0usize, 0);
        for _ in 0..200 {
            let turn = Turn::new(&fake::Fake, "f", "robot", "x", true, None);
            assert!(mcp_outgoing(Some(&turn), &session, &call).is_ok());
            if refuse_arrival("robot", "request", None, waiting, false).is_some() {
                refused += 1;
            } else if limit.wait().is_none() && waiting == 0 {
                limit.start();
                started += 1;
            } else {
                waiting += 1;
            }
        }
        assert_eq!(started, limit::MAX_TURNS);
        assert_eq!(waiting, limit::MAX_WAITING);
        assert_eq!(refused, 200 - limit::MAX_TURNS - limit::MAX_WAITING);
        // Time passes: those waiting start, 30 per 10 minutes.
        *now.lock().unwrap() += limit::WINDOW;
        while waiting > 0 && limit.wait().is_none() {
            limit.start();
            waiting -= 1;
        }
        assert_eq!(waiting, limit::MAX_WAITING - limit::MAX_TURNS);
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
