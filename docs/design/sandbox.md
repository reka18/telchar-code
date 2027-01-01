# Design: an operating-system sandbox for shell commands

Status: **steps 1 and 2 of the [Order](#order) built** (unreleased, for
1.0.0): Seatbelt on macOS; Landlock, seccomp (`network: "none"`) and
`no_new_privs` on Linux; the failure-to-prompt rerun; the settings;
`telchar debug sandbox`; the `sudo` refusal; command templates'
`` !`cmd` `` in the sandbox ([below](#command-templates)); removing the
session temp folders ([below](#session-temp-folders)); Code Mode's helper
in the sandbox ([below](#code-mode)); a worktree's `start` command in the
sandbox ([below](#worktree-start-commands)). Not built yet: the proxy and
`allowlist`, Landlock's TCP rules, the network-namespace fallback, and
sandboxing language servers, formatters and MCP servers. What's built is
documented in [docs/sandbox.md](../sandbox.md). Ray asked for it on
2026-11-27, for macOS and Linux, **on by default: you opt out, never in.**

Where the build settled what this plan left open (see the pull request for
the reasons):
- removing the package caches is `"caches": false`;
- `"allowlist"` refuses commands until the proxy exists;
- the failure-to-prompt rerun is always asked, even where a rule allows the
  folder, and offers one folder per command;
- Rustup's toolchains aren't a default write folder; `CARGO_TARGET_DIR` is
  when set; GPG's `trustdb.gpg` and `random_seed` are writable, in the
  environment's GPG home and in a `GNUPGHOME` the command line sets, whose
  private keys are protected too, unless the home is inside a write folder,
  where it's just files in that folder; a GPG lock file or socket refused
  anywhere is never offered as a folder, and the note names the home its
  path is in (hostile values refuse the command;
  [D15](../../DECISIONLOG.md#d15));
- a linked worktree's git folders are writable;
- `/tmp`, macOS's per-user temp folder and `/dev/shm` aren't writable by
  default;
- on macOS, `/bin/ps` (setuid) runs outside the sandbox;
- a command template's `` !`cmd` `` runs in the same sandbox as the `shell`
  tool's commands, and a refusal isn't offered as a rerun
  ([D47](../../DECISIONLOG.md#d47));
- a session's temp folder is removed once nothing uses it, and folders
  left by a crash are swept ([D48](../../DECISIONLOG.md#d48)).
- Code Mode programs have no direct way out of the interpreter; the
  helper also runs under a stricter policy of its own where commands are
  sandboxed, and isn't refused where they can't be
  ([D54](../../DECISIONLOG.md#d54));
- a worktree's `start` command runs with the policy a `shell` command in
  the new worktree would get, a refusal fails it without a rerun, and an
  unsupported machine refuses it before the worktree is made
  ([D55](../../DECISIONLOG.md#d55)).

## Why

Telchar decides whether a shell command may run by analysing its text: the
programs it names, their options, redirects, `cd`s. That's precise and
explains itself, but it can only check what it understands. The
`git -C ../other` and `rm ../other/f` gaps (PR #42) were exactly that: options
and programs the analysis didn't know. An interpreter script that computes a
path, or a program nobody listed, can still write wherever you can.

A sandbox closes the class rather than each case. The kernel enforces where
a command may write and what it may connect to, whatever the command line
looks like. Codex CLI (Seatbelt on macOS, Landlock and seccomp on Linux) and
Claude Code (Seatbelt and bubblewrap) do the same.

The command analysis stays. It still decides what to ask about and explains
why. The sandbox is the floor under it: something the analysis misses fails
at the kernel instead of succeeding.

## What it covers

- **Sandboxed:** every command the agent runs through `shell`, including
  background jobs, and the processes they start; and a command template's
  `` !`cmd` `` ([below](#command-templates)); a worktree's `start` command
  ([below](#worktree-start-commands)); and Code Mode's helper process, with
  a policy of its own ([below](#code-mode)).
- **Not sandboxed:**
  - your own terminals (the TUI's, `serve`'s and the phone's remote
    terminal, which are yours, not the agent's);
  - language servers, formatters and MCP servers, which you configure
    yourself (a later phase could add them);
  - Telchar's own processes.

## The policy

### Files

| | Default |
|---|---|
| **Write** | The project folder, nested worktrees (`.worktrees/`) included; the session's own temp folder (`TMPDIR` is set to it); Telchar's scratch and tool-output folders; and folders you approved for writing (an `external_directory` rule with write access, or an answer in the dialog), for that command. |
| **Read** | Everywhere, except the protected paths below. Reading outside the project is still governed by permissions; the sandbox only adds the protected list. |
| **Never read or written** | The secret-file guards' paths: `~/.ssh` (keys; `known_hosts` and `config` stay readable), `~/.aws`, `~/.gnupg` private keys, `~/.netrc`, `~/.docker/config.json`, `~/.kube/config`, the keychains, Telchar's `auth.json`, `mcp-auth.json`, `remote-key`, `remote.db` and its runtime folders, and tailbus's store (D70). Also anything a `deny` rule names. |

Git, SSH and GPG still work, through their agents rather than their key
files:
- connecting to `SSH_AUTH_SOCK` and the GPG agent's socket is allowed;
- `git commit -S`, `git push` over SSH and `ssh` itself work as long as the
  key is in an agent.

A command that needs a protected file fails, and the error says why.

### Network

| Mode | What commands may reach |
|---|---|
| `all` | Anything, as today. |
| `allowlist` | Hosts on a list, through a local proxy Telchar runs (HTTP and HTTPS by `CONNECT`, plus SOCKS5 for other TCP). Everything else is refused. |
| `none` | Nothing but local Unix sockets (agents, the shell daemon). |

- `HTTP(S)_PROXY`, `ALL_PROXY` and `NO_PROXY` are set to the proxy in
  `allowlist`. A program that ignores them can't connect directly, because
  the sandbox only allows the proxy's port.
- The default list covers package registries and source hosts (crates.io,
  npm, PyPI, Go's proxy, GitHub, GitLab), your configured providers and MCP
  URLs, and `sandbox.network.allow`.
- A connection to a host not on the list asks, like any permission, with
  once, always (saved per project) or reject. A headless run refuses it.
  (The planned ask channel, [relay-asks.md](relay-asks.md), would let it
  ask instead; it isn't built.)

### When a command needs more

A command the analysis already let through, that then needs something the
sandbox refuses, fails with the sandbox's error. Telchar reads that error
and offers the matching permission: for example "write to ../other". If you
allow it, the command runs again with that one grant added, for that run
only, or saved if you answered "always". A headless run without an ask
channel just reports the error.

### Command templates

A slash command's template can hold `` !`cmd` ``, run when the command is
expanded, before the prompt is sent. A command file can come from the
repository, so its commands get what the `shell` tool's get, no more:

- **The same checks first.** Each goes through the `shell` tool's
  permission checks (the commands it runs, the folders it reaches, what it
  writes, the secrets it reads), and nothing runs unless every one is
  allowed. A deny refuses, an ask asks.
- **The same sandbox.** Each runs with the policy a `shell` command in
  that session would get: the same write folders (folders approved for it
  by those checks included), protected paths and network, and the
  session's own `TMPDIR`. The session's `sandbox` settings apply.
- **The same refusals.** A machine that can't sandbox refuses them
  (unless `unsupported: "run"`), and so does `sudo` inside the sandbox.
- **No failure-to-prompt rerun.** When the sandbox refuses a write or a
  read, the error stays in the command's output, followed by a line saying
  what was refused; the command isn't run again. Expanding a template isn't
  a tool call: its output is already part of the prompt, a rerun would
  repeat everything the command did before the refused step, and a
  headless `telchar run /cmd` has nobody to ask. The model sees the
  refusal and can run the command with the `shell` tool, which offers the
  folder. To give a template's commands a folder up front, allow it with an
  `external_directory` rule or `sandbox.write`.

### Code Mode

Code Mode runs model-written JavaScript in a child copy of the binary
(Boa, with CPU, memory and time limits). What a program can reach directly,
without a tool call, was checked against the interpreter and is held by
`codemode/escape_tests.rs`, each attempt in the helper and on a thread:

- **Files, processes, network, environment, native modules: none.** Boa
  has no host APIs. The globals are ECMAScript's plus Code Mode's own, all
  on a list the tests check, so a new global (from Boa or from Code Mode)
  fails until it's reviewed. No `require`, `process`, `Deno`, `Bun`,
  `WebAssembly`, sockets or timers.
- **`import()`** goes to Code Mode's own loader, which makes `url`, `util`,
  `buffer` and `crypto` from those globals and loads nothing else. Boa's
  `SimpleModuleLoader`, which reads JSON files from disk, is never
  installed; with it swapped in, the file tests fail (a program reads a
  file through `import(path, {with: {type: "json"}})`).
- **The only way out is `__call`**, which the session runs as a tool call
  (`fetch` as the `webfetch` permission), with its permission checks; a
  `shell` call runs in this sandbox.
- **The helper starts with an empty environment**, so API keys in
  Telchar's environment never reach it.

There was no gap, so nothing in the interpreter changed. But Boa is a large
engine with `unsafe` code; a bug in it could let a program run native code
in the helper, which then had all of your access. So the helper now runs in
the sandbox too, wherever the session's commands are sandboxed, with a
stricter policy than a command's, since it needs nothing from the system:
no writes, network `none` (local Unix sockets only, as for commands), reads
everywhere but the protected paths (a `read` deny rule's included).
`codemode/sandbox_tests.rs` stands for such native code with a helper that
tries to write a file, read a protected one, connect to a local listener
and start a shell that writes a file: without the sandbox each works, with
it each fails.

- **`"enabled": false` or a machine that can't sandbox:** the helper runs as
  before, unsandboxed, and the engine is the only boundary. Code Mode isn't
  refused there as commands are: it had no direct gap, and its programs'
  commands go through `shell`, which is refused.
- **`"network": "allowlist"`** refuses commands, but not the helper: its
  policy has no network anyway.
- **Without a helper** (a library user who doesn't register one), programs
  run on a thread, which can't be sandboxed apart from its process.

### Worktree start commands

`worktree.start` is your config, but it runs in a fresh checkout: `npm
install` runs the packages' scripts, `pip install -e .` the project's
`setup.py`. It ran unsandboxed, so a repository's scripts could write
anywhere you can. Now it runs with the policy a `shell` command in the new
worktree's session would get:

- writes to the worktree and its git folders, the package caches,
  `sandbox.write`, folders an `external_directory` allow rule in your config
  names, and a temp folder of its own (`worktree-start-<random>` in the
  sandbox's root, removed when it ends); not the main checkout;
- reads everywhere but the protected paths; the network per
  `sandbox.network`; the same `sandbox` settings, from the loaded config.

Saved "always" approvals aren't included: there's no session yet, and they
belong to one's project.

- **A refusal fails the command.** The message names the path and the
  folder, and says to add it to `sandbox.write` or allow it with an
  `external_directory` rule; for a protected path it says so, and for
  `network: "none"` it says the network was off. It isn't run again outside
  the sandbox and nobody is asked: making a worktree isn't a tool call
  (`telchar worktree create` and `--worktree` have no session to ask
  through), and a rerun repeats what ran before the refusal. The worktree
  stays, as for any failed start command.
- **A machine that can't sandbox** (without `"unsupported": "run"`) and
  `"network": "allowlist"` refuse it before anything is made, so no
  half-made worktree is left. Without a start command nothing is refused.
- **`"enabled": false`** runs it unsandboxed, as before.
- Its stdout still goes to the terminal; its stderr is passed on as it comes
  and the last 64 KiB kept, to read what the sandbox refused.

### Session temp folders

Each session's commands get a temp folder of their own (`TMPDIR`), in one
root per user: `telchar-sandbox-<uid>/<session>` in the system temp
folder. Commands may write their session's folder, not the root, so they
can't reach another session's folder.

**When it goes.** A folder lasts while anything may still run a command
with it:
- the session's commands, held by its jobs (which a rebuilt session takes
  over) from its first sandboxed command until the session is gone and
  its last command, background jobs included, has exited. A background job
  outlives the turn that started it, so it keeps the folder; when the
  session ends its jobs are stopped, and the folder goes once they have;
- a command the shell daemon runs, until it exits, so a command handed over
  to the next `serve` keeps its folder.

The same session can be open in several processes at once (the TUI,
`serve`, ACP, a resumed session): each holds the folder, and it goes when
the last lets go. A process a command detached from its process group on
purpose isn't tracked.

**How.** Each folder has a lock file in `<root>/.locks/`. A holder takes a
shared `flock` on it before making the folder, and checks after locking
that the file is still the one at that path. Letting go releases the lock
explicitly (a process another thread is just starting holds a copy of the
descriptor until it runs its program) and then tries an exclusive lock
without waiting: if it gets one, nothing else holds the folder, and the
folder and its lock file are removed under that lock.

**After a crash.** A crashed process's locks go with it. The first
sandboxed command of each process sweeps the root: every folder whose lock
it can take, or that has no lock file, is removed, and so are lock files
whose folder is gone.

**What's never removed:** anything outside the root, or the root itself
when it is a symlink or another user's; an entry that is a symlink, not a
folder, another user's, or not named like a session folder; a folder whose
lock file is a symlink or another user's. Removal doesn't follow a symlink
inside a folder.

**The lock files are protected on macOS** (a command can't read, lock or
delete them). On Linux they aren't: Landlock can only refuse a path by
listing everything around it, here every entry of `/tmp`, for every
command. A command there could hold a lock, which at worst keeps a folder
from being removed, or makes another session's first command fail after
ten seconds with a message saying the folder stayed locked.

Folders made by a build from before this (`telchar-sandbox-<uid>-<session>`
directly in the temp folder) aren't in the root and aren't swept.

## Settings

**On by default, opt-out.** Every session sandboxes its commands wherever
the machine supports it, in the terminal and headless alike, with no setting
needed. Turning any of it off is a deliberate choice in your own config:
`"sandbox": {"enabled": false}` for everything, `"network": "all"` for the
network alone, or `"write": [...]` for one more folder. Telchar says once
per session when the sandbox is off, so it's never off unnoticed.

Global config only (and per-repo files in the global folder). Never from a
repo:

```jsonc
"sandbox": {
  "enabled": true,              // the default; false opts out
  "network": "all",             // the default to start; "allowlist" | "none" tighten it
  "allow": ["internal.example"],// extra hosts for "allowlist"
  "write": ["~/scratch"],       // extra folders commands may always write
  "unsupported": "refuse"       // the default; "run" opts out on a machine that can't sandbox
}
```

- **A machine that can't sandbox** refuses to run agent commands, in the
  terminal and headless alike, unless you opt out with `"unsupported": "run"`
  (Ray, 2026-11-27). The refusal says why and names the setting. Nothing
  ever runs unsandboxed by surprise.
- **The network starts at `all`** (Ray, 2026-11-27): only files are
  restricted by default to begin with. `allowlist` and `none` are there to
  tighten it, and the default may move to `allowlist` later.
- **Package caches outside the project** (`~/.cargo/registry`, `~/.npm`,
  `~/.cache/pip`, `~/go/pkg`, and the like) are writable by default (Ray,
  2026-11-27), as part of the `write` defaults. Docs say how to remove
  them.
- `telchar debug sandbox` prints the policy a command in this folder would
  get, and whether this machine supports it.

## How

### macOS: Seatbelt

- Each command runs under `/usr/bin/sandbox-exec -p <profile>`. The profile
  is generated per command in Seatbelt's profile language: deny by default
  for writes and network, allow reads except the protected paths, allow
  writes to the folders above, allow outbound only to the proxy's port in
  `allowlist`, and allow the agent sockets.
- `sandbox-exec` is marked deprecated but is still shipped and used by
  Chrome, Codex CLI and Claude Code. If Apple removes it, Telchar treats
  the machine as unsupported (the `unsupported` setting applies) rather than
  running unsandboxed silently.
- Whether `sandbox-exec` works is checked when a decision needs it (not
  with `enabled: false` or `allowlist`), off the async workers: 10 seconds a
  try, two tries, the check's process group killed and reaped after each.
  A missing or failing `sandbox-exec` is unsupported, as above (the
  `unsupported` setting applies; kept for the process). Two tries without
  an answer are *unanswered* instead: Telchar doesn't know, so commands and
  Code Mode are refused whatever `unsupported` says, and that answer is
  kept for a minute, then checked again. Callers at the same time share
  one check (#523).
- Paths are canonical (`/private/var` and so on), and the profile is built
  with escaping Telchar controls, never from command text.

### Linux: Landlock, seccomp, namespaces

- **Files: Landlock** (kernel 5.13+, no root, no extra binary), applied in
  the child before `exec`:
  - read everywhere except the protected paths;
  - write only to the folders above.

  Landlock can't deny a path inside an allowed tree. So the protected
  paths, which are all outside the project, are left out of the read tree
  by building it from the top-level folders minus those.
- **Network:**
  - `none`: a seccomp filter refuses `socket()` for every family but Unix.
  - `allowlist` on kernel 6.7+: Landlock's TCP rules allow connecting only
    to the proxy's port.
  - `allowlist` on older kernels: a new network namespace (`unshare`, with
    an unprivileged user namespace) with only loopback, plus a small relay
    into the proxy.
  - Where neither works, `allowlist` is unsupported on that machine.
- **Process:** `PR_SET_NO_NEW_PRIVS` is set, so setuid binaries (`sudo`)
  can't gain privileges inside the sandbox. `sudo` therefore needs the
  askpass path ([askpass.md](askpass.md)) to run unsandboxed. That's a
  deliberate, visible step: the askpass prompt shows the command, and
  approving it runs that one `sudo` outside the sandbox.
- **Unsupported:** no Landlock (old kernel, disabled LSM), WSL1, some
  containers. `telchar debug sandbox` says which.

## Compatibility

Things that should keep working, with tests:
- builds and tests that write to `target/`, `node_modules`, `.venv` and the
  like, inside the project;
- caches outside it: `~/.cargo/registry`, `~/.npm`, `~/.cache/pip` and
  `~/go/pkg`. These are on a default write list
  (`sandbox.write` defaults), since package managers need them. Docs say how
  to remove them.
- `git` commit, signing via the agent, push and fetch over SSH and HTTPS;
- Docker through its socket (asks once, since it's root-equivalent);
- `ssh` with an agent; the shell daemon's PTYs.

## Order

1. **macOS:** files and network `all`/`none`, with the failure-to-prompt
   step, `debug sandbox` and the settings.
2. **Linux:** Landlock files, seccomp `none`, `no_new_privs`.
3. **The proxy and `allowlist`** on both, plus Landlock TCP rules and the
   namespace fallback.
4. **Later:** language servers, formatters and MCP servers.

## Tests

- **The escape tests:** commands that the analysis can't see write outside
  the project, and each fails in the sandbox on both systems, even with
  every permission rule allowing it:
  - an interpreter script computing a path;
  - an unknown program;
  - `git -C` with a computed folder;
  - a symlink planted inside the project pointing out;
  - a hard link;
  - `mv` of the project folder itself.
- **Protected paths:** reads of each are refused. `git commit -S` and
  `ssh` through agents still work.
- **Network:**
  - `none` refuses TCP and UDP;
  - `allowlist` allows listed hosts and refuses others, including a direct
    connection that ignores the proxy;
  - an unlisted host asks, and is refused headless.
- **Failure to prompt:** a refused write offers the right permission, and
  re-runs with only that grant.
- **Command templates:** a template's command can't write outside the
  policy or read a protected path, gets the session's `TMPDIR`, keeps an
  approved folder, follows `network: "none"`, `enabled: false` and an
  unsupported machine's refusal, refuses `sudo`, and a deny still refuses
  it first.
- **Code Mode:** each capability tried from a program (files, `import()`
  of files and native modules, processes, sockets, environment, indirect
  routes through `eval` and `Function`), in the helper and on a thread;
  the list of globals; a bounded property over random module names; the
  helper's empty environment; native code in a rogue helper confined by
  the sandbox (and not without it); programs, limits and many helpers at
  once under it.
- **Worktree start commands:** a repository's script can't write outside
  the worktree or into the main checkout, and isn't run again; stand-ins
  for `npm install`, `cargo fetch`, `pip install -e .` and `git commit`
  work; caches writable unless `caches: false`; an unsupported machine and
  `allowlist` refuse before anything is made; `enabled: false` and
  `unsupported: "run"` run it unsandboxed; `network: "none"` is followed;
  rules and `sandbox.write` add folders and a deny wins; its own
  `TMPDIR`, removed after; unicode and spaces; a refusal after a flood of
  output; every settings combination; many at once.
- **Session temp folders:** a held folder survives a sweep, in this
  process and while another process holds it; letting go removes it, and
  a crash leaves it to the next sweep; a background job keeps it until it
  ends, and a daemon command until it exits; the sweep never follows a
  symlink or leaves the root; a command can't touch the lock files or the
  root; unicode paths, missing folders, concurrent sessions, and a stress
  run of holders racing sweeps.
- **Unsupported machines:** with no setting, commands are refused, in the
  terminal and headless, and the error names `unsupported: "run"`. With
  `"run"`, they run unsandboxed with the once-per-session notice.
- **The defaults:** network `all`, and package caches writable.
- **Compatibility:** the list above, on both systems.
- **Repo config can't touch it:** a repo can't set `sandbox.*`, and per-repo
  files in the global folder can.
- **On by default:** a session with no `sandbox` settings at all is
  sandboxed, in the terminal and headless. Each opt-out (`enabled: false`,
  `network: "all"`) works and gets the once-per-session notice.

## Decided

Ray, 2026-11-27:
1. **On by default:** you opt out, never in.
2. **Network:** `all` to start. Files are the first restriction.
3. **Package caches outside the project:** writable by default.
4. **A machine that can't sandbox:** commands are refused unless you opt
   out with `unsupported: "run"`, in the terminal as well as headless.
