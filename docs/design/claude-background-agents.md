# Claude Code's background agents outlive their turn (D109)

Status: proposed, 2026-12-05. That background agents keep running is the
maintainer's decision of 2026-12-05 ("Keep them alive"); the rest of this
design waits for his answers to the [open questions](#open-questions) and
his approval to build.

## Why

On Claude Code's own tools ([D96](../../DECISIONLOG.md#d96)), the model can
start a subagent in the background: an `Agent` call with
`run_in_background: true`. In Claude Code's own terminal the call returns at
once, the turn ends, and the agent keeps working until it finishes or the
session closes. Its prompts come up while the person does something else,
and when it ends Claude Code wakes the conversation with the agent's report.
The maintainer decided that Telchar does the same.

Today it doesn't, for four reasons:

1. **Prompts after the turn are refused.** Telchar registers the relay for
   Claude Code's `can_use_tool` only while a turn runs
   (`run_steps` in `crates/telchar-core/src/session.rs`). A background
   agent asking permission after that gets `relay::NOBODY`.
2. **The process is stopped under it.** A session's `claude` stops after
   `Timing::idle` (5 minutes) without requests
   (`crates/telchar-ai/src/claude_agent/mod.rs`), or earlier when the pool
   needs its slot (`Registry::make_room`). `Session::stop` interrupts and
   closes Claude Code's input, which kills every running background task.
3. **Esc kills them too.** Telchar's abort sends Claude Code's
   `interrupt`. Unless the host declares `perTaskStopAffordance` when it
   starts Claude Code, an interrupt kills background agents as well as the
   turn (below). Telchar doesn't declare it.
4. **The turn Claude Code starts by itself is misread.** When a background
   agent ends, Claude Code runs a turn of its own with the agent's report.
   Telchar's reader puts messages only into the turn Telchar opened. The
   next `Session::begin` opens a fresh turn into which the rest of Claude
   Code's own turn falls, so `read_step` can take that turn's `result` for
   the reply to Telchar's prompt.

## What Claude Code says (2.1.337)

Read from the strings in the release CI pins: the SDK's message schemas,
their descriptions, and print mode's queue. None of it is in Claude Code's
public documentation, so the first step of building records each of these
against the pinned version, as D96 did for the guard's hook.

- **Task events,** each a `system` message with `task_id` and, where it
  applies, `tool_use_id` (the `Agent` call that started it):
  - `task_started`: `description`, `subagent_type`, `task_type`
    (`local_agent`, `local_bash`, `local_workflow`, `monitor`, `mcp_task`,
    …), and `is_backgrounded` (true for a background agent; false for one
    the calling turn waits on).
  - `task_progress`: `usage` (tokens, tool uses, duration),
    `last_tool_name`, and a `summary` when progress summaries are on.
  - `task_updated`: a `patch` of what changed: `status` (`killed`
    included), `is_backgrounded` (a foreground agent moved to the
    background), `end_time`, `description`.
  - `task_notification`: the task ended: `status` (`completed`, `failed`,
    `stopped`), `summary`, `output_file`. A subagent that finished a turn
    but waits for agents it started itself sends `completed` with
    `summary_ends_in_waiting_note`: it hasn't ended.
- **The model's copy** is a user message with `<task-notification>` XML,
  which Claude Code queues with priority `next`.
- **In print mode with stdin open** (how Telchar runs it), Claude Code
  takes the queued notification and runs a turn by itself: assistant
  messages, tool calls and a `result`, with no user message on stdout.
  Several notifications that land together can share one turn. If a
  user message arrives first, the notification joins that turn instead.
- **`perTaskStopAffordance`** in the `initialize` request declares that
  the host can stop one task (the `stop_task` control request, with its
  `task_id`). With it, an interrupt on an open-input session spares
  running background agents and stops only the turn. Without it, the
  interrupt kills them, so that a host with no way to stop a runaway agent
  can't leave one running.
- **`can_use_tool`** carries an optional `agent_id`: the subagent asking.
- **On resume after its process died,** Claude Code tells the model which
  background agents the earlier process left unfinished ("orphaned by
  previous process exit").

## Knowing what runs

The `claude_agent` session keeps a **task table** per process, fed by the
one reader that already takes every message, whether a turn is open or not:

- a row per `task_id` from `task_started`, with its kind, description,
  subagent type, the `Agent` call's id, when it started, and the latest
  progress (tokens, tool uses, last tool, summary);
- **running** until its `task_notification` (without the waiting note) or
  a `task_updated` with status `killed`;
- **background** when `is_backgrounded` is true, or a later patch set it.

**What keeps a process alive** is a running background task whose kind is
`local_agent` or `local_workflow`: work that ends. Background shells and
monitors are listed but don't keep it alive ([Q4](#q4-which-tasks-keep-the-process-alive)).

The registry exposes, per Telchar session, the running background agents
and a change signal. The core `Session` passes them on beside its own
background commands (`background_running`), so every front end reads them
the same way.

### What the person sees

- **The transcript:** the `Agent` call's card says "running in the
  background" with its description, and updates when it ends: its
  status, its summary, how long and how many tokens it took. A
  `failed` or `stopped` agent says so in the card.
- **The status line:** `1 background agent running`, beside the
  background commands' count (`2 background agents and 1 background
  command running`).
- **The tab strip:** a tab whose session has background agents shows it,
  as it shows a running turn, so a tab that isn't shown still says so.
- **The subagent panel** (↓ on an empty prompt): its **Subagents** tab
  lists background agents first, marked `background`, with their elapsed
  time and last tool. **Enter** shows the agent's progress (its summary
  and the card); **ctrl+d** stops it after a yes/no, with `stop_task`, and
  says so in the transcript. It doesn't interrupt the turn.
- **The phone** (the remote protocol, a new `agents` capability):
  - each session in `GET /v1/sessions` and its info line has `agents`:
    how many background agents run, so the session list can show it;
  - `GET /v1/sessions/{id}/agents` lists them (`id`, `description`,
    `type`, `started`, `tokens`, `tool_uses`, `last_tool`, `summary`),
    answered by the process holding the session, as `jobs` is; a closed
    session has none (409 `closed`);
  - `POST /v1/sessions/{id}/agents/{aid}/stop` stops one, audited as
    `agent_stopped`;
  - events `agent_started`, `agent_progress` (at most one every 10
    seconds per agent, and not sent in low data mode) and `agent_ended`
    (`status`, `summary`).
- **`telchar session list`** reads the session database, not the
  processes. So the process holding a session records its running
  background agents there (a small table: session, task id, description,
  started, and the holder's pid and start time), and removes each row when
  the agent ends and all of them when it closes. The list shows
  `· 2 background agents running` after the session, and `--json` has
  `background_agents`. A row whose holder is gone (a crash) isn't counted,
  and is cleared when next read.

## Keeping the process alive

- **The idle timer waits.** A process is idle only with no turn and no
  running background agent. When the timer fires on a process that has
  one, it doesn't stop it; the agent's end arms the timer again, so 5
  minutes after the last one ends (and no turn ran) it stops as today.
- **Eviction skips it.** `make_room` stops a spare, then the least
  recently used idle process, as today; a process with background agents
  isn't idle, so it's never stopped for room.
- **The cap.** Such a process holds its slot (`max_processes`, default
  4) as a running turn does. A request that finds every slot held waits
  `Timing::queue` (2 minutes), as it does now, then fails with a message
  that names the sessions holding background agents and how to stop them
  (the panel's ctrl+d, or the phone). No other limit applies
  ([Q5](#q5-a-cap)).
- **Esc spares them.** Telchar declares `perTaskStopAffordance` in its
  `initialize` request on Claude Code's own tools. Esc then interrupts the
  turn only, as in Claude Code's terminal; the panel's ctrl+d and the
  phone's stop are the per-task stop that declaration promises.
- **A change that needs a new process** (another agent's system prompt,
  a different tool list, the folder after a worktree move, the output
  limit; the model and effort change on the running process) would end
  the agents. Telchar asks first ([Q6](#q6-a-change-that-needs-a-new-process)).
- **The guard is unchanged.** Claude Code calls Telchar's PreToolUse and
  PreSkillShellCommand hooks for every call, a background agent's
  included, and the handler answers them whether a turn runs or not. The
  [D92](../../DECISIONLOG.md#d92) hosting files stay protected.
- **Telchar's own MCP tools** (the local bus, MCP servers configured in
  Telchar) run only inside Telchar's steps. A background agent calling one
  between turns gets an error saying they are for the main conversation,
  and is never left waiting.

## Prompts between turns

The relay is registered for as long as a front end holds the session, not
for one turn: the front end keeps the registration beside the session's
background commands (as it keeps `jobs` across a rebuild for undo, a
model switch or a cancel), and drops it when it lets the session go. The
turn's own prompts work as today.

A background agent's prompt is headed with the agent: **Background agent
"Review the parser" asks: Bash `cargo test`**, by the request's
`agent_id` matched to the task table, so nobody mistakes it for the turn
on screen. Answers are D96's (and [D108](../decisions/d108.md)'s "always").

Who answers, by where the session is open
([Q2](#q2-who-answers-between-turns)):

| The session is | Who answers | With nobody to answer |
|---|---|---|
| Open in the terminal UI (any tab) | The UI, as its usual prompt; a phone with control too | Waits, as Claude Code's own terminal does |
| A background session ([D92](../../DECISIONLOG.md#d92)) the phone has | The phone with control, or anyone attached | Refused after `remote.prompt_timeout` (30 minutes) |
| In `telchar serve` | A client on the session's events stream | Refused after the 30-second wait (or `remote.prompt_timeout`) |
| In an editor (ACP) | The editor, through `session/request_permission` | Refused when the editor can't take it |
| A headless agent's ([D101](../../DECISIONLOG.md#d101)) | The sender of the request that started the agent, while that request stays open | Refused |
| `telchar run` | As its turn's prompts: refused unless `--auto` approves | Refused |
| Closed | Nobody: its process stopped with it, and its agents with it | — |

**The refusal with nobody to answer** says `Nobody can approve this now`,
with what to do (don't retry it, carry on without it, or say in the report
what couldn't be done, as [D100](../../DECISIONLOG.md#d100)'s advice), and
is sent with `interrupt: false`, so the agent goes on. It is a new text
beside `relay::NOBODY`, which stays for the turn's own case. A question
nobody can answer is refused the same way. A person's own refusal works as
D96 says: without a reason it stops the asker. The recording step checks
that an `interrupt: true` answer to a background agent's prompt stops only
that agent; if it stops more, Telchar answers with `interrupt: false` and
stops the agent with `stop_task`.

**Headless agents and `telchar run`** keep the request open while its
background agents run: the response (or `run`'s output and exit) waits
until they end and the turn their reports start is over, as `run` already
waits for background commands. Their asks then go to a sender still
waiting for the answer, which the broker allows. A headless agent sends a
progress note (`waiting for 2 background agents`) so the sender sees why.

## When an agent ends between turns

Claude Code runs a turn of its own with the report. Telchar can't stop it
from doing so, only choose how to show it ([Q1](#q1-the-turn-a-finished-agent-starts)).
The recommendation is to **adopt it as a resumed turn**, as Telchar already
resumes an idle session when one of its own background commands finishes:

- The reader notices messages arriving with no Telchar turn open and marks
  a Claude-started turn. The front end sees it as it sees a finished
  background command (`idle_wake` returns `Resume`) and calls
  `resume_background`, which on this route reads the turn Claude Code
  already runs instead of sending a prompt.
- It is shown live as any turn, headed `background agent "Review the
  parser" finished`. `telchar serve` ends it with `done` and `resumed:
  true`, the phone's `turn_start` has `origin.kind: "resumed"`, and ACP
  streams it as its resumed turns. **Esc** interrupts it, sparing other
  agents.
- **History stays in step.** The notification Claude Code gave its model
  isn't on stdout, so Telchar reads it from Claude Code's transcript (which
  [`history`](../../crates/telchar-ai/src/claude_agent/history.rs)
  already reads for checkpoints) and records it as a message of its own
  before the turn's reply, marked as the agent's report. The next request
  then matches Claude's transcript and continues the session instead of
  branching it.
- **A prompt sent meanwhile** waits for that turn to end, as a prompt
  behind a resumed turn does today. A prompt that reaches Claude Code
  before it took the notification carries the notification in its own
  turn; Telchar records the report the same way.
- **After an interrupt,** Telchar's own background commands hold their
  resume until another one finishes. Claude Code doesn't hold, so its
  turn is shown anyway.

## Leaving with agents running

Claude Code is a child of the Telchar process that holds the session, and
it needs that process to answer its prompts and hooks. The agents can't
outlive it.

- **Quitting the UI asks** ([D93](../../DECISIONLOG.md#d93)'s question,
  extended): `2 background agents are running. Quit anyway?` with Quit
  ("Stop them and go") or Stay. `/upgrade` asks the same.
- **Closing a tab** with background agents running asks too: `Close this
  tab? 1 background agent is running in it.` (Closing a tab stops its
  background commands without asking today; [Q3](#q3-leaving-with-agents-running)
  asks whether those join.)
- **What stopping does:** Telchar stops each agent with `stop_task`, then
  the process as today, and records in the session that they were stopped
  ("Stopped: Telchar closed the session"), so the cards and the phone say
  so. When the session is resumed, Claude Code tells its model which
  agents didn't finish; Telchar shows that turn like any other.
- **A signal or a crash** kills the process without the record; the
  database rows are cleared when next read, and the resume says the rest.
- **Not chosen:** leaving Claude Code running after Telchar exits. Nobody
  could answer its prompts or see its reports, and the next Telchar would
  start a second process on the same Claude session.

## Other modes

- **Headless agents (D101):** as above, the request stays open until its
  background agents end, and their asks go to its sender. A headless
  agent's service keeps the process; stopping the service (`telchar
  headless`'s dashboard) stops them, and its confirmation says so.
- **`--read-only` (D97):** Claude Code runs with only its reading tools
  (`--tools Read,Grep,Glob,WebFetch,WebSearch,TodoWrite`) in plan mode, so
  no agent can be started. Nothing changes; a test holds it.
- **The phone host (D92):** a background session is the ordinary UI in
  Telchar's tmux, so its agents run as in a terminal, with nobody
  attached. Its prompts go to the phone with control. The host's limit
  counts sessions, not agents. A phone's stop of a background session with
  agents running stops them; the app can warn from the session's `agents`.
  After a reboot the host reopens the session; its agents are gone, and
  the resume says so.
- **`tools: "telchar"`:** Telchar's own tools, where subagents run inside
  the call. Nothing changes.

## Open questions

Each has a recommended option.

### Q1. The turn a finished agent starts

Claude Code starts it by itself; Telchar decides only how it's shown.

- **A (recommended): adopt it as a resumed turn,** shown live and
  interruptible, as Telchar's own background commands already resume an
  idle session (TUI, `serve`'s `resumed: true`, ACP).
- B: hide it and show its reply when the person next looks or sends a
  prompt. The tokens are spent anyway, and its own prompts would arrive
  with nothing on screen to explain them.

### Q2. Who answers between turns

- **A (recommended): the table above.** The terminal waits as Claude
  Code's terminal does; the phone and `serve` use their prompt timeouts;
  headless and `run` keep the request open so the sender can answer;
  nobody to answer is `Nobody can approve this now` with `interrupt:
  false`.
- B: the same, except headless and `run` answer at once, and their
  agents' later prompts are refused and their reports dropped. Simpler,
  but a tailbus caller would get an answer that says work is still going
  and never hear the end of it.

### Q3. Leaving with agents running

- **A (recommended): ask before quitting, upgrading or closing a tab
  that has background agents; stop them with a clear record.** Closing a
  tab also asks for its background commands, which it doesn't today, so
  the two agree.
- B: as A, but closing a tab asks only for agents (background commands
  keep today's behaviour).
- C: never ask; stop them with the record.

### Q4. Which tasks keep the process alive

- **A (recommended): background agents and workflows,** work that ends.
- B: also Claude Code's background shells and monitors. A dev server or a
  watcher never ends, so the process (and its slot) would be held for as
  long as the session is open.

### Q5. A cap

- **A (recommended): none beyond `max_processes`.** A process with agents
  holds its slot like a running turn; a request that can't get one waits
  2 minutes and then fails naming the sessions to stop. Claude Code itself
  has no limit, and checks on quiet work on its own.
- B: at most `max_processes - 1` processes held by background agents
  alone, so a new turn always finds a slot. Telchar can't refuse an agent
  Claude Code starts inside a running process, so going over would mean
  stopping the oldest agent.
- C: a time limit (say 2 hours without progress), after which the idle
  timer applies again.

### Q6. A change that needs a new process

- **A (recommended): ask first in the terminal** ("This restarts Claude
  Code, which stops 2 background agents. Switch anyway?"); on the phone,
  in `serve` and headless, keep the current process and apply the change
  once the agents end, saying so.
- B: apply it at once everywhere and stop the agents, with the record.

## Tests

All with the fake Claude Code on the control protocol unless marked real;
recordings come from the pinned version.

- **Recordings (first, real `claude` when installed):** a background
  `Agent` call's `task_started`, `task_progress` and `task_notification`;
  the turn Claude Code starts by itself after it; `perTaskStopAffordance`
  sparing an agent on interrupt, and its absence killing it; `stop_task`;
  `agent_id` on a background agent's `can_use_tool`; `interrupt: true` on
  that prompt stopping only that agent; the orphan report on resume. The
  fake replays them, and a test against a real `claude` checks each shape
  still holds (skipped without one).
- **Task table:** started, progress, moved to the background by a patch,
  each way of ending (`completed`, `failed`, `stopped`, `killed`), the
  waiting note not ending it, foreground agents not counted, shells and
  monitors listed but not keeping it alive (per Q4), events between turns
  and during one.
- **Idle timer and eviction:** a process with an agent survives the idle
  time and `make_room`; the agent's end re-arms the timer and the process
  stops after it; a request with every slot held by agents waits and then
  fails naming them; `Registry::close` still stops everything.
- **Esc:** `initialize` declares `perTaskStopAffordance` on Claude Code's
  own tools only; an interrupt during a turn leaves the agent running.
- **Relay:** a background agent's permission and question between turns,
  for each row of the table: answered in the UI (tab shown and not), from
  a phone, by a `serve` client, by a headless request's sender; refused
  with `Nobody can approve this now` and `interrupt: false` when nobody
  can answer, after each timeout; the prompt headed with the agent; the
  relay surviving a session rebuild (cancel, undo, model switch) and
  unregistered when the front end lets the session go.
- **Negative and security:** the guard denies a background agent's write
  to `hosting.json` between turns, under `bypassPermissions`; a
  background agent's call to Telchar's own MCP tool between turns gets an
  error, never hangs; a forged `agent_id` that matches no task gets the
  generic heading; `--read-only` offers no `Agent` tool; another
  session's relay never answers this one's prompt.
- **The adopted turn:** shown as resumed in the UI, `serve` (`resumed:
  true`), ACP and the phone (`origin.kind: "resumed"`); the report
  recorded in Telchar's history so the next request continues Claude's
  session (no branch); a prompt sent meanwhile waits, and one that reaches
  Claude Code first carries the report; two agents ending together; Esc
  during it sparing another agent; `read_step` never taking its `result`
  for Telchar's turn.
- **Leaving:** quit, `/upgrade` and tab close ask with the right counts
  (agents with commands and turns); Stay keeps them; Quit stops them with
  `stop_task`, records "Stopped: Telchar closed the session", clears the
  database rows; a crashed holder's rows aren't counted and are cleared.
- **Showing it:** the status line, tab strip and panel rows; ctrl+d
  stopping one agent; `telchar session list` text and `--json`; the
  phone's `agents` count, list, stop (audited), events, and no
  `agent_progress` in low data mode.
- **Headless and run:** the response waits for the agents and the turn
  after them; the progress note; their asks reaching the sender; `run`'s
  exit after them.
- **Edge and stress (bounded):** an agent that ends while the process is
  being stopped; an agent starting in the turn Telchar is reading; 20
  agents starting and ending in random order (property test on the
  table: running count never negative, the process idle exactly when none
  run and no turn is open); the idle timer racing an agent's end; a
  notification arriving while a prompt is being sent.

## Building it

After the maintainer's answers, in three PRs, each with docs (interactive
UI, providers, remote protocol, headless, sessions) and a changelog
fragment:

1. The recordings, the task table, the idle timer, eviction and
   `perTaskStopAffordance`; the relay for the session's life with the
   new refusal.
2. The adopted turn and its history; headless and `run` waiting.
3. Showing it: transcript cards, status line, tabs, the panel with stop,
   the phone's routes and events, `session list`, and the leaving
   questions.
