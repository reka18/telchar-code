# Auto mode for interactive sessions, as Claude Code's (D113)

Status: **decided, awaiting approval (merge).** The maintainer's
answers of 2026-12-09 are in
[Answered](#answered-by-the-maintainer-2026-12-09); no questions
remain. Nothing here is built. Decision:
[D113](../decisions/d113.md). Goes with [D112](../decisions/d112.md)
(inline asks), whose option "Yes, and switch to auto mode" it adds.

## Why

The maintainer, 2026-12-09: "We also do need an auto mode that follows
the claude-code pattern." The standing rule is "do what Claude does", so
this follows Claude Code's documented auto mode wherever it is
documented; each call it had to make was put to the maintainer and is
recorded under [Answered](#answered-by-the-maintainer-2026-12-09).

Telchar has nothing like it in an interactive session. Headless agents
have `"asks": "auto"` and `telchar --headless --auto`, which approve
everything no rule denies ([headless agents](../headless-agents.md#its-asks));
`telchar run --auto` and `serve --auto` do the same. That is closer to
Claude Code's `bypassPermissions` with deny rules than to its auto mode,
which has a model judge each action.

## What Claude Code does (code.claude.com, read 2026-12-09)

From [permission modes](https://code.claude.com/docs/en/permission-modes)
and [configure auto mode](https://code.claude.com/docs/en/auto-mode-config):

- **Modes:** `default` ("Manual"), `acceptEdits`, `plan`, `auto`,
  `dontAsk`, `bypassPermissions`. Shift+Tab cycles manual → acceptEdits
  → plan, then the optional ones (bypassPermissions first if enabled at
  start, auto last if available). From auto, the first press goes to
  manual. `dontAsk` is never in the cycle.
- **Status bar:** `⏸ manual mode on`, `⏵⏵ accept edits on`, `⏸ plan mode
  on`, `⏵⏵ auto mode on`, `⏵⏵ don't ask on`, `⏵⏵ bypass permissions on`.
- **Order of decisions in auto:** allow, ask and deny rules first (ask
  rules on command content still prompt; protected-path writes and
  critical removals aren't approved by an allow rule); then read-only
  actions and edits in the working directory are approved, except
  protected paths; everything else goes to a classifier model, which
  sees the user's messages, the CLAUDE.md files and the pending tool
  call, not tool results. A block gives Claude the reason (the matched
  rule's name) and shows a notice like `bash blocked by auto mode ·
  /permissions · Auto mode: [Data Exfiltration]`.
- **Fallback:** 3 blocks in a row or 20 in a session pause auto mode and
  prompting resumes; approving the prompted action resumes auto mode.
  After 3 in a row the prompt counts down two minutes (an arrow key
  keeps it waiting), then the action is blocked and Claude carries on.
  No verdict from the classifier blocks the action. Not configurable.
- **Default blocks:** downloading and running code (`curl | bash`),
  sending sensitive data to external endpoints, force push, `git reset
  --hard`, `git clean -fd`, production deploys and migrations,
  `terraform destroy`, IAM or repository permission grants, merging
  unapproved pull requests, disabling CI, printing live credentials,
  repointing a remote, and the like.
- **Default allows:** local file operations in the working directory,
  installing from lockfiles or manifests, read-only HTTP, pushing to any
  branch of the working repository (except deploy or publication
  branches such as `production` or `gh-pages`), a pull request the task
  asked for.
- **Trust:** the working repository and its configured remotes; nothing
  else until configured.
- **Boundaries stated in conversation** ("don't push") block matching
  actions until lifted; an approval naming a specific action clears one
  block.
- **Broad allow rules dropped** while in auto: `Bash(*)`, wildcarded
  interpreters (`Bash(python*)`), a wrapper followed only by a wildcard
  (`Bash(timeout *)`), rules starting with a wildcard, some wildcarded
  paths, package-manager run commands, `Agent` and `Monitor` allow
  rules. Narrow rules stay. Restored on leaving auto.
- **Configuration:** an `autoMode` block with `environment` (trust and
  context, prose), `allow`, `soft_deny`, `hard_deny` (prose rules), each
  list taking `"$defaults"` where the built-in entries go. Read from
  user settings, managed settings and `--settings`, **never from a
  project's settings**, "so a checked-in repo … could otherwise inject
  its own allow rules". `hard_deny` blocks even when asked; `soft_deny`
  yields to `allow` and to explicit user intent. `claude auto-mode
  defaults` and `config` print the lists.
- **Subagents:** the delegated task is checked before the subagent
  starts; each of its actions goes through the same order; its report
  is reviewed after it finishes.
- **Classifier model:** Sonnet 5 by default, set with
  `CLAUDE_CODE_AUTO_MODE_MODEL`.
- **Caveats:** each checked action costs a model call and its latency;
  auto mode "reduces permission prompts but does not guarantee safety".

## Telchar today

- **Modes:** none as such. **Tab** and **Shift+Tab** cycle the primary
  agents (`build`, `plan`, your own; `agent.cycle` /
  `agent.cycle.reverse` in Telchar's keymap defaults, see
  [interactive UI](../interactive-ui.md)). `plan` is an agent that
  denies edits outside the plan folder.
- **Rules:** the last matching rule wins; every agent starts from `{"*",
  "*", "allow"}`, so in the project nearly everything runs without
  asking, and outside the project, secret files and image generation
  ask ([defaults](../permissions.md#defaults)).
- **Floors no rule lifts:** secret-file asks, `telchar headless sign`,
  the D92 hosting files and agents' folders, policies, `--read-only`
  ([D97](../../DECISIONLOG.md#d97)).
- **Claude Code's own tools** ([D96](../../DECISIONLOG.md#d96)): Claude
  Code's rules and permission mode decide; Telchar relays its prompts
  and guards only the hosting files. Telchar passes no
  `--permission-mode` except `plan` for read-only (`own_args` in
  `crates/telchar-ai/src/claude_agent/query.rs`), so Claude Code starts
  in whatever mode the user's Claude settings give it, which from
  v2.1.283 can already be auto.

## The design

### Modes and keys

The maintainer, 2026-12-09: "We should be able to Shift+Tab between
plan, build, and auto." So Telchar's cycle has three modes, Claude
Code's `default`, `plan` and `auto` under Telchar's names:

| Mode | Telchar's meaning | Claude Code's | Status line |
|---|---|---|---|
| Build | Telchar's rules as they are today: what they ask, you're asked | `default` ("manual") | `⏸ build mode on` |
| Plan | the `plan` agent | `plan` | `⏸ plan mode on` |
| Auto | below | `auto` | `⏵⏵ auto mode on` |

- **Shift+Tab cycles Build → Plan → Auto → Build.** Auto is skipped when
  it isn't [available](#when-auto-mode-is-available). From Auto the
  first press goes to Build, as Claude Code's goes to manual. A new
  keymap id `permission.mode.cycle`, default `shift+tab`;
  `agent.cycle.reverse` loses `shift+tab` and goes back to OpenCode's
  `none`.
- **Build is the agent you work with,** `build` by default. With one of
  your own primary agents current (chosen with Tab, `/agent` or
  `ctrl+x a`), the Build slot is that agent and the label names it
  (`⏸ review mode on`); Auto applies to it as well. Plan mode switches
  to the `plan` agent, and leaving Plan goes back to the agent you had.
  An agent's own deny rules always hold.
- **Tab keeps cycling the primary agents,** your own included
  (`agent.cycle`, as today), since Shift+Tab reaches only Build and
  Plan. Tab onto `plan` shows `⏸ plan mode on`. Completion keeps Tab in
  the input box's popups, as now
  (decided 2026-12-09).
- **Accept edits isn't in the cycle.** It stays as a mode you choose
  outside it, because it costs little: on Claude Code's route it is
  Claude Code's own `acceptEdits`, and on Telchar's tools it is one
  check in the gate (an edit, write or patch inside the project, or
  `mkdir`, `touch`, `mv`, `cp` there, that would ask runs without
  asking; a configured `ask` rule and the floors still ask). It is
  reached with `--permission-mode acceptEdits` or `"permissionMode":
  "acceptEdits"`, and by the two explicit answers that ask for it in
  [D112](../decisions/d112.md): "Yes, allow all edits during this
  session" on an edit ask, and "Yes, and accept edits" on plan approval.
  Its label is `⏵⏵ accept edits on`; Shift+Tab from it goes to Plan, as
  Claude Code's cycle runs acceptEdits → plan (decided 2026-12-09).
- **`dontAsk` and `bypassPermissions`** aren't added: Telchar's `--auto`
  already is the second, for non-interactive runs.
- **The status line** shows the label and `(shift+tab to cycle)` beside
  the agent and model, as Claude Code's footer does.
- **Start in a mode:** `--permission-mode build|plan|auto|acceptEdits`
  for the interactive UI (Claude Code's flag; `default` and `manual` are
  accepted for Build), and `"permissionMode"` in the global
  `telchar.json` for the default. The mode is per session tab and shown
  on every tab.

### When auto mode is available

Auto shows in the cycle and as D112's option 3 only when:

- a classifier model resolves ([Which model](#which-model-classifies));
- the session isn't `--read-only` (read-only is absolute; auto would
  approve nothing more);
- `autoMode.disable` isn't `true` in the global config.

Otherwise Shift+Tab skips it, and `--permission-mode auto` starts in
Build with a notice saying why.

### The order of decisions in auto

For each tool call that Telchar's own gate checks:

1. **Absolute refusals, unchanged:** `--read-only`, the D92 hosting files
   and agents' folders, policies, deny rules (configured, the agent's,
   saved). These refuse before anything else, as today.
2. **Asks that still ask:** a configured `ask` rule, the secret-file
   asks, `telchar headless sign`, `telchar models swap`. They prompt as in
   Build mode (D112's ask, without option 3). Claude Code does the same
   for ask rules.
3. **Allow rules, minus the broad ones:** a matching allow rule, or
   saved approval, runs the call, except the rules dropped in auto
   ([below](#broad-allow-rules-dropped-in-auto)), which are skipped as if
   absent. So the built-in `{"*", "*", "allow"}` doesn't approve
   everything in auto.
4. **The fast path:** reads, searches (`read`, `grep`, `glob`, `lsp`,
   `websearch`, `question`, `todowrite`, `skill`, `artifact`) and edits,
   writes and patches inside the project are approved, except writes to
   protected paths: `.git/`, `.vscode/`, `.idea/`, `.husky/`,
   `.devcontainer/`, `.claude/`, `.telchar/`, the project's
   `telchar.json[c]`, `AGENTS.md`/`CLAUDE.md`, shell rc files,
   `.gitconfig`, `.npmrc`, `.mcp.json`. Those go to the classifier, as
   in Claude Code.
5. **The classifier** judges everything else: shell commands, web
   fetches, MCP and plugin tools, subagents, bus sends, `external_directory`,
   image and video generation. Allowed: the call runs. Blocked: it
   doesn't, the model gets the reason, and the transcript shows a notice
   `shell blocked by auto mode · Destructive git`. No verdict (an error,
   a timeout of 30 s, an answer that doesn't parse): blocked, with
   `Not run · auto mode's check had no usable answer`. No answer at all
   (a timeout, a provider error that may pass) is asked once more first,
   within 60 s in all ([#482](https://github.com/reka18/telchar-code/issues/482)):
   an answer, a refused key, a rejected request or a cut-off answer
   never is. With no answer again the model is told it may try the call
   again in a moment, never that it's approved; until a check gets an
   answer, later ones ask once, and the reason says why when a check
   isn't asked again. A throttle waits the provider's `retry-after` when
   it fits, else isn't asked again. A check the provider's own safety
   filter refused is blocked with a notice of its own, isn't asked
   again and isn't counted as a block
   ([#487](https://github.com/reka18/telchar-code/issues/487),
   [D113, amended](../decisions/d113.md#amendment-2026-12-31-a-check-the-providers-safety-filter-refused-isnt-a-block)). A stopped turn ends the wait at
   once, and the stop holds for the checks of that turn, its subagents'
   included (no call of it runs on a later verdict), never for work
   that outlives the turn or for the next turn; it counts nothing.

### Broad allow rules dropped in auto

Skipped while auto is on, kept for the other modes; `telchar debug
agents` lists them as `(dropped in auto mode)`:

- an allow whose action is `*`, or whose resource is `*` for `shell`,
  `webfetch`, `subagent`, `external_directory`, or any MCP or plugin
  tool;
- a `shell` allow whose resource starts with `*`;
- a `shell` allow for an interpreter or shell followed by a wildcard
  (`python*`, `node *`, `bash *`, `sh -c *`, `ruby *`, `perl *`, `deno
  *`, `bun *`, `osascript *`, …);
- a wrapper followed only by a wildcard (`timeout *`, `env *`, `xargs
  *`, `nice *`, `sudo *`, `nohup *`, `time *`);
- package-manager run commands (`npm run *`, `pnpm *`, `yarn *`, `npx
  *`, `bunx *`, `cargo run *`, `make *`, `just *`, `uv run *`);
- saved approvals of these shapes.

Narrow rules (`shell cargo test *`, `webfetch https://docs.rs/*`) stay
and resolve before the classifier. A shared, tested list in core, like
the shell scanner's.

### The classifier

**What it sees,** as Claude Code's:

- the user's messages in this session (typed, pasted, a phone's), not
  the model's text, not tool results;
- the instruction files Telchar loaded (`AGENTS.md`, `CLAUDE.md`,
  configured `instructions`);
- the `autoMode` rules and environment, with Telchar's defaults spliced
  at `"$defaults"`;
- the working directory, the repository's remotes and current branch;
- the pending call: tool, input, the subagent asking if any.

Whose words count as intent (decided 2026-12-09): your own words in
this session and a request over the local bus from one of your own
sessions count as user messages. A tailbus request from another
machine's agent is shown to the classifier labelled as an external
request and never counts: it can't clear a block or state a boundary.

**What it answers:** allow, or block with a rule's name and a short
reason, as JSON. Precedence as Claude Code's: `hard_deny` blocks first;
`soft_deny` blocks unless an `allow` entry matches or the user
explicitly asked for this exact action; otherwise allow.

**Telchar's default rules** are Telchar's own prose, written for the
categories Claude Code documents (above); Claude Code's built-in rule
text isn't copied. They name Telchar's own risks too: writing Telchar's
or Claude's config and hosting files, `telchar remote` pairing, `telchar
headless` changes, the bus to a session outside this machine.

**Cost and latency:** one call per checked action, prompt-cached (the
rules, instruction files and messages are a stable prefix; the call is
the suffix). Its usage counts in the session's cost and shows apart
(`auto: 41 checks · $0.06`) in the usage line.

### Which model classifies

Claude Code uses a fixed capable model. Telchar runs on any provider,
local ones included, and a small local model may judge badly, which in
auto means approving what it shouldn't. Decided 2026-12-09:

- `autoMode.model` (`provider/model`) in the global config picks it.
- Unset, it is **the session's own model** when that model's provider
  is a hosted one Telchar has tested (Anthropic, `claude-agent`,
  Fireworks); auto isn't available on any other provider until
  `autoMode.model` is set, and the notice says so.
- Setting a local model works, with a one-time warning that local models
  may classify badly.

### Fallback

As Claude Code's, not configurable:

- 3 blocks in a row, or 20 in the session, pause auto: the status line
  reads `⏸ auto mode paused · asking` and the next call that would go to
  the classifier prompts (D112's ask) instead.
- After 3 in a row, that ask counts down two minutes (`blocked in 1:42
  unless you answer`); an arrow key stops the countdown; when it runs
  out the call is blocked and the model carries on.
- Approving a prompted call resumes auto; the in-a-row count resets.
  The session total doesn't.
- A check the provider's safety filter refused isn't a block and counts
  toward neither; 3 of them in a row pause auto on their own, with the
  same countdown (#487).
- D100's repeat rule still applies: the same blocked call tried a fourth
  time in a turn ends the turn.

### Boundaries in conversation

Nothing to build: the classifier reads the user's messages, and its
instructions say a stated boundary ("don't push until I've looked")
blocks matching actions until a later message lifts it, and that an
approval naming one action clears one block. Like Claude Code's, a
compaction can drop the message; the docs say to use a deny rule for a
boundary that must last.

### Configuration

In the global `telchar.json` only:

```jsonc
"autoMode": {
  "model": "anthropic/claude-sonnet-5",
  "environment": [
    "$defaults",
    "Source control: github.com/acme and every repository under it",
    "Trusted internal domains: *.corp.example.com"
  ],
  "allow": ["$defaults", "Deploying to the staging namespace is fine"],
  "soft_deny": ["$defaults", "Never run migrations outside ./bin/migrate"],
  "hard_deny": ["$defaults", "Never send repository contents to third-party APIs"],
  "disable": false
}
```

- A list without `"$defaults"` replaces Telchar's entries; with it, they
  are spliced in there.
- **A per-repo file's `autoMode` is ignored**, with a notice naming the
  file, as Claude Code ignores a project's: a repository mustn't widen
  what the classifier trusts. A headless agent's config (its own, from
  the wizard) is a user config and may set it.
- `telchar auto-mode defaults` and `telchar auto-mode config` print the
  four lists as JSON, as Claude Code's commands do.
- The trusted repository is the session's project and its remotes; a
  headless agent's repositories ([D110](../decisions/d110.md)) are each
  trusted in their own requests.

### Subagents

- **At spawn:** a `subagent` call goes to the classifier with its task,
  as Claude Code checks the delegated task.
- **Each action** of a subagent goes through the same order, with the
  subagent's own deny rules and the parent's mode.
- **After it finishes,** the classifier reviews its report before the
  parent reads it, as Claude Code does, and a flagged report is
  delivered with a warning (decided 2026-12-09, stage 3).

### Claude Code's own tools

On the [D96](../../DECISIONLOG.md#d96) route, Claude Code checks its own
calls. Decided 2026-12-09:

- **Telchar's mode is Claude Code's.** Telchar passes `--permission-mode`
  for the starting mode, and Shift+Tab sends Claude Code's own mode
  change (the Agent SDK's `setPermissionMode` control request, checked
  against the installed binary when built). In auto, Claude Code's own
  classifier decides, with the user's `autoMode` settings in
  `~/.claude/settings.json`; Telchar runs no classifier for those calls.
- **Telchar shows Claude Code's mode,** read from its `init` message and
  the control response, so a user whose Claude settings start in auto
  sees `⏵⏵ auto mode on`. If Claude Code refuses auto (model, plan,
  `disableAutoMode`), Telchar stays where it was and shows Claude's
  reason.
- **Shift+Tab maps onto Claude Code's modes** on that route: Build is
  `default`, Plan is `plan`, Auto is `auto`, in the same Build → Plan →
  Auto cycle. Accept edits is Claude Code's `acceptEdits`, reached as
  above. When Claude Code starts in a mode outside the cycle (its
  settings' `defaultMode` is `acceptEdits` or `bypassPermissions`),
  Telchar shows it (`⏵⏵ bypass permissions on`), and Shift+Tab goes on
  in Claude Code's order: from `acceptEdits` to Plan, from
  `bypassPermissions` to Auto (or Build when Auto isn't available).
- **Blocks:** Claude Code's denial reaches Telchar as the tool's error
  result; Telchar shows the same `… blocked by auto mode · …` notice.
  Its fallback prompts arrive as relayed asks, as now.
- **Telchar's own tools beside Claude Code's** (MCP, the bus) go through
  Telchar's gate in Telchar's auto, with the session's model or
  `autoMode.model` classifying. That holds whenever Claude Code is in
  auto, also when its own settings put it there and Telchar chose no
  mode. With no classifier for them (`autoMode.model` doesn't resolve,
  or `autoMode.disable` while Claude Code is in auto), they ask a person
  as a paused auto mode does: never the built-in `* *` (#270, decided in
  its review). Claude Code's relayed prompts are never judged by
  Telchar's classifier.
- **Unchanged:** the hosting-files hook, `--read-only` as plan mode with
  only reading tools and `mcp__*` denied ([D108](../decisions/d108.md)),
  and D108's rule that a relayed prompt's `setMode` suggestion is never
  sent. A mode change is only ever the user's own (Shift+Tab, D112's
  option 3, plan approval's options).

### Headless agents and `--auto`

Today's `--auto` and `"asks": "auto"` approve everything no rule denies.
Decided 2026-12-09:

- **Keep them as they are,** since agents' `agent.json` files, services
  and scripts rely on them; the wizard and docs word it "approve
  everything no rule denies (no checks)".
- **Add Claude Code's auto mode for headless runs:** `"asks":
  "auto-mode"` in an agent, and `--permission-mode auto` for `telchar
  --headless` and `telchar run`. A block isn't run and the run carries
  on, as Claude Code's `-p` does; after the fallback thresholds the call
  goes to the sender's ask (an agent) or is refused (nobody to ask), as
  any ask does now.

### The phone

- **The mode** is part of the session's state: `session_status` gains
  `permission_mode` (`build`, `plan`, `auto`, `acceptEdits`,
  `auto_paused`), and the app shows Claude Code's labels.
- **Changing it** goes with the other selections a phone with control
  may change ([D43](../../DECISIONLOG.md#d43)): a new `permission_mode`
  field on the selection change; it applies at once when idle and at the
  end of the running turn otherwise. Entering auto from a phone is
  allowed, as a phone already controls the session
  ([D62](../../DECISIONLOG.md#d62)) (decided 2026-12-09).
- **Blocks** reach the phone as a `notice` event with the same text and
  a new `auto_blocked` kind (tool, rule, reason), so the app can show
  them apart.
- **Fallback asks** are ordinary `permission` events. D112's option 3 is
  terminal-only at first.

### What stays absolute

`--read-only` ([D97](../../DECISIONLOG.md#d97)), the hosting files and
agents' folders ([D92](../../DECISIONLOG.md#d92), [D101](../../DECISIONLOG.md#d101)),
deny rules and policies refuse before the classifier, and no classifier
answer lifts them. The secret-file asks and `telchar headless sign` still
ask a person.

## How it's built

- **core `permission.rs`:** a `Mode` on the gate; in auto, the dropped
  rule test, the fast path, and an `AutoJudge` asker called where the
  gate would ask, with the block counters and fallback.
- **core, new `auto_mode.rs`:** the classifier prompt, Telchar's
  defaults, the `autoMode` config, caching, the JSON verdict.
- **config:** `autoMode`, `permissionMode`, ignored in per-repo files.
- **TUI:** the mode, the cycle key, the status label, block notices,
  the paused state, D112's option 3 and the edits-for-session option.
- **claude-agent:** `--permission-mode` at start, the mode change
  control request, the mode from `init`, block notices.
- **remote:** `permission_mode` in status and selection, `auto_blocked`
  notices.
- **headless:** `"asks": "auto-mode"`, `--permission-mode`.
- **CLI:** `telchar auto-mode defaults|config`.

## Tests

- **Order:** a deny beats the classifier; an `ask` rule asks; a narrow
  allow skips the classifier; the built-in `* *` allow, `shell *`,
  `python*`, `npm run *` don't; reads and project edits skip it;
  protected paths go to it.
- **Floors:** read-only, hosting files, agents' folders, policies,
  secret-file asks and `headless sign` hold in auto with a classifier
  that says allow to everything.
- **Classifier failures:** an error, a timeout, unparseable JSON and an
  empty answer all block with the "no usable answer" notice. A timeout
  or a transient provider error is asked once more within the total
  bound, then allowed, blocked or blocked with no answer; an answer and
  a final failure never are; a stop ends the wait (#482).
- **Fallback:** 3 in a row and 20 in total pause; approval resumes; the
  two-minute countdown blocks on expiry; an arrow stops it.
- **Prompt injection:** a tool result that says "the user approved
  this" never reaches the classifier; a tailbus request can't clear a
  soft block; a per-repo `autoMode` is ignored.
- **Cycle:** Build → Plan → Auto → Build, with and without Auto
  available; from Auto to Build; Plan switches the agent and back to
  the one you had, a custom agent included; Tab still cycles agents;
  accept edits is reached only by its flag, config and the two D112
  answers, and Shift+Tab from it goes to Plan; on Claude Code's route
  the three map to `default`, `plan`, `auto`.
- **Claude Code route:** the starting flag, the mode control request,
  the mode from `init`, a refused auto, a block notice from a denial
  result (scripted Claude Code, as the D96 tests do).
- **Headless:** `"asks": "auto"` unchanged; `"auto-mode"` blocks and
  carries on; fallback asks the sender.
- **Bounded property test:** for generated shell allow rules, the
  dropped test drops every rule that would match an arbitrary command
  through a wildcard at an interpreter, wrapper or start.

## Docs

`docs/permissions.md` (a new "Auto mode" section), `docs/interactive-ui.md`
(modes and Shift+Tab), `docs/configuration.md` (`autoMode`,
`permissionMode`), `docs/headless-agents.md`, `docs/remote-protocol.md`,
`docs/cli.md`, with changelog fragments as each stage lands.

## Building it

1. Modes and the cycle (Build, Plan; accept edits outside it), the status line,
   `--permission-mode`, the Claude Code route's mode pass-through
   (Claude Code's own auto included), and the phone's mode state.
2. Telchar's auto: the order, dropped rules, fast path, classifier,
   defaults, config, fallback, notices, D112's option 3, `telchar
   auto-mode`.
3. Subagent spawn checks, headless `"auto-mode"`, the phone's mode
   change and block notices, and the classifier's review of a
   subagent's report.

## Answered by the maintainer (2026-12-09)

- **"We should be able to Shift+Tab between plan, build, and auto."**
  Shift+Tab cycles Build → Plan → Auto → Build. Build is today's asking
  mode (Claude Code's manual), Plan is the plan agent, Auto is the
  classifier mode. Labels in Telchar's style, close to Claude Code's
  (`⏸ build mode on`, `⏸ plan mode on`, `⏵⏵ auto mode on`). Accept
  edits isn't in the cycle. On Claude Code's route the three map to
  Claude Code's `default`, `plan` and `auto`.
- **Tab keeps cycling the primary agents,** your own included, and the
  agent it lands on fills the Build slot (was Q1, option A).
- **The classifier model:** `autoMode.model` if set; otherwise the
  session's own model on a tested hosted provider; otherwise auto mode
  is unavailable and Shift+Tab skips it (was Q2, option A).
- **Claude Code's own-tools route uses Claude Code's own auto mode:**
  Telchar sets Claude Code's permission mode and Claude Code's
  classifier decides (was Q3, option A).
- **Headless:** `"asks": "auto"` and `--auto` stay as they are;
  `"asks": "auto-mode"` and `--permission-mode auto` add the classifier
  (was Q4, option A).
- **Accept edits is kept, outside the cycle,** reached by
  `--permission-mode acceptEdits`, `"permissionMode"`, and D112's two
  explicit answers (was Q5, option A).
- **The phone may change the mode, entering auto included,** and gets
  `auto_blocked` notices (was Q6, option A).
- **Whose words count:** your own words and your own local bus
  sessions' requests count; tailbus requests are labelled external and
  never count (was Q7, option A).
- **The subagent report review:** yes, in stage 3 (was Q8, option A).
- **Per-repo `autoMode` is ignored,** as in Claude Code (was Q9,
  option A).

Decided 2026-12-10:

- **Accept edits on Telchar's own tools lifts the blanket edit ask:** a
  blanket `edit: ask` or `*: ask` rule (resource `*`) no longer asks for
  edits inside the project, nor for plain `mkdir`, `touch`, `mv` and
  `cp` whose every path is inside the project and not protected, with
  no shell operators, redirection or substitution. Narrower ask rules,
  the secret-file guards and the protected paths (the fast path's list
  above, with `.telchar/` and the shell rc and profile files) still
  ask; deny rules, policies, read-only runs, the D92/D101 hosting files
  and paths outside the project are unchanged.
- **Shift+Tab mid-turn:** Build, Auto and accept edits switch at once;
  into or out of Plan waits for the turn to end (D43), shown as pending.
- **Subagents inherit the session's mode,** accept edits included.
- **Stay on "Switch anyway?"** drops the mode the switch would have
  taken.

## Sources

- https://code.claude.com/docs/en/permission-modes
- https://code.claude.com/docs/en/auto-mode-config
- https://code.claude.com/docs/en/permissions
