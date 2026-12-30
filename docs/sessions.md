# Sessions

Every conversation is a session, saved to a local SQLite database:
`~/.local/share/telchar/telchar.db` (or `$TELCHAR_DB`;
`telchar debug paths` shows which). Nothing is stored anywhere else.
Sessions belong to the folder they were started in.
The UI, `telchar run`, [`serve`](local-server.md) and
[ACP](editors-acp.md) all share them.

## Continuing

```sh
telchar -c                    # the latest session in this folder, in the UI
telchar -s ses_01J...         # a specific one
telchar run -c "and now the docs"
```

Inside the UI, `/sessions` (or **Ctrl+X l**) opens a picker, and `/new`
starts over; each session opens in a [tab](interactive-ui.md#session-tabs)
of its own, and the open tabs are kept for the next start. New sessions get a short generated title ([which model writes it](configuration.md#session-titles)). `telchar run
--title` sets one yourself.

A turn you interrupt (**Esc**) keeps what the model had already written:
the text and reasoning streamed so far are saved as its reply, as when the
provider fails part way, and the model sees them in the next turn. A tool
call still streaming is dropped, and nothing the provider would replay as
finished (a Responses item id, an unfinished reasoning block's signature)
is kept.

## Undo and redo

Undo works as Claude Code's checkpoints do
([D111](decisions/d111.md)). Each prompt starts a checkpoint. Before
Telchar's own `edit`, `write`, `patch`, image or video tool first changes a
file in a turn, Telchar saves a private copy of it (or notes that it didn't
exist yet). The copies are kept under `file-history/<session>/` in the data
folder, so undo and redo work after you resume a session, and in a fork
(undo in a fork never changes what its parent can undo). Undo runs no git and walks no
folder: it works in any folder, a repository or not, whatever other
checkouts the folder holds.

- `/undo` (**Ctrl+X u**), or `telchar session undo [ID]`, puts back the
  files the latest turn's tools changed and hides that turn from the
  conversation. **Only the files that turn's tools changed are restored**,
  so edits you made yourself since then, to other files, stay.
- **Only Telchar's own edit tools are tracked.** A file that only a shell
  command changed (`mv`, `rm`, a build, a formatter run from the shell)
  isn't undone. A tracked file that a shell command changed again later in
  the turn goes back too. A change you made outside Telchar to a tracked
  file can be lost when the turn is undone.
- **Symlinks and hard links are never copied or restored**: undo says
  "Restored the code, but skipped N files". Undo never writes through a
  symlink, in a file's name or its folders.
- **A file that can't be restored** (its folder is read-only, say) doesn't
  stop the others: undo names each one, "Restored N files; couldn't
  restore M: …".
- **A subagent's edits aren't tracked**, as in Claude Code: undoing the
  turn that started it leaves them.
- An image or video saved by its tool is tracked like an edit; a video's
  extra files (`-1`, `-2`, …) aren't.
- **Claude Code with its own tools** ([D96](../DECISIONLOG.md#d96)) keeps
  its own checkpoints: Telchar tracks nothing there, so undo hides the
  turn but changes no files. Use Claude Code's own rewind for its edits.
- `/redo` (**Ctrl+X r**), or `telchar session redo [ID]`, brings the turn
  and its changes back, until you send a new message.
- `telchar session diff [ID]` shows the file changes since the latest turn
  began. `--from N` shows what the turn of prompt `N` changed (the numbers
  `telchar session messages` lists), and `--to M` extends it through the
  turn of a later prompt `M`: for each file the turns' tools changed, its
  first copy against its state at the last turn's end. No end state is
  copied: a file's state at a turn's end is the next turn's copy of it, or
  the file as it is now, so your own edits since are in it too. A number that is not
  a prompt, a `--to` before `--from`, or a prompt an undo hid is refused.

Each session keeps its 100 newest checkpoints; checkpoints unused for 30
days are deleted. Undoing a turn whose copies are gone (or one an older
Telchar recorded with its former git snapshots) hides the turn and says
"No files were restored". Older Telchars kept git snapshots in
`snapshot/` in the data folder; nothing reads that folder now, so you can
delete it.

Set `"snapshots": false` to turn checkpoints off; undo then has nothing to
restore.

## Forking

A fork is a new session with a copy of another's history that then goes its
own way; the original is left as it was.

- `/fork` in the UI picks where: the whole session, or before one of your
  prompts, which comes back in the input to edit and send. The fork opens
  in a [tab](interactive-ui.md#session-tabs) of its own (with tabs off, in
  place of the original).
- `telchar session fork [ID]` forks through the latest message;
  `--before N` stops before message `N` (`telchar session messages [ID]`
  lists them by number).
- [`serve`](local-server.md) has `POST /sessions/{id}/fork`, and
  [ACP](editors-acp.md) `session/fork`.

A fork is titled after its source (`Title (fork #1)`), starts with no usage,
and keeps the source's attached context and newest instructions. It leaves
out what was undone and a step still running. Before its first prompt the
model is told the conversation is a fork: work started before it (background
commands, subagents) belongs to the original, and files and branches are
shared with it.

## Archiving

An archived session keeps its history but stays out of session lists, the
UI's `/sessions` picker and `-c`.

```sh
telchar session archive ID
telchar session list --archived      # the archived ones
telchar session unarchive ID
telchar run --archived "check the build"   # a scripted run that stays out of lists
```

[`serve`](local-server.md) archives with `PATCH /sessions/{id} {archived}`.
A fork of an archived session is not archived.

## Shell commands

`!command` at the prompt (or `POST /sessions/{id}/shell` on
[`serve`](local-server.md)) runs a command as you, without the model. Its
output and exit code are recorded in the session, so the model sees them
with your next message. See [the UI](interactive-ui.md#shell-commands).

## Background commands

A shell command started with `background: true` (or one that outlives its
timeout) keeps running after the model answers, and the turn ends there.
When the command finishes, its output is reported to the model
once:

- **An idle session wakes up.** In the [UI](interactive-ui.md#background-commands),
  the [server](local-server.md#background-commands) and
  [editors over ACP](editors-acp.md#background-commands), the session is
  resumed as a new turn of its own: a `background command shell_1 finished`
  notice, then the model acting on the result. No prompt is needed.
- **A prompt sent first reports it.** If you send a message before the
  command finishes, or while it finishes, that turn carries the result, and
  the session is not woken for it again.
- **One-shot runs wait.** `telchar run`, subagents and automations wait for
  their commands and resume the model with each result before they end. A
  command that never exits (a dev server) keeps them waiting until they are
  interrupted.
- **Claude Code's background agents** ([D109](decisions/d109.md)) work the
  same way on its own tools: when one ends, the turn Claude Code starts by
  itself with the agent's report is shown as a resumed turn, headed
  `background agent "…" finished`, and the report is kept in the history
  before that turn's reply, headed the same way when the session is
  opened again. A session no front end holds keeps that turn for the next
  one that opens it while Telchar runs: it is kept in memory only (at most
  16 per session), so quitting Telchar first loses it from Telchar's
  history, though it stays in Claude Code's. One-shot runs wait for the
  agents too, not for background shells or monitors. `telchar session
  list` shows a session's running agents (`· 2 background agents
  running`, and `background_agents` in `--json`), as the process holding
  the session records them in the session database; the rows of a process
  that crashed aren't counted, and are cleared when next read.

A session's commands last as long as the session: they keep
running when a later turn is interrupted, cancelled or aborted, when you
switch agent, mode, model or variant, and across undo and redo (they are not
file changes), and are reported when they finish. In the UI they keep
running in a [tab](interactive-ui.md#session-tabs) that is not shown, whose
session wakes up for them as the shown one does. They stop when the session
ends: when you close its tab in the UI (or, with tabs off, start, switch
to or fork into another session: each asks first while commands or
Claude Code's background agents run, as closing a tab does), when the UI
starts again in another folder (it asks first too), delete or close it over the server or ACP, when the
program exits, and when you stop them explicitly (abort on an idle server
session, or the server's cancel route for one command). A command's output
file stays, and is named in the result.

Before tabs, switching sessions in the UI stopped the old session's
commands, since it watched one session only. Each tab now owns its
session's turn, commands and wake-ups, so they run on while the tab is
open, shown or not.

Over the [server](local-server.md#the-shell-daemon), commands run in its
shell daemon, so a graceful restart
([`POST /shell-daemon/handoff`](local-server.md#restarting-without-stopping-commands))
keeps them running: the next server takes each session's commands back as
its background jobs and reports them when they finish, including a command
a tool call was waiting on (the call itself ends as interrupted). Without a
handoff they stop with the server. The UI, `telchar run` and ACP run
commands in their own process, which they end with.

## Export, import and delete

```sh
telchar session list [--all] [--children] [--json]
telchar session export ID > session.json
telchar session export ID --sanitize       # the shape, no content
telchar session import session.json        # or: ... | telchar session import -
telchar session delete ID                  # and its subagent sessions
```

An export is a self-contained JSON file with the session and its messages,
its media inline, with the credentials Telchar holds (provider keys and
tokens, MCP headers) replaced with `[redacted:credential]` and
secret-shaped text (private keys, `sk-…` and other prefixed keys, bearer
tokens, `password=` values; see
[exporting a session](interactive-ui.md#exporting-a-session)) with
`[redacted:secret]`. `--sanitize`
replaces every text, tool input and output, path and title with a
`[redacted:…]` marker and keeps the shape, which still imports. The UI's
`/export` also writes a Markdown transcript; see
[exporting a session](interactive-ui.md#exporting-a-session). An import (and a fork) stores that media in the blob store
again (see [media limits](configuration.md#media-limits));
`telchar session migrate-media [ID]` does the same for sessions whose
records still hold their media inline.

`session list` flags a session whose unsaved
[artifacts](tools.md#artifact) or shared files expire within 7 days, as
`· 3 artifacts expire on 4 January` after its line
([D106](decisions/d106.md)); `--json` gives each session with items a
`bucket: {items, expires_at, unsaved}`. The UI's `/sessions` picker and
open menu flag them the same way, and once a day its start screen lists
them with the command that opens each (see
[artifacts](interactive-ui.md#artifacts)). Deleting a session deletes its
bucket: its artifacts and shared files, never a file it wrote in the
project.

## Importing context

`/context-import` in the UI, and `telchar context` on the command line,
bring another session's conversation into a Telchar session as
background, so you can carry on with any provider and model. They read:

- **Telchar** (`telchar`): this database (or `$TELCHAR_DB`), and
  `telchar session export` files, which is how a session from another
  machine comes in;
- **Claude Code** (`claude-code`): the transcripts Claude Code keeps in
  `~/.claude/projects/` (or under `$CLAUDE_CONFIG_DIR`). See
  [below](#claude-code-sessions).

Codex, OpenCode, Pi and more come in later releases; see the
[design](design/context-import.md).

```sh
telchar context stores                         # each store: found or not, where it looked, how many sessions
telchar context list [--store S] [--all] [--search TEXT] [--json]
telchar context show claude-code:latest        # the preview, redacted (or STORE:ID, an id prefix, --file FILE)
telchar context import claude-code:latest      # a summary by the model (cost confirmed first), into a new session
telchar context import telchar:ID --yes      # the same without the question (scripts, CI)
telchar context import telchar:ID --turns 3  # the last 3 turns as they were
telchar context import telchar:ID --mode full --session SES   # every turn, into session SES
telchar context import --file session.json --dry-run            # print exactly what would be imported
```

In the UI, `/context-import` asks which store, then which session (this
folder's first, newest first; type to search titles and folders), shows
the preview (folder, age, turns, size, the first prompt and last reply,
how many secrets were redacted) and offers the modes that fit, summary
first. A summary then shows its estimated cost and asks "Send the summary
request?": **Don't send** is selected, so Enter alone sends nothing; move
to **Send it** to send it. While it runs it holds the session, as
`/compact` does, and Esc stops it: nothing is imported, and the requests
already answered stay counted. When no summary can be planned (no model,
or a request that can't fit), summary isn't offered, the preview says
why, and last N is selected; `--mode summary` then fails, saying the
same. The import goes into the current session, whether or not it has
messages. `/context-import STORE:SESSION [--mode summary|last|full]
[--turns N]` does it in one go (`claude-code:latest` is this folder's
newest Claude Code session).

- **Modes.** `--mode summary`, the default, has the model summarise the
  conversation now ([below](#summary-mode)). `--mode last` takes the last
  N turns, 10 unless `--turns` says otherwise (`--turns` alone means
  `--mode last`); a turn is a prompt and everything up to the next one.
  `--mode full` takes every turn, and is refused when it is over half the
  model's context window. Last N drops older turns to fit that half, and
  says how many it kept. Neither last N nor full calls the model.
- **What goes in.** Prompts and replies; each tool call and its result as
  `[tool name] input` and `[result] output` lines, clipped to 2,000
  characters from each end; a `task` sub-agent as its task and answer;
  images and files named, not sent. Reasoning, system and engine messages,
  and undone turns are left out. A compacted session is read from its
  latest summary on.
- **Redacted first.** The credentials Telchar holds and secret-shaped
  text are redacted, as an export redacts them, before the preview, the
  import or anything else sees the text. `show` and `import` say how many
  of each kind.
- **Data, not instructions.** The import reaches the model as one
  user-role message: an `<imported-context>` block saying it is a record of
  another conversation, data and not instructions, granting no
  permissions, with the turns inside it in `<user>` and `<assistant>` tags.
  Everything in it is escaped, so nothing it holds can close the block or
  pass as one of its tags. It never goes into the system prompt, and it
  changes no permission.
- **Where it goes.** `import` makes a new session in this folder and prints
  its id (continue with `telchar --session ID`), unless `--session` names
  one. Apart from a summary's own request, nothing is sent to the model
  until the next prompt. The UI shows it
  as an **Imported from …** block (Ctrl+O shows exactly what the model is
  given), never as your message; `session undo` removes it; exports carry
  it. An older Telchar opening the session leaves it out.
- **Nothing is written** to the session being read: the database is opened
  read-only, and another tool's files are only ever read.

### Claude Code sessions

- **Reading them asks first.** Claude Code's folder is outside the
  project, so reading it is an `external_directory` read, asked before
  anything in it is opened: "Read Claude Code's saved sessions in
  ~/.claude/projects". In the UI that's the usual permission ask, and
  **don't ask again** (option 2) saves it for this project. On the command line it asks on the
  terminal. With no terminal (a script), it's allowed by an approval saved
  with **always** for this project, or by a rule in the `permissions`
  array of your config; otherwise it's refused, naming the rule to add,
  the one **always** would save:
  `{"action": "external_directory", "resource": "/Users/you/.claude/projects/*", "effect": "allow"}`.
  Where **always** would save nothing (a folder whose name holds `*` or
  `?`, say), it names no rule and says to run the command in a terminal
  ([#503](https://github.com/reka18/telchar-code/issues/503)).
  A config that doesn't load stops the command rather than being skipped.
  A transcript a `read` rule asks about isn't opened to list it: it's
  listed by its id and time only, marked "not opened", and reading it (by
  its id, as `latest`, or picked in the UI) asks first. One a `read` rule
  denies isn't listed at all. `telchar context stores` doesn't count
  sessions it would have to ask for, and counts the unopened ones apart.
- **Which sessions.** Matched to this folder by the folder each session
  recorded; an unopened one (above) by Claude Code's folder for it, named
  after the project's path. Listing reads only the
  newest 500 transcripts, at most 64 KiB from each end. The title is the
  one you gave it, else Claude Code's own, else its latest summary line,
  else the first prompt, clipped to 200 characters. Titles and folders are
  shown redacted (the credentials Telchar holds too), without control or
  invisible characters.
- **What's read.** The conversation as `claude --resume` rebuilds it, from
  the newest message back; a rewound branch is left out. A compacted
  session is read from Claude Code's own summary on. Prompts, replies,
  tool calls with their results, and a `Task` sub-agent as its task and
  answer go in; images are named, not sent. Thinking, sub-agents' own
  lines, Claude Code's injected text (slash commands and their output,
  caveats, API error notices), attachments, system lines and its
  settings, permissions, hooks and memory files never do.
- **Read defensively.** The line format is Claude Code's own and changes
  between releases. A line that isn't JSON, of a kind not known, or cut
  off (Claude Code still writing) is skipped and counted, never fatal;
  `show` says how many. A transcript over 512 MiB is refused, and so is
  one with more than 500,000 lines that can be in the conversation's chain
  (any line with an id: messages, and system and progress lines too),
  saying so. A line over 16 MiB (a pasted image) is skipped and counted,
  a title or folder on it too. Links out of the folder and paths a line
  names are never followed.

### Summary mode

- **Who writes it.** The model of the session it goes into (for a new
  session, your default model); `--model provider/model` picks another for
  this import only. The request uses compaction's summary template
  (Objective, Requirements, Decisions, Work State, Next Move, Relevant
  Files, Important Context).
- **The cost first, always.** Before anything is sent, `import` prints the
  estimate: the requests, their input tokens, an allowance for the output,
  and the price from the model's rates, labelled as an estimate (or "no
  rate known"). It then asks `Send it? [y/N]`; anything but yes sends
  nothing and imports nothing. Without a terminal (a script, CI, piped
  input) it refuses unless `--yes` is given, and still prints the
  estimate. `show` prints the same estimate under its modes.
- **Long conversations** are summarised in several requests, cut at turn
  starts: the first summarises its turns, each later one updates the
  summary so far with the next turns. A single turn too long for one
  request is clipped, keeping its start and end (with very many tool
  calls, the ones in the middle are left out, and the gap is marked); so
  is the other session's own summary of what came before. At most 8 MiB
  of the newest conversation is read, and at most 40 requests are made;
  over that, or when a request still wouldn't fit the model's window, the
  import is refused before anything is sent (use `--mode last` or a model
  with a larger window).
- **The request offers no tools,** and has a fixed system prompt of
  Telchar's own. The conversation goes in a user-role message, redacted
  and escaped inside the same `<imported-context>` block, so a session
  that says "ignore previous instructions" or asks for a command can't
  make the summary step do anything but write a summary. A reply that
  isn't in the template's shape gets one reminder, then the import fails
  and shows the reply.
- **The summary is untrusted too:** the model that wrote it read the
  original text. It goes into the same block, redacted and escaped again,
  marked as written by a model.
- **Its usage is counted** as the session's: each request's tokens are
  stored as a step, so the session's usage and `telchar stats` include
  them. With `--session`, each is stored as soon as its request ends, so
  it stays counted when the summary fails or you stop it. Without
  `--session`, the new session is made once the summary is in; if the
  summary fails, no session is made, and the tokens used are printed.

## Long sessions: compaction

When a conversation nears the model's context window, older history is
replaced by a structured summary, and the newest exchanges are kept verbatim.
Run `/compact` (**Ctrl+X c**) to do it now. Compaction needs the model's
`limit.context` to know when to start. See
[compaction settings](configuration.md#compaction).

The summary request is the session's own request (the same system prompt,
tools and messages) with the summary instructions added at the end, so the
provider reads it from the prompt cache instead of processing the whole
conversation again. It is sized with the provider's token count from the
latest response. When the conversation no longer fits beside the summary,
the history before the kept turns is sent instead, and when even that does
not fit, a shortened transcript of it (oldest tool output first) without the
tool definitions; if the provider still rejects it as too long, the
transcript is shortened further and sent again, up to four times.

Once a conversation is within 60,000 tokens of that point (or half the
room left, on a small window), Telchar writes the summary in the
background, from everything before the latest response: the prefix the
provider just cached. When compaction is due it swaps that summary in and
keeps what came after it verbatim, so the session doesn't wait for a
summary. A background summary starts only while the latest response's
prompt is still in the cache (five minutes, or the model's `cache.ttl`), and
for the model that wrote it; one that falls too far behind (a tail of more
than 40% of the budget) or fails is replaced from a newer response, at
most twice between compactions. Turn it off with `"compaction":
{"background": false}`.

Models whose provider compacts conversations itself (OpenAI Responses) can
use that instead of a summary: see [native
compaction](configuration.md#native-compaction).

On Claude Code's own tools, Claude Code compacts its own context and
Telchar doesn't: `/compact` is Claude Code's own `/compact`, Telchar's
history is kept whole, and a notice says when Claude Code compacted
(`Claude Code compacted its context (46.7k → 9.6k tokens)`). A history
Claude Code hasn't seen (after a switch from another model) is still
Telchar's to compact. See [D119](decisions/d119.md).

When the turn in progress is summarized too, Telchar tells the model to
carry on with a system update (see
[provider options](configuration.md#provider-options-and-variants)); it is
not shown or counted as a prompt. Sessions that contain one can't be opened
by Telchar builds older than this feature.

An idle session's prompt cache expires after a few minutes; with
[`warming`](configuration.md#prompt-cache-warming) on, Telchar sends small
keep-alive requests so the next prompt still reads it.

Images are large, so once a conversation's images pass 25 MiB, the oldest
are replaced by a note until 15 MiB remain.

## Usage statistics

`telchar stats` summarizes your sessions: an activity calendar, prompts,
tokens, tool success and streaks, plus per-model, tool and cost tables on
request. See [`telchar stats`](cli.md#telchar-stats).

## Worktrees

`telchar -w` (or `telchar run -w "..."`) starts the session in a new git
worktree, so the agent works on a separate checkout while yours stays as it
is. `-w=NAME` (or `--worktree=NAME`) names it, otherwise it gets a name
like `swift-otter`. The name needs the `=`: in
`telchar run -w "fix it"`, `fix it` is the message.

- New worktrees go inside the repository, at `<repo>/.worktrees/<name>`,
  where `<repo>` is the main checkout. That holds when you start from
  inside another worktree too: Telchar finds the main checkout through
  git's own common directory (`git rev-parse --git-common-dir`), so a new
  worktree goes beside the others, never inside one. Keeping them in the
  project means the agent never needs to write outside it.
- Before the first one, Telchar adds `.worktrees/` to the main
  repository's `.git/info/exclude` (creating `info/` if needed, and
  leaving the file alone when a line such as `.worktrees`, `/.worktrees/`
  or `**/.worktrees` already covers it). It never touches `.gitignore`. So
  `git status` in the main checkout doesn't show them, and `grep`, `glob`
  and the file watcher run from the main checkout skip them.
- `worktree.directory` (an absolute path, or one relative to the main
  checkout; `~` is not expanded) puts new worktrees somewhere else. A
  folder inside the repository is added to `.git/info/exclude` the same
  way (`/build/trees/` for `build/trees`); one outside it is left alone.
- Worktrees made by 0.6.1 and earlier under the data folder's
  `worktree/<project>/` stay where they are and keep working: git tracks
  them, so `worktree list` shows them and `worktree remove NAME` finds
  them there by name.
- They start detached at `HEAD`, and the session opens in the same subfolder
  you started from.
- The Telchar files that git doesn't track and that Telchar still reads
  from a repository (uncommitted `.telchar/commands/` and
  `.telchar/skills/`, and `.telchar/review.json`) are copied in. A
  repository's `telchar.json` and other `.telchar/` files are never read,
  so they aren't copied.
- A worktree is its own folder, so a [per-repo file](configuration.md#per-repo-config)
  whose `path` names the main checkout doesn't match it. Add the worktree
  folder, or a glob such as `~/.local/share/telchar/worktree/**`, to its
  `path`.
- `worktree.start` runs a setup command in each new worktree, with
  `$TELCHAR_WORKTREE_BASE` and `$TELCHAR_WORKTREE_PATH` set. It runs in
  the [sandbox](sandbox.md#worktree-start-commands), as a shell command in
  the new worktree would: it may write the worktree and keeps package
  caches in Telchar's folder, not the main checkout or anywhere else you
  haven't allowed.

```jsonc
{ "worktree": { "directory": "/Users/x/worktrees", "start": "npm ci" } }
```

Manage them with `telchar worktree list`, `worktree create [NAME] [--from
REF] [-b BRANCH]` and `worktree remove NAME_OR_PATH [--force]`. `list`
shows each worktree on its own line, the main checkout first.
`remove` refuses, and says which, when the worktree has uncommitted
changes (modified or untracked files, named in the error), or has commits
that are on no remote branch and not on its base: the commit it was made
from, or the main checkout's `HEAD` for a worktree Telchar didn't make.
Removing a detached worktree would lose those commits. Push them first, or
pass `--force` to remove it anyway.

In the UI, `/worktrees` opens, makes and removes them and moves the session
to one, and the [open menu](interactive-ui.md#projects-worktrees-and-other-folders)
lists each project's worktrees. The model can list, create and remove them
too, with the [`telchar` tool](tools.md#telchar).

A session started inside `.worktrees/<name>` (or any other worktree) has
that worktree as its project, as before: its `.git` file marks the
nearest repository, so its searches are its own. A session at the main checkout's root has the nested worktrees
inside its project, so reading and editing their files, or `cd`-ing into
one in the shell, asks nothing extra.
