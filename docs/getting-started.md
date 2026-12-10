# Getting started

## Install

Prebuilt binaries for macOS (Apple Silicon and Intel) and Linux (x86_64 and
arm64) are attached to each
[GitHub Release](https://github.com/reka18/telchar-code/releases). None have been
published yet, so for now build from source as described below. Releases are
published only after the macOS binaries are signed with a Developer ID and
notarized by Apple. The Linux binaries are statically linked (musl) and run
on any distribution.

**Install script** (macOS and Linux). It downloads the release tarball for
your platform, checks it against the release's `SHA256SUMS` (and, if
[minisign](https://jedisct1.github.io/minisign/) is installed, checks that
`SHA256SUMS` is signed by a Telchar release key), and puts `telchar` in
`~/.local/bin`. It sends nothing anywhere else.

```sh
curl -fsSL https://raw.githubusercontent.com/reka18/telchar-code/main/install.sh | sh
```

Set `TELCHAR_VERSION=1.0.0` to pick a version, `TELCHAR_INSTALL_DIR`
to install somewhere else, and `TELCHAR_BASE_URL` to download the release
files from a mirror. You can [read the script](../install.sh) first.

**Already installed?** Before it installs, the script looks for another
`telchar`: on your `PATH`, in Homebrew's folders, `/usr/local/bin`,
`/usr/bin`, `~/.cargo/bin` and `~/.local/bin`. A copy in the install
folder is simply upgraded, without a question; other copies are then only
noted. For a copy anywhere else, it says who installed it (Homebrew, apt,
`cargo install`, an earlier run of the script, another system package
manager, or unknown) and the command that upgrades that copy instead
(`brew upgrade reka18/tap/telchar`, `sudo apt update && sudo apt install
--only-upgrade telchar`, the `cargo install` below, or the script again with
that copy's folder as `TELCHAR_INSTALL_DIR`, run with `sudo` for a folder
you can't write to), or removes it first; a system package is left to its
package manager. Then it asks `Install another copy anyway? [y/N]`; Enter
means no. With no terminal to ask at (a CI job, a provisioning script), it
stops unless `TELCHAR_INSTALL_ANYWAY=1` is set.

**Homebrew**

```sh
brew install reka18/tap/telchar
```

When another `telchar` is on your `PATH` outside Homebrew, the install
warns, naming it and the command that removes it.

**apt** (Debian and Ubuntu, amd64 and arm64). reka18's
[apt repository](https://github.com/reka18/apt) has a `telchar` package
holding the same static binary as the release tarball, installed as
`/usr/bin/telchar`. The repository's files are the assets of its
`stable` release, which keeps the ten newest versions. Set the repository up once; `signed-by` makes apt
trust its key for this repository only:

```sh
sudo install -d -m 755 /etc/apt/keyrings
sudo curl -fsSL https://raw.githubusercontent.com/reka18/apt/main/reka18-apt.asc -o /etc/apt/keyrings/reka18-apt.asc
echo "deb [signed-by=/etc/apt/keyrings/reka18-apt.asc] https://github.com/reka18/apt/releases/download/stable ./" \
  | sudo tee /etc/apt/sources.list.d/reka18.list
sudo apt update && sudo apt install telchar
```

The repository's README has the key's fingerprint, to check the download
with `gpg --show-keys /etc/apt/keyrings/reka18-apt.asc`. The package
doesn't look for other copies as it installs (it runs as root, without
your `PATH`); Telchar itself does, as below.

**Manually.** Download `telchar-<version>-<target>.tar.gz`,
`SHA256SUMS` and `SHA256SUMS.minisig` from the release. Check the signature
with `minisign -V -P <key> -m SHA256SUMS`, using the key in
[`release_key.pub`](../crates/telchar/src/release_key.pub), and that its
trusted comment names the version; then check the tarball with
`shasum -a 256 -c SHA256SUMS --ignore-missing`, unpack, and put `telchar`
on your `PATH`.

**From source** (Rust 1.91 or later):

```sh
cargo install --locked --git https://github.com/reka18/telchar-code telchar
# or, from a checkout
cargo install --locked --path crates/telchar
```

**Upgrading.** `telchar upgrade` upgrades a copy from the install script
or a tarball, after checking the signature of `SHA256SUMS` with the release
key built into it and the new tarball against `SHA256SUMS`. Homebrew, apt
and cargo copies are left to `brew upgrade`, `sudo apt upgrade` and
`cargo install`. Telchar never checks for updates on its own unless you
[opt in](cli.md#update-checks). See [`telchar upgrade`](cli.md#telchar-upgrade).

**Installed twice.** When another `telchar` on your `PATH` is a different
version or build, Telchar says so once as a session opens (and
`telchar --version` on stderr), naming each other copy, who installed it,
and how to upgrade or remove it, such as:

```text
… and PATH also has /opt/homebrew/Cellar/telchar/1.0.0/bin/telchar (1.0.0 (…); Homebrew: `brew upgrade reka18/tap/telchar`, or `brew uninstall reka18/tap/telchar`). …
```

**From CodeSmith.** Telchar is CodeSmith renamed, from 1.0.0 <!-- OLD-NAME (D104) -->
([D76](../DECISIONLOG.md#d76)), and there is no old command any more.
**First,** while `codesmith` still runs (the reinstall removes it): stop its <!-- OLD-NAME (D104) -->
remote access if it's on (`codesmith remote stop`) and quit every session. <!-- OLD-NAME (D104) -->
**Then** install Telchar once, since `codesmith upgrade` can't cross the <!-- OLD-NAME (D104) -->
rename: `brew update && brew upgrade` (the tap renames the formula), `sudo
apt install telchar` (it replaces the old package), the install script
again (it removes the old binary it installed), or `cargo uninstall
codesmith` and the `cargo install` above. The first run of `telchar` moves <!-- OLD-NAME (D104) -->
`~/.config/codesmith` and the data folder to their Telchar names, renames <!-- OLD-NAME (D104) -->
`codesmith.json[c]` and `codesmith.db`, and prints what moved and what's <!-- OLD-NAME (D104) -->
left for you. Telchar doesn't read the old names ([D104](decisions/d104.md)),
and says so where it finds one, naming the new one; change them by hand:
`CODESMITH_*` variables to `TELCHAR_*` (each one set gets a warning), <!-- OLD-NAME (D104) -->
scripts and editor settings that run `codesmith`, config rules and <!-- OLD-NAME (D104) -->
settings naming it (the config warning names the lines), and a
repository's `.codesmith/` folder (`git mv .codesmith .telchar`). An old <!-- OLD-NAME (D104) -->
folder that can't be moved, or is a symlink, stops Telchar with an error
saying what to do, rather than start a new, empty one beside it.

Maintainers: see [RELEASING.md](../RELEASING.md).

## Choose a model

Telchar has no account of its own. It needs a model from a provider you
choose. With no model set (no `-m` and no `"model"` in config), a session
runs the newest model available to you: the newest chat
model, by catalog release date, of a configured provider, a provider whose
key you have set or saved, or a local server. Set `"model"` to choose.

**A hosted provider.** Set its key and pick a model:

```sh
export ANTHROPIC_API_KEY=...          # or: telchar auth login anthropic
telchar -m anthropic/claude-sonnet-4-5
```

Or [sign in](#signing-in) from a list: `/login` in the UI, or
`telchar auth login` alone.

The built-in providers are `anthropic`, `openai`, `google`, `azure`,
`openrouter`, `groq`, `deepseek`, `mistral`, `xai`, `together`, `fireworks`
and `cerebras`. See [providers](configuration.md#built-in-providers) for their
key variables (`azure` also needs its resource name).

Several sign in their own way:

```sh
export TELCHAR_COPILOT_CLIENT_ID=Iv1.…          # your GitHub OAuth app, device flow on
telchar auth login github-copilot              # GitHub's device flow (or set COPILOT_GITHUB_TOKEN)
telchar -m github-copilot/claude-sonnet-4.6

export AWS_PROFILE=work                           # or AWS keys, SSO, AWS_BEARER_TOKEN_BEDROCK
telchar -m amazon-bedrock/us.anthropic.claude-sonnet-4-5-20250929-v1:0

gcloud auth application-default login             # Application Default Credentials
telchar auth login google-vertex --project my-project
telchar -m google-vertex/gemini-2.5-pro
```

The Copilot login needs a GitHub OAuth app of your own (Telchar ships
none); [GitHub Copilot](configuration.md#github-copilot) says how to register
one. See [Amazon Bedrock](configuration.md#amazon-bedrock),
[Google Vertex AI](configuration.md#google-vertex-ai) and
[GitHub Copilot](configuration.md#github-copilot).

Others take a key plus an account or resource, or a browser login:

```sh
telchar auth login cloudflare-ai-gateway       # token, then account and gateway ids
telchar -m cloudflare-ai-gateway/anthropic/claude-sonnet-4.6

az login && telchar auth login azure --cli --field resourceName=my-resource
telchar models azure                            # lists the resource's deployments
telchar -m azure/my-deployment

export SNOWFLAKE_ACCOUNT=myorg-myaccount SNOWFLAKE_CORTEX_PAT=...
telchar -m snowflake-cortex/claude-sonnet-4-6

telchar auth login poe --oauth --client-id <your Poe OAuth client>
```

**Your Claude Code login.** With [Claude Code](https://code.claude.com/docs/en/setup)
installed and signed in (`claude auth login`), the `claude-agent` provider
runs it as the model, with Telchar's tools, permissions and history.
Telchar never sees or stores its credentials. Without Claude Code,
`telchar auth login claude-agent` offers to install it, or the API
([Claude without Claude Code](#claude-without-claude-code)):

```sh
telchar auth login claude-agent      # signs Claude Code in (installs it first, if you say yes) and saves its models
telchar -m claude-agent/sonnet
```

See [Claude Agent](configuration.md#claude-agent-your-claude-code-login).

Browser logins for Poe, DigitalOcean, GitLab and ChatGPT, and xAI's device
login, run as an OAuth application you register yourself (Telchar ships
none); each section of
[the configuration guide](configuration.md#providers-and-models) says how
(for ChatGPT you can instead opt in to OpenAI's agent registration with
`telchar auth login openai --oauth --register`, which OpenAI may reject):
[Cloudflare](configuration.md#cloudflare-ai-gateway-and-workers-ai),
[Azure](configuration.md#azure-openai), [Poe](configuration.md#poe),
[DigitalOcean](configuration.md#digitalocean),
[GitLab](configuration.md#gitlab-sign-in),
[ChatGPT](configuration.md#sign-in-with-chatgpt),
[xAI](configuration.md#xai-supergrok-login),
[Snowflake Cortex](configuration.md#snowflake-cortex),
[SAP AI Core](configuration.md#sap-ai-core) and
[Modal](configuration.md#live-model-lists-modal-github-copilot-azure).

**A local server.** `ollama`, `lmstudio`, `vllm`, `llamacpp` and `omlx` are
built in at their default ports, and `telchar models` lists what each
running one has loaded (see
[local model discovery](configuration.md#local-model-discovery-ollama-lm-studio-vllm-llamacpp-omlx)).
oMLX usually wants a key: choose *oMLX (local)* in `/provider` and Telchar
asks for it, and for the port if it isn't on 8000 (see
[oMLX](configuration.md#omlx)):

```sh
telchar -m ollama/qwen3-coder
```

Any other OpenAI-compatible server (a llama.cpp server on another port,
and so on) takes a few lines of config. Put this in
`~/.config/telchar/telchar.json`:

```jsonc
{
  "model": "local/qwen3-coder",
  "providers": {
    "local": {
      "protocol": "openai-chat",
      "settings": { "baseURL": "http://127.0.0.1:8000/v1" },
      "models": {
        "qwen3-coder": { "limit": { "context": 32768, "output": 8192 } }
      }
    }
  }
}
```

Setting `limit.context` lets Telchar compact long sessions before they
overflow the window. `telchar debug model` shows what the model resolves
to, and `telchar models local` asks the server which models it has.
[Using a local server](configuration.md#using-a-local-server-omlx-lm-studio-llamacpp-ollama)
has the recommended settings: thinking, context limits, session titles and
keeping the prompt cached.

## Signing in

One place signs in to any provider: `/login` in the interactive UI, or
`telchar auth login` with no provider in a terminal. It lists the
providers with where each one's login stands (signed in, a key from an
environment variable or config, or not signed in), and picks the way in
for the one you choose:

- **A browser login** (Sign in with ChatGPT for `openai`, `poe`, `gitlab`,
  `digitalocean`, `snowflake-cortex`): the browser opens at the
  provider's sign-in page, and the login finishes when the provider sends
  it back. Over SSH, or with the browser on another machine, paste the
  URL the browser ends up on into the dialog (all but DigitalOcean, whose
  sign-in comes back only to a browser on this machine).
- **A device code** (`xai`'s SuperGrok login, `github-copilot`): a code
  is shown to enter on the provider's page, on any device.
- **An API key**: typed or pasted into a masked field and saved to the
  data folder's `auth.json` (readable only by you). For providers with a
  well-known key page (Anthropic, OpenAI, Google, OpenRouter, Groq,
  Mistral, DeepSeek, Fireworks, Poe) the dialog offers to open it.
- **Claude Pro/Max, through Claude Code**: listed under Anthropic and as
  *Claude Pro/Max (Claude Code)*. Claude Code's own login comes first
  (browser; it keeps Remote Control and the claude.ai connectors): when
  Claude Code isn't logged in, Telchar runs `claude auth login` on the
  terminal (over SSH it shows a URL, and you paste back the code), then
  checks it and saves the models it lists. A Claude Code token comes
  second, recommended for headless agents and SSH-only use. Telchar
  stores no key for Claude Code's own login and never signs in as
  Claude Code. See [Claude without Claude Code](#claude-without-claude-code)
  for a machine that doesn't have it.
- An AWS profile (`amazon-bedrock`), a Google Cloud project
  (`google-vertex`) or the Azure CLI (`azure`).

A browser or device login runs as an OAuth application of your own:
Telchar ships no client id. When none is configured, the dialog says
where to register one and the redirect URL to give it, and asks for its
client id. A provider with a saved login also offers **Sign out**. Keys and
pasted URLs never reach the prompt, the model or the transcript, and are
never drawn. Without a terminal, `telchar auth login` prints the list and
the command for each provider instead (see [`telchar auth`](cli.md#telchar-auth)).

### Claude without Claude Code

Picking Claude (the *Anthropic* row, *Claude Pro/Max (Claude Code)*,
`claude-agent` in `/provider`, a `claude-agent/…` model in `/model`, or
`telchar auth login anthropic` or `claude-agent` at a terminal) on a
machine with no `claude` asks first ([D114](decisions/d114.md)):

```
How do you want to use Claude?

> Use your Claude subscription   Pro, Max, Team or Enterprise, through Claude Code (installs it)
  Use the API                    An Anthropic API key, billed per token
```

*Use the API* goes to Anthropic's key entry. *Use your Claude
subscription* installs Claude Code on the terminal (the UI steps aside
and comes back), only after a confirmation whose default is no. It shows
the version, the download URL on `downloads.claude.ai`, Anthropic's key
fingerprint (`31DD DE24 DDFA B679 F42D  7BD2 BAA9 29FF 1A7E CACE`), where
it goes (`~/.local/bin/claude`, into `~/.local/share/claude/versions/`),
that Claude Code updates itself, and how to remove it. On yes, Telchar
does what `https://claude.ai/install.sh` does, doing the checks itself:

1. it downloads the release's `manifest.json` and checks its OpenPGP
   signature against Anthropic's key, compiled into Telchar;
2. it downloads this platform's binary into a new owner-only folder in
   `~/.claude/downloads` (where `install.sh` downloads too) and
   checks its SHA256 against the manifest (on macOS also its code
   signature, by Anthropic PBC);
3. it checks the version the binary reports, then runs its own
   `claude install <version>` for the version it showed, as you;
4. it removes the download folder, whatever happened.

On macOS with `brew` on `PATH`, Telchar first asks which way to install:
*Claude Code's installer* (recommended by Anthropic; it updates itself),
or *Homebrew*, which shows `brew install --cask claude-code`, says that
Homebrew's copy doesn't update itself (`brew upgrade claude-code`) and
follows Claude Code's stable channel, and asks, default no; on yes it
runs that command as you. A Homebrew copy below Telchar's minimum version
is told to run `brew upgrade claude-code` rather than `claude update`.

Nothing is piped into a shell. Ctrl-C stops the install, not Telchar.
Then comes the login: Claude Code's own (`claude auth login`, the
default) or a Claude Code token, and the models. A failure says which
step failed and offers to try again, the API, or the manual steps.

It never installs as root or with `sudo`, from piped input, in a
`--read-only` process (which shows the manual steps instead), in a
headless run (`telchar run`, `--headless`), or because a model, a tool,
the bus or a phone asked. A turn on `claude-agent` without `claude` fails
with "Claude Code isn't installed on this computer. At its terminal, type
/login and choose Claude to install it or use an API key.", which a phone
shows too, and the UI's notice points to `/login`. Where nobody can be
asked (`telchar run`, `--headless`, a headless agent's answer to a
request) it says to run `telchar auth login claude-agent` at a terminal,
or to use `anthropic/…` with an API key. The [`telchar headless`
wizard](headless-agents.md) asks the same question, installs the same way,
then creates a Claude Code token for the agent. A `claude` that isn't on `PATH`
is still found at `~/.local/bin/claude`, and `/login` and `telchar auth
list` say which copy is used.

The list ends with **For another home or a file…**: a login saved in
another Telchar home (`--home DIR`), or a key or Claude Code token
written to a file of its own (`--to-file PATH`). From `/login` these run
in the terminal, and the UI comes back when they're done.

## First session

In a project folder:

```sh
telchar
```

Type a request and press **Enter**. The agent reads, searches, edits and runs
commands to do it. Everything inside the project is allowed by default,
except reading secret files (`.env`, `~/.ssh`, saved keys) and anything
outside the project, which ask
first. To be asked before shell commands too, add a rule (see
[permissions](permissions.md)):

```jsonc
{ "permissions": [{ "action": "shell", "resource": "*", "effect": "ask" }] }
```

When a request asks, it shows in the transcript with numbered options:
**Enter** answers **1. Yes** (allow once), **2** remembers it for the
project where that's offered, and **Esc** rejects. **Tab** adds a comment
for the model. See [asks](interactive-ui.md#asks).

A few things to try:

- **Tab** switches to the read-only `plan` agent, for thinking a change
  through before making it.
- `@src/main.rs` attaches a file. Pasting an image's path attaches the image.
- `/undo` puts back the files the last turn changed.
- `/init` writes an `AGENTS.md` that tells future sessions about the project.
- `/help` lists keys and commands.

See [the interactive UI](interactive-ui.md) for the rest.

## Scripts and one-shot use

```sh
telchar run "explain what src/main.rs does"
git diff | telchar run "write a commit message for this"
telchar run --format json "list the TODOs" > todos.jsonl
```

See [`telchar run`](cli.md#telchar-run).

## Next steps

- [Configuration](configuration.md): every key, providers, instructions.
- [Agents and subagents](agents-and-subagents.md) and
  [skills and commands](skills-and-commands.md).
- [MCP servers](mcp.md), [code review](code-review.md),
  [automations](automations.md).
- [Editors (ACP)](editors-acp.md) and the [local server](local-server.md).
