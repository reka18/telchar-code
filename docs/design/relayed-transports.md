# Adding a transport for messages from other agents

Telchar takes turns from other agents over two transports today: the
local bus between sessions on one machine ([bus](../bus.md),
`telchar_core::bus`) and tailbus between machines ([tailbus](../tailbus.md),
`telchar_core::tailbus_peer`). This page is for someone adding a third:
another bus, a queue, a webhook, anything that hands a session a message
from another agent and starts a turn with it.

Everything that shows who started such a turn goes through one module,
`crates/telchar-core/src/relayed.rs` ([D123](../decisions/d123.md)):

- the phone protocol's `origin` on `turn_start`, on the live
  `user_message`, and on stored user messages in history
  ([remote protocol](../remote-protocol.md#events));
- the TUI's transcript, live and after a reload (`⇄ Request from NAME`);
- ACP's replay of a stored session to an editor.

The same module bounds a chain of agents asking each other, whatever
carries it ([D125](../decisions/d125.md)): a hop count that follows the
turn, a start near the limit for a message that carried none, and a limit
on turns from other agents per session. A transport says only what count
a message carried, and, if it sends through an MCP server, which calls
are requests and how to add the count ([step 6](#the-checklist)).

None of those readers names a transport. A transport plugs in by giving a
`Relayed` for each message live, and by recognising its own stored
prompt to give the same `Relayed` back. Do that, and phone history, the
TUI's reload and ACP's replay show the new transport's turns right with no
change to them, and the phone app labels them "Request from NAME" with no
app change.

## The pieces

```rust
// crates/telchar-core/src/relayed.rs
pub const KIND: &str = "bus";          // every relayed turn's origin kind

pub struct Relayed {
    pub what: String,                  // "Request", "Response", or your word
    pub from: String,                  // the sender: origin.name
    pub place: Option<String>,         // a line Telchar wrote, on the heading
    pub body: String,                  // what the transcript shows under it
}
impl Relayed {
    pub fn origin(&self) -> Origin;    // {kind: "bus", name: from}
    pub fn shown(&self) -> String;     // "⇄ Request from NAME\nbody"
}

pub trait Transport: Sync {
    fn name(&self) -> &'static str;
    fn recognise(&self, stored: &str) -> Option<Relayed>;
    fn said(&self, prompt: &str) -> Option<Said>;
    // A reply sent through an MCP server's tool (#346); both default to "no".
    fn mcp_reply(&self, session: &Session, call: &McpCall) -> Option<String> { None }
    fn mcp_replies_any(&self) -> bool { false }
    // A request sent through an MCP server's tool (D125); both default to "no".
    fn mcp_request(&self, session: &Session, call: &McpCall) -> bool { false }
    fn mcp_stamp(&self, session: &Session, call: &McpCall, hop: u32) -> Option<Value> { None }
    // Which responses answer the session's own requests (#397); both default to "no".
    fn vouches_replies(&self) -> bool { false }
    fn mcp_sent(&self, session: &Session, call: &McpCall, result: &Value) -> Vec<String> { vec![] }
    // Where a sent message is now (#408); both default to "none".
    fn state_lookup(&self, session: &Session) -> Option<String> { None }
    fn mcp_sends(&self, session: &Session, call: &McpCall) -> bool { false }
}
pub struct McpCall<'a> { pub server: &'a str, pub tool: &'a str, pub args: &'a Value }

pub static TRANSPORTS: &[&dyn Transport] = &[&bus::Transport, &tailbus_peer::Transport];
pub fn recognise(stored: &str) -> Option<Relayed>;   // asks each, in order
pub fn said(prompt: &str) -> Option<Said>;           // for auto mode (D113)
pub fn origin_of(m: &Message) -> Option<Origin>;     // a user message's frame
pub fn stored(text: &str, mark: Option<&str>) -> Option<Relayed>;      // a stored prompt
pub fn stored_origin(m: &Message, mark: Option<&str>) -> Option<Origin>; // its origin

// A chain of agents asking each other (D125)
pub const MAX_HOPS: u32 = 4;         // a request at hop 4 (the 5th) is refused
pub const UNCOUNTED_HOP: u32 = 1;    // MAX_HOPS - 3: a turn whose message carried no count
pub fn send_refusal(hop: u32) -> Option<String>;              // "refused: … the 5th …"
pub fn arrival_refusal(hop: Option<u32>) -> Option<String>;   // "Not taken: … the 5th …"
pub fn refuse_arrival(from, what, hop: Option<u32>, waiting: usize, own: bool)
    -> Option<(String, String)>;     // (a request's answer, the person's line), or take it
pub fn own_response(t: &dyn Transport, awaited: Option<&Awaited>, reply_to: Option<&str>)
    -> bool;                         // a response to this session's request: past the cap
pub const CLOSED: &str;              // "Not taken: this session closed …": waiting requests on close
pub fn mcp_sent(session, call: &McpCall, result: &Value)
    -> Vec<(&'static dyn Transport, String)>; // after an MCP call: the requests it sent

// crates/telchar-core/src/relayed/awaited.rs: requests the session waits on (#397)
pub struct Awaited;                  // a handle; Session::relayed_awaited, set_relayed_awaited
impl Awaited {
    pub fn sent(&self, t: &dyn Transport, id: &str); // at most MAX_AWAITED (1000)
    pub fn take(&self, t: &dyn Transport, id: &str) -> bool; // once per request
}
pub fn mcp_outgoing(turn: Option<&Turn>, session, call: &McpCall)
    -> Result<Option<Value>, String>; // before an MCP call: refuse, stamp, or leave it

// crates/telchar-core/src/relayed/limit.rs: turns from other agents per session
pub const MAX_TURNS: usize = 30;     // in any WINDOW
pub const WINDOW: Duration;          // 10 minutes
pub const MAX_WAITING: usize = 50;   // past it, FULL answers a request
pub struct Limit;                    // a handle; Limit::with_clock(clock) for tests
impl Limit {
    pub fn wait(&self) -> Option<Duration>; // None: a turn may start now
    pub fn start(&self);                    // the session records each turn
    pub fn count(&self) -> usize;
}
pub fn takes(waiting: usize) -> bool;
pub fn waiting_line(waiting: usize, wait: Duration) -> String; // what the person sees

// crates/telchar-core/src/relayed/asks.rs: where a turn's asks go (D126)
pub trait Route: Asker + Questioner { fn serving(&self) -> bool; } // serves the running turn
pub struct Router;                   // the session's asker and questioner over several routes
impl Router {
    pub fn new(routes: Vec<Arc<dyn Route>>) -> Arc<Router>; // the first answers when none serves
}

// crates/telchar-core/src/relayed/turn.rs: the running turn's marker (#336)
pub struct Turn { /* private: made only by Turn::new */ }
impl Turn {
    pub fn new(transport: &'static dyn Transport, id, from, prompt: &str,
               reply_owed: bool, hop: Option<u32>) -> Turn; // classifies `prompt` now
    pub fn by(&self, t: &dyn Transport) -> bool;     // which transport carried it
    pub fn carrier(&self) -> &'static dyn Transport; // that transport
    pub fn id(&self) -> &str;  pub fn from(&self) -> &str;  pub fn prompt(&self) -> &str;
    pub fn said(&self) -> &Said;                      // for auto mode (D113)
    pub fn reply_owed(&self) -> bool;  pub fn hop(&self) -> u32;
    pub fn counted(&self) -> bool;                   // its transport carried a count
    pub fn reply_target(&self, reply_to: Option<&str>) -> Option<&str>; // the sender
    pub fn hop_of(&self, request: bool) -> u32;      // a request is one hop further
}
pub struct Answered; // answered messages, keyed by transport and id; a shared handle
impl Answered {
    pub fn insert(&self, t: &dyn Transport, id: &str) -> bool; // record an answer
    pub fn owed(&self, turn: &Turn) -> bool;
}

// crates/telchar-core/src/session.rs
impl Session {
    pub async fn prompt_relayed(&mut self, turn: &Turn, sink) -> Result<()>;
    pub fn relayed_owed(&self, turn: &Turn) -> bool;  // a request nothing answered
    pub fn relayed_answered(&self, turn: &Turn) -> bool;
    pub fn answers(&self) -> Answered;                // a handle for a reply tool
    pub fn note_relayed_answer(&self, t: &dyn Transport, id: &str) -> bool;
    pub fn last_answer(&self) -> String;              // the turn's final text
    pub fn relayed_limit(&self) -> relayed::Limit;    // turns from other agents (D125)
    pub fn set_relayed_limit(&mut self, limit: relayed::Limit);
}
```

A session holds one `Turn` while a turn another agent's message started
runs, whatever transport carried it. It is everything the session's own
code needs of such a turn, so that code names no transport: whose words
the prompt is for auto mode's classifier (`turn_inner` records
`turn.said()`), who sent it (each permission prompt in the turn names
them), whether the sender waits for an answer, where a reply goes and how
far along a chain of requests it is.

A stored prompt is read with the mark Telchar recorded with it
(`Record::Said`, [D113](../decisions/d113.md); `auto_mode::marks` gives
them by the message's store number). `stored` is the one rule every
reader of stored turns follows, the phone's history (`stored_origin`),
the TUI's reload and ACP's replay alike: a prompt marked as the user's
own is never a relayed turn, even when it is exactly a frame (typed or
pasted); one marked as a transport's, or with no mark (stored before
marks existed, 1.0 included), goes by its frame (`recognise`). Your
transport gets this for free: its turns are recorded with the `bus` mark
when `said` recognises its frame.

A provider's native compaction window keeps copies of the newest prompts,
which have no store number of their own in the history. Telchar records
the stored message each copies (`Record::Native`'s `sources`, #340), and a
reader looks up a copy's mark by that message: `Session::sources` for the
TUI's reload, `store::history_sourced` for the phone's history; ACP's
replay shows the stored messages themselves, with their own marks. A
trigger window's copies are the session's own messages, so each has its
source. An endpoint window's user items are the provider's; each takes
the source of the prompt compacted with exactly its text, paired in
order, and none when the counts of that text differ. They are its state,
not prompts anyone typed (`runner::is_engine`), so neither the TUI's
reload nor the phone's history shows them (#349): both show the history
the model has, which after an endpoint compaction starts with the
prompts after the window. ACP's replay shows the whole stored log, the
prompts compacted away included.

So the three readers agree on every prompt outside a window, on an
unmarked one (stored before marks, 1.0 included: all go by the frame),
and on every copy with a source. They differ only on a trigger window's
copy without one, in a window recorded before Telchar kept sources:
there the TUI's reload and the phone's history go by the frame, while
ACP's replay reads the stored prompt by its own mark, which is the right
answer.

`kind` is always `"bus"`: on the wire it means "a message from another
agent, over whatever transport". `name` is the sender as your transport
names it (a session name, `agent@machine`, a queue's sender id). Don't add
a new `kind` for a new transport: the app would need a change to label it.

## The checklist

Use the local bus (`crates/telchar-core/src/bus/mod.rs`,
`crates/telchar/src/tui/bus_host.rs`) and tailbus
(`crates/telchar-core/src/tailbus_peer.rs`,
`crates/telchar/src/tui/tailbus_host.rs`) as the worked examples. Each step
names the bus's and tailbus's function that does it.

1. **Frame the message for the model.** Write a `framed(m) -> String` that
   wraps the message as another agent's data, never the user's
   instructions: who sent it, what kind it is, how to answer. Build it
   with the shared helpers, so nothing in the body or the attributes can
   end the frame early and a sender can't pass text off as Telchar's own:
   see [Framing a message for the model](#framing-a-message-for-the-model).
   Examples: `bus::framed_at` (with a place line Telchar writes first,
   D110) and `tailbus_peer::framed`.

2. **Start the turn through the marker.** Make the turn's marker,
   `relayed::Turn::new(&your_module::Transport, &m.id, &sender,
   &framed(&m), is_request, hop)`, and run it with
   `Session::prompt_relayed(&turn, sink)`: the session gives the model
   `turn.prompt()`, records it as `turn.said()`'s words, names the sender
   on every permission prompt in the turn, and clears the marker after.
   Then, when `s.relayed_owed(&turn)` (a request nothing answered yet),
   answer it over your transport with `s.last_answer()` (or say why the
   turn failed) and call `s.relayed_answered(&turn)`.

   If your model can answer during the turn, with a tool of your
   transport's (a plugin tool, say), take a handle on the session's
   answered set before the turn, `s.answers()`, and give it to the tool
   with the turn: when the tool sends an answer, it calls
   `answers.insert(&your_module::Transport, reply_to)`, and
   `relayed_owed` is then false, so the sender gets one answer, not that
   and the final text too. The tool can't reach the session itself while
   the turn runs: the turn holds it. The `Turn` it was given says where a
   reply goes (`reply_target`) and how far along its chain a request it
   sends on is (`hop_of`). The tool uses the marker only for its own
   turns (`Turn::by`).

   If your model answers with an MCP server's tool instead (your
   transport's server, connected as one of the session's MCP servers),
   implement `Transport::mcp_reply`: given the session, the server's name,
   the tool's own name on it and the call's arguments, return the id of
   the message the call answers, or `None` for any other call (one on
   another server, another tool, a progress note). After each MCP call
   that succeeds, the session asks the running turn's transport, through
   the turn's marker (`Turn::carrier`, which is why `Turn::new` takes a
   `'static` transport), and records the answer with
   `note_relayed_answer` only when the id is that turn's message. A
   failed call, a call in the user's own turn and a call during another
   transport's turn mark nothing. `relayed::mcp_answers` is that rule,
   and tailbus's `msg_send` is the worked example
   (`impl relayed::Transport for tailbus_peer::Transport`: tailbus's
   server, `msg_send`, `reply_to` names the message, a progress note
   doesn't answer). Tailbus alone also says `mcp_replies_any`: its model
   can read a request with `msg_recv` and answer it in any turn, before
   the request's own turn runs, so tailbus is asked after every MCP call
   and any of its messages can be answered that way. That is honoured only
   for a transport in `TRANSPORTS`: outside it, a reply counts only for
   the running turn's own message, whatever `mcp_replies_any` says. Leave
   it `false` unless your transport works the same way.

   A call the model makes from inside Code Mode's `execute` counts the
   same way: a server whose tools are reached only through `execute`
   (`ServerConfig::codemode()` is `true` by default) needs no change, and
   a successful reply sent there is noted as a direct call's is, by the
   same rule ([#351](https://github.com/reka18/telchar-code/issues/351)).
   A failed call inside `execute` marks nothing, even when the program
   catches its error and ends well.

   One thing this needs of your transport:

   - **Knowing which server is yours.** `mcp_reply` gets the server's
     name as the session's config names it, and must check it: another
     server may offer a tool of the same name. Finding that name is your
     transport's job. What a transport can see through the session today
     is `session.mcp()`: each connected server's name
     (`Mcp::statuses()`, `Mcp::client(name)`) and the tools each offers
     (`Mcp::tools()`, each `McpTool` with its `server` and `remote`
     name). Neither a server's config (its command) nor its
     `initialize` result is public there. So a transport can know its
     server by a name it fixes (the test's `Pigeon` takes the server
     named `pigeon`, and a user who names it otherwise gets replies that
     aren't noted), or by the tools a server offers, if they are
     distinctive enough. Finding it from the config, as tailbus does
     (`tailbus_peer::server_name`: a server named `tailbus`, else one
     whose command is `tailbus mcp`), is done when the session is made,
     from `config.mcp.servers`, and kept in a session field
     (`Session::tailbus_server`, read by tailbus's `mcp_reply`): that is
     a `session.rs` edit (see "State only your transport has" below).

   The local bus's `bus_send` is neither: it is one of the session's own
   tools (`Session::run_bus`) and records its answers with
   `note_relayed_answer` itself. It takes a reply's target only from a
   turn the bus started (`Session::bus_turn`), but a request's hop from
   the running turn whatever carried it (`Turn::hop_of`, D125), so a
   request a tailbus turn sends on over the bus goes on from that turn's
   `UNCOUNTED_HOP`, not from 0.

   Nothing in `session.rs` changes for any of this, with one exception:
   a transport that replies through an MCP server and finds its server
   from the session's config needs a session field holding that server's
   name, as tailbus has (see the previous paragraph).
   `crates/telchar-core/tests/relayed_transport.rs` runs a transport
   written outside Telchar's crate (`Pigeon`) this way: its turn is
   classified by auto mode, and its sender gets exactly one answer,
   whether the model replies with the transport's own tool, through an
   MCP server's tool (`a_reply_through_an_mcp_tool_is_the_only_answer`),
   or the host sends the final text. A turn dropped partway (a request called off)
   clears the marker too, so no later turn inherits the sender.

   `Turn::new` classifies the prompt with your `Transport::said` there
   and then, so there is no marker without a classification. If `said`
   doesn't recognise your frame, or answers `Said::User`, the turn is the
   sender's, `Said::External`: another agent's message is never recorded
   as the user's words, nor as nobody's. `hop` is how far along a chain of
   requests between agents the message is: `Some(n)` where your transport
   carried a count (the local bus's `Message::hop`), `None` where it
   didn't (tailbus today), which puts the turn at `UNCOUNTED_HOP` (step 6).

   The local bus and tailbus have their own wrappers in `session.rs`,
   `prompt_from_bus` and `prompt_from_tailbus`, because what they answer
   with needs the session's own state: the bus's handle, a headless
   agent's place line and step-limit line (D110, D117) and the wait for
   Claude Code's background agents (D109); tailbus's MCP client and the
   requests their senders cancelled. Both make the same `Turn` and use the
   same marker.

3. **Say the turn's origin, live.** Give your transport a
   `relayed(m) -> relayed::Relayed` (examples: `bus::relayed`,
   `tailbus_peer::relayed`), and in the frontend that starts the turn call
   `remote_start(relayed(&m).origin(), Some(&m.body))`, then
   `s.set_typed(&m.body)` so stored history's `text` is the body rather
   than the frame, and push `Entry::User(relayed(&m).shown())` for the
   transcript. Examples: `Runner::bus_next` in `tui/bus_host.rs` and
   `Runner::tailbus_next` in `tui/tailbus_host.rs`. The mirror
   (`remote/mirror.rs`, `turn_start_with`) then sends `origin` on both
   `turn_start` and `user_message`: nothing to add there.

4. **Make the stored prompt recognisable.** Write `unframe(text) ->
   Option<YourMessage>` that reads a stored prompt back, and returns
   `Some` only when framing the result again gives the stored text byte
   for byte: a user's words that merely contain a frame, or a cut or
   altered one, must be `None`. If your frame's format ever changes, keep
   reading the old one (see `bus::Format` and how `bus::unframe` tries
   `Current`, `Closed`, `Guarded` and `V1`), or sessions stored by an earlier
   version lose their origin. Examples: `bus::unframe`,
   `tailbus_peer::unframe`.

5. **Implement `relayed::Transport` and register it.** A unit struct
   `Transport` in your module, whose `recognise` is
   `unframe(stored).map(|m| relayed(&m))`, giving the same `Relayed` the
   turn had live (start it with a check of your frame's opening, so a
   prompt that isn't one costs nothing), and whose `said` says whose words
   your frame is for auto mode; then add `&your_module::Transport` to `TRANSPORTS` in
   `relayed.rs`. That line is the one change to Telchar's core a new
   transport makes: the list is inside the crate, so a transport can't
   register itself from outside it. Its `name` must be unique among
   transports (`relayed::tests::transport_names_are_distinct`): the
   marker and the answered set tell transports apart by it. An
   unregistered transport's turns still run, classified and answered
   (step 2), but nothing reads them back: no phone `origin` in history,
   no `⇄ Request from` on a reload or in ACP's replay, and after a reload
   its prompts count as nobody's for auto mode (see below). The line is
   what makes phone history
   (`remote/light.rs`, `stored`), the TUI's reload (`relayed_shown` in
   `tui/app.rs`) and ACP's replay (`acp.rs`) show your turns. Examples:
   `impl relayed::Transport for bus::Transport` (which also puts a
   headless agent's place line on the heading) and
   `tailbus_peer::Transport`.

   Choose what `said` answers: `Said::Session` only for a request from
   another of the user's own sessions on this machine, whose words are the
   user's as much as a typed prompt (the local bus's local requests);
   `Said::External` for everything else: another machine, another person,
   a service, a response or a notice. When in doubt, `External`. A `said`
   that misses your frame can't make a live turn the user's words (the
   marker makes it external), but a session opened again reads each
   prompt recorded with the `bus` mark through `relayed::said`
   (`auto_mode::said_in`), which asks only registered transports: a frame
   none of them recognises then counts as nobody's, and auto mode's
   classifier no longer sees it. Register your transport, and get `said`
   right.

6. **Bound a chain of agents** ([D125](../decisions/d125.md)). Agents
   that ask each other must not do it forever. Three layers do it, all in
   `relayed`; your transport supplies only what it knows.

   - **Say what count the message carried.** `Turn::new(…, hop)`:
     `Some(n)` when your message carries one, `None` when it doesn't.
     Without one, the turn is at `UNCOUNTED_HOP` (1): the message may be
     part of a chain already, so it leaves room for two more requests. A
     request the model sends on from it is hop 2, the turn that request
     starts may send one more (hop 3), and the next (hop 4, the fifth) is
     refused. That is all a transport without a count does:
     layers 1 and 3 still bound its chains, with no code of its own.
   - **Refuse on arrival, before the turn.** When a message that would
     start a turn arrives, ask
     `relayed::refuse_arrival(from, kind, hop, waiting)`, with `waiting`
     the messages from other agents already waiting in this session over
     every transport (the TUI's `Runner::relayed_waiting`). `Some((answer,
     line))`: start no turn; answer a request with `answer` at once over
     your transport, show `line` (the TUI's `Runner::relayed_notice`: the
     transcript and a plain `notice` event to the phones), and show
     anything else as a progress note is. Answer at
     `relayed::answer_hop(hop)`, below the limit, so the session that
     asked takes the answer. A host that screens requests (a headless
     agent's `screen`) does it here too, so one it would refuse never
     waits nor takes a place. It refuses a message that
     carried `MAX_HOPS` or more, and any past `limit::MAX_WAITING` (50)
     waiting, unless `own` says it is a response to a request this
     session sent (#397), which waits however many do: ask
     `relayed::own_response(transport, awaited, reply_to)` for a
     response, never for a request or a notice. If your carrier vouches
     that a response it delivers answers the receiving session's request,
     once (the bus's broker does), say so with
     `Transport::vouches_replies`. If it doesn't (tailbus delivers any
     `reply_to` a peer writes), record the requests the session sends:
     through an MCP server, implement `Transport::mcp_sent` (the ids a
     successful call's result says it sent; the session records them in
     its `Awaited` after every MCP call; reading a result fails closed: a
     result it can't read records nothing, so the response waits under the
     cap as before). A transport whose requests go out through a built-in
     tool of its own, not an MCP server's, records each itself with
     `session.relayed_awaited().sent(transport, id)` once the request has
     gone. Pass the session's `relayed_awaited()` (the TUI shares one
     between the sessions it shows, `Runner::tailbus_awaited`, and a
     subagent shares its parent's). Then only a response naming one
     of them, each once, passes, so a peer can't skip the cap with things
     marked as responses. `Session::prompt_relayed` checks the hop again and returns
     the refusal as its error, the answer to send, so a host that forgets
     still runs no turn. Examples: `Runner::on_bus` in `tui/bus_host.rs`,
     `Runner::on_tailbus`, and `Held::arrive` in `headless.rs`.
   - **Wait for the rate before starting a turn.** Before you start a
     waiting message's turn, ask the session's limit,
     `s.relayed_limit().wait()`: `None` starts it; `Some(d)` leaves it
     waiting, in order, and you try again after `d` (the TUI's
     `Runner::relayed_room` says so once and sends `Ev::RelayedRoom` when
     there is room; a headless agent's `Held::next` and `Held::room`).
     The session counts each turn itself as it starts (`prompt_relayed`,
     `prompt_from_bus`); turns the person starts never count and never
     ask. At most 30 start in any 10 minutes. A front end that makes a new
     `Session` for the same session (the TUI's rebuild after an interrupt,
     an undo or a model change) carries the count over with
     `set_relayed_limit(old.relayed_limit())` (the TUI's `carried_limit`),
     or each rebuild would allow 30 more.
   - **Requests through an MCP server.** If your model sends requests
     with an MCP server's tool, implement `Transport::mcp_request` (this
     call, about to be made, sends a new request: tailbus's `msg_send` on
     its server with no `reply_to`) and, if your server takes a count,
     `Transport::mcp_stamp` (the call's arguments with `hop` added; tailbus
     adds it only when its `msg_send` schema lists `hop`). Before every
     MCP call, direct or inside `execute`, the session asks every
     registered transport (`relayed::mcp_outgoing`): a request at
     `MAX_HOPS` or more is refused there, before anything is asked or
     sent, and the model is told why. Without `mcp_stamp` the request goes
     as the model made it, and the agent that gets it counts it as
     uncounted. Never put a count in the text the model wrote. A transport
     with its own client sends the hop itself: `bus_send` takes it from
     `Turn::hop_of` and refuses with `relayed::send_refusal`.

   - **Answer what waits when the session closes** (#397). If your
     waiting list is in memory (tailbus's is), answer each waiting
     request with `relayed::CLOSED` as the front end closes (the TUI's
     `Runner::tailbus_closing`, when Telchar ends, not when `run` starts
     the UI again in another folder), so its sender isn't left waiting.
     Skip one the session answered already (`Answered::contains`; the
     TUI shares one `Answered` between the sessions it shows), since a
     model may answer a waiting message in another turn. If your carrier keeps unhandled messages
     (the bus's mailbox), leave them there: they come back when the
     session does.

   Turns from the person are never counted or held up, and none of this
   changes anything for a person using Telchar without other agents.

7. **A message the model read starts no turn** (#407). If your model
   can read messages itself (the local bus's `bus_wait`, and the replies
   `bus_inbox` lists), whatever it read is handled: it must not also wait
   in your queue for a turn of its own. Copies can be there already: a
   reply delivered before a wait began went to the queue too. Take a
   read reply only once the model has it: the bus holds what a read
   returns provisionally, and the session commits it (`Reads::commit`,
   then `Bus::taken`) after the step's results are saved, or releases it
   if they never are (a stopped turn), so it starts its turn as before.
   Sessions sharing one connection take only replies to their own
   requests (`Bus::wait_mine`, `read_inbox`'s `mine`), and a headless
   agent leaves a reply to a running request's session for it
   (`Bus::claimant`). The TUI's `Runner::bus_purge_taken` (on arrival,
   on a stop and before the next turn) and a headless agent's
   `Held::purge`, its own-turn queue and `run_turn` drop the taken
   ones. If only the runtime takes messages (tailbus's `msg_recv`
   and `msg_wait`, hidden from the model, `RUNTIME_TOOLS`), and what the
   model can list doesn't take them (`msg_inbox`), there's nothing to do.
   Tests: `bus::bus_tests::replies_a_wait_returns_are_taken_though_incoming_has_them`,
   `an_inbox_read_takes_only_its_own_replies_up_to_the_cap`,
   `concurrent_waits_on_one_member_take_only_their_own_replies`, and, end
   to end, `tui::answers_bus_wait_returned_start_no_turn_of_their_own`,
   `replies_a_stopped_step_read_start_their_own_turns_once`,
   `a_stop_after_reading_replies_holds_nothing_up`,
   `headless::a_headless_agents_bus_wait_answers_start_no_turn_of_their_own`
   and `parallel_requests_each_take_only_their_own_answer` in
   `crates/telchar/tests/e2e/`.

8. **Say where a sent message is now** (#408). What a send reports
   ("delivered", tailbus's "stored") is where the message was then; a
   model once told its user a reply hadn't arrived because its send had
   said "stored", nearly two hours earlier. Every send's result ends with
   `relayed::sent_note(lookup)`, the one line every transport shares:

   > That status is a snapshot from sending: before telling your user
   > whether a message arrived, look up its current state with LOOKUP (a
   > response gets no reply, but is acknowledged once read).

   Your transport offers the lookup: a tool the model can call to see
   where one of its messages is now (delivered, read, answered), and
   `Transport::state_lookup` names it as the model calls it, with how to
   name the message (`"bus_inbox with its id"`, `"tailbus_msg_thread
   with its id"`). If your carrier has no such tool, add one, or a
   parameter to a tool it has, as the local bus added `id` to
   `bus_inbox` (the broker's `status` request). If your send goes
   through an MCP server's tool, implement `Transport::mcp_sends` (true
   for any send, a reply included), and the session adds the note to its
   result (`relayed::mcp_send_note`); look the tool up among those the
   model is offered (`Session::permitted_mcp`), so a rule that denies it
   leaves no pointer to it. If your send is a tool of Telchar's own, add
   the note in its result yourself (`bus_send`). Don't put it in the
   frame's instructions: a stored frame must rebuild byte for byte
   (step 4). Name the lookup only when the model is offered it (the
   local bus checks `bus_inbox` with `Session::offers`). Tests:
   `bus::bus_tests::a_sender_looks_up_where_its_message_is_now`,
   `relayed_turns::a_bus_sends_note_names_bus_inbox_only_when_it_is_offered`,
   `a_failed_sends_result_gets_no_note`,
   `a_sends_result_says_its_status_is_a_snapshot_and_where_to_look` in
   `crates/telchar-core/tests/tailbus_peer.rs`, and the `bus_send` result
   in `tui::a_run_asks_a_ui_session_over_the_bus_and_waits_for_its_answer`.

9. **Tests to copy.**
   - Round trip: `relayed::tests::each_transport_gives_back_the_origin_it_had_live`
     (`recognise(framed(m))` equals `relayed(m)`), and a case for your
     transport there.
   - Lookalikes: `relayed::tests::text_that_only_looks_like_a_frame_is_nobodys`,
     and your module's own `unframe` tests (`bus::tests::unframe_*`).
   - Auto mode: `relayed::tests::auto_mode_classifies_a_registered_transports_frame`,
     and `auto_mode_tests::prompts_are_labelled_by_whose_they_are` with a
     case for your frame.
   - The mark: `relayed::tests::a_stored_origin_follows_whose_words_the_prompt_was`.
   - The marker: `relayed::turn::tests::each_transports_turn_is_classified_as_of_prompt_classifies_its_frame`
     (a case for your frame), and a turn of yours through a session as in
     `crates/telchar-core/tests/relayed_transport.rs`
     (`another_transports_turn_runs_and_is_answered_through_the_marker`,
     `a_reply_the_model_sends_during_the_turn_is_the_only_answer`,
     `auto_mode_reads_another_transports_request_as_external`,
     `a_dropped_turn_leaves_no_marker`), and, if it replies through an MCP
     server's tool, `a_reply_through_an_mcp_tool_is_the_only_answer`,
     `an_mcp_reply_counts_only_for_the_running_turns_message` and
     `a_failed_mcp_reply_marks_nothing` there.
   - The phone, live, stored and in `turn.partial`: `remote/origin_tests.rs`, which runs a
     test-only third transport (`relayed::fake`) through the same mirror
     and routes with no change to them. Add your transport's frame to
     `store_turns` and its origin to the live test.
   - The transcript: `tui::app::replay_tests::replays_a_bus_or_tailbus_turn_as_shown_live`,
     and ACP's `replay_shows_a_bus_or_tailbus_turn_as_the_tui_does` in
     `crates/telchar/src/acp.rs`.
   - If you change a frame's format: a test that a frame stored by the
     previous version still reads, like
     `bus::tests::unframe_reads_a_frame_stored_by_1_0`.
   - Chains (D125): `relayed::tests::a_transport_looping_with_itself_is_ended_by_each_layer`
     (the test-only transport looping with itself, ended by the count,
     then, uncounted, by the limit), `an_mcp_request_carries_the_count_and_is_refused_at_the_limit`
     and `a_transport_that_carries_no_count_is_still_checked`;
     `relayed::turn::tests::a_turn_without_a_count_leaves_room_for_two_more_requests`;
     responses to the session's own requests (#397):
     `relayed::tests::a_response_the_session_waits_for_is_taken_past_the_cap`,
     `a_response_is_the_sessions_own_only_when_it_names_a_request_it_sent`,
     `relayed::awaited::tests`, `headless::tests::a_response_to_our_request_waits_past_the_cap_and_starts_in_order`,
     and, through the UI on tailbus, `tailbus_ui::a_response_to_our_request_starts_its_turn_with_fifty_waiting`
     and `closing_answers_each_waiting_tailbus_request_once` in
     `crates/telchar/tests/e2e/tailbus_ui.rs`;
     `relayed::limit::tests`; through sessions,
     `crates/telchar-core/tests/relayed_turns.rs`
     (`hops_are_counted_along_a_chain_and_the_fifth_request_is_refused`,
     `a_message_too_far_along_its_chain_starts_no_turn`,
     `a_ping_pong_between_two_sessions_stops_at_the_limit`,
     `only_turns_from_other_agents_count_towards_the_limit`) and, through
     an MCP server, tailbus's in `crates/telchar-core/tests/tailbus_peer.rs`
     (`a_tailbus_that_takes_a_hop_gets_the_chains_count`,
     `a_tailbus_request_too_far_along_its_chain_is_refused_before_it_goes`).

## Framing a message for the model

Every transport frames its messages with the same helpers, in
`crates/telchar-core/src/relayed/frame.rs` (`relayed::frame`, #332).
Don't write your own escaping: use these, and your frame gets the same
guarantees as the local bus's and tailbus's.

```rust
// crates/telchar-core/src/relayed/frame.rs
pub struct Tag { pub name: &'static str, pub old_escapes: &'static [&'static str] }
impl Tag {
    pub const fn new(name: &'static str) -> Tag;
    pub fn guard(&self, text: &str) -> String;    // before the closing tag goes on
    pub fn unguard(&self, text: &str) -> String;  // in unframe, before reading
    pub fn closings(&self, text: &str) -> Vec<(usize, usize)>;
}
pub fn attr(value: &str) -> String;                       // one attribute value
pub fn attr_before_343(value: &str) -> String;            // as frames stored before #343 had it
pub fn attrs(s: &str) -> Option<Vec<(&str, String)>>;     // the opening tag's, read back
pub fn plain_name<'a>(name: &'a str, rule: impl FnOnce(&str) -> bool) -> &'a str;
pub fn plain_id(id: &str) -> &str;                        // NOT_PLAIN_ID unless plain
pub fn plain_kind(kind: &str) -> &str;                    // NOT_PLAIN_KIND unless plain
pub fn plain<'a>(value: &'a str, rule: impl FnOnce(&str) -> bool, placeholder: &'a str) -> &'a str;
pub fn reads_as(text: &str, word: &str) -> Option<(usize, usize)>;
pub fn unseen(c: char) -> bool;
pub fn breaks(c: char) -> bool;
```

A frame is `<NAME key="value" …>`, a line break, the message, a line
break, `</NAME>`, a blank line, then the instructions. To build one:

1. Give your transport a tag: `const TAG: Tag = Tag::new("queue-message");`.
2. Write each attribute value with `attr`: ` from="{attr(from)}"`.
3. Put the opening tag and everything inside the frame together in one
   string, and pass it all to `TAG.guard` at once, so a closing tag can't
   start in one part (the body) and end in the next (a list of files).
4. Add `\n</NAME>\n\n` and the instructions after it. The instructions
   are outside the frame, where the model reads Telchar's own words, so
   they repeat a sender, an id or a kind only in its plain form, through
   `plain_name(name, rule)` (with your transport's own rule for its
   senders' names, such as `bus::protocol::valid_name`), `plain_id` and
   `plain_kind`; anything else comes out as `NOT_PLAIN_NAME`,
   `NOT_PLAIN_ID` or `NOT_PLAIN_KIND`. `plain(value, rule, placeholder)`
   does the same for a value of another sort.

To read one back, in `unframe`: cut at the first `\n</NAME>\n\n`, pass
what's before it to `TAG.unguard`, split off the first line and read its
attributes with `attrs`, then build the frame again from what you read
and accept it only if that gives the stored text byte for byte.

What the helpers guarantee:

- **The body can't close the frame.** `guard` puts a backslash after
  every `<` (or a compatibility form of it, such as `＜`), and after any
  invisible characters that follow it, when it starts
  something reading as `</NAME` once case, spacing, invisible characters
  (`unseen`: whitespace, control and format characters, fillers,
  variation selectors), compatibility forms (NFKC) and any backslashes
  already there are left aside; one more if it has some already.
  Only the closing tag you add afterwards reads as one.
- **An attribute value can't end the opening tag or its value, or put a
  line break in it.** `attr` drops control characters (line feed,
  carriage return, NEL and the rest) and every other line break
  (`breaks`: the line and paragraph separators, U+2028 and U+2029, since
  #343), writes `&`, `"`, `<` and `>` as `&amp;`, `&quot;`, `&lt;` and
  `&gt;`, and any other character whose compatibility form holds one of
  those four as a numeric entity (`&#xFF02;`). Dropping a character
  loses it, so still refuse line breaks where your transport reads a
  free-text value in, as tailbus does and the local bus's broker does
  for a request's `repo` and `task`. Frames stored before #343 kept the
  separators: `attr_before_343` writes a value as they did, for an
  `unframe` that reads them by their own rules (the local bus's
  `Format::Plain`).
- **Both are exactly reversible.** `unguard` takes off exactly the one
  backslash `guard` added at each such `<`, and `attrs` decodes exactly
  what `attr` wrote, but for the characters it drops. So
  `unframe` gives back what was sent, and a frame rebuilt from it is
  the stored text byte for byte.
- **The instructions repeat only plain values.** `plain_name`,
  `plain_id` and `plain_kind` give a value back only when its rule takes
  it, else a placeholder, so a sender can't write the instructions'
  words through its name, id or kind.
- **Another tag's text is left alone.** `guard` touches only what reads
  as your own closing tag; ordinary text, and frames built from ordinary
  values, come out as written.

If your transport escaped its closing tag some other way before, list
that escape in `old_escapes` (tailbus lists `&lt;`, what it wrote for `<`
before #332): `guard` then treats it as a `<`, so a frame built today never
holds it unguarded, and one stored before doesn't rebuild under today's
rules, so `unframe` can read it by the old ones (see `tailbus_peer::Format`).

`reads_as` is the same matching `guard` uses, for a line Telchar writes
itself and a sender mustn't imitate: the local bus guards its place line
(`[Telchar:`, D110) with it.

Check what you parse, too. Decide per field what a malformed value does
when a message arrives: tailbus sets aside a message whose id, sender,
kind, owner or `reply_to` holds a control character or line break, and
says so in a notice (`tailbus_peer::refusal`); a value that is one line
but not in its plain form is carried, shown as a placeholder in the
instructions, with replies still sent to the real sender.

Tests to copy: `bus::tests::a_body_cant_close_the_frame_with_a_variant`,
`an_attribute_value_cant_end_the_opening_tag`,
`property_no_body_closes_the_frame`, and tailbus's
`property_no_message_closes_the_frame_or_splits_its_tag`, each with its
own independent check of what reads as a closing tag; and
`relayed::frame::tests::any_tag_name_gets_the_same_guarantees`, a minimal
transport built from the helpers alone.

## Also touch

The steps above cover the turn itself: who started it, whose words it is
and answering it, a reply the model sends mid-turn included. A transport
also needs these, outside its own module.
Each says why it isn't shared, and names what the local bus and tailbus
use.

- **Screening before the turn,** because it is the user's permission
  policy, not plumbing: each transport has an intake action of its own,
  so a rule can take requests from one and not another. A request is
  screened before any turn starts, with `Gate::assert_receive`
  (`crates/telchar-core/src/permission.rs`) on that action: `bus_receive`
  (in `Runner::bus_next`, `tui/bus_host.rs`) and `tailbus_receive`
  (`Session::tailbus_allows`). A new transport adds its action to
  `INTAKE_ACTIONS` in `crates/telchar-core/src/tool/mod.rs` (so no tool
  can take its name and the gate judges it as intake, by the user's rules
  in Build mode), decides its default (both are allowed by default) and
  whether a `--read-only` run takes it (`agent::read_only_rules` in
  `crates/telchar-core/src/agent.rs` allows `tailbus_receive`), and
  documents it in the actions table and "Taking in a request" in
  `docs/permissions.md`, beside `bus_receive` and `tailbus_receive`, with
  its transport's own page saying what a rule's resource is (the local
  bus: the sender's name; tailbus: its address).
- **The TUI's plumbing** (`crates/telchar/src/tui/mod.rs`, `app.rs`).
  Shared already: `app.relayed_from`, the sender named on each permission
  prompt while a relayed turn runs (set it when your turn starts, clear
  it when it ends), and `Runner::relayed_running`, the one check that no
  relayed turn runs before another starts (add your running field to it).
  Still per transport, and why:
  - the message a turn runs for and the queue of those waiting
    (`bus_running` and `bus_queue`, `tailbus_running` and
    `tailbus_queue`): each holds its transport's own message type, which
    its end-of-turn work needs;
  - the end-of-turn hook (`bus_turn_done`, `tailbus_turn_done`, called
    where `Ev::Done` is handled in `tui/mod.rs`) and the one for a turn
    the user stops (`bus_interrupted`, `tailbus_interrupted`): each does
    its transport's own work (the bus acknowledges the message and tells
    its peers the session is free; tailbus tells its server the
    session's model, and the sender of a stopped request that it stopped), and the order they run in
    decides whose queue is taken first after a turn, which one shared
    queue would change;
  - cancelling, where the transport lets a sender cancel
    (`tailbus_cancels`, `Runner::tailbus_cancelled`): only tailbus does;
  - the event for an incoming message in `Ev` and its dispatch in
    `tui/mod.rs` (`Ev::Bus`, `Ev::Tailbus`).

  Shared for the limit on turns from other agents (D125, step 6):
  `Runner::relayed_waiting` (add your queue's length to it),
  `Runner::relayed_arrived` (each queued message's place in the arrival
  order over every transport), `Runner::relayed_first` (whose front came
  first: your `_next` starts only when it is yours), `Runner::relayed_room`
  (ask it in your `_next` before taking a message from your queue),
  `Runner::relayed_notice`, and `Runner::relayed_next`, which tries every
  queue, oldest first: call it wherever the session comes back or a turn
  ends (add your `_next` to it). `Ev::RelayedRoom` calls it when there is
  room, and tries again shortly when nothing could start then.
- **The headless path** (`crates/telchar/src/headless.rs`,
  `headless_msg.rs`), only if headless agents should serve your
  transport: they serve the local bus, and tailbus when the agent is on
  it ([D126](../decisions/d126.md)). Add a variant to `headless_msg::Msg`
  (its id, sender, kind, the repository and task it names, D110),
  teach `Carry` to acknowledge, answer and send a progress note over your
  transport and to say what `arrival` turns away (`relayed::refuse_arrival`
  with the count it carried), and `run_turn` which `Session::prompt_*`
  runs it. Its messages then go through the same `screen` (your
  transport's intake action), the agent's one `Held` wait for the limit
  on turns (D125), the queue of requests at once, and `closing` when the
  agent stops (answer what waits if your carrier keeps nothing; tailbus
  uses `tailbus_peer::answer_closed`, which the UI shares). A turn's asks
  go to its sender through `relayed::asks::Router`: give your transport
  a `relayed::asks::Route` (an asker and questioner that says when it
  serves the running turn, as `bus::ask::Asks` and
  `tailbus_asks::Asks` do) and add it to `headless_msg::Asking`. `Route`
  carries no `begin` or `end`, since what a turn serves is the
  transport's own message type: every transport provides them through
  `Asking::begin` and `Asking::end`, which `run_turn` calls around each
  turn, so a route serves exactly its own transport's turns. Only the
  sender asked may answer an ask, and a cancel calls off a request only
  on its own transport (`relayed::Cancels`, keyed as `Answered` is) and,
  where the carrier delivers anyone's messages, only from its sender.
- **State only your transport has** stays in its own fields, on
  `Session` where a turn needs it: the bus's handle (`bus`) and a headless
  agent's place line (`bus_place`); tailbus's MCP server
  (`tailbus_server`) and the requests their senders cancelled
  (`tailbus_cancelled`, shared with the TUI so a cancel arriving mid-turn
  stops the answer). They are not in the marker because no other
  transport has them. Which MCP server carries your transport's replies
  is such state when it comes from the user's config: tailbus finds its
  server when the session is made (`tailbus_peer::server_name`) and keeps
  it in `tailbus_server`, which its `mcp_reply` reads through
  `Session::tailbus_server`. Finding your server is your transport's job:
  from what `session.mcp()` shows (server names and their tools), with
  no `session.rs` change, or from the config, which needs a field like
  `tailbus_server`, a `session.rs` change (step 2).

## What not to do

- Don't call `bus::unframe` or `tailbus_peer::unframe` from the phone
  protocol, the TUI, ACP or auto mode: ask `relayed::recognise`,
  `relayed::stored`, `relayed::stored_origin` or `relayed::said`. A
  reader of a stored session asks `stored` or `stored_origin` with the
  prompt's mark, not `recognise` alone, so a frame the user typed stays
  theirs.
- Don't put the "Request from" heading into a message's `text`: `text` is
  the prompt exactly as typed or sent.
- Don't add a field naming the transport to the wire. The app labels a
  relayed turn from `origin` alone.
