# Esc then a control key (D107)

Status: proposed, 2026-12-05. The input rule ("Esc wins") and the keys
below are the maintainer's decisions of 2026-12-05; this design waits for
his approval to build. Issue: [#196](https://github.com/reka18/telchar-code/issues/196).

## Why

Without the kitty keyboard protocol, which Telchar never turns on, a
terminal sends Ctrl+Alt+D as two bytes: `ESC` and `0x04`, Ctrl+D's control
byte. A user who presses Esc and then Ctrl+D quickly sends the same two
bytes. When both land in one read, crossterm reports Ctrl+Alt+D, so the Esc
is lost and the Ctrl+D doesn't quit. D106's end-to-end tests ran into this,
and work around it by closing with `q` or waiting 300 ms after Esc.

The bytes are the same, so one reading has to win. Esc wins: those bytes
are always Esc and then the key. What that costs is every Ctrl+Alt key
whose second byte is a control byte, the Ctrl+Alt+letter keys.

## What crossterm does (0.29.0, read from its source)

`event/sys/unix/parse.rs`, `parse_event`, fed one byte at a time by
`source/unix/mio.rs`, `Parser::advance`; "more input" means more bytes in
this read, or more waiting:

- `ESC` alone with no more input: Esc. With more input it waits for the
  next byte.
- `ESC [` goes to `parse_csi`, and `ESC O` is SS3 (arrows, Home, End,
  F1–F4). `ESC ESC` is one Esc.
- `ESC` and any other byte: that byte parsed alone, with ALT added. So
  `ESC 0x04` is Ctrl+D with ALT, Ctrl+Alt+D; `ESC b` is Alt+B.
- Alone, `0x01`–`0x1A` are Ctrl+`a`–`z`, but `0x09` is Tab, `0x0D` Enter
  and `0x7F` Backspace (their own key codes, not characters). `0x00` is
  Ctrl+Space and `0x1C`–`0x1F` are Ctrl+`4`–`7`. So Esc then a control
  byte is always `Char(c)` with exactly CONTROL | ALT, where `c` is a
  letter (not `i` or `m`), a space or `4`–`7`.
- **Ctrl+Alt with arrows, Home and End** is `ESC [ 1 ; 7 A` (and `B`, `C`,
  `D`, `H`, `F`): `parse_csi_modifier_key_code` reads the 7 as
  `parse_modifiers(7)`, which is ALT | CONTROL (mask 6). **PgUp and PgDn**
  are `ESC [ 5 ; 7 ~` and `ESC [ 6 ; 7 ~`, read by
  `parse_csi_special_key_code` the same way. None of these involves a
  control byte after Esc, so all of them keep working.

## The input rule

In the TUI's input thread (`spawn_input` in `tui/mod.rs`), each key event
crossterm reads goes through one function before the reply filter:

- **Split:** a press (or repeat) of `Char(c)` whose modifiers are exactly
  CONTROL | ALT, with `c` a letter, space or `4`–`7`, becomes two events:
  Esc, then `Char(c)` with CONTROL. On a release it's dropped, as releases
  are now.
- **Everything else passes unchanged:** Alt+printable (`ESC b` is still
  Alt+B, so `alt+b`, `alt+f`, `alt+d`, `alt+a` and `alt+e` keep working),
  Alt+Enter (`input.newline`), Alt+Tab, Alt+Backspace (`ESC 0x7F`, word
  delete), every `ESC [` and `ESC O` sequence, bracketed paste, mouse and
  focus events.
- **Before the reply filter,** so the filter sees the keys the user
  pressed: it already holds an Esc to see whether `]` follows, and lets
  Esc and a following key through in order.
- **The same split** in the other two readers of raw keys, the `telchar
  configure` dashboard and `telchar headless`, so Esc then Ctrl+C behaves
  the same there. One shared function, in `tui/keymap.rs`.
- **Unix only.** On Windows the console reports real modifiers and AltGr
  arrives as Ctrl+Alt, so splitting there would break typing. (CI and
  releases are Unix only today; this keeps a later Windows build honest.)
- **Only while the kitty keyboard protocol is off,** which is always
  today. If Telchar ever turns it on, a real Ctrl+Alt+letter arrives as
  its own `CSI u` sequence and the split must not apply.

What stays as it is, on purpose:

- **Esc then a printable key** in one read is still Alt+key. Keeping
  Alt+letter (the word keys) means this can't change. People rarely hit
  it typing; the bytes coalesce mostly in tests, over slow links and in
  pastes. Esc then Enter (Alt+Enter, a newline) and Esc then Backspace
  (word delete) are the same.
- **Esc twice** in one read is still one Esc (crossterm's `ESC ESC`).
- In tmux, `escape-time` does its own merging; Telchar's own tmux sets it
  to 0 (`host.rs`), and whatever tmux merges reaches Telchar as the same
  bytes, which the split then reads as two keys.

## The keys

Every default Ctrl+Alt key in `tui/keymap.rs`, and what happens to it.
The new defaults go in `TELCHAR_DEFAULTS` (where Telchar's defaults differ
from OpenCode's); `DEFINITIONS` keeps OpenCode's, and its comment says why
these differ.

| Command | Old key | New key | Why |
|---|---|---|---|
| `session.page.up` | `ctrl+alt+b` | removed, **pgup** still does it (and keypad PgUp, the wheel) | `ESC 0x02` is Esc, Ctrl+B. |
| `session.page.down` | `ctrl+alt+f` | removed, **pgdn** still does it | `ESC 0x06`. |
| `session.half.page.up` | `ctrl+alt+u` | **none**; PgUp and the wheel cover it | `ESC 0x15`. Bindable in `tui.keybinds`, like `session.message.next`. |
| `session.half.page.down` | `ctrl+alt+d` | **none**; PgDn and the wheel cover it | `ESC 0x04`, the very byte pair in #196. |
| `session.line.up` | `ctrl+alt+y` | **ctrl+alt+↑** | `ESC [ 1 ; 7 A`, sent distinctly; free once the which-key scroll commands drop it. The others are taken: Ctrl+↑/↓ is Mission Control on macOS, Shift+↑/↓ selects in the prompt, Alt+↑/↓ switch tabs, Alt+Shift+↑/↓ go to unread tabs. |
| `session.line.down` | `ctrl+alt+e` | **ctrl+alt+↓** | `ESC [ 1 ; 7 B`. Some Linux desktops switch workspaces with Ctrl+Alt+↑/↓ and never pass it on; the docs say so, and how to rebind. |
| `session.last` | `ctrl+alt+g` | removed, **end** and **ctrl+end** still do it (and keypad End) | `ESC 0x07`. The status bar's "scrolled N lines (end to follow)" already shows End, its shortest key. |
| `which-key.toggle` | `ctrl+alt+k` | **none** | Telchar has no which-key panel, so none of these commands runs; OpenCode's ids are kept so a shared config loads. |
| `which-key.layout.toggle` | `ctrl+alt+shift+k` | **none** | Shift is lost: terminals send the same `ESC 0x0B` as Ctrl+Alt+K. |
| `which-key.pending.toggle` | `ctrl+alt+shift+p` | **none** | `ESC 0x10`, as Ctrl+Alt+P. |
| `which-key.group.previous` | `ctrl+alt+left,ctrl+alt+[` | `ctrl+alt+left` | Ctrl+[ is `ESC`, so terminals send `ESC ESC`: it never worked. |
| `which-key.group.next` | `ctrl+alt+right,ctrl+alt+]` | `ctrl+alt+right` | `ESC 0x1D` reads as Ctrl+Alt+5: it never matched. |
| `which-key.scroll.up` | `ctrl+alt+up,ctrl+alt+p` | **none** | `ESC 0x10`; Ctrl+Alt+↑ now scrolls the transcript a line, and this command never runs. |
| `which-key.scroll.down` | `ctrl+alt+down,ctrl+alt+n` | **none** | `ESC 0x0E`; Ctrl+Alt+↓ as above. |
| `which-key.page.up/down`, `.home`, `.end` | `ctrl+alt+pageup` etc. | unchanged | `ESC [` sequences, and no other default uses them. |

No other default has Ctrl+Alt. Outside the keymap, `app.rs`, `replies.rs`,
`login_view.rs` and `form.rs` match Ctrl or Alt only to stop a modified key
being typed as a character; after the split they never see Ctrl+Alt with
a character, and nothing in them changes. `session.verbosity.cycle` and
`session.toggle.exploration_grouping` have no default; only tests bind
them to Ctrl+Alt keys.

Why removal costs little: macOS Terminal.app and iTerm2 don't send Option
as Meta by default, so there these keys only ever worked for people who
had changed that setting; Linux keyboards have PgUp, PgDn and End. To
check while building: whether Terminal.app keeps PgUp/PgDn/End for its own
scrollback unless Shift is held, and if so, say so in the docs.

## A configured Ctrl+Alt key

`tui.keybinds` can name one: `"session.half.page.up": "ctrl+alt+u"`, a key
object `{"name": "u", "ctrl": true, "meta": true}`, or one alternative of
several. Today it works, when the key is typed slowly enough. After this:

- **Which keys:** a stroke with both Ctrl and Alt whose key is a single
  character or space (Shift or not). Named keys (arrows, PgUp/PgDn, Home,
  End, Delete, Insert, F-keys) are fine.
- **Ignored, with a warning** among the other keybinds warnings (shown
  once at start): `keybinds: session.half.page.up: ctrl+alt+u is ignored:
  terminals send it as esc, then ctrl+u (D107); bind another key`.
  The ending names what the command has now: "pgup still does it" for a
  removed key, "its key is now ctrl+alt+↑" for a moved one, "bind another
  key" for a command with no default key.
- **The command's other alternatives stay.** If none is left, it falls
  back to its default keys (decided 2026-12-05), as a binding that
  doesn't parse does today; for the half-page commands that's none.
- **Only for commands Telchar runs** (those in `scope::ALL`), as conflicts
  are: a shared OpenCode config naming `which-key.toggle` loads quietly.
- **The same check in `telchar debug config`,** if it lists keybinds
  warnings.

## What changes

Code (at build time, not in this pull request): the split function and its
three call sites; the check in `Keymap::new`; the new `TELCHAR_DEFAULTS`
entries and the comment above them.

Docs:

- `docs/interactive-ui.md`, "Everything else": **pgup/pgdn** scroll a
  page; **ctrl+alt+↑/↓** a line, with a note that some Linux desktops
  take it for switching workspaces and that `session.line.up/down` can be
  rebound; **end**, **ctrl+end** follow the bottom again. Half-page
  scrolling (`session.half.page.up/down`) joins the commands named below
  the table as having no key by default.
- `docs/interactive-ui.md`, "Key bindings": a sentence that Ctrl+Alt with
  a letter or symbol can't be bound (terminals send it as Esc then the
  Ctrl key), while Ctrl+Alt with arrows, PgUp/PgDn, Home and End can.
- The help (`HELP_KEYS`) and the palette build from the keymap and follow
  without changes.

A changelog fragment, `changes/esc-keys.md`, written when it's built,
linking D107: Esc then a Ctrl key is two keys; the Ctrl+Alt keys that
went, the ones that moved, and the warning for a configured one.

## Tests

- **Regression (#196):** an end-to-end test writes `ESC 0x04` in one write
  after closing a viewer, and the UI closes the viewer and quits. The
  D106 tests' workarounds go: the 300 ms sleep after Esc and closing with
  `q` instead of Esc.
- **The split,** unit tests: every control byte after Esc (`0x00`,
  `0x01`–`0x1A`, `0x1C`–`0x1F`) as crossterm reports it becomes Esc then
  the Ctrl key; a release is dropped; Alt+letter, Alt+Shift+letter,
  Alt+Enter, Alt+Tab, Alt+Backspace, Ctrl+letter, plain Esc and
  Ctrl+Alt+arrow, PgUp, Home and End pass unchanged.
- **Through crossterm's real parser,** in a PTY: `ESC 0x04`, `ESC 0x15`
  and `ESC NUL` in one write arrive as two keys; `ESC b`, `ESC CR` and
  `ESC 0x7F` arrive as Alt+B, Alt+Enter and Alt+Backspace; `ESC [ 1 ; 7 A`
  and `ESC [ 5 ; 7 ~` as Ctrl+Alt+↑ and Ctrl+Alt+PgUp.
- **With the reply filter:** Esc then Ctrl+G (`ESC BEL`) is Esc and then
  Ctrl+G, not the end of a reply; colour replies split across reads are
  still dropped.
- **Defaults:** no default of a command Telchar runs has a Ctrl+Alt
  character key (a test over `scope::ALL`); the new keys run their
  commands; the new defaults add no conflict in any scope.
- **Config:** `session.line.up: ctrl+alt+y` alone warns naming
  ctrl+alt+↑ and falls back to it; `session.half.page.up: ctrl+alt+u`
  alone warns "bind another key" and leaves it unbound;
  `session.page.up: pgup,ctrl+alt+b` keeps only `pgup`; a key object with
  `meta` warns the same; `ctrl+alt+up` and `ctrl+alt+pageup` don't warn;
  `which-key.toggle: ctrl+alt+k` doesn't warn; the existing tests that
  bind `ctrl+alt+v`, `ctrl+alt+g` and `ctrl+alt+t` move to keys that work.
- **Bounded property and stress:** random key streams with Esc and
  control bytes mixed in, at any speed and split anywhere between reads:
  nothing is lost or reordered, and every Esc + control byte comes out as
  two keys.

## Decided (2026-12-05)

The maintainer's answers to the questions this design first raised:

- **Line scrolling:** Ctrl+Alt+↑/↓, sent distinctly; the docs note the
  Linux workspace-switch caveat.
- **Half-page scrolling:** unbound by default; PgUp/PgDn and the wheel
  cover it, and a user can bind it.
- **The which-key keys:** the Ctrl+Alt letter and punctuation keys go, and
  so do the scroll commands' Ctrl+Alt+↑/↓, so they don't clash with line
  scrolling (those commands never run in Telchar). The Page/Home/End keys
  stay, as they clash with nothing.
- **Release:** this lands before 1.0 is tagged, and 1.0 is cut from main
  whenever the maintainer is ready, so there's no 2.0 concern under D104.
- **A configured key with nothing left:** the command falls back to its
  default.
