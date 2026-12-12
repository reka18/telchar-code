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
    fn said(&self, prompt: &str) -> Option<Said>;
}

pub static TRANSPORTS: &[&dyn Transport] = &[&bus::Transport, &tailbus_peer::Transport];
pub fn recognise(stored: &str) -> Option<Relayed>;   // asks each, in order
pub fn said(prompt: &str) -> Option<Said>;           // for auto mode (D113)
pub fn origin_of(m: &Message) -> Option<Origin>;     // a user message's frame
pub fn stored(text: &str, mark: Option<&str>) -> Option<Relayed>;      // a stored prompt
pub fn stored_origin(m: &Message, mark: Option<&str>) -> Option<Origin>; // its origin
```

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

2. **Start the turn from the session.** Add a `Session::prompt_from_X(m,
   sink)` in `crates/telchar-core/src/session.rs` that frames the message,
   sets `self.gate.set_origin(Some(sender))` so permission prompts say who
   asked, sets the session's turn marker for your transport (see
   [Also touch](#also-touch): the marker and auto mode), runs
   `self.prompt_from(Origin::Engine, &framed, …)` and answers a request
   when the model didn't. `Origin` here is `session::Origin` (`User` or
   `Engine`: whose action started the prompt), not
   `remote::tap::Origin`, the phone's `{kind, name}`, which step 3 gives.
   Examples: `prompt_from_bus`, `prompt_from_tailbus`.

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
   your frame is for auto mode (see [Also touch](#also-touch)); then add `&your_module::Transport` to `TRANSPORTS` in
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
   - Auto mode: `relayed::tests::auto_mode_classifies_a_registered_transports_frame`,
     and `auto_mode_tests::prompts_are_labelled_by_whose_they_are` with a
     case for your frame.
   - The mark: `relayed::tests::a_stored_origin_follows_whose_words_the_prompt_was`.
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

The steps above cover what shows who started a turn. A transport also
needs these, outside its own module. Each one names the file and function
the local bus and tailbus use.

- **The turn marker, and auto mode's classifier** (D113). A session marks
  a turn a transport started with a field of its own: `bus_turn` and
  `tailbus_turn` on `Session` in `crates/telchar-core/src/session.rs`, set
  in `prompt_from_bus` and `prompt_from_tailbus` and cleared after. Add a
  field for yours, and extend the condition in `Session::turn_inner` that
  reads `Origin::Engine if self.bus_turn.is_some() ||
  self.tailbus_turn.is_some()` so it asks `auto_mode::Said::of_prompt`
  for your turns too. `of_prompt` asks each transport's
  `relayed::Transport::said`.

  > **Warning.** Without the marker, your frame's words count as
  > nobody's: auto mode's classifier never sees the request it is acting
  > on. With the marker but a `said` that answers `None` for your frame,
  > `of_prompt` records the frame as the **user's** words, and auto mode
  > takes another agent's message as the user's intent. Get both right.

  Choose what `said` answers: `Said::Session` only for a request from
  another of the user's own sessions on this machine, whose words are the
  user's as much as a typed prompt (the local bus's local requests);
  `Said::External` for everything else: another machine, another person,
  a service, a response or a notice. When in doubt, `External`.
- **Screening before the turn.** A request is screened before any turn
  starts, with `Gate::assert_receive` (`crates/telchar-core/src/permission.rs`)
  on an intake action of the transport's own: `bus_receive` (in
  `Runner::bus_next`, `tui/bus_host.rs`) and `tailbus_receive`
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
- **The TUI's plumbing** (`crates/telchar/src/tui/mod.rs`, `app.rs`). The
  `Runner` keeps the message a turn is running for (`bus_running`,
  `tailbus_running`) and a queue of those waiting (`bus_queue`,
  `tailbus_queue`); ends it in the
  end-of-turn hook (`bus_turn_done`, `tailbus_turn_done`, called where
  `Ev::Done` is handled in `tui/mod.rs`) and when the user stops it
  (`bus_interrupted`, `tailbus_interrupted`); sets `app.bus_origin` to the
  sender while it runs, so the permission prompt names who asked; and,
  where the transport lets a sender cancel, stops the turn
  (`tailbus_cancels`, `Runner::tailbus_cancelled`). A new event for the
  incoming message goes in `Ev` and its dispatch in `tui/mod.rs`
  (`Ev::Bus`, `Ev::Tailbus`).
- **The headless path** (`crates/telchar/src/headless.rs`). A headless
  agent takes requests without the TUI: `screen` decides whether a
  request may run (who sent it, its repository) and `serve_bus` runs it
  with `prompt_from_bus`. A transport headless agents should serve needs
  the same pair.
- **Replies and hop counts.** A session answers a message with its
  transport's send tool: the local bus's `bus_send` in `Session::run_bus`
  (`session.rs`) finds which request a reply belongs to from the running
  turn (`bus_turn`) and counts hops (`hop`: one further for a request a
  turn sends on, so a loop between agents ends), and `bus_answered` and
  `tailbus_answered` remember what was answered so the turn's final text
  isn't sent again. A new transport routes its replies and bounds its
  chains the same way.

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
