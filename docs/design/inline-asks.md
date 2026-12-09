# Permission asks inline, as Claude Code draws them (D112)

Status: **proposed; the maintainer's answers of 2026-12-09 are in
[Answered](#answered-by-the-maintainer-2026-12-09), four questions
still open.** Nothing here is built. Decision:
[D112](../decisions/d112.md). Goes with [D113](../decisions/d113.md)
(auto mode), which adds one option to these asks.

## Why

Every permission ask, Telchar's own and every one Telchar relays from
Claude Code, opens as a box drawn over the transcript, titled
"Permission required" (`draw_modal` and `permission_lines` in
`crates/telchar/src/tui/view.rs`). The box hides what the model just
did, which is usually what you need to read to answer it, and the
transcript can't be scrolled while it's open.

The maintainer, 2026-12-09: "I don't want these popups. I want the
options to appear in-line." The standing rule is "do what Claude does",
so this design follows Claude Code's documented prompt wherever it is
documented, and lists each call it had to make under
[Questions](#questions).

## What Claude Code does (code.claude.com, read 2026-12-09)

- **Layout:** a title naming the kind of call ("Bash command"), the
  description, the command, "Do you want to proceed?", the options, and
  a footer "Tab to amend · Esc to cancel".
- **Options:** `Yes` / `Yes, and don't ask again for: <rule>` / `Yes,
  and switch to auto mode` (Bash prompts only, in manual or acceptEdits
  mode, when auto mode is available, never on a prompt an ask rule or a
  hook forced) / `No`. Some prompts offer only a one-time Yes, when the
  rule couldn't show everything it would allow.
- **Keys:** Enter confirms the highlighted option, Esc is No without a
  comment, ↑ and ↓ move and stop at the ends (no wrap), a number key
  picks that option, and a number past the last option moves to No. `y`
  and `n` were default bindings before v2.1.280 and no longer are. In
  fullscreen an option can be clicked. Shift+Tab on a file prompt picks
  "allow for the session".
- **Comment:** on Yes or No, Tab opens a comment field; Enter sends the
  answer with the comment, Tab closes the field. A Yes comment reaches
  the model after the tool's result. A No comment is the denial's reason
  and the model carries on. No without a comment, in the main
  conversation, stops the turn.
- **Several asks:** a background subagent's asks show in the main
  session, naming the subagent, oldest first. Esc there denies only that
  call.
- **Typing:** keys typed just after sending a message never answer a
  prompt; text being typed in the input box isn't lost; Enter isn't
  taken as answering a prompt that was held back while you typed.
- **Long commands** wrap; nothing is hidden (tabs and invisible Unicode
  are shown).
- **Not documented:** where exactly the prompt sits, scrolling while it
  waits, and the layout of questions and plan approval.

## What asks the TUI shows today

Every ask is a `Modal` in the dialog slot (`crates/telchar/src/tui/app.rs`),
queued in arrival order and never replaced (#204):

| Ask | Today | Source |
|---|---|---|
| Telchar's own tool permission | `Modal::Permission` box, "Permission required" | `Ev::Permission` |
| A turn another session started (bus request, headless agent's ask) | same, "· requested by NAME", **s** for this session ([D24](../../DECISIONLOG.md#d24)) | `Ev::PermissionBy` |
| Claude Code's relayed permission ([D96](../../DECISIONLOG.md#d96), [D108](../decisions/d108.md)), a background agent's included ([D109](../decisions/d109.md)) | same, with "always saves:" rows, `relayed` | `Ev::Relayed` |
| Plan approval on the Claude Code route | a relayed permission titled `ExitPlanMode: {"plan": …}`, the plan as raw JSON | `Ev::Relayed` |
| `external_directory` (reads or changes outside the project) | permission box | `Ev::Permission` |
| `telchar headless sign` run by a model | permission box with the signing plan, once only | `Ev::Permission` |
| The `question` tool, Claude Code's `AskUserQuestion` | `Modal::Question` box, one tab per question | `Ev::Question` |
| An MCP server's elicitation (a form, a URL to open) | `Modal::Question` box | `Ev::Form` |

What stays a dialog, because it answers something you started rather
than something the model asks: pickers (`/model`, `/sessions`, the
`/context-import` cost confirmation), Quit or Stay, `/login`, help,
the panels. A future askpass prompt (`docs/design/askpass.md`) would be
an ask and take the inline layout.

## The design

### Where it sits

An ask is drawn **in the transcript's flow, at its bottom, just above
the input box**, never over the transcript. It has two parts:

- **The body:** who asks, the title, the description, the command or
  path, the edit's diff, and what "don't ask again" would save. It is
  the last thing in the transcript, so it scrolls with it.
- **The choice:** "Do you want to proceed?", the options and the footer.
  It is pinned just above the input box and always in view.

While an ask waits, the transcript above it is still drawn and still
scrolls: PgUp/PgDn, the wheel and the transcript keys move it, and the
view follows the bottom again when you come back to the end. The body
of a long ask is read the same way: scroll up through it. When the
transcript isn't at its end, a one-row marker above the choice says
`↓ the ask's command is below (End)`, so the choice is never answered
without its body reachable. (Claude Code documents none of this; the maintainer chose it on
2026-12-09.)

The input box stays drawn below the ask with its draft as it was,
dimmed, and doesn't take keys while the ask has them. Answering gives
the keys back to the input box with the draft and cursor where they
were.

### The layout

A Telchar shell command in your own turn:

```
 Shell command
 Run the test suite for the parser crate
   cargo test -p parser

 Do you want to proceed?
 ❯ 1. Yes
   2. Yes, and don't ask again for: shell: cargo test * (this project)
   3. Yes, and switch to auto mode
   4. No

 Tab to amend · Esc to cancel
```

- **The title** names the kind of call, as Claude Code's does: `Shell
  command`, `Edit file`, `Write file`, `Read file`, `Fetch`, `Outside
  the project`, `MCP tool · server`, `Subagent`, `Sign agent work`,
  and for relayed asks Claude Code's tool name (`Bash command`, `Edit`,
  `mcp__github__get_issue`).
- **Who asks** heads the body when it isn't the turn on screen,
  unchanged: `asked by the explore subagent · Find the adder`,
  `requested by worker (headless agent)`, `Background agent "Review
  the parser" asks`.
- **The description** is the tool call's own (a shell command's
  `description`, a relayed ask's `decision_reason`), when it has one.
- **The command or path** wraps in full. Control characters are escaped
  and long runs of spaces or blank lines counted, as now (`\x1b`,
  `\u{202e}`, `␣×700`), so nothing can hide in it. Edits show their
  diff, as now.
- **Option 2 says exactly what it saves and where**, so the "always
  saves" line becomes the option itself:
  - Telchar's own ask: the rule and `(this project)`, since "always"
    saves for the project ([saved approvals](../permissions.md#saved-approvals)).
  - A turn another session started: `Yes, for this session: shell:
    cargo test *` ([D24](../../DECISIONLOG.md#d24)). Never saved.
  - A relayed Claude Code ask ([D108](../decisions/d108.md)): **only
    what Claude Code itself suggests.** Each of its shown suggestions
    (`addRules` allow rules, `addDirectories` folders, filtered as #208
    and #226 made them) on its own row under the option, where first:
    ```
       2. Yes, and don't ask again for:
            in this project (local settings): allow Bash(cargo test:*)
    ```
    or `for this session: allow …` where only that can be answered.
    D108's rules for these rows hold: never dropped for room; a long
    rule keeps its start and end around "…"; when they can't all fit in
    the choice's rows (the window less four rows of transcript), or
    there are more than four, option 2 isn't offered, and a dim row says
    why.
    A suggestion that is only a folder (`addDirectories`, no
    `addRules`) is still offered
    ([Q9](#q9-a-folder-only-suggestion-from-claude-code), default,
    pending maintainer).
  - **A relayed ask Claude Code suggests nothing for** (no shown
    `permission_suggestions`, as for most MCP tools): **no option 2 at
    all**, only a one-time Yes and No, as Claude Code's own dialog
    does. This **amends D108**, decided by the maintainer on 2026-12-09:
    Telchar no longer makes its own rule for the call (D108's fallback,
    `fallback_rule` in `crates/telchar-ai/src/claude_agent/relay.rs`:
    the exact command, the one file, the folder searched, the domain or
    the tool's name, saved to `~/.claude/settings.json` "in every
    folder"). So `always_updates` returns Claude Code's shown suggestions
    when there are any (up to four lines, as now) and otherwise nothing;
    the `fallback_rule` branch and its `userSettings` destination go.
    The same holds for "for this session" (another session's turn, a
    headless agent's ask), which sends the same updates with destination
    `session`: with no suggestion, there is nothing to offer. The phone's
    `permission` event then has an empty `save` and no `always: true`.
    Rules saved earlier by the fallback stay in the user's Claude
    settings until removed with Claude Code's `/permissions`; Telchar
    doesn't touch them. Why: one session left about nine exact-command
    rules in `~/.claude/settings.json` that would never match again.
  - Nothing to remember for Telchar's own asks (no rule matches only
    this call), or the signing plan: no option 2, only Yes and No, as
    Claude Code does.
- **Option 3** comes from [D113](../decisions/d113.md): only for a shell
  command (or a relayed Bash command), in Build or accept edits mode,
  when auto mode is available, and never for an ask that a configured
  `ask` rule, a secret-file guard, `telchar headless sign` or `telchar
  models swap` forced, nor for a turn another session started. Without
  D113 it doesn't exist.
- **Edit and write asks** (Telchar's and relayed) offer, as Claude
  Code's file prompts do, `Yes, allow all edits during this session
  (shift+tab)`, which switches the session to accept edits, a mode
  outside D113's Shift+Tab cycle that only answers like this one, a
  flag or config reach.
  Telchar's own `don't ask again` for the file stays beside it.
- **The footer** is `Tab to amend · Esc to cancel`, plus `· 2 more
  waiting` when other asks wait.

### Keys

| Key | Does |
|---|---|
| **↑** / **↓** | Move between options. They stop at the first and last; no wrap. |
| **Enter** | Answer with the highlighted option. |
| **1**…**9** | Answer with that option. A number past the last option moves the highlight to No (it doesn't answer). |
| **Esc** | No, without a comment. |
| **Tab** | On Yes or No: open the comment field. In it, Tab closes it. |
| **Shift+Tab** | On an edit or write ask: "allow all edits during this session". Elsewhere nothing. |
| a click | In mouse mode ([D22](../../DECISIONLOG.md#d22)), on an option: answer with it. |
| **PgUp** / **PgDn**, wheel, transcript keys | Scroll the transcript, the ask's body with it. |

The highlight starts on **Yes**, as Claude Code's does, so Enter alone
approves once. This reverses Telchar's "Enter rejects" rule
(decided 2026-12-09); the guards below are what
keep a stray key from answering.

**The comment field.** Tab on Yes or No opens a one-line field under
the option (`> `), which takes typing and pastes (first line only, as
the feedback does now). Enter sends the highlighted answer with the
comment; Tab or Esc closes the field and keeps the ask. Then:

- **No with a comment** is today's "type feedback to reject": the model
  gets "The user declined this request and said: …" and carries on.
- **No without one** (Esc, or Enter on No) stops the turn, as now
  (`DeclineWatch`, and D96 for Claude Code). A background agent's or
  background subagent's ask never stops anything: only that call is
  denied ([D109](../decisions/d109.md)).
- **Yes with a comment** (new): the call runs, and the comment reaches
  the model after the tool's result, as a line of the result
  (`The user approved this and said: …`). On the Claude Code route the
  allow answer can't carry text; Telchar sends the comment as a user
  message queued for after the call
  ([Q5](#q5-a-yes-comment-on-the-claude-code-route)).

**What changes for the old keys.** `y`, `a` and `n` (and `s` in another
session's turn) stop being default bindings, as Claude Code dropped `y`
and `n`. The keymap ids `permission.allow.once`, `permission.allow.always`
and `permission.reject` stay, default `none`, so whoever wants the
letters back binds them in `tui.keybinds`; a bound letter then answers
as before. Typing a letter in an ask no longer starts feedback: it does
nothing, so a word typed at the wrong moment can't answer or comment.
`s` becomes option 2 in another session's turn. `telchar run`'s
terminal prompt (`[y/a/v/N]`) isn't part of this change.

### Typing ahead

Claude Code's rules, kept with Telchar's guard:

- **The 300 ms guard stays** ([D42](../../DECISIONLOG.md#d42), S10):
  keys pressed as an ask appears or is replaced answer nothing.
- **An ask that arrives while you type is held back.** When a key went
  to the input box in the last second, a new ask is drawn but doesn't
  take keys: its choice is dim with `finish typing: it takes keys when
  you pause`, and keys keep going to the input box. It takes keys after
  one second without a key, and the 300 ms guard then starts.
- **Enter while it's held back** does what Enter does in the input box
  (send, or queue for after the turn, as now); it never answers the ask.
- **Nothing typed is lost:** the draft stays in the input box through
  every ask, and answering gives it back as it was.

### Several asks

Unchanged in order and kind: one ask has the keys, oldest first, and
the rest wait (`slot.prompt`, never replaced). The footer says how many
wait. Each names who asks. A withdrawal or a phone's answer settles only
its own ask.

### After an answer

The ask leaves a one-line record in the transcript, so you can see what
you answered when you scroll back:

```
 ✓ Allowed once · $ cargo test -p parser
 ✓ Allowed, and saved shell: cargo test * for this project
 ✗ Declined · "use the workspace's test alias"
 📱 Answered on Phone: allowed once · $ cargo test -p parser
```

Claude Code shows the call's own row after an answer and no separate
record; Telchar keeps one because its phone and bus answers need saying
(decided 2026-12-09).

### Withdrawals, timeouts and phones

Unchanged in meaning, moved into the inline ask:

- **First answer wins** ([D42](../../DECISIONLOG.md#d42)): a phone's
  answer closes the inline ask and leaves `📱 Answered on Phone` in the
  record; `remote.prompt_timeout` refuses it as now
  ([D44](../../DECISIONLOG.md#d44)).
- **A withdrawn ask** (Claude Code takes it back, #203; a headless agent
  stops waiting) closes with `Claude Code withdrew the prompt: nothing
  was answered.`; one still waiting behind it goes without a word. The
  withdrawal wins over an answer given but not yet sent, and over a stop
  noticed after it (#238, #249/#250): the record shows the answer and
  then the notice.
- **The phone and the gateway** keep the same `permission` and
  `question` events and answers ([remote protocol](../remote-protocol.md#answering-prompts));
  how the app draws them is the app's. Two additions, behind a feature
  flag `ask_comment`: the answer may carry a `comment` on once,
  session and always as well as reject; and the event carries
  `options`, the option labels as the terminal shows them, so a phone
  can show the same wording. D108's `always: true` and D42's "always only
  at the terminal" for Telchar's own asks are unchanged.
- **Headless agents' asks** reach the sender's TUI as inline asks headed
  `requested by NAME (headless agent)`, with option 2 as "for this
  session" ([D24](../../DECISIONLOG.md#d24)).

### Questions the model asks

The `question` tool, Claude Code's `AskUserQuestion` and MCP
elicitations use the same place and keys. Claude Code documents no
layout for them; inline was decided 2026-12-09:

```
 ☐ Parser  ☐ Tests  ✔ Submit
 Which parser should the fix target?
 ❯ 1. The streaming parser
      Used by the TUI and the server
   2. The batch parser
   3. Type something

 Enter to select · ↑/↓ to navigate · ←/→ questions · Esc to cancel
```

- One row of tabs when there are several questions (as the form has
  now); ←/→ move between them. Tab and Shift+Tab keep moving between
  tabs inside a question, as the form does today.
- Choices numbered; a number picks; multi-select ticks with Space or
  Enter (`[✓]`); the last row takes your own text.
- An MCP form's fields and a URL to open keep their present behaviour.
- Esc dismisses, as now: for Claude Code that stops its turn (D96).

### Plan approval

On the Claude Code route, `ExitPlanMode` is relayed as a permission
titled with raw JSON. Inline, the plan is drawn as markdown in the body
(it scrolls with the transcript), and the choice offers Claude Code's
own plan options, as its terminal shows them though its docs don't
list them (decided 2026-12-09):

```
 Ready to code? Here is Claude's plan:
   …the plan, as markdown…

 Would you like to proceed?
 ❯ 1. Yes, and use auto mode
   2. Yes, and accept edits
   3. Yes, and manually approve edits
   4. No, keep planning

 Tab to amend · Esc to cancel
```

Option 1 shows only when auto mode is available (D113). Each Yes allows
the call and sets the mode through Telchar's own mode switch (D113),
never by sending a `setMode` suggestion, which D108 still drops:
option 1 to Auto, option 2 to accept edits (outside the Shift+Tab
cycle; dropped if D113's Q5 drops that mode), option 3 to Build. No
with a comment tells Claude what to change. Telchar's own `plan` agent
has no plan-exit tool, so nothing changes for it.

### What stays absolute

The [D92](../../DECISIONLOG.md#d92) hosting-files guard and read-only
runs ([D97](../../DECISIONLOG.md#d97)) refuse before anyone is asked, as
now, so no inline ask appears for them.

## How it's built

- **`view.rs`:** `permission_lines` becomes two functions, the body's
  lines (added to the transcript's lines after the last entry) and the
  choice's (laid out above the input box, its height taken from the
  transcript area). `draw_modal` stops handling `Permission` and
  `Question`. D108's fit check moves to the choice's height.
- **`app.rs`:** the dialog slot keeps prompts as it does now (queue,
  covers, `open_after_prompts`), but a prompt is drawn inline rather
  than in the dialog box; a dialog you open (a picker) still covers the
  screen and the ask waits under it as now (#204). `Modal::Permission`
  gains a `cursor` and a `comment: Option<String>`; `feedback` goes.
  Key handling for both kinds follows the table above.
- **The typing hold:** the time of the last key sent to the input box,
  checked when a prompt is shown.
- **`permission::Reply`:** `Once` and `Session` and `Always` gain an
  optional comment; the gate adds it to the tool's result.
- **Remote protocol:** `comment` on answers, `options` on events,
  feature flag `ask_comment`.
- **`relay.rs`:** `always_updates` returns Claude Code's shown
  suggestions or nothing; `fallback_rule`, `fallback_rule_at` and their
  `userSettings` reply go, with D108's fallback tests replaced by tests
  that such an ask offers only Yes and No (D108 amended).
- **Keymap:** `permission.allow.once`, `permission.allow.always` and
  `permission.reject` default to `none`; new ids
  `permission.amend` (tab) and `permission.edits_session` (shift+tab).
- **The mouse:** a click on an option row answers ([D22](../../DECISIONLOG.md#d22)
  marks rows as it does the tool groups).

## Tests

- **Regression:** every ask kind in the table renders inline with the
  transcript still drawn above it; the e2e tests that wait for
  `Permission required` wait for `Do you want to proceed?` instead.
- **Keys:** Enter answers the highlighted option; ↑ at the top and ↓ at
  the bottom stay put; numbers pick; a number past the last moves to
  No without answering; Esc is No without a comment and stops the turn;
  Tab opens and closes the comment; Yes and No with comments reach the
  model; a background agent's Esc doesn't stop the turn.
- **Typing ahead:** keys within 300 ms of an ask answer nothing; an ask
  arriving while typing is held until a 1 s pause; Enter while held
  sends the draft and leaves the ask open; the draft survives every ask.
- **D108 as amended:** a relayed ask with no shown suggestion offers
  only Yes and No, in the terminal, for another session's turn and on
  the phone (empty `save`, no `always: true`), and its reply sends no
  `updatedPermissions`; one with Claude Code's suggestions shows and
  sends exactly those. Option 2's rows never drop; long rules keep start and end;
  too many or too tall rules hide option 2 and say why; peer asks say
  `for this session`.
- **Security:** escaped controls and bidi characters in a command, the
  title and option 2's rule; a 10,000-character command wraps whole and
  is reachable by scrolling; a bound `y` still answers once; a stray
  letter answers nothing.
- **Races:** a phone's answer, a timeout and a withdrawal close the
  inline ask with their records; the withdrawal-after-answer and
  stop-after-withdrawal orders of #238 and #249 hold.
- **Edge:** a window 10 rows tall still shows the choice and at least
  one row of body; resizing while an ask waits; several asks with a
  picker opened over them.

## Docs

`docs/interactive-ui.md` (the dialogs section becomes "Asks"),
`docs/permissions.md` ("Answering a request" and Claude Code's own
tools), `docs/remote-protocol.md` (`comment`, `options`), and a
changelog fragment when it's built.

## Building it

One stage: the inline layout and keys for permissions and questions
together, with the plan approval layout; the remote protocol additions
in the same pull request. Option 3 and the Shift+Tab option arrive with
D113's first stage.

## Answered by the maintainer (2026-12-09)

- **Enter starts on Yes,** as in Claude Code (was Q1, option A). The
  300 ms guard and the typing hold are what keep a stray key from
  answering.
- **The body sits in the transcript and the choice is pinned above the
  input box** (was Q2, option A).
- **Questions go inline** (was Q3, option A).
- **Plan approval goes inline:** the plan shown as markdown, with
  Claude Code's plan options (was Q4, option A).
- **A one-line record goes in the transcript after each answer** (was
  Q6, option A).
- **On Claude Code's route, a relayed ask Claude Code suggests no rule
  for offers only a one-time Yes,** and D108's fallback rule goes (see
  [the layout](#the-layout)).

## Questions

Not answered yet. Each recommendation is the **default, pending
maintainer**: it's what gets built unless the maintainer decides
otherwise.

### Q5. A Yes comment on the Claude Code route

- **A (default, pending maintainer):** sent as a user message queued
  for after the call, since Claude Code's allow answer carries no text.
- B: Yes comments only for Telchar's own asks; on the Claude Code route
  Tab on Yes isn't offered.

### Q7. The old letter keys

- **A (default, pending maintainer):** `y`, `a`, `n`, `s` unbound by
  default, the ids kept for rebinding, and a one-time tip the first
  time an ask shows after upgrading (`y/a/n are gone: Enter, numbers,
  Esc`).
- B: keep `y`, `a`, `n` bound alongside the numbers.

### Q8. The typing hold's pause

- **A (default, pending maintainer):** one second without a key.
- B: until the input box is empty or sent.

### Q9. A folder-only suggestion from Claude Code

When Claude Code's only shown suggestion for a relayed ask is
`addDirectories` (a folder it may work in), with no `addRules`:

- **A (default, pending maintainer):** still offered as option 2
  (`add folder /x`), since it is Claude Code's own suggestion, as
  `always_updates` treats it today.
- B: treated like no suggestion: only a one-time Yes and No.

## Sources

- Claude Code permission prompts and modes:
  https://code.claude.com/docs/en/permission-modes
- Claude Code permissions and rules:
  https://code.claude.com/docs/en/permissions
- Claude Code interactive mode and keys:
  https://code.claude.com/docs/en/interactive-mode
