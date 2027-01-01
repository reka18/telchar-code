# The remote protocol

> **In development**, like [remote access](remote.md) itself. This page
> describes the parts built so far: the transport, pairing, the error
> shape, watching sessions (the read routes and the events) and
> [control](#control). The remote terminal and push wake-ups come later.
> The JSON Schema for every body is
> [remote-protocol.schema.json](remote-protocol.schema.json).

This is the wire protocol between a Telchar machine's gateway
(`telchar __remoted`) and a client such as a phone app. It's public:
anyone may write a client.

The names on the wire are Telchar's from 1.0.0
([D79](../DECISIONLOG.md#d79)): the ALPNs `telchar/pair/1` and
`telchar/remote/1`, the media type `application/x-telchar-events-1` and the
check code's `telchar-pair-check/1`. The names before them are refused, with
no fallback, so a phone app from before the change can't connect or pair
until it's updated. The pairing link's scheme is `telchar://` (see
[The link](#the-link)).

- [Transport](#transport)
- [Requests](#requests)
- [Errors](#errors)
- [Pairing](#pairing)
- [The check code](#the-check-code)
- [Paired connections](#paired-connections)
- [Limits](#limits)
- [Sessions](#sessions)
- [Events](#events)
- [Resuming](#resuming)
- [Rebuilding a turn](#rebuilding-a-turn)
- [Control](#control)
- [Versioning](#versioning)

## Transport

The machine and each device have an ed25519 key. A key's id (its **node
id**) is the public key as 64 lower-case hex characters. The client dials
the machine's node id over [iroh](https://iroh.computer) 1.5: QUIC with
TLS 1.3, authenticated by both keys, direct or through an encrypted relay.
The machine opens no listening TCP port.

The machine doesn't publish its addresses anywhere (no DNS or pkarr
lookup): a client keeps the relay URL and the direct addresses from the
claim's answer (`machine.relay` and `machine.addrs`, or the link's `r` and
`a` when the answer has none), and dials the node id it pinned from the
link, never another. The gateway's ports change every time it starts, so
each time it connects, a client replaces what it kept with `relay` and
`addrs` from [`GET /v1/machine`](#the-machine)
([D85](../DECISIONLOG.md#d85)).

| ALPN | For |
|---|---|
| `telchar/pair/1` | Claiming a pairing code. |
| `telchar/remote/1` | Everything a paired device does. |

The machine closes a connection with these application error codes:

| Code | When |
|---|---|
| 0 | The gateway is stopping, too many connections are open, a pairing connection is done, or (on `telchar/remote/1`) the machine couldn't read its pairings. Try again later. |
| 1 | On `telchar/remote/1`: the device key isn't paired, or was just revoked. |
| 2 | A connection whose ALPN the gateway doesn't serve. (In practice the TLS handshake already fails for an ALPN other than the two above, with `no_application_protocol`, so no connection is made.) |
| 3 | On `telchar/pair/1`: no pairing code is live (no pairing dialog is open). |
| 4 | On `telchar/remote/1`: this device sent too many requests, ignoring the 429s ([Limits](#limits), [D124](decisions/d124.md)). Its connections are closed, and new ones are closed at once with code 4 for 60 seconds. It stays paired: wait at least 60 seconds before connecting again, and don't treat it as unpaired. |

## Requests

Each bidirectional stream carries one HTTP/1.1 request and its response,
then both sides finish the stream. The connection is the authentication:

- there's no `Authorization` header;
- `Host` is ignored;
- a request with an `Origin` header is refused (400 `bad_request`);
- a body needs a `Content-Length` (no transfer encodings) and may be at
  most 64 KiB (413 `too_large`), except a photo's upload, which may be 5
  MiB ([Sending photos](#sending-photos)), and a piece of a shared file,
  which may be 1 MiB ([Sharing a file](#sharing-a-file)); the head may be
  at most 16 KiB;
- a request must arrive within 10 seconds of the stream opening (30 on
  `telchar/remote/1`, and 120 for a photo's upload or a shared file's
  piece).

Responses are `application/json` with a `Content-Length`, except an event
stream ([Events](#events)), a media item's bytes ([Light
loading](#light-loading)) and a session's file ([A session's
files](#a-sessions-files)). Two answers may come with a `Content-Encoding`
when the request asked for one ([Compression](#compression)); a request
never has one.

**An answer before the body.** The machine can refuse a request from its
head alone, before reading its body: 413 `too_large` from its
`Content-Length`, 429 `too_many_uploads` from the device's quota, 429
`rate_limited` from the device's [limits](#limits), 400 for a bad head.
It doesn't read the rest of the body, nor read and discard it. It sends
the whole answer, finishes its side of the stream, waits until the
device has acknowledged the answer, and then stops the request stream:
QUIC `STOP_SENDING` with application error code 0. It never resets the
answer's side. So:

- a client that writes the body while it reads gets the whole answer, then
  its write fails with "stopped, code 0";
- a client that writes the whole body before reading may find its write
  blocked (the machine gives no more flow-control credit for a body it
  won't read) until the `STOP_SENDING` comes, then failing with code 0.
  The answer is already there to read.

Either way, when writing the body fails because the stream was stopped,
read the answer and act on its status: it's complete, never cut short.

## Errors

Every error body is:

```json
{"error": {"code": "code_expired", "message": "that pairing code is wrong, used or expired; scan the QR code again"}}
```

| Code | Status | |
|---|---|---|
| `bad_request` | 400 | A malformed request or body. |
| `not_found` | 404 | No such route, or a session the device has no grant for (never 403, so a device can't probe which sessions exist). |
| `pairing_refused` | 403 | The terminal refused the pairing, or didn't answer in time. |
| `code_expired` | 410 | The pairing code is wrong, already used, or expired. |
| `too_large` | 413 | The request is too large, or a photo is over its size or dimensions, or a media item is over the most the machine sends (20 MiB). |
| `unsupported_type` | 415 | A photo that isn't a JPEG or PNG, or that doesn't decode as one; a shared file that isn't a document or image, or isn't the type its name says. |
| `rate_limited` | 429 | Too many bad claims from this device key; or, from a paired device, too many requests ([Limits](#limits)): the error then has `class` and `retry_after_ms`. |
| `too_many_uploads` | 429 | The device has as many photos waiting, or uploading, as it may; or as many shared files in progress (or the machine has). |
| `secret` | 403 | A session's file that a secret-file guard covers ([A session's files](#a-sessions-files)). |
| `protected` | 403 | A session's file that's one of Telchar's own, or another session's shared file or artifact. |
| `not_a_file` | 404 | A session's path that's a folder, a socket or a device. |
| `confirm_needed` | 409 | A file over 10 MiB to download or share: the error has `name`, `size` and a `warning` to show; ask again with `confirmed`. |
| `low_data` | 409 | A file's download asked for with `detail=low`. |
| `exists` | 409 | Saving an artifact where a file already is: never overwritten. The error's `path` says where ([A session's artifacts](#a-sessions-artifacts)). |
| `offset` | 409 | A shared file's piece that doesn't start where the upload stands: the error's `offset` says where it does. |
| `incomplete` | 409 | A message names a shared file that hasn't finished uploading. |
| `checksum` | 422 | A shared file whose SHA-256 isn't the one given at the start. The upload is deleted. |
| `no_snapshots` | 409 | An undo or redo in a project whose file checkpoints are off. |
| `unsupported` | 409 | The process holding the session can't do this (an editor's session can't be undone from a device). |
| `busy` | 409 | A turn is running in the session (or still stopping). |
| `closed` | 409 | No process holds the session, so nothing can run it. Open it on the machine first. |
| `unavailable` | 503 | The process holding the session couldn't take the request: nothing was done. On a control route this is definite (see [Control](#control)). |
| `outcome_unknown` | 504 | A control request reached the process holding the session, which may have acted on it, but its answer didn't come. |
| `internal` | 500 | The machine couldn't save the pairing. |
| `hosting_off` | 409 | Background sessions aren't set up: `telchar configure` never ran, or the host isn't running ([Background sessions](#background-sessions)). |
| `folder_not_allowed` | 403 | Not an allowed folder or under one (or no longer under the home folder). |
| `folder_gone` | 410 | The folder, or a reopened session's folder, doesn't exist. |
| `limit_reached` | 429 | The machine already runs as many background sessions as it may. The message says how many. |
| `not_background` | 409 | A stop on a session that isn't a background session (it's open in a terminal or editor). |
| `start_timeout` | 504 | The background session started but hasn't come up yet. It shows in `GET /v1/sessions` when it does. |
| `host_failed` | 500 | The host couldn't do what was asked (its message says why). |

`message` is for people; clients act on `code`. New codes may be added: a
client treats an unknown code by its status.

## Pairing

### The link

The QR code holds a link:

```
telchar://pair?v=1&n=<node id>&r=<relay URL>&a=<addresses>&m=<machine>&s=<session>&c=<code>
```

The scheme is case-insensitive. A machine writes `telchar://` from 1.0.0
([D76](../DECISIONLOG.md#d76)). A link with the scheme from before
1.0.0 comes from a machine on the old wire names
([D79](../DECISIONLOG.md#d79)), which can't pair: a client refuses it as
an old machine's (`oldMachine` in the vectors), saying to update the
machine, and so does Telchar's own reader ([D104](decisions/d104.md)).

| Key | | |
|---|---|---|
| `v` | required | `1`. |
| `n` | required | The machine's node id. |
| `r` | optional | Its home relay URL. Telchar waits up to three seconds for the home relay before showing a code, so the link names it ([D85](../DECISIONLOG.md#d85)); past that it names the first relay `remote.relay` names, and with relays off there's no `r`. |
| `a` | optional | Direct addresses, comma separated (`ip:port`, IPv6 in brackets): at most three (see below). |
| `m` | required | The machine's name. |
| `s` | optional | The session the pairing offers: the one `/mobile` was typed in. Telchar always writes it since 1.0.0 ([D81](../DECISIONLOG.md#d81)); it's optional for links from before. |
| `c` | required | The pairing code. |

Every value is percent-encoded, leaving only RFC 3986's unreserved
characters (`A-Z a-z 0-9 - . _ ~`) as they are; `+` is a plus, not a space.
Telchar's links pass the published `pairing.json` vectors.

**Direct addresses in the link** ([D80](../DECISIONLOG.md#d80)). So the QR
code stays small, `a` carries at most three addresses, best first:

1. one private LAN IPv4 address (RFC 1918: `10/8`, `172.16/12`,
   `192.168/16`), preferring a wired or Wi-Fi interface, then `192.168/16`,
   `10/8`, `172.16/12`;
2. one Tailscale address (`100.64.0.0/10`, or `fd7a:115c:a1e0::/48` when
   there's no IPv4 one), counted as Tailscale only on a `tailscale…` or
   `utun…` interface, or one whose name isn't known; on any other
   interface (a carrier's CGNAT, another VPN) the range is neither LAN nor
   tailnet, and left out;
3. a private LAN IPv4 address on a second interface (wired and Wi-Fi,
   say), if there is one.

Never a public, loopback or link-local address, an IPv6 LAN address (no
duplicates of an interface's IPv4 one), an address in Docker's
`172.17.0.0/16`, or one on a container, VM bridge or tunnel interface
(`docker0`, `br-…`, `bridge…`, `veth…`, `utun…`, `wg…` and the like,
where the interface's name is known). A machine with no LAN or tailnet
address puts one fallback in `a` instead: a global IPv6 address (not a
ULA), else a public IPv4 address, on an interface that isn't a container,
bridge or tunnel. A machine with none of these either leaves `a` out. The link is enough to pair over the LAN or the tailnet without the
internet, before the phone has reached the relay, or with the relay down;
the claim's answer then gives the full list. A client must still take an
`a` of any length: links from before 1.0.0 carry more.

The **pairing code** is 16 bytes from the OS RNG as base64url without
padding (22 characters). It's valid for 180 seconds and for one claim, and
only one is live per machine. While the pairing dialog is open, a new code
replaces each one that runs out.

### The claim

On `telchar/pair/1`:

```
POST /v1/pair/claim
{"code": "pn00cOpwBxfLmPR62H1EaQ",
 "device": {"name": "My iPhone", "platform": "ios"},
 "push": {"kind": "apns", "token": "…"},
 "unlock_key": {"alg": "ES256", "spki": "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE…"}}
```

- The **device id** is the node id the connection authenticated, never
  anything in the body.
- `device.name` loses control and text-direction characters and is cut to
  64 characters; `device.platform` the same, cut to 32. Neither may be
  empty after that.
- `push` (optional): `kind` is 1 to 32 of `A-Z a-z 0-9 - _`; `token` is
  opaque, 1 to 4096 bytes. It's stored for wake-ups, which come later.
- `unlock_key` (optional): `alg` is `ES256`; `spki` is the DER
  SubjectPublicKeyInfo of a P-256 key, standard base64 with padding. It's
  stored with the device for unlocking terminals later, and replaced only
  by pairing again.

The machine answers:

| Status | When |
|---|---|
| 200 | The terminal allowed it. |
| 400 `bad_request` | The body is malformed. This doesn't use up the code. |
| 403 `pairing_refused` | The terminal refused, or nobody answered within 90 seconds. |
| 410 `code_expired` | The code is wrong, used or expired. |
| 429 `rate_limited` | This device key made more than 5 bad claims in 60 seconds, and is locked out for 5 minutes. |

A claim with the right code uses it up at once, whatever the answer. The
request is held while the terminal asks, for at most 90 seconds. Claims
from a locked-out key are refused before the code is looked at, so they
never use it up; the lockout is per device key, so another phone can still
claim.

A 200's body:

```json
{"machine": {"id": "<node id>", "name": "my-mac",
             "relay": "https://relay.example.com/",
             "addrs": ["192.168.1.20:61823", "100.64.0.7:61823", "10.0.0.5:61823",
                       "203.0.113.9:61823", "[2001:db8::20]:61823", "[fd7a:115c:a1e0::7]:61823"]},
 "device": {"id": "<the device's node id>", "name": "My iPhone", "platform": "ios"},
 "grants": [{"session": "ses_1a21547aca5e297de", "scope": "control"}]}
```

`machine.addrs` ([D80](../DECISIONLOG.md#d80)) is every direct address of
the machine a phone could dial (`ip:port`, IPv6 in brackets), uncapped: the
link's first, in its order, then the rest, IPv4 before IPv6, without
repeats. Public and IPv6 addresses are in it. Left out are addresses nobody
can dial (unspecified, loopback, multicast, broadcast and link-local) and
container, VM bridge and tunnel addresses (as for the link), except
Tailscale's. It's always an array, and may be empty. A client keeps it in
place of the link's `a`; a machine from before 1.0.0 doesn't send it, and
then the client keeps the link's.

`machine.relay` ([D85](../DECISIONLOG.md#d85)) is the machine's home relay
URL as a full URL, or `null` until the gateway has a home relay (it's
connected to one, or has chosen one); never an empty string. A client keeps
it in place of the link's `r`, which a link may not have; when it's `null`
or missing (a machine from before 1.0.0), the client keeps the link's.

`grants` lists every grant the device now has. A grant's `session` is a
session id: the one the pairing offered, and any it had before. A grant is
control of the session: `scope` is always `control`. (There was a `watch`
scope in development builds; it's gone, and the field stays so clients
that read it keep working.) A device that was already paired keeps its
grants and gets the new one (replacing any it had on that session).

**Since 1.0.0 ([D81](../DECISIONLOG.md#d81)) a pairing always offers a
session,** and a grant is always on one session: there's no `*` (every
session) grant and no pairing with no session. A machine deletes `*` grants
earlier builds made, leaving the device paired with its other grants. A
client may drop its handling of `*`; one that still sees it treats it as
no session. Other sessions reach the device only when the person types
`/mobile` in them on the machine (or, since #448, a tab the device
follows shows them, below), which grants each paired device the
session at once, with nothing asked on the phone: the device's
`GET /v1/events` streams get a `session_granted` event for it (see
[Events](#events)), and its next `GET /v1/sessions` lists it.

**Since #448 ([D127](decisions/d127.md)) a phone follows the terminal tab
`/mobile` showed it,** so a device also gets a grant, and a
`session_granted`, each time that tab shows another session (`/new`, a
picked session), with nothing asked on the phone. A grant on a session that
was never saved goes when the process holding it lets it go saying so
(never when that process's connection ends, or the gateway stops): it leaves
`GET /v1/sessions`, and its routes answer 404 as for any session without
a grant. No event says so: the next `GET /v1/sessions` doesn't list it.

## The check code

Both screens show a check code, so the person can see that the phone
asking is the one in their hand. It's computed over exactly these bytes
(UTF-8, `\n` between fields, no trailing newline):

```
telchar-pair-check/1
<code>
<machine node id, lower-case hex>
<device node id, lower-case hex>
```

Take SHA-256 of them, read the first 8 bytes as a big-endian unsigned
integer, take it mod 10^12, zero-pad it to 12 digits and show it in groups
of three: `301 031 044 091`.

For example, code `pn00cOpwBxfLmPR62H1EaQ`, machine
`aa980150be84faa3788d7d170f02984f084bcaeb6871fe1fe7805ff2505a375c` and
device `f8820d751e90d88eca3b848440efc98ae226f1552a6fb5c76c7ad09c96832dc6`
give `301 031 044 091`.

## Paired connections

On `telchar/remote/1`, only a paired, unrevoked device key is accepted;
any other connection closes with code 1. Revoking a device closes its open
connections with code 1 at once.

Every route checks the device's grants. A session it has no grant for
answers 404 `not_found` on every route, and the lists leave it out.

| Route | |
|---|---|
| `GET /v1/machine` | The machine and what it supports. |
| `GET /v1/sessions` | The sessions the device has grants for. |
| `GET /v1/sessions/{id}` | A snapshot of one: its messages, and where its event stream goes on from. |
| `GET /v1/sessions/{id}/messages` | Its messages, a page at a time. |
| `GET /v1/sessions/{id}/events` | Its events, as they happen (Server-Sent Events). |
| `GET /v1/events` | The events of every session the device has grants for. |
| `GET /v1/sessions/{id}/config` | Its agent, model and effort, and the choices. |
| `GET /v1/sessions/{id}/commands` | The slash commands a device may run in it. |
| `GET /v1/sessions/{id}/media/{ref}` | One image or file of its history, as its bytes ([Light loading](#light-loading)). |
| `GET /v1/sessions/{id}/artifacts` | Its bucket: its artifacts and the files it wrote or was shared ([A session's artifacts](#a-sessions-artifacts)). |

The routes that drive a session are in [Control](#control). A device with
a grant on the session may use all of them: every grant is control.

### The machine

```json
{"id": "<node id>", "name": "my-mac", "version": "0.8.0", "protocol": 1,
 "features": ["watch", "control", "session_reply", "attachments", "undo", "diff", "jobs", "read_state",
              "media_meta", "detail_low", "tool_output", "snapshot_limit", "compression",
              "session_files", "share_upload", "artifacts", "claude_always", "agents",
              "ask_comment", "permission_mode", "permission_mode_change", "auto_blocked",
              "step_limit_ask", "history_origin", "rate_limit"],
 "relay": "https://relay.example.com/",
 "addrs": ["192.168.1.20:61823", "100.64.0.7:61823"]}
```

**Where the machine is now** ([D85](../DECISIONLOG.md#d85)). The gateway
picks a new port every time it starts, and a link can lack `r`, so what a
client kept from pairing goes stale. `relay` and `addrs` say where the
machine can be reached at the moment of the request, by the same rules as
the [claim's answer](#the-claim):

- `relay` is the home relay URL as a full URL string, or `null` until the
  gateway has one; never an empty string.
- `addrs` is the same list, in the same order, as the claim answer's
  `machine.addrs`: every direct address a phone could dial, uncapped. It's
  always an array, and may be empty.

A client replaces the relay and addresses it kept with these each time it
connects (a `null` relay leaves the one it has). A machine from before
1.0.0 sends neither.

`features` lists what this machine supports; a client hides what isn't
listed:

| Feature | |
|---|---|
| `watch` | The read routes and the event streams. |
| `control` | Aborting, answering permission requests and questions, and changing the agent, model and effort ([Control](#control)). |
| `session_reply` | Sending messages and slash commands. |
| `attachments` | Sending photos with a message ([Sending photos](#sending-photos)). |
| `undo` | Undoing and redoing the latest turn ([Undo and redo](#undo-and-redo)). |
| `diff` | The changes a session's turns made ([Changes](#changes)). |
| `jobs` | The session's running commands and their output ([Running commands](#running-commands)). |
| `read_state` | What the device has read, kept on the machine ([Read state](#read-state)). |
| `media_meta` | `?media=meta` on the snapshot and messages routes, and the media route ([Light loading](#light-loading)). |
| `detail_low` | `?detail=low` on the event streams, the snapshot and the messages route ([Low detail](#low-detail)). |
| `tool_output` | A tool call's whole output, in pages ([A tool's output](#a-tools-output)). |
| `snapshot_limit` | `?limit=N` on the snapshot ([Sessions](#sessions)). |
| `compression` | Event streams as frames with each event compressed on its own, and coded answers on the two output routes ([Compression](#compression)). |
| `session_files` | Opening the session's files: its folder's, its shared folder's and those its tools named ([A session's files](#a-sessions-files)). |
| `share_upload` | Sharing a document or image from the phone into the session, in resumable pieces, and `shared` on a message ([Sharing a file](#sharing-a-file)). |
| `artifacts` | The session's bucket: its artifacts, the renderable files it wrote and the files shared into it, the `artifact` event, the snapshot's `artifacts`, the session list's `bucket`, and saving an item into the session's folder ([A session's artifacts](#a-sessions-artifacts)). |
| `claude_always` | Answering `always` to a prompt Claude Code asks, one whose `permission` event has `"always": true` ([Answering prompts](#answering-prompts), [D108](decisions/d108.md)). |
| `ask_comment` | A `permission` event's `options`, and a `comment` with any answer to it ([Answering prompts](#answering-prompts), [D112](decisions/d112.md)). |
| `agents` | Claude Code's background agents ([D109](decisions/d109.md)): `agents` on each session, the [agents routes](#background-agents), the `agent_started`, `agent_progress` and `agent_ended` events, and `report` on a recorded report's `notice`. |
| `permission_mode` | The session's permission mode ([D113](decisions/d113.md)): `permission_mode` on `session_status`, on each session in the list and in the snapshot. |
| `permission_mode_change` | Changing the permission mode with `permission_mode` on `PUT /v1/sessions/{id}/config`, and `permission_mode`, `permission_modes` and `pending.permission_mode` on its answer ([Changing the agent, model and effort](#changing-the-agent-model-and-effort), [D113](decisions/d113.md)). |
| `auto_blocked` | Auto mode's blocks as `notice` events with `kind` `auto_blocked`, and their `tool`, `rule` and `reason` ([D113](decisions/d113.md)). |
| `step_limit_ask` | The step limit ask ([D120](decisions/d120.md)): a `permission` event with `action: "step_limit"`, answered `once` (Yes, another block of steps) or `reject` (No, stop and summarize), with no comment ([Answering prompts](#answering-prompts)). |
| `history_origin` | Who sent a turn that a message from another agent started ([D123](decisions/d123.md)): `origin` on its `user_message` event ([Events](#events)) and on its stored user message in the snapshot and `/messages` ([Sessions](#sessions)), the same as its `turn_start.origin`. |
| `rate_limit` | A paired device's requests are limited per device ([Limits](#limits), [D124](decisions/d124.md)): any route may answer 429 `rate_limited` with `class` and `retry_after_ms` and a `Retry-After` header, and a device that keeps going is closed with code 4. |
| `sessions_host` | Starting, reopening and stopping background sessions ([Background sessions](#background-sessions)). Listed only while the host can start them. |

With `sessions_host`, the machine also says what a phone may start
([D92](../DECISIONLOG.md#d92)):

```json
"hosting": {"folders": ["~/code/app", "~/code/site"], "limit": 5, "running": 2,
            "model": "provider/model", "agent": "build"}
```

`folders` are shown with `~` for the home folder, and sent back as shown.
`model` and `agent` are what a started session begins with; `null` is
Telchar's default.

Features name what the machine supports, not what a grant allows: a
device with a grant may use every one listed. Later ones include `terminal`
and `push`.

## Limits

With `rate_limit` in `features` ([D124](decisions/d124.md)), a paired
device's requests on `telchar/remote/1` are limited per device: by its
key, shared by all its connections, so reconnecting resets nothing. The
numbers sit well above what a person does in the app.

**Token buckets,** a burst, then a steady rate, one per kind of request,
told from the method and path alone:

| Class | Routes | Burst | Then |
|---|---|---|---|
| `read` | Every `GET` and `HEAD` (the event streams too), `PUT …/read`, `DELETE …/attachments/{aid}` (a photo not sent yet, thrown away), and a request for no route | 600 | 10 a second |
| `action` | Every other route that writes an audit entry: messages, aborts, undo and redo, answers, background, config changes, cancelling a command or an agent, photo uploads, artifact saves, a shared file's start and delete, reopening and stopping a session | 120 | 1 a second |
| `start` | `POST /v1/sessions` (starting a background session) | 5 | 1 every 6 minutes |

Opening a file (`files/open`), listing artifacts and an artifact's
`content` are reads that also write an audit entry: each takes a `read`
and an `action` token. A piece of a shared file (`PUT
…/uploads/{uid}`) takes none when it's a piece of one of the device's own
shares, in progress, finished or failed in the last 10 minutes: the share
quota and the offset rule already bound it. Any other piece (no such
share, or another device's) takes a `read` token
([#393](https://github.com/reka18/telchar-code/issues/393)).

**At once,** per device: at most 64 requests in flight (event streams not
counted), at most 16 event streams open, and at most 8 connections. A
connection past 8 is closed at once with code 0 ("try again later"); the
gateway's limit of 256 connections in all stays.

**Over a limit** the answer is 429 `rate_limited`, before the body is read
(as a 413 is: [An answer before the body](#requests)), with a
`Retry-After` header in whole seconds:

```json
{"error": {"code": "rate_limited",
           "message": "this device sent too many requests; try again in 4 seconds",
           "class": "read", "retry_after_ms": 3800}}
```

`class` is `read`, `action`, `start` or `at_once` (too many in flight or
open); `retry_after_ms` says when a token is back (for `at_once`, 1000).
The message is for people; act on `retry_after_ms`: wait that long, then
send the same request again, once. Don't show an error for a read the
app retries by itself; show the message for an action the person asked
for. The media loader (4 at once) and the uploader (never limited) stay
under the limits on their own.

**A device that ignores its 429s:** more than 600 refusals in a minute
and its connections are closed with [close code 4](#transport); new ones
are closed at once with code 4 for 60 seconds. Nothing else changes: it
stays paired, and keeps its grants.

## Sessions

A session is **held** while a process has it open: the TUI, `telchar
serve` or an editor over ACP. That process numbers its events, and the
machine reads its snapshots from it. A session no process holds is
**closed**: read-only, from the session store. Each process registers the
sessions it holds with the gateway itself.

`GET /v1/sessions` is a list, held sessions first:

```json
[{"id": "ses_1a2b", "title": "fix the login page", "agent": "build",
  "model": "anthropic/claude-sonnet-4-5", "directory": "/Users/you/app",
  "busy": true, "owner": "tui", "scope": "control"}]
```

`owner` is `tui`, `serve`, `acp`, `background` (a [background session](background-sessions.md) the host runs, D92) or `closed`. `scope` is always
`control`. `busy` is a JSON boolean:
whether a turn is running. `last_seq` is the seq of the newest record in
the session's stored history (`null` with none: it rises with each
message, each turn's start and end, an undo) and `read_seq` the newest one
this device marked read (`null` before it marked any): see
[Read state](#read-state). A session whose bucket has items has `bucket:
{items, expires_at, unsaved}` ([Expiry](#expiry)). `agents` is how many
of Claude Code's background agents run in it ([Background
agents](#background-agents)): 0 for a closed session and on other
providers, so the list can say a session is still working.
`permission_mode` is the session's [permission mode](#permission-modes)
while a process holds it and knows it (absent otherwise).

`GET /v1/sessions/{id}` adds:

| Field | |
|---|---|
| `epoch` | Random per process holding the session; `closed` for a closed one. |
| `events_seq` | The last event seq whose effect is in this snapshot. 0 before any event. |
| `turn` | `null` while idle; `{id, start_seq}` while a turn runs. |
| `messages` | The stored history, in serve's record format: a role, then parts with a type and data (text as a string or `{text}`; `tool_call {id, name, input}`; `tool_result {id, name, content, is_error}`). A user's message with text or media also has `text`: the prompt exactly as typed, as its `user_message` had it, and `""` for photos sent without text. Show that rather than its text parts. Messages stored before Telchar kept the typed prompt have their stored text there instead. A user's message whose turn a message from another agent started (a local bus or tailbus message, or one from any other transport) also has `origin`, as its `turn_start` and `user_message` had it: `{"kind": "bus", "name": <the sender>}` ([D123](decisions/d123.md), feature `history_origin`); with or without `media=meta`, and for sessions stored before the field existed too. No other message has it: not a prompt the user typed or pasted, even one that is exactly Telchar's frame, since Telchar records whose words each prompt is ([D113](decisions/d113.md)). A session stored before those records (Telchar 1.0 included) has nothing to tell them apart, so there a prompt the user typed that is byte for byte Telchar's frame has the `origin` its frame names. A prompt and tool results never share a message: a step's tool results come in a user message of their own, with no `text`. |
| `seqs` | Each message's record seq, `null` for the messages that open a compacted history: see [Paging](#paging). |
| `effort` | The reasoning effort, when one was set. |
| `last_seq` | As in the list: the newest stored record's seq, `null` with none. |
| `history_changed_seq` | The record seq of the newest compaction, undo or redo in the stored history, 0 with none: see [Paging](#paging). |
| `artifacts` | The session's bucket, newest first, as [records](#the-record); `[]` with none. A [low detail](#low-detail) snapshot has it too. |
| `permission_mode` | The session's [permission mode](#permission-modes), when known. |

While a turn runs, `messages` has the finished turns only, and
`events_seq` is the seq just before the turn's `turn_start`: the running
turn's events all come after it. Subscribe from `<epoch>:<events_seq>` and
the stream replays the turn from its start.

When the running turn is over 8 MiB, `turn` also has `partial` (the turn
so far, in the same message format, its prompt with the `origin` its
`user_message` had, when it had one: [D123](decisions/d123.md)) and
`partial_seq`. Add `partial` to
`messages` and subscribe from `partial_seq` instead. `partial_seq` counts
only with `partial` there.

`GET /v1/sessions/{id}/messages?limit=N&before=SEQ` gives the newest
`limit` messages (50 by default, at most 500) whose record seq is below
`before`, oldest first: `{"messages": [...], "seqs": [...], "more": true}`.
`more` says whether older ones remain.

<a id="paging"></a>
**Paging.** The pages of `/messages`, each put in front of the last, are
the full snapshot's `messages` and `seqs` exactly, in the same shapes for
the same `media` and `detail`:

- **A compacted history opens with messages that have no seq:** the
  summary checkpoint, or the messages a provider's own compaction stands
  for. They come first, `null` in `seqs`, and nothing numbered comes
  before them. After them the numbered messages follow, their seqs rising.
  Only the newest compaction counts, and an undo back across it takes it
  away (then the history has no `null`). An imported context is
  numbered when it's shown (only one with images is: its text is the
  model's), a fork's notice to the model is never shown, and a fork keeps
  its source's seqs.
- **The page that reaches the start of the history carries them,** at
  its front, and says `more: false`. No other page has a `null`, so a
  page with `more: true` starts with a seq to page on from.
- **They come together.** A page (or a snapshot with `limit`) that would
  cut them leaves them all for the next page, so it may have fewer than
  `limit` messages. The page that has only them has all of them, even
  past `limit`.
- **What a compaction replaced isn't history.** No `before` returns a
  message the newest compaction replaced, or one an undo hid: a page
  below the first kept message has only the leading messages. The `reset`
  `history` that follows a compaction or an undo means the pages a client
  already has may no longer be history: reload them from the new
  snapshot, and don't keep a page of seqs that the new pages don't give.
- **A rewrite the stream didn't show.** A client that was offline when
  the history was compacted, undone or redone never sees that `reset`.
  Keep the snapshot's `history_changed_seq` with the pages: when a later
  snapshot (with or without `limit`) gives another value, the history
  was rewritten, so drop the pages and start from that snapshot. Any
  change counts, a lower value too. It covers closed sessions as well,
  and a machine without the field (before D88) gives nothing to compare.

**A recent snapshot.** `GET /v1/sessions/{id}?limit=N` carries only the
newest N stored messages, N from 0 to 500, and adds `more`: whether older
ones were left out. `seqs` matches `messages` as always, so the older ones
come from `/messages?before=<the first seq>` until a page says `more:
false` ([Paging](#paging)). `limit=0` gives the
session's state with no messages: its cursor, `turn`, `busy`, `last_seq`
and selection. Everything else in the snapshot is the same whatever the
limit, the cursor above all: a running turn still comes from the stream.
Without `limit` the snapshot has every message and no `more`. Anything
but a plain number from 0 to 500 is 400 `bad_request`.

`limit`, `media=meta` ([Light loading](#light-loading)) and `detail=low`
([Low detail](#low-detail)) combine, in any order.

### Light loading

A snapshot carries every image of the history as base64: photos from a
phone, images pasted at the terminal, a tool's images (`read` on a
screenshot, say). With `?media=meta` on `GET /v1/sessions/{id}` or `GET
/v1/sessions/{id}/messages` (with the other parameters, in any order),
each of them comes without its data instead, and the app fetches the ones
it shows. Without `media` nothing changes; any other value is 400
`bad_request`.

A media part's `data`, and each item of a `tool_result`'s `media` (and a
hosted tool's `result.media`), is then:

```json
{"type": "image/jpeg", "name": "IMG_0042.jpg", "bytes": 1803344,
 "width": 4032, "height": 3024, "ref": "41/1"}
```

| Field | |
|---|---|
| `type` | Its media type, as stored: `image/png`, `image/jpeg`, `application/pdf`, … Always there. |
| `name` | Its file name, when it has one. |
| `bytes` | Its size, when the machine has its bytes. |
| `width`, `height` | An image's size in pixels, read from its header, when the header shows it. |
| `ref` | Where the history has it, to fetch it with. |
| `url` | Instead of `ref`, for media the provider fetches from a URL itself. The machine never fetches it. |

`ref` is `<seq>/<part>`: the message's record seq (as `seqs` has it) and
the part's index in `parts`. An item of a tool's result is
`<seq>/<part>/<n>`, its index in that part's `media`. A message's record
seq never changes, so a `ref` is good for as long as the message is in
the history: an undo that hides the message makes it 404. A message whose
seq is `null` (a summary checkpoint) has no `ref`s. An image whose stored
bytes are gone is the note a full snapshot has in its place (`[media
unavailable: …]`), there too.

```
GET /v1/sessions/{id}/media/{ref}
```

answers 200 with the item's bytes: `content-type` its type (a stored type
that isn't a plain `type/subtype` is sent as `application/octet-stream`),
`content-length`, `x-content-type-options: nosniff` and `cache-control:
private`. A grant on the session is enough to fetch. A session the
device has no grant for is 404, as everywhere. So is a `ref` that names no message
in this session's history, a part past the message's, a part that isn't
media (text, a tool call, a tool's result without `/<n>`), an item past
the result's, media fetched from a URL, and anything but plain decimal
numbers (`01` and `+1` aren't `1`). An item over 20 MiB is 413
`too_large`. The machine sends four items at once at most; more wait their
turn. One that takes longer than 120 seconds to send has its stream
reset, so a cut body is never taken for a whole one.

## Events

An event stream is Server-Sent Events on the request's stream, which stays
open: `content-type: text/event-stream`, then events, each as

```
id: <epoch>:<seq>
event: <type>
data: <the event as one line of JSON>

```

and a `: ping` comment every 15 seconds while there are none.

Every event has an envelope:

```json
{"v": 1, "epoch": "9c0e5f7a1b2c3d4e", "seq": 42, "session": "ses_1a2b",
 "turn": "trn_9c0e5f7a1b2c3d4e_7", "ts": 1764300000042, "type": "text", "delta": "Look"}
```

- `epoch` is random per process holding the session. It changes when that
  process restarts or another one takes the session.
- `seq` rises by one per session, across turns, from 1.
- `session` is the session's id, on every event. A subagent's events also
  name the subagent's session in `child`: its `child_*` events, its calls
  (`tool_start`, `tool_output`, `tool_progress`, `tool_end`), its
  `permission` requests and `question`s, and their `prompt_resolved`, which
  names the same subagent even if it has ended by then.
- `turn` is the running turn's id, unique across epochs, or `null` between
  turns.
- `ts` is milliseconds since the Unix epoch.

| Type | Fields |
|---|---|
| `turn_start` | `origin: {kind, name}`: `kind` is `terminal` (a prompt on this machine: the TUI, an editor or a `serve` client), `device`, `bus` (a message from another agent, over whatever transport carried it: the local bus, tailbus or another; `name` is the sender as that transport names it, so a new transport needs no change in the app, [D123](decisions/d123.md)) or `resumed` (the machine resumed the session itself when a background command finished, or showed the turn Claude Code started by itself when a background agent ended, [D109](decisions/d109.md)). |
| `user_message` | `text`, the prompt exactly as it was typed in the terminal or posted, never with a skill's or command's content joined in, and `attachments`: a device's photos as `{id, type, bytes, name, width, height}`, never their data (a prompt typed on the machine has `[]`). A device's message also has the `client_id` it was sent with, if any. A turn a message from another agent started also has `origin`, the same as its `turn_start.origin` (`{"kind": "bus", "name": <the sender>}`), so the app can label it "Request from NAME"; `text` is then the message's body ([D123](decisions/d123.md), feature `history_origin`). No other turn's `user_message` has it, a prompt typed or posted that is exactly a frame included. How a transport gives it: [Adding a transport for messages from other agents](design/relayed-transports.md). |
| `text`, `reasoning` | `delta`. |
| `reasoning_start`, `child_reasoning_start` | Only in a [low detail](#low-detail) stream, in place of a block's reasoning. |
| `tool_start` | `id`, `name`, `input`. |
| `tool_output` | `id`, `delta`: a running command's output so far. |
| `tool_end` | `id`, `name`, `output`, `error` (a boolean). In a [low detail](#low-detail) stream a long `output` is cut, with `truncated` and `full_bytes`. |
| `permission` | `id`, `action`, `resources`, `title`, `save`, `origin` (who started the turn asking, as `turn_start` has it), `always: true` when a phone may answer `always` (a prompt Claude Code asks, [D108](decisions/d108.md)), and for an edit, write or patch `diff`. See [Answering prompts](#answering-prompts). |
| `question` | `id`, `prompts`, `origin`. |
| `prompt_resolved` | `id` (the permission's or question's), `kind`, `reply`, `by: {kind, name}`: `terminal`, `device` (with its name), `timeout` or `withdrawn` (whoever asked took it back, named: `Claude Code`, or a headless agent; see [Answering prompts](#answering-prompts)). |
| `notice` | `message`. A background agent's report Telchar recorded ([D109](decisions/d109.md)) also has `report`, the report as the model reads it, with its heading (`background agent "…" finished`) in `message` (cut in a [low detail](#low-detail) stream, with `report_truncated` and `report_bytes`). With `auto_blocked` in `features`, a call auto mode blocked ([D113](decisions/d113.md)) has `kind: "auto_blocked"`, `tool` (the tool whose call it was), `rule` (the classifier's rule, `null` when its check had no usable answer or a paused ask's countdown ran out) and `reason`, with the transcript's text in `message` (`shell blocked by auto mode · Destructive git`). Each field is one line, without control, format or direction characters, and capped (`tool` 120, `rule` 80, `reason` 300 bytes). Auto mode's other notices (it paused, a subagent's report flagged or not checked) are plain notices. Claude Code's own auto mode's blocks come as its tool errors, not as this. A paused auto mode's asks are ordinary `permission` events. |
| `agent_started` | `id`, `description`, `agent_type`, `started` (milliseconds since the Unix epoch): one of Claude Code's [background agents](#background-agents) started. Like the two below, it can come between turns, with `turn: null`. |
| `agent_progress` | `id`, `tokens`, `tool_uses`, `last_tool`, `summary`: at most one every 10 seconds per agent. Not in a [low detail](#low-detail) stream. |
| `agent_ended` | `id`, `status` (`completed`, `failed` or `stopped`; Telchar 1.2.6 and earlier could also send `killed` for an agent someone stopped, which an app shows as `stopped`, #497), `summary`: Claude Code's, or why Telchar stopped it (`Stopped: Telchar closed the session`, `Stopped: stopped from a paired device`, `Stopped: you stopped it in the terminal`, `Stopped: Claude Code restarted for a change`). |
| `retry` | `attempt`, `error`, `wait_ms`. |
| `todos`, `media`, `step_end`, `compacted`, `child_start`, `child_end`, `child_text`, `child_reasoning`, `tool_progress` | As `telchar serve` sends them. |
| `config` | `agent`, `model`, `effort`: the selection changed. |
| `artifact` | `action` (`created`, `updated` or `removed`) and `artifact`, the item's [record](#the-record). Low detail streams carry it unchanged. |
| `queued` | `count`, `next`: prompts waiting for the running turn. Reserved: nothing queues prompts yet (a device's message while a turn runs is 409 `busy`), so no machine sends it today. |
| `done` | `error`: `null` when the turn ended cleanly, else why (`aborted`, `interrupted`, `cancelled`, or the failure). |
| `session_status` | `busy`: whether a turn is running. `busy: false` means the session really is idle now; it can come a little after `done`, for example after an abort. With `permission_mode` in `features`, it also carries `permission_mode` once the mode is known, and comes when the mode changes, with `busy` as it is then, which is `true` when the mode changes mid-turn. Read `busy` from the field: a `session_status` event doesn't by itself mean the session is idle. |
| `reset` | `reason`. See [Resuming](#resuming). |
| `session_granted` | Only on `GET /v1/events`, without an SSE id or seq ([D81](../DECISIONLOG.md#d81)): the device was just granted the envelope's `session` (`/mobile` typed in it). Load it with `GET /v1/sessions/{id}`; from now on this stream carries its events too. A client that isn't on `GET /v1/events` sees the session at its next `GET /v1/sessions`. |

Clients ignore types and fields they don't know. Every boolean is a JSON
boolean.

### Permission modes

`permission_mode` ([D113](decisions/d113.md)) is one of `build` (the
user's rules as they are), `plan` (the plan agent), `auto` (auto mode),
`acceptEdits` (edits in the project run without asking) or `auto_paused`
(Telchar's own auto mode paused after its classifier blocked 3 calls in
a row or 20 in the session: calls are asked about until one is
approved, and then it is `auto` again). On Claude Code's own tools a mode Telchar never sets can
show by Claude Code's name (`bypassPermissions`, `dontAsk`): a client
shows an unknown value as given.

**Merging.** Consecutive `text`, `reasoning`, `tool_output` (of one call),
`child_text` and `child_reasoning` deltas are sent at most ten a second per
kind: the deltas of a tenth of a second come as one event.

**Size.** No event is over 1 MiB. A longer one has its longest text cut,
ending with `[… N more bytes not sent]`, and says `"truncated": true`.

**Prompts.** When a stream opens, after its replay, it sends again every
permission request and question still open that the replay doesn't have:
those at or before the cursor, or every open one for a stream without a
cursor. Each comes as it was first sent, with its own epoch and seq in the
envelope, but without an SSE id (no `id:` line, or bit 1 set in a
[frame](#framed-event-streams)). A replay of a running turn has all of its
own prompts, answered or not, with their `prompt_resolved`.

A client applies a prompt sent again without moving its cursor. A
`permission` or `question` without a usable id (none, or one that isn't
`<epoch>:<seq>`) isn't placed by its envelope: its seq is at or below the
cursor, so it would be skipped. If its envelope names another epoch than
the cursor's, reload, as for a `reset` with reason `epoch`. Any other event
without a usable id is still placed by its envelope's epoch and seq.
Applying a prompt is idempotent by its `id`: one already shown isn't shown
twice, and one already answered, on this device or anywhere else, stays
answered.

"Without an SSE id" means the event has no id of its own. A standard
EventSource-style parser, following the WHATWG rules, carries the last id
it saw over to an event without an `id:` line and reports that as the
event's last event id. A client must not take that carried-over id as the
prompt's position: it's the previous event's, at or below the cursor, and
the prompt would be skipped. Read whether the event itself had an `id:`
line. The carried-over id is still the right `Last-Event-ID` to resume
with, since a prompt sent again doesn't move the cursor.

`GET /v1/events` sends every granted session's events from now on, with
the same ids, and a `session_granted` when the device is granted another.
It doesn't replay: resume a session with its own stream.

## Resuming

Send `Last-Event-ID: <epoch>:<seq>` (the last id applied) on
`GET /v1/sessions/{id}/events`. The stream replays every event after it,
each with its original seq, then goes on live. A client that skips seqs at
or before the one it has applied never applies anything twice, `done`
included. The open prompts sent again after the replay come without an id
and don't move the cursor (see **Prompts** under [Events](#events)).

The machine keeps, per session, the events of finished turns up to 2,000
events or 4 MiB, and every event of the running turn from its
`turn_start`, up to 8 MiB. To keep the running turn under that, consecutive
deltas of one block are merged into one event that has the last seq and
says `"merged_from": <first seq>`. A resume from inside a merged event gets
the rest of it, from the next seq, so a replayed event never begins at or
before the cursor.

A snapshot taken while a turn runs resumes from that turn's start. If the
turn ends with more events than the finished turns' limit, its start is no
longer kept, and resuming from that snapshot gives a `gap`.

When it can't resume, the stream sends one `reset` and ends:

```
event: reset
data: {"v": 1, "session": "ses_1a2b", "type": "reset", "reason": "gap"}

```

| `reason` | When |
|---|---|
| `epoch` | The cursor is from another epoch: the process restarted, another one holds the session, or it was closed. |
| `gap` | The events after the cursor are older than the buffer. |
| `turn_too_large` | The running turn is over 8 MiB and the events after the cursor are gone. The snapshot has `turn.partial`. |

Reload the session (`GET /v1/sessions/{id}`) and subscribe from its
cursor. A fresh snapshot's cursor doesn't reset. A `reset` with reason
`history` also comes as an ordinary numbered event when the history
changed outside a turn (an undo, a redo, `/compact`): reload then too.
Treat a reason you don't know as a reload.

A closed session's stream, from `closed:0` (its snapshot's cursor), stays
open with pings. When a process opens the session, it sends `reset`
`epoch` and ends.

## Rebuilding a turn

A client that loads a snapshot during a turn and subscribes from its
cursor ends with the same transcript as one that watched the turn live.
The app team's `remote_events.json` fixture pins the client's side: the
cursor's decision for each event (apply, skip, or reset, including
`merged` for a merged event that overlaps what was applied, and a prompt
sent again without an id), the plan a snapshot gives, and scripted turns
cut at every point. Telchar's tests run it against what the machine
sends.

Two things differ in the stored history. It has no prompt cards: a
snapshot taken after a turn ends shows its messages, not its permission
requests and questions. And a stored user message's parts can be longer
than the turn's `user_message`, when the prompt brought in a skill, a
command's template or a mentioned file's text; its `text` is the same as
the `user_message`'s. A background agent's report recorded during the
turn (a `notice` with `report`) rebuilds as the stored history has it: a
user message whose text parts carry `report`, consecutive reports in one
message.

## Low detail

For a phone on a poor or metered connection. `?detail=low` asks for less:
on `GET /v1/sessions/{id}/events` and `GET /v1/events`, on the snapshot
and on `/messages`. Without `detail` nothing changes; any other value is
400 `bad_request`. Each request says for itself, so one device can follow
one session in low detail and load another in full.

### The stream

A low stream is the full stream with events left out, cut or merged.
**Nothing is renumbered:** every event keeps the epoch, seq, ts and SSE id
it has in the full stream. So a low stream has holes in seq, and they
mean nothing. The cursor is still the last id received, and a client
still applies what's above it.

- **Left out:** `tool_output`, `tool_progress`, `agent_progress`,
  `reasoning` and `child_reasoning`.
- **Thinking.** The first `reasoning` event of a block comes as

  ```json
  {"v": 1, "epoch": "9c0e5f7a1b2c3d4e", "seq": 44, "session": "ses_1a2b",
   "turn": "trn_9c0e5f7a1b2c3d4e_7", "ts": 1764300000100, "type": "reasoning_start"}
  ```

  with that event's seq and no `delta`. A subagent's is
  `child_reasoning_start`, with `child`. There's no end event: the block
  ends at that agent's next `text` (`child_text`), its next `tool_start`,
  or `done`. A stream that starts inside a block (a resume) sends the
  marker again, so take a second one for a block that's already marked as
  nothing new.
- **Text.** `text` and `child_text` deltas of one block are held for up
  to half a second and sent as one event, with the last one's seq and ts
  and `"merged_from": <the first one's seq>`: the shape a replay's merged
  events have ([Resuming](#resuming)). Any other event of the session
  sends the held text first, so order is kept. One delta alone comes as it
  is, without `merged_from`.
- **A background agent's report.** A `notice` whose `report` is over
  2 KiB has it cut to its first 2 KiB, ending at a whole character, with
  `"report_truncated": true` and `report_bytes`, its full size. The whole
  report is in the stored history (the snapshot or `/messages`, without
  `?detail=low`).
- **A tool's result.** A `tool_end` whose `output` is over 40 lines or 4
  KiB has it cut to its first 20 lines and its last 20, each side at most
  2 KiB and ending at a whole character, with one line between:

  ```
  [… 18234 bytes not sent]
  ```

  The event then has `"truncated": true` and `"full_bytes"`, the whole
  output's size in bytes. Fetch the rest with
  [the output route](#a-tools-output). A cut that wouldn't be shorter than
  the output isn't made: a result with neither field is whole. (`truncated`
  without `full_bytes` is the 1 MiB cut every stream has.)
- **Everything else is as in the full stream:** `turn_start`,
  `user_message`, `tool_start` with its whole `input`, `permission` with
  its `diff`, `question`, `prompt_resolved`, `done`, `session_status`,
  `config` and the rest. Nothing a person decides on is ever trimmed.

**Resuming** is the same: `Last-Event-ID`, the replay (trimmed as the
live stream is), `reset`. A cursor from a low stream is good in a full
one and the other way round. Going from low to full, what low left out
before the cursor isn't sent again: reload the snapshot to have it.

**Rebuilding a turn.** A low client that reconnects mid-turn ends with
what a low client that stayed shows. That isn't the full transcript: the
reasoning and the cut output aren't in it. They're in the snapshot once
the turn ends, and a call's output is at the output route at any time.

### The snapshot and messages

With `?detail=low`, in `messages` (and a running turn's `partial`):

- a `tool_result` whose `content` is over the same limits is cut the same
  way, and its `data` has `"truncated": true` and `"full_bytes"`;
- a `reasoning` part's `data` is `{"bytes": N}`, its text's size, without
  the text or the provider's state.

Everything else is as it is in full: text, a `tool_call`'s `input`,
media (or its description, with `media=meta`).

One message in full: `/messages?before=<its seq + 1>&limit=1`, without
`detail`.

### A tool's output

```
GET /v1/sessions/{id}/tools/{call_id}/output?offset=0
```

```json
{"output": "…", "offset": 0, "next": 65536, "more": true, "running": false, "error": false}
```

Up to 64 KiB of the call's output from byte `offset`, in pages like
[a background command's](#running-commands). `call_id` is the call's `id`
as `tool_start` and `tool_result` have it, percent-encoded where it has
characters a path can't hold. Any grant on the session may read it.

| Field | |
|---|---|
| `output` | The page, ending at a whole UTF-8 character. |
| `offset` | Where it starts. An `offset` inside a character starts at the next one; one past the end gives an empty page at the end. |
| `next` | The offset to ask for next. |
| `more` | Whether there's more past `next` now. |
| `running` | Whether the call is still running. |
| `error` | A finished call's error flag, as `tool_end` has it; `null` while it runs. |

- **A finished call** gives its result's text: what a full `tool_end` has
  in `output`, which is what the model was given. It's read from the
  session's stored history, so it's there for a closed session too. (A
  tool that caps its own output is capped here as well; a background
  command's whole output is at the jobs route.)
- **A running call** gives what it has streamed so far, the `tool_output`
  deltas together, with `"running": true`. Ask again from `next` for
  more. Its result can differ from what streamed, so offsets don't carry
  over: when `running` turns false, read again from 0. In a turn so large
  that the machine no longer has the start of what streamed
  ([Resuming](#resuming)), the page's `offset` is where its text really
  starts, above the one asked for.
- **A subagent's call:** add `?child=<its session>`, as the event's
  `child` named it. The child must be a session under this one; any other
  is 404.

404 `not_found` for a call that isn't in the session's history or its
running turn (an undone turn's calls aren't), and for a `call_id` that
isn't valid. 400 for an `offset` that isn't a non-negative number. When
two calls of a session have the same id, the running turn's is the one
given, else the newest.

## Compression

For the same phone on the same poor connection. A client asks for it per
request; a machine without `compression` in its `features` ignores the
asking and answers as always, so a client goes by what the answer says it
is, never by what it asked for.

**No compression unit holds more than one event, or what one event would
carry.** A stream compressed as a whole would mix what a session shows
with text someone else may have written (a web page, a file in a
repository), and the size of what's sent is visible to the relay and the
network. So an event stream is compressed event by event, an answer is
compressed whole only when it is one tool call's output, and everything
else goes as it is: the snapshot, `/messages`, the session list, the
diff, config, commands, control answers, media and errors. Request bodies
are never compressed either: a request with a `Content-Encoding` is 400
`bad_request`.

### Framed event streams

```
GET /v1/sessions/{id}/events
Accept: application/x-telchar-events-1
```

On either events route, with `detail`, `Last-Event-ID` and everything
else as before. The answer's `content-type` says what came:
`application/x-telchar-events-1`, or `text/event-stream` from a machine
that doesn't frame (or when `Accept` doesn't list the type, or lists it
with `q=0`).

A framed stream's body is frames, one after another:

| Bytes | |
|---|---|
| 1 | Flags. Bit 0 (`1`): the payload is a zstd frame. Bit 1 (`2`): the event has no id. The other bits are 0. |
| 3 | The payload's length, big-endian. |
| that many | The payload. |

- **The payload, decompressed when bit 0 is set, is the event's JSON:**
  exactly what an SSE `data:` line has. The event's type is its `type`.
- **Its id** is its own `<epoch>:<seq>`, as `Last-Event-ID` takes it,
  unless bit 1 is set. Bit 1 marks what SSE sends without an `id:` line,
  which doesn't move the cursor: the `reset` that ends a stream, and a
  prompt sent again when a stream opens.
- **A length of 0 with no flags is a ping,** every 15 seconds while
  there are no events.
- **Each event is compressed on its own:** one zstd frame, level 3, with
  the dictionary below, its content size in the frame header, no
  checksum. Nothing carries over from one event to the next, so an
  event's bytes are the same wherever it comes in a stream. An event
  that compression wouldn't make smaller is sent as it is, bit 0 clear.

A client refuses, and ends the stream on:

- a flags byte with any other bit set, or a frame of length 0 with a
  flag: a change to the flags comes with a new media type, never within
  this one;
- a length over 1 MiB (1,048,576), from the frame's head alone;
- a zstd frame whose header gives no content size, or one over 1 MiB,
  before decoding anything;
- a payload that doesn't decode with the dictionary.

It then resumes from its cursor, as after any dropped stream.

**The dictionary.** Small events don't compress alone: nearly all of one
is keys and ids the last event had too. So both ends hold one fixed zstd
dictionary, made from the protocol's own event shapes with made-up
values. Nothing from any session is in it.

| | |
|---|---|
| File | [`crates/telchar-core/src/remote/events-1.dict`](../crates/telchar-core/src/remote/events-1.dict), 8,192 bytes |
| SHA-256 | `ccd55bf4bffb841437ba5476dce327b743aa7df391673175815082069c1f19cb` |
| Dictionary id | 202156823 (each frame's header names it) |

The `-1` in the media type versions the framing and the dictionary
together. A new dictionary is a new type, and a machine goes on serving
the old one.

[`remote_frames.json`](../crates/telchar-core/src/remote/testdata/remote_frames.json)
has sample events with their frames, and frames a client must refuse.
Decoding is what's pinned: each `frame` gives exactly its `event`, as
bytes. An encoder needn't produce the same bytes.

### Coded answers

```
GET /v1/sessions/{id}/tools/{call_id}/output?offset=0
Accept-Encoding: zstd, gzip
```

```
HTTP/1.1 200 OK
content-type: application/json
content-encoding: zstd
content-length: 3127
```

Only on the two routes whose answer is one tool call's output:
[a tool's output](#a-tools-output) and
[a background command's](#running-commands). `Accept-Encoding` may list
`zstd` and `gzip`, with `q` values; the machine takes the one with the
higher `q`, zstd when they're level, and says which in
`Content-Encoding`. `Content-Length` is the coded body's.

The answer comes as it is, with no `Content-Encoding`, when the request
has no `Accept-Encoding` or lists neither coding, when the body is under
1 KiB, when coding wouldn't make it smaller, and for any answer but 200.

zstd is level 3 with no dictionary and a window of at most 1 MiB; gzip
is level 6. A page is at most 64 KiB of text, so a client can refuse a
body that decodes to more than a few times that.

## Control

A device with a grant on a session can drive it, as the person at the
terminal can, through the process that holds it: the TUI, `telchar
serve` or an editor over ACP. Every route here checks the grant first, on
every request: no grant on the session is 404 `not_found`. A device revoked
while its request is on the way is refused, and the grant is checked again
just before the request reaches the session.

A session no process holds (`owner: "closed"`) can't be driven: these
routes answer 409 `closed`.

**503 means nothing was done.** Each request has a 10-second deadline
from when the machine hands it to the process holding the session. That
process acts on it only if it takes it before the deadline; one it takes
later (its UI was busy, say) is refused unrun. A prompt answer is checked
against the deadline under the same lock the first answer is chosen
under, so an answer refused as late can never win afterwards. The machine
waits past the deadline for the answer, so a 503 `unavailable` is
definite: no turn started, no answer counted, nothing changed. Offer the
text or the buttons again.

**504 `outcome_unknown`** is the one case that can't be told: the process
took the request in time, then neither answered within 20 more seconds
nor stayed connected. It may have acted. For a message, look for the
turn's `user_message` with your `client_id` (send one for this); for an
answer, for the prompt's `prompt_resolved`; for a config change, `GET
/v1/sessions/{id}/config`.

Everything a device does here is in the machine's audit log, without its
content: the prompt sent, the reply given, the abort, the change.

| Route | |
|---|---|
| `POST /v1/sessions/{id}/messages` | Send a message or a slash command. |
| `POST /v1/sessions/{id}/attachments` | Upload a photo for a message. |
| `DELETE /v1/sessions/{id}/attachments/{aid}` | Throw away a photo not sent yet. |
| `POST /v1/sessions/{id}/abort` | Stop the running turn. |
| `POST /v1/sessions/{id}/permissions/{pid}` | Answer a permission request. |
| `POST /v1/sessions/{id}/questions/{qid}` | Answer a question. |
| `PUT /v1/sessions/{id}/config` | Change the agent, model or effort. |
| `POST /v1/sessions/{id}/undo` | Undo the latest turn: its file changes and its messages. |
| `POST /v1/sessions/{id}/redo` | Redo the latest undo. |
| `GET /v1/sessions/{id}/diff` | The changes the latest turn, or every turn, made. |
| `GET /v1/sessions/{id}/jobs` | The session's running commands. |
| `GET /v1/sessions/{id}/jobs/{jid}/output` | A command's output, a page at a time. |
| `POST /v1/sessions/{id}/jobs/{jid}/cancel` | Stop one. |
| `POST /v1/sessions/{id}/background` | Move the running turn's commands to the background. |
| `GET /v1/sessions/{id}/agents` | Claude Code's background agents running in the session. |
| `POST /v1/sessions/{id}/agents/{aid}/stop` | Stop one. |

### Sending a message

```
POST /v1/sessions/{id}/messages
{"text": "fix the failing test", "client_id": "c_42"}
```

| Field | |
|---|---|
| `text` | Required, not blank, at most 64 KiB (the body limit), unless `attachments` has a photo or `shared` a file: then it may be left out, empty or blank, and goes as `""`. |
| `client_id` | Optional, 1 to 64 of `A-Z a-z 0-9 - _ .`: echoed in the turn's `user_message`, so the app can match its own prompt. |
| `attachments` | Optional: up to 3 photos uploaded first, as `[{"id": "att_…"}]` ([Sending photos](#sending-photos)). |
| `shared` | Optional: up to 10 finished shared files, as `[{"id": "upl_…"}]` ([Sharing a file](#sharing-a-file)). The agent is told each one's name, size and path in the session's shared folder; the `user_message` shows the text as typed. Not with a slash command (400). |

The answer comes at once, before the model is asked anything:

| Status | |
|---|---|
| 202 | `{"turn": "trn_9c0e5f7a1b2c3d4e_7"}`: the turn started. Its events follow on the session's stream, starting with `turn_start` (`origin: {"kind": "device", "name": "<the device's name>"}`) and `user_message` (the text exactly as sent). |
| 400 `bad_request` | No text and no photos, a blank text without photos, a `text` that isn't a string, a bad `client_id`, or `attachments` that aren't a list of up to 3 different ids, or sent with a command that takes no images. |
| 404 `not_found` | An attachment id that isn't this device's upload in this session (or it expired, or was sent already), or a shared id that isn't this device's finished upload in this session (or its file is gone). |
| 409 `incomplete` | A shared file that hasn't finished uploading. |
| 409 `busy` | A turn is running, or the last one is still stopping, or a photo is going with another message right now. Nothing is queued: send it again when `session_status {busy: false}` comes. |
| 409 `closed` | No process holds the session. |

The turn runs in the process holding the session exactly as a prompt
typed there would: the same agent, permission rules and sandbox. The
terminal shows it as `📱 From <device name>` above the text.

**Slash commands.** A text that starts with `/name` runs the command
`name` when it's one a device may run: a custom command (a project's or
the user's), an MCP server's prompt (`/server:prompt`), a native command
such as `/review`, or `/compact`. `GET /v1/sessions/{id}/commands` lists
them:

```json
[{"name": "review", "description": "Review the changes"}, {"name": "compact", "description": "Compact the session"}]
```

A command that expands shell output into its prompt (`` !`cmd` ``) asks
for that command as any shell command does. The terminal's own commands
(`/exit`, `/sessions`, `/mobile`, `/undo` and the rest) are never run from
a device: a text naming one goes to the model as an ordinary message, as
does any `/text` that names no command.

### Sending photos

A message can carry up to 3 photos. Each is uploaded first, on a stream
of its own, then the message names it.

```
POST /v1/sessions/{id}/attachments?name=IMG_0042.jpg
Content-Length: 1834522

<the photo's bytes>
```

The body is one JPEG or PNG file's bytes, at most 5 MiB (5,242,880
bytes): the only route whose body may be over 64 KiB. Its type is read
from the bytes; `Content-Type` is ignored. A HEIC, WebP, GIF, video or
anything else is 415 `unsupported_type`: re-encode it as a JPEG first. A
photo may take 120 seconds to arrive.

`name` is optional, percent-encoded: the file's name, kept for people
(the terminal and the `user_message` show it). Control characters and `/`
and `\` are removed and it's cut to 128 characters; without one it's
`photo.jpg` or `photo.png`.

| Status | |
|---|---|
| 200 | `{"id": "att_…", "type": "image/jpeg", "bytes": 1803344, "name": "IMG_0042.jpg", "width": 4032, "height": 3024, "expires_in": 3600}` |
| 404 `not_found` | No grant on the session. |
| 409 `closed` | No process holds the session. |
| 413 `too_large` | Over 5 MiB (refused from its `Content-Length`, before the body is read), over 50 megapixels, or over 16,384 pixels on a side. |
| 415 `unsupported_type` | Not a JPEG or PNG, or it doesn't decode as one: a truncated file, say. |
| 429 `too_many_uploads` | The device already has 10 photos waiting (or 50 MiB of them), or 3 uploading at once, or the machine has 256 MiB waiting from all devices. Send or delete some first. |

A 413 or 429 can come before the body has been sent: the machine doesn't
read a body it won't keep. It answers, then stops the request stream
with `STOP_SENDING` code 0, never resetting the answer: see [An answer
before the body](#requests). A client reads the answer when writing the
body fails.

**What the machine keeps.** It decodes the whole image before it answers,
and keeps a cleaned copy: its EXIF (with any location), XMP, comments and
text chunks are removed, the EXIF orientation is applied to the pixels,
and any bytes after the image's end are dropped. `bytes`, `width` and
`height` are the cleaned copy's. That copy is what the model gets, fitted
to the session's image limits (by default 2,000 pixels a side and 5 MiB of
base64); a model that can't see images gets a note saying so instead.

**Whose it is.** An upload belongs to the device that sent it and the
session it was sent to: an id from another device or another session is
404 everywhere. It waits, for the message that names it, at most an hour
(`expires_in` seconds), then it's deleted. It's also deleted when a
message that names it starts its turn (202), when the device is revoked,
when no process holds the session any more, and when the gateway
restarts. `DELETE /v1/sessions/{id}/attachments/{aid}` throws one away
sooner: 200 `{"deleted": true}`, or 404.

**Sending it.**

```
POST /v1/sessions/{id}/messages
{"text": "what's wrong with this screen?", "attachments": [{"id": "att_…"}]}
```

The photos go after the text, in the order given. `text` may be left out
when there are photos:

```
POST /v1/sessions/{id}/messages
{"attachments": [{"id": "att_…"}]}
```

Nothing is made up for it: the `user_message` has `"text": ""`, the
stored message has the photos and no text part, the snapshot's message
has `"text": ""`, and the terminal shows `📱 From <device name>` with the
photos under it. The session's title waits for a message with text. A
provider that refuses a message without text would get the least it needs
when the request is made, never in the history; none of Telchar's do
today. A slash command is text, so it still needs its `/name`. A slash command takes them when its prompt does (a custom command,
an MCP prompt); `/compact` and the native commands take none, so a
message naming one with photos is 400. Each id must be this device's, in
this session, and not expired or sent (404 otherwise).

Only a 202 uses the photos up. After a 400, 404, 409 or 503 they're still
there: send the message again with the same ids. After a 504 they're gone
whether or not the turn started (look for its `user_message`; upload them
again if it never came).

The turn's `user_message` lists them, without their data:

```json
{"type": "user_message", "text": "what's wrong with this screen?", "client_id": "c_7",
 "attachments": [{"id": "att_…", "type": "image/jpeg", "bytes": 1803344,
                  "name": "IMG_0042.jpg", "width": 4032, "height": 3024}]}
```

The stored history, in a snapshot, has the images as the model was sent
them (`media` parts with their base64), as it has for images pasted at
the terminal. With `?media=meta` it has each one's description and `ref`
instead ([Light loading](#light-loading)).

### Aborting

```
POST /v1/sessions/{id}/abort
```

200 `{"aborted": true}` when a turn was running; it's stopped as Esc stops
it in the terminal. 200 `{"aborted": false}` when the session was idle:
nothing is done (a device's abort never stops background commands).

The stream gets `done {"error": "aborted"}` as soon as the turn is told
to stop, and `session_status {busy:
false}` once the session really is idle, which can be a little later
when a tool is still finishing a blocking call. Wait for
`session_status` before sending the next message.

### Answering prompts

A permission request or question shows on the terminal and on every
device with control at once. The first answer wins, from wherever it
comes, and every side then gets `prompt_resolved` with the request's `id`
and `by` saying who answered. An answer that comes later, or for an `id`
that isn't open in this session, is 404 `not_found` (E3): a device can
answer only a prompt it was shown, in the session it was shown in.

```
POST /v1/sessions/{id}/permissions/{pid}
{"reply": "once"}
```

| `reply` | |
|---|---|
| `once` | Allow this request. |
| `session` | Only when one of the event's `options` has it: allow it and the same requests for the rest of this session. |
| `always` | Only when the `permission` event has `"always": true` (an option has it then): allow it and save its rules (below). |
| `reject` | Refuse it. An optional `message` (at most 4 KiB) goes to the model as the reason. |

**Only a reply the prompt offered.** A device answers a permission
prompt only with a reply one of its event's `options` lists, the options
the terminal offers for it ([#464](https://github.com/reka18/telchar-code/issues/464)).
Any other reply, such as `session` or `always` where no option has it, is
400 `bad_request`: nothing is granted, and the prompt stays open for a
reply it offered, from this device or anywhere else
([D128](decisions/d128.md)). A prompt already answered elsewhere is 404
`not_found`, whatever the reply. An app builds its buttons from
`options`, one per option with its `label`, and sends that option's
`reply`: never a button of its own for a reply no option lists. Every prompt
offers `once` and `reject`, and a `reject` still carries its reason in
`message` or `comment`, an approval its `comment` (below; the step limit
ask takes neither).

`always`, which saves a rule, is otherwise only given at the terminal
([D42](../DECISIONLOG.md#d42)): for Telchar's own prompts, and in a turn
another session started, it's 400 `bad_request` and the prompt stays
open, as is any other reply. The one exception is a prompt Claude Code
asks in the session's own turn ([D108](decisions/d108.md)): its event
carries `"always": true` (on a machine with `claude_always` in
`features`), and `always` has Claude Code save the rules its `save` lines
name, each line saying where, then what, such as `in this project: allow
Bash(npm test:*)`: Claude Code's own suggestions, nothing else
([D112](decisions/d112.md)). A line for a file tool's rule with no path
ends `, every file anywhere on this computer` (`in this project: allow
Read, every file anywhere on this computer`), and other tools' rules
with no limit end with what they cover, such as `in this project: allow
Bash, every shell command` or `in this project: allow mcp__github__*,
every tool on the MCP server github`: show them whole, as for any line
([#301](https://github.com/reka18/telchar-code/issues/301),
[#359](https://github.com/reka18/telchar-code/issues/359)). Show every line, whole or
with only its middle cut, next to the `always` button; offer `always` only
when the event says so, and not when the lines can't all be shown. In a
turn another session started, the lines already read `for this session:
allow …`.

When the `permission` event's `save` is empty there's nothing to remember
(a prompt Claude Code suggests no rule for, such as most MCP tools',
gets no `always: true` either, [D112](decisions/d112.md)): offer only
`once` and `reject`, as the terminal does, and `session` is refused unless
an option lists it (above). For a prompt Claude Code asks (its `title`
starts `Claude Code asks: `, or `Background agent "…" asks: ` for one of
its background agents, which can ask between turns,
[D109](decisions/d109.md)), an option lists `session` only in a turn
another session started, and there `session` adds the `save` lines'
rules for the rest of Claude Code's session only. 200 `{"ok": true}` when
this answer won. Requests
the secret-file guards always ask about (reading a `.env`, say) are
answered the same way.

**A comment with the answer** (on a machine with `ask_comment` in
`features`, [D112](decisions/d112.md)): any reply may carry `comment`, at
most 4096 bytes of UTF-8 (longer is 400 `bad_request`; blank is none),
as the terminal lets its user add one. With `once`, `session` or
`always` it reaches the model as the device's user's words, `<device>'s
user approved this and said: …` (`a paired device` when the device has
no name), as another session's comment does over the bus; with `reject`
it is the reason, as `message` is (`message` wins when both are given).
`always` with a comment is still only taken where the event says
`"always": true`.

```
POST /v1/sessions/{id}/permissions/{pid}
{"reply": "reject", "comment": "Write the test first"}
```

**The options a device may answer.** With `ask_comment`, the
`permission` event's `options` lists them as the terminal words them,
first first, each with the reply that answers it, so the app never
guesses; it builds its buttons from them and offers no others:

```json
"options": [{"label": "Yes", "reply": "once"},
            {"label": "Yes, and don't ask again for:", "reply": "always"},
            {"label": "No", "reply": "reject"}]
```

These are the only replies the hub takes for that prompt. An option only
the terminal gives isn't listed: Telchar's own prompt's "don't ask again"
saves a rule, which only the terminal does
([D42](../DECISIONLOG.md#d42)), so neither `always` nor `session` answers
it from a phone, and `always` is listed exactly when the event says
`"always": true`. In a turn another session started, the
middle option is `session`. A fully literal shell command whose folder
is only known when it runs (so "always" can save no rule for it) lists `Yes, for this session: external_directory:
<the command>` as `session`, in any turn: it allows the identical
request for the rest of the session and saves nothing
([answering a request](permissions.md#answering-a-request),
[#453](https://github.com/reka18/telchar-code/issues/453)). Claude Code's plan approval (`action`
`ExitPlanMode`; its `title` has the plan as markdown after its first
line) lists `Yes, and manually approve edits` (`once`: once the turn
ends, a session in Telchar's Plan agent goes on in Build) and `No, keep
planning` (`reject`, with a comment saying what to change). It has no
`save` and no `always`, and `always` or `session` for it is 400
`bad_request`.

**The step limit ask** (on a machine with `step_limit_ask` in
`features`, [D120](decisions/d120.md)). A turn has a step limit only when
one was set; where the terminal UI runs the session, reaching it asks
whether to go on, on the terminal and on the phone at once, the first
answer winning. It is a `permission` event with `action: "step_limit"`,
the step count in its `title` (`Reached the step limit (50 steps). Keep
going?`) and in `resources` (`["50"]`), and two `options`: `Yes, 50 more
steps` (`once`: the turn goes on, its count started over, nothing added
to the history) and `No, stop and summarize` (`reject`: the summary step
runs with tools off). It has no `save` and no `always`; `always` or
`session` is 400 `bad_request`, and so is a `comment` or `message` with
either answer, since there is nowhere for one to go. An app that doesn't
know the action still shows a yes/no prompt that answers it correctly.
Aborting the turn (`POST /abort`) stops it there, with no summary.

```
POST /v1/sessions/{id}/questions/{qid}
{"answers": [["Bun"], ["yes", "no"]]}
```

`answers` has one list of strings per prompt in the question, in order:
the labels chosen, or text typed. `{"dismiss": true}` dismisses it
instead. 400 `bad_request` when `answers` isn't that shape; 200 `{"ok":
true}` when this answer won.

**What a `permission` event carries.** Besides `id`, `action`,
`resources`, `title` and `save`:

- `origin`: who started the turn that asks, `{kind, name}` as in
  `turn_start` (a request in a turn another session started over the bus
  says so).
- `diff`, for an `edit`, `write` or `patch` request: the change as a
  unified diff (`--- a/path`, `+++ b/path`, hunks), at most 256 KiB. A
  longer one is cut at a line and has `"diff_truncated": true`.
- For a model's `telchar headless sign` ([D101](../DECISIONLOG.md#d101)),
  `title` is the command line, a blank line, and the signing plan the
  answer approves: who signs, each branch's commits and `diff --stat`,
  the scan's findings and the exact squash message. Show it in full: an
  *once* answer is what lets the command sign.

**How long a prompt waits.** In a session a device has control of, a
prompt waits for an answer from anywhere for `remote.prompt_timeout`
(default 30 minutes; `0` waits for ever), then is refused, with
`prompt_resolved` `by: {"kind": "timeout"}`. A permission request is
rejected with the reason the model is given, `Nobody answered within 30
minutes.` (the configured time in words: `1 hour 30 minutes`, `90
seconds` as `1 minute 30 seconds`), and `reply` is `reject`. A question
is dismissed (`reply` null), as when its dialog is closed. That replaces
`telchar serve`'s 30-second refusal of prompts no client can see.

**A prompt withdrawn.** Whoever asked may take a prompt back before anyone
answers it: Claude Code cancelling a request it asked (its own tools,
[D96](../DECISIONLOG.md#d96), a background agent's prompt included), or a
headless agent that stopped waiting for its ask
([D101](../DECISIONLOG.md#d101)) because it is stopping, its sender left
or Claude Code withdrew the prompt (one nobody answered in time is
`timeout`). It closes everywhere with
`prompt_resolved` `by: {"kind": "withdrawn", "name": "Claude Code"}` (or
the agent's name), `reply` `reject` for a permission and null for a
question, though nobody refused it: close the prompt, and say it was
withdrawn rather than answered. An answer to it after that is 404
`not_found`, as for any prompt no longer open. Until an answer is sent back to
whoever asked, a withdrawal still wins, even over an answer accepted
(200) a moment before: that answer isn't used, and a second
`prompt_resolved` for the same `id`, by `withdrawn`, follows the one
that named its answerer. Say then that the prompt was withdrawn. The same
follows an answer that never reached Claude Code because it exited
meanwhile ([#245](https://github.com/reka18/telchar-code/issues/245)). A client that doesn't know
`withdrawn` still closes the prompt on `prompt_resolved`.

### Changing the agent, model and effort

```
GET /v1/sessions/{id}/config
```

```json
{"agent": "build", "model": "anthropic/claude-sonnet-4-5", "effort": "high",
 "pending": null,
 "agents": [{"id": "build", "name": "Build", "description": "…"}, {"id": "plan", "name": "Plan", "description": "…"}],
 "models": [{"id": "anthropic/claude-sonnet-4-5", "name": "anthropic/Claude Sonnet 4.5"}],
 "efforts": ["low", "high", "default"]}
```

`efforts` are the current model's levels (empty when it has none), with
`default` for none chosen.

```
PUT /v1/sessions/{id}/config
{"agent": "plan", "model": "anthropic/claude-sonnet-4-5", "effort": "high"}
```

Give any of the three. `model` is a `provider/model` from the list (a
`#variant` on it picks the effort too); `effort` is one of `efforts` for
the model chosen. 400 `bad_request` names an agent, model or effort that
isn't there. The answer is the same as the GET's.

With `permission_mode_change` in `features` ([D113](decisions/d113.md)),
the GET's answer also has `permission_mode` (the session's [permission
mode](#permission-modes), as `session_status` names it) and
`permission_modes`, the modes a phone may choose now: `build`, `plan`
while the plan agent is there, `auto` where auto mode is available, and
`acceptEdits`. The PUT may carry `permission_mode` (alone, or with the
others): `build`, `plan`, `auto` or `acceptEdits`. Entering auto mode
from a phone is allowed ([D62](../DECISIONLOG.md#d62)). It changes as
Shift+Tab changes it: a change among `build`, `auto` and `acceptEdits`
applies at once, mid-turn too (so a phone can always leave auto mode at
once); `plan` switches the session to the plan agent, and leaving it goes
back to the agent the Build slot had, so a change into or out of Plan
waits for a running turn to end. An `agent` given with it must agree:
`plan` with `plan`, another agent with another mode (400 otherwise).

| Status | |
|---|---|
| 400 `bad_request` | A mode that isn't one, or `bypassPermissions` or `dontAsk`, which only Claude Code's own settings start in: Telchar never sets them. |
| 409 `mode_unavailable` | `auto` where auto mode isn't available (no classifier model for the session's provider, or for the `model` given with it, a read-only run, or `autoMode.disable`), or `plan` with the plan agent turned off. The `message` says why, as the terminal does; nothing changes. |
| 409 `unsupported` | The session is held by `telchar serve` or an editor (ACP): only the terminal app's sessions have permission modes. Also when the session's owner is an older Telchar that ignores `permission_mode` (its answer says nothing of the mode): the mode didn't change, though an `agent`, `model` or `effort` given with it may have, so GET the config. |
| 409 `busy` | A change into auto mode is waiting for Claude Code's answer (meanwhile the GET's `pending.permission_mode` is `auto`). Try again once `pending.permission_mode` is null. |

Everything a PUT asks for is checked before anything changes, and the
mode changes before the agent, model and effort. Read the answer's
`permission_mode` and `pending.permission_mode`: they say what the mode
is now and what waits. On Claude
Code's own tools a change into auto mode is asked of Claude Code first,
and waits up to 10 seconds for its answer: meanwhile `permission_mode`
is still the old mode and `pending.permission_mode` is `auto`, as for a
change waiting for a turn (the PUT's answer already says so). When
Claude Code takes it, `pending.permission_mode` is null again and
`session_status` says `auto`. Claude Code may still refuse it (its account, model or settings
don't allow it), or not answer in time: the mode then stays,
`pending.permission_mode` is null again, `session_status` keeps the mode it has, and a `notice`
event comes whose `message` is the same text the terminal shows,
Claude Code's reason (`Claude Code didn't switch to auto mode: …`).
Any other mode change on Claude Code's own tools (to build mode or
accept edits, say) takes effect at once and is then asked of Claude
Code. If Claude Code refuses it, or doesn't answer within 10 seconds,
the mode goes back to the one Claude Code is really in (the one before
the change, when Claude Code hasn't said): `permission_mode`, the label
and `session_status` say that mode again, and the same `notice` comes
with the terminal's text (`Claude Code didn't switch to accept edits:
…`). An answer that comes after the tab moved on to another session
changes nothing in it.
That notice comes for any such refusal the terminal shows, whoever
asked for the change. No event marks `pending` itself appearing or
going: GET the config to read it.

A change made while the session is idle takes effect at once. One made
while a turn runs is pending until that turn ends: the GET's `pending`
has it meanwhile, and the running turn keeps the selection it started
with. When the turn ends, the change takes effect, a `config` event
comes, and `pending` is null again. A change into or out of Plan is the
same: while a turn runs it waits in `pending.permission_mode` (`pending`
holds only that when nothing else waits), and when the turn ends (an
abort included) the mode changes and `session_status` says so. Other
mode changes apply at once, with a `session_status` saying `busy: true`. (Messages sent while the turn runs
are 409 `busy`, so the next message to run, after `session_status
{busy: false}`, runs with the new selection.) A second change while one
is pending replaces it, applied on top of the pending values.

### Undo and redo

```
POST /v1/sessions/{id}/undo
POST /v1/sessions/{id}/redo
```

As `/undo` and `/redo` at the terminal: an undo restores the files the
session's latest visible turn's tools changed (from its checkpoint,
[D111](decisions/d111.md)) and hides its messages; a redo puts back the latest undo, if nothing came since.
The session must be idle.

| Status | |
|---|---|
| 200 | `{"done": true, "files": ["src/a.rs"]}`: the paths restored. `{"done": false, "files": []}`: nothing to undo or redo. A `done` answer has a `note` too when not everything was restored (links skipped, files that couldn't be written, copies gone), as the terminal shows it; without one, all went as asked. |
| 409 `busy` | A turn is running. |
| 409 `no_snapshots` | The project keeps no file checkpoints (`"snapshots": false`). |
| 409 `unsupported` | An editor (ACP) holds the session: its history is the editor's, so undo there. |

A `done` undo or redo sends `reset {"reason": "history"}` as a numbered
event: reload the session. The terminal says `📱 <device> undid the latest
turn`. It's in the audit log as `undo` or `redo`.

### Changes

```
GET /v1/sessions/{id}/diff?scope=turn
```

What the session's turns changed in the files their tools changed, from
their checkpoints ([D111](decisions/d111.md)): `scope=turn` (the default)
is the latest visible turn, from its start to its end; `scope=session` is
every visible turn, from the first one's start to the last one's end.
Undone turns don't count. Files only a shell command changed aren't in
it. No end state is copied: a file's state at a turn's end is the next
turn's copy of it, or the file as it is now, so changes made since to a
file a turn's tools changed are in it. It's read from the session store and the checkpoints, so
it works for a closed session too.

```json
{"scope": "turn", "files": [{"path": "src/a.rs", "status": "modified"}],
 "diff": "diff --git a/src/a.rs b/src/a.rs\n…", "truncated": false}
```

`status` is `added`, `modified` or `deleted`. `diff` is one unified diff
of all the files, at most 1 MiB; a longer one is cut at a line and has
`"truncated": true`. A file the secret-file guards cover (`.env`, keys)
is listed, with `"withheld": true`, and never in `diff`. With no turn
that changed anything, `files` is empty and `diff` is `""`. 400
`bad_request` for another `scope`.

### Running commands

The commands the agent runs in a session: the running turn's own
(`"background": false`), and the ones it left running in the
background. These are answered by the process holding the session, from
what it runs; a closed session has none (409 `closed`).

```
GET /v1/sessions/{id}/jobs
```

```json
[{"id": "job_1", "command": "npm test", "background": true, "running": true, "pid": 4242}]
```

A background command that ended stays listed, `"running": false` with
`exit` (its exit code, or `null` when it was stopped or killed), until the
session's next turn takes its result.

```
GET /v1/sessions/{id}/jobs/{jid}/output?offset=0
```

```json
{"output": "…", "offset": 0, "next": 65536, "more": true, "running": true}
```

Up to 64 KiB of the command's output from byte `offset` (cut back to a
whole UTF-8 character), read from the file it writes to. `next` is the
offset to ask for next; `more` says the file has more past it now. Only a
background command has output to read: a foreground one is 404, its
output comes as `tool_output` events. 404 for an id that isn't this
session's.

```
POST /v1/sessions/{id}/jobs/{jid}/cancel
```

`{"cancelled": true}` when it was running and is being stopped, `false`
when it had ended. It's audited as `job_cancelled`.

```
POST /v1/sessions/{id}/background
```

The running turn's foreground commands move to the background, as the
terminal's background key does: `{"backgrounded": [{"id": "…", "command": "…"}]}`
(empty when none ran). The model is told, and goes on. Audited as
`backgrounded`.

### Background agents

On Claude Code's own tools, an agent the model starts in the background
keeps running after its turn ([D109](decisions/d109.md)), until it ends
or the session closes. On a machine with the `agents` feature, the
process holding the session answers for them, from what its Claude Code
runs; a closed session has none (409 `closed`). Background commands are
in `jobs`, and a subagent running inside a turn isn't listed.

```
GET /v1/sessions/{id}/agents
```

```json
[{"id": "a7f3c2e9b1d4e6f8", "description": "Review the parser", "type": "general-purpose",
  "started": 1764300000000, "tokens": 9800, "tool_uses": 7, "last_tool": "Bash",
  "summary": null}]
```

The running agents (and workflows), oldest first. `description` is what
the model asked it to do: show it as text. `last_tool` and `summary` are
`null` until Claude Code says. The `agent_*` events keep a list up to
date, and each session's `agents` says how many run.

```
POST /v1/sessions/{id}/agents/{aid}/stop
```

`{"stopped": true}` when Claude Code was asked to stop it (its
`agent_ended` follows, `summary` `Stopped: stopped from a paired
device`), `false` when it had already ended. The turn, if one runs, goes
on. 404 `not_found` for an id that isn't one of this session's
background agents: unknown, a background command's, a subagent inside a
turn, or another session's. 409 `unavailable` when the stop couldn't be
sent. Audited as `agent_stopped`.

A change of agent from `PUT /config` that needs Claude Code restarted
(another agent's prompt) doesn't stop the agents: Claude Code goes on as
it was, a `notice` says so, and the change applies at the first request
after they end.

### Read state

What a device has read is kept on the machine, so it's the same after the
app is reinstalled or the phone reconnects, and each device has its own.

```
PUT /v1/sessions/{id}/read
{"seq": 41}
```

`seq` is a `last_seq` the device was given, in the list or a snapshot,
for the history it showed: everything stored up to it is read. It only
goes forward: a lower `seq` than the one kept changes nothing. 200 `{"read_seq": 41}`,
the one kept. 400 for a `seq` that isn't a non-negative integer. It's the
device's, not the session's, and it isn't in the audit log.

`GET /v1/sessions` gives each session's `read_seq` beside its `last_seq`:
something happened since the device last read it when `last_seq` is
above `read_seq` (or `read_seq` is `null`). Revoking the device deletes its read state.

### Never offered

Nothing is queued: a message sent while a turn runs is 409 `busy`.
These stay at the machine: shell commands outside a turn, forking,
deleting or archiving a session, its environment, and editing saved
permission rules. There are no routes for them.

## A session's files

With `session_files` in `features` ([D105](decisions/d105.md)), a phone
opens the files a session works with: Markdown, PDFs, spreadsheets,
images and the rest, to view them in the app.

```
HEAD /v1/sessions/{id}/files/open?path=PATH
GET  /v1/sessions/{id}/files/open?path=PATH[&confirmed=1][&detail=low]
```

`path` is percent-encoded (`+` is a plus), absolute or relative to the
session's folder, at most 4 KiB, with no NUL. Missing, empty or badly
encoded is 400 `bad_request`. `confirmed` is `1` or `true` (`0`,
`false` or left out: not confirmed); anything else is 400.

**What may be opened.** The path's real location (every link followed)
must be in the session's scope:

- under the session's folder;
- under the session's shared folder ([The shared folder](#the-shared-folder));
- a file the session's tools named: a successful `read`, `write`,
  `edit` or `patch` (a hunk's `move_path` too), Claude Code's own `Read`,
  `Write`, `Edit` or `NotebookEdit`, or a file attached with `-f`. Its
  subagents' calls count; calls an undo hid don't.

Anything else is 404 `not_found`, the same answer as a missing file, so
a phone can't tell what exists outside the scope. In scope, in this
order:

| Status | |
|---|---|
| 403 `secret` | A file a secret-file guard covers (`.env`, keys and the rest), through a link too. |
| 403 `protected` | One of Telchar's own files (its data, config and state folders, the remote-access folder, the protected paths), or another session's shared file. The session's own shared folder isn't. |
| 404 `not_a_file` | A folder, a socket, a FIFO or a device. |
| 413 `too_large` | Over 100 MiB (104,857,600 bytes): never opened, even confirmed. The error's `size` is the file's. |
| 409 `low_data` | A `GET` with `detail=low`: the app doesn't download in low data mode. A `HEAD` still answers. |
| 304 | `if-none-match` matches the file's `etag`. |
| 409 `confirm_needed` | A `GET` of a file over 10 MiB (10,485,760 bytes) without `confirmed`. The error has `name`, `size` and `warning`, such as "report.pdf is 48,211,340 bytes (48.2 MB). Downloading it uses that much data, which may count against a mobile data plan, and can take a while on a slow connection. Download it?". The app shows it with Download and Cancel, and asks again with `confirmed=1` only if the user chooses Download. Exactly 10 MiB needs no confirming; a range of a big file does. |
| 200, 206 | The file. |

**The answer.** The bytes, with:

- `content-type` from the name alone, never the bytes: `.md` and
  `.markdown` `text/markdown`, `.csv` `text/csv`, `.tsv`
  `text/tab-separated-values`, `.xlsx`
  `application/vnd.openxmlformats-officedocument.spreadsheetml.sheet`,
  `.pdf` `application/pdf`, `.mmd` and `.mermaid` `text/vnd.mermaid`,
  `.json` `application/json`, `.txt` and `.log` `text/plain`, `.html` and
  `.htm` `text/plain` (a page is shown as text, never run), `.png`,
  `.jpg`/`.jpeg`, `.gif` and `.webp` their image types, anything else
  `application/octet-stream`. A `text/` type has `; charset=utf-8`;
- `x-content-type-options: nosniff`, `cache-control: private`,
  `accept-ranges: bytes`, `last-modified`;
- `etag`, which changes when the file does;
- `content-disposition: inline; filename="…"`, the name's unsafe and
  non-ASCII characters as `_`, plus `filename*=UTF-8''…` when it has any.

`HEAD` has `GET`'s head and no body, refusals included (their head
alone).

**Ranges.** One `range: bytes=N-M`, `bytes=N-` or `bytes=-N` is 206 with
`content-range: bytes N-M/SIZE`; a range past the end is 416 with
`content-range: bytes */SIZE`. Several ranges get the whole file (200).
`if-range` with an `etag` that isn't the file's (or a date) gets the whole
file. A download cut short resumes with a range from where it stopped.

**Limits.** At most four files and media items are sent at once, all
devices together; more wait their turn. A transfer that sends nothing for
60 seconds (the phone stopped reading) is reset, so a cut body is never
taken for a whole one; one that keeps moving has no time limit. Each
open, each `HEAD` and each refusal of a secret or protected file is in
the audit log (`file_opened`, `file_checked`, `file_refused`) with the
path. Opening a file is a use of the session ([The shared
folder](#the-shared-folder)).

### Sharing a file

With `share_upload` in `features`, a phone shares a document or an image
with a session, in pieces, so a dropped connection never makes it start
again.

```
POST /v1/sessions/{id}/uploads
{"name": "report.pdf", "size": 48211340, "sha256": "…64 hex digits…", "confirmed": true}
```

| Status | |
|---|---|
| 201 | `{"id": "upl_…", "name": "report.pdf", "size": 48211340, "offset": 0, "chunk": 1048576, "expires_in": 86400}`: `name` as cleaned, `chunk` the most one piece may be. |
| 400 `bad_request` | A body without `name`, `size` or a 64-hex-digit `sha256`, a `confirmed` that isn't a boolean, or a size of 0. |
| 404 `not_found` | No grant on the session, or no such session. |
| 409 `confirm_needed` | Over 10 MiB without `"confirmed": true`: the error's `name`, `size` and `warning` ("… Sending it uses that much data … Send it?"). Its pieces, and resuming it, never ask again. |
| 413 `too_large` | Over 100 MiB; the error's `size` is the one given. |
| 415 `unsupported_type` | Not one of `.pdf`, `.xlsx`, `.csv`, `.tsv`, `.md`, `.markdown`, `.txt`, `.json`, `.png`, `.jpg`, `.jpeg`, `.gif`, `.webp`, `.heic`. |
| 429 `too_many_uploads` | The device has 3 uploads in progress (or 500 MiB of them), or the machine 2 GiB from all devices. |

**The name** is cleaned: control and text-direction characters, `/` and
`\` are removed, leading dots too, and it's cut to 128 characters, the
extension kept.

**The pieces**, each its own request, one after another:

```
PUT /v1/sessions/{id}/uploads/{uid}?offset=N
Content-Length: <up to 1048576>

<the file's bytes from N on>
```

| Status | |
|---|---|
| 200 | `{"id", "offset", "complete": false, "expires_in"}`, or for the last piece the finished upload (below). |
| 400 `bad_request` | No `offset`, or a piece past the size given. |
| 404 `not_found` | Not this device's upload in this session (or it expired). |
| 409 `offset` | The piece doesn't start where the upload stands: nothing is written, and the error's `offset` says where it does. A piece sent twice does no harm. |
| 409 `busy` | Another piece of this upload is being written; ask where it stands. |
| 413 `too_large` | Over 1 MiB, refused from its `Content-Length`. |
| 415 `unsupported_type` | The whole file isn't the type its name says. The upload is deleted. |
| 422 `checksum` | The whole file's SHA-256 isn't the one given. The upload is deleted. |

A piece cut short writes nothing. **After any break**, the phone asks where
it stands and carries on from there:

```
GET /v1/sessions/{id}/uploads/{uid}
{"id": "upl_…", "name": "report.pdf", "size": 48211340, "offset": 31457280, "complete": false, "expires_in": 85012}
```

A partial upload is kept on disk in Telchar's data folder, owner-only,
through a dropped connection, a phone asleep and a gateway restart, for 24
hours after its last piece; then it's deleted, as it is when its device is
revoked. `DELETE /v1/sessions/{id}/uploads/{uid}` throws one away sooner:
200 `{"deleted": true}` (a finished upload's file stays in the shared
folder).

**When the last piece arrives** the machine checks the SHA-256, then the
type (`%PDF-` for a PDF; a zip whose first entry is a spreadsheet's for
`.xlsx`; UTF-8 for the text types; the signature of each image type,
HEIC by its brands), and links the file into the session's shared folder
as its name, never over a file there (`report (1).pdf`, `report (2).pdf`
and so on). The answer, also to a `GET` or a piece sent again after it:

```json
{"id": "upl_…", "name": "report.pdf", "complete": true,
 "path": "/Users/you/.local/share/telchar/sessions/ses_…/shared/report.pdf",
 "bytes": 48211340, "expires_at": 1767312000000}
```

A finished upload's record stays for 24 hours, for a message to name it
(`shared` in [Sending a message](#sending-a-message)). Each step is in
the audit log: `share_started`, `share_finished`, `share_failed`,
`share_deleted`.

### The shared folder

Each session has a bucket in Telchar's data folder, `sessions/<id>/`
(a subagent's session uses its root session's), owner-only, made when the
first file arrives. Shared files are in its `shared/` folder, and
artifacts' versions in its `artifacts/` folder ([A session's
artifacts](#a-sessions-artifacts)).

- **Kept until 30 days after the session was last used**
  ([D106](decisions/d106.md)): a prompt (at the terminal, from the phone,
  or from a foreground session on the bus), opening the session (at the
  terminal, or its snapshot on the phone), opening a file or an artifact,
  sharing a file, and saving one with `/shared save` or [the save
  route](#the-routes). An automation's turns don't count.
  `expires_at` says when, in milliseconds. Telchar's housekeeping checks
  when it starts and once a day. Deleting the session deletes its bucket.
- **That session's agent** reads its shared folder without a prompt, but
  can't write there. Other sessions' agents can't read or write it, by any
  route: Telchar's tools, shell commands, the sandbox, and Claude Code's
  own tools.
- **On the Mac**, `/shared` lists the files and `/shared save NAME [PATH]`
  copies one out.

## A session's artifacts

With `artifacts` in `features` ([D106](decisions/d106.md)), each session
has a **bucket**: one list of what a phone can show from it, each item
with its source.

- **`tool`:** an artifact the agent made with the `artifact` tool: a
  document, code, a diagram, a table or a page, in versions. The same id
  makes a new version, and every version is kept.
- **`file`:** a renderable file the session wrote in the project with
  `write`, `edit` or `patch` (or Claude Code's own `Write`, `Edit` and
  `NotebookEdit`): `.md`/`.markdown`, `.csv`, `.tsv`, `.xlsx`, `.pdf`,
  `.mmd`/`.mermaid`, `.svg`, `.html`, `.json`, `.txt` and images (`.png`,
  `.jpg`/`.jpeg`, `.gif`, `.webp`, `.heic`). It's read as it is now, has
  one version, and is never deleted by Telchar.
- **`shared`:** a file shared from the phone ([Sharing a
  file](#sharing-a-file)).

A subagent's session has its root session's bucket.

### The record

Content is never in the record:

```json
{"id": "a_q3x9k2m7", "source": "tool", "type": "markdown",
 "mime": "text/markdown; charset=utf-8", "language": null,
 "title": "Release notes", "name": "release-notes.md", "size": 18234,
 "version": 3, "versions": 3, "path": null,
 "created": 1764946800000, "updated": 1764947400000,
 "seq": 812, "call": "call_1", "session": "ses_1a2b",
 "expires_at": 1767539400000, "first": false, "saved": [], "gone": false}
```

| Field | |
|---|---|
| `id` | `a_` (tool), `f_` (file) or `s_` (shared), then 8 lowercase letters and digits. |
| `source` | `tool`, `file` or `shared`. |
| `type` | For a tool item, as the tool gave it: `markdown`, `code`, `mermaid`, `svg`, `html`, `csv`, `tsv`, `json` or `text`. For a file or shared item, from its name: those, `xlsx`, `pdf` or `image`. |
| `mime` | The type its content is sent with. |
| `language` | A `code` item's language; otherwise `null`. |
| `title` | What to show. A file's name for a file or shared item. |
| `name` | A plain file name, for saving it. |
| `size` | The latest version's bytes. |
| `version`, `versions` | The latest version's number and how many there are, from 1. Always 1 for a file or shared item. |
| `path` | The file's absolute path for a file or shared item, its folder's real path (links resolved); `null` for a tool item. |
| `created`, `updated` | Milliseconds. |
| `seq`, `call` | The history message and tool call that made the item, or for a file item its latest write. A transcript puts the item's card there. A shared item has the `seq` of the message that named it, or `null` until one does, and no `call`. |
| `session` | The session whose history `seq` and `call` are in: a subagent's session for an item it made, else the session itself. |
| `expires_at` | When the bucket goes if the session isn't used again (the same for every item), or `null` for a file item, which never goes. |
| `first` | True on the session's first item: show the one-time note about expiry. |
| `saved` | The copies saved from it: `[{path, version, at}]`. |
| `gone` | True once it's gone: its bucket expired, or a file item's file was deleted. A gone item leaves the list and the snapshot, but its record stays readable. |

An item is **unsaved** when it's a tool or shared item with no saved copy.
A file item is never unsaved: it's already a file in the project.

### The routes

```
GET  /v1/sessions/{id}/artifacts
GET  /v1/sessions/{id}/artifacts/{aid}
HEAD /v1/sessions/{id}/artifacts/{aid}/content[?version=N][&confirmed=1][&detail=low]
GET  /v1/sessions/{id}/artifacts/{aid}/content[?version=N][&confirmed=1][&detail=low]
POST /v1/sessions/{id}/artifacts/{aid}/save
```

- **The list** is the bucket's live items, newest first (by `updated`), as
  records. It's audited (`artifacts_listed`).
- **One item** is its record, gone or not, and for a tool item `history`:
  its versions, `[{version, size, created}]`, oldest first.
- **Its content** is the latest version's bytes, or version `N`'s
  (`version` is a number from 1; anything else is 400 `bad_request`, and a
  version that isn't there 404). Every rule of [A session's
  files](#a-sessions-files) holds: the 100 MiB cap, `confirmed` over 10
  MiB, ranges, `etag`, `detail=low` refused 409 `low_data` (a `HEAD` still
  answers), `nosniff`, at most four transfers and the stall reset. A file
  item is checked as a file is, each time: one that's now a secret is 403
  `secret`, one of Telchar's own is 403 `protected`, and one that's been
  deleted is 404. A file item is opened only while it's still the file
  that was indexed: a regular file itself (never a link put in its
  place, never opened through one) at the real path in `path` (no folder
  on the way turned into a link). Anything else is 404 and the item is
  gone. The `content-type` is the record's `mime`. Each open,
  `HEAD` and refusal is audited (`artifact_opened`, `artifact_checked`,
  `artifact_refused`), and opening an item is a use of the session.
- **Saving** ("Save to Mac") copies an item into the session's folder. The
  body is `{"version": N, "path": "…"}`, both optional (an empty body is
  `{}`): the latest version by default, to `artifacts/NAME` in the
  session's folder by default. A `path` is absolute or relative to the
  session's folder and must be inside it, links followed (else 400
  `bad_request`); one that's a folder, or ends in `/`, gets `NAME` added.
  Missing folders are made one at a time, never through a link, and the
  folder is checked again just before the copy is made. It's never over a
  file or a link (409 `exists`, with the error's `path`), never a secret
  path (403 `secret`) and never one of Telchar's own (403 `protected`).
  The item is checked as an open is: a file item that's no longer the
  indexed file is 404, and one that's a secret or one of Telchar's own is
  403, never copied. The answer is `{"path", "version",
  "at"}`, the copy is recorded in the item's `saved`, saving is a use of
  the session, and it's audited (`artifact_saved`).

"Save to phone" is a download through `/content`.

An id of the wrong shape, another session's item and an item that isn't
there are all 404 `not_found`; a session the device has no grant for is
404 as everywhere.

### HTML and SVG

They're sent with their real type (`text/html; charset=utf-8`,
`image/svg+xml`) and:

```
content-security-policy: sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:
```

Draw them in a web view with no network, no storage or cookies, no
navigation or pop-ups, and no bridge to the app: scripts may run but can
reach nothing. That holds for a file item's `.html` and `.svg` too (D105's
`files/open` sends a page as `text/plain`).

### The artifact event

```
event: artifact
data: {"type": "artifact", "action": "created", "artifact": {…record…}}
```

- `created` when an item first appears (and for a shared item when a
  message first names it), right after the tool call's `tool_end`.
- `updated` for a new version, or a new write to a file item.
- `removed` when an item goes, once each:
  - a file item whose file Telchar's write tools deleted: right after the
    call's `tool_end`;
  - a file item's file deleted otherwise (by a shell command, say), or no
    longer the file that was indexed: at the end of the turn it happened
    in, if the session is open, before `done`;
  - noticed by the machine while a phone asks (a list, a record, a
    snapshot, content or a save): at once, on the stream of the session
    if a process holds it;
  - tool artifacts and shared files whose bucket expired, and anything
    noticed while no process held the session: when it's next open, at
    its next request from a phone or the end of its next turn.

  Until then the item is out of the list and the snapshot, and its record
  says `gone`.

### Expiry

The bucket is kept until 30 days after the session was last used, by the
rules of [The shared folder](#the-shared-folder); saving an item and
opening one count as uses. Every record's `expires_at` says when. Show it
on every item, as "kept until 4 January (30 days after this session was
last used)", and under the first item (`first`) the one-time note.

`GET /v1/sessions` adds `bucket: {items, expires_at, unsaved}` to each
session whose bucket has items: how many, when they go (`null` when all
are file items) and how many are unsaved. Flag a session whose `unsaved`
is above 0 and whose `expires_at` is within 7 days, as "3 artifacts expire
on 4 January". The machine sends nothing unasked; the app may notify from
these fields.

## Background sessions

With `sessions_host` in `features` ([D92](../DECISIONLOG.md#d92)), a
phone can start a background session in a folder the machine's owner
allowed (in `telchar configure`), reopen a closed session it has, and
stop a background session. A background session keeps running with no
terminal open, until it's stopped. It's listed with `owner:
"background"`.

### Browsing the allowed folders

`GET /v1/hosting/folders?path=~/code/app` lists the folders directly
inside `path` (percent-encoded), which must be an allowed folder or under
one:

```json
{"path": "~/code/app", "folders": ["docs", "src"]}
```

Sorted. Hidden folders (starting with `.`) and symlinks that lead out of
the allowed folders are left out. At most 500, with `"truncated": true`
past that. Errors: `hosting_off`, `folder_not_allowed`, `folder_gone`.

### Starting one

`POST /v1/sessions`:

```json
{"directory": "~/code/app/src", "text": "fix the failing test"}
```

`directory` is an allowed folder or one under it, as `hosting.folders`
shows them. `text`, a first message, is optional. The session starts
with `hosting.model` and `hosting.agent`, and is granted to this device
at once: its event streams on `GET /v1/events` get `session_granted`,
then its events. The answer is `201` with the session as `GET
/v1/sessions` lists it, once it's held. A first message then runs as if
sent with `POST /v1/sessions/{id}/messages`; if it can't be sent, the
answer is still `201`, with that error in `first_message_error`.

A session that hasn't come up within 20 seconds answers `504
start_timeout`. It's still starting, and still granted: it shows in `GET
/v1/sessions` when it's up.

The phone's other paired devices don't see it until someone types
`/mobile` in it ([D81](../DECISIONLOG.md#d81), amended).

### Reopening one

`POST /v1/sessions/{id}/open` reopens a closed session this device has,
whatever its folder, as a background session. `200` with the session
once it's held. A session that's held already answers `200` and nothing
changes. Errors: `hosting_off`, `folder_gone`, `limit_reached`,
`start_timeout`, `not_found`.

### Stopping one

`POST /v1/sessions/{id}/stop` stops a background session this device
has: `200` with `{"id": "ses_…", "stopped": true}`. Its UI saves and
closes, and the session shows closed. A session open in a terminal or
editor rather than in the background isn't stopped from the phone:
`not_background`.

### On the machine

Each start and reopen posts a notification on the machine ("My iPhone
started a session in ~/code/app"). Starts, reopens, stops and refusals
are in the audit log with the device: `session_started` (with the
folder), `session_reopened`, `session_stopped` and `session_refused`
(with the code).

## Versioning

The ALPNs and the link's `v` carry the version. A change a client must
understand gets a new one; new fields, routes, event types and error codes
don't, and clients ignore what they don't know. The names themselves
changed once, at 1.0.0 ([D79](../DECISIONLOG.md#d79)), with no fallback.
