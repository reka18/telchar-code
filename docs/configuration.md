# Configuration

Telchar works with no config file at all for the hosted providers that read
a key from the environment, but most setups want at least a default `model`.
This page covers where config lives, how files combine, and every key.

- [Files and precedence](#files-and-precedence)
- [Per-repo config](#per-repo-config)
- [Substitution: `{env:}` and `{file:}`](#substitution-env-and-file)
- [Key reference](#key-reference)
- [Providers and models](#providers-and-models)
- [Session titles](#session-titles)
- [Instructions](#instructions)
- [References](#references)
- [Media limits](#media-limits)
- [Compaction](#compaction)
- [Prompt-cache warming](#prompt-cache-warming)
- [Tool output](#tool-output)
- [Web search](#web-search)
- [The terminal UI: `tui`](#the-terminal-ui-tui)
- [File watching](#file-watching)
- [Environment variables](#environment-variables)

## Files and precedence

Telchar reads `telchar.json` or `telchar.jsonc`. Both accept comments
and trailing commas. Files load in this order, and later files win:

1. the global config, `~/.config/telchar/telchar.json[c]`
   (`$TELCHAR_CONFIG_DIR`, else `$XDG_CONFIG_HOME/telchar`)
2. the [per-repo files](#per-repo-config) in that folder's `projects/`
   whose `path` matches the project, least specific first
3. the file named by `$TELCHAR_CONFIG`
4. inline JSON in `$TELCHAR_CONFIG_CONTENT`

Telchar never reads config from inside a repository. A repository is
someone else's input, so its `telchar.json[c]`,
`.telchar/telchar.json[c]`, `.telchar/agents/`, `.telchar/modes/`
and `.telchar/themes/` are ignored, wherever they are between the project
root and the working directory. Put settings for one repository in a
[per-repo file](#per-repo-config) instead.

What Telchar still reads from a repository is text the model sees, not
settings: its instructions files (`AGENTS.md`, `CLAUDE.md`, …), its skills
(`.telchar/skills/`, `.agents/skills/`, `.claude/skills/`), its commands
(`.telchar/commands/`, `.claude/commands/`) and Telchar's own state
files there, such as the `/calibrate` result in `.telchar/review.json`.
A repository's commands load between your global config and your per-repo
files, so yours win a name they share.

Set `$TELCHAR_DISABLE_PROJECT_CONFIG` to stop reading even those: the
repository's instructions files, skills and commands. Per-repo files are
your own config, so they still load. Set `$TELCHAR_DISABLE_GLOBAL_CONFIG`
to skip steps 1 and 2 together with every other global source: the global
folder's agents, commands, skills and `AGENTS.md`, and the home folder's
`.claude` and `.agents` folders (and `AGENTS.md`), even when the project
walk passes through the global or home folder. Steps 3 and 4 still load.

Objects merge key by key. `permissions` and `instructions` are the exception:
those lists are appended, so a later file's rules come after an earlier
file's, and so override them (see [permissions](permissions.md)). Other lists
are replaced. If a file does not parse, Telchar stops with an error that
names the file. It does not skip the file, because skipping it could silently
drop a `deny` rule.

`telchar debug config` prints the merged config, the files it came from
(per-repo files marked, with the `path` that matched), and any warnings.

Some settings are read only from the global `telchar.json[c]`: a
provider's [`swap`](#swapping-the-servers-model-swap) commands,
[`claude_agent`](#claude-code-processes-claude_agent), `shell.env.pass` and
`update`. Per-repo files, `$TELCHAR_CONFIG` and `$TELCHAR_CONFIG_CONTENT`
cannot set them. `telchar debug config` warns about any a per-repo file
sets, and `telchar models swap` names any swap it ignored.

## Per-repo config

Settings for one repository go in Telchar's global folder, in
`~/.config/telchar/projects/*.json[c]` (under `$TELCHAR_CONFIG_DIR` or
`$XDG_CONFIG_HOME/telchar`, as the global config is). Each file has the
same keys as the global config, plus `path`, the repositories it applies to:

```jsonc
// ~/.config/telchar/projects/app.jsonc
{
  "path": "~/src/app",              // or a list: ["~/src/app", "~/work/app-*"]
  "model": "anthropic/claude-sonnet-4-5",
  "permissions": [{ "action": "shell", "resource": "make *", "effect": "allow" }],
  "mcp": { "servers": { "docs": { "type": "remote", "url": "https://mcp.example/mcp" } } }
}
```

- **What `path` matches.** It is matched against the project root: the
  nearest folder with `.git` or a Mercurial `.hg`, as above, so starting in
  a subfolder of the repository matches too. Both sides have symlinks
  resolved first, so a `path` through a symlink matches the folder it leads
  to. A clone of the same repository in another folder does not match, and
  neither does a worktree in another folder: add its path or a glob. A git
  remote never matches, because a repository can set its own.
- **How it's written.** An absolute path or one starting with `~/`. It may
  be a glob: `*`, `?` and `[...]` stay within one folder name, `**` crosses
  folders, and `{a,b}` is either. A relative path, `..`, or a file with no
  `path` is an error naming the file.
- **Several matches.** Every matching file applies, least specific first,
  so the most specific one wins. An exact path is more specific than any
  glob; between globs, the one with the longer literal start (the text
  before its first `*`, `?`, `[` or `{`) is more specific. When a file lists
  several paths, its most specific match counts. Two equally specific files
  apply in file-name order, and `telchar debug config` warns about them.
- **Agents, modes, commands and themes.** For one repository they go in
  `~/.config/telchar/projects/<name>/agents/`, `modes/`, `commands/` and
  `themes/`, where `<name>` is the per-repo file's name without
  `.json[c]`. The folder applies wherever its file matches, in the file's
  place in the order.
- **Ownership.** A matching per-repo file, its folder, anything in that
  folder, or the `projects` folder itself that someone else could change
  (group or world writable, or owned by another user) is refused with an
  error naming it. A symlink must be yours, and so must what it leads to.
- **Not settable here.** The global-only settings above (`swap`,
  `claude_agent`, `shell.env.pass`, `update`, `permissionMode`,
  `autoMode`) are
  ignored in a per-repo file, with a warning in `telchar debug config`.

A per-repo file is yours, in your own folder, so nothing in it is asked
about: its `{env:}` and `{file:}`, providers, MCP servers and programs apply
as the global config's do.

A [headless agent](headless-agents.md#per-repo-config) gets a copy of the
files that match each of its repositories when you save it in `telchar
headless`, and a copy can only tighten what the agent may do: its deny
rules can't be lifted, and the sandbox, bus and remote settings are left
out ([D110](decisions/d110.md)).

## Substitution: `{env:}` and `{file:}`

`{env:VAR}` and `{file:path}` are replaced anywhere in a file's text before it
is parsed:

- `{env:VAR}` becomes the variable's value, inserted raw, so
  `"snapshots": {env:FLAG}` works. If inserting it raw breaks the JSON (a
  value with quotes or backslashes, for example), it is inserted as escaped
  string content instead. An unset variable becomes empty.
- `{file:path}` becomes the file's trimmed contents, always escaped as string
  content. A relative path is relative to the config file's folder, and `~/`
  is your home folder. A `{file:}` on a `//` comment line is left alone.

```jsonc
{ "providers": { "anthropic": { "settings": { "apiKey": "{file:~/.secrets/anthropic}" } } } }
```

## Key reference

| Key | Default | What it does |
|---|---|---|
| `$schema` | | Ignored; allowed for editors. |
| `model` | none | Default model as `provider/model` (or `provider/model#variant`), or `{"providerID": "...", "model": "...", "variant": "..."}`. Unset (or on a disabled provider), a session runs the newest available chat model that takes and makes text: of a configured provider, a provider with a key, or a local server, by catalog release date. A configured `model` is used as given, even when its provider has no key. |
| `disabled_providers` | `[]` | Providers never to use, by id: their models are not listed or picked, a model naming one is refused, and a default `model` on one is passed over. Every config file's list counts; a later file cannot turn a provider back on. |
| `default_agent` | `build` | Primary agent for new sessions. |
| `permissionMode` | none | The permission mode the interactive UI starts in: `build` (or `default`, `manual`), `plan`, `auto` or `acceptEdits`. Read only from your global `telchar.json`. See [Permission mode](#permission-mode). |
| `autoMode` | none | Auto mode's classifier on Telchar's own tools: its `model`, its rules (`environment`, `allow`, `soft_deny`, `hard_deny`) and `disable`. Read only from your global `telchar.json`. See [Auto mode](#auto-mode). |
| `small_model` | the session's model | The model that writes session titles, as `provider/model[#variant]`. See [Session titles](#session-titles). |
| `title` | `true` | `false` names sessions after their first line, with no model request. See [Session titles](#session-titles). |
| `shell` | `$SHELL`, else `/bin/zsh` on macOS and Bash (else `/bin/sh`) elsewhere | Shell the `shell` tool runs commands with (`<shell> -c`) and terminals start. A bare name is looked up on `PATH`; a shell that cannot be found falls back to the default, and so do Fish and Nushell for the `shell` tool, which needs POSIX `-c` scripts (terminals still start them). Also `{"path": ..., "env": {"pass": [...], "remove": [...]}}`: see [what commands see of your environment](#what-commands-see-of-your-environment). |
| `providers` | built-ins | Providers and their models. See [Providers and models](#providers-and-models). |
| `policies` | `[]` | Deny-only `tool.use` statements over the rules; an earlier file has the final say. See [policies](permissions.md#policies). |
| `agents` | built-ins | Add or override agents. See [agents](agents-and-subagents.md#configuring-agents). |
| `permissions` | see [defaults](permissions.md#defaults) | Ordered rules applied to every agent. They can't widen a built-in agent's own restrictions, and `agents.<id>.permissions` override them. See [where rules come from](permissions.md#where-rules-come-from). |
| `instructions` | `[]` | Extra instruction files or globs. See [Instructions](#instructions). |
| `references` | `{}` | Other folders or Git repositories the agent may consult, by name. See [References](#references). |
| `skills` | `[]` | Extra folders of skills (relative to the project root). See [skills](skills-and-commands.md#skills). |
| `builtin_skills` | `false` | Offer the skills shipped with Telchar (`telchar`, `report`). See [built-in skills](skills-and-commands.md#built-in-skills). |
| `commands` | `{}` | Inline commands: `{"name": {"template": "...", "description", "agent", "model"}}`. See [commands](skills-and-commands.md#commands). |
| `snapshots` | `true` | Keep a copy of each file Telchar's tools change in a turn, so turns can be undone. See [undo](sessions.md#undo-and-redo). |
| `subagent_depth` | `1` | How deep subagents may nest. `1` lets the main session start subagents, but a subagent cannot start its own. |
| `tool_output` | `{"max_lines": 2000, "max_bytes": 51200}` | How much tool output goes to the model before it is truncated. See [Tool output](#tool-output). |
| `compaction` | auto | When to summarize old history. See [Compaction](#compaction). |
| `warming` | off | Keep-alive requests that keep an idle session's prompt cache warm. See [Prompt-cache warming](#prompt-cache-warming). |
| `experimental` | `{}` | `image_generate` and `video_generate`: `false` turns that tool off, `{"model": "provider/model"}` names the model it prefers. Video generation is off unless set. See [generating images and videos](tools.md#generating-images-and-videos). |
| `media` | see below | Limits that images are fitted to, and whether media goes to the blob store. See [Media limits](#media-limits). |
| `formatter` | off | `true`, or an object of overrides. See [formatters](language-servers-and-formatters.md#formatters). |
| `lsp` | off | `true`, or an object of overrides. See [language servers](language-servers-and-formatters.md#language-servers). |
| `mcp` | `{}` | `{"servers": {...}, "timeout": {...}}`. See [MCP](mcp.md). |
| `codemode` | `true` | `false` offers every MCP tool as a direct tool call instead of through [Code Mode](mcp.md#code-mode). |
| `full_codemode` | `false` | Hide glob, grep and webfetch (programs use the [`fetch`](mcp.md#fetch) global), and let GPT and Claude models call the other built-ins from inside `execute`. See [built-in tools in Code Mode](mcp.md#built-in-tools-in-code-mode-full_codemode). |
| `openapi` | `{}` | `{"<name>": {"spec", "base_url", "auth", "headers", "timeout", "enabled"}}`: OpenAPI specs whose operations are Code Mode tools. See [OpenAPI tools](mcp.md#openapi-tools). |
| `websearch` | on | `false` turns web search off, or `{"mode", "url", "engines", "results", "enabled", "maxPerTurn"}`. See [Web search](#web-search). |
| `review` | see below | `/review` and `/calibrate` settings. See [code review](code-review.md#settings). |
| `worktree` | | `{"directory", "start"}`. `directory` is the folder new worktrees go in: absolute, or relative to the main checkout (default `.worktrees`, inside it, kept out of git by `.git/info/exclude`; `~` is not expanded). `start` is a setup command run in each new one. See [worktrees](sessions.md#worktrees). |
| `automations` | `true` | `false` keeps this process from running automations. See [automations](automations.md). |
| `bus` | `true` | `false` keeps this process's sessions off the [local bus](bus.md). |
| `tailbus` | `true` | `false` keeps this process off tailbus even when `tailbus @NAME telchar` started it ([a session on tailbus](tailbus.md#a-session-on-tailbus-no-bridge)). |
| `remote` | off | [Remote access from a phone](remote.md#settings): `enabled` and `relay`. Read only from your global config file; a `remote` key anywhere else is ignored with a warning. In development. |
| `repo_warning` | `true` | `false` stops the warning about starting outside a repository ([details](cli.md#starting-outside-a-repository)). Your own config, so a folder can't silence the warning about itself; your home folder and `/` are asked about regardless. |
| `sandbox` | on | The operating-system sandbox under shell commands: `enabled`, `network` (`all`, `none`), `write`, `caches` (unset: package caches in Telchar's folder; `true`: your own; `false`: none), `unsupported` (`refuse`, `run`). Your own config only (the global file and per-repo files); a repository can't set it. See [Sandbox](sandbox.md). |
| `automation` | `{}` | `{"permissions": [...]}`, rules for unattended runs. See [automations](automations.md#permissions-for-unattended-runs). |
| `catalog` | no fetching | `{"fetch": true, "url": "..."}` opts in to fetching the models.dev catalog. See [the model catalog](#the-model-catalog-modelsdev). |
| `update` | `"disable"` | Global config only: `"notify"` checks for a new release once a day and says so after the UI exits. See [update checks](cli.md#update-checks). |
| `plugins` | all on | `{"<id>": {...options}}`, or `false` to turn a compiled-in plugin off. See [plugins](plugins.md). |
| `tui` | `{}` | The terminal UI: theme, key bindings, cursor, colors, reasoning display, transcript verbosity and session tabs. See [The terminal UI](#the-terminal-ui-tui). |
| `watcher` | `{}` | `{"ignore": [...]}`: paths or globs, relative to the project, that are not watched. See [File watching](#file-watching). |

Unknown keys are ignored, so a config written for a newer Telchar still
loads.

## Permission mode

`"permissionMode"` sets the [permission mode](interactive-ui.md#permission-modes)
the interactive UI starts in ([D113](decisions/d113.md)):

```jsonc
// ~/.config/telchar/telchar.json
{ "permissionMode": "acceptEdits" }
```

- `build` (also `default` or `manual`): your rules as they are.
- `plan`: the `plan` agent.
- `auto`: [auto mode](permissions.md#auto-mode), where a classifier
  model decides what your rules would ask about. Where there is no
  classifier model (see [Auto mode](#auto-mode)) the UI starts in Build
  and says why.
- `acceptEdits`: edits inside the project, and plain `mkdir`, `touch`,
  `mv` and `cp` there, run where a blanket `edit: ask` or `*: ask` rule
  would ask; narrower ask rules, secret files and protected paths such
  as `.git/` still ask (outside the Shift+Tab cycle). See
  [Accept edits](permissions.md#accept-edits).

[`--permission-mode`](cli.md) overrides it for one run. It is read only
from your global `telchar.json`: in a per-repo file, the file
`$TELCHAR_CONFIG` names, or `$TELCHAR_CONFIG_CONTENT` it is ignored with
a warning, so a repository's settings never choose how much is asked. A
value that isn't a mode is reported when the UI starts, which then
starts in Build. Unset, Claude Code's route leaves the mode to Claude
Code's own settings.

## Auto mode

`"autoMode"` configures [auto mode](permissions.md#auto-mode)'s
classifier on Telchar's own tools ([D113](decisions/d113.md)):

```jsonc
// ~/.config/telchar/telchar.json
{
  "autoMode": {
    "model": "anthropic/your-model",
    "environment": ["$defaults", "Trusted: the git remote origin on git.example.com"],
    "allow": ["$defaults", "Staging deploys: `make deploy-staging` is routine"],
    "soft_deny": ["$defaults", "Database migrations: never run them"]
  }
}
```

- `model`: the classifier, as `provider/model`. Unset, the session's own
  model classifies when its provider is Anthropic, Claude Code
  (`claude-agent`) or Fireworks; with any other provider auto mode isn't
  available until this is set.
- `environment`, `allow`, `soft_deny`, `hard_deny`: lists of prose
  rules the classifier reads, `Name: description`. A list replaces
  Telchar's defaults for it, unless it has the entry `"$defaults"`,
  where the defaults go. A list not given is Telchar's.
  `telchar auto-mode defaults` prints the defaults, and `telchar
  auto-mode config` the lists as yours make them ([CLI](cli.md#telchar-auto-mode)).
- `disable`: `true` turns auto mode off, on Claude Code's own tools too.

Like `permissionMode`, it is read only from your global `telchar.json`:
in a per-repo file, the file `$TELCHAR_CONFIG` names, or
`$TELCHAR_CONFIG_CONTENT` it is ignored with a warning, so a repository
can't loosen what the classifier blocks.

A [headless agent](headless-agents.md#its-asks) in auto mode gets a copy
of your `autoMode` in its own global config when you save it in
`telchar headless`: the model, the four lists (each `{file:…}` in them
read from your side) and `disable`. The classifier's provider entry is
copied through an allowlist that leaves out every credential, header,
query parameter, body and option, so the agent needs its own sign-in for
that provider. On Claude Code's own tools the same copy is made: there it
judges the agent's Telchar tools (the bus, MCP servers), and Claude
Code's own auto mode judges Claude Code's. Run
`telchar headless` again after changing `autoMode` to refresh the copy.

## Providers and models

### Built-in providers

These work without a `providers` entry. Each reads its key from the
environment variables listed, from a key saved with `telchar auth login`, or
from `settings.apiKey` in config.

| Id | Protocol | Key variables | Tested |
|---|---|---|---|
| `anthropic` | Anthropic Messages | `ANTHROPIC_API_KEY` | yes |
| `openai` | OpenAI Responses | `OPENAI_API_KEY` | untested |
| `google` | Gemini | `GEMINI_API_KEY`, `GOOGLE_GENERATIVE_AI_API_KEY`, `GOOGLE_API_KEY` | untested |
| `azure` | OpenAI Responses | `AZURE_OPENAI_API_KEY`, `AZURE_API_KEY`, `AZURE_COGNITIVE_SERVICES_API_KEY`, or an Azure CLI login (needs the resource name or `settings.baseURL`; see [Azure](#azure-openai)) | untested |
| `openrouter` | OpenAI Chat | `OPENROUTER_API_KEY` | untested |
| `groq` | OpenAI Chat | `GROQ_API_KEY` | untested |
| `deepseek` | OpenAI Chat | `DEEPSEEK_API_KEY` | untested |
| `mistral` | OpenAI Chat | `MISTRAL_API_KEY` | untested |
| `xai` | OpenAI Chat | `XAI_API_KEY` | untested |
| `together` | OpenAI Chat | `TOGETHER_API_KEY` | untested |
| `fireworks` | OpenAI Chat | `FIREWORKS_API_KEY` | yes |
| `cerebras` | OpenAI Chat | `CEREBRAS_API_KEY` | untested |
| `ollama` | OpenAI Chat | none (`http://127.0.0.1:11434/v1`) | untested |
| `lmstudio` | OpenAI Chat | none (`http://127.0.0.1:1234/v1`) | untested |
| `llamacpp` | OpenAI Chat | none (`http://127.0.0.1:8080/v1`) | untested |
| `vllm` | OpenAI Chat | none (`http://127.0.0.1:8000/v1`) | untested |
| `omlx` | OpenAI Chat | entered in Telchar: `/provider` or `telchar auth login omlx` (`http://127.0.0.1:8000/v1`); see [oMLX](#omlx) | yes |
| `omlx-cluster` | OpenAI Chat | the head's key, entered in Telchar: `/provider` or `telchar auth login omlx-cluster` (the head's address is found from this Mac's cluster files); see [An oMLX cluster](#an-omlx-cluster) | untested |
| `amazon-bedrock` | Bedrock Converse (Mantle models: Responses, Chat or Messages) | `AWS_BEARER_TOKEN_BEDROCK`, else SigV4 with AWS credentials; see [Amazon Bedrock](#amazon-bedrock) | untested |
| `google-vertex` | Gemini, Anthropic Messages for Claude, OpenAI Chat for partner models | Application Default Credentials, or `GOOGLE_VERTEX_API_KEY` (Express Mode); see [Google Vertex AI](#google-vertex-ai) | untested |
| `google-vertex-anthropic` | Anthropic Messages | as `google-vertex` | untested |
| `github-copilot` | per model: Anthropic Messages, OpenAI Responses or Chat | `telchar auth login github-copilot`, or `COPILOT_GITHUB_TOKEN`; see [GitHub Copilot](#github-copilot) | untested |
| `databricks` | OpenAI Chat | `DATABRICKS_TOKEN` (and `DATABRICKS_HOST`, with or without `https://`) | untested |
| `cloudflare-ai-gateway` | per model: OpenAI Responses, Anthropic Messages or OpenAI Chat | `CLOUDFLARE_API_TOKEN`, `CF_AIG_TOKEN` (and the account and gateway ids); see [Cloudflare](#cloudflare-ai-gateway-and-workers-ai) | untested |
| `cloudflare-workers-ai` | OpenAI Chat | `CLOUDFLARE_API_KEY`, `CLOUDFLARE_WORKERS_AI_TOKEN`, `CLOUDFLARE_API_TOKEN` (and the account id) | untested |
| `poe` | OpenAI Chat | `POE_API_KEY`, or `telchar auth login poe --oauth`; see [Poe](#poe) | untested |
| `digitalocean` | per model: OpenAI Chat, Responses or Anthropic Messages | `DIGITALOCEAN_ACCESS_TOKEN`, or `telchar auth login digitalocean --oauth`; see [DigitalOcean](#digitalocean) | untested |
| `snowflake-cortex` | per model: OpenAI Chat or Anthropic Messages | `SNOWFLAKE_CORTEX_TOKEN`, `SNOWFLAKE_CORTEX_PAT` (and `SNOWFLAKE_ACCOUNT`), or a login; see [Snowflake Cortex](#snowflake-cortex) | untested |
| `sap-ai-core` | OpenAI Chat | `AICORE_SERVICE_KEY` (the service key JSON) and the deployment; see [SAP AI Core](#sap-ai-core) | untested |
| `claude-agent` | your installed Claude Code | Claude Code's own login, or a Claude Code token (recommended for headless agents and SSH-only use); see [Claude Agent](#claude-agent-your-claude-code-login) | yes |

Only `anthropic`, `claude-agent`, `fireworks` and `omlx` have been tested
with Telchar. The rest, and any provider you add or run locally, are marked
`untested`: `/provider`, `/login` and `telchar auth list` tag them. The
tag doesn't stop anything. If an untested provider works for you, please
[open an issue](https://github.com/reka18/telchar-code/issues/new?template=provider-verified.md)
confirming it; if it doesn't, a pull request that fixes it is welcome (see
[CONTRIBUTING.md](../CONTRIBUTING.md#providers)).

A key is looked up in this order: `settings.apiKey`, then the `env`
variables in order, then the saved key. So config and environment variables
take precedence over `telchar auth login`.

Any model id the provider accepts works, for example
`-m anthropic/claude-sonnet-4-5` or `-m ollama/qwen3-coder`. What a model can
do, its limits and its prices come from the [model catalog](#the-model-catalog-modelsdev)
when it lists the model; configure a model under its provider only to set or
override them, or for a model the catalog doesn't know. The model id is
everything after the first `/`, so ids that contain slashes work
(`openrouter/qwen/qwen3-coder`).

### The model catalog (models.dev)

Telchar knows the [models.dev](https://models.dev) catalog:
every provider it lists, with each model's input and output modalities, tool
support, reasoning controls, context and output limits, and prices. A copy is
bundled with the binary, so this works offline and with no network request at
all. A model resolves from it like this:

- **Limits**: `limit.context` and `limit.output` come from the catalog unless
  configured, so compaction knows the context window of any listed model. The
  output limit asked for is the catalog's, capped at 256k tokens.
- **Costs**: the catalog's prices are used for the session cost and
  `telchar stats` unless the model has a `cost`. Each step
  pays the price of the largest context tier its prompt (input and cache)
  passes, such as the catalog's price over 200k tokens, else the default
  price. A configured `cost` has no tiers.
- **Modalities**: the catalog's input modalities decide whether images, PDFs,
  audio and video are sent, unless `modalities`, `attachment` or
  `capabilities.input` say otherwise.
- **Variants**: the reasoning variants (`provider/model#high`) are generated
  from the catalog's reasoning controls (its effort levels, thinking toggle or
  budget), spelled for the model's API. A model moved to another `protocol`
  by config gets them respelled; configured `variants` merge into generated
  ones of the same name.
- **Request extras**: the catalog's per-model base URL (when the catalog
  speaks the model's protocol there), reasoning field and token-limit field
  apply unless configured. Its *modes* are models of their own
  (`openai/gpt-5-fast`, for example), sent as the base model with the mode's
  body and headers.
- **Providers**: a catalog provider whose API Telchar speaks (OpenAI Chat
  or Responses, Anthropic Messages, Gemini) works without a `providers` entry,
  on that API and with the key variables the catalog lists (`-m
  moonshotai/kimi-k3` with `MOONSHOT_API_KEY` set, for example). `${VAR}` in a
  catalog URL is filled from the environment, but only for variables that
  say where a provider lives (names ending in `_ACCOUNT`, `_ACCOUNT_ID`,
  `_GATEWAY_ID`, `_PRODUCT_ID`, `_PROJECT`, `_PROJECT_ID`, `_LOCATION`,
  `_REGION`, `_HOST`, `_ENDPOINT`, `_RESOURCE_NAME`, `_DEPLOYMENT_URL`,
  `_BASE_URL` or `_WORKSPACE`, and none containing `KEY`, `TOKEN`, `SECRET`,
  `PASSWORD`, `CREDENTIAL` or `AUTH`); a URL naming any other variable is not
  used. A catalog URL must be `https` (`http` only to this machine).
- **Catalog key variables are limited.** A provider that only the catalog
  defines may not use a key variable a built-in provider reads
  (`OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `FIREWORKS_API_KEY`, ...) or one
  starting `AWS_`, `AZURE_`, `GOOGLE_`, `GEMINI_`, `ANTHROPIC_`, `OPENAI_`,
  `GITHUB_`, `GH_` or `TELCHAR_`: a fetched catalog chooses where that
  provider's requests go. To use one anyway, name it in the provider's `env`
  in config (`"providers": {"fireworks-ai": {"env": ["FIREWORKS_API_KEY"]}}`),
  or use the built-in provider.
- **Configured providers keep their protocol.** An entry under `providers`
  with the same id as a catalog provider never takes the catalog's protocol:
  it uses its own `protocol`, `openai-chat` when unset, as any custom
  provider does. The catalog still supplies its name, key variables and
  model metadata, and its base URL only when the catalog speaks that same
  protocol there.

Configured values always win, field by field. Deprecated models, chat models
that don't take or make text, and models of other types (image, video,
decision) are not offered for sessions.

**Where it comes from.** Without fetching (the default), the catalog is the
file named by `$TELCHAR_MODELS_PATH` (a models.dev v1 or v2 catalog) if
set, else the copy cached by an earlier fetch in
`$XDG_CACHE_HOME/telchar/models/` (else `~/.cache/telchar/models/`),
else the bundled snapshot. Reading it never waits for the network.

**Fetching (opt-in).** Telchar fetches the catalog only when asked to:

- `telchar models --refresh` fetches it once into the cache, then lists
  the models;
- the `catalog` config key, `{"fetch": true}` (optionally with `"url"`), or
  `TELCHAR_MODELS_FETCH=1`, turns on the background refresh: the
  interactive UI, `telchar run`, `serve` and `acp` then refresh the cache
  when it is more than five minutes old, and every five minutes while they
  run. Naming a server (`catalog.url` or
  `TELCHAR_MODELS_URL`) turns it on too, unless `fetch` is `false`.

```jsonc
{ "catalog": { "fetch": true } }   // from https://models.dev/api.json
```

The default server is the public models.dev catalog, read as its v1
`/api.json`. A mirror is asked for the v2 API
(`/experimental/v2.0/api.json`) first and its `/api.json` if it has none.
A refresh revalidates with the cached ETag; an unchanged catalog only records
the check, and a failed one keeps the cached copy. A fetched catalog is
cached only when it is at most 32 MiB and reads in full; a cached copy that
no longer reads is dropped for the bundled snapshot. A fetch (retries included)
gives up after ten seconds. The request sends a generic `User-Agent`
(`telchar/<version>`) and nothing about you, your project or your config.
`TELCHAR_DISABLE_MODELS_FETCH=1` forbids every fetch, `--refresh` included.

| Setting | Effect |
|---|---|
| `catalog.fetch` | `true` turns the background refresh on; `false` keeps it off even with a URL. Default off. |
| `catalog.url` | The catalog server (default `https://models.dev`); setting it turns fetching on unless `fetch` is `false`. |
| `TELCHAR_MODELS_FETCH` | `1`/`true` or `0`/`false`, over `catalog.fetch`. |
| `TELCHAR_MODELS_URL` | The catalog server, over `catalog.url`; turns fetching on like it. |
| `TELCHAR_MODELS_PATH` | Read the catalog from this file instead of the cache (fetches still go to the cache). |
| `TELCHAR_DISABLE_MODELS_FETCH` | `1` or `true`: never fetch, whatever else says. |

`scripts/models-snapshot.py` rebuilds the bundled snapshot.

### Model lists from the provider

The model picker lists a hosted provider's models as its own API reports
them for your account (Anthropic's and the OpenAI-compatible providers'
`GET /models`, Gemini's `models.list`), so a model released after the
bundled catalog shows up and runs. Each listed model keeps the catalog's
details when the catalog knows it, and otherwise takes what the API says
(its name, context size and release date). Embedding, speech, image and
moderation models are left out.

- **When it is asked.** Only when the model or provider picker opens and the
  kept list is missing, more than a day old, or was fetched with another key,
  and only for providers you have a key for. Nothing is fetched while
  Telchar is idle. `telchar models PROVIDER` asks every time.
- **What is kept.** The list, in `live-models.json` in the data folder (only
  you can read it), with a fingerprint of the key it was fetched with, never
  the key itself. A failed request keeps the list from before; with no list,
  the catalog's models show.
- **Which providers.** `anthropic`, `openai`, `google`, `openrouter`, `groq`,
  `deepseek`, `mistral`, `xai`, `together`, `fireworks` and `cerebras`.
  Claude Code's models come from Claude Code itself, asked again when its
  list is a day old (no prompt is sent); local servers are asked each time a
  picker opens.
- **Effort levels.** Where the API says how a model reasons, `/effort`
  offers what it says: Anthropic's `capabilities.effort` levels, and
  OpenRouter's `reasoning.supported_efforts`. A model the API says does not
  reason (Anthropic's `capabilities`, OpenRouter's `supported_parameters`,
  Gemini's `thinking`) has no levels. One that reasons without levels named
  (Gemini's models, OpenRouter's without an allowlist) keeps the catalog's,
  or the protocol's defaults for a model the catalog lacks. OpenAI's,
  Mistral's, xAI's and the other providers' lists say nothing about
  reasoning, so their models keep the catalog's levels. Reasoning
  `capabilities` in your config still win over all of these.

### Adding or overriding a provider

```jsonc
{
  "model": "local/qwen3-coder",
  "providers": {
    "local": {
      "name": "My vLLM box",
      "protocol": "openai-chat",          // openai-chat (default), openai-responses, anthropic-messages, google-gemini
      "settings": { "baseURL": "http://127.0.0.1:8000/v1", "apiKey": "{env:LOCAL_API_KEY}" },
      "env": ["LOCAL_API_KEY"],           // variables that may hold the key, in order
      "headers": { "X-Team": "tools" },   // sent with every request
      "body": { "chat_template_kwargs": { "enable_thinking": false } },
      "models": {
        "qwen3-coder": {
          "id": "Qwen/Qwen3-Coder-30B-A3B-Instruct",   // id sent to the server, if not the key
          "name": "Qwen3 Coder",
          "limit": { "context": 32768, "output": 8192 },
          "temperature": 0.2,
          "body": { "top_k": 20 },
          "cost": { "input": 0, "output": 0 },
          "modalities": { "input": ["text"], "output": ["text"] }
        }
      }
    }
  }
}
```

Any OpenAI-compatible server (oMLX, vLLM, llama.cpp, Ollama, LM Studio,
OpenRouter, and others) works with `"protocol": "openai-chat"`. An entry with
the same id as a built-in provider overlays it: you can change only the
`baseURL`, for example, and keep the built-in key variables.

Provider fields:

| Field | Meaning |
|---|---|
| `name` | Display name. |
| `local` | Whether the server is your own and serves one request at a time. Unset, a loopback, private-network (including Tailscale's `100.64.0.0/10`), `.local`, `.lan`, `.internal`, `.home.arpa`, `.ts.net` or single-label host is local, and only a loopback one is asked for its models unprompted. Set, it decides both. See [Using a local server](#using-a-local-server-omlx-lm-studio-llamacpp-ollama). |
| `protocol` | `openai-chat` (the default for custom providers), `openai-responses`, `anthropic-messages` or `google-gemini`. |
| `settings.baseURL` | API base URL (`baseUrl` and `base_url` also work). Required for a custom provider. |
| `settings.apiKey` | The key. Use `{env:}` or `{file:}` rather than writing it in the file. |
| `env` | Environment variables that may hold the key, in order. |
| `headers` | Extra HTTP headers. |
| `settings.queryParams` | Query parameters added to every request URL, e.g. `{"api-version": "2026-01-01"}`. |
| `settings.apiKeyHeader` | Send the key as-is in this header instead of the protocol's own (`Authorization: Bearer`, `x-api-key`, `x-goog-api-key`). A configured `Authorization` header is then not sent. |
| `settings.encoding` | Compress request bodies: `gzip`, `zstd` or `none` (the default). Only for servers that accept a compressed body. |
| `settings.transport` | `websocket` or `http`: how an `openai-responses` provider carries a session's steps. See [Responses over WebSocket](#responses-over-websocket). |
| `compatibility` | [Compatibility overrides](#compatibility-overrides) for every model of this provider. |
| `body` | Extra request-body fields for every model of this provider, merged into each request. |
| `options` | [Provider options](#provider-options-and-variants) for every model of this provider. |
| `cache` | [Prompt caching](#prompt-caching) for every model of this provider (`settings.cache` also works). |
| `compaction` | How every model of this provider [compacts](#native-compaction): `{"type": "native"}` for the provider's own compaction. |
| `models` | Per-model settings, keyed by the id you use in `provider/model`. |

Model fields:

| Field | Meaning |
|---|---|
| `id` | The model id sent to the provider, when it differs from the key. |
| `name` | Display name. |
| `limit.context` | Context window in tokens. Turns on [compaction](#compaction) and the context share in the status line. |
| `limit.output` | Maximum output tokens per response. |
| `temperature` | Sampling temperature. |
| `body` | Extra request-body fields for this model, merged after the provider's `body`. |
| `options` | [Provider options](#provider-options-and-variants) for this model, merged over the provider's. |
| `variants` | Named sets of options, picked with `provider/model#name`. See [variants](#provider-options-and-variants). |
| `cost` | Dollars per million tokens: `input`, `output`, `cache_read`, `cache_write`. Used for the session cost and `telchar stats --cost` when the provider does not report what it billed (see [Billed cost](#billed-cost)). |
| `modalities` | `{"input": [...], "output": [...]}`, as in models.dev. See [images and PDFs](tools.md#images-and-pdfs). |
| `attachment` | OpenCode's older flag: `false` means text input only. |
| `cache` | [Prompt caching](#prompt-caching) for this model, over the provider's (`options.cache` also works). |
| `compaction` | `{"type": "native"}`: [the provider compacts](#native-compaction) this model's sessions. Overrides the provider's. |
| `compatibility` | [Compatibility overrides](#compatibility-overrides) for this model, over the provider's. |
| `capabilities` | OpenCode's capabilities, merged field by field over the catalog's: `input` and `output` modalities, `tools`, `temperature`, the `freeform` tool formats the model accepts (`["text", "lark"]`; see [freeform tools](tools.md#freeform-tools)), and `reasoning` (`{"supported": true, "effort": ["low", "high"]}`, `"toggle": true`, `"budget": {"min": 1024}`), which regenerates the reasoning variants. |
| `type` | `chat` (the default), or `image`, `video` or `decision`; only chat models are offered for sessions. Unset keeps the catalog's. |
| `interleaved` | OpenCode's older spelling of `compatibility.reasoningField`: the field name, or `{"field": name}`. |
| `protocol` | The protocol this model speaks, in place of its provider's: `openai-chat`, `openai-responses`, `anthropic-messages` or `google-gemini`. For a provider whose models don't all speak the same one. On [Bifrost](#bifrost) it also picks the gateway's API. |
| `api` | [Bifrost](#bifrost) only: which OpenAI-shaped route this model uses, `"unified"` or `"openai"`, in place of the provider's `settings.api`. |

Unset `limit`, `cost`, `modalities` and variants come from the
[model catalog](#the-model-catalog-modelsdev) when it lists the model.

`telchar debug model provider/model[#variant]` shows what a model resolves
to: the URL, protocol, limits, extra body, the provider options sent with each
request, the selected variant, and every variant the model has with its
options. `telchar models` lists the providers (built-in, configured, and
catalog providers you have a key for) with their configured and catalog chat
models, `telchar models --refresh` fetches the model catalog first, and
`telchar models <provider>` asks that provider's API which models it has.

### oMLX

[oMLX](https://github.com/jundot/omlx) is built in as `omlx`, at oMLX's
default address, `http://127.0.0.1:8000/v1`.
On a worker of an oMLX cluster, `/provider` offers the cluster instead:
see [An oMLX cluster](#an-omlx-cluster).

**Connect.** Open `/provider` and choose *oMLX (local)*. Telchar asks the
server for its models when the picker opens, so the row says what it
found: its models, `needs a key`, `not answering`, or `not this server`
(something else, such as vLLM, which uses the same port, answers there).
Choosing it asks again and then:

- lists its models and switches to one (`/model` picks another);
- asks for its API key when it wants one;
- asks which port it's on when nothing of oMLX's answers on 8000: type
  the port (`8001`), or `host:port` for a server on another machine.
  Telchar checks it, says why when it doesn't do (nothing answering, or
  another kind of server), and asks again; **esc** cancels. The address
  that worked is saved as `providers.omlx.settings.baseURL` in your global
  `telchar.json` (never a project's config), and Telchar says which file.

**The key.** oMLX started with `--api-key` (or a key set in its admin
panel) wants it on every request. It's the key in the oMLX settings of the
machine running it (oMLX app → Settings, or `~/.omlx/settings.json`,
`auth.api_key`); a key from another machine's oMLX won't work. Enter it
once in Telchar: in the picker, with `/login`, or `telchar auth login
omlx`. It's saved in Telchar's auth store (`auth.json`, readable only by
you), never in a config file, and used on every later start; a key saved
from another terminal is used by a running Telchar the next time it asks
the server. Entering a key again replaces it, and `/login` removes it. No
environment variable is read for oMLX's key. A key is sent only to
an address you vouched for: one saved in your config (connecting from the
picker saves it), or one you set yourself. On the default port with
nothing saved, the picker lists the server without the key and says
`needs a key`; choose it to connect.

**Models.** Telchar reads oMLX's `/v1/models`: the models oMLX serves
itself (`owned_by: "omlx"`), each with its context window
(`max_model_len`), so `limit.context` is right without config. Vision
models take images; embedding, reranking, speech and document-converter
models are left out of the chat list. As a local server, oMLX gets
everything in [Using a local server](#using-a-local-server-omlx-lm-studio-llamacpp-ollama):
titles and background summaries wait for the turn, and the prompt prefix
stays the same for its cache.

A server on another machine (a `host:port` in the port dialog, or a
`baseURL` you set) gets the key over plain HTTP, so use one only on a
network you trust; and a saved `baseURL` that isn't on this machine is
listed in `/provider` and `telchar models` without being asked only with
`"local": true`.

A server elsewhere, or on another port, needs only the address:

```jsonc
"providers": {
  "omlx": { "settings": { "baseURL": "http://studio.local:8000/v1" } }
}
```

**Troubleshooting.**

- *needs a key*, or `rejected the saved key (…1234): Invalid API key`:
  the message names the server's address, its reason and the last four
  characters of the key sent. Paste the key from the oMLX settings of the
  machine at that address (`/login`, *oMLX (local)*); it replaces the
  saved one.
- *not answering*: oMLX isn't running, or is on another port. Start it
  (`omlx serve`), or choose *oMLX (local)* and give the port.
- *not this server*: another server (often vLLM) has port 8000. Give
  oMLX's port, or set `baseURL`.
- *busy*: oMLX answers `503` when its request queue is full, and while it
  loads its models at start. Telchar tries a turn's request again on its
  own; a model list is asked again the next time the picker opens. oMLX
  works on a few requests at once (`--max-concurrent-requests`, 8 by
  default).
- *can't load this model* (`HTTP 507`): the model doesn't fit in the
  memory oMLX may use. Telchar doesn't retry it; close other apps or
  choose a smaller model.
- *lists no models*: load or download one in oMLX's admin panel
  (`http://127.0.0.1:8000/admin`), then choose oMLX again.

### An oMLX cluster

On a Mac that is a worker of an oMLX cluster, `/provider` sets the
cluster up from one choice and its key: no address, port, tunnel or
environment variable is typed ([D122](decisions/d122.md)). Telchar reads
the cluster files oMLX keeps on this Mac (`~/.omlx/cluster/`, or
`$OMLX_BASE_PATH/cluster`) and never writes them.

**What `/provider` shows.**

- **On a worker** (this Mac has paired peers and isn't the head), a row
  *oMLX cluster (head-mac)*, named for the head, takes the place of *oMLX
  (local)*: a worker's own server can't serve the cluster's models (asking
  it for one fails with `507` after a full load attempt).
- **Which peer is the head:** the one the deployment file here names
  (rank 0); else the one you chose; else, with exactly one peer and no
  deployment file, that peer, *probably* (Telchar says so when it asks
  you to confirm); otherwise the row reads *oMLX cluster (choose the
  head)*, and choosing it lists the peers by name. The choice is saved as
  the head's node id (`providers.omlx-cluster.settings.head`), never an
  address, so it survives the head moving address, a new network or a
  reboot.
- **On the head** the local server is the cluster: the `omlx` row reads
  *oMLX cluster (this Mac)*, and nothing else changes.
- **A Mac outside the cluster** has no cluster files and keeps [oMLX](#omlx)'s
  `host:port` setup.

**Finding the head.** When Telchar has no route to the head yet (at the
first probe of the row or the first turn of a run), and when a turn's
request still can't reach it after the usual retries, Telchar looks in this
order and stops at the first that answers `/health` as oMLX (asked with no
key and no proxy):

1. the head's last addresses from `devices.json`, at its `http_port`, all
   at once, 2 seconds each (read again each time, so a new address is
   picked up when oMLX records it; a loopback, unspecified, multicast or
   broadcast address is skipped with a note: it can't be another Mac's);
2. a tunnel you already have: a `LocalForward` in `~/.ssh/config` to one
   of the head's addresses (or its name) at its `http_port`, tried on
   `127.0.0.1`;
3. after a yes, an ssh tunnel Telchar starts (below).

When nothing answers, the row says why: `the head (head-mac) isn't
answering at its last known addresses; is oMLX running there?`, or, when
macOS blocks Telchar from a private address that Apple's `curl` reaches,
`macOS is blocking Telchar from your local network: System Settings →
Privacy & Security → Local Network, turn on your terminal app` (Apple's
`curl` tries only the first private address macOS refused); and it
offers the tunnel. A turn whose request can't reach the head after the
usual retries looks again once (a new address still asks first), then
fails with the same reason; it never falls back to this Mac's own server.
A `507` from a head no deployment file named adds `head-mac may not be the
head: choose again`; choosing the row then lists the peers again (when
there is more than one). A head you chose stays saved until you choose
another.

**The key, and where it goes.** It's the key in the **head's** oMLX
settings (a worker's won't work), entered once in the row's dialog or with
`telchar auth login omlx-cluster`, and saved in Telchar's auth store under
`omlx-cluster`, apart from `omlx`'s key and never in a config file. An
address answering `/health` proves nothing about who answers, so the
first time a route is used Telchar asks `Send the cluster's key to
192.0.2.10:8000 (the head, head-mac)?`. A yes saves the address in
`providers.omlx-cluster.settings.vouched`; a later route to an address not
on the list asks again. Through Telchar's own tunnel the key goes without
asking: ssh has checked the head's host key. Before each use Telchar checks
that the tunnel's ssh still runs as started and is the only listener on its
port (with `lsof`); if not, the route is dropped and found again, so the key
never goes to whatever took the port. A rejected key says so with
the head's name and the key's last four characters.

**The tunnel Telchar starts.** After a yes (saved as
`providers.omlx-cluster.settings.tunnel: true`), Telchar runs Apple's ssh,
without a shell:

```
/usr/bin/ssh -N -o BatchMode=yes -o ExitOnForwardFailure=yes
  -o StrictHostKeyChecking=yes -o ControlMaster=no -o ControlPath=none
  -o ServerAliveInterval=15 -o ServerAliveCountMax=3
  -L 127.0.0.1:<free port>:127.0.0.1:<http_port> -- <head's address>
```

ssh reads `~/.ssh/config` as usual, so a `Host` entry for the head's
address sets its `User` and `Port`. The head must accept your ssh key, and
its host key must be in `known_hosts`; when ssh fails, Telchar says which
(`ssh to head-mac as you was refused: …`, `the head's ssh host key isn't
in known_hosts: …`, `ssh isn't answering on head-mac:22`). One tunnel per
head is shared by your Telchars (registered in Telchar's state folder,
`omlx/tunnel-<head id>.json`); it stops when the Telchar that started it
quits, and one left by a Telchar that crashed is stopped at the next
start, after checking it is still that ssh.

**Settings,** only in your global `telchar.json[c]`: `head`, `vouched`,
`tunnel` and `baseURL` under `providers.omlx-cluster.settings`, and the
entry's `local`. A project's or per-repo file, `$TELCHAR_CONFIG` or
`$TELCHAR_CONFIG_CONTENT` can't set them (they are ignored, with a
warning), so a repository can't send the cluster's key elsewhere. A
`baseURL` in your global file wins over all of it, for setups this doesn't
fit. Agents can't use `omlx-cluster` yet: their copy of the config leaves
these settings out. `telchar models omlx-cluster` says what the files say
(which peer is the head and how it was found, addresses skipped because
they aren't IP addresses or can't be another Mac's), then lists the head's
models when its address is confirmed.

### Using a local server (oMLX, LM Studio, llama.cpp, Ollama)

A server on your own machine or network usually runs one model and works
on one request at a time, and the slow part of a request is reading the
prompt (prefill). Telchar is built to keep that cost down:

- **Titles wait.** A session's title is normally written beside the first
  turn. When the title would go to a local server the turn also uses, it
  waits until the turn's first response is in, and finishes before the
  session's next request, so it never slows the reply you are waiting for.
  It is capped at 64 tokens and asks for no thinking (see
  [Session titles](#session-titles)).
- **Background summaries wait for idle time.** As a session nears
  [compaction](#compaction), its summary is normally written in the
  background, beside the turn. On a local server it starts only once the
  turn is over (and its title written), and when you send the next
  message before it is done, it is stopped before the first step goes
  out; the next idle time starts it again. A compaction that is due still
  waits for a summary being written rather than starting another.
- **The prompt prefix stays the same.** The system prompt, the tool
  definitions and everything before your first message are byte for byte
  the same on every step and every turn of a session, and across sessions
  of the same project and across days, so a server with a prefix cache
  reads them once. When instruction files, skills or MCP servers change
  during a session, the change is sent as an update after the history
  instead of rewriting the system prompt. The date is not in the system
  prompt (where hosted providers get it): many chat
  templates, Qwen's among them, put the tool definitions after the system
  text, so a date there would make the first session of each day read the
  tools again. It is sent as a short update right after that prefix,
  before the conversation, and a session that runs past midnight is told
  the new date as an update too.
- **No cache fields it doesn't need.** Local servers cache by prefix on
  their own; they get no `prompt_cache_key`, no cache lifetime and no
  breakpoints unless you ask for them.
- **Time to read a long prompt.** A request to a local server waits up to
  10 minutes for its first byte and through any silence, and one that
  runs out isn't sent again, which would only make the server start
  reading the prompt anew (see
  [Waiting for a response](#waiting-for-a-response-headertimeout-and-chunktimeout)).
  If your server needs longer on a long prompt, raise
  `settings.headerTimeout` and `settings.chunkTimeout`, or set them to
  `0`.

Recommended settings:

- Set `limit.context` to the context the server is started with, so
  Telchar compacts before a request overflows it, and `limit.output` to
  what you need in one reply (a few thousand to 16k tokens): it is sent as
  `max_tokens` with each request.
- Thinking: Qwen 3 and GLM templates think unless told otherwise. To choose
  per session, give the model a `none` variant that turns thinking off and
  pick it with `-m provider/model#none` (or `/variant`). Titles use the
  `none` variant automatically when the model has one; without one, a
  Qwen 3 or GLM model on an OpenAI-compatible server (or any model with
  `chat_template_kwargs` in its `body`) gets
  `chat_template_kwargs.enable_thinking: false` for the title.
- With a second, small model loaded somewhere, set `small_model` to it; a
  title on another server runs beside the turn. Or set `"title": false`.
- Keep the prefix cached: turn on the server's prefix (or prompt) cache and
  give it room for the system prompt and tools (about 10k tokens with the
  built-in tools; MCP tools add more, so keep them in
  [Code Mode](mcp.md#code-mode), which offers them as one tool). Switching
  agents changes the system prompt and tools, so the first request after a
  switch reads them again. Edits to `AGENTS.md` or skills reach a running
  session as updates, and new sessions start from the new text.
- Leave [prompt-cache warming](#prompt-cache-warming) off: its keep-alive
  requests would compete with your turns.

An OpenAI-compatible server on another machine:

```jsonc
{
  "model": "box/qwen3.5",
  "providers": {
    "box": {
      "name": "Mac cluster",
      "protocol": "openai-chat",
      "settings": { "baseURL": "http://192.168.1.20:8000/v1" },
      "models": {
        "qwen3.5": {
          "id": "the-id-the-server-lists",              // `telchar models box` shows them
          "limit": { "context": 131072, "output": 16384 },
          "variants": {
            "none": { "body": { "chat_template_kwargs": { "enable_thinking": false } } }
          }
        }
      }
    }
  }
}
```

`telchar debug model box/qwen3.5` prints `local: yes` for a provider
treated as local. With `"discovery": "openai"` (and `"local": true` for a
server on another machine), `telchar models` and the model picker
(`/model`) list what the server serves; the picker shows the list kept
from the last time at once and asks the server again in the background,
for at most three seconds, each time it opens (see
[Local model discovery](#local-model-discovery-ollama-lm-studio-vllm-llamacpp-omlx)).

Telchar asks two different questions of a server's address:

- **Is it a local, single-request server?** Then side requests (titles,
  background summaries) wait for the turn. Unset, a loopback or
  private-network address, a Tailscale address or `.ts.net` name, a
  `.local`, `.lan`, `.internal` or `.home.arpa` name, or a single-label
  host is.
- **May it be asked for its models without being asked?** `telchar
  models` and the model picker list what a local provider with
  `settings.discovery` serves right now. Unset, only a server on this
  machine (`localhost`, `127.0.0.0/8`, `::1`) is contacted this way, so
  nothing on your network is contacted unless you ask
  (`telchar models box` always asks).

`"local"` on a provider answers both. `"local": true` says the server is
yours: titles and summaries wait for the turn, and a server on another
machine (the box above, with `"discovery": "openai"`) is listed in
`telchar models` and the model picker. `"local": false` says it serves
many requests at once (a vLLM cluster behind a gateway, a proxy to a
hosted service on `localhost`): side requests run beside the turn and its
models are listed only when asked.

### Swapping the server's model (`swap`)

A server that holds one large model at a time, such as a two-Mac oMLX
cluster, can be told to load another one from Telchar. Give the provider a
`swap` setting with two commands, in your **global** config
(`~/.config/telchar/telchar.json`):

```jsonc
"swap": {
  "list": ["ssh", "-o", "BatchMode=yes", "cluster", "/usr/local/bin/tblink", "models", "--json"],
  "use":  ["ssh", "-o", "BatchMode=yes", "cluster", "/usr/local/bin/tblink", "use", "{model}", "--json"],
  "timeout": 1200
}
```

| Key | |
|---|---|
| `list` | Prints the models the server can load. Optional: without it, the provider's configured `models` are the choices. |
| `use` | Loads one. `{model}` must be a whole element of the array; it is replaced by the model's name as one argument. |
| `timeout` | Seconds `use` may run before Telchar stops it (default 600). `list` gets at most 60. |

How Telchar runs them:

- **No shell.** Each array is a program and its arguments, run as given,
  with no input and with `$TELCHAR_SERVER_TOKEN` removed from its
  environment. Use `ssh -o BatchMode=yes` so a missing key fails instead of
  waiting for a password.
- **Only names the server listed.** The name must be one that `list`
  printed (or, without `list`, a configured model), and only letters,
  digits and `. _ + - : @ /`, with no `..`. `ssh` hands its arguments to a
  shell on the other machine, so nothing else is allowed through. Names
  shaped like a remote path or URL are refused too, since `scp`, `rsync`
  or `git` would reach out to them: `@` together with `:`
  (`user@host:path`), a `:` followed by `/` (`host:/path`, `https://`), or
  a single letter before a `:` (`x:path`). Tags such as `qwen:7b` or
  `org/llama3:8b` are fine.
- **Only from the global config file**, since it runs commands (see
  [Files and precedence](#files-and-precedence)).
- **Only when you choose it.** A swap starts from the model picker
  ([`/model`](interactive-ui.md#pickers)) or `telchar models swap
  PROVIDER MODEL` (see [the CLI](cli.md#telchar-models)), nowhere else.
  It is not a tool, so the model cannot call it; `telchar run`,
  automations, `telchar serve` and ACP sessions never start one; and
  `telchar models swap` refuses to run without a terminal or inside a
  Telchar session's shell (`$TELCHAR` or `$TELCHAR_SESSION_ID` set),
  and every agent asks before its shell runs `telchar models swap` (a
  built-in rule that a broad allow doesn't lift).

  **These are not a security boundary.** The model's shell tool can still
  run the `list` and `use` commands themselves (`ssh cluster tblink use
  MODEL`), as it can any command, and only your [permission
  rules](permissions.md) for `shell` govern that. To keep the model from
  swapping on its own, deny those commands, for example:

  ```jsonc
  "permissions": [
    { "action": "shell", "resource": "ssh cluster *", "effect": "deny" },
    { "action": "shell", "resource": "*tblink use*", "effect": "deny" }
  ]
  ```
- **Output** lines are shown with escape sequences and control characters
  removed. Output is read in bounded chunks: a line is kept up to 2000
  characters (the rest of it, up to its newline, is dropped), each stream
  up to 8 MiB (later output is read and dropped), and a `list` printing
  more than 1 MiB is refused.

`list` may print JSON, the last JSON line counting (however long the
line, within the 1 MiB): an array of names, an
array of `{"name" (or "id"), "live", "configured", "size_bytes"}` objects,
or an object with such a `models` array and optional `live` and
`configured` names (what `tblink models --json` prints). Anything else is
read as one name per line. A model marked `live` is already loaded, so the
picker offers it as an ordinary choice.

`use` succeeds when it exits 0 and its last JSON line, if any, does not
say `"ok": false`. Its `model_id`, when given and either the name chosen
or one `list` printed, is the model selected afterwards (as
`provider/model_id`); otherwise the name chosen is, and Telchar warns
that the swap reported another model. On
failure Telchar shows the JSON's `error`, its `shortfall_bytes` and
whether the server `rolled_back`, or the command's last line, and keeps
the current model.

While the server loads a model it serves nothing, so requests to it fail
until the swap ends. If Telchar stops `use` at the timeout, or you quit,
only the local command is stopped; a remote command such as `tblink use`
carries on to the end or rolls back by itself, and `telchar models
PROVIDER` shows what the server has afterwards.

#### Example: a two-Mac oMLX cluster run by tblink

[tblink](https://github.com/Skeptic-Dog-Software/tblink) keeps a two-Mac
oMLX cluster up over Thunderbolt and has `tblink models` and `tblink use
MODEL`, which unloads the live model, measures each Mac's free memory,
plans, and loads the new one, or puts the old one back if it does not fit.
Here the coordinator Mac is reached as `cluster` over SSH:

```sshconfig
# ~/.ssh/config on the Mac running Telchar
Host cluster
  HostName 192.0.2.10
  User you
```

```jsonc
// ~/.config/telchar/telchar.json
{
  "model": "cluster/big-model-2bit",
  "providers": {
    "cluster": {
      "name": "Mac cluster",
      "protocol": "openai-chat",
      "local": true,
      "settings": {
        "baseURL": "http://192.0.2.10:8000/v1",
        "apiKey": "{env:CLUSTER_API_KEY}",     // the key you already use for chat, never the admin key
        "discovery": "openai"
      },
      "models": {
        "big-model-2bit": { "limit": { "context": 32768, "output": 16384 } },
        "big-model-3bit": { "limit": { "context": 32768, "output": 16384 } }
      },
      "swap": {
        "list": ["ssh", "-o", "BatchMode=yes", "cluster", "/usr/local/bin/tblink", "models", "--json"],
        "use":  ["ssh", "-o", "BatchMode=yes", "cluster", "/usr/local/bin/tblink", "use", "{model}", "--json"],
        "timeout": 1200
      }
    }
  }
}
```

- The full path `/usr/local/bin/tblink` matters: a non-interactive SSH
  session on macOS does not have `/usr/local/bin` on its `PATH`.
- `timeout` is 1200 because `tblink use` may first wait for the
  coordinator's current check, then unload, measure, plan and load a 58 GB
  model and wait for its first answer.
- `telchar models cluster` lists both models and marks the live one;
  `/model` shows the other with "loads it on the server, which takes
  several minutes"; `telchar models swap cluster
  big-model-3bit` loads it from a terminal.
- Give each model the `limit.context` you plan it with (`tblink use MODEL
  --context N` changes the plan; add `"--context", "65536"` to `use` to
  always ask for that).
- The oMLX admin key stays in `~/.omlx/settings.json` on the coordinator
  Mac, where tblink reads it; Telchar never needs it.

### Azure OpenAI

The built-in `azure` provider takes the resource name or a base URL:

```jsonc
"providers": { "azure": {
  "settings": { "resourceName": "my-resource", "apiVersion": "v1" },
  "models": { "gpt-5": { "id": "my-gpt5-deployment" } }
} }
```

A `*.openai.azure.com` base URL (or the one built from
`resourceName`) gets the v1 API under `/openai/v1` with
`?api-version=v1` (`settings.apiVersion` changes it), and the key goes in the
`api-key` header. `settings.useDeploymentBasedUrls: true` uses
`/openai/deployments/<model>` instead. `settings.queryParams` adds or
overrides query parameters. A base URL on another host (a proxy) is used as
given, with only `queryParams`. With `"protocol": "anthropic-messages"`, the
resource's Claude endpoint (`https://<resource>.services.ai.azure.com/anthropic/v1`)
is used with the key in `x-api-key`. Set `"protocol": "openai-chat"` for Chat
Completions.

The resource name comes from the saved login, else `settings.resourceName`,
else `AZURE_RESOURCE_NAME` (or the older
`AZURE_COGNITIVE_SERVICES_RESOURCE_NAME`), and fills `${AZURE_RESOURCE_NAME}`
in catalog and configured URLs. `telchar auth login azure` asks for it
after the key unless config names it (`--field resourceName=…` answers
without asking).

**Azure CLI (Microsoft Entra ID).** `telchar auth login azure --cli
[--field resourceName=…]` saves no secret: each request is signed with a
token from the Azure CLI's own sign-in (`az login`), for its audience
(`https://ai.azure.com` for Foundry endpoints on `*.services.ai.azure.com`,
Cognitive Services otherwise), fetched with `az account get-access-token`
and reused until five minutes before it expires. It needs `az` on `PATH`.
Responses then go over HTTP rather than WebSockets.

**Deployments.** `telchar models azure` lists the resource's deployments
and keeps them (see [Live model lists](#live-model-lists-modal-github-copilot-azure)):
with an Azure CLI login through Azure Resource Manager (finding the resource
across your subscriptions with Resource Graph, every page of the list, and
never following a page link off `management.azure.com`), falling back to
the resource's own list, which is what a key reads. Each deployment becomes
a model named after it (`azure/prod-mini`), with the limits, prices and
routes of the catalog model it deploys; deployments of models the catalog
does not know need a `models` entry. A custom `settings.baseURL` keeps the
catalog's models.

### Amazon Bedrock

`amazon-bedrock` runs models on the Converse API
(`https://bedrock-runtime.<region>.amazonaws.com`), and models the catalog
lists only on Bedrock Mantle on its Responses, Chat or Messages API
(`https://bedrock-mantle.<region>.api.aws`).

- **Region**: `settings.region`, else `AWS_REGION`, else `AWS_DEFAULT_REGION`,
  else `us-east-1`. `settings.endpoint` (a private or VPC endpoint) becomes the
  base URL; `settings.baseURL` beats it.
- **A Bedrock API key** (`AWS_BEARER_TOKEN_BEDROCK`, `settings.apiKey`, or
  `telchar auth login amazon-bedrock`) is sent as a bearer token and wins
  over AWS credentials.
- **AWS credentials** otherwise sign each request with SigV4, from the
  standard chain, read afresh for every request: `AWS_ACCESS_KEY_ID` /
  `AWS_SECRET_ACCESS_KEY` / `AWS_SESSION_TOKEN` (unless a profile is named),
  then the profile (`settings.profile`, a saved login, `AWS_PROFILE`, or
  `default`) in `~/.aws/credentials` and `~/.aws/config` (or
  `AWS_SHARED_CREDENTIALS_FILE` / `AWS_CONFIG_FILE`): static keys,
  `credential_process`, `web_identity_token_file`, and for SSO,
  `role_arn` and console-login profiles the AWS CLI
  (`aws configure export-credentials`), then `AWS_WEB_IDENTITY_TOKEN_FILE`
  with `AWS_ROLE_ARN`, then ECS/EKS container credentials. Credentials that
  say when they expire are reused until five minutes before then.
  Telchar does not query the EC2 instance metadata service.
- `settings.auth`: `"sigv4"` ignores an ambient `AWS_BEARER_TOKEN_BEDROCK`,
  `"bearer"` requires a key.
- `telchar auth login amazon-bedrock --profile work` saves a profile to
  sign with (it also ignores an ambient bearer token).

Model ids go to Bedrock as given, so cross-region inference profiles
(`us.anthropic.claude-sonnet-4-5-20250929-v1:0`, `eu.`, `apac.`, `global.`)
and inference profile ARNs work. A model Bedrock serves only through a
profile answers its bare id with an error that names the profile ids to use.

```jsonc
"providers": { "amazon-bedrock": { "settings": { "region": "eu-west-1", "profile": "work" } } }
```

### Google Vertex AI

`google-vertex` runs Gemini models on `generateContent`, Claude models on
Anthropic Messages (`:streamRawPredict`), and the catalog's partner models
on Vertex's OpenAI-compatible endpoints. `google-vertex-anthropic` is the
older id for Claude on Vertex.

- **Project**: a saved login, `settings.project`, then
  `GOOGLE_VERTEX_PROJECT`, `GOOGLE_CLOUD_PROJECT`, `GCP_PROJECT`,
  `GCLOUD_PROJECT`.
- **Location**: a saved login, `settings.location`, then
  `GOOGLE_VERTEX_LOCATION`, `GOOGLE_CLOUD_LOCATION`, `VERTEX_LOCATION`, then
  `global`. `global` uses `aiplatform.googleapis.com`, `eu` and `us` their
  multi-region hosts (`aiplatform.eu.rep.googleapis.com`), and a region its
  own (`us-east5-aiplatform.googleapis.com`).
- **Credentials**: Application Default Credentials: the file
  `GOOGLE_APPLICATION_CREDENTIALS` names, else gcloud's
  `application_default_credentials.json` (under `CLOUDSDK_CONFIG` when set),
  else the metadata server on Google Cloud. Service-account keys and
  `gcloud auth application-default login` user credentials are exchanged
  for an access token by Telchar (and the user credentials' quota project
  is billed); other types (workload identity federation, impersonation) go
  through `gcloud auth application-default print-access-token`. Tokens are
  reused until a minute before they expire. `settings.accessToken` uses a
  token of your own instead.
- **Express Mode**: `GOOGLE_VERTEX_API_KEY` (or `settings.apiKey`) serves
  Gemini without a project, unless a project or location is configured.
- `telchar auth login google-vertex --project my-project [--location eu]`
  saves the project and location.

### GitHub Copilot

`telchar auth login github-copilot` signs in with GitHub's device flow
(`--enterprise company.ghe.com` for GitHub Enterprise), checks that the
account has Copilot, and saves the login. The device flow runs as a GitHub
OAuth app, and Telchar ships none of its own (nor borrows another
project's): register one at
[github.com/settings/applications/new](https://github.com/settings/applications/new)
(any homepage and callback URL) with **Enable Device Flow** ticked, and give
its client id with `--client-id`, `settings.clientId` on the
`github-copilot` provider, or `TELCHAR_COPILOT_CLIENT_ID`, in that order.
Without one the login stops and says so.

`COPILOT_GITHUB_TOKEN` works instead of a login (not `GITHUB_TOKEN`, which
git and CI usually set without Copilot access). Requests identify
themselves as `telchar/<version>` in `User-Agent`; Copilot needs no
editor identification headers. Each model goes to the API Copilot serves it on: the catalog's
(Anthropic Messages, OpenAI Responses or Chat Completions), else
Responses for GPT-5 and later (but GPT-5 mini), Grok and MAI Code,
and Chat for the rest. Requests go to the account's own API endpoint, looked
up once per run (the one saved at login until then), with Copilot's headers:
who started the request (`x-initiator`), whether it carries images, and the
kind of step (agent, subagent, title, compaction).

`telchar models github-copilot` fetches the account's model list and keeps
it (see [Live model lists](#live-model-lists-modal-github-copilot-azure)): models then resolve
with the API, limits, prices and reasoning variants Copilot advertises, the
catalog's Copilot models stay only while Copilot still lists them, and
`github-copilot/auto` appears when the account has an Auto pool. With a kept
list that has Copilot's free utility model (`gpt-4o-mini`), sessions on
Copilot are named with it (marked as session-name generation, as Copilot's
own client does), and only fall back to the billed title request when that
fails.

A session on `github-copilot/auto` asks Copilot's Auto router (`POST
<api>/auto`, with the latest prompt, through the account's own Copilot
credentials) which model of the account's Auto pool serves it, and sends
its requests to that model, with the `Copilot-Session-Token` the router
issued (it unlocks the Auto discount; Copilot rejects it for any other
model). The pick holds until its token is about to expire, the session is
compacted (the compaction itself still uses it), or the kept list is for
another account. When the router fails, or picks a model the kept list
doesn't have, the account's chat fallback serves for five minutes before
the router is asked again. Titles never route. Auto needs the kept list
(`telchar models github-copilot`).

### Cloudflare AI Gateway and Workers AI

Both need your Cloudflare account id, and AI Gateway its gateway id (else
the gateway named `default`). `telchar auth login cloudflare-ai-gateway`
(or `cloudflare-workers-ai`) asks for the token and then for the ids the
environment and config do not already give (`--field accountId=…
--field gatewayId=…` answers without asking), and saves them with the token.
The saved answers win over `settings.accountId` / `settings.gatewayId`,
which win over `CLOUDFLARE_ACCOUNT_ID` / `CLOUDFLARE_GATEWAY_ID`.

AI Gateway sends `openai/…` models to the gateway's OpenAI passthrough
(Responses) and `anthropic/…` models to its Anthropic passthrough
(Messages, with the model id's dots as dashes), with the token in
`cf-aig-authorization`; every other model goes to the account's
OpenAI-compatible endpoint
(`https://api.cloudflare.com/client/v4/accounts/<account>/ai/v1`) with the
gateway in `cf-aig-gateway-id` (a `workers-ai/` prefix is dropped). Workers
AI uses that endpoint with the token as a bearer token. A configured
`settings.baseURL` is used for every model as given.

### Poe

`poe` takes an API key (`POE_API_KEY`, or `telchar auth login poe`), or
signs in in the browser with `telchar auth login poe --oauth`, which has
Poe issue an API key for Telchar (OAuth with PKCE, scope
`apikey:create`). The issued key is used until it expires; then the login
says so and you log in again. If the browser runs on another machine, paste
the URL it lands on into the terminal; a URL from another login is refused
and the login keeps waiting.

The browser login runs as an OAuth client registered with Poe, and
Telchar ships none of its own (nor borrows another project's): register a
public client (PKCE, scope `apikey:create`, redirect URI
`http://127.0.0.1/callback` on any port) and give its client id with
`--client-id`, `settings.clientId` on the `poe` provider, or
`TELCHAR_POE_CLIENT_ID`, in that order.

### DigitalOcean

`digitalocean` uses the Gradient serverless inference API
(`https://inference.do-ai.run/v1`) with a model access key
(`DIGITALOCEAN_ACCESS_TOKEN`, or `telchar auth login digitalocean`), or
signs in in the browser with `telchar auth login digitalocean --oauth`
(DigitalOcean OAuth, scopes `genai:read inference:query`). The browser
login also lists the account's inference routers, which then resolve as
`digitalocean/router:<name>`; `telchar models digitalocean` lists them
again. A login lasts as long as DigitalOcean's token (30 days unless it
says otherwise); then log in again.

The login runs as an OAuth application you register with DigitalOcean
([cloud.digitalocean.com/account/api/applications](https://cloud.digitalocean.com/account/api/applications))
with the callback URL `http://localhost:1456/auth/callback`; Telchar
ships none of its own (nor borrows another project's). Give its client id
with `--client-id`, `settings.clientId` on the `digitalocean` provider, or
`TELCHAR_DIGITALOCEAN_CLIENT_ID`. The login listens on port 1456 on both
`127.0.0.1` and `[::1]` (a browser may take `localhost` to either) and
says so if another program holds it on either. A token post whose state
is not this login's is refused and the login keeps waiting.

### Bifrost

`bifrost` reaches models through a [Bifrost](https://github.com/maximhq/bifrost)
gateway with one of its virtual keys. There is no default host: give the
gateway's URL and the key in the environment, or in the config.

```sh
export BIFROST_BASE_URL=http://bifrost.internal:8080    # a trailing /v1 is fine too
export BIFROST_API_KEY=sk-bf-...                         # or `telchar auth login bifrost`
telchar models bifrost
telchar run -m bifrost/openai/gpt-4o "hello"
```

```jsonc
{
  "providers": {
    "bifrost": {
      "settings": {
        "baseURL": "http://bifrost.internal:8080",
        "apiKey": "{file:~/.config/telchar/bifrost.key}"
      }
    }
  }
}
```

For a headless run (CI, a script), put this in the global config
(`~/.config/telchar/telchar.json`, or the run's own home's) or set the two
variables.

- **The key** goes in `x-bf-vk` on every request: inference, the model
  list and the quota read. `settings.apiKeyHeader` sends it in another
  header instead. It is never written to the kept model list, a log or an
  error.
- **Model ids** are Bifrost's, `<upstream>/<model>`, passed through
  unchanged: `bifrost/openai/gpt-4o` sends `openai/gpt-4o`, and an id with
  more segments (`bifrost/vertex/anthropic/<model>`) is kept whole. Each
  sits beside the same model reached directly (`anthropic/<model>`), as
  its own entry under Bifrost.
- **Which API.** A model whose id starts with `anthropic/` goes to
  Bifrost's Anthropic Messages route, `<base>/anthropic/v1/messages`,
  with Claude's own `thinking` and `effort`. Every other upstream goes to
  Bifrost's unified API, `<base>/v1/chat/completions`, a Claude model
  served by another upstream (`fireworks/anthropic/<model>`) included.
  A model's `protocol` setting picks another of Bifrost's APIs:
  `openai-responses` goes to `<base>/v1/responses` (over HTTP, never a
  WebSocket), and `google-gemini` to Bifrost's Gemini route,
  `<base>/genai/v1beta/models/<id>:streamGenerateContent`:

  ```jsonc
  "bifrost": { "models": {
    "openai/gpt-4o": { "protocol": "openai-responses" },
    "gemini/gemini-2.5-pro": { "protocol": "google-gemini" }
  } }
  ```

- **Which route.** A Bifrost gateway can serve two families of routes,
  and its operator picks which a hostname serves: the unified API
  (`<base>/v1/…`) and the SDK-compatible integration routes
  (`<base>/openai/…`, `<base>/anthropic/…`, `<base>/genai/…`).
  `settings.api` picks the one non-Anthropic models use, for Chat and
  the Responses API alike:

  | `api` | Chat | Responses |
  | --- | --- | --- |
  | `"unified"` (the default) | `<base>/v1/chat/completions` | `<base>/v1/responses` |
  | `"openai"` | `<base>/openai/v1/chat/completions` | `<base>/openai/v1/responses` |

  Both take the same request: Bifrost's OpenAI integration reads the same
  fields as its unified API, `reasoning` included, and passes ids
  (`openai/<model>`) through the same way. The only difference Telchar
  sees is that the integration writes `usage.cost` as the bare total, as
  OpenAI's SDKs expect, and the unified API as an object; `usd` reads
  both. Anthropic models always use `<base>/anthropic/v1/messages`, and
  `google-gemini` models `<base>/genai/v1beta/…`. A model's own `api`
  (beside `protocol`) wins over the provider's.

  A gateway that mounts a route elsewhere can say so per surface. Each is
  a setting under `providers.bifrost.settings`, or its variable, and
  defaults from `baseURL`:

  | Setting | Variable | Default |
  | --- | --- | --- |
  | `api` | `BIFROST_API` | `"unified"` |
  | `openaiBaseURL` | `BIFROST_OPENAI_BASE_URL` | what `api` picks: `<base>/v1` or `<base>/openai/v1` |
  | `anthropicBaseURL` | `BIFROST_ANTHROPIC_BASE_URL` | `<base>/anthropic/v1` |
  | `geminiBaseURL` | `BIFROST_GEMINI_BASE_URL` | `<base>/genai/v1beta` |
  | `modelsURL` | `BIFROST_MODELS_URL` | `<base>/v1/models` |
  | `quotaURL` | `BIFROST_QUOTA_URL` | `<base>/api/governance/virtual-keys/quota` |

  A setting wins over its variable. `openaiBaseURL` replaces what `api`
  picks for the provider, and a model's own `api` wins over both. The
  `…BaseURL` settings are roots (`/chat/completions`, `/responses`,
  `/messages` and `/models/<id>:streamGenerateContent` go after them);
  `modelsURL` and `quotaURL` are full URLs. The model list stays on the
  unified `/v1/models` whatever `api` says: Bifrost's `/openai/v1/models`
  answers in OpenAI's shape, without the prices, reasoning levels and
  output limits Telchar reads, and in one page. There is no detection
  and no fallback: each surface goes to exactly one URL.

  For a gateway whose inference hostname serves only the integration
  routes (its `/v1/chat/completions` answers 403, while `/v1/models`,
  the quota and `/anthropic/v1/messages` answer):

  ```jsonc
  {
    "providers": {
      "bifrost": {
        "settings": {
          "baseURL": "https://bifrost.example",
          "apiKey": "{file:~/.config/telchar/bifrost.key}",
          "api": "openai"
        }
      }
    }
  }
  ```

  or `export BIFROST_API=openai` beside the URL and key.
  `telchar debug model bifrost/<id>` prints the URL each surface
  resolves to and the setting it came from, and `telchar models
  bifrost` prints the same on stderr beside the list.

  A repository can't change any of these settings: its own config is
  never read. Set them for one repository in a
  [per-repo file](#per-repo-config).
- **A route the gateway doesn't serve** fails at once with an error that
  names the URL tried, the gateway's own message (without the key), the
  one setting that chose the route, and the one change to try, for
  example:

  ```text
  Bifrost: https://bifrost.example/v1/chat/completions answered HTTP 403
  (This hostname serves inference only. …): the gateway doesn't serve this
  route. The route was chosen by the default (providers.bifrost.settings.api
  unset), which is "unified" (https://bifrost.example/v1). Nothing else was
  tried; to fix it, set providers.bifrost.settings.api to "openai" (or
  BIFROST_API=openai) (this gateway may serve only Bifrost's integration
  routes).
  ```

  The setting named is whichever chose the route: the model's own `api`,
  `openaiBaseURL` or `BIFROST_OPENAI_BASE_URL`, the provider's `api` or
  `BIFROST_API`, the default, or for Anthropic and Gemini models their
  `anthropicBaseURL` and `geminiBaseURL` (setting or variable) or the
  default from `baseURL`.
  It is never retried, on that route or another. A 405 is always such an
  error (Bifrost answers a POST to a path it doesn't serve with 405); a
  403 or 404 is one when its body isn't an API error (a string `error`
  from a proxy in front of the gateway, a page that isn't JSON, or
  Bifrost's own `Route not found`). A 403 or 404 that is an API error,
  such as Bifrost's governance refusing a model for the key, stays the
  error it was. The model list says the same with `modelsURL` named; the
  quota read stays silent, as any failed read does.
- **The model list** is the gateway's `GET <base>/v1/models` (or
  `modelsURL`) for your key,
  which Bifrost filters to the providers and models the key may use, read
  page by page (`page_size`, `page_token`). It is fetched afresh each time
  a session starts (the terminal UI, `telchar run`, `serve`, ACP),
  beside the rest of the start; the picker, `-m` and `telchar models
  bifrost` use it. A model outside it is refused with an error naming
  `telchar models bifrost`, unless you configured it under
  `providers.bifrost.models`. The list is kept in `live-models.json` under
  a hash of the model list's URL (`modelsURL` as resolved) and the key,
  never the key itself, so another key or another list URL never shows
  it. A list 0.6.0 kept (under a hash of the gateway's root and the key)
  is still used when the model list URL is the default
  `<base>/v1/models`, the URL 0.6.0 read it from; with another
  `modelsURL` it isn't. The kept list is used only when the fetch at the start
  fails, and the session says so. With no list saved for the key either,
  a Bifrost model is refused (in `telchar run -m`, a headless run, and
  choosing one in the terminal UI, `serve` or ACP), with an error saying
  the gateway at your URL couldn't be reached to list the models the key
  allows and that there's no saved list yet: check the URL, the key and
  the gateway, then try again.
- **Effort.** A model offers the levels the same model offers reached
  directly: what Bifrost's list says about its reasoning (OpenRouter
  style `reasoning.supported_efforts`, or `supported_parameters`), else
  the catalog's entry for the model at the end of the id
  (`fireworks/anthropic/<claude>` gets Claude's levels), else the
  protocol's family rules. When Bifrost's list names a model's levels,
  they win over the catalog's, even where the two differ. On Chat (the
  unified API or the OpenAI integration) a level is sent as Bifrost's
  `reasoning` object, `{"effort": "high"}` (or `{"max_tokens": N}` for a
  token budget), which both routes read; on the Anthropic
  route, as `thinking` and `output_config.effort`, which Bifrost passes
  through; on the Responses API, as `reasoning.effort`; on the Gemini
  route, as `generationConfig.thinkingConfig` (`thinkingLevel`, or
  `thinkingBudget`).
- **Request ids.** Every request carries a fresh UUID in `x-request-id`,
  a retry included: Bifrost drops a request whose id it has already
  logged. The session id goes in `x-bf-agent-correlation-id`. With
  `--usage-log`, each step's line has the gateway's `x-bifrost-request-id`
  as `request_id` (the id sent, from an older gateway without it), and
  `served_model` from `x-bifrost-routing-info-provider` and `-model`: the
  model that actually ran after routing or a fallback.
- **Cost.** `usd` on a step is only what the response's `usage.cost`
  says was billed (Bifrost passes an upstream's cost on, as
  `{"total_cost": …}` on its unified API), and only when it is more than
  0. `usd_estimated` is Telchar's estimate: the step's input, output,
  cache-read and cache-write tokens at the model's base rates, taken from
  the model's `cost` in config, then the `pricing` in Bifrost's model list
  (per token: `prompt`, `completion`, `input_cache_read`,
  `input_cache_write`, and `request` once per step), then the catalog. It
  prices the model that ran (`served_model`), falling back to the one
  asked for. A price of 0 counts as unpriced, and a step needing a rate
  nothing gives has no `usd_estimated`. It is an estimate: no operator
  overrides, long-context tiers or batch rates.
- **Run total.** A `telchar run --usage-log` on Bifrost reads the key's
  budget (`GET <base>/api/governance/virtual-keys/quota`, or `quotaURL`,
  with the key alone) as the run starts, beside the turn, and again at
  its end, each
  read given at most 1.5 seconds, and logs what the budget moved by as one
  `{"type": "run", "usd_quota": …}` line, never as a step's cost. It logs
  nothing when the key has no budget, a read fails, or the budget's cycle
  reset in between. Bifrost updates usage asynchronously, so the figure can
  lag by about 10 seconds, and it counts every call made with the key in
  that time, other programs' included. `"settings": {"quota": false}`
  turns the reads off.
- **Timeouts.** Bifrost's own provider timeouts apply to these requests,
  streams included: in the pinned source (transports v2.6.0),
  `default_request_timeout_in_seconds` (300 s by default) bounds the wait
  for the upstream's first response bytes, then
  `stream_idle_timeout_in_seconds` (120 s by default) the wait between
  stream chunks. A long silent thinking turn may need them raised in the
  gateway's provider network config.

### GitLab sign-in

`telchar auth login gitlab --oauth [--field instanceUrl=https://gitlab.example.com]`
signs in to gitlab.com (or `GITLAB_INSTANCE_URL`, or the instance given,
which may sit under a relative URL root) with OAuth and PKCE (scope `api`),
and saves the login with its instance and application. The access token is
refreshed with the application that issued it (GitLab binds refresh tokens
to it and rotates them on each refresh; concurrent refreshes share one
exchange). A revoked or expired refresh token asks you to sign in again.

The login runs as an OAuth application you register on the instance (User
settings → Applications) with redirect URI `http://127.0.0.1:8080/callback`,
scope `api`, and **Confidential** unticked; Telchar ships none of its own
(nor borrows another project's). Give its application id with
`--client-id`, `settings.clientId` on the `gitlab` provider, or
`GITLAB_OAUTH_CLIENT_ID`. The login listens on port 8080 and says so if
another program holds it.

GitLab Duo's models run through GitLab's AI gateway (agentic chat and Duo
workflows), which Telchar does not speak yet, so `gitlab/duo-*` models
cannot be used for sessions yet; the login is kept for when they can.

### Sign in with ChatGPT

`telchar auth login openai --oauth` signs in with ChatGPT, so a ChatGPT
subscription pays for OpenAI requests through OpenAI's token sharing
instead of an API key. It's OAuth with PKCE in the browser (a redirect to
`127.0.0.1`; paste the final URL if the browser runs elsewhere), asking for
the `chatgpt.tokens.use.direct` scope for the OpenAI API.

The sign-in runs as an OAuth client of your own: Telchar ships none, and
never uses another product's. Give its id
with `--client-id`, `settings.clientId` on the `openai` provider, or
`TELCHAR_CHATGPT_CLIENT_ID`; without one the sign-in stops and says so.

Or opt in to OpenAI's agent registration:

```sh
telchar auth login openai --oauth --register
```

or set it in config, used when no client id is given:

```jsonc
{ "providers": { "openai": { "settings": { "register": true } } } }
```

The sign-in then asks as `dynamic_agent_client` with the agent name
Telchar, so OpenAI registers a client owned by you, named Telchar, and
returns its id on the callback. **OpenAI may reject it**: whether it
accepts agent registration for Telchar is up to OpenAI. The sign-in says
so before it opens the browser, and a refused sign-in says to use a client
id of your own or an API key instead. Nothing is registered without one of
these two opt-ins (`dynamic_agent_client` given as a client id is refused
and points to them), and Telchar never falls back to another product's
client. `--register` with `--client-id` is refused: give one of them.

The client, given or issued, is saved with the login, and refreshing the
token uses it. Signing in again without `--register` reuses it;
`--register` asks for a new one. A callback that names a different client
is refused. The ID token must be signed by OpenAI's keys, for that client,
unexpired, and carry the sign-in's nonce.

Signed in (and with no API key, which wins), OpenAI requests go to
`api.openai.com/v1` over HTTP rather than the Responses WebSocket, with the
login's access token, refreshed with the same client shortly before it
expires (a `baseURL` on another host is refused rather than sent the
token). Only the models ChatGPT serves are listed, at no per-token cost;
their context is capped as ChatGPT plans cap it (272K of input, 500K from
gpt-6.1 on, 272K for Astra models); compaction writes a summary rather
than using OpenAI's native compaction. A mid-session effort switch sends
the new effort for the whole request: the ChatGPT backend takes no
in-place effort updates, so `effortUpdates` is always off. Failures retrying can't fix (a
usage limit, an ineligible account, an unsupported request) aren't
retried, and the error starts with what to do about them.

On the `openai` provider, signed in or with a key, a session's steps and
compaction summaries ask for no output limit: the ChatGPT
backend rejects one, and OpenAI counts a requested limit against rate
limits. The model's output limit still sizes the context budget. Other
providers, Azure included, are sent it.

Codex CLI's own browser and device sign-ins are not offered: they work
only as Codex CLI's OAuth client.

### xAI SuperGrok login

`telchar auth login xai --oauth` signs in with a SuperGrok subscription
through xAI's OAuth device flow (open the URL it shows on any device and
enter the code); `telchar auth login xai` saves an API key instead. The
device flow runs as an OAuth client you register with xAI: Telchar ships
none and never borrows another product's. Give its id with `--client-id`,
`settings.clientId` on the `xai` provider, or `XAI_OAUTH_CLIENT_ID`; without
one the login stops and says so. The login asks for `openid profile email
offline_access api:access` unless `settings.oauthScope` says otherwise.

The login is saved with its client id, and its access token is sent as a
bearer token to the xAI API; it is refreshed at xAI's token endpoint, with
that same client, shortly before it expires; a `baseURL` on another host is
refused rather than sent the token. An API key (`XAI_API_KEY` or a saved
key) wins over the login. A login saved by an earlier browser method
is moved to the device method. xAI's Responses steps go over a
[WebSocket](#responses-over-websocket) by default.

### Snowflake Cortex

`snowflake-cortex` uses the account's Cortex REST API
(`https://<account>.snowflakecomputing.com/api/v2/cortex/v1`). The account
comes from `SNOWFLAKE_ACCOUNT`, else the saved login, else
`settings.account` (an account identifier such as `myorg-myaccount`, or its
URL). The token comes from `SNOWFLAKE_CORTEX_TOKEN` or `SNOWFLAKE_CORTEX_PAT`,
else `settings.token`, else the saved key or login; an environment token wins
even over an expired login.

- `telchar auth login snowflake-cortex` saves a programmatic access token
  (or other bearer token) and asks for the account.
- `telchar auth login snowflake-cortex --oauth [--field account=… --field role=…]`
  signs in in the browser with Snowflake OAuth (PKCE, scope `refresh_token`,
  and `session:role:<role>` when a role is given). The access token is
  refreshed when it expires, or once when Cortex rejects it, and the
  rotated tokens are saved. The login uses Snowflake's built-in OAuth client
  for local applications, `LOCAL_APPLICATION`, as Snowflake's own drivers
  do; `--client-id` or `settings.clientId` names a security integration of
  your own instead.

Models get `max_completion_tokens` for the output limit, and Claude models
explicit Anthropic-style cache breakpoints (`cacheFormat: anthropic`), which
is how Cortex caches them.

### SAP AI Core

`sap-ai-core` sends requests to a deployment of SAP's generative AI hub with
the service instance's key. The service key (the JSON SAP BTP shows for the
AI Core instance) comes from `AICORE_SERVICE_KEY`, else
`settings.serviceKey`. Telchar gets OAuth tokens with the key's client
credentials (`<url>/oauth/token`) and sends the resource group in
`AI-Resource-Group` (`settings.resourceGroup`, `AICORE_RESOURCE_GROUP`, or
`default`). Requests go to `settings.baseURL`, else `AICORE_DEPLOYMENT_URL`,
else `<AI_API_URL>/v2/inference/deployments/<id>` with the id from
`settings.deploymentId` or `AICORE_DEPLOYMENT_ID`.

```jsonc
"providers": { "sap-ai-core": {
  "settings": { "deploymentId": "d1234567890", "resourceGroup": "default",
                "queryParams": { "api-version": "2024-10-21" } }
} }
```

Telchar speaks Chat Completions to the
deployment itself, which suits deployments that serve that API (OpenAI
models; set `"protocol"` for others). Without a service key the deployment
settings are not used and `settings.baseURL` takes a plain key.

### Claude Agent (your Claude Code login)

`claude-agent` runs the `claude` you installed and signed in to (Claude
Code: `TELCHAR_CLAUDE_PATH`, else the first `claude` on `PATH`, else the
native installer's `~/.local/bin/claude`, which Claude Code's installer
doesn't put on `PATH`; `/login` and `telchar auth list` name the copy
used). Without Claude Code, picking it offers to install it, verified
against Anthropic's signed release manifest, or the API
([Claude without Claude Code](getting-started.md#claude-without-claude-code),
[D114](decisions/d114.md)). Telchar speaks to
it the stream-json protocol
the Claude Agent SDK uses: one long-running process per session, kept as
long as the session is open, as Claude Code keeps its own, so its MCP
servers stay connected and what you allowed "for this session" lasts
between turns (at most four processes at once by default; see
[Claude Code processes](#claude-code-processes-claude_agent)).
Claude Code signs in one of two ways.

**Claude Code's own login (first).** Any login Claude Code has works (a
subscription, an API key, a cloud account), and Telchar never reads,
stores or passes it. It keeps what a token can't: Remote Control and the
claude.ai connectors. `/login`, then Claude Pro/Max, then *use your
Claude Code login*: when Claude Code isn't logged in, Telchar runs
`claude auth login` on your terminal (over SSH Claude Code shows a URL
and you paste back the code it gives), then checks `claude auth status`
and saves the models. On macOS the login is in the keychain, which an
SSH session can't open: there, use a token.

**A Claude Code token (recommended for headless agents and SSH-only
use).** `/login`, then Claude Pro/Max, then *create a Claude Code token*:
Telchar runs `claude setup-token` on your terminal,
you approve it in the browser, and Telchar saves the token it prints and
hands it to Claude Code as `CLAUDE_CODE_OAUTH_TOKEN` every time it starts
`claude`. It works where Claude Code's own login can't be read, such as
over SSH, where the macOS keychain is locked, and nothing asks for a
password.

- The token is for your Claude subscription, lasts a year and can only
  send requests to Claude (Claude Code's own limit on such tokens).
- It is kept in Telchar's `auth.json`, readable only by you, never
  printed or logged; the agent's tools ask before reading that file (see
  [secret files](permissions.md#secret-files)).
- While it is saved, `ANTHROPIC_API_KEY` and `ANTHROPIC_AUTH_TOKEN` are not
  passed to Claude Code, since Claude Code would use them first.
- Telchar warns two weeks before it expires. *Paste a Claude Code token*
  saves one made elsewhere, and Sign out in `/login` removes it.

```sh
telchar auth login claude-agent --token   # runs claude setup-token, saves the token
echo "$TOKEN" | telchar auth login claude-agent --token   # or saves one piped in
telchar auth logout claude-agent          # removes the saved token
telchar auth login claude-agent           # Claude Code's own login (claude auth login when needed), then its models
telchar models claude-agent               # the same check, then the model list
telchar -m claude-agent/sonnet#high       # efforts are the variants Claude Code lists
```

**Whose tools.** By default Claude Code runs **its own tools**, as it
does in its own terminal ([D96](../DECISIONLOG.md#d96)); set
`settings.tools` to `"telchar"` for Telchar's tools instead:

```jsonc
{ "providers": { "claude-agent": { "settings": { "tools": "telchar" } } } }
```

It's read only from the global `telchar.json`: a per-repo file can't
switch it either way, since it decides whose rules say what runs.

With Claude Code's own tools (`"tools": "claude"`, the default):

- **Claude Code works as in its own terminal:** its built-in tools (Bash,
  Read, Edit, Write, Grep, Glob, WebFetch, WebSearch, its subagents,
  TodoWrite and the rest), your plugins, skills, hooks, MCP servers,
  subagents, slash commands, CLAUDE.md files, auto memory and auto
  compaction, your settings (user, project and local) and your
  permission mode and rules. Telchar starts it without the flags listed
  under *Settings* below.
- **Instructions:** Claude Code reads `~/.claude/CLAUDE.md` and the
  project's `CLAUDE.md` files itself, so Telchar leaves those out of what
  it adds to Claude's prompt; your `AGENTS.md` files still go in. If the
  session falls back to Telchar's tools, Telchar adds them again from the
  next step.
- **Its permission rules decide what runs.** Where Claude Code would ask
  you, Telchar shows the request in its permission dialog (on a phone
  too; a headless agent refuses it): once, for this
  session, always (Claude Code saves its own suggested rule where it
  suggested), or no. A phone, or a turn another session started, never
  answers "always". Its `AskUserQuestion` questions come up as Telchar's
  questions. See [permissions](permissions.md#claude-codes-own-tools).
- **Telchar guards only the [host's files](permissions.md#the-hosts-files):**
  an in-process hook Telchar registers with Claude Code denies any call
  that would change them, whatever your Claude settings allow
  (`bypassPermissions` included), and the same paths are passed as deny
  rules. If Claude Code doesn't confirm the hook (an older Claude Code),
  the session uses Telchar's tools instead and says so: update Claude
  Code.
- **Telchar's own tools offered beside them:** only those Claude Code has
  no counterpart for (MCP servers configured in Telchar, plugin tools,
  the local bus, automations, image and video generation). Telchar runs
  those itself, with its own rules.
- **The transcript shows Claude Code's tool calls** as tool rows, kept in
  the history (with Edit and Write diffs) as calls the model's side ran,
  so the session reads back, exports and syncs to the phone. One request
  is Claude Code's whole loop; stopping the turn interrupts it.
- **Background agents keep running after their turn**
  ([D109](decisions/d109.md)), as in Claude Code's own terminal: an
  `Agent` call with `run_in_background` returns at once and the agent
  works on until it finishes or the session closes. Telchar keeps the
  session's `claude` running while one does (below), Esc stops only the
  turn and spares them, and their permission prompts and questions come
  up between turns, headed with the agent (`Background agent "Review the
  parser" asks: …`; see [permissions](permissions.md#claude-codes-own-tools)).
  Refusing one never interrupts it: the agent is told no and carries on.
  When an agent ends, Claude Code answers its report in a turn of its
  own; Telchar shows that turn live as a resumed turn, headed
  `background agent "Review the parser" finished`, wherever the session
  is open (the terminal UI, `serve`, an editor, the phone), or the next
  time it's opened while Telchar still runs (an unshown turn is kept in
  Telchar's memory only, at most 16 per session: quitting Telchar loses
  it from Telchar's history, though it stays in Claude Code's), and
  records the report (Claude Code's own copy, from its transcript) in the
  session's history just before the turn's reply, headed the same way on
  reload, so the next request continues Claude Code's session. A turn its
  process stopped part way is shown as far as it got. **Esc** interrupts
  that turn and spares the other agents. A prompt you send while it waits
  shows it first; one Claude Code takes in with the report has the report
  recorded after its reply. That turn is never taken for the reply to
  yours, and Telchar's own tools are refused in it. `telchar run` and a
  headless agent's request wait for the agents with the request open
  (`waiting for 1 background agent: "…"`), so their prompts reach you or
  the sender, and end with the turn the last report starts; they never
  wait for a background shell or monitor.
  Only background agents and workflows count, not Claude Code's
  background shells or monitors. You see them on the `Agent` call's card,
  in the status line, the tab strip and the subagent panel, where
  **ctrl+d** stops one ([the terminal UI](interactive-ui.md#claude-codes-background-agents)),
  on the phone, and in `telchar session list`. `/exit`, `/upgrade` and
  closing a tab ask first while agents run, and the quit keys (**ctrl+c**,
  **ctrl+d** on an empty prompt) need a second press within a second,
  the first saying what would stop ([the terminal UI](interactive-ui.md#claude-codes-background-agents));
  going ahead (or closing the
  session elsewhere: `telchar run` ending, an editor or `serve` letting
  it go) stops its agents with Claude Code's own stop, each noted
  "Stopped: Telchar closed the session"; then the process stops.
- **A change that needs a new Claude Code process** while background
  agents run ([D109](decisions/d109.md), Q6): switching to an agent with
  another prompt, or opening the session in another folder, restarts
  Claude Code, which would stop them. The terminal UI asks first ("This
  restarts Claude Code, which stops 2 background agents. Switch
  anyway?"); going ahead stops them, noted "Stopped: Claude Code
  restarted for a change"; switching back to the agent Claude Code still
  runs asks nothing. Anywhere else (a phone, `serve`, a headless
  agent) Claude Code goes on as it was, with a notice saying the change
  applies once the agents end, and the change applies at the first
  request after that. An undo or a redo changes the history Claude Code
  saw, which needs a new process too: the terminal UI asks the same way
  ("… Undo anyway?"), Stay cancelling the change; anywhere else the next
  request waits until the agents end, with a notice
  ([D109](decisions/d109.md)). Compaction doesn't: see below.
- **Claude Code compacts its own context** ([D119](decisions/d119.md)).
  Telchar's [compaction](#compaction) is off here: none at the ceiling,
  no background summaries, none when a prompt is too long (Claude Code
  compacts by itself then, and if it still fails the turn fails with its
  error). `/compact` sends Claude Code's own `/compact` in the same
  process, so it stops no background agents and asks nothing. Telchar's
  stored history stays whole. While Claude Code compacts the terminal's
  busy title says `Compacting…` (`telchar run` prints a line), and then a
  notice says `Claude Code compacted its context (46.7k → 9.6k tokens)`;
  phones, `serve` and `telchar run --format json` get that as a plain
  `notice`. If your Claude settings turn its auto-compact off, use
  `/compact`. While Claude Code would start from Telchar's history
  (after a switch from another model, or once its transcript is gone),
  Telchar compacts that history first, as on any provider.
- **Undo** hides the turn but restores no files: Telchar tracks only
  the files its own tools change ([D111](decisions/d111.md)), and Claude
  Code keeps its own checkpoints of its edits. Claude
  Code's background shells aren't in `/jobs`, and Telchar's own agents'
  prompts and tool lists, and its plan mode, don't apply: Claude Code's
  own agents and plan mode do.
- **A read-only run** (`--read-only`, [D97](../DECISIONLOG.md#d97)) is
  Claude Code's own plan mode with only its reading tools (`Read`,
  `Grep`, `Glob`, `WebFetch`, `WebSearch`, `TodoWrite`), and none of
  Telchar's tools.

Titles, summaries and compactions always run without tools, as below.

What Claude sees with Telchar's tools (`"tools": "telchar"`):

- **Prompt.** Claude Code's own system prompt, with a note that it runs in
  Telchar, the agent's own prompt as its role, and Telchar's
  instructions (AGENTS.md files, skills, MCP instructions, references),
  without the date and environment, which Claude Code writes itself.
  Titles use their own prompt.
- **Tools.** Claude Code's built-in tools are off. Telchar's tools reach
  Claude as the tools of an MCP server (`telchar`) that lives in
  Telchar; Claude Code may run only those (`--allowedTools
  mcp__telchar__*`, `--permission-mode dontAsk`: anything else is refused
  without asking). When Claude calls one, Telchar holds the call, runs it
  as it runs any model's tool calls, with its own permission rules and
  prompts, and hands the result back. There is one permission system, and
  if the tool server cannot connect the request fails rather than fall
  back to Claude Code's tools.
- **Settings.** None of your Claude Code settings: settings files, CLAUDE.md
  files, hooks, MCP servers, skills, auto compaction, auto memory, away
  summaries, tool search, the advisor tool and the non-streaming and
  refusal fallbacks are off, and `CLAUDE_CODE_SIMPLE`,
  `CLAUDE_CODE_EFFORT_LEVEL`, `MCP_TOOL_TIMEOUT` and
  `TELCHAR_SERVER_TOKEN` are cleared from its environment. Prompts are
  sent verbatim (Telchar already expanded commands and file
  references), which needs Claude Code 2.1.248 or later.
- **Identity.** Claude Code is told it is Telchar that drives it
  (`CLAUDE_AGENT_SDK_CLIENT_APP=telchar/<version>`); nothing claims to be
  another program.

Telchar's history stays the source of truth: Claude's replies are saved
like any model's, so you can switch models mid-session. Turns Claude did
not see (another model's) reach it once, inside a `<conversation-checkpoint>`
user message; after an edit or undo the Claude session is branched at the
last point both histories agree on (or rebuilt from the history). The
provider keeps each session's Claude session and checkpoints, and the
model list, under `<data>/claude-agent/`. Claude Code already retries API
failures, so Telchar does not retry its turns. Cost follows the login
Claude Code reports: none for a subscription, a custom base URL or a
gateway; the catalog's prices of the model it resolves otherwise.

A provider's config reaches Claude Code as its environment:

| Telchar | Claude Code |
|---|---|
| `settings.baseURL` | `ANTHROPIC_BASE_URL` |
| `settings.headerTimeout` (ms) | `API_TIMEOUT_MS` (on other providers, Telchar's own [limit](#waiting-for-a-response-headertimeout-and-chunktimeout)) |
| `settings.chunkTimeout` (ms) | `CLAUDE_STREAM_IDLE_TIMEOUT_MS` (likewise) |
| `headers` | `ANTHROPIC_CUSTOM_HEADERS` |
| `body` | `CLAUDE_CODE_EXTRA_BODY` |
| a model's `limit.output` | `CLAUDE_CODE_MAX_OUTPUT_TOKENS` (else Claude Code picks) |

`settings.apiKey` and `settings.authToken` are not passed:
put a key where Claude Code reads it. Changing any of these, the system
prompt or the tools starts a new process; the model, effort and
permission mode change on the running one. Claude Code picks its own
output limit unless you set the model's `limit.output`; then it gets
that, capped once at the room compaction leaves in the context window
(`compaction.buffer`, 15% by default), so the prompt and the reply
always fit. Unlike other providers' requests, it isn't lowered each turn
to the room left, which would need a new process every turn of a long
conversation. Temperature and other sampling options do not apply, and
the HTTP hooks of plugins never run, since Claude Code makes the API calls.
`claude` must run on the same machine.

#### Claude Code processes (`claude_agent`)

How many `claude` processes Telchar runs, and which it starts before
they are needed. Only the **global** `telchar.json` sets this: in a
per-repo file, an explicit `$TELCHAR_CONFIG` file or
`$TELCHAR_CONFIG_CONTENT` it is ignored, so nothing else can raise (or
change) the cap.

```jsonc
{
  "claude_agent": {
    "max_processes": 4,  // the most `claude` processes at once (1 to 32)
    "prewarm": false,    // start a session's process as its turn begins
    "spare": 0           // never-used processes kept ready for new sessions
  }
}
```

A session's process has no idle limit: it stays as long as the session
is open, however long it sits between turns. It stops only when

- a turn needs a new process: another system prompt (an agent with
  another prompt), other Telchar tools, another folder or connection
  settings, another output limit, or other protected paths; or an undo,
  a branch or a compaction, which Claude Code's process can't follow;
- it exits by itself;
- another process needs its slot (below);
- its session closes: the tab is closed, `telchar run` ends, an editor or
  `serve` lets the session go, or Telchar quits (a session closed while
  its turn runs keeps the process until the turn ends);
- the session moves to another provider.

Each start and stop is written to `claude-agent/processes.log` in the data
folder, with the reason: which part of the launch changed (never its
value), the exit code, `evicted to make room`, `session closed`, `the
session moved to another provider`, or `Telchar closed its Claude Code
processes` for each one still running when Telchar quits. A session that
resumes after a stop resumes its Claude session.

- **`max_processes`** (default 4) counts every `claude` Telchar runs:
  sessions' (subagents' included), spares, titles, summaries, compactions
  and login checks. A process counts until it has exited. When a new one
  is needed at the cap, a spare is stopped first, then the least recently
  used idle session's process (it resumes its Claude session next time).
  Raise it if you keep more Claude Code sessions open than that and don't
  want them to restart. A process running a turn, or
  waiting for tool results (a subagent, a permission prompt, a question),
  is never stopped for room: the request waits for one to finish, and
  fails after two minutes with a message naming this setting.
- **Background agents** ([D109](decisions/d109.md)): a process with a
  Claude Code background agent or workflow running isn't idle: it is
  never stopped for room, so it holds its slot like a running turn. A request that finds every
  slot held fails after the same two minutes, naming the sessions whose
  agents hold them. There is no other limit on background agents.
- **`prewarm`** (default off) starts a session's process as its turn
  begins, once the instructions are known, so Claude Code starts while
  Telchar prepares the turn (checkpoint, title, tool lists) rather than
  after. It starts exactly the process the turn would: the session's own,
  resuming its Claude session or starting a new one; if the turn needs a
  different one (say the tools changed) the prewarmed one is stopped
  having heard nothing. It is skipped while plugins are enabled, since
  their hooks can change the request. Turning it on changes when Claude
  Code starts, nothing else.
- **`spare`** (default 0; at most `max_processes` - 1) keeps processes
  that never carried a conversation ready for new sessions. Claude Code
  takes its system prompt and tools when it starts, so a spare is started
  like the session whose new process made room for it (same agent prompt,
  instructions, tools, folder and connection) and serves only a new
  session launched the same way; the model and effort are switched on it
  as on any running process. A spare is started only into a free slot,
  goes to one session on first use and never returns, and stops after
  five minutes unclaimed.

A turn left waiting for tool results after Telchar stopped running the
session (it was cancelled while a tool ran, say) is interrupted after five
minutes, so it no longer holds its slot; the process stays. One that
doesn't take the interrupt within another five minutes is stopped.

What does not change: a process belongs to one session (a subagent's
child session has its own) and is never handed to another once it carried
a turn; each session keeps its own Claude session, checkpoints, branching,
undo and compaction, with Telchar's history the source of truth; each
process carries its own session's model and effort.

### Live model lists (Modal, GitHub Copilot, Azure)

Some providers serve a model list of their own for your account (Azure:
the resource's deployments; DigitalOcean: its inference routers).
`telchar models <provider>` fetches it and keeps it in the data folder's
`live-models.json`, and from then on those models resolve with what the
list says (limits, prices, modalities, reasoning variants) over the
catalog's; nothing is fetched in the background. For `modal` the list is the
proxy's `<baseURL>/models` (with `MODAL_PROXY_TOKEN` or a saved key), each
live model built on the catalog model of its base model (`base_model_id`,
else `hugging_face_id`). Run it again to pick up changes.

### Local model discovery (Ollama, LM Studio, vLLM, llama.cpp, oMLX)

The local providers list what their server has loaded: LM Studio's
`/api/v1/models` (language and decision
models, with the smallest loaded context), Ollama's `/api/tags` with
`/api/show` for each model (models that complete text, with their tool and
vision support and context length; details are asked again only when a
model's digest changes), vLLM's `/health` then `/v1/models` (the models it
serves itself, with `max_model_len`), oMLX's `/health` (which says it's
oMLX without needing a key) then `/v1/models` (its own models, with
`max_model_len`; see [oMLX](#omlx)), and for `llamacpp` the OpenAI
`/v1/models`. A server that answers `401` or `403` shows as `needs a key`
in `/provider`, and choosing it asks for the key; vLLM and oMLX, which
share port 8000, each show `not this server` when the other one answers
there. A discovered model resolves with what the server said (its
context window, tools, images); what it does not say takes the
defaults for a custom model (200,000 tokens of context, no tools).

Only the provider's own endpoint is asked: the configured `settings.baseURL`
(with `settings.apiKey` or the saved key sent as a bearer token), else the
default address in the table above. `telchar models` (and the model
picker, each time it opens) asks every local provider whose endpoint is on
this machine (`localhost`, `127.0.0.0/8`, `::1`) or whose `local` is
`true`, but none with `local: false`, giving each half a second to
connect, so a server that is not running is skipped; `telchar models <provider>` asks that provider's
endpoint wherever it is. The list is kept in `live-models.json` for the
endpoint it came from, through outages until the next success; an empty
answer brings the catalog's models back.

Any other OpenAI-compatible server (a llama.cpp server on another port, a
second oMLX) opts in with `settings.discovery`: `openai` (`GET /v1/models`,
reading `max_model_len`, `context_length` or llama.cpp's
`meta.n_ctx_train` for the context), `lmstudio`, `ollama`, `vllm` or
`omlx`:

```jsonc
"providers": {
  "studio": {
    "name": "oMLX on the studio",
    "local": true,
    "settings": { "baseURL": "http://studio.local:8000/v1", "discovery": "omlx" }
  }
}
```

### Responses over WebSocket

An `openai-responses` provider can carry a session's steps
over the Responses WebSocket API instead of one HTTP request each. The
session opens one socket on its first step and reuses it for the steps that
follow; once a response completes, the next step sends only its new input
items (the tool results, a new user message) with `previous_response_id`,
which saves resending the whole conversation every step. A step that changes
anything else (the model, the tools, `tool_choice`, options) or rewrites
earlier history is sent in full on the same socket. Nothing is stored
server-side: requests still go with `store: false`.

`settings.transport` chooses it per provider:

```jsonc
"providers": { "openai": { "settings": { "transport": "http" } } }
```

The built-in `openai` provider, `xai` with
`"protocol": "openai-responses"`, and `azure` on its v1 API (a
`resourceName`, or a `*.openai.azure.com` base URL, with no other
`apiVersion` and no deployment URLs) default to `websocket`; every other
provider defaults to `http` and can opt in with `"transport": "websocket"`.
Only session steps use the socket; titles, compaction summaries and other
side requests stay on HTTP. `telchar debug model` shows `transport: websocket` when
it applies.

The handshake carries the same URL (as `wss://`), query parameters and
headers as the HTTP request, plus `OpenAI-Beta: responses_websockets=2026-02-06`
for OpenAI unless the provider sets its own `OpenAI-Beta` header. A
connection is replaced after 55 minutes (24 for xAI) or when the URL or
headers change. A step falls back to HTTP when the socket cannot carry it:
a failed connect (the session then stays on HTTP), a send that never left,
or a request the provider closes as too large (code 1009, also for the rest
of the session). A socket that drops mid-response fails the step, which is
retried; after five such failures in a row the session stays on HTTP. When
the provider no longer has the previous response (`previous_response_not_found`,
a plain invalid request against an incremental send, or a connection limit),
the step is resent in full on a new socket. xAI continues only stored
responses, so with `store: false` its steps are always sent in full over the
reused socket.

### Waiting for a response: `headerTimeout` and `chunkTimeout`

A request that is never answered, or a response that stops arriving,
doesn't wait forever: Telchar gives each request a limit on waiting for
its response headers, and on silence within the response, as Claude Code
does ([D130](decisions/d130.md)). This holds for every provider but
Claude Agent, where Claude Code applies its own and the two settings are
passed to it (see [Claude Agent](#claude-agent-your-claude-code-login)).

| Where the provider is | First attempt's wait for headers | A re-send's | Silence in the response | Note after |
|---|---|---|---|---|
| The Anthropic API (`api.anthropic.com`) | 3 minutes | 10 minutes | 5 minutes for Claude, 10 for other models | 20 seconds |
| Another hosted provider at its own address | 5 minutes | 10 minutes | 5 minutes for Claude, 10 for other models | 20 seconds |
| A hosted provider through a gateway or another address | 5 minutes | 10 minutes | 5 minutes for Claude, 10 for other models | 45 seconds |
| A local server ([`local`](#using-a-local-server-omlx-lm-studio-llamacpp-ollama), an oMLX cluster) | 10 minutes | none: not sent again | 10 minutes | 45 seconds |

- **A first attempt** waits a second longer per 32KB of request, up to
  the re-send's wait.
- **Silence** is time without an event of the response: text, thinking,
  a tool call's arguments.
  - **Claude models** (a model id with `claude` in it, wherever it's
    served) get Claude Code's 5 minutes: their streams send thinking or
    pings as they go.
  - **Other models** get 10 minutes, as does a model whose family can't
    be told. Reasoning models, such as OpenAI's, DeepSeek's and other
    thinking models, can think for many minutes and send nothing while
    they do, and a response cut off is billed again when it's sent again.
    OpenAI's own SDKs give a whole request 10 minutes by default.
  - **Bytes that carry no event** (keep-alive pings, SSE comments,
    WebSocket ping frames) keep the response going too, but for at most
    5 minutes past the limit: a response of nothing but pings still ends.
- **The note.** Once a request has had nothing back, not even a ping, for
  20 seconds (45 through a gateway or to a local server), Telchar says
  `Waiting for <provider> · nothing for 20s · stops after 10m · check your
  network`. It passes, as Claude Code's banner does: the terminal UI shows
  it on the busy line beside the reply, never as an entry of its own, and
  clears it as soon as anything comes, the request ends or fails, or the
  turn is stopped. `telchar run` prints one line on stderr per request
  that waits (a `notice` with `--format json`), a headless agent one line
  in its log, and the phone and `telchar serve` get one `notice`. For a
  limit under 40 seconds (90 where the note comes at 45) it comes halfway
  there.
- **Sent again once.** A request that got no headers is sent once more,
  waiting the longer limit, and so is a response that went silent before
  any of the answer arrived (thinking alone isn't the answer), within a
  step's usual retries (up to 10, of them 3 after a timeout). A second
  time ends the turn with the error. A local server's requests are never
  sent again.
- **Never run twice.** A response that goes silent after its text or a
  tool call started isn't sent again. What happens to what came is the
  same as for a dropped connection (see
  [A response that breaks part way](#a-response-that-breaks-part-way)):
  once a block of it finished, its finished tool calls run and the turn
  carries on; text that was still arriving with nothing finished is kept,
  and the turn ends with `The response stopped arriving (nothing new for
  5m). The response above may be incomplete.` Send `continue` to go on.
- **Silence after the response finished** isn't an error: the response
  is complete.
- **Stopping.** Esc, Ctrl-C and the phone's stop end the wait at once. A
  computer that sleeps doesn't count the time asleep, so waking it doesn't
  make every waiting request fail at once.
- **Titles and auto mode's check** are never sent again after a timeout
  (the provider may already have run them); the check keeps its own
  30-second limit. Compaction's requests are sent again as a turn's are.

Change the limits on the provider, in milliseconds; `0` means no limit:

```jsonc
{
  "providers": {
    "box": {
      "settings": {
        "baseURL": "http://192.168.1.20:8000/v1",
        "headerTimeout": 1800000,   // wait up to 30 minutes for the first byte
        "chunkTimeout": 0           // and through any silence, however long
      }
    }
  }
}
```

`headerTimeout` is the longest wait for headers: a re-send waits that
long, and a first attempt the lower of it and its own limit (on a local
server, all of it). It also limits a request that isn't streamed (a
native compaction through the provider's compaction endpoint) as a
whole. `chunkTimeout` is the longest silence, for every model.

### A response that breaks part way

A response can break before it finishes: the connection drops, the
stream goes silent past `chunkTimeout`, the provider sends a server error
(overloaded, a 5xx) in it, or an event comes malformed. Telchar then does
what Claude Code does ([#525](https://github.com/reka18/telchar-code/issues/525),
[D130](decisions/d130.md)), on every provider but Claude Agent, where
Claude Code handles it itself:

- **Before any of the response finished** (nothing yet, thinking still
  under way, or the first text or tool call still arriving), the request
  is sent again within the step's usual retries, and what had arrived is
  dropped. A silence is sent again only once, and only before any of the
  answer arrived (above).
- **Once a block of it finished** (text that ended, a tool call the
  provider marked complete, a tool the provider ran, an image), or text or
  a call started after thinking finished, the request is never sent
  again, since that could run the same tool calls twice. What finished is
  kept in the session, and:
  - **Its finished tool calls run,** with their permission prompts, hooks
    and auto mode's check as always, and the turn carries on from their
    results. The error is shown, ending `The response above may be
    incomplete.` A call whose arguments were still arriving never runs,
    even if what came of them reads as complete, and isn't kept: the
    next request has every kept call with its result.
  - **With text and no finished calls,** the turn ends with the error
    where you read it as it streams (the terminal UI, the phone, an
    editor): send `continue` to go on. Where nobody does (`telchar run`,
    a headless agent, an automation's run) and in a subagent, the model is
    asked to continue where it stopped, up to 3 times, before the turn ends
    with the error, though never on the step limit's last step. A subagent
    that still breaks returns what it said, with a note that it was cut
    off and didn't finish.
  - Thinking that was cut off is shown but left out of the session (it
    has no signature to send it back with); thinking that finished stays.
  - A response that keeps breaking ends the turn after 3 in a row: the
    fourth one's calls never run.
- **After the response's stop reason came,** a break changes nothing:
  the response finished, with that reason. A content filter, a length
  stop or a failing finish behaves as when the stream ends properly, and
  usage that hadn't come yet is missing. Data after the stop reason that
  contradicts it (Chat arguments after the finish reason) fails the
  response: its calls never run, and it isn't sent again.

Which calls count as complete depends on the protocol: on Anthropic
Messages and Bedrock Converse a call's block stopped; on OpenAI Responses
(over HTTP or the WebSocket) its output item is done; on Google Gemini a
function call arrives whole. OpenAI Chat Completions marks no call
complete before the response's finish reason, so a Chat response that
breaks earlier keeps no call and is sent again. The stop reason is
Anthropic's `message_delta`, Bedrock's `messageStop`, Gemini's finish
chunk and Chat's finish reason. A failing finish reason, such as Gemini's
`MALFORMED_FUNCTION_CALL` or Bedrock's `malformed_tool_use`, is not a
break: the calls before it never run.

A response cut off this way counts the usage the provider reported before
the break (Anthropic's input tokens, Gemini's running counts), or none;
after a stall, none. The context size is estimated until the next
response reports one.

### Compatibility overrides

Telchar detects what an OpenAI Chat or Anthropic-compatible server needs
from the provider id, its URL and the model id. `compatibility` on a provider
or a model (the model's wins) overrides it, with OpenCode's names:

| Field | Detected | Override |
|---|---|---|
| `maxTokensField` | `max_completion_tokens` on OpenAI and Azure, else `max_tokens` | `"max_tokens"` or `"max_completion_tokens"` |
| `streamUsage` | `true`: sends `stream_options.include_usage` | `false` for servers that reject it |
| `requireReasoning` | `true` on DeepSeek (the `deepseek` provider, its endpoint or a DeepSeek model) and with a `reasoningField`: every assistant message carries the reasoning field, empty when there was none | `true` or `false` |
| `reasoningField` | Reasoning is read from `reasoning_content`, `reasoning` or `reasoning_text` and sent back under the field it came in | A field name, e.g. `"reasoning"`: read first, and every assistant message's reasoning is written there (structured `reasoning_details` from earlier turns are not sent unless the field is `reasoning_details`). `role`, `content`, `refusal` and `tool_calls` are rejected. |
| `requireFinishReason` | `true`: an OpenAI Chat stream that ends without a `finish_reason` was cut short, and the step is retried | `false` for servers that end streams without one; the finish is then inferred |
| `requireAssistantAfterTool` | `true` on Mistral-family models: an assistant turn between tool results and user text | `true` or `false` |
| `requireSignature` | Anthropic Messages: `true`, unsigned reasoning is dropped; `false` on Kimi, Moonshot, MiMo, Qwen and MiniMax servers, which take it with an empty signature | `true` or `false` |

```jsonc
"models": { "my-model": { "compatibility": { "maxTokensField": "max_completion_tokens", "streamUsage": false } } }
```

### Billed cost

When a provider reports what it charged for a response, Telchar uses that
instead of pricing the tokens with `cost`: `usage.cost`
(OpenRouter, LiteLLM, OpenCode Zen and other gateways; Bifrost's
`{"total_cost": …}` object when more than 0) and GitHub Copilot's
`copilot_usage.total_nano_aiu` credits (converted at $0.01 a credit). Steps
without a reported cost are priced from the model's `cost` as before, so the
session cost in the status line and `telchar stats --cost` can mix both.

### Provider options and variants

Reasoning effort and other provider options go in a provider's or a model's
`options`, using OpenCode's provider option names (camelCase or snake_case):
`reasoningEffort`, `reasoningSummary`, `textVerbosity`, `serviceTier`,
`include` (Responses), `thinking` and `effort` (Anthropic), `thinkingConfig`
(Gemini), `reasoning` (OpenRouter) and more. Each protocol sends the ones it
knows and ignores the rest.

OpenAI models known to take a text verbosity (GPT-5, 5.1 to
5.6, mini and nano, and GPT-6, but no `-chat` or `-image` model) get
`textVerbosity: "low"` on OpenAI's Responses API, Azure, Bedrock Mantle
(`openai.` models) and Cloudflare AI Gateway's OpenAI passthrough, for every
request a session makes. A `textVerbosity` set on the provider, the model or
the chosen variant wins; set it to `null` to send none.

Named `variants` bundle options under a name, picked with
`provider/model#name` anywhere a model is chosen: config, `-m`, `/model` in
the UI, or ACP model selection. `/variant` cycles through a model's variants
in the UI, and editors over ACP show them as an Effort option (see
[editors](editors-acp.md)). Common models also have built-in variants, such as
`anthropic/claude-sonnet-4-5#high`, `openai/gpt-5#low` and
`google/gemini-3-pro-preview#high`.

Switching between effort variants (`none`, `minimal`, `low`, `medium`,
`high`, `xhigh`, `max`, or back to the default) of the same model in a
running session stores an effort update in the conversation. Models that
take it in place (Claude Opus 5, Claude 5.1 and later,
GPT-6 and later on Responses) keep the effort the conversation started with
at the top of the request, so its prompt cache survives the switch; other
models get the new effort for the whole request.

```jsonc
"models": { "gpt-5": {
  "options": { "textVerbosity": "low" },
  "variants": { "deep": { "reasoningEffort": "high" }, "fast": { "serviceTier": "priority" } }
} }
```

Reasoning is sent back with what each provider needs to accept it
(Anthropic thinking signatures and redacted thinking, Responses encrypted
reasoning, Gemini thought signatures), so thinking models keep their
reasoning across tool calls. On Responses, replies also keep their message
item ids and phases (`commentary`, `final_answer`) and tool calls their item
ids, which go back with the history. Sessions that
contain signed reasoning or these ids can't be opened by Telchar builds
older than these features.

Telchar's own instructions to the model in the middle of a conversation
(carry on after a compaction, answer in text on the last allowed step, and
[instructions that changed](#when-instructions-change)) are
system updates: native `system` messages on Claude
Opus 4.8, Claude 5 and later on Anthropic Messages, `developer` messages on
Responses, and `<system-update>` text in a user message elsewhere. Set
`"systemUpdates": true` (or `false`) in a model's `options` to override the
Anthropic Messages detection, for example for a gateway's model alias.

### Hosted tools

Some providers run tools themselves: web search, code execution, image
generation. Turn them on with a `hostedTools` list in a provider's or a
model's `options`. Each entry is a short name or the provider's own tool
declaration (camelCase keys are converted):

| Protocol | Short names | Declarations |
|---|---|---|
| OpenAI Responses | `web_search`, `web_search_preview`, `file_search`, `code_interpreter`, `image_generation` | any `{"type": …}`, e.g. `{"type": "image_generation", "quality": "high", "size": "1024x1024"}` |
| Anthropic Messages | `web_search`, `web_fetch`, `code_execution` | `{"type": "web_search_20250305", "name": "web_search", "maxUses": 5}` |
| Gemini | `google_search`, `code_execution`, `url_context` | a tool object, e.g. `{"googleSearch": {}}` |

```jsonc
"models": {
  "gpt-5": { "options": { "hostedTools": ["web_search", { "type": "image_generation", "quality": "high" }] } },
  "claude-sonnet-4-5": { "options": { "hostedTools": ["web_search", "web_fetch"] } }
}
```

Web search is added for you on the first-party Anthropic, OpenAI
Responses and Gemini APIs (`web_search`, or `google_search` on Gemini; see
[web search](#web-search)). A `hostedTools` list you set replaces that
default, so `"hostedTools": []` turns the provider's search off for a
model (the `websearch` tool is offered instead), and a list without a
search, such as `["code_execution"]`, leaves search out of it.

The provider runs these tools; Telchar never does. A hosted call shows up
as a tool row that settles when its result arrives (generated images are
shown like tool images), it does not start another step, and it is not
subject to permissions. Its call and result are stored with the session and
sent back the way the provider that ran it expects: Responses items,
Anthropic `server_tool_use` and result blocks, Gemini `executableCode` and
`codeExecutionResult` parts. After switching models, a Responses model sees
results from other providers as user content (generated images as images),
and other protocols leave them out. A call whose result never came (the
response ended, or failed, before it) is settled as failed for good,
"Provider did not return a tool result", and sent back in the provider's
own failure shape; only a paused Anthropic turn keeps its call open for the
next request. Anthropic's beta headers for
`web_fetch` and `code_execution` are added for you, and naming a
Responses hosted tool in a tool choice (`image_generation`) forces it. OpenAI
Chat has no hosted tools; the option is ignored there. Invalid declarations
(an unknown short name, bad image generation options) fail before the
request is sent. Sessions with hosted calls can't be opened by Telchar
builds older than this feature.

### Prompt caching

Prompt caching is on by default, so a long session pays the
cached-input price for the prefix it has already sent:

- **Anthropic Messages** (Anthropic, and Anthropic-format endpoints such as
  Moonshot, MiniMax, Z.ai and DashScope): `cache_control` breakpoints
  on the last tool definition, the system prompt and the last message, at
  most four per request. The breakpoint on the last message moves forward
  each step, so every tool loop step reads the previous one from the cache.
- **OpenAI Chat gateways that take Anthropic's breakpoints**: OpenRouter for
  `anthropic/...` models (and `qwen/...`, without the tool breakpoint),
  DigitalOcean, and DashScope Qwen models. Any other Chat server gets them
  when the model's options declare `"cacheFormat": "anthropic"` (or
  `"alibaba"`, which leaves tools out).
- **OpenAI Responses**: a `prompt_cache_key` that stays the same for the
  session (its id; a subagent uses its parent's), so requests go to the
  same cache. An id of `ses_` and 64 hex digits loses its
  prefix to fit OpenAI's 64 characters. Every model request also carries
  the session's correlation headers: `x-session-affinity` and
  `X-Session-Id` (the same id), `x-parent-session-id` for a subagent, and
  `x-telchar-session-id`, `x-telchar-session` and `x-telchar-client`.
- **OpenAI Chat**: the same `prompt_cache_key` where the server takes it
  (OpenAI, Azure, OpenRouter, Cerebras, DeepInfra, DigitalOcean, Fireworks,
  Moonshot, Venice). xAI gets it as the `x-grok-conv-id` header instead.
  Option `"setCacheKey": true` sends it to any other Chat server, and
  `"setCacheKey": false` stops it on Responses servers that reject it.
- **Gemini** caches repeated prefixes on its own; an explicit cache goes in
  the `cachedContent` option.

The `cache` setting on a provider or a model changes this (a model's wins):

```jsonc
"providers": {
  "anthropic": {
    "cache": { "ttl": "1h" },            // longer-lived cache entries
    "models": { "claude-haiku-4-5": { "cache": false } }   // no caching for this model
  },
  "local": { "cache": false }            // a server that rejects cache fields
}
```

| Value | Meaning |
|---|---|
| `true`, `"auto"` | The default placement above. |
| `false`, `"none"` | No breakpoints, no `prompt_cache_key`, no lifetime. |
| `{"ttl": "1h"}` | The default placement with this cache lifetime: `5m` or `1h` on Anthropic's breakpoints; on OpenAI `24h` is sent as `prompt_cache_retention` and anything else as `prompt_cache_options.ttl`. |
| `{"warming": true}` | Also keep this model's cache warm (or `false` to not); see [Prompt-cache warming](#prompt-cache-warming). |
| `{"tools": true, "system": true, "messages": 2}` | Exactly these breakpoints: the last tool, the system prompt, and the last 2 messages (`messages` also takes `{"tail": n}`, `"latest-user-message"` or `"latest-assistant"`). |

Variants can't change caching: the cache belongs to the model. Cache reads
and writes are counted separately in usage, and `cost.cache_read` and
`cost.cache_write` price them (writes cost more than plain input on
Anthropic, reads much less).

### Saved keys

`telchar auth login <provider>` reads a key from the terminal without
echoing it, or from stdin, and saves it in the data folder's `auth.json`,
which only you can read. `telchar auth list` shows where each provider's key
comes from, and `telchar auth logout <provider>` removes a saved key.
Some providers sign in differently: `telchar auth login github-copilot`
(GitHub's device flow), `telchar auth login amazon-bedrock --profile <name>`
and `telchar auth login google-vertex --project <id>` save a login instead
of a key; `auth logout` removes those too. Some key logins ask for more than the key (the
account and gateway ids of [Cloudflare](#cloudflare-ai-gateway-and-workers-ai)):
they are asked in the terminal after the key, or given with
`--field KEY=VALUE`, and saved with it. `telchar auth login azure --cli`
saves an [Azure CLI](#azure-openai) login. `--oauth` logs in through a
provider's browser OAuth instead of a key ([Poe](#poe),
[DigitalOcean](#digitalocean), [GitLab](#gitlab-sign-in),
[Snowflake Cortex](#snowflake-cortex), [Sign in with ChatGPT](#sign-in-with-chatgpt)
for `openai`, and [xAI](#xai-supergrok-login)'s device flow).

A provider can have several saved credentials, one of them active: the
active one is the provider's entry in `auth.json`, and the others are kept
beside it under `$credentials`, each with an id, a label and the order they
were saved in. A new login (such as an [xAI](#xai-supergrok-login) one)
becomes active and keeps the one it replaced; removing the active one makes
the newest remaining one active. Plugins and embedders manage them with
`telchar_core::providers::credentials` (`list_in`, `create_in`,
`activate_in`, `update_in`, `remove_in`). OAuth logins are refreshed when
they are within five minutes of expiry, once for every request that needs
it: a refresh another process already made, or a login replaced meanwhile,
is kept rather than overwritten. Credentials are never logged, and a
login's tokens go only to the service that issued it and the API it is
for.

## Session titles

A new session gets a short title, written by a model from your first
message. The model is, in order:

1. `agents.title.model` (the hidden `title` agent; `title` is never
   an agent you can pick),
2. `small_model`,
3. the session's own model.

```jsonc
{
  "small_model": "anthropic/claude-haiku-4-5",
  // or turn titles off:
  "title": false                        // also "agents": {"title": {"disable": true}}
}
```

The title request offers no tools and leaves the model's reasoning options
out (a `#variant` in the title model keeps that variant's). Its reply is
capped at 256 tokens, or 64 on a local server, where it also asks for no
thinking and waits for the turn: see
[Using a local server](#using-a-local-server-omlx-lm-studio-llamacpp-ollama).
When the request fails, or titles are off, the first line of the message
names the session.

## Instructions

Instruction files are added to the system prompt. They load in this order,
each file once:

1. the global `~/.config/telchar/AGENTS.md`, else `~/.claude/CLAUDE.md`
2. `AGENTS.md` in each folder from the working directory up, nearest first,
   with `CLAUDE.md` as the fallback in each folder. The walk stops at your
   home folder when the working directory is inside it, else at the project
   root.
3. each entry of `instructions`, in order: a path or glob, with `~/` for
   your home folder. A relative entry is looked for in every folder from the
   working directory up to the project root.

```jsonc
{ "instructions": ["docs/STYLE.md", "~/notes/rust-conventions.md", "packages/*/CONVENTIONS.md"] }
```

Folders below the working directory can have their own `AGENTS.md` (or
`CLAUDE.md`). When the agent reads a file or lists a folder inside the
project, the `AGENTS.md` files of the folders from there up to the working
directory are given to it after the read, nearest first.
Each is given once while it is in the conversation: one dropped by
compaction or undo comes again with the next read under it.

Set `$TELCHAR_DISABLE_CLAUDE_CODE` to stop reading `CLAUDE.md` files and
`.claude/` folders for instructions, skills and commands.
`telchar debug prompt` prints the full system prompt the build agent (or
the one named with `--agent`) would get in the current folder.

### When instructions change

The system prompt is built from instruction sources: the [Code
Mode](mcp.md#code-mode) catalog, MCP server instructions,
[references](#references), [skills](skills-and-commands.md#skills), the
instruction files above, then today's date and the environment. They are
read again before each model request.

The first request of a session records what they said, and the system prompt
is rendered from that baseline. When something changes later (you edit
`AGENTS.md`, a skill or an MCP tool appears, the date rolls over), the change
is recorded in the session and the model sees a short update at that point in
the conversation, as a system update (see [Providers and models](#providers-and-models)): a diff of an
edited file when that is shorter than the new text, the skills or tools that
came or went. The system prompt stays the same, so the provider's prompt
cache keeps working.

A change to instruction files or skills that shows up after the agent ran a
tool that can write files (anything but read, glob, grep, web fetch and
search, todos, skills and questions), or while its background jobs run, may
be the agent's own doing, or text it was steered into writing. Telchar
does not give that change system authority: the model gets it as a
user-role note marked as untrusted project content. Changes you make between
turns arrive as system updates as before.

- A file that cannot be read for now keeps the last value it was read with.
  On a session's first request it stops the request with an error instead,
  so the session never starts from instructions it could not read.
- [Compaction](#compaction) starts a new baseline from the newest values,
  and the updates before it are folded into the system prompt.
- [Undo](sessions.md#undo-and-redo) that removes an update starts a fresh
  baseline at the next request, from what the sources say then.
- A forked session starts from its source's newest values.
- Sessions recorded before Telchar tracked instructions start a baseline
  the next time they run.

## References

References name other folders the agent may consult: documentation, a
library's source, a sibling repository. Each is a local path or a Git
repository:

```jsonc
"references": {
  "docs": "../product-docs",
  "sdk": "owner/repo",
  "api": { "repository": "gitlab.com/team/api", "branch": "v2", "description": "Use for the API server's code" },
  "notes": { "path": "~/notes", "description": "Use for my notes on this project" }
}
```

- A string that starts with `.`, `/` or `~` is a local path; any other
  string is a repository. A relative path is relative to the project root,
  and `~/` is your home folder.
- A repository is GitHub `owner/repo` (or `github:owner/repo`), `host/path`
  (`gitlab.com/group/repo`), scp-style `git@host:path`, or an `https://` or
  `ssh://` URL. Local `file://` repositories are not supported; name the
  folder as a path instead. `branch` tracks that branch instead of the
  remote's default one.
- Names may not contain `/`, `,`, `` ` `` or whitespace; an invalid entry is
  skipped.
- References **with a `description`** are listed to the model, with their
  folder and description, so it knows when to look there. The others are
  still configured but not mentioned. `hidden` is accepted for OpenCode
  configs; Telchar does not use it.

Telchar keeps a checkout of each repository under the data folder, in
`repos/<host>/<path>` (`repos/<host>/<path>@<branch>` for a branch), and the
reference's folder is that checkout. When a session starts, a background
`git clone` (shallow) fetches a checkout that is missing; one that exists is
refreshed with `git fetch` and a hard reset to the tracked branch at most once
a day, failed attempts included. Only `git` reaches the network, each command
for at most two minutes and without prompting for credentials, so private
repositories need credentials `git` finds on its own (an SSH agent or a
credential helper). A checkout whose remote no longer matches is cloned
again. `$TELCHAR_REPO_CLONE_GITHUB_BASE_URL` replaces `https://github.com/`
for GitHub repositories (a mirror, say).

Reading files in a reference outside the project asks for
[`external_directory`](permissions.md) like any other outside folder.

## Media limits

Images are fitted to these limits before they reach the model:

```jsonc
"media": { "image": { "auto_resize": true, "max_width": 2000, "max_height": 2000, "max_base64_bytes": 5242880 } }
```

With `auto_resize: false`, an image that is too large is dropped with a note
to the model instead of scaled down. See [images and
PDFs](tools.md#images-and-pdfs) for the rest of the media behaviour.
xAI decodes only PNG, JPEG and WebP images, so on an `xai` model (or one at
`api.x.ai`) any other image type is replaced by a note telling the model it
could not see it, as media the model cannot take at all is.

Media in a session (attachments, images a tool read, generated images and
videos) is kept once in the session database's blob store, outside the
session's records: the records name each item by the SHA-256 of its bytes,
the same bytes are stored once however often they recur (forks share them),
and an item is deleted when the last session or turn naming it goes. One
item is at most 20 MiB. `"media": {"blob": false}` keeps new media inline in
the records instead. Sessions from before the blob store keep reading as
they are; `telchar session migrate-media` moves their media over.

## Compaction

When a conversation nears the model's context window (`limit.context`), older
history is replaced by a structured summary, and the newest exchanges are kept
verbatim, so long sessions keep going. By default compaction starts when less
than 15% of the window (and at least 16,000 tokens) is left, and about 15,000
tokens of the newest turns are kept beside the summary.

```jsonc
{ "compaction": { "auto": true, "background": true, "buffer": "20%", "keep": { "tokens": 15000 } } }
```

| Field | Default | Meaning |
|---|---|---|
| `auto` | `true` | `false` leaves compaction to `/compact`, even when the provider rejects a prompt as too long. |
| `buffer` | 15% (min 16,000) | Room kept free below the window: a number of tokens, or a share such as `"20%"`. |
| `keep.tokens` | `15000` | Tokens of recent history kept verbatim. |
| `background` | `true` | Write the summary in the background as the session nears automatic compaction, so compaction swaps it in instead of waiting for one. A summary that is never used still costs tokens. Needs `auto`. On a [local server](#using-a-local-server-omlx-lm-studio-llamacpp-ollama) it is written only while the session is idle. |

On Claude Code's own tools these settings don't apply: Claude Code
compacts its own context, and `/compact` is its own
([D119](decisions/d119.md), see [Claude Agent](#claude-agent-your-claude-code-login)).

The prompt size is the provider's token count for the latest response, plus
an estimate (four characters per token) of what came after it; before the
first response, everything is estimated.

The summary request reuses the session's prompt cache; see [long
sessions](sessions.md#long-sessions-compaction). Its output limit is the
model's `limit.output`, lowered to the room the request leaves in the window.

### Native compaction

OpenAI's Responses API can compact a conversation itself, into an
encrypted checkpoint that only that model reads. Turn it on per model (or
provider) instead of summaries:

```jsonc
"providers": { "openai": { "models": { "gpt-5.4": { "compaction": { "type": "native" } } } } }
```

Telchar then sends the conversation, as a step would, with a compaction
trigger, and keeps the newest of your own messages (within `keep.tokens`)
followed by the provider's checkpoint. When the session's steps go over the
[Responses WebSocket](#responses-over-websocket), so does the trigger: it
continues the latest response, sending only the trigger, and the next step
then goes in full since the checkpoint starts a new window; if the socket
can't carry it, the whole conversation goes over HTTP. A reply with
anything but one checkpoint fails the compaction without a retry.
`"mechanism": "endpoint"` uses
`/responses/compact` instead, which returns the whole replacement window
(Azure supports only this one); by default the trigger is used where it is
available. Compaction otherwise works as usual (`/compact`, `auto`, an
overflow), but there are no background summaries. On a route that cannot
compact natively, compaction fails without calling the model. A session
continued with another model replays from the latest summary before the
checkpoint (or from the start), with the messages it stood for.

Without `limit.context`, Telchar cannot tell when the window is nearly
full. Compaction then happens only when you run `/compact`, or when the
provider rejects a prompt as too long (unless `auto` is `false`).

## Prompt-cache warming

A provider's prompt cache lasts a few minutes after the request that last
used it (five on most, or the model's `cache.ttl`). Leave a session idle
longer, and the next prompt pays to write the whole conversation again.
Warming sends a small keep-alive request before the cache expires: the
session's latest request again, with a prompt asking for a one-word reply.
It is off by default.

```jsonc
{ "warming": true }
{ "warming": { "interval": "2 minutes", "duration": "1 hour", "prompt": "Reply with exactly: OK" } }
```

| Field | Default | Meaning |
|---|---|---|
| `interval` | `"auto"` | Idle time between keep-alive requests. `"auto"` is 90% of the model's `cache.ttl`, or 4 minutes without one. |
| `duration` | `"30 minutes"` | How long after the latest real request to keep warming. |
| `prompt` | a keep-alive prompt | What the keep-alive request asks. |

A provider's or model's `cache.warming` (`true`, `false`, or the same
object without `prompt`) overrides the top-level setting:
`"cache": {"ttl": "5m", "warming": true}`. With `"auto"`, a cache that
outlives `duration` (`"1h"` against the 30-minute default) is not warmed.
Keep-alive requests wait while a request or compaction runs, stop when one
rebuilt the cache instead of reading it (until the next real request), and
end when the session is closed. Subagents are not warmed. Their tokens count
in the session's usage.

## Tool output

```jsonc
{ "tool_output": { "max_lines": 2000, "max_bytes": 51200 } }
```

Output longer than this is truncated before the model sees it. The full output
is saved under the data folder's `tool-output/`, and the model is told where,
so it can read the rest when it needs to.

## Web search

Web search works with no setup, no key and no account
([D86](../DECISIONLOG.md#d86)). Which search the model gets:

- **The provider's own search**, when the model runs on a provider's
  first-party API that has one: Anthropic's Messages API and OpenAI's
  Responses API get `web_search`, the Gemini API `google_search`, sent as a
  [hosted tool](#hosted-tools). This is judged by the provider's protocol
  and base URL (`api.anthropic.com`, `api.openai.com`,
  `generativelanguage.googleapis.com`); gateways, proxies, other base URLs,
  local servers and OpenAI Chat don't get it, as they may reject it. The
  provider bills each search on top of tokens, and the results it reads
  count as input tokens. At the time of writing (December 2026): Anthropic
  $10 per 1,000 searches; OpenAI $10 per 1,000 calls; Gemini 3 and newer
  $14 per 1,000 after 5,000 free a month (older Gemini models $35 per
  1,000 grounded prompts). When the provider refuses the search tool (an
  Anthropic organization whose admin turned web search off, or a model
  that doesn't take it), Telchar sends the request once more without it
  and that model uses the `websearch` tool for the rest of the session,
  saying so in one line ("Web search isn't available for this model at
  …; using the built-in search."). Nothing is saved. A `hostedTools` list
  of your own is never retried: its error is shown as it is.
- **Otherwise, the `websearch` tool**, which tries these in turn until one
  gives results:
  1. your [SearXNG](https://docs.searxng.org/) instance, when `url` is set;
  2. [Exa](https://exa.ai) and then [Parallel](https://parallel.ai), hosted
     search APIs reached over MCP without an account (as OpenCode does). An
     optional `EXA_API_KEY` or `PARALLEL_API_KEY` in the environment is
     sent along;
  3. DuckDuckGo's results page, then its Lite page;
  4. Wikipedia's search API.

  A rate limit, a used-up quota, a CAPTCHA page or a page that no longer
  looks like results moves on to the next, and a service that was rate
  limited is skipped for 15 minutes (remembered until Telchar exits). A key
  of yours that a service refuses is reported, not skipped silently. The
  result says which service answered, and when none does, the error names
  each one tried.

The model never gets both: when the provider's search is on, the
`websearch` tool isn't offered.

Queries go from your machine straight to the provider or the search
service, as `webfetch`'s requests do: there is no Telchar server in
between. The requests carry `webfetch`'s User-Agent, which names Telchar
and nothing about you, and follow its rules (no automatic redirects, each
hop checked against your `webfetch` deny rules, bounded replies and
timeouts).

### Choosing the search: `/web-search`

`/web-search` in the terminal UI picks the search, or sets it by name
(`/web-search duckduckgo`). The choice applies from the next request, in
every session of this Telchar, and is saved as `websearch.mode` in your
global `telchar.json` (comments and the rest of the file are kept):

| Choice | Search |
|---|---|
| `provider` | The default: the provider's own search where the model has it, else the `websearch` tool with every service above in turn. |
| `auto` | The `websearch` tool with every service above in turn, never the provider's search. |
| `exa`, `parallel`, `duckduckgo`, `wikipedia` | That service only, with no fallback (`duckduckgo` tries its Lite page too). |
| `searxng` | Your SearXNG only; needs `url`. |
| `off` | No web search: neither the provider's nor the tool. |

Any choice but `provider` adds no hosted search and offers the `websearch`
tool instead. A `hostedTools` list you set yourself always wins (see
[hosted tools](#hosted-tools)): it's sent as written, whatever the choice,
and with `provider` a search in it counts as the provider's search, so the
tool isn't offered beside it. A project's `websearch.mode` overrides the
saved choice when a session starts there; `/web-search` overrides both until
Telchar exits.

### Settings

```jsonc
{ "websearch": { "mode": "auto", "url": "http://localhost:8888", "results": 8, "engines": "duckduckgo,wikipedia" } }
```

- `mode`: one of the choices above (default `provider`).
- `false` (`"websearch": false`), or `"enabled": false`, turns web search
  off, like `"mode": "off"`; a `mode` set beside `enabled` wins.
- `url`: your SearXNG. Turn on its JSON format in its `settings.yml`
  (`search: formats: [html, json]`).
- `results` (default 8) caps the results returned to the model, and
  `engines` (comma-separated) overrides SearXNG's default engines.
- `maxPerTurn` (default 5): the most web searches a turn runs, `0` for
  no limit. See [the search budget](#the-search-budget).

### The search budget

A turn runs at most `maxPerTurn` web searches (5 by default), from your
message until the model answers ([D89](../DECISIONLOG.md#d89)). The
provider's searches and the `websearch` tool's count together, including
searches from Code Mode's `execute` and from subagents started in the
turn. Once they're used up, the model is told to answer with what it
found and to say that you can ask it to search further; any more searches
in that turn are refused, and the provider's search is left out of the
turn's remaining requests. Your next message gets a fresh budget, so
"search more" is all a deeper search takes.

On the Anthropic API the search's `max_uses` is set to the budget (a
smaller `max_uses` of your own is kept), so one response can't run more
than the budget, though it can run past what's left of it. OpenAI's and
Gemini's searches are counted when each response ends. `webfetch` isn't
counted.

## The terminal UI: `tui`

The UI's own settings sit under `tui`, in the shape of OpenCode's TUI
config, and merge across files like the rest (a project can set its own
theme):

```jsonc
{
  "tui": {
    "theme": { "name": "tokyonight", "mode": "system" },
    "keybinds": { "leader": "ctrl+o", "session.list": "ctrl+l", "help.show": "f1" },
    "leader": { "timeout": 1500 },
    "cursor": { "style": "line", "blinking": false },
    "animations": true,
    "mouse": true,
    "hover": true,
    "colors": "truecolor",
    "session": { "thinking": "show", "markdown": "rendered", "verbosity": "medium", "grouping": "auto" },
    "diffs": { "source": "working", "view": "auto", "tree": true, "single": false, "fullscreen": false }
  }
}
```

| Key | Default | What it does |
|---|---|---|
| `theme.name` | `opencode` | The theme. See [themes](interactive-ui.md#themes). |
| `theme.mode` | `system` | `system` follows the terminal's background; `dark` or `light` pins one. |
| `keybinds` | built in | Key bindings by command id. See [key bindings](interactive-ui.md#key-bindings). |
| `leader.timeout` | `2000` | Milliseconds the leader key (and any key sequence) waits for its next key. |
| `cursor.style` | `block` | `block`, `underline`, `line`, or `default` to keep the terminal's. |
| `cursor.blinking` | `true` | Whether the cursor blinks. |
| `session.thinking` | `hide` | `show` shows reasoning from the start (`/thinking` toggles it). |
| `session.markdown` | `rendered` | Reasoning as rendered Markdown, or `source` for its highlighted Markdown text. |
| `session.verbosity` | `low` | How much tool activity the transcript shows: `low` draws each run of tool calls as one [tool group](interactive-ui.md#tool-groups) line, `medium` shows calls on their own rows with reads and searches grouped, `high` also opens those groups. See [verbosity](interactive-ui.md#verbosity). |
| `animations` | `true` | `false` keeps every [tool group glyph](interactive-ui.md#glyphs) on its first frame, for less motion. The input box's busy ember is not affected. |
| `mouse` | `true` | Mouse reporting: the wheel scrolls what is under the pointer. Shift-drag (Option-drag in iTerm2) still selects natively; `false` never turns reporting on, so the terminal keeps the mouse. `/mouse` turns it off or on for one run. See [the mouse](interactive-ui.md#the-mouse). |
| `hover` | `true` | With `mouse` on, also report every move of the pointer (`?1003`). `false` asks only for presses, drags and the wheel, which helps over slow SSH links. |
| `colors` | `truecolor` | `truecolor` sends 24-bit colors; `256` sends the nearest of the 256 xterm colors, for a terminal that can't show 24-bit color. Nothing is guessed from the environment. See [GNU screen and tmux](#gnu-screen-and-tmux). |
| `prompt.paste` | `compact` | `full` pastes long text in whole rather than as a `[Pasted ~N lines]` chip. |
| `session.tps` | `true` | Show a turn's throughput (output tokens a second) in its footer. |
| `session.new_location` | `launch` | Where `/new` starts a session after the [open menu](interactive-ui.md#projects-worktrees-and-other-folders) moved the UI to another folder: `launch`, the folder Telchar was started in, or `inherit`, the folder it is in now. |
| `debug.turn_tokens` | `false` | `true` (or OpenCode's `"verbose"`) adds a token usage row after each turn, with likely cache busts flagged. |
| `session.grouping` | `auto` | `none` draws reads and searches one by one rather than as one `Explored` row. |
| `diffs.source` | `branch` | What the [diff viewer](interactive-ui.md#the-diff-viewer-and-review-panel) opens on: `branch` (the branch's commits and local changes against its base), `committed`, `working` (uncommitted changes) or `turn` (the session's last turn). |
| `diffs.view` | `auto` | `split` or `unified` patches; `auto` splits when the pane is 100 columns wide. |
| `diffs.tree` | `true` | Show the file tree beside the patches (full screen, at 88 columns or more). |
| `diffs.single` | `false` | Show one file at a time. |
| `diffs.fullscreen` | `false` | Open the viewer full screen rather than docked beside the session. |

Copying on a mouse selection (`terminal.copy`) has no counterpart yet:
selecting and copying with the mouse is the terminal's own, with
Shift-drag while Telchar has the mouse (see
[the mouse](interactive-ui.md#the-mouse)).

### GNU screen and tmux

Telchar draws with 24-bit colors everywhere, and never guesses from your
environment whether the terminal can show them. GNU screen drops them
unless its `truecolor` setting is on (it's off by default), and tmux turns
them into 256 colors unless its terminal has the `RGB` feature. For full
color, run once:

```sh
echo 'truecolor on' >> ~/.screenrc                             # screen
echo "set -as terminal-features ',*:RGB'" >> ~/.tmux.conf      # tmux
```

The screen setting applies to screens started after that (Ctrl-A then
`:truecolor on` turns it on in a running one), and the tmux setting after
`tmux source-file ~/.tmux.conf` or in a new tmux server. install.sh,
`telchar upgrade` and Homebrew print these lines after their banner, the
same for everyone. Telchar never edits these files itself.

For a terminal that can't show 24-bit color, set `"colors": "256"`: each
color goes out as the nearest of the 256 xterm colors (from the color cube
and the gray ramp, never the 16 your terminal theme sets).

Inside screen (`STY` set, or `TERM` starting with `screen` while `TMUX` is
unset) the idle title's hammer is drawn without its U+FE0E selector, which
screen miscounts. That changes nothing else.

### Session tabs: `tui.tabs`

The [session tabs](interactive-ui.md#session-tabs). The keys are those of
OpenCode's `tabs` settings, so a `tabs` block written for OpenCode works as
is in `telchar.json`:

```jsonc
{ "tui": { "tabs": { "mode": "on", "scope": "global", "layout": "vertical", "indicators": "numbers" } } }
```

| Key | Default | What it does |
|---|---|---|
| `mode` | `auto` | `on`, `off`, or `auto`: on unless the UI runs inside the herdr multiplexer (`HERDR_ENV=1`), which has tabs of its own. OpenCode's older `enabled: true/false` stands for `on`/`off` when `mode` is unset. |
| `scope` | `cwd` | `cwd` keeps a set of open tabs per folder; `global` shares one. |
| `layout` | `horizontal` | `horizontal`, a strip along the top, or `vertical`, a column on the left where the terminal is wide enough. |
| `indicators` | `status` | `status` shows each tab's state before its title; `numbers` always shows its number. |

The open tabs are kept in `~/.local/share/telchar/tui-tabs.json`, in
OpenCode's shape (each tab's `sessionID` and `title`, plus when it was last
shown).

### Notifications and sounds: `tui.attention`

How the UI [tells you a session needs
you](interactive-ui.md#the-terminal-title-notifications-and-exit);
both are off by default:

```jsonc
{ "tui": { "attention": { "notifications": true, "sound": true, "sounds": { "done": "~/sounds/done.wav" } } } }
```

| Key | Default | What it does |
|---|---|---|
| `notifications` | `false` | Show a system notification (through the terminal) while it is out of focus. |
| `sound` | `false` | Play a sound: the terminal's bell, or the file `sounds` names. |
| `volume` | `0.4` | From 0 to 1, for sound files (`0` is silent). |
| `sounds` | `{}` | Sound files by event: `default`, `question`, `permission`, `error`, `done`, `subagent_done`, played with `afplay` on macOS and `paplay` elsewhere (for at most ten seconds). Telchar ships no sounds of its own. |

`terminal.title` (default `true`) keeps the terminal window's title on the
session's.

OpenCode's first TUI format (its `tui.json`) works here too and is read as
the current one: `"theme": "name"`, `leader_timeout`, and keybind names
like `session_list`. A name set both ways takes the command id's value.
Its settings for features Telchar doesn't have (`scroll`,
`attention.sound_pack`, `mini`, …) are ignored. A value that does not fit,
an unknown command or key, and two configured bindings that clash are
reported when the UI opens; the default is used instead.

The theme picked with `/themes` is remembered (in
`~/.local/share/telchar/tui-state.json`) and wins over `theme.name`
until `theme.name` itself changes. So are the diff viewer's layout choices
(`tui-diff.json` beside it), until `diffs` changes: the UI never writes the
config.

## File watching

Telchar watches files only where something uses the
changes:

- **Language servers** (when [`lsp`](language-servers-and-formatters.md#language-servers)
  is on): once a server is running, the project is watched so that files
  changed outside the agent (by you, a `git checkout`, a build) reach it.
- **The local server** (`telchar serve`): the project's branch metadata
  (`.git/HEAD`, or `.hg/branch`) and the files a client asked to watch, sent
  as `filesystem.changed` events. See [file watching](local-server.md#file-watching).

Nothing is watched at startup, and a process with nothing to watch holds no
watch and no thread. The platform's own notifications are used: FSEvents on
macOS and ReadDirectoryChangesW on Windows (one watch for the whole project),
inotify on Linux (one watch per directory, at most half of
`fs.inotify.max_user_watches`, so other tools keep room; past that, deeper
directories go unwatched). A watched project leaves out `node_modules`,
`.git`, `.venv`, `venv` and `__pycache__` anywhere, what the project's
`.gitignore` ignores, and `watcher.ignore`:

```jsonc
{ "watcher": { "ignore": ["dist", "**/*.generated.ts"] } }
```

An entry without wildcards is a path from the project root (`dist` is the
top-level `dist`). Naming `.git` (or `.hg`) also stops the branch watch.
`TELCHAR_DISABLE_FILEWATCHER=1` turns file watching off.

Idle cost is negligible: on a 100,000-file tree, see
[PERFORMANCE.md](../PERFORMANCE.md#file-watching).

## Environment variables

| Variable | Effect |
|---|---|
| `TELCHAR_CONFIG` | An extra config file, loaded after the global one and the per-repo files. |
| `TELCHAR_CONFIG_CONTENT` | Inline JSON config, loaded last. |
| `TELCHAR_CONFIG_DIR` | The global config folder (default `$XDG_CONFIG_HOME/telchar`, else `~/.config/telchar`). |
| `TELCHAR_DISABLE_PROJECT_CONFIG` | Don't read what still comes from the repository: its `AGENTS.md`/`CLAUDE.md` files (including the nested ones a read would bring in), its skills and its commands. [Per-repo files](#per-repo-config) in the global folder still load. (A repository's `telchar.json[c]` and `.telchar/` config are never read either way.) |
| `TELCHAR_DISABLE_GLOBAL_CONFIG` | Ignore the global config folder (with its per-repo files) and the home folder's `.claude` and `.agents`, however they are reached ([files and precedence](#files-and-precedence)). |
| `TELCHAR_DISABLE_CLAUDE_CODE` | Don't read `CLAUDE.md` or `.claude/` skills and commands. |
| `TELCHAR_DISABLE_CLAUDE_CODE_SKILLS` | Don't read `.claude/skills` only. |
| `TELCHAR_DB` | The session database (default `<data>/telchar.db`). |
| `TELCHAR_ANY_FOLDER` | `1` is `--any-folder`: start outside a repository, even in the home folder or `/`, without asking. |
| `TELCHAR_BUS` | `0` keeps this process off the [local bus](bus.md). A headless agent (`--headless`) stays on it. |
| `TELCHAR_BUS_DIR` | The local bus's folder (an absolute path), instead of `telchar-bus-<uid>` in the runtime folder. |
| `TELCHAR_BUS_IDLE_MS` | How long an idle bus broker waits before it exits (default 60000). |
| `TELCHAR_RELAY_HOME` | The home folder Telchar takes as your own (in the sign-in advice a run in another `HOME` prints), instead of the one in the user database. |
| `TELCHAR_REPO_CLONE_GITHUB_BASE_URL` | Clone GitHub [references](#references) from this base URL instead of `https://github.com/`. |
| `XDG_DATA_HOME` | The data folder is `$XDG_DATA_HOME/telchar`, else `~/.local/share/telchar`. |
| `XDG_CACHE_HOME` | The cache folder (the models.dev catalog) is `$XDG_CACHE_HOME/telchar`, else `~/.cache/telchar`. |
| `TELCHAR_MODELS_FETCH` | `1`: fetch the [model catalog](#the-model-catalog-modelsdev) in the background (off by default). |
| `TELCHAR_MODELS_URL` | Where the model catalog is fetched from (default `https://models.dev`); turns fetching on. |
| `TELCHAR_RELEASES_URL` | Where [`telchar upgrade`](cli.md#telchar-upgrade) and the update check look for releases (default `https://github.com/reka18/telchar-code/releases`). |
| `TELCHAR_DISABLE_AUTOUPDATE` | `1` or `true` turns the [update check](cli.md#update-checks) off whatever the config says. |
| `TELCHAR_MODELS_PATH` | A catalog file read instead of the cached one. |
| `TELCHAR_DISABLE_MODELS_FETCH` | `1` or `true`: never fetch the catalog, not even with `models --refresh`. |
| `TELCHAR_SERVER_TOKEN` | The bearer token for [`telchar serve`](local-server.md). |
| `TELCHAR_CLAUDE_PATH` | The `claude` the [Claude Agent](#claude-agent-your-claude-code-login) provider runs, instead of `claude` on `PATH`. |
| `TELCHAR_SHELL_DAEMON` | `0`: [`telchar serve`](local-server.md#the-shell-daemon) runs commands and terminals itself instead of in its shell daemon. |
| `TELCHAR_SHELLD_HANDOFF` | The shell daemon handoff a server inherits from the one before it ([restarting](local-server.md#restarting-without-stopping-commands)); taken out of the environment at startup. |
| `TELCHAR_SHELLD_SOCKET_DIR` | Where the shell daemon's socket directory goes instead of your runtime directory (`$XDG_RUNTIME_DIR`, or the per-user temporary directory on macOS) or `/tmp` (absolute, no `..`). |
| `XDG_STATE_HOME` | The shell daemon's runtime directories are under `$XDG_STATE_HOME/telchar/shelld`, else `~/.local/state/telchar/shelld`. |
| `TELCHAR_DISABLE_FILEWATCHER` | `1` or `true`: watch no files ([file watching](#file-watching)). |

Telchar sets `TELCHAR_SESSION_ID` for commands the `shell` tool runs, and
`TELCHAR_WORKTREE_BASE` and `TELCHAR_WORKTREE_PATH` for a worktree's
`start` command.

### What commands see of your environment

The programs Telchar starts for the model and the project — `shell` tool
commands (local or in the shell daemon), background jobs, `!cmd` at the
prompt, `` !`cmd` `` in command templates, MCP stdio servers, language
servers, formatters and a worktree's `start` command — get your environment
**without its credentials**. Removed:

- the key variables of every built-in provider and of the bundled model
  catalog (`OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `GEMINI_API_KEY`,
  `OPENROUTER_API_KEY`, `AWS_BEARER_TOKEN_BEDROCK`, ...);
- the variables a configured provider's `env` lists, and every `{env:NAME}`
  a config file uses for a credential (under `providers`, an MCP server's
  `headers`, `oauth` or `environment`, or any key named like `apiKey`,
  `token`, `secret`, `password`, `authorization` or `headers`);
- any name ending in `_API_KEY`, `_APIKEY`, `_KEY`, `_TOKEN`, `_PASSWD`,
  `_PWD` or `_PAT`, or containing `SECRET`, `PASSWORD` or `_TOKEN_`, and
  well-known ones such as `GITHUB_TOKEN`, `GH_TOKEN`, `NPM_TOKEN`,
  `HF_TOKEN`, `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`,
  `AWS_SESSION_TOKEN`, `PGPASSWORD`, `MYSQL_PWD`;
- Telchar's own secrets, such as `TELCHAR_SERVER_TOKEN` (never passed);
- anything `shell.env.remove` lists (any config file may add to it).

Kept, whatever the patterns say: `PATH`, `HOME`, `USER`, `LOGNAME`, `SHELL`,
`TERM`, `TMPDIR`, `TZ`, `LANG`, `LC_*`, `XDG_*`, `SSH_AUTH_SOCK`, the proxy
variables (`HTTP_PROXY`, `HTTPS_PROXY`, `NO_PROXY`, `ALL_PROXY`, lowercase
too), toolchain homes (`CARGO_HOME`, `RUSTUP_HOME`, `GOPATH`, `GOROOT`,
`JAVA_HOME`, ...), certificate paths and `GOOGLE_APPLICATION_CREDENTIALS`
(a path; the file stays readable). An MCP server's or formatter's or
language server's own configured `environment` reaches it exactly as
written. Terminals you open yourself keep your whole environment.

To pass a variable through on purpose, list it in the **global** config
file (a per-repo file, `$TELCHAR_CONFIG` or
`$TELCHAR_CONFIG_CONTENT` cannot: their `shell.env.pass` is ignored):

```json
{
  "shell": {
    "path": "/bin/zsh",
    "env": { "pass": ["GITHUB_TOKEN"], "remove": ["SSH_AUTH_SOCK"] }
  }
}
```

`shell` can still be a plain path; `"path"` is the same setting.

### Telchar's own git

Telchar runs git itself for worktrees, `/review`, the diff viewer's
branch and working-copy views, project ids and the reference cache (undo
runs none, [D111](decisions/d111.md)). A repository's own config
and hooks never run a program there. Hooks are off for Telchar's own git
calls: hook scripts, and hooks defined in config (`hook.*`), including those
in your own global config. `core.fsmonitor`, pagers, external diff and
textconv are off too, and every setting in the repository's own config that
names a program (`filter.*`, `diff.*.textconv`, `merge.*.driver`,
`credential.helper`, `core.sshCommand`, `core.askPass`, `gpg.program`, ...)
is replaced by your global, system or git installation's own value for it
(such as the `osxkeychain` credential helper Apple's git sets), or turned
off. Git runs every `gc.recentObjectsHook` it finds and nothing can turn one
off, so in a repository whose own config sets it Telchar's own git
commands are refused (`/review`, the diff viewer, worktrees and the
reference cache stop working there); git's error says `telchar refused git
here: the repository's own config sets gc.recentobjectshook, a program git
would run`. Only the reference cache reaches a remote, and only over git's
own `https`, `http`, `ssh` and `git` transports (and `file` for a local
reference): never `ext::` or a remote helper. A reference checkout whose
own config names an upload-pack, receive-pack or git proxy program, which
git would run whatever Telchar overrides, is cloned again instead. A
submodule's own config never runs either: Telchar's diffs and status
don't look inside submodules for uncommitted changes, though a submodule
whose commit moved still shows. Variables git exports to hooks (`GIT_DIR`,
`GIT_INDEX_FILE`, `GIT_CONFIG_PARAMETERS`, ...) are cleared, so
Telchar's git acts on the folder it was given even inside a git hook.
Telchar needs git 2.31 or newer for all of this; with git 2.26 to 2.30
its git refuses to run in a repository whose own config names a program,
and older gits aren't supported. Git the model or you run through the
`shell` tool is yours and runs as usual. The details are in
[the design notes](design/git-hardening.md).

`telchar debug paths` shows the config, data, tool-output, scratch and cache
folders in use.
