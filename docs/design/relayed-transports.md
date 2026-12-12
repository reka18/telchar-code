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
}

pub static TRANSPORTS: &[&dyn Transport] = &[&bus::Transport, &tailbus_peer::Transport];
pub fn recognise(stored: &str) -> Option<Relayed>;   // asks each, in order
pub fn origin_of(m: &Message) -> Option<Origin>;     // a stored user message's
```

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
   instructions: who sent it, what kind it is, how to answer. Escape
   anything in the body or the attributes that could end the frame early,
   so a sender can't pass text off as Telchar's own. Examples:
   `bus::framed_at` (with a place line Telchar writes first, D110) and
   `tailbus_peer::framed`.

2. **Start the turn from the session.** Add a `Session::prompt_from_X(m,
   sink)` in `crates/telchar-core/src/session.rs` that frames the message,
   sets `self.gate.set_origin(Some(sender))` so permission prompts say who
   asked, runs `self.prompt_from(Origin::Engine, &framed, …)`, and answers
   a request when the model didn't. Examples: `prompt_from_bus`,
   `prompt_from_tailbus`. Auto mode's classifier decides whose words a
   framed prompt are in `auto_mode::Said::of_prompt`
   (`crates/telchar-core/src/auto_mode.rs`, D113): a message from another
   machine is `External`, never the user's intent. Add your frame there
   (or it counts as the user's own words), and set the session's turn
   marker (`bus_turn`, `tailbus_turn`) that `turn_inner` checks.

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
   `Current`, `Guarded` and `V1`), or sessions stored by an earlier
   version lose their origin. Examples: `bus::unframe`,
   `tailbus_peer::unframe`.

5. **Implement `relayed::Transport` and register it.** A unit struct
   `Transport` in your module, whose `recognise` is
   `unframe(stored).map(|m| relayed(&m))`, giving the same `Relayed` the
   turn had live; then add `&your_module::Transport` to `TRANSPORTS` in
   `relayed.rs`. That one line is what makes phone history
   (`remote/light.rs`, `stored`), the TUI's reload (`relayed_shown` in
   `tui/app.rs`) and ACP's replay (`acp.rs`) show your turns. Examples:
   `impl relayed::Transport for bus::Transport` (which also puts a
   headless agent's place line on the heading) and
   `tailbus_peer::Transport`.

6. **Tests to copy.**
   - Round trip: `relayed::tests::each_transport_gives_back_the_origin_it_had_live`
     (`recognise(framed(m))` equals `relayed(m)`), and a case for your
     transport there.
   - Lookalikes: `relayed::tests::text_that_only_looks_like_a_frame_is_nobodys`,
     and your module's own `unframe` tests (`bus::tests::unframe_*`).
   - The phone, live and stored: `remote/origin_tests.rs`, which runs a
     test-only third transport (`relayed::fake`) through the same mirror
     and routes with no change to them. Add your transport's frame to
     `store_turns` and its origin to the live test.
   - The transcript: `tui::app::replay_tests::replays_a_bus_or_tailbus_turn_as_shown_live`,
     and ACP's `replay_shows_a_bus_or_tailbus_turn_as_the_tui_does` in
     `crates/telchar/src/acp.rs`.
   - If you change a frame's format: a test that a frame stored by the
     previous version still reads, like
     `bus::tests::unframe_reads_a_frame_stored_by_1_0`.

## What not to do

- Don't call `bus::unframe` or `tailbus_peer::unframe` from the phone
  protocol, the TUI or ACP: ask `relayed::recognise` or
  `relayed::origin_of`.
- Don't put the "Request from" heading into a message's `text`: `text` is
  the prompt exactly as typed or sent.
- Don't add a field naming the transport to the wire. The app labels a
  relayed turn from `origin` alone.
