# Command line

Every command accepts `-h`/`--help`. `telchar --version` prints the version,
with the build it came from in brackets when there is one
(`telchar 0.8.0 (1a2b3c4d5e6f)`), so two builds of one version can be told
apart. When another `telchar` on your `PATH` is a different file with a
different version or build, it also says so on stderr, naming both and which
one `PATH` runs; the TUI says the same once as it starts
([D85](../DECISIONLOG.md#d85)).

| Command | Purpose |
|---|---|
| [`telchar`](#telchar) | The interactive UI. |
| [`run`](#telchar-run) | Run one prompt and print the result. |
| [`generate`](#telchar-generate) | One model call outside any session's history: text or an image. |
| [`session`](#telchar-session) | List, archive, export, import, delete, fork, undo, redo, diff sessions; migrate their media. |
| [`permissions`](#telchar-permissions) | List, edit or remove saved approvals. |
| [`models`](#telchar-models) | List providers and models. |
| [`auth`](#telchar-auth) | Sign in to providers (keys, browser and device logins), list or remove logins; sign in for another home or into a key file. |
| [`commands`](#telchar-commands) | List commands. |
| [`review`, `calibrate`](#telchar-review-and-calibrate) | Code review. |
| [`stats`](#telchar-stats) | Usage statistics. |
| [`worktree`](#telchar-worktree) | Manage git worktrees. |
| [`mcp`](#telchar-mcp) | MCP server status and OAuth. |
| [`automation`](#telchar-automation) | Scheduled and event-driven runs. |
| [`headless`](#telchar-headless) | Set up, change, start, stop and remove headless agents. |
| [`acp`](#telchar-acp) | Agent Client Protocol for editors. |
| [`serve`](#telchar-serve) | Local HTTP API. |
| [`debug`](#telchar-debug) | Inspect config and internals. |
| [`upgrade`](#telchar-upgrade) | Upgrade to the latest or a given release. |

## `telchar`

Opens the [interactive UI](interactive-ui.md).

| Flag | Meaning |
|---|---|
| `-m, --model provider/model` | Model to use (otherwise `model` from config). |
| `--agent ID` | Agent to start with (otherwise `default_agent`, else `build`). |
| `-c, --continue` | Continue the most recent session in this folder. |
| `-s, --session ID` | Continue this session. |
| `--prompt TEXT` | Send this prompt as soon as the UI opens. |
| `-w, --worktree[=NAME]` | Start in a new git [worktree](sessions.md#worktrees). |
| `--auto` | Approve every permission request that no rule denies, with no checks. |
| `--permission-mode MODE` | The [permission mode](interactive-ui.md#permission-modes) to start in: `build` (or `default`, `manual`), `plan`, `auto` or `acceptEdits` (otherwise [`permissionMode`](configuration.md#permission-mode), else Build). `auto` needs a classifier model on Telchar's own tools ([auto mode](permissions.md#auto-mode)): without one the UI starts in Build and says why. Any other value exits with an error listing these. With `--headless`, only `build` or `auto` ([auto mode for headless agents](headless-agents.md#its-asks)). Not with `--auto`. |
| `--read-only` | A [read-only run](permissions.md#read-only-runs): the model may read, search and run read-only git commands, and nothing else, whatever the agent, config or `--auto` say. |
| `--headless --name NAME` | One long-lived session with no terminal, on the [local bus](bus.md) under `NAME` (lowercase letters, digits and single hyphens, starting with a letter), never on tailbus. It's what a [`telchar headless`](#telchar-headless) agent's service runs ([D101](../DECISIONLOG.md#d101)), not something to start by hand. It continues the last session that ran under `NAME`; `--session`, `-m`, `--agent`, `--read-only`, `--auto` and `--permission-mode` apply (with `--auto`, a permission no rule denies is approved instead of asking the sender, with no checks; with `--permission-mode auto`, [auto mode](permissions.md#auto-mode)'s classifier decides: a blocked call isn't run and the turn carries on, and once auto mode pauses after too many blocks, the sender is asked). It takes requests only from your foreground sessions (the interactive UI and phone-started background sessions); a `telchar run`'s is refused. What would ask (a permission, a question) asks the session that sent the request ([details](headless-agents.md#its-asks)). `--name` is required with `--headless` and allowed only with it. If a running session already has `NAME` on the bus, it exits with status 1, saying which. `TAILBUS_AGENT` is taken out of its environment, so nothing it runs sees it: only a `telchar headless` agent whose answers say so is [on tailbus too](headless-agents.md#on-tailbus-too) ([D126](decisions/d126.md)). |
| `--any-folder` | Start outside a repository without asking (see [below](#starting-outside-a-repository)). Accepted by `run` too. |
| `--print-logs` | Accepted on every command, but has no effect yet. |

### Starting outside a repository

A session's project is the repository above the folder it starts in, so
starting in a subfolder of a repository is fine. Outside any repository
the folder itself is the project: the model sees everything under it. So
the UI and `telchar run` warn first:

| Where | At a terminal | With no terminal (a service, a script) |
|---|---|---|
| A repository, or a folder in one | Nothing. | Nothing. |
| Any other folder | Asks `Start here anyway? [y/N]`. A yes is remembered for that folder. | A warning on stderr, then it runs. |
| Your home folder, or `/` | Asks every time. | Refused, before anything is sent. |

`telchar run` asks on the terminal even when its message is piped in.
"Your home folder" is both `$HOME` and your account's home, so a run
that's given its own `HOME` and starts in yours is still refused.

`--any-folder` (or `TELCHAR_ANY_FOLDER=1`) skips the question and the
refusal. `"repo_warning": false` in your own config turns off the warning
for other folders; config is never read from the folder itself, so a folder
can't. Your answers are
in `folders.json` in the state folder.

## `telchar attach`

`telchar attach [SESSION]` goes into a [background session](background-sessions.md)
in this terminal; with no session it lists them to pick from. Ctrl-]
detaches and leaves it running.

## `telchar configure`

`telchar configure` is the dashboard for [background sessions](background-sessions.md#telchar-configure):
it installs the host's login service, and sets the folders your phone may
start sessions in, the model and agent they start with, and how many may
run at once. It lists the background sessions running, to attach to or
stop. It needs a terminal.

## `telchar headless`

```sh
telchar headless          # the dashboard; the wizard when there are no agents yet
telchar headless NAME     # the wizard for NAME: a new agent, or change it
```

Sets up [headless agents](headless-agents.md): Telchar sessions of your
own that run at login and work for your foreground sessions over the
local bus ([D101](../DECISIONLOG.md#d101)). The dashboard lists this
machine's agents (whether each runs, its model, its folder and how it
signs); Enter changes one, `n` makes one, `s` starts or stops it, `l`
shows its log, and `u` removes it (its service, and its folder only when
you say so). The wizard asks, one screen each: the name, its folder, the
repository it works in, the provider and its sign-in, model and effort,
the agent and mode, what it may do without asking, and its git identity
and signing; then it shows what it will write and the command its
service runs, and saves only when you press Enter there. See
[Setting one up](headless-agents.md#setting-one-up-telchar-headless).

It needs a terminal: with none, it says so and exits with status 2.

## `telchar run`

Runs one prompt without the UI and prints the answer. Piped stdin is appended
to the message.

```sh
telchar run "explain what src/main.rs does"
telchar run -m anthropic/claude-sonnet-4-5 "add a --verbose flag"
git diff | telchar run "review this change"
telchar run --agent plan "how should I restructure the config module?"
telchar run -f screenshot.png "what's wrong with this layout?"
telchar run -c "now add tests for it"
telchar run /standup                  # a custom command, with optional arguments
telchar run --format json "list the TODOs" | jq .
```

| Flag | Meaning |
|---|---|
| `-m, --model provider/model` | Model to use. |
| `--agent ID` | Agent to use (otherwise `default_agent`, else `build`). `plan` is read-only. |
| `-f, --file PATH` | Attach a file (repeatable). Text goes into the message, and images, PDFs and videos are sent for the model to see. Every file is checked before anything is sent: a missing file, a folder, a FIFO or other special file, or a file over 20 MiB stops the run (exit 1), naming the file and why. A symlink is followed and its target checked. A [secret file](permissions.md#secret-files), or a symlink to one, stops the run too, even with `--auto`, unless an allow rule in your config names it. |
| `--format default\|json` | `json` prints one JSON object per event, for scripts. |
| `--output all\|final` | What the default format prints on stdout. `all` (the default) streams the text of every step. `final` prints only the final answer when the run ends: the last step's text, or the last step's that had any text. Narration between tool calls is left out, while tool activity still goes to stderr. A program reading the answer wants `final`. It can't be combined with `--format json`, which already gives every event. |
| `--auto` | Approve every permission request that no rule denies, with no checks. |
| `--permission-mode MODE` | `build` (the default) or `auto`: [auto mode](permissions.md#auto-mode), as Claude Code's `-p` runs it. A classifier model decides what the rules would ask; a blocked call isn't run and the run carries on; once auto mode pauses after too many blocks, what would ask is asked as without it (on the terminal, refused with none). Without a classifier model the run goes on in Build, with a warning saying why. Not with `--auto`; any other mode exits with an error (for plan mode, use `--agent plan`). |
| `--read-only` | A [read-only run](permissions.md#read-only-runs): the model may read, search and run read-only git commands, and nothing else, whatever the agent, config or `--auto` say. |
| `--thinking` | Show the model's reasoning. |
| `-c, --continue` | Continue the most recent session in this folder. |
| `-s, --session ID` | Continue this session. |
| `--title TEXT` | Title for a new session (otherwise one is generated). |
| `--archived` | Archive the session before its prompt runs, so it stays out of session lists even if the run fails or is stopped (scripted or CI runs). |
| `-w, --worktree[=NAME]` | Run in a new git worktree (a name needs the `=`). |
| `--effort LEVEL` | (New after 0.4.1, as are the four below.) Reasoning effort: one of the model's levels (see `/effort`), or `default`. A level the model doesn't have is refused before anything is sent. |
| `--tools LIST` | Offer only these built-in tools (`read,grep`; `bash` and `task` are accepted for `shell` and `subagent`). Every other tool is denied, MCP tools, plugin tools and automations included, and no configured rule can allow it again. |
| `--no-tools` | Offer no tools at all. |
| `--no-mcp` | Connect no MCP servers. |
| `--usage-log PATH` | Append a JSON line to `PATH` for each model step (`type: "step"`, with `model`, `input`, `output`, `cache_read`, `cache_write` and `reasoning`; `usd` only when the provider reports a billed cost above 0; `usd_estimated`, Telchar's estimate from the token counts and the model's rates, when every count the step has is priced; and on [Bifrost](configuration.md#bifrost) `request_id`, the gateway's id for the request, and `served_model`, the model that ran) and each tool call (`type: "tool"`, its `name`, and `path` for file tools), as the run goes. A run on Bifrost also ends with one `type: "run"` line, `usd_quota`, what the virtual key's budget moved by over the run (see [Bifrost](configuration.md#bifrost) for its caveats). `usd` and `usd_estimated` are never mixed: a computed figure is never written as `usd`. The file is created readable only by you, and a symlink is refused. |
| `--max-steps N` | The most model calls the turn takes, over the agent's `steps`; `0` is no limit. Without it, the agent's `steps`, else no limit ([D120](decisions/d120.md)). At the limit the model summarizes with its tools off, and the run stops with exit code 3, `"stopped": "step_limit"` on the `done` event, and a line on stderr saying how to carry on ([Step limit and resuming](headless.md#step-limit-and-resuming)). On Claude Code's own tools it reaches Claude Code as `--max-turns`, and Claude Code stopping there is the same stop (exit code 3), without Telchar's summary step. |

The message can come on stdin alone (`echo "review this" | telchar
run`). `TELCHAR_DB` points a run at another session database, so a
program running Telchar for others (see [a run for another
agent](tailbus.md#a-run-for-another-agent)) keeps those sessions apart from yours, and `-c` continues the latest one
there.

**The run's session id.** Every `--usage-log` line (`step`, `tool` and
`run`) has a `session` field, and so does the `done` event that ends
`--format json`, also when the model fails or the run is interrupted
(the first Ctrl-C or SIGTERM).
That's the supported way for a program running Telchar to learn which session a run used, to continue it with `-s` or
audit it with `session export`. The `>` line on stderr names it too, but
it's meant for people. A run that fails before it sends anything (an
unknown model, a `-f` file it can't take, a usage log it can't open, `-c`
with nothing to continue) prints no `done`: it exits 1 with the reason on
stderr. Nor does a run stopped by a second Ctrl-C, which exits 130 at
once; its session id is in the usage log's lines, if it got that far.

When a run ends, however it ends (an answer, an error, Ctrl-C or
SIGTERM), it copies the session database's write-ahead log into the
database file, so `telchar.db` alone holds the run and can be copied
without its `-wal` file. It's best effort: another process using the
database at that moment may keep part of the log, which stays valid, and
the run doesn't wait on it for more than a moment.

Without `--auto`, requests that a rule marks `ask` are asked on the
terminal (in auto mode, those the classifier doesn't decide). See [answering a request](permissions.md#answering-a-request). The
`question` tool is not offered without a terminal or with `--auto`.

## `telchar generate`

```sh
telchar generate [-m provider/model] PROMPT          # text from a chat model; nothing is stored
telchar generate --session ID PROMPT                 # from that session's context; only its usage is added
telchar generate -m provider/model --image out.png PROMPT   # an image, saved with its real extension
telchar generate -m provider/model --questions q.json PROMPT # a decision model's answers, as JSON
```

A decision (classifier) model, models.dev `type: decision`, answers named
questions about the prompt with probabilities rather than text. The
questions file is a JSON array of `{"type": "predicate", "name",
"instructions", "criteria": {"true", "false"}}`, `{"type": "choice",
"name", "instructions", "choices": [{"value", "description"}]}` and
`{"type": "score", "name", "instructions", "levels": [{"label",
"description"}]}`; the answers come back in question order (a predicate's
`probability`, a choice's `choice` and per-value `probabilities`, a
score's probability-weighted `score`), with the cost the provider
reported. System One hosts (TypeSafe, OpenRouter, OpenCode Zen,
llama.cpp-compatible servers) and Google's decisions API are supported.
A provider configured with a `baseURL` and no key, such as LM Studio, is
called without auth.

A call is retried only when the provider never ran it (a refused
connection, a throttle, an overloaded server, at most three times), since
each attempt may be billed. With `--session`, the request is what the
session's next step would send (its system prompt, history and tools,
with any instruction change since then as an update) followed by the
prompt; the history is not changed, and a failure is retried from the
start like a step.

## `telchar session`

```sh
telchar session list [--all] [--archived] [--children] [--search TEXT] [--json]   # this folder's sessions (--all: every folder; --archived: the archived ones; --children: subagent sessions too; --search: titles containing TEXT)
telchar session archive ID              # keep it, out of lists
telchar session unarchive ID
telchar session export ID [--sanitize] > session.json
telchar session import session.json     # or - for stdin
telchar session delete ID               # also deletes its subagent sessions
telchar session messages [ID]           # its messages, numbered
telchar session fork  [ID] [--before N] # a copy through the latest message, or up to message N
telchar session diff  [ID] [--from N [--to M]]  # file changes since the latest turn began, or by the turns of prompts N through M
telchar session undo  [ID]              # restore the files and hide the latest turn
telchar session redo  [ID]              # bring it back
telchar session migrate-media [ID]      # move inline media into the blob store (default: every session)
```

`messages`, `fork`, `diff`, `undo` and `redo` default to the latest session in this folder. See
[sessions](sessions.md).

`--children` also lists subagent sessions, each under the session that
started it (nested ones further in), and with `--json` each has its
`parent_id`. Archiving and `--search` pick the top-level sessions, and
their subagent sessions come with them. A subagent session whose parent
isn't listed (it's in another folder) names it.

The database these commands read is `$TELCHAR_DB`, else `telchar.db`
in the data folder; `telchar debug paths` shows which. Only `session
import` (and `run`, the UI and the other commands that start sessions)
creates it. When it isn't there, the rest say so with its full path:
`session list` prints `No sessions: there's no session database at PATH`
and exits 0 (with `--json`, `[]` on stdout and that on stderr), and a
command that needs a session fails with exit 1. When it's there and
nothing matches, `session list` names it too: `No sessions for this
folder in PATH (--all lists every folder's).` `telchar stats` doesn't
create it either.

## `telchar context`

```sh
telchar context stores [--json]                       # each context store: found or not, where it looked, session count
telchar context list [--store S] [--all] [--search TEXT] [--json]   # this folder's sessions first (--all: every folder's)
telchar context show STORE:SESSION [--turns N] [--json]             # the preview, redacted; or --file FILE
telchar context import STORE:SESSION [--mode summary|last|full] [--turns N] [--model M]
        [--session ID] [--yes] [--dry-run]
```

`SESSION` is an id, a unique id prefix, or `latest` (the newest for this
folder); `--file FILE` names a `telchar session export` file instead.
`import` makes a new session unless `--session` names one. The stores so
far are `telchar` (this database, or `--file`) and `claude-code` (Claude
Code's transcripts in `~/.claude/projects`, or under `$CLAUDE_CONFIG_DIR`).
Reading Claude Code's folder asks first, on the terminal; with no
terminal, an approval saved with **always** in the UI or an
`external_directory` allow rule in your config lets it, and otherwise the
command is refused, naming the rule to add (see
[Claude Code sessions](sessions.md#claude-code-sessions)).

`--mode summary` is the default (`--turns N` alone means `--mode last`):
the model writes a summary now, with the session's model or `--model`. Its
estimated cost is shown and confirmed at the terminal before anything is
sent; without a terminal the import is refused unless `--yes` is given,
the only way to skip the question. `--dry-run` prints what would be sent
and sends nothing. See [importing context](sessions.md#importing-context).

## `telchar permissions`

```sh
telchar permissions [list] [--all] [--json]   # this project's saved approvals (--all: every project's)
telchar permissions edit ID --resource 'git diff *' [--action shell]
telchar permissions remove ID [ID...]
```

What "always" answers saved for the project (see
[saved approvals](permissions.md#saved-approvals)). An edit or removal
applies to running sessions at their next request.

## `telchar auto-mode`

```sh
telchar auto-mode defaults   # Telchar's default classifier rules
telchar auto-mode config     # the rules auto mode uses here
```

[Auto mode](permissions.md#auto-mode)'s classifier rules as JSON, the
four lists `environment`, `allow`, `soft_deny` and `hard_deny`:
Telchar's defaults, or what [`autoMode`](configuration.md#auto-mode) in
your global `telchar.json` makes of them (with the defaults where a list
says `"$defaults"`). A per-repo file's `autoMode` is ignored, with a
warning on stderr.

## `telchar models`

`telchar models` lists the built-in and configured providers with their
configured models. `telchar models PROVIDER` asks that provider's API which
models it offers, and keeps the answer for the
[pickers](interactive-ui.md#pickers) and model resolution. `--refresh` first fetches the
[model catalog](configuration.md#the-model-catalog-modelsdev) into the cache,
even when background fetching is off.

For a provider with a [`swap`](configuration.md#swapping-the-servers-model-swap)
setting, `telchar models PROVIDER` also runs its `list` and prints the
models the server can load, marking the live and configured ones (a server
that is down or busy loading still gets this part):

```text
$ telchar models cluster
cluster/big-model-2bit

cluster can load (`telchar models swap cluster MODEL`; loading takes a while):
cluster/big-model-2bit  (live, configured, 42.4 GB)
cluster/big-model-3bit  (58.1 GB)
```

`telchar models swap PROVIDER MODEL` loads `MODEL` on that server with the
`use` command, showing its output as it goes, and prints `provider/model`
when it is loaded; it exits 1 with the reason (and, from tblink, how many
bytes short the memory is) when it is not. It runs only from a terminal,
never inside a Telchar session's shell, and only with a `swap` from the
global config. It does not change your default model: use `--model` or
`/model`.

## `telchar auth`

```sh
telchar auth login             # pick a provider from a list (in a terminal)
telchar auth login PROVIDER    # prompts without echo, or reads stdin
telchar auth login PROVIDER --home DIR     # into another home's auth store
telchar auth login PROVIDER --to-file PATH # the key or token alone, in a 0600 file
telchar auth list              # where each provider's key comes from
telchar auth logout PROVIDER
```

Without a provider, `auth login` is the [sign-in picker](getting-started.md#signing-in)
in the terminal: a numbered list of providers with their state, then the
provider's ways in (a browser or device login, a key read without echo,
Claude Code's login, …) and **Sign out** for a saved login. Claude Code's
own login comes before the token, and runs `claude auth login` on the
terminal when Claude Code isn't logged in.

**Claude without Claude Code** ([D114](decisions/d114.md)): at a terminal,
`telchar auth login claude-agent`, `telchar auth login anthropic` and the
picker's Anthropic or Claude Pro/Max row ask *How do you want to use
Claude?*: a subscription through Claude Code, which Telchar installs after
a confirmation (default no) and verifies against Anthropic's signed
release manifest, or an API key. Piped input can't answer: without a
terminal, `telchar auth login claude-agent` says what to run at one, and
`anthropic` reads a key. With `--read-only` the manual steps are shown
instead; as root it refuses. See
[Claude without Claude Code](getting-started.md#claude-without-claude-code).
`telchar auth list` names the `claude` used, and says when it is the
`~/.local/bin/claude` that isn't on your `PATH`. Its last row,
**For another home or a file…**, runs the picker again with `--home` or
`--to-file`. Without an interactive
terminal it asks nothing: it prints each provider with its state and the
command that signs in to it, and exits with an error. Flags other than
`--home` and `--to-file` need a provider.

| `auth login` flag | Meaning |
|---|---|
| `--oauth` | Sign in through the provider's OAuth instead of pasting a key: `openai` ([Sign in with ChatGPT](configuration.md#sign-in-with-chatgpt)), `xai` ([SuperGrok](configuration.md#xai-supergrok-login)), [`poe`](configuration.md#poe), [`gitlab`](configuration.md#gitlab-sign-in), [`digitalocean`](configuration.md#digitalocean), [`snowflake-cortex`](configuration.md#snowflake-cortex). |
| `--client-id ID` | Your OAuth app's client id, for `github-copilot` (device flow) or with `--oauth`. |
| `--register` | `openai --oauth`: opt in to OpenAI's agent registration, which registers a client of your own named Telchar ([may be rejected](configuration.md#sign-in-with-chatgpt)). |
| `--enterprise HOST` | `github-copilot`: a GitHub Enterprise host (`company.ghe.com`). |
| `--profile NAME` | `amazon-bedrock`: sign with this AWS profile instead of saving a key. |
| `--cli` | `azure`: use Azure CLI (`az login`) tokens instead of a key. |
| `--project ID`, `--location L` | `google-vertex`: Application Default Credentials in this project (location default `global`). |
| `--field KEY=VALUE` | Another answer the login asks for, such as `accountId=…` for Cloudflare (asked in the terminal otherwise). |
| `--home DIR` | Save the login in another Telchar home's auth store (`DIR/.local/share/telchar/auth.json`), such as the `HOME` a [headless run](headless.md#its-own-home-and-config) is given, reading that home's config rather than yours or a project's. `DIR` must exist and can't be your own home. No default model is chosen for you, and `claude-agent` takes a token (as with `--token`). At a terminal, a key can be taken from an environment variable you name. |
| `--to-file PATH` | Write the key (or for `claude-agent` a Claude Code token) to `PATH` alone, created 0600 in an owner-only folder and never through a symlink, and name the environment variable a run reads it from (`FIREWORKS_API_KEY`, `CLAUDE_CODE_OAUTH_TOKEN`). Only a key or a token: an OAuth login, or a key that needs other answers, needs `--home`. An existing file is replaced only after a yes at a terminal. |

Keys are saved in the data folder's `auth.json`, readable only by you.
Config and environment variables take precedence over saved keys. See
[providers](configuration.md#saved-keys).

## `telchar commands`

Lists the commands available as `telchar run /name ...` and in the UI:
built-in, custom, and MCP prompts (with their argument names), each with its
description. See [skills and commands](skills-and-commands.md).

## `telchar review` and `calibrate`

```sh
telchar calibrate [-m provider/model]
telchar review [TARGET] [--comment] [-m provider/model]
```

`TARGET` is a commit, a range (`a..b`), a branch, or a pull request (`#12`,
which needs `gh`). The default is uncommitted changes. `--comment` posts the
review to the pull request. See [code review](code-review.md).

## `telchar stats`

Summarizes usage from the local session store: an activity calendar,
sessions, prompts, steps, tokens, tool success, active days and your best
streak.

| Flag | Meaning |
|---|---|
| `--days N` | The last N days (0 or 1: today). |
| `--year Y` | A calendar year (default: this year so far). |
| `--all` | All time. |
| `--project PATH` | Only sessions in this project (`.` for the current one) or folder. |
| `--models` | Add the per-model table. |
| `--tools` | Add the tool reliability table (error rate, median duration). |
| `--cost` | Add cost and token details. |
| `--full` | Every table. |
| `--limit N` | Rows per table (default 10). |
| `--json` | Print the numbers as JSON. |

In a terminal narrower than 68 columns the model and tool tables put each
row on two lines (the name, then its numbers), so nothing is cut off.

Cost needs prices: the [model catalog](configuration.md#the-model-catalog-modelsdev)'s,
or a model's own [`cost`](configuration.md#adding-or-overriding-a-provider).

## `telchar worktree`

```sh
telchar worktree list
telchar worktree create [NAME] [--from REF] [-b BRANCH]   # prints the path
telchar worktree remove NAME_OR_PATH [--force]
```

See [worktrees](sessions.md#worktrees).

## `telchar mcp`

```sh
telchar mcp list           # connect to each server and list its status and tools
telchar mcp auth [NAME]    # OAuth login for a remote server (opens the browser; without NAME, pick one in a terminal)
telchar mcp logout NAME    # forget its tokens
```

See [MCP](mcp.md).

## `telchar automation`

```sh
telchar automation add --name NAME (--at T | --every I | --cron C | --event SERVER:EVENT) \
  (--prompt TEXT | --code-file FILE) [options]
telchar automation list [--all]
telchar automation pause ID
telchar automation resume ID
telchar automation remove ID
telchar automation log ID
telchar automation serve       # run automations in the foreground (launchd, systemd)
telchar automation run-due     # fire whatever is due once and exit
```

See [automations](automations.md) for the options.

## `telchar acp`

Speaks the Agent Client Protocol on stdin and stdout, for editors such as Zed.
See [editors](editors-acp.md).

## `telchar serve`

```sh
telchar serve [--host 127.0.0.1] [--port 4096] [--token TOKEN] [--auto]
```

A local HTTP API that always requires a bearer token. Without `--token` (or
`$TELCHAR_SERVER_TOKEN`), the token in the data folder's `serve-token` is
used, and it is generated on first use. Any host other than loopback requires
an explicit `--token`. See [local server](local-server.md).

## `telchar bus`

The [local bus](bus.md) between sessions on this machine.

| Command | |
|---|---|
| `telchar bus peers [--json]` | The sessions on the bus: name, project, agent, model, busy, paused. |
| `telchar bus inbox [SESSION] [--json]` | The messages waiting for a session (default: the newest one in this folder). |

## `telchar headless`

Headless agents ([D101](../DECISIONLOG.md#d101)).

| Command | |
|---|---|
| `telchar headless sign NAME [BRANCH]` | Sign agent `NAME`'s unsigned work in its worktrees (`--repo PATH`, `--worktrees DIR` override the agent's; with both, `NAME` may be left out and `--branch` names the branch; an agent with its own key is refused): show the plan and scan it, get the go-ahead (yours at a terminal, or, when a model runs it, your approval of the plan in its permission prompt), squash each branch (`--keep` to keep the commits; `-m MESSAGE` or `--message-file FILE` for the message, needed without a terminal), re-sign as you, verify, and print the push and PR commands without running them. `--preview` shows the plan and changes nothing. `--base REF`, `--forbid PATTERN` (repeatable), `--yes-forbidden`, and `--name`, `--email`, `--key`, `--gnupghome`, `--gpg-program` for the signing profile. See [signing an agent's work](headless.md#signing-an-agents-work-telchar-headless-sign). |

## `telchar remote`

[Remote access from a phone](remote.md), in development. A phone pairs
only from a session, with `/mobile` ([D81](../DECISIONLOG.md#d81)); there's
no `telchar remote pair`. Only `start` (and `/mobile`) start the gateway or
touch the network.

| Command | |
|---|---|
| `telchar remote devices [--all] [--json]` | The paired devices and the sessions each has (`--all`: revoked ones too). |
| `telchar remote revoke DEVICE` | Unpair a device (its id, a prefix of it, or its name) and close its connections. |
| `telchar remote start` | Start the gateway, turning `remote.enabled` on. |
| `telchar remote stop` | Stop the gateway. |
| `telchar remote id` | This machine's node id. |
| `telchar remote status [--json]` | Whether the gateway runs, its relay and addresses, connections and paired devices, with each one's last connection. |
| `telchar remote log [-n N] [-f] [--device NAME\|ID] [--since DURATION]` | The gateway's connection log: each connection's path and its changes, how and why it ended, and refusals by kind; device names added as it prints. |

## `telchar debug`

| Command | Shows |
|---|---|
| `debug paths` | The config, data, tool-output, scratch and cache folders, and the session database (`db`): its full path, whether `TELCHAR_DB` set it, and whether it's been created yet. |
| `debug config` | The merged config, the files it came from (per-repo files marked with the `path` that matched), and warnings such as equally specific per-repo files. |
| `debug sandbox` | Whether this machine can sandbox shell commands (and why not), what happens to commands with the config here, and the policy a command in this folder would get; `--profile` adds the macOS Seatbelt profile. See [Sandbox](sandbox.md#telchar-debug-sandbox). |
| `debug agents` | Every agent, its tools and its final permission rules, with the broad allows [auto mode](permissions.md#auto-mode) drops listed as `(dropped in auto mode)`. |
| `debug plugins` | The plugins compiled into this binary, and whether config turns them off. |
| `debug model [provider/model[#variant]]` | What a model resolves to: provider, URL, protocol, limits, extra body, provider options (JSON), the selected variant, and every variant with its options. |
| `debug prompt [-m MODEL] [--agent ID]` | The system prompt an agent would get here. |
| `debug links [--check]` | Every outside page Telchar shows or opens (API key pages, setup and help pages). `--check` requests each one: a page that is gone fails the command, and one that moved, blocks scripts or had a server error is a warning. `scripts/release.sh` runs it before each release. |

## `telchar upgrade`

```sh
telchar upgrade [VERSION] [-m, --method binary|brew|cargo] [--check]
```

Also `telchar update`. Without `VERSION` it upgrades to the latest
published release of [reka18/telchar-code](https://github.com/reka18/telchar-code/releases)
(drafts and prereleases are never "latest"), but never to one older than
the running copy: then it refuses (and `--check` says this copy is newer).
`VERSION` may have a leading `v`, and may be older than the running one: a
rollback has to be named. `--check` only says whether another release is
out.

How it upgrades depends on where this copy lives:

| Installed with | `telchar upgrade` |
|---|---|
| `install.sh` or a release tarball | Downloads `SHA256SUMS` and its signature `SHA256SUMS.minisig` and checks the signature (see below), then downloads `telchar-<version>-<target>.tar.gz`, checks it against `SHA256SUMS`, checks that the binary in it runs and reports `<version>`, then renames it over the running binary (so a failure at any step leaves the old one untouched). |
| Homebrew (a `Cellar/telchar` path) | Changes nothing; tells you to run `brew upgrade reka18/tap/telchar`. |
| `cargo install` (`~/.cargo/bin`) | Changes nothing; prints the `cargo install` command. |
| A source checkout (`target/...`) | Changes nothing. |
| The apt package (a file dpkg lists for `telchar`) | Changes nothing; tells you to run `sudo apt update && sudo apt install --only-upgrade telchar`. |
| Another system folder (`/usr/bin`, `/usr/lib`, the Nix or Guix store, Snap, Flatpak, MacPorts' `/opt/local`) | Changes nothing; update it with the package manager that owns it. |

A copy found in Homebrew's, cargo's or a system package manager's folders is
never replaced, whatever `--method` says. If the method can't be detected at
all, pass `--method binary` for a copy you installed from a tarball. The
folder holding the binary must be writable: the new binary is written to a
temporary folder beside it, so the final rename is atomic on one filesystem,
and that folder is removed however the upgrade ends.

It replaces the copy that's running (symlinks followed), never another one.
When `telchar` on your `PATH` is a different file, it says so after the
upgrade, since that copy wasn't changed. A session's notice that Telchar is
installed twice names, for each other copy, the command that upgrades or
removes it (`brew upgrade reka18/tap/telchar` or `brew uninstall reka18/tap/telchar`, apt's,
cargo's, `<path> upgrade` and `rm <path>` for a copy from `install.sh`
or a tarball, or its package manager for another system package), and `install.sh` asks before installing a second copy (see
[Getting started](getting-started.md#install)).

**Signed releases.** Each release's `SHA256SUMS` is signed with
[minisign](https://jedisct1.github.io/minisign/), and `telchar` carries
the release public keys in the binary. Before it uses any checksum, and so
before it writes or runs anything, `telchar upgrade` checks that
`SHA256SUMS.minisig` is a valid signature of `SHA256SUMS` by one of those
keys, and that its trusted comment (which the signature also covers) is
`telchar <version> SHA256SUMS` for the version asked for, so an older
release's signed checksums can't stand in for another version's. A missing
or bad signature refuses the upgrade: `the signed SHA256SUMS is for ..., not
telchar <version>`, `SHA256SUMS is not signed by a Telchar release key`
or `could not get the release signature`, each ending `nothing was changed`.
There is no flag to skip the check. A rollback to a release from before
signing began is refused for the same reason; install that one with
`install.sh` or by hand. Builds made before the first release key existed
check `SHA256SUMS` only and print `warning: Telchar releases aren't signed
yet; checking SHA256SUMS only`.

`install.sh` checks the same signature when `minisign` is installed (`brew
install minisign`, or your distribution's package); without it, it checks
`SHA256SUMS` only and says so. To check a manual download:

```sh
minisign -V -P <key> -m SHA256SUMS   # the key from release_key.pub
shasum -a 256 -c SHA256SUMS --ignore-missing
```

The upgrade makes plain GET requests with a `telchar/<version>` user agent,
to `https://github.com/reka18/telchar-code/releases/...` only (and the download
host GitHub redirects to), over HTTPS. `$TELCHAR_RELEASES_URL` points it at
a mirror with the same layout (`<url>/latest` redirecting to
`<url>/tag/v<version>`, and `<url>/download/v<version>/<file>`).

### Update checks

Off by default. Telchar checks for updates only if the **global** config
(`telchar.json[c]` in the config folder, never a project's) opts in:

```jsonc
{ "update": "notify" }   // or "disable" (the default); OpenCode's "autoupdate" is read too
```

With `notify`, the interactive UI checks at most once a day in
the background, keeps the answer in the cache folder (`update-check.json`),
and after the UI exits prints a line such as
`Telchar 0.3.0 is available (this is 0.2.0). Run: telchar upgrade` (or
the `brew`/`cargo` command for those installs), and nothing when the latest
release is older than this copy. It never waits for the
network. `"auto"` is accepted, but Telchar never replaces itself unattended:
it behaves as `notify`. `$TELCHAR_DISABLE_AUTOUPDATE=1` turns checks off
whatever the config says.
