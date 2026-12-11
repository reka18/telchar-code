# Setting up headless agents: `telchar headless` (D101)

Status: planned; being built. Approved by the maintainer 2026-12-04
(design #173 merged). The four decisions below are his.

## Why

Setting up a headless agent today means reading [headless.md](../headless.md)
and typing its pieces by hand:

- its own `HOME` and config;
- a provider key saved with `--home`;
- permissions and the step limit;
- git identity;
- for signed commits, a GPG home, a subkey exported and imported, and an
  agent started outside Telchar at every start-up;
- then `tailbus @NAME telchar --headless` with the right flags.

Signing is the hardest part, and getting it wrong leaves an agent whose
every commit fails (as on a bridge on 2026-12-04: the home's git config
asked to sign with a key the home didn't have).

Two more things change for 1.0:

- **tailbus 1.0 removes bridges,** so `telchar bridge init`, which writes a
  bridge's config, has nothing left to set up.
- **Headless agents should stay off the network.** Only foreground
  sessions face tailbus; a headless agent works for them over the local
  bus (the maintainer, 2026-12-04).

## What was decided (2026-12-04)

The maintainer's answers:

1. **`telchar headless` starts a wizard of its own.** It sets the provider,
   model and effort, and everything else a foreground session can set for
   itself.
2. **Giving the agent a signing key is an option, and the wizard offers
   both ways:** make a subkey of the user's key, or import a key file.
3. **The default is no key for the agent.** It commits unsigned, and the
   user's foreground session reviews and signs the work with a sign
   command.
4. **Telchar runs each agent with its own login service,** as it runs the
   phone host ([D92](../../DECISIONLOG.md#d92)). tailbus doesn't run it.

## What the user sees

### `telchar headless`

```sh
telchar headless          # the dashboard; the wizard when there are no agents yet
telchar headless NAME     # the wizard for NAME: new, or change an existing one
```

It needs a terminal. With none, it says to run it from one.

**The dashboard** lists the agents. Each row shows:

- its name, and whether it's running;
- its provider, model and effort;
- its folder;
- how it signs: "unsigned, you sign", or the subkey's fingerprint.

Keys on the dashboard:

- **Enter** opens the wizard on that agent, with its current answers;
- **`n`** makes a new agent;
- **`s`** starts or stops it;
- **`l`** shows its log;
- **`u`** removes it. This removes its service, and keeps its folder
  unless you say otherwise.

### The wizard

One screen per step, each with today's answer pre-filled when changing an
agent. Esc goes back a step, and nothing is written until the last screen.

1. **Name.** The agent's name on the local bus: letters, digits and `-`,
   unique among the agents.
   - **The local bus only, always on** (the maintainer, 2026-12-04). It's
     how the user's sessions reach and control the agent, so there's no
     step to turn it off. The service runs it on the bus even with `"bus":
     false` or `TELCHAR_BUS=0` in its environment. Elsewhere those
     switches stay as they are.
   - **Never on tailbus.** The service clears `TAILBUS_AGENT`, and there's
     no option to register the agent there. Offering that option is to be revisited
     ([#174](https://github.com/reka18/telchar-code/issues/174)).
   - **It answers only the user's foreground sessions on this machine:**
     interactive or phone-started background sessions on the local bus
     (the maintainer, 2026-12-04). Requests from other headless agents or
     background runs are refused with a reason. Its asks (a
     permission, a question) go to the session that sent the request,
     whose user answers them.
   - **Reaching it from another machine goes through a foreground
     session.** The maintainer's example: on a second machine, a
     foreground Telchar session that is on tailbus (crucible) takes
     requests from this machine over tailbus, and passes work to that
     machine's headless agent (replacing the sk-work bridge, on Bifrost)
     over the local bus. Only foreground sessions face the network;
     headless agents never do.

2. **Its folder:** `agents/NAME` in Telchar's data folder, holding its
   `home`, `workspace` and `secrets`, each readable only by the user.
   Everything about the agent lives there: config, auth, sessions, GPG
   home and log.
3. **Where it works:** a repository. The agent works in **git worktrees**
   of it (the maintainer, 2026-12-04): one per task, on a branch of its
   own, under `agents/NAME/worktrees/`. Its branches are therefore in the
   user's own repository, apart from the user's checkout, with nothing to
   fetch. With no repository, it works in its own `workspace`. The home
   folder and `/` are refused, as `telchar run` refuses them.
   [D110](../decisions/d110.md) replaced "a repository" and "one request
   at a time" with a list of repositories and a limit
   ([headless-repositories.md](headless-repositories.md)).
4. **Provider, sign-in, model and effort.** These carry over from `telchar
   bridge init`:
   - providers, with untested ones tagged;
   - Bifrost's URL, then its virtual key;
   - a key pasted or read from an environment variable, never shown,
     saved 0600 in `secrets`;
   - for `claude-agent`, a Claude Code token from `claude setup-token`;
   - OAuth into the agent's own auth store;
   - models newest first, then that model's own effort levels.
5. **Agent and mode:**
   - the agent: build, plan, review, or one from the user's config;
   - **read-only** ([D97](../../DECISIONLOG.md#d97)): on or off;
   - for `claude-agent`, Claude Code's own tools or Telchar's
     ([D96](../../DECISIONLOG.md#d96)).
6. **What it may do without asking.** Headless, an ask goes to the agent
   that sent the request, and is refused when nobody can answer.
   - **Asks:** "ask the sender" (the default) or "approve what no rule
     denies" (`--auto`), with a plain warning about the second.
   - **Never:** paths or commands it must never touch, as `deny` rules
     (with a few offered, such as `git push --force` and `rm -rf`).
   - **Step limit.** A turn that hits it stops and says so, and a
     follow-up carries on ([D117](../decisions/d117.md)).
   - **Web search** choice, and **sandbox write folders.**
   - **MCP servers and skills** from the user's own config: pick which the
     agent gets. Their secrets are copied into `secrets` only when the
     user says so.
7. **Identity and signing:**
   - **Git name and email,** defaulting to the user's global git config.
   - **DCO sign-off** (`-s`): yes or no. Yes writes the rule into the
     agent's `AGENTS.md`.
   - **Signing**, one of:
     - **You sign (the default).** The agent commits unsigned and never
       pushes. Its config sets `commit.gpgsign false`, so Telchar's rule
       ([D15](../../DECISIONLOG.md#d15)) doesn't stop it. Its `AGENTS.md`
       says to commit on a branch, leave it unpushed, and name the branch
       in its answer. See [the sign command](#the-sign-command).
     - **Make a subkey of my key.**
       1. The wizard lists the user's secret keys (`gpg -K`) and the user
          picks one.
       2. It runs `gpg --quick-add-key FPR ed25519 sign 1y` in the user's
          own GPG home. The user's pinentry asks the passphrase, in the
          user's terminal.
       3. It exports only that subkey (`FPR!`) through a pipe, never a
          file, and imports it into the agent's own GPG home
          (`agents/NAME/home/.gnupg`, 0700).
       4. It removes the passphrase from the agent's copy (the
          maintainer, 2026-12-04). The copy sits in a home only the user
          can read, so the agent signs after any restart; if it leaks, the
          subkey is revoked alone.
       5. It sets `user.signingkey SUBKEY!`, `commit.gpgsign true` and
          `tag.gpgSign true`.
       6. It reminds the user to publish their public key again (it
          prints the command), since forges verify the subkey through it.
     - **Import a key file.** The user names an armored secret key file,
       and the wizard imports it the same way and sets the same config.
       The file isn't deleted unless the user says so.
   - With a key, the wizard **checks it** by signing a test commit in a
     throwaway repository with the agent's environment, and no terminal,
     before it saves anything.
8. **Review.** The answers, the files it will write, and the exact command
   the service will run. Enter writes them, installs the service and
   starts it. The wizard then sends the agent a test request on the local
   bus and shows its answer.

### The service

One login service per agent, installed and removed only by `telchar
headless`:

- **macOS:** a launchd agent,
  `~/Library/LaunchAgents/com.skepticdogsoftware.telchar.agent.NAME.plist`.
- **Linux:** a systemd user service,
  `~/.config/systemd/user/telchar-agent-NAME.service`.

It runs `telchar __agent NAME`. That process reads the agent's saved
answers (`agents/NAME/agent.json`), then:

- sets `HOME`, `GNUPGHOME` and the `PATH` of the terminal it was
  installed from, and clears `TAILBUS_AGENT`;
- keeps the local bus on, whatever its config says;
- starts the agent's `gpg-agent` with `gpg-connect-agent /bye` when it has
  a key;
- runs `telchar --headless` with the chosen flags in its working folder.

It restarts on failure, and logs to `agents/NAME/agent.log`. On the local
bus it behaves as `telchar --headless` does today: one long-lived session,
requests answered in turn, asks going to the sender, and cancels honoured.

### Reach

`telchar headless`, like `telchar configure`, sees and manages only this
machine's agents (the maintainer, 2026-12-04). Each machine is set up on
that machine.

### The sign command

```sh
telchar headless sign NAME [BRANCH]
```

For an agent that commits unsigned, run from the user's own terminal or
foreground session. It's shaped on how the maintainer's foreground agent
signs a headless agent's work today (asked 2026-12-04): unsigned commits
in a worktree, then a long string of `-c` flags (GPG home, `gpg.program`,
key, name, email) on every commit and rebase. Forget one and the commit
is unsigned or has the wrong identity. Then separate checks for the
signature, identity, sign-off, forbidden terms and a clean tree.

**Who signs: a signing profile.** The wizard's "you sign" step saves who
signs this agent's work: name, email, key, GPG home and `gpg.program`.
These default to the user's own git config, and can differ per agent, for
example a client's email and a separate GPG home. The sign command passes
them to every git command it runs, so nothing is left out.

What it does:

1. **Finds the work:** the agent's unpushed branches, in its worktrees
   (or `BRANCH`), each against its base. A worktree with uncommitted
   changes or leftover files (a `.commitmsg`) is reported, not signed.
2. **Shows it:** each branch's commits, `git diff --stat`, and the diff in
   the pager.
3. **Scans it:** the diff and commit messages are checked against
   forbidden terms: the user's list (`headless.forbidden`, patterns, set
   per agent or globally), plus AI attribution trailers (`Co-Authored-By`
   naming a model, session links). A hit is shown and stops the signing
   until the user fixes it or says to go on.
4. **Squashes, by default** (the maintainer, 2026-12-04): each branch
   becomes one commit. `$EDITOR` opens with the commits' messages joined,
   for a message that describes the final change rather than the fixups.
   `--keep` keeps the commits as they are.
5. **Re-signs as the profile.** Every commit gets the profile as author
   and committer, a single `Signed-off-by` line for the profile when the
   agent used `-s` (the agent's own line is replaced, never duplicated),
   and the profile's signature. The author date is kept when commits stay
   separate.
6. **Verifies it all at once:** each commit is `G`, by the profile's key,
   with the profile's name and email and one sign-off, and the worktree is
   clean. Anything else and the branch is left as it was.
7. **Then prints the push and PR commands** (`git push -u origin BRANCH`,
   `gh pr create --draft ...`) and runs neither (the maintainer,
   2026-12-04). The user, or the foreground agent behind its own
   permission prompt, runs them after a last look.

A foreground model may run it: a built-in rule makes it always ask, in
every agent and under `--auto`. So the user approves each signing, with
the diff in the prompt.

Later, not first: re-signing a stack of dependent branches after a
rebase, with `--force-with-lease` on each.

### What no agent can change

As with the D92 hosting files, no agent, the headless agent itself
included, can change these, even with approval:

- `agents/` (every agent's saved answers, config, `secrets` and GPG home);
- the agents' service files.

They join `host::protected_paths()`, so Telchar's guard covers them on
every provider (D96's hook included). Otherwise, an agent could loosen its
own permissions, or give itself a key.

### Bridges

- `telchar bridge init` and the code that writes a bridge config are
  removed for 1.0, as tailbus 1.0 removed bridges.
- Telchar stops sending or reading what tailbus removed: `msg_send`
  options, a run's `result` status, and pipe steps.
- No adoption of old bridge folders: the only one left will be cleaned up
  by hand (the maintainer, 2026-12-04).

## Tests

- The wizard, step by step, with a fake terminal:
  - new and edit;
  - Esc goes back;
  - nothing is written before the review step;
  - the home folder and `/` are refused.
- The files written:
  - modes 0700/0600, never through a symlink;
  - the agent's config, auth, `AGENTS.md` and git config;
  - the service file, for each OS.
- Signing:
  - a subkey made and imported in throwaway GPG homes (skipped without
    `gpg`);
  - only the subkey's secret is in the agent's home (`sec#`);
  - the test commit verifies;
  - an imported file;
  - "you sign" sets `commit.gpgsign false` and writes the rule.
- `telchar __agent`:
  - its environment and flags;
  - `gpg-connect-agent` started first when there's a key.
- The sign command:
  - unsigned commits re-signed and pushed to a throwaway remote;
  - `--no-push`;
  - a no answer changes nothing;
  - the built-in ask under `--auto`.
- The guard: writes to `agents/` and the service files are refused by
  every tool route, as for the hosting files.
- Worktrees: one per task, removed after its branch is signed and
  pushed, never the user's checkout.
- Never the real launchd, systemd, GPG home, keychain or config. Tests run
  in temporary homes.

## Building it

Before 1.0, as the bridge removal is a 1.0 change anyway:

1. Remove the bridge pieces.
2. `telchar headless`: the wizard and dashboard, `agent.json`,
   `telchar __agent` and the services, with the guard extended.
3. Signing: the subkey and import paths, the test commit, and the sign
   command.

## D91's headless tailbus mode is removed

The maintainer decided (2026-12-04) to remove `tailbus @NAME telchar
--headless`, on both sides, since a headless agent never faces tailbus.
Whether to bring it back after 1.0 is
[#175](https://github.com/reka18/telchar-code/issues/175):

- **Telchar:** `telchar --headless` stays as what the service runs, on the
  local bus only. It no longer reads `TAILBUS_AGENT` or starts tailbus's
  client. Docs that point to `tailbus @NAME telchar --headless` (tailbus.md,
  cli.md, headless.md) point to `telchar headless` instead.
  `tailbus @NAME telchar` (an interactive session on tailbus) stays.
- **tailbus:** before its 1.0, it drops the headless-agent service
  (`src/headless.rs`), `tailbus @NAME --stop` for it, and the README and
  upgrade note's headless section. Its review skill moves to a one-shot
  `telchar run --read-only --agent review -m PROVIDER/MODEL -f brief.md
  --output final` in its throwaway copy: no service, no name, a fresh
  session every time, and no stop step. tailbus-dev said this suits it
  better.
- **sk-work** on stable-mac becomes a `telchar headless` agent (on
  Bifrost), reached through crucible, a foreground session on tailbus.

## Open questions

None left. Approved by the maintainer 2026-12-04 (design #173 merged).
