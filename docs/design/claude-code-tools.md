# Claude Code's own tools on the Claude Code route (D96)

Status: approved by the maintainer, 2026-12-03. Being built.

## Why

On the Claude Code provider, Telchar runs the user's `claude` with every one
of Claude Code's own features turned off: no built-in tools (`--tools=`),
none of the user's settings (`--setting-sources=`), no hooks
(`disableAllHooks`), no MCP servers but Telchar's (`--strict-mcp-config`),
and `--permission-mode=dontAsk`. Claude only sees Telchar's tools, offered
over an in-process MCP server, and Telchar runs and checks each call.

tailbus is removing its bridges for 1.0, including the one that ran headless
Claude Code per request, and points those users at `telchar --headless`
instead. That swaps Claude Code's tools, plugins, skills, hooks, subagents
and slash commands for Telchar's. The maintainer wants them kept.

## What was decided (2026-12-03)

The maintainer's answers:

1. **Claude Code runs its own tools** on the Claude Code route (option A).
   Not chosen: Telchar reading Claude's setup for every model (C), and
   serving Claude Code's tools to other models over `claude mcp serve` (B).
2. **Telchar doesn't check the calls.** Claude Code's own rules (the user's
   Claude settings: allow, deny, ask) decide what runs. When Claude Code
   would ask, Telchar shows the prompt in the terminal or on the phone (or,
   headless, asks over tailbus) and passes the answer back.
3. **One exception, which Telchar controls itself:** the hosting files
   [D92](../../DECISIONLOG.md#d92) protects (`hosting.json`, the host's list
   and folder, its login service, Telchar's own tmux). No agent may change
   them, even with approval, whatever the user's Claude settings say.
4. **Before 1.0.**

## What the user sees

- **The default on the Claude Code provider:** Claude Code's own tools.
  `"provider": {"claude-agent": {"tools": "telchar"}}` opts back into
  Telchar's tools (today's behaviour).
- **In this mode, Claude Code works as it does in its own terminal:**
  - its built-in tools (Bash, Read, Edit, Write, Grep, Glob, WebFetch,
    WebSearch, Agent/Task, TodoWrite and the rest);
  - the user's plugins, skills, hooks, MCP servers (`~/.claude.json`,
    `.mcp.json`), subagents (`.claude/agents`), slash commands, CLAUDE.md
    and permission rules;
  - from `--setting-sources user,project,local` (Claude Code's own
    default), no `--strict-mcp-config`, and no `disableAllHooks`.
- **Prompts look like Telchar's prompts:** Claude Code's permission requests
  come up in the usual permission dialog (and on the phone), and its
  AskUserQuestion questions in the usual question carousel.
- **The transcript shows Claude Code's tool calls** as tool cards: the call,
  its input, its result, Edit/Write diffs. Telchar records them in its
  history as calls the model's side ran (the same `Hosted` parts Anthropic's
  server tools use), so the session reads back, exports and syncs to the
  phone as any other.
- **Headless (`telchar --headless`, tailbus):** a permission request or a
  question becomes an ask to the request's sender (`ask_send`), as
  Telchar's own prompts already do (D91). This is what a tailbus bridge
  user gets instead of the bridge.

## How it works

### Running Claude Code

In this mode the process is started without `--tools=`,
`--setting-sources=`, `--strict-mcp-config` and `disableAllHooks`, and
without `--permission-mode=dontAsk`. It uses the user's own mode (default
`default`). Telchar's in-process MCP server stays, carrying only what isn't
one of Claude Code's own tools: the MCP servers configured in Telchar and,
headless, tailbus's model-facing tools. Telchar's file, shell, search, web
and subagent tools aren't offered: Claude Code has its own.

One request is now a whole agentic loop inside Claude Code: it calls its
tools and continues on its own, and the step ends when Claude Code answers.
The provider streams each tool call and result as it happens (as `Hosted`
parts), so the UI shows them live; abort sends Claude Code's interrupt.

### Permissions: Claude Code's rules, Telchar relays

Claude Code evaluates each call: hooks, then deny rules, ask rules, the
permission mode, allow rules, and finally asks its host (`can_use_tool` on
the control protocol). Telchar answers that request by showing it:

- **The dialog** offers once, for this session, always, or no.
  - "Always" sends Claude Code's own suggestion (`updatedPermissions`), so
    Claude Code saves the rule in the user's Claude settings where it
    suggested, but only the kinds the prompt shows (#208): allow rules
    (`addRules`, `behavior: allow`) and folders (`addDirectories`:
    absolute, with no empty, `.` or `..` step and no control or invisible
    character; shown and sent as the real folder, symlinks resolved; never
    `/`, home or above, by path or in fact, so a link, a firmlink or
    another spelling of home is dropped too), each rebuilt from what its
    lines show. A mode change (`setMode`), rules taken away or replaced
    (`removeRules`, `replaceRules`), a deny or ask rule, a destination
    Claude Code doesn't name, and any kind it adds later are never sent
    ([D108](../decisions/d108.md)).
  - **When Claude Code suggests nothing to save** (most MCP tools), "always"
    sends the narrowest rule for the call instead, as `addRules` with
    `behavior: allow` and `destination: userSettings`, so Claude Code saves
    it in `~/.claude/settings.json` for every folder ([D108](../decisions/d108.md)).
    The rule: an MCP tool's bare name, and the bare name of WebSearch,
    TodoWrite, TodoRead, Agent and Task; the exact command for Bash and
    PowerShell; `Edit(//abs/path)` for Edit, Write, MultiEdit and
    NotebookEdit and `Read(//abs/path)` for Read, one file, never a folder;
    `Read(//abs/folder/**)` for Grep, Glob and LS, naming the real folder
    (symlinks resolved, as for a suggested folder), never `/`, the home
    folder or above, by path or in fact as far as Telchar can tell; `WebFetch(domain:host)` when the
    `url` crate's WHATWG parse and the URL as written agree on the host.
    Where none would match only this call (a `*` in a command; a folder, a
    relative path, `..`, `.`, an empty step or a gitignore wildcard in a
    path; an uncertain host; any other built-in tool), there is no rule
    and only once or no are offered. "For this session" sends the same
    rule with destination `session`.
  - **The prompt shows every rule, where first,** one line each
    (`in this project: allow Bash(npm test:*)`, `in every folder: allow
    mcp__…`). The terminal never sheds these rows; a long rule keeps its
    start and end around "…"; when they don't fit the window, or Claude
    suggests more than four, "always" isn't offered (the key is refused
    too). Where only "for this session" can be answered, each shows as
    `for this session: allow …`. The lines are the request's `save`, so a
    phone's `permission` event and a bus ask to a headless agent's sender
    carry them too (the bus ask also carries the relay's mark, so the
    sender's dialog uses this layout).
  - **On the phone, "always" for these prompts only** (D108, 2026-12-05):
    the `permission` event carries `"always": true`, and the phone's
    `always` saves the same rule as the terminal's. Telchar's own prompts
    keep D42's rule (once, session or no on a phone). The relay marks the
    prompts it asks (a thread-local scope around the ask), so a prompt
    only titled like Claude Code's can't claim it. A bus ask's sender
    still answers once, for this session or no (D24).
  - **Guards still win:** a call Telchar's hook refuses is refused before
    the dialog, so no rule is ever sent for it, and the hook runs before
    Claude Code's rules on every later call.
- **AskUserQuestion** arrives the same way. Telchar shows its questions
  (1–4, with 2–4 options each, multi-select, free text) and answers with
  the input plus `answers`.
- **Waiting:** Claude Code never times out a prompt. Telchar's own prompt
  timeout for phone sessions (`remote.prompt_timeout`) applies, and denies
  when it runs out.

Telchar applies none of its own permission rules, policies, sandbox or
"secret files ask" in this mode; those are the user's Claude settings now.
`/permissions` and the settings that configure Telchar's rules say so when
the mode is on.

### The one thing Telchar controls: the hosting files

The D92 promise has to hold whatever the user's Claude settings allow,
including `bypassPermissions` and allow rules, since a phone-started
session's prompts are answered from the phone.

- **A PreToolUse hook that Telchar registers** denies any tool call that
  would write one of `host::protected_paths()`:
  - Edit, Write, NotebookEdit and the like by their path;
  - Bash by its command text (best effort, as Telchar's own shell check is
    today);
  - MCP tools by any path-like argument.

  Claude Code runs hooks before every permission rule and in every mode, so
  allow rules and bypass can't skip it. It also covers subagents' tool calls
  and plugin tools. A second hook on `PreSkillShellCommand` covers the shell
  commands skills inject, which PreToolUse doesn't see.
- **Registered in-process, over the control protocol** (the SDK's own hook
  mechanism: Claude Code calls back with `hook_callback`), not as a
  settings hook. Of all hooks, only in-process SDK hooks keep running under
  a user's `disableAllHooks` and under managed `allowManagedHooksOnly`.
- **Checked at start:** the `initialize` answer reports `hooks_applied`.
  - If the guard isn't applied, the session falls back to Telchar's tools
    and a notice says why (update Claude Code).
  - The hook's wire format isn't in Claude Code's documentation (only the
    SDK's source has it), so this check, and a test against the Claude Code
    version CI pins, are what keep a Claude Code change from silently
    dropping the guard.
- **Also, as a second layer:** the same paths go to Claude Code as deny
  rules in `--settings`. Those rank above the user's, project and local
  settings, below managed policy.

## What this mode can't do, or does differently

- **Undo and redo.** Telchar snapshots files around its own edit tools.
  Here, snapshots are taken per turn instead (before the request, after the
  answer), so undo restores the files a turn changed, whichever tool changed
  them. Shell side effects aren't undone (as today).
- **Running commands (`/jobs`, the phone's jobs).** Claude Code's background
  shells live in its own process. They aren't listed in Telchar's jobs.
- **Changes view.** Built from the per-turn snapshots, so it still works.
- **Telchar's own agents and modes** (plan, review, its subagent tool).
  Claude Code's own agents and plan mode replace them. A Telchar agent's
  prompt and tool list don't apply in this mode.
- **Models other than Claude.** Unchanged for 1.0: other providers are
  API calls with Telchar's tools, and their server-side protection applies
  as it is. Running other vendors' own agents the same way (OpenAI's Codex
  CLI, Google's Gemini CLI, xAI's if it has one) gets a design for each
  after 1.0 (the maintainer, 2026-12-03).
- **Untrusted folders.** Run headless in a folder the user never trusted in
  Claude Code, Claude Code ignores the project's allow rules. The prompts
  then come to Telchar (and the phone) more often. Telchar doesn't mark
  folders trusted for the user.

## Compaction on Claude Code's own tools (D119)

The maintainer decided on 2026-12-11, in #177 ([D119](../decisions/d119.md)):
"Let Claude Code compact" and "Show a notice".

- **Telchar's compaction is off on this route:** `due_for_compaction`,
  `compacts_before`, background summaries and the compaction after an
  overflow all check `Session::claude_compacts` (Claude Code's own tools,
  not fallen back). Claude Code's auto-compact is the user's setting here
  (`DISABLE_AUTO_COMPACT` is one of the features left to them), so it
  compacts in place, in the same process, keeping its transcript and tool
  context. Telchar's stored history is never summarized.
- **Except while Claude Code would start from Telchar's history**
  (#292's review): `claude_compacts` is false when `Registry::unseen`
  says the next request would start Claude Code at 0 (no record, a
  transcript gone with no process running it, a changed history with no
  boundary to branch at) or catch it up on more than an eighth of the
  window (other models' turns, about four characters a token). That
  message is the history itself, which Claude Code can't compact before
  taking it, so Telchar's ceiling and overflow compaction apply, and the
  terminal asks about background agents as for any compaction. One gate,
  `claude_compacts`, serves all of them.
- **An overflow** fails the turn with Claude Code's error: Claude Code
  already compacts reactively when a prompt is too long, so when the
  error reaches Telchar there's nothing Telchar's summary could add but a
  new process.
- **`/compact`** (`Session::compact`, so the terminal, a phone, `serve`,
  ACP and plugins alike) sets the request option `claudeCodeCommand` to
  `/compact`. The registry prepares the request as usual (the same
  process, the same Claude session) and, when the history adds nothing
  Claude hasn't seen, sends `{"type": "user", "message": {"role": "user",
  "content": "/compact"}}` without `client_composed`, so Claude Code runs
  the command (Claude Code's SDK docs: a prompt starting with `/<name>`
  runs the command; `/compact` reports a `compact_boundary`, or, with
  nothing to compact, a success result saying why). The turn reads every
  message to its result whatever their stamps, and nothing is recorded:
  the record of Claude's session still maps Telchar's whole history, and
  the next request continues with only the new prompt. With no Claude
  session yet, or messages Claude hasn't seen, it fails before sending
  anything (`COMMAND_NO_SESSION`, `COMMAND_BEHIND`) and `compact_for`
  runs Telchar's summary instead. A turn parked on Telchar's tools is
  refused (`COMMAND_MID_TURN`), and a request the registry holds for
  background agents (`HISTORY_HELD`) is refused as `COMMAND_HELD`. It's
  built as a step's request (`Session::step_request`: the output fitted
  to the window), so its launch key is a turn's and it never needs a new
  process; opening it doesn't put Claude-started turns behind it, as it
  adds nothing to Telchar's history.
- **What Claude Code says when it compacts** (2.1.345): `system` `status`
  with `status: "compacting"`; then `status: null` with
  `compact_result` (`success`, or a failure with `compact_error`); then
  `system` `compact_boundary` with `compact_metadata` (`trigger`,
  `pre_tokens`, `post_tokens`, `duration_ms`, the preserved segment);
  then a synthetic user message holding the summary; then the reply. The
  converter turns these into `Event::ContextCompaction` (`Started`,
  `Done`, `Failed`); the session shows `Started` as `Sink::status
  (Some("compacting"))` and the end as `Sink::status(None)` and one
  notice. The synthetic message is a user message without tool results,
  so it's never shown. `post_tokens` also goes to `Sink::context`, which
  moves the terminal's gauge. A failed compaction is told once: a
  command's result adds nothing after its failure.
- **Views:** the terminal's busy title takes the status as its verb
  (`Compacting…`); `telchar run` prints a line on stderr; JSON views
  (phones, `serve`, `telchar run --format json`) get only the notice, as
  a `notice` event.
- **D109's restart rules** no longer apply to `/compact` or a prompt past
  the ceiling here: neither needs a new process. Undo and redo still do.

## Tests

- The arguments each mode passes, and that this mode never passes the
  flags that turn Claude Code's features off.
- Permission relay, with a fake Claude Code on the control protocol:
  - `can_use_tool` to the dialog and back, for once, session, always and
    no;
  - the phone never offered "always";
  - headless becomes an ask;
  - the prompt timeout;
  - AskUserQuestion answers.
- **The guard:**
  - each protected path, by Edit, Write, Bash text and an MCP argument;
  - denied under the user's allow rules, `bypassPermissions` and
    `disableAllHooks`;
  - a missing `hooks_applied` refuses the mode;
  - with a real `claude` when one is installed (skipped otherwise), a write
    to `hosting.json` under `bypassPermissions` is denied.
- Hosted tool parts through history, export, the phone's snapshot, and a
  resumed session.
- Per-turn snapshots and undo.

## Answered by the maintainer (2026-12-03)

1. **Claude Code's own tools are the default** on the Claude Code
   provider; `tools: "telchar"` opts out.
2. **When the guard can't be applied** (an older Claude Code, or the hook
   didn't take), the session falls back to Telchar's tools with a notice
   saying why.

## Read-only runs (D97)

tailbus's review skill runs a reviewer as `telchar --headless` in a
throwaway copy of the change, and needs it kept read-only by the runtime,
not by its brief. The maintainer decided (2026-12-03) on a `--read-only`
flag that holds on every provider, D96's mode included.

- **`--read-only`** works for the interactive UI, `--headless` and
  `telchar run`. It's fixed for the process: nothing in the session
  (`/permissions`, an agent, config, a phone's answer) loosens it.
- **On Telchar's tools,** its rules go on top of everything else:
  - allowed: read, grep, glob, list, webfetch, websearch, question,
    todos;
  - the shell only for the read-only git commands the `review` agent
    allows today (diff, log, show, status and the like, without options
    that write files or run programs);
  - denied: edit, write, patch, other shell commands, MCP tools, jobs,
    subagents, sending on the bus, and reading secret files.
- **In D96's mode, Claude Code's own protection is reused,** not
  Telchar's (the maintainer, 2026-12-03: trusted providers, Anthropic,
  OpenAI, xAI and Gemini, aren't handicapped; their own protection is
  used). Telchar starts Claude Code in its own read-only mode:
  `--permission-mode plan` with only its reading tools
  (`--tools Read,Grep,Glob,WebFetch,WebSearch,TodoWrite`). Telchar's hook
  adds no read-only checks of its own; it still guards only the hosting
  files.
  - **One exception (D108, 2026-12-05):** `--tools` limits only Claude
    Code's built-in tools, and its docs don't say that plan mode stops an
    MCP tool an allow rule covers. So a read-only run's `--settings` also
    denies `mcp__*`, every MCP tool, which removes them from Claude's
    context and outranks any allow rule, such as one "always" saved.
- **`-m` and `--agent` with `--headless`:** both already work; their help
  text says so.

## Building it

Before 1.0, in two PRs: first `--read-only` on Telchar's tools (D97), which
tailbus's review skill needs now; then D96 (the mode, the relay, the
guard on the hosting files, `--read-only` as Claude Code's plan mode, the
per-turn snapshots), with docs
(providers, permissions, remote, tailbus) and the changelog for each.
