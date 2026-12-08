# A headless agent's repositories (D110)

Status: proposed (#234). That a request names a repository from a list
set in the agent's wizard is the maintainer's decision of 2026-12-07,
with two more about how it's used, and his answers to two of this
design's questions the same day
([What was decided](#what-was-decided-2026-12-07)). He asked that every
other answer follow how Claude Code itself behaves, so each one below
says what Claude Code does and cites its documentation
([Sources](#sources)). The rest is this design's proposal.
It extends [D101](../../DECISIONLOG.md#d101) and its design,
[headless-agents.md](headless-agents.md): only where an agent works
changes.

## Why

Before tailbus 1.0, a bridge on a second Mac (sk-work) took requests
from other machines, and each sender picked the folder the request ran
in with `options.workdir`: one of three repositories under one Work
folder. tailbus 1.0 removed options and bridges, and the bridge was
stopped.

D101 already plans its replacement: sk-work becomes a `telchar headless`
agent on Bifrost, reached through crucible, a foreground session on
tailbus. But D101 gives an agent one repository (`"repository"` in
`agent.json`), and sk-work's senders worked in three. Three agents would
mean three services, three sign-ins and three names for the senders to
know, for what is one worker.

`options.workdir` was also unsafe: any folder a sender named, checked
only for existing. A request could run in `/`, a home folder or a
repository nobody meant to share.

## What was decided (2026-12-07)

The maintainer's decisions:

1. "A request names a repository from a list of allowed repositories set
   in the agent's wizard, checked like the old workdir but safe."
2. "crucible becomes a Telchar foreground session on tailbus, as D101
   assumes."
3. "crucible does the setup on [the second Mac] after Telchar 1.0, briefed
   by [the maintainer's foreground agent]."

His answers to this design's questions:

- **Build it right after approval** ([Q10](#q10-when-to-build-it)).
- **A repository list is one trust boundary: reads aren't confined**
  ([Q12](#q12-reads-across-repositories)).
- **Parallel requests: "Do what Claude does"**, and for the rest: "Make
  sure the recommended actions align with what Claude does." So
  [Q1](#q1-subfolders) to [Q9](#q9-renaming-an-entry) and
  [Q11](#q11-telchar-run---dir) follow Claude Code where it has an
  equivalent, and say so where it has none.

So this design covers Telchar's side only. Setting up crucible and
sk-work happens later, on that machine, with a brief.

## What the user sees

### The wizard: step 3, "Where it works"

Step 3 becomes a list of repositories instead of one path. On the
screen:

```
Where it works: repositories (each request names one)

  * repo-a   ~/Work/repo-a        default
    repo-b   ~/Work/repo-b
    repo-c   ~/Work/repo-c

  Requests at once: 4

a add   d remove   * default   p requests at once   Enter next   Esc back
```

- **`a` adds one.** It asks for the path (Tab completes it, `~/` taken
  as your home), then its name, pre-filled from the folder's name
  (lowercased, other characters made `-`). The name follows the agent
  name rule: lowercase letters, digits and single dashes, starting with a
  letter, at most 48 characters, unique in this agent. It's what senders
  use, and the folder of its worktrees.
- **Checks when adding** (the same function checks again at every
  request, [Checks](#checks)): the path is refused, with the reason, when
  it isn't a git repository's top folder, is `/`, your home folder or a
  folder above it, is in the agents' folder, is already listed (also
  through a symlink), or lies inside a listed one or holds one.
- **`d` removes one.** When it has worktrees under the agent's folder,
  the wizard lists their branches, unsigned ones first, and offers:
  keep the worktrees (they stay where they are, and `telchar headless
  sign --repo PATH --worktrees DIR` still finds them), remove the clean
  ones, or don't remove the repository. It never deletes a branch: those
  are in your repository.
- **`*` makes one the default,** used when a request names none. There
  is always one while the list isn't empty: the first one added, until
  `*` moves it; removing the default makes the first left the default
  ([Q2](#q2-the-default)).
- **`p` sets how many requests run at once** (1 to 16, default 4), across
  all its repositories ([Parallel requests](#parallel-requests)).
- **An empty list** keeps today's meaning: it works in its own
  `workspace`, one request at a time.
- **A name can't be changed** once saved, as an agent's can't: its
  worktrees are filed under it. Remove it and add it again
  ([Q9](#q9-renaming-an-entry)).

Nothing is written until the review step, as now. The review screen
lists the repositories, the default, the limit, each one's worktrees
folder, and the per-repo config files that will apply to each
([Per-repository config](#per-repository-config)).

### The dashboard

- Each row shows the default repository and how many more
  (`repo-a +2`), or `workspace`, and how many requests run now
  (`2/4 running`). A listed folder that's gone or no longer passes the
  checks is shown in the row as a warning (`repo-c missing`); the agent
  still runs, and refuses requests for it.
- **`r`** opens the wizard at step 3 for that agent, then goes straight
  to the review step.
- **`u`** (remove the agent) prunes the worktrees of every listed
  repository, not only one, when the folder goes too.

### Existing agents

An agent saved with one `"repository"` keeps working unchanged:

- Reading a version 1 `agent.json`, Telchar turns `"repository"` into a
  list of one, named from its folder (`repo` if the folder's name can't
  make a name), and makes it the default. The limit is 1 until the wizard
  saves it, so it behaves as before.
- The file isn't rewritten until the wizard saves it, as version 2. An
  older Telchar then refuses it ("saved by a newer Telchar"), as it does
  any newer format, rather than misreading it.
- Its worktrees made under `worktrees/TASK` stay where they are: the sign
  command finds them, since it asks git for each repository's worktrees
  under the agent's whole `worktrees/` folder
  ([Signing](#signing-across-repositories)).
- Its session carries on as that repository's session
  ([Sessions](#sessions-and-history)).

### `agent.json`, version 2

```jsonc
{
  "version": 2,
  "name": "sk-work",
  "repositories": [
    {"name": "repo-a", "path": "/Users/me/Work/repo-a"},
    {"name": "repo-b", "path": "/Users/me/Work/repo-b"},
    {"name": "repo-c", "path": "/Users/me/Work/repo-c"}
  ],
  "default_repository": "repo-a",   // one of the names; required with a list
  "parallel": 4,                    // requests at once, 1 to 16
  ...                               // the rest as in version 1
}
```

Paths are saved as the real path the wizard checked (symlinks resolved).
`Answers::check` checks the list as the wizard does, that
`default_repository` is one of the names, and the limit's range.

## How a request names a repository

### On the local bus

A request gets an optional field, `repo`, in the broker's `send`
operation and in the message it delivers:

```json
{"op": "send", "to": "sk-work", "kind": "request", "repo": "repo-b",
 "body": "Fix the failing date test and name the branch."}
```

- **Its value** is a repository's name from the agent's list, or an
  absolute path: the repository's, or a folder inside it
  ([Q1](#q1-subfolders)). The sender's Telchar expands `~/` against its
  user's home, and resolves a relative path against its own project
  folder, before sending, as Claude Code resolves `--add-dir` and `/cd`
  paths against the folder it runs in
  ([Q8](#q8-the-fields-name-and-values)). So the wire carries only names
  and absolute paths; the agent refuses anything else. At most 4096
  bytes, no control characters.
- **Only on a request.** A response, progress note or cancel with `repo`
  is refused by the broker.
- **A field, not text in the body.** The agent checks it before any turn
  starts, and the model never has to find it in prose. Telchar writes it
  into the framed request the model sees, so the model can't be told a
  different one by the body.
- **The protocol number stays 1:** the field is optional, so older
  messages still read. An older broker would drop it, but a newer Telchar
  already replaces an older broker when it joins. The case left, a newer
  broker and an agent not yet restarted on the new Telchar, is covered by
  the sender: it only sends `repo` to a peer that lists repositories
  (below), which an older agent doesn't.

### What the sending model sees

A headless agent with repositories lists them when it joins the bus: its
member (and so its peer entry) gets `repositories`, each one's name and
path and which is the default, and its limit and how many requests run.
Sessions that aren't headless agents send none. Saving the wizard
restarts the agent, so the list on the bus is always the saved one.

- **`bus_peers`** shows them on the agent's line:

  ```
  - sk-work — …/agents/sk-work/worktrees · build · bifrost/model · 1/4 running
    repositories: repo-a (default) ~/Work/repo-a, repo-b ~/Work/repo-b, repo-c ~/Work/repo-c
  ```

- **`bus_send`** gets an optional `repo` parameter: "For a headless agent
  that lists repositories in bus_peers: the one to work in, by its name
  there, or its path or a folder inside it. Left out, the agent's
  default." Before sending, the session refuses (the model sees why, and
  nothing is sent) a `repo` that isn't on a request, goes to `*`, goes to
  a peer that lists no repositories, or doesn't match the peer's list.
  The agent checks again: its list is the one that counts.
- **The permission prompt** for `bus_send` names the repository ("Send a
  request to sk-work, for repo-b"). Its resource stays the recipient's
  name, so an existing `bus_send sk-work` rule covers every repository
  ([Q7](#q7-the-permission-rule-for-bus_send)).
- **`/bus`** in the terminal and `telchar bus peers` (and its `--json`)
  show the lists too; `bus_inbox` and the transcript's "⇄ Request from"
  line show a request's repository.

### Through crucible

A machine on tailbus asks crucible, in words ("in repository C, …").
crucible's model reads sk-work's list with `bus_peers` and sends the
request with `repo`. Whatever the tailbus request says, sk-work can only
work in a listed repository: the list is the boundary for every machine
that reaches it through crucible.

## Checks

At every request, before anything else runs (after D101's check of who
sent it):

1. **Which entry.** No `repo`: the default. A name: that entry, matched
   exactly. A path: it must be absolute, is canonicalized (symlinks and
   `..` resolved), and must be an entry's folder (the same device and
   inode, and so also on a case-insensitive disk) or a folder inside one,
   judged on the canonical path, so a symlink inside a repository that
   leads out of it doesn't count as inside. A folder inside an entry must
   exist and be a folder. An agent with no repositories refuses any
   `repo` ("sk-work works in its own workspace and takes no
   repository").
2. **The entry still holds.** Its path is checked again as when it was
   added: it exists, its real path is still the saved one (it wasn't
   moved or replaced by a symlink), it isn't `/`, a home folder or a
   folder above one, nor in the agents' folder, and it's still a git
   repository's top folder, with `.git` a real folder (not a file, not a
   symlink).
3. **Refused before any turn.** A refusal is a response on the bus,
   `Refused: …` with the reason and the list of names, logged in the
   service's log. No turn starts, nothing reaches the model or the
   session's history, and no worktree is made.

Today's `check_repository` gains the two refusals it lacks: a folder
above a home folder (`/Users`), and `.git` that isn't a real folder (a
linked worktree, a submodule's `.git` file, a symlink), since the sandbox
opens the repository's `.git` folder for writing.

**Where Claude Code differs:** its `--add-dir` takes any folder, and it
refuses only most network paths, asking you to trust a folder your
workspace trust doesn't cover. The list keeps the maintainer's "safe"
checks, which Claude Code has no equivalent for, and needs git
repositories because each request works in a worktree, as Claude Code's
`--worktree` does ("Can only use --worktree in a git repository").

## Worktrees per request

Claude Code runs each parallel session, and each subagent with
`isolation: worktree`, in a git worktree it makes itself, branched from
the repository's default branch, and removes the worktree when nothing
in it changed. Telchar does the same for each request, instead of
leaving the model to follow `AGENTS.md`, so that requests running at once
never share a checkout:

```
agents/sk-work/worktrees/
  repo-a/fix-date-test      a worktree of repo-a, on branch sk-work/fix-date-test
  repo-a/add-export
  repo-b/bump-deps
```

- **Made before the turn,** under `worktrees/<repo>/<task>`, on a new
  branch `NAME/<task>`, from the repository's default branch
  (`origin/HEAD`, else `main` or `master`), as Claude Code's default
  `worktree.baseRef` of `"fresh"` does. `<task>` comes from the request's
  first words (made a name like an entry's), with `-2`, `-3` … when
  taken; a request may name it with a `task` field, as `--worktree NAME`
  does. The folder is made 0700, never through a symlink.
- **The turn works there:** its commands' working folder is the worktree
  (or the folder inside it the request named), and its writes go only to
  that worktree and the repository's `.git`, as Claude Code's isolation
  blocks edits and commands outside a session's worktree.
- **The framed request** (what the model sees) starts with a line Telchar
  writes: the repository's name and path, the worktree, its branch and
  the folder to start in.
- **A progress note goes to the sender first:** "Working in repo-b
  (~/Work/repo-b), worktree …/repo-b/bump-deps on sk-work/bump-deps", or
  "… repo-a, sk-work's default; name another with repo". So a sender
  always knows where the work happened, also when it used the default,
  and which branch to sign.
- **Afterwards:** a worktree with no changes and no new commits is
  removed with its branch when the turn ends, as Claude Code removes a
  clean subagent worktree; one with work stays for `telchar headless
  sign`, which removes it after signing (D101).
- **Follow-up requests** may name an existing worktree with `task`, to
  carry on in it; it must be this agent's, of that repository, and not in
  use by a running request.

### Signing across repositories

`telchar headless sign NAME [BRANCH]` today reads the one repository from
`agent.json`. With a list:

- **Where it looks:** for each listed repository, the worktrees git lists
  for it whose folders are under the agent's `worktrees/` (any depth). So
  old flat worktrees and new per-repository ones are both found, and a
  worktree is only ever matched to its own repository. A worktree a
  running request still uses is reported, not signed.
- **`--repo NAME|PATH`** with NAME picks one listed repository, by name
  or by the same match as a request. A path that isn't listed is refused
  unless `--worktrees` is given too (today's override, which then needs
  no agent list at all).
- **At a terminal, with no `--repo`:** one repository after another, each
  with its own plan, scan and "Sign these?". A no for one moves to the
  next and changes nothing in it.
- **For a model** (the single-use approval bound to one plan): the plan
  holds one repository. When the agent has work in more than one and no
  `--repo` is given, it refuses: "sk-work has work in repo-a and repo-c:
  sign them one at a time with --repo". The approval's hash already
  covers the repository.
- **`BRANCH` without `--repo`** that exists in more than one repository's
  worktrees is refused, naming them.
- The printed commands already use `git -C PATH`, so they name the right
  repository.

## Parallel requests

Claude Code runs background sessions in parallel, each moving into its
own worktree before it edits, so "parallel sessions can read the same
checkout but each writes to its own"; and in one session, "at least 20
subagents can run at once" by default, a limit set with
`CLAUDE_CODE_MAX_CONCURRENT_SUBAGENTS`. Following it
([Q5](#q5-parallel-requests)):

- **Requests run at once,** for different repositories or the same one,
  each in its own worktree, up to the agent's limit (`parallel`, default
  4, at most 16). Requests over the limit wait their turn, in order, as
  every request waits today. Claude Code refuses a subagent over its
  limit instead; a bus request already queues, and refusing it would make
  every sender retry.
- **On Claude Code's route** each running request holds a `claude`
  process, so `claude_agent.max_processes` (default 4) caps it too; the
  wizard warns when the limit is above it.
- **Asks** go to each request's own sender, as now; cancels stop only
  their request.
- **Busy** on the bus means the limit is reached; the peer entry shows
  a running count without the limit (`2 running`), as Claude Code's
  agent view does (confirmed 2026-12-08, see D110).
- **An agent with no repositories** runs one request at a time in its
  `workspace`, as today: there is no worktree to keep requests apart, as
  Claude Code's sessions outside git "aren't isolated from each other".

## Sessions and history

Claude Code keeps sessions per project folder, and `--continue` reopens
the most recent one in the current folder; each parallel session is a
session of its own. Following it ([Q4](#q4-sessions)):

- **Sessions are per repository,** found by the agent's name
  (`tailbus_agent` meta, as now) and the repository (a new
  `headless_repo` meta, the repository's name). A request continues the
  repository's most recent session that isn't running a request; when
  every one of them is busy, it starts a new one, as a second background
  session would. A request with `task` continues the session that last
  worked in that worktree, if it's free.
- **Its title** is "sk-work (headless) · repo-b". Sessions can be renamed
  as any Telchar session can, as Claude Code's `/rename` does.
- **A migrated agent's session** (the name's meta, no repository) is taken
  as its one repository's session the first time, and gets the meta then.
- **Sessions not in use stay closed;** on Claude Code they hold a process
  only while running, by the usual idle rules.
- **A request called off** reopens its session from the store, as the
  single session is today.
- So one repository's code and conversation never sit in another's
  context, and `telchar session list` shows them apart.

## Per-repository config

Claude Code reads a repository's own settings, `.claude/settings.json`
and `.claude/settings.local.json`, on top of the user's: lists such as
permission rules merge, deny and ask rules apply at once, and a few keys
can't be set from a project at all (`permissions.defaultMode` `auto` and
`bypassPermissions`). In a worktree it uses the main checkout's local
file, and a rule starting with `/` anchors at the session's working
folder (the worktree).

Telchar never reads config from inside a repository; its equivalent is
the user's per-repo config, `projects/*.json[c]` in the global config
folder, matched by `path` ([configuration.md](../configuration.md#per-repo-config)).
Following Claude Code ([Q3](#q3-per-repository-settings)):

- **Each repository's requests apply the user's per-repo files that match
  that repository,** matched by the repository's own path (the main
  checkout, not the worktree, as Claude Code uses the main checkout's
  local file), with their `agents/`, `modes/` and `commands/` folders.
- **Copied when the answers are saved,** into the agent's own config
  folder (`home/.config/telchar/projects/`), each file's `path` set to the
  repository, as D101 copies providers and MCP servers: the agent never
  reads your config folder, and a change to your file reaches it the next
  time you save the agent. The review step lists which files apply to
  which repository; you can leave one out.
- **What it can't loosen,** as Claude Code's project files can't set
  `auto` or `bypassPermissions`: the agent's deny rules, read-only,
  "ask the sender", its protected paths and the write limits of
  [Worktrees per request](#worktrees-per-request). Its permission rules,
  model, MCP servers, skills and the rest apply as in a foreground
  session in that repository.
- **Git identity and the signing profile stay the agent's.** Claude Code
  has no equivalent; a repository needing another identity goes in an
  agent of its own.

## The sandbox and permissions

- **Writes:** a request's commands may write its own worktree, that
  repository's `.git` (which a worktree's commits write), and the agent's
  extra write folders, never another request's worktree or another
  repository's `.git`. Today the generated config adds the one
  repository's `.git` to `sandbox.write` for the whole agent; instead the
  headless process gives each request its write folders when it starts
  it. How is the build's choice; a test pins the result.
- **Reads aren't confined** (the maintainer's decision): as today, the
  sandbox limits writes, and a request for repo-a can read repo-b. A list
  is one trust boundary: put repositories that must not see each other
  (another client's, say) in agents of their own.
- **Unchanged from D101:** the agent's folder (but `workspace` and
  `worktrees`) and the service files stay protected from every agent;
  only foreground sessions on this machine are served; nothing pushes.

## Security

- **A sender picks only from the list.** A name not in it, a path that
  isn't an entry or inside one, `/`, a home folder or anything above, or
  an entry that changed since it was added: each is refused before a
  turn, with the reason.
- **The list is set only by the user,** in `telchar headless`, and
  stored in `agent.json`, which no agent can change (D101's protected
  paths). A model can't add a repository, on either side. Nor can it
  change the per-repo files copied into the agent's config folder.
- **Checked at use, not only when saved:** a listed folder replaced by a
  symlink to `/` or a home folder, moved, or no longer a repository is
  refused at its next request. The window between the check and the
  turn is the user's own folder changing under it; the sandbox still
  confines writes to the canonical paths checked.
- **Requests running at once can't write each other's worktrees,** and a
  `task` naming a worktree in use, of another repository or not this
  agent's is refused.
- **Old agents can't be fooled into the default:** a sender sends `repo`
  only to an agent that lists repositories, and the agent's first
  progress note says which it used.
- **Prompt injection** through a tailbus request can at most steer
  crucible's model to another listed repository, which the user allowed;
  it can't reach outside the list.
- **Names are path components,** so entry and task names follow the agent
  name rule (no `/`, `.`, `..`, blanks or control characters); worktree
  folders are made without following symlinks.

## `telchar run --dir PATH`

Not needed, and this design proposes not adding it
([Q11](#q11-telchar-run---dir)). Claude Code has no such flag either: you
`cd` to the project and start `claude` there, and `--add-dir` only adds
folders beside the one it starts in.

- `telchar run` already works in the folder it starts in (`cd PATH &&
  telchar run …`), and its folder checks refuse `/` and home there.
- It can't send to a headless agent anyway (D101 serves foreground
  sessions only), so it plays no part in reaching sk-work.
- Remote work goes through crucible and the agent's list. A `--dir` a
  remote request could fill would bring back the unchecked workdir this
  design replaces.

## Tests

- **`agent.json`:**
  - version 1 with `repository` read as a list of one, named and made the
    default, with a limit of 1; a folder name that can't be a name gives
    `repo`;
  - version 2 saved and read back; a newer version refused;
  - a missing default with a list, or one not in it, refused; duplicate
    names or paths (also through a symlink) refused; an entry inside
    another refused; `parallel` out of range refused.
- **The checks,** each refusal by itself, at add and at request: a
  relative path, `..`, `/`, a home folder, a folder above it, the agents'
  folder, not a repository, a subfolder as an entry, `.git` a file or a
  symlink, an entry moved or replaced by a symlink to `/` since saving,
  an entry gone.
- **Resolving a request:** by name; by exact path; by a symlink to an
  entry; by a folder inside an entry; a differently cased path on a
  case-insensitive disk; a symlink inside an entry leading out of it, an
  unlisted path, a `~/` path on the wire, a name with `/` or `..`,
  control characters, an over-long value: each refused, naming the list;
  no `repo`; `repo` to an agent with no repositories; a relative path
  resolved by the sender.
- **Refused before any turn:** with the scripted model server, a refused
  request makes no model call, adds nothing to any session, makes no
  worktree, and is answered `Refused: …`.
- **Bounded property test:** random strings and paths for `repo` (dots,
  slashes, symlinks into and out of the entries) either resolve to a
  listed entry or a real folder inside one, or are refused; never
  anything else.
- **Worktrees:** made before the turn from the default branch, named from
  the request with `-2` on a clash, `task` honoured and refused when in
  use or not this agent's; a clean one removed with its branch after the
  turn, one with work kept.
- **Parallel:** with a limit of 2 and the scripted model holding turns
  open, two requests (same repository, then two) run at once in
  different worktrees and sessions, a third waits and runs after; asks
  and cancels reach only their own request; `2 running` on the bus.
  Bounded: a few requests, never a stress loop.
- **Sessions:** a request continues its repository's free session, a
  second at once gets a new one; a restart continues them; a migrated
  agent's session becomes its repository's; a called-off request reopens
  the right one.
- **Per-repo config:** a matching file is copied for its repository only,
  applies to its requests (a model and an allow rule), and can't lift the
  agent's deny rules, read-only or asks; leaving one out at review.
- **Sandbox:** a request can write its worktree and its repository's
  `.git`, and is refused writing another request's worktree or another
  repository's `.git` (on macOS and Linux, where the sandbox tests run).
- **Bus:** `repo` and `task` round-trip through the broker; messages
  without them still read; the broker refuses them on anything but a
  request; peers carry `repositories` and the running count; `bus_send`
  refuses `repo` to `*`, on a response, to a peer that lists none, or not
  in the list; `bus_peers`, `/bus` and `telchar bus peers --json` show
  the lists.
- **Wizard and dashboard,** with the fake terminal: add, name, default
  (always one), the limit, remove (with worktrees: keep, remove clean
  ones, cancel); Esc; nothing written before review; `r` on the
  dashboard; the row's summary and missing-folder warning; `u` prunes
  every repository.
- **Sign:** work in two repositories signed one after another at a
  terminal; a no for one leaves it untouched; the model route refuses
  two without `--repo`; `--repo` by name and path; an unlisted path
  without `--worktrees` refused; an ambiguous `BRANCH`; a worktree in use
  reported; old flat worktrees found.
- **End to end** (`crates/telchar/tests/e2e/headless.rs`): an agent with
  two repositories and a scripted model, a foreground session sending to
  each by name and by path, the progress note naming each, and a
  version 1 agent still answering.
- As in D101, never the real launchd, systemd, GPG home, keychain or
  config; every test in temporary homes.

## Docs

- [`docs/headless-agents.md`](../headless-agents.md): wizard step 3 (the
  list, the default, the limit), the dashboard (`r`, the row), the folder
  table (`worktrees/<repo>/<task>`), `agent.json` version 2 and how
  version 1 is read, per-repo config for an agent, and a section on how
  requests name a repository, run at once, and what's refused.
- [`docs/headless.md`](../headless.md): `telchar headless sign` across
  repositories (`--repo NAME|PATH`, one plan per repository, the model
  route), and the folders section.
- [`docs/bus.md`](../bus.md): `repo` and `task` on `bus_send`, the lists
  in `bus_peers`, `/bus` and `telchar bus peers`, and the refusals; the
  tailbus section's crucible example names a repository.
- [`docs/configuration.md`](../configuration.md#per-repo-config): that a
  headless agent applies the matching per-repo files, copied when saved.
- The changelog fragment (`changes/headless-repositories.md`) with the
  build, linking D110.
- [`headless-agents.md`](headless-agents.md) (D101's design) and D101's
  entry get a line saying D110 replaced "one repository" and "one request
  at a time" with a list and a limit, once D110 is approved.

## Migration: sk-work

sk-work's old senders named one of three folders under one Work folder
with `options.workdir`. On the second Mac, after 1.0, crucible sets up
the new agent with `telchar headless` (the maintainer's decision 3):

| Old `options.workdir` | New list entry | A request sends |
|---|---|---|
| `<Work>/A` | `repo-a`, path `<Work>/A` | `"repo": "repo-a"` (or the path) |
| `<Work>/B` | `repo-b`, path `<Work>/B` | `"repo": "repo-b"` |
| `<Work>/C` | `repo-c`, path `<Work>/C` | `"repo": "repo-c"` |

- The default is whichever the senders used when they gave no workdir.
- A sender that used to send a path can keep sending it, or a folder
  inside it: both match. A path anywhere else, which `options.workdir`
  used to allow, is now refused.
- No old bridge folder is adopted (D101): the agent starts with a fresh
  folder, sessions and sign-in. Its provider is Bifrost.
- crucible runs as a foreground session on tailbus (`tailbus @crucible
  telchar`) on the same Mac, so it may send to sk-work (decision 2).
  Machines on tailbus ask crucible, which passes each request on with
  `repo`.
- The brief to crucible lists the three paths and names, the default, the
  limit, the provider, any per-repo files to copy, and that sk-work
  commits unsigned for `telchar headless sign`.

## Building it

Right after the design is approved (the maintainer's answer), in two
pull requests, or three if it grows:

1. `agent.json` version 2 and reading version 1, the checks, the wizard
   and dashboard, per-repo config copied at save, `AGENTS.md`.
2. The bus fields and peer lists, `bus_send` and `bus_peers`, the request
   checks, worktrees made per request, per-request write folders,
   sessions per repository, the progress note, and `telchar headless
   sign` across repositories.
3. Requests at once, up to the limit.

## Questions

Two are decided; the rest follow Claude Code, as the maintainer asked.
Each says what Claude Code does, and whether the answer changed from the
first draft.

### Q1. Subfolders

May a request name a folder inside a listed repository?

**Changed: yes.** Claude Code starts in any folder, including a
subfolder of a repository (it then reads the repository root's settings),
and `--add-dir` takes any folder. So a request may name a folder inside a
listed repository: the request still gets a worktree of the whole
repository, and its turn starts in the same folder inside the worktree.
List entries stay repositories' top folders, since worktrees need one.

### Q2. The default

Must an agent with repositories have a default?

**Changed: yes, always one.** A Claude Code session always has a primary
working folder, where it was started, and keeps working there when
folders are added with `--add-dir`. The default is the agent's
equivalent: the first one added, moved with `*`, never cleared while the
list has entries.

### Q3. Per-repository settings

Should settings differ per repository?

**Changed: yes, through the user's per-repo config.** Claude Code
applies a repository's own settings on top of the user's, merging lists,
with a few keys a project can't set. Telchar's equivalent is the user's
`projects/*.json[c]` matched by the repository's path, applied to that
repository's requests (copied into the agent's config when saved), never
loosening the agent's deny rules, read-only, asks or protected paths.
Git identity and signing stay per agent: Claude Code has no equivalent.

### Q4. Sessions

One session per repository, or one for everything?

**Kept, refined: per repository,** as Claude Code keeps sessions per
project folder and `--continue` picks the most recent one there. With
requests at once, a busy repository gets another session, as each
parallel Claude Code session is its own.

### Q5. Parallel requests

May requests run at the same time?

**Changed: yes, up to a limit, each in its own worktree,** for different
repositories or the same one, as Claude Code runs background sessions in
parallel, each writing in its own worktree, and at least 20 subagents at
once by default. The limit is the wizard's (default 4). Over it,
requests wait their turn rather than being refused as Claude Code
refuses a subagent, since bus requests already queue.

### Q6. The workspace for an agent with repositories

May a request to an agent with repositories ask for its own
`workspace`?

**Kept: no.** Claude Code has no equivalent of a folder that isn't
chosen: a session always works in a folder you start it in. A question
needing no repository can go to the default.

### Q7. The permission rule for `bus_send`

Should a `bus_send` permission name the repository?

**Kept: no.** The resource stays the agent's name and the prompt names
the repository. Claude Code has no equivalent of sending a request to
another session under a permission rule; the closest, its tool rules
with a specifier (`Bash(npm run test *)`), scope by target, which the
agent's name already is. The list says what the user allows.

### Q8. The field's name and values

**Changed slightly: `repo`, a name or a path, now also relative.**
Claude Code names folders by path, relative or absolute (`--add-dir
<path>`, `/cd <path>`), and worktrees and sessions by name
(`--worktree NAME`, `--resume NAME`). So `repo` takes a name or a path,
and the sender resolves a relative path against its own folder before
sending. A new `task` field names the worktree, as `--worktree NAME`
does.

### Q9. Renaming an entry

**Kept: not possible;** remove it and add it again. Claude Code names a
worktree's folder once (`.claude/worktrees/<name>`), and its
documentation describes no way to rename one; what it renames is sessions (`/rename`), and the agent's sessions
can be renamed as any Telchar session.

### Q10. When to build it

**Decided by the maintainer: right after approval.**

### Q11. `telchar run --dir`

**Kept: don't add it.** Claude Code has no such flag: you `cd` to the
project and start it there. `telchar run` can't reach a headless agent,
and a remotely filled folder is what this design removes.

### Q12. Reads across repositories

**Decided by the maintainer:** a repository list is one trust boundary;
reads aren't confined.

## Sources

Claude Code's documentation, read 2026-12-07:

- Working folders, `--add-dir`, `/cd`, path rules:
  <https://code.claude.com/docs/en/permissions> ("Working directories",
  "Move the session to another directory", "Additional directories grant
  file access, not configuration").
- Settings files, precedence, what a project can't set, the local file
  in worktrees: <https://code.claude.com/docs/en/settings>.
- Sessions per project folder, `--continue`, `--resume`, `/rename`:
  <https://code.claude.com/docs/en/sessions>.
- `--worktree`, isolation, base branch, cleanup, what worktrees share:
  <https://code.claude.com/docs/en/worktrees>.
- Background sessions in parallel, each in its own worktree:
  <https://code.claude.com/docs/en/agent-view>.
- Background subagents, `isolation: worktree`, the concurrent subagent
  limit: <https://code.claude.com/docs/en/sub-agents>.
- Starting in a project folder (`cd`, then `claude`):
  <https://code.claude.com/docs/en/common-workflows>.
