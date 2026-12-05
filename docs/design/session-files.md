# Opening a session's files from the phone (D105)

Status: built, as stage 1: everything here but the list of named files
(`GET /v1/sessions/{id}/files`), which comes later. Approved 2026-12-05.

## Why

The phone app is adding viewers for documents: Markdown, CSV and XLSX
tables, Mermaid, PDF. It can show what's in a session's history, and
images and files through `GET /v1/sessions/{id}/media/{ref}`. But a file
the agent wrote or read, such as a report it saved as `report.xlsx`, never
enters the history, so the phone can't open it. The maintainer wants a
read-only way to open such a file (2026-12-05).

## What was decided (2026-12-05)

The maintainer's answers:

1. **Which files:** anything under the session's folder, plus a file
   outside it that the session's own tool calls read or wrote. Nothing
   else: this isn't file browsing.
2. **Secret-guarded files are always refused** (`.env`, `~/.ssh`, keys and
   the rest of the [secret files](../permissions.md#secret-files)),
   whatever the session did with them.
3. **At most 100 MiB, and a file over 10 MiB needs the user's
   confirmation,** with its exact size stated, before it downloads. The
   machine refuses it until the request says the user confirmed, so the
   app has to ask.
5. **No downloads in low data mode.** The app remembers its own low data
   mode (the machine doesn't keep a device's mode) and doesn't download
   files while it's on.

## The routes

All under `/v1/sessions/{id}`, for a device with a grant on the session,
which since D81 is always control. A session the device has no grant for is
404, as everywhere.

### `GET /v1/sessions/{id}/files`

*Replaced by the session's bucket ([D106](artifacts.md)): `GET
/v1/sessions/{id}/artifacts` lists what the session produced, including
the renderable files it wrote and the files shared into it. A file it only
read isn't listed there, but stays openable with `/files/open` below. The
original design of this list follows, for the record.*

The files the session's tool calls named that still exist and that the
phone may open. Each entry has:

- `path` (absolute), `name`;
- `size` in bytes, and `type` (the media type, from the file name);
- `modified` (milliseconds since the epoch);
- `inside`: true when it's under the session's folder.

They come newest-touched first, with at most 200 entries. This is what the
app shows as cards. It never lists a folder's contents: only files a tool
call named.

### `HEAD /v1/sessions/{id}/files/open?path=PATH`

The same headers a `GET` would send, with no body, so the app can draw a
card ("report.xlsx · 48 KB") before downloading.

### `GET /v1/sessions/{id}/files/open?path=PATH`

The file's bytes, read when asked, so the phone sees the file as it is now,
not as it was when the agent touched it. Headers:

- `content-type`: from the file name, for the types the app draws (see
  [Types](#types)), else `application/octet-stream`;
- `content-length`, `last-modified`, `etag` (from the size and the
  modification time), `cache-control: private` and
  `x-content-type-options: nosniff`;
- `content-disposition: inline; filename="NAME"`.

A conditional request (`if-none-match`) that matches gets 304.

`PATH` is absolute, or relative to the session's folder, percent-encoded.

**Over 10 MiB, the user confirms first.** A `GET` of a file over 10 MiB
without `confirmed=1` is 409 `confirm_needed`, with:

- `name` and `size` (bytes);
- `warning`: the text the app shows when it asks, which states the file's
  exact size, in bytes, as well as rounded, such as "report.pdf is
  48,211,340 bytes (48.2 MB). Downloading it uses that much data, which may
  count against a mobile data plan, and can take a while on a slow
  connection. Download it?" The rounded size is in MB (1,000,000 bytes) to
  one decimal place.

The app shows the warning, with Download and Cancel, and sends the request
again with `confirmed=1` only if the user chooses Download. `HEAD` and the list never need it.

**Over 100 MiB, it won't open:** 413 `too_large`, with the exact size,
whether confirmed or not. Such a file is still listed, with its size, so
the app can say why it can't open it.

**Big files resume.** The route sends `accept-ranges: bytes` and answers a
`range` request (`bytes=N-`, or one range) with 206 and `content-range`,
so a download cut off part way continues where it stopped. A range of a
file over 10 MiB needs `confirmed=1` too. If the file changed since the
first part (`if-range` with its `etag` doesn't match), the whole file is
sent again.

**Low data mode.** The app remembers whether it's in low data mode and
doesn't download files while it is: it may still show cards from the list
and `HEAD`, and download when the user turns low data mode off. As on the
other low-data routes (D63), a `GET` with `detail=low` is 409 `low_data`,
so an app that marks its requests gets the refusal from the machine too.

## What may be opened

A path is allowed only when its real path (symlinks and `..` resolved)
passes all of these:

1. **It's in scope:** under the session's folder, or exactly a file the
   session's tool calls named. Named means:
   - the path arguments of Telchar's file tools (read, write, edit,
     patch);
   - Claude Code's own file tools on the D96 route (Read, Write, Edit,
     NotebookEdit), which are kept as hosted parts;
   - the files a turn's `-f` attachments came from.

   Shell commands' arguments don't count: reading them is guesswork. A
   symlink inside the folder that leads outside it counts only if its
   target was itself named.
2. **It isn't secret:** no secret-file guard matches it. That's 403
   `secret`, with the reason, and nothing asks.
3. **It isn't Telchar's own:** none of the protected paths match it (the
   hosting files, D92; the headless agents' folders and services, D101;
   Telchar's own keys and data, its config folder and tailbus's store).
   Those are 403 `protected`.
4. **It's a regular file:** a folder, socket or device is 404 `not_a_file`.

A path that doesn't exist, or is out of scope, is 404 `not_found`: the
answer doesn't say whether a file outside the scope exists. A missing or
bad `path` (empty, a NUL byte, over 4 KiB) is 400 `bad_request`.

The same checks apply to the list: a named file that's now secret,
protected or gone isn't listed. A big one is listed, with its size.

## Sharing a file from the phone

The maintainer also wants to share a file from the phone to the Mac
(2026-12-05): a document or an image, sent reliably over a slow or broken
connection, so that a dropped network never makes it start again.

The maintainer's answers:

- **Shared files go into the session's own folder,** kept for 30 days
  (below). The maintainer first chose `~/Downloads`, then preferred a
  folder that belongs to the session, as Claude keeps a conversation's
  uploads.
- **Documents and images only.**
- **At most 100 MiB** a file, and **over 10 MiB the user confirms first,**
  with the file's exact size stated, as for opening a file.

### The upload, in pieces

```
POST /v1/sessions/{id}/uploads
{"name": "report.pdf", "size": 48211340, "sha256": "…64 hex…"}
```

The phone says what it will send. A file over 10 MiB needs `"confirmed":
true` in that request: without it, it's 409 `confirm_needed`, with `name`,
`size` and the same kind of `warning`, stating the exact size, such as
"report.pdf is 48,211,340 bytes (48.2 MB). Sending it uses that much data,
which may count against a mobile data plan, and can take a while on a slow
connection. Send it?". The app shows it, with Send and Cancel, and starts
the upload again with `"confirmed": true` only if the user chooses Send.
Pieces of a confirmed upload, and resuming it, never ask again.

201 gives back:

- `id` (`upl_…`), with `offset` 0;
- `chunk` (1 MiB: the most one piece may be);
- `expires_in` (seconds).

Then it sends the file in pieces, each its own request, as many as it
likes one after another:

```
PUT /v1/sessions/{id}/uploads/{uid}?offset=N
Content-Length: <up to 1 MiB>

<the bytes from N on>
```

Each piece answers 200 with the new `offset`. A piece whose `offset` isn't
where the upload stands is 409 `offset`, with the right `offset`, and
nothing is written, so a piece sent twice, or out of order, does no harm.

**After any break** (a network change, a lost signal, the phone asleep),
the phone asks where it stands and carries on from there:

```
GET /v1/sessions/{id}/uploads/{uid}
{"id": "upl_…", "name": "report.pdf", "size": 48211340, "offset": 31457280, "expires_in": 85012}
```

**A partial upload is kept on disk** in Telchar's data folder, owner-only.
It survives a dropped connection, a phone that sleeps, and a gateway
restart, for 24 hours from its last piece; then it's deleted.
`DELETE /v1/sessions/{id}/uploads/{uid}` throws one away sooner.

**When the last piece arrives,** the machine checks the whole file's
SHA-256 against the one given at the start, and its type (below). Then it
moves the file into the session's shared folder as `NAME`, never over an
existing file (`report (1).pdf`, `report (2).pdf` and so on), and answers:

```
{"id": "upl_…", "complete": true, "path": "/Users/you/.local/share/telchar/sessions/ses_…/shared/report.pdf", "bytes": 48211340, "expires_at": 1767312000000}
```

A wrong checksum is 422 `checksum`, and a file that isn't the type its
name says is 415 `unsupported_type`. A file the machine can't put in the
shared folder is 500 `internal`. Each way the upload is deleted and the
phone starts again.

### The session's shared folder

- **Where:** `sessions/<id>/shared/` in Telchar's data folder, on macOS and
  Linux alike; owner-only, created when the first file arrives. The data
  folder follows `XDG_DATA_HOME` as it does for everything else.
- **Kept until 30 days after the user last used the session** (D106): any
  use resets the clock, as for the rest of the session's bucket. The
  maintainer first chose 30 days from sharing, then this rule. A file also
  goes when its session is deleted. `expires_at` in the answer, and in the
  bucket, says when. Telchar's housekeeping checks at start and once a day.
- **Who can read it:**
  - **That session's agent,** without a prompt: Telchar allows reading its
    own session's shared folder, as it allows reading attachments, and the
    sandbox lets that session's commands read it.
  - **Writing there stays refused,** so the agent copies a file into the
    project to change it.
  - **Other sessions' agents can't** read or write another session's
    shared folder: those folders are protected paths, as the hosting files
    are, and private (no tool may read them). Subagents count as their
    root session. The refusal covers every way a tool call can name them
    that Telchar can see:
    - a path, under any spelling (`~`, `$HOME`, relative, through a
      symlink);
    - a glob that could match a file in another session's bucket, in a
      shell command (`cat ~/.local/share/telchar/sess*/ses_b/shared/*`,
      `cd ~/.local/share/telchar && cat */*/shared/*`, with `cd`
      followed) or a tool's pattern;
    - a search whose folder is Telchar's data folder, the buckets' folder
      or a folder between them (Claude Code's `Grep`, `Glob` and `LS`).
      Telchar's own grep and glob search from anywhere but skip other
      sessions' buckets.
  - **What isn't caught:** a search from above Telchar's data folder (the
    home folder, say) through Claude Code's own `Grep` or `Glob`, which
    the D96 hook can't tell from any other search of the home folder; and
    a shell command that reaches the files in a way its text doesn't show
    (a script, a variable set earlier). Telchar's own shell is still
    covered there by the sandbox, which never lets a command read another
    session's bucket.
- **Only a folder with a valid `bucket.json` is a bucket** for housekeeping
  and deletion. `sessions/` sits beside whatever database `TELCHAR_DB`
  names, so a folder there without one (or with a broken one) is never
  deleted: its age doesn't count.
- **The phone's viewer** can open the session's shared files: the folder
  is in scope for the session it belongs to, and its files are listed with
  the files its tools named.
- **On the Mac,** `/shared` in the terminal lists the session's shared
  files, with their sizes and when they expire, and `/shared save NAME
  [PATH]` copies one out (by default into the project).

### What may be shared

- **Documents and images only,** by name, then checked:
  - `.pdf`, which must start `%PDF-`;
  - `.xlsx`, a zip whose first entry is the spreadsheet's;
  - `.csv`, `.tsv`, `.md`, `.markdown`, `.txt` and `.json`, which must be
    UTF-8 text;
  - images: `.png`, `.jpg`/`.jpeg`, `.gif`, `.webp` and `.heic`, by their
    signatures.

  Anything else is 415 `unsupported_type`, when the upload is started.
- **100 MiB at most:** a `size` over that is 413 `too_large` at the start,
  and a piece that would go past the declared `size` is 400.
- **The name** is cleaned as a photo's is: control characters, `/` and `\`
  are removed, it's cut to 128 characters and 255 bytes (what file
  systems allow, on a character boundary, the extension kept), and a
  leading dot is removed.
  It must keep one of the extensions above.
- **Quotas:**
  - a device may have 3 uploads in progress and 500 MiB of them;
  - the machine as a whole, 2 GiB;
  - over either is 429 `too_many_uploads`.
- **Only a device with a grant** on the session may upload. An upload id
  from another device or session is 404.

### What the session sees

A finished upload is a file in the session's shared folder. To give it to
the agent, the phone names it in a message
(`{"text": "…", "shared": [{"id": "upl_…"}]}`), and the agent is told the
file was shared, with its path, so it can read it without asking.

Every upload, finished or thrown away, is in the audit log, and
`/v1/machine`'s `features` gains `share_upload`.

## Types

The type comes from the file name, never from the bytes:

- `.md` and `.markdown`: `text/markdown`;
- `.csv`: `text/csv`; `.tsv`: `text/tab-separated-values`;
- `.xlsx`: `application/vnd.openxmlformats-officedocument.spreadsheetml.sheet`;
- `.pdf`: `application/pdf`;
- `.mmd` and `.mermaid`: `text/vnd.mermaid`;
- `.json`: `application/json`; `.txt` and `.log`: `text/plain`;
- `.html`: `text/plain`, so a page is shown as text and never run;
- images: `.png`, `.jpg`/`.jpeg`, `.gif`, `.webp`;
- anything else: `application/octet-stream`.

A text type gets `; charset=utf-8`.

## Limits and records

- **At most four files at once,** shared with `/media`; more wait their
  turn.
- **A stalled transfer is reset:** when no bytes go out for 60 seconds,
  the stream is reset, so a cut body is never taken for a whole one.
  There's no limit on a transfer that keeps moving, since a big file on a
  phone connection can take a while; it resumes with a range request.
- **Every open and every list** goes in the machine's audit log (`remote.db`)
  with the device, the session and the path, as everything a phone does.
- **Feature flag:** `/v1/machine`'s `features` gains `session_files`. The
  app shows file cards only when it's there.
- **Low data mode** is remembered by the app, which doesn't download while
  it's on (above).

## Stability

These routes and fields are new in the remote protocol, an addition that a
minor version may make under [D104](../decisions/d104.md)'s promise. Once
released they change only in a major version.

## Tests

- **Scope:**
  - in the folder;
  - a named file outside it;
  - an unnamed file outside it (404, without saying it exists);
  - `..` and symlink escapes;
  - a symlink to a named file;
  - Claude Code's hosted tool paths;
  - attachments' sources.
- **Refusals:** each secret guard (403 `secret`) and each protected path
  (403 `protected`), including through a symlink; folders, sockets and
  devices; bad and missing paths.
- **Confirmation:** a file over 10 MiB is 409 `confirm_needed` without
  `confirmed=1`, with a `warning` stating the file's exact size in bytes
  (with thousands separators) and the rounded MB, and opens with it; at 10 MiB exactly it opens; `HEAD` and
  the list never need it.
- **Low data:** a `GET` with `detail=low` is 409 `low_data`; `HEAD` and the
  list still answer.
- **Headers:** type by name only (a `.pdf` holding HTML is still
  `application/pdf`, with `nosniff`); HEAD equals GET's headers; `etag`
  and 304; a text charset.
- **The list:** only named files, newest first, the cap, and what's left
  out.
- **Grants:** another session's files are 404.
- **Audit:** each open and list is logged.
- **Limits:** five at once (the fifth waits); a stalled body is reset, a
  slow but moving one isn't.
- **Ranges:** `bytes=N-` and a single range give 206 with the right
  `content-range`; a range past the end is 416; `if-range` with a stale
  `etag` sends the whole file; a range of a big file needs `confirmed=1`.
- **Big files:** a file between 10 and 100 MiB opens with `confirmed=1`; a
  file over 100 MiB is 413 even with it; exactly 100 MiB opens.
- **Property:** random paths (with `..`, links and odd bytes) never open
  anything out of scope.
- **The feature flag.**
- **Uploads:**
  - pieces in order;
  - a piece sent twice or out of order (409 with the right offset);
  - a resume after a dropped connection and after a gateway restart;
  - expiry after 24 hours;
  - a wrong checksum (422, deleted);
  - each type's check, and a `.pdf` that isn't one (415);
  - over 100 MiB (413 at the start), a piece past the size, the quotas;
  - over 10 MiB without `confirmed` (409 `confirm_needed`, with the exact size in the warning), with it (201), at exactly 10 MiB (no confirmation), and a resumed upload never asking again;
  - names cleaned;
  - the shared folder never overwritten, and owner-only;
  - the session's agent reads its shared files without a prompt and can't write there;
  - another session's agent is refused its shared folder, by every route (tools, shell, the D96 hook);
  - files deleted after 30 days and with their session, and `expires_at` right;
  - `/shared` lists and `/shared save` copies out;
  - the phone's viewer lists and opens shared files;
  - another device's id (404);
  - the `shared` message telling the agent the path;
  - audit entries;
  - a 100 MiB file over a throttled, interrupted connection completes
    without starting again.

## Building it

One pull request: the routes, the checks, the docs
(`docs/remote-protocol.md`, the JSON schema, `docs/remote.md`) and the
changelog. The app team gets the final route shape when it merges.
