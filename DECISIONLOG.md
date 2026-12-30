# Decision log

The project was named CodeSmith until 1.0.0; older entries use that name
([D76](#d76)).

Why Telchar is the way it is. Each entry records a decision the
maintainer made, when, the reason, and where the details live. The
changelog's entries link here, so you can go from "what changed" to "why".

**From D102 on, each decision is a file of its own** in
[`docs/decisions/`](docs/decisions/README.md)
([D102](docs/decisions/d102.md)). This file keeps D1 to D101.

If you're asking an AI about this repository, point it at this file first.
Then the design documents in [`docs/design/`](docs/design/) and the linked
pull requests have the details.

- **Ids are stable.** Link to a decision with its anchor:
  `DECISIONLOG.md#d12`.
- **A later decision supersedes an earlier one** by saying so in both
  entries. Old entries stay, so the history reads in order.
- **New decisions get the next id,** and the change that carries one links
  to it from its changelog entry.

## The project

<a id="d1"></a>
### D1. A terminal coding agent written in Rust (2026-11-19)

CodeSmith is a terminal-only coding agent: a CLI, a TUI, the agent loop,
tools, providers, MCP, LSP, plugins and a local server API. There's no
desktop or web app.

- **Why:** the maintainer wanted a properly signed native binary they own.
  It started from OpenCode's design and code, and OpenCode's MIT notice
  stays in `LICENSE`.

<a id="d2"></a>
### D2. No hosted services (2026-11-19)

CodeSmith needs no server of its own:
- no cloud dependency, accounts, telemetry or sharing service;
- the model catalog is bundled, and fetching a newer one is opt-in;
- upgrades come through package managers.

Running a local process, such as the bus broker or the shell daemon, is
fine; this rule is about hosted services. Remote access ([D30](#d30)) uses
relays only after you opt in.

- **Why:** a tool that runs your code shouldn't phone home or stop working
  when a company's servers do.

<a id="d3"></a>
### D3. Plugins are native Rust (2026-11-19)

Plugins implement a Rust trait and are compiled into your own build.
There's no scripting runtime.

- **Why:** no JS runtime to secure or ship, and plugins get the same speed
  and type checks as the rest of CodeSmith.

<a id="d4"></a>
### D4. Described on its own terms (2026-11-24)

The README and docs describe CodeSmith as its own project, not as a port of
or match for OpenCode. The legal notices stay in `LICENSE`.

- **Why:** it has moved well beyond what it first learned from OpenCode.

<a id="d76"></a>
### D76. The project is Telchar (2026-12-01)

> **Partly superseded by [D104](docs/decisions/d104.md) (2026-12-04):**
> the 1.1 date is replaced by 1.0. The old names stop working in 1.0, each
> with a message naming the new one; the one-time move of 0.8's folders
> stays.

CodeSmith is renamed Telchar from 1.0.0, its first release under the new
name. The command is `telchar`; the crates are `telchar`, `telchar-core`
and `telchar-ai`; the Homebrew formula is `reka18/tap/telchar` and the apt
package `telchar`; the repository is `reka18/telchar-code` (the only name
with "code" in it). Folders, files and variables follow: `~/.config/telchar`,
the data folder `…/telchar` with `telchar.db`, `telchar.json[c]`, a
repository's `.telchar/`, `TELCHAR_*`. The phone app is Telchar too
(formerly CodeSmith Mobile; its repository is
`SkepticDogSoftware/telchar-mobile`).

- **The old names work for one release.** On the first run of 1.0, the
  config and data folders move to their new names, with `codesmith.json[c]`
  and `codesmith.db` (and its `-wal`, `-shm`) inside them renamed, so
  logins, sessions and phone pairings carry over. The move takes a lock, is
  safe to interrupt and run again, never overwrites a Telchar folder that's
  already there (Telchar's is used and the old one named in a warning),
  never moves through a symlink, and never touches `~/.telchar`, which
  TxPipe's unrelated `telchar` tool uses. It prints one summary of what
  moved and what to change by hand. CodeSmith never stored anything in the
  system keychain (its keys are in the data folder), so nothing there
  needs carrying over. A repository's `.codesmith/` is not moved (it's
  yours, in version control): 1.0 reads it when there's no `.telchar/`,
  with a notice once per project to `git mv .codesmith .telchar`.
  `CODESMITH_*` variables are read as `TELCHAR_*` when those are unset, with
  a warning naming them, and taken out of the environment so no program
  Telchar starts sees them. From 1.1 the old names are ignored.
- **No `codesmith` command is left.** No shim, alias or transitional
  package. The `telchar` .deb conflicts with, replaces and provides
  `codesmith`, so installing it removes the old package; the tap renames
  the formula; install.sh removes the `codesmith` binary it had put beside
  `telchar` (only once that says it is CodeSmith).
- **0.8 users reinstall once** (`brew upgrade`, `apt install telchar` or
  install.sh); `codesmith upgrade` doesn't cross the rename. Its updater
  replaces the `codesmith` file in place with a binary that must call itself
  `codesmith`, and checks a signature for `codesmith <version> SHA256SUMS`:
  the only bridge would be a `codesmith` binary in the 1.0 release, which is
  the command left behind that this decision rules out. So the 1.0 release
  carries Telchar's names alone, signed `telchar <version> SHA256SUMS`, and
  an old updater refuses it before downloading the binary, changing nothing.
- **Pairing links are `telchar://` from 1.0.0.** The phone app reads both
  schemes from its dual-scheme release (telchar-mobile #110), so the
  machine writes `telchar://` and, for 1.0, still reads `codesmith://`
  (marked for removal in 1.1). The remote protocol's other wire names stay
  as they are for now: the ALPNs `codesmith/pair/1` and
  `codesmith/remote/1`, the media type `application/x-codesmith-events-1`
  and the check code's `codesmith-pair-check/1`. Renaming them would break
  every paired phone; whether and how is a separate change, pending the
  maintainer's confirmation. [D79](#d79) renames them, a hard cut at 1.0.0.
- **Where the old name stays** (the maintainer, 2026-12-01: "Git and other
  historical documents should keep those references. Everything else
  goes."): history (git, released changelog sections, the entries above
  this one in this log); what 1.0.0's upgrade needs and 1.1.0 deletes, each
  line tagged `REMOVE-IN-1.1 (D76)` (or a whole file, on its first line), so
  the removal is a grep; names others own: the remote protocol's wire names
  above (the app team decides any change), the app team's fixtures copied
  byte for byte, and the default relay's host name. A test fails on the old
  name anywhere else.
- **The order:** 1.0.0 migrates and keeps the marked compatibility; it
  waits for the tailbus release with the `telchar` kind (until then `bridge
  init` writes the old kind with `command` naming `telchar`). 1.1.0 removes
  every `REMOVE-IN-1.1 (D76)` line and file, the tap's old formula file if
  it's still there (the tap's `formula_renames.json` stays for good:
  Homebrew migrates only while it exists), and the old package's versions
  in the apt repository; the test's exceptions shrink to history and
  others' names. The app and tailbus drop their old-name aliases on their
  own schedules.
- **Review fixes (2026-12-01):** a folder that can't be moved, or a config
  folder that's a symlink, is used where it is (never a fresh folder beside
  it), with a notice every run; rules and settings naming the old tool
  apply to the new one too, so a deny keeps denying; an old daemon's
  runtime folders are guarded and protected; a `CODESMITH_DB` naming the
  old data folder follows the move.
- **Why:** the name "Codesmith" is taken by a coding-education company and
  an App Store app. The phone app was renamed Telchar, and the project
  follows it.

## Working on CodeSmith

<a id="d5"></a>
### D5. Design before code for anything with choices (2026-11-24)

Features with design questions get a design in `docs/design/`, agreed
before any code.

- **Why:** design mistakes cost far more to undo in code than in a
  document.

<a id="d6"></a>
### D6. Extensive tests on every change (2026-11-20)

Every change carries:
- a regression test shown failing without it;
- negative and security cases (denies still win, untrusted input is
  refused);
- edge cases;
- bounded property tests where code parses input or decides permissions;
- a bounded stress loop for anything timing-sensitive.

Tests are deterministic: gates and deadlines, never fixed sleeps.

- **Why:** several real bugs (shell-scanner bypasses, lost cancels, races)
  were only caught by careful tests and stress runs.

<a id="d7"></a>
### D7. CI on GitHub Actions; signing and releases stay local (2026-11-25)

Every pull request runs `scripts/ci.sh` on Linux x86_64, Linux arm64 and
macOS arm64, and all three must pass. Releases are built, signed and
notarized on the maintainer's own Macs (see `RELEASING.md`). Workflows get
no secrets.

- **Why:** hosted runners are free for open source and catch what one
  machine misses. Keeping signing local means no CI system ever holds a
  key.
- **Supersedes:** an earlier choice (2026-11-20) to run CI only locally.

<a id="d8"></a>
### D8. Squash merges only (2026-11-27)

Pull requests are squash-merged, and `main` accepts only pull requests that
passed CI.

- **Why:** one commit per change on `main`, with a clean history to bisect
  and release from.

<a id="d9"></a>
### D9. Release checksums signed with minisign (2026-11-20)

`SHA256SUMS` is signed with minisign, and the public key is built into
CodeSmith. `codesmith upgrade` and `install.sh` check that signature
before trusting any checksum. The macOS binaries are also signed and
notarized with a Developer ID.

- **Why:** without a signature, anyone who could change a release could
  change its checksums too.

<a id="d49"></a>
### D49. Debian and Ubuntu install with apt, from reka18's repository (2026-11-29)

Each release's two static Linux binaries are also packaged as `.deb` files
(amd64 and arm64) and added to [reka18/apt](https://github.com/reka18/apt),
a signed flat apt repository held in the assets of its `stable` GitHub
release and shared with tailbus and tailhop. `scripts/ship-release.sh` does
it last, after the Homebrew tap; nothing is committed to the apt repository.

- **Why:** Homebrew is rarely used on Ubuntu, and apt is how Debian and
  Ubuntu users expect to install and upgrade. The apt repository's own
  decision log says why it's a release's assets with its own OpenPGP key.
- **Only the released binaries.** `scripts/update-apt.sh` packages the
  published release's Linux tarballs after checking `SHA256SUMS`'s minisign
  signature ([D9](#d9)) and each tarball's checksum, and checks that each
  package holds exactly the released binary. A package is never a second
  build, and it can be made on any Mac with the tag.
- **No dependencies.** The binaries are static musl builds, so one package
  per architecture runs on every Debian and Ubuntu release.
- **The apt key is checked first.** `ship-release.sh` clones the apt
  repository and runs its `publish.sh --check`, which signs a test message,
  in its pre-flight, so a missing tool or a wrong passphrase stops the
  release before it's public.
- **Same bytes on a re-run.** `update-apt.sh` sets `SOURCE_DATE_EPOCH` to
  the tag's commit time. cargo-deb otherwise dates the files with the build
  day, and the apt repository refuses a published version whose bytes
  changed.
- **apt owns the copy.** The package installs `/usr/bin/codesmith`, which
  `codesmith upgrade` already treats as a system package manager's and
  never replaces; it's upgraded with `sudo apt upgrade`.
- **Cost:** releasing needs `cargo-deb`, `gpg` and the apt key's passphrase
  on the signing Mac, asked for at the start (and again at the end if
  gpg-agent has forgotten it). Releases up to 0.8.0 predate the packaging
  and aren't in the repository. The repository keeps the ten newest
  versions, about 25 MB each for CodeSmith.

## Permissions and safety

<a id="d10"></a>
### D10. Secret files always ask (2026-11-20)

Reading files such as `~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.netrc`, git
credentials, `.env` and CodeSmith's own key files always asks for
approval. No saved approval or broad allow rule lifts that.

- **Why:** these are the files a prompt injection would go after first.

<a id="d11"></a>
### D11. A repository's config is never read (2026-11-26)

CodeSmith ignores a repository's `codesmith.json` and `.codesmith/` config
(agents, modes, themes). Per-repo settings live in your own folder,
`~/.config/codesmith/projects/*.jsonc`, matched by `path`, never by git
remote. `AGENTS.md`, skills and commands still load from the repository.
The trust prompt and `codesmith trust` are gone. Design:
[`docs/design/repo-config.md`](docs/design/repo-config.md).

- **Why:** a repository is someone else's input. Its settings shouldn't
  decide where your keys go, what runs, or what the agent may do: before
  this, a cloned repository could add its own `allow` rules. Pi keeps
  providers user-level too.
- **Supersedes:** the per-project trust prompt (2026-11-21).

<a id="d12"></a>
### D12. Saved approvals are per folder (2026-11-27)

"Always" approvals are keyed by the project folder's real path, not the
repository's first commit.

- **Why:** a fork or a crafted repository could copy the first commit and
  inherit your approvals for the original.

<a id="d13"></a>
### D13. Shell commands that reach outside the project ask (2026-11-27)

Options that point a command at another folder ask like `cd` does, for
example `git -C`, `--git-dir`, `env -C`, `make -C` and `npm --prefix`. So
do programs that write files by name, such as `rm`, `cp`, `mv`,
`perl -i` and `curl -o`. A headless run refuses them.

- **Why:** a bridge run reached a sibling repository through `git -C` after
  its file tools were refused. The analysis must not have gaps like that.

<a id="d14"></a>
### D14. Worktrees go inside the repository (2026-11-27)

Separate checkouts go in `<repo>/.worktrees/<name>`, listed in
`.git/info/exclude`, never `.gitignore`. Every agent's prompt says so, and
`worktree remove` refuses work that isn't on a remote (PR #42).

- **Why:** a sibling folder is outside the project, so working there needs
  permissions the agent shouldn't have.

<a id="d15"></a>
### D15. An operating-system sandbox for shell commands, on by default (2026-11-27)

Every agent shell command runs in a kernel sandbox: Seatbelt on macOS,
Landlock, seccomp and `no_new_privs` on Linux.
- **What it allows:** writes go only to the project, a per-session temp
  folder, package caches and approved folders. Key files can't be read.
- **Network:** unrestricted to start.
- **A machine that can't sandbox** refuses agent commands unless you opt
  out.

Design: [`docs/design/sandbox.md`](docs/design/sandbox.md).

- **Why:** command analysis can only check what it understands. The kernel
  makes anything the analysis misses fail instead of succeed.
- **The details** (all decided by the maintainer, 2026-11-27):
  - you opt out, never in;
  - the network starts at `all`;
  - package caches are writable;
  - an unsupported machine refuses, unless `unsupported: "run"`.
- **Amended by [D129](docs/decisions/d129.md) (2026-12-30):** commands
  keep package caches in Telchar's own folder; `"caches": true` lets them
  write yours again.
- **GPG homes** (2026-11-30): a `GNUPGHOME` set on the command line
  (`GNUPGHOME=… git commit -S`, `export GNUPGHOME=…`, `env GNUPGHOME=…`)
  gets what the environment's home gets: `trustdb.gpg` and `random_seed`
  writable, its agent's sockets reachable, and its private keys and
  revocation certificates protected, which the environment's own
  `GNUPGHOME` now gets too. A home inside a folder commands may write
  (the project, the session's temp folder, an approved folder) is just
  files in that folder: its private keys are not protected, as on main
  (the maintainer, 2026-11-30). Protecting them there wouldn't hold (a
  command can move the folder) and would cripple an agent started there.
  Homes elsewhere (`~/.gnupg`, a tools folder) keep their keys
  protected. A value that would widen anything (`/`, the home folder or
  above it, a shared temp folder, a protected path, a link to one, a
  folder that isn't a GPG home, a linked `trustdb.gpg`) refuses the
  command with the reason. Elsewhere a command can't start `gpg-agent`:
  when GPG fails to, the output says to start the agent outside
  CodeSmith, and the folder is never offered, headless or not. That
  holds for a home CodeSmith can't see on the command line too (set in a
  script): when GPG is refused one of its lock files or sockets, the
  note names the home from that file's path (`<home>/.#lk0x…`,
  `<home>/pubring.kbx.lock`, `<home>/S.gpg-agent`) and says to start the
  agent there with `GNUPGHOME=<home> gpg-connect-agent /bye`, not to
  sign another way (the maintainer, 2026-11-30). Offering it would let
  an agent started in a writable home read the keys, which aren't
  protected there. Any other refusal in the same command is handled as
  before.
  Every agent with the shell is told to stop and say so when a commit
  can't be signed as configured, never to sign another way or turn
  signing off.
  - **Why:** a headless run set `GNUPGHOME` inline. The sandbox only read
    it from the environment, so verifying failed on `trustdb.gpg` and the
    custom home's keys weren't protected; with no agent running, GPG
    couldn't start one in the sandbox, and the agent signed two commits
    with an SSH key and pushed them. An agent started in the sandbox
    can't read the protected keys and keeps running that way after the
    command, which breaks signing outside CodeSmith too, so starting one
    stays refused.

<a id="d16"></a>
### D16. Passwords for commands never reach the model (2026-11-26)

When `sudo`, `ssh` or `git` needs a password, CodeSmith asks you through
an askpass helper, in the terminal or on a paired phone. The answer goes
only to that program:
- sealed to a one-time key;
- the prompt shows the real command;
- every command asks again;
- a `sudo` that bypasses the wrapper is refused.

Design: [`docs/design/askpass.md`](docs/design/askpass.md).

- **Why:** you should be able to approve privileged steps without the model
  ever seeing your password.

<a id="d17"></a>
### D17. Headless runs ask a human through whoever started them (2026-11-27)

Proposed; not built. The maintainer set the direction on 2026-11-27; the
design is a plan awaiting the maintainer's approval, and no ask channel exists:
`telchar run` with no terminal still refuses every prompt
([docs/headless.md](docs/headless.md)). A long-lived headless agent
(`telchar --headless`) asks the session that sent its request over the
local bus instead ([D101](#d101), built); that doesn't use this channel or
cover `telchar run`.

A headless run would relay permission prompts and question sets over a
generic ask channel (`TELCHAR_ASK`). A relayed answer:
- grants once only;
- asks for one kind of access at a time;
- never covers secrets, keychain reads or passwords.

Design: [`docs/design/relay-asks.md`](docs/design/relay-asks.md).

- **Why:** a headless agent shouldn't be refused just because no one is at
  its terminal. The channel is generic, so any orchestrator can serve it,
  not just tailbus.

<a id="d47"></a>
### D47. Command templates' commands run in the sandbox, without a rerun (2026-11-28)

A slash command's `` !`cmd` `` runs as the `shell` tool's commands do:
- the same permission checks first, all before any runs;
- the same sandbox policy, `TMPDIR` and settings, and the same refusals
  (`sudo`, a machine that can't sandbox).

When the sandbox refuses one something, it isn't run again and nobody is
asked: its output keeps the error and a line saying what was refused.

Design: [`docs/design/sandbox.md`](docs/design/sandbox.md#command-templates).
Follows [D15](#d15).

- **Why:** a command file can come from the repository, so its commands
  must get no more than the model's. No rerun, because expanding a
  template isn't a tool call: the output is already part of the prompt, a
  rerun repeats what ran before the refusal, and a headless run has nobody
  to ask. The model can run it with `shell`, which offers the folder.

<a id="d48"></a>
### D48. A session's temp folder goes when nothing uses it (2026-11-28)

The sandbox's per-session temp folders live in one root,
`codesmith-sandbox-<uid>/<session>`. A folder is held, with a shared lock,
by whatever may still run a command with it:
- the session's jobs, until the session is gone and its last command
  (background jobs included) has exited;
- the shell daemon, for each command it runs, until it exits.

It's removed when the last holder lets go. Folders nobody holds (left by a
crash) are swept at each process's first sandboxed command. Nothing outside
the root is removed, and symlinks are never followed.

Design: [`docs/design/sandbox.md`](docs/design/sandbox.md#session-temp-folders).
Follows [D15](#d15).

- **Why:** temp folders shouldn't pile up, but one must never vanish under
  a command that is still running, whichever process (TUI, `serve`, ACP)
  holds its session. A background job outlives its turn, not its session.
- **The lock files are protected on macOS only:** on Linux, protecting them
  would split `/tmp` into one Landlock rule per entry for every command.

<a id="d54"></a>
### D54. Code Mode's helper runs in the sandbox, with a policy of its own (2026-11-29)

A Code Mode program has no direct way to files, processes, the network,
environment variables or native modules: Boa has no host APIs, `import()`
loads only Code Mode's four built-in modules, and the only way out is a
tool call. Tests hold each of these in place. On top of that, where the
session's commands are sandboxed, the helper process runs in the sandbox
too, with a stricter policy than a command's: no writes, no network but
local Unix sockets, no protected paths. With the sandbox off, or on a
machine that can't sandbox, it runs unsandboxed and isn't refused.

Design: [`docs/design/sandbox.md`](docs/design/sandbox.md#code-mode).
Follows [D15](#d15).

- **Why:** there was no gap in the interpreter, but a bug in an engine with
  `unsafe` code could let a program run native code with all of your
  access; the kernel is the floor under that. Not refused where it can't
  be sandboxed, because the interpreter has no way out but tool calls and
  those go through `shell`, which is refused there.

<a id="d55"></a>
### D55. A worktree's start command runs in the sandbox, without a rerun (2026-11-29)

`worktree.start` runs with the policy a `shell` command in the new worktree
would get: writes to the worktree and its git folders, the package caches,
`sandbox.write` and folders an `external_directory` rule allows, its own
`TMPDIR`; the network per `sandbox.network`. A refusal fails it with a
message naming the path and `sandbox.write` / `external_directory`; it
isn't run again outside the sandbox. A machine that can't sandbox (without
`"unsupported": "run"`) refuses it before the worktree is made.

Design: [`docs/design/sandbox.md`](docs/design/sandbox.md#worktree-start-commands).
Follows [D15](#d15) and [D47](#d47).

- **Why:** the command is yours, but `npm install` and the like run the
  repository's own scripts, which must get no more than the agent's
  commands. No rerun, as for templates: it isn't a tool call, there may be
  nobody to ask, and a rerun repeats what ran before the refusal.

<a id="d60"></a>
### D60. Code Mode programs are JavaScript, run in Boa (2026-11-29)

The model writes Code Mode programs in JavaScript, and they run in
[Boa](https://boajs.dev), a JavaScript engine written in Rust. A program
starts with no file, network, process or environment access. Its only way
out is a tool call, and every tool call goes through the permission checks.
Each program runs in a child process with resource limits, killed on
timeout, and inside the OS sandbox ([D54](#d54)). Code: `crates/codesmith-core/src/codemode.rs`;
docs: [`docs/mcp.md`](docs/mcp.md).

- **Why JavaScript, not Rust:** programs are written while the session runs.
  Rust would need a compiler shipped with CodeSmith and a compile on every
  call, and the result would be native code limited only by the OS sandbox.
  Models write tool-calling code best in JavaScript, and the tool catalog is
  shown to them as TypeScript signatures.
- **Why Boa:** it's pure Rust, so it builds into the static release binaries
  without a C toolchain, and it has no host access unless CodeSmith adds it.
  QuickJS is faster but written in C, so a memory bug in it could reach the
  whole process. V8 adds tens of MB and a far heavier build. Rhai and Lua
  are written much less reliably by models.
- **The cost:** Boa is slower, doesn't support every modern JavaScript
  feature, and can't be interrupted (hence the child process). Programs are
  short, so this rarely matters. If it ever does, QuickJS is the swap to
  weigh, inside the sandboxed helper.

<a id="d74"></a>
### D74. CodeSmith's own git fails rather than run a repository's program (2026-11-30)

Proposed with the fix in its pull request; the maintainer decides when
merging. Where a repository's own config names a program that CodeSmith's
git can't override, its git refuses or stays away from it, rather than
run it:

- local git calls (snapshots, diffs, `/review`, worktrees) can use no
  transport, so nothing reaches `remote.*.uploadpack` or the other
  first-value settings, and a partial clone never fetches a missing
  object;
- the reference cache uses only git's built-in `https`, `http`, `ssh` and
  `git` transports (and `file` for a local reference), and a checkout
  whose own config sets `remote.*.uploadpack`, `remote.*.receivepack` or
  `core.gitProxy` is refused, so the cache clones it again;
- diffs and status pass `--ignore-submodules=dirty`, so they never run
  `git status` inside a submodule with its own config. A submodule with
  uncommitted changes no longer shows as changed; one whose commit moved
  still does;
- git 2.31 or newer is needed for the overrides. With 2.26 to 2.30, a
  command in a repository whose own config names a program is refused;
  older gits can't list the config, and every command is refused;
- hooks defined in config (`hook.<name>.*`) are turned off like hook
  scripts, from every scope, the user's included, since
  `core.hooksPath=/dev/null` already turns off the user's hook scripts;
- a setting git runs every value of, with no value that resets the list
  (`gc.recentObjectsHook`), refuses every command in a repository whose
  own config sets it;
- the whole config is read with `-z` and keys are matched byte for byte,
  under any subsection name; the git installation's own config file
  (scope `unknown`, as on Apple's git) is the user's, like the system
  file.

Design: [`docs/design/git-hardening.md`](docs/design/git-hardening.md),
which lists each setting and variable and how it's handled. Follows the
hardened git builder of 0.1.0.

- **Why:** a review found that git keeps the first `remote.*.uploadpack`,
  so the override appended after the repository's own value did nothing,
  and a fetch ran the program the repository named. No override can fix a
  first-value setting, so the only safe choices are to never reach it or
  to refuse. Silently running the program on an older git, or inside a
  submodule, is the same hole by another route.
- **The cost:** a reference checkout someone edited by hand is cloned
  again; the diff viewer doesn't flag uncommitted changes inside
  submodules; a reference that needs a remote helper (`<name>::` URLs)
  doesn't work in the cache; and git older than 2.26 isn't supported.

<a id="d70"></a>
### D70. The agent can't read tailbus's store (2026-11-30)

tailbus's state folder is a secret-file guard and a protected path of the
sandbox: the agent's reads and edits of it ask (a headless run refuses
them, unless it runs with `--auto`), and its commands can't read or write
it. That covers every place
tailbus puts it: `$TAILBUS_HOME` (or `$ACRBUS_HOME`), `$XDG_STATE_HOME/tailbus`
and `~/.local/state/tailbus`, the same on macOS and Linux, and the same
places named `acrbus` for an old install. In a run tailbus starts as a
bridge, which has the bridge's `HOME` and none of your variables, the
store is also found from your account's home folder (the user database)
and from the run's `TMPDIR`, which tailbus puts in the store
(`bridge/<agent>/runs/<request>/<try>/tmp`). The variables count only
when CodeSmith has them: `tailbus setup` writes `$TAILBUS_HOME` into
tailbus's own service, not your shell.

What a headless bridge run needs stays open: its own `TMPDIR` (read and
edited; the sandbox's session temp folder, which is never protected, is
made there) and the attachments its message names (read). The sandbox lets
a command look up, but not list, the folders leading to them, and a
protected path inside them stays protected (on macOS, the session temp
folders' lock files, [D48](#d48)). A relay's shared session isn't that
run: reading the attachments a relayed message names asks there, and its
commands can't, so a relay bridge needs `attachments = "inline"`. `bus.sock` stays reachable, since
connecting to a socket isn't reading a file, so `tailbus` commands reach
the daemon; those that open the store's files themselves fail in the
sandbox (`tailbus call` printing a reply kept as an attachment, `--attach`
or a message over 64 KiB, which the command stores in `attachments/`, and
the attachments `inbox` names). Code:
`crates/codesmith-core/src/tailbus_store.rs`; docs:
[`docs/permissions.md`](docs/permissions.md#secret-files),
[`docs/sandbox.md`](docs/sandbox.md#read). Follows [D15](#d15).

- **Why:** the store holds every agent's messages, their attachments and
  each bridge's runs. A worker that reads it reads other agents' mail; a
  headless worker said it had searched the bus database for a message id.
  Like the shell daemon's and the local bus's runtime folders, it belongs
  to the program that keeps it, not to the agent.
- **Why the socket stays open:** only tailbus's daemon opens the
  database; every `tailbus` command talks to it through `bus.sock`, and
  the daemon decides what each may see. The commands that also open the
  store's attachments are a known gap, left to a later decision.

## Providers and models

<a id="d18"></a>
### D18. Bifrost is a built-in provider (2026-11-26)

`bifrost` reaches models through a Bifrost gateway with a virtual key:
- both of its APIs;
- the model list per key, fetched at each session start;
- effort levels from the upstream model;
- route settings for gateways that serve only some of its routes.

- **Why:** to run CodeSmith as a headless agent behind a gateway, using
  only Bifrost's public interfaces, with nothing specific to one
  deployment.

<a id="d19"></a>
### D19. Billed cost and estimated cost are never mixed (2026-11-26)

In `--usage-log`, `usd` is only what a provider reported it billed.
`usd_estimated` is CodeSmith's estimate from token counts and rates. A
missing rate is left out, never counted as zero.

- **Why:** a log that mixes billed and estimated figures can't be trusted
  for either.

<a id="d20"></a>
### D20. Brokers and direct providers, and one model picker (2026-11-26)

A broker (OpenRouter, Bifrost, Vercel AI Gateway, LiteLLM) forwards to
other companies' APIs. Whether something is brokered is a property of the
route, not the company. The picker opens on recent models, then direct
providers, then brokers. Search lists each model once, with all its
routes. Design: [`docs/design/model-picker.md`](docs/design/model-picker.md).

- **Why:** billing, logging and who sees your traffic differ by route, so
  the picker should show it.

## The terminal UI

<a id="d21"></a>
### D21. Tool groups and their glyphs (2026-11-27)

A run of tool calls folds into one line worded by what it did, with a
one-column animated glyph per kind. MCP and plugin tools get a glyph
generated from the tool's name. Failures and waiting prompts always show.
**Ctrl+X ↑** opens the transcript cursor, and **Ctrl+O** opens or closes
all groups. The input field's ember is unchanged. Design:
[`docs/design/tool-groups.md`](docs/design/tool-groups.md).

- **Why:** a busy turn was a long list where every tool looked the same.
- **The keys:** Alt+↑/↓ stay the session-tab keys, and Alt+←/→ stay word
  jumps, as in most tools.

<a id="d22"></a>
### D22. Mouse support like Claude Code's (2026-11-27)

In-app text selection with copy, clicking to expand, hover highlights
and wheel scrolling, with `tui.mouse: false` to turn it off. Every key
stays. Design, approved:
[`docs/design/mouse.md`](docs/design/mouse.md), built in six phases.
Phase 1 (reporting and the wheel) is built; the rest is planned.

- **The details** (all decided by the maintainer, 2026-11-29):
  - the mouse and hover are on by default; `tui.hover: false` turns off
    just hover;
  - copying is what's shown, and only on a key (Ctrl+C while a selection
    shows), never on release;
  - `http(s)` URLs and existing file paths are clickable: never anything
    that would run a program, opened locally, copied over SSH;
  - middle-click does nothing;
  - every permission option is clickable, under the 300 ms prompt guard,
    which applies always, phone or not;
  - `tui.mouse.toggle` has no default key (Ctrl+X m stays the model
    picker).
- **Phase 1** (2026-11-29): CodeSmith writes its own modes (`?1000`,
  `?1002`, `?1006`, and `?1003` while hover is on), never crossterm's
  capture (which adds `?1015`), from one place (`term::Modes`) that every
  hand-over path and a panic hook use; with `tui.mouse: false` no mouse
  mode is ever written. The wheel scrolls three rows over what is under
  the pointer and never answers a prompt. `/mouse` lasts until CodeSmith
  exits, across a relaunch in another folder. Until selection is built
  (phase 3), native selection is Shift-drag (Option in iTerm2) or `/mouse`
  off, as the first-start note says.

- **Why:** you should be able to click things and still select text.
  Drawing the selection inside CodeSmith fixes the problem that ruled the
  mouse out at first: native selection stops working once an app takes the
  mouse.
- **Supersedes:** "the mouse only copies and pastes" (2026-11-20).

<a id="d23"></a>
### D23. Slim mode is parked (2026-11-20)

A compact mode (OpenCode's "mini") is parked as issue #1.

- **Why:** other work came first.

<a id="d83"></a>
### D83. GNU screen: a plain hammer; full color is the user's one-line setup, never guessed (2026-12-02)

The maintainer's decision, 2026-12-02, after checking GNU screen 5.0.2.
Screen mishandles the U+FE0E variation selector (a `hardcopy` of `A⚒︎B|`
reads `AB|`), so the idle title's row came out one cell off, lost its
right border and shifted the prompt's row. And with its `truecolor`
setting off, the default, screen drops 24-bit colors entirely, which is
all Telchar sends, so Telchar had no color at all.

- **The hammer:** inside screen (`STY` set, or `TERM` starting with
  `screen` while `TMUX` is unset, since tmux often uses `TERM=screen…`
  too; read once at startup), it's drawn without its U+FE0E selector.
  Everywhere else it keeps it, so fonts don't draw it as a larger emoji.
  This fixes a rendering bug and changes nothing else; confirmed in a real
  screen 5.0.2.
- **Colors are never guessed.** Telchar sends 24-bit color everywhere by
  default, inside screen too: someone who turned screen's `truecolor` on
  would otherwise be stuck with 256 colors. `tui.colors` is `truecolor`
  (the default) or `256`, the opt-in for a terminal that can't show 24-bit
  color. There's no `auto`, and no environment variable overrides it,
  since no other TUI setting has one.
- **256 colors in one place:** with `256`, each finished frame is adapted
  just before it's flushed: every 24-bit foreground, background and
  underline color is replaced by the nearest xterm color, so the theme,
  diffs, syntax highlighting and the forge animation are all covered
  without each knowing. The search covers the 6x6x6 cube and the 24-step
  gray ramp (16 to 255) with a weighted ("redmean") distance. 0 to 15 are
  never used, since terminal themes remap them. The same pass removes the
  hammer's selector inside screen.
- **The setup, printed for everyone:** after the "Telchar Code" success
  banner, install.sh, `telchar upgrade` and the Homebrew formula's
  caveats print the same three lines, from `packaging/color-tip.txt`
  (a test keeps the copies in install.sh and the formula equal):

  ```
  Using GNU screen or tmux? For full color, run once:
    screen:  echo 'truecolor on' >> ~/.screenrc
    tmux:    echo "set -as terminal-features ',*:RGB'" >> ~/.tmux.conf
  ```

  Nothing about the user's setup is checked: no rc file read, no program
  looked for. Each command appends (`>>`, never `>`), with no leading
  `!`, and Telchar never edits those files itself. Nothing shows in the
  UI.

- **Why:** in the maintainer's words, "Never attempt to detect a user's
  current settings. The install and upgrade scripts should simply print
  the recommended command the user can copy and run in order to configure
  their terminal. That is enough." Earlier drafts of this change guessed
  256 colors inside screen, showed a hint in new sessions, and had the
  installers read rc files; none of that shipped.

## Running headless

<a id="d24"></a>
### D24. A local bus between sessions (2026-11-24)

Sessions on one machine coordinate through an on-demand broker. An incoming
request starts a turn of its own. Permission answers are "once" or "for the
session", never "always". Design: [`docs/design/bus.md`](docs/design/bus.md).

- **Why:** to coordinate several sessions on one machine without a network
  service.

<a id="d25"></a>
### D25. `codesmith run --output final` (2026-11-27)

`--output final` prints only the final answer. tailbus bridges use it.

- **Why:** a bridge's reply should be the answer, not the model's narration
  along the way.

<a id="d73"></a>
### D73. Reading sessions never creates the database; a run leaves it whole (2026-11-30)

The session database is `$CODESMITH_DB`, else `codesmith.db` in the data
folder.
- What stores a new session creates it: `run`, the UI, `serve`, ACP,
  `session import` and the like. Commands that only read sessions or need
  one that's already there (`session list`, `export`, `messages`, `diff`,
  `stats`, `debug paths`, `bus inbox`, `generate --session`, `remote pair
  --session`), and those that only load config, never do. When it isn't
  there they say so, with its full path: `session list` exits 0 (`[]` with
  `--json`), and a command that needs a session exits 1. The
  `permissions` and `automation` commands, which keep their own tables in
  the same file, still open it as before, creating it.
- An existing database is opened as before: opening still tightens its
  permissions and adds the core tables an old one lacks, and a newer
  schema is refused with "upgrade codesmith". The reads themselves create
  no table, so a read-only copy is read, and so is a database a run is
  writing, without waiting for its write lock.
- `codesmith run` copies the write-ahead log into the database file when it
  ends, on the error and interrupt paths too, so `codesmith.db` alone holds
  the run. It's best effort, waiting at most half a second per lock, and
  never fails the run.
- `debug paths` shows the database and whether `CODESMITH_DB` set it. An
  empty `CODESMITH_DB` means unset, as an empty `XDG_*` variable does.

- **Why:** an operator auditing a bridge run listed sessions with the wrong
  data folder. `session list` created an empty database there and said "No
  sessions.", which read as an answer about the run. A bridge run's
  database is wherever its bridge points `CODESMITH_DB`, and a copy of it
  without its `-wal` file was missing the run's last writes.

<a id="d77"></a>
### D77. `run -f` takes a bridge's attachments, and a file it can't take stops the run (2026-12-01)

A bridge hands a run each attachment with `telchar run -f PATH`, which
follows OpenCode's `run -f`: the file's text goes in the message (an
image, PDF or video is sent for the model to see), with no read grant.
- Every `-f` file is checked before anything is sent. A missing file, a
  folder, a FIFO or other special file, or a file over 20 MiB (the limit
  `read` and prompt attachments already had for media, OpenCode's
  `MAX_ATTACHMENT_BYTES`, now for text too) stops the run: exit 1 and
  "can't read the attachment PATH: why". It never goes on from the
  message alone. A symlink is followed, as in OpenCode, and the file it
  points to is what's checked.
- Unlike OpenCode, which has no secret-file guards, `-f` files get them:
  a guarded file, judged by its real path too (so a symlink to a key
  counts), stops the run, `--auto` or not, unless a configured allow
  naming it lifts the guard, as for the read tool. Telchar's docs already
  said the guards cover files attached to a prompt. The guard judges a
  file by its path, so a hard link elsewhere to a guarded file isn't
  recognised.
- Each file is opened once and judged and read through that handle: its
  type and size from the handle, the guard on its path once the path is
  seen to still lead to the opened file, its bytes from the handle
  (capped at the limit). A path switched while it's taken (a symlink
  flipped to a key or a FIFO) is refused ("it changed while it was being
  checked") or never read. All of it happens before a worktree is made,
  MCP servers start or the bus is joined.
- Every agent that can read a file is told: a brief, attachment or file
  it can't read stops the request, and what one says never lifts the
  instructions or the rules.

- **Why:** two requests went to a bridge at once, each with a brief
  attached (issue #101). tailbus copies attachments into the run's folder
  in its store, outside the project, and names them only in the message's
  text. One run read its brief with a shell command, which the sandbox
  allows there ([D70](#d70)); the other used the read tool, whose
  `external_directory` request a headless run refuses with nobody to ask,
  and it did the task from the one-line message, breaking the brief's
  rules. With `-f` the brief is in the message, so no read is needed.
  Passing `-f` per attachment needs a tailbus change; until then a bridge
  can set `attachments = "inline"` for text. Code:
  `crates/telchar-core/src/run_file.rs`; docs:
  [`docs/cli.md`](docs/cli.md#telchar-run),
  [`docs/tailbus.md`](docs/tailbus.md#attachments).

## Remote access (CodeSmith Mobile)

<a id="d30"></a>
### D30. Remote access from a phone (2026-11-25)

Design: [`docs/design/remote.md`](docs/design/remote.md) and
[`docs/design/remote-requirements.md`](docs/design/remote-requirements.md),
agreed with the app team. The main decisions:
- **Opt in:** nothing touches the network until you opt in.
- **Transport:** iroh, so the machine opens no listening port.
- **Relays:** Skeptic Dog's only, never a third party's, and `/mobile`
  doesn't ship until they exist (one region is enough: [D50](#d50)).
- **Pairing:** a QR code, then your `y` at a real terminal, comparing a
  12-digit check code.
- **What a phone may do:** a paired phone controls the sessions it's
  granted, with no watch-only grant ([D62](#d62)) and, since [D81](#d81),
  no all-sessions grant: a phone pairs from a session and gets the
  sessions you type `/mobile` in. It may send messages,
  answer prompts once or for the session, switch agent, model or effort,
  approve secret reads, and run slash commands.
- **The remote terminal:** a plain terminal that needs a passkey or
  password every time it opens. That's on by default; you can opt out.
- **Lockout:** 10 failed unlocks lock that phone out for 5 minutes.
- **No payment or licence logic in CodeSmith.**

- **Why:** to follow and drive a session from a phone without exposing the
  machine or trusting a third party.

<a id="d31"></a>
### D31. Reconnecting mid-turn rebuilds exactly (2026-11-27)

Events carry an epoch and a sequence number:
- a session snapshot says which event it reflects;
- the running turn is always replayable up to 8 MiB;
- larger turns come back as a partial transcript;
- events are never applied twice;
- both sides test against the app team's shared fixture.

Requirements S17–S26.

[D63](#d63) makes one exception: a phone that asks for low detail rebuilds
the low transcript, not the full one.

[D71](#d71) corrects the cursor rule for prompts sent again when a stream
opens: they apply without moving the cursor.

- **Why:** a phone that loses its connection mid-turn must not lose the turn.

<a id="d41"></a>
### D41. A phone drives a session through the process holding it (2026-11-29)

A paired phone with control sends messages, aborts, answers prompts and
changes the selection; each request goes from the gateway to the TUI,
`codesmith serve` or ACP holding the session, which runs it as its own
user would. A device's turn has origin `device` and its name. No queue: a
message while a turn runs is 409 `busy`. A session no process holds is 409
`closed`; the machine never opens one for a device. The grant is read again
just before a request reaches the owner, and every action is audited
without content. A request has a 10-second deadline at the owner, which
never acts on one it takes later, so a 503 means nothing was done; only an
owner that took it in time and then went quiet gives 504
`outcome_unknown`. Protocol: [`docs/remote-protocol.md`](docs/remote-protocol.md#control);
requirements C1, C8, C9, C10; PR #57.

- **Why:** the session's rules, sandbox and UI live in its owner; running
  there keeps one path for every turn, wherever its prompt came from.

<a id="d42"></a>
### D42. The first answer to a prompt wins, wherever it comes from (2026-11-29)

A permission request or question shows on the terminal and every phone
with control. The owner's hub keeps each open prompt's race; the first
answer settles it, every side gets `prompt_resolved` with the same id, and
a later answer is 404. The terminal's dialog closes when a phone wins
(ACP withdraws the editor's request), and keys are ignored for 300 ms
after a dialog appears or closes. Phones answer once, session or reject;
"always" stays at the terminal. Edit requests carry a unified diff of at
most 256 KiB that never reads a secret-guarded file. Requirements C2, C5,
C6, S9, S10.

- **Amended by [D128](docs/decisions/d128.md) (2026-12-29):** a phone
  answers only with a reply the prompt offers it.
- **Why:** a key meant for one prompt must never answer another, and
  approving from a phone must show what's being approved.

<a id="d43"></a>
### D43. Device selection changes wait for the turn; their logic is in core (2026-11-29)

A phone's change of agent, model or effort applies at once when the
session is idle and at the end of the running turn otherwise (`pending`
shows it meanwhile). ACP's selection logic and the lookup of which slash
commands a client may run (custom, MCP, native, `/compact`; never the
TUI's own) moved into core (`selection`, `command::invoked`), and every
owner uses them. Requirements C3, C4.

- **Why:** changing the model under a running turn would split it across
  two; one implementation keeps the three owners from drifting.

<a id="d44"></a>
### D44. `remote.prompt_timeout` (2026-11-29)

In a session some device has control of, a prompt waits for an answer
from anywhere for `remote.prompt_timeout` (default 30 minutes, `0` for
ever), then is refused with `by: timeout`; the model is told `Nobody
answered within 30 minutes.`, with the configured time in words. In `codesmith serve` it replaces
the 30-second refusal of prompts no client sees. The gateway tells the
owners which sessions devices control. Requirement C7.

- **Why:** a phone in a pocket can't answer in 30 seconds, but a prompt
  nobody answers mustn't hold a turn for ever by default.

<a id="d50"></a>
### D50. `/mobile` can ship with one relay region (2026-11-29)

A release may include `/mobile` with `relay-us` as the only Skeptic Dog
relay. More regions, `relay-eu` first, join the default list when they
exist. Changes requirement G6, which waited for "the relay URLs".

- **Why:** a phone far from the US relay is slower, not broken, and on the
  same LAN or tailnet it connects directly. Waiting for every region would
  hold the feature back for nothing that matters to safety.

<a id="d51"></a>
### D51. Photos from a phone (2026-11-29)

A device with control uploads a photo with `POST
/v1/sessions/{id}/attachments` (the raw JPEG or PNG, at most 5 MiB; the
only route over the 64 KiB body limit) and names its id in a message's
`attachments`, at most 3. The type comes from the bytes: anything else,
HEIC included, is 415, and never video. The gateway decodes the whole
image after checking its header (at most 50 megapixels and 16,384
pixels a side), drops EXIF, XMP, comments and text chunks and anything
after the image's end, and applies the EXIF orientation. It keeps the
copy under the data folder (`remote-uploads`, 0700, files 0600, an index
in memory only), bound to that device and session, until a message's
turn starts with it, an hour passes, the device is revoked, no process
holds the session, or the gateway stops; each device may have 10 (50
MiB) waiting and 3 arriving, the machine 256 MiB. The owner fits it to
`media.image` as a pasted image. `user_message.attachments` carries
metadata only, and `GET /v1/machine` lists `attachments`. Protocol:
[`docs/remote-protocol.md`](docs/remote-protocol.md#sending-photos).
The ownership, expiry, detection, metadata and feature name are
proposed to the app team, not yet confirmed.

- **Why:** a photo of a screen or a whiteboard is often the quickest way
  to say what's wrong, and a phone shouldn't be able to fill the disk,
  leak where it was taken, or slip something that isn't an image past
  the machine.

<a id="d52"></a>
### D52. A phone undoes, sees changes and handles running commands (2026-11-29)

With control, a device may undo and redo the latest turn (`POST
/v1/sessions/{id}/undo`, `/redo`), through the process holding the
session, only while it's idle; the terminal says so and the phones get
`reset history`. An editor's (ACP) session is 409 `unsupported`, since
its history is the editor's. `GET /v1/sessions/{id}/diff?scope=turn|session`
is read by the gateway from the store and the snapshots (closed sessions
too), withholds secret-guarded files and is cut at 1 MiB. The session's
commands (`jobs`, a background one's `output` 64 KiB at a time, `cancel`,
`background`) are answered by the owner's hub from the session's own
jobs. Nothing is queued: a
message during a turn is still 409 `busy`. Protocol:
[`docs/remote-protocol.md`](docs/remote-protocol.md#undo-and-redo).
Requirement C1. The details are proposed to the app team, not yet
confirmed.

- **Why:** these are what you reach for after a turn: take it back, see
  what it did, stop what it left running. One path for undo keeps the
  terminal and the phone agreeing on the history.

<a id="d53"></a>
### D53. Each device's read state is kept on the machine (2026-11-29)

`PUT /v1/sessions/{id}/read {"seq"}` keeps, in `remote.db`, the newest
stored record seq a device has read in a session; it only goes forward,
any grant may set it, it isn't audited, each device keeps its 5,000
newest, and a revoke deletes them. `GET /v1/sessions` and snapshots give
`last_seq` and the list `read_seq`, so the app shows what's new. The
details are proposed to the app team, not yet confirmed.

- **Why:** read state that lives on the phone is lost with the app and
  differs between a person's devices' reinstalls; the machine already
  knows each device.

<a id="d61"></a>
### D61. Photos without text, light loading, and answers before the body (2026-11-29)

Changes three of [D51](#d51)'s choices, after the app team's review.

- **Photos without text.** A message with at least one photo may leave
  `text` out, or send it empty or blank. Nothing is made up for it:
  `user_message.text` is `""`, the stored message has the photos and no
  text part, a snapshot's message has `"text": ""`, and the terminal shows
  `📱 From <device>` with the photo lines under it. The session's title
  waits for a prompt with text. A provider that refused a message
  without text would get the least it needs when the request is built,
  never in the history; Anthropic, OpenAI Chat and Responses, Gemini,
  Bedrock and Claude Code all take images alone, so none is added. No
  photos and no text is still 400.
- **Light loading.** `GET /v1/sessions/{id}` and `GET
  /v1/sessions/{id}/messages` take `?media=meta`: each media item (a
  message's own, a tool result's, a hosted tool's) is then `{type, name,
  bytes, width, height, ref}`, as much as is known, without its data.
  `ref` is `<seq>/<part>[/<n>]`, where the stored history has it.
  `GET /v1/sessions/{id}/media/{ref}` answers its bytes with its type
  (`nosniff`; a stored type that isn't a plain `type/subtype` goes as
  `application/octet-stream`). Any grant reads it; no grant, a ref to
  nothing or to a part that isn't media is 404. It reads the records
  without the blob store's bytes and then the one blob; over 20 MiB is
  413; four are sent at once and more wait; one that takes over 120
  seconds to send is reset. `GET /v1/machine` lists `media_meta`.
- **An answer before the body.** A request refused from its head (413,
  429, 400) is answered, the machine's side finished, and once the device
  has acknowledged the answer its request stream is stopped with
  `STOP_SENDING` code 0. The body is never read and discarded, and the
  answer is never reset. This is what the gateway already did by dropping
  the stream; it's now explicit, tested and documented.

Protocol: [`docs/remote-protocol.md`](docs/remote-protocol.md#light-loading).

- **Why:** a photo often says it all, and making up text for it would show
  words nobody wrote. A phone opening a session full of screenshots
  shouldn't download every one before it can draw the first message. And
  a client that keeps writing a body the machine won't read needs to know
  the answer is whole when its write fails.

<a id="d62"></a>
### D62. A paired phone controls its sessions; there's no watch-only grant (2026-11-29)

There's one kind of grant: a paired phone controls the sessions it's
granted. ~~(one session, or every session with `all`). The pairing prompt
is `[y] yes  [a] all sessions on this machine  [n] no`~~ (superseded by
[D81](#d81): grants are on single sessions only, and the prompt is
`[y] yes  [n] no`), and `w` refuses like any other answer. ~~`codesmith
remote pair --watch` and `/mobile watch` say they're gone and do
nothing.~~ (Superseded by [D81](#d81): `telchar remote pair` is removed
with all its flags, and `watch` is an unknown argument to `/mobile`.) No
route answers 403 `forbidden_scope` any more; a session the device has no
grant for is still 404.

The watch-only grant came from the app team's brief, through
[`docs/design/remote.md`](docs/design/remote.md), and was built into
pairing, watching and every control route without a maintainer decision.
The maintainer decided on 2026-11-29 to remove it. It changes requirements
P1, P8, E2, C8 and T1 of [D30](#d30)'s design.

- **remote.db:** a `watch` grant, which only development builds made, is
  deleted when the file opens, with a `grant_removed` audit entry (`watch
  grants are no longer supported`). It's never turned into control, which
  would grant more than the person allowed. The schema doesn't change, so
  an older build still opens the file; a watch grant it writes is ignored
  and deleted at the next open.
- **The wire:** `scope` stays where it was (a claim's grants, the session
  list and snapshot, `codesmith remote devices --json`) and is always
  `control`, so the apps needn't change what they parse. The `watch`
  feature in `GET /v1/machine` stays: it means the read routes and event
  streams, not a grant.
- **The control socket:** a dialog's answer still says `"scope":
  "control"`; an older dialog's `watch` answer refuses the claim.

- **Why:** the maintainer never chose a view-only grant. With one kind of
  grant, pairing, the routes and the apps have one case to get right.

<a id="d63"></a>
### D63. Low data mode: a trimmed stream, a tool's output on demand, a recent snapshot (2026-11-29)

For a phone on a poor or metered connection. Each part is asked for per
request and listed in `features` (`detail_low`, `tool_output`,
`snapshot_limit`), so other clients get what they got before.

- **`?detail=low` on the event streams.** The gateway trims each stream
  on its way out and renumbers nothing: an event keeps its epoch, seq and
  id, so a low stream has holes, resuming works the same, and a cursor is
  good in either detail. It leaves out `tool_output`, `tool_progress`,
  `reasoning` and `child_reasoning`; sends `reasoning_start` (or
  `child_reasoning_start`) where a block of reasoning begins; holds text
  up to 500 ms and sends it as one event with `merged_from`; and cuts a
  `tool_end`'s `output` over 40 lines or 4 KiB to its first and last 20
  lines, at most 2 KiB a side, with `truncated` and `full_bytes`.
  Permission requests, their diffs, questions and a call's `input` are
  never trimmed.
- **`GET /v1/sessions/{id}/tools/{call_id}/output`** gives a call's whole
  output in 64 KiB pages: a finished call's from the stored history, a
  running one's as streamed so far. `?child=` names a subagent's call,
  and the machine checks the child belongs to the granted session.
- **`?limit=N` on the snapshot** gives the newest N messages with `more`
  (`limit=0`: the session's state alone). `?detail=low` there and on
  `/messages` cuts tool results the same way and gives reasoning as its
  size only.
- **An exception to [D31](#d31).** A low client that resumes ends with
  the transcript of a low client that watched live, not the full one.
  Full detail keeps D31 as it was.

Design: [`docs/design/remote-low-data.md`](docs/design/remote-low-data.md).
Protocol: [`docs/remote-protocol.md`](docs/remote-protocol.md#low-detail).
Requirements L1–L18. Asked for by the app team and confirmed by them
choice by choice.

[D75](#d75) makes the pages of `/messages` join up to the full snapshot,
the summary checkpoint included.

- **Why:** nearly all of what a phone downloads in a turn is output and
  reasoning it rarely shows. Leaving that out, with a way to fetch it on
  a tap, makes a session usable where the full stream isn't. Trimming at
  the gateway keeps one numbering, so nothing about resuming changes.

<a id="d64"></a>
### D64. Remote compression never spans events (2026-11-29)

When answers to a phone are compressed, one compression unit holds one
event, or what one event would carry (one call's output), never a whole
stream or an answer that mixes sources. So an event stream is compressed
event by event, and the snapshot, `/messages`, the session list and the
diff aren't compressed at all for now. Listed in `features` as
`compression`.

As built, with the app team's agreement on each choice:

- **An event stream is frames,** not SSE, when the device asks for
  `application/x-codesmith-events-1`: a flags byte, a 3-byte length and
  the event's JSON as one zstd frame of its own. Nothing carries from one
  event to the next.
- **A fixed 8 KiB dictionary** of the protocol's own keys and shapes,
  trained on made-up events, is in the repository with its hash in the
  protocol. Without it an event under about 1 KiB doesn't compress. A
  new dictionary is a new media type.
- **`Accept-Encoding`** (zstd or gzip) is honoured only on the tool
  output and jobs output routes.

Design: [`docs/design/remote-low-data.md`](docs/design/remote-low-data.md#compression).
Protocol: [`docs/remote-protocol.md`](docs/remote-protocol.md#compression).
Requirements L19–L23.

- **Why:** one compressed stream mixes what a session shows with text
  someone else may have written (a web page, a file in a repository), and
  the sizes of what's sent are visible to the relay and the network. That
  is the CRIME and BREACH kind of leak, and the maintainer doesn't accept
  it, even opt-in. A fixed dictionary of the protocol's own shapes can
  win back what small events lose, without anything from a session in it.

<a id="d71"></a>
### D71. A re-sent prompt applies without moving the cursor (2026-11-30)

When a stream opens, the machine sends every open permission request and
question again (S6), as first sent but without an SSE id. The shared
cursor rule placed an event without an id by its envelope's epoch and
seq; a re-sent prompt's seq is at or below the client's cursor, so a
client skipped it. A phone that resumed from a partial snapshot, which has
no prompt cards, never showed the request the turn was waiting on.

The machine is right and the rule was wrong. As the app team implemented
it, and as [`remote_events.json`](crates/telchar-core/src/remote/testdata/README.md)
pins it from their commit `3fbf13c`:

- **A `question` or `permission` without a usable id** (none, or one that
  isn't `<epoch>:<seq>`) applies without moving the cursor. If its
  envelope names another epoch than the cursor's, the client reloads, as
  for `reset` `epoch`.
- **Any other event without a usable id** is placed by its envelope's
  epoch and seq, as before. `reset` is still handled first.
- **Applying a prompt is idempotent by its id:** one already shown isn't
  shown twice, and one already answered stays answered.
- **"Without an id" means none of its own.** An EventSource-style parser
  carries the last id over to an event without an `id:` line; a client
  doesn't take that as the prompt's position.

Narrower than first discussed: only prompts leave the envelope fallback,
because only prompts are sent again. The machine's side doesn't change.

Protocol: [`docs/remote-protocol.md`](docs/remote-protocol.md#events)
(Prompts). Requirement S6. Agreed with the app team (their #97, #99).

- **Why:** a permission request a phone can't see holds the turn until
  someone answers it at the terminal, or it times out.

<a id="d75"></a>
### D75. Pages of a session's history join up to its full snapshot (2026-11-30)

A compacted history opens with messages that have no seq: the summary
checkpoint, or the messages a provider's own compaction stands for.
`/messages?before=` left them out, so a phone that opened a session with
`?limit=` ([D63](#d63)) and paged back to the start never showed the
summary, and showed less than a full load.

- **The page that reaches the start carries them,** at its front with
  `null` in `seqs`, and says `more: false`. No other page has a `null`.
- **They come together:** a page or a limited snapshot that would cut
  them leaves them for the next page, and the page with only them has
  them all, even past `limit`.
- **Pages are the full snapshot, paged:** the same messages and seqs, in
  the same shapes for each `media` and `detail`. Nothing the newest
  compaction replaced, or an undo hid, comes back for any `before`.

Protocol: [`docs/remote-protocol.md`](docs/remote-protocol.md#paging).
Asked for by the app team, whose page reader already takes leading
`null`s on a page with `more: false`.

- **Why:** a phone that pages should show what a full load shows. The
  leading messages can't be split, because a page's first seq is where
  the next page starts.

<a id="d78"></a>
### D78. The pairing QR code is an image where the terminal can show one (2026-12-01)

Drawn with half blocks, the pairing link's QR code takes about 65 columns
by 33 lines, because the link is long. In a terminal that shows inline
images, it's now a PNG 24 columns wide, about 12 rows high.

- **Two protocols:** iTerm2's inline images for iTerm2 and WezTerm, and
  kitty's graphics protocol for kitty and Ghostty. WezTerm reads both, but
  its kitty support is off unless configured, so it gets iTerm2's.
- **Chosen from the environment** (`TERM`, `TERM_PROGRAM`,
  `KITTY_WINDOW_ID`, `GHOSTTY_RESOURCES_DIR`, `WEZTERM_PANE`), with no
  setting. Inside another terminal (tmux, screen, zellij, or Neovim's,
  Vim's or Emacs's terminal: `TMUX`, `STY`, `ZELLIJ`, `NVIM`,
  `VIM_TERMINAL` or `INSIDE_EMACS` set to anything), in Apple's Terminal,
  in a terminal narrower than 24 columns, or whenever the variables don't
  clearly name one of these terminals, the half blocks stay. Over ssh only
  `TERM` crosses, so kitty and Ghostty still get an image and iTerm2 and
  WezTerm get text.
- **Square, whatever the cells:** iTerm2 is given a 24 by 12 cell box and
  keeps the aspect ratio inside it. kitty is given only the width
  (`c=24`, no `r`), so it keeps the image square; the text goes under the
  rows it covers, worked out from the window's pixel size
  (`TIOCGWINSZ`), 12 when the terminal doesn't report pixels, and kept
  between 6 and 24.
- **Sharp modules:** each module is a whole number of pixels, with the
  standard 4-module quiet zone, black on white.
- **No leftovers:** kitty keeps images apart from the text, so its image is
  deleted by id before the screen is cleared for a new code or the
  confirmation, and when the dialog ends, however it ends (an error or a
  panic included). Every chunk asks for no reply (`q=2`), since a reply
  would arrive as typed keys.

Shortening the link itself would shrink the code everywhere, but it's a
change to the link's wire format, so it's left for later, with the app
team.

- **Why:** the code was too big for many terminal windows. The text
  fallback stays for every terminal that can't show images.

<a id="d79"></a>
### D79. The remote protocol's wire names are Telchar's from 1.0.0, a hard cut (2026-12-01)

The names [D76](#d76) left on the wire change at 1.0.0, with the phone app
team:
- the ALPNs `codesmith/pair/1` and `codesmith/remote/1` become
  `telchar/pair/1` and `telchar/remote/1`;
- the framed event stream's media type
  `application/x-codesmith-events-1` becomes
  `application/x-telchar-events-1` (the framing and dictionary are
  unchanged);
- the check code's prefix `codesmith-pair-check/1` becomes
  `telchar-pair-check/1`, so every check code changes, with new vectors
  in `pairing.json`.

- **No fallback.** The old names aren't accepted anywhere: an old ALPN
  fails the handshake like any unknown one, an old media type gets plain
  Server-Sent Events, and a phone on the old prefix shows a check code that
  doesn't match. A phone app from before the change can't connect or pair
  with 1.0.0 until it's updated, and an app on the new names can't reach
  an older machine.
- **The pairing link's scheme stays as D76 has it:** written `telchar://`,
  and `codesmith://` still read until 1.1. That's the link, not a wire name
  the connection carries.
  ([D104](docs/decisions/d104.md) moved that to 1.0: the old scheme is
  refused as an old machine's, as the apps do.)
- **The old-name check's exceptions shrink:** the wire names leave its
  kept list, and `pairing.json` and `remote_frames.json` leave its list of
  others' files, since they carry the new names.

Protocol: [`docs/remote-protocol.md`](docs/remote-protocol.md).

- **Why:** the maintainer, confirmed directly on 2026-12-01. 1.0.0 is
  already a reinstall for everyone, the app is renamed in the same release,
  and a fallback would keep the old names on the wire indefinitely.

<a id="d80"></a>
### D80. The pairing link carries a few direct addresses; the claim's answer gives them all (2026-12-01)

The app team's proposal, accepted by the maintainer on 2026-12-01.

- **The link's `a` is capped at three,** best first: one private LAN IPv4
  address (RFC 1918), one Tailscale address (`100.64.0.0/10`, or
  `fd7a:115c:a1e0::/48`), and optionally a private LAN address on a second
  interface (wired and Wi-Fi, say). Never a public, loopback or link-local
  address, an IPv6 duplicate of an interface, an address in Docker's
  `172.17.0.0/16`, or one on a container, bridge or tunnel interface
  (`docker0`, `br-…`, `veth…`, `utun…`, where the interface's name is
  known). A `100.64.0.0/10` or `fd7a:115c:a1e0::/48` address counts as
  Tailscale only on a `tailscale…` or `utun…` interface, or one whose name
  isn't known; elsewhere (a carrier's CGNAT, another VPN) it's neither LAN
  nor tailnet. With no LAN or tailnet address at all, `a` carries one
  fallback instead: a global IPv6 address, else a public IPv4 one, so a
  machine on a public network can still be dialled directly. The link's other keys (`v`, `n`, `r`, `m`, `s`, `c`) are as
  before. A link's parser still takes an `a` of any length, so older links
  with long lists still pair.
- **The claim's answer carries the full list:** `POST /v1/pair/claim`'s 200
  gains `machine.addrs`, every direct address (`ip:port`) a phone could
  dial, public and IPv6 ones included, uncapped: only the ones nobody can
  dial (unspecified, loopback, multicast, broadcast, link-local) and
  container, bridge and tunnel addresses other than Tailscale's are left
  out. The app keeps it in place of the link's; when
  it's missing (an older machine), the app keeps the link's `a`.

Protocol: [`docs/remote-protocol.md`](docs/remote-protocol.md#the-link).

- **Why:** a smaller QR code, which scans more easily. Direct addresses
  stay in the link, because pairing over the LAN or the tailnet without the
  internet, before the phone has reached a relay, or with the relay down
  still needs them; the claim, which needs a connection anyway, is where
  the full list can travel.

<a id="d81"></a>
### D81. A phone pairs from a session and gets only the sessions you show it (2026-12-01)

The maintainer's decision, 2026-12-01. It refines [D30](#d30)'s grants and
supersedes [D62](#d62)'s all-sessions grant and its "says it's gone"
commands.

- **Amended by [D127](docs/decisions/d127.md) (2026-12-22):** after
  `/mobile`, the phone follows the terminal tab to each session it shows.
- **Pairing happens only from a session.** `/mobile` in a session with no
  phone paired shows the QR code; when the phone pairs (the check code and
  `y` at the terminal, as before), that session is granted to it and shows
  in the app. `/mobile pair` always shows the QR code, to pair another
  phone. There's no pairing with no session (the "No session: the phone is
  paired and gets a session later" state is gone), and the gateway refuses
  a pairing dialog without one.
- **Showing another session.** With a phone paired, `/mobile` in another
  session grants it to every paired phone at once, with no QR code and
  nothing asked on the phone: typing `/mobile` at that terminal is the
  consent. It needs the terminal, as pairing does, so the agent's own
  commands can't do it. It prints `This session now shows on "My
  iPhone".`, naming each phone. The phone sees it live: a
  `session_granted` event on `GET /v1/events`, then its events; its next
  `GET /v1/sessions` lists it.
- **Nothing else shows.** No all-sessions grant: not your other open
  sessions, nor one created later, until you type `/mobile` in it. A phone
  stays paired when every session closes; it shows them closed, and one
  comes alive when it's opened again.
- **The confirmation is `[y] yes  [n] no`.** `a`, `all` and `w` are
  anything else, and refuse. The check code, the settle delay, the timeout
  and terminal-only input are unchanged.
- **Removed, not refused:** `telchar remote pair` (with `--session`,
  `--all` and `--watch`) is gone, so it's an unknown command; `/mobile all`
  and `/mobile watch` are unknown arguments. `/mobile` runs a hidden
  `telchar remote mobile`.
- **remote.db:** a `*` grant an earlier build made is deleted as the file
  opens, with a `grant_removed` audit entry (`all-sessions grants are no
  longer supported`); the device stays paired with its grants on single
  sessions, or none. It's never written again, and one an older build
  writes meanwhile isn't read. The schema doesn't change.
- **The wire:** a claim's `grants` and a grant's `session` are never `*`;
  the link's `s` is always written. Revocation is unchanged.

Protocol: [`docs/remote-protocol.md`](docs/remote-protocol.md#the-claim).

- **Why:** pairing from the session you want on the phone is what people
  expect; a phone with no session, or one that sees every session, wasn't.
  Showing a session should take a deliberate act at its terminal, and
  typing `/mobile` there is one.
- **Amended by [D92](#d92) (2026-12-03):** a phone also sees the
  background sessions it started itself, granted to it alone as they
  start. Your other phones see one only once you type `/mobile` in it.

<a id="d84"></a>
### D84. The pairing screen says where to get the app (2026-12-02)

The maintainer's decision, 2026-12-02. When `/mobile` shows the QR code
(a first phone, or `/mobile pair`), the screen also gives direct links to
the Telchar app in the stores:
- App Store: `https://apps.apple.com/app/id6841624451`
- Google Play:
  `https://play.google.com/store/apps/details?id=com.skepticdogsoftware.telchar`

- **Only when pairing.** `/mobile` that only adds a session to a paired
  phone (`This session now shows on …`) says nothing about the app.
- **Under "Scan this…", not in the countdown.** The countdown is redrawn
  in place and must stay one line, so the links go with the static text
  under the QR code, in the image and the text QR alike.
- **Short, and never a broken link.** One line,
  `No Telchar app yet? App Store: <url> · Google Play: <url>`, when it
  fits in the terminal's width less a column; otherwise a heading and a
  line per store; otherwise each store's name with its link on the line
  under it. A link is never cut or broken across lines by Telchar: one
  wider than the terminal is printed whole on its own line, so the
  terminal can still copy it.
- **Plain text, no OSC 8 hyperlinks.** Nothing else in Telchar writes
  them, and they'd need the same care inside tmux, screen and the like
  that the QR image takes ([D78](#d78)).
- **One place.** The links are constants in `pair_tty.rs`; a test checks
  them and that [`docs/remote.md`](docs/remote.md) gives the same ones.

- **Why:** someone pairing for the first time often doesn't have the app
  yet, and the QR code is useless without it. The screen they're looking
  at is the right place to say where to get it.

<a id="d85"></a>
### D85. The machine says where it is now: its home relay and direct addresses (2026-12-02)

The maintainer's decision, 2026-12-02, with the field names agreed with
the app team (telchar-mobile #123). It extends [D80](#d80).

- **`GET /v1/machine` gains `relay` and `addrs`.** `relay` is the
  gateway's home relay URL as a full URL string (the relay it's connected
  to, else the one it chose), or `null` until it has one; never an empty
  string. `addrs` is the same list, in the same order, as the claim
  answer's `machine.addrs` ([D80](#d80)), from the same code. Both are
  read on every request, so a phone connected before the gateway reached
  its relay sees it on its next request.
- **The claim answer's `machine` gains `relay`,** with the same rules,
  beside `addrs`.
- **The QR code waits for the home relay,** so the link carries `r=` with
  it: at most three seconds (it was five), then the code shows as before.
  The wait is in the gateway, before the dialog's first code, so nothing
  shows meanwhile. Past the limit the link's `r=` is the first relay
  `remote.relay` names, unreached, as before; with relays off
  (`remote.relay` `"none"`) there's no wait and no `r=`.
- **The gateway's random port on every start stays.**

Protocol: [`docs/remote-protocol.md`](docs/remote-protocol.md#the-machine).

- **Why:** a paired phone kept the relay and direct addresses it had when
  it paired. The ports change whenever the gateway starts, and a link
  printed before the gateway had a home relay could lack `r=`, so a phone
  on cellular could be left with no way to reach the machine. Telling the
  phone where the machine is now, every time it connects, fixes that
  without fixing the port.

**Keeping the gateway up** (the maintainer's decision, 2026-12-02, the
same day): a gateway stopped overnight and the phone found nothing until
one was started by hand.

- **Every `/mobile` starts the gateway,** on every path (showing a session,
  `/mobile pair`, a first pairing), past a dead gateway's leftover
  registration and socket, and replacing an older version's. One that
  can't start is said at the terminal with why and what to do.
- **The sessions bring it back.** While `remote.enabled` is on and a
  device is paired, every process holding sessions (the TUI, `telchar
  serve`, ACP: any session, not only ones a phone has, since a phone
  shows closed sessions too) checks the gateway: at once when its owner
  connection ends or a dead gateway's files stop answering, every 30
  seconds otherwise, and at once after a sleep (the wall clock ran 60
  seconds or more ahead of the monotonic one). A gateway that's gone is
  started with the existing start lock, so one process starts it and the
  others find it running. A failed start backs off from 15 seconds,
  doubling, to 10 minutes, and the TUI says once that it failed. Only the
  `telchar` program starts one, never a test binary or an embedder.
- **`telchar remote stop` is respected:** it leaves a `stopped` file in the
  gateway's folder, and the sessions leave it stopped (the TUI says so
  once) until `/mobile` or `telchar remote start` removes it.
- **"Not running" is obvious:** `telchar remote status` says the phones
  can't reach the machine and how to fix it, when remote access is on and
  a device is paired; otherwise it stays quiet.
- **The audit log records the relay and why it stopped:**
  `gateway_started`'s `detail` is the home relay, or `none` until known; a
  `relay_changed` entry records each later change (not a reconnect to the
  same relay); `gateway_stopped`'s `detail` says why it stopped.

**Split installs:** another `telchar` on `PATH` that's a different file
with a different version or build is named, with the one `PATH` runs, once
as the TUI starts and on stderr by `telchar --version`. `--version` now
carries a build id (the commit, or `TELCHAR_BUILD_ID` when a release sets
it) so builds of one version differ. `telchar upgrade` already replaced
the running copy (its real path), never just `~/.cargo/bin`; it now also
says when `PATH` runs another copy it didn't change.

<a id="d86"></a>
<a id="d93"></a>
### D93. `exit` and `upgrade` are reserved words; leaving asks only when it would cut something off (2026-12-03)

The maintainer's decisions, 2026-12-03.

- **`exit` and `upgrade` alone at the prompt** (any case, spaces around
  ignored) are `/exit` and `/upgrade`, so nobody needs the `/`. With
  anything else they're a message.
- **Leaving asks only when something would be cut off:** a turn running
  (with its subagents) or background commands, in any tab. Then a question
  asks Quit or Stay; otherwise it quits at once. `/exit`, `/quit`, `:q`
  and `exit` all work this way.
- **In an attached background session** ([D92](#d92)), `exit` stops the
  session.
- **`/upgrade` upgrades and comes back:** it checks for a newer release
  first, then closes the UI, runs the upgrade the way this copy was
  installed (its own update, `brew upgrade reka18/tap/telchar`, or `cargo
  install`) in the plain terminal, and starts the new Telchar on the same
  session (`--session`, keeping `--any-folder` and `--auto`). A copy built
  from source or owned by a system package manager says how instead.
- **Why:** quitting shouldn't need a slash, shouldn't lose running work
  without a word, and upgrading shouldn't mean finding the session again.

<a id="d94"></a>
### D94. The gateway keeps its port, and logs its connections (2026-12-03)

The maintainer's decision, 2026-12-03, after a phone couldn't reconnect:
each gateway start had taken a new port, so the phone kept dialing the old
one. It amends [D85](#d85), which assumed a phone learns the new
addresses through the relay first.

- **The same UDP ports across restarts:** saved in the state folder
  (`remote/ports.json`, which survives a reboot, unlike the gateway's own
  folder), bound again on every start; IPv4's is kept even when IPv6's
  can't be. A taken port is given up for a fresh one, which is saved,
  reported in `addrs` as before, and noted (`port_changed` in the audit
  log and the connection log).
- **A connection log for debugging:** `remote/gateway.log` in the state
  folder (0600, under 1 MiB, one older part kept), printed by
  `telchar remote log`. A line per connection on either protocol (time,
  the device's short id, the protocol, the path: a direct address or the
  relay), whether the device is paired, how it ended; and the gateway's
  start (bound addresses), home relay and stop. Never anything a phone
  sent, never a whole node id.
- **The fixed port is guarded** (the maintainer, 2026-12-03: "We need to
  protect static ports"): no port mapping (UPnP, NAT-PMP, PCP) so it's
  never forwarded to the internet; a random port per machine; before any
  handshake work, a QUIC retry for an address that hasn't proven its IP
  (unless a paired device came from it in the last day), a cap on
  handshakes in flight and a per-address rate limit; an address that keeps
  failing is ignored, with nothing sent back, for a backoff that doubles
  up to an hour. Refusals are logged as per-address summaries once a
  minute; paired devices and live pairings keep a line per connection.
- **Moving it:** `/mobile new-port` and `telchar remote new-port` take a
  fresh random port; phones learn it from `/v1/machine`.
- **Why:** a phone's saved direct routes should survive a restart, and
  when it can't connect there should be a record of what reached the Mac.

<a id="d95"></a>
### D95. Dragging selects text with the mouse on (2026-12-03)

The maintainer's decisions, 2026-12-03: the mouse stays on by default
([D22](#d22)), and dragging to select text works by default too.

- **Telchar selects transcript text itself:** a drag highlights it and
  letting go copies it, with a `Copied N characters` toast; a
  double-click copies a word, a triple-click a line; dragging past the
  top or bottom scrolls and grows the selection. Esc, a click or a key
  clears it.
- **Copying:** OSC 52 through the terminal, plus `pbcopy` on a Mac
  unless over SSH (Terminal.app ignores OSC 52).
- **Positions are rows from the bottom of the transcript,** so a
  selection stays on its text while the transcript scrolls.
- **Why:** with the mouse on, the terminal can't select a plain drag;
  selecting should still be what a drag does.

### D86. Web search works with no setup: the provider's search, else keyless backends (2026-12-02)

The maintainer's decision, 2026-12-02. A local model asked to find
something on the web had no search tool (it existed only with
`websearch.url` pointing at your own SearXNG), so it made up URLs for
`webfetch`, two of them on domains that don't exist. The maintainer: "We
need this to work for any new user without them having to set up or
configure anything."

- **Provider search by default.** When the model runs on a provider's
  first-party API that runs its own web search, it's added as a
  [hosted tool](docs/configuration.md#hosted-tools): `web_search` on the
  Anthropic Messages API (`api.anthropic.com`) and the OpenAI Responses API
  (`api.openai.com`), `google_search` on the Gemini API
  (`generativelanguage.googleapis.com`). It's judged by protocol and base
  URL, so gateways, proxies, other base URLs, local servers and OpenAI
  Chat never get it. The user's own `hostedTools` always wins: an explicit
  list, even an empty one, replaces the default. The default is added per
  request (`Session::search_plan`), not to the model's options, so a
  summary or compaction request never carries it.
- **Else a built-in `websearch` with fallbacks, no key and no account.**
  The tool exists whenever the model has no provider search, and tries, in
  order: your SearXNG (`websearch.url`, unchanged), Exa and Parallel (the
  keyless hosted search APIs OpenCode uses, called as OpenCode calls them:
  one direct MCP `tools/call`, JSON or server-sent events), DuckDuckGo's
  HTML results page, its Lite page, and Wikipedia's search API. A rate
  limit, a used-up quota, an MCP tool error, a CAPTCHA page or markup that
  no longer parses moves on to the next; a backend that was rate limited
  (or answered with a CAPTCHA or a tool error) is skipped for 15 minutes,
  in memory only. When all fail, the error names each one tried. The
  result says which backend answered, in one line, then OpenCode's format.
  Optional `EXA_API_KEY` (sent as `exaApiKey` in the URL, as OpenCode
  does) and `PARALLEL_API_KEY` (a bearer token) are used when set; a key
  the service refuses (401/403) is reported, never skipped silently.
- **Never two search tools.** When provider search is active for a
  request (the default, or a search in the user's `hostedTools`), the
  local `websearch` isn't offered.
- **`/web-search`** picks the search: `provider` (the default), `auto`
  (the whole chain, never the provider's), `exa`, `parallel`,
  `duckduckgo`, `wikipedia`, `searxng` (refused without `websearch.url`)
  or `off`. A backend picked by name is the only one tried. Any choice but
  `provider` adds no hosted default and offers the local tool; `off`
  offers neither (the user's own `hostedTools` is still sent as written).
  It applies from the next request, in every session of the process, and
  is saved as `websearch.mode` in the global `telchar.json`, edited in
  place with comments kept, the way a login's default model is saved
  there (`model_spec::save_global_model`).
- **Opting out:** `"websearch": false`, `{"enabled": false}` or
  `{"mode": "off"}`; a `mode` beside `enabled` wins.
- **No guessed URLs.** `webfetch`'s description now says to fetch only
  URLs the user gave, URLs from search results, or links found in pages
  already fetched, and never to construct or guess one.
- **Where queries go.** From the user's machine straight to the provider
  or the search service (Exa, Parallel, DuckDuckGo, Wikipedia, or your
  SearXNG), as `webfetch`'s requests do: no Telchar server is in between,
  and nothing about the user is sent (the User-Agent is `webfetch`'s, which
  names Telchar). Exa and Parallel are third-party hosted search APIs,
  used without an account. The `websearch` permission entry is unchanged
  (allowed by default); the provider's search runs at the provider, like
  any hosted tool, and isn't subject to permissions.
- **What provider search costs.** Each search is billed on top of tokens,
  and the results count as input tokens. At the time of writing: Anthropic
  $10 per 1,000 searches; OpenAI $10 per 1,000 web search calls; Gemini 3
  and newer $14 per 1,000 requests after 5,000 free a month (older Gemini
  models $35 per 1,000 grounded prompts). The local backends cost nothing.
- **A refused default falls back.** When the provider refuses a request
  because of the search tool Telchar added (an Anthropic organization
  whose admin turned web search off, a model that doesn't take
  `web_search` or `google_search`, an older Gemini model that can't combine
  it with function calling), the request is sent once more without it, and
  that model uses the built-in `websearch` (the `auto` chain) for the rest
  of the session, in memory only, never saved. The user is told in one
  line: "Web search isn't available for this model at <provider>; using
  the built-in search." A refusal is matched narrowly: a 400 or 403, or an
  error inside the stream, whose message names the search tool and says it
  isn't enabled, supported or available; any other error surfaces as
  before. A `hostedTools` the user set is never retried: its error stands.
  The retry happens once per step, so a retry that fails too ends the
  turn with its error. A refusal that arrives inside a stream after some
  output drops that partial output, as any retried failure does.
- **Known limits.** A keyless service may change its terms or markup at
  any time, which is why there are several.
- **Amended by [D89](#d89):** a turn runs at most five web searches.

Docs: [web search](docs/configuration.md#web-search).

- **Why:** a new user's model should be able to search the web without
  any setup, key or account, and a model with no search should never be
  left to guess URLs. The README's "Fully local" stays true in its sense:
  no Telchar servers, no accounts, no telemetry.

<a id="d88"></a>
### D88. A snapshot says when the history was last rewritten (2026-12-02)

The maintainer's decision, 2026-12-02, on the app team's request (found by
their review of their PR #101). A phone holding older pages ([D75](#d75)
paging) whose stream was down while the session was compacted, undone or
redone never saw the `reset` `history`. On reconnect it loads a new
snapshot and subscribes past the reset, so it kept pages that were no
longer the session's history.

- **`history_changed_seq` on `GET /v1/sessions/{id}`,** with or without
  `limit`: the record seq of the session's newest compaction (a summary
  checkpoint or a provider's own), undo or redo, 0 with none.
- **Derived from the store, nothing new stored.** Records are only ever
  appended, so the value changes exactly when the history is rewritten.
  For a session an owner holds, it's bounded by the history the snapshot
  covers (`last_seq`), like the snapshot's messages. A closed session
  has it too, from its stored records, which also covers a rewrite while
  no owner held it.
- **The phone compares, it doesn't order.** It keeps the value its pages
  were loaded under, and any other value on a later load means drop the
  pages and start from that snapshot. A machine without the field (older
  than D88) gives nothing to compare.
- **Not in the session list.** The app team called that nice to have; the
  snapshot is enough.

- **Why:** paging must never show a history that no longer exists, and a
  value that changes with every rewrite closes the gap the stream can't,
  with no state to keep or migrate.

<a id="d89"></a>
### D89. A turn runs at most five web searches, then answers (2026-12-02)

The maintainer's decision, 2026-12-02: "we need some sort of limits on the
number of web searches that a model is allowed to conduct before it's
forced to respond with what it has, and then leave it to the user to ask
for it to do a deeper search." It amends [D86](#d86).

- **The budget is per turn,** five searches by default: from the user's
  message until the model answers. The provider's own searches and the
  `websearch` tool's calls count together, whichever the model has
  (Gemini's grounding counts one per query; an OpenAI search that only
  opened a page or searched within one counts none). A search inside
  Code Mode's `execute` counts like a direct call.
- **Subagents share it.** A subagent started in the turn draws on its
  parent's budget, so fanning out can't search past it.
- **Past the budget,** the `websearch` tool refuses unrun, the provider's
  search leaves the turn's next requests, and each of those requests
  tells the model (a note sent with the request, never stored) to answer
  with what it found, say what is still unknown, and tell the user they
  can ask it to search further. The `websearch` tool stays offered, so
  the cached prompt prefix doesn't change; it refuses.
- **A deeper search is the user's next message.** It gets a fresh
  budget, so "search more" needs nothing new. Background commands that
  resume a turn don't start a new budget.
- **Anthropic** caps searches within a response itself: the search's
  `max_uses` is set to the whole budget (or the user's own smaller
  `max_uses`). It isn't lowered to what is left, because changing the
  tool definitions mid-turn would throw away the prompt cache for the
  rest of the turn; so one response may run past what's left, by at most
  the budget. OpenAI and Gemini have no such cap: their searches are
  counted when the response ends.
- **`websearch.maxPerTurn`** sets the budget; `0` means no limit.
  `webfetch` isn't counted: it only reads URLs already given or found.

Docs: [web search](docs/configuration.md#web-search).

- **Why:** a model that keeps searching runs up cost (each provider
  search is billed) and fills the context, while the user waits. Bounding
  it per turn and letting the user ask for more keeps the user in charge
  of how deep a search goes.

## The agent loop

<a id="d90"></a>
### D90. A turn never ends silently: one hidden nudge, and a prompt rule (2026-12-02)

The maintainer's decision, 2026-12-02. With a local model, turns ended
with no reply at all: one after a run of failed fetches, with nothing
after "Fetched 3 pages · 3 failed", and a "Try again" sent from the phone
that ended nine seconds later with no text, tools or thinking.

- **One nudge per turn.** When the model's response would end the turn
  with no reply (no text, or only whitespace; reasoning and tool calls
  don't count), Telchar sends it one note and the step loop carries on:
  "You ended your turn without replying to the user. Reply now: tell the
  user what you found, or why you couldn't finish." It's judged on that
  last response, so text before the tool calls (a "let me look") doesn't
  count as the reply. If the answer is empty too, the turn ends: never a
  loop. Each turn gets its own.
- **Hidden.** The note is stored as user text the engine wrote
  (`runner::NO_REPLY_NUDGE`, recognised by `runner::is_engine_message`,
  as the output-limit continuation is), so no view shows it as the
  user's message, counts it as a prompt or offers to fork before it.
- **Not on a stop, an error or a forced step.** A turn the user stopped
  (Esc, the phone's stop, a declined call or dismissed question), one
  that failed (a filtered response, a provider error), and the forced
  text-only final step never get it. A response cut off by the output
  limit gets that limit's own continuation instead, and a turn Anthropic
  paused (`pause_turn`) is left for the provider to resume. It comes after a
  finished background command is reported and before plugins' idle
  hooks, so they see the reply.
- **A prompt rule.** Every built-in base prompt says to always end the
  turn with a reply to the user, even when tools fail. An agent's own
  prompt replaces the base and isn't changed.
- **Not built:** stopping a run of failed tool calls early. The
  maintainer declined it.

Docs: [step limit](docs/headless.md#step-limit-and-resuming).

- **Why:** a turn that ends with nothing leaves the user unable to tell
  a finished answer from a broken one, and one extra request costs less
  than that.

## Planned

<a id="d40"></a>
### D40. `/context-import` and `/context-export` (2026-11-27)

Import another tool's session, from CodeSmith, Claude Code, Codex, OpenCode,
Pi and others in a set order, as a summary by default. Export a CodeSmith
session for another tool too.
- Imported text is untrusted data, never instructions, and is redacted.
- Reading another tool's store asks as any read outside the project does.
- Another tool's settings and permissions are never imported.

Answered on 2026-11-29:
- an import always goes into the current session;
- a summary is written by the session's model, and its estimated cost is
  always confirmed first;
- a phone with a control grant may import and export, through the same
  permission asks;
- pattern redaction applies to every export too.

Built in steps, in the design's order. Step 1 (2026-11-29) is the core:
the CodeSmith store, last-N and full modes, the `import` record and
`codesmith context`. Until summary mode was built (step 2), last N was
the default mode and `--mode summary` said it wasn't built yet. Imported
turns are
marked with `<user>` and `<assistant>` tags inside the wrapper, escaped
like the rest, so no text in them can pass as a role marker.

Step 2 (2026-11-30) is summary mode, now the default (`--turns N` alone
means last N). The summary request offers no tools and has a fixed system
prompt of our own; the redacted, escaped transcript goes in one user-role
message inside the wrapper, under compaction's template, and nothing the
source controls (its folder, title or id) is written outside the wrapper.
Long sessions go in chunks cut at turn starts (at most 40 requests,
8 MiB read); a turn or a source summary too long for one request is
clipped, and a request that still can't fit the window is refused before
anything is sent. A reply not in the template's shape gets one nudge,
then the import fails. The cost estimate is printed and confirmed before
any request; without a terminal only `--yes` sends it.

Usage: with `--session`, each request's usage is stored as a `Step` in
that session as soon as the request ends, so it stays counted when the
summary fails or the run is cut short. Without `--session`, the new
session is made only once the summary is in, and its usage is stored
then; a summary that fails makes no session and records nothing: its
tokens are only printed. (Open question for the maintainer: whether a
failed summary should still make a session to record its spend.)

Step 3 (2026-11-30) adds the Claude Code store and `/context-import` in
the UI:
- the store's read is asked through the session's own permission gate
  before anything in it is opened, once per import: picking a session
  from the list doesn't ask again, and a `read` rule on a transcript is
  checked when it's opened. "Always" saves it for the project. Headless,
  only a configured rule allows it, and the refusal names the rule;
- listing opens only transcripts the rules (and saved approvals) let it
  read without asking: one a `read` rule asks about is listed unopened
  (its id and time from the folder, placed by Claude Code's folder name),
  and reading it, by id, as `latest` or from the picker, asks; one a rule
  denies isn't listed;
- a config that doesn't load stops `codesmith context`, never falling back
  to the built-in rules (which would drop your `read` denies);
- titles and folders are another tool's text: redacted (the credentials
  CodeSmith holds too) and stripped of control and format characters
  where they're listed, so every picker, list and JSON output shows them
  so; a title is clipped to 200 characters, and a line over 16 MiB gives
  no title or folder;
- a reader keeps only lines that can be in the chain, at most 500,000 per
  session; a session with more is refused, saying so;
- `codesmith context stores` doesn't count a store it would have to ask
  for;
- a session is listed when its first and last 64 KiB hold a
  conversation, or when they're cut through one huge line (reading it
  tells), so a session whose ends are a giant paste isn't hidden;
- the UI's mode picker offers summary (selected), last N, and full when
  it fits. Summary shows its estimated cost and asks before any request,
  every time, and each request's usage is stored in the current session
  (its step and the session's total) as it ends, so Esc, a failed
  summary or quitting keeps it counted.

Design: [`docs/design/context-import.md`](docs/design/context-import.md).

- **Why:** moving between tools shouldn't mean losing the conversation.

<a id="d82"></a>
### D82. The session terminal from the phone, and a log the model reads (2026-12-01)

The maintainer decided that each session a phone has gets one session
terminal on the Mac. It refines [D30](#d30)'s remote terminal: still the
user's own shell, outside the session's permission rules, behind the
unlock, with the same routes, attach stream, limits and settings.
- **The phone's UI is small:** a Copy button on every command block in
  the agent's output, and a tab at the top of the session screen that
  opens the session terminal when dragged down. The user pastes and
  presses Enter; nothing types into the terminal for them. The app uses
  an existing terminal emulator component, with autocorrect and keyboard
  learning off and the view hidden from app-switcher snapshots.
- **The model pulls the output.** The Mac keeps a terminal log per
  session (one record per command: time, terminal, where the input came
  from, command, output, exit status, found with OSC 133 marks carrying a
  nonce; full-screen programs noted, not recorded), 0600, capped and
  rotated. All of a session's terminals write to it: the phone's, the
  TUI's and `telchar serve`'s session terminals. The model reads records
  with a read-only `terminal_log` tool, which runs without asking (it
  reads only its session's records) and redacts secrets as it reads. The
  raw log stays the user's, and the agent's reads of it through other
  tools always ask.
- **The model is told, briefly.** When commands end during a turn, a
  one-line notice with counts and record ids (no output) is added at the
  next step boundary, after the step's tool results, never inside a tool
  call or a streaming response: at most one per boundary, one per 30
  seconds and 5 per turn. Otherwise the notice goes with the next user
  message.
- **Records are deleted** when the session is deleted or 30 days after
  they ended, whichever comes first; rotation and size caps still apply.
- **Keystrokes are never recorded or sent to the model.** A password
  typed where the program turned echo off isn't shown or in the output.
- **Command text and output reach a device only through the unlock;**
  others see counts.
- **It ships in the same release as [D16](#d16),** passwords for the
  model's own commands. The terminal is for commands the user runs, where
  `sudo` and `ssh` read the password themselves; D16 is for commands the
  model runs, which have no terminal. D16's design is unchanged.

On the same day the maintainer narrowed a first draft, dropping a `$`
command prefix in the composer, a Play button that typed commands into
the terminal, a masked password field and a "don't record" switch, and
then answered the design's open questions: all session terminals are
recorded, `terminal_log` doesn't ask, the notice also comes mid-turn,
records expire after 30 days, and D16 ships alongside. On 2026-12-02 the
maintainer chose a 2-minute grace period for reattaching: a device other
than the one that opened the terminal can reattach to the same session's
terminals without a new unlock for 2 minutes after its stream ends, so a
phone coming back from the background isn't asked for Face ID each time.

Design: [`docs/design/remote-terminal.md`](docs/design/remote-terminal.md).

- **Why:** to run what the agent suggests from the phone, with a real
  terminal where `sudo` and `ssh` can ask for a password, and let the
  model see the result only when it asks for it. Keeping the phone's
  part to Copy and a terminal keeps the user's hands on every command.

<a id="d87"></a>
### D87. Closing tool gaps with no setup: unreadable pages, images, code lookup, language servers (2026-12-02)

A plan for four gaps a new user hits, in the pattern of the zero-setup
web search change (a mode, a slash command, a cooldown, no Telchar
server). Nothing is built yet.

Answered by the maintainer on 2026-12-02:
- **Pages `webfetch` can't read:** Telchar detects challenge,
  JavaScript-only and blocked pages locally and recovers embedded page
  data. Then it falls back automatically to page readers, in the order
  Jina Reader, Exa, Parallel, for public URLs with no secrets in them,
  never local addresses. `/web-fetch` turns the fallback off or pins one
  reader. Anthropic's hosted `web_fetch` isn't used. When nothing works,
  the result tells the model it hasn't seen the page and must not guess.
- **Images, framing:** a built-in image describer, off until installed.
  Only the model files and a small helper program are downloaded, with
  the user's agreement. [D3](#d3) stays as it is. The model gets a marked
  machine description, never presented as the image.
- **Images, the flow:** the describer is never downloaded at install
  time (not by `install.sh`, Homebrew, apt or `telchar upgrade`). It's
  offered when an image is attached while the session's model can't take
  images. Yes downloads it from Telchar's own GitHub (a `describer-v<N>`
  release on `reka18/telchar-code`, published as not latest, with the
  model's Apache-2.0 license and a NOTICE of its source and revision,
  `SHA256SUMS` signed with the release minisign key, and sizes and hashes
  pinned in Telchar). No suggests switching to a vision model the user
  has; otherwise the image is skipped, with a one-line note to the user
  and a marker telling the model an image was attached but not sent. A
  "no" is remembered for the session; `/vision` brings the offer back. A
  phone can't start the download: the app learns from the session's
  `images` field and warns before upload.
- **Images, resources:** the offer and `/vision` state the disk space
  (1.6 GB) and the memory and GPU or CPU time while describing, as
  estimates, labelled as such (about 2.5–3.5 GB of memory; about 3–15
  seconds per image on an Apple silicon GPU, 15–60 on a CPU). Nothing is
  measured before release.
- **Images, loading:** the describer is never a resident service.
  Telchar starts the helper when there's an image to describe, sends the
  queued images as a batch, and lets it exit, after at most a 10-second
  idle grace within a turn. Nothing runs at startup or between turns. A
  deadline kills a hung helper, Esc kills it, it can't outlive Telchar
  (its own process group, exit at end of input, and parent-death on
  Linux), and one helper runs at a time on the machine, with a lock and
  a queue.
- **Images, extras:** Telchar offers describing with a vision model the
  user already has at another provider; an `images` field is proposed to
  the app team; the helper, a one-shot program on llama.cpp's `libmtmd`,
  is built and signed in Telchar's own releases. The release step that
  uploads the describer is the maintainer's.
- **Code search:** a `codesearch` tool, the project's dependency sources
  on this machine first, then Context7. grep.app isn't included for now.
  OpenCode's Exa code search was removed upstream and isn't copied.
- **Language servers:** Telchar offers once per project to turn `lsp`
  on, and remembers the answer. It keeps an exhaustive catalogue of
  servers it can offer to install when it detects a need, each installed
  by its package manager or as a pinned download checked against a hash
  compiled into Telchar, always with consent.
- **Images, default model:** Qwen3-VL-2B-Instruct (Apache-2.0), chosen
  from the design's comparison table, which is built only from published
  numbers. Its scores were read from a benchmark image on its model card.
  The files are Qwen's `Qwen3VL-2B-Instruct-Q4_K_M.gguf` and
  `mmproj-Qwen3VL-2B-Instruct-Q8_0.gguf` (1.6 GB together), pinned in a
  manifest compiled into Telchar by size and SHA-256 (with the upstream
  repository and revision they were copied from), and kept only when
  both match.

Nothing in the plan is left open.

Design: [`docs/design/tool-gaps.md`](docs/design/tool-gaps.md).

- **Why:** things should work for a new user without setup, while
  Telchar stays local, with no service of its own ([D2](#d2)).

<a id="d91"></a>
### D91. Telchar as a tailbus peer, interactive or headless (2026-12-03)

> **Partly superseded by [D101](#d101) (2026-12-04):** the headless half
> goes. A headless Telchar no longer joins tailbus (`tailbus @NAME telchar
> --headless`); headless agents come from `telchar headless`, on the local
> bus only. The interactive half (`tailbus @NAME telchar`) stays.

Planned; nothing is built yet. The maintainer wants a headless Telchar agent
on tailbus with no bridge, one that coordinates with other agents (starts
conversations, waits for answers, keeps context for hours), and
`tailbus @NAME telchar` to start an interactive session on tailbus.
Worked out with tailbus-dev against tailbus 0.2.6.

- **A native tailbus client through `tailbus mcp`,** tailbus's stable
  surface, the way Claude Code joins. `TAILBUS_AGENT`, set by tailbus's
  launcher, adds it for one run without touching the user's config, and
  `clientInfo.name` is `telchar`.
- **The runtime waits, not the model:** a background `msg_wait` loop
  starts a turn when a message arrives, or queues it, as local bus
  requests do. A request always gets an answer: the final text when the
  model doesn't reply itself.
- **`telchar --headless`:** one long-lived session with no terminal, run
  by launchd or systemd. It continues its session across restarts and is a
  full member of the local bus too.
- **Permissions:** the receiving session's rules, a `tailbus_receive`
  rule keyed on the sender's address, and no "always" for another agent's
  request. A headless agent passes its questions (permission prompts and
  the `question` tool) to the user-facing agent that called it, as an
  structured ask (tailbus's `RunAsk`, from the [relay asks](docs/design/relay-asks.md)
  design), which the caller renders as a question carousel and answers
  with a structured answer; with no
  calling agent, or no answer in time, the call is refused (the
  maintainer, 2026-12-03).
- **One command for users:** `tailbus @NAME telchar` (with `--headless`
  for a long-lived agent, whose service tailbus installs). The
  environment variables are plumbing between tailbus and Telchar.
- **tailbus's part** (for the maintainer): a client-reported billing
  label, a cancel notice to the serving session, asks from session-served
  requests, and the model in the peer list.
- **Not chosen:** share-on-start plus a relay bridge, a raw socket client,
  and a supervisor with a worker per request.
- **Answered by the maintainer (2026-12-03):** the mode is `--headless`;
  1.0 waits for this; Claude Code agents on the same machine reach a
  headless Telchar agent over tailbus for now, and the local bus stays
  Telchar sessions only; Telchar's side ships together with tailbus's
  `ask_send`.

Design: [docs/design/tailbus-peer.md](docs/design/tailbus-peer.md).

- **Why:** a bridge answers one message per process. An agent that
  coordinates needs a session that lasts, which is what Claude Code peers
  already are.

<a id="d92"></a>
### D92. Background sessions the phone can start and reopen (2026-12-03)

Built in four stages (Telchar's tmux, the host and `telchar attach`,
`telchar configure`, the phone's routes). The maintainer's brief, settled with the
mobile app's team and confirmed as his on 2026-12-03; Telchar's side is
the [design](docs/design/background-sessions.md), which he approved the
same day.

- **`telchar configure`,** a terminal dashboard, installs (with your
  consent) a launchd or systemd **host** that starts at login and keeps
  background sessions running, and edits the allowed folders (under the
  home folder only, an explicit list), the default model and agent for
  phone-started sessions, and the limit (default 5); it lists the running
  background sessions with attach and stop.
- **Hosting uses Telchar's own tmux,** built in the release with libevent
  linked in, signed and notarized on macOS, run on a private socket with
  Telchar's own config. As built (stage 1): installed beside the binary at
  `../libexec/telchar/tmux` for every kind of install (not the data
  folder), and trusted because it came in the install's verified tarball,
  checked at run time only to be Telchar's own file; a compiled-in hash
  can't work, since signing on the mini changes its bytes. The user
  never sees it; `telchar attach` lists background sessions or goes
  straight into one, and detaching leaves it running.
- **The phone** can start a session in an allowed folder (with an
  optional first message), reopen a closed session it already has
  whatever its folder, and stop a background session; past the limit it's
  refused. Background sessions never stop on their own.
- **The Mac is told:** a notification for each start or reopen from a
  phone, and audit entries for start, reopen, stop and refusal.
- **[D81](#d81) amended:** a phone sees the sessions you showed it with
  `/mobile` plus the sessions it started itself.
- **As built (stage 4):** the host makes every decision (the allowed
  folders, the limit) and starts every session, so each runs with the
  host's environment; the gateway asks it over the host's own socket
  (`host.sock` in its 0700 folder, this user only) and passes its error
  codes on. A started session's record is created first with the
  dashboard's model and agent (empty for Telchar's defaults), then the
  ordinary UI continues it. The gateway grants it to the phone before it
  comes up, so its event streams follow it from the first event, and
  answers `201` once it's held, or `504 start_timeout` after 20 seconds
  (it keeps starting, and shows when it's up). Reopening a session that's
  held already changes nothing.
- **The allowed folders are the dashboard's alone:** writing the hosting
  settings is a hard deny for every agent, never asked, since a
  phone-started session's prompts are answered from the phone.
- **Answered by the maintainer (2026-12-03):** a phone may start a
  session in a listed folder or any folder under one, and browses them;
  the host reopens running background sessions after a reboot or logout;
  Ctrl-] detaches (Ctrl-b is already a Telchar key), and how to detach
  is always shown: before attaching, in the attached UI's footer, and
  after detaching; attaching to a
  session open elsewhere works, one turn at a time. He approved building
  it in stages.

Design: [docs/design/background-sessions.md](docs/design/background-sessions.md).

- **Why:** a session lives only while a terminal or editor holds it, so a
  phone can't reopen a closed one or start one away from the Mac. The
  Mac's owner decides, at the Mac, where a phone may start work.

<a id="d96"></a>
### D96. Claude Code's own tools on the Claude Code route (2026-12-03)

Approved, being built. The maintainer's decision, 2026-12-03, after
tailbus said it's removing its Claude Code bridge for 1.0.

- **Claude Code runs its own tools** on the Claude Code provider: its
  built-in tools, and the user's plugins, skills, hooks, MCP servers,
  subagents, slash commands and CLAUDE.md. Not chosen: Telchar reading
  Claude's setup for every model, or serving Claude Code's tools to other
  models.
- **Telchar doesn't check the calls:** the user's Claude settings decide
  what runs, and Claude Code's prompts and questions are relayed to the
  terminal, the phone, or (headless) the tailbus sender.
- **Except the hosting files** [D92](#d92) protects, which Telchar
  controls itself, whatever the user's Claude settings allow.
- **The default** on the Claude Code provider; `tools: "telchar"` opts
  out. If Telchar's guard can't be applied, the session falls back to
  Telchar's tools with a notice.
- **Before 1.0.**

Design: [docs/design/claude-code-tools.md](docs/design/claude-code-tools.md).

- **Why:** moving tailbus bridge users to `telchar --headless` shouldn't
  cost them Claude Code's tools and setup.

- **As built (2026-12-04), the maintainer's answers:**
  - the setting is `providers.claude-agent.settings.tools`, read only from
    the global `telchar.json` (a per-repo file can't switch it);
  - refusing one of Claude Code's prompts without a reason, or dismissing
    its question, stops Claude's turn, as its own CLI does; with a reason,
    Claude goes on with it;
  - when Claude Code suggests no rule to remember, the prompt offers only
    once or no, as Claude Code's own dialog does (phone apps are told to do
    the same).

<a id="d97"></a>
### D97. `--read-only`, enforced on every provider (2026-12-03)

Planned. The maintainer's decision, 2026-12-03, after tailbus asked for a
read-only mode for the headless reviewer its review skill starts.

- **`--read-only`** for the interactive UI, `--headless` and `telchar
  run`, fixed for the process: nothing in the session loosens it.
- **What it allows:** reading, searching, web fetch and search, questions
  and todos, and in the shell only the read-only git commands the `review`
  agent allows. Edits, writes, other shell commands, MCP tools, jobs,
  subagents, sending on the bus and secret files are denied.
- **In [D96](#d96)'s mode it reuses Claude Code's own protection:** plan
  permission mode and only its reading tools. Trusted providers
  (Anthropic, OpenAI, xAI, Gemini) aren't handicapped by Telchar's own
  checks; Telchar still guards only the [D92](#d92) hosting files.

Design: [docs/design/claude-code-tools.md](docs/design/claude-code-tools.md#read-only-runs-d97).

- **Why:** a reviewer serving another agent should be kept read-only by
  the runtime, not by its brief.

<a id="d98"></a>
### D98. Shell commands get a no-op git editor (2026-12-03)

The maintainer's decision, 2026-12-03, on issue #154 (a bridge run's `git
rebase --continue` failed with "Terminal is dumb, but EDITOR unset").

- **When a command's environment names no editor** (`GIT_EDITOR`,
  `VISUAL` or `EDITOR`, even empty), Telchar sets `GIT_EDITOR=true`, and
  `GIT_SEQUENCE_EDITOR=true` unless that's set. git then keeps the message
  or todo list it prepared.
- **For every command, not only headless ones:** a shell command never has
  a terminal (it runs in its own session), so no editor can open even in
  the interactive UI.
- **A user's own editor variable wins,** as for the other non-interactive
  defaults. It does override `core.editor`, which couldn't open either.
- **Why `GIT_SEQUENCE_EDITOR` too** (beyond the issue): git asks the
  sequence editor for `rebase -i`'s list before `GIT_EDITOR`, and git's own
  non-interactive mode sets an editor the same way.

<a id="d99"></a>
### D99. "Always" on `git -c …` saves past the message (2026-12-03)

The maintainer's decision, 2026-12-03, on issue #152: in a bridge run, an
approved `git -c gpg.program=… commit` asked again for every new commit
message, because a command with an option before its subcommand is saved
exactly.

- **git's `-c key=value` options before the subcommand are kept exactly,
  and the rest is `*`:** `git -c gpg.program=/opt/gpg commit *`.
- **Still exact:** any other option before the subcommand (`-C`,
  `--git-dir`, `--no-pager`), and a `-c` value with a wildcard, quote,
  expansion or space.
- **Nothing it runs is hidden:** a program a `-c` option names
  (`gpg.program`, an alias, a pager) is its own resource, checked every
  time.
- **Like Claude Code's prefix rules** (`Bash(git commit:*)`), with the part
  that can run a program pinned.

<a id="d100"></a>
### D100. Refusals with nobody to ask: better advice, and repeats end the turn (2026-12-03)

The maintainer's decision, 2026-12-03, on issue #153 (a bridge run's model
retried a refused call for about 45 minutes).

- **The refusal says what to do:** don't retry it or work around it; carry
  on without it, or say in the answer what couldn't be done. `--auto` and
  config rules are mentioned only as what the person running it can do.
- **The same call refused three times in a turn** (same tool, same input)
  gets a note to stop trying it and its variants.
- **A fourth refusal ends the turn,** shown as "stopped: the same refused
  tool call was tried again". A repeat the loop guard skips counts when the
  call was refused before.
- **Like other harnesses:** Claude Code's auto mode also stops after
  repeated denials, and in a non-interactive run ends instead of looping.

<a id="d101"></a>
### D101. `telchar headless`: a wizard for headless agents, signing optional (2026-12-04)

Planned; being built. Approved by the maintainer 2026-12-04 (design #173
merged). The maintainer's decisions, 2026-12-04, after a headless
agent's commits failed to sign:

- **`telchar headless` starts a wizard of its own** for a headless
  agent: provider, model, effort, and everything a foreground session can
  set, so nobody has to look up arguments.
- **The default: the agent commits unsigned and the foreground signs.**
  `telchar headless sign` shows the agent's commits and diff, scans them
  for forbidden terms, squashes each branch into one commit by default,
  re-signs as the user's signing profile with one sign-off, verifies all
  of it, and prints the push and PR commands without running them.
- **Giving the agent a key is an option**, made from a subkey of the
  user's key or imported from a file.
- **Telchar runs each agent with its own login service,** as it runs the
  phone host ([D92](#d92)); not tailbus.
- **The agent works in git worktrees** of the user's repository, and a
  subkey made for it has no passphrase. Old bridge folders aren't adopted.
- **A headless agent is on the local bus only, always on, and never on
  tailbus.** It answers only the user's foreground sessions on this
  machine. Other machines reach it through a foreground session that is on
  tailbus. `telchar headless` manages only this machine's agents.
- **D91's headless tailbus mode is removed, on both sides.** `telchar
  --headless` no longer joins tailbus. tailbus drops its headless-agent
  service and docs before its 1.0. Its review skill moves to a one-shot
  `telchar run --read-only --agent review -m ... -f brief.md --output
  final`.

Design: [docs/design/headless-agents.md](docs/design/headless-agents.md).

- **Why:** setting up signing by hand is where headless agents break, and
  tailbus 1.0 removed the bridges `telchar bridge init` set up.
