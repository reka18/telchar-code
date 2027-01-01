# Sandbox

Every shell command the agent runs goes through two checks. The first is
Telchar's own analysis of the command line (see
[Permissions](permissions.md#shell-commands)): it decides what to ask you
about and explains why. The second is an operating-system sandbox under the
command: the kernel refuses a write outside the folders the command may
write, whatever the command line looks like. A script that computes a path,
a program Telchar doesn't know, or `git -C` with a folder only known at run
time can't write outside the project, even when every permission rule
allows it.

The sandbox is on by default. You can turn it off in your own config, but a
repository can't.

## What's sandboxed

- Every command the agent runs with the `shell` tool, in the foreground or
  the background, and every process it starts.
- Commands run in the shell daemon of `telchar serve` the same way.
- A command template's `` !`cmd` `` (see
  [Skills and commands](skills-and-commands.md)): it runs with the policy a
  `shell` command in that session would get. See
  [Command templates](#command-templates) below.
- A worktree's `start` command (`worktree.start`, see
  [Sessions](sessions.md#worktrees)): it runs with the policy a `shell`
  command in the new worktree would get. See
  [Worktree start commands](#worktree-start-commands) below.
- [Code Mode](mcp.md#code-mode)'s helper process, with a stricter policy of
  its own. See [Code Mode](#code-mode) below.

Not sandboxed:

- your own commands: `!command` at the prompt, and the terminals of the
  TUI, `serve` and a paired phone;
- language servers, formatters and MCP servers, which you configure
  yourself;
- Telchar itself.

## What a command may do

### Write

Only to:

- the project folder (the repository root, or the working folder when that
  isn't in a repository), nested worktrees in `.worktrees/` included;
- for a linked git worktree, its git folders in the main checkout, so
  `git commit` works there;
- the session's own temp folder, which `TMPDIR` points to
  (`telchar-sandbox-<uid>/<session>` in the system temp folder; see
  [The session's temp folder](#the-sessions-temp-folder));
- Telchar's scratch folder and the session's tool-output folder;
- the tools' folders in Telchar's own [package caches](#package-caches);
- a `CARGO_TARGET_DIR` you set, which is where your builds go, not a
  package cache;
- with `"caches": true`, your own package caches (see
  [Package caches](#package-caches));
- GPG's `trustdb.gpg` and `random_seed`, which `gpg` opens for writing to
  check a signature or a key, in its home folder (see [Agents](#agents));
- the folders in `sandbox.write`;
- folders outside the project you approved for writing: a folder the
  command names that you allowed (`external_directory`), a folder an
  `external_directory` allow rule or an "always" answer names, and a folder
  you allowed when the sandbox refused a write (below).

An approval for a folder you gave for reading, such as an "always" answer to
`ls ../other`, also lets commands write there: the permission rules don't
tell reading from writing apart. Rules for `/`, your home folder or anything
above it, or a wildcard (`external_directory: {"*": "allow"}`), never become
write folders.

### Package caches

Commands don't write your own package caches, as in Claude Code's
sandbox ([D129](decisions/d129.md)). Telchar keeps its own instead, in
`~/.local/share/telchar/caches` (under `$XDG_DATA_HOME` when set): each
sandboxed command (the `shell` tool's, background jobs, a command
template's `` !`cmd` `` and `worktree.start`) gets the variables that put
a tool's cache in a folder of its own there, and may write those
folders:

| Tool | Variable | Folder in `caches/` |
|---|---|---|
| Go | `GOPATH` (its checksum database), `GOMODCACHE`, `GOCACHE` | `go`, `go/pkg/mod`, `go-build` |
| npm | `npm_config_cache` | `npm` |
| pnpm 11 and later | `pnpm_config_store_dir`, `pnpm_config_cache_dir` | `pnpm-store`, `pnpm` |
| Corepack | `COREPACK_HOME` | `corepack` |
| pip | `PIP_CACHE_DIR` | `pip` |
| uv | `UV_CACHE_DIR` | `uv` |
| mage | `MAGEFILE_CACHE` | `mage` |
| Maven | `MAVEN_OPTS=-Dmaven.repo.local=…` (not when the folder's path has a space) | `maven` |

- **Yours win.** A variable already in the command's environment (yours,
  the session's, a plugin's) is kept, and one set on the command line
  (`GOCACHE=… go build`) wins as always. Where you point npm's, pip's or
  Go's module or build cache with your own variable in Telchar's
  environment, that folder stays writable, as before (and as a
  `CARGO_TARGET_DIR` does), unless it's your home folder or above, or
  protected; a folder of yours for Corepack, mage, uv or pnpm is refused
  and offered. A variable written out as the tool's default
  (`GOPATH=$HOME/go`) counts as unset. Your `MAVEN_OPTS` gets
  `-Dmaven.repo.local=…` added unless it names a local repository. Only
  sandboxed commands get these variables: your own `!command`, MCP
  servers, language servers, formatters and hooks don't.
- **Go:** `GOMODCACHE` is set with `GOPATH`, so a module cache set with
  `go env -w` doesn't apply to commands; one in your environment, or your
  own `GOPATH`, does. `go install` goes where it always did: `GOBIN` is
  set to your own (from your environment or `go env -w`), else your
  `GOPATH`'s `bin` (`~/go/bin`), which commands can't write: the install
  is refused and you're offered the folder, as before.
- **Cargo stays where it is:** its home holds your config and
  credentials too. A build with nothing to download needs no question.
  One that has to download is refused once, and you're offered Cargo's
  `registry` and `git` folders together (never its whole home), so one
  answer covers the build; "always" keeps it. When you have no
  `~/.cargo` yet, it's made too once you say yes. `cargo install` asks
  twice: once for the download, once for `~/.cargo/bin`.
- **Gradle** keeps its init scripts and properties in its home with its
  caches, so it isn't moved: a Gradle build is refused, and you're
  offered `~/.gradle`. So is pnpm 10 or older, which reads its store only
  from `npm_config_store_dir` (npm warns about that name), and pnpm's
  lock files in `/tmp`.
- **pnpm** relinks a project's `node_modules` from the new store on its
  next install, and may ask to remove and reinstall them.
- **One folder for every project,** kept between sessions: a dependency
  is fetched once, not once per project. The first build in it fetches
  its dependencies again, and Go builds its standard library once more
  (about 70 MB of build cache); it doesn't start from your own caches,
  so with `"network": "none"` a first build that needs a dependency
  fails until it's fetched once with the network on, or until you set
  `"caches": true`.
- **It grows like any package cache.** Telchar never removes or changes
  anything in it. To clear one, remove its folder, such as
  `rm -rf ~/.local/share/telchar/caches/npm`; Go's module cache is
  read-only, so clear it with `GOMODCACHE=~/.local/share/telchar/caches/go/pkg/mod go clean -modcache`
  (or `chmod -R u+w` first). The tool fetches what it needs again.
- **What Telchar does there:** it makes the folder and the tools' folders
  when they're missing, and nothing else. One that isn't a real folder
  of yours is left out, with its variables.

`"caches": true` puts it back as it was before, so a config copied from
the old sample, which showed `"caches": true`, keeps the old behaviour:
commands may write your
own caches (Cargo's registry and git checkouts and its lock files, npm's
cache, pip's, Go's module and build caches, each where its usual
variable puts it), and get none of these variables. Rustup's toolchains
(`~/.rustup`) are never writable: a toolchain runs outside the sandbox
later, so a command mustn't be able to change one. When a project's
`rust-toolchain.toml` needs a new toolchain, run `rustup` yourself, or add
`~/.rustup` (or your `RUSTUP_HOME`) to `sandbox.write`.

In a [headless agent](headless-agents.md#its-build-caches), `true` counts
as unset: its own caches are in its home, which its commands never write.

### Read

Everywhere, except the protected paths. Reading outside the project is still
governed by the permission rules as before; the sandbox only adds the
protected list, which is never read or written:

- `~/.ssh` (except `known_hosts`, `config`, `config.d/` and public keys
  `*.pub`, which stay readable);
- `~/.aws`, `~/.minisign`, `~/.netrc`, `~/.config/gh/hosts.yml`,
  `~/.docker/config.json`, `~/.kube/config`, `~/.npmrc`, `~/.pypirc`, Claude
  Code's `~/.claude/.credentials.json`;
- GPG's private keys and revocation certificates
  (`~/.gnupg/private-keys-v1.d`, `secring.gpg`, `openpgp-revocs.d`), and
  the same files in a home folder `GNUPGHOME` names outside the folders
  commands may write (see [Agents](#agents)); the public keyring and trust
  database stay readable;
- on macOS, the keychain files (`~/Library/Keychains`,
  `/Library/Keychains`);
- [tailbus](tailbus.md)'s store, where it keeps every agent's messages:
  `~/.local/state/tailbus` (and `$XDG_STATE_HOME/tailbus`, `$TAILBUS_HOME`,
  and the same places for acrbus, which tailbus came from), with its
  database and its `-wal` and `-shm` files, its log, its attachments and
  each bridge's runs. Its socket, `bus.sock`, stays reachable: connecting to
  a socket isn't reading a file, so `tailbus` commands reach the daemon.
  Those that open the store's files themselves fail (see
  [tailbus](tailbus.md#tailbuss-store));
- Telchar's own keys and runtime files: `auth.json`, `mcp-auth.json`, the
  global config files and per-repo files (which can hold provider keys), the
  remote-access key and database, and the shell daemon's and the local bus's
  runtime folders (which hold their tokens); on macOS, also the session temp
  folders' lock files (`telchar-sandbox-<uid>/.locks`);
- anything a `read` deny rule names by an absolute path.

The list comes from the secret-file guards (see
[Permissions](permissions.md#secret-files)). Guards on a file name anywhere,
such as `*.env` and `.git-credentials`, stay with the permission rules: the
sandbox can't refuse them without refusing every project's `.env`.

A protected path is protected whatever way a command reaches it: through a
symlink, `..`, a hard link it tries to make, or a copy. Two things inside
the protected paths stay open:

- **What's readable inside them** (`known_hosts`, a tailbus bridge run's
  own attachments and `TMPDIR`). A command may also look up the folders
  that lead there (`cd`, `realpath`), but not list them.
- **The session's own temp folder** (`TMPDIR`), which is never protected. A
  run that [tailbus](tailbus.md) starts as a bridge has its `TMPDIR` inside
  tailbus's store, and the session's temp folder is made there, so its
  commands write their temp files as anywhere else.

A protected path inside what's readable stays protected. On macOS, the
session temp folders' lock files are protected, and in a tailbus bridge's
run they're in its open `TMPDIR`: a command still can't list or read them.

### Agents

`ssh`, `git` over SSH and `git commit -S` work through their agents rather
than their key files. A command may connect to `SSH_AUTH_SOCK` and to GPG's
agent socket, whatever the network setting. A key must be in the agent: an
agent the command would start itself runs in the sandbox too, and can't read
the key files.

GPG's home folder is `GNUPGHOME` from the session's environment, else
`~/.gnupg`, and also any `GNUPGHOME` the command line sets:
`GNUPGHOME=~/work-gnupg git commit -S`, `export GNUPGHOME=…; git …`, `env
GNUPGHOME=… git …`, written as a plain path (`~` and `$HOME` count; a
relative one only before any `cd`). Each such home outside the folders the
command may write gets the same: its agent's sockets, `trustdb.gpg` and
`random_seed` (never through a symlink), with its private keys and
revocation certificates protected (and, when those are symlinks, what they
point to). Nothing else there is writable: a writable `gpg-agent.conf` could
make the agent run a program outside the sandbox. A `GNUPGHOME` that would
let a command write more is refused before the command runs, with the
reason: `/`, your home folder or above it, a shared temp folder, a protected
path, a symlink to any of these, or, outside the folders the command may
write, a folder that isn't a GPG home (no keyring or `trustdb.gpg`) or whose
`trustdb.gpg` or `random_seed` is a symlink. A value only known when the
command runs (`GNUPGHOME=$(mktemp -d)`) gets nothing.

A home in the project, the session's temp folder or another folder the
command may write (a test's throwaway home) is just files in that folder:
its private keys are **not** protected, GPG works there as in any folder
the command may write, and on macOS a command can make a key there and
start its agent. (Protecting the keys there wouldn't keep them from the
command, which could move the folder they're in, and an agent started in
the sandbox couldn't read them.) Keep keys you care about in a home
outside the write folders, such as `~/.gnupg` or a folder of your own
tools: its keys stay protected. On Linux, GPG puts the agent's socket for
such a home in `/run/user/<uid>/gnupg`, which commands can't write, so its
agent must already be running too.

For any other home, a command can't start `gpg-agent`: the agent's lock
file and socket would go in the home folder, which isn't writable, and an
agent started in the sandbox couldn't read the keys and would keep running
that way after the command, for your own `gpg` too. So the agent must
already be running. When it isn't, the command fails with a note saying so;
start it in your own terminal with `GNUPGHOME=<home> gpg-connect-agent /bye`
(a key with a passphrase also needs it unlocked, as with `ssh-add`) and run
the command again. Telchar never offers a GPG folder for writing,
whether or not someone could be asked; a command that writes anything else
there (`gpg-agent.conf`, `gpg.conf`, a keyring) gets a note that the
folder isn't writable from the sandbox.

The same goes for a home Telchar can't see on the command line, such as
a `GNUPGHOME` set inside a script the command runs. Its keys aren't
protected, so an agent started there in the sandbox could read them. When
GPG is refused one of its lock files (`.#lk0x…`, `pubring.kbx.lock`,
`trustdb.gpg.lock`) or sockets (`S.gpg-agent`) there, the note names the
folder that file is in as the GPG home and says to start its agent outside
Telchar; the folder isn't offered. Any other refused write in the same
command is handled as usual, with the GPG note after it.

A GPG home's private keys are protected only when it's the environment's or
the command line names it. To keep a home's keys out of reach of every
command, add a `read` deny rule for it (`{"action": "read", "resource":
"/path/to/gnupg/private-keys-v1.d", "effect": "deny"}`).

### Network

| `sandbox.network` | What commands may reach |
|---|---|
| `"all"` (the default) | Anything. |
| `"none"` | Local Unix sockets only (agents, the shell daemon, a test's own sockets). TCP and UDP are refused. |
| `"allowlist"` | Not available yet: it needs a proxy Telchar doesn't have yet. Commands are refused with a message saying so. |

### Privileges

A command can't gain privileges: on Linux `no_new_privs` is set, and on
macOS the sandbox refuses to run a setuid program. So `sudo` can't work
inside the sandbox. Telchar refuses a command that runs `sudo` (or `doas`)
before it starts, and adds the same note when one fails because a script
inside it ran `sudo`. A way to enter your password for one command, which
then runs that command outside the sandbox, is planned
([design/askpass.md](design/askpass.md)). Until then, run it in your own
terminal. (`/bin/ps`, setuid on macOS, runs outside the sandbox so it can
list processes; it only prints.)

## When the sandbox refuses a write

A command that fails because the sandbox refused a write outside the folders
it may write fails with the operating system's error (`Operation not
permitted` on macOS, `Permission denied` on Linux). Telchar reads that
error and offers to allow writing to that folder:

```
$ make install (the sandbox refused a write to /opt/tool/bin/tool; allow writing to /opt/tool/bin and run it again)
```

- **Once** runs the command again, with that one folder added, for that run.
- **Always** does the same and saves the folder, as any `external_directory`
  approval is saved (the folder the question names), so later commands
  may write there from the start.
- **Reject** returns the failed command's output, with a line saying what
  the sandbox refused and which folder to add to `sandbox.write` so
  commands may write there from the start.

This is asked even where a rule allows the folder, so a rule allowing
everything can't turn a refused write into a silent second run. A deny rule
still refuses. Telchar offers one folder per command, and never `/`, your
home folder or above it: add a narrower folder to `sandbox.write` instead.
A run with nobody to ask (`telchar run` without a terminal, as a script
runs it, or an automation) doesn't run the command again: the command's
output, which the model sees, says what the sandbox refused and which folder
to add to `sandbox.write` so commands may write there from the start. So
does a second folder refused in the same command. What it names:

- a write under rustup's folder (`RUSTUP_HOME`, else `~/.rustup`): run
  that `rustup` step yourself, or add rustup's folder itself;
- `/`, your home folder or above it: none, add a narrower folder;
- on Linux, a folder that holds a path the sandbox protects (`~/.config`
  holds Telchar's config, for one), which can only be granted as what it
  holds now (see [Limits](#limits)): the new folder the command was making,
  to create yourself and add;
- a folder a deny rule or a policy refuses: nothing. The output says the
  rule refuses it, since `sandbox.write` would get around the rule for
  commands whose paths the checks can't see.

`telchar run --auto` allows the folder for that run, without saving it. A
background command isn't run again: its notification shows the error.

A command that reads a protected path fails the same way, and the output
says the sandbox protects that path.

## Command templates

A slash command's `` !`cmd` `` runs when you run the command, before its
prompt is sent. It's checked by the same permission rules as a `shell`
command first (nothing in the template runs unless every command is
allowed), then runs in the sandbox with the policy a `shell` command in
that session would get: the same write folders, protected paths, network
and `TMPDIR`, and your `sandbox` settings. A machine that can't sandbox
refuses it, as it refuses the agent's commands, and so does `sudo`.

When the sandbox refuses a template command a write or a read, it isn't run
again and you aren't asked: its output, which goes into the prompt, keeps
the error and gets a line saying what the sandbox refused. The model can run
the command with the `shell` tool, which offers the folder. To let a
template's commands write somewhere outside the project from the start,
allow the folder with an `external_directory` rule (see
[Permissions](permissions.md)) or add it to `sandbox.write`.

## Worktree start commands

`worktree.start` comes from your config, but it runs in a fresh checkout of
the repository: `npm install` runs the packages' install scripts, `cargo
build` a crate's `build.rs`, `pip install -e .` its `setup.py`. So it runs
in the sandbox, with the policy a `shell` command in the new worktree's
session would get:

- it may write the new worktree (its git folders in the main checkout
  included, so `git` works there), the folders in `sandbox.write` and the
  folders an `external_directory` allow rule names, and gets the
  [package caches](#package-caches)' variables;
- it gets a temp folder of its own as `TMPDIR`, removed when it ends;
- it reads everywhere but the protected paths, and the network follows
  `sandbox.network`.

It can't write the main checkout (`$TELCHAR_WORKTREE_BASE`), only read
it. `npm install`, `cargo fetch` and `pip install -e .` into a `.venv` in
the worktree work as they are.

When the sandbox refuses it something, the command fails, the worktree stays
where it was made, and the error says what was refused and what to allow:

```
the worktree start command failed (exit status: 1): the sandbox refused a write
to /opt/cache/x, outside the folders it may write. To let it, add /opt/cache to
"sandbox": {"write": [...]} or allow it with an "external_directory" rule in your
config. It wasn't run again outside the sandbox.; the worktree is at …
```

It isn't run again, and nothing asks: making a worktree isn't a tool call,
and a rerun would repeat everything the command did before the refused step.
A machine that can't sandbox refuses it before the worktree is made (unless
`"unsupported": "run"`), and so does `"network": "allowlist"`; with
`"enabled": false` it runs without the sandbox.

## Code Mode

A [Code Mode](mcp.md#code-mode) program can't reach files, processes, the
network, environment variables or native modules itself: the JavaScript
engine has no API for any of them, `import()` loads only the four modules
Code Mode makes from its own globals, and the only way out is a tool call,
which goes through the permission rules (and a `shell` call through this
sandbox) like any other. Its helper process starts with an empty
environment.

Where the session's commands are sandboxed, the helper runs in the sandbox
too, as a floor under the engine in case a bug in it ever let a program run
code of its own. Its policy is stricter than a command's, since a program
needs nothing from the system: it writes nowhere, connects to nothing but
local Unix sockets, and reads everywhere but the protected paths. With
`"enabled": false` or on a machine that can't sandbox, the helper runs
without it, and the engine is the only boundary; Code Mode isn't refused
there, since its programs' commands still go through `shell`, which is.

## The session's temp folder

Each session's commands get their own temp folder, which `TMPDIR` points
to: `telchar-sandbox-<uid>/<session>` in the system temp folder.
`telchar debug sandbox` shows it. Commands can't write the folder above
it, so they can't reach another session's.

Telchar removes the folder once nothing can use it any more: when the
session has ended and the last of its commands, background jobs included,
has exited. A background job that outlives the turn keeps the folder until
it ends, and ending a session stops its jobs. A session open in more than
one place at once (the TUI, `telchar serve`, an editor over ACP, a resumed
session) keeps its folder until the last of them closes it, and a command
the shell daemon runs keeps it until it exits. A program a command
detached from its process group on purpose isn't tracked: its temp folder
can go when the session's other commands are done.

A folder left behind by a crash is removed at the first command of the
next Telchar process. Nothing outside `telchar-sandbox-<uid>` is ever
removed, and symlinks are never followed.

## Settings

In your global config (`~/.config/telchar/telchar.json`), or a per-repo
file in the global folder's `projects/` (see
[Configuration](configuration.md)). Never in a repository: Telchar reads no
config file from a repository, so a repository can't turn the sandbox off or
widen it.

```jsonc
"sandbox": {
  "enabled": true,          // the default; false turns the sandbox off
  "network": "all",         // the default; "none" allows Unix sockets only
  "write": ["~/scratch"],   // extra folders commands may always write
  // "caches": true,        // unset by default: caches in Telchar's folder; true: your own; false: none
  "unsupported": "refuse"   // the default; "run" runs commands anyway where the sandbox can't work
}
```

`allow` (hosts for `allowlist`) is accepted and unused until the proxy is
built.

### Opting out

- `"sandbox": {"enabled": false}` turns it off. Commands then write
  anywhere you can.
- `"caches": true` lets commands write your own package caches again,
  as before [D129](decisions/d129.md), instead of Telchar's.
- `"caches": false` gives them neither: a command that needs a cache
  then fails, and you're offered its folder.
- `"write": [...]` adds folders without turning anything off.

Telchar says once per session, as a notice in the transcript (on stderr,
or as a `notice` event with `--format json`, in a headless run), when
commands run without the sandbox, so it's never off unnoticed.

A sandboxed command, and everything it starts, can tell it's in
Telchar's sandbox, and can't stop being so: on macOS by the system's own
check, on Linux by a seccomp filter the sandbox always adds (a system
call no kernel has fails with its own error). `telchar headless sign`
uses this so that a terminal a model makes inside the sandbox (`script`)
never counts as a person's ([D101](../DECISIONLOG.md#d101)).

## Machines that can't sandbox

macOS needs `/usr/bin/sandbox-exec` (every release ships it; it fails inside
another sandbox). Linux needs Landlock (kernel 5.13 or later with Landlock
enabled) and seccomp. Without them, for example on an old kernel, under WSL1,
or in a container whose seccomp profile hides Landlock, Telchar refuses to
run the agent's commands, in the terminal and headless alike:

```
Not run: this machine can't sandbox shell commands (the kernel has no Landlock …),
and Telchar doesn't run the agent's commands without one. To run them anyway,
add "sandbox": {"unsupported": "run"} to your config.
```

With `"unsupported": "run"`, commands run without the sandbox, with the
once-per-session notice.

Whether the sandbox works here is checked only when the answer matters: not
with `"enabled": false` or `"network": "allowlist"`, and not for a custom
command that runs no `` !`cmd` ``. The first command that needs it checks (on
macOS by running `sandbox-exec`, which normally takes milliseconds), and a
`yes` or `no` is kept until Telchar exits. With `"unsupported": "run"` the
first turn checks too, for the notice; it waits for that a few seconds at
most (a status line shows "Checking the sandbox" after a second), and if the
answer comes later, the notice comes with the next turn.

A check that doesn't answer within 10 seconds is stopped and tried once more.
If that doesn't answer either, Telchar can't tell whether this machine can
sandbox: it refuses the agent's commands, templates' commands and Code Mode's
programs, even with `"unsupported": "run"`, since a busy machine may well
sandbox. That answer is kept for a minute, so commands meanwhile are refused
at once, then checked again. `telchar debug sandbox` says `supported:
unknown` then. The Linux check makes no child process and doesn't wait.

## `telchar debug sandbox`

Prints whether this machine can sandbox commands (and why not), what happens
to commands with the config here, and the policy a command in this folder
would get: the network mode, `TMPDIR`, the write folders, the protected paths
and the agent sockets. `--profile` prints the macOS Seatbelt profile and its
parameters too. Folders an approval adds for one command aren't shown.

## Troubleshooting

- **A build writes outside the project.** Allow the folder when asked
  ("always" keeps it), or add it to `sandbox.write`.
- **`mktemp` fails on macOS.** Without a template, macOS's `mktemp` ignores
  `TMPDIR` and uses the per-user temp folder, which the sandbox refuses like
  any other folder. `mktemp "$TMPDIR/x.XXXXXX"` works; so does allowing the
  folder when asked.
- **`xcrun: error: couldn't create cache file …/xcrun_db-…`** on macOS.
  Xcode's tool shims (`/usr/bin/git`, `make`, `clang` and others) keep a
  cache of tool paths in the per-user temp folder; the sandbox refuses it,
  and they run anyway. The cache stays unwritable on purpose: an entry
  planted there could point a later `xcrun`, outside the sandbox, at
  another program. Telchar doesn't offer that folder for it.
- **Something writes to `/tmp`.** Programs that follow `TMPDIR` use the
  session's temp folder; one that writes to `/tmp` by name is refused, and
  you're offered `/tmp` for that run.
- **`git commit -S` or `ssh` asks for a passphrase or can't find the key.**
  The key must be in the agent (`ssh-add`, or a GPG agent already running
  with the key unlocked). The sandbox protects the key files themselves.
  `gpg: can't connect to the gpg-agent` or `No agent running` means no agent
  is running for that GPG home: start one outside Telchar (see
  [Agents](#agents)), and don't switch to another key or signing method.
- **`gpg: can't allocate lock for '…/pubring.kbx'`** (GnuPG 2.4 on Linux,
  for one). That GnuPG makes lock files next to its keyring even to sign,
  and a command may only write `trustdb.gpg` and `random_seed` in the GPG
  home (a writable GPG folder would let a command change the agent's
  configuration). Keep the keyring in keyboxd (`use-keyboxd` in the home's
  `common.conf`, GnuPG 2.4.1 or later, with keyboxd running), or add
  `lock-never` to the home's `gpg.conf` if nothing else writes that keyring
  at the same time. macOS's GnuPG 2.5 doesn't lock to sign.
- **A tool needs a keychain item.** Keychain files are protected; access
  through the macOS security service follows the keychain's own access
  rules, and `security find-generic-password` and the like ask first (see
  [Permissions](permissions.md#secret-files)).
- **Python's multiprocessing or something else needs `/dev/shm` on
  Linux.** It isn't writable by default; add `"/dev/shm"` to `sandbox.write`.
- **Commands are refused on Linux.** `telchar debug sandbox` says why;
  in a container, Docker's default seccomp profile allows Landlock on recent
  versions, but some runtimes hide it.
- **The sandbox is in the way of something legitimate you can't fix with a
  folder.** `"sandbox": {"enabled": false}` turns it off; Telchar tells you
  once per session that it's off.

## Limits

- On Linux, Landlock can only allow, so reads are granted on the paths that
  cover everything but the protected ones, worked out when the command
  starts. A file created later directly in a folder that holds a protected
  path (your home folder, for one) can't be read by a command that started
  before it existed. Writes are refused inside a protected folder the same
  way.
- The network mode is all or nothing for now; host allowlists come with the
  proxy.
