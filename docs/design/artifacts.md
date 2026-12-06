# Artifacts and the session's bucket (D106)

Status: built in full: stage 1 (the tool, the bucket, the store, the
records, the events and the routes), then stage 2 (Telchar's own UI: the
transcript's cards, `/artifacts`, `/shared` showing the bucket, the start
screen's daily list and the session lists' flag). Approved 2026-12-05. It builds on [D105](session-files.md) (opening a session's files, sharing
files into a session).

## Why

The phone apps are adding viewers: Markdown, CSV and XLSX, Mermaid, PDF.
Telchar's own UI should show the same things. The maintainer wants it done
"the way Claude does it" (2026-12-05):

- the model makes an artifact on purpose, through a tool;
- each session has one bucket of everything it produced;
- the transcript shows a card where each artifact was made;
- every client reads one record format.

**Does this force every model into a format?** No. The format is between
Telchar and its clients, and Telchar writes it. The model only makes an
ordinary tool call, which Telchar checks against the tool's schema as for
every tool; a malformed call gets a tool error, and the model tries again.

- **API providers:** every provider Telchar supports already works through
  tool calling.
- **Claude Code's own tools (D96):** the tool is offered through Telchar's
  in-process MCP server, beside its other tools that Claude Code has no
  counterpart for.
- **Models that never use the tool:** the renderable files they write still
  land in the bucket on their own.

## What was decided (2026-12-05)

The maintainer's answers:

1. **A dedicated `artifact` tool,** as Claude has: an id, a type, a title and
   the content. Calling it again with the same id makes a new version.
2. **One bucket per session,** holding:
   - artifacts made with the tool;
   - renderable files the session wrote;
   - files shared from the phone (D105).

   Each item is tagged with its source. It replaces D105's list of
   touched files.
3. **How long it's kept:** sessions can be resumed indefinitely, so the
   bucket is kept until 30 days after the user last used the session, and
   any use resets the clock. Shared files follow the same rule, instead of
   30 days from sharing.
4. **HTML and SVG are rendered in a sandbox,** as Claude does: a web view
   with no network, no storage and no way to reach the app. Scripts may run,
   but can't reach anything.

## The `artifact` tool

```json
{"id": "a_q3x9", "type": "markdown", "title": "Release notes", "content": "# 1.0…"}
```

- **`type`:** one of `markdown`, `code` (with `language`), `mermaid`,
  `svg`, `html`, `csv`, `tsv`, `json`, `text`.
- **`id`:** leave it out to make a new artifact; Telchar returns one
  (`a_` and eight letters or digits). Give an existing one to make a new
  version: the type must stay the same, and the title may change.
- **`name`:** optional, a file name for saving it (`notes.md`). Without
  it, one is made from the title and type.
- **The answer** the model gets: `{"id", "version", "bytes"}`.
- **Limits:** 2 MiB a version, 100 versions an artifact, 200 artifacts a
  session. Past one, the call is a tool error saying which.
- **It writes nothing in the project,** only into the session's bucket. So
  it's allowed in a read-only run (D97), where a reviewer can leave its
  report as an artifact. A permission rule can deny it like any tool
  (action `artifact`).
- **Offered to every agent that has tools,** on every provider, and on the
  Claude Code route through Telchar's MCP server (D96).

**What the agent is told:** when the tool is offered, its system prompt
has a short section:

- Use an artifact for substantial, standalone content the user will want
  to view, keep or reuse: a document, a report, a diagram, a table of
  data, a whole file or page.
- Keep short answers, small snippets and explanations in the reply.
- Update an artifact (same id) rather than making a new one when revising
  it.
- Mention the artifact in the reply by its title.

## The bucket

One list per session, newest first. Each item is one of three sources:

| `source` | What | Versions |
|---|---|---|
| `tool` | Made with `artifact` | Every version kept, readable by number. |
| `file` | A renderable file the session's tools wrote: Telchar's write, edit and patch, and Claude Code's Write, Edit and NotebookEdit (D96) | The file as it is now, read when opened; each write updates `updated`. |
| `shared` | A file shared from the phone (D105) | One. |

**Renderable** means the types the viewers draw:

- `.md`/`.markdown`, `.csv`, `.tsv`, `.xlsx`, `.pdf`;
- `.mmd`/`.mermaid`, `.svg`, `.html`, `.json`, `.txt`;
- images.

A file the session only read isn't an item. The phone can still open it
through D105's `/files/open`, with D105's rules.

### The record

As stored and as sent (content is never inline in the record):

```json
{
  "id": "a_q3x9",
  "source": "tool",
  "type": "markdown",
  "mime": "text/markdown; charset=utf-8",
  "language": null,
  "title": "Release notes",
  "name": "release-notes.md",
  "size": 18234,
  "version": 3,
  "versions": 3,
  "path": null,
  "created": 1764946800000,
  "updated": 1764947400000,
  "seq": 812,
  "call": "toolu_…",
  "expires_at": 1767539400000,
  "first": false,
  "saved": []
}
```

- **`seq` and `call`:** the history message and tool call that made the
  item, or for a `file` the last write and its call. Transcripts place
  the card there. A `shared` item has the `seq` of the message that named
  it, or `null` until one does.
- **`path`:** the file's absolute path, for `file` and `shared` items.
- **`type` for a `file` or `shared` item** comes from its name, as in
  D105's types; images are `image`.
- **`expires_at`:** when the bucket goes if the session isn't used again.
  It's the same for every item in a session. A `file` item has `null`:
  its file is the user's and never goes.
- **`first`:** true on the session's first item, for the one-time note.
- **`saved`:** the copies made with save, as `{path, version, at}`.

## Events

The live stream and the history carry `artifact`:

```
event: artifact
data: {"action": "created" | "updated" | "removed", "artifact": {…record…}}
```

- `created` when an item first appears, and `updated` for a new version or
  a write to a file item.
- `removed` when the bucket expires or a file item's file is deleted. The
  record stays readable in history, marked gone.
  - **As built (stage 1):** every item goes through one path that marks
    it gone and notes whether the stream was told. A file Telchar's write
    tools deleted is told right after the call. The session checks its
    bucket at the end of each turn and tells its sink what went (a file
    the shell deleted, a file swapped for a link). The gateway, noticing
    an item gone while answering a phone, tells the stream of the session
    if a process holds it. What went while nobody held the session (an
    expired bucket, say) is told when it's next open: at its next phone
    request or the end of its next turn. Each `removed` comes once.
- It comes right after the tool call's result, so a client puts the card
  at `call`.
- A full snapshot carries the bucket (`artifacts`), and low-detail streams
  (D63) still carry these events, since they're small.

## Routes

All under `/v1/sessions/{id}`, for a device with a grant on the session:

- `GET /artifacts` lists the bucket, newest first, as records.
- `GET /artifacts/{aid}` returns the record, plus `history`, the list of
  versions (`version`, `size`, `created`), for a `tool` item.
- `HEAD` and `GET /artifacts/{aid}/content[?version=N]` return the bytes:
  the latest version, or the one asked for.
  - The rules are D105's `/files/open` rules, which hold for every item:
    100 MiB at most, and over 10 MiB `confirmed=1` with the exact-size
    `warning`; ranges, `etag` and a reset only after a 60-second stall;
    `detail=low` refused 409 `low_data`; the type from the name with
    `nosniff`.
  - A `file` item whose file is now secret, protected or gone gets D105's
    refusals.
  - **As built (stage 1):** a `file` item is indexed at its folder's real
    path, and opened (served or saved) only while it's still a regular
    file there, never a link and never through one (`O_NOFOLLOW`, the
    same file checked after opening, the real path checked again). A file
    swapped for a link, or under a folder swapped for a link, is gone.

D105's `GET /files` list is replaced by `/artifacts`; `/files/open` stays.
The feature flag is `artifacts`.

## HTML and SVG, in a sandbox

Their content is served with its real type (`text/html`, `image/svg+xml`)
and this header:

```
content-security-policy: sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:
```

The apps draw them in a web view with:

- no network;
- no storage or cookies;
- no navigation or pop-ups;
- no bridge to the app.

Scripts may run but can reach nothing. A Mermaid artifact is drawn the same
way, with mermaid.js bundled in the app. Telchar's terminal UI shows HTML,
SVG and Mermaid as source and offers to open them in the browser from a
file, never served.

## How long it's kept

- **The bucket** (tool artifacts and their versions, shared files) is kept
  until 30 days after the user last used the session. Use means:
  - sending it a prompt (in the terminal, on the phone, or from a
    foreground session on the bus);
  - opening it;
  - opening an item or a file;
  - sharing a file into it.

  An automation's own turns don't count. Each use moves `expires_at` 30
  days on.
- **Deleting the session** deletes its bucket.
- **A `file` item's file** is the user's, in their project: Telchar never
  deletes it. Only the bucket's entry for it goes.
- **Storage:** tool artifacts' versions are files in `sessions/<id>/artifacts/<aid>/` in Telchar's data folder (owner-only), with an index in the session's database. Shared files stay in `sessions/<id>/shared/` (D105). The same protection applies as for shared files: that session's agent may read its own bucket, and other sessions' agents can't.
- **Housekeeping** checks at start and once a day.

## Making expiry clear, and saving

The maintainer (2026-12-05): the expiry must be clear to the user, so they
can save explicitly anything they don't want to lose. Since any use of a
session resets its clock, a bucket only expires in a session the user has
stopped using. So the warning has to reach them where they find sessions,
not only inside the session.

**Always shown:**

- **Every item says when it goes:** each card in the transcript, each row
  of `/artifacts` and `/shared`, and each record (`expires_at`) the phone
  shows, as "kept until 4 January (30 days after this session was last
  used)".
- **The first item in a session** (the first artifact, written file or
  shared file) adds a one-time note under its card: "Artifacts are kept
  until 30 days after you last use this session. Save one to keep it for
  good: /artifacts save." The phone shows the same note from the record's
  `first` flag.

**Warned ahead:**

- **Session lists flag a bucket that expires within 7 days.** That covers
  the terminal's session picker, `telchar sessions` and the phone's session
  list, which get `bucket: {items, expires_at, unsaved}` on each session
  that has one. A flagged session reads "3 artifacts expire on 4 January".
- **Once a day,** Telchar's start screen in the terminal lists sessions
  whose unsaved items expire within 7 days, with the command to open each.
- **On the phone,** the app may notify from the session list's `bucket`
  fields; the machine sends nothing unasked.

**Saving, explicitly:**

- **A saved copy never expires:** it's an ordinary file outside the
  bucket.
- **In the terminal:** `/artifacts save ID [PATH]` (and `/shared save`)
  copies an item into the project, as `artifacts/NAME` by default, or to
  `PATH`. It never overwrites a file without asking.
- **From the phone:**
  - **"Save to Mac":** `POST /v1/sessions/{id}/artifacts/{aid}/save`,
    with `{"version": N?, "path": "…"?}`, copies the item into the
    session's folder, as `artifacts/NAME` by default. A `path`, if given,
    must be inside the session's folder, never over an existing file
    (409 `exists`), and not a protected or secret path. 200 `{"path"}`.
  - **"Save to phone":** downloads it through `/content`.
- **Each save is recorded on the item** (`saved: [{path, version, at}]`),
  and items with a saved copy don't count as `unsaved`. So the user can see
  what's safe, and the warnings only name what isn't.
- **A `file` item is already a file in the project,** so it's never
  `unsaved`, and the warnings leave it out. Only tool artifacts and shared
  files can evaporate.
- **Saving is a use of the session,** so it resets the clock too.

## In Telchar's own UI

- **The transcript** shows a card where each item was made: its title,
  type, size and version.
- **`/artifacts`** lists the bucket.
  - Opening an item shows Markdown, CSV and text in a scrollable view,
    and code highlighted.
  - Other types open in the Mac's (or Linux's) viewer from a file.
  - `/artifacts save ID [PATH]` copies one into the project.
- **`/shared`** (D105) shows the bucket's `shared` items.
- **As built (stage 2):**
  - **Cards.** A card reads `◆ TITLE  TYPE · vN · SIZE · ID` (the version
    only for a tool artifact), then when it goes; a `file` item says it
    never expires. The id is on the card so `/artifacts save ID` can name
    it. One card an item, where it was made last: a new version (or a new
    write to a file item) moves it there, as a transcript rebuilt from
    history shows it, since a record carries only its latest `seq` and
    `call`. A `removed` item keeps its card, marked gone (the record stays
    readable in history), and the one-time note goes with it.
  - **Rebuilt from history,** cards come from the bucket's whole history,
    gone items included: after the call that made each (`call`), else
    after the message that named it (`seq`, a shared file), else at the
    end. A subagent's items are at the end of its root session's
    transcript (their calls are in the subagent's own history); a
    subagent's session shows only its own.
  - **`/artifacts`** opens a picker of the live items (each row with its
    facts and "kept until"); `/artifacts list` writes the same list in the
    transcript, and `/artifacts open ID` opens one directly. The viewer
    reads at most 4 MiB of an item and says when it left the rest out.
  - **HTML, SVG and Mermaid** open with the system's opener (`open`,
    `xdg-open`), so in the browser for HTML and SVG; a Mermaid file opens
    in whatever the system has for it (no diagram is drawn in the
    terminal). PDFs, spreadsheets and images open the same way.
    - **Only a copy is opened,** made when it's opened (`o`, or opening a
      PDF, spreadsheet or image), never when the item is shown: in a new
      owner-only folder in `sessions/.viewer/<session>/`, inside the
      buckets' folder, which no agent may write or read (the protected and
      private entries, the sandbox's whole folder, the D96 hook). A
      written file is copied only while it's still the file indexed.
    - **Its name** is the item's name reduced to letters, digits, spaces,
      `-` and `_`, with an extension fixed by the item: a tool artifact's
      from its type (`html`, `svg`, `mmd`, `csv`, `tsv`), never from the
      model's `name`; a file's own only when it's one of `html`, `htm`,
      `svg`, `mmd`, `pdf`, `xlsx`, `csv`, `tsv`, `png`, `jpg`, `jpeg`,
      `gif`, `webp`, `heic`. Anything else is never handed to the opener
      (no `o`).
    - **Checked right before the launch:** each folder on the way a real
      folder, the copy a regular file, never a link; a changed copy is
      deleted and nothing is opened.
    - **Deleted** a minute after the launch (the viewer may still be
      reading it), by housekeeping after a day, and with the session's
      bucket when it expires or the session is deleted.
  - **`/artifacts save ID [PATH]`** saves the latest version into the
    project: `PATH` from the session's folder (`~/` from home), checked
    to be inside the project with stage 1's `save_target`. A file in the
    way asks Keep or Replace, as `/shared save` does ("never overwrites a
    file without asking"). Replace opens the destination's folder once
    (never through a link), checks it's inside the project as opened,
    writes the copy there under a short name (`.telchar-save-…`) and
    renames it over the file in that same open folder, so a folder
    swapped meanwhile changes nothing; a link there is replaced, never
    followed, and a folder there is never replaced. The phone's route still never replaces (409 `exists`). The
    phone's protected and secret path checks aren't applied: the person
    at the terminal chose the path.
  - **`/shared`** lists the bucket's `shared` items, each with its id and
    "kept until"; `/shared save` takes a name (as in D105) or an id,
    keeps D105's destinations, and records the copy on the item, so it no
    longer counts as unsaved.
  - **Session lists:** `/sessions` and the open menu add the flag (`3
    artifacts expire on 4 January`) to a flagged session's row.
  - **The daily list** shows on the start screen (a new session, nothing
    in the transcript yet), at most once a local day: the day is noted in
    `artifacts-warned` in the data folder only when it lists a session.
    Archived sessions aren't listed. Each row is the session's title, the
    flag and `telchar -s ID`.

## Low data mode

The app remembers its low data mode (D105). While it's on, it shows cards
from the records and events, which are small, and downloads nothing. The
machine refuses `detail=low` content requests, as in D105.

## Stability

These are additions to the remote protocol and a new tool, allowed in a
minor version under [D104](../decisions/d104.md). Once released, they
change only in a major version.

## Tests

- **The tool:** each type; new and versioned ids; a type change refused;
  the limits; read-only allowed; a deny rule; and the tool offered on every
  provider, including over MCP on the Claude Code route.
- **The system prompt section,** present only when the tool is offered.
- **File items:** each renderable extension written by each write tool,
  including Claude Code's hosted Write and Edit; a read-only file isn't an
  item; a deleted file is `removed`.
- **Shared items,** and their `seq` once a message names them.
- **Records:** every field, `seq` and `call` placement, and `expires_at`.
- **Events:** created, updated and removed, live and in history; the
  snapshot's `artifacts`; low-detail streams carrying them.
- **Routes:** the list, a record with its history, content by version, and
  every D105 rule again (cap, confirm, ranges, low data, nosniff); another
  session's bucket is 404.
- **The sandbox header** on HTML and SVG.
- **Retention:**
  - each kind of use moves `expires_at`;
  - an automation's turn doesn't;
  - expiry deletes tool artifacts and shared files but never a `file`
    item's file;
  - deleting the session deletes the bucket.
- **Protection:** another session's agent is refused this session's bucket
  by every route.
- **The UI:** cards, `/artifacts`, open and save.
- **Expiry shown:**
  - "kept until" on cards, lists and records;
  - the first item's one-time note;
  - session lists flag buckets within 7 days and count only unsaved items;
  - the daily start-screen list.
- **Save:**
  - `/artifacts save` and the save route;
  - never overwriting (409 `exists`), and inside the session's folder only;
  - protected and secret paths refused;
  - `saved` recorded;
  - a saved item no longer `unsaved`;
  - a saved copy surviving the bucket's expiry;
  - saving resetting the clock.

## Building it

After D105. In two pull requests:

1. The tool, the bucket, the store, the records, the events and the routes.
2. Telchar's UI: cards, `/artifacts` and `/shared`.

The app team gets the final record and route shape when the first merges.
