# A headless agent's repositories (D110)

Status: proposed. That a request names a repository from a list set in
the agent's wizard is the maintainer's decision of 2026-12-07, with two
more about how it's used ([What was decided](#what-was-decided-2026-12-07)).
The rest is this design's proposal, with the open questions at the end.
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

The maintainer's answers:

1. "A request names a repository from a list of allowed repositories set
   in the agent's wizard, checked like the old workdir but safe."
2. "crucible becomes a Telchar foreground session on tailbus, as D101
   assumes."
3. "crucible does the setup on [the second Mac] after Telchar 1.0, briefed
   by [the maintainer's foreground agent]."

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

a add   d remove   * default   Enter next   Esc back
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
- **`*` makes one the default,** used when a request names none. The
  first one added is the default; `*` on the default clears it, and then
  every request must name one.
- **An empty list** keeps today's meaning: it works in its own
  `workspace`.
- **A name can't be changed** once saved, as an agent's can't: its
  worktrees and sessions are filed under it. Remove it and add it again.

Nothing is written until the review step, as now. The review screen
lists the repositories, the default, and each one's worktrees folder.

### The dashboard

- Each row shows the default repository and how many more
  (`repo-a +2`), or `workspace`. A listed folder that's gone or no longer
  passes the checks is shown in the row as a warning (`repo-c missing`);
  the agent still runs, and refuses requests for it.
- **`r`** opens the wizard at step 3 for that agent, then goes straight
  to the review step.
- **`u`** (remove the agent) prunes the worktrees of every listed
  repository, not only one, when the folder goes too.

### Existing agents

An agent saved with one `"repository"` keeps working unchanged:

- Reading a version 1 `agent.json`, Telchar turns `"repository"` into a
  list of one, named from its folder (`repo` if the folder's name can't
  make a name), and makes it the default.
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
  "default_repository": "repo-a",   // optional; none: each request names one
  ...                               // the rest as in version 1
}
```

Paths are saved as the real path the wizard checked (symlinks resolved).
`Answers::check` checks the list as the wizard does, and that
`default_repository` is one of the names.

## How a request names a repository

### On the local bus

A request gets an optional field, `repo`, in the broker's `send`
operation and in the message it delivers:

```json
{"op": "send", "to": "sk-work", "kind": "request", "repo": "repo-b",
 "body": "Fix the failing date test and name the branch."}
```

- **Its value** is a repository's name from the agent's list, or an
  absolute path. The sender's Telchar expands `~/` against its user's home
  before sending, so the wire carries only names and absolute paths; the
  agent refuses anything else. At most 4096 bytes, no control
  characters.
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
path and which is the default. Sessions that aren't headless agents send
none. Saving the wizard restarts the agent, so the list on the bus is
always the saved one.

- **`bus_peers`** shows them on the agent's line:

  ```
  - sk-work — …/agents/sk-work/worktrees · build · bifrost/model · idle
    repositories: repo-a (default) ~/Work/repo-a, repo-b ~/Work/repo-b, repo-c ~/Work/repo-c
  ```

- **`bus_send`** gets an optional `repo` parameter: "For a headless agent
  that lists repositories in bus_peers: the one to work in, by its name
  there (or its path). Left out, the agent's default; with no default, it
  refuses." Before sending, the session refuses (the model sees why, and
  nothing is sent) a `repo` that isn't on a request, goes to `*`, goes to a
  peer that lists no repositories, or doesn't match the peer's list. The
  agent checks again: its list is the one that counts.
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

1. **Which entry.** No `repo`: the default; none set, refused ("sk-work
   has no default repository: name one of repo-a, repo-b, repo-c"). A
   name: that entry, matched exactly. A path: it must be absolute, is
   canonicalized (symlinks and `..` resolved), and must be the same
   folder as an entry's (the same device and inode, and so also on a
   case-insensitive disk), never a folder inside one. An agent with no
   repositories refuses any `repo` ("sk-work works in its own workspace
   and takes no repository").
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

**Subfolders aren't requests' to pick** in this design
([Q1](#q1-subfolders)): a request names the repository, and its body can
say where in it to look.

## Worktrees per repository

Each repository's worktrees go in a folder of their own:

```
agents/sk-work/worktrees/
  repo-a/TASK     a worktree of repo-a, on branch sk-work/TASK
  repo-b/TASK
  repo-c/TASK
```

- **The agent's `AGENTS.md`** lists its repositories, and says that each
  request names the one to work in, at its top.
- **The framed request** (what the model sees) starts with a line Telchar
  writes: the repository's name and path, and the exact command for a
  worktree, as `AGENTS.md` gives it today:
  `git -C /Users/me/Work/repo-b worktree add …/worktrees/repo-b/TASK -b sk-work/TASK`.
- **A progress note goes to the sender first:** "Working in repo-b
  (~/Work/repo-b)", or "… repo-a, sk-work's default; name another with
  repo". So a sender always knows where the work happened, also when it
  used the default.
- **Each `worktrees/<repo>/` folder** is made (0700, never through a
  symlink) when the answers are saved, and checked again when its
  session opens.

### Signing across repositories

`telchar headless sign NAME [BRANCH]` today reads the one repository from
`agent.json`. With a list:

- **Where it looks:** for each listed repository, the worktrees git lists
  for it whose folders are under the agent's `worktrees/` (any depth). So
  old flat worktrees and new per-repository ones are both found, and a
  worktree is only ever matched to its own repository.
- **`--repo NAME|PATH`** with NAME picks one listed repository, by name
  or by the same exact match as a request. A path that isn't listed is
  refused unless `--worktrees` is given too (today's override, which then
  needs no agent list at all).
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

## Sessions and history

Today the agent keeps one long-lived session, continued after a
restart. With several repositories it keeps **one session per
repository** ([Q4](#q4-one-session-per-repository)):

- **A session is found** by the name (`tailbus_agent` meta, as now) and
  the repository (a new `headless_repo` meta, the repository's name). A
  request continues its repository's newest session, or starts one.
- **Its working folder** is `worktrees/<repo>`. Its title is "sk-work
  (headless) · repo-b".
- **A migrated agent's session** (the name's meta, no repository) is taken
  as its one repository's session the first time, and gets the meta then.
- **One request at a time,** across all repositories, as now: the agent is
  one worker, busy while any request runs ([Q5](#q5-parallel-requests)).
  Sessions not in use stay closed; a session on Claude Code keeps its
  process only by the usual idle rules and `max_processes`.
- **A request called off** reopens that repository's session from the
  store, as the single session is today.
- So one repository's code and conversation never sit in another's
  context, and `telchar session list` shows them apart.

## The sandbox and permissions per repository

- **Writes:** a session's commands may write its own `worktrees/<repo>`,
  that repository's `.git` (which a worktree's commits write), and the
  agent's extra write folders, never another listed repository's `.git`
  or worktrees. Today the generated config adds the one repository's
  `.git` to `sandbox.write` for the whole agent; instead the headless
  process gives each session its repository's write folders when it
  opens it. How (a session option, or a generated per-repo config file in
  the agent's own config folder) is the build's choice; a test pins the
  result.
- **Everything else is the agent's, for all its repositories:** agent,
  model, read-only, asks, deny rules, MCP servers, skills, git identity
  and signing profile ([Q3](#q3-per-repository-settings)).
- **Reads aren't confined.** As today, the sandbox limits writes; a
  request for repo-a can read repo-b. A list is one trust boundary: put
  repositories that must not see each other (another client's, say) in
  agents of their own.
- **Unchanged from D101:** the agent's folder (but `workspace` and
  `worktrees`) and the service files stay protected from every agent;
  only foreground sessions on this machine are served; nothing pushes.

## Security

- **A sender picks only from the list.** A name not in it, a path that
  isn't exactly an entry, a subfolder, `/`, a home folder or anything
  above, or an entry that changed since it was added: each is refused
  before a turn, with the reason.
- **The list is set only by the user,** in `telchar headless`, and
  stored in `agent.json`, which no agent can change (D101's protected
  paths). A model can't add a repository, on either side.
- **Checked at use, not only when saved:** a listed folder replaced by a
  symlink to `/` or a home folder, moved, or no longer a repository is
  refused at its next request. The window between the check and the
  turn is the user's own folder changing under it; the sandbox still
  confines writes to the canonical paths checked.
- **Old agents can't be fooled into the default:** a sender sends `repo`
  only to an agent that lists repositories, and the agent's first progress
  note says which it used.
- **Prompt injection** through a tailbus request can at most steer
  crucible's model to another listed repository, which the user allowed;
  it can't reach outside the list.
- **Names are path components,** so they follow the agent name rule (no
  `/`, `.`, `..`, blanks or control characters); worktree folders are made
  without following symlinks.

## `telchar run --dir PATH`

Not needed, and this design proposes not adding it
([Q11](#q11-telchar-run---dir)):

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
    default; a folder name that can't be a name gives `repo`;
  - version 2 saved and read back; a newer version refused;
  - `default_repository` not in the list refused; duplicate names or
    paths (also through a symlink) refused; an entry inside another
    refused.
- **The checks,** each refusal by itself, at add and at request: a
  relative path, `..`, `/`, a home folder, a folder above it, the agents'
  folder, not a repository, a subfolder of a repository, `.git` a file or
  a symlink, an entry moved or replaced by a symlink to `/` since saving,
  an entry gone.
- **Resolving a request:** by name; by exact path; by a symlink to an
  entry; a differently cased path on a case-insensitive disk; a
  subfolder, an unlisted path, a `~/` path, a name with `/` or `..`,
  control characters, an over-long value: each refused, naming the list;
  no `repo` with and without a default; `repo` to an agent with no
  repositories.
- **Refused before any turn:** with the scripted model server, a refused
  request makes no model call, adds nothing to any session, makes no
  worktree, and is answered `Refused: …`.
- **Bounded property test:** random strings and paths for `repo` (dots,
  slashes, symlinks into and out of the entries) either resolve to a
  listed entry or are refused; never anything else.
- **Bus:** `repo` round-trips through the broker; messages without it
  still read; the broker refuses it on anything but a request; peers
  carry `repositories`; `bus_send` refuses `repo` to `*`, on a response,
  to a peer that lists none, or not in the list; `bus_peers`, `/bus` and
  `telchar bus peers --json` show the lists.
- **Sessions:** requests for repo-a and repo-b run in different sessions
  and folders; a restart continues each; a migrated agent's session
  becomes its repository's; a called-off request reopens the right one.
- **Sandbox:** a command in repo-a's session can write its worktree and
  repo-a's `.git`, and is refused writing repo-b's `.git` (on macOS and
  Linux, where the sandbox tests run).
- **Wizard and dashboard,** with the fake terminal: add, name, default,
  clear the default, remove (with worktrees: keep, remove clean ones,
  cancel); Esc; nothing written before review; `r` on the dashboard; the
  row's summary and missing-folder warning; `u` prunes every repository.
- **Sign:** work in two repositories signed one after another at a
  terminal; a no for one leaves it untouched; the model route refuses
  two without `--repo`; `--repo` by name and path; an unlisted path
  without `--worktrees` refused; an ambiguous `BRANCH`; old flat
  worktrees found.
- **End to end** (`crates/telchar/tests/e2e/headless.rs`): an agent with
  two repositories and a scripted model, a foreground session sending to
  each by name and by path, the progress note naming each, and a
  version 1 agent still answering.
- As in D101, never the real launchd, systemd, GPG home, keychain or
  config; every test in temporary homes.

## Docs

- [`docs/headless-agents.md`](../headless-agents.md): wizard step 3 (the
  list, the default), the dashboard (`r`, the row), the folder table
  (`worktrees/<repo>/`), `agent.json` version 2 and how version 1 is
  read, and a section on how requests name a repository and what's
  refused.
- [`docs/headless.md`](../headless.md): `telchar headless sign` across
  repositories (`--repo NAME|PATH`, one plan per repository, the model
  route), and the folders section.
- [`docs/bus.md`](../bus.md): `repo` on `bus_send`, the lists in
  `bus_peers`, `/bus` and `telchar bus peers`, and the refusals; the
  tailbus section's crucible example names a repository.
- The changelog fragment (`changes/headless-repositories.md`) with the
  build, linking D110.
- [`headless-agents.md`](headless-agents.md) (D101's design) and D101's
  entry get a line saying D110 replaced "one repository" with a list,
  once D110 is approved.

## Migration: sk-work

sk-work's old senders named one of three folders under one Work folder
with `options.workdir`. On the second Mac, after 1.0, crucible sets up
the new agent with `telchar headless` (the maintainer's decision 3):

| Old `options.workdir` | New list entry | A request sends |
|---|---|---|
| `<Work>/A` | `repo-a`, path `<Work>/A` | `"repo": "repo-a"` (or the path) |
| `<Work>/B` | `repo-b`, path `<Work>/B` | `"repo": "repo-b"` |
| `<Work>/C` | `repo-c`, path `<Work>/C` | `"repo": "repo-c"` |

- The default is whichever the senders used when they gave no workdir, or
  none, so every request names one.
- A sender that used to send a path can keep sending it: the exact path
  still matches. A path anywhere else, which `options.workdir` used to
  allow, is now refused.
- No old bridge folder is adopted (D101): the agent starts with a fresh
  folder, sessions and sign-in. Its provider is Bifrost.
- crucible runs as a foreground session on tailbus (`tailbus @crucible
  telchar`) on the same Mac, so it may send to sk-work (decision 2).
  Machines on tailbus ask crucible, which passes each request on with
  `repo`.
- The brief to crucible lists the three paths and names, the default, the
  provider, and that sk-work commits unsigned for `telchar headless sign`.

## Building it

After the design is approved, one pull request, or two if it grows:

1. `agent.json` version 2 and reading version 1, the checks, the wizard
   and dashboard, the per-repository worktree folders, `AGENTS.md`.
2. The bus field and peer lists, `bus_send` and `bus_peers`, the
   request checks, per-repository sessions and write folders, the
   progress note, and `telchar headless sign` across repositories.

## Open questions

Each with the recommended answer.

### Q1. Subfolders

May a request name a folder inside a listed repository (a package in a
monorepo)?

**Recommended: no.** The request names the repository and its body says
where to look. Worktrees are of whole repositories anyway, and exact
matching keeps the check simple to reason about.

### Q2. The default

Must an agent with repositories have a default?

**Recommended: optional.** The first one added becomes the default, and
the user can clear it so every request must name one. For a single
repository it's always the default.

### Q3. Per-repository settings

Should read-only, deny rules, MCP servers, git identity or the signing
profile be set per repository?

**Recommended: not now.** Only the write folders differ per repository.
Repositories needing another identity or tighter rules go in an agent of
their own. Revisit if a list ever needs it; a per-repository git identity
could later come from git's own `includeIf "gitdir:…"`.

### Q4. One session per repository

One session per repository, or the agent's one session for everything?

**Recommended: one per repository,** so one repository's code and
conversation never sit in another's context, and its history reads
apart.

### Q5. Parallel requests

May requests for different repositories run at the same time?

**Recommended: no, one at a time, as now.** The agent is one worker with
one provider budget. Two workers are two agents.

### Q6. The workspace for an agent with repositories

May a request to an agent with repositories ask for its own `workspace`
(a question that needs no repository)?

**Recommended: no.** The workspace is only for an agent with no list. A
question can go to any repository's session.

### Q7. The permission rule for `bus_send`

Should a `bus_send` permission name the repository (`sk-work:repo-b`), so
the user can allow one repository and be asked for another?

**Recommended: no.** The resource stays the agent's name and the prompt
names the repository. The list already says what the user allows.

### Q8. The field's name and values

Is the field `repo`, taking a name or a path?

**Recommended: yes, `repo`, a name or an absolute path,** names preferred
and shown first, paths kept so senders of `options.workdir` carry over.

### Q9. Renaming an entry

**Recommended: not possible;** remove it and add it again, since its
worktrees and sessions are filed under the name.

### Q10. When to build it

**Recommended: right after this design is approved, in 1.0 if 1.0 isn't
cut yet, else in a 1.0.x,** so it's there when crucible sets sk-work up
after 1.0. The version 1 reading means nothing breaks either way.

### Q11. `telchar run --dir`

**Recommended: don't add it.** `cd PATH && telchar run` does the same,
`telchar run` can't reach a headless agent, and a remotely filled folder
is what this design removes.

### Q12. Reads across repositories

Should a session be kept from reading the agent's other repositories?

**Recommended: no, not in the sandbox.** Document a list as one trust
boundary, and use separate agents for repositories that must not see
each other.
