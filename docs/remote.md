# Remote access from a phone

> **In development.** This is being built and is not in a release yet. It
> ships in a later release. What this page
> describes is what's built so far: pairing a phone, managing paired
> devices, and watching and driving sessions from the phone. Remote
> terminals and push notifications come next.

Remote access lets you pair a phone with Telchar by scanning a QR code.
Skeptic Dog's Telchar app is the first client; the
[protocol](remote-protocol.md) is public, so anyone can write another.

- [Before you start](#before-you-start)
- [Pairing a phone](#pairing-a-phone)
- [The confirmation](#the-confirmation)
- [Devices and revoking](#devices-and-revoking)
- [The gateway](#the-gateway)
- [Settings](#settings)
- [What a phone can and can't do yet](#what-a-phone-can-and-cant-do-yet)
- [Security](#security)
- [Building without it](#building-without-it)

## Before you start

Nothing about remote access touches the network until you opt in. No
socket opens and no relay is contacted until you run `/mobile` or
`telchar remote start`, or set `"remote": {"enabled": true}` yourself.
Those first two set it for you, and say so.

Pairing a phone is like handing it your keyboard: a phone with control of a
session will be able to do nearly anything you can do in it. Pair only
phones you hold, and compare the check code every time.

## Pairing a phone

A phone pairs only from a session, and gets only the sessions you show it
([D81](../DECISIONLOG.md#d81)). In the session you want on the phone, type
`/mobile`.

With no phone paired yet, Telchar starts its gateway if it isn't running,
waits up to three seconds for its relay (not at all with `remote.relay`
set to `"none"`), so the link names it, and shows:

- a QR code to scan with the app;
- where to get the app, for a phone that doesn't have it yet
  ([D84](../DECISIONLOG.md#d84)): the
  [App Store](https://apps.apple.com/app/id6841624451)
  (`https://apps.apple.com/app/id6841624451`) and
  [Google Play](https://play.google.com/store/apps/details?id=com.skepticdogsoftware.telchar)
  (`https://play.google.com/store/apps/details?id=com.skepticdogsoftware.telchar`).
  On a narrow terminal each link gets a line of its own, printed whole so
  you can copy it;
- this machine's name, the session, and the relay;
- the `telchar://pair?…` link as text, for a phone that can't scan;
- a countdown. The code in the QR lasts three minutes, then a new one
  shows, until you close the dialog with `q` or Esc. `c` copies the link,
  where your terminal allows it.

In iTerm2, WezTerm, kitty and Ghostty the QR code is an image, 24 columns
wide and about 12 rows high. Everywhere else it's drawn with text, about
65 columns by 33 lines, so make the window that big: inside tmux, screen,
zellij or an editor's terminal (Neovim, Vim, Emacs), which don't pass
images through well; in Apple's Terminal; in a window narrower than 24
columns; and in any terminal Telchar doesn't recognise from its `TERM` and
`TERM_PROGRAM` variables ([D78](../DECISIONLOG.md#d78)). Over ssh, kitty
and Ghostty still get an image, because `TERM` crosses ssh, while iTerm2
and WezTerm get text, because `TERM_PROGRAM` doesn't.


on it.

| Command | |
|---|---|
| `/mobile` | No phone paired: the QR code, to pair one with this session. A phone paired: this session shows on it at once. |
| `/mobile pair` | The QR code, always: to pair another phone, with this session. |

**Showing another session.** With a phone paired, `/mobile` in another
session adds that session to it at once, with no QR code and nothing to
confirm on the phone: typing `/mobile` in that terminal is your consent.
Telchar says where it went:

```
This session now shows on "My iPhone".
```

With several phones paired, the session goes to all of them, and the line
names each. The phone sees the new session straight away.

**The phone follows the tab.** Once `/mobile` (or `/mobile pair`) has shown
a tab's session on a phone, the phone follows that tab
([D127](decisions/d127.md)): whatever session the tab shows next, with
`/new`, a session picked in `/sessions`, `/fork`, or a session that gets a
new id because it was deleted elsewhere, shows on the phone at once, and
the terminal says so:

```
📱 now on My iPhone
```

The sessions the tab showed before stay on the phone, so it keeps the
history. `/model`, an agent change and the other rebuilds keep the
session's id, so they change nothing on the phone. `/mobile` follows only
the phones it showed the session on: plain `/mobile` every paired phone,
`/mobile pair` only the one it pairs.

Following stops when the tab closes, when Telchar exits, or when the phone
is revoked. With tabs on, `/new`, `/fork` and a session picked in
`/sessions` open in a tab of their own: one opened from a tab a phone
follows is followed too, so its session shows on the phone at once, with
the same `📱 now on` line. A tab opened any other way (the one that takes
the place of the last tab you close, a reopened tab) isn't followed until
you type `/mobile` in it, and switching between open tabs shows nothing
new on the phone. A new Telchar follows nothing until `/mobile` runs in it.

A session shown on a phone that was never saved (nothing was sent in it)
leaves the phone when the Telchar that has it open lets it go (the tab
moves to another session, or closes), so an empty session from `/new`
doesn't linger in the phone's list. Only that Telchar can say a session
was never saved, since it knows its own session store: a Telchar that
exits, or a gateway stopped or replaced, takes nothing away.

Nothing else shows on the phone: not your other open sessions, and not a
session you start in another tab or another Telchar, until you type
`/mobile` there. A phone stays paired when every session is closed: it
shows its sessions as closed, and one comes alive on the phone when you
open it again.

There's no watch-only pairing and no all-sessions pairing: a paired phone
controls the sessions you showed it ([D62](../DECISIONLOG.md#d62),
[D81](../DECISIONLOG.md#d81)).

Each code works once. One pairing dialog runs at a time: `/mobile pair`,
or plain `/mobile` while no phone is paired, opens one in its session and
replaces a code showing anywhere else.

## The confirmation

When the phone scans the code, the terminal asks:

```
Allow "My iPhone" (ios, f8820d751e) to control "fix-the-login-page"?
Check code on the phone: 301 031 044 091
[y] yes   [n] no
(1:29 left) Answer:
```

The phone shows the same 12-digit check code. **Compare them before you
answer.** If they differ, the phone asking isn't the one in your hand:
answer `n`.

- `y` or `yes`, then Enter, gives the phone control of this session.
- `n`, Enter alone, Esc, anything else, or no answer within 90 seconds
  refuses.

Keys pressed in the moment the question appears are ignored, so a key
meant for something else can't answer it. A phone that's already paired is
marked `(paired device)` and gets only this session.

The answer is read from your terminal itself, never from piped input. Run
with no terminal (as the agent's own commands are), `/mobile` refuses
before anything starts, and shows no session on a phone.

## Devices and revoking

```sh
telchar remote devices          # paired devices and the sessions they have
telchar remote devices --all    # revoked ones too
telchar remote revoke DEVICE    # its id, a prefix of it, or its name
```

In a session, `/mobile devices` and `/mobile revoke DEVICE` do the same.
Revoking a device unpairs it and closes its connections at once, and later
`/mobile`s don't show it anything. To use it again, pair it again with
`/mobile pair`.

## The gateway

The gateway, `telchar __remoted`, is the part a phone connects to. It's
the same program as Telchar, one per user on each machine. It runs while
a device is paired and `remote.enabled` is on, or while a pairing dialog is
open, and stops a minute after there's nothing to do.

Every `/mobile` starts it when it isn't running: one that stopped, one that
died and left its files behind, or an older version's. If it can't start,
`/mobile` says why and what to do.

**Its files stay put** ([#427](https://github.com/reka18/telchar-code/issues/427)).
The gateway's folder, `telchar-remote-<uid>`, is in your runtime folder
(`$XDG_RUNTIME_DIR`, or macOS's per-user temporary folder, `getconf
DARWIN_USER_TEMP_DIR`), mode 0700; `TELCHAR_REMOTE_DIR` puts it elsewhere.
It holds the gateway's registration (`remote.json`: its pid, version and
the socket's token), its control socket (`remote.sock`) and its lock
(`remote.lock`, which names its pid). macOS deletes files in that
temporary folder that nothing has used for 3 days, a running gateway's
included, so the gateway refreshes its files' times every hour. If its
registration, socket or lock file is gone anyway, it puts it back
(`registration_restored`, `socket_restored`, `lock_restored` in the
[connection log](#the-gateway)).

A gateway nothing can reach, its registration gone (one from before this
fix, say), still holds its lock, so no other can start.
`telchar remote status` says `not answering (pid N runs, but its
registration is gone)`, and `/mobile`, `telchar remote start` and the
sessions keeping an eye on it (below) replace it: after waiting up to 10
seconds for the lock, they stop that gateway (SIGTERM, then SIGKILL if it
still holds the lock 10 seconds later) and start a new one.

Only a process that is yours and runs `telchar __remoted --dir` with this
same folder is stopped, found by the pid in its lock or, for an older
gateway that left its lock empty, by its command line. Even then it's
left alone, and `/mobile` says why, when:

- it started less than 30 seconds ago: it may still be starting;
- its registration is there, names it, and is at your Telchar's version or
  a newer one: it's only slow to answer (`status` says `not answering
  (pid N runs, but it doesn't answer)`), or yours is the older Telchar.
  One registered at an older version makes way, as any older gateway does.

Any other process holding the lock is left alone too: `/mobile` names the
pid the lock holds, which may be stale, and `lsof` on the lock shows which
process it really is.

**It comes back on its own** ([D85](../DECISIONLOG.md#d85)). While remote
access is on and a phone is paired, every Telchar you have open (the TUI,
`telchar serve`, an editor over ACP) keeps an eye on it: when its
connection to the gateway ends, every 30 seconds otherwise, and as soon as
the Mac wakes from sleep. A gateway that's gone is started again, by one of
them at a time; a start that fails waits longer before the next try, from
15 seconds up to 10 minutes, and the TUI says once that it couldn't. After
`telchar remote stop` it stays stopped (the TUI says so once) until
`/mobile` or `telchar remote start`. With remote access off or no phone
paired, nothing starts it. When it isn't running though a phone is paired,
`telchar remote status` says so, with the fix.

| Command | |
|---|---|
| `telchar remote start` | Starts the gateway (and turns `remote.enabled` on). |
| `telchar remote stop` | Stops it. |
| `telchar remote status [--json]` | Whether it's running, its relay, its direct addresses and connections, how many devices are paired, and each one's last connection from the [connection log](#the-gateway) (`last: 14:02, relay, idle_timeout`). |
| `telchar remote id` | This machine's node id (it makes the machine key the first time). |
| `telchar remote log [-n N] [-f] [--device NAME\|ID] [--since DURATION]` | The gateway's [connection log](#the-gateway): the latest lines, or follow it; only one device's (by name or short id), or only since a while ago (`2h`, `3d`). |
| `telchar remote new-port` | Move the gateway to a fresh random port (restarting it if it runs). `/mobile new-port` does the same. |

`/mobile status`, `/mobile id` and `/mobile stop` do the same in a session.

The gateway opens no listening TCP port. A phone reaches it by its node id,
through a relay or straight over your network or tailnet. When Telchar is
upgraded, the new version's gateway takes over from the old one.

**It keeps its port** ([D94](../DECISIONLOG.md#d94)). The first time the
gateway starts it takes free UDP ports and saves them in the state folder
(`remote/ports.json`); every later start, after an upgrade or a reboot
too, binds the same ones, so a phone's saved routes over your network or
tailnet still reach it. When a saved port is taken it always waits up to
5 seconds for it to be let go (the gateway it replaces may still be
closing), so a start can take that much longer. Only when a port is still
taken after that does it pick a new one,
which it saves, reports to phones as usual, and notes in the audit log
(`port_changed`) and the connection log. `/mobile new-port` (or `telchar
remote new-port`) moves it to a fresh random port and restarts the
gateway; phones pick up the new one from the machine when they next
connect.

**The port is guarded** ([D94](../DECISIONLOG.md#d94)), since it no longer
changes:

- the gateway never asks your router to forward it (no UPnP, NAT-PMP or
  PCP): phones reach it over your network or tailnet, and through the
  relay from anywhere else;
- each machine's port is random, so no two installs share one;
- before any handshake work: an address that hasn't proven it owns its IP
  (a QUIC retry) is asked to, unless a paired device connected from it
  recently, so spoofed packets cost a single reply; handshakes in flight
  are capped (32), and each address may try 30 times a minute;
- an address that fails 5 times in a minute (unpaired keys, failed
  handshakes) is ignored, with nothing sent back, for a minute, then
  twice as long each time, up to an hour.

**A paired phone's requests are limited too** ([D124](decisions/d124.md)),
per phone, however many times it reconnects, at numbers well above what
you do in the app: 600 reads, then 10 a second; 120 actions (messages,
answers, uploads, saves: everything that goes in the audit log), then one
a second; 5 background session starts, then one every 6 minutes. At once,
a phone may have 64 requests in flight, 16 event streams and 8
connections. A shared file's pieces never count, however fast they
come; a piece for a share the phone doesn't have counts as a read. Over a
limit it's told to wait (429, with how long); a phone that keeps going
anyway (more than 600 refusals in a minute) is disconnected and turned
away for a minute. It stays paired. Nothing to set: the numbers are
fixed. The protocol's [limits](remote-protocol.md#limits) have the details.

**The connection log** ([D94](../DECISIONLOG.md#d94),
[D121](decisions/d121.md)), for when a phone can't connect: `telchar
remote log` prints the latest lines (`-n 200` for more, `-f` to follow,
`--device NAME|ID` for one device's, `--since 2h` for the last two hours).
It prints a paired device's name after its short id (`id=1a2b3c4d5e
(phone-a)`), read from your devices as it prints; the file itself keeps
only short ids. `telchar remote status` (and `/mobile status`) shows each
paired device's last connection from it: `last: 14:02, relay,
idle_timeout`.

Each line starts with its UTC time and what happened, then `key=value`
fields (a value with spaces is quoted):

| Line | Fields |
|---|---|
| `started` | `version`, `files` (how many files and sockets it may have open at once: it raises its own limit to its hard limit, at most 10240 on macOS and 4096 elsewhere), `bound`: the addresses it bound. |
| `port_changed` | `detail`: the old and new ports, and why. |
| `relay` | `home`: its home relay, or `none`. |
| `connect` | `id` (the device's short id), `alpn` (`remote` or `pair`), `path`: `direct:<address>` or `relay:<url>`. For paired devices, and pairings while a code is live. |
| `path` | `id`, `from`, `to`: the path carrying the connection's data changed (from the relay to a direct address, say). `lagged=N` with `to` the path now, when changes were missed. At most 10 a minute per connection; past that, one `changes=N window=60s` line for the rest. |
| `disconnect` | `id`, `alpn`, `end` (below), `code` (a number, never text: the device's own close code with `closed_by_device`, or the QUIC transport error code with `error: transport` and `error: transport_closed`, such as 376, TLS's `no_application_protocol`), `after` (how long it lasted: `5m12s`), `path` (the one it ended on). |
| `refused` | `id`, `why` (`revoked`, `too_many` (the gateway, or this device, had as many connections open as it may), `flood` (held off for a minute after sending too many requests, [D124](decisions/d124.md)), or `pairings_unreadable`), `path`: a device this machine knows was turned away. At most one a minute per device; the rest go in the summary. |
| `refusals` | `from` (an address, or `relay:<url>` for ones through a relay), then counts: `unknown_key`, `revoked_key`, `no_code` (a pairing with no code live), `too_many` (too many connections open), `tls_failed`, `protocol_mismatch` (an app speaking a protocol this gateway doesn't serve), `handshake_timeout` (30 seconds), `pairings_unreadable` (any key while this machine couldn't read its pairings, past that key's own `refused` line), `limited` (over a limit), `ignored` (while backed off), and `window=60s`. Once a minute per address, so a flood writes a line a minute, not one per attempt. |
| `limited` | `id`, then how many of its requests each limit refused this minute: `read`, `action`, `start`, `at_once` (too many in flight, streams or connections) ([D124](decisions/d124.md)). One a minute per paired device that was refused anything, after the `refusals` lines and within the same 50 lines a minute. |
| `refusals_more` | `addresses=N`: past 50 `refusals` and `limited` lines in a minute, how many more addresses there were; and `devices=N`, how many more devices were limited, when there were any. |
| `closed` | `id`, `why=flood`: a paired device sent more than 600 refused requests in a minute, so its connections were closed with code 4, and new ones are for a minute (each with its `refused why=flood` line, one a minute). Counts towards the 50 lines a minute. |
| `settings_unreadable` | `why`: the settings file couldn't be read for the moment (out of file descriptors or memory, or the read was interrupted). It keeps running on the settings it last read and tries again every 2 seconds. Once until they're read again. A file that's missing, can't be opened for another reason, or reads but won't parse (a syntax error, say) stops the gateway instead (`stopped why="the settings couldn't be read: …"`). |
| `settings_read` | The settings could be read again after a `settings_unreadable`. |
| `registration_restored` | `was` (`missing`, or `not_ours`: another gateway's): the gateway put its registration back ([#427](https://github.com/reka18/telchar-code/issues/427)). |
| `registration_unwritable` | `was`, `why`: it couldn't. |
| `socket_restored` | Its control socket was gone, or another gateway's registration stood in its place, and it bound it again. |
| `lock_restored` | Its lock file was gone, and it made and took a new one. If another gateway took the new one (its pid in it), it stops instead (`stopped`). |
| `lock_restore_failed` | `why`: its lock file was gone and couldn't be put back yet (out of file descriptors, say, or another process checking it for a moment). It tries again every tick, logged once until it works. |
| `replaced_unreachable` | `pid`, `registration` (`missing`, or `unanswered` when it was there but nothing answered): a `/mobile` or `telchar remote start` told a gateway nothing could reach to stop (SIGTERM), to start a new one. |
| `killed_unreachable` | `pid`, `registration`: that gateway still held its lock 10 seconds later, so it was killed (SIGKILL). |
| `stopped` | `why`. |

How a connection ended (`end=`): `closed_by_device` (with its `code`),
`idle_timeout` (the phone went quiet, or the path died), `reset`, `error:
<kind>` (`version_mismatch`, `transport`, `transport_closed` or
`cids_exhausted`), or, when the gateway closed it, why: `stopping` (it's
stopping, or a newer Telchar is taking over), `pairing_done` (a pairing
was made), `pairing_timeout` (none made in the time a pairing connection
has), `pairing_failed` (none made: a wrong code, say), `revoked` (revoked
while connected), `no_code` (the pairing code went before the pairing
began), `pairings_unreadable`, `too_many` (the device already had 8
connections open; usually it gets a `refused` line instead, before any
`connect`), `flood` (closed with code 4 after too many requests), or
`closed_by_gateway`.

Refusals through a relay are only logged: they never count towards an
address's limit or backoff, since every phone away from your network
shares that relay.

Never in the log: a whole node id (only its first 10 characters), a key,
token, pairing code or cookie, anything a phone sent (not even the text
of its close reason), a request's path or content, session ids, prompts or
file names. The file is `remote/gateway.log` in the state folder
(`~/.local/state/telchar`), only readable by you, kept under 1 MiB (the
older part moves to `gateway.log.1`, so at most 2 MiB). Lines older than
30 days are deleted from both parts on each rotation, when the gateway
starts, and once a day while it runs. Writes and deletions take a lock
(`gateway.log.lock`), so a gateway taking over from another never loses a
line. The gateway keeps the log open, so it can still write it when it has
run out of file descriptors; if the log is rotated just then, its lines go
on into `gateway.log.1`, past the 1 MiB, until it can open the new file. `telchar remote log` only reads: it opens your devices read-only for
their names, and when they can't be read it prints the log without names
and says so.

## Settings

Remote access is set only in your own global config
(`~/.config/telchar/telchar.json`). A `remote` key anywhere else (a
per-repo file in `projects/`, `$TELCHAR_CONFIG`,
`$TELCHAR_CONFIG_CONTENT`) is ignored, and `telchar debug config` warns
about it, so a project can never turn remote access on or change its
relay.

```jsonc
"remote": {
  "enabled": false,       // set by /mobile and `telchar remote start`
  "relay": "default",     // "default", a relay URL of your own, or "none"
  "prompt_timeout": "30m" // how long a prompt a phone may answer waits; 0 for ever
}
```

| Key | Default | |
|---|---|---|
| `enabled` | `false` | The gateway runs only while this is on. Turning it off stops a running gateway within a few seconds. Settings it can't read for the moment (out of file descriptors, say) don't stop it: it carries on as it was and reads them again. Settings that won't parse do stop it. |
| `relay` | `"default"` | `"default"` is Skeptic Dog's relays (`relay-us.codesmith.skepticdogsoftware.com`; more regions to come). n0's public relays are never used by default. A URL (`https://…`) uses that one relay. `"none"` uses direct addresses only: your LAN and tailnet. |

| `prompt_timeout` | `"30m"` | In a session a phone has control of, how long a permission request or question waits for an answer from anywhere before it's refused (`"90s"`, `"2h"`, …; `0` waits for ever). In `telchar serve`, it replaces the 30-second refusal of prompts no client sees. |

A wrong value is an error, not a fallback, so a typo can't send traffic
somewhere you didn't mean.

The design's other settings (`notify`, `push_endpoint`, `terminal`,
`terminal_unlock`) come with the features they control.

## What a phone can and can't do yet

**It can follow sessions.** A paired phone sees the sessions you showed it
(the one you paired it from, each one you typed `/mobile` in since, and
each one a tab it follows showed next) and
follows them live: your
prompts, as you type them in the terminal, the model's answer as it
streams, each tool call and its output, permission requests and questions
and how they were answered, and when a turn ends. If the phone loses its
connection in the middle of a turn, it picks up where it left off, with
nothing missing or twice.

A session you have open in Telchar (the TUI, `telchar serve`, or an
editor over ACP) shows live. One that's open nowhere shows as closed: the
phone can read its history but nothing new happens in it. The phone sees
it come alive when you open it again.

**It can drive them.** A session on the phone is under its control: there's
no watch-only grant. In a session that's open somewhere, the phone can:

- **Send a message,** which runs in the session as if you'd typed it
  there, with the same agent, permission rules and sandbox. The terminal
  shows it as `📱 From <phone's name>`. While a turn runs, the phone has to
  wait for it to end; nothing is queued.
- **Run slash commands:** your custom commands, MCP servers' prompts,
  `/review` and the other native commands, and `/compact`. A command that
  runs shell commands to fill in its prompt asks for them as usual. The
  terminal's own commands (`/exit`, `/sessions`, `/mobile` and the rest)
  never run from a phone: that text goes to the model as a message.
- **Stop the running turn,** as Esc does.
- **Answer permission requests and questions.** They show on the terminal
  and the phone at once, and the first answer wins. When the phone
  answers first, the terminal's dialog closes and says so; keys pressed in
  the 300 ms after a dialog appears or closes are ignored, so a key meant
  for one never answers the next. A phone answers "once", "for this
  session" or "no", not "always", which saves a rule and stays at the
  terminal; the exception is a prompt Claude Code asks on its own tools,
  which a phone may answer "always" too, saving the rule the prompt shows
  ([D108](decisions/d108.md)). It can allow reads of secret files that always ask, as you
  can. An edit's request shows the phone its diff.
- **Switch the agent, model and effort.** A change made during a turn
  applies when the turn ends.
- **Send photos with a message,** up to three, JPEG or PNG, 5 MiB each
  (the app turns other formats into JPEG). The machine removes a photo's
  location and other metadata, turns it upright, and keeps it in
  `remote-uploads` in the data folder (only readable by you, never in the
  project) until the message goes, for at most an hour. The model gets it
  as it gets a pasted image, made to fit the `media.image` limits; a model
  that can't see images is told so. The terminal shows it as
  `[Photo <name>, <width>×<height>]` under the phone's text, an editor
  over ACP as an image in the prompt, and `telchar serve`'s clients in
  the stored message. A message can be photos alone, with no text: nothing
  is written in for it.
- **Load a session light.** The app can open a session with its images
  described (type, size, name) instead of carried, and fetch each one
  when it shows it: photos, images pasted at the terminal, and tools'
  images alike.
- **Use less data.** On a poor or metered connection the app can ask
  for less: no command output or reasoning as it streams, text twice a
  second instead of ten times, long results cut to their start and end,
  and only the newest messages when it opens a session. A result's whole
  output is fetched when you open it. Permission requests, their diffs
  and questions are never cut. The app can also have each event and each
  page of output compressed. Events are compressed one at a time, never
  as a stream, so what one holds can't be worked out from the size of
  another.
- **Undo and redo the latest turn,** as `/undo` and `/redo` do, while the
  session is idle. The terminal says the phone did it. An editor's session
  (ACP) is undone in the editor, not from a phone.
- **See what the session changed:** the latest turn's changes or the
  whole session's, as a diff from its snapshots, even for a session that
  isn't open. Secret files such as `.env` are named but never shown.
- **See the session's running commands,** read a background command's
  output, stop one, or move the running turn's commands to the background.
- **Open the session's files** ([D105](decisions/d105.md)): files in the
  session's folder, in its shared folder, and files its tools read, wrote
  or edited, or that were attached with `-f`. The app shows Markdown,
  PDFs, spreadsheets, images and text. Anything else on the Mac looks
  missing to the phone. Secret files such as `.env` and Telchar's own
  files are refused even when the session named them, links included. A
  file over 10 MiB asks first, stating its exact size; one over 100 MiB
  never opens. A download cut short resumes where it stopped, and the app
  downloads nothing in low data mode.
- **Share a document or an image with the session:** a PDF, a spreadsheet
  (`.xlsx`, `.csv`, `.tsv`), Markdown, text, JSON, or a PNG, JPEG, GIF,
  WebP or HEIC image, up to 100 MiB (over 10 MiB the app asks first). It's
  sent in pieces, so a lost signal, a phone asleep or a restarted gateway
  never makes it start again; a partial upload waits a day for the rest.
  The machine checks the whole file, then puts it in the session's
  shared folder, `sessions/<id>/shared/` in the data folder (only readable
  by you), never over a file already there. A message can name it, and
  the agent is told where it is: the session's agent reads its own shared
  folder without asking, but can't change it (it copies a file into the
  project to edit it), and no other session's agent can read it at all.
  The shared files are kept until 30 days after you last used the
  session (a prompt, opening it, opening or sharing a file), and go with
  the session when it's deleted; automations' turns don't count as use.
  In the terminal, `/shared` lists them with that date, and `/shared save
  NAME [PATH]` copies one out.
- **See the session's artifacts** <a id="artifacts"></a>([D106](decisions/d106.md)): one
  list per session of what the agent made with the
  [`artifact` tool](tools.md#artifact) (documents, code, diagrams, tables
  and pages, every version kept), the renderable files its tools wrote,
  and the files you shared. The app shows each where it was made in the
  transcript, and draws HTML and SVG in a sandbox: scripts may run, but
  reach no network, storage or app. Artifacts and shared files are kept
  until 30 days after you last used the session (saving or opening one
  counts too), and every item says when it goes; a file the session wrote
  is yours and never goes. The phone's session list flags a session whose
  unsaved items expire within 7 days, as `telchar session list` does.
  "Save to Mac" copies an item into the session's folder (`artifacts/NAME`
  by default), never over a file, never outside the folder and never to a
  secret or protected path, and the item records the copy; "Save to phone"
  downloads it.
  In the terminal, `/artifacts` lists and opens the session's items and
  `/artifacts save ID [PATH]` copies one into the project (see
  [artifacts](interactive-ui.md#artifacts)).

Each phone's read state (which sessions it has read up to where) is kept
in `remote.db`, so it survives reinstalling the app.

Everything a phone does goes in the machine's audit log (in `remote.db`),
never what it said. The gateway's own entries say where and why
([D85](../DECISIONLOG.md#d85)):

| Entry | `detail` |
|---|---|
| `gateway_started` | Its home relay's URL, or `none` until it has one. |
| `relay_changed` | The new home relay's URL, or `none` when it has none; once per change, not on every reconnect to the same relay. |
| `gateway_stopped` | Why: `telchar remote stop`, `replaced by Telchar <version>`, `idle: …`, `remote.enabled was turned off`, `the settings couldn't be read: …` (a settings file that won't parse, say), or `the network endpoint closed`. |

The audit log keeps every entry for at most 90 days, and by count
([#299](https://github.com/reka18/telchar-code/issues/299)):

- **Your own decisions** (`paired`, `grant_added`, `grant_removed`,
  `revoked`, `pairing_refused`) are never removed by count, only after 90
  days, so no amount of other entries can push them out.
- **Failed pairing claims** (`claim_failed`, `claim_locked`) keep the
  newest 10,000 of their own.
- **Every other entry of a device** keeps that device's newest 5,000
  ([D124](decisions/d124.md)), so one phone that floods can push out only
  its own record, never another's. A session a phone started is recorded
  as `grant_started`, the phone's own act, in this class; `grant_added`
  is a grant you made at the terminal. So are the automatic entries of a
  phone following a tab ([D127](decisions/d127.md)): `grant_followed`, a
  session the tab showed next, and `grant_dropped_unsaved`, the grants on
  a session that was let go never saved.
- **The gateway's own entries** (no device) keep the newest 10,000.

A phone over a request limit adds one `rate_limited` entry (its detail
says which limit) the first time in an hour, so at most 24 a day.

Older entries are deleted, a few thousand at a time, when the gateway or
`telchar remote revoke` opens `remote.db`, and at most once an hour
while entries are written. A prune that fails is tried again later, is
reported once on the gateway's error output, and never stops the gateway
or loses the entry being written.

`telchar remote log` shows the gateway's connection log, not audit
entries: it only reads device names from `remote.db`, read-only, and
never changes it. Only the gateway and `telchar remote revoke` prune the
audit log. Commands that only read the list of devices (`telchar remote
devices`, `status` and `share`, and Telchar's check whether to start the
gateway) open `remote.db` for writing only to create or update its
tables, and never delete audit entries.

**It can't yet:** open terminals or get push notifications. Those come
next. A phone will never run shell commands outside a turn, fork, delete
or archive sessions, see your environment, or edit your saved permission
rules.

How each process finds the gateway: while `remote.enabled` is on and the
gateway runs, every Telchar you have open registers its sessions with it
over its private socket (with the same token and user check as
`telchar remote` uses), and tries again every few seconds, so a gateway
started later, by `/mobile` elsewhere, finds them.

## Security

- **Keys.** The machine key is `remote-key` in the data folder
  (`~/.local/share/telchar`), only readable by you. Each phone has its
  own key; a device's id is the key its connection proved, never what it
  says about itself.
- **The code.** It's 16 random bytes, valid for three minutes and for one
  claim. A phone that makes more than five bad claims in a minute is locked
  out for five minutes, and its claims while locked can't use up the live
  code.
- **The check code** has 12 digits, so someone who sees your QR code can't
  make a key that matches the code you'll compare within its three
  minutes.
- **From the agent.** The agent runs commands as you, so the remote files
  are guarded: reading or writing `remote-key`, `remote.db` or the
  gateway's folder always asks, whatever you've allowed before. Its
  `telchar remote` commands always ask too, except `id` and `status`.
- **The gateway's socket** is yours alone: in a private folder, checked
  for your user id, with a token only you can read.
- **Names.** A device's name is cut to 64 characters, with control and
  text-direction characters removed, so it can't disguise the prompt.

## Building without it

Remote access is the `remote` cargo feature, on by default. Build without
it with:

```sh
cargo build --release --no-default-features
```

Such a build has no `telchar remote` command, `/mobile` says it's
missing, and no networking code for it is compiled in. The guards on the
remote files stay, in case another build left them.
