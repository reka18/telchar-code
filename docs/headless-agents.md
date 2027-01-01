# Headless agents

A headless agent is a Telchar session that runs on its own, started at
login by a service, and works for your foreground sessions on this
machine over the [local bus](bus.md), and, when you choose, for agents on
other machines over [tailbus](tailbus.md) too
([D126](decisions/d126.md)). Each one has its own folder, its own
`HOME`, config, keys and git identity, and its own login service
([D101](../DECISIONLOG.md#d101)).

You set one up with `telchar headless`: a wizard that asks what the agent
needs, and a dashboard that lists your agents. This page describes it,
then the pieces it builds: the agent's folder, its saved answers
(`agent.json`), what its service runs (`telchar __agent NAME`), the
service itself, what no agent can change, whom an agent answers, and how
it asks.

- [Setting one up: `telchar headless`](#setting-one-up-telchar-headless)
- [Its signing key](#its-signing-key)
- [Its folder](#its-folder)
- [Its answers: `agent.json`](#its-answers-agentjson)
- [What it runs: `telchar __agent`](#what-it-runs-telchar-__agent)
- [Its login service](#its-login-service)
- [What no agent can change](#what-no-agent-can-change)
- [Whom it answers](#whom-it-answers)
- [On tailbus too](#on-tailbus-too)
- [Its asks](#its-asks)
- [Calling a request off](#calling-a-request-off)

## Setting one up: `telchar headless`

```sh
telchar headless          # the dashboard; the wizard when there are no agents yet
telchar headless NAME     # the wizard for NAME: a new agent, or change it
telchar headless NAME --answers FILE   # the wizard, its answers from FILE
```

It needs a terminal; with none it says so and exits with status 2. It
sees and manages only this machine's agents.

### The dashboard

Each agent's row shows its name, whether it's running (`running`,
`stopped`, or `no service`), its model (`provider/model#effort`), where
it works (its default repository and how many more, such as `app +2`, or
`workspace`), how it signs: "unsigned, you sign", or its key's
fingerprint, and, while it runs, its state and how many of its requests
run and wait (`working · 2 running · 1 queued`, or `idle`, a count
without its limit, from its entry on the local bus). A listed repository whose folder is gone, or that no longer
passes the [checks](#its-repositories), is shown on the row as a warning
(`! lib missing`); the agent keeps running. When a request's turn
failed (a model its provider refuses, say), or the agent stopped on a
failure, its row says so too, cut short, as the agent says it:
`! a request failed: REQUEST from SENDER: WHY (l shows its log)` or
`! it stopped: WHY`. The request's sender was answered with the same
reason (*The session couldn't finish this request: …*). It's gone once a
request that started after it ends well, and when the agent is saved
or starts again. The keys:

| Key | What it does |
|---|---|
| Enter | Opens the wizard on that agent, with its answers. |
| `r` | Opens the wizard on its repositories (step 3), then goes straight to the review. |
| `n` | Makes a new agent. |
| `s` | Starts it, or stops it (it stays stopped until started again). An agent with no service gets one. |
| `t` | Puts it [on tailbus too](#on-tailbus-too), or takes it off: its answers are saved, its service file is rewritten with or without `TAILBUS_AGENT`, and a running service is restarted to take it. Turning it on asks first, saying that any peer on your tailnet can then send it work and that sender answers its asks (`y` turns it on; `n`, Esc or Enter leaves it off); turning it off asks nothing. Turning it on refuses when tailbus isn't running here, or a live tailbus session on this machine holds its name. Its row says whether it got on, as the agent says when it starts: `· on tailbus`, `· not on tailbus: REASON` (its daemon isn't running, say), `· joining tailbus…` until it says, or `· tailbus when it runs` while it's stopped; and `· on tailbus, paused by tailbus's handoff limit` while tailbus [holds its messages](#tailbuss-handoff-limit). Turning it on also says how to exempt it from that limit, unless `tailbus status` marks it exempt already. |
| `l` | Its log (`agent.log`): ↑↓ and PgUp/PgDn scroll, `g` and `G` go to the top and the end, `r` reloads, Esc goes back. |
| `u` | Removes it, after asking: `y` removes its service and keeps its folder (`telchar headless NAME` sets it up again); `d` removes its folder too, with its keys, sessions and worktrees (each of its repositories forgets them); `n` keeps it. |
| `R`, `q` | Refresh (it also refreshes every two seconds); close. |

### The wizard

One screen per step. Esc goes back a screen (on the first, it leaves),
and nothing of the agent's is written until you press Enter on the
last. Changing an agent, each screen shows its answers; its name can't
change. A text field that shows a value (its answer, or one offered,
such as the gateway's URL, a repository's name or the git name) has it
selected: typing replaces it, Backspace removes it, → keeps it to edit
at its end, and Enter keeps it as it is.

**Leaving, and its draft.** Once you've given answers, no single key
leaves: Ctrl-C on any screen, and Esc on the first, ask *Leave without
saving? (y/n)*, and only `y` leaves; any other key stays, and keys in
the next 300 ms are dropped, so the rest of a paste (a pasted Ctrl-C byte
followed by a `y`, say) never answers it. A new agent with nothing but
its name given leaves at once. As you go, the
answers so far are kept as a draft in the agent's folder
(`wizard-draft.json`, 0600). It holds the answers alone, as `agent.json`
does: never a key, token or other sign-in, and a gateway URL without any
user, password or query in it. The next `telchar headless NAME` (or
typing that name on the first screen, or Enter on the agent in the
dashboard) offers to resume it, and says so when the agent was saved
after the draft (resuming it may undo what was saved since): `y` puts its
answers on every screen, from the first, and asks the sign-in again; `n`
starts afresh and deletes the draft; Esc or Ctrl-C leave, the draft kept
as it is (nothing is written while it's offered). Saving the agent, or
removing it from the dashboard, also deletes it; a new agent's draft,
which the dashboard doesn't list (a folder holding only a draft isn't an
agent), goes with `n` on the offer.

**From a file.** `telchar headless NAME --answers FILE` fills the
answers from FILE, in the format of an agent's `agent.json` (copy one,
or write one for someone else to finish), then goes straight to the
sign-in, when the provider needs one, and to the review; nothing is
saved before you press Enter there. The key is never in the file: a field
Telchar doesn't know (an `apiKey`, say) is refused. The agent's name is
NAME, whatever the file says, and the file must be a plain file (a
FIFO, say, is refused) of at most 1 MiB. A draft kept before is
replaced by the file's answers, and the wizard says so. The review lists
first, to check, what the file gave that lets the agent do more or
copies secrets: its asks, read-only, more folders it may write, and the
MCP servers whose secrets are copied. Esc from the sign-in step goes back
a screen at a time, like everywhere, and from then on every screen is
asked as usual.

1. **Name:** its name on the local bus (lowercase letters, digits and
   single dashes, starting with a letter), unique among your agents.
   `sign` is taken by `telchar headless sign`.
2. **Its folder:** where everything about it lives (see
   [Its folder](#its-folder)); shown, nothing to answer.
3. **Where it works:** a list of repositories
   ([D110](decisions/d110.md)), each worked in through a git worktree per
   task:

   ```
     * app   ~/code/app    default
       lib   ~/code/lib

     Requests at once: 4
   ```

   - **`a`** adds one: its path (Tab completes it, `~/` is your home),
     then its name, offered from the folder's name (lowercased, other
     characters made `-`). The name follows the agent name rule, is unique
     in this agent, and can't change later: remove the repository and add
     it again. A path is refused, with the reason, by the
     [checks](#its-repositories), or when it's listed already (also
     through a symlink, or in another case on a disk that ignores case),
     inside a listed one, or holds one.
   - **`d`** removes the one under the cursor. When it has worktrees under
     the agent's folder, they're listed, unsigned ones first, and you
     choose: `k` keeps them where they are, `c` removes the clean ones
     whose last commit is signed when you save (git refuses one with
     changes, and one with unsigned commits stays for you to sign), `n` keeps the
     repository on the list. No branch is ever deleted: they're in your
     repository.
   - **`*`** makes it the default, used when a request names none. The
     first one added is the default; removing the default makes the first
     one left the default.
   - **`p`** sets how many requests run at once, 1 to 16 (default 4),
     across all its repositories ([Requests at once](#requests-at-once)).
     On the `claude-agent` provider each running request holds a `claude`
     process, so the lower of this and `claude_agent.max_processes` (4
     unless set) applies; the rest wait for a process.
   - With no repositories, it works in its own `workspace`, one request
     at a time.
4. **Provider, sign-in, model and effort:**
   - the providers, those not tested with Telchar yet tagged `untested`;
     only sign-ins an agent can use on its own are offered (a key, a
     Claude Code token, a provider's OAuth), not ones that rest on files
     in your own home;
   - for Bifrost, the gateway's URL first, then its virtual key, checked
     as you give it: Telchar lists the gateway's models with it. When that
     fails, the step stays and says why: *the gateway refused this key*
     (with its message), *couldn't reach the gateway at URL: …*, or *the
     gateway lists no models for this key*; paste it again, or press
     Enter with nothing pasted to go on with it anyway;
   - a key pasted (never shown: the screen says only how long it is) or
     taken from an environment variable you name;
   - for `claude-agent`, a Claude Code token: Telchar runs `claude
     setup-token` on this terminal, or you paste one;
   - choosing `claude-agent` or `anthropic` with no Claude Code installed
     asks *How do you want to use Claude?* ([D114](decisions/d114.md)):
     *Use the API* goes to Anthropic's key entry; *Use your Claude
     subscription* installs Claude Code on the terminal, with the same
     confirmation as `telchar auth login` (default no; on macOS with
     `brew`, the Homebrew row too), then runs `claude setup-token` for
     the agent's token, the sign-in an agent can use on its own. Claude
     Code is yours, never in the agent's home: the installer puts it in
     your own `~/.local/bin`, Homebrew in its own `bin` (such as
     `/opt/homebrew/bin`). When the agent is on `claude-agent` and the
     folder its `claude` is in isn't on the `PATH` saved for its
     service, the wizard adds it when saving and the review says so
     (only a folder holding a file named `claude`; a copy named
     otherwise through `TELCHAR_CLAUDE_PATH` is pointed out instead). A
     copy below Telchar's minimum version stops here, with
     `claude update` or `brew upgrade claude-code` to run. A Ctrl-C
     after the install and before `claude setup-token` starts stops
     there: the wizard says where Claude Code is installed and goes to
     the token step, where *run claude setup-token now* makes the token
     (or run `claude setup-token` yourself and paste it). A running agent never installs anything: without Claude
     Code its answers say what to run at a terminal;
   - an OAuth login runs in the browser when you save;
   - changing an agent, "keep its saved sign-in" is offered;
   - when your config gives the provider a key (`apiKey`; Snowflake's
     `token`, read before it; SAP AI Core's `serviceKey`) written in or
     read from a file (`{file:PATH}`), "the key your telchar.json gives
     it, saved in its own auth store" is offered first, so it is the
     default (after "keep its saved sign-in" when there is one). The
     agent's config never gets that key ([Its provider
     entry](#its-provider-entry)): this is how an agent that relied on it
     keeps it. A provider with no other way in the wizard offers is asked
     this alone, with "no: don't save it". An agent opened straight to
     the review (`r` on the dashboard) with no sign-in in its store gets
     that key the same way, and the review says so. A key read from a
     variable (`{env:VAR}`) is different: the agent's config reads `VAR`
     from its service's environment as yours does, so nothing is saved by
     default, and straight to the review never. Saving "your shell's
     current $VAR" in its store is offered last, as a choice: a copy,
     which changing the variable later doesn't change;
   - then the model, newest first (type to narrow the list, or type an
     id when none is listed), and that model's own effort levels. A
     gateway's list is fetched with the key given on the key step, or,
     changing an agent and keeping its sign-in, with the key in its own
     auth store. When the list couldn't be had, the screen says why and
     offers *re-enter the key*, *try again* and *type the model's id*;
     nothing typed or pasted goes in as the model until you choose the
     last, which shows the current id selected (typing replaces it,
     Enter keeps it). A typed id is checked before it's taken. On a
     gateway: against its list when it can be fetched, else with one
     small request (one token) where the agent's requests for that model
     go (its own `api` honoured). An id the gateway refuses (its key may
     not use the model, or it has no such model) isn't taken: the step
     says what the gateway answered, and the id is selected to type
     over. A refused key (a 401, or a 403 about the key) isn't taken
     either, and the step says to re-enter the key. Another provider's
     id is checked against Telchar's own list of its models, which is
     no answer from the provider: an id on it, or the model the agent
     runs now, is taken as checked, and any other is taken unchecked.
     When an id can't be checked (an id that list lacks, no list, the
     gateway busy or unreachable, a 400 about the request itself), it's
     taken, and the step and the review say plainly that it wasn't
     checked, with the id in full; a resumed draft keeps saying so. A
     model given in an `--answers` file is checked the same way before
     the review: one refused stops at the model step with what the
     provider said;
   - for Bifrost, with a key (given here, or the one it has) and no
     `openaiBaseURL` set, its
     API route: the wizard sends the chosen model one small request (one
     token) on each route, `unified` (`<URL>/v1`) and `openai`
     (`<URL>/openai/v1`). The one that answers alone is used, and the
     screen says so; when both answer, or neither, a screen asks which,
     with what each answered (a gateway that "serves inference only" on
     one route, say). A route counts as missing only when the gateway
     refuses the route itself; an API's own error there (a 400, 401, 429
     or 5xx) means the route is served. The route is saved as
     `providers.bifrost.settings.api` in its config, in its answers
     (`api`, also from an `--answers` file, `unified` or `openai`) and in
     the review; another gateway URL or provider clears it. A model sent
     as Anthropic Messages (`anthropic/…`, which goes to the gateway's
     `/anthropic/v1` whatever the route) skips this, and the route is
     left as it was.

   The sign-in is saved in the agent's own auth store
   (`home/.local/share/telchar/auth.json`, 0600), which its Telchar reads
   with its `HOME`.
5. **Agent and mode:** the agent it runs as (build, plan, review, or one
   of yours, whose definition is copied into its config); read-only on or
   off ([D97](../DECISIONLOG.md#d97)); for `claude-agent`, Claude Code's
   own tools or Telchar's ([D96](../DECISIONLOG.md#d96)).
6. **What it may do without asking:**
   - asks: "ask the session that sent the request" (the default),
     "approve everything no rule denies (no checks, --auto)", shown with
     a warning, or "auto mode: a model decides (--permission-mode auto)"
     ([below](#its-asks)). Auto mode copies your global `autoMode`
     settings into the agent's config, and the review names the
     classifier model it will use. On Claude Code's own tools it says
     that Claude Code's own auto mode decides on those, and names the
     classifier that judges the agent's Telchar tools. Without an
     `autoMode.model` to
     copy, and on a provider that can't classify, it says to set
     `autoMode.model` in your global `telchar.json` and run the wizard
     again;
   - deny rules: `git push --force*`, `git push -f*`, `rm -rf *` and
     `sudo *` are offered (on for a new agent), and you can add your own
     as `ACTION PATTERN`, such as `shell git reset --hard*`;
   - the step limit (empty: Telchar's, 200; see
     [At the step limit](#at-the-step-limit)). Its subagents keep it too:
     each has its own agent's `steps`, else 200, where a subagent
     elsewhere has no limit unless one is set ([D120](decisions/d120.md));
   - web search: Telchar's default, `off`, or a mode;
   - more folders its commands may write (absolute, or `~/`);
   - which of your MCP servers and skills it gets. For an MCP server whose
     definition reads a secret (`{env:…}` or `{file:…}`), you choose
     whether to copy it: copied, the value goes into its `secrets` folder
     (0600) and its config reads the copy; not copied, the reference
     stays as written and reads the agent's own environment and files.

   **Sign in for auto mode's classifier.** With asks set to auto mode,
   when the classifier (your copied `autoMode.model`) is on a provider
   other than the agent's, not local, that needs a sign-in, the wizard
   asks one for it next, as step 7 of 9 (the steps after it move up one;
   Esc goes back through it like any other). On Claude Code's own tools
   too: there the classifier judges the agent's Telchar tools, and the
   step says so. The count follows the answers: changing the provider or
   model counts again at once. It offers what step 4 offers for
   that provider: its ways in, when it has more than one, then a key
   pasted or taken from a variable, or a browser or device login run when
   you save. A provider that signs in only with files in your own home
   (an AWS profile, Google's Application Default Credentials, the Azure
   CLI), or that the sign-in picker doesn't list at all (Claude on
   Vertex, say), isn't offered, and the step says so.
   - With no sign-in for that provider in the agent's store, the choices
     are its ways in and "skip: the agent gets no sign-in for it (each
     check fails)". A new agent starts on the first way in; an agent that
     was in auto mode already starts on skip, so pressing Enter through
     doesn't start a browser login. Skipped, the review warns that each
     check fails and the action is blocked.
   - With one there (changing the agent, or one left from when that
     provider was the agent's own), the way-in list and the sign-in screen
     offer exactly: "keep its saved sign-in" (the default), the ways to
     replace it, and "remove its saved sign-in for PROVIDER (each check
     then fails)".

   The sign-in is saved in the agent's own auth store under the
   classifier's provider, beside its own, never in its config, and the
   agent's answers record which provider it is for. Straight to the
   review (`r` on the dashboard), a saved one is kept; with none, the
   review says it wasn't asked and how to add it (change the agent and
   sign it in at step 7). When you save, the review's `Removed` lines say
   what leaves the agent's store, and why: "you chose to remove it",
   "auto mode's classifier no longer uses it" (asks other than auto mode,
   or a classifier on the agent's own provider or another one; never the
   agent's own provider's sign-in), or, for one not recorded as the
   classifier's, "you chose to remove it (it wasn't recorded as the
   classifier's)". That removal happens before the new sign-ins are
   saved; if it fails, saving stops and the answers still record it, so
   saving again removes it.
7. **Identity and signing:** its git name and email and whether it signs
   off (`-s`), defaulting to your global git config; then how its commits
   are signed:
   - **You sign** (the default): it commits unsigned and never pushes, and
     you sign its work with `telchar headless sign`. You set who signs:
     name, email, key, GPG home and `gpg.program`, defaulting to your
     global (or system) git config, never a repository's.
   - **Make a subkey of my key**, or **Import a key file**: see
     [Its signing key](#its-signing-key).
   - Changing an agent with a key, "keep its key" is offered.
8. **Also on tailbus** ([D126](decisions/d126.md)), shown only when
   `tailbus` is on the `PATH` and its daemon answers (`tailbus status`):
   *Also on tailbus as `NAME@machine`?*, off by default. On, the agent is
   [on tailbus too](#on-tailbus-too). A name a live tailbus session on
   this machine already holds (`tailbus peers`) is refused here and at
   the review, unless it's the agent's own, already on tailbus. Turned
   on, it says how to exempt the agent from [tailbus's handoff
   limit](#tailbuss-handoff-limit), unless `tailbus status` marks it
   exempt already. With
   this step, the review is step 9 (10 with the classifier's sign-in).
9. **Review:** the answers (each repository with its worktrees folder,
   the default and the limit), the files it will write, the
   [per-repo config](#per-repo-config) that will be copied for each
   repository (↑↓ and Space leave one out), and the exact
   command its service runs (`telchar __agent NAME`, and the
   `telchar --headless …` flags that amounts to). Enter saves them,
   installs (or reinstalls) its login service and starts it, then sends
   the agent a test request on the local bus, as your session at the
   terminal, and shows its answer, or why there's none with the end of
   its log. A request whose own turn failed (its log's line for that
   request says so) is a failure, not an answer: the screen says the test
   request FAILED, its service is stopped, and `b` goes back to the
   provider step (the agent is saved now, so from there you change it),
   `s` starts its service anyway, and Enter or Esc leave it stopped,
   until you start it from the dashboard or your next login starts it.
   When stopping fails, the screen says it may still be running. No
   answer at all (the bus couldn't be joined, didn't take the request,
   or no answer came within 180 seconds) is shown as a failure too, but
   its service keeps running: a first turn can be slow (a repository to
   clone, a cold model), and `b` still goes back to the provider step.

## Its signing key

The agent signs with a key only you and it can read, in its own GPG home
(`home/.gnupg`, 0700), with no passphrase, so it signs after any restart
with nobody to ask; if it leaks, that key alone is revoked. Its GPG home
never asks for a passphrase (`pinentry-mode error` in its `gpg.conf`), so
no pinentry window opens for it.

- **Make a subkey of my key:** pick one of your secret keys (`gpg -K`).
  When you save, Telchar runs `gpg --quick-add-key FPR ed25519 sign 1y`
  in your own GPG home, on this terminal, so your pinentry asks your
  passphrase. Only the new subkey is exported (`FPR!`), through a pipe,
  never a file: the agent gets a stub of your primary key (`sec#`) and
  that subkey's secret, nothing else. Telchar asks your passphrase once
  more, on the terminal, to take it off the agent's copy (`gpg --passwd`
  through gpg's loopback). It then prints the command to export your
  public key, to publish it again where your forge keeps GPG keys, since
  forges check the subkey through it.
- **Import a key file:** an armored secret key (`gpg --armor
  --export-secret-subkeys KEY!` makes one). Its signing key is imported
  the same way; the file is removed only if you say so.

Either way, before anything of the agent's is written, Telchar checks the
key by signing a test commit in a throwaway repository with the agent's
GPG home and git config and no terminal. If that fails, nothing is saved
(a subkey already made stays in your keyring; Telchar says how to remove
it). It then sets `user.signingkey SUBKEY!`, `commit.gpgsign true` and
`tag.gpgSign true` in the agent's git config. Choosing "you sign" later
removes the agent's GPG home.

On macOS, gpg keeps its sockets in the GPG home, and a socket's path has
at most 103 bytes, so an agent with a very long name can't have a key
there; the wizard says so.

## Its folder

Each agent lives in `agents/NAME` in Telchar's data folder
(`~/.local/share/telchar/agents/NAME`, or under `$XDG_DATA_HOME`):

| Path | What |
|---|---|
| `agent.json` | Its saved answers. |
| `home/` | Its `HOME`: its Telchar config (`home/.config/telchar/telchar.json` and `AGENTS.md`), its git config (`home/.gitconfig`), its saved keys and sessions, its GPG home (`home/.gnupg`) when it has a key, and Telchar's data folder, where its [build caches](#its-build-caches) are. |
| `secrets/` | Keys kept for it. |
| `workspace/` | Where it works when it has no repositories. |
| `worktrees/` | Git worktrees of its repositories, one per task, each on a branch of its own: `worktrees/REPO/TASK`, `REPO` being the repository's name in its list. (An agent saved by an older Telchar made them directly in `worktrees/`; `telchar headless sign` finds both.) |
| `agent.log` | Its service's output. |
| `last-failure.json` | Why its last request's turn failed, or why it stopped, for the dashboard; removed once a request that started after it ends well, and when it is saved or starts. |

Every folder is readable only by you (0700) and every file too (0600).
Telchar never writes any of it through a symlink: each folder must be a
real folder of yours, and files are replaced by renaming a new file over
them, so a link planted in their place is replaced, never followed.

The name is the agent's name on the local bus: lowercase letters, digits
and single dashes, starting with a letter, at most 48 characters. Names
are unique.

### Its build caches

Its commands keep package caches where every session's do
([Package caches](sandbox.md#package-caches), [D129](decisions/d129.md)):
in Telchar's own `caches/` folder, which for an agent is in its home
(`home/.local/share/telchar/caches`), kept between requests. Its
commands get the variables that put each tool's cache there (`GOPATH`,
`GOMODCACHE` and `GOCACHE`, `npm_config_cache`, `PIP_CACHE_DIR`,
`UV_CACHE_DIR` and the rest), so builds work with no `HOME=` in front of
them, and the agent's own `AGENTS.md` says so once its answers are saved
again. Nothing else in its home becomes writable, and `"caches": true`
counts as unset for an agent.

Cargo stays where it is, in the agent's home, so a Cargo build that has
to download crates is refused in an agent: the folders it would be
offered are in its home, which no answer opens. A `cargo` that rustup
runs finds no toolchain in an agent either, since `RUSTUP_HOME` follows
its `HOME`; a `cargo` installed on its own (such as Homebrew's) works for
builds that download nothing.

## Its answers: `agent.json`

Everything but `name` is optional; what's left out gets Telchar's
default.

```jsonc
{
  "version": 2,
  "name": "worker",
  "repositories": [                    // none: it works in its workspace
    {"name": "app", "path": "/home/me/code/app"},
    {"name": "lib", "path": "/home/me/code/lib", "leave_out": ["lib.jsonc"]}
  ],
  "default_repository": "app",         // one of the names; required with a list
  "parallel": 4,                       // requests at once, 1 to 16
  "provider": "provider",
  "base_url": "http://gateway.example.invalid:8080", // for Bifrost: its gateway
  "model": "model",
  "effort": "high",
  "agent": "build",
  "read_only": false,                  // --read-only (D97)
  "claude_tools": "claude",            // on claude-agent: "claude" or "telchar" (D96)
  "asks": "sender",                    // or "auto": approve everything no rule denies (no checks),
                                       // or "auto-mode": auto mode's classifier decides (D113)
  "tailbus": true,                     // also on tailbus as NAME@machine (D126); left out when off
  "deny": [{"action": "shell", "resource": "git push --force*"}],
  "steps": 400,
  "websearch": "off",                  // a web search mode, or "off"
  "sandbox_write": ["~/scratch"],
  "mcp": ["fs"],                       // your MCP servers it gets, by name
  "mcp_secrets": ["fs"],               // those whose secrets were copied into secrets/
  "skills": ["/home/me/skills"],
  "git": {"name": "Worker", "email": "worker@example.com", "signoff": true},
  "signing": {"by": "user", "profile": {"name": "Me", "email": "me@example.com",
              "key": "KEYID", "gnupghome": "/home/me/.gnupg", "program": "gpg"}},
  "path": "/opt/homebrew/bin:/usr/bin:/bin",
  "classifier_login": "judge"          // its sign-in for auto mode's classifier's provider (D113)
}
```

- **`repositories`**: each one's name (the agent name rule, unique) and
  its real path, as the wizard checked it; see
  [Its repositories](#its-repositories). `leave_out` names your per-repo
  files that match it but aren't copied for it.
- **`default_repository`** is one of the names; **`parallel`** is 1 to 16
  (default 4), and takes effect with D110's third stage (one request at a
  time until then). An agent with no repositories runs one request at a
  time.
- **Version 1** (an older Telchar's) had one `"repository"`. It's read as
  a list of one, named from its folder (`repo` when the folder's name
  can't make one), its default, with a limit of 1, so the agent behaves
  as before. The file isn't rewritten until the wizard saves it, as
  version 2. Version 2 also writes `"repository"`, as an object saying
  where it moved, so that an older Telchar (which reads `"repository"` as
  a path and doesn't check the version) fails to read the file rather
  than running the agent in its `workspace`; Telchar drops it when
  reading and writes it again.
- **`signing`** is one of:
  - `{"by": "user", "profile": {...}}`, the default: the agent commits
    unsigned, and you sign its work afterwards as the profile (name,
    email, key, GPG home, `gpg.program`; empty ones are your own git
    config's) with
    [`telchar headless sign NAME`](headless.md#signing-an-agents-work-telchar-headless-sign);
  - `{"by": "agent", "subkey": "FINGERPRINT"}`: it signs with that key
    in its own GPG home (`telchar headless sign` refuses such an agent:
    there's nothing to re-sign).
- **`base_url`** becomes `providers.PROVIDER.settings.baseURL` in its
  config.
- **`mcp_secrets`**: for each of these servers, every `{env:VAR}` and
  `{file:PATH}` in its definition reads a copy in `secrets/`
  (`mcp-SERVER-VAR`, or `mcp-SERVER-FILENAME`) instead.
- **`agent`**: one of yours (from your `telchar.json` or its `agents/`
  Markdown files) is copied into its config.
- **`tailbus`**: also on tailbus ([On tailbus too](#on-tailbus-too)).
  Left out of the file when off. An older Telchar keeps it as an answer
  it doesn't know, writes it back unchanged, and runs the agent off
  tailbus, as it always did.
- **`classifier_login`**: the provider whose sign-in in the agent's auth
  store the wizard saved for auto mode's classifier, not for its own
  model ([Sign in for auto mode's classifier](#the-wizard)). Saving the
  answers removes that sign-in from the store once the classifier no
  longer needs it; the key itself is only in the store.
- **Fields a newer Telchar saved** are kept as they are when the answers
  are saved again.

**Settings are applied when the answers are saved,** not each time the
agent starts. Saving writes, from `agent.json`:

- `home/.config/telchar/telchar.json`: the model (`provider/model#effort`),
  the agent, the deny rules, the step limit, web search, the sandbox's
  write folders (a request adds its own worktree and its repository's
  `.git`: [Its requests](#its-requests)), the chosen MCP servers (copied from your
  own config, with `{env:...}` and `{file:...}` left as written, so no
  secret is copied) and provider (through an allowlist, without its key:
  [Its provider entry](#its-provider-entry)), skills, Claude Code's tools setting, and `"bus":
  true`, `"tailbus": false` (an agent on tailbus joins it itself, from
  its answers, so no other session reading this config does); with `"asks": "auto-mode"`, a copy of your
  global `autoMode` (see [Its asks](#its-asks));
- `home/.config/telchar/AGENTS.md`: its repositories and the default,
  that Telchar makes a worktree for each request under
  `worktrees/REPO/TASK`, on the branch `NAME/TASK`, and removes it when
  it's left clean, never work in another folder, name the repository and
  branch in the answer, sign off when
  asked, and, when you sign, commit unsigned and never push;
- `home/.config/telchar/projects/`: copies of your per-repo config for
  its repositories (see [Per-repo config](#per-repo-config));
- `home/.gitconfig`: its git name and email, and `commit.gpgsign` and
  `tag.gpgSign`, `false` when you sign and `true` (with `user.signingkey`)
  when it has a key.

These files are rewritten whenever the answers are saved, so change
`agent.json`, not them; in its `telchar.json`, only what [Its provider
entry](#its-provider-entry) says is kept.

### Its provider entry

Saving an agent again rewrites its config from the answers, but a
setting of its provider set by hand in its own `telchar.json` (a header
the gateway needs, say) is kept: what differs from the config its
answers made last, which is kept beside it (`config.generated.json`).
What's kept passes the same allowlist as your own entry below, so a key
or a secret-looking header never is, and the settings the answers own
(`api`, `baseURL`, `openaiBaseURL`, `tools`) never are. What the answers
give wins, and a setting the answers or your own entry dropped goes. An
agent saved before this copy was kept keeps whatever of its provider
entry passes the allowlist, once.

The agent's config gets your config's entry for its provider through an
allowlist, as auto mode's classifier's provider does ([Its
asks](#its-asks)): no key is copied, and its key comes from its own
sign-in (its auth store) or its own environment, never from text in its
config. Kept, as for the classifier: `name`, `local`, `protocol`, `env`
(the variables' names) and `models`, and the settings that say where
and how to reach it. Kept besides, because the agent's own requests and
sign-in need them:

- `apiKeyHeader`, when it's a plain header name: the key from its store
  goes in that header;
- `clientId`, `oauthScope` and `register`: its own browser or device
  sign-in reads them;
- the settings `quota` and `cache`;
- `headers`, one by one: a header is copied when its name doesn't look
  secret and its value reads no variable or file, doesn't start with
  `Bearer ` or `Basic ` and doesn't look like a key (`sk-…`, 32 or more
  hex digits, or 40 or more base64 characters mixing digits and both
  cases). A name looks secret when it has `auth` in it
  (`Authorization`, `cf-aig-authorization`, `X-Auth-…`), ends in `key`,
  `token` or `secret` (`x-api-key`, `api-key`), has `apikey`,
  `password`, `credential`, `cookie` or `bearer` in it, or is the
  entry's own `apiKeyHeader`. **A key in a harmlessly named header with
  a harmless-looking value is copied:** name such a header plainly (say
  `X-Gateway-Key`), or put the key in the agent's store and name its
  header with `apiKeyHeader`;
- `body`, `options`, `cache`, `compaction` and `compatibility`, and each
  model's `body`, `options` (also spelled `settings`) and `variants` (its
  effort levels), at any depth without: a field whose name says it holds
  a credential (`apiKey`, `secret`, `password`, `authorization`,
  `credential`, `cookie`, any name ending in `token` or `key` except
  `prompt_cache_key`, `cache_key`, `idempotency_key` and the like; never
  a count such as `max_tokens`), a header that isn't copied by the rule
  above (as an object or a list of `[name, value]` pairs), a value that
  reads the environment or a file; and with every URL's userinfo, query
  and fragment taken off;
- `swap`, whole, unless anything in it reads the environment or a file,
  has `key`, `pass`, `token`, `secret`, `auth` or `bearer` in it (any
  case), passes `-u user:password` (a `-u` whose next word has a colon),
  or looks like a key as above: then all of it goes, never part of a
  command.

Left out: `apiKey`, Snowflake's `token`, Vertex's `accessToken`, SAP's
`serviceKey`, `queryParams`, and every other value that reads the
environment or a file. A key read from a variable, `"apiKey":
"{env:VAR}"` (or SAP's `serviceKey`, Snowflake's `token`), becomes `VAR`
in `env`, so an agent whose service environment sets `VAR` still has its
key. SAP AI Core reads a service key saved as its key in the agent's
store when `AICORE_SERVICE_KEY` and `settings.serviceKey` aren't there,
so the wizard offers your `serviceKey` for its store as it does `apiKey`.
Vertex's `accessToken` is a short-lived token, never one to copy.

The review says what went in and what didn't, by name, never a value:
`Headers` lists every header copied; `Not copied` lists what of your
entry is left out, nested fields included (`headers.Authorization`,
`body.user_token`); and `Its key` lists what was left out that may be a
credential the provider needs (each header left out, each query
parameter, Vertex's `accessToken`), and says when the agent has no key
of its own because the one your config gives wasn't saved.

Agents saved before this keep the entry copied then, key included,
until the wizard saves them again: then the entry is rewritten through
the allowlist, and the key your config gives is offered for its store.

## Its repositories

A repository is checked when the wizard adds it, again when the answers
are saved, and on the dashboard: it must exist, still be at the real path
saved (not moved, nor replaced by a symlink since), and be a git
repository's top folder with `.git` a real folder (not a linked
worktree's or a submodule's `.git` file, nor a symlink). It can't be `/`,
your home folder or a folder above it (such as `/Users`), nor in the
agents' folder or a folder that holds it, judged on its real path, so
also through a symlink. (A symlink inside it that leads to your home
folder doesn't make it a folder above home.)

Every entry is checked again, the same way, for each request that uses
it.

### Its requests

A request names one of its repositories in its `repo` field, by name or
by path (its folder, or a folder inside it), and can name a worktree in
`task` ([The local bus](bus.md#naming-a-repository)); with no `repo` it
works in the default ([D110](decisions/d110.md)). For each request, before
any turn:

1. **The sender is checked first:** a local bus request must come from
   one of your foreground sessions, and the agent's `bus_receive` rules
   (`tailbus_receive` on tailbus, by the sender's address) must take it
   from that sender. A sender they refuse, by a deny or by an ask nobody
   can answer here, is answered only "Refused by the receiving session.",
   whatever its request names: it never learns the agent's repositories,
   or whether the one it named is there
   ([#439](https://github.com/reka18/telchar-code/issues/439)).
2. **The repository is checked:** a name must match an entry exactly; a
   path must be an entry's folder (the same folder, also through a
   symlink) or a real folder inside one, not in its `.git`. Anything else
   (a repository not on the list, `~/` or a relative path, which the
   sender resolves) is refused with `Refused:`, the reason and the list,
   and nothing runs.
3. **Telchar makes the worktree,** under `worktrees/REPO/TASK`, from the
   repository's default branch (`origin/HEAD`, else `main` or `master`),
   on a new branch `NAME/TASK`. `TASK` is the request's `task`, or made
   from its first words (`fix-the-date-test`, then `-2` and so on when
   that's taken). A `task` that names a worktree already there carries on
   in it, even while another request works in it (as two Claude Code
   sessions can share a worktree); one that isn't this
   repository's worktree, or isn't on the agent's branch for that task
   (`NAME/TASK`), is refused. A `task` whose branch `NAME/TASK` is there
   without a worktree (you signed it and removed the worktree, say) gets a
   new worktree on that branch, carrying on from its work. A request
   naming a folder inside the repository starts there.
4. **The sender is told** in a progress note: the repository (and that
   it's the default, when the request named none, with how to name
   another), the worktree and its branch.
5. **The turn writes only** that worktree and the repository's `.git`
   (where its commits go), besides the agent's own write folders; each is
   checked again at every command to still be that folder, not a symlink,
   and the project root is checked like the other write folders. This is
   Telchar's sandbox, so it doesn't hold on the `claude-agent` provider
   with Claude Code's own tools (`"claude_tools": "claude"`), whose
   commands Claude Code runs under its own rules
   ([D96](../DECISIONLOG.md#d96)).
   It runs in a session of that repository no other request runs in now:
   the one that last worked in its worktree, else the repository's most
   recent free one, else a new one, as Claude Code's `--continue` takes
   the folder's most recent session and each parallel session is its own.
   (An agent saved with one repository keeps its session, which becomes
   that repository's.) Your per-repo config for the repository applies.
6. **Afterwards,** a worktree left clean, with no commits on its branch,
   is removed with its branch; one with work stays for you to review and
   [sign](headless.md#signing-an-agents-work-telchar-headless-sign).
   A worktree another request still works in is kept until that one
   ends, as is a locked one.

**Locks.** As Claude Code does for a background session's worktree,
Telchar locks a request's worktree with `git worktree lock` while the
request runs (the reason reads `telchar NAME request PID`) and unlocks it
when the last request working there ends, so `git worktree remove` and
cleanup leave it alone. When the agent starts, it releases the locks its
own exited processes left; it never touches a lock of a running process,
another agent's, or one you set. `telchar headless sign` reports a locked
worktree instead of signing it and locks each worktree while it
re-signs it; the wizard keeps a locked worktree when it removes a
repository's.

### Requests at once

An agent with repositories runs several requests at once, up to its
limit (`parallel`, default 4, at most 16), as Claude Code runs background
sessions in parallel ([D110](decisions/d110.md)):

- **Each running request has its own** worktree, session, write folders
  and asks: what would ask goes to that request's sender, and its answer
  goes back to it alone. A permission its sender allows "for this
  session" covers that sender's later requests, never another sender's.
  Requests for one repository run in different sessions; two naming the
  same `task` share its worktree, which stays until the last one ends.
- **Over the limit, a request waits its turn,** in the order requests
  came. Its sender gets a progress note that it's
  queued and where in line ("next in line", "3rd in line"); the note
  that says where it works comes when it starts. Its sender and its
  repository are checked when it comes, and again when it starts, in
  that order: the receive rules first, so a sender they refuse by then
  gets only "Refused by the receiving session."
  ([#478](https://github.com/reka18/telchar-code/issues/478)). The rules
  are the agent's as it started, with the approvals saved for it read
  at each check; saving its answers in `telchar headless` restarts it,
  and the local bus requests that waited are checked against the new
  rules when they come again (tailbus ones are answered "not taken").
- **Turns from other agents are limited as a session's are**
  ([D125](decisions/d125.md)): at most 30 requests and responses start in
  any 10 minutes for the agent as a whole. A request is checked when it
  comes (its sender and `bus_receive` first, then whether there's room,
  then its repository), so one that would be refused is answered at
  once and never waits; one taken waits, in
  order, and starts as there is room, counted as it leaves that wait and
  checked again then if it waited (its sender, then its repository, as
  above). The agent's log says when they wait.
  At most 50 wait, requests and responses alike, the agent's own line
  included: past that a request is answered at once ("Not taken: …"),
  but a response to a request the agent sent still waits its turn (#397),
  and one that came five requests or more along a chain ([the local
  bus's limits](bus.md#limits)) is answered so too. A cancel of one
  waiting gives its place back. When the agent stops, what waits stays
  in the bus's mailbox for when it's back.
- **A cancel** of a waiting request takes it out of the line; of a
  running one, stops only that request.
- **The agent's entry on the local bus** says `working` while anything
  runs and `idle` when nothing does, with how many run and wait
  (`working · 2 running · 1 queued`), without the limit, as Claude Code's
  agent view shows its sessions.
- **Stopping the agent** (`s` on the dashboard, its service stopped, a
  reboot): a running request is answered that the agent shut down before
  it finished, its worktree kept or removed as usual; the agent gives
  them up to a minute (its service waits 75 seconds before a hard kill).
  A waiting request never starts and isn't answered: it stays in the
  bus's mailbox and runs when the agent is back. None is lost.

An agent with no repositories runs one request at a time in its
`workspace`, which keeps no two apart. Its turns from other agents are
limited the same way: at most 30 in any 10 minutes, with at most 50
waiting ([D125](decisions/d125.md)).

### Per-repo config

Your [per-repo config](configuration.md#per-repo-config) applies to an
agent's repositories as it does to your own sessions there: each
`projects/*.json[c]` file whose `path` matches a repository is copied,
with its `agents/`, `modes/` and `commands/` folders, into the agent's
config folder (`home/.config/telchar/projects/`, named
`REPO--FILE`) when you save the agent. The copy's `path` is set to where
the agent works in that repository: the repository itself, its worktrees
(`worktrees/REPO/*`) and, for an agent with that repository alone, an
older Telchar's worktrees (`worktrees/*`). Two files whose copies would
get the same name (in any case) are refused, never one written over the
other. The agent never reads your config
folder, so a change to your file reaches it the next time you save it.
The review lists which files apply to which repository; you can leave one
out.

A copy can only tighten what the agent may do:

- the agent's deny rules become policy statements too, which no
  repository's permission rules or policies can lift;
- `sandbox` (its write folders), `bus`, `tailbus`, `remote`,
  `repo_warning`, `worktree`, a provider's `swap`, `shell.env.pass` and the settings
  only your global file may set are left out of the copy, and saving says
  so;
- read-only, "ask the sender" and the protected paths aren't config, so a
  copy can't change them.

Its permission rules, model, MCP servers, agents and the rest apply. Its
`{env:…}` is copied as written, so it reads the agent's own environment;
so is a `{file:…}` with an absolute or `~/` path (`~` is then the agent's
home). A relative `{file:…}`, which you'd have read from your `projects/`
folder, is made absolute against it, so the copy reads the same file,
and saving says so. The agent's deny rules that start with `~/` are
written as policies with `~` spelled out as the agent's home, as a
policy's pattern is matched as written. Git identity and the signing profile stay the
agent's.

## What it runs: `telchar __agent`

The service runs `telchar __agent NAME`, a hidden subcommand. It reads
`agents/NAME/agent.json` and then:

- sets `HOME` to the agent's `home`, `GNUPGHOME` to its GPG home when it
  has a key (and never passes yours on otherwise), and `PATH` to the one
  saved with it;
- sets `TAILBUS_AGENT` to its name when it's [on tailbus
  too](#on-tailbus-too), and clears it otherwise; passes on where your
  tailbus folder is (`TELCHAR_USER_TAILBUS_HOME`); clears the variables
  that would point it at your config, data or session database
  (`XDG_*_HOME`, `TELCHAR_CONFIG_DIR`, `TELCHAR_DB`), so it finds its own
  under its `HOME`;
- runs `gpg-connect-agent /bye` first when it has a key, so its
  `gpg-agent` is up before the first commit;
- runs the headless session, the same code as `telchar --headless --name
  NAME`, in-process, with the model, agent, read-only and asks settings
  its answers give, in its `worktrees` folder, or its `workspace` without
  repositories (the log shows it as the flags it amounts to);
- is on the local bus under its name whatever its config or
  `TELCHAR_BUS` say. That holds for this process only: the commands it
  runs keep the variable as it is. It joins tailbus only when it's on
  tailbus too; `telchar --headless` run by hand never does.

It logs one line per request to `agent.log`, and continues its session
after a restart.

## Its login service

Each agent has its own login service, as the
[phone host](background-sessions.md) has:

- **macOS:** a launchd agent,
  `~/Library/LaunchAgents/com.skepticdogsoftware.telchar.agent.NAME.plist`;
- **Linux:** a systemd user service,
  `~/.config/systemd/user/telchar-agent-NAME.service`.

It starts at login, restarts when it fails, and writes to the agent's
`agent.log`. It passes on the saved `PATH`, a UTF-8 `LANG`, and where your
data, state and service folders are, so `telchar __agent` finds the agent
whatever environment the service manager gives it, your tailbus folder
(`TELCHAR_USER_TAILBUS_HOME`, [On tailbus too](#on-tailbus-too)), and, for
an agent [on tailbus too](#on-tailbus-too), `TAILBUS_AGENT=NAME`. `telchar
headless` installs, starts, stops and removes it, and rewrites it when
tailbus is turned on or off.

## What no agent can change

No agent may change these, the headless agent itself included, even with
a rule allowing it or every ask approved (`--auto`):

- the agents' folder `agents/`, every agent's answers, home, config,
  `secrets`, GPG home and log, and making a new agent there;
- every agent's login service.

Each agent's `workspace` and `worktrees` are left out, since that's where
it works; the folders themselves (removing them) are not. A path inside
them that leads to something protected, through a symlink, is still
refused.

They join [the host's files](permissions.md#the-hosts-files), so the same
checks cover them on every route: Telchar's write, edit and patch tools,
shell commands that write to them, a request to let commands write a
folder holding them, and the hook Claude Code runs when it uses its own
tools ([D96](../DECISIONLOG.md#d96)). Otherwise an agent could loosen its
own permissions or give itself a key.

The hook Claude Code runs keeps these carve-outs on every route, for
every agent, one made later included. An agent on Claude Code's own
tools also gets Claude Code's deny rules for them, which are narrower:
there only its own `workspace` and `worktrees` stay open, and every
other agent's folder is denied whole, that agent's `workspace`
included. Another agent made later, or a new file in the agent's own
folder, is covered by the hook alone. See [Claude Code's own
tools](permissions.md#claude-codes-own-tools) for how.

## Whom it answers

A headless agent answers only your **foreground sessions on this
machine**: the interactive UI, and the
[background sessions](background-sessions.md) your phone started, which
the phone host runs. A request from another headless agent, a `telchar
run`, or anything that doesn't say what it is, is answered with a refusal
that says why, and never starts a turn.

Each session says what kind it is (`interactive`, `background`,
`headless` or `run`) when it joins the local bus, the broker stamps it on
every message the session sends, and `telchar bus peers --json` shows
it (`kind`). It is
what each Telchar session says of itself, not a proof: the bus is yours
alone, so it keeps your own sessions apart, not someone else's.

Without [tailbus](#on-tailbus-too), reaching an agent from another
machine goes through a foreground session there that is on tailbus, which
passes the work on over the local bus. That still works with it.

## On tailbus too

An agent can also be on [tailbus](tailbus.md) as `NAME@machine`
([D126](decisions/d126.md), replacing [D118](decisions/d118.md)): the
wizard's *Also on tailbus* step, or `t` on the dashboard. It's off unless
you choose it, per agent.

- **How:** its service runs with `TAILBUS_AGENT=NAME`, so the agent runs
  tailbus's own MCP server (`tailbus mcp`) and holds the name for as long
  as it runs, as a foreground session does. tailbus keeps no headless
  service of its own: Telchar's is the only one. If joining fails (the
  daemon is down, say), its log and its dashboard row say why, and it
  serves the local bus only. Once on, if waiting for messages keeps
  failing (tailbus's daemon restarting, say) or tailbus turns out too old
  to send messages Telchar can act on, its log says so once and its row
  says `not on tailbus` with why; it keeps trying (starting tailbus's MCP
  server again after a minute of failures, and every 5 minutes while
  tailbus is too old) and is back `on tailbus` as soon as messages come,
  without a restart (#511).
- **Your tailbus, not one in its home:** the agent's `HOME` is its own,
  so tailbus would look for its daemon's socket inside it. Its service
  names your tailbus folder instead, found as tailbus finds it when the
  wizard or `t` writes the service, from your environment:
  `$TAILBUS_HOME` (or `$ACRBUS_HOME`, which tailbus still reads), else
  `$XDG_STATE_HOME/tailbus`, else `~/.local/state/tailbus` (a relative
  path, which a service can't carry, is passed over). The tailbus server
  the agent starts gets it as `TAILBUS_HOME`, and so does a tailbus server
  in the agent's own config that doesn't name a folder itself. With
  `TAILBUS_HOME` set, tailbus reads its `config.toml` from that folder too,
  not `~/.config/tailbus/config.toml`: if you keep one there, move it,
  or set `TAILBUS_HOME` in your own environment so both agree. An agent
  whose service names none (set up by 1.2.0) uses tailbus's rules over
  the service's own environment in your account's home, usually
  `~/.local/state/tailbus`, so it works after an upgrade without running
  the wizard again; one that keeps tailbus elsewhere is set right by
  running the wizard, or `t` off and on. The folder stays guarded from the agent as tailbus's store: its
  database and files ask, and only its socket is reachable, as for any
  session.
- **Who may send it work:** any peer on the tailnet that tailbus
  delivers from. The tailnet is the boundary. Its `tailbus_receive`
  rules still apply, by the sender's address, and come first: a peer they
  refuse is answered only "Refused by the receiving session.", whatever
  its request says, before any of the checks below (#439). Local bus
  requests still come only from your foreground sessions on this machine.
- **Which repository:** tailbus carries no `repo` or `task` field, so a
  tailbus request names them in its first lines, before the request
  itself:

  ```text
  repo: app
  task: fix-date-test
  Fix the date test.
  ```

  Each is optional and at most once, in any case (`Repo:` too), after any
  blank lines; the first other line ends them, and the rest is the
  request (its worktree is named from it). `repo` is a name from the
  agent's list, or a path on the agent's machine, absolute, to one of its
  repositories or a folder inside it, checked as a local bus request's is
  ([Its requests](#its-requests)); none means the default. One it doesn't
  have is refused with `Refused:`, the reason and the list, with no turn,
  and so is a first line that looks like one but isn't (`repo:` with
  nothing after it, a second `repo:`, `repository: app`, `repo = app`):
  it never quietly means the default. So is a request that names no
  repository in its first lines but has a line further down starting with
  `repo:`, or with `task:` and a single word (`task: fix-it`), in any
  case and after spaces, such as one after an introduction: it's refused
  before any worktree is made, with the reason (the line, cut to 80
  characters), the list and an example of the right form. `Task:`
  followed by several words ("Task: fix the flaky date test") is prose,
  and a line in a fenced code block (```` ``` ```` or `~~~`) is the
  request's own text; neither counts. An agent with no repositories
  refuses such a request as it does one naming a repository at the top. A request run in the default is told so in its progress
  note, with how to name another (`repo: NAME` as its first line). An agent with no repositories
  refuses a request that names a repository or a task, as on the local
  bus ([D110](decisions/d110.md)). Its sender is told where it works in a
  progress note, as on the local bus, and the turn is told its
  repository, worktree and branch as context on its session (tailbus's
  frame has no place line), taken off after the turn.
- **Always answered:** the model answers with `tailbus_msg_send`, or its
  final reply is sent, starting with the step-limit line when the turn
  stopped there ([D117](decisions/d117.md)); a refusal is sent at once.
  On Claude Code's own tools, its background agents keep the request open
  until they end, with a progress note saying it waits
  ([D109](decisions/d109.md)), as a local bus request's do; the same
  holds for a session started with `tailbus @NAME telchar`.
- **Cancels:** a tailbus `cancel` calls off a request only when it comes
  from that request's sender, and only a tailbus request.
- **The limits are shared:** a tailbus message carries no hop count, so
  it starts as one that has come one request along a chain
  ([D125](decisions/d125.md)), and the agent's 30 turns in 10 minutes
  and 50 waiting count both transports together, in arrival order. A
  response to a request the agent sent with `tailbus_msg_send` passes
  the cap, once.
- **Never your intent:** a tailbus request is another machine's words, so
  auto mode never counts it as yours ([D113](decisions/d113.md)).
- **Stopping:** a running tailbus request is told the agent was shut
  down; each one still waiting is answered at once, "Not taken: this
  session closed before this request's turn came. Try again when it is
  back." (#397). Local bus requests still wait in the bus's mailbox.
- **Its asks** go to the tailbus sender ([below](#its-asks)).
- **Marked handled:** what the agent deals with is marked handled on
  tailbus, so `tailbus status` doesn't keep counting it as open: a request
  by its answer (or its refusal), a notice and a response when their turn
  ends, and a progress note, an answer to an ask and a cancel as soon as
  they're dealt with, each with `msg_ack` (#505). tailbus marks those
  itself only for a session whose turns it sees end, which a session over
  MCP isn't. A notice or response whose turn the agent was stopped in
  stays open, and tailbus hands it over again when the agent is back. Each
  `msg_ack` is given up after 10 seconds when tailbus doesn't answer, and
  stopping waits at most 10 seconds for the ones still queued. Two kinds
  stay open, so they still count there: an ask from a peer (on a request
  the agent sent), which can't be shown here, so it's logged and lapses at
  the sender, as tailbus tells a session with nobody at it to do (an
  answer would say a person dismissed it); and a message set aside unread
  because a field holds a control character, since nobody read it and
  marking it would tell its sender it was handled (#507).

### tailbus's handoff limit

tailbus pauses an agent after a run of handoffs from other agents (6 by
default) with nobody typing in its session, and hands it nothing more
until someone types there. Nobody types in a headless agent, so it would
stay paused. Telchar never types a prompt for it, nor works around the
pause in any other way: the pause ends when tailbus ends it (#505).

- **What you see:** `agent.log` says once that tailbus paused it, that
  messages sent to it are kept by tailbus and come when the pause ends,
  and what ends it; the dashboard's row says
  `paused by tailbus's handoff limit`. While paused, the agent asks
  tailbus again every 30 seconds, with a short wait, so the end is seen
  within about half a minute. When tailbus hands it messages again, the
  log says so once, and the row is back to `on tailbus`.
- **Ending it for good:** list the agent in tailbus's `config.toml` on
  this machine (in `$TAILBUS_HOME` when that's set, else
  `$XDG_CONFIG_HOME/tailbus/config.toml` when that's set, else
  `~/.config/tailbus/config.toml`), then restart tailbus's daemon, which
  also ends a pause now:

  ```toml
  handoff_limit_exempt = ["NAME"]
  ```

  ```sh
  tailbus service install
  ```

  The setting needs tailbus 1.1.0 or later; an older one refuses to start
  with it in its config. The agent's own limits (30 turns in 10 minutes,
  50 waiting, [D125](decisions/d125.md)) still bound its loops.
- **Where you're told:** the wizard's *Also on tailbus* step and `t` on
  the dashboard say so when you turn it on, with the line for the agent,
  unless `tailbus status` marks it "exempt from the handoff limit"
  already, or say that it needs tailbus 1.1.0 when tailbus is older
  (`tailbus status` gives its version). An agent tailbus hasn't seen yet
  isn't listed there, so it gets the advice even if your config names it.
  Telchar never edits tailbus's config, and nothing a model reads names
  the setting.

**The risk you accept.** An agent elsewhere on your tailnet can send this
agent work and approve its asks, with nobody watching on this machine.
That's why it was off the network before ([D118](decisions/d118.md)), and
Claude Code never lets a sender approve for a worker. What limits it: it's
opt-in per agent, the tailnet is the boundary, its deny rules are never
asked, and it works only in its own repositories and worktrees.

## Its asks

What would ask while an agent serves a request (a permission, or a
question it asks with the `question` tool) goes to **the session that sent
the request**, over the local bus, and its user answers it:

- The interactive UI shows it as its usual permission prompt or question
  carousel, headed **requested by `NAME` (headless agent)** and saying
  it's about your request, whatever the session is doing (waiting for
  the agent's answer, say). A background session shows it wherever
  you're answering it: its terminal, or a phone with control of it.
- A permission can be allowed once or for the session, or declined with
  a reason. "Always" counts as "for this session": an answer from another
  session is never saved as a rule. A session approval is **that
  sender's**: it covers that session's later requests to the agent, as
  long as the agent runs, and no other session's. Another session's
  identical request still asks that session. As with Claude Code's own
  "don't ask again this session", it covers what "always" would allow.
  For a **fully literal shell command** it also covers that command
  itself, exactly as written: no `$` expansion (but `$?`), command
  substitution, backticks, process substitution, globs or `~`, no
  `eval`, `source` or `.`, and nothing written or reached only known
  when it runs; literal `VAR=value` assignments in front are fine. So
  such a command "always" can save nothing for (one that sets `HOME` in
  front, say, so where it goes is only known when it runs) isn't asked
  again either, later in the same request or in that session's later
  ones, and the prompt offers "for this session" for the command itself.
  Only the command's own text is granted so, never a folder: a command
  going into a folder "always" won't save (`/`, the home folder or above
  it) asks about that folder each time
  ([#453](https://github.com/reka18/telchar-code/issues/453)).
  A grant for writing covers reading the same. Nothing else is ever
  covered as written, and asks each time unless "always" would save a
  rule for it: a dynamic shell command (whose text doesn't decide what
  it runs), an automation, a watch event, a plugin's ask, `telchar
  headless sign`, the step limit ask and a relayed Claude Code prompt
  ([#450](https://github.com/reka18/telchar-code/issues/450)).
  On Telchar's own tools, a [secret file](permissions.md#secret-files) is
  asked about every time: no session answer covers it, whatever that
  sender granted before, and answering "for this session" to it allows it
  once ([#454](https://github.com/reka18/telchar-code/issues/454)). On
  the `claude-agent` provider with Claude Code's own tools, Claude Code's
  own rules decide for those tools ([D96](../DECISIONLOG.md#d96)).
- A sender started with `--auto` answers the agent's asks the way it
  answers its own: it approves every permission no rule of the agent's
  denies, without showing a prompt. (It can't answer questions, so they
  are cancelled.)
- The agent waits for the answer until the sender's user answers, the
  sender cancels (dismisses the questions, or calls off the request),
  the sender leaves the bus,
  the agent is stopped, or `remote.prompt_timeout` in the agent's config
  passes (30 minutes unless set; `0` waits for ever). Anything but an
  answer refuses, and the agent's model is told why. A prompt still open
  then closes, saying the agent stopped waiting.
- When the ask relays a Claude Code prompt and Claude Code withdraws it
  after the sender answered but before the answer reached Claude Code,
  the answer isn't used: the agent takes it back over the bus, and the
  sender's prompt says `NAME withdrew the prompt: nothing was answered.`
  (a phone gets `prompt_resolved` by `withdrawn`, named for the agent)
  ([#245](https://github.com/reka18/telchar-code/issues/245)). One that
  couldn't be written to the agent's Claude Code because it exited
  meanwhile says `NAME's Claude Code stopped before the answer reached
  it: nothing was answered.` (a phone gets `withdrawn` for it too). Either
  way, a "for this session" answer taken back grants nothing: the same
  request asks again.
- With `"asks": "auto"` (or `telchar --headless --auto`), a permission no
  rule denies is approved without asking, with no checks; questions still
  go to the sender.
- With `"asks": "auto-mode"` (or `telchar --headless --permission-mode
  auto`), [auto mode](permissions.md#auto-mode) decides, as Claude Code's
  `-p` runs it ([D113](decisions/d113.md)): what the agent's rules would
  ask goes to the classifier model. A blocked call isn't run, the model is
  told why and the turn carries on; the agent's log says `shell blocked
  by auto mode · <rule>`. After 3 blocks in a row or 20 in the session,
  auto mode pauses and what would go to the classifier asks the sender, as
  any ask does (after 3 in a row, unanswered for two minutes, it is
  blocked); the sender's approval resumes auto mode. Ask rules, secret
  files and `telchar headless sign` still ask the sender, and what the
  agent's rules deny is never asked.

  A check with no usable answer blocks too, and the log's next line says
  why: `Why auto mode's check had no usable answer:`, then the provider's
  error, a timeout, the output limit the answer stopped at, or the answer
  quoted. The provider's key, its header values (and the token in each)
  and secret-shaped text (Fireworks' `fw_…` keys included) are redacted
  first, then the quote is put on one line and cut to 500 characters.
  What a check cost counts in the agent's usage when an answer came,
  even one cut off at the output limit; a check that failed or timed out
  before its answer ended counts nothing, as no usage came back
  ([#457](https://github.com/reka18/telchar-code/issues/457)).

  A check the provider's own safety filter refused is blocked too, with
  `Not run · a safety check separate from auto mode refused its check
  because of earlier conversation content · it isn't about the action
  itself` and the line saying why. It doesn't count toward the 3 and 20
  blocks; 3 such refusals in a row pause auto mode on their own, and
  the next call asks the sender as after 3 blocks in a row
  ([permissions](permissions.md#auto-mode),
  [#487](https://github.com/reka18/telchar-code/issues/487)).

  **Each check the classifier allows gets a line too,** so the log says
  who allowed what: the tool, the classifier's model and the call as the
  check was shown it, such as `shell allowed by auto mode · judge/small ·
  "$ cargo publish --dry-run"`. It's written as the check decides,
  before the call starts, so a long command shows at once and one that
  stops the agent still shows; Code Mode's inner calls get theirs the
  same way, and every line keeps the order the checks ended in, blocks
  included. One call can need more than one check (a command that also
  reaches outside the project, say), and a later one can still block it:
  the line says that check allowed it, not that the call ran. A call
  that your rules or the fast path allow (reads, and edits inside the
  project) gets none, as the classifier wasn't asked. Terminal sessions
  show nothing for it
  ([#471](https://github.com/reka18/telchar-code/issues/471)).

  The call is redacted and cut as the reason above is: the classifier
  provider's key and header values, secret-shaped text, and credentials
  written into the command (a URL's `user:password@`, an `x-api-key`,
  `api-key`, `x-auth-token` or `private-token` header's value, curl's
  `-u user:password`, the value after a `--password`, `--token`,
  `--secret` or `--api-key` style flag). Redaction goes by shape, so
  **the log holds the commands themselves**, and a secret that looks
  like ordinary text stays in it. `agent.log` is in the agent's folder,
  which Telchar makes readable by you alone (`0700`, inside Telchar's
  own data folder, also `0700`); the administrator (root) can still
  read it, and so can anything running as you.

  **Its reply to the request it serves isn't checked**
  ([D113, amended](decisions/d113.md#amendment-2026-12-22-a-relayed-turns-own-reply-isnt-classified)).
  Telchar sends each request's sender the turn's final text itself,
  unchecked, so the model's own reply to that request goes without the
  classifier too, on the local bus and on tailbus alike:

  - a `bus_send` response or progress note whose `reply_to` is the
    request, naming no one or the request's sender in `to`, without
    `repo` or `task`;
  - a `tailbus_msg_send` whose `reply_to` is the request and whose `to`
    is its sender (a progress note's too), with nothing in
    `attachments`, `expects_reply` not set, and no other argument.

  It's judged as in Build mode, as taking the request in is: what the
  agent's rules deny is still refused. The model is still offered the
  reply tool, as a local bus agent always was. Anything else it sends (a
  reply to another request or to someone else, one with files attached
  or asking something back, and any new request) goes to the classifier.

  **Its auto mode settings are a copy of yours.** Saving the answers
  copies your global `telchar.json`'s `autoMode` into the agent's config:
  the classifier `model`, the `environment`, `allow`, `soft_deny` and
  `hard_deny` lists as you wrote them (`"$defaults"` included), and
  `disable`. A `{file:…}` in those lists is read when the copy is made,
  from your side (`~/` is your home, other paths are relative to your
  config folder), and the review names any file it couldn't read, which
  is copied empty. An `autoMode.model` written as `{env:…}` or `{file:…}`
  is refused: the agent's environment won't have it.

  When the classifier's provider isn't the agent's own and your config
  has an entry for it, that entry is copied too, through an allowlist:
  its `name`, `local`, `protocol`, `env` (the variables' names), its
  `models` without their `body`, `options` and `variants`, and from its
  `settings` only where and how to reach it (`baseURL`, `endpoint` and
  Bifrost's other URLs, without userinfo, query or fragment; `encoding`,
  `resourceName`, `apiVersion`, `useDeploymentBasedUrls`, `transport`,
  `discovery`, `region`, `profile`, `auth`, `project`, `location`,
  `accountId`, `gatewayId`, `account`, `deploymentId`, `resourceGroup`,
  `headerTimeout`, `chunkTimeout`, `tools` and `api`). Everything else is
  left out: `apiKey` and every other credential, `headers`,
  `queryParams`, `body`, `options`, `swap`, and any value that reads the
  environment or a file. So no key is copied: the agent needs its own
  sign-in for that provider unless it's local or needs no key, which the
  wizard asks for ([Sign in for auto mode's
  classifier](#the-wizard)) and saves in the agent's auth store,
  where its Telchar finds it when it calls the classifier. The review
  says when it has none: the sign-in was skipped, or is missing. The
  agent's own provider's entry goes through the same allowlist, with a
  few more fields its own requests need ([Its provider
  entry](#its-provider-entry)).

  The review names the classifier as the agent's Telchar will work it
  out, and shows its error when the model doesn't resolve. On Claude
  Code's own tools (provider `claude-agent`, its tools not set to
  Telchar's), Claude Code's own auto mode decides on Claude Code's tools
  with your Claude settings. Telchar's own tools beside them (the bus,
  MCP servers) go through Telchar's auto mode
  ([permissions](permissions.md#auto-mode)), and the same copy is made
  for them: `autoMode.model`, the rules, `disable`, and the classifier's
  provider entry with its sign-in step, as above. The review says both:
  Claude Code's own auto mode judges Claude Code's tools, and its
  `Telchar tools:` line names the classifier that judges the rest. With
  no global `autoMode` to copy, the agent's own model classifies its
  Telchar tools with Telchar's default rules; with `autoMode.model` not
  resolving they ask the sender; with `disable` set, auto mode is off.

  The copy is made each time the answers are saved, so after changing
  your `autoMode`, run `telchar headless` again to refresh it; choosing
  another asks setting removes it. The agent's config is its own global
  config (in its `HOME`), so the copy is read as yours is, and like the
  rest of its folder no agent can change it; `autoMode` in a per-repo
  copy, `$TELCHAR_CONFIG` or `$TELCHAR_CONFIG_CONTENT` is still ignored.

  With no `autoMode.model` to copy, the classifier is the agent's own
  model when its provider is Anthropic, Claude Code (`claude-agent`) or
  Fireworks. On any other provider auto mode isn't available: the agent
  runs as with `"sender"`, and its log says why when it starts (`not in
  auto mode, so what would ask goes to the sender: …`).
  `telchar --headless --permission-mode auto` run by hand reads your
  global `telchar.json`, `autoMode` included.
- In a turn no request started (a response to something the agent sent,
  say), what would ask is refused, as in any
  [headless run](headless.md#what-changes-without-a-person).
- On the Claude Code provider with its own tools, Claude Code's background
  agents keep running after the request's turn ([D109](decisions/d109.md)).
  The request stays open until they end: the sender gets a progress note,
  `waiting for 1 background agent`, their prompts and questions go to the
  sender as the request's own, and the turn Claude Code starts with their
  reports is the answer. Stopping the agent's service (in `telchar
  headless`'s dashboard) stops its background agents too, and says so. A
  change that needs a new Claude Code process waits until they end, a
  history change (an undo, a compaction) included; only the compaction
  after Claude Code rejected a prompt as too long, mid-turn, stops them,
  noting why.

**A tailbus request's asks** ([D126](decisions/d126.md)) go to its
sender over tailbus, as a tailbus `ask` (`ask_send`, about that request):
the sending session shows it to its user (a Telchar session as its
permission prompt or question carousel, a Claude Code session with its
question UI), and the answer that comes back (kind `answer`) decides it.
A permission offers allow once, allow for the rest of that session, or
reject; "always" counts as "for this session", for that sender only, and
nothing is saved as a rule. A session answer covers what it does over
the local bus: what "always" would allow, and a fully literal shell
command as written, for that sender's later asks in the same request and
its later ones, as long as the agent runs
([#450](https://github.com/reka18/telchar-code/issues/450)), and never a
secret file, which Telchar's own tools ask about every time
([#454](https://github.com/reka18/telchar-code/issues/454); on Claude
Code's own tools its rules decide, [D96](../DECISIONLOG.md#d96)). Only the sender asked can answer: an answer
from any other peer is ignored, and logged. `remote.prompt_timeout`
applies (30 minutes unless set), and the ask lapses then. For a
permission, anything but an answer refuses, with the model told why: a
reject or dismissal, no answer in time, the sender calling the request
off, the agent stopping, or tailbus refusing the ask. An answer counts
only when it comes in time, as on the local bus: one that comes after
the ask lapsed, after the prompt it relays was settled another way, or
as the request is called off or the agent stops is refused like those,
and a "for this session" answer then grants nothing
([#481](https://github.com/reka18/telchar-code/issues/481)). Questions with no
answer, for any of those reasons, reach the model as dismissed, as on
the local bus. With `"asks": "auto-mode"`, auto mode blocks what it would block
for a local request, and asks it passes on go to the sender; with
`"auto"`, permissions no rule denies are approved and questions go to the
sender. A local bus request's asks are unchanged.

The agent's own rules come first: what they deny is never asked. The bus
messages are described in [the bus's docs](bus.md#a-headless-agents-asks).

## At the step limit

Each turn takes at most the agent's step limit (`steps` in `agent.json`,
200 when empty), and a turn that reaches it stops there
([D117](decisions/d117.md)). Nothing goes on by itself: the sender (its
model, or you in a session you run) decides whether to spend more.

- **On Telchar's own loop,** the last step has its tools turned off and
  the model summarizes what's done, what isn't and what to do next, as
  in any run ([Step limit and resuming](headless.md#step-limit-and-resuming)).
  A tool it calls on that step anyway doesn't run.
- **The answer says it stopped.** Its first line is Telchar's, not the
  model's, followed by the model's summary:
  - with repositories: `Stopped at the step limit (200 steps). Send a
    follow-up with task NAME to carry on.`, `NAME` being the request's
    worktree (its `task`, or the one the agent made). When the request's
    repository isn't the agent's default, the line names it too (`with
    task NAME and repo REPO`), so the follow-up lands in the same
    worktree;
  - with none: `Stopped at the step limit (200 steps). Send a follow-up
    to carry on.`
- **To carry on,** send a follow-up request, with the same `task` (and
  `repo`) where there is one. It continues that worktree's session, with its history
  ([Its requests](#its-requests)), and the new turn gets a fresh budget.
- **On Claude Code's own tools** (`"claude_tools": "claude"`), Claude
  Code runs its own loop, so the agent's limit is passed to it as
  `--max-turns`, for headless agents only: your own sessions on Claude
  Code have no limit, as in its terminal. Only Claude Code stopping at
  that limit is a stop there: Telchar counts a whole Claude Code run as
  one step, so its own count never adds the line. There's no summary
  step: the answer is the stop line, then whatever Claude Code said
  before it stopped.
- **When Claude Code's background agents run on** after the turn stopped,
  the request stays open until they end, and the answer is what the turn
  their reports start says ([D109](decisions/d109.md)). Claude Code
  carried on there, so that answer has no stop line, even when the turn
  before it stopped at the limit.

On Telchar's own tools, a turn answered on its last step still counts as
stopped there, since its tools were off, and a limit of 1 stops every
turn at its first step.

## Calling a request off

A session calls off a request it sent an agent when its model calls
`bus_cancel` for it, or when you stop the turn that sent it (Esc or
Ctrl-C), or close the tab that turn runs in, while it's unanswered.
Quitting Telchar calls nothing off. Requests from earlier turns go on, since
they may be meant to run in the background, and a `bus_wait` that times
out calls nothing off (it only means no answer yet). The agent then:

- drops the request if it hasn't started it;
- otherwise stops its turn where it is, withdrawing an open ask (the
  prompt closes). What the turn already did stays done: nothing is
  undone;
- answers nothing; the next request is served as usual.

Only the session that sent a request can call it off.
