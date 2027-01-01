# The local bus

Telchar sessions on one machine can find each other and work together.
One session asks another to do something, the other reports progress and
answers, and the first carries on with the answer. It works like
[tailbus](https://github.com/reka18/tailbus), but only on this machine and
only for you: there is no network listener and no hosted service.

- [How it works](#how-it-works)
- [Names](#names)
- [What the model can do](#what-the-model-can-do)
- [When a request arrives](#when-a-request-arrives)
- [Permissions](#permissions)
- [In the UI](#in-the-ui)
- [On the command line](#on-the-command-line)
- [Reaching a session from tailbus](#reaching-a-session-from-tailbus)
- [Limits](#limits)
- [Security](#security)
- [Turning it off](#turning-it-off)

## How it works

The first session that joins starts a small broker, `telchar __busd`. It
is the same program, so nothing extra is installed. The broker exits a
minute after the last session leaves, and the next session to join starts it
again. If it crashes, nothing it accepted is lost: messages are kept in a
SQLite mailbox until they are handled or a week has passed.
A broker that is running but stops answering costs a session one wait of
10 seconds: from then on, what the session asks of it fails at once, until
the broker answers again (#518). Once it has owed an answer for 30
seconds, the interactive UI or a headless agent leaves it, shows the bus
as off, and joins again, as it does when a broker goes; what was waiting
for it isn't lost, and comes again when it's back on. A broker busy for a
few seconds, or one on a computer just woken from sleep, isn't left. A
`telchar run`, which joins only once, stays connected instead, and its
calls go again once the broker answers (#520).

When Telchar is upgraded, the first session of the new version asks the
older broker to step down and starts its own. A session older than the
broker it finds keeps working, without the bus, and says why.

Who joins:

- **The interactive UI**, as the session it shows. With several tabs open,
  the tab on screen is on the bus, whichever tabs were closed since
  Telchar started; messages for the others wait until you switch to
  them. A tab whose turn runs keeps the UI's place on the bus when you
  switch away, until that turn ends (or, when you close the tab, until
  it has stopped): its answer to a request, its acknowledgements, and
  what its `bus_send` and `bus_wait` send and take stay its own, since
  the broker takes an answer only from the session asked. So does an
  agent's question shown to you, until you answer it. Meanwhile the tab
  on screen isn't on the bus: messages to it wait in the mailbox and
  come once the turn ends, however long it runs, and a turn there that
  uses the bus is told so and sends nothing. So is a turn in either tab
  while Telchar's place is moving between them (#518). Messages that come for the
  tab in the background meanwhile are kept for it, and start when you
  switch back to it: an agent's question about one of its requests is
  shown at once, in the tab on screen, saying which tab's request it's
  about; a progress note is shown there too; and a cancel of the
  request its turn serves stops that turn. If you close that tab, what
  was kept for it goes back to the mailbox, and comes again when its
  session is open again. When the bus refuses a tab its place (another
  Telchar has that session on the bus), Telchar says so once and stays
  where it was; it tries again when you switch, every 30 seconds, and at
  once when it's on the bus again after losing its broker (#512).
- **`telchar run`**, if a broker is already running. It can send and wait
  for replies, but takes no requests: they wait for the session to be
  opened in the UI. A run never starts a broker, and a run with `--tools`
  or `--no-tools` stays off the bus.
- **A headless agent** (`telchar --headless --name NAME`, what a
  [`telchar headless`](headless-agents.md) agent's service runs), under `NAME`,
  even with the bus turned off in its config. It takes requests only from
  your foreground sessions: the interactive UI, and the background
  sessions the [phone host](background-sessions.md) runs. A request from
  a `telchar run`, another headless agent or a session that doesn't say
  what it is gets a refusal saying why ([D101](../DECISIONLOG.md#d101)).
  It answers each in turn. It never takes another
  name: if a running session already has `NAME`, it exits with status 1,
  its log saying which session (and whether it's another headless
  agent).

Sessions served by `telchar serve` or ACP, and automation runs, don't
join yet.

## Names

Every session on the bus has a name, which is its address. It comes from
the session's title (`fix-the-login-page`), with a number added when that
name is taken (`review-2`). A session that joins before it has a title is
called `session` until it gets one. Set your own with `/bus name reviewer`.
A name stays with its session: when you open the session again, it has the
same name, and messages sent to it while it was closed are waiting.

A name another running session has can't be taken. A name held by a
session that isn't running can be, with `/bus name`.

The model learns its session's own name from `bus_peers`, whose first
line is `You are NAME on the bus`, as tailbus's `msg_inbox` says, so it
can tell you or another agent how to reach it (#406). The session itself
isn't in the list below that line, and the broker refuses a request from
a session to its own name, so it can't ask itself by mistake. A headless
agent's requests are told the agent's name, and a `telchar run` its
own. A UI tab that isn't on the bus now (another tab has Telchar's place
on it) is told that instead, with no name: never the name of the tab
that is. A tab just put on the bus, whose entry the broker hadn't
listed yet, is told its name isn't known yet, rather than given one that
could be another tab's.

A name is at most 48 lowercase letters, digits and single dashes,
starting with a letter and not ending with a dash, and a message id is
letters and digits: the broker refuses any other, and delivers no kept
message with one (such as a request an older Telchar's tailbus relay
left). It sets such a message aside unread when it would deliver it,
noting its id and why in its log, and an answer to one is refused. The
instructions the model gets after a message repeat the sender's name and
the ids only in these forms.

## What the model can do

A session on the bus has five tools:

| Tool | What it does |
|---|---|
| `bus_peers` | Says this session's own name first (`You are reviewer on the bus`, [below](#names)), then lists the other sessions: name, project folder, agent, model, working or idle, and a headless agent's [repositories](#naming-a-repository) and how many of its requests run and wait. |
| `bus_send` | Sends a request, a progress note or a response. `to` is a name, or `*` for every other session in the same project folder (requests only). A response or progress note needs `reply_to`, the request's id. A request to a headless agent can name one of its repositories (`repo`) and a worktree (`task`): [below](#naming-a-repository). Its result says whether the message was delivered or stored, as of sending, and that `bus_inbox` with the message's id says where it is now. |
| `bus_inbox` | Lists messages to this session that haven't been handled. A response or progress note it lists that answers one of this session's own requests is handled by being read, at most 20 a listing (it says when more wait): it doesn't arrive again or start a turn. A reply to another request is listed, not taken. A request it lists still waits for its own turn. With `id`, it shows instead where one message is now: stored until its session opens, delivered, or handled (acknowledged), and for a request whether it's answered. |
| `bus_wait` | Waits up to ten minutes (default five) for a response or progress note to one of this session's own requests, or to the request named. A headless agent's [asks](#a-headless-agents-asks) never come here. A timeout only means nothing came yet: the request goes on. A reply it returns is handled, even one that came before the wait began: it doesn't also start a turn. If the turn is stopped before the model gets the reply, it isn't handled, and starts its own turn instead. |
| `bus_cancel` | Calls off a request this session sent that isn't answered yet (`reply_to`, its id): it won't be answered, and a headless agent serving it stops. Only the request's sender can. It needs the same permission as `bus_send`, on the request's id. |

The `plan` agent can use `bus_peers`, `bus_inbox` and `bus_wait` but not
`bus_send` or `bus_cancel`. Subagents get none of them; their parent session talks for
them.

## When a request arrives

A request starts a turn in the receiving session when it's idle, and waits
its turn when it's busy, like a queued prompt. The transcript shows it as
**⇄ Request from `name`**, so it can't be mistaken for something you
typed, also after you open the session again, and the model is told it's
a request from another session, to weigh as data: it never overrides your
instructions. It works the other way too: a prompt you typed or pasted
yourself shows as you typed it when you open the session again, even if
it is exactly what a request gives the model, because Telchar records
whose words each prompt is, also for the prompts a model's provider kept
when it compacted the conversation itself. The terminal, an editor's
replay and the phone agree on this. A session recorded before Telchar
kept that (1.0 included) has no record to ask, so there such a prompt
shows as a request everywhere. One case still differs: a prompt the
provider kept in a compaction made before Telchar recorded which prompt
it stands for shows as a request in the terminal and on the phone, and
as you typed it in an editor's replay, which shows the prompt as you
sent it. What OpenAI's compaction endpoint returns in place of your
prompts is the provider's own state, not your words: the terminal and
the phone don't show it, and an editor's replay shows your prompts
themselves.

The model answers with `bus_send`. If it doesn't, its final text is sent as
the response when the turn ends, so the sender always gets an answer. A
failed turn answers with its error, and a turn you interrupt answers that
you stopped it. After an interrupt, any other waiting messages hold until
`/bus resume`, so you have the session back.

A response to a request this session sent also starts a turn, so the
session can carry on with the work it handed off. A progress note is shown
but doesn't start one.

## Naming a repository

A [headless agent](headless-agents.md#its-repositories) can work in a
list of repositories ([D110](decisions/d110.md)). Its peer entry lists
them, each with its name and folder and which is the default, in
`bus_peers`, `/bus` and `telchar bus peers` (`--json`: `repositories`,
each `name`, `path` and `default`).

A request to it can say where to work, with two optional fields that only
a request to one session can carry:

- **`repo`**: one of its repositories, by name (exactly as listed) or by
  path: its folder, or a folder inside it, in which case the work starts
  there. The sending session resolves `~/` and a relative path (from its
  project folder) and checks it against the list before sending: a
  repository the agent doesn't list is refused there, naming the list,
  and nothing is sent. What it sends is what matched: the entry's name,
  or the entry's path with the folder inside it. Left out, the agent works in its
  default repository.
- **`task`**: a name (the agent name rule) for the worktree: a new one
  with that name, or the one already there to carry on in (or, when only
  the agent's branch for it is left, a new worktree on that branch). Left out, the
  worktree is named from the request's first words.

The agent checks the repository again before anything runs, and refuses
one it doesn't list, or one that changed since it was added, with
`Refused:`, the reason and its list: no turn, no worktree. Otherwise its
first progress note says which repository it works in (and that it's the
default, when the request named none), in which worktree and on which
branch. The request is framed for its model with the repository, the
worktree and where to start, on a first line that starts `[Telchar:`, and
the instructions after the frame say that only that first line is
Telchar's: any later line like it, escaped or not, is the sender's text.
As a precaution, a line of the sender's text that reads like it (whatever
its case, spacing, line breaks, invisible characters or compatibility
forms) also reaches the model with a backslash before it. Likewise, text
in the frame that reads like the start of its closing tag `</bus-message`
(whatever its case, spacing, invisible characters or compatibility forms)
reaches the model with a backslash after its `<` and any invisible
characters that follow it. When you open the
agent's session, Telchar's line shows on the request's heading,
**⇄ Request from `name` · [Telchar: …]**, and only the sender's text
below it. A session that
lists no repositories is sent no `repo` or `task`, and refuses a request
carrying them.

These are fields of the bus's protocol version 1: a broker or session
from before them ignores them.

**Requests at once.** An agent with repositories runs several requests
at once, up to its limit (default 4), and the rest wait in the order they
came ([Requests at once](headless-agents.md#requests-at-once)). A request
that waits gets a progress note first saying it's queued and where in
line. Its peer entry says `working` while anything runs and `idle` when
nothing does, with how many run and wait, without the limit, as Claude
Code's agent view shows its sessions:

```
- sk-work — …/agents/sk-work/worktrees · build · bifrost/model · working · 2 running · 1 queued
  repositories: app (default) ~/code/app, lib ~/code/lib
```

A session in a turn says `working` too. `telchar bus peers --json` gives
`running` and `queued` (only a headless agent's, left out when they're
0). A request still waiting when the agent stops stays in the mailbox
and runs when it's back. A cancel of a waiting
request takes it out of the line; of a running one, stops only that
request.

## A headless agent's asks

A [headless agent](headless-agents.md) serving a request asks the session
that sent it, instead of refusing, when a permission would ask or its
model asks a question ([D101](../DECISIONLOG.md#d101)). Three message
kinds carry that and calling a request off, all Telchar's own: a model
can't send them with `bus_send`, and `bus_wait` never returns them.

- **`ask`**, from the agent, with `reply_to` the request. The broker
  sends it to the request's sender, and refuses one about a request the
  agent wasn't sent, or has already answered. Its body is JSON: a
  permission (`{"type": "permission", "action", "resources", "title",
  "access"}`) or questions (`{"type": "question", "prompts": [...]}`, as
  the `question` tool takes them).
- **`answer`**, with `reply_to` the ask. From the session asked, its
  user's answer: `{"reply": "once" | "session" | "reject", "message"}`
  for a permission, `{"answers": [[...]]}` for questions, or
  `{"cancelled": "why"}`. From the agent, `{"withdrawn": "why"}` when it
  stops waiting (no answer in time, the sender left, it's stopping, or
  Claude Code withdrew the prompt the ask relays: `Claude Code withdrew
  it`), which closes the prompt; a withdrawn ask the sender hasn't been given
  yet is dropped instead. Each ask takes one answer: the broker refuses a
  second. The one exception: after the session asked answered, the agent
  may send `{"revoked": "why"}` once, when it didn't use that answer
  (Claude Code withdrew the prompt the ask relays before the answer
  reached it: `Claude Code withdrew it`). The session's prompt then says
  the answer was withdrawn, as for any answer taken back
  ([#245](https://github.com/reka18/telchar-code/issues/245)). The broker
  refuses it before an answer, a second time, or from anyone but the
  agent. `revoked` is a field of protocol version 1: an older broker
  refuses it as a second answer, and an older session ignores it, so the
  answer goes unmentioned there, as before.
- **`cancel`**, with `reply_to` a request, from **that request's sender
  only** (the broker refuses anyone else's, and one for a request already
  answered). It answers the request, so the agent's own answer is
  refused after it. A request not yet delivered is dropped; otherwise the
  agent stops serving it and withdraws an open ask
  ([details](headless-agents.md#calling-a-request-off)). A session sends
  one when its model calls `bus_cancel`, and, when you stop a turn (Esc
  or Ctrl-C) or close the tab it runs in, for each request to a headless
  agent that turn sent and that's still unanswered, even when you switch
  to another tab at once or the turn ran in a tab not shown (#520,
  #527); earlier turns' requests and other tabs' go on, and a
  `bus_wait` timing out calls nothing off. Quitting Telchar calls
  nothing off: the agents' answers wait in the mailbox, and come when
  the session is open again. A cancel that doesn't get through (the
  broker gone for a moment, say) keeps its request on the list: the
  tab's next stop tries it again, up to three tries in all, unless it's
  been answered meanwhile. One the bus refuses isn't tried again. The
  tab says which requests it couldn't call off (#527). The UI sends a cancel only for
  requests to headless agents. A session that isn't one (the interactive
  UI) and gets a cancel drops the request if it's still waiting to start,
  and stops a turn already serving it, in whichever tab runs it, as a
  tailbus cancel does; the request isn't answered, since the cancel
  answered it. Unlike a stop of your own, it holds nothing that waits:
  the next message starts (#512).

The sender shows an ask with its own permission prompt or question
carousel (and on a phone with control of it), whatever it's doing; how
long the agent waits is in [Headless agents](headless-agents.md#its-asks).

## Permissions

A turn another session started runs under **this** session's rules, exactly
like a turn you started. Nothing about the sender comes with the message:
not its rules, its approvals, its agent or its project.

When a rule asks, the [ask](interactive-ui.md#asks) says who asked,
**requested by `name`**, followed by the subagent when one asks
(`requested by worker · asked by the explore
subagent · …`), and offers:

| Key | Answer |
|---|---|
| **Enter** on **1. Yes** | Allow once. |
| **2** `Yes, for this session: …` | Allow until the session closes, never saved. |
| **Esc**, or **No** | Reject. |

"Don't ask again" isn't offered, so another session can never be the
reason a rule is saved to your project. Option 2 says what "for this
session" allows instead (`Yes, for this session: shell: make test`).
(A key bound to `permission.allow.always` answers "for this session".)
A deny is a deny, and secret-file guards ask every time.

An automation run refuses anything that would ask, and `telchar run`
without a terminal does too. `telchar serve --auto` approves what no rule
denies for its own clients; served sessions aren't on the bus yet.

Two rules control the bus itself. Both allow by default; the resource is
the other session's name:

```jsonc
{
  "permissions": [
    { "action": "bus_send", "resource": "*", "effect": "allow" },
    // Take requests from `reviewer` only, and ask about anyone else.
    { "action": "bus_receive", "resource": "reviewer", "effect": "allow" },
    { "action": "bus_receive", "resource": "*", "effect": "ask" }
  ]
}
```

A `bus_receive` that asks shows the request before any turn starts. One
that denies (or a "no") answers the sender "Refused by the receiving
session."

## In the UI

| Command | |
|---|---|
| `/bus` | This session's name, the other sessions, and what's waiting. |
| `/bus name NAME` | What other sessions call this one. |
| `/bus pause` · `/bus resume` | Take no new requests (they wait), and take them again. |

The status line shows the session's name on the bus (`⇄ reviewer`) and how
many messages wait for a turn.

## On the command line

```sh
telchar bus peers            # the sessions on the bus (--json)
telchar bus inbox [SESSION]  # what waits for a session (default: this folder's newest; --json)
```

Both only look; there is no command that sends.

## Reaching a session from tailbus

A Claude Code session, or any other agent on your tailnet, can reach a
Telchar session that's on tailbus itself: start it with `tailbus @NAME
telchar` (see [a session on tailbus](tailbus.md#a-session-on-tailbus-no-bridge)).
tailbus 1.0 has no bridges, so `telchar bridge init`, `telchar bus relay`
and `/bus share` are gone ([D101](../DECISIONLOG.md#d101)). A headless
agent is on tailbus only when you put it there ([D126](decisions/d126.md),
[on tailbus too](headless-agents.md#on-tailbus-too)); otherwise other
machines reach it through a session that is.

## Limits

- A message is at most 64 KiB of text. To share a file, send its path.
- A session can send at most 30 requests a minute.
- A request sent from a turn another agent's message started is one hop
  further along a chain, whichever transport carried that message: a
  request from a turn a [tailbus](tailbus.md) message started counts on
  from there, not from the start. A request that would be the fifth in a
  chain is refused in the session before it's sent, and the model is told
  "refused: this request would be the 5th in a chain of requests between
  agents (the most is 4), which looks like a loop. Answer the request you
  were given instead." So two sessions can't keep asking each other
  forever. A message that arrives that far along starts no turn: a
  request is answered at once ("Not taken: …"), and the session shows a
  line saying so ([D125](decisions/d125.md)).
- A session takes at most 30 turns from other agents' messages in any 10
  minutes, over the bus and tailbus together. More wait, in order, and
  start as there is room, so a fast loop slows to 3 turns a minute; the
  session shows a line saying how many wait and when the next starts. At
  most 50 wait: past that, a request is answered at once ("Not taken: this
  session has 50 messages from other agents waiting, which looks like a
  loop. Try again later.") and a response is shown without a turn, as a
  progress note is. A response to a request your session sent is never
  turned away, however many wait: it waits its turn, in order, like any
  other message, since your session is waiting for it. Only the broker
  sends a response, only to the session that sent the request, once, so
  nothing else can pass for one. Turns you start yourself are never
  counted or held up ([D125](decisions/d125.md), #397).
- The broker keeps at most 10,000 unhandled messages and 128 connections.
- Messages expire after 7 days, handled or not.

Delivery is at least once: a session that crashes, or closes, before it
answers a request gets it again. One that answered it doesn't, even if it
closed before it could mark the request handled, and neither does one whose
sender called it off (#518). A session acts on each message once, however
often it arrives. A response, note, ask, answer or cancel it dealt with
whose acknowledgement was lost with its connection comes again when it
joins again: it's acknowledged then, not acted on again, so it doesn't
wait in the mailbox for the next Telchar to open the session (#527). A
request isn't: one that comes again wasn't answered (its answer didn't
get through either), so it stays in the mailbox and comes again with
the session. One still waiting, running, or handed back isn't
acknowledged until it's dealt with.

## Security

The bus is yours alone. Its folder, `telchar-bus-<uid>`, is in your
runtime folder (`$XDG_RUNTIME_DIR`, Linux's `/run/user/<uid>`, or macOS's
per-user temporary folder), mode 0700, never in `$HOME` or `$TMPDIR`. Both
ends check the other's user id on every connection, and the first line of
each connection must carry the broker's random 256-bit token, which only
you can read.

macOS deletes files in its per-user temporary folder that nothing has
used for 3 days. A broker can run that long (one serving a headless
agent), so it refreshes its files' times every hour, and puts back its
registration, socket and mailbox pointer if they're gone anyway
([#427](https://github.com/reka18/telchar-code/issues/427)).

"Telchar sessions only" is a product boundary, not a security one: a
program running as you can read that token, just as it can already read
your sessions and keys. The boundary is your user account.

## Turning it off

Set `"bus": false` in [config](configuration.md), or `TELCHAR_BUS=0` in
the environment. A headless agent ignores both: the bus is how it's
reached. `TELCHAR_BUS_DIR` puts the bus in another folder (to keep
two sets of sessions apart), and `TELCHAR_BUS_IDLE_MS` changes how long an
idle broker waits before it exits.
