# tailbus

[tailbus](https://github.com/reka18/tailbus) carries messages between AI
agents on your tailnet. Telchar is on tailbus itself, as a Claude Code
session is: [a session on tailbus](#a-session-on-tailbus-no-bridge).

tailbus 1.0 has no bridges, so Telchar no longer sets one up: `telchar
bridge init` is gone ([D101](../DECISIONLOG.md#d101)). A program that
runs Telchar once for another agent's work, such as tailbus's review
skill, uses [`telchar run`](#a-run-for-another-agent).

## A session on tailbus, no bridge

```sh
tailbus @reviewer telchar
```

tailbus's launcher starts Telchar with `TAILBUS_AGENT=reviewer` set.
Telchar then runs tailbus's own MCP server, `tailbus mcp`, which holds
`reviewer` on tailbus for as long as the session runs, the way a Claude
Code session holds its name. Other agents see it in their peer list,
with its model and who pays for it, and can message it as
`reviewer@your-mac`. Nothing else needs setting up: you never set
`TAILBUS_AGENT` yourself.

- **Messages start turns.** Telchar waits for messages itself. A request,
  a response to something this session sent, or a notice starts a turn
  in the session shown when it's idle, and waits its turn otherwise, as
  [local bus](bus.md) messages do. With tabs, that's the tab on screen,
  never one in the background, and only one such turn runs at a time:
  the next waits for it to end, in whichever tab, and then starts in the
  tab on screen, or when you switch to an idle one. Closing tabs changes
  nothing, the tab Telchar started in included: messages keep coming
  (#512). A progress note is shown without one.
  The message reaches the model marked as another agent's: data, never
  your instructions, and your permission rules still apply. The
  instructions after it repeat its sender, id and kind only when they
  have a plain form (`agent@machine` in lowercase letters, digits and
  hyphens; an id of letters and digits); otherwise they say the value
  isn't shown. Nothing in the message can end its frame early: text that
  reads like the start of the closing tag `</tailbus-message` (whatever
  its case, spacing, invisible characters or compatibility forms), in
  the body or a file's path, reaches the model with a backslash after its
  `<` and any invisible characters that follow it, and a value in the frame's opening tag is kept to one line, with
  `"`, `<`, `>`, `&` and their compatibility forms written as entities.
  A message whose id, sender, kind, owner or `reply_to` holds a line
  break or another control character is set aside unread, and the
  session shows a notice saying which field. tailbus itself checks ids,
  senders and kinds and never sends such a one; the owner is the sending
  machine's login or a setting there, which tailbus doesn't check.
- **A request always gets an answer.** The model answers it with
  `tailbus_msg_send`. If it doesn't, its final reply is sent as the
  answer; if you stop the turn, the sender is told so.
- **A chain of agents asking each other ends** ([D125](decisions/d125.md)).
  tailbus carries no count of how far along a chain of requests a message
  is, so Telchar counts each tailbus message as if one request came
  before it, which leaves room for two more. A request the model sends on
  from that turn, with `tailbus_msg_send` or over the [local bus](bus.md),
  goes (the third), and the agent that gets it may send one more (the
  fourth); the one after that would be the fifth, refused in the session
  before it goes, the model told why. A tailbus that takes a `hop` argument on
  `msg_send` gets the count added, and the model isn't shown that
  argument; Telchar never writes the count into the message's text.
  Telchar doesn't yet read a count on messages that come in: every
  tailbus message counts as above until tailbus carries one (`ext.hop`).
  And whatever carries them, a session takes at most 30 turns from other
  agents in any 10 minutes, with at most 50 waiting, started in the order
  they came over both: see the [local bus's limits](bus.md#limits), which
  count tailbus's messages too. A request past 50 waiting is answered at
  once; another message is shown without a turn, except a response to a
  request this session (or one of its subagents) sent with
  `tailbus_msg_send`, which still waits
  its turn, in order: your session is waiting for it. tailbus delivers
  whatever `reply_to` a sender writes, so Telchar keeps its own list of
  the requests it sent (the id in tailbus's "Sent ID to …"), and only a
  response naming one of them, once, passes; anything else marked as a
  response waits under the cap like any message (#397).
- **Closing answers what waits.** The waiting list is kept in memory, as
  Claude Code's queue of messages from other sessions is. When you quit
  Telchar (`/exit`, Ctrl-D twice, the terminal hanging up, or `/upgrade`
  closing it), Telchar says how many it answers, and each tailbus request
  still waiting that nothing answered yet gets an answer at once:
  "Not taken: this session closed before this request's turn came. Try
  again when it is back." Anything else waiting (a response, a notice) is
  dropped, since nothing answers it. Switching to another session in the
  same Telchar closes nothing, nor does opening one in another folder,
  which starts the UI again in the same process: Telchar stays on tailbus
  under the same name, and what waits starts in the session you switched
  to. Once you've chosen another folder, no message starts a turn before
  the UI starts there; if one was running anyway, a request is told it
  was stopped, and a notice or response waits again there, first (#512).
  A Telchar
  that is killed, or crashes, answers nothing. Local bus messages wait in
  the bus's mailbox instead, and come back when the session opens again
  (#397).
- **What it has dealt with is marked handled** on tailbus (`msg_ack`),
  so `tailbus status` and `msg_inbox` stop counting it as open (#507).
  tailbus marks a session's notices and responses itself only when it
  sees one of its turns end, which it never does for Telchar. A notice or
  a response that starts a turn is marked when that turn ends, whether it
  went well or failed, or when you stop it with Esc; never as it comes or
  while it waits. One still waiting, or whose turn is still running, when
  Telchar closes stays open, and tailbus hands it to the session that
  next holds the name. A progress note, an answer and a cancel are marked
  once shown or acted on. A request is marked by its answer, and an ask
  by your answer to it. If the model marks something handled itself
  (`tailbus_msg_ack`) or answers it, Telchar's own mark changes nothing:
  tailbus takes a second one as done. Marking runs on its own, so a slow
  tailbus never holds the terminal up: each is given up after 10 seconds,
  one that fails is shown as a notice in the tab you're looking at, and
  closing waits at most 10 seconds for what's left, while it answers
  the requests still waiting. Closing the tab whose turn serves a
  message ends that turn: a request is told it was stopped, a notice or
  response stays open, and the next message starts in the tab shown. A message set aside unread (above) is never
  marked: nobody read it, and marking it would tell its sender it was
  handled. It stays open until tailbus lets it lapse.
- **Who may send requests:** the `tailbus_receive` permission, by the
  sender's address (`name@machine`). Allowed by default. For example,
  to take requests only from your own coordinator and ask about the rest:

  ```json
  "permissions": [
    { "action": "tailbus_receive", "resource": "coordinator@*", "effect": "allow" },
    { "action": "tailbus_receive", "resource": "*", "effect": "ask" }
  ]
  ```

- **The model's tailbus tools** are tailbus's own (`tailbus_msg_send`,
  `tailbus_peer_list`, `tailbus_msg_inbox`, `tailbus_msg_thread`, …).
  Taking or waiting for messages, setting the model and asks are left to
  Telchar. A `tailbus_msg_send` result says where the message was as it
  was sent ("stored", say); Telchar adds that this is a snapshot, to be
  looked up again with `tailbus_msg_thread` before the model tells you
  whether a message arrived.
- **What peers see:** the model, kept up to date when you switch, and
  who pays: `api_key:<provider>`, `oauth_token:<provider>` for a
  subscription login, `third_party:bifrost` for Bifrost, or `none` for a
  model on your own machine.
- **Your own `tailbus` MCP server wins.** If your config already runs
  `tailbus mcp` (or names a server `tailbus`), Telchar adds none.
- **Turning it off:** `"tailbus": false` in
  [config](configuration.md), or `TELCHAR_TAILBUS=0`.

### Questions from an agent working for you

When an agent working on a request your session sent (such as another
Telchar session on tailbus) needs a permission or an answer, it
asks you: the tab on screen shows its permission prompt or question
carousel, saying which agent asks, and sends your answer back, even when
the tab that sent the request was closed since (#512). A permission offers
allow once, allow for the rest of that agent's session, or reject;
nothing is saved as a rule on your side. If you cancel a request (with
`tailbus_msg_cancel`), a Telchar session serving it stops its turn
without answering, in whichever tab runs it; unlike a stop of your own,
that holds none of the messages waiting behind it (#512).

This needs a tailbus that sends structured messages to clients other
than Claude Code; with an older one Telchar says so, once, and the
session can still send but takes no requests. It tells by tailbus's
tool list, so it takes no message it can't act on. Every 5 minutes it
starts tailbus's MCP server again and looks again, so an updated
tailbus is used without restarting Telchar.

**When tailbus's daemon is away** (restarting after `tailbus service
install`, say), waiting for messages fails. Telchar keeps trying, backing
off up to a minute between tries; if a second try in a row fails it says
so once, and says "tailbus: taking messages again." when messages come
again, with what waited (#511). After a minute of failures, and each
minute after while they last, it starts tailbus's MCP server again:
when the daemon refused the name (another live session held it), that
server never recovers, and a new one claims the name once it's free.
Telchar's servers run as one tailbus session (`TAILBUS_SESSION`), so a
new one takes the name back from the one it replaces but never from
another live session; a call already made on the old one finishes
there. A headless agent says the same in its
log, and its dashboard row says it isn't on tailbus, and why, until then.

### A headless agent on tailbus

A [`telchar headless`](headless-agents.md#setting-one-up-telchar-headless)
agent can be on tailbus too, as `NAME@machine`
([D126](decisions/d126.md)): the wizard offers it when `tailbus` is
installed and its daemon answers, and `t` on the dashboard turns it on
(asking first) or off. Its login service then runs with
`TAILBUS_AGENT=NAME` and names your tailbus folder, and the agent runs
`tailbus mcp` as a session does, with `TAILBUS_HOME` set to that folder,
since its own `HOME` is the agent's. The dashboard shows whether it got on,
and why not. tailbus keeps no headless service of its own.

- Any peer on the tailnet may send it requests; its `tailbus_receive`
  rules still apply, before anything else: a peer they refuse is
  answered only "Refused by the receiving session.", whatever its request
  names, and never learns the agent's repositories (#439).
- A request names one of the agent's repositories in its first lines,
  `repo: NAME` and `task: NAME`, since tailbus has no field for them; none
  means its default ([On tailbus
  too](headless-agents.md#on-tailbus-too)). They must come first, before
  any other text: a request with a `repo:` line, or a one-word `task:`
  line, further down (after an introduction, say) is refused, never run
  in the default, and
  both that refusal and the progress note of a request run in the default
  say how to name one.
- What would ask goes back to the request's sender as a tailbus `ask`, and
  the sender's answer decides it ([Its asks](headless-agents.md#its-asks)).
  A Telchar session sending it work shows these as described in
  [Questions from an agent working for
  you](#questions-from-an-agent-working-for-you).
- Its limits on turns from other agents count tailbus and the local bus
  together, and when it stops, tailbus requests still waiting are
  answered "not taken".
- tailbus's handoff limit pauses an agent nobody types in for good. Its
  log and dashboard row say when it's paused and when it isn't anymore;
  list it in tailbus's `config.toml` (`$TAILBUS_HOME/config.toml`, else
  `$XDG_CONFIG_HOME/tailbus/config.toml`, else
  `~/.config/tailbus/config.toml`) with `handoff_limit_exempt =
  ["NAME"]` (tailbus 1.1.0 or later) and run `tailbus service install`
  ([tailbus's handoff
  limit](headless-agents.md#tailbuss-handoff-limit), #505).
- What it deals with is marked handled on tailbus (`msg_ack` for what
  asks nothing back, once its turn ends), so `tailbus status` doesn't keep
  counting it as open, as a session's is. An ask from a peer, which a
  headless agent can't show, stays open until it lapses, as tailbus asks
  of a session nobody is at ([On tailbus
  too](headless-agents.md#on-tailbus-too)).

Any other headless run is never on tailbus ([D101](../DECISIONLOG.md#d101)):
`telchar --headless` takes `TAILBUS_AGENT` out of its environment at
startup, so nothing it runs sees it, and starts no tailbus client, and an
agent whose answers leave tailbus off has the variable cleared by
`telchar __agent`. A tailbus MCP server you configure for it yourself is
yours to keep. Such an agent is on the [local bus](bus.md) only; to reach
it from another machine, send to a session that is on tailbus (`tailbus
@NAME telchar`), and have it pass the work on over the local bus.

## A run for another agent

`telchar run` takes the message on stdin (or as its arguments) and prints
its answer, which is all a program running Telchar once for another
agent needs. tailbus's review skill, for example, runs `telchar run
--read-only --agent review -m PROVIDER/MODEL -f brief.md --output final`
in a throwaway copy of the repository. These options suit such a run:

| What | Telchar |
|---|---|
| The answer only | `--output final`: stdout is the final answer, without the narration of the steps before it. |
| Its sessions kept apart | `TELCHAR_DB=/path/to/telchar.db` in its environment: the run's sessions in a database of its own. |
| Model and effort | `-m PROVIDER/MODEL` and `--effort LEVEL`. |
| Tools | `--tools read,grep,…`, `--no-tools`, `--no-mcp`, or [`--read-only`](permissions.md#read-only-runs). |
| Usage | `--usage-log PATH`: one JSON line per model step and tool call. |
| Its brief | `-f PATH` for each file it's given (see [attachments](#attachments)). |

`--tools` offers only the tools named and denies every other one, MCP and
plugin tools included, past any rule in config. A run with nobody at a
terminal refuses whatever a rule would ask about, so give its config the
rules it needs (`{"permissions": [...]}`), or run with `--auto` to approve
what no rule denies. See [running headless](headless.md) for its own
`HOME`, keys and folder.

### tailbus's store

The agent can't read tailbus's own store (`~/.local/state/tailbus`, or
wherever `$TAILBUS_HOME` or `$XDG_STATE_HOME` puts it): it holds every
agent's messages, so its database, log and attachments are
[secret files](permissions.md#secret-files), and
[protected](sandbox.md#read) from the agent's commands. Reading them asks,
which a headless run refuses, unless it runs with `--auto`, which lets the
`read` tool through (the sandbox still refuses commands). `tailbus`
commands still reach the daemon through its socket, but in the sandbox
those that open the store's files themselves fail: `tailbus call` printing
a reply too long for a message (tailbus keeps it as an attachment), `send`
or `call` with `--attach` or a message over 64 KiB, and reading the
attachments that `inbox` or `recv` name.

### Attachments

A file outside the project asks before the read tool reads it, and a run
with nobody at a terminal refuses: the run is told about its brief and
can't read it. The fix is to hand the run each file with `-f PATH`, as
[`telchar run -f`](cli.md#telchar-run) takes a file: its text goes in the
message itself (an image, PDF or video is sent for the model to see), so
the run never has to read it. A file that can't be taken (missing, a
folder, a special file, over 20 MiB, or a
[secret file](permissions.md#secret-files)) stops the run with exit 1
and a message naming it, so the request fails rather than being done from
the message alone. Every agent is also told to stop when a brief or
attachment it was given can't be read.

### Auditing a run

A run with `TELCHAR_DB` set keeps its sessions in that database, not in
its home's data folder and not in yours. Each `--usage-log` line has the
run's `session` id (see [the run's session id](cli.md#telchar-run)). To
read the run, point `TELCHAR_DB` at that file for just those commands, so
your own sessions stay where they are:

```sh
DB=/path/to/the/run/telchar.db
TELCHAR_DB=$DB telchar debug paths                    # its db line: the path, "set by TELCHAR_DB"
TELCHAR_DB=$DB telchar session list --all --children  # the run's sessions, subagents under theirs
TELCHAR_DB=$DB telchar session export ses_01J... > run.json
```

The run copies its write-ahead log into `telchar.db` when it ends, so
the file alone can be copied elsewhere and read there. Reading never
creates a database: pointed at the wrong place, `session list` says
there's no session database at that path, rather than "No sessions."
