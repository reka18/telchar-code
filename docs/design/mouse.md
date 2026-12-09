# Design: the mouse in the terminal UI

Status: **approved** ([D22](../../DECISIONLOG.md#d22)); decisions made by
Ray on 2026-11-29 (below). **Phase 1 is built** (reporting and the wheel:
`tui.mouse`, `tui.hover`, `/mouse`, `tui.mouse.toggle`, the first-start
note, `term::Modes` on every path and the panic hook); phases 2 to 6 are
not. The terminal table below is not yet checked by hand.

## Why

Ray, 2026-11-27: "My mouse can select text and I can press buttons in the
terminal to expand content." Today Telchar never turns on mouse
reporting, so the terminal selects natively but nothing in the UI can be
clicked, and the wheel sends arrow keys in most terminals (which step
through the prompt history).

The 2026-11-20 rule ("the mouse only copies and pastes") was there because
an app that takes the mouse breaks the terminal's own selection. This
design answers that by drawing the selection inside Telchar and copying
it itself. Every key stays: the mouse adds a way in.

## What the code does today

- `ratatui::init()` enters the alternate screen; `tui/mod.rs` adds
  bracketed paste and focus events, and turns them off again around
  `$EDITOR`, Ctrl+Z, hand-offs, relaunches and exit (five places).
- The input thread (`spawn_input`) drops `Event::Mouse`.
- `view::draw_main` lays the screen out as header, transcript, input and
  status rows (plus the tab strip, the docked diff viewer, popups, dialogs
  and toasts). The transcript is `layout_tail`'s `Vec<Line>`, cut to the
  rows in view by `app.scroll` (rows up from the bottom). Nothing records
  which content a screen row came from, except `group_rows` and
  `message_marks`, which re-run the layout.
- Copying goes through `app.clipboard` and `term::copy` (OSC 52), wrapped
  in tmux's DCS passthrough when `TMUX` is set.

## Turning it on and off

- **`tui.mouse`** (default `true`): `false` never turns on reporting, and
  everything works as it does today. Starting with the mouse on shows no
  note (the maintainer, 2026-12-08: "too many popups harm the UX");
  `/help` lists `/mouse`.
- **`/mouse`** turns reporting off or on for this run, with a toast. It's
  also the keymap command `tui.mouse.toggle`, with **no default key**
  (Ctrl+X m stays the model picker); bind one in `tui.keybinds` if you
  want it.
- **The modes:** Telchar writes its own sequences, not crossterm's
  `EnableMouseCapture`, which also asks for the old urxvt encoding
  (`?1015`):
  - `?1000h ?1002h ?1006h`: clicks, drags and the wheel, SGR-encoded (so
    columns past 223 work);
  - plus `?1003h` (all motion) while hover is on, which is the default.
- **One place turns the modes on and off** (`term::Modes`), used by every
  path that now toggles bracketed paste: `$EDITOR`, Ctrl+Z, hand-off,
  relaunch, exit, and a panic hook, so a crash doesn't leave the terminal
  printing escape codes on every move. The pairing dialog (`/mobile`)
  turns them off while it runs, since P1 says the mouse is never captured
  there.
- **Shift-drag** (Option-drag in iTerm2, see the table) still selects
  natively in most terminals, without turning anything off.

## What a click does

A click acts on release, and only when the release lands on the same
target as the press. A press that moves off its target before release
becomes a selection (below), so dragging across a group line never toggles
it. Targets are known by key (a group's key, a tab's session id, a
dialog's prompt id and option, a link's text and place), never by screen
row, so output streaming in between can't move a click onto something
else.

| Where | Click does | Keys today |
|---|---|---|
| A tool group's line | Opens or closes that group | Ctrl+X ↑, then Enter / ← |
| `… N more lines (ctrl+o to expand)` under a call | Opens that call's output or diff in full (up to the 400 rows an open call shows) | Ctrl+O (all at once) |
| A session link in the transcript (`@Fix the build (ses_…)`) | Opens that session in a tab | none: today the id stays in view to resume it |
| A URL or file path in the transcript | Opens it, under the rules in [Links](#links) | none |
| A tab in the tab strip | Switches to it | Alt+↑/↓, Ctrl+X 1…0 |
| The agent or model in the header | Opens the agent or model picker | Ctrl+X a / Ctrl+X m |
| A row in a picker, the open menu, the panel, the MCP list | Picks it, as Enter does | ↑/↓, Enter |
| Outside a picker, menu, help or panel | Closes it, as Esc does | Esc |
| A permission or question dialog's option, "always" included | Answers with it, under the [guard](#prompts-answered-by-click) | y / a / n, numbers, Enter |
| Outside a permission or question dialog | Nothing | |
| The prompt | Places the cursor | |
| A toast | Dismisses it | |

- Per-call output expansion is new: today only Ctrl+O expands output, for
  every call at once. A click opens one call; Ctrl+O still toggles all.
- Right-click and middle-click do nothing. On Linux, Shift+middle-click
  still pastes the primary selection natively in most terminals.

## Links

URLs and file paths in the transcript are clickable. They are found in the
text as drawn (after `display_safe`), so what you see is exactly what
opens: Telchar never draws a link whose target differs from its text.

- **What counts:**
  - **URLs:** `http://` and `https://` only, with a host, parsed with a
    real URL parser. Trailing punctuation (`.`, `,`, `)` without a
    matching `(`) isn't part of it. Every other scheme (`javascript:`,
    `data:`, `file:`, `ftp:`, `mailto:`, custom app schemes) is plain
    text.
  - **File paths:** a run of path characters that contains a `/` or names
    a file in the session's folder, with an optional `:line` or
    `:line:col` (dropped before opening). Relative paths resolve against
    the session's folder; `~/` against your home. It must exist when you
    click, checked then, not when drawn.
- **What never opens,** because opening it would run a program:
  - a file with an execute bit;
  - an application or launcher: `.app`, `.command`, `.tool`, `.terminal`,
    `.workflow`, `.action`, `.pkg`, `.mpkg`, `.dmg`, `.desktop`,
    `.AppImage`, `.jar`, `.sh`, `.bat`, `.exe`, and any directory that is
    a macOS bundle;
  - anything that resolves (through symlinks) to one of these.

  Clicking one copies its path instead, with a toast: "Not opened: this
  could run a program. Copied the path."
- **Hover shows the target** in the status line, before you click:
  `Open https://example.com/docs`, `Open ~/proj/src/main.rs` (the
  resolved path), or `Copy …` where a click would copy instead. The link
  is underlined while hovered.
- **Opening locally:** `open` on macOS, `xdg-open` on Linux, started
  directly with the one argument (never through a shell), stdin and output
  to null, not waited on. URLs start with `http`, and paths are made
  absolute, so the argument can never be read as an option.
- **Over SSH** (`SSH_CONNECTION` or `SSH_TTY` set), a click **copies** the
  link (through OSC 52) and says so: "Copied https://…: Telchar runs on
  another machine, so links don't open from here." Not OSC 8, because:
  - a file path names a file on the remote machine, so an OSC 8 `file://`
    link would open the wrong file, or nothing, on yours;
  - whether a terminal still handles its own Cmd/Ctrl+click on an OSC 8
    link while the app has the mouse varies by terminal, so the click
    would sometimes do nothing;
  - copying works everywhere OSC 52 does, and where it doesn't, the toast
    shows the link to select natively with Shift-drag.
- **The guard:** a link opens only when it was at that place on screen
  for at least 300 ms before the press, and is still there at the
  release. A link that streamed in under the pointer, or moved there, is
  not opened by a click already in progress.
- **Double-clicks:** a link opens once the 500 ms double-click window has
  passed with no second press. A second press cancels the open and
  selects the word, so double-clicking a URL selects it without opening
  it. A drag across a link never opens it.
- Opening a link has no key yet: select and copy it to use it from the
  keyboard.

## Hover

- Hover is on by default. The target under the pointer is tinted (the
  theme's selection background, or reverse video with `NO_COLOR`), so you
  can see what a click would do, and a link's target shows in the status
  line. Hover only shows; it never moves a picker's or the transcript
  cursor's selection.
- Motion arrives fast. The event loop already drains its queue before each
  frame, so many moves cost one frame, and a frame is drawn only when the
  hovered target changes.
- **`tui.hover: false`** turns only hover off: Telchar then asks for
  clicks and drags (`?1002`), not every move, which helps over slow SSH
  links.

## The wheel

- Three rows a notch, over whatever is under the pointer:
  - the transcript;
  - the prompt, when it holds more than its 8 rows (otherwise the
    transcript);
  - a dialog's scrolling text (a long permission request, the help, a
    background command's output), a picker's list, the diff viewer's
    pane.
- The wheel never answers anything, and it scrolls the transcript behind a
  permission or question dialog when the pointer is outside the dialog.
- The tab strip ignores it.

## Selecting and copying

### Selecting

| Gesture | Selects |
|---|---|
| Drag | From the press to the pointer, by character |
| Double-click | A word: a run of characters that aren't spaces or `()[]{}<>"'`,;`, so paths and URLs come whole |
| Triple-click | The whole logical line (every row a long line wrapped onto) |
| Shift-click | Extends the selection to there (where the terminal passes Shift-click on) |

- Double and triple clicks are presses on the same cell within 500 ms of
  each other.
- **Selecting never touches the clipboard.** It only highlights, in the
  theme's selection colours (reverse video with `NO_COLOR`), as the
  prompt's keyboard selection is. Copying takes a key (below).
- **Across scrolling:** dragging onto the transcript's top or bottom row
  scrolls one row every 50 ms while held there, and the selection follows.
  The wheel scrolls during a drag too.
- **Anchored to content, not the screen:** a selection's ends are a row
  and column within an entry's (or a group's) laid-out rows, so it stays on
  the same text while output streams in below. While a selection exists,
  the view stays on that text instead of drifting as new rows arrive.
- **Dropped** by Esc, a click elsewhere, typing in the prompt, a resize,
  or opening or closing a group above it.
- **In the prompt:** a drag selects in the prompt itself (the editor's
  existing selection), so typing replaces it, as with Shift+arrows.
- A selection stays within one area: a drag that starts in the transcript
  doesn't run into the prompt.
- **Every row of text is selectable** ([D115](../decisions/d115.md); the
  maintainer, 2026-12-09, after a drag over the "installed twice" notice
  copied nothing): notices and
  the welcome line are transcript rows; the tab strip, the header and the
  status line are each a band of screen rows, selected by cell from the
  frame as drawn, and a selection that starts in one stays in it.
- **A drag with no press before it** starts a selection where it first
  moved: a terminal may keep the click that brings its window to the
  front and pass on only the drag. A drag whose press landed in the
  prompt or a dialog selects nothing, and a press-less drag counts toward
  no double click. A band selection is dropped when its band moves.

### What text is copied

What you see, minus the UI's own furniture:
- **Soft wraps are joined** (a wrapped line copies as one line), and the
  indent added to continuation rows is left out. Real line breaks stay.
  Built for prompts, notices and errors: a soft-wrapped row carries an
  empty, hidden mark span (`select::soft`) saying how many spaces the
  wrap dropped, so the copy puts them back. Model text, rendered by the
  Markdown renderer, still copies row by row.
  Trailing spaces are trimmed.
- **Left out:** the left margin and the transcript cursor's `▌`, tool
  glyphs and `✓`/`✗`, borders of the prompt and dialogs, quote bars, a
  diff's line numbers and `+`/`−` column, and `… N more lines` hint rows.
- **Code blocks aren't wrapped** (the renderer cuts them at the edge), so a
  selected code line copies whole, not just the part on screen.
- **Kept:** list bullets and numbers, and table rules (they carry the
  table's shape).
- **A collapsed group copies its summary line.** Open it first to copy its
  calls and output.
- **Model text copies as rendered,** not as Markdown source.
- **Wide characters** (CJK, emoji) are selected whole: an end on a wide
  character's second column snaps to its start.
- Control characters never reach the clipboard: the text copied is the
  already-sanitised display text (`display_safe`).

This needs each laid-out row to say where it came from. `layout_tail`
returns, beside each `Line`, a small row record: its entry or group, its
row within it, whether it continues the row above (a soft wrap), which
columns are furniture, the whole text of a row cut at the edge, its links,
and its click target if any. Line builders that don't say otherwise get
"all text, a hard break, no target", so the change can land builder by
builder. Copying a selection that's partly scrolled out lays out only the
entries between its ends.

### When it copies: only on a key

Ctrl+C decides in this order, first match wins:
1. **A permission or question dialog has the keys:** Ctrl+C means what it
   means there today (a question form clears the typed answer first).
2. **A transcript selection is showing:** Ctrl+C copies it, with a toast
   ("Copied 3 lines"), and the selection stays.
3. **The prompt has a selection:** Ctrl+C copies it, as today.
4. **Otherwise,** as today: it clears the prompt when it has text
   (`prompt.clear`), and exits when it's empty (`app.exit`).

So Ctrl+C never quits or clears while something is selected; Esc drops
the selection first. Super+C copies too where the terminal passes it on.
Cmd+C usually doesn't reach Telchar on macOS: the terminal takes it and
copies its own (empty) native selection.

### How it copies

| Where Telchar runs | How |
|---|---|
| Locally, macOS | `pbcopy`, and OSC 52 |
| Locally, Linux | `wl-copy` with `WAYLAND_DISPLAY`, else `xclip -selection clipboard` or `xsel -b` with `DISPLAY`, and OSC 52 |
| Over SSH (`SSH_CONNECTION` or `SSH_TTY` set) | OSC 52 only: a helper would copy to the remote machine's clipboard, or hang with no display |
| In tmux | `tmux load-buffer -w -`, which puts the text in tmux's buffer and sends it on to the outer terminal. Wrapping OSC 52 in tmux's passthrough (what the code does today) is dropped by tmux 3.3 and later unless `allow-passthrough` is on, and plain OSC 52 is dropped under tmux's default `set-clipboard external` |
| In GNU screen (`STY` set) | OSC 52 inside screen's DCS passthrough, in chunks under its string limit |

- Helpers run with a 2-second timeout, text on stdin, never through a
  shell.
- **Size:** at most 1 MiB of text through OSC 52 (some terminals drop
  larger ones silently). A larger selection goes through a local helper
  only; over SSH it isn't copied, and the toast says so and points to
  `/export`.
- OSC 52 has no reply, so Telchar can't know a terminal ignored it. Where
  it's known not to work (below) and no helper is available, the toast
  says so instead of "Copied", and names the native-selection key.
- Ctrl+C in the prompt, `session.copy.id` and links copied over SSH use
  the same path.

## Prompts answered by click

The remote design's rule ([remote.md, "Prompts answered in two
places"](remote.md#prompts-answered-in-two-places), S10) covers clicks the
same way as keys, and applies always, whether or not a phone is paired.
Every option is clickable, "always allow" included. A click answers a
permission or question prompt only when:
1. the press and the release land on the same option of the same prompt
   (by its id);
2. the press came at least 300 ms after that prompt appeared, was replaced
   (a phone answered the one before, say) or moved on screen (a resize or
   relayout puts different options under the pointer);
3. that prompt is still the one on screen at the release.

Otherwise the click does nothing, not even moving the highlight. The wheel
and hover never answer. One guard (`PromptGuard`: prompt id, shown-at
time) serves keys and clicks, with a clock the tests control, so a key
typed for one prompt never answers the next either. Links use the same
clock for their own 300 ms rule.

## Terminals

What's known now. Each row is checked by hand during phase 1, and this
table moves to the user docs with what was found.

| Terminal | Mouse reporting | OSC 52 copy | Native selection while captured |
|---|---|---|---|
| Terminal.app | Yes | No: local `pbcopy` only, nothing over SSH | Fn-drag; ⌘R toggles reporting (to confirm) |
| iTerm2 | Yes | Only with "Applications in terminal may access clipboard" on | Option-drag |
| kitty | Yes | Yes | Shift-drag |
| WezTerm | Yes | Yes | Shift-drag |
| Alacritty | Yes | Yes (copy only, the default) | Shift-drag |
| Ghostty | Yes | Yes | Shift-drag |
| VS Code | Yes | Depends on version and settings (to confirm) | Option-drag on macOS with `terminal.integrated.macOptionClickForcesSelection`, Shift elsewhere |
| GNOME Terminal and other VTE | Yes | No: local helper only | Shift-drag |
| Windows Terminal, over SSH | Yes | Yes | Shift-drag |
| tmux | Only with `set -g mouse on`; otherwise Telchar gets no mouse and behaves as today | Through `load-buffer -w` | Shift-drag reaches the outer terminal |
| GNU screen | Only with `mousetrack on` | Through passthrough, chunked | the outer terminal's key |

- A terminal that sends no mouse events leaves Telchar as it is today.
- `?1006` (SGR) is required; a terminal that only knows the old X10
  encoding gets no clicks past column 223. crossterm parses both.

## Accessibility

- Everything a click does has a key, and the keys don't change, except
  opening a link (see [Links](#links)).
- Hover, selection and the transcript cursor don't rely on colour alone:
  `NO_COLOR` and the light themes use reverse video.
- Nothing animates for the mouse.
- `tui.mouse: false`, `/mouse` or a key bound to `tui.mouse.toggle` gives back the
  terminal's own selection, for anyone whose tools (a screen reader's
  review cursor, a magnifier's tracking, dictation's clicking) expect it.

## Elsewhere

- **`telchar run`, ACP, `serve`, the remote protocol:** unchanged.
- **Slim mode** ([D23](../../DECISIONLOG.md#d23)), when it's built, follows
  the same rules.
- **Docs that change with phase 1:** `interactive-ui.md` (its "the mouse has
  no effect" paragraph and the tool groups' "no mouse" note),
  `configuration.md` (`tui.mouse`, `tui.hover`), `tool-groups.md` ("Keys
  (no mouse)"), and `troubleshooting.md` (`reset` after Telchar was
  killed with the mouse on).

## Tests

- **Modes:** the e2e UI test (`tests/e2e/tui.rs`, `script(1)` and a
  `vt100` screen) checks the screen's mouse mode and encoding:
  - on at start with `?1003`; `?1002` only with `tui.hover: false`;
  - off with `tui.mouse: false`, after `/mouse` and a bound `tui.mouse.toggle`, while
    `$EDITOR` runs (an `EDITOR` script that waits for a file), after exit,
    and after a panic;
  - off during the pairing dialog;
  - the first-start toast shows once, and not again after a restart.
- **Hit-testing** (unit, ratatui's `TestBackend`): draw a screen, then
  ask what's at each cell:
  - every target in the table, with tabs on and off, vertical tabs, the
    docked diff viewer, a dialog over the transcript, a popup;
  - a bounded property test over random layouts and sizes: every cell has
    at most one target, every target is inside the frame, coordinates
    outside the frame (huge, zero) give none and never panic.
- **Clicks:**
  - press and release on the same target acts; a release elsewhere
    doesn't; a drag from a group line selects without toggling;
  - streaming output between press and release doesn't change the target;
  - a click outside a permission dialog does nothing;
  - right-click and middle-click do nothing anywhere;
  - a paste containing mouse escape sequences is text, never a click
    (bracketed paste).
- **The prompt guard** (unit, injected clock):
  - a click 299 ms after a prompt appears is ignored, 300 ms acts, for
    every option including "always";
  - a press before the prompt, released on it, is ignored;
  - the prompt replaced, or moved by a resize, between press and release:
    ignored;
  - keys and clicks share the guard, with and without a paired phone;
  - a bounded stress loop of random interleavings (prompts appearing and
    being replaced, presses, releases, keys) asserting that no prompt is
    ever answered except by a press made on it at least 300 ms after it
    was shown.
- **Links** (unit, with a temp folder and injected clock):
  - URL finding: `http` and `https` found; `javascript:`, `data:`,
    `file:`, `ftp:`, `mailto:` and custom schemes never are, in any case
    mix; trailing punctuation and unbalanced brackets cut off; IDN hosts;
    a URL with no host; one thousands of characters long; control and
    invisible characters (already stripped by `display_safe`) can't hide
    a different target;
  - a bounded property test over random text: every link found is
    exactly a substring of the drawn row, and its scheme is `http` or
    `https`;
  - paths: relative, `~/`, absolute, with `:line:col`; missing at click
    time (copied, not opened); a symlink to an executable or bundle;
    an executable file; each refused extension; a directory; a path with
    spaces, quotes, `$(…)` or a leading `-`;
  - the guard: a link that appeared 299 ms before the press, moved
    between press and release, or changed text, doesn't open; 300 ms
    does;
  - a double-click on a link selects it and opens nothing; a single click
    opens after the 500 ms window; a drag across it opens nothing;
  - hover shows the resolved target, and `Copy …` where a click copies.
- **Opening** (e2e, temp `PATH` with fake `open` and `xdg-open` that
  record their arguments):
  - exactly one argument, passed literally (a path with `;` or `$(…)` runs
    nothing);
  - `SSH_CONNECTION` or `SSH_TTY` set: the opener never runs, the OSC 52
    in the raw output decodes to the link, and the toast says why;
  - a refused file is copied, never opened.
- **Selection extraction** (unit, on laid-out rows):
  - soft wraps joined, hard breaks kept, continuation indents and
    trailing spaces dropped;
  - each kind of furniture left out; bullets and table rules kept;
  - a collapsed group copies its summary; an open one its calls;
  - wide characters, combining marks, tabs and right-to-left text;
  - double-click word edges, triple-click across a wrapped line;
  - ends given in either order; an empty selection copies nothing;
  - a bounded property test: selecting all of a random transcript copies
    exactly its plain text, and no copy contains a control character
    other than newline and tab.
- **Selection over time:** anchored while output streams; dropped on
  resize and on a group toggled above; autoscroll at the edges steps
  once per tick of the test clock.
- **Copying only on a key:**
  - a drag, double or triple click writes nothing (no OSC 52 in the raw
    output, no helper run);
  - Ctrl+C in each case of the order above: a dialog's meaning wins; a
    transcript selection copies and stays; a prompt selection copies; with
    nothing selected it clears a prompt with text and exits on an empty
    one; it never exits or clears while something is selected.
- **Copying** (e2e, temp `PATH` with fake `pbcopy`, `wl-copy`, `xclip`
  and `tmux` that record their stdin and arguments):
  - local: the helper gets the text, and the OSC 52 in the raw output
    decodes to it;
  - `SSH_CONNECTION` set: no helper runs;
  - `TMUX` set: `load-buffer -w -` gets it; `STY` set: chunked
    passthrough;
  - a helper that hangs is cut off at its timeout, and the UI keeps
    drawing;
  - over the size limit: no OSC 52, the toast says why.
- **Wheel:** over the transcript, the prompt (short and long), each
  scrolling dialog and picker; never answers a dialog.
- **Render snapshots:** selection, hover and a hovered link in dark, light
  and `NO_COLOR`.

## Phases

Each is one pull request, and the UI works fully at each step.

1. **Reporting and the wheel.** `tui.mouse`, `tui.hover`, `/mouse` and
   `tui.mouse.toggle` (unbound), the first-start toast, `term::Modes` on every path and
   the panic hook, mouse events through the input thread, wheel scrolling
   everywhere above, and the docs. Checking the terminal table by hand.
2. **Clicks and hover.** The hit map recorded while drawing, every target
   in the table except links and dialog options, per-call output
   expansion, and hover.
3. **Selection and copy.** Row records from the layout, drag, double and
   triple click, autoscroll, the prompt's mouse selection, Ctrl+C's order,
   and the copy path (helpers, tmux, screen, size limit, toasts).
4. **Prompts by click.** The shared prompt guard, for keys and clicks,
   always on, and clickable permission and question options.
5. **Links.** Finding URLs and paths in row records, the refusals, the
   opener, copying over SSH, hover targets and the link guard.
6. **The diff viewer.** Clicking a file in its tree, wheel in its panes,
   selecting and copying code from it.

## Decisions (2026-11-29)

Ray's answers to the open questions:

1. **`tui.mouse` defaults on,** with a one-time toast naming the ways out.
2. **Hover is on by default;** `tui.hover: false` turns just it off.
3. **Copy what's shown:** a collapsed group copies its summary, and model
   text copies as rendered.
4. **Copy only on a key, never on release.** Selecting never touches the
   clipboard. Ctrl+C copies while a selection shows and keeps its other
   meanings otherwise, in the order under [When it
   copies](#when-it-copies-only-on-a-key).
5. **URLs and file paths are clickable,** under the rules in
   [Links](#links): only `http(s)` and existing paths, nothing that runs a
   program, the target shown on hover, the platform opener locally, a copy
   over SSH, and the 300 ms rule for links that just appeared.
6. **Middle-click does nothing.**
7. **Every permission option is clickable,** "always" included, under the
   guard.
8. **The 300 ms prompt guard applies always,** to keys and clicks, phone
   or not.
9. **`tui.mouse.toggle` has no default key.** Ctrl+X m stays the model
   picker (`model.list`). The mouse is switched with `/mouse`, or with a
   key you bind to the command.
