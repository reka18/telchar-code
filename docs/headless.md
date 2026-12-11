# Running headless

A headless unit is Telchar running with nobody there to answer it: a
CI job, a cron or systemd timer, a script that calls `telchar run`, or
a program running it for [another agent](tailbus.md#a-run-for-another-agent). This page is what an
operator needs to set one up: what changes without a person, which files
it reads, how it signs commits, which folders it may touch, and what a
script gets back. It links to the full reference for each part rather
than repeating it. There's a [checklist](#checklist) at the end.

The examples use `/srv/agent` for the unit's own folders and
`provider/model` for the model. Put your own in their place.

## What changes without a person

"Headless" here means the run can't open a terminal. `telchar run` asks
on `/dev/tty`, not stdin, so a script you start from your own terminal
still asks you, even with its input piped. Under cron, launchd, systemd,
or CI there's no terminal, and then:

- **Anything a rule marks `ask` is refused.** The tool call fails, and
  the model is told nobody can approve it here, not to retry it or work
  around it, and to carry on without it or say in its answer what
  couldn't be done. The run goes on, and a refusal alone doesn't fail it.
  The same call refused three times in a turn tells the model to stop
  trying it, and a fourth ends the turn ([D100](../DECISIONLOG.md#d100)). By default, `ask` covers paths outside the
  project, reading [secret files](permissions.md#secret-files) and
  generating images or videos (see [Defaults](permissions.md#defaults)).
  Everything else inside the project, the shell included, is allowed
  for `build`. A shell command whose target is only known at run time
  (`rm "$f"`, `xargs rm`, `patch -p1 < x.diff`, `git -C "$d"`) counts as
  outside the project and asks, so headless it's refused unless a rule
  allows it ([Shell commands](permissions.md#shell-commands)).
- **The `question` tool isn't offered,** so the model can't stop to ask
  what you meant. Put what it needs in the prompt or the instructions.
- **A write the sandbox refuses isn't retried.** The command's output
  names the folder to add to `sandbox.write`
  ([details](sandbox.md#when-the-sandbox-refuses-a-write)).
- **Your home folder and `/` are refused** as the working folder, before
  anything is sent, and any other folder outside a repository gets a
  warning on stderr ([details](cli.md#starting-outside-a-repository)).
  `--any-folder` (or `TELCHAR_ANY_FOLDER=1`) lifts both.
- **A run never starts the [local bus](bus.md).** It joins one that's
  already running, unless `--tools` or `--no-tools` narrows it or
  `TELCHAR_BUS=0` is set.

Nothing relays a request to a person yet. A design for asking whoever
started the run is in [design/relay-asks.md](design/relay-asks.md); it
isn't built.

### `--auto`

`telchar run --auto` answers every `ask` with "allow once" instead of
refusing it:

- paths outside the project, for reading and writing;
- reads of [secret files](permissions.md#secret-files), which otherwise
  always ask (through the `read` tool too);
- a folder the sandbox refused a write to: the command runs again with it
  allowed, for that run only;
- image and video generation.

It never:

- overrides a `deny` rule, a [policy](permissions.md#policies) or the
  tools `--tools` and `--no-tools` leave out;
- lets a command read or write a path the
  [sandbox protects](sandbox.md#read), while the sandbox is on: the
  operating system refuses the command whatever the rules say. (The `read` tool isn't a command: under
  `--auto` it can read those files unless a rule denies them.);
- saves anything: no "always" answers, no saved approvals;
- approves a model's `telchar headless sign`: it still asks, on the
  terminal or the session's prompt, and with nobody to ask is refused
  ([D101](../DECISIONLOG.md#d101));
- runs `sudo`, or starts in your home folder or `/` without
  `--any-folder`;
- offers the `question` tool.

`--auto` is a blanket yes. Without it, write the rules the unit needs in
its config and leave everything else refused; with it, add `deny` rules
for whatever it must never touch (see [Secrets](#secrets-and-the-sandbox)).

[Automations](automations.md) are stricter than `telchar run`: they deny
`shell`, `edit`, `webfetch`, `external_directory` and MCP tools unless
`automation.permissions` allows them
([Unattended runs](permissions.md#unattended-runs)). A plain headless
`telchar run` has no such denies: it has the agent's usual rules, with
whatever would ask refused.

## Its own HOME and config

Run a headless unit as its own OS user, with its own `HOME`.
Telchar finds everything from `HOME` and the XDG variables:

| What | Where |
|---|---|
| Config | `$TELCHAR_CONFIG_DIR`, else `$XDG_CONFIG_HOME/telchar`, else `$HOME/.config/telchar`: `telchar.json[c]`, [per-repo files](configuration.md#per-repo-config) in `projects/`, and the global `AGENTS.md` |
| Data | `$XDG_DATA_HOME/telchar`, else `$HOME/.local/share/telchar`: saved keys (`auth.json`) and the session database (`telchar.db`, or `$TELCHAR_DB`) |
| Git's config | git's usual places under the same `HOME` (`~/.gitconfig`, `$XDG_CONFIG_HOME/git/config`), and the repository's own `.git/config`, which wins |
| GPG's home | `$GNUPGHOME`, else `$HOME/.gnupg` |

`telchar debug paths` and `telchar debug config`, run with the unit's
environment, show what it will read. [Files and
precedence](configuration.md#files-and-precedence) has the full order.

Telchar never reads config from a repository, so the repository the unit
works in can't change its rules, keys or sandbox. What it does read from
the repository is text for the model (`AGENTS.md`, skills, commands);
`TELCHAR_DISABLE_PROJECT_CONFIG=1` leaves that out too, for a repository
you don't trust.

Keep the unit's rules and keys in its global config folder, which only
the operator edits. With `--auto`, deny edits to the unit's config folder
(the rule is under [Secrets](#secrets-and-the-sandbox)). Some settings
are read only from the global `telchar.json[c]`: `shell.env.pass`,
`update`, `claude_agent` and a provider's `swap`.

## Identity and commit signing

### How signing works

Commands the agent runs sign through an agent process, never by reading
key files: `git commit -S` talks to GPG's agent, and SSH signing to the
agent at `SSH_AUTH_SOCK`. The sandbox lets commands reach those sockets
and protects the private keys themselves
([details](sandbox.md#agents)). So, for GPG:

- **Set `GNUPGHOME` in the unit's environment**, not inside a script the
  agent runs, so the sandbox knows
  the home and protects its keys.
- **The agent must already be running, started outside Telchar.** A
  command in the sandbox can't start `gpg-agent` for a home outside the
  folders it may write. Start it from the unit's own start-up (a login
  script, a service, the line before `telchar run`):

  ```sh
  GNUPGHOME=/srv/agent/gnupg gpg-connect-agent /bye
  ```

- **The key must be usable without a prompt.** Commands run with no
  terminal, so a pinentry can't ask for a passphrase
  ([details](tools.md#shell)). Either:
  - unlock the key once by hand after the agent starts (sign anything
    with it in a terminal). The agent must then outlive each run: run it
    as its own long-running service, not started per run. Set how long it
    keeps the key in `/srv/agent/gnupg/gpg-agent.conf`:

    ```
    # Seconds since the key was last used (GnuPG's default: 600).
    default-cache-ttl 86400
    # Seconds since it was unlocked, used or not (default: 7200).
    max-cache-ttl 86400
    ```

    and unlock it again after every restart of the agent and every
    `max-cache-ttl`;
  - or give the unit a key with no passphrase, in a home only it can read
    (see [below](#a-signing-subkey-for-the-unit)). An agent started per
    run needs this.
- **`gpg` must be on the unit's `PATH`** (`/opt/homebrew/bin` with
  Homebrew), or name it with git's `gpg.program`.

Then git's config, in the unit's `~/.gitconfig` (or the repository's):

```sh
git config --global user.name "Your Name"
git config --global user.email "you@example.com"
git config --global user.signingkey "SUBKEY-FINGERPRINT!"   # the ! means this exact subkey
git config --global commit.gpgsign true
git config --global tag.gpgSign true
```

A project that needs a DCO sign-off (`Signed-off-by:`) wants `git commit
-s`, which takes the name and email above. Git has no setting that adds
it to every commit, so say so in the unit's instructions (its global
`AGENTS.md`) or in the prompt.

### Telchar's rule

Every agent with the shell is told, in its system prompt, to sign commits
and tags as the user and the repository set up, and when that fails (gpg
fails, the key is missing, the agent can't be reached) to stop and say
what failed. It must never sign another way (another key, `gpg.format=ssh`),
turn signing off (`--no-gpg-sign`, `-c commit.gpgsign=false`) or push
commits that are unsigned or signed another way. That's an instruction to
the model, not a check. To be sure, have the script that runs the unit
check what it made before anything is pushed or merged:

```sh
git log --format='%h %G? %GF' origin/main..HEAD
```

Each line must show `G` or `U` and the fingerprint of the unit's signing
subkey. Anything else, or another fingerprint, isn't acceptable.

### A signing subkey for the unit

The safest setup gives the unit a signing subkey of your own key, in a GPG
home made just for it:

- commits it signs verify as your key, wherever your public key is
  published;
- your primary secret key and your other subkeys never go near the unit
  or its agent;
- you can revoke the unit's subkey alone, without touching your key.

```sh
# Where your main key lives:
gpg --quick-add-key PRIMARY-FINGERPRINT ed25519 sign 1y
gpg --list-keys --with-subkey-fingerprints PRIMARY-FINGERPRINT   # the new subkey's fingerprint
umask 077
gpg --armor --export-secret-subkeys 'SUBKEY-FINGERPRINT!' > unit-subkey.asc
gpg --armor --export PRIMARY-FINGERPRINT > public.asc            # publish this again (your forge, keyservers)
# Copy unit-subkey.asc to the unit, then:
rm unit-subkey.asc

# For the unit, as its user:
umask 077
mkdir -m 700 /srv/agent/gnupg
GNUPGHOME=/srv/agent/gnupg gpg --import unit-subkey.asc
GNUPGHOME=/srv/agent/gnupg gpg --edit-key PRIMARY-FINGERPRINT trust   # optional: so %G? shows G, not U
rm unit-subkey.asc
```

The `!` exports only that subkey's secret: in the unit's home, `gpg -K`
shows the primary key as `sec#`, present but without its secret. The
exported subkey keeps your passphrase; `GNUPGHOME=/srv/agent/gnupg gpg
--passwd PRIMARY-FINGERPRINT` changes it there, to a new one or to none.
To revoke it later, where your main key lives: `gpg --edit-key
PRIMARY-FINGERPRINT`, select it with `key N`, then `revkey`, and publish
your public key again.

The tradeoff: with a key the unit can use on its own, commits are signed
with no human in the loop. Anything that can run as the unit's user can
sign as you with that subkey until you revoke it. If that's not
acceptable, have the unit commit unsigned (`commit.gpgsign false` in its
own config, so Telchar's rule doesn't stop it), on branches in worktrees
of your repository, and sign its work yourself after review with
[`telchar headless sign`](#signing-an-agents-work-telchar-headless-sign).
The unit won't push unsigned commits itself.

### Signing an agent's work: `telchar headless sign`

```sh
telchar headless sign NAME [BRANCH]
```

For an agent that commits unsigned in git worktrees of your repository
and never pushes ([D101](../DECISIONLOG.md#d101)). `NAME` is a
[headless agent](headless-agents.md): its `agent.json` gives the
repository, the folder of its worktrees and the signing profile, and
`BRANCH` signs only that branch. An agent that signs with its own key
(`"signing": {"by": "agent", ...}`) is refused: there's nothing to
re-sign. `--repo PATH` and `--worktrees DIR` override the agent's; with
both, `NAME` may be left out (`--branch BRANCH` then names the branch).
An agent with several repositories ([D110](decisions/d110.md)) is signed
one repository at a time, each with its own plan, scan and question:
`--repo NAME` or `--repo PATH` picks one of them (a path is matched as a
request's `repo` is: the entry's folder, also through a symlink, or a
folder inside it); a repository not in its list is refused, naming them,
unless `--worktrees DIR` is given too. Without `--repo`, at a terminal,
each of its repositories comes in turn (a failure in one is reported and
the next still comes); a `BRANCH` picks the repository whose worktrees
have it (one in several is refused: name one with `--repo`). When a model
runs it without `--repo`, the one repository with work ready is signed,
and work in several is refused: sign them one at a time with `--repo`.
A locked worktree (`git worktree lock`: a request working in it, or a
lock you set) is reported, not signed, and each worktree is locked while
it's re-signed. With several requests running at once, each worktree
stays locked until the last request working in it ends, so `sign` never
re-signs a branch a request is still committing to; the others are
signed as usual. Its worktrees are found anywhere under its `worktrees/` folder, so
both `worktrees/REPO/TASK` and an older agent's `worktrees/TASK`.
Run it yourself in a terminal, or let
your foreground agent run it: you then approve the plan in its permission
prompt ([below](#when-a-model-runs-it)).

It:

1. **Finds the work:** each worktree under `DIR`, its branch, and the
   branch's base, where it leaves the repository's default branch
   (`origin/HEAD`, else `main` or `master`; `--base REF` to choose). It
   reports, and doesn't sign, a worktree with uncommitted changes or
   leftover files (a `.commitmsg`, even an ignored one), a detached one,
   an empty branch, a branch that's already pushed, wholly or partly (so
   nothing pushed is ever rewritten), and a branch with merge commits,
   which re-signing would flatten.
2. **Shows the plan:** who signs (name, email, key, GPG home), each
   branch's commits and `git diff --stat`, the scan's findings, and with
   a given message the exact message each commit will get, sign-off
   included. At a terminal the whole diff follows in your pager (`$PAGER`,
   else `less`). `--preview` shows the plan and stops there, changing
   nothing.
3. **Scans it:** the diff's added lines, file names, the commit messages
   and the squash message, for the terms you name with `--forbid PATTERN`
   (repeatable, matched without regard to case), and always for AI
   attribution: a `Co-Authored-By` naming an AI or a model, "Generated
   with ..." lines, a `Claude-Session:` trailer and links to AI sessions.
   Any hit stops it, before anything changes, unless you pass
   `--yes-forbidden`.
4. **Gets your go-ahead:** at a terminal, "Sign these?", where only a
   typed `y` or `yes` signs. With no person at a terminal, only a
   single-use approval of this exact plan signs (see below). There's no
   flag to skip either.
5. **Squashes each branch into one commit.** The message is `-m MESSAGE`
   or `--message-file FILE` if given (`#` lines dropped; one message needs
   one branch: name it), else at a terminal `$VISUAL` or `$EDITOR` (else
   `vi`) opens on the commits' messages joined. An empty message stops it.
   `--keep` keeps the commits as they are, with their author dates, and
   needs no message.
6. **Re-signs every commit as you:** your name and email as author and
   committer, your signature, and, when the agent signed off (`git
   commit -s`) any of the branch's commits, a single `Signed-off-by` line
   for you on each, in place of the agent's. The files are exactly the
   agent's. Name, email, key and `gpg.program` come from `--name`,
   `--email`, `--key` and `--gpg-program`, else the agent's saved
   signing profile, else your global git config
   (`user.name`, `user.email`, `user.signingkey`, `gpg.program`), never
   the repository's, which the agent can write; the GPG home is
   `--gnupghome`, else the profile's, else `$GNUPGHOME`. They're passed to every git command
   it runs, so nothing else in your config matters. The repository's
   hooks and the programs its config names don't run.
7. **Verifies it all:** each commit's signature is good (`G` or `U`) and
   made by your key (a subkey of it counts), with your name and email and
   the one sign-off; the branch holds the same files; the worktree is
   clean. On any failure, every branch it moved goes back exactly where it
   was, and it says what failed. A branch the agent moves meanwhile is
   left alone.
8. **Prints the commands to run next,** and runs neither:

   ```
   git -C PATH push -u origin BRANCH
   cd PATH && gh pr create --draft --head BRANCH --base main --fill
   ```

#### When a model runs it

A model's shell running `telchar headless sign` always asks you, in every
agent and under `--auto` (which asks on the terminal or the session's
prompt, or refuses with nobody to ask); no rule, saved approval or
"always" answer lifts that ([details](permissions.md#telchar-headless-sign-always-asks)).
The prompt shows the plan under the command line, in the terminal, the
interactive UI and on a paired phone (the `permission` event's `title`).
With squash, the model gives the message with `-m` or `--message-file`,
and the plan shows it.

Approving it is what signs: once you answer *allow* (once), Telchar's
shell tool gives that one command a single-use approval bound to the
plan's hash: the repository, the worktrees folder, each branch's base and
tip commit, the messages, the signing profile and the scan settings.
The command works out its plan again and signs only if it's the same,
then uses the approval up. It refuses, changing nothing, when:

- it has no approval, or one Telchar didn't give, or one already used or
  expired (an approval lasts until its command ends, ten minutes at most);
- the plan changed after you approved it: a branch moved, the message
  file changed, other arguments or another profile;
- it isn't the whole command: only a single plain `telchar headless sign
  ...` (by name or path) gets an approval. Not one inside a script (`bash
  x.sh`), an alias, `sh -c`, `env`, a pipeline, a list (`telchar
  headless sign ...; other`) or a subshell, or one built at run time
  (`$t headless sign`), or run in the background. Those may still ask,
  but they run without an approval and refuse to sign;
- the approval store is writable from the command, which happens only
  without the sandbox: an approval there could have been forged, so a
  model-run signing needs the sandbox. Run it in your own terminal then.

In the sandbox, the command runs gpg with `--lock-never` (through a
wrapper it makes for the run): GnuPG 2.4 on Linux takes its keyring's
lock by writing a temporary file in the GPG home's folder, which the
sandbox never lets a command write. Listing the key, signing and
verifying only read the keyring. The sandbox itself isn't widened: the
command may still write only `trustdb.gpg` and `random_seed` there, and
the private keys stay out of its reach.

A terminal doesn't count as yours inside the sandbox or in a command
Telchar's shell tool runs, so a model can't make one (`script`) and
answer the question itself. A `telchar --headless` agent never gets an
approval, so it can't sign its own work.

`--preview` changes nothing, so a plain `telchar headless sign ...
--preview` doesn't ask.

**Claude Code's own tools ([D96](../DECISIONLOG.md#d96)).** On the
`claude-agent` provider, Claude Code runs its own Bash tool, under its own
rules, not through Telchar's shell tool. The command there gets no
approval and has no terminal, so it refuses to sign. Run it yourself, or
in a session on another provider.

**What this doesn't stop.** With your key unlocked in its GPG agent, a
model's commands can reach the agent (the sandbox allows its socket), so
a model that ignores Telchar's rule could sign with `git commit -S`
directly. The approval binds `telchar headless sign`, not your key. To
keep a key out of a model's reach, don't leave it unlocked while a model
works, or give signing to a key the model's environment can't use.

## Folders

The run's project is the repository above the folder it starts in (the
nearest `.git` or `.hg`), or that folder itself outside a repository.
Inside it, the default rules allow reading and editing, and the sandbox
lets commands write there. Outside it, every read, write, search or `cd`
needs `external_directory`, which asks, so a headless run refuses it
(unless `--auto`) ([details](permissions.md#paths-outside-the-project)).

So:

- **Start the unit in the repository it works on.** A subfolder of it is
  fine.
- **Or allow the exact folder it needs,** in the unit's config:

  ```jsonc
  { "permissions": [{ "action": "external_directory", "resource": "/srv/agent/shared-lib/*", "effect": "allow" }] }
  ```

  An allow rule for a folder also lets commands write there; one for `/`,
  the home folder or a wildcard never does. A folder commands must only
  ever write, such as a build output, can go in `sandbox.write` instead
  ([settings](sandbox.md#settings)).
- **Worktrees:** `telchar run -w=NAME "..."` makes a new worktree at
  `<repo>/.worktrees/NAME`, detached at `HEAD`, and runs there. It's
  inside the project, so nothing extra needs allowing. Tell the agent
  which branch to create there. A unit started in a linked worktree
  elsewhere can still commit there: the sandbox lets it write that
  worktree's git folders in the main checkout. See [Worktrees](sessions.md#worktrees), and note
  that `telchar worktree remove` refuses a worktree with commits that
  aren't pushed.

## Step limit and resuming

A turn has no step limit unless one is set, as in Claude Code
([D120](decisions/d120.md)): it ends when the model stops calling tools,
an error ends it, or it is stopped. Set one for a run with
`telchar run --max-steps N`, or for an agent with its `steps`
([Configuring agents](agents-and-subagents.md#configuring-agents));
`--max-steps 0` lifts the agent's for that run.

At a limit, the last step has its tools turned off and the model is told
to stop and summarize what's done, what isn't and what to do next. The
run then stops and says so, outside the model's words: stderr gets
`Stopped at the step limit (50 steps). To carry on: telchar run -s ID
"continue"`, `--format json`'s `done` event has `"stopped":
"step_limit"`, and the exit code is 3. A run never asks to go on, with or
without a terminal. (The terminal UI asks instead, Yes going on for
another block of steps: see [Asks](interactive-ui.md).)

A model that would end a turn without replying (no text at all, often
after its tool calls failed) is asked once, out of sight, to say what it
found or why it couldn't finish; that takes a step from the budget. It
isn't asked again in the same turn, nor after a stop or an error, and
the forced last step is never asked
([D90](../DECISIONLOG.md#d90)).

To cap a unit's turns, set a limit for the agent it uses:

```jsonc
{ "agents": { "build": { "steps": 500 } } }
```

To carry on after the limit, continue the session:

```sh
telchar run --session SESSION-ID "continue"   # the id from the run's done event or usage log
telchar run -c "continue"                     # the latest session in this folder (not an archived one)
```

The session keeps its full history, and the new turn gets a fresh budget
of steps. Headless agents keep a step limit
([D117](decisions/d117.md)); elsewhere there is none unless you set one.

A headless agent's answer to a request that stopped at its limit starts
with a line saying so, such as `Stopped at the step limit (200 steps).
Send a follow-up with task NAME to carry on.`, and its sender carries on
with a follow-up request. On Claude Code's own tools the limit is passed
to Claude Code as `--max-turns`. See
[At the step limit](headless-agents.md#at-the-step-limit)
([D117](decisions/d117.md)).

## Attachments

`telchar run -f PATH` (repeatable) attaches a file
([`telchar run`](cli.md#telchar-run)). Telchar reads it when the run
starts:

- an image, PDF or video, recognized by its content, is sent for the
  model to see, fitted to the [media limits](configuration.md#media-limits);
- any other file must be text, and goes into the message as a `<file
  path="...">` block;
- every file is checked first: one that's missing, a folder, a FIFO or
  other special file, over 20 MiB, can't be read, or isn't text or media
  stops the run before anything is sent, with exit code 1 and a message
  naming the file and why. A symlink is followed and its target checked;
- a [secret file](permissions.md#secret-files), or a symlink to one, stops
  the run too, `--auto` or not, unless an allow rule names it.

Pass `-f` only paths you chose yourself.

A program running Telchar for another agent should hand the run each
attachment with `-f`; see [tailbus](tailbus.md#attachments).

## Secrets and the sandbox

What stays protected in a headless run:

- **Secret files** (`~/.ssh`, `~/.aws`, `~/.gnupg`, `.env` files, Telchar's
  own keys and config, …) ask before the agent reads them, so a headless
  run refuses them. `--auto` approves those reads, the `read` tool's
  included ([Secret files](permissions.md#secret-files)).
- **Protected paths** (private SSH and GPG keys, cloud credentials,
  Telchar's keys and config, the keychain on macOS, tailbus's store) can't
  be read or written by any command the agent runs, `--auto` or not,
  while the sandbox is on ([Read](sandbox.md#read)).
- **Credentials in the environment** don't reach commands: provider key
  variables, any variable named like a key, token or password, and the
  variables your config uses for a credential are removed
  ([What commands see](configuration.md#what-commands-see-of-your-environment)).
  `SSH_AUTH_SOCK` and `GNUPGHOME` stay, so signing works. `shell.env.pass`
  in the global config passes one through on purpose.

With `--auto`, deny reads of the unit's key files and edits to the unit's
config folder. A `read` deny rule with an absolute path is also protected
from commands:

```jsonc
{
  "permissions": [
    { "action": "read", "resource": "/srv/agent/gnupg/private-keys-v1.d/*", "effect": "deny" },
    { "action": "read", "resource": "/srv/agent/secrets/*", "effect": "deny" },
    { "action": "edit", "resource": "/srv/agent/home/.config/telchar/*", "effect": "deny" }
  ]
}
```

Name the files themselves, as above, rather than a whole `~/.ssh` or GPG
home: a deny there would also keep commands from `known_hosts` or the
public keyring, which `ssh` and `gpg` need.

Where the provider key goes, best first:

- **The unit's own saved keys:** `telchar auth login PROVIDER --home
  /srv/agent/home` writes the unit's `auth.json`
  ([Saved keys](configuration.md#saved-keys)).
- **The provider's variable** in the unit's environment
  (`ANTHROPIC_API_KEY` and so on), or `{env:NAME}` or `{file:PATH}` in its
  config ([Substitution](configuration.md#substitution-env-and-file)).

Never put a key in a repository. Never put a key in
`TELCHAR_CONFIG_CONTENT`.

The sandbox needs `sandbox-exec` on macOS and Landlock on Linux. Some
containers and CI runners hide Landlock, and then Telchar refuses to run
the agent's commands at all. `telchar debug sandbox` says whether the
machine can sandbox; `"sandbox": {"unsupported": "run"}` runs commands
without it, with a notice ([Machines that can't
sandbox](sandbox.md#machines-that-cant-sandbox)). Then nothing protects
those paths from commands: don't combine it with `--auto`.

## Output and exit codes

For scripts ([`telchar run`](cli.md#telchar-run)):

- `--output final` prints only the final answer on stdout. Tool activity
  and notices go to stderr.
- `--format json` prints one JSON object per event. The last is `done`,
  with the session id, title, usage and `error` (`null` when the run
  succeeded), also when the model fails or the run is stopped. A run that
  fails before it sends anything prints no `done`
  ([details](cli.md#telchar-run)).
- `--usage-log PATH` appends a line per model step and tool call, each
  with the session id.

| Exit code | Meaning |
|---|---|
| 0 | The turn finished. The model may still have been refused things: read the answer. |
| 1 | An error: before anything was sent (an unknown model, no key, a `-f` file it can't read, `-c` with nothing to continue, starting in the home folder or `/`), from the provider, or the run was stopped (the first Ctrl-C or SIGTERM). The reason is on stderr. |
| 2 | A flag Telchar doesn't know, or a value it can't parse (an unknown `--format` or `--output`). |
| 3 | The turn stopped at a step limit that was set (`--max-steps` or the agent's `steps`), after its summary ([Step limit and resuming](#step-limit-and-resuming), [D120](decisions/d120.md)). |
| 130 | A second Ctrl-C or SIGTERM while the first was being handled. |

Sessions:

- `TELCHAR_DB=PATH` keeps the unit's sessions in their own database, apart
  from anyone else's; `-c` continues the latest one there for the same
  folder.
- `--archived` keeps a run's session out of session lists and `-c`, even
  when it fails. Continue one with `-s` and its id.
- When a run ends, its database file alone holds it and can be copied.
  [Auditing a run](tailbus.md#auditing-a-run) shows how to read one.

## Checklist

1. **User and HOME.** Make an OS user for the unit, with its own `HOME`
   and a working folder that's a repository or a folder of its own, never
   the home folder or `/`.
2. **Config.** In its global config folder: `"model"`, the
   `permissions` it needs, `agents.<id>.steps` if its work is long, and
   `deny` rules for anything it must never touch, above all if it runs
   with `--auto`. Check with `telchar debug config` as the unit.
3. **Key.** The provider key in the unit's `auth.json` (`telchar auth
   login PROVIDER --home ...`), or its environment; never in a repository
   or `TELCHAR_CONFIG_CONTENT`.
4. **Git identity.** `user.name`, `user.email`, `user.signingkey`,
   `commit.gpgsign` in the unit's git config, and the sign-off rule in its
   `AGENTS.md` if the project uses a DCO.
5. **Signing.** A signing subkey in a GPG home just for the unit;
   `GNUPGHOME` in the unit's environment; `gpg` on its `PATH`; its agent
   started outside Telchar with `gpg-connect-agent /bye` at every start-up,
   and the key unlocked (or passphrase-free) with cache TTLs that outlast
   the work.
6. **Sandbox.** `telchar debug sandbox` as the unit says commands will be
   sandboxed, and shows the write folders and protected paths.
7. **Sessions.** `TELCHAR_DB` for the unit's own database; `--archived`
   if its runs shouldn't show in lists.
8. **Output.** `--output final` or `--format json`, and `--usage-log` for
   cost and audit.
9. **Try it** by hand with the unit's environment and no terminal
   (`setsid -w` on Linux, or from the service itself), and check its exit
   code, its answer and `git log --format='%h %G? %GF' origin/main..HEAD`
   (each line `G` or `U` and the unit's subkey fingerprint).
