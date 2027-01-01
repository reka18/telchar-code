# The interactive UI

Run `telchar` in a project to open the terminal UI.

```sh
telchar                          # new session
telchar -c                       # continue the latest session in this folder
telchar -s ses_01J...            # continue a specific session
telchar --prompt "fix the failing test"   # send a first message right away
telchar -m ollama/qwen3-coder --agent plan
telchar -w                       # work in a new git worktree (see sessions.md)
telchar --auto                   # approve every request no rule denies
```

See [CLI](cli.md#telchar) for every flag.

## The screen

- **Transcript.** Replies render as Markdown: headings, bold and italic,
  inline code, links, lists and task lists, quotes, tables, and fenced code
  blocks with syntax highlighting. `edit` and `write` calls show a colored
  diff. Long tool output is collapsed to a few lines. A running shell
  command shows the last lines it printed (marked `│`) until its result
  replaces them. Images and files a tool returned, and images a model
  generates (Gemini image models), are listed by type and size (`▣`).
  Each item of the session's [artifacts](#artifacts) is a card where it
  was made (`◆ Release notes  markdown · v3 · 18.2 KB · a_q3x9abcd`), with
  when it goes under it.
  A `subagent` call's row follows its subagent
  (`│ General Subagent — <description>`): while it runs, its latest three
  tool calls and a status line (`running · shell · 4 tool calls`); once it
  ends, `✓` (or `✗`, `■` when interrupted) and how it ended. **ctrl+o**
  shows its latest 20 calls and the text it wrote last. A permission prompt
  from a subagent says which one asks (`asked by the general subagent ·
  <description>`).
- **Groups.** Tool calls and thoughts are grouped by the
  [verbosity](#verbosity) level. At `low`, the default, each run of tool
  calls between two replies is a [tool group](#tool-groups): one line that
  says what the calls did (`▞ Ran 2 commands, read a file, edited 3 files
  ›`), with a glyph that moves while they run. A run of thoughts with no
  call in it is one row that counts them (`+ 2 thoughts`). At `medium` and `high`, calls stand
  alone except adjacent reads and searches (`→ Explored: 2 reads, 1
  search`, `✱ Exploring` while they run), which `high` shows open. While
  reasoning is hidden, adjacent thoughts are one row (`+ Thought: <title>
  · 2 steps`, `Thinking` while they stream). A running command's latest
  output and a running subagent's row stay in view below their collapsed
  group, then fold into it. **ctrl+o** opens every group (and shows tool
  output in full), and closes them again. Questions are never grouped.
- **Turn footers.** After each turn, a footer: the agent, the
  model, how long the turn took and its throughput (`Build · openai/gpt-5
  · 12.3s · 48.2 tok/s`). The throughput counts output and reasoning
  tokens over the time the model spent streaming them, so tool time and
  the wait for the first token are left out; `tui.session.tps: false`
  hides it.
  With `tui.debug.turn_tokens`, a `Tokens` row follows it (`+ Tokens: 2
  steps · latest: 1,234 new · 5,000 cached · 6,234 total`), flagging
  likely cache busts: a step that read fewer cached tokens than the one
  before it on the same model (OpenAI's one- to two-bucket moves aside).
  **ctrl+o** opens the per-step table.
- **Tabs.** The open [session tabs](#session-tabs) along the top: each
  one's title, its status, and `+ New session` for a new one.
- **Header.** The agent, model, [permission mode](#permission-modes)
  (`⏸ build mode on (shift+tab to cycle)`), and title.
- **Status line.** First what runs beside
  the turn (`1 subagent · 2 shells`: a running subagent and the
  [background commands](#background-commands)), then context in use (the last call's tokens, and the share of
  the model's `limit.context` when it is configured), the session's cost when
  the model has a `cost`, and token totals. The input box's title names
  the agent and the keys for agents and the command palette.

## Keys

These are the defaults (a few are Telchar's own, noted below); every one
can be changed (see [key
bindings](#key-bindings)), and `/help` lists the bindings in effect.

### Editing the prompt

| Key | Action |
|---|---|
| **enter** | Send. |
| **shift+enter**, **ctrl+enter**, **alt+enter**, **ctrl+j** | New line. |
| **←/→**, **ctrl+b/f** | Move by character. |
| **alt+←/→**, **ctrl+←/→**, **alt+b/f** | Move by word. |
| **ctrl+a/e**, **alt+a/e** | Start or end of the line. |
| **↑/↓** | Move between lines; at the first or last line, step through earlier messages. |
| **backspace**, **delete**, **ctrl+d** | Delete a character. |
| **ctrl+w**, **alt+backspace**, **ctrl+backspace** | Delete the previous word. |
| **alt+d**, **alt+delete**, **ctrl+delete** | Delete the next word. |
| **ctrl+k** / **ctrl+u** | Delete to the end / the start of the line. |
| **ctrl+shift+d** | Delete the line. |
| **ctrl+c** | Clear the prompt (copy the selection, when text is selected). |
| **shift+←/→/↑/↓**, **shift+home/end**, **alt+shift+←/→**, **ctrl+shift+a/e**, **super+a** | Select text in the prompt (by character, line, to the start or end, by word, to the line's ends, all). |
| **leader e** | Edit the prompt in `$VISUAL` or `$EDITOR` (`/editor` too). |

Selected text in the prompt is highlighted. **ctrl+c** (or **super+c**,
where the terminal passes it on) copies it to the clipboard through the
terminal (`OSC 52`, NUL characters dropped), and it stays selected; typing
or a paste replaces it, **backspace** or **delete** deletes it, **esc**
drops it, and any other key drops it before doing what it does.

The prompt history is kept across restarts: the
newest 50 prompts, shared by every tab and folder, in
`~/.local/share/telchar/prompt-history.jsonl` (one JSON entry a line, in
OpenCode's shape). A recalled prompt brings back the images and files it
attached, when they are still there. Each tab keeps its own unsent prompt
while another is shown.

Pastes go in at the cursor. A long paste (three lines or more, or over
150 characters) shows as a `[Pasted ~N lines]` chip, and
is sent in full while the chip is whole in the prompt; pasting the same
text again right after its chip expands it. `tui.prompt.paste: "full"`
(or `app.toggle.paste_summary`, unbound by default, from the command
palette) pastes in whole. **super+z** or **ctrl+-** (`input.undo`) undoes
an edit in the prompt and **super+shift+z** or **ctrl+.** (`input.redo`)
redoes it; a run of typing is one step, and an undone chip or `@file`
mention is sent as before. The same image pasted twice keeps its label
and is attached once. *Stash prompt* (`prompt.stash`, unbound by default;
in the command palette) puts the prompt aside and *Pop stashed prompt*
(`prompt.stash.pop`) brings the latest back; the stash keeps 50 prompts
across restarts, in `prompt-stash.jsonl` beside the history. The external editor gets the terminal while
it runs (`$EDITOR` may carry arguments, as `code --wait`); what it saves
comes back as the prompt, the one newline editors add after a single line
dropped, and the UI takes the terminal back however the editor ended.

### The mouse

The mouse is on by default: the wheel scrolls three rows a notch, over
whatever is under the pointer:

- the transcript;
- the prompt, when its text is taller than its box (otherwise the
  transcript above it);
- the help, a background command's output,
  a picker's list (the wheel moves its selection, as ↑/↓ do; it never
  picks), and the diff viewer.

The wheel never answers anything. Permission requests and questions are
part of the transcript ([asks](#asks)), so the wheel scrolls them with
the transcript. The tab strip, the header, the status line and the
completion list ignore it.

**Selecting text** ([D95](../DECISIONLOG.md#d95)). With the mouse on,
Telchar selects the text on its screen itself: the transcript (your
prompts, replies, notices such as the welcome line or "Telchar is
installed twice", errors), the tab strip, the header and the status line:

- **drag** over it, and letting go copies it (`Copied 42 characters`);
- **double-click** copies a word (a path such as `src/main.rs:42` counts
  as one), **triple-click** a line;
- **dragging past the top or bottom** scrolls the transcript, and the
  selection grows with it;
- a selection in the tab strip, the header or the status line stays
  within it (the vertical tab strip's rows, or the header's or status
  line's one row), and a resize drops it;
- a line that wrapped onto several rows copies as the one line it is
  (prompts, notices and errors), without the wrap's line breaks or the
  indent of its later rows;
- the drag still selects when the terminal keeps the click that brought
  its window to the front (it then starts where the pointer first moved);
- the selection stays highlighted until **Esc**, a click, or a key.

It copies through the terminal (OSC 52), and on a Mac also with
`pbcopy` (Terminal.app doesn't take OSC 52; over SSH only OSC 52 is
used, so it lands on your own machine's clipboard). Text in dialogs and
the prompt isn't selected this way; a permission request's text is in
the transcript and is.

**Selecting with the terminal instead.** While Telchar has the mouse, the
terminal passes plain drags to it. Hold a key to select natively, across
the whole screen:

| Terminal | Select natively with |
|---|---|
| Most terminals (kitty, WezTerm, Alacritty, Ghostty, GNOME Terminal and other VTE terminals, Windows Terminal) | **Shift**-drag |
| iTerm2 | **Option**-drag |
| Terminal.app | **Fn**-drag |
| VS Code, on macOS | **Option**-drag, with `terminal.integrated.macOptionClickForcesSelection` on |

Or turn the mouse off: `/mouse` turns it off or on for the rest of the run
(`/mouse off`, `/mouse on`), and so does a key you bind to
`tui.mouse.toggle`, which has none by default. `tui.mouse: false` never
turns it on ([configuration](configuration.md#the-terminal-ui-tui)). With
it off, the terminal selects and scrolls on its own, as before; most
terminals then send the wheel as ↑/↓, which step through the prompt
history.

**In tmux,** Telchar gets the mouse only with `set -g mouse on` in your
tmux config; otherwise tmux keeps it and nothing changes. In GNU screen it
needs `mousetrack on`.

**Colors in screen and tmux:** Telchar sends 24-bit colors, which GNU
screen drops unless `truecolor` is on and tmux turns into 256 without
`RGB`. The installers print the one-line commands that turn them on;
`tui.colors: "256"` suits a terminal that can't. See
[GNU screen and tmux](configuration.md#gnu-screen-and-tmux).

**What Telchar asks the terminal for:** mouse reporting with SGR
coordinates (`?1000`, `?1002` and `?1006`), plus every move of the pointer
(`?1003`) unless `tui.hover` is `false`. It turns them off whenever it
hands the terminal over: to `$EDITOR`, on Ctrl+Z, to `/mobile` and other
hand-offs, when it starts again in another folder, on exit, and when it
crashes. If it is killed outright (`kill -9`), the terminal may go on
printing escape codes when the mouse moves: run `reset`.

### Everything else

| Key | Action |
|---|---|
| **tab** | Next primary agent (`build`, `plan`, your own). |
| **shift+tab** | Next [permission mode](#permission-modes): build, plan, auto. |
| **esc** | Interrupt the running turn; when idle, clear the prompt. |
| **ctrl+c** | Interrupt a running turn; on an empty prompt, quit (pressed twice, below); otherwise clear the prompt. |
| **ctrl+d** on an empty prompt | Quit (pressed twice, below). |
| **ctrl+x q** | Quit, asking first when something runs, as `/exit` does. |
| **ctrl+o** | Expand or collapse all tool output, subagent activity and [groups](#verbosity) (Telchar's). |
| **ctrl+x ↑** | Select the latest [tool group](#tool-groups), to open or close it from the keyboard (Telchar's). |
| **ctrl+t** | Next model [variant](configuration.md#provider-options-and-variants) (as `/variant`). |
| **pgup/pgdn** | Scroll the transcript a page. |
| **ctrl+alt+↑/↓** | Scroll the transcript a line (Telchar's; some Linux desktops take it for switching workspaces and never pass it on: rebind `session.line.up/down` there). |
| **home**, **ctrl+g** | Scroll to the top. |
| **end**, **ctrl+end** | Follow the bottom again. |
| **alt+end** | Jump to your last prompt. |
| **ctrl+b** while a command runs | Move the running commands to the background. |
| **ctrl+z** | Suspend to the shell (Unix); `fg` returns. |
| **alt+↓** / **alt+↑**, **ctrl+tab** / **ctrl+shift+tab** | Next or previous [session tab](#session-tabs). |
| **alt+shift+↓** / **alt+shift+↑** | Next or previous tab that is unread or waiting for you. |
| **ctrl+shift+t**, **ctrl+x shift+t** | Reopen the last closed tab (the second is Telchar's: most terminals send ctrl+shift+t as ctrl+t). |
| **ctrl+x**, then a key | Leader keys: **m** models, **a** agents, **l** sessions, **n** new session (in a new tab), Telchar's **o** [open menu](#projects-worktrees-and-other-folders), **w** close the tab, **1**…**9**, **0** go to tab 1 to 10, **c** compact, **u** undo, **r** redo, **q** quit, and Telchar's **h** help, **b** background, **↑** select a [tool group](#tool-groups) and **shift+←/→** move the tab. The input box's title shows `ctrl+x …` while it waits (2 seconds). |

In macOS Terminal, pgup, pgdn, home and end scroll Terminal's own window
by default; hold Shift with them (Shift+Fn+↑ on a laptop) to send them to
Telchar, or use the wheel.

Reasoning has no key by default (`session.toggle.thinking`);
`/thinking` shows or hides it. Nor have the verbosity and grouping
commands (`session.verbosity.cycle`, `session.toggle.exploration_grouping`);
`/verbosity` cycles the level. Nor has half-page scrolling
(`session.half.page.up/down`): pgup/pgdn and the wheel cover it. Jumping between messages
is unbound by default: `session.message.next` and `.previous` move to the
next or previous prompt or answer, `session.message.user.next` and
`.previous` to prompts only, scrolling it to the top of the transcript
(with blank room below the last one when needed).

### Key bindings

Bindings are set in [`tui.keybinds`](configuration.md#the-terminal-ui-tui)
by OpenCode's command ids, so an OpenCode keymap carries over:

```jsonc
{
  "tui": {
    "keybinds": {
      "leader": "ctrl+o",                  // the <leader> key
      "session.list": "<leader>s,ctrl+l",  // alternatives, comma-separated
      "session.toggle.thinking": "ctrl+r",
      "agent.cycle.reverse": "none",       // or false: unbound
      "prompt.paste": { "key": "ctrl+v" }  // a binding object
    }
  }
}
```

A binding is `"none"` or `false`, a string of alternatives, a key object
(`{"name": "x", "ctrl": true}`), a binding object (`{"key": "ctrl+x"}`) or a
list of them. Keys are written `ctrl+`, `alt+` (or `meta+`), `shift+` and
`super+` before a character or a name (`return`/`enter`, `escape`/`esc`,
`tab`, `space`, `backspace`, `delete`, `up`, `pageup`/`pgup`, `home`, `f2`,
…); `<leader>m` is the leader key then `m`, and `gg` or `ctrl+x ctrl+s` are
sequences. OpenCode's first-format names (`session_list`,
`messages_page_up`, …) are accepted too.

Ctrl+Alt with a letter or symbol can't be bound: terminals send it as Esc
then the Ctrl key, and Telchar reads those as the two keys, so Esc followed
quickly by Ctrl+D still quits ([D107](decisions/d107.md)). Such a binding is
ignored with a warning at start; the command keeps its other keys, or its
default when none is left. Ctrl+Alt with an arrow, PgUp/PgDn, Home or End
is sent distinctly and can be bound.

The commands Telchar runs, by where they apply:

- **Prompt:** `input.submit`, `input.newline`, `input.move.left/right/up/down`,
  `input.word.forward/backward`, `input.line.home/end`,
  `input.visual.line.home/end`, `input.buffer.home/end`, `input.backspace`,
  `input.delete`, `input.delete.word.forward/backward`,
  `input.delete.to.line.end/start`, `input.delete.line`, `input.undo`,
  `input.redo`, the `input.select.*` commands, `prompt.history.previous/next`,
  `prompt.clear`, `prompt.editor`, `prompt.stash`, `prompt.stash.pop`,
  `app.toggle.paste_summary`.
- **Session:** `app.exit`, `session.interrupt`, `session.background`,
  `command.palette.show`, `agent.cycle`, `agent.cycle.reverse`,
  `permission.mode.cycle`, `agent.list`, `model.list`, `model.cycle_recent` and
  `model.cycle_favorite` (and their `_reverse`), `variant.cycle`,
  `session.list`, `open.menu`, `session.move`, `session.new`,
  `session.copy.id`, `session.child.first`, `mcp.list`, `session.compact`,
  `session.tab.next/previous`, `session.tab.next_unread/previous_unread`,
  `session.tab.close`, `session.tab.reopen`, `session.tab.select.1` to
  `.10`, `session.tab.move.left/right` (Telchar's),
  `session.undo`, `session.redo`, `help.show`, `theme.switch`,
  `theme.switch_mode`, `theme.mode.lock`, `session.toggle.thinking`,
  `session.toggle.tool_output` and `session.tool.select` (Telchar's),
  `session.verbosity.cycle`,
  `session.toggle.exploration_grouping`, `session.page.up/down`,
  `session.half.page.up/down`, `session.line.up/down`, `session.first`,
  `session.last`, `session.message.next/previous`,
  `session.message.user.next/previous`, `session.messages_last_user`,
  `terminal.suspend`, `terminal.title.toggle`.
- **Autocomplete:** `prompt.autocomplete.prev/next/select/complete/hide`.
- **Pickers:** `dialog.select.prev/next/page_up/page_down/home/end/submit`,
  and `model.dialog.favorite` in the model picker.
- **Worktrees dialog:** the picker's keys and
  `dialog.move_session.new/move/delete/refresh`.
- **Subagent and shell panel:** `composer.subagent.up/down/select/interrupt`,
  `composer.shell.up/down/select/kill`, and `dialog.mcp.toggle` in the MCP
  servers dialog.
- **Tool groups** (Telchar's, once `session.tool.select` selected one):
  `session.tool.previous/next`, `session.tool.open/close`,
  `session.tool.exit`, `session.toggle.tool_output`, and the scrolling
  commands (`session.page.up/down` and the rest).
- **Questions:** `dialog.prompt.submit`.
- **Permission asks:** `permission.amend` (**Tab**) opens and closes the
  comment. `permission.allow.once`, `permission.allow.always` and
  `permission.reject` are unbound by default
  ([D112](decisions/d112.md)); bind them (to **y**, **a**, **n**,
  say) to answer with one key as before.

- **Diff viewer:** `diff.open` (unbound by default), `diff.close`,
  `diff.down/up`, `diff.page.down/up`, `diff.half_page.down/up`,
  `diff.first/last`, `diff.next_hunk/previous_hunk`,
  `diff.next_file/previous_file`, `diff.mark_reviewed`,
  `diff.toggle_file_tree`, `diff.single_patch`, `diff.switch_source`,
  `diff.toggle_view`, `diff.toggle_fullscreen`, `diff.help`, and
  `pane.focus.left/right`. See [the diff viewer](#the-diff-viewer-and-review-panel).

OpenCode's other commands (the terminal pane, tab history, …) keep their
ids and defaults, so a shared config loads, but do nothing here. When a key is
bound to more than one command in the same place, a command whose binding
you configured goes first, then the order above; two configured bindings
that clash, or one that starts another (so the longer one never runs), are
reported when the UI opens, as are unknown commands and keys.

## Verbosity

How much tool activity the transcript shows is the
`session.verbosity` level, set in [`tui`](configuration.md#the-terminal-ui-tui)
and cycled with `/verbosity` (or `session.verbosity.cycle` when bound):

| Level | Thoughts (reasoning hidden) | Thoughts (shown) | Reads and searches | Other calls, output and diffs |
|---|---|---|---|---|
| `low` (default) | in the run's [tool group](#tool-groups) | in the tool group | in the tool group | in the tool group, which says what they did |
| `medium` | one `Thought` row per run | in full | one `Explored` row per run | each on its own row, output and diffs collapsed |
| `high` | one `Thought` row per run | in full | an `Explored` row, open | each on its own row, output and diffs collapsed |

A tool group's line counts its calls by kind (see [tool
groups](#tool-groups)). A Code Mode `execute` call is counted by the calls
its program made (`Read 2 files, called custom.lookup`) rather than itself,
and as itself (`called execute`) when its program called none (or, in a
continued session, whose calls were not stored). A run of thoughts with
no call in it is a summary row that counts thoughts and instruction files
(`+ 2 thoughts, 1 instruction`).

When a read brings in the `AGENTS.md` (or `CLAUDE.md`) files of the
folders above it, the load is a row of its own: adjacent loads are one
`◈ Instructions: 2 files` row (inside the run's tool group at `low`, and
open at `high`), with each file below
it (`↳ Loaded src/AGENTS.md`) when opened. **ctrl+o** opens
every group at any level and shows output and diffs in full.
`session.grouping` set to `none` (or `session.toggle.exploration_grouping`)
draws reads and searches one by one at `medium` and `high`. The level and
grouping changed in the UI last for the run; the config sets them for the
next one. A continued session's transcript is grouped the same way.

## Tool groups

At the default verbosity (`low`), a run of tool calls with no text from
the model between them is one line, collapsed:

```text
▞ Ran 2 commands ›
⠶ Read a file, ran a search ›
⡴ Edited 2 files, fetched a page, ran a subagent, called github_create_issue · 1 failed +16 −4 ›
```

- **The wording** counts the calls by kind, in the order the kinds first
  came: commands (`shell`), files read (`read`), searches (`grep`, `glob`,
  `list`), files edited (`edit`, `write`, `patch`), pages fetched
  (`webfetch`, `websearch`) and subagents. Any other tool, such as an MCP
  server's or a plugin's, is named: `called github_create_issue` (`twice`,
  `3 times`). While the group runs, it reads in the present tense and
  grows as calls arrive: `Running a command, reading a file…`.
- **Never hidden by collapsing:** how many calls failed (`· 1 failed`, in
  the error colour); the lines the group's edits added and removed (`+16
  −4`); and while a permission request or a question waits on you, the
  line says so (`Waiting for permission: $ rm x`) until it is answered.
- **Open** (`⌄` in place of `›`), a group shows each call's row as the
  other levels draw them, with its output and diff; a running call is led
  by its glyph, a finished one by `✓` or `✗`. A running command's latest
  output and a running subagent's row stay in view below a collapsed group.

### Glyphs

Each group's line starts with a one-column glyph: while the group runs,
the glyph of the call running now, moving on the same 120 ms clock as the
input box's ember and glowing through the forge's heat colours (cherry
red, orange, amber; a light theme stops at deep amber). Once it is done,
the group settles on its last call's resting glyph, in the success colour
when every call succeeded and in the error colour when any failed.

| Kind | Tools | While it runs | Settled |
|---|---|---|---|
| Looking | `read`, `grep`, `glob`, `list` | `⡀ ⠄ ⠂ ⠁ ⠈ ⠐ ⠠ ⢀`, a dot sweeping around the cell | `⠶` |
| Shaping | `edit`, `write`, `patch` | `▁ ▂ ▃ ▅ ▇ █ ✶ ▂`, a hammer striking, the spark in the hottest colour | `▆` |
| Commands | `shell` | `▖ ▘ ▝ ▗`, a turning block | `▞` |
| Web | `webfetch`, `websearch` | `◜ ◝ ◞ ◟`, an orbit | `◯` |
| Subagents | `subagent` | `⣾ ⣽ ⣻ ⢿ ⡿ ⣟ ⣯ ⣷`, in the agent colour | `⣿` |
| Any other | MCP, plugin and other tools | a braille sprite made from the tool's name | the sprite at rest |

A generated sprite takes 2 to 4 of the braille cell's 8 dots and a
direction from a hash of the tool's full name, and steps them around the
cell; at rest it adds the two centre dots. The same name always gives the
same sprite. Every glyph is one terminal column, with no emoji, so a line
never shifts as it moves. Under `NO_COLOR` glyphs still move, in the muted
colour; [`tui.animations: false`](configuration.md#the-terminal-ui-tui)
keeps every glyph on its first frame.

### Opening groups from the keyboard

Groups open from the keyboard (clicking them is not built yet):

| Key | Action |
|---|---|
| **ctrl+o** | Open or close every group at once (and all tool output). |
| **ctrl+x ↑** | Select the latest group (`session.tool.select`: the leader key, then ↑). |
| **↑** / **↓** | With a group selected, the one before or after it; the transcript scrolls to follow. |
| **enter**, **space**, **→** | Open the selected group. |
| **←** | Close it. |
| **esc**, or typing | Back to the prompt (esc does not interrupt the turn here); a typed key goes into the prompt. |

The selected group is marked with a bar in the primary colour left of its
line, and the status line shows these keys under `TRANSCRIPT`. Any other
key leaves the selection and does what it does in the prompt; the
scrolling keys scroll without leaving it. **↑** in an empty prompt still
steps through the prompt history. Each key is a command
(`session.tool.previous`, `.next`, `.open`, `.close`, `.exit`) that
[`tui.keybinds`](#key-bindings) can rebind.

Groups are only how the terminal UI draws calls: `telchar run`, the
[ACP](editors-acp.md) and [local server](local-server.md) clients and
[exports](sessions.md) keep one entry per call.

## The diff viewer and review panel

`/diff` (or `diff.open`, when bound) opens the diff viewer on the
session's folder; `/diff` again closes it. On a terminal 108 columns or
wider it is docked on the right half, beside the session, with the keys
going to it; **ctrl+x ←** gives them back to the prompt and **ctrl+x →**
to the viewer (`pane.focus.left/right`). **f** shows it full screen (and
back), which is remembered for next time; on a narrower terminal it is
always full screen.

What it compares (**d** chooses):

| Source | What it shows |
|---|---|
| All | The branch's commits and local changes (untracked files too), against where it left its base branch (`· vs main`). |
| Committed | The branch's commits only. |
| Uncommitted | Local changes, against `HEAD` (`· vs HEAD`). |
| Last turn | The files the session's last finished turn's tools changed, from the copies undo keeps ([D111](decisions/d111.md)); it follows each new turn. |

The base is the branch the current one was
created from (its reflog), or the default branch when that is the one
checked out. When neither tells, the viewer asks you to choose rather than
guess: the chooser's **Base** row lists local and remote branches (type to
filter). The source and the base chosen for a branch are kept until the
UI exits. `tui.diffs.source` sets the source it opens on.

Each changed file is a card: its path and `+added -removed`, then its
hunks with line numbers, in the theme's diff colors with syntax
highlighting (files of more than 5000 lines are shown without it). Wide enough (a 100-column patch pane), modified files are
shown side by side; **v** switches split and unified. Full screen at 88
columns or more, a file tree lists the files beside the patches (folders
first, single-folder chains on one row, `A`/`M`/`D` or `✓`); **b** hides
it. Binary files and images have a note instead of a patch (images are not
previewed in the terminal); git's patch text is read up to 10 MB in all,
and untracked files only when they are text files inside the project,
under 1 MB, not through a symlink.

| Key | Action |
|---|---|
| **j**/**k**, **↓**/**↑** | Scroll a line. |
| **ctrl+d**/**ctrl+u** | Half a page. |
| **pgdn**/**pgup**, **ctrl+f**/**ctrl+b** | A page. |
| **gg**, **home** / **G**, **end** | The start or the end. |
| **]** / **[** | The next or previous hunk. |
| **n**, **alt+↓** / **p**, **alt+↑** | The next or previous file (opening its folder in the tree). |
| **m** | Mark the file in view reviewed (its card folds to its title), or unmark it. |
| **s** | One file at a time; reviewing moves on to the next. |
| **v** | Split or unified. |
| **b** | Show or hide the file tree. |
| **d** | Choose the source or the base. |
| **f** | Full screen or docked. |
| **?** | The viewer's shortcuts, with the bindings in effect. |
| **esc**, **q**, **ctrl+c** | Close the viewer. |

The review count (`2/5`) is in the header. Review marks belong to the
viewer: they are cleared when its files change (another source, a new
turn) or it closes, and they are not sent to the model or
to `/review`. A file's title stays at the top while its card is in view.
Only the rows in view are drawn, so a diff of thousands of lines scrolls as
fast as a small one. While a permission or question waits, the docked
viewer keeps its keys (focus the prompt to answer); full screen, its last
row says so.

The layout chosen in the viewer (tree, single file, split or unified, full
screen) is remembered across runs until `tui.diffs` changes; see
[`tui.diffs`](configuration.md#the-terminal-ui-tui). The wheel scrolls the
viewer; clicking in it (folders, the source label, a file menu) and image
previews are not built.

## Themes

The UI draws in a theme: the `opencode` theme by default, or one of
the others (`tokyonight`, `catppuccin`, `gruvbox`, `nord`, `dracula`,
`rosepine`, `github`, `solarized`, `one-dark`, `everforest`, …, all MIT,
from OpenCode), or `system`, built from the terminal's own sixteen colors on
the terminal's background. Every color follows it: the transcript,
Markdown, code highlighting, diffs, the status line, the input box, popups
and dialogs.

`/themes` (or `/theme`) opens a picker that previews each theme as you move;
**enter** keeps it, **esc** goes back. `/themes <name>` switches directly.
The choice is remembered across runs; set a default in
[`tui.theme`](configuration.md#the-terminal-ui-tui).

Each theme has a light and/or a dark mode. The mode follows the terminal's
background, which Telchar asks the terminal for as it starts (OSC 11); if
the terminal does not answer, it is dark. `/themes
dark` or `/themes light` pins a mode, `/themes system` follows the terminal
again, and `tui.theme.mode` sets it in config. A theme with only one mode
shows that one, and the pinned mode comes back with the next theme that
has it.

Your own themes go in `themes/<name>.json` in the global config folder
(`~/.config/telchar/themes/`), or for one repository in its
[per-repo folder](configuration.md#per-repo-config)
(`~/.config/telchar/projects/<name>/themes/`); a per-repo theme overrides
the global ones and the built-ins of the same name. A repository's own
`.telchar/themes/` is not read.
Both of OpenCode's theme formats load: the current one (a `base` of
semantic tokens, and `light`/`dark` modes with their hue scales, see
OpenCode's `opencode.json`) and the first one (`defs` and a flat `theme`
of named colors with `{"dark", "light"}` pairs), which is migrated as it
loads. A theme that does not load is reported
and `opencode` is used.

## Slash commands

| Command | What it does |
|---|---|
| `/new` | Start a new session, in a tab of its own. |
| `/sessions` | Pick a session in this folder to continue; it opens in a tab (or its tab is shown). |
| `/open` (`/projects`) | Open a recent session or project from any folder, or one of a project's worktrees. See [projects, worktrees and other folders](#projects-worktrees-and-other-folders). |
| `/worktrees` | Open, make or remove one of the project's worktrees, or move the session to one. |
| `/fork` | Fork the session: all of it, or before a prompt you pick, which comes back in the input (after anything typed there). The fork opens in a tab of its own. See [sessions](sessions.md#forking). |
| `/undo`, `/redo` | Undo or redo the latest turn's file changes. See [sessions](sessions.md#undo-and-redo). |
| `/agent [id]` | Switch agent, or pick one. An agent takes the model (and variant) it last had in this session, else its configured model, else the session's. |
| `/provider [name]` | Switch provider, or pick one; a provider that needs a key or sign-in opens the sign-in picker on it. |
| `/model [provider/model]` | Switch model, or pick one of the current provider's. |
| `/effort [level]` | Pick the model's reasoning effort (`low`, `high`, `max`, …), or set the one named; `/effort default` goes back to the provider's default. Offered only for a model whose provider has effort levels for it, and the levels are the provider's: from its API where it lists them (see [model lists from the provider](configuration.md#model-lists-from-the-provider)). A level is the model's [variant](configuration.md#provider-options-and-variants) of that name. |
| `/bus [name NAME \| pause \| resume]` | This session on the [local bus](bus.md): its name, the other sessions and what waits; rename it, or stop taking requests for a while. |
| `/mobile [pair \| devices \| revoke DEVICE \| status \| id \| stop]` | Show this session on your phone (control of it). With no phone paired it shows a QR code to scan and asks you to confirm here; with one paired, the session shows on it at once. `pair` always shows the QR code, to pair another phone; the others list and revoke devices or look at the gateway. See [remote access](remote.md). In development. |
| `/variant [name]` | Switch to the model's next [variant](configuration.md#provider-options-and-variants), or to the one named; `/variant default` drops it. |
| `/compact` | Summarize older history now. See [compaction](configuration.md#compaction). On Claude Code's own tools, Claude Code's own `/compact` ([D119](decisions/d119.md)). |
| `/login` | [Sign in](#signing-in-to-providers) to a provider, or sign out. |
| `/context-import [STORE:SESSION] [--mode summary\|last\|full] [--turns N]` | Bring another session's conversation into this one, from [Claude Code or Telchar](sessions.md#importing-context): pick the store, the session and the mode, after a preview. Summary is the default: its estimated cost is shown and confirmed before anything is sent ("Don't send" is selected, so Enter alone sends nothing), Esc stops it, and its usage counts in this session. Reading Claude Code's folder asks first. |
| `/artifacts [list \| open ID \| save ID [PATH]]` | The session's [artifacts](#artifacts): a picker of them, each with its type, version, size, id and when it goes; Enter opens one. `list` writes the list in the transcript. `save` copies one into the project, as `artifacts/NAME` or to `PATH` (from the session's folder; into it when it's a folder or ends in `/`), never outside the project; a file already there is replaced only if you choose "Replace it" ("Keep it" is selected). A saved copy never expires. ([D106](decisions/d106.md)) |
| `/shared [save NAME [PATH]]` | The files a phone [shared with this session](remote.md#what-a-phone-can-and-cant-do-yet), each with its size, its id and the day it's kept until ([D105](decisions/d105.md), [D106](decisions/d106.md)). `save` copies one out (by its name or its id): to `artifacts/NAME` in the project, or to `PATH` (from the session's folder; into it when it's a folder or ends in `/`). A file already there is replaced only if you choose "Replace it" ("Keep it" is selected, so Enter alone keeps it). The copy is recorded on the item, so it no longer counts as unsaved. Saving counts as using the session. |
| `/export` (**Ctrl+X x**) | [Export the session](#exporting-a-session) as Markdown or JSON: copy it or save it to a file. |
| `/clear` | Clear the screen. The session is kept. |
| `/thinking` | Show or hide reasoning. |
| `/editor` | Edit the prompt in `$VISUAL` or `$EDITOR`. |
| `/web-search [choice]` | Pick the search the model uses, or set it: `provider` (the default), `auto`, `exa`, `parallel`, `duckduckgo`, `wikipedia`, `searxng` (with `websearch.url` set) or `off`. Applies from the next request and is saved in your global `telchar.json`. See [web search](configuration.md#web-search). |
| `/mouse [on\|off]` | Turn [the mouse](#the-mouse) off or on until Telchar exits (`tui.mouse.toggle`, unbound by default, does the same). |
| `/diff` | Open or close the [diff viewer and review panel](#the-diff-viewer-and-review-panel). |
| `/verbosity [low\|medium\|high]` | Cycle the transcript's [verbosity](#verbosity), or set it. |
| `/themes [name\|dark\|light\|system]` | Pick a [theme](#themes) (`/theme` too), or set its mode. |
| `/help` | Keys and commands. |

`exit` and `upgrade` typed alone at the prompt (any case) are `/exit` and
`/upgrade`; with anything else (`exit the loop early`) they're a message
like any other.

| `/exit` (`/quit`, `/q`, or `exit` alone) | Quit. When a turn, background commands or Claude Code's background agents are running, in any tab, it asks first (Quit or Stay); otherwise it quits at once. In a [background session](tailbus.md) you've attached to, it stops the session. |
| `/upgrade` (or `upgrade` alone) | Upgrade Telchar and come back to this session: it looks for a newer release first (and says so if there's none), then closes, runs the upgrade the way Telchar was installed (its own update from a release, `brew upgrade reka18/tap/telchar`, or `cargo install`) in the terminal, and starts the new Telchar on the same session. A failed upgrade waits for Enter, then goes back to the session. Asks first, as `/exit` does, when something is running. A copy built from source, or one a system package manager installed, says how to upgrade it instead. Other tabs aren't reopened: find them with `/sessions`. |
| `/init` | Write or improve `AGENTS.md` for the project. |
| `/automation [request]` | Ask the model to schedule or change [automations](automations.md) ("every morning at 9 check CI"). |
| `/goal <objective>` | Keep working until a reviewer finds the objective met; `/goal pause`, `resume`, `clear`, or `/goal` alone to see it. The status line shows `◎ goal` while one is set (`◎ goal paused`, `◎ goal met`). See [the goal plugin](plugins.md#the-goal-plugin). |
| `/calibrate`, `/review [target]` | [Code review](code-review.md). |
| `/<name> [args]` | Run a [custom command](skills-and-commands.md#commands) or an [MCP prompt](mcp.md#prompts) (`/server:prompt`). |

Commands that change the session wait until the current turn is finished.
Press **Esc** first to interrupt it. `/new` and `/sessions` do not wait
while tabs are on: the running turn goes on in its tab.

## Artifacts

<a id="artifacts"></a>Each session has one list of what it produced
([D106](decisions/d106.md)): what the agent made with the
[`artifact` tool](tools.md#artifact) (documents, code, diagrams, tables
and pages, every version kept), the renderable files its tools wrote, and
the files a phone [shared](remote.md#what-a-phone-can-and-cant-do-yet).

- **Cards.** Each item is a card in the transcript where it was made:
  its title, then its type, version (an artifact's), size and id, then
  when it goes: `kept until 4 January (30 days after this session was last
  used)`. A file the session wrote is yours and `never expires`. A new
  version moves the card to where it was made; an item that went (the
  session's artifacts expired, a written file was deleted) keeps its card,
  marked `gone`. The session's first item adds a note, once: "Artifacts
  are kept until 30 days after you last use this session. Save one to keep
  it for good: /artifacts save."
- **Opening one.** `/artifacts` lists them; Enter (or `/artifacts open
  ID`) opens one. Markdown is rendered, CSV and TSV are shown as a table,
  code and JSON are highlighted, text is shown as it is: **↑/↓**,
  **PgUp/PgDn**, **Home/End** scroll, **Esc** (or **q**) closes. HTML, SVG
  and Mermaid are shown as source, and **o** opens them in the browser (the
  system's viewer) from a file, never served. PDFs, spreadsheets and
  images open in the system's viewer. What the viewer opens is always a
  copy, made at that moment in a folder of Telchar's that no agent can
  write to, named for the item's type, and deleted soon after; a file
  with any other extension is never handed to the viewer. Opening one
  counts as using the session.
- **Keeping one.** Artifacts and shared files are kept until 30 days
  after you last use the session (any prompt, opening it, opening or
  saving an item). `/artifacts save ID [PATH]` copies one into the
  project, where it never expires.
- **Warned ahead.** `/sessions`, the [open menu](#projects-worktrees-and-other-folders)
  and `telchar session list` flag a session whose unsaved items expire
  within 7 days (`3 artifacts expire on 4 January`). Once a day, the start
  screen lists those sessions, each with the command that opens it
  (`telchar -s ses_…`).

## Exporting a session

`/export` (`session.export`, **<leader>x**) opens the export dialog:
**Export as** Markdown or JSON; for Markdown, **Include thinking** (on when
the transcript shows thinking) and **Include tools**; for JSON, **Sanitize
sensitive data**; then **Copy** or **Save**. Tab and Shift+Tab (or the
arrows) move the focus, Enter or Space selects, Esc closes. The keyboard
does it all; the mouse does nothing in the dialog.

- **Copy** puts the export on the clipboard through the terminal (`OSC 52`),
  as copying a selection does.
- **Save** asks for the file, offering `session-<id>.md` (or `.json`) in the
  working folder; type another path (relative to the working folder, or
  `~/…`), Ctrl+U clears it. The file is created owner-only (0600) and never
  replaces anything without asking: a file already there (or a link) is
  replaced only after you press `y`, and no folder is created. Once saved,
  `c` copies its path.

What each form leaves out: the Markdown transcript has the prompts and
replies, thinking and tool calls as chosen, URL query strings in tool input
and output replaced with `?…`, control characters dropped, and images and
files only named. Raw JSON is the stored session, as `telchar session
export` writes it. Sanitized JSON keeps the session's shape (record kinds,
roles, ids, tool names, model and agent, times and token counts) and
replaces every text, tool input and output, reasoning, file change, path
and title with a `[redacted:…]` marker; it still imports. Every form has the
credentials Telchar holds (provider keys and tokens, their key variables'
values, MCP headers and environment) replaced with `[redacted:credential]`,
and secret-shaped text replaced with `[redacted:secret]`: private key
blocks, keys with a well-known prefix (`sk-`, `ghp_`, `glpat-`, `xoxb-`,
`AKIA`, `AIza` and others), `Authorization: Bearer` and `Basic` values,
JSON web tokens, the values of `password=`, `token=`, `api_key=` and
the like (in URLs, env lines and JSON), and credentials written into
commands (a URL's `user:password@`, an `x-api-key` or `api-key` header's
value, curl's `-u user:password`, the value after a `--password` or
`--token` style flag). Media bytes and provider state are
left alone. A secret that looks like ordinary text is not recognized: the
patterns lower the risk, they don't remove it. Use sanitized JSON, or
leave tools out, for a transcript you share. An
[imported context](sessions.md#importing-context) block is shown in its
place under **Imported context**.

## Shell commands

A prompt that starts with `!` runs the rest as a shell command, as you: no
permission prompt and no model call. It runs
in the session's folder (and [environment](local-server.md#session-environment)),
is drawn as a shell row (Ctrl+O shows its output), and its output and exit
code join the conversation, so the model sees them with your next message.
Esc leaves it running; it is recorded when it ends.
The prompt is labelled `SHELL` while it holds one. A command that cannot
run at all says why in a toast and comes back in the prompt to fix.

The words after the command complete to directories as you type: relative to
the session's folder, or after
`~/`, `/` or `../` from there (`..` and `~` themselves are offered too);
dot directories show once you type the `.`. **tab** takes the highlighted
one.

## Pickers

`/provider`, `/model`, `/agent`, `/sessions` and `/themes` without arguments
open a picker (and so do **ctrl+x m**, **a** and **l**). Type to filter.
**↑/↓**, **ctrl+p/n** or **tab** move, **pgup/pgdn** jump, **home/end** go to
the ends, **enter** chooses, and **esc** closes.

The **provider picker** lists every provider with where it stands: `ready`
(with where its key or login comes from, and how many models it lists),
`local` (a server on this machine, with the models it listed, "needs a key",
"not answering", or "not this server" when another kind of server answers
at its address), or `sign in`. The current provider comes first, then the
ready ones, the local ones, and the rest. Choosing a ready provider switches
to the model you used there last, else its newest; choosing one that needs a
key or login opens the [sign-in picker](#signing-in-to-providers) on it.
Choosing a local server asks it again first: one that wants a key goes to
its key entry, and [oMLX](configuration.md#omlx), when nothing of its
answers on its port, asks which port it's on and saves the answer in your
global config.

The **model picker** lists the current provider's models, newest first
(favourites and recent ones ahead of the rest), and ends with a row that
opens the provider picker. For a hosted provider the list is the one its own
API gives your account ([kept for a day](configuration.md#model-lists-from-the-provider)),
for a [local server](configuration.md#local-model-discovery-ollama-lm-studio-vllm-llamacpp-omlx)
the models it serves, and for Claude Code the models it offers. To use any
other model, type `/model provider/model`.

For a provider with a [`swap`](configuration.md#swapping-the-servers-model-swap)
setting (a server that holds one model at a time), the picker also lists the
models the server can load, after the others, each with "loads it on the
server, which takes several minutes". The list comes from the provider's
`list` command, run in the background each time the picker opens (the
models it reported last time show at once). Choosing one, while no turn is
running, starts its `use` command and opens a progress view with the
command's output, escape sequences and control characters taken out. When
it succeeds, the model is selected; when it fails, the view shows why (for
tblink, how many bytes short the memory is) and the current model stays.
**esc** hides the view; the swap goes on, and a notice says how it ended.
Only one swap runs at a time, and only you start one: the model, `run`,
automations and the server API cannot. While the server loads, it serves
nothing, so a turn sent to it meanwhile fails. ctrl+f does not make such an
entry a favourite until it is loaded.

**ctrl+p** opens the command palette: every UI command
with its keys, and the slash commands, filtered as you type; **enter**
runs the one highlighted. It is also how to reach commands that have no
key by default, such as `Copy session ID` (which puts the session's ID on
the clipboard through the terminal, `OSC 52`).

The model picker lists your favourite models first (`★`),
then the ones used recently, then the rest; **ctrl+f** adds the
highlighted model to the favourites or takes it off. **F2** and
**shift+F2** step through the ten models used last
(`model.cycle_recent`), and `model.cycle_favorite` (unbound) through the
favourites. Each model's chosen [variant](configuration.md#provider-options-and-variants)
is remembered and comes back when you pick it again. They are kept in
`~/.local/share/telchar/model.json`, in OpenCode's shape.

## MCP servers

*List MCP servers* (`mcp.list`, unbound by default; in the command
palette) shows each configured [MCP server](mcp.md) with its status:
`Connected ✓`, `Disabled ○`, `Failed !` or `Sign in required →`. **Enter**
or **Space** (`dialog.mcp.toggle`) on one that needs a sign-in starts its
OAuth login, as `telchar mcp auth` does: the browser opens and the
dialog waits, then comes back to the list, and the server reconnects
with its new sign-in (its tools are offered from the next model step). On one that failed it shows the error;
**i** then opens a new session with a prompt to investigate it, to edit
and send.

## Signing in to providers

`/login` opens the sign-in picker: every provider with where its login
stands (`signed in · …` with a dot, `key from $VAR`, `key in config`, `not
signed in`). Type to filter, **↑/↓** to move, **Enter** to choose, **Esc**
to go back or close. A provider's menu lists its ways in, first the usual
one, then *Open the API key page* where one is known, then *Sign out* when
a login is saved:

- **A browser login** opens the browser and waits. The dialog shows the
  URL (to open by hand or on another machine) and a paste box: paste the
  URL the browser ends up on and press **Enter**. A paste that belongs to
  another sign-in is refused and the login keeps waiting. **Esc** stops it.
- **A device login** shows the code to enter and the page to enter it on.
- **A key** is typed or pasted into a masked field (one `•` a character);
  the key is saved to `auth.json` and is never drawn, put in the prompt or
  history, or shown to the model.
- **Claude Pro/Max: use your Claude Code login** runs the `claude-agent`
  check (no key is stored) and shows Claude Code's version and models, or
  what to run when it is missing or signed out.

The list's last row, **For another home or a file…**, offers saving a
login in another Telchar home (`telchar auth login --home DIR`), or
writing a key or Claude Code token to a file (`telchar auth login
--to-file PATH`). It asks for the folder or file, then hands the terminal to that command and takes it back when you
press **Enter** after it ends.

When a provider's browser or device login has no client id configured,
the dialog shows where to register an OAuth app and the redirect URL to
give it, then asks for the client id. Everything drawn has its control
characters escaped. The picker is keyboard-only. See
[signing in](getting-started.md#signing-in).

## Autocomplete and `@` mentions

Typing `/` lists commands: built-in, custom, and MCP prompts. Typing `@`
lists the [skills](skills-and-commands.md) and subagents first (at most ten
once something is typed), then the project
files, matched fuzzily and respecting `.gitignore`. Before anything is
typed after `@`, the files mentioned most and most lately come first
(by frecency, kept in `frecency.jsonl`). **↑/↓** choose, **Tab**
completes, **Enter** runs the command or inserts the name or file, and
**Esc** closes the list.

A skill's `@id` in a message loads the skill with it. A subagent's `@name`
stays in the message for the model, which can hand the work to that
subagent.

Each `@path` in a message that names a file is attached to the message as a
`read` result, so the model sees it without a round trip. A
directory is attached as its listing, and an image, PDF or video as itself.
`@path#12-20` attaches lines 12 to 20, and `@path#12` (or
`@path#12-`) from line 12 on; a `#` that is part of the file's name stays
part of it (`@report#2026.md#3`).

## Attaching images and PDFs

Paste the path of an image, PDF or video (`.mp4`, `.mov`, `.webm`;
dragging a file into most terminals pastes its path). The path is replaced
by an `[Image 1]`, `[PDF 1]` or `[Video 1]` placeholder, and the file is attached when you send the prompt. Delete the
placeholder to drop it. See [images and PDFs](tools.md#images-and-pdfs) for
the formats and limits.

## Background commands

A turn ends when the model answers, even while shell commands it started
with `background: true` still run; the status line shows `1 background
command running`. When one finishes while the UI is idle, the session wakes
up by itself: a `background command shell_1 finished (…)` notice appears and
the model carries on with the result as a new turn, which **Esc** interrupts
like any other.

A prompt you send before that goes first: the wait is cancelled and your
turn reports the finished command (or the next one does, if it is still
running), so each result reaches the model once. The commands keep running
when you interrupt a later turn, switch with `/agent`, `/model`, `/variant`
or **Tab**, and across `/undo` and `/redo`; the reloaded session reports
them. They keep running in a tab that is not shown, which resumes by itself
when one finishes; closing the tab stops them (it asks first), and so does quitting. With
tabs off, leaving the session with `/new`, `/sessions` (for a different
one) or `/fork` stops them, after asking (`Leave this session? 1
background command is running in it.`). See [background commands](sessions.md#background-commands).

On Claude Code's own tools, a background agent's end wakes the session the
same way ([D109](decisions/d109.md)): the turn Claude Code starts with its
report is shown live, headed `background agent "Review the parser"
finished`, and **Esc** interrupts it without stopping the other agents.

### Claude Code's background agents

On Claude Code's own tools, an `Agent` call with `run_in_background`
returns at once and the agent works on after the turn
([D109](decisions/d109.md)). Telchar shows what runs:

- **The call's card** says `⋯ running in the background · Review the
  parser`, and once it ends how: `✓ background agent completed · 1m 05s
  · 12.4K tokens · Found 3 bugs` (`✗` failed, `■` stopped, with why when
  Telchar stopped it). The card stays in view under a collapsed tool
  group.
- **The status line** says `1 background agent running`, beside the
  background commands (`2 background agents and 1 background command
  running`).
- **The tab strip** shows a tab with background agents as running (`⠋`),
  so a tab that isn't shown still says so.
- **The [subagent panel](#the-subagent-and-shell-panel)** lists them
  first.

**The quit keys need two presses** ([D109](decisions/d109.md), the
maintainer's decision): on an empty prompt, the first **ctrl+c** or
**ctrl+d** only shows `Press ctrl+c again to quit` in the prompt's title,
naming what would stop (`… it stops 2 background agents and 1 command`).
A second press of either key within a second quits at once, with no
question, stopping every tab's background agents (each noted "Stopped:
Telchar closed the session") and background commands. After a second,
or after any other key, the next press starts over. **ctrl+c** still
clears a prompt with text and interrupts a running turn first, and
**ctrl+d** in the subagent panel stays its stop key.

**Leaving asks first** while background agents run: `/exit`, `/upgrade`
and closing a tab say how many would stop (`Close this tab? 1 background
agent is running in it.`, Close or Stay), and closing a tab asks about its
background commands too. With tabs off, leaving the session for another
in the same tab asks the same way, about its background agents and
commands (#219): `/new`, picking a different session in `/sessions` or
the session menu, and `/fork` (`Leave this session? 2 background agents
are running in it.`, with New, Open or Fork, or Stay; Stay keeps the
session, and no fork is made). Going ahead stops each agent with Claude
Code's own stop, noted "Stopped: Telchar closed the session" on its card
and on the phone. With tabs on, these open a tab of their own and the
session goes on.

**A change that restarts Claude Code** asks first while agents run in the
session: switching to an agent with another prompt (`/agent`, **Tab**), or
moving the session to a worktree or opening it in another folder ("This
restarts Claude Code, which stops 2 background agents. Switch anyway?",
Switch or Stay). Going ahead stops them, noted "Stopped: Claude Code
restarted for a change". Telchar starting again in another folder (moving
or opening a session there, or `/new` when Telchar was launched in another
folder) asks about every tab's background commands too, which stop with it
("This restarts Telchar, which stops 1 background command. Move anyway?",
or, with agents too, "This restarts Telchar and Claude Code, which stops 2
background agents and 1 background command. …"; #219). Switching back to the agent Claude Code still
runs asks nothing. A change made from the phone doesn't ask: Claude Code
goes on as it was, a notice says the change applies once the agents end,
and it applies at the first request after they end.

**An undo or a redo** changes the history Claude Code saw, so
the next prompt needs a new Claude Code process too: while agents run it
asks the same way ("This restarts Claude Code, which stops 2 background
agents. Undo anyway?", Undo or Stay), and also while a finished agent's
report is still to come ("… which cuts short its report on a finished
background agent"). Going ahead stops them, noted "Stopped: Claude Code
restarted for a change"; Stay leaves the history as it was. An agent
started after you agreed isn't covered: it's asked about again. A history
change made elsewhere (an undo from the phone, say) doesn't ask: the next
prompt waits until the agents end, with a notice (`waiting for 1
background agent: …`), and Esc calls the wait off
([D109](decisions/d109.md)).

**Compaction is Claude Code's own** on its own tools
([D119](decisions/d119.md)): Telchar doesn't compact (not at its limit,
not when a prompt is too long), and `/compact` runs Claude Code's own
`/compact` in the same process. Neither restarts Claude Code, so nothing
asks and the background agents go on. While Claude Code compacts, the
busy title says `Compacting…`; then a line says what it came to
(`Claude Code compacted its context (46.7k → 9.6k tokens)`). A prompt
Claude Code still rejects as too long fails with its error. While Claude
Code would start from Telchar's history (after you switched to it from
another model, say), Telchar compacts that history as on any model, and
asks first while agents run; `/compact` then runs Telchar's summary.

### The subagent and shell panel

**↓** on an empty prompt (`session.child.first`, also *Toggle subagent
picker* in the command palette) opens a panel of the session's
subagents and background commands; **←**/**→** switch between its
**Subagents** and **Shell** tabs, **Esc** or **ctrl+c** close it.

- **Subagents** lists the running subagents, the ones they ran nested
  under them (`├─`, `└─`); **ctrl+a** shows the finished ones instead (the
  choice is kept until the UI exits). **↑**/**↓** move
  (`composer.subagent.up`, `.down`; up from the first row closes the
  panel), **Enter** (`composer.subagent.select`) opens the subagent's
  session, and **ctrl+d** (`composer.subagent.interrupt`) interrupts it: a
  subagent runs inside its turn, so this interrupts the turn.
  [Claude Code's background agents](#claude-codes-background-agents) come
  first, marked `background`, with how long they've run and their last
  tool. **Enter** shows one's progress (its type, running time, tokens,
  tool uses, last tool and summary; **Esc** or **←** go back), and
  **ctrl+d**, there or on its row, stops it after asking (Stop or Keep),
  with Claude Code's own stop: the turn goes on, and the transcript says
  it was stopped.
- **Shell** lists the running background commands, one line each.
  **Enter** (`composer.shell.select`) opens a command's output and
  **ctrl+d** (`composer.shell.kill`) stops it.

The output view follows the command's output as it comes (its latest
64 KiB, with escape sequences taken out; earlier output is said to be
left out), with its status (`Running`, `Exited · code 0`, `Killed`, `Timed
out`). **↑**/**↓**, **PageUp**/**PageDown** and **Home** scroll back, which
stops following; **End** or scrolling back down to the end follows again.
**c** copies the command and **o** the output (`OSC 52`); **Esc** goes
back to the panel. Output redirected to files is not shown.

## Session tabs

Sessions open as tabs: `/new` (**ctrl+x n**) starts one in
a tab of its own, and a session picked in `/sessions` opens in a tab, or
shows its tab when it is open. Every tab's session runs on its own: a turn,
its [background commands](#background-commands) and the resumes they bring
go on in a tab that is not shown, each tab keeps its prompt draft, scroll
position and diff viewer, and the prompt history and display settings are
shared.

The strip along the top shows each tab's title after an indicator:

| Indicator | Meaning |
|---|---|
| `⠋` | A turn is running, or Claude Code's background agents are. |
| `!` | A permission request waits for you. |
| `?` | A question waits for you. |
| `•` | Its turn ended since you last looked (red when it failed). |
| `+` | A new session nothing was done in yet. |

`tui.tabs.indicators: "numbers"` shows each tab's number instead. A
permission request or question from a tab that is not shown also says so
in the shown tab (`Tab "Build" needs your permission: alt+shift+↓ goes to
it.`), and **alt+shift+↓** goes to the next tab that is unread or waiting.
When the tabs do not fit, the strip shows a window around the shown one,
with `‹3` and `2›` counting the tabs hidden either side.

**alt+↓**/**alt+↑** (or **ctrl+tab**, in terminals that send it) cycle the
tabs, **ctrl+x 1** to **0** go to tab 1 to 10, and **ctrl+x shift+←/→**
move the shown tab. **ctrl+x w** closes it, stopping its turn, its
background commands and Claude Code's background agents (with background
commands or agents running, it asks first); the tab shown before it comes back (else its right or
left neighbour), and closing the last one leaves a new session.
**ctrl+x shift+t** (or **ctrl+shift+t**) reopens closed tabs, newest
first, where they were. A new
session left with nothing done or typed in it closes by itself.

The open tabs are kept for the next start, one set per folder
(`tui.tabs.scope: "global"` shares one set); a kept tab loads its session
when it is first shown, and is marked `•` when the session changed since
you last looked at it. With `tui.tabs.layout: "vertical"`, the tabs are a
column on the left, each with the project (and the branch, in a worktree)
under its title, when the terminal is at least 106 columns wide and the
diff viewer is closed; narrower, they are the strip. `tui.tabs.mode: "off"`
turns tabs off (see [configuration](configuration.md#session-tabs-tuitabs));
they are on by default except inside the herdr multiplexer. Tabs aren't
clicked or dragged yet, and have no menu; the wheel does nothing over the
strip.

## Projects, worktrees and other folders

`/open` (**ctrl+x o**, `open.menu`) lists
the recent sessions from every folder, then the projects they belong to:
a project is a Git repository's main checkout, and the UI's own folder is
always one (marked `●`). Each session shows its project (with the
worktree or subfolder it is in, `myapp · dashboard`) and how long ago
it was used. Sessions waiting for you come first, marked `?` (a question)
or `!` (a permission request); `⋯` marks one with a turn running and `▪`
one open in a tab. Up to eight recent sessions show with nothing typed;
typing filters sessions and projects, and a whole session ID finds that
session however old it is. The list shows at once what it listed last
time while it is read again.

**alt+↑/↓** jump between the sessions and the projects. **→** on a Git
project (marked `→`) lists its worktrees, its main one first and the UI's
next; **ctrl+n** there makes a new one (a name is optional; blank picks a
random one) and opens it, and **←** or **esc** goes back to the projects.
**enter** opens what is highlighted: a session is continued, a project or
worktree gets a new session.

`/worktrees` (`session.move`, no key by default) lists the project's
worktrees, the UI's first. **enter** opens one with a new session;
**ctrl+m** (or **ctrl+g**, for terminals that send ctrl+m as enter) moves
the session there and continues it; **ctrl+a** makes a new worktree;
**ctrl+d**, pressed twice, removes the one highlighted (not the main one,
nor the one the UI is in; one with uncommitted changes is refused); and
**ctrl+r** reads the list again, keeping the filter. A session whose
folder is gone opens this dialog with `Session location unavailable`,
and the folder chosen (or a worktree made) becomes the session's.

The UI works in one folder at a time, with that folder's configuration,
tabs and files. A session or folder elsewhere closes it and starts it
again there, once no turn is running (interrupt it first). `/new` then
goes back to the folder Telchar was started in; with
`tui.session.new_location:
"inherit"` it stays in the folder opened last (see
[configuration](configuration.md#the-terminal-ui-tui)). Sessions are listed
from the store, so the menu works without Git; worktrees need it.

## The terminal title, notifications and exit

The UI keeps the terminal window's title on the shown
session's: `CS | <title>` (cut to 40 characters), or `Telchar` until the
session has one. `tui.terminal.title: false` leaves the title alone, and
the `terminal.title.toggle` command (unbound by default) switches it off
and on. The title is cleared on exit, and when the terminal hangs up
(`SIGHUP`) the UI closes as on exit.

Short messages (a copied session ID or link, a turn that failed in another
tab) show as toasts at the top right for five seconds; one
shows at a time, with `+N more` waiting behind it. A toast about another
session than the shown one (or its parent or subagents) carries that
session's title. A toast over the cursor hides it.

With `tui.attention` (see
[configuration](configuration.md#notifications-and-sounds-tuiattention)),
the UI tells you when a session needs you: a permission request, a
question, a turn that finished or failed, in any tab. A system
notification (`OSC 9`, or `OSC 777` in VTE terminals, foot and urxvt;
passed through tmux) is shown while the terminal is out of focus, and a
sound plays whatever the focus: the terminal's bell, or a sound file you
configure. A subagent finishing only sounds. Each request notifies once,
and a failed turn does not also notify that it is done. Notification text
is stripped of escape sequences and control characters.

In terminals that show progress reports (Ghostty, Windows Terminal,
ConEmu), the tab or taskbar shows when a session is working and when one
waits for you. It reports one summary for all sessions, with `OSC 9;4`.

On exit the UI prints the session and the command that continues it:

```
  Session   Fix the failing test
  Continue  telchar -s ses_19a4b2c3d4e123abc
```

## Permission modes

Each session tab runs in a permission mode ([D113](decisions/d113.md)),
shown in the header beside the agent and model, and **shift+tab**
cycles them: **Build → Plan → Auto → Build**.

| Mode | Header | What it does |
|---|---|---|
| Build | `⏸ build mode on` | Your rules as they are: what they ask, you're asked. With one of your own primary agents current, the label names it (`⏸ review mode on`). |
| Plan | `⏸ plan mode on` | The `plan` agent: it looks and plans, and doesn't edit. |
| Auto | `⏵⏵ auto mode on` | A classifier model decides what your rules would ask about, instead of asking you ([Auto mode](permissions.md#auto-mode)). On Claude Code's own tools (`claude-agent`) it is Claude Code's own auto mode, and Telchar's classifier judges only Telchar's own tools beside them (MCP servers, the bus). While paused after too many blocks: `⏸ auto mode paused · asking`. |
| Accept edits | `⏵⏵ accept edits on` | Outside the cycle. Edits inside the project run without asking; on Claude Code's route this is its `acceptEdits`. |

- **Plan is the `plan` agent.** Entering it switches to `plan`, and
  leaving it goes back to the agent you had, your own included. **tab**
  still cycles the primary agents: landing on `plan` is Plan mode, and
  the agent it lands on next fills the Build slot.
- **Auto** shows in the cycle only where it is available: on Claude
  Code's own tools, and on Telchar's own providers where a classifier
  model is set (`autoMode.model`) or the session's model is Anthropic's,
  Claude Code's or Fireworks'; never in a
  [read-only](permissions.md#read-only-runs) run or with
  `"autoMode": {"disable": true}`. Elsewhere **shift+tab** skips it. From
  Auto the next press goes to Build. If Claude Code refuses auto mode
  (its account, plan or model doesn't allow it), the mode stays where it
  was and Claude Code's reason is shown.
- **Auto mode's blocks** show in the transcript (`shell blocked by auto
  mode · Destructive git`). After 3 blocks in a row or 20 in the session
  it pauses: the header says `⏸ auto mode paused · asking`, and calls
  are asked about until you approve one. After 3 in a row the ask counts
  down, `blocked in 1:42 unless you answer · ↑/↓ to wait`: unanswered,
  the call is blocked after two minutes, and an arrow key stops the
  countdown.
- **Accept edits** isn't in the cycle: start in it with
  `--permission-mode acceptEdits` or `"permissionMode": "acceptEdits"`,
  or choose it in an answer (below). **shift+tab** from it goes to Plan.
  On Telchar's own tools it lifts a blanket `edit: ask` or `*: ask`
  rule for edits inside the project and for plain `mkdir`, `touch`,
  `mv` and `cp` there; a narrower `ask` rule, a secret-file guard, the
  protected paths (`.git/`, `AGENTS.md` and the rest) and paths outside
  the project still ask ([Accept edits](permissions.md#accept-edits)).
  Subagents run in their session's mode.
- **Mid-turn,** **shift+tab** between Build, Auto and accept edits
  applies at once. A change into or out of Plan switches the agent, so
  it waits for the turn to end and the header shows it as pending
  (`⏸ build mode on → ⏸ plan mode on after this turn`).
- **From a phone** with control of the session, the mode can be changed
  too ([remote protocol](remote-protocol.md#changing-the-agent-model-and-effort)):
  as **shift+tab** changes it: at once, mid-turn too, except into or out
  of Plan, which waits for the turn to end (stopped included), with a
  line in the transcript (`📱 Test Phone chose ⏵⏵ auto
  mode on`). The phone may choose Build, Plan, Auto where it is available,
  or Accept edits, never a mode Telchar doesn't set.
- **Starting mode:** [`--permission-mode`](cli.md) for this run, else
  `"permissionMode"` in the global
  [`telchar.json`](configuration.md#permission-mode), else Build. With
  neither, Claude Code's route leaves the mode to Claude Code's own
  settings and shows the mode it says it is in. A mode that isn't
  available (auto without a classifier model) starts in Build and says
  why. New tabs start in the starting mode; each tab keeps its own.
- **Claude Code's own changes** show too: when Claude Code moves on by
  itself (its plan approval, or its own fallback out of auto), the header
  follows it.
- The key is `permission.mode.cycle` in [key bindings](#key-bindings);
  `agent.cycle.reverse` has no key by default.

## Asks

A permission request is drawn in the transcript, under the last thing the
agent did, with its options pinned above the input box
([D112](decisions/d112.md)):

```
 Shell command
   $ cargo test -p parser

 Do you want to proceed?
 ❯ 1. Yes
   2. Yes, and don't ask again for: shell: cargo test * (this project)
   3. No

 Tab to amend · Esc to cancel
```

- **Enter** answers the highlighted option, and starts on **Yes**. **↑**/**↓**
  move (they stop at the ends), a number answers that option at once (one
  past the last moves the highlight to **No** without answering), and
  **Esc** is **No**. Letters do nothing:
  `permission.allow.once`, `.always` and `.reject` are unbound unless you
  bind them. After upgrading from a Telchar where they answered, the
  first ask that takes keys says so under it, once, unless you have
  bound them again.
- **Tab** on **Yes** or **No** opens a comment under it (`> `): type, and
  **Enter** sends the answer with it, so the model gets "No, and here's
  why" or "Yes, and do this too". **Tab** again closes it and keeps the
  answer unsent. A comment holds at most 4 KiB (a longer paste is cut)
  and shows its last three rows. Option 2 takes no comment, and neither
  does an ask whose answer can't carry one: a tailbus ask takes none, and
  a Claude Code background agent's prompt between turns takes one only
  on No. The footer then doesn't offer **Tab**.
- **Option 2** says exactly what it remembers and where: a rule for this
  project, or, in a turn another session started, `Yes, for this
  session: …`, never saved. A fully literal shell command whose folder
  is only known when it runs (so "always" can save no rule for it)
  offers `Yes, for this session: external_directory: <the command>`: the
  identical request isn't asked again until the session closes, and
  nothing is saved, as Claude Code's "don't ask again this session"
  ([answering a request](permissions.md#answering-a-request), #453). Any
  other request with nothing to remember offers only Yes and No. A Claude Code prompt shows Claude Code's own
  suggestions under option 2; when it suggests nothing, only Yes and No
  (see [Claude Code's own tools](permissions.md#claude-codes-own-tools)).
  When the window is too short to show every line option 2 saves, it
  isn't offered and a row says why.
- **Typing when it comes:** an ask that arrives while you type in the
  input box waits until you pause for a second. Your keys keep going to
  the box, and Enter sends your message, which queues as usual. Its
  options then take keys, after the 300 ms guard. An ask that arrives
  when you last typed more than a second before takes keys after the
  300 ms guard alone, and keys pressed within the guard are dropped:
  they answer nothing and don't reach the input box either. An ask
  shown under a menu or beside the focused diff viewer is never held:
  the keys go to what is in front.
- **What was asked stays:** the request's text wraps whole, a long command
  scrolls with the transcript (scrolled up, a row over the options reads
  `↓ the ask's command is below`, with the key that goes back down), and
  edits show their diff. An option's label takes at most two rows: a
  longer one keeps its start and end and loses its middle to "…". No and
  at least one row of the request always stay in view. Answering leaves one line in
  the transcript: `✓ Allowed once · $ cargo test -p parser`,
  `✓ Allowed, and saved shell: cargo test * for this project`,
  `✓ Allowed for this session · $ HOME=… cd sub && make`,
  `✗ Declined · $ rm -rf target · "use cargo clean"`, or, answered
  elsewhere, `📱 Answered on phone: allowed once · …`.
- **The mouse:** clicking an option answers with it; the transcript,
  the request's text included, can be selected and copied as usual.

See [answering a request](permissions.md#answering-a-request).

**A plan to approve.** On the Claude route, when Claude Code has planned
in its plan mode and asks to start (`ExitPlanMode`), the ask shows the
plan as markdown, not as raw JSON, and offers Claude Code's plan options
([D112](decisions/d112.md)):

```
 Ready to code? Here is Claude's plan:
   …the plan…

 Would you like to proceed?
   1. Yes, and use auto mode
   2. Yes, and accept edits
 ❯ 3. Yes, and manually approve edits
   4. No, keep planning

 Tab to amend · Esc to cancel
```

Each **Yes** approves the plan, and once the turn ends a session in
Telchar's **Plan** agent switches to the Build slot's agent: **use auto
mode** goes on in [Auto](#permission-modes) (offered only where auto mode
is available), **accept edits** in accept edits, and **manually approve
edits** in Build, where each edit is asked about. The mode is set by
Telchar's own switch ([D113](decisions/d113.md)). The highlight starts on
manual approval. An
agent you chose yourself stays; with background agents running, the
switch waits for them without asking, as other agent changes do
([D109](decisions/d109.md)). A plan a headless agent, another session or
one of Claude Code's background agents asks never switches your session,
and neither does an answer that didn't stand (a phone's came first, or
Claude Code withdrew the ask). The ask says who asks when it isn't your
turn, and Claude Code's reason, if it gave one, shows under the plan. **No** keeps Claude
planning; **Tab** adds what to change. The record reads `✓ Plan
approved: edits are approved one by one` (`✓ Plan approved: auto mode
on`, `✓ Plan approved: accept edits on`) or `✗ Kept planning · "…"`. A
plan someone else's turn asks offers only manual approval and No.

**An edit to approve.** Claude Code's file edits (`Edit`, `Write`,
`MultiEdit`, `NotebookEdit`) in your own turn also offer `Yes, allow all
edits during this session (shift+tab)`: **shift+tab** or its number
allows the edit and switches the tab to accept edits. It isn't offered
when edits are accepted already.

**A shell command to approve.** Telchar's own shell asks in your own
turn also offer `Yes, and switch to auto mode` where auto mode is
available and not on ([D112](decisions/d112.md)'s option 3): it allows
the command and switches the tab to Auto, `✓ Allowed · $ … · auto mode
on`. Not for `telchar headless sign`, which only you may approve, nor
for another session's or a headless agent's ask.

**At a step limit you set.** A turn has no step limit unless you set
one with an agent's `steps`, as in Claude Code
([D120](decisions/d120.md)). When a turn reaches one and the model has
just called tools, so it wants another round, Telchar asks (at the limit
after anything else, such as a reply cut off at the output limit, the
summary step runs unasked):

```
 Reached the step limit (50 steps).

 Keep going?
 ❯ 1. Yes, 50 more steps
   2. No, stop and summarize

 Esc to cancel
```

**Yes** goes on in the same turn: nothing is added to the history, the
model is never told about the limit, and the count starts over, so the
next ask comes another block later. **No** runs the summary step: tools
off, the model says what's done and what isn't, and the turn ends with
that. **Esc** stops the turn, as an interrupt does, with no summary. It
takes no comment and remembers nothing. Only a person answers it, here
or on the paired phone, whichever is first: not `--auto`, auto mode, a
rule, a plugin or another session. It waits for an answer as any ask
does. The record reads `✓ Kept going: 50 more steps` or `✗ Stopped at
the step limit: summarizing`. Subagents, `telchar run`, `serve`
clients, editors and automations never ask: they stop at their limit
and say so ([Step limit and resuming](headless.md#step-limit-and-resuming)).

**Questions** are drawn the same way, in the transcript with their
choices pinned above the input box:

```
 ☐ Parser  ☐ Tests  ✔ Submit
 Which parser should the fix target?

 ❯ 1. The streaming parser
      Used by the TUI and the server
   2. The batch parser
   3. Type something

 Enter to select · ↑/↓ to navigate · ←/→ questions · Esc to cancel
```

- **Question:** the `question` tool's questions, Claude Code's
  `AskUserQuestion` (and an MCP server's requests for input) show as a
  form: a tab for each question, ticked `✔` once answered, and a
  **Submit** tab with a summary of the answers. **←**/**→**
  (or **h**/**l**, **Tab**/**Shift+Tab**) move between tabs, **↑**/**↓** (or
  **j**/**k**) between choices, a number picks one, and **Enter**
  (`dialog.prompt.submit`) picks the highlighted one. Where several may be
  picked, **Space** or Enter ticks them (`[✓]`). The last row, **Type
  something**, takes your own text: start typing on it, or press Enter,
  and Enter again to keep it (pasting on a choice question opens it too).
  Free-form questions are a text field. **Esc** closes an answer you are
  typing, or dismisses the form; **ctrl+c** clears the typed answer first.
  A link to open (an MCP server's) says when it is opened (Enter) or copied
  (**c**), and must be confirmed with Enter before the form submits. A
  question that comes while a picker or the help is open waits until it
  closes. Questions taller than the window keep their keys at the bottom
  and scroll to keep the highlighted choice in view. Like a permission
  ask, questions that arrive while you type wait until you pause, and
  keys pressed in their first 300 ms are dropped.
