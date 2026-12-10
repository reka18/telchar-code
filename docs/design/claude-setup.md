# Choosing Claude without Claude Code: the API or a subscription (D114)

Status: decided, awaiting approval (merge). The request is the
maintainer's, 2026-12-09:

> When telchar is installed and the user selects claude on a machine that
> doesn't have claude-code they should be presented with an option, use
> API or Subscription. If they choose subscription then they should
> confirm having telchar download and install claude-code
> programmatically.

The rest is this design's proposal. Facts about Claude Code come from its
documentation, read on 2026-12-09 and cited in [Sources](#sources).

## What was decided (2026-12-09)

The maintainer answered every question in this design the same day, and
added one more decision. None remain open. Merging approves the design.

- **Verification** ([Q1](#q1-how-the-download-is-verified)): Telchar
  verifies Anthropic's GPG-signed manifest itself, against the pinned
  key, then checks the SHA256 and the version before it runs `claude
  install`. The dependency for it is in
  [How it's built](#how-its-built).
- **Homebrew** ([Q3](#q3-homebrew)): yes. On macOS with `brew` present,
  `brew install --cask claude-code` is offered as a second row, and
  Telchar says Homebrew's copy doesn't update itself.
- **Login first** ([Q4](#q4-which-login-comes-first)): Claude Code's own
  login (`claude auth login`: the browser flow, with the pasted code
  over SSH), because it keeps Remote Control and the claude.ai
  connectors. The token comes second, and stays the default for headless
  agents.
- **Channel** ([Q2](#q2-which-channel)): `latest`.
- **Read-only** ([Q5](#q5-read-only)): no install in a `--read-only`
  process. Telchar shows the manual steps instead.
- **`~/.local/bin`** ([Q6](#q6-the-localbin-fallback-in-which)): when
  `claude` isn't on `PATH`, Telchar falls back to `~/.local/bin/claude`,
  and says which copy it uses.
- **`/login` everywhere** (a new decision): `/login` and `telchar auth
  login` put Claude Code's own browser login first, everywhere, with the
  token second. The token is still recommended for headless agents and
  for use over SSH only ([The sign-in lists](#the-sign-in-lists)).
- **Building** ([Q7](#q7-when-to-build-it)): right after approval, in
  two stages. Stage 1 is the choice, the verified install, the login,
  the CLI and the TUI. Stage 2 is the headless wizard, the phone's
  message and the Homebrew row.

## Why

Telchar reaches Claude two ways: the `anthropic` provider, with an API
key billed per token, and the `claude-agent` provider, which runs Claude
Code with the user's Pro, Max, Team or Enterprise login. A new user who
picks Claude on a machine without Claude Code gets a dead end today: an
error that says to install Claude Code and run `claude auth login`, with
a link. They have to leave Telchar, find the right install command, come
back, and find the login entry. And nothing tells them that an API key is
the other way in.

## What happens today

Every place a user picks Claude, and what it does when `claude` is
missing:

| Where | Today, with no `claude` |
|---|---|
| `/login` (TUI) and `telchar auth login` with no provider: the *Anthropic* row | Lists *Paste an API key*, *Claude Pro/Max: Claude Code token (recommended; works over SSH)*, *…paste a Claude Code token* and *…use your Claude Code login* (`signin::methods`, `crates/telchar-core/src/providers/signin.rs`). The key works. The token entry runs `claude setup-token` and fails with "Claude Code isn't installed: install it, then try again (https://code.claude.com/docs/en/setup)" (`crates/telchar/src/claude_token.rs:33`). The login entry reports "Claude Code is not installed. Install it, then run `claude auth login`." (`catalog.rs:161`). |
| The same lists: the *Claude Pro/Max (Claude Code)* row (`claude-agent`) | The three Claude Code entries, failing as above. Its state shows as not signed in. |
| `telchar auth login claude-agent` | Same messages, at the terminal. Without a terminal it prints the command to run. |
| `/provider` and `/model` (`crates/telchar/src/tui/provider_pick.rs`) | `claude-agent` isn't ready, so it sorts below the ready providers; picking it opens its sign-in, as above. |
| `-m claude-agent/…`, or a saved `claude-agent` model, at the first turn | The turn fails with "Install Claude Code and run `claude auth login` first" (`crates/telchar-ai/src/claude_agent/registry.rs:2207`). |
| `telchar headless` wizard, step 4, `claude-agent` | Only a Claude Code token is offered. Creating one fails with the `claude_token.rs` message, and the wizard falls back to pasting a token (`headless_wizard/wizard.rs`, `token_made`). |
| `--headless`, `telchar run` | The turn's error, as above. Nobody can be asked. |
| A phone ([D30](../../DECISIONLOG.md#d30)) | It changes the model with `PUT /v1/sessions/{id}/config` from the session's list. It can't sign in, so it can only get the turn's error. |

The API key is stored as every key is: in the data folder's `auth.json`,
mode 0600 (`crates/telchar-core/src/auth.rs`). A Claude Code token is
stored there too, and handed to Claude Code as its credential. Telchar
never stores Claude Code's own login and never signs in as Claude Code.

**How Telchar finds `claude`:** `$TELCHAR_CLAUDE_PATH`, or else the first
executable `claude` on `PATH` (`telchar_ai::claude_agent::which`). It
doesn't look anywhere else, so it misses `~/.local/bin/claude` when that
folder isn't on `PATH`. **The version it needs:** at least 2.1.248, and
2.1.257 to learn a model's context window without a prompt
(`claude_agent/probe.rs`, `MINIMUM_VERSION` and
`CONTEXT_DISCOVERY_VERSION`). An older version gets "…is too old; … Run
`claude update`."

## The decisions this rests on

- [D2](../../DECISIONLOG.md#d2): no hosted services. Downloading Claude
  Code from Anthropic is not a Telchar service, so this doesn't touch D2.
- [D9](../../DECISIONLOG.md#d9): Telchar's own releases ship a
  `SHA256SUMS` signed with minisign. `telchar upgrade` checks the
  signature with a key compiled in from `release_key.pub` and makes sure
  it names the version asked for. It checks the tarball against
  `SHA256SUMS` and checks that the new binary reports the expected
  version. Only then does it rename the binary over the old one
  (`crates/telchar/src/upgrade.rs`). It never touches a copy a package
  manager installed.
- [D87](../../DECISIONLOG.md#d87): what Telchar installs, it installs
  "by its package manager or as a pinned download checked against a hash
  compiled into Telchar, always with consent". A phone can't start a
  download. This design follows that rule. Claude Code isn't Telchar's to
  pin, so the trust anchor compiled in is Anthropic's release key, not a
  hash.
- [D96](../../DECISIONLOG.md#d96): on the Claude Code route, Claude Code
  runs its own tools. Nothing here changes that.
- [D97](../../DECISIONLOG.md#d97): `--read-only` is fixed for the process.
- [D101](../../DECISIONLOG.md#d101): a headless agent has its own `HOME`
  and its own login service. Its service gets the `PATH` saved with it
  (`crates/telchar-core/src/agent_service.rs`).
- [D5](../../DECISIONLOG.md#d5): design before code. Nothing is built
  until this is approved.

No decision says Telchar may run a remote install script. None forbids
downloading a third party's binary with consent and verification either:
D87 allows it in that form.

## What Claude Code's documentation says

- **The recommended install** is the native installer:
  `curl -fsSL https://claude.ai/install.sh | bash` on macOS, Linux and
  WSL. Its tab is labelled "Native Install (Recommended)". The setup page
  also lists Homebrew (`brew install --cask claude-code`, the stable
  channel, or `claude-code@latest`), WinGet, signed apt, dnf and apk
  repositories, and npm (`npm install -g @anthropic-ai/claude-code`,
  Node.js 22+, which installs the same native binary). The pages don't
  call npm deprecated: they list it under advanced options, and tell npm
  users who hit permission errors to switch to the native installer.
- **Verification:** each release publishes a `manifest.json` with the
  SHA256 of every platform's binary. The manifest is signed with an
  Anthropic GPG key (`https://downloads.claude.ai/keys/claude-code.asc`,
  fingerprint `31DD DE24 DDFA B679 F42D  7BD2 BAA9 29FF 1A7E CACE`), with
  a detached `manifest.json.sig`, from 2.1.89 on. macOS binaries are
  signed by "Anthropic PBC" and notarized. Linux binaries aren't signed
  one by one, and the manifest covers them. The installer downloads the
  binary and runs its `claude install`, which retries a download that
  fails its checksum. It refuses a release it can't confirm is genuine
  ("Release verification failed…"). The docs don't say how.
- **Where it goes:** `~/.local/bin/claude`, a symlink into
  `~/.local/share/claude/versions/`, plus `~/.claude.json` (which records
  the install method) and caches under `~/.cache/claude`. The XDG
  variables apply. The installer doesn't change `PATH`: it prints a
  setup note when `~/.local/bin` isn't on it.
- **Versions and channels:** `bash -s stable` or `bash -s 2.1.89` picks
  one, and `claude install [version|stable|latest]` does the same. The
  channel chosen at install becomes the auto-update channel. The default
  `autoUpdatesChannel` is `latest`.
- **Updates:** the native install updates itself in the background
  (`claude update` updates by hand). `DISABLE_AUTOUPDATER=1` stops only
  the background check. Homebrew and the Linux package managers don't
  auto-update.
- **Requirements:** macOS 13+, Ubuntu 20.04+, Debian 10+, Alpine 3.19+
  (musl builds exist, and need `bash`), Windows 10 1809+. 4 GB of RAM,
  x64 or ARM64, a CPU with AVX. The install needs about 512 MB free.
- **Login:** the first run of `claude` opens a browser. Without one,
  press `c` to copy the URL. Over SSH, in containers and in WSL2, the
  browser shows a code to paste at "Paste code here". `claude auth login`
  reads that code from standard input. `claude auth status` exits 0 when
  logged in. `claude setup-token` makes a one-year token through the same
  flow and prints it without saving it. A subscription means Pro, Max,
  Ultra, Team or Enterprise. The free plan doesn't include Claude Code.
- **Network:** the installer downloads from `downloads.claude.ai` and
  honours `HTTPS_PROXY`/`HTTP_PROXY`. A TLS-inspecting proxy needs
  `CURL_CA_BUNDLE` for the script, and `NODE_EXTRA_CA_CERTS` for
  `claude install`. Signing in needs `claude.ai`, `claude.com` and
  `platform.claude.com`.
- **Uninstall:** `rm -f ~/.local/bin/claude` and
  `rm -rf ~/.local/share/claude`.

## What the user sees

### The choice

When the user picks Claude and no `claude` is found, Telchar asks first:

```
How do you want to use Claude?

> Use your Claude subscription   Pro, Max, Team or Enterprise, through Claude Code (installs it)
  Use the API                    An Anthropic API key, billed per token

Enter choose   Esc back
```

The same dialog comes up wherever the user picks Claude:

- **`/login` and `telchar auth login` (no provider):** picking the
  *Anthropic* row or the *Claude Pro/Max (Claude Code)* row.
- **`/provider` and `/model`:** picking `claude-agent`, or a
  `claude-agent/…` model, when `claude` isn't found.
- **`telchar auth login anthropic` and `telchar auth login
  claude-agent`** at a terminal.
- **A turn that fails because `claude` is missing** in the TUI. The
  error stays as it is, and the transcript's notice offers the dialog
  ("Set up Claude: /login").

When `claude` is found, there's no choice dialog: the rows show their
sign-in entries, in the order in [The sign-in lists](#the-sign-in-lists).
**If Claude Code is installed but not logged in, there is no install
step:** *Use your Claude subscription* goes straight to the login
([Login](#login-after-the-install)).

### The sign-in lists

Decided on 2026-12-09: `/login` and `telchar auth login` put Claude
Code's own browser login first everywhere, with the token second. With
`claude` found, the entries read:

```
Anthropic
  Paste an API key
  Claude Pro/Max: use your Claude Code login (browser; keeps Remote Control and connectors)
  Claude Pro/Max: create a Claude Code token (recommended for headless agents and SSH-only use)
  Claude Pro/Max: paste a Claude Code token

Claude Pro/Max (Claude Code)
  Claude Pro/Max: use your Claude Code login (browser; keeps Remote Control and connectors)
  Claude Pro/Max: create a Claude Code token (recommended for headless agents and SSH-only use)
  Claude Pro/Max: paste a Claude Code token
```

- **Among the Claude Pro/Max entries, Claude Code's own login comes
  first** in both rows, so it's what a pick of *Claude Pro/Max (Claude
  Code)* runs by default. The Anthropic row's API key stays first,
  because that row is the API provider and the key is what *Use the API*
  means.
- **The login entry now signs in.** Today it only checks Claude Code
  and tells a logged-out user what to run. Now, when Claude Code isn't
  logged in, it runs `claude auth login` on the terminal, the way the
  token entry runs `claude setup-token` today: the TUI steps aside, the
  browser flow (or the URL and pasted code over SSH) runs, and the UI
  comes back and checks `claude auth status`. When Claude Code is
  already logged in, it checks and saves the models, as it does today.
- **The token's label** changes from "recommended; works over SSH" to
  "recommended for headless agents and SSH-only use".
- **The headless wizard** keeps offering only the token, its default.
- **The same order** applies to `telchar auth login` without a terminal:
  the printed list names `telchar auth login claude-agent` first and
  `telchar auth login claude-agent --token` second.

*Use the API* goes to the existing key entry for `anthropic` (the key
page offer, the masked field, `auth.json`). Then it opens the model
picker on `anthropic`'s models, as a key login does today.

### The subscription path: confirm, then install

**How to install (macOS with Homebrew).** On macOS, when `brew` is on
`PATH`, Telchar first asks which way to install. The native installer
is first, because Anthropic's docs recommend it:

```
Install Claude Code

> Claude Code's installer   recommended by Anthropic; updates itself
  Homebrew                  brew install --cask claude-code; doesn't update itself

Enter choose   Esc back
```

Without `brew`, and on Linux, there's no such step: the native installer
is the only way offered. apt, dnf and apk aren't offered because they
need root; their commands are in the manual steps.

**The Homebrew row** shows what it will run, with the default answer no:

```
Install Claude Code with Homebrew

Telchar will run, as you:
  brew install --cask claude-code

Homebrew checks the download. Homebrew's copy doesn't update itself:
update it with `brew upgrade claude-code`. Its cask follows Claude
Code's stable channel, about a week behind the latest release.

Install it? [y/N]
```

`brew`'s output shows on the terminal, as described below for the native
installer. Then come the same version check and the login. If the cask's
version is below Telchar's minimum, Telchar says to run `brew upgrade
claude-code` instead of `claude update`.

**The native installer.** Telchar first works out what it would install: the newest release on the
`latest` channel for this platform, read from `downloads.claude.ai` as
the installer reads it. Then it shows exactly what will happen, and the
default answer is no:

```
Install Claude Code

Telchar will download Claude Code 2.1.270 for darwin-arm64 from
  https://downloads.claude.ai/claude-code-releases/2.1.270/…
check it against Anthropic's signed release manifest
  (key 31DD DE24 DDFA B679 F42D  7BD2 BAA9 29FF 1A7E CACE)
and run its own installer, `claude install 2.1.270`, as you, not as root.
This is what https://claude.ai/install.sh does.

  Installs to   ~/.local/bin/claude -> ~/.local/share/claude/versions/2.1.270
  Updates       Claude Code updates itself (claude update)
  Remove it     rm -f ~/.local/bin/claude && rm -rf ~/.local/share/claude
  Needs         <download size> of disk and 512 MB of free memory

Install it? [y/N]
```

The version in this example is made up: the dialog shows the real
version, and the download size from the manifest.

**What "yes" runs.** These are the installer's own steps, with Telchar
doing the checks:

1. Download `manifest.json` and `manifest.json.sig` for that version.
2. Verify the signature against Anthropic's release key, pinned in
   Telchar with its fingerprint (decided:
   [Q1](#q1-how-the-download-is-verified); the verifier is in
   [How it's built](#how-its-built)). A signature that doesn't verify
   stops everything.
3. Download this platform's binary into a new owner-only folder in
   `~/.claude/downloads`, where `install.sh` downloads too
   (`DOWNLOAD_DIR="$HOME/.claude/downloads"`), not the system's
   temporary folder, which may be mounted noexec. Check its SHA256
   against the manifest. On macOS, also
   check its code signature (`codesign --verify --strict`, signed by
   Anthropic PBC).
4. Run `<binary> --version`, which must report the expected version.
   Then run `<binary> install <version>` as the user: exactly the
   version the confirmation showed, not whatever `latest` names by then. That puts the launcher
   and the versions folder in place, as `install.sh` does.
5. Delete the download folder, whatever happened.

Nothing is piped into a shell, and no script is run that wasn't shown.
`install.sh` itself is never run (decided:
[Q1](#q1-how-the-download-is-verified)).

**Where the output goes.** In the TUI, the install runs on the terminal
the way `claude setup-token` does today (`create_token` in
`crates/telchar/src/tui/mod.rs`). The UI steps aside, Telchar's steps
print one line each, `claude install`'s own output follows as it
prints, and the UI comes back afterwards. **Ctrl-C** stops the install,
not Telchar. At `telchar auth login` the steps simply print. In a
[D92](../../DECISIONLOG.md#d92) background session, the terminal is the
session's tmux pane, so whoever is attached sees the output.

**After the install,** Telchar runs `claude --version` with the full
path. It must be at least `MINIMUM_VERSION`. Then it re-runs Telchar's
login check (the existing probe), so `claude-agent` and its models show
up.

**If it fails,** Telchar says which step failed and why. The cases:

- no network, DNS, or a refused connection;
- a proxy: Telchar's downloads honour `HTTPS_PROXY`, `HTTP_PROXY` and
  `NO_PROXY`, and `claude install` gets the same environment, along with
  any `NODE_EXTRA_CA_CERTS`;
- a TLS error from an inspecting proxy;
- a signature or checksum mismatch;
- no space, or too little memory;
- `claude install` exiting non-zero, with the last lines of its output.

After any failure Telchar offers three things: *Try again*, *Use the API
instead*, and the manual steps (the `curl … | bash` line from the docs
and the setup URL). A partly downloaded binary is never left behind.

### Login after the install

Once `claude` works and isn't logged in, Telchar goes straight on to the
login on the same terminal. Claude Code's own login comes first
(decided: [Q4](#q4-which-login-comes-first)):

```
Sign in to your Claude subscription

> Use Claude Code's own login  claude auth login; keeps Remote Control and claude.ai connectors
  Create a Claude Code token   works over SSH with no keychain; saved by Telchar
```

- **Claude Code's own login (the default):** `claude auth login` on the
  terminal, Claude Code's browser flow. Telchar doesn't read or store
  anything from it. Over SSH, Claude Code shows a URL, and the browser on
  the user's own machine shows a code to paste back at `Paste code here`.
  Telchar passes the terminal through and touches nothing. Afterwards it
  checks `claude auth status` (exit 0 means logged in). If the keychain
  is locked over SSH, Telchar suggests the token, as it does today. It
  comes first because it keeps what Claude Code's docs say a token can't
  do: Remote Control and the claude.ai connectors.
- **Token:** the existing `claude setup-token` flow (`claude_token.rs`).
  Telchar saves the printed token in `auth.json` and never shows it.

Then the model picker opens on `claude-agent`'s models.

### Headless

- **`--headless` and `telchar run`** never ask and never install. The
  error becomes: "Claude Code isn't installed. At a terminal, run
  `telchar auth login claude-agent` to install it and sign in, or use
  `anthropic/…` with an API key."
- **The `telchar headless` wizard** runs at a terminal, so step 4 offers
  the same choice for Claude. *Use your Claude subscription* installs
  Claude Code with the same confirmation (and the Homebrew row on macOS
  with `brew`), and then creates a Claude Code token. The token stays
  the default for headless agents (decided:
  [Q4](#q4-which-login-comes-first)): it's the only sign-in an agent can
  use on its own today (D101). *Use the API* goes to the key entry.
- **The installed copy belongs to the user, not the agent.** It lands in
  the user's own `~/.local/bin`, never in the agent's home. If that
  folder isn't on the `PATH` the wizard saves for the agent's service,
  the wizard adds it to that saved `PATH`. The review screen says so.

### The phone

A phone can't start the install, as D87 says of the image describer.
`PUT /v1/sessions/{id}/config` is unchanged. A turn on `claude-agent`
whose `claude` is missing fails with the machine's message, which now
reads: "Claude Code isn't installed on this computer. At its terminal,
type /login and choose Claude to install it or use an API key." The
phone shows the turn's error as it already does, so the app needs no
change.

## Edge cases

- **A managed or locked-down machine.** The install may be refused:
  downloads blocked, `~/.local` not writable, or a policy that stops
  unsigned programs. Telchar reports the step that failed and offers the
  API and the manual steps. It never retries with `sudo`. If Claude
  Code's managed settings refuse to start the installed version
  (`requiredMinimumVersion`), Claude Code's own message is shown.
- **Linux on musl (Alpine 3.19+).** The manifest has
  `linux-x64-musl` and `linux-arm64-musl` builds. Telchar picks one when
  the system's C library is musl, detected the way the installer does.
  Claude Code needs `bash` or `zsh`. When neither is found, Telchar says
  so before downloading ("Claude Code needs bash: `apk add bash`").
  Other unsupported systems (FreeBSD, no AVX, 32-bit) get "Claude Code
  doesn't support this system" and the API option.
- **Windows** isn't covered: Telchar's releases are for macOS and Linux.
- **Read-only** (decided: [Q5](#q5-read-only)). A process started with
  `--read-only` doesn't offer the install. It shows the manual steps
  instead (the `curl … | bash` line, the Homebrew line on macOS with
  `brew`, and the setup URL), because D97 fixes that process to change
  nothing. The API key entry isn't affected: saving a login isn't a
  session action.
- **An install folder not on `PATH`** (decided:
  [Q6](#q6-the-localbin-fallback-in-which)). `which` gains one
  fallback: the native installer's `~/.local/bin/claude` (honouring
  `$HOME`), after `$TELCHAR_CLAUDE_PATH` and `PATH`. Telchar always says
  which copy it uses: `/login`, `telchar auth list` and the install's
  last line name its full path (for example "Claude Code 2.1.270 at
  /opt/homebrew/bin/claude"). When the copy is the fallback, they add:
  "Claude Code is at ~/.local/bin/claude, which isn't on your PATH.
  Telchar uses it from there; add ~/.local/bin to PATH to run `claude`
  yourself."
- **Already installed elsewhere** (Homebrew, npm, apt): `which` finds it
  and nothing is installed. An old version gets today's "Run `claude
  update`".
- **Updates stay Claude Code's job,** or Homebrew's for a cask install.
  Telchar never updates, downgrades or removes Claude Code, and never
  sets `DISABLE_AUTOUPDATER`. The minimum version check stays as it is,
  and names `brew upgrade claude-code` for a Homebrew copy.
- **Two Telchar windows** asking at once. The install takes a lock in
  Telchar's state folder, and the second window waits, then finds
  `claude`.
- **Homebrew on macOS** is the second row (decided:
  [Q3](#q3-homebrew)). Homebrew refuses to run as root itself, and
  Telchar's root check comes first anyway.

## Security

- **Never without explicit consent.** Only the user's own pick in
  `/login`, `/provider`, `/model`, the `telchar auth login` prompts, the
  headless wizard, or the failed-turn notice that opens one of these can
  start an install. The answer is read from the terminal, and the default
  is no. Piped input, `--yes`-style flags and config can't answer it.
- **The model can't start it.** No tool, slash command a model can run,
  bus request, tailbus message, phone request or hook leads to the
  install. A model that switches to `claude-agent` gets the turn's error,
  as today. This guards against prompt injection: text in a file or web
  page can at most make the model mention the install, never run it.
- **Never as root.** Telchar refuses to install when its effective user
  is root ("Run Telchar as yourself to install Claude Code"), and never
  calls `sudo`. The docs' rule for npm, "Do NOT use `sudo npm install
  -g`", says the same thing.
- **Verified before it runs.** The signature is checked against a
  key compiled into Telchar, with its fingerprint checked, then the checksum, then the macOS
  code signature, then the reported version. Only after all of them is
  `claude install` run. The pinned key can be overridden only in test
  builds.
- **No secrets in logs.** Install output goes to the terminal, never to
  Telchar's log, the transcript or the model. Tokens and pasted login
  codes aren't logged or drawn (Claude Code reads the login code
  itself). Telchar's log records only the steps, the version and the
  result.
- **Plain downloads.** HTTPS GETs with Telchar's user agent and no
  cookies or credentials, as `telchar upgrade` sends. Only
  `downloads.claude.ai` is contacted.
- **A clean download folder.** The download goes into a new owner-only
  (0700) folder in `~/.claude/downloads` (`paths::new_private_dir_in`;
  `~/.claude/downloads` itself must be the user's and writable by no one
  else, and not a symlink) that is removed
  afterwards, so another local user can't swap the binary between the
  check and the run.

## Tests

No test touches the network or installs the real Claude Code.

- **A fake release server** (the e2e harness's local HTTP server, set
  with a test-only `TELCHAR_CLAUDE_DOWNLOADS_URL`) serves a manifest, a
  signature made with a test key, and a fake binary. The fake binary is
  a script: `--version` prints a version, and `install` writes a fake
  `claude` into the test's `$HOME/.local/bin`.
- **The fake `claude`** answers `--version`, `auth status`, `auth login`
  and `setup-token` from fixtures, as the existing claude-agent tests'
  fakes do.
- **e2e, `telchar auth login claude-agent`** on a pseudo-terminal:
  - the choice appears only when `claude` is missing;
  - *No* and Esc install nothing;
  - *Yes* installs, then checks the version, then logs in, then saves the
    models;
  - *Use the API* reaches the key entry and saves to `auth.json`.
- **Negative and security tests:**
  - a bad signature, a signature by another key, a wrong checksum, the
    wrong version reported, and a manifest naming another version are
    each refused, run nothing, and leave no file behind;
  - running as root refuses;
  - piped input can't confirm;
  - `--headless`, `telchar run`, `--read-only` and a phone's config
    change never install;
  - no tool or bus request reaches the installer: a test checks the
    tools' list and the bus handlers;
  - install output and tokens are never in the log or the transcript.
- **Edge tests:**
  - `~/.local/bin` not on `PATH`: the fallback is found and the note is
    shown;
  - a musl system picks the musl build;
  - no `bash` on musl gets the message;
  - no network, a proxy variable passed through, and a failed `claude
    install`, each offering retry and the API;
  - two installs at once: the second waits;
  - already installed but logged out goes straight to login;
  - an old version gets "Run `claude update`".
- **Homebrew:** a fake `brew` on `PATH` on macOS shows the second row
  and receives exactly `install --cask claude-code`. Without `brew`, and
  on Linux, there's no row. A cask below the minimum version gets `brew
  upgrade claude-code`.
- **The pinned key:** a test checks the compiled-in key's fingerprint.
  rPGP is tested against a real `manifest.json` and `manifest.json.sig`
  saved from a Claude Code release in the repository, and against
  changed copies of both, which must fail.
- **Login order:** Claude Code's own login is the default after the
  install and the first Claude Pro/Max entry in `/login` and `telchar
  auth login`, in both rows. The token's label is the new one, and the
  token is the default in the headless wizard. Picking the login entry
  with Claude Code logged out runs the fake `claude auth login` on the
  terminal, and then checks `auth status`.
- **Which copy:** `/login` and `telchar auth list` name the full path of
  the copy used, and add the `PATH` note only for the fallback.
- **TUI unit tests** for the dialog's rows, keys and default, and for
  the headless wizard's step 4 with and without `claude`.

## How it's built

- **The OpenPGP verifier: the [`pgp`](https://crates.io/crates/pgp)
  crate (rPGP, https://github.com/rpgp/rpgp), MIT OR Apache-2.0,** at
  0.22 (released 2026-12-07). It's pure Rust, maintained, and its
  minimum Rust version (1.88) is below the workspace's 1.91. rPGP has
  no verify-only feature, so Telchar uses it with `default-features =
  false` (no `bzip2`, no `asm`) and calls only its parsing and
  signature verification: it reads the pinned public key and the
  detached `manifest.json.sig`, then verifies the manifest's bytes. It
  never signs, decrypts or touches a keyring. One small module wraps it,
  so nothing else in Telchar sees the crate. It accepts only what
  Anthropic's release signatures are: v4, a binary document signature,
  SHA-256, -384 or -512.
  - **RUSTSEC-2023-0071** (the `rsa` crate's Marvin timing side channel)
    is in rPGP's dependency tree and has no fixed version. It affects
    decryption and signing with an RSA private key, where timing can
    leak the key. Telchar only verifies signatures with a public key,
    so there's no secret to leak: it's not affected. An audit will still
    list it.
  - **Not chosen: `sequoia-openpgp`.** It's LGPL-2.0-or-later, and its
    default crypto backend is Nettle, a C library. Its pure-Rust backend
    (`crypto-rust`) has to be switched on together with its
    `allow-experimental-crypto` and `allow-variable-time-crypto`
    features.
  - **Not chosen: `gpg` on the machine.** Many machines don't have it,
    and its output and keyring state are the user's, not Telchar's.
- **The pinned key** is Anthropic's `claude-code.asc`, compiled in from
  a file in the repository (as `release_key.pub` is for D9). Telchar
  checks that its fingerprint is `31DD DE24 DDFA B679 F42D  7BD2 BAA9
  29FF 1A7E CACE` when it loads the key, and a test checks the same.
  Only test builds can replace the key. If Anthropic rotates the key, a
  Telchar release updates the file, and until then the install fails
  with "the release manifest isn't signed by the key Telchar knows",
  followed by the manual steps.
- **The SHA256** uses `sha2`, which `upgrade.rs` already depends on.

## The questions, decided

All seven were decided on 2026-12-09
([What was decided](#what-was-decided-2026-12-09)). Each answer comes
first, with what was recommended kept below it.

### Q1. How the download is verified

**Decided (2026-12-09): Telchar verifies the manifest itself,** against
the pinned key, then checks the SHA256 and the version before `claude
install`. The verifier is in [How it's built](#how-its-built).

What was recommended: Telchar does the installer's steps itself, as above. It
checks Anthropic's GPG-signed manifest against the fingerprint pinned in
Telchar, then the SHA256, then (on macOS) the code signature, and then
runs the binary's own `claude install`. That is the strongest check the
docs describe, and it matches D9's pattern for Telchar's own releases.
It needs an OpenPGP verifier in Rust: a verify-only use of a pure-Rust
OpenPGP crate, a new dependency. minisign can't read GPG signatures.

The alternative, closer to the request's wording: download
`https://claude.ai/install.sh` to a temporary file, show its path, size
and SHA256 (and offer to show the script), then run it with `bash`, not
piped. That relies on the script and on `claude install`'s own release
check, which the docs don't describe, and Telchar couldn't say what was
verified.

### Q2. Which channel

**Decided (2026-12-09): `latest`.**

What was recommended: `latest`, Claude Code's own default. Telchar needs at
least 2.1.248, and 2.1.257 for context windows. `stable` runs about a
week behind and could fall below a minimum Telchar has just raised.

### Q3. Homebrew

**Decided (2026-12-09): yes,** as a second row on macOS with `brew`
present, saying that Homebrew's copy doesn't update itself.

What was recommended: on macOS with `brew` on `PATH`, offer `brew install --cask
claude-code` as a second row under the native install, since the docs
list it. Then Homebrew verifies, and updates are `brew upgrade` (no
auto-update unless `CLAUDE_CODE_PACKAGE_MANAGER_AUTO_UPDATE=1`). The
native install stays the default, because the docs recommend it. The
alternative is native only, which is simpler and means one path to test.
apt, dnf and apk aren't offered, because they need root. Telchar shows
their commands in the manual steps.

### Q4. Which login comes first

**Decided (2026-12-09): Claude Code's own login first** (`claude auth
login`, the browser flow, with the pasted code over SSH), because it
keeps Remote Control and the claude.ai connectors. The token comes
second, and stays the default for headless agents. This answer differs
from the recommendation below.

What was recommended: the Claude Code token first, as the existing entry
already says ("recommended; works over SSH"). It works over SSH and in
headless agents, and Telchar can remove it. Claude Code's own login is
the second row. The alternative is Claude Code's own login first, which
is what `claude` itself does on its first run. Note what the docs say a
token can't do: Remote Control and claude.ai connectors.

### Q5. Read-only

**Decided (2026-12-09): no install in a `--read-only` process.** Telchar
shows the manual steps.

What was recommended: no install in a `--read-only` process, only the manual
steps, so D97's "nothing in the session loosens it" holds without an
exception. The alternative is to allow it, since it's the user's own
action at the terminal and not the model's.

### Q6. The `~/.local/bin` fallback in `which`

**Decided (2026-12-09): fall back to `~/.local/bin/claude`** when
`claude` isn't on `PATH`, and say which copy is used.

What was recommended: add it, with the note shown. The installer doesn't
change `PATH`, so without the fallback a fresh install is invisible to
Telchar on many machines. The alternative is to save the full path in
config (for example `providers.claude-agent.settings.path`) when Telchar
installs. That's explicit, but it's one more setting, and it misses a
copy the user installed by hand.

### Q7. When to build it

**Decided (2026-12-09): right after approval, in two stages.**

- **Stage 1:** the choice, the verified install, the login (including
  the new order of the sign-in lists and the `~/.local/bin` fallback),
  the CLI and the TUI.
- **Stage 2:** the headless wizard, the phone's message and the Homebrew
  row.

What was recommended: the same two stages.

## Sources

Read on 2026-12-09:

- https://code.claude.com/docs/en/setup: "Install Claude Code"
  (recommended native installer, Homebrew, WinGet), "Install with Linux
  package managers", "Install with npm", "Binary integrity and code
  signing" (manifest, GPG key and fingerprint, macOS notarization, Linux
  not code-signed), "Install a specific version", "Auto-updates",
  "Configure release channel", "Disable auto-updates", "System
  requirements", "Alpine Linux and musl-based distributions", "Custom
  launchers", "Uninstall Claude Code".
- https://code.claude.com/docs/en/quickstart: "Step 1" (native install,
  recommended).
- https://code.claude.com/docs/en/troubleshoot-install: "Verify your
  PATH" (the installer doesn't change PATH), "Check directory
  permissions", "Check network connectivity" (`downloads.claude.ai`,
  proxies), "TLS or SSL connection errors", "Release verification
  failed", "Install killed on low-memory Linux servers", "OAuth login
  fails in WSL2, SSH, or containers".
- https://code.claude.com/docs/en/authentication: "Log in to Claude
  Code", "Generate a long-lived token" (`claude setup-token`),
  "Credential management".
- https://code.claude.com/docs/en/cli-reference: `claude auth login`,
  `claude auth status`, `claude install`, `claude update`.
- https://code.claude.com/docs/en/network-config: "Network access
  requirements", "Proxy configuration".
- https://code.claude.com/docs/en/env-vars: `DISABLE_AUTOUPDATER`,
  `CLAUDE_CODE_PACKAGE_MANAGER_AUTO_UPDATE`.
- https://code.claude.com/docs/en/settings-reference:
  `autoUpdatesChannel`, `minimumVersion`.
