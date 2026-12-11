# Automations

Automations run a prompt, or a Code Mode program, later or on a schedule,
with nobody at the keyboard. Ask the agent ("check the build
every 10 minutes", "remind me at 17:00 to ...") and it uses its `automation`
tool, type `/automation every morning at 9 check CI` (the command
hands the request to the model with how to use the tool, so it asks
just as the tool does and can do nothing the tool can't), or use the CLI:

```sh
telchar automation add --name standup --cron "0 9 * * 1-5" --tz Europe/Paris \
  --prompt "Summarize yesterday's commits in three bullets"
telchar automation add --name tidy --every "1 day" --agent explore --prompt "List stale TODOs"
telchar automation add --name poll --every "10 minutes" --expires "in 8 hours" --prompt "Is the deploy done?"
telchar automation add --name once --at "in 30 minutes" --session ses_... --prompt "Check the deploy"
telchar automation add --name ping --every "1 hour" --session ses_... --in-session --prompt "Any news?"
telchar automation add --name tickets --event tracker:ticket.created \
  --event-args '{"queue": "ops"}' --prompt "Triage the new ticket"
telchar automation list [--all] | pause ID | resume ID | remove ID | log ID
```

## Triggers

Each automation has exactly one trigger:

| Flag | Runs |
|---|---|
| `--at T` | Once. `"in 30 minutes"`, a local wall-clock time such as `"2026-10-27T09:00"`, or an RFC 3339 time. |
| `--every I` | On an interval: `"90 seconds"`, `"10 minutes"`, `"2 hours"`, `"1 day"`; from a minute to 10 years. |
| `--cron C` | On a five-field cron schedule, such as `"0 9 * * 1-5"`. |
| `--event SERVER:EVENT` | Once for each event an MCP server pushes. See [MCP events](#mcp-events). |

`--tz` sets an IANA time zone for `--cron` and `--at` (default: local time).

### Expiry

`--expires T` (the tool's `expires`) stops an automation at `T`: an
instant, a wall-clock time in the trigger's zone, or `"in 8 hours"`, as
`--at` takes. With an expiry:

- A slot at or before the expiry runs; the last one before it marks the
  automation `done`. Creating one whose first run comes after its expiry
  is refused.
- A slot that only comes up a minute or more after the expiry (after
  downtime, or a retry waiting out its backoff) never runs: the
  automation is marked `done`, last outcome `expired`. A run picked up
  after the expiry that had not been handed off yet fails, without its
  program running again; one already handed off finishes.
- Resuming one that has expired, or whose next slot comes after its
  expiry, marks it `done` instead.
- An event watch ends at its expiry, though never in the middle of a
  delivery, and one that expired while no Telchar ran ends without
  opening its stream.

## Actions

- **A prompt** (`--prompt`) runs, on each run, in one of:
  - **a new child session of the session that created it** (the default).
    The child inherits that session's agent, model and directory, lists
    under it in the session list, and is titled
    `<automation name> — <time>`. The creating session itself is left
    alone. From the CLI, `--session ID` names the creating session
    (`--agent` picks another agent, on that agent's default model).
  - **the creating session itself**, continuing its conversation: ask the
    agent for that (the tool's `target: "session"`), or pass
    `--session ID --in-session`. See
    [Prompts sent to an existing session](#prompts-sent-to-an-existing-session).
  - **a new standalone session** with `--agent` (default `build`), when the
    CLI is given no `--session`. The agent can also pick a new session with
    another agent (the tool's `agent`), which is a child of its session too.
- **A Code Mode program** (`--code-file FILE`, with optional `--args JSON`)
  runs over the MCP tools, like [Code Mode](mcp.md#code-mode). It gets
  `input = {state, now, runs, args}` and may return
  `{state, done, send: {prompt, to: {subagent}}}`, to keep state between
  runs, finish itself, or hand work to a new session with that agent.
  See [The tools a program calls](#the-tools-a-program-calls).

Each run's outcome, session and answer are kept for `automation log ID`.
A run whose turn stopped at a step limit its agent sets (there is none by
default) is never asked to go on: its summary step runs and its outcome
is `step_limit`, its answer starting `Stopped at the step limit (N
steps).` ([D120](decisions/d120.md)).

Automations created before child sessions became the default keep the
target they were stored with: one created to continue a session still
continues it. Nothing is migrated; to switch one over, remove it and create
it again. A child target records the agent and model when the automation
is created, so later changes to the creating session don't change its
runs. A run's session is a child of the creating session and starts with
the permission rules set in it; a Code Mode program's MCP tool calls are
held to the same rules. Those rules are also recorded with the automation
when it is created (one created before they were recorded gets them at its
next run), and every run is held to them as well as to the session's
current ones: they only restrict. If the creating session is deleted, runs
go on in a new session of their own, still held to the recorded rules. Only
an automation whose rules were never recorded, and whose creating session
is gone, is refused with an error saying so and paused; remove it, or
create it again from another session.

### The tools a program calls

The tools a program calls are read from it when it is
created: every `tools.<server>.<tool>(...)` call (`tools["odd-name"].x()`
too). `automation add` lists them, and refuses the program when:

- its calls can't be read: a syntax error, a computed name
  (`tools.github[name]()`), or `tools` used other than in a call (`const
  t = tools.github`, `Object.keys(tools)`, `{ tools }`, `import()`);
- it calls a tool no configured MCP server has, or `shell` or
  `automation`;
- a tool, or running the program at all (the `execute` action), is denied
  or would ask in an unattended run: MCP tools need an opt-in under
  `automation.permissions` (below), and the creating session's own rules
  apply too.

Its runs are offered only those tools, and each run checks them again
before the program runs: a tool that is gone, or that a rule added since
denies or asks about, fails the run as a strike, without running it. A
program stored before its tools were recorded has them read at each run;
one whose calls can't be read is paused. A local variable
named `tools` is not told apart from the global: anything but a static
call on it is refused too.

### Prompts sent to an existing session

A session runs one turn at a time, across every Telchar process that
shares the session database: a turn holds a lease on its session while it
runs. When a timed run's session is busy (you are in the middle of a turn in
the UI, say), the run is **deferred**: its last outcome reads `deferred` and
it is tried again on the next tick, about 15 seconds later. An event's run,
or a Code Mode program's `send`, waits for the turn to finish instead, since
it can't be repeated. Your own turn likewise waits while an automation's
turn runs in the session.

A session you have open picks up what an automation added the next time you
send it a message, so the model sees the automation's prompt and answer.
The UI's transcript shows them once you reopen the session. Undo in that
session undoes the newest turn, which may be the automation's.

## Who runs them

Automations are stored with your sessions. Whichever Telchar is open runs
them: the UI, `serve` or `acp`. Set `"automations": false` to keep a process
from running them. A dedicated runner is also available:

```sh
telchar automation serve      # run in the foreground; keep it alive with launchd or systemd
telchar automation run-due    # fire whatever is due once and exit (for cron)
```

A lease in the database keeps two processes from firing the same run.

## Restarts, retries and failures

A run is saved at each step, so closing the UI or restarting `serve` in
the middle of one doesn't lose it. The steps are:

1. **Claimed.** The run is counted and its next due time is set.
2. **Checked** (Code Mode only). The program has run and its result
   (`state`, `done`, the `send` and its logs) is saved before anything is
   delivered.
3. **Handed off.** The prompt is written into its session, and the
   automation's `state`, `done` and event cursor are committed, in one
   database transaction. A run's new session gets a fixed id
   (`ses_<automation>_<run>`) and its prompt is tagged
   `auto_<automation>_<run>`, so a retry reuses them instead of starting a
   second session or writing the prompt twice.
4. **Settled** or **failed**, when the turn ends. Its answer is kept for
   `automation log`, up to 32 KiB.

Whichever process holds the scheduler lease next (the same one restarted,
or another Telchar) picks up a run that was left in the middle, once
nobody has touched it for 30 seconds:

| Left at | What happens |
|---|---|
| Claimed, prompt | The prompt is handed off now. |
| Claimed, program | The run is marked failed and counts as a strike (below). The program isn't run again: its tool calls may already have done something. |
| Checked | The saved result is handed off. The program isn't run again. |
| Handed off, answered | The run is settled with the answer already in the session. |
| Handed off, no answer | The turn continues from the saved prompt, once. If it's interrupted again, the run is marked failed. |

A resumed turn is set up exactly like the first attempt: unattended, with
every question refused, held to your config's rules for the directory and
to the creating session's recorded rules (even if that session has since
been deleted). A UI that has the session open doesn't resume it itself; it
shows the prompt, and the turn lease keeps it and the scheduler from
running the same turn twice. A session busy with a turn elsewhere is left
until that turn ends.

**Failures:**

- **A failed Code Mode program** counts a strike, and so does one that
  was interrupted. The third strike in a row pauses the automation, with
  "Paused after 3 failed runs" and the error in `automation list`. A run
  that succeeds, or resuming the automation, clears the strikes. A program
  that returns something other than nothing or `{state, done, send}` pauses
  it at once.
- **A handoff that can't be written** (a database error) keeps the
  program's result and is retried a minute later; a prompt's is retried
  five minutes later, not on every tick. The retry is the
  same run, so it isn't counted again, and one handed off a minute or more
  after its slot is logged as `late`. After three failures in a row the
  run fails and the automation pauses.
- **A target that can't take the run** pauses the automation at once, with
  nothing of the run committed: a session that no longer exists, a missing
  directory, an agent that doesn't exist, or a `send.to.subagent` the
  creating session can't start (a primary-only or hidden agent, a nested
  session past `subagent_depth`, a `subagent` rule that denies it or would
  ask, or an agent an automation created there couldn't run as).
- **A turn that fails** after the handoff is logged as `failed`. The
  handoff was accepted, so the state it committed stays.
- **Pausing** before a run's prompt is handed off cancels the run; pausing
  after lets its turn finish.

Only one run of an automation is in progress at a time: a timed run that
comes due while an earlier one hasn't finished waits for it.

## Safety

An automation is a way for a prompt-injected model to come back later, so
automations are kept on a short leash.

### What the agent may schedule

- **Creating an automation asks you first**, and so does watching an MCP
  server's events, even though agents allow everything else by default. The
  request shows what you are approving: the name, the trigger, where the
  prompt goes (a new child session of this one on each run, with its agent
  and model, which is the default; this session itself; or a new session
  with which agent), and the prompt itself, with control and invisible characters spelled out and
  anything past 4000 characters cut with a "(N more chars)" note. An event
  watch's request names the server, the event and its arguments.
- **Pausing, resuming and removing ask too**, showing the automation's
  trigger and prompt, so an injected model can't quietly restart a job you
  paused or delete one you rely on.
- The blanket `allow` doesn't count for any of these. Only a rule that names
  the action itself skips the question:
  `{"action": "automation", "resource": "*", "effect": "allow"}` for every
  operation, a resource of `create`, `pause`, `resume` or `remove` for one,
  or `{"action": "watch_mcp_event", "resource": "tracker", "effect": "allow"}`
  for one server's events.
- **A job the agent creates runs only as that session's own agent, or as a
  read-only subagent** (`explore`, `review`). The `plan` agent can't
  schedule work for `build`. Use `telchar automation add --agent ...` to
  pick any agent yourself.

### Permissions for unattended runs

Runs are unattended. They follow your permission rules, and anything that
would ask is refused. On top of that, **`shell`, `edit` (and `write`),
`webfetch`, `external_directory` and MCP tools are denied**, because a run
may act on untrusted input such as an MCP event, and MCP tools (chat,
issues, mail) are the easiest way to send data out. The MCP denies cover
every tool of every configured server (`<server>_*`), the
`list_mcp_resources` and `read_mcp_resource` tools, and Code Mode: denied
tools aren't offered to a Code Mode program, so a run's model gets no
`execute` tool and a Code Mode automation sees only the tools you opted in.

Rules under `automation.permissions` apply only to unattended runs, and come
after those denies, so they opt back in:

```jsonc
{
  "automation": {
    "permissions": [
      { "action": "shell", "resource": "cargo test*", "effect": "allow" },
      { "action": "edit", "resource": "CHANGELOG.md", "effect": "allow" },
      // One MCP tool, directly or from Code Mode; "github_*" for the server.
      { "action": "github_create_issue", "resource": "*", "effect": "allow" }
    ]
  }
}
```

`{"action": "shell", "resource": "*", "effect": "allow"}` gives runs the
whole shell back.

Commands still run in the [sandbox](sandbox.md). When it refuses a write
outside the project, nobody can allow the folder, so the command isn't run
again. While the unattended deny on `external_directory` stands, the output
says that rule refuses the folder; once `automation.permissions` allow
`external_directory`, it tells the model which folder to add to
`sandbox.write`. Add the folders a run's builds need there (see
[when the sandbox refuses a write](sandbox.md#when-the-sandbox-refuses-a-write)).

Unattended runs can't manage automations: the `automation` tool and event
watches are denied in them whatever the rules, `automation.permissions`
included, so a run can't schedule more work, resume a paused job or remove
one. See [permissions](permissions.md#unattended-runs).

## MCP events

`--event server:event` runs once for each event an MCP server pushes, for
servers that offer MCP Events (the draft `io.modelcontextprotocol/events`
extension):

- The server must be connected and advertise the event for push delivery,
  and `--event-args` must match the event's input schema.
- Each run's prompt carries the event (`{id, timestamp, data}`) quoted as
  untrusted data. A program gets it as `input.event`.
- The watch saves the server's cursor after every message. For an event,
  the cursor moves when its run's prompt is handed off.
  Delivery is at least once: if the handoff is refused, or the process
  stops before it, the event is replayed when the watch next opens. An
  event that already ran, or whose run is still being handed off, is
  recognized by its id and skipped. So pausing and resuming, a restart, or
  another process taking over picks up where it left off without running
  an event twice. A stream that breaks is reopened on a new connection from the saved
  cursor, 1, 2 and 4 seconds later; after three reopened streams in a row
  that send no event or heartbeat, the watch pauses. A stream that sent
  something starts the count again.
- A watch that cannot go on is paused, with the reason shown in
  `automation list`. That happens for a refused or ended subscription, a
  server that can't replay from the saved cursor, an event that doesn't match
  its schema, a run that can't start (its config, session or agent is
  gone), a handoff that can't be written, a failed Code Mode program, or a
  `watch_mcp_event` rule that denies the server. The event whose run could
  not start is run again when you resume the watch. A prompt whose turn fails (the model returned an
  error, say) is logged as `failed` and the watch goes on.
