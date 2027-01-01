# Changelog

All notable changes to Telchar (named CodeSmith until 1.0.0) are listed
here. Versions follow [Semantic Versioning](https://semver.org/). An
entry's link such as `([D15](DECISIONLOG.md#d15))` goes to the decision
behind it, in
[`DECISIONLOG.md`](DECISIONLOG.md), or from D102 on, to its file in
[`docs/decisions/`](docs/decisions/README.md).

Changes not released yet are in [`changes/`](changes/README.md), one file
each, until the release puts them here
([D102](docs/decisions/d102.md)); `scripts/changelog.py preview` lists
them.

## 1.2.7 — 2027-01-01

- **`bus_peers` says the session's own name on the local bus.** Its result now starts `You are NAME on the bus`, as tailbus's `msg_inbox` does, so a model asked how other agents can reach its session can answer instead of saying it can't tell. The session still isn't listed among the others, and the bus refuses a request from a session to itself. A headless agent's requests get the agent's name; a UI tab that isn't on the bus at the moment (another tab has Telchar's place on it) is told so and given no name, never another tab's ([#406](https://github.com/reka18/telchar-code/issues/406)).

- **A background agent you stopped shows as stopped on the phone too.** Claude Code reports a stopped agent first as `killed`, then as `stopped`; when its process ended between the two, the phone's feed kept `killed` while the terminal said "stopped". Telchar now reads `killed` as `stopped` in one place, the task table every front end reads, so the phone agrees with the terminal. An agent that failed still shows as failed. The phone protocol's `agent_ended` no longer sends `killed`: apps that already show `stopped` need no change, and apps should keep showing an older Telchar's `killed` as stopped ([#497](https://github.com/reka18/telchar-code/issues/497)).

- **Auto mode: a check the provider's safety filter refused is no longer counted as a block.** When the provider's own safety filter refuses auto mode's classifier request (an error it gives as a content refusal, a blocked prompt, or an answer it ends with its content-filter reason, on any provider), the call is still not run, but the model is told, as Claude Code tells it, that this isn't a judgment that the action is unsafe and to continue with other tasks rather than retry, and the notice says `Not run · a safety check separate from auto mode refused its check because of earlier conversation content · it isn't about the action itself`. It isn't asked again and no longer counts toward the 3 blocks in a row or 20 in a session that pause auto mode. An allow in an answer the filter ended is never taken. Since the same conversation is refused again, 3 such refusals in a row pause auto mode on their own, so an unattended agent can't loop on them. Gemini's blocked prompt is now reported as a content refusal rather than a malformed stream ([#487](https://github.com/reka18/telchar-code/issues/487)) ([D113](docs/decisions/d113.md)).

- **A headless agent's log says when auto mode's classifier allowed a call.** In auto mode, each check the classifier allows gets one line in `agent.log`, such as `shell allowed by auto mode · judge/small · "$ cargo publish --dry-run"`: the tool, the classifier's model and the call, redacted and cut as the reason for a check with no answer is. It's written as the check decides, before the call starts, and auto mode's other lines (blocks, pauses, why a check had no answer) now go to the log as they happen too, in order. A call can need more than one check, and a later one can still block it. Calls that rules or the fast path allow get none, and terminal sessions show nothing new ([#471](https://github.com/reka18/telchar-code/issues/471)).
- **Redaction also hides credentials written into commands:** a URL's `user:password@`, the value of an `x-api-key`, `api-key`, `x-auth-token` or `private-token` header, curl's `-u user:password`, and the value after a `--password`, `--token`, `--secret` or `--api-key` style flag. It applies wherever Telchar redacts text: exports, imported context and auto mode's log lines.

- **The local bus: closing a tab calls off its turn's requests, and cancels and acknowledgements that didn't get through are made again.** Closing a tab whose turn was running stopped the turn but left the requests it had sent to headless agents running for nobody; they're now called off, as Esc does, before Telchar's place on the bus moves to the tab shown. Quitting still calls nothing off: the answers wait for the session. A cancel that didn't get through (its broker gone for a moment) was forgotten, so no later stop tried it again; the tab's next stop now does, up to three tries in all, and never for a request answered meanwhile or one the bus refused, and the tab says which requests it couldn't call off. A reply or note whose acknowledgement was lost with a dropped connection came again and was dropped as a repeat, never acknowledged, so it waited in the mailbox for the next Telchar to open the session; it's acknowledged now when it comes again (a request that comes again wasn't answered, so it still waits for the session) ([#527](https://github.com/reka18/telchar-code/issues/527)).

- **A response that breaks after a finished tool call runs that call and carries on, as Claude Code does.** When a response stalls, loses its connection, or gets a server error part way, after a block of it finished (text that ended, a tool call the provider marked complete) or once text or a call started after its thinking, Telchar keeps what finished, runs the finished tool calls with their usual permission prompts and hooks, and continues the turn from their results, showing `… The response above may be incomplete.` It never sends such a request again, so nothing runs twice. A call whose arguments were still arriving never runs, even if they parse; on OpenAI Chat Completions a call counts as finished at the response's finish reason. A break after the response's stop reason is a finished response with that reason, as in Claude Code, and Chat arguments that arrive after the finish reason fail the response without running its calls. A response with text and no finished calls ends the turn with the error where you read it as it streams; `telchar run`, headless agents, automations and subagents ask the model to continue, up to 3 times (never on the step limit's last step), and a subagent that still breaks returns what it said, noted as cut off. A cut-off response counts the usage already reported. After 3 cut-off responses in a row the turn ends, so a provider that always breaks can't loop. Before, a stall ended the turn without running the finished calls, and a dropped connection sent the step again from the prompt ([#525](https://github.com/reka18/telchar-code/issues/525)) ([D130](docs/decisions/d130.md)).

## 1.2.6 — 2026-12-31

- **The check whether the sandbox works has a time limit.** Telchar checks once whether it can sandbox (on macOS, by running `sandbox-exec`), when the first command needs it, or at the first turn with `"sandbox": {"unsupported": "run"}`, for the notice. That check had no time limit and blocked the thread it ran on, so if it ever hung, the turn hung with nothing on screen to say why. Each try now stops after 10 seconds, the check's process is killed, and it's tried once more. If neither try answers, the agent's commands, templates' commands and Code Mode's programs are refused with a message saying the check didn't answer, even with `"unsupported": "run"`: a slow machine isn't one that can't sandbox, so its commands don't silently lose the sandbox. That answer is kept for a minute, then checked again; a yes or no is kept until Telchar exits. The check no longer runs where its answer doesn't matter (`"enabled": false`, `"network": "allowlist"`, a custom command that runs no command), runs off the threads that serve the session, and is shared by sessions asking at the same time. A turn waits for it a few seconds at most, with a "Checking the sandbox" status after a second. A failing check's error output no longer holds it up. The Linux check makes no child process and can't hang ([#523](https://github.com/reka18/telchar-code/issues/523)).

- **A model request that's never answered, or a response that goes silent, no longer waits forever.** Every provider but Claude Agent now waits as Claude Code does: for response headers 3 minutes on the Anthropic API and 5 minutes elsewhere (a re-send up to 10), and through at most 5 minutes without an event in a Claude model's response, 10 in any other model's, so a reasoning model that thinks without showing anything isn't cut off. Keep-alive pings put that off by up to 5 minutes more, but a stream of only pings still ends. A local server gets 10 minutes for both. While a request has had nothing back for 20 seconds (45 through a gateway or to a local server), the terminal UI says so on its busy line until anything arrives, without splitting the reply; `telchar run`, headless agents and the phone get one line per request that waits. A request is sent again once while none of the answer has arrived (thinking alone doesn't count), never to a local server, and never after text or a tool call started, so nothing runs twice: the text so far is kept and the turn ends saying the response may be incomplete. `settings.headerTimeout` and `settings.chunkTimeout` (milliseconds, `0` for no limit) now change the waits on every provider ([#522](https://github.com/reka18/telchar-code/issues/522)) ([D130](docs/decisions/d130.md)).

- **The local bus: a broker that stops answering is left, and a stopped turn calls off all its requests.** A broker that stayed connected but never answered again left the session showing the bus as on while everything it asked failed, until the connection dropped; once the broker has owed an answer for 30 seconds, the interactive UI and headless agents now leave it, show the bus as off, and join again, losing nothing that was waiting (a `telchar run`, which joins only once, stays connected and goes on once the broker answers). Stopping a turn that had sent requests to headless agents and switching tabs straight away could leave some of them running, since their cancels went out as the other tab; they now all go as the stopped tab, before Telchar's place on the bus moves. A turn in one tab, or the next turn in the same tab, no longer changes which requests a stop calls off ([#520](https://github.com/reka18/telchar-code/issues/520)).

- **The local bus: three rare leftovers of the tab work fixed.** A model's `bus_send` or `bus_inbox` in a tab could go out as another tab's session while Telchar's place on the bus was moving between them; it's now refused until the move is done, as in a tab that isn't on the bus. (An acknowledgement was never at risk: the bus refuses one for a message not sent to the session it has.) A broker that was running but had stopped answering made every call wait 10 seconds in turn, so switching tabs behind a few acknowledgements could take half a minute or more; after the first wait, calls fail at once until it answers again, and a move it made too late no longer leaves Telchar and the broker disagreeing about which tab is on the bus. A request a session had answered, but not yet marked handled when Telchar closed, was delivered and run again at the next start; it's now marked handled instead, while one never answered still comes again ([#518](https://github.com/reka18/telchar-code/issues/518)).

- **The local bus works with several tabs.** Its one place for the UI was moved to whichever tab you switched to, which broke turns in the others: a request running in a tab you left was never answered (the broker takes an answer only from the session asked), its `bus_send` went out as the tab shown and its reply landed there, and messages to the tab Telchar started in were dropped once that tab was closed. Now the bus follows the tab on screen, including after the first tab is closed, but a tab whose turn runs keeps it until that turn ends, as does an agent's question waiting for your answer: its answers, acknowledgements, `bus_send` and `bus_wait` stay its own. Meanwhile, messages to the tab on screen wait in the mailbox and come once the turn ends, and a turn there that uses the bus is told it isn't on it. Messages for a tab in the background are kept for it, and come again with its session if it's closed and opened again; an agent's question about its request is shown at once in the tab on screen, saying which tab it's about; and a cancel of a request it's serving stops its turn, as a tailbus cancel does. When the bus refuses a tab its place (another Telchar has that session on it), Telchar says so, stays where it was and tries again later, instead of losing that tab's messages. A turn stopped by its sender's cancel, over either bus, no longer holds the messages waiting behind it until `/bus resume`. A stopped request a model already answered with `bus_send` is no longer answered again ([#512](https://github.com/reka18/telchar-code/issues/512), [#516](https://github.com/reka18/telchar-code/issues/516)).

- **tailbus messages keep arriving after the first tab is closed.** tailbus messages were handed to the tab Telchar started in: once that tab was closed, every later message was dropped until Telchar restarted, and the asks of agents serving your requests with them. They now go to the tab on screen, as the docs said: a message starts its turn there when it's idle, never in a tab in the background, and the next one starts there when a message's turn ends in another tab, or when you switch to an idle tab. A local bus message, which is for one session, starts only in that session's tab. Choosing another folder while a message waited could start its turn just before Telchar started again there, which forgot it: never answered, and never run again. Nothing starts once you've chosen; a turn cut off anyway answers its request that it was stopped, and a notice or response waits again in the folder opened ([#512](https://github.com/reka18/telchar-code/issues/512)).

## 1.2.5 — 2026-12-30

- **Telchar keeps taking tailbus messages after tailbus's daemon restarts.** While the daemon was away, `tailbus mcp` answered a wait with an error, which Telchar took for a tailbus too old to send messages: it said "update tailbus" and stopped waiting for good, while still showing as on tailbus, until Telchar was restarted. Now an error is a failed wait: a session or headless agent keeps trying, says once if it lasts, and says when messages come again. After a minute of failures Telchar starts tailbus's MCP server again, so a name the daemon refused (another live session held it) is claimed again once it's free, never taken from a live session. A tailbus that really is too old is told by its tool list, so no message is taken from it and lost; it's said once, and every 5 minutes its MCP server is started again and looked at, so an update is picked up. A headless agent's dashboard row says it isn't on tailbus, and why, while either lasts ([#511](https://github.com/reka18/telchar-code/issues/511)).

- **A session on tailbus marks what it has dealt with as handled.** A `tailbus @NAME telchar` session left the notices, responses, progress notes, answers and cancels it took open on tailbus, so `tailbus status` and `msg_inbox` kept counting them: tailbus marks them itself only when it sees a turn end, which it never does for Telchar. Now each is marked with `msg_ack`, as a headless agent's are: a notice or response when the turn it started ends or you stop it with Esc, never as it comes or while it waits; the rest once shown or acted on. What still waits, or whose turn still runs, when Telchar closes stays open, so tailbus hands it to the next session. Marking runs on its own, so a slow tailbus never holds the terminal up, and a mark that fails is shown. With tabs, a tailbus or local bus message's turn ends only in its own tab: another tab's turn ending, or stopped there, no longer counts (which let the next message start meanwhile, or told a request still running that it was stopped); closing the tab running one ends it, a request told it was stopped, so the next message starts instead of every queue waiting; and a cancel from a request's sender stops the turn in the tab serving it, not the tab shown ([#510](https://github.com/reka18/telchar-code/issues/510)). A notice or response that waited behind your own turn is no longer marked handled as its turn starts. Closing answers waiting requests and finishes marking at the same time, saying so. A message set aside unread is still never marked, now said in the docs ([#507](https://github.com/reka18/telchar-code/issues/507)).

- **A headless agent frees each request's asks when the request ends.** Every request's asks, on the local bus and on tailbus, stayed in memory for as long as the agent ran, with the session they asked for, so a long-running agent grew a little with each request. They are now freed with the request's session ([#473](https://github.com/reka18/telchar-code/issues/473)).

- **A headless agent checks a waiting request's sender again when it starts.** A request that waited for room was judged by the receive rules (`bus_receive`, `tailbus_receive`) only when it came; as it started, only its repository was checked again. Now the receive rules come first again, on both transports, so a sender they refuse by then (its saved approval removed meanwhile, say) is answered only "Refused by the receiving session." and learns nothing about the agent's repositories ([#478](https://github.com/reka18/telchar-code/issues/478)).

- **On tailbus, a headless agent keeps a sender's "for this session" answer only when it counts.** It kept the grant before checking the answer was in time, so an answer that came after the prompt it relayed was settled another way, or as its request was called off or the agent stopped, still covered that sender's later asks. It now checks first, as the local bus does, and such an answer keeps nothing; a grant whose answer is taken back goes with it ([#481](https://github.com/reka18/telchar-code/issues/481)).

- **A headless agent on tailbus shows when tailbus pauses it, and says what ends it.** tailbus's handoff limit stops handing an agent messages after a run of handoffs with nobody typing, which for a headless agent is for good. Its `agent.log` now says so once, that waiting messages are kept, and how the machine's user ends it (`handoff_limit_exempt = ["NAME"]` in tailbus's `config.toml`, tailbus 1.1.0 or later, then `tailbus service install`), and says once when messages flow again; the `telchar headless` dashboard's row shows the pause while it lasts. The wizard's tailbus step and the dashboard's `t` say how to exempt the agent unless `tailbus status` marks it exempt already, or that it needs tailbus 1.1.0. Telchar never edits tailbus's config, and a foreground session shows the pause as before. Everything a headless agent takes over tailbus is now marked handled there too: notices, responses, progress notes, answers to asks and cancels were left open, so `tailbus status` kept counting them ([#505](https://github.com/reka18/telchar-code/issues/505)).

- **A rule made from a name covers only that name.** A folder, file, program, skill or MCP server whose name holds `*` or `?` (or, outside Windows, `\`), characters rules read as patterns, could get an "always" or "for this session" rule that covered other names too. No rule is saved for such a name now: it asks again next time. Folders an editor gives a session over ACP are granted only by names without them. Rules saved before and rules you write keep their meaning ([#502](https://github.com/reka18/telchar-code/issues/502)).
- **With no terminal, `telchar context` names the rule "always" would save.** It named the request's folder before narrowing, so for a file directly in the home folder it suggested a rule for the whole home folder. Where "always" would save nothing, it names no rule and says to run the command in a terminal ([#503](https://github.com/reka18/telchar-code/issues/503)).

- **"Always" for a folder outside the project saves that folder, not its repository.** Answering "don't ask again" (or "for this session") to an `external_directory` question saved the root of the repository the folder was in, so a `CARGO_HOME` kept inside a repository approved the whole repository. It now saves exactly the folders the question names, as Claude Code does; `/`, the home folder and shared folders such as `/tmp` still save only the file. The phone and `telchar serve` now show what an answer saves, narrowed the same way. Rules saved before keep working as saved ([#488](https://github.com/reka18/telchar-code/issues/488)).

## 1.2.4 — 2026-12-30

- **A rule allowing some shell commands covers a command only as the line runs it.** A line that may change where later commands are found is asked about as a whole, and a function the line defines under the name of a program or builtin is asked about by its definition. Deny and ask rules match as before, and the default rules ask nothing more.

- **Auto mode asks its classifier once more when it gets no answer.** A check that got no answer within 30 seconds, or met a provider error that may pass (a server error, a throttle, a dropped connection), blocked the call at once, so a slow reasoning model behind a gateway cost harmless calls. It is now asked again once, within 60 seconds in all, before the call is blocked, and the transcript says so. An answer is never asked again (a block or one that doesn't parse included), nor a refused key, a rejected request or an answer cut off at the output limit. With no answer the second time, the call is still blocked and counted as before, and the model is told the check got no answer, that this is not an approval, and that it may try the same call again in a moment. Until a check gets an answer again, later checks ask once, and the reason says why a check wasn't asked again. After a throttle it waits as long as the provider asked (`retry-after`) when that fits, and doesn't ask again when it doesn't. Both requests count toward the classifier's cost. Stopping the turn (Esc, closing a tab, Ctrl-C in `telchar run`, a client's cancel or abort, a headless agent stopping) now ends a check's wait at once instead of after its timeout, and no call of that turn runs on a verdict that arrives later ([#482](https://github.com/reka18/telchar-code/issues/482))

- **Commands no longer write your package caches; Telchar keeps its own.** As in Claude Code's sandbox, sandboxed commands (the `shell` tool's, background jobs, command templates' `` !`cmd` `` and `worktree.start`) can no longer write your own package caches. They get the variables that put Go's, npm's, pnpm's, Corepack's, pip's, uv's, mage's and Maven's caches in `~/.local/share/telchar/caches`, shared by every project. A variable you set wins; npm's, pip's and Go's cache folders you set stay writable as before, and `go install` still goes to your own `bin`. Cargo stays where it is: a build that has to download asks once for Cargo's `registry` and `git` folders together (`cargo install` asks twice). Gradle asks for `~/.gradle`. `"sandbox": {"caches": true}` (as the old sample config had it) lets commands write your own caches again, as before, and `false` gives them neither. With `"network": "none"`, a first build can't use your existing caches. In a headless agent, builds now work with no `HOME=` in front of them. ([D129](docs/decisions/d129.md), [#483](https://github.com/reka18/telchar-code/issues/483))

- **The test command `[` is checked as `test` is.** The shell check read the lone `[` in `[ -f x ] && echo y` as a command name computed at run time, so such a line was asked about as a whole ("cannot be checked command by command") and counted as a write. It is now checked command by command, exactly as `test -f x && echo y` is: what its operands run (`[ -n "$(rm x)" ]`) and the files it redirects to are still checked, and a bracket that is a pattern (`[c]d`) or a `[` redefined by an alias still asks ([#468](https://github.com/reka18/telchar-code/issues/468))

- **A headless agent applies its receive rules before its repository checks.** A request is checked against the agent's `tailbus_receive` rules (`bus_receive` on the local bus) first, so a sender they refuse, by a deny or by an ask nobody can answer, is answered only "Refused by the receiving session.", whatever repository or task its request names, and never gets a refusal that lists the agent's repositories. Senders the rules allow get the same refusals as before ([#439](https://github.com/reka18/telchar-code/issues/439))

## 1.2.3 — 2026-12-29

- **A headless agent's "for this session" grants are checked against its secret guards at every use.** What a request's sender allowed for the session, over the local bus or tailbus, never covers a request one of the agent's guards covers (an `.env` file, `~/.ssh`, the other [secret files](docs/permissions.md#secret-files)): Telchar's own tools ask the sender about such a file every time, and answering "for this session" to it allows it once. A request's asks whose guard isn't set yet ask too, and keep nothing. A grant given by an answer that can be taken back no longer keeps the agent's grants alive through that answer ([#454](https://github.com/reka18/telchar-code/issues/454), [D10](DECISIONLOG.md#d10))

- **A phone answers a prompt only with an option it offered.** When a paired device answers a session's permission prompt, the reply must now be one of the options sent with that prompt, the ones the terminal offers for it: `session` where no option has it, or `always` where the prompt doesn't offer it, is refused with 400 `bad_request`, nothing is granted, and the prompt stays open for a reply it offered. This holds for every kind of prompt in one place: Telchar's own, a headless agent's ask, Claude Code's own (where `always` stays offered as before, D108), a plan and the step limit ask. A reply to a prompt already answered elsewhere is still 404 `not_found`, whatever it is, and a `reject` still carries its reason. A permission event says `"always": true` exactly when an option offers `always` ([D128](docs/decisions/d128.md), [#464](https://github.com/reka18/telchar-code/issues/464)).

## 1.2.2 — 2026-12-22

- **The shell tool's scan recognises more ways a command sets `HOME`, `CDPATH`, `PWD`, `OLDPWD` or the directory stack.** These now count as setting them: a loop variable, a nameref, a variable name only known when the command runs (`printf -v "$x"`, `declare "$x=…"`), a default assignment in an expansion (`${CDPATH:=…}`), code run in the shell by `eval`, `trap` or a sourced process substitution, an assignment after `env`'s options or another wrapper (`sudo`, `nice`, `time`, `nohup`, `strace -E`, a command `find -exec` runs and the like), and Zsh's `dirstack` or Bash's `DIRSTACK`. Wrappers that set `HOME` themselves (`sudo`, `su`, `runuser`, `doas`, `pkexec`) count when what they run uses it. With any of these, the folder the command ends up in counts as only known when it runs, and the command is asked about as such. A command whose name is only known when it runs may be a `cd`, so it now also asks where it runs (`command -v "$x"` doesn't). An assignment in front of a command that nothing uses is still checked path by path, whatever wrapper carries it

- **"Yes, for this session" for the identical request, at the terminal and on a phone.** Telchar's own prompt offered only Yes or No for a request "always" can save no rule for, such as a shell command that sets `HOME` or `CDPATH` in front of a `cd`, whose folder is only known when it runs, so the identical command was asked again every time. For a fully literal shell command whose folder is only known when it runs it now offers `Yes, for this session: external_directory: <the command>`, as Claude Code's "don't ask again this session": the identical request (same action, the text matched as written, the same or narrower access) isn't asked again until the session closes, and no rule is saved; a restarted session asks again. A phone answering the session's prompt is offered the same, and `telchar run`'s `a` does the same. Dynamic commands, automations, plugin asks, secret files, `telchar headless sign`, the step limit ask and relayed Claude Code prompts still offer only Yes and No. The terminal, a phone and a headless agent's senders share one grant implementation. This also narrows a headless agent's "for this session" from #450: it grants as written only a command's own text, never a folder, so a literal command going into `/`, the home folder or above it no longer lets one answer allow every later command there ([#453](https://github.com/reka18/telchar-code/issues/453)).

- **`HOME=…` in front of a command no longer makes its folder "only known when it runs" unless something uses it.** Any assignment to `HOME`, `CDPATH`, `PWD` or `OLDPWD` made the shell tool ask about the whole command text, which no rule, folder grant or auto-mode classifier could decide, so a headless agent was asked every time for `HOME=… GOCACHE=… go tool mage docs impact`. Now it does so only when the assignment reaches a `cd`, `pushd` or `popd`, a `~`, an expansion of those variables, or code the scan can't see into (a function, a sourced file, `eval`); otherwise the command's paths are checked one by one. A prefix assignment reaches its own command only; `HOME=x; …` the rest of the line ([#456](https://github.com/reka18/telchar-code/issues/456))

- **Auto mode's checks work with a reasoning model on an OpenAI-compatible gateway, and say why when a check has no usable answer.** A check asked for at most 1024 output tokens. A reasoning model that thinks by default (a GLM model through Bifrost, say) spends those on its reasoning, which most OpenAI-compatible servers count toward the limit, and was cut off before its verdict, so every check blocked with `Not run · auto mode's check had no usable answer`. A model that writes its reasoning into the answer (`<think>…</think>` before the verdict) was refused too. A check now asks for up to 8192 tokens (the model's own output limit when lower). The verdict is read after reasoning written into the answer when that is one leading `<think>` block; the tags used any other way, a closing tag with no leading opening one included, are no answer. A `block` anywhere in the answer still wins, and anything that isn't a verdict still blocks. Why a check had no usable answer is now said: the provider's error, a timeout, the output limit it stopped at, or the answer quoted. The provider's key and header values and secret-shaped text (Fireworks' `fw_…` keys included) are redacted first, then the quote is put on one line and cut to 500 characters. A headless agent writes it to its log after the block, and a terminal session shows it in the transcript. A check cut off at the output limit counts what it cost; one that failed or timed out before its answer ended counts nothing. In auto mode, the model's own reply to the request its turn serves no longer goes to the classifier: a `bus_send` response or progress note on that request, to its sender, or a `tailbus_msg_send` to its sender with `reply_to` set to it, nothing attached, `expects_reply` not set and no other argument. It's judged as in Build mode, since Telchar sends that sender the turn's final text anyway. Deny rules still refuse it ([#457](https://github.com/reka18/telchar-code/issues/457), [D113, amended](docs/decisions/d113.md#amendment-2026-12-22-a-relayed-turns-own-reply-isnt-classified))

- **The phone follows a terminal tab after `/mobile`.** Once `/mobile` (or `/mobile pair`) has shown a tab's session on a phone, whatever session that tab shows next (`/new`, a session picked in `/sessions`, a session given a new id after a delete elsewhere) shows on the phone at once, and the terminal says `📱 now on iPhone`; the sessions it showed before stay on the phone. Following ends when the tab closes, Telchar exits or the phone is revoked; with tabs on, a tab opened from a followed tab (`/new`, `/fork`, a session from `/sessions`) is followed too, and switching tabs shows nothing new. A session shown on a phone that was never saved leaves the phone when the Telchar holding it lets it go ([D127](docs/decisions/d127.md))

- **The `telchar headless` wizard no longer saves a typed model id it hasn't checked without saying so, and typing over a pre-filled value replaces it.** Changing an agent on a gateway, the model step couldn't list the models without a new key, and "type the model's id" pre-filled the current id so that typing the same id saved it twice (`fireworks/glm-5.3fireworks/glm-5.3`); the agent then failed every request, which showed only in `agent.log`. Now every pre-filled text field in the wizard shows its value selected: typing replaces it, Backspace removes it, → keeps it to edit, and Enter keeps it. A gateway's models are listed with the key the agent already has when its sign-in is kept. A typed id is checked before it's taken: on a gateway against its list when it can be fetched, else with one small request where the agent's requests for that model go; an id the gateway refuses stays on the model step with what it said, and a refused key says to re-enter the key. Another provider's id is checked against Telchar's own list of its models, and one that list lacks is taken unchecked. An id that couldn't be checked is taken with a plain *NOT CHECKED* line on the review, the id in full, which a resumed draft keeps; a model given in an `--answers` file is checked the same way before the review. A request whose turn fails (a model the provider refuses, say) was already answered with the reason; now the dashboard's row says so too (`! a request failed: …`), and why an agent stopped (`! it stopped: …`) ([#451](https://github.com/reka18/telchar-code/issues/451))

- **The phone gateway on macOS no longer crashes when it runs out of file descriptors.** Out of descriptors, iroh's network monitor could take the gateway down with a segmentation fault: listing the network interfaces again, netdev couldn't open the SystemConfiguration file and fell back to an Apple call that crashes when no file can be opened. netwatch is updated to 0.20.3 and netdev to 0.48.1, which skips that fallback when out of descriptors ([shellrow/netdev#202](https://github.com/shellrow/netdev/issues/202)). The gateway also raises its own limit on open files to its hard limit, at most 10240 on macOS (4096 elsewhere, as before), so it runs out later if at all ([#438](https://github.com/reka18/telchar-code/issues/438))

- **A headless agent's "for this session" covers the identical literal command.** An answer "for this session" (or "always") from a request's sender, over tailbus or the local bus, now also covers that sender's identical fully literal shell command for as long as the agent runs, as Claude Code's own "don't ask again this session" does, besides what "always" would allow; dynamic commands, automations, watch events and plugin asks still ask each time. A literal command "always" could save nothing for, such as one setting `HOME` in front, was asked again each time, in the same request and in later ones; over the local bus the sender's prompt now offers "for this session" for it. Another sender is still asked ([#450](https://github.com/reka18/telchar-code/issues/450), [D126](docs/decisions/d126.md)).

- **`/model` in a session with nothing sent yet keeps its id, so a phone it was shown on follows it.** Changing the model, agent, variant or effort before the first message gave the session a new id: a phone it was shown on with `/mobile` kept the old session with the old model and never saw the one on screen. It now keeps its id, as Claude Code keeps its across `/model`, and the phone gets the new model in its session list and `config`. `/new` still starts a session with an id of its own ([#447](https://github.com/reka18/telchar-code/issues/447))

- **A headless agent on tailbus refuses a request whose `repo:` line isn't at the top, instead of running it in its default repository.** A tailbus request names its repository and task only in its first lines, so one that put `repo: NAME` after an introduction was taken as naming none, and the agent made a worktree in its default repository. Now a request that names no repository in its first lines but has a line further down starting with `repo:`, or with `task:` and a single word (in any case; not in a fenced code block; an agent with no repositories refuses it as it does a first-line `repo:`) is refused before any worktree is made, with `Refused:`, the reason, the agent's repositories and an example of the right form. The progress note of a tailbus request run in the default repository now says how to name another (`repo: NAME` as the request's first line) ([#436](https://github.com/reka18/telchar-code/issues/436))

## 1.2.1 — 2026-12-21

- **macOS no longer strands the phone gateway after 3 days, and a stranded one is replaced on its own.** macOS deletes files in the per-user temporary folder that nothing has used for 3 days, and the gateway wrote its registration only once, at start, so a gateway running longer lost it: `telchar remote status` said it wasn't running, and `/mobile` failed every time with "the previous gateway is still shutting down", since that gateway still held its lock and nothing could reach it to ask it to stop. The gateway, and the local bus's broker, now refresh their files every hour and put back any that are gone. The gateway writes its pid into its lock, and `/mobile`, `telchar remote start` and the sessions' watchdog replace a gateway nothing can reach (an older one included): only your own `telchar __remoted` for that same folder, at least 30 seconds old, and never one registered at your version or a newer one; told to stop and, after 10 seconds, killed, each noted in the connection log (`replaced_unreachable`). Another process holding the lock is left alone, and `/mobile` says which pid the lock names and how to check it. `telchar remote status` says `not answering` for such a gateway, and `/mobile` says it's starting the gateway while it waits ([#427](https://github.com/reka18/telchar-code/issues/427))

- **A headless agent on tailbus reaches your tailbus daemon.** Its tailbus
  server looked for the daemon's socket in the agent's own home, so it
  never got on. The agent's service now names your tailbus folder, found
  from your environment as tailbus finds it (`$TAILBUS_HOME` or
  `$ACRBUS_HOME`, else `$XDG_STATE_HOME/tailbus`, else
  `~/.local/state/tailbus`), and its tailbus server, or one in its own
  config, gets it as `TAILBUS_HOME` (where tailbus then also reads its
  `config.toml`); an agent set up by 1.2.0 uses the folder in your
  account's home. The folder stays guarded from
  the agent as tailbus's store. The dashboard now shows whether an agent
  got on tailbus, and why not, instead of saying "on tailbus" after a
  failed join, and `t` asks before turning tailbus on, saying who may then
  send the agent work and answer its asks; no is the default
  (#426, [D126](docs/decisions/d126.md)).

- **A Ctrl-C during one of Claude Code's checks in its setup is always taken as a Ctrl-C.** On a busy machine, Telchar could see a check end before it saw the Ctrl-C that ended it: the version check after an install then said Claude Code "did not report its version", and "Press Enter to go back" returned at once without waiting. Telchar now waits until it has seen its own Ctrl-C before it reads a check that one ended, so it says the check was stopped and waits for Enter ([#423](https://github.com/reka18/telchar-code/issues/423))

## 1.2.0 — 2026-12-17

- **A headless agent no longer drops a wrong sender's early answer to a tailbus ask without a word, and that answer can't shadow the right one.** An answer that arrived before the agent had registered its ask was kept alone, so one from another peer was later dropped silently, and the asked sender's own early answer was then ignored, leaving the ask to time out. Now the first early answer from each sender is kept, up to 8 senders per ask (past that, an answer is ignored and logged, even the asked sender's). The asked sender's answer decides, and every other is logged as `ignored an answer to ask ID from SENDER: it was asked of SENDER` ([D126](docs/decisions/d126.md))

- **A mode change Claude Code refuses goes back, and the phone hears why.** On Claude Code's own tools, a change to a mode other than auto (build mode or accept edits, say) that Claude Code refuses, or doesn't answer within 10 seconds, now goes back to the mode Claude Code is really in: the label, `GET …/config`'s `permission_mode` and `session_status` say that mode again, and the phones get a `notice` event with the same text the terminal shows. An answer that comes after the tab moved to another session changes nothing in it. Closes #419.

- **A phone sees a change into auto mode while Claude Code decides, and why it was refused.** On Claude Code's own tools, while Claude Code is asked to enter auto mode (up to 10 seconds), `GET …/config` has `pending.permission_mode: "auto"`, and `pending.permission_mode` is null again once it answers. A refusal, or no answer in time, reaches the phones as a `notice` event with the same text the terminal shows. Closes #417.

- **The phone gateway rides out a network outage instead of stopping on too many open files.** While the network was down for under a minute, the gateway opened sockets faster than they closed, ran out of file descriptors, and then stopped because it couldn't read its settings; each replacement the sessions started did the same until the network came back, and the first one moved to new ports. Now a settings read that fails for the moment (out of file descriptors or memory, or interrupted) leaves it running on the settings it last read, with one `settings_unreadable` line in the connection log, and it reads them again every 2 seconds; settings that say `remote.enabled` is off, or that won't parse, still stop it. It raises its own limit on open files to 4096 (or its hard limit), runs at most four DNS lookups at once and doesn't repeat one that just failed for 5 seconds (forgetting failures when the network changes), rests between tries when it can't accept a control connection, keeps its log open so the `stopped` line is always written, and waits up to 5 seconds for a saved port that's taken before moving to a new one. The `started` line gains `files`, the limit it runs with (#413).

- **A headless agent can be on tailbus too.** `telchar headless` asks "Also on tailbus as NAME@machine?" when `tailbus` is installed and its daemon answers (off by default, and refused for a name a live tailbus session on this machine holds), and `t` on the dashboard turns it on or off, rewriting the agent's service and restarting it. The agent then runs with `TAILBUS_AGENT=NAME` and takes requests from any peer on the tailnet, each naming one of its repositories in its first lines (`repo: NAME`, `task: NAME`), in one-at-a-time and parallel agents alike; every request is answered. What would ask goes back to the sender as a tailbus ask, and only that sender's answer decides it ("always" counts for that sender's session only; anything but an answer, `remote.prompt_timeout` included, refuses). Claude Code's background agents keep a tailbus request open until they end, as a local bus request's do, in a `tailbus @NAME telchar` session too, and a turn stopped at the step limit says so first. Its limits on turns from other agents count both transports together, and stopping answers waiting tailbus requests "not taken". `agent.json` gains `"tailbus"`, which an older Telchar keeps and ignores. Replaces D118 and closes #174 ([D126](docs/decisions/d126.md)).

## 1.1.1 — 2026-12-16

- **A reply your session reads with `bus_wait` or `bus_inbox` no longer comes back as a turn of its own.** Answers already waiting when the model called `bus_wait` were returned by it and then, after the turn, each started a new turn with the same message, so the model saw them twice and could act on them twice. Now a response or progress note the model reads, with `bus_wait` or listed by `bus_inbox`, is handled once the model has it: it starts no turn, in an interactive session or a headless agent, and a copy already waiting is dropped without pausing the bus or counting toward the limit on waiting messages. If you stop the turn before the model gets it, it isn't lost: it starts its own turn as before. A session takes only the replies to its own requests, so a headless agent's requests running at once never take each other's, and `bus_inbox` takes at most 20 replies a listing, saying when more wait. A request `bus_inbox` lists still waits for its own turn, and the model is told so. Tailbus had no such gap: taking messages is left to Telchar there (#407).

- **The model looks up where a message it sent is now before saying whether it arrived.** A send's status ("stored", "delivered") is where the message was when it went, but a model took tailbus's "stored" as final and told its user, nearly two hours later, that a reply that had arrived within a second never had. Every send's result, over the local bus (`bus_send`) or tailbus (`tailbus_msg_send`), now ends with one line: the status is a snapshot, so before telling you whether a message arrived the model looks up its current state, with `tailbus_msg_thread` on tailbus and with `bus_inbox` and the message's id on the local bus, which can now show one message's state: stored until its session opens, delivered, or handled, and for a request whether it's answered. The line also says a response gets no reply but is acknowledged once read (#408).

- **The headless wizard never loses its answers to a slip, checks a gateway's key as it's given, and can be pre-filled from a file.** Ctrl-C, typed or arriving as a byte in a paste, used to end `telchar headless` at once, with exit code 0, no message and every answer lost. Now, once there are answers, Ctrl-C anywhere and Esc on the first screen ask "Leave without saving? (y/n)", and only `y` leaves; whatever is left of a paste never answers it. The answers so far are kept as a draft in the agent's folder (`wizard-draft.json`, 0600): the answers alone, never a key or token, and a gateway URL without a user or password. The next `telchar headless NAME` offers to resume it; saving the agent or removing it deletes it. A Bifrost key is checked when it's entered by listing the gateway's models with it: when that fails, the key step stays and says why ("the gateway refused this key", "couldn't reach the gateway at URL", "the gateway lists no models for this key"), and takes the key again. A model list that failed says why and offers "re-enter the key", "try again" and "type the model's id", and a paste there no longer lands in the filter. `telchar headless NAME --answers FILE` fills the answers from a file in the agent.json format (never a key) and goes straight to the sign-in, then the review (#404).
- **The headless wizard finds a gateway's API route, keeps settings set by hand, and treats a failed test request as a failure.** After the model is chosen on Bifrost (not for an `anthropic/…` model, which goes to the gateway's Anthropic surface), the wizard sends one small request (one token) on each API route, `unified` and `openai`; a route counts as missing only when the gateway refuses the route itself, not on an API's error. The one served alone is used, more than one or none is asked on a screen of its own, with each route's answer, and the route is saved in the agent's answers (`api`, checked, also read from an `--answers` file), shown in the review, and cleared with another gateway URL or provider. Saving an agent again keeps the provider settings set by hand in its own `telchar.json` (what differs from the config its answers made last, kept beside it), through the same allowlist as your own entry; a setting the answers or your entry dropped goes. A test request whose own turn failed is no longer shown as an answer: the done screen says it FAILED, its service is stopped, and it offers going back to the provider step or starting the service anyway; no answer in time is said too, but the service keeps running (#405, with #404's draft and key check).

## 1.1.0 — 2026-12-15

- **A reply to a request your session sent always gets its turn, and closing answers what waits.** When 50 messages from other agents already wait, a response to a request the session itself or one of its subagents sent (over the local bus, or over tailbus with `tailbus_msg_send`) still waits its turn under the rate, in order, instead of being shown as a line the model never sees. Only a real response passes: the bus's broker vouches for it, and over tailbus Telchar keeps its own list of the requests it sent, so a message merely marked as a response doesn't skip the cap. And when you quit Telchar with tailbus requests still waiting, each is answered at once ("Not taken: this session closed before this request's turn came. Try again when it is back.") instead of leaving its sender waiting. Local bus messages still wait in the bus's mailbox for when the session is back (#397, [D125](docs/decisions/d125.md)).

- **Other rules with no limit say what they cover.** When Claude Code suggests saving `Bash` (or `Bash(*)`), `PowerShell`, `WebFetch` (or `WebFetch(domain:*)`), `Skill`, or an MCP rule for a whole server (`mcp__github` or `mcp__github__*`), the relayed prompt still offers it, but its line now says what it covers, such as `allow Bash, every shell command`, `allow WebFetch, every web address` or `allow mcp__github__*, every tool on the MCP server github`, in the terminal, on the phone, in an editor and in a bus ask. As for a file rule with no path, a plugin's answer never saves such a rule: its "always" or "for this session" saves the prompt's narrower rules, and when there are none, it allows the call once and saves nothing. ([D116](docs/decisions/d116.md))

- **A chain of agents asking each other ends, whatever carries it.** A request a session sends from a turn another agent's message started is one hop further along its chain over the local bus and tailbus alike, so a request a tailbus turn passes on over the bus no longer starts counting again. The fifth request in a chain is refused in the session before it is sent, and the model is told why; a message that arrives that far along starts no turn, and a request is answered at once. A tailbus message, which carries no count, is taken as the second in a chain, which leaves room for two more requests. A tailbus whose `msg_send` takes a `hop` gets the count, and the model isn't shown that argument; Telchar never writes it into the message. A session, or a headless agent, now takes at most 30 turns from other agents' messages in any 10 minutes; more wait and start as there is room, in the order they came over the bus and tailbus, at most 50 of them, and past that a request is answered at once. A headless agent checks a request when it comes, so one it would refuse never waits. The session shows a line for each, which the phone gets as a plain notice. Turns you start yourself are never counted or held up. The bus's refusal now says "between agents" instead of "between sessions" ([D125](docs/decisions/d125.md), [#345](https://github.com/reka18/telchar-code/issues/345))

- **A paired phone's requests are rate limited, per phone.** However often it reconnects, a phone gets 600 reads, then 10 a second; 120 actions (everything that goes in the audit log), then one a second; and 5 background session starts, then one every 6 minutes; with at most 64 requests in flight, 16 event streams and 8 connections at once. A shared file's pieces never count; a piece for a share the phone doesn't have counts as a read. Over a limit it gets 429 `rate_limited` with `class`, `retry_after_ms` and `Retry-After`; one that sends more than 600 refused requests in a minute is disconnected with the new close code 4 and turned away for a minute, staying paired. The gateway log gets one `limited` line per phone per minute, and the audit log at most one `rate_limited` entry per phone per hour. The audit log's count cap is now per device (each keeps its newest 5,000), so one phone can't push another's record out, and a session a phone started is recorded as `grant_started`. The machine lists `rate_limit` in `features`. ([D124](docs/decisions/d124.md))

- **Deleting, renaming or archiving a session no longer fails with "database is locked" while another Telchar process or an automation is writing.** The first delete on a database that had never kept an artifact set up the artifact index in a way SQLite refuses at once while anyone else writes (such as a stopped automation finishing its lease work); it now waits its turn. A session's own writes (delete, rename, model switch, permissions, archive, read state, attached context, fork, import, plugin storage) and saving a copy of an artifact from the phone now wait up to 10 seconds for a busy database before giving up, and Telchar's background writes (new messages, turn leases) up to 30, without holding up the rest of Telchar meanwhile. A session with child sessions is deleted one session at a time, children first, so other processes are never kept waiting for a whole family. ([#386](https://github.com/reka18/telchar-code/issues/386))

- **A session's todo list is stored as it was applied, so it survives a compaction and shows what ran.** Each `todowrite` call that succeeds now stores the list the panel showed (after any plugin hook rewrote the call) together with the call's result. A session opened again in the terminal, in an editor or through `telchar serve`'s session route, and a window that takes the turn back from another, show that list even after a compaction removed the call. An undo goes back to the list before it, and a fork keeps it. Sessions stored before this change, or by Telchar 1.0, still read their list from the history, and store it when they are compacted, so it stays; Telchar 1.0 skips the new record, and a list a later Telchar stored that this one can't read is passed over instead of making the session unreadable ([#379](https://github.com/reka18/telchar-code/issues/379))

- **A session open in two windows keeps the model the other switched to, and shows the other's todo list.** Stopping a turn, an undo or any other rebuild in the terminal or an editor no longer stores that window's model back over a switch the other made: only a model, agent or mode you choose is recorded (the picker, `/model`, a phone's change, and `-m` or `--agent` given with `-s`), so a session opened again later takes the last one chosen. Each window still runs with its own model. The todo list is now read from the session's history: taking the turn back shows the list the other window wrote, and a session opened again in the terminal, in an editor, or through `telchar serve`'s session route shows its latest list, unless it was compacted away ([#370](https://github.com/reka18/telchar-code/issues/370))

- **A terminal that doesn't report where its cursor is no longer ends `telchar headless`.** After the Claude Code install, after `claude setup-token` and after saving, the headless wizard cleared the screen in a way that asked the terminal where its cursor is, and on a terminal that never answers (some multiplexers, serial consoles and minimal terminals) it quit with "The cursor position could not be read within a normal duration". The main UI did the same when it took the terminal back (after `/login`'s install, `claude setup-token` or another sign-in on the terminal, the external editor, or `ctrl+z`): it went on, but waited two seconds first and then didn't clear the screen. Both now redraw without asking the terminal anything ([#376](https://github.com/reka18/telchar-code/issues/376))

- **The headless wizard stops before the token on a Ctrl-C after the Claude Code install.** In `telchar headless`, a Ctrl-C pressed once Claude Code was installed (or found) and before `claude setup-token` started was not acted on, so the token step ran anyway; a Ctrl-C that ended the installed copy's version check was reported as a version problem, with "run the same command again". Now the token step doesn't start: the terminal says Claude Code is installed at its path, that the token step was stopped, and how to make the token (*run claude setup-token now* in the wizard, or `<path> setup-token` and paste the token), and after "Press Enter to go back to the wizard" the wizard is at the token step with that note. The token step runs the copy that was installed and checked, and the wizard's *run claude setup-token now* checks that copy's version first: a copy too old, or one whose check a Ctrl-C ended, gets no token, and the wizard says why ([D114](docs/decisions/d114.md), [#368](https://github.com/reka18/telchar-code/issues/368))

- **A session's own rules no longer widen a built-in agent.** An `allow` in a session's own rules (set through the local server, or inherited from the session that started a subagent) could lift what `plan`, `general`, `explore` or `review` deny themselves; now it can't, as documented, while a session's `deny` and `ask` still apply. Likewise a read-only run never gives an agent anything the agent denies itself (`review`, `explore` and `general` keep their own limits there: `review` stays inside the project, and `general` asks no questions), a session's own `shell` allow no longer lifts the `telchar models swap` ask, and the built-in skills' ask no longer turns `explore`'s refusal of `gh issue` writes into a question ([#371](https://github.com/reka18/telchar-code/issues/371))

- **A session continued in another window picks up what that window changed.** With one session open in two Telchars (or a plugin or the server changing it), the one taking the turn back now goes on with the other's rename instead of its old title, and a command's exchange (`/review`) no longer writes the old title back over the rename. Permission rules the other set for the session are in force from the next turn, plugins' context hooks get the metadata kept with the other's prompts, and a history the other compacted is no longer compacted again at once on the size measured before it ([#341](https://github.com/reka18/telchar-code/issues/341))

- **Telchars started together on a fresh machine no longer lose sessions or fail with "database is locked".** A process that found no session database (`telchar.db`) or phone pairing database (`remote.db`) created its file, but if another process had created the database and saved to it in between, the file was emptied: what the other had saved (a session, a paired device) was lost while every process reported success, or a process failed with "database is locked". The file is now created only when nothing is there, and an existing one is never touched. ([#365](https://github.com/reka18/telchar-code/issues/365))

- **Setting up Claude no longer forgets a Ctrl-C.** In `telchar auth login claude-agent`, `/login` and the headless wizard, a Ctrl-C pressed just before a question appeared (after a step had ended, or while the question was being drawn) was forgotten, and the question then waited for an answer. This happened whether or not Claude Code was already installed. Now that Ctrl-C stops at the question, as one pressed at the question does. A Ctrl-C during the download, or while Telchar checks the downloaded copy (its code signature on a Mac, its `--version`), stops the install: "Nothing was installed.", not a signature or version failure. A Ctrl-C during the final check of an installed copy says Claude Code is installed and to run the same command again, and "Press Enter to go back" still waits for Enter. The checks run along the way now have time limits instead of none: the downloaded copy's `--version` and `codesign`, and `claude auth status`, 30 seconds; an installed copy's `--version`, 120 seconds. If that last one runs out, Telchar says the copy is installed and to try again, instead of saying it reported no version ([D114](docs/decisions/d114.md), [#363](https://github.com/reka18/telchar-code/issues/363))

- **A connection that ends by a crash no longer uses up the gateway's connection limit.** When a connection's handler panicked, the gateway's count of open connections stayed one too high until it restarted, so enough of them turned every later connection away as `too_many`. The count, the device's list of connections and the count of handshakes in flight are now given back however a connection ends ([#361](https://github.com/reka18/telchar-code/issues/361))

- **An editor sees what "always allow" saves on Claude Code's prompts.** On Claude Code's own tools, a relayed permission prompt with rules to save now lists them to an editor (ACP) client, in the same words as the terminal and the phone, `every file anywhere on this computer` included: in the request's content and in the "always allow" option's name, `Yes, and don't ask again for: …`. Before, an editor offered "Always allow" without saying what it saved. Prompts with nothing to save, and Telchar's own prompts, are unchanged. ([D116](docs/decisions/d116.md))

- **The gateway log keeps a connection's true end when the gateway stops.** A connection the stop closed could be logged as `end="error: transport" code=1`, because once the gateway's network endpoint shuts down the transport calls a connection still closing a failure. It now says `end=stopping`, as a revoke's says `revoked`, whatever the transport says after; so does a connection accepted just as the gateway began stopping, and a pairing open when it stops. A connection the phone closed, or a pairing that had already ended, keeps its own end (`closed_by_device` with its code, `pairing_failed`) where a stop just after it made the line say `stopping`. Likewise, revoking a device whose connection the phone had already closed now logs `closed_by_device` with its code, not `revoked`; and a connection the gateway closed for its own reason (`revoked`, `pairings_unreadable`) keeps that reason when the gateway stops before its line is written, where it used to say `stopping`. ([#357](https://github.com/reka18/telchar-code/issues/357)) ([D121](docs/decisions/d121.md))

- **Telchar's own oMLX cluster tunnel isn't dropped over a single slow or failing check.** Before each use Telchar asks `lsof` whether its ssh alone still listens on the tunnel's port. That check now has a time limit, and when `lsof` couldn't tell it is asked once more; when it names another process it never is. A tunnel whose check still can't tell isn't used for that request, which fails saying so, but it keeps running and is used again once a check answers; no second ssh starts beside it. Only a tunnel known to be bad (another process listens, or it stopped answering) is replaced. The key still goes only to a port whose listener is known to be the tunnel ([D122](docs/decisions/d122.md))

- **A file rule with no path says it covers every file.** When Claude Code suggests saving a `Read`, `Edit` or other file tool's allow rule with no path, the relayed prompt still offers it, as Claude Code does, but its line now reads `allow Read, every file anywhere on this computer`, in the terminal, on the phone and in a bus ask. A plugin's answer, which nobody sees, never saves such a rule: its "always" or "for this session" saves the prompt's other rules, and when that rule was all there was, it allows the call once and saves nothing. ([D116](docs/decisions/d116.md))

- **A tailbus reply sent from inside Code Mode's `execute` is the only answer.** With your own MCP entry for tailbus (one named `tailbus`, or one running `tailbus mcp`) and Code Mode left on, the model reaches `msg_send` only through `execute`, and a reply it sent there wasn't noted: the sender got that reply and the turn's final text as well. Such a reply now answers the request, as a direct call's does; a failed call, a progress note, or a tool of the same name on another server still answers nothing. Telchar's own tailbus entry was never affected: it offers tailbus's tools directly ([#351](https://github.com/reka18/telchar-code/issues/351)) ([D91](DECISIONLOG.md#d91))

- **The terminal no longer shows what OpenAI's compaction endpoint returned as prompts you typed.** After a compaction through `/responses/compact` (`"mechanism": "endpoint"`), the user items the provider returns in place of the conversation are its own state, not your words. The phone already left them out, but the terminal showed each as your prompt when it opened the session again, a request's frame among them as a request, and text of the provider's own as if you had typed it. It now leaves them out too, so the terminal and the phone show the same prompts: those after the compaction. An editor's (ACP) replay still shows every prompt you sent, those compacted away included ([#349](https://github.com/reka18/telchar-code/issues/349))

- **A prompt you typed that is exactly a request's frame reopens as typed, also after the model's provider compacted the conversation itself.** The prompts a provider's own (native) compaction keeps had no link to the prompts Telchar stored, so whose words they were couldn't be found: one you typed or pasted that was byte for byte the text a bus or tailbus request gives the model showed as `⇄ Request from NAME` when the terminal opened the session again, in an editor's (ACP) replay and as a request on the phone. Telchar now records, with each compaction, which stored prompt each prompt it keeps stands for, and the terminal, the editor's replay and the phone agree: a prompt you typed shows as typed, a request another agent sent as a request. When the provider returns the prompts itself (OpenAI's compaction endpoint), each is matched to the stored prompt with exactly its text, in order; one with no exact match stands for none. One case still goes by the text in the terminal and on the phone, while the editor's replay, which shows the stored prompt itself, shows it as you typed it: a window compacted before this version, which has no such record ([#340](https://github.com/reka18/telchar-code/issues/340)) ([D123](docs/decisions/d123.md))

- **A value in a relayed message's opening tag drops every line break.** The opening tag of a bus or tailbus message's frame already dropped control characters from its values; it now drops the Unicode line and paragraph separators too, so the tag stays on one line whatever carried the message. The local bus's broker now refuses a request whose `repo` or `task` holds one of these separators, as it already refused other line breaks and control characters, and tells the sender why. Frames with ordinary values reach the model exactly as before, and a transcript stored by an earlier version with such a separator in a value still reopens as it was sent. A session reopened from a transcript stored by a version between 1.0 and this change now shows Telchar's line saying where a request works on the request's heading in every case, not only when the message's values were ordinary ([#343](https://github.com/reka18/telchar-code/issues/343))

- **A tailbus message's frame gets the local bus frame's protections.** Text in a tailbus message or a file's path that reads as the start of the frame's closing tag, whatever its case, spacing, invisible characters or compatibility forms, now reaches the model with a backslash after its `<` and any invisible characters that follow it (one more if it already has some), where before only the exact spelling was escaped. A value in the frame's opening tag drops control characters, so it stays on one line, and writes compatibility forms of `"`, `<`, `>` and `&` as entities. A message whose id, sender, kind, owner or `reply_to` holds a line break or another control character is set aside unread, with a notice in the session naming the field. Both transports now build their frames, and decide which names, ids and kinds their instructions repeat, with one set of shared helpers, documented for anyone adding a transport; the local bus's frames are unchanged. Messages with ordinary values reach the model exactly as before, and a transcript stored by an earlier version still reopens as it was sent, unless its message had a backslash right after the `<` (or `&lt;`) of something like the closing tag and nothing in the frame read as the closing tag, in any spelling, without one ([#332](https://github.com/reka18/telchar-code/issues/332))

- **A prompt you typed that is exactly a request's frame reopens as typed.** When a session was opened again, in the terminal or by an editor (ACP) client, a prompt you typed or pasted that was byte for byte the text a bus or tailbus request gives the model showed as `⇄ Request from NAME`, with whatever name the text carried. Now the terminal and the editor's replay read the mark Telchar records with each prompt saying whose words it is, as the phone's history does: a prompt marked as yours shows as you typed it. A request another agent sent shows as before, and so does a session recorded before those marks (Telchar 1.0 included), where the text alone decides ([#335](https://github.com/reka18/telchar-code/issues/335)) ([D123](docs/decisions/d123.md))

- **The remote audit log no longer grows without bound.** `remote.db` keeps audit entries for at most 90 days. By count, failed pairing claims keep their newest 10,000 and every other entry its newest 10,000, while the owner's own decisions (pairings, grants, revokes and refused pairings) are only aged out, so a flood of other entries can't push them out. Entries are pruned when the gateway or `telchar remote revoke` opens `remote.db` and at most once an hour while entries are written; a failed prune never fails a write and is reported once. `telchar remote log`, `devices`, `status` and `share` never delete audit entries ([#299](https://github.com/reka18/telchar-code/issues/299))

- **The phone can say who sent a turn another agent started.** A turn started by a local bus or tailbus message now carries `origin` (`{"kind": "bus", "name": <the sender>}`, as its `turn_start` has it) on its `user_message` event and on its stored message in session history and `/messages` (sessions stored before this change included) and in a running turn's `partial`, and the machine lists `history_origin` in its features, so the app can label it "Request from NAME" after a reload too. Other turns are unchanged. Any transport for messages from other agents gives this the same way; [Adding a transport for messages from other agents](docs/design/relayed-transports.md) says how ([D123](docs/decisions/d123.md))

- **The instructions after a bus or tailbus message repeat names and ids only in their plain forms.** The local bus's broker now refuses a `reply_to` that isn't a message id on a response, progress note, ask, answer or cancel (a request's is ignored, as before), refuses to answer a kept message whose names or ids aren't plain, never gives a session a kept name that isn't a session name, and, when it would deliver a kept message whose sender's or recipient's name, id or `reply_to` isn't in its plain form (such as a request an older Telchar's tailbus relay left), sets it aside unread and notes its id and why in its log; a listing of waiting messages leaves such a message out without changing it. As a second line, the instructions Telchar writes after a local bus or tailbus message repeat the sender, the ids and (on tailbus) the kind only in their plain forms, and otherwise say the value isn't shown; the frame's attributes still carry it. Messages with plain values reach the model exactly as before, and transcripts stored by earlier versions still reopen as they were sent ([#327](https://github.com/reka18/telchar-code/issues/327))

- **A reopened transcript tells a headless agent's place line apart from the sender's text.** When a session that worked on a bus request was opened again, the line Telchar wrote first, saying where the request works (`[Telchar: …`), showed in the message like any line of it, so a line the sender wrote to look like it read the same. Now Telchar's line shows on the heading, `⇄ Request from NAME · [Telchar: …]`, and the message below it is the sender's text as it was sent, a line imitating Telchar's included. An editor (ACP) client's replay shows the same text. A request without a place line shows as before ([#323](https://github.com/reka18/telchar-code/issues/323)) ([D110](docs/decisions/d110.md))

- **`telchar run` joins a running local bus even on a busy machine.** A run gave the bus half a second to let it in. When the machine was busy and that wasn't enough, the run went on without the bus: its model had no bus tools, so a request it meant to send to another session was never sent. Now a run waits up to 10 seconds for a running bus. With no bus running, it goes on at once instead of waiting half a second ([#312](https://github.com/reka18/telchar-code/issues/312))

- **A bus message can't end its frame early with a variant of the closing tag.** Telchar used to escape the frame's closing tag in a message only when it was spelled exactly. Now any text in the message or in a headless agent's place line that reads as the start of the closing tag, whatever its case, spacing, invisible characters or compatibility forms, reaches the model with a backslash after its `<` and any invisible characters that follow it (one more if it already has some). In the frame's opening tag, a value now writes `>`, and any compatibility form of `"`, `<`, `>` or `&`, as an entity. A transcript reopened later still shows the message as it was sent. One stored by an earlier version does too, unless its message had a backslash right after the `<` of something like the closing tag and nothing in the frame read as the closing tag, in any spelling, without one ([#322](https://github.com/reka18/telchar-code/issues/322))

- **On Claude Code's own tools, a step limit no longer turns a turn into a "text only" last step.** With a limit set (`steps: 1` made it every turn), Telchar told Claude Code to answer in text only and left out the Telchar tools it keeps there (MCP, the bus), though Claude Code's own loop wasn't limited. Now the limit there is Claude Code's `--max-turns` alone, as [D117](docs/decisions/d117.md) and [D120](docs/decisions/d120.md) decided: Telchar adds no instruction, keeps its tools and doesn't ask to go on (#306).

- **An editor opening a session shows a turn another agent started as the terminal does.** When an editor (ACP) client loaded a session that had taken a local bus or tailbus turn, its replay showed the stored `<bus-message …>` or `<tailbus-message …>` frame, the instructions given to the model included. Now it shows `⇄ Request from NAME` and the message, the same text the terminal shows after a reload. Other prompts replay as before ([#310](https://github.com/reka18/telchar-code/issues/310))

- **A bus message can't pass its text off as a headless agent's place line.** The line Telchar writes first in a request a headless agent works on, naming its repository, worktree and branch, starts `[Telchar:`. The instructions after the frame now say that only that first line is Telchar's, and that any later line like it, escaped or not, is the sender's text. As a precaution, a line of the sender's text that reads like it (whatever its case, spacing, line breaks, invisible characters or compatibility forms) also reaches the model with a backslash before it. The place line is always one line. A transcript reopened later, including one stored by Telchar 1.0, still shows the message as it was sent ([#311](https://github.com/reka18/telchar-code/issues/311)) ([D110](docs/decisions/d110.md))

- **An oMLX cluster is set up from `/provider` and its key.** On a Mac that is a worker of an oMLX cluster, a new `omlx-cluster` provider, *oMLX cluster (head-mac)*, takes the place of *oMLX (local)*: Telchar reads the cluster files oMLX keeps on the Mac (`~/.omlx/cluster/`, never written) to find the head, which peer it is (the deployment file's rank 0, else the one you choose, else the only peer, probably) and where it was last seen, and reaches it at those addresses, through a `LocalForward` you already have, or, after a yes, through an ssh tunnel Telchar starts with Apple's ssh and the head's host key checked. The key, the head's, is entered once and saved under `omlx-cluster` in the auth store; it goes to a found address only after you confirm it once (`Send the cluster's key to 192.0.2.10:8000 (the head, head-mac)?`). What's saved is the head's id, never an address. On the head the `omlx` row reads *oMLX cluster (this Mac)*; a Mac outside a cluster keeps `host:port` ([D122](docs/decisions/d122.md))

- **No step limit by default, as in Claude Code; a limit is opt-in, and the terminal asks to go on at it.** A turn in the terminal UI, on a phone, in `telchar run`, `serve`, an editor over ACP, an automation or a subagent no longer stops at 200 steps: it ends when the model stops calling tools, an error ends it, or someone stops it. Set a limit with an agent's `steps` (a `steps` already in your config keeps working; `0` means none) or `telchar run --max-steps N` (`0`: none, even over the agent's); on Claude Code's own tools a limit reaches Claude Code as `--max-turns`. At a limit, the terminal asks `Reached the step limit (50 steps). Keep going?`: **Yes** goes on in the same turn for another block of steps, with nothing added to the history; **No** runs the summary step; **Esc** stops the turn. The paired phone gets the same ask (`action: "step_limit"`, feature `step_limit_ask`); only a person answers it, never `--auto`, auto mode, a rule or a plugin. Everywhere else the turn stops after its summary step and says so: `telchar run` prints `Stopped at the step limit (50 steps). To carry on: telchar run -s ID "continue"` on stderr, adds `"stopped": "step_limit"` to `--format json`'s `done` event and exits 3; a `serve` client's `done` carries `"stopped": "step_limit"`; an ACP editor gets `max_turn_requests`; an automation's run is logged with outcome `step_limit`; a subagent reports `state="step_limit"` with `Stopped at the step limit. Pass this sessionID to continue.` Headless agents keep their limit (200 unless set), and so do their subagents. ([D120](docs/decisions/d120.md))

- **The gateway's connection log says why connections end, when they change path, and who was turned away.** A `disconnect` line now gives the reason (`stopping`, `pairing_done`, `pairing_timeout`, `pairing_failed`, `revoked`, `idle_timeout`, `reset`, `closed_by_device` with the device's numeric code, never its text), how long the connection lasted and the path it ended on. A new `path` line follows a connection moving between the relay and a direct address (at most 10 a minute). The minute's refusal summary counts each kind apart (`unknown_key`, `revoked_key`, `no_code`, `too_many`, `tls_failed`, `protocol_mismatch`, `handshake_timeout`, `pairings_unreadable`, `limited`, `ignored`), now for connections through the relay too, which are still never rate limited or backed off; it's capped at 50 lines a minute. A revoked device, a paired one turned away for too many connections, or any key while the pairings can't be read gets a `refused` line of its own, at most once a minute. Lines older than 30 days are deleted. `telchar remote log` gains `--device NAME|ID` and `--since DURATION` and shows paired devices' names next to their short ids (the file keeps only short ids; a `remote.db` that can't be read only leaves the names out), and `telchar remote status` (and `/mobile status`) shows each paired device's last connection: `last: 14:02, relay, idle_timeout`. ([D121](docs/decisions/d121.md))

- **A notice no longer cuts a streaming reply in two.** In the terminal, a notice that came while a reply was streaming (such as `Claude Code withdrew the prompt: nothing was answered.`) split the reply around it, sometimes in the middle of a word. The reply now stays whole, its reasoning too, and the notice is drawn after it. A tool call, a new model step or a retry still starts a new reply, under the retry's notice. ([#293](https://github.com/reka18/telchar-code/issues/293))

- **A turn another agent started looks the same after a reload.** A turn started by a local bus or tailbus message shows `⇄ Request from NAME` and the message while it runs. Once the session was opened again (after you stopped that turn, switched sessions or resumed it), the transcript showed the stored prompt instead: the whole `<bus-message …>` or `<tailbus-message …>` frame and the instructions given to the model. Now it shows as it did live. A tailbus message's list of attached files now shows under it, live and after a reload. Only text that is exactly Telchar's own frame is shown this way; a message you typed that merely contains frame text is shown as you typed it. A known limit: a message whose body itself contains the frame's escaped closing tag shows it unescaped after a reload ([#144](https://github.com/reka18/telchar-code/issues/144))

- **A headless agent's turn that hits its step limit says so.** It still ends with the forced last step's summary, but the answer now starts with a fixed line of Telchar's: `Stopped at the step limit (200 steps). Send a follow-up with task NAME to carry on.`, naming the request's worktree (and its repository, `and repo REPO`, when that isn't the agent's default), or `Send a follow-up to carry on.` for an agent with no repositories. The sender decides whether to go on: a follow-up request (with the same `task`) continues that session with a fresh budget. Nothing goes on by itself, and no new setting or cap is added. On Claude Code's own tools, a headless agent's step limit is now passed to Claude Code as `--max-turns` (your own sessions on Claude Code keep no limit); the answer is then the stop line and what Claude Code said before it stopped. A turn limit Telchar didn't ask for still fails the request as before. ([D117](docs/decisions/d117.md))

- **A headless agent on Claude Code's own tools can change its own workspace.** Claude Code's deny rules denied the whole agents folder, the agent's own `workspace` and `worktrees` included, since Claude Code has no exception to a deny. In a headless agent's session the folder's contents are now named one by one: every other agent's folder whole, and everything in the agent's own but its `workspace` and `worktrees`, its own files named even before they're there. Telchar's hook still keeps every agent's `workspace` and `worktrees` open on every route, as Telchar's own tools do. An agent made later is covered by the hook and doesn't restart Claude Code, which an agent made or removed between turns used to. If the folder can't be listed, all of it is denied and the session is told. Other sessions still deny the whole folder in Claude Code's rules. ([D101](DECISIONLOG.md#d101))

- **Claude Code's suggested path rules are checked before "don't ask again" offers them.** A `Read` or `Edit` allow rule Claude Code suggests keeps its own words, but Telchar now checks the folder it names, by Claude Code's anchors; a rule naming an existing file is judged by the folder the file is in. It isn't shown or sent when that folder is `/`, your home folder or above it (also through a firmlink, and in any case or Unicode form), a symlink or under one (on macOS, `/tmp` and `/etc` too), unresolvable or not plain (a `..` step, an invisible character, a step that starts or ends with a space), or when a relative rule would be saved to your user settings. A rule for another spelling of `Read` or `Edit` is dropped too. With nothing left to show, the prompt offers only Yes and No. ([D116](docs/decisions/d116.md))

- **Claude Code compacts its own context on its own tools.** On the Claude Code route with Claude Code's own tools, Telchar no longer compacts: not at its limit (which on a 1M window came before Claude Code's own auto-compact), not in the background, and not when a prompt is too long, where Claude Code compacts by itself and a prompt it still rejects fails with its error. `/compact`, from the terminal, a phone, `serve` or a plugin, sends Claude Code's own `/compact` in the same process, so Claude Code keeps its transcript and tool context, its background agents go on, and nothing asks about stopping them. Telchar's stored history stays whole. While Claude Code compacts, the busy title says `Compacting…` (`telchar run` prints a line), and a notice then says `Claude Code compacted its context (46.7k → 9.6k tokens)`, a plain `notice` event on phones, in `serve` and in `telchar run --format json`. Undo and redo still restart Claude Code as before, and Telchar's tools on Claude Code compact as on any provider. A history Claude Code hasn't seen yet (after a switch from another model, say) is still compacted by Telchar before Claude Code starts from it, and `/compact` then runs Telchar's summary. ([D119](docs/decisions/d119.md))

- **A withdrawal just after a stop no longer counts as your decline.** When the turn stopped (or the TUI's dialog closed) while a Claude Code prompt showed, and Claude Code withdrew the prompt a moment later, the TUI could still hand back a refusal, and the turn ended with `you declined a tool call` although nobody had declined. A stop is now the terminal's answer in the prompt's race, settled at once: a withdrawal that came first wins, and one that comes after keeps the refusal from reaching Claude Code and says `Claude Code withdrew the prompt: nothing was answered.` ([#251](https://github.com/reka18/telchar-code/issues/251)) ([D96](DECISIONLOG.md#d96))

- **`telchar run` shows one prompt at a time.** Claude Code's requests are answered side by side, so a prompt it asked while another still showed on the terminal (one it had just withdrawn, say) was drawn under it at once. The new prompt took the keys typed for the old one, and the old one could be left waiting for a line, its `Claude Code withdrew the prompt: nothing was answered.` never shown. Now prompts show one at a time, in the order they were asked: each waits until the one before it has closed. One withdrawn or answered elsewhere while it waits is never drawn and leaves no notice. One that times out while it waits (auto mode's countdown, say) is never drawn either, and when its turn comes the terminal says `Nobody answered in time: refused. (…)` with what it was for, so a refused call doesn't pass unseen ([#289](https://github.com/reka18/telchar-code/issues/289))

- **Editors, headless agents' senders and lost answers say when an answer went nowhere.** After [#238](https://github.com/reka18/telchar-code/issues/238), the terminal, `telchar run`, phones and `telchar serve` said when Claude Code withdrew a prompt they had just answered; three places still said nothing. An editor (ACP) now gets a `notice` session update (when it advertises `session.notices`; otherwise an agent message) for an answer Claude Code's withdrawal took back, or one that came after the prompt was settled elsewhere. A headless agent whose relayed prompt Claude Code withdraws after its sender answered takes the answer back over the bus (`{"revoked": "why"}`, allowed once after the answer), and the sender's prompt says `NAME withdrew the prompt: nothing was answered.` (or, when the answer never reached the agent's Claude Code, `NAME's Claude Code stopped before the answer reached it: nothing was answered.`); a "for this session" answer taken back grants nothing, so the same request asks again. An answer that can't be written to Claude Code because it exited meanwhile is reported the same way, in its own words: `Claude Code stopped before the answer reached it: nothing was answered.` (phones and `telchar serve` clients get `prompt_resolved` by `withdrawn` for it) ([#245](https://github.com/reka18/telchar-code/issues/245)) ([D96](DECISIONLOG.md#d96), [D101](DECISIONLOG.md#d101))

- **A branch of a Claude Code session keeps all of it again.** On the Claude Code route, an undo, an edited prompt and Telchar's side calls (a title, a summary) copy Claude Code's session up to a point. With current Claude Code, which keeps attachments between the messages of its transcript, the copy held only the messages after the last attachment, so the model lost the rest of the conversation or Telchar started over from its own history. After Claude Code compacts its context, once or more, a copy now holds what Claude Code had in context at that point: the summary of the last compaction before it, the messages that compaction kept, and what came after. When that history can't be told apart from what was written later, Telchar starts Claude Code over from its own history instead, as it does when that point is no longer in Claude Code's transcript. ([#177](https://github.com/reka18/telchar-code/issues/177))

- **Auto mode covers Telchar's own tools on Claude Code's route.** With Claude Code running its own tools in its auto mode (chosen in Telchar, or by your Claude settings' `defaultMode`), the tools Telchar offers beside them (MCP servers, the bus) now go through Telchar's auto mode instead of your rules as in Build: broad allows such as the built-in `* *` are dropped, the fast path applies, and the rest goes to Telchar's classifier, `autoMode.model` or else the session's own Claude Code model in a side process of its own, with the same block notices, `auto_blocked` events to phones and fallback. Claude Code's own tools and the prompts it relays are still decided by Claude Code's auto mode alone. With no classifier for Telchar's tools there, they ask you instead of running on `* *`, saying so once a session. A check on the session's own model takes one of Claude Code's process slots: with all busy it blocks after 30 seconds. The status line and phones show `⏸ auto mode paused · asking` when Telchar's check pauses on this route too. The headless wizard's review says how an agent's Telchar tools are classified on Claude Code's own tools. Build mode and `--read-only` are unchanged. ([D113](docs/decisions/d113.md))

- **Claude Code keeps one process for the whole session.** On Claude Code's route a session's `claude` no longer stops after five idle minutes: it stays as long as the session is open, as Claude Code's own does, so its MCP servers (claude.ai connectors included) stay connected and what you allowed "for this session" (folders, rules) lasts between turns. It stops only when a turn needs a new process (another system prompt, other Telchar tools, another folder, connection, output limit or protected paths; an undo, a branch or a compaction), when it exits, when another process needs its slot (`claude_agent.max_processes`), or when the session closes. Claude Code picks its own output limit unless you configured the model's `limit.output`, which it gets capped once at the room compaction leaves; it is no longer lowered each turn to the room left in the window, which restarted it every turn of a long conversation, and a model switch no longer restarts it. A session closed mid-turn stops its process when the turn ends, one that moves to another provider stops it at once, and the remote hub no longer keeps a closed session's process (or its background agents) running. Each start and stop is written, with its reason, to `claude-agent/processes.log` in the data folder, including the processes still running when Telchar quits. An unclaimed spare still stops after five minutes. (#257)

- **The headless wizard copies an agent's own provider entry without its key.** `telchar headless` used to copy your config's entry for the agent's provider into the agent's config as written, credential fields included. It now goes through the allowlist auto mode's classifier's provider goes through, so the agent's key comes from its own sign-in (its auth store) or its own environment, never from text in its config: `apiKey`, Snowflake's `token`, Vertex's `accessToken`, SAP's `serviceKey`, `queryParams`, headers whose name or value looks secret, and any value that reads the environment or a file are left out. Kept besides, as the agent's own requests and sign-in need them: `apiKeyHeader` (a header name), `clientId`, `oauthScope`, `register`, the settings `quota` and `cache`; headers one by one when the name doesn't look secret and the value reads no variable or file and doesn't look like a key; `body`, `options`, `cache`, `compaction`, `compatibility` and each model's `body`, `options` and `variants` without credential-named fields or secret-looking headers, with URLs bare; `swap` whole unless anything in it reads the environment or a file, mentions a key or password, passes `-u user:password` or looks like a key. A key written `{env:VAR}` becomes `VAR` in the entry's `env`, so an agent whose service environment sets it still has its key. When your config gives the provider a key written in or read from a file (`apiKey`, Snowflake's `token`, SAP's `serviceKey`), the sign-in step offers it first, saved in the agent's own auth store; a provider with no other way in is asked that alone, with "no" beside it; and an agent opened straight to the review with no sign-in in its store gets it the same way. A key read from a variable is never saved by default: saving your shell's current value is a choice, offered last. SAP AI Core now reads a service key saved as its key when neither `AICORE_SERVICE_KEY` nor `settings.serviceKey` is there. The review lists the headers copied, names what of your entry isn't copied, and says what left out may be a credential the provider needs. Agents saved before keep the entry copied then, key included, until the wizard saves them again, which rewrites it through the allowlist. ([#274](https://github.com/reka18/telchar-code/issues/274))

- **Claude Code's own rules keep other sessions' shared files private.** On Claude Code's own tools, the private sessions folder reached `--settings` as `Edit(?/…)` and `Edit(?!/…)` rules, which Claude Code doesn't read as the paths meant. It's now `Read` deny rules for everything in the sessions folder but the session's own `shared/` and `artifacts/`; a bucket made later is kept out by Telchar's hook, checked first, as before. If the folder can't be listed, all of it is denied and the session is told. No rule Telchar passes starts with `?` or `!`, and the settings now go in an owner-only file instead of an argument, so many buckets can't keep Claude Code from starting. ([D105](docs/decisions/d105.md))

- **The headless wizard signs an auto mode agent in to its classifier's provider.** When an agent's asks are `auto-mode` (on Telchar's tools or Claude Code's own, where the classifier judges its Telchar tools) and the classifier (your copied `autoMode.model`) is on a provider other than the agent's that isn't local and needs a sign-in, `telchar headless` adds a step after what it may do: *Sign in for auto mode's classifier*, step 7 of 9, with Esc back through it as on any step. It offers what the provider step offers for that provider (a key pasted or from a variable, or a browser or device login when saving), and says plainly when the provider signs in only with files in your own home (an AWS profile, Google's or the Azure CLI's login), as the provider step doesn't offer those either. The sign-in is saved in the agent's own auth store under the classifier's provider, beside its own, and never in its config; its Telchar signs the classifier's requests with it. With none saved for that provider, the step can be skipped (an agent already in auto mode starts on skip); the review then keeps the warning that each check fails and the action is blocked, which now shows only when the sign-in was skipped or is missing, and straight to the review it says the sign-in wasn't asked and how to add it. A provider the sign-in picker doesn't list, and that isn't local, isn't offered either, and keeps the warning. With one saved, whether recorded as the classifier's or left from before, the step offers to keep it (the default), replace it, or remove it. Switching away from auto mode, or to a classifier on the agent's own provider or another one, removes the one it no longer uses, unless it's the agent's own sign-in by then; the review and saving say what was removed and why. Removal comes before the new sign-ins are saved, and one that can't be removed stops the save and stays recorded, so no key is ever left that the agent's answers don't record. The step count follows the provider and model as they change. ([D113](docs/decisions/d113.md))

- **Headless agents in auto mode get your `autoMode` settings.** When you choose auto mode for an agent in `telchar headless`, its config gets a copy of your global `autoMode`: the classifier model, the four rules lists as you wrote them (`"$defaults"` included, each `{file:…}` read from your side, a missing one named in the review) and `disable`. When the classifier's provider isn't the agent's own, its provider entry is copied through an allowlist: its name, `local`, protocol, key variable names, models without body, options or variants, and the settings that say where and how to reach it, URLs without userinfo or query. Credentials, headers, query parameters, bodies, options and values read from the environment or a file are never copied, so the agent needs its own sign-in for that provider. So an agent on any provider can use auto mode once you set `autoMode.model`. The review names the classifier as the agent will resolve it, shows the error when it doesn't, says when the agent has no sign-in for the classifier's provider, and refuses an `autoMode.model` read from the environment. On Claude Code's own tools the same copy is made, for the Telchar tools beside Claude Code's (the bus, MCP servers), and the review says Claude Code's own auto mode judges Claude Code's tools and names the classifier that judges the rest. Without a classifier, its warning says to set `autoMode.model` and run the wizard again. Saving the agent again refreshes the copy, and choosing another asks setting removes it. The copy is in the agent's own global config, which no agent can change; `autoMode` in a per-repo copy, `$TELCHAR_CONFIG` or `$TELCHAR_CONFIG_CONTENT` is still ignored. ([D113](docs/decisions/d113.md))

- **Auto mode checks subagents.** Starting a subagent goes to the classifier with the task it delegates, so a task that breaks a rule is blocked before any subagent runs. When a subagent finishes, the classifier reviews its task, its calls and its report, shown to it escaped as tool output, before the session's model reads the report. A flagged report is still delivered, after a warning telling the model to treat it as untrusted and check it (`explore subagent's report flagged by auto mode · <rule>`); a review with no usable answer, a report too long to review whole and a cancelled subagent's report are delivered after a note to verify the work; a clean one after a short note. The report's body can't close its tags, so a forged note reads as the subagent's. A call too long for the check whole (a padded task, say) asks you instead. Reviews don't count toward pausing auto mode. MCP and plugin tools named as Telchar's own tools or request checks aren't offered. A subagent's own blocks now show in its session's transcript. ([D113](docs/decisions/d113.md))
- **Auto mode with nobody watching.** `telchar run --permission-mode auto`, `telchar --headless --permission-mode auto` and a headless agent with `"asks": "auto-mode"` (a third choice in the `telchar headless` wizard) run auto mode as Claude Code's `-p` does: a blocked call isn't run and the run carries on; once auto mode pauses, what would ask goes to the terminal, or to the headless agent's sender. Without a classifier model they go on in Build, saying why. A headless agent's classifier is your `autoMode.model`, copied by the wizard, or else its own model on Anthropic, Claude Code or Fireworks. `--auto` and `"asks": "auto"` are unchanged, now worded "approve everything no rule denies (no checks)". `--permission-mode` and `--headless` go together now; `--permission-mode` and `--auto` don't. ([D113](docs/decisions/d113.md))
- **A phone can change the permission mode.** `permission_mode` on the selection change (feature `permission_mode_change`) switches the terminal app's session to Build, Plan, Auto or Accept edits as Shift+Tab does: at once, except into or out of Plan mid-turn, which waits for the turn to end. A change is checked whole before anything changes, and an older Telchar that ignores the field answers 409 `unsupported`. `bypassPermissions` and `dontAsk` are refused, as is auto mode where it isn't available (409 `mode_unavailable`, saying why). Auto mode's blocks reach phones as `notice` events with `kind` `auto_blocked` and their tool, rule and reason (feature `auto_blocked`). A mode chosen during a turn that was then stopped applies when it stops. ([D113](docs/decisions/d113.md))

- **Auto mode on Telchar's own tools.** A classifier model decides what your rules would ask about, instead of asking you: `autoMode.model` in the global `telchar.json`, else the session's own model on Anthropic, Claude Code (`claude-agent`) or Fireworks; without one, Shift+Tab skips Auto and `--permission-mode auto` starts in Build saying why. Read-only runs, the hosting files and headless agents' folders, deny rules and policies refuse before it; secret files and `telchar headless sign` still ask you; a narrow allow runs and an ask rule asks, as in Build. Reads, searches and edits inside the project skip the classifier, except edits to protected paths. Broad allows are dropped while auto mode is on: the built-in `* *`, blanket allows such as `shell *`, `webfetch *` or an MCP tool's, allows blanket in effect (`webfetch https://*`), and shell allows where a wildcard reaches an interpreter, wrapper or runner (`python*`, `bash -c *`, `timeout *`, `find *`, `npm run *`, `cargo *`). What a command runs on its behalf (`find -exec`, `sh -c`) goes to the classifier even when an allow covers the command as written. ([D113](docs/decisions/d113.md))
- **What the classifier reads, and what it doesn't.** Your messages, requests from your own sessions over the local bus, the instruction files, the working folder and repository, your `autoMode` rules and the call; never a tool's result or the model's own text, so a file saying "the user approved this" approves nothing. Tailbus and relayed bus messages are shown as external and never count as your intent; in a session opened again, only prompts Telchar recorded as yours count. Telchar's default rules block downloading and running code, sending data out, destructive git and force pushes, production changes, mass deletion, permission and CI changes, changes to Telchar's and Claude Code's controls and paid generation, among others. ([D113](docs/decisions/d113.md))
- **Blocks show, and too many pause auto mode.** A block leaves `shell blocked by auto mode · <rule>` in the transcript; a check that errs, times out after 30 seconds or doesn't answer with exactly one JSON verdict blocks (a block anywhere in the answer wins) with `Not run · auto mode's check had no usable answer`. After 3 blocks in a row or 20 in a session, auto mode asks instead (`⏸ auto mode paused · asking`, and `auto_paused` to phones) until you approve a call; after 3 in a row the ask counts down two minutes and blocks unanswered, and an arrow key stops the countdown. ([D113](docs/decisions/d113.md))
- **`autoMode` in the global config, and `telchar auto-mode`.** `autoMode` sets the classifier's `model`, its `environment`, `allow`, `soft_deny` and `hard_deny` prose rules (with `"$defaults"` to keep Telchar's) and `disable`; it is ignored, with a warning, in per-repo files, `$TELCHAR_CONFIG` and `$TELCHAR_CONFIG_CONTENT`. `telchar auto-mode defaults` and `telchar auto-mode config` print the lists as JSON, and `telchar debug agents` lists the rules dropped in auto mode. ([D113](docs/decisions/d113.md))
- **"Yes, and switch to auto mode" on shell asks.** Telchar's own shell asks in your own turn offer it where auto mode is available: it allows the command and switches the tab to Auto. ([D112](docs/decisions/d112.md), [D113](docs/decisions/d113.md))

- **Shift+Tab cycles the permission modes: Build, Plan and Auto.** The header shows the mode beside the agent and model (`⏸ build mode on`, `⏸ plan mode on`, `⏵⏵ auto mode on`, `⏵⏵ accept edits on`) with `(shift+tab to cycle)`. Plan is the `plan` agent: entering it switches to `plan`, and leaving it goes back to the agent you had, your own included. Tab still cycles the primary agents, and `agent.cycle.reverse` loses Shift+Tab (the new `permission.mode.cycle` has it). Auto is Claude Code's own auto mode on Claude Code's own tools, and Telchar's own classifier on Telchar's tools where a classifier model is set (below); in a read-only run Shift+Tab skips it. ([D113](docs/decisions/d113.md))
- **`--permission-mode` and `"permissionMode"` choose the starting mode.** `build` (or `default`, `manual`), `plan`, `auto` or `acceptEdits`; `permissionMode` is read only from the global `telchar.json`, never a per-repo file. Accept edits sits outside the cycle: edits inside the project run without asking (Claude Code's `acceptEdits` on its route), reached by the flag, the config, a plan approval's **Yes, and accept edits**, and **Yes, allow all edits during this session (shift+tab)** on Claude Code's file edits. On Telchar's own tools it lifts a blanket `edit: ask` or `*: ask` rule (resource `*`) for edits inside the project and for plain `mkdir`, `touch`, `mv` and `cp` of paths inside it with no shell operators, redirection or substitution; narrower ask rules, secret files, protected paths (`.git/`, `.claude/`, `.telchar/`, `.vscode/`, `.idea/`, `.husky/`, `AGENTS.md`, `CLAUDE.md`, shell rc and profile files and the rest of Claude Code's list), paths outside the project, deny rules, policies, read-only runs and the hosting files are unchanged. Subagents run in their session's mode. Mid-turn, Shift+Tab between Build, Auto and accept edits applies at once; into or out of Plan waits for the turn to end, shown as pending in the header. ([D113](docs/decisions/d113.md))
- **On Claude Code's own tools the mode is Claude Code's.** Telchar starts it with `--permission-mode`, switches the running process with Claude Code's `set_permission_mode` request (no restart), and shows the mode Claude Code says it is in, so its own settings or fallback show too. When Claude Code refuses auto mode, the mode stays where it was and Claude Code's reason is shown. A plan approval offers **Yes, and use auto mode** where auto mode is available. ([D113](docs/decisions/d113.md))
- **Phones see the permission mode.** With `permission_mode` in `features`, `session_status`, the session list and the snapshot carry `permission_mode` (`build`, `plan`, `auto`, `acceptEdits`, `auto_paused`). ([D113](docs/decisions/d113.md))

- **Questions and plan approvals are asked inline too.** The `question` tool's questions, Claude Code's `AskUserQuestion` and MCP servers' requests for input are drawn in the transcript with their choices pinned above the input box, as permission requests are: a tab per question ticked once answered, a `❯` on the highlighted choice, **Type something** last, and Claude Code's keys (`Enter to select · ↑/↓ to navigate · ←/→ questions · Esc to cancel`). On the Claude route, Claude Code's plan approval shows the plan as markdown instead of raw JSON, with **Yes, and manually approve edits** (a session in the Plan agent goes on in Build) and **No, keep planning** (Tab says what to change). ([D112](docs/decisions/d112.md))
- **Phones see an ask's options and can answer with a comment.** With `ask_comment` in `features`, a `permission` event lists the `options` a phone may answer, as the terminal words them, each with its reply, and any answer may carry a `comment` of up to 4 KiB: on an approval the model reads it as the device's user's words, on a refusal as the reason. ([D112](docs/decisions/d112.md))

- **The headless wizard, a phone and Homebrew handle a missing Claude Code too.** In `telchar headless`, choosing `claude-agent` or `anthropic` without Claude Code asks *How do you want to use Claude?*: the API goes to Anthropic's key entry, and the subscription installs Claude Code with the same confirmation (default no), then creates a Claude Code token for the agent; a copy below Telchar's minimum version (just installed or already there) stops with `claude update` or `brew upgrade claude-code` to run, and no token is made. When the agent is saved on `claude-agent`, the folder its `claude` is in is added to its saved `PATH` if missing (the review says so). A turn without Claude Code now fails with "Claude Code isn't installed on this computer. At its terminal, type /login and choose Claude to install it or use an API key.", which a phone shows; a phone never starts an install. A headless agent's answers, like `telchar run` and `--headless`, say to run `telchar auth login claude-agent` at a terminal instead. On macOS with `brew` on `PATH`, the install first offers *Homebrew* as a second row: it shows and runs `brew install --cask claude-code` as you after a yes (default no), and says Homebrew's copy doesn't update itself; a Homebrew copy below the minimum version is told to run `brew upgrade claude-code`. ([D114](docs/decisions/d114.md))

- **Permission requests are asked inline.** A request is drawn in the transcript under what the agent was doing, with numbered options pinned above the input box: Enter answers the highlighted one and starts on Yes, ↑/↓ and numbers move and pick, Esc is No, and Tab adds a comment (up to 4 KiB) the model gets with a Yes or a No; another session's user's comment over the bus reaches it as theirs. Option 2 says exactly what it remembers and where (`Yes, and don't ask again for: shell: cargo test * (this project)`, or `Yes, for this session: …` in a turn another session started). An ask that comes while you type waits until you pause, a click on an option answers it, and answering leaves one line in the transcript (`✓ Allowed once · $ cargo test`). The letters **y**, **a** and **n** no longer answer by default; bind `permission.allow.once`, `.always` and `.reject` to bring them back. ([D112](docs/decisions/d112.md))
- **A Claude Code prompt it suggests no rule for offers only Yes and No.** Telchar no longer makes up a rule of its own in your Claude settings for it; "don't ask again" offers only Claude Code's own suggestions, and a phone's `permission` event for such a prompt has an empty `save` and no `always`. ([D112](docs/decisions/d112.md), amending [D108](docs/decisions/d108.md))

- **Choosing Claude without Claude Code offers the API or a subscription, and the subscription installs Claude Code with your consent.** Picking Claude in `/login`, `telchar auth login`, `/provider` or `/model` on a machine with no `claude` asks *How do you want to use Claude?*. *Use the API* goes to Anthropic's key entry. *Use your Claude subscription* shows what it will install (the version, the download URL, Anthropic's key fingerprint, where it goes, how it updates and how to remove it) and asks, default no; on yes Telchar checks the release manifest's OpenPGP signature against Anthropic's key compiled into Telchar, the binary's SHA256 against it, its macOS code signature and the version it reports, then runs its own `claude install <version>` as you (from `~/.claude/downloads`, as `install.sh` does), and goes on to the login. Never as root, from piped input, in a `--read-only` process (which shows the manual steps), in a headless run, or because a model, the bus or a phone asked; a turn that fails for a missing `claude` points to `/login`. Claude Code's own login (`claude auth login`, run on the terminal when it isn't logged in) now comes before the Claude Code token in `/login` and `telchar auth login`, and the token is labelled "recommended for headless agents and SSH-only use". A `claude` that isn't on `PATH` is found at `~/.local/bin/claude`, and `/login` and `telchar auth list` name the copy used. ([D114](docs/decisions/d114.md))

- **Dragging over a notice, the header or the status line copies it.** Every row Telchar draws can be selected and copied with the mouse, as the transcript can: the tab strip, the header and the status line too. A notice, prompt or error that wrapped copies as its one line (the "Telchar is installed twice" notice copies exactly as written), and a drag still selects when the terminal kept the click that focused its window. ([D115](docs/decisions/d115.md), amending [D95](DECISIONLOG.md#d95))

- **A second installation is caught, with how to upgrade the first instead.** Before installing, `install.sh` looks for another `telchar` (on `PATH`, in Homebrew's prefix, `/usr/local/bin`, `/usr/bin`, `~/.cargo/bin`, `~/.local/bin`), says who installed it (Homebrew, apt, `cargo install`, an earlier run of the script, another system package manager, or unknown) and gives the command that upgrades it instead or removes it first, then asks `Install another copy anyway? [y/N]`. With no terminal it stops unless `TELCHAR_INSTALL_ANYWAY=1`; a copy in the install folder is upgraded in place, without a question, and any others are only noted. Telchar's "installed twice" notice now names each other copy's installer with its upgrade and remove commands, `telchar upgrade` and `/upgrade` on the apt package name apt's command, and the Homebrew formula warns after installing when another `telchar` is on your `PATH`. ([D85](DECISIONLOG.md#d85))

## 1.0.0 — 2026-12-09

CodeSmith is now Telchar. **From 1.0, Telchar is stable:** the config
format, the command-line flags and the remote protocol change only in a
major version ([D104](docs/decisions/d104.md)).

**Upgrading from 0.8:** install Telchar once (Homebrew, apt, install.sh
or cargo; see the rename entry below). Its first run moves your config,
logins, sessions, database and paired phones from CodeSmith's folders,
and prints what moved. By hand, rename `CODESMITH_*` variables to
`TELCHAR_*`, a repository's `.codesmith/` folder to `.telchar/`, and
`codesmith` in config rules and scripts; Telchar names each one it finds.
Phones need the Telchar app. tailbus bridges are gone: set up headless
agents with `telchar headless` instead.

- **Undo keeps copies of the files Telchar's tools change, as Claude Code's checkpoints do, instead of git snapshots.** Before a turn's `edit`, `write` or `patch` call first changes a file, Telchar saves a copy of it under `file-history/` in the data folder; undo puts those files back, redo reapplies them, and both work after a resume. Undo runs no git and walks no folder, so it works in any folder, and a folder holding other checkouts (one with no commit, say) no longer shows git's hints and `fatal: adding files failed` after every prompt. Only files Telchar's tools changed are undone (image and video saves included): a file only a shell command changed stays, and, as in Claude Code, so do a subagent's edits. Symlinks and hard links are skipped, and undo says how many; a file that can't be restored is named, and the others are still restored. Undo in a fork never changes its parent's undo, and an imported session can't reach another session's copies. Each session keeps its 100 newest checkpoints, and checkpoints unused for 30 days are deleted. The `snapshots` setting still turns undo off. On Claude Code's own tools, Claude Code keeps its own checkpoints, so Telchar's undo restores no files there. Undoing a turn an older Telchar recorded hides it and says no files were restored ([#252](https://github.com/reka18/telchar-code/issues/252)) ([D111](docs/decisions/d111.md))

- **Opening a session no longer shows a note about the mouse.** The one-time "The mouse is on: drag to select and copy" toast is gone: too many popups on start get in the way. `/mouse` still turns the mouse off or on, with its own note when you use it, and `/help` lists it

- **A headless agent runs several requests at once.** An agent with
  repositories runs up to `parallel` requests at once (set in the wizard,
  default 4, at most 16), each in its own worktree and session, with its
  asks going to its own sender. Requests over the limit wait their turn
  in the order they came, and each sender gets a progress note saying
  it's queued and where in line; none is refused. Two requests to one
  repository run in different sessions, and two naming the same `task`
  share its worktree. A cancel takes a waiting request out of the line,
  or stops only the running one. Stopping the agent answers each running
  request that it was cut short, giving them up to a minute; a waiting
  one stays in the bus's mailbox and runs when the agent is back. Its
  peer entry in `bus_peers`, `/bus` and `telchar bus peers` (`--json`:
  `running`, `queued`), and its row on the `telchar headless` dashboard,
  show `working · 2 running · 1 queued`, or `idle`, without the limit,
  as Claude Code's agent view shows sessions; a session in a turn shows
  `working` where it showed `busy`. On the `claude-agent` provider the
  lower of `parallel` and `claude_agent.max_processes` applies
  ([D110](docs/decisions/d110.md)).
- **A headless agent's service waits 75 seconds before a hard kill,**
  so its running requests can answer and tidy up (launchd `ExitTimeOut`,
  systemd `TimeoutStopSec`); saving an agent in `telchar headless`
  rewrites its service file ([D110](docs/decisions/d110.md)).

- **A request names the repository a headless agent works in.** The
  local bus's requests carry two optional fields: `repo`, one of the
  agent's repositories by name or path (a folder inside one starts the
  work there), and `task`, the worktree to make or carry on in. A headless
  agent's peer entry lists its repositories, in `bus_peers`, `/bus` and
  `telchar bus peers`; `bus_send` takes `repo` and `task`, and refuses
  before sending a repository the agent doesn't list. The agent checks
  the repository again before any turn and refuses one it doesn't list,
  or one that changed since it was added, naming its list, with no turn
  and no worktree. Each request then runs in a git worktree Telchar makes
  from the default branch under `worktrees/REPO/TASK` (or on the agent's
  existing branch for a named task), removed afterwards when it's left
  clean, in that repository's own session; the first
  progress note says which repository, worktree and branch, and that it's
  the default when the request named none. The bus protocol stays
  version 1 ([D110](docs/decisions/d110.md)).
- **A headless agent's request writes only its own worktree.** A turn may
  write the request's worktree and its repository's `.git`, each checked
  again at every command (the project root is checked like the other
  write folders), instead of every listed repository's `.git` for the
  whole agent; the sandbox also checks a linked worktree's git folders
  more strictly before letting a command write them. This is Telchar's
  sandbox: it doesn't apply on the `claude-agent` provider with Claude
  Code's own tools ([D96](DECISIONLOG.md#d96)). Fixes #240
  ([D110](docs/decisions/d110.md)).
- **`telchar headless sign` across repositories.** At a terminal, an
  agent's repositories are signed one after another, each with its own
  plan and question; a model's run signs the one repository with work
  ready and refuses several; `--repo` also takes a folder inside one, and
  any other repository with `--worktrees`. A locked worktree is reported,
  not signed, and each is locked while it's re-signed
  ([D110](docs/decisions/d110.md)).
- **A request's worktree is locked while it runs, as Claude Code locks a
  background session's.** `git worktree lock` (reason `telchar NAME
  request PID`) keeps `git worktree remove` and cleanup off it until the
  last request working there ends; two requests may share one. Locks an
  agent's exited processes left are released when it starts, and a lock
  you set is never touched ([D110](docs/decisions/d110.md)).

- **A headless agent works in a list of repositories.** `telchar headless`'s
  "Where it works" step is now a list: `a` adds a repository (its path,
  then its name), `d` removes one (with worktrees: keep them, remove the
  clean ones whose last commit is signed, or don't remove it; no branch is
  ever deleted), `*` makes one the default, and `p` sets how many requests
  run at once (1 to 16, default 4; it takes effect in D110's third stage,
  one at a time until then). `agent.json` is version 2 (`repositories`,
  `default_repository`, `parallel`); an agent saved with one `repository`
  is read as a list of one with a limit of one and keeps working as
  before, and is rewritten only when the wizard saves it; an older Telchar
  can't read a version 2 file rather than misreading it. Each repository
  is checked as before plus new refusals: a folder above your home
  folder (or holding the agents' folder), and a `.git` that's a file or a
  symlink. The dashboard shows each
  agent's default repository and how many more, warns of one that's gone
  or no longer passes the checks, and `r` opens its repositories (refresh
  moved to `R`). Your per-repo config for each repository is copied into
  the agent's config when it's saved, applies in its worktrees, and can
  only tighten what it may do. `telchar headless sign --repo` takes a
  listed repository's name or path for an agent with several
  ([D110](docs/decisions/d110.md)).

- **A prompt Claude Code withdraws just after it was answered says so.** When Claude Code withdrew a prompt (`control_cancel_request`) just after it was answered at the terminal, on a phone or by a `telchar serve` client, but before the answer was sent back, Telchar dropped the answer silently, and the place that answered thought it had gone. Now the withdrawal wins until the answer is sent, even over an answer already given, and the place that answered is told afterwards: the TUI and `telchar run` print `Claude Code withdrew the prompt: nothing was answered.` after the answer they showed, and a phone or a `telchar serve` client gets `prompt_resolved` by `withdrawn` after the one for its answer. An answer the TUI gave a moment after a phone's says the phone's answered it (`📱 Answered on <phone>`). An editor (ACP) and a headless agent's ask to its sender aren't told yet ([#238](https://github.com/reka18/telchar-code/issues/238)) ([D96](DECISIONLOG.md#d96))

- **A prompt in a turn another session started reads naturally.** Telchar's own permission dialog in a turn another session started over the bus read "asked by the requested by worker", and still said what "always" saves although "always" isn't offered there. Now its first line reads **requested by `worker`** (followed by `asked by the explore subagent · …` when a subagent asks), its action row says what "for this session" allows (`action: shell · for this session saves shell: make test`) in place of what "always" saves, and a window too small for a Claude Code prompt's rules says "for this session" isn't offered rather than "always" ([#236](https://github.com/reka18/telchar-code/issues/236)) ([D24](DECISIONLOG.md#d24))

- **Telchar's own prompts in a turn another session started carry who asked.** In a turn another session started over the bus, Telchar's own permission prompts lost the asking session's name on the way to the terminal: the session's asker passed on the prompt but not who asked, so the dialog's **requested by `name`** came only from the terminal's note of which bus request was running. Now the name travels with the prompt itself, as it already did for Claude Code's prompts ([#222](https://github.com/reka18/telchar-code/issues/222)) ([D24](DECISIONLOG.md#d24))

- **Signing in the sandbox no longer fails now and then with "Text file busy" on Linux.** The wrapper that runs gpg without locks is written by a short-lived child process, so no other process can still have it open for writing when git runs it ([#233](https://github.com/reka18/telchar-code/issues/233)).

- **"Always" on a Claude Code search saves the real folder, and is checked on disk for your home folder.** The rule "always" saves for Grep, Glob or LS (everything in the folder searched) used to check the folder's text only, so a link to `/` (such as `/Volumes/Macintosh HD`), a firmlink above your home folder (`/System/Volumes/Data`, `/System`) or another case or Unicode spelling of your home folder got a rule for everything under it. Now it gets the same check as a suggested folder: the rule and the prompt line name the real folder with symlinks resolved, and there is no rule for `/`, `/Volumes`, your home folder or a folder above any spelling of it Telchar can work out, for a folder with a direct entry that is one of those, or for a folder whose real path can't be resolved (a broken link, a loop, no access) ([#226](https://github.com/reka18/telchar-code/issues/226)) ([D108](docs/decisions/d108.md))
- **A Claude Code prompt's answer saves exactly what the prompt showed.** The rules and folders "always" and "for this session" save are worked out once, when the prompt is shown, so a link changed while the prompt is open can't change what is saved ([#228](https://github.com/reka18/telchar-code/issues/228)) ([D108](docs/decisions/d108.md))

- **With tabs off, leaving a session no longer stops its background agents and commands unasked.** `/new`, picking a different session and `/fork` left the session without asking, stopping Claude Code's background agents ("Stopped: Telchar closed the session") and Telchar's background commands. Now each asks first while any run, as closing a tab does (`Leave this session? 1 background agent is running in it.`): going ahead stops them, each agent noted why, and Stay keeps the session. Telchar starting again in another folder now asks about background commands too, not only agents ("This restarts Telchar, which stops 1 background command. Move anyway?"). ([D109](docs/decisions/d109.md))

- **"Always" on a Claude Code prompt applies only what the prompt shows.** "Always" and "for this session" used to send all of Claude Code's suggestions back to it, including kinds the prompt never showed: a permission mode change (sent by "always", shown as `switch to … mode`), rules to remove, and rules to replace (shown as `allow …`, though they would also remove the other allow rules there). Now only allow rules and folders (`add folder /x`, shown as the real folder with symlinks resolved, and never `/`, your home folder or above it, whatever link leads there) are shown and sent, each exactly as shown; a mode change, removed or replaced rules, a deny rule and any kind Claude Code adds later are dropped. The terminal, a phone and a headless agent's bus ask show the same lines ([#208](https://github.com/reka18/telchar-code/issues/208)) ([D108](docs/decisions/d108.md))

- **A dialog that opens over a prompt no longer refuses it.** Some terminal dialogs open when something finishes in the background, such as `/context`'s session and import pickers, or the port dialog and key entry a local server's check asks for. They used to replace an open permission request or question, which then counted as refused (to Claude Code, as an interrupt). Now one that something in the background opened waits behind a prompt that shows and appears once the prompt is answered, so the keys meant for the prompt can't pick in a picker or type into the masked key field; a key pasted during the check still goes to the key entry. With no prompt showing it opens at once, in place of the loading picker it finishes. A dialog you open yourself covers the prompt, which shows again once the dialog closes. A turn's stop refuses the prompts but keeps a waiting dialog. The dialog slot can now only change in ways that keep an open prompt ([#204](https://github.com/reka18/telchar-code/issues/204)) ([D96](DECISIONLOG.md#d96))

- **An undo or a compaction no longer stops Claude Code's background agents unasked.** On Claude Code's own tools, an undo, a redo, an edited history or a compaction while background agents ran restarted Claude Code under them, with no question and no reason noted. Now `/undo`, `/redo` and `/compact` in the terminal ask first ("This restarts Claude Code, which stops 2 background agents. Undo anyway?"), as does a prompt that passes the compaction limit ("This compacts and restarts Claude Code, … Send anyway?"): going ahead stops each agent, noted "Stopped: Claude Code restarted for a change", and Stay cancels the change. Anywhere else (the phone, `telchar serve`, an editor, a headless agent) the next prompt waits until the agents end, saying `waiting for 1 background agent: …`, and stopping the turn calls the wait off. Only when Claude Code rejects a prompt as too long mid-turn does the compaction stop them, noting why, and say so. ([D109](docs/decisions/d109.md))

- **A prompt Claude Code withdraws closes everywhere.** With Claude Code's own tools, Claude Code can cancel a permission request or question it asked (`control_cancel_request`), a background agent's included. Telchar used to ignore that, so the stale prompt stayed on screen, or queued behind another, until someone answered it. Now it closes wherever it waits: the terminal's dialog (`Claude Code withdrew the prompt: nothing was answered.`) or its queue, a phone (`prompt_resolved` with `by: {"kind": "withdrawn", "name": "Claude Code"}`), a `telchar serve` client (`prompt_resolved` by `withdrawn`), an editor (`$/cancel_request`) and a headless agent's ask to its sender, which is withdrawn saying `Claude Code withdrew it`. Prompts still waiting when Claude Code exits close the same way. Nothing is sent back to Claude Code for a withdrawn prompt, and a late answer goes nowhere. `telchar run`'s terminal prompt closes the same way ([#223](https://github.com/reka18/telchar-code/issues/223)) ([D96](DECISIONLOG.md#d96))
- **`telchar run` holds what you type ahead.** Like Claude Code's queued input, text typed while the model works never answers a terminal prompt: keys typed before a prompt shows, or into a prompt Claude Code then withdraws, are taken out of the terminal's input and held, so they can't answer the next prompt or reach the shell. `telchar run` has no next turn, so after the turn it prints `Not sent, typed while Telchar worked: "…"`, quoting the text on one line (escaped, at most 200 characters). An answer and a withdrawal of the same prompt answer at most once: an answer the withdrawal beat closes with the withdrawal notice instead of seeming sent ([#223](https://github.com/reka18/telchar-code/issues/223))
- **A Claude Code prompt in a turn another session started says so.** In a turn another session started over the bus, a prompt Claude Code asks now carries the asking session's name to the dialog and the phone, as Telchar's own prompts in such a turn do: the phone gets no *always*, and the rule lines read `for this session: …` ([D108](docs/decisions/d108.md))
- **A headless agent's withdrawn ask says why it closed.** When a headless agent stops waiting for its ask because it is stopping, its sender left or Claude Code withdrew the prompt, the sender's prompt closes as withdrawn by the agent (on a phone, `prompt_resolved` by `withdrawn`, named for the agent), and the notice says why. One nobody answered in time still closes as a timeout ([D101](DECISIONLOG.md#d101))

- **Claude Code's background agents keep running after their turn.** On Claude Code's own tools, an `Agent` call with `run_in_background` used to be stopped under the agent: its prompts after the turn were refused, the process stopped five minutes later or was evicted for room, and Esc killed it with the turn. Now the session's `claude` stays while a background agent or workflow runs (not a background shell or monitor): the idle stop waits for them, eviction skips the process, and a request that finds every slot held says which sessions' agents hold them. Esc stops only the turn, as in Claude Code's terminal. The agent's prompts and questions come up between turns, headed `Background agent "…" asks:` (an agent it started under its own name, Claude Code's own turn as `Claude Code (after a background agent finished) asks:`), in the terminal UI, `telchar serve`, an editor, `telchar run` or a headless agent's sender; with nobody to answer in time they are refused with "Nobody can approve this now". Refusing any of them never interrupts: the agent is told no and carries on. A call of Telchar's own tools outside a turn Telchar started is refused at once instead of waiting. When an agent ends, the turn Claude Code starts by itself with its report is shown live as a resumed turn, headed `background agent "…" finished`, in every front end holding the session (or the next one to open it while Telchar runs), and the report is kept in the session's history before that turn's reply, so the next prompt continues Claude Code's session; Esc interrupts it and spares the other agents, and a prompt sent while it waits shows it first. That turn is never taken for the reply to your prompt, unless it took your prompt in, when its whole reply is yours. `telchar run`, automations and a headless agent's request wait for their agents with the request open, saying how many they wait for (not for background shells or monitors). ([D109](docs/decisions/d109.md))
- **You can see and stop Claude Code's background agents.** The `Agent` call's card says the agent is running in the background, then how it ended, how long it took, its tokens and its summary, or why Telchar stopped it. The status line says `1 background agent running` (beside the background commands), a tab with agents shows busy in the tab strip, and the subagent panel lists them first, marked `background`, with their running time and last tool: Enter shows one's progress, and ctrl+d stops it after asking, without stopping the turn. `/exit`, `/upgrade` and closing a tab ask first while background agents run, and closing a tab now also asks about its background commands; going ahead stops each agent, noting why. Ctrl+C and Ctrl+D on an empty prompt now quit only when pressed twice within a second: the first press says `Press ctrl+c again to quit` and what quitting would stop; the second quits at once, stopping the background agents and commands. The leader's quit (ctrl+x q) asks as `/exit` does. Switching agent or opening the session in another folder restarts Claude Code, so it asks first while agents run (switching back to the agent Claude Code still runs doesn't); from the phone, `telchar serve` or a headless agent, such a change waits until the agents end, saying so, and applies at the first request after they end. `telchar session list` shows `· 2 background agents running` (and `background_agents` in `--json`). On the phone (the `agents` feature), each session says how many agents run, `GET /v1/sessions/{id}/agents` lists them, `POST /v1/sessions/{id}/agents/{aid}/stop` stops one, and `agent_started`, `agent_progress` and `agent_ended` events follow them (no progress in low data mode); a recorded report's notice carries the report itself in `report` (cut to 2 KiB in low data mode, flagged `report_truncated`), so the phone's rebuilt turn shows it as the history stores it ([D109](docs/decisions/d109.md))

- **Esc then a Ctrl key is two keys, even pressed quickly.** Without the kitty keyboard protocol a terminal sends Ctrl+Alt with a letter as Esc then that Ctrl key, so Esc followed at once by Ctrl+D was read as one Ctrl+Alt+D and didn't quit; Telchar now always reads those bytes as Esc, then the Ctrl key, in the session UI, `telchar configure` and `telchar headless`. Alt with a printable key (Alt+B, Alt+F), Alt+Enter and Alt+Backspace are unchanged. So the default Ctrl+Alt letter keys go: Ctrl+Alt+B/F (PgUp/PgDn still page) and Ctrl+Alt+G (End and Ctrl+End still follow the bottom); line scrolling moves from Ctrl+Alt+Y/E to Ctrl+Alt+↑/↓; half-page scrolling (Ctrl+Alt+U/D) has no default key. A Ctrl+Alt letter or symbol key in `tui.keybinds` is ignored with a warning naming what the command has now, and a command left with no key falls back to its default ([D107](docs/decisions/d107.md))

- **"Always" on every Claude Code prompt Telchar relays.** When Claude Code suggests no rule to save, as for most MCP tools, "always" now has Claude Code save the narrowest rule for the call in your user settings (`~/.claude/settings.json`), for every folder: the tool's name for an MCP tool (and for WebSearch, TodoWrite, Agent and Task), the exact command for Bash, the one file for Edit, Write and Read, everything in the folder for a search (never `/` or your home folder), the domain for WebFetch when its host is certain. The prompt shows every rule with where it applies (`in every folder: allow mcp__…`), never dropping or cutting where; if they can't all fit, "always" isn't offered. A headless agent's bus ask shows its sender the rules for this session and offers "for this session" again. Claude Code's own suggestions are still used as they are, Telchar never edits Claude's settings files, and the guard on the host's files still holds ([D108](docs/decisions/d108.md))
- **A phone can answer "always" to a prompt Claude Code asks.** The `permission` event carries `"always": true`, the machine lists `claude_always` in `features`, and `POST …/permissions/{pid}` accepts `{"reply": "always"}` for that prompt, saving the same rule as the terminal. Telchar's own prompts, and a turn another session started, still refuse it with 400 ([D108](docs/decisions/d108.md))
- **`--read-only` on Claude Code's own tools denies every MCP tool,** with a `mcp__*` deny rule in the settings Telchar passes, so no allow rule in your Claude settings lets one act in a read-only run ([D108](docs/decisions/d108.md))

- **Claude's subagents are no longer stopped "by the user" when two prompts come at once.** With Claude Code's own tools, a background subagent can ask permission while the main turn asks a question, and a subagent can ask for two calls at once. The terminal used to replace the open prompt with the new one, and the replaced prompt counted as refused with an interrupt, so Claude Code stopped the subagent and reported it stopped by the user. Prompts now wait their turn and show one after another, each with the key guard; Ctrl+C on a dialog closes only that dialog, and a prompt behind the diff viewer's help shows again when the help closes. A session nobody can ask questions in now refuses Claude's questions saying so, instead of as a dismissal that stopped the turn ([D96](DECISIONLOG.md#d96))

- **The terminal shows the session's artifacts.** Each item is a card in the transcript where it was made, with its type, version, size, id and the day it's kept until (a file the session wrote never expires), and the session's first item explains the rule once; a new version moves the card, and a removed item's card says it's gone. `/artifacts` lists them and opens one: Markdown rendered, CSV and TSV as tables, code highlighted, HTML, SVG and Mermaid as source with `o` to open them in the browser, other files in the system's viewer. `/artifacts save ID [PATH]` copies one into the project, asking before it replaces a file. `/shared` lists the shared files with their ids and the day each is kept until, and `/shared save` records the copy. `/sessions` and the open menu flag sessions whose unsaved items expire within 7 days, and the start screen lists them once a day with the command that opens each ([D106](docs/decisions/d106.md))

- **An `artifact` tool, and a bucket for each session.** The agent makes documents, code, Mermaid diagrams, SVG, HTML pages, CSV and TSV tables, JSON and text with the `artifact` tool, in versions (the same id makes a new one, every one is kept); the answer is short, it writes nothing in the project (so read-only runs have it), and a deny rule hides it. Each session's bucket holds those, the renderable files its tools wrote and the files shared from the phone, each with when it goes: artifacts and shared files are kept until 30 days after the session was last used, a written file is never deleted. Another session's agent can't read a session's artifacts ([D106](docs/decisions/d106.md))
- **A phone sees a session's artifacts.** `GET /v1/sessions/{id}/artifacts` lists the bucket, `…/artifacts/{aid}` gives an item's record and versions, and `…/artifacts/{aid}/content[?version=N]` its bytes under D105's rules, HTML and SVG with a sandboxing `content-security-policy`. `POST …/artifacts/{aid}/save` copies one into the session's folder, never over a file (409 `exists`) and never outside it, and records the copy. The `artifact` event and the snapshot's `artifacts` place each item in the transcript; the session list's `bucket` says how many items are unsaved and when they go. `/v1/machine` lists `artifacts` ([D106](docs/decisions/d106.md))
- **`telchar session list` flags sessions whose unsaved artifacts expire within 7 days,** and `--json` gives each session's `bucket` ([D106](docs/decisions/d106.md))

- **A phone opens a session's files.** `HEAD` and `GET /v1/sessions/{id}/files/open?path=PATH` send a file in the session's folder, its shared folder, or one its tools read, wrote or edited (or that was attached with `-f`); anything else looks missing. Secret files and Telchar's own are refused, through links too. Over 10 MiB a download asks first with the exact size, over 100 MiB it never opens; ranges resume a cut download, the type comes from the name alone with `nosniff`, at most four transfers run at once, a stalled one is reset, and each open is audited. `/v1/machine` lists `session_files` ([D105](docs/decisions/d105.md))
- **A phone shares documents and images with a session.** `POST /v1/sessions/{id}/uploads` and `PUT` pieces of up to 1 MiB survive a lost signal and a gateway restart; the finished file's checksum and type are checked, and it goes in the session's shared folder (`sessions/<id>/shared/` in the data folder, owner-only), never over a file there. A message names it with `shared`, and the agent is told its path. Up to 100 MiB, asking first over 10 MiB; quotas per device and per machine. `/v1/machine` lists `share_upload` ([D105](docs/decisions/d105.md))
- **A session's shared files are its own.** Its agent reads them without asking but can't change them; no other session's agent can read them, through Telchar's tools, shell commands, the sandbox or Claude Code's own tools ([D105](docs/decisions/d105.md))
- **Shared files are kept until 30 days after the session was last used:** a prompt (at the terminal, from the phone or from a foreground session on the bus), opening the session, opening or sharing a file, or saving one. Automations' turns don't count, and deleting the session deletes them. `/shared` lists them with that date, and `/shared save NAME [PATH]` copies one into the project ([D105](docs/decisions/d105.md))

- **The old CodeSmith names no longer work.** 1.0 doesn't read them, as
  1.1 was to: each one Telchar finds gets a message naming the new one.
  If you're upgrading from 0.8, change by hand: `CODESMITH_*` variables to
  `TELCHAR_*` (each one still set gets a warning every run, and is
  ignored; `CODESMITH_INSTALL_DIR` for install.sh too), a repository's
  `.codesmith/` folder (`git mv .codesmith .telchar`; until then it isn't
  read), config rules and settings naming `codesmith` (they no longer
  apply to `telchar`; the config warning names the lines), scripts that
  run `codesmith`, and a `TELCHAR_DB` naming the old data folder. A
  `codesmith://` pairing link is refused as an old machine's, and the
  `x-codesmith-ticket` header is refused, naming `x-telchar-ticket`.
  ([D104](docs/decisions/d104.md))
- **The upgrade from 0.8 still happens on its own.** The first run moves
  CodeSmith's config and data folders to Telchar's, renames
  `codesmith.json[c]` and `codesmith.db`, and prints one summary of what
  moved and what's left to change; the next run says nothing. An old
  folder that can't be moved, or is a symlink, now stops Telchar with an
  error saying what to do instead of being read in place, so nothing
  starts a new, empty folder beside it. ([D104](docs/decisions/d104.md))

- **`telchar headless`: a dashboard and a wizard for headless agents.**
  `telchar headless` lists this machine's agents (whether each runs, its
  model, its folder and how it signs) and starts, stops, changes or
  removes them (its service, and its folder only when asked), with a
  view of each one's log. `telchar headless NAME`, or no agents yet,
  opens the wizard: name, repository, provider and sign-in (a key pasted
  or from a variable, a Claude Code token, Bifrost's URL and key, or
  OAuth, into the agent's own auth store), model and effort, agent and
  mode, what it may do without asking (with deny rules offered, and the
  MCP servers and skills it gets, their secrets copied only when asked),
  and git identity and signing. Nothing is written until the review,
  which shows the files and the command its service runs; saving
  installs and starts the service and sends the agent a test request. It
  needs a terminal, and exits with status 2 without one. See
  [Setting one up](docs/headless-agents.md#setting-one-up-telchar-headless).
  ([D101](DECISIONLOG.md#d101))
- **A headless agent can sign with a key of its own.** The wizard makes a
  new signing subkey of your key in your GPG home (your pinentry asks),
  or imports a key file, and moves only that key into the agent's GPG
  home without a passphrase, after a signed test commit with no terminal
  shows it works. The default is still no key: it commits unsigned and
  you sign. ([D101](DECISIONLOG.md#d101))

- **`telchar headless sign NAME` signs a headless agent's work.** For an
  agent that commits unsigned in worktrees of your repository: it finds
  each branch against its base (reporting, not signing, dirty worktrees,
  leftover files, empty, pushed and merging branches), shows the plan
  (commits, `diff --stat`, the scan for `--forbid` terms and AI
  attribution, the exact message), gets the go-ahead, squashes each
  branch (`-m`, `--message-file` or the editor; `--keep` keeps the
  commits), re-signs every commit as you with one sign-off in place of
  the agent's, verifies signature, key, identity and sign-off (putting
  every branch back on any failure), and prints the push and PR commands
  without running them. `--preview` shows the plan and changes nothing.
  `NAME` is a headless agent: its repository, worktrees folder and saved
  signing profile are used (flags, `--repo` and `--worktrees` override
  them), and an agent that signs with its own key is refused. See
  [signing an agent's work](docs/headless.md#signing-an-agents-work-telchar-headless-sign).
  ([D101](DECISIONLOG.md#d101))
- **A model may run `telchar headless sign`; your answer to its prompt
  approves the plan.** It always asks a person, in every agent and under
  `--auto` (which asks on the terminal or the session's prompt, or
  refuses with nobody to ask), and the prompt shows the signing plan, on
  a phone too. Approving gives that one plain command a single-use
  approval bound to the plan: a wrapper, a list of commands, a changed
  branch or message, a reused or made-up approval, or a missing sandbox
  means it refuses and changes nothing. A `telchar --headless` agent
  never gets one, and Claude Code's own Bash tool (D96) gets none either.
  ([D101](DECISIONLOG.md#d101))

- **Headless agents' foundations: their folder, answers, runner and
  login service.** Each agent lives in `agents/NAME` in the data folder
  (its `home`, `workspace`, `secrets`, `worktrees` and `agent.log`, all
  owner-only and never written through a symlink), with its answers in
  `agent.json`; saving them writes its own config, `AGENTS.md` and git
  config. `telchar __agent NAME`, what its launchd or systemd login
  service runs, gives it its own `HOME`, `GNUPGHOME` when it has a key
  and the saved `PATH`, clears `TAILBUS_AGENT`, and runs the headless
  session on the local bus whatever config or `TELCHAR_BUS` say. See
  [Headless agents](docs/headless-agents.md). ([D101](DECISIONLOG.md#d101))
- **No agent can change the headless agents' folders or services, even
  when allowed.** `agents/` (but each agent's `workspace` and
  `worktrees`) and the agents' login services join the hosting files
  every route protects, Claude Code's own tools included. These files are
  now checked before any rule, so a rule allowing every edit, or
  `--auto`, no longer lifts the protection of the hosting settings
  either. ([D101](DECISIONLOG.md#d101))
- **A headless agent answers only your foreground sessions.** Sessions
  say what kind they are when they join the local bus (interactive,
  background, headless or run), and a request to a headless agent from
  anything but an interactive session or a background session the phone
  started is refused with the reason. That holds for every
  `telchar --headless`, so a `telchar run` can no longer send one work.
  ([D101](DECISIONLOG.md#d101))
- **A headless agent's asks go to the session that sent the request.** A
  permission that would ask, or a question its model asks, is shown in
  that session as its usual prompt or carousel, saying which agent asks
  (on a phone with control of a background session too), and the answer
  goes back over the local bus. No answer in time
  (`remote.prompt_timeout`), the sender leaving or the agent stopping
  refuses, and the model is told why. Two new local bus message kinds,
  `ask` and `answer`, carry them; a model can't send them and `bus_wait`
  never returns them. See [Headless agents](docs/headless-agents.md#its-asks).
  ([D101](DECISIONLOG.md#d101))
- **A headless agent's grant "for this session" is its sender's.** A
  permission one session allows for the session (or "always") covers that
  session's later requests only; another session's identical request
  still asks it. ([D101](DECISIONLOG.md#d101))
- **A request to a headless agent can be called off.** A new
  `bus_cancel` tool (gated like `bus_send`) calls off a request the
  session sent, and stopping a turn (Esc or Ctrl-C) calls off that turn's
  unanswered requests to headless agents, listing them; earlier turns'
  go on. Either sends a new `cancel` message, which only the request's
  sender can send: the agent drops the request if it hasn't started it,
  or stops its turn where it is (nothing is undone) and withdraws an open
  ask, and answers nothing. A `bus_wait` timing out calls nothing off.
  ([D101](DECISIONLOG.md#d101))
- **`telchar --headless` takes `--auto`**, approving what no rule denies
  instead of asking the sender, as a `telchar headless` agent with asks
  `auto` does. ([D101](DECISIONLOG.md#d101))

- **Bridges are gone.** tailbus 1.0 has no bridges, so `telchar bridge
  init` is removed, and `telchar bridge` is now an unknown command. So are
  `telchar bus relay` (with `--offline`) and `/bus share` and `/bus
  unshare`, which only a relay bridge used: `/bus` says it has no such
  command. The sign-in picker's last row is **For another home or a
  file…**, for `auth login --home` and `--to-file`, and `--to-file` names
  the variable a run reads the key from instead of printing a bridge's
  `secrets` table. `telchar bus peers --json` no longer has a `shared`
  field, and a mailbox from before drops its shared names when the bus
  next starts; an older Telchar that still asks the bus to share or relay
  gets an error and stays connected. [tailbus](docs/tailbus.md) drops
  its bridge set-up pages and describes a
  [run for another agent](docs/tailbus.md#a-run-for-another-agent)
  instead. ([D101](DECISIONLOG.md#d101))
- **A headless agent is never on tailbus.** `telchar --headless` now
  needs `--name NAME`, its name on the local bus, and takes
  `TAILBUS_AGENT` out of its environment, so neither it nor anything it
  runs sees it: it starts no tailbus client and takes requests only from
  sessions on this machine, always on the local bus, whatever `"bus"` or
  `TELCHAR_BUS` say. If a running session already has the name, it exits
  with status 1 saying which, rather than run under another. A permission
  that would ask is refused. `tailbus @NAME telchar --headless` is gone;
  `telchar headless` will set agents up in 1.0. The interactive `tailbus
  @NAME telchar` stays. ([D101](DECISIONLOG.md#d101))

- **The hosting files stay protected whatever your rules say.** Telchar
  now refuses a change to the files that control background sessions
  (`hosting.json`, the host's folder and its login service) before it
  looks at any permission rule, saved approval or `--auto`, and refuses
  to let commands write a folder that holds them. Before, a broad allow
  rule in your config could take precedence over the built-in deny.
  ([D92](DECISIONLOG.md#d92))

- **Changelog entries and new decisions are files of their own.** A pull
  request adds its changelog entry in `changes/` and a decision from D102
  on in `docs/decisions/`, so open pull requests no longer conflict over
  `CHANGELOG.md` and `DECISIONLOG.md`. `scripts/changelog.py` folds the
  entries into the changelog at a release and checks both in CI.
  ([D102](docs/decisions/d102.md))

- **Claude Code runs its own tools on the Claude Code provider.** Its
  built-in tools, your plugins, skills, hooks, MCP servers, subagents,
  slash commands, CLAUDE.md files and permission rules work as in its own
  terminal. Where it would ask you, Telchar shows the request in its
  permission dialog (terminal, phone, or headless as an ask to the
  request's sender), and its questions as Telchar's questions; its tool
  calls show as tool rows and are kept in the history. Telchar checks
  only that no call changes the host's files, with a hook Claude Code
  runs before any rule; a Claude Code that doesn't confirm the hook gets
  Telchar's tools, with a notice. Claude Code reads its own CLAUDE.md
  files, so Telchar doesn't add them a second time. `"settings":
  {"tools": "telchar"}` on the `claude-agent` provider keeps Telchar's
  tools. See
  [Claude Agent](docs/configuration.md#claude-agent-your-claude-code-login)
  and [permissions](docs/permissions.md#claude-codes-own-tools).
  ([D96](DECISIONLOG.md#d96))

- **A refused call with nobody to ask stops being retried.** The refusal
  now tells the model to carry on without it or say what couldn't be done,
  instead of to re-run with `--auto`. The same call refused three times in
  a turn tells it to stop trying, and a fourth ends the turn. See
  [headless](docs/headless.md#what-changes-without-a-person).
  ([D100](DECISIONLOG.md#d100))
- **Automations no longer skip a check when the database is busy.** The
  scheduler's claim of due automations used to fail at once when another
  Telchar process (or a session) was writing to the session database at
  that moment, and that whole check was skipped until the next one. It
  now waits for the other write, as every other write does.
- **git commands that open an editor finish** instead of failing with
  "Terminal is dumb, but EDITOR unset": with no editor set, shell commands
  get `GIT_EDITOR=true` and `GIT_SEQUENCE_EDITOR=true`, so `commit --amend`,
  `rebase --continue` and `rebase -i` take what git prepared. See
  [tools](docs/tools.md). ([D98](DECISIONLOG.md#d98))
- **"Always" on a `git -c key=value … <subcommand>` command covers its next
  runs:** it saves `git -c key=value … <subcommand> *` instead of the exact
  command, so a new commit message no longer asks again. The `-c` options
  stay exact, and a program one of them runs is still checked each time.
  ([D99](DECISIONLOG.md#d99))
- **The data folder is private as soon as it moves from CodeSmith's,**
  even when it kept a looser mode across the move (a mount point, or a copy
  across filesystems), instead of when the session store first opens.
- **`--read-only`,** for the interactive UI, `--headless` and `telchar
  run`: the model may read, search, fetch web pages and run read-only git
  commands, and nothing else, whatever the agent, config, approvals,
  `--auto` or answers say. Only the tools it may use are offered. For a
  reviewer that serves other agents, such as tailbus's review skill. The
  help now says `-m` and `--agent` work with `--headless` (they did). See
  [read-only runs](docs/permissions.md#read-only-runs).
  ([D97](DECISIONLOG.md#d97))
- **Your phone can start, reopen and stop background sessions.** With
  the host set up in `telchar configure`, the phone starts a session in
  an allowed folder (or one under it, which it can browse), with an
  optional first message; reopens a closed session it has; and stops a
  background session. Past the limit it's refused. A session a phone
  starts shows on that phone only, until you type `/mobile` in it. The
  Mac posts a notification for each start and reopen, and the audit log
  records them. See [background sessions](docs/background-sessions.md#on-the-phone).
  ([D92](DECISIONLOG.md#d92), amending [D81](DECISIONLOG.md#d81))
- **`telchar configure`,** a dashboard for background sessions. It
  installs the host's login service (a launchd agent, or a systemd user
  service on Linux), and sets the folders the phone may start sessions
  in, the model and agent they start with, and how many may run at once.
  It lists the background sessions running, to attach to or stop.
  The phone's part comes next. See
  [background sessions](docs/background-sessions.md#telchar-configure).
  ([D92](DECISIONLOG.md#d92))
- **`telchar attach` and the host of background sessions.** Background
  sessions run in the host, Telchar's own tmux on a private socket, and
  keep running with no terminal open; the host reopens them after a
  reboot. `telchar attach` goes into one (Ctrl-] detaches, as Telchar says
  before, during and after). The phone sees them as `owner: background`.
  No agent can change the host's files, even with approval. Setting the
  host up and the phone's part come next. See
  [background sessions](docs/background-sessions.md).
  ([D92](DECISIONLOG.md#d92))
- **A phone finds the Mac again after a restart.** The remote-access
  gateway now keeps its network port across restarts and reboots, so a
  phone's saved routes over your network or tailnet still work; it
  takes a new port only when that one is taken. `telchar remote log`
  shows the gateway's connection log: each phone connection's path,
  whether the device is paired, and how it ended. Since the port no
  longer changes, it's guarded: never forwarded through your router,
  random per machine, rate-limited, and an address that keeps failing is
  ignored for a while. `/mobile new-port` moves it.
  ([D94](DECISIONLOG.md#d94))
- **Releases include Telchar's own tmux,** for the background sessions
  coming next ([D92](DECISIONLOG.md#d92)): `libexec/telchar/tmux` beside
  the binary, installed there by `install.sh`, `telchar upgrade`,
  Homebrew and apt, signed and notarized on macOS. It never touches a
  tmux you have. Its licences are in `THIRD-PARTY-NOTICES.md`.
- **Drag to select and copy, with the mouse on.** Dragging over the
  transcript selects text and copies it when you let go; double-click
  copies a word, triple-click a line, and dragging past the edge
  scrolls. Copies also go through `pbcopy` on a Mac, so Terminal.app
  gets them. ([D95](DECISIONLOG.md#d95))

- **`exit` and `upgrade` work without the slash.** Typed alone at the
  prompt, `exit` quits and `upgrade` upgrades. Quitting asks first only
  when a turn or background commands are running. The new `/upgrade`
  checks for a newer release, closes, upgrades the way Telchar was
  installed (including `brew upgrade` for the tap), and comes back to the
  same session on its own. ([D93](DECISIONLOG.md#d93))
- **A headless agent asks the agent that called it.** When `telchar
  --headless` needs a permission or an answer while serving a tailbus
  request, it asks the request's sender, and a Telchar session there
  shows it as its permission prompt or question carousel and sends your
  answer back. No answer in ten minutes refuses, as before. A request
  its sender cancels stops its turn, unanswered. See
  [questions from an agent](docs/tailbus.md#questions-from-an-agent-working-for-you).
  ([D91](DECISIONLOG.md#d91))
- **A Telchar session can be on tailbus with no bridge.** `tailbus @NAME
  telchar` starts a session that holds `NAME` on tailbus through
  tailbus's own MCP server. Other agents see it in their peer list, with
  its model and who pays for it, and messages they send start turns in
  it, as local bus messages do. A request always gets an answer, and the
  new `tailbus_receive` permission says whose requests are taken. See
  [a session on tailbus](docs/tailbus.md#a-session-on-tailbus-no-bridge).
  ([D91](DECISIONLOG.md#d91))
- **Headless agents.** `telchar headless` sets up long-lived agents with
  no terminal, each with its own login service, on the local bus only.
  An agent continues its session after a restart, answers your
  sessions' requests in turn, sends its asks to the session that asked,
  and on SIGTERM tells the request it was serving that it was shut down.
  See [headless agents](docs/headless-agents.md).
  ([D101](DECISIONLOG.md#d101))

- **A turn no longer ends with no reply.** When the model would end a
  turn without saying anything (as a local model did after its fetches
  failed), Telchar asks it once, out of sight, to tell you what it found
  or why it couldn't finish. It never asks twice in a turn, nor after
  you stop the turn or on an error. Every built-in system prompt also
  says to always end with a reply, even when tools fail.
  ([D90](DECISIONLOG.md#d90))
- **A repository's own credential helper no longer hides yours.** When a
  repository set `credential.<url>.helper`, Telchar's git (snapshots,
  worktrees, the reference cache) overrode it in a way that also dropped
  your own `credential.helper` (osxkeychain, say) for that URL. Your
  helpers, plain and URL-scoped, now stay in force there, and the
  repository's still never runs.
- **Breaking: CodeSmith is now Telchar.** The command is `telchar`, and no
  `codesmith` command is left. The repository is
  [reka18/telchar-code](https://github.com/reka18/telchar-code); the
  Homebrew formula is `reka18/tap/telchar` and the apt package `telchar`.
  Upgrading from 0.8 takes one reinstall (`codesmith upgrade` can't cross
  the rename). **First,** while the `codesmith` command is still there
  (the reinstall removes it): stop its remote access if it's on
  (`codesmith remote stop`), and quit every CodeSmith session. **Then**
  reinstall:
  - Homebrew: `brew update && brew upgrade` (the tap renames the formula,
    so this installs `telchar` and removes `codesmith`); or
    `brew uninstall codesmith && brew install reka18/tap/telchar`.
  - apt: `sudo apt update && sudo apt install telchar` (it replaces the
    `codesmith` package).
  - install.sh: run it again from its new address
    (`curl -fsSL https://raw.githubusercontent.com/reka18/telchar-code/main/install.sh | sh`);
    it removes the `codesmith` binary it had installed (set
    `TELCHAR_INSTALL_DIR`, not `CODESMITH_INSTALL_DIR`, to choose where).
  - cargo: `cargo uninstall codesmith && cargo install --locked --git https://github.com/reka18/telchar-code telchar`.

  On the first run, Telchar moves `~/.config/codesmith` to
  `~/.config/telchar` and the data folder (`~/.local/share/codesmith`) to
  `…/telchar`, renaming `codesmith.json[c]` to `telchar.json[c]` and
  `codesmith.db` to `telchar.db`, so your config, logins, sessions and
  paired phones carry over; it prints what moved. If a Telchar folder is
  already there it's used, and the old one is named so you can remove it.
  A folder that can't be moved, or a config folder that's a symlink,
  stops Telchar with a message saying how to move or link it, rather
  than start an empty folder beside it. Telchar doesn't read the old names
  ([D104](docs/decisions/d104.md)): each one it finds gets a message
  naming the new one.

  Change by hand: shell profiles and scripts that set `CODESMITH_*`
  (rename them `TELCHAR_*`); scripts, aliases and editor settings that run
  `codesmith`; config rules and settings that name `codesmith`; scripts that
  check the shell marker `$CODESMITH` (commands Telchar runs get
  `TELCHAR=1`); MCP servers that read `_meta["codesmith/sessionId"]` (now
  `telchar/sessionId`); a repository's `.codesmith/` (`git mv .codesmith
  .telchar`). `~/.local/state/codesmith` and `~/.cache/codesmith` hold
  nothing you need and can be deleted. Pairing links start `telchar://`;
  `codesmith://` links are refused. ([D76](DECISIONLOG.md#d76))
- **Breaking for older phone apps: the remote protocol's names are
  Telchar's.** The ALPNs are `telchar/pair/1` and `telchar/remote/1`, the
  framed event stream's media type is `application/x-telchar-events-1`, and
  the check code is computed over `telchar-pair-check/1`, so every check
  code is new. The old names aren't accepted: update the Telchar app before
  pairing with, or connecting to, a 1.0 machine. The machine keeps its
  pairings.
  ([D79](DECISIONLOG.md#d79))
- **Smaller pairing QR codes.** The pairing link now carries at most three
  direct addresses: a LAN one, a Tailscale one, and a second LAN
  interface's, never public, link-local, Docker or bridge addresses. The
  claim's answer gives the phone the machine's full list as
  `machine.addrs`. Older links with longer lists still parse.
  ([D80](DECISIONLOG.md#d80))
- **Breaking: a phone pairs from a session and sees only the sessions you
  show it.** Type `/mobile` in the session you want on the phone; with a
  phone paired, `/mobile` in another session shows that one on it at once,
  with no QR code (`This session now shows on "My iPhone".`), and
  `/mobile pair` pairs another phone. The confirmation is `[y] yes  [n]
  no`. Removed: `telchar remote pair` (with `--session`, `--all` and
  `--watch`), `/mobile all`, `/mobile watch` and the all-sessions answer.
  An all-sessions grant from an earlier build is dropped; the phone stays
  paired with its other sessions. An app on the new names that doesn't
  handle the new `session_granted` event sees a shared session at its next
  refresh.
  ([D81](DECISIONLOG.md#d81))
- **A phone notices a history rewritten while it was offline.** The
  session snapshot (`GET /v1/sessions/{id}`) gains `history_changed_seq`:
  the record seq of the newest compaction, undo or redo. When it differs
  from the value a phone's older pages were loaded under, the phone drops
  them, even if it missed the stream's `reset`. ([D88](DECISIONLOG.md#d88))
- **Web search works with no setup.** On Anthropic's, OpenAI's
  (Responses) and Gemini's own APIs the model gets the provider's web
  search by default (billed by the provider per search: about $10 per
  1,000 on Anthropic and OpenAI, $14 per 1,000 on Gemini 3 after 5,000
  free a month). Every other model (local servers, gateways, OpenAI Chat)
  gets the `websearch` tool, which no longer needs SearXNG: it tries your
  SearXNG if `websearch.url` is set, then Exa, Parallel, DuckDuckGo and
  Wikipedia, with no key or account, moving on when one is rate limited,
  blocked or changed. Queries go from your machine straight to the
  provider or search service. `/web-search` picks the search (`provider`,
  `auto`, `exa`, `parallel`, `duckduckgo`, `wikipedia`, `searxng`, `off`)
  and saves it as `websearch.mode`; `"websearch": false` turns it off. A
  `hostedTools` list of your own still wins. `webfetch` now tells the
  model to fetch only URLs it was given or found, never guessed ones.
  When a provider refuses its search for a model (an Anthropic
  organization with web search turned off, a model without it), the
  request is retried once without it and the session uses the built-in
  search for that model, saying so in one line.
  ([D86](DECISIONLOG.md#d86))
- **A turn runs at most five web searches, then answers.** The
  provider's searches and the `websearch` tool's count together, and
  subagents share their parent's budget. Past it, the model is told to
  answer with what it found and say you can ask it to search further.
  Your next message gets a fresh budget. `websearch.maxPerTurn` changes
  the number; `0` means no limit.
  ([D89](DECISIONLOG.md#d89))
- **A paired phone finds the machine again after it restarts.** The
  gateway's ports change on every start, so `GET /v1/machine` now gives
  the machine's home relay (`relay`, null until it has one) and its full
  list of direct addresses (`addrs`, as the claim's `machine.addrs`), for
  the phone to refresh what it kept from pairing. The claim's answer gains
  `relay` too. `/mobile` waits up to three seconds (was five) for the relay
  before showing the QR code, and not at all with `remote.relay` set to
  `"none"`. ([D85](DECISIONLOG.md#d85))
- **The gateway comes back on its own.** With remote access on and a phone
  paired, your open sessions start the gateway again when it stops, dies
  or the Mac wakes from sleep (backing off when a start fails); `telchar
  remote stop` still keeps it stopped until `/mobile` or `telchar remote
  start`. Every `/mobile` starts it, and one that can't start says why.
  `telchar remote status` and the TUI say when the phones can't reach the
  machine. The audit log records the home relay (`gateway_started`,
  `relay_changed`) and why the gateway stopped (`gateway_stopped`).
  ([D85](DECISIONLOG.md#d85))
- **`telchar remote start` right after `telchar remote stop` works.** The
  old gateway could still hold its lock while it shut down, so the new one
  exited at once and `start` failed; `start` (and every `/mobile`) now
  waits for the lock to be free. ([D85](DECISIONLOG.md#d85))
- **Two Telchars installed are named.** The TUI, once as it starts, and
  `telchar --version`, on stderr, name another `telchar` on your PATH that
  differs, and which one PATH runs. `--version` shows the build
  (`telchar 0.8.0 (1a2b3c4d5e6f)`). `telchar upgrade` says when PATH runs a
  copy it didn't replace. ([D85](DECISIONLOG.md#d85))
- **The pairing screen says where to get the app.** Under the QR code,
  `/mobile` (when pairing) gives the App Store and Google Play links for
  the Telchar app; on a narrow terminal each link gets a line of its own,
  printed whole so it can be copied. Showing another session on a paired
  phone doesn't. ([D84](DECISIONLOG.md#d84))
- **The rename's summary reads in sections.** The one summary of what the
  first run of 1.0 moved is now a heading and short sections (*Moved*,
  *Not moved*, *Change by hand*, *Safe to delete*), only those that apply,
  with bullets that wrap under their text at the terminal's width (at most
  100 columns), in the TUI and on stderr. Nothing it says was dropped.
  ([D76](DECISIONLOG.md#d76))
- **GNU screen no longer shifts the prompt by one.** Inside screen the
  idle title's hammer drops the selector screen miscounts. For full color
  in screen or tmux, the installers (install.sh, `telchar upgrade` and
  Homebrew) now print the one-line setup after their banner:
  `echo 'truecolor on' >> ~/.screenrc` and
  `echo "set -as terminal-features ',*:RGB'" >> ~/.tmux.conf`. A new
  `tui.colors: "256"` setting sends the nearest of 256 colors, for a
  terminal that can't show 24-bit color; the default, `truecolor`, is
  unchanged. ([D83](DECISIONLOG.md#d83))
- **The install banner says Telchar Code.** The box install.sh,
  `telchar upgrade` and the Homebrew formula show at the end reads TELCHAR
  over CODE in block letters, as the README's art does, under "Telchar
  Code forged successfully" (or "Telchar Code forge failed"). The command
  is still `telchar`. The busy indicator no longer says "Smithing…", a
  leftover of the old name; its other forge verbs stay.
- **A late terminal reply no longer lands in the prompt.** Telchar asks
  the terminal for its colors at start; an answer that came after it
  stopped waiting (iTerm2, resuming with `-c`) was typed into the prompt
  as `11;rgb:0000/0000/0000`. It now waits up to a second (a terminal
  answers the closing device-attributes query at once, so only as long as
  the colors take), and the input drops such replies whenever they come,
  whole or in parts; typing `]` is unaffected.
- **Models are told which model they are.** The general system prompt
  now says "You are powered by <model name>." (the configured or catalog
  name, else the id), as Meta's prompt does, so a model never told
  otherwise doesn't call itself another (a Qwen fine-tune said it was
  Claude). It's the same for the whole session, so the prompt prefix stays
  cached.
- **No more untested-provider notice.** Telchar no longer warns, at the
  start of a session, in `/login` or in `telchar auth login`, that a
  provider hasn't been tested and asks for an
  issue. Untested providers are still tagged `untested` in `/provider`,
  `/login` and `telchar auth list`, and the *Provider verified* issue form
  is still how one gets the tag removed (see `CONTRIBUTING.md`).
- **A slash command typed in full keeps its hint.** In the `/` popup,
  typing the last letter of a command (`/provider`) no longer hides it: the
  command stays shown and highlighted until **enter** runs it, **esc**
  closes the popup or a space starts its arguments. A command that is also
  the start of others (`/review` beside a `/review-pr` of your own) comes
  first.
- **`telchar run -f` checks every file before the model is called, and
  a bad one stops the run.** A missing file, a folder, a FIFO or other
  special file, or a file over 20 MiB fails the run with exit 1 and a
  message naming the file and why. A symlink is followed and the file it
  points to is checked. A caller should hand a run each attachment with
  `-f`. Every agent that can read
  a file is also told to stop when a brief or attachment it was given
  can't be read. ([D77](DECISIONLOG.md#d77))
- **`telchar run -f` files get the secret-file guard.** A file a built-in
  guard protects, or a symlink to one, stops the run before anything is
  sent, even with `--auto`; an allow rule in your config naming the file
  lifts the guard, as for the read tool. ([D77](DECISIONLOG.md#d77))
- **A guide to running headless:** [docs/headless.md](docs/headless.md)
  covers running Telchar with nobody to answer it (a headless agent, CI,
  cron, scripts): what `--auto` does and doesn't approve, the unit's own
  home and config, signing commits through a GPG agent with a subkey of
  its own, folders, the step limit and resuming, secrets, exit codes, and
  a setup checklist.
- **oMLX is built in.** `omlx` (*oMLX (local)*, `http://127.0.0.1:8000/v1`,
  its key entered in Telchar and saved) is a local provider
  like Ollama and LM Studio, and tested: it's no longer tagged
  `untested`. Choose it in `/provider` and Telchar asks for its key when
  it wants one, and for its port when nothing of oMLX's answers on 8000
  (vLLM's port too), then saves that address in the global
  `telchar.json`. Its models come from its `/v1/models` with their
  context windows. A hand-written `providers.omlx` entry with
  `"discovery": "openai"` keeps working; one with only `baseURL` now gets
  the rest from the built-in. See [oMLX](docs/configuration.md#omlx).
- **A local server that wants a key says so.** In `/provider`, a local
  server answering `401` or `403` shows `needs a key` instead of `not
  answering`, and choosing it opens its key entry; vLLM and oMLX on one
  port each show `not this server` when the other answers. Choosing a
  local server asks it again, with its key, and a key that works saves the
  server's address in the global config, so later listings send the key
  there (a key never goes to a default port nobody vouched for). An
  address typed in the port dialog is saved only once a key works there.
  A refused key is explained: the server's address, its reason, which key
  was sent and its last four characters, and (for oMLX) where the right
  key is; `telchar models` says the same instead of "HTTP 401: HTTP 401".
  oMLX's key is only ever entered in Telchar (the key entry or `telchar
  auth login omlx`), saved, and read again on each probe. An empty key
  entry says "Paste or type the key." and sends nothing. A key pasted
  while the chosen server is still being asked waits for its key entry
  instead of landing in the prompt.
- **Error messages show the server's words.** A failed or retried request
  whose answer is an OpenAI-style error shows its `error.message` (or
  `detail`) as text, not the raw JSON. An HTTP 507 (the server can't hold
  the model, as oMLX says when it doesn't fit in memory) is no longer
  retried: the turn fails at once and says so.
- **Security: Telchar's own git never runs a program that a
  repository's own config names.** See
  [Telchar's own git](docs/configuration.md#telchars-own-git).
  ([D74](DECISIONLOG.md#d74))
- **Telchar's own fetches keep the credential helper Apple's git sets**
  (`osxkeychain`), so the reference cache can fetch a private repository
  with your keychain login. ([D74](DECISIONLOG.md#d74))
- **The sandbox honours a `GNUPGHOME` set on the command line.**
  `GNUPGHOME=~/work-gnupg git commit -S`, `export GNUPGHOME=…` and `env
  GNUPGHOME=…` now get what the environment's GPG home gets: its
  `trustdb.gpg` and `random_seed` are writable (so verifying a signature
  no longer stops on `trustdb.gpg`), and its private keys and revocation
  certificates are protected, as are those of a `GNUPGHOME` in the
  session's environment, symlinked key folders included. A home inside a
  folder commands may write (a test's, in the project) is unchanged:
  just files in that folder, its keys not protected. A value that would
  let a command write more (`/`, the home folder, a shared temp folder,
  a protected path, a link to one, a folder that isn't a GPG home)
  refuses the command and says why. When GPG can't start its agent in
  the sandbox, the output says to start it outside Telchar
  (`gpg-connect-agent /bye`) instead of offering the GPG folder for
  writing, also for a home set inside a script, which the note names
  from the refused lock file's path; when it can't lock its keyring
  (GnuPG 2.4 on Linux locks it even to sign), it says how to avoid the
  lock; any other write refused there says the folder isn't writable
  from the sandbox. Every agent with the shell is told to stop and
  report a commit it can't sign as configured, never to sign with
  another key or method, turn signing off, or push such commits. See
  [Agents](docs/sandbox.md#agents). ([D15](DECISIONLOG.md#d15))
- **The agent can't read tailbus's store.** tailbus keeps every agent's
  messages in its state folder (`~/.local/state/tailbus`, or where
  `$TAILBUS_HOME` or `$XDG_STATE_HOME` puts it). Reading or editing
  anything there now asks, as for other [secret
  files](docs/permissions.md#secret-files) (a headless run refuses, unless
  it runs with `--auto`), and the sandbox refuses the agent's commands any
  access to the folder, its database's `-wal` and `-shm` files and its
  attachments included. `tailbus`
  commands still reach the daemon through its socket, but in the sandbox
  those that open the store's files fail: a `tailbus call` whose reply is
  kept as an attachment, `--attach`, and the attachments a message names.
  In the sandbox, a
  command may now look up (not list) the folders that lead to something
  readable inside a protected path, such as `cd` into its `TMPDIR`, and a
  protected path inside something readable stays protected.
  ([D70](DECISIONLOG.md#d70))
- **Reading sessions never creates the session database.** `session list`,
  `session export` and the other `session` commands that need a session,
  `stats`, `bus inbox`, `generate --session`, `remote pair --session`,
  and every command that only loads config (`debug config`, `models`, …)
  no longer create `telchar.db` where it isn't. They say there's no
  session database at its full path and whether `TELCHAR_DB` set it:
  `session list` exits 0 (`[]` with `--json`), and a command that needs a
  session exits 1. A database that's there but has nothing to list is
  named too: `No sessions for this folder in PATH (--all lists every
  folder's).`
  `session import`, `run` and the UI still create it, and so do the
  `permissions` and `automation` commands, as before.
  Reading also works on a read-only copy of a database, and no longer
  waits for, or fails on, a run holding its write lock (the reads used to
  create tables). ([D73](DECISIONLOG.md#d73))
- **`telchar run` leaves `telchar.db` whole.** When a run ends (an
  answer, an error, Ctrl-C or SIGTERM), its write-ahead log is copied into
  the database file, so the file alone, copied anywhere, holds the run.
  It's best effort and bounded: another process holding the database never
  makes the run wait long or fail. ([D73](DECISIONLOG.md#d73))
- **`session list --children`** lists subagent sessions too, each under the
  session that started it (nested ones further in), with `--all` and
  `--archived` as well; with `--json` each has its `parent_id`. Titles,
  folders and paths in `session list` are printed with control characters
  escaped.
- **`telchar debug paths` shows the session database**: its full path,
  whether `TELCHAR_DB` set it, and whether it's been created yet. An
  empty `TELCHAR_DB` now means the data folder's database, as an empty
  `XDG_*` variable means its default (it used to open a temporary database
  that vanished with the process). ([D73](DECISIONLOG.md#d73))
- **Docs:** the `session` field of every `--usage-log` line and of
  `--format json`'s `done` event is the supported way for a caller such as
  a script to learn a run's session id ([`telchar run`](docs/cli.md#telchar-run)),
  and [Auditing a run](docs/tailbus.md#auditing-a-run) shows how to read
  a run's database.
- **A refused write says what would allow it.** When the sandbox refuses a
  write and the command isn't run again (nobody to ask, as in
  `telchar run` without a terminal, a headless agent or an automation; the answer
  was no; or a second folder in one command), the output the model sees
  names the folder to add to `sandbox.write`. A write under rustup's folder
  says to run that `rustup` step yourself or add rustup's folder itself,
  since toolchains stay unwritable on purpose. `/`, the home folder and
  above are never named, nor a folder a deny rule or policy refuses; on
  Linux a folder holding a protected path names the new folder to create
  and add instead. See
  [docs/sandbox.md](docs/sandbox.md#when-the-sandbox-refuses-a-write).
  ([D15](DECISIONLOG.md#d15))
- **Import a Claude Code session.** `/context-import` brings another
  session's conversation into the current one: pick Claude Code or
  Telchar, then a session (this folder's first; type to search titles
  and folders), see a preview, and choose a summary (its estimated cost
  confirmed first), the last N turns or, when it fits, the full
  conversation. `/context-import claude-code:latest [--mode
  summary|last|full] [--turns N]` does it in one go, and `telchar
  context list|show|import` read `claude-code:` sessions too. Reading
  `~/.claude/projects` (or `$CLAUDE_CONFIG_DIR`) asks first, as any read
  outside the project does; headless, it needs a configured rule and says
  which. The transcripts are read defensively and never written: unknown,
  malformed and cut-off lines are skipped and counted, oversized files
  and lines refused, links out of the folder never followed; a transcript
  a `read` rule asks about is listed unopened, and reading it asks. Thinking,
  Claude Code's own injected text and its settings are left out, and
  everything imported is redacted and wrapped as data; titles and folders
  are shown redacted and printable everywhere. Codex's,
  OpenCode's and Pi's `auth.json` are now secret-guarded reads. See
  [importing context](docs/sessions.md#importing-context).
  ([D40](DECISIONLOG.md#d40))
- **`telchar context import` summarises by default.** `--mode summary`,
  now the default, has the model write a summary of the conversation
  (compaction's template) with the session's model, or `--model` for one
  import. The estimated cost (requests, tokens, and the price from the
  model's rates, labelled as an estimate) is printed and confirmed with
  `Send it? [y/N]` before anything is sent; without a terminal the import
  is refused unless `--yes` is given. The request offers no tools and
  holds the redacted, escaped conversation as data inside the
  `<imported-context>` block; the summary goes into the same block. Long
  conversations are summarised in several requests, cut at turn starts.
  Each request's tokens are stored as a step, so the session's usage and
  `telchar stats` count them. `--turns N` alone still means the last N
  turns; `--dry-run` prints the request and sends nothing. See
  [summary mode](docs/sessions.md#summary-mode). ([D40](DECISIONLOG.md#d40))
- **The pairing QR code is a small image in terminals that show images.**
  In iTerm2, WezTerm, kitty and Ghostty, `/mobile` and `telchar remote
  pair` draw the code as an image 24 columns wide and about 12 rows high,
  instead of text about 65 columns by 33 lines. Inside tmux, screen,
  zellij or an editor's terminal (Neovim, Vim, Emacs), in Apple's
  Terminal, in a window narrower than 24 columns and in every other
  terminal, it's drawn with text as before. See
  [pairing a phone](docs/remote.md#pairing-a-phone). ([D78](DECISIONLOG.md#d78))
- **The pairing countdown ticks in place on a narrow terminal.** The
  "Code expires in…" line was wider than a phone's ssh window, so it
  wrapped and every second left another copy. It's now shortened to fit
  the window (down to `M:SS  [c] [q]`), and a long typed answer shows its
  end.
- **Remote access: no watch-only grant.** A paired phone controls the
  sessions it's granted. The pairing prompt is `[y] yes  [a] all sessions
  on this machine  [n] no`, and `w` refuses. `telchar remote pair
  --watch` and `/mobile watch` say they're gone, and no route answers 403
  `forbidden_scope`. A `watch` grant a development build left in remote.db
  is deleted when it opens, with a `grant_removed` audit entry, never turned
  into control. `scope` stays in the protocol, always `control`.
  ([D62](DECISIONLOG.md#d62))
- **The mouse wheel scrolls the UI.** Telchar now turns on mouse
  reporting (SGR, `?1000`/`?1002`/`?1006`, plus `?1003` for hover), and a
  wheel notch scrolls three rows of whatever is under the pointer: the
  transcript, a long prompt, a permission request, the help, a background
  command's output, a picker's list or the diff viewer. It never answers a
  prompt. Shift-drag (Option-drag in iTerm2) still selects text natively;
  `/mouse` (or a key bound to `tui.mouse.toggle`, unbound by default)
  turns the mouse off or on for the run, and `tui.mouse: false` never
  turns it on. `tui.hover: false` stops reporting every move. The modes go
  off whenever the terminal is handed over (`$EDITOR`, Ctrl+Z, `/mobile`,
  a relaunch, exit) and on a crash. A note says all this the first time.
  Clicks, hover and selection come in later releases. See
  [the mouse](docs/interactive-ui.md#the-mouse). ([D22](DECISIONLOG.md#d22))
- **A phone's event stream and tool output can be compressed.** The app
  can ask for the event stream as frames
  (`Accept: application/x-codesmith-events-1`), each event compressed on
  its own with a small dictionary of the protocol's own shapes, and for
  a tool's or a background command's output page coded with zstd or gzip
  (`Accept-Encoding`). With low detail, a turn then takes about a tenth
  of the bytes. Nothing is ever compressed across events, so what one
  event holds can't be measured through another, and no other answer is
  compressed. See [the protocol](docs/remote-protocol.md#compression).
  ([D64](DECISIONLOG.md#d64))
- **A phone can follow a session on little data.** The app can ask for
  low detail (`?detail=low`): the event stream then leaves out command
  output and reasoning as they stream, sends text twice a second, and
  cuts a long tool result to its first and last 20 lines; the snapshot
  and messages are cut the same way. A call's whole output is fetched in
  pages with `GET /v1/sessions/{id}/tools/{call_id}/output`, and
  `?limit=N` on the snapshot loads only the newest messages. Each is
  asked for per request, so nothing changes for a client that doesn't
  ask, and permission requests, their diffs and questions are never cut.
  See [the protocol](docs/remote-protocol.md#low-detail). ([D63](DECISIONLOG.md#d63))
- **A phone can send photos without text, and load sessions light.** A
  message from a paired phone can be photos alone; nothing is written in
  for the missing text. The app can open a session with `?media=meta` to
  get its images described instead of carried, then fetch each one with
  `GET /v1/sessions/{id}/media/{ref}`, for photos, images pasted at the
  terminal and tools' images alike. A request the machine refuses before
  reading its body (413, 429) is answered in full, then its stream is
  stopped (`STOP_SENDING` code 0), never reset. See
  [the protocol](docs/remote-protocol.md#light-loading). ([D61](DECISIONLOG.md#d61))
- **A paired phone can undo and redo a turn, see a session's changes and
  handle its running commands.** With control, it undoes or redoes the
  latest turn as `/undo` and `/redo` do (not in an editor's session),
  reads the latest turn's or the whole session's diff from its snapshots
  (secret files named, never shown), and lists, reads, stops or
  backgrounds the session's commands. See
  [the protocol](docs/remote-protocol.md#undo-and-redo). ([D52](DECISIONLOG.md#d52))
- **A phone's read state is kept on the machine,** per device, so it
  survives reinstalling the app. ([D53](DECISIONLOG.md#d53))
- **The terminal's `/undo` and `/redo` tell paired phones to reload** the
  session (`reset history`); before, a phone kept showing the undone turn
  until it reconnected. ([D52](DECISIONLOG.md#d52))
- **A worktree's start command runs in the sandbox.** `worktree.start`
  (an `npm install`, say, which runs the packages' own scripts) now gets
  what a shell command in the new worktree would: it may write the
  worktree, the package caches, `sandbox.write` and folders an
  `external_directory` rule allows, not the main checkout. A refused write
  fails it with a message saying what to allow; it isn't run again outside
  the sandbox. A machine that can't sandbox refuses it before the worktree
  is made, unless `"unsupported": "run"`. See
  [docs/sandbox.md](docs/sandbox.md#worktree-start-commands). ([D55](DECISIONLOG.md#d55))
- **Code Mode's helper runs in the sandbox.** Code Mode programs already
  had no way to files, processes, the network, environment variables or
  native modules but tool calls; tests now hold that in place. Where shell
  commands are sandboxed, the helper process is too, allowed to write
  nowhere and connect nowhere, in case a bug in the JavaScript engine ever
  let a program out. See [docs/sandbox.md](docs/sandbox.md#code-mode).
  ([D54](DECISIONLOG.md#d54))
- **Photos from a paired phone.** A phone with control of a session can
  send up to three JPEG or PNG photos (5 MiB each) with a message. The
  machine removes their location and other metadata, turns them upright,
  and keeps them privately in the data folder until the message goes (an
  hour at most); the model gets them as it gets a pasted image. See
  [docs/remote.md](docs/remote.md#what-a-phone-can-and-cant-do-yet) and
  [the protocol](docs/remote-protocol.md#sending-photos). ([D51](DECISIONLOG.md#d51))
- **`telchar context`: import another session's conversation.**
  `context stores`, `context list`, `context show STORE:SESSION` (a
  redacted preview) and `context import STORE:SESSION` bring a Telchar
  session, from this database or a `session export` file (`--file`), into
  a new session in this folder, or into `--session ID`: the last 10 turns
  (`--turns N`) or, when it fits in half the model's context window,
  every turn (`--mode full`). Tool calls become text lines, images are
  named, reasoning is left out. The import reaches the model as one
  user-role message inside an escaped `<imported-context>` block that says
  it is data, not instructions; the UI shows it as an **Imported from …**
  block, never as your message, and `session undo` removes it. Other
  tools' sessions come later. See
  [docs/sessions.md](docs/sessions.md#importing-context). ([D40](DECISIONLOG.md#d40))
- **Exports redact secret-shaped text.** `/export` (Markdown and raw JSON)
  and `telchar session export` now also replace private key blocks,
  well-known key prefixes (`sk-`, `ghp_`, `glpat-`, `AKIA` and others),
  `Authorization` header values, JSON web tokens and `password=`-style
  values with `[redacted:secret]`, besides the credentials Telchar holds.
  Nothing else in an export changes. Patterns miss secrets that look like
  ordinary text. ([D40](DECISIONLOG.md#d40))
- **Install with apt on Debian and Ubuntu.** Telchar is in reka18's
  signed apt repository as a `telchar` package for amd64 and arm64,
  holding the same static binary as the release tarball. See the README's
  Install section for the one-time setup, then `sudo apt install telchar`
  and `sudo apt upgrade`. ([D49](DECISIONLOG.md#d49))
- **Command templates' `` !`cmd` `` run in the sandbox.** A slash command's
  shell commands now run with the policy a `shell` command in that session
  would get: the same write folders, protected paths, network and `TMPDIR`,
  after the same permission checks. `sudo` and a machine that can't
  sandbox refuse them too. A refused write or read isn't run again: the
  output says what the sandbox refused. See
  [docs/sandbox.md](docs/sandbox.md#command-templates). ([D47](DECISIONLOG.md#d47))
- **Session temp folders are removed.** A session's `TMPDIR`
  (`telchar-sandbox-<uid>/<session>` in the system temp folder) goes once
  the session has ended and its last command, background jobs included,
  has exited, unless another Telchar process still has the session open.
  Folders a crash left behind are removed at the next process's first
  command. ([D48](DECISIONLOG.md#d48))
- **Shell commands run in an operating-system sandbox.** Every command the
  agent runs with `shell`, background jobs and everything they start
  included, runs under Seatbelt on macOS (`sandbox-exec`, with a profile
  made for each command) and under Landlock, a seccomp filter and
  `no_new_privs` on Linux. It may write only to the project (nested
  worktrees included), the session's own temp folder (`TMPDIR`),
  Telchar's scratch and tool-output folders, the package caches (Cargo,
  npm, pip, Go), `sandbox.write` and folders you approved; it reads
  everywhere except the protected secret files (`~/.ssh` keys, `~/.aws`,
  GPG's private keys, the keychains, Telchar's own keys and more). A
  script that computes a path, an unknown program, `git -C` with a folder
  known only at run time, a planted symlink or hard link, or moving the
  project folder can't write outside it, whatever the permission rules say.
  `ssh`, `git` over SSH and `git commit -S` keep working through their
  agents. The command analysis stays: it still decides what to ask about.
  See [docs/sandbox.md](docs/sandbox.md). ([D15](DECISIONLOG.md#d15))
- **A refused write offers its folder.** When the sandbox refuses a write
  outside the allowed folders, Telchar reads the error, asks to allow
  writing to that folder, and on approval runs the command again with that
  one folder added. "Always" saves it as any `external_directory` approval
  is saved. A headless run with nobody to ask reports the error. ([D15](DECISIONLOG.md#d15))
- **`sandbox` settings, from your own config only.** `enabled` (on by
  default; `false` turns it off), `network` (`all`, the default, or `none`
  for Unix sockets only; `allowlist` is refused until its proxy is built),
  `write` (extra folders), `caches` (`false` drops the package caches) and
  `unsupported`. A repository can't set them. Telchar says once per
  session when commands run without the sandbox. ([D15](DECISIONLOG.md#d15))
- **A machine that can't sandbox refuses the agent's commands**, in the
  terminal and headless alike, and says why, unless
  `"sandbox": {"unsupported": "run"}` is set. Linux needs Landlock (5.13 or
  later) and seccomp. ([D15](DECISIONLOG.md#d15))
- **`telchar debug sandbox`** prints whether this machine can sandbox
  commands and the policy a command in this folder would get; `--profile`
  adds the macOS profile. ([D15](DECISIONLOG.md#d15))
- **`sudo` is refused with a pointer to the planned password prompt**
  (`docs/design/askpass.md`): it can't gain privileges inside the sandbox. ([D16](DECISIONLOG.md#d16))
- The shell daemon of `telchar serve` applies the sandbox to the commands
  it runs; on Linux, a daemon from before this version is passed over and
  the command runs in the server instead.
- **Remote access from a phone, part one: pairing** (in development, not
  for release until Skeptic Dog's relays are ready). `/mobile`, or
  `telchar remote pair`, shows a QR code for Telchar Mobile to scan,
  then asks you at the terminal, showing a 12-digit check code to compare
  with the phone's. Only `y` allows, giving control of the session, and `a`
  every session after you type `all`; there's no watch-only pairing
  ([D62](DECISIONLOG.md#d62)). The answer is read from the terminal
  itself, never from piped input. `telchar remote devices`, `revoke`,
  `start`, `stop`, `id` and `status` manage devices and the gateway
  (`telchar __remoted`), which connects over iroh through Skeptic Dog's
  relays (or one of your own, or none) and opens no listening port.
  Nothing touches the network until you opt in. Settings are read only
  from your global config. The agent's reads and writes of the remote
  files, and its `telchar remote` commands, always ask. A paired phone
  the machine can't check, because it couldn't read its pairings, is told
  to try again, never that it isn't paired. Following and
  driving sessions from the phone come next. See
  [remote access](docs/remote.md) and the [protocol](docs/remote-protocol.md). ([D30](DECISIONLOG.md#d30))
- **Remote access, part two: watching** (in development, like part one).
  A paired phone sees the sessions it has a grant for and follows them
  live: prompts as typed in the terminal, the model's answer as it streams,
  tool calls and their output, permission requests and questions with
  their answers, and each turn's end. The TUI, `telchar serve` and ACP
  register the sessions they hold with the gateway over its private
  socket; a session held nowhere shows as closed, from the store. A phone
  that reconnects mid-turn resumes with nothing missing or twice: each
  session's events are numbered and kept (the running turn whole up to
  8 MiB), deltas are merged to ten a second, and no event is over 1 MiB.
  The protocol adds `GET /v1/machine`, `/v1/sessions`, a session's snapshot
  and messages, and the event streams. The app team's `remote_events.json`
  fixture runs in the tests. A subagent's events, its prompts and their
  answers included, name it in `child`. A reloaded transcript shows each
  prompt as typed (`text` on a user message), not with the skill, command
  template or file it brought in. ([D31](DECISIONLOG.md#d31))
- **Remote access, part three: control** (in development, like parts one
  and two). A phone paired with control of a session can drive it: send a
  message or a slash command (`POST /v1/sessions/{id}/messages`, 202 with
  the turn's id at once, 409 while a turn runs), stop the turn, answer
  permission requests and questions, and switch the agent, model and
  effort, which applies when the running turn ends. The turn runs in the
  TUI, `telchar serve` or the editor holding the session, under the same
  rules and sandbox, and the terminal shows it as `📱 From <phone>`. A
  prompt shows on the terminal and every phone at once and the first
  answer wins; the terminal's dialog closes when the phone answers, and
  keys are ignored for 300 ms after a dialog appears or closes. A phone
  answers once, for the session or no, never "always". An edit's request
  carries its diff (at most 256 KiB, never read from a secret file), and
  every prompt says who started its turn. `remote.prompt_timeout` (default
  30 minutes) is how long a prompt in a session a phone controls waits,
  replacing serve's 30-second refusal there; the model is then told
  `Nobody answered within 30 minutes.` A phone's request the session's
  process takes after a 10-second deadline is refused unrun, so a 503
  means nothing was done; 504 `outcome_unknown` covers a process that
  went quiet after taking it. Every grant is control: a session the phone
  has no grant for is 404 on every route, and the grant is checked again
  on each request ([D62](DECISIONLOG.md#d62)); and
  every action is audited without its content. Phones are never offered
  shell commands outside a turn, fork, delete, archive, the environment or
  saved permission rules. ACP's selection and slash-command logic moved
  into core, so all three owners take the same values. ([D41](DECISIONLOG.md#d41),
  [D42](DECISIONLOG.md#d42), [D43](DECISIONLOG.md#d43), [D44](DECISIONLOG.md#d44),
  [D62](DECISIONLOG.md#d62))
- **Fixed: a stopped turn missing from a phone's snapshot.** After an
  abort, a cancel or an interrupt, `GET /v1/sessions/{id}` left the
  stopped turn out of `messages` until another turn ended, though the
  store had it, so a phone opening the session then lost it (since part
  two). The snapshot now covers it as soon as the session is rebuilt, in
  the TUI, `telchar serve` and ACP. And an editor's or phone's cancel
  of an ACP turn that a declined prompt ended first now says `done`
  `cancelled` (or `aborted`) instead of a clean end.
- The `remote` cargo feature (on by default) builds it in;
  `--no-default-features` leaves it out.

## 0.8.0 — 2026-11-27

- **Tool groups in the transcript.** At the default verbosity, a run of
  tool calls with no text from the model between them is one line that
  says what the calls did: `Ran 2 commands, read a file, edited 3 files`,
  in the present tense while they run (`Running a command, reading a
  file…`). Other tools, such as MCP servers' and plugins', are named
  (`called github_create_issue`). Collapsing never hides how many calls
  failed, the lines the edits added and removed, or a permission request
  or question waiting on you. An open group shows each call's row as
  before, led by `✓` or `✗`. ([D21](DECISIONLOG.md#d21))
- **Glyphs for tool calls.** Each group's line starts with a one-column
  glyph in the style of the call running now: a sweeping dot for reads and
  searches, a hammer for edits, a turning block for commands, an orbit for
  web fetches and a spinner for subagents, glowing in the forge's heat
  colours on the input box's 120 ms clock. Any other tool gets a braille
  sprite made from its name, the same every time. A finished group
  settles in the success colour, or the error colour when a call failed.
  `tui.animations: false` keeps glyphs still; under `NO_COLOR` they move
  in the muted colour. ([D21](DECISIONLOG.md#d21))
- **Open groups from the keyboard.** **ctrl+x ↑** (`session.tool.select`)
  selects the latest group; **↑** and **↓** move between groups with the
  transcript following, **enter**, **space** or **→** open one, **←**
  closes it, and **esc** or typing goes back to the prompt. **ctrl+o**
  still opens or closes them all. The keys are rebindable
  (`session.tool.previous`, `.next`, `.open`, `.close`, `.exit`). ([D21](DECISIONLOG.md#d21))
- `codesmith bridge init` tries a headless bridge with `--output final`, as
  tailbus's `codesmith` kind now runs it, so the try matches the real run. ([D25](DECISIONLOG.md#d25))

## 0.7.0 — 2026-11-27

**Upgrading:** this release changes where per-project settings live. A
repository's own `codesmith.json` and `.codesmith/` config (agents, modes,
themes) are no longer read, and `codesmith trust` is gone. Put a
repository's settings in `~/.config/codesmith/projects/<name>.jsonc` with
a `"path"` naming its folder (see `docs/configuration.md`). Saved "always"
approvals are now kept per folder, so a second clone or a worktree starts
without them. Shell commands that reach a folder outside the project, or
write files there by name, now ask, and are refused in headless runs with
no one to ask. ([D11](DECISIONLOG.md#d11))

- **A repository's config is no longer read.** CodeSmith ignores a
  repository's `codesmith.json[c]` and `.codesmith/codesmith.json[c]`
  (at the root and in every folder down to where you start), and its
  `.codesmith/agents/`, `.codesmith/modes/` and `.codesmith/themes/`. A
  cloned repository can no longer add `allow` rules, agents, providers,
  MCP servers, a shell, language servers or anything else: a repository
  is someone else's input. ([D11](DECISIONLOG.md#d11))
- **Per-repo settings live in your own config folder.** Put them in
  `~/.config/codesmith/projects/<name>.json[c]`, with the same keys as the
  global config plus `"path"`: a folder, a glob or a list, `~` expanded,
  matched against the project root after symlinks are resolved (never a
  git remote). Every matching file applies after the global config and
  before `$CODESMITH_CONFIG`, least specific first: an exact path beats a
  glob, then the longer literal start wins, and equally specific files
  apply in file-name order with a warning in `codesmith debug config`.
  Agents, modes, commands and themes for that repository go in
  `projects/<name>/`. A per-repo file or folder that others can write, or
  that another user owns, is refused with an error naming it. `swap`,
  `claude_agent`, `shell.env.pass` and `update` stay global-only. ([D11](DECISIONLOG.md#d11))
- **`codesmith trust` is gone**, with the trust prompt and its notice.
  Nothing in a repository is settings any more, so there is nothing to
  trust. An existing `trust.json` is left alone and no longer read. ([D11](DECISIONLOG.md#d11))
- **A repository still brings text, not settings.** Its `AGENTS.md`,
  `CLAUDE.md`, skills and commands load as before. A command's `model` is
  honoured, but its `agent` only when that agent is yours; otherwise it
  runs on the session's agent with a one-line notice. ([D11](DECISIONLOG.md#d11))
- **A command's `` !`cmd` `` asks permission.** Each command a template
  expands is checked against your rules as the `shell` tool's commands
  are, and none run unless all are allowed. Before, they ran without a
  check, so a repository's command file could run anything when invoked.
- `$CODESMITH_DISABLE_PROJECT_CONFIG` now turns off the repository's
  instructions files, skills and commands (skills and `.claude/commands/`
  were read regardless before). Per-repo files keep loading.
- A new worktree gets the repository's untracked `.codesmith/commands/`,
  `.codesmith/skills/` and `.codesmith/review.json`, no longer an
  untracked `codesmith.json`.
- Reading a per-repo file asks, as reading the global `codesmith.json`
  does: it can hold keys.
- **Saved "always" approvals are kept per folder.** They're keyed by the
  project root's real path, no longer by the repository's first commit,
  which a fork or a crafted repository could share to inherit them. A
  second clone or a worktree starts with none; a symlink to the folder
  shares them. Approvals saved under a first commit stay in the database
  but no longer apply. ([D12](DECISIONLOG.md#d12))
- **Security: shell commands that reach a folder outside the project now
  need `external_directory` approval, like `cd`.** Before, a command
  could point git, env, make or others at a folder outside the project,
  or write files there by name, without it: `git -C ../other commit`,
  `GIT_DIR=../other/.git git reset --hard`, `env -C ../other rm f`, `make
  -C ../other`, `rm ../other/f`, `cp a ../other/b`, `perl -i -pe ...
  ../other/f`, `curl -o ../other/f` and the like ran with the default
  rules, in a headless run too, where `cd ../other` was refused. Now
  every option that runs a program in another folder or points it at a
  repository or work tree elsewhere is checked like a `cd` target, and
  every file a known program writes, moves or deletes by name like a
  redirect target (`external_directory`, then `edit`). A path only known
  at run time (`rm "$f"`, `ls | xargs rm`, `patch -p1 < x.diff`) asks,
  and is refused when nobody can answer. See [shell
  commands](docs/permissions.md#shell-commands) for the full list. ([D13](DECISIONLOG.md#d13))
- Under the `plan` agent, `rm`, `cp`, `mv` and the other programs that
  write files by name are refused inside the project too, as redirects
  already were.
- A relative `cd` after another one is checked from where the first one
  went: `cd .. && cd ../x` from a subfolder goes outside the project.
- In one `&&` list, a relative write is checked from where the `cd`s
  before it led, not also from the working directory: `cd sub/deep &&
  echo x > ../y` no longer asks about a folder outside the project.
- `for f in *.txt; do rm "$f"; done`, a quoted loop variable over plain
  globs inside the project, is checked as a write to those globs, so it
  runs under the `edit` rules without the `external_directory` question.
- An `external_directory` request now says whether the command only reads
  there or may write (`access`), for rules that will use it. A declined
  one names the folder, so a model in a headless run sees why.
- Quoted paths in inline code (`python3 -c "open('../x/f', 'w')"`) are
  checked for `external_directory`.
- **New worktrees go inside the repository**, at `<repo>/.worktrees/<name>`
  (`codesmith -w`, `codesmith worktree create`, `/worktrees`, the
  `codesmith` tool), instead of the data folder, so the agent never needs
  to write outside the project. The main checkout is found through git's
  common directory, also from inside another worktree. `.worktrees/` is
  added to `.git/info/exclude` (never `.gitignore`) before the first one.
  `worktree.directory` still overrides. Worktrees made by earlier
  versions stay where they are and keep working. ([D14](DECISIONLOG.md#d14))
- `worktree remove` refuses a worktree with uncommitted changes, or with
  commits that are on no remote branch and not on its base, unless
  `--force`, and says which.
- Undo snapshots leave nested worktrees out, so undoing a turn in the main
  checkout never changes files inside one.
- The agent's system prompt says to make separate checkouts with `git
  worktree add <repo>/.worktrees/<name>` (or the `codesmith` tool), never
  as a folder beside the repository. Every agent with the shell gets it, also one with its own
  `system` prompt.
- **`codesmith run --output final`** prints only the final answer on
  stdout, when the run ends, without the narration ("Let me look…") of
  the steps before it. Tool activity still goes to stderr. `--output all`,
  every step's text as it streams, stays the default. A tailbus bridge
  wants `--output final`, so its reply is the answer alone. ([D25](DECISIONLOG.md#d25))

## 0.6.1 — 2026-11-26

- **Bifrost's route is a setting.** `providers.bifrost.settings.api`
  (`BIFROST_API`, or a model's own `api`) picks the OpenAI-shaped route
  non-Anthropic models use: `"unified"`, `<base>/v1` (the default, as in
  0.6.0), or `"openai"`, Bifrost's OpenAI integration at
  `<base>/openai/v1`, for Chat and the Responses API alike. A gateway
  whose inference hostname serves only Bifrost's integration routes now
  works with `"api": "openai"`; in 0.6.0 every non-Anthropic model failed
  there. `openaiBaseURL`, `anthropicBaseURL`, `geminiBaseURL`,
  `modelsURL` and `quotaURL` (each with its `BIFROST_…` variable) put a
  surface elsewhere. `codesmith debug model` and `codesmith models
  bifrost` print the URL each surface resolves to and the setting it
  came from. There is no detection and no fallback. ([D18](DECISIONLOG.md#d18))
- **A Bifrost route the gateway doesn't serve fails clearly.** A 405, or
  a 403 or 404 that isn't an API error, names the URL tried, the
  gateway's message without the key, the one setting that chose the
  route (the model's `api`, `openaiBaseURL`, the provider's `api`, the
  surface's base URL, their variables, or the default), and the one
  change to try, instead of saying the key may not have access to the
  model. It is not retried, and no other route is tried. The model
  list's error names `modelsURL` the same way. ([D18](DECISIONLOG.md#d18))
- **Bifrost's kept model list is keyed by the model list's URL** and the
  key, not the gateway's root. A list 0.6.0 kept still stands in when
  the gateway can't be reached, as long as `modelsURL` is the default. ([D18](DECISIONLOG.md#d18))
- A Bifrost error body that echoes the virtual key no longer shows it.

## 0.6.0 — 2026-11-26

- **Bifrost is a built-in provider.** `bifrost` reaches models through a
  [Bifrost](https://github.com/maximhq/bifrost) gateway with a virtual
  key (`BIFROST_BASE_URL` and `BIFROST_API_KEY`, or `settings.baseURL`
  and `settings.apiKey`), sent in `x-bf-vk`. Model ids are Bifrost's
  (`bifrost/openai/<model>`), passed through unchanged. An id starting
  with `anthropic/` goes to Bifrost's Anthropic Messages route; every
  other one to its unified Chat API. The model list is the one the
  gateway gives your key, fetched afresh as each session starts and kept
  under a hash of the key for when the gateway can't be reached; a model
  outside it is refused. Each model offers the effort levels it has
  reached directly. Every request carries a fresh `x-request-id`, and
  `codesmith bridge init` offers Bifrost. See `docs/configuration.md`. ([D18](DECISIONLOG.md#d18))
- **Bifrost's Responses and Gemini APIs** are reached with a model's
  `protocol` setting (`<base>/v1/responses`,
  `<base>/genai/v1beta/models/…`), with the gateway's request id and
  routed model on Gemini streams too, and Gemini's effort levels sent as
  `thinkingConfig`.
- **A Bifrost model is refused when the gateway can't list the key's
  models and none is saved yet**, with an error naming the gateway's URL,
  instead of running unchecked.
- **A model's `protocol` setting** picks the protocol it speaks, in place
  of its provider's.
- **`--usage-log` step lines gain `usd_estimated`**, CodeSmith's estimate
  from the token counts and the model's base rates (its configured
  `cost`, then a Bifrost gateway's prices, then the catalog), and on
  Bifrost `request_id` and `served_model`. `usd` is now only a cost the
  provider reported billing, above 0: a context-tier price CodeSmith
  worked out no longer appears as `usd`. A run on Bifrost ends with a
  `type: "run"` line, `usd_quota`, what the key's budget moved by. ([D19](DECISIONLOG.md#d19))
- **`codesmith bridge init NAME` sets up a tailbus bridge.** It asks in
  the terminal: headless (`codesmith run` for each message) or a relay to
  a session shared with `/bus share`; for a headless bridge, where it
  works, a provider (untested ones tagged), a sign-in made for the bridge
  alone (a key, pasted from the key page it offers or taken from an
  environment variable you name; a Claude Code token for `claude-agent`;
  or the provider's OAuth), a model, and an effort from that model's own
  levels. It writes the bridge's folder and a 0600 key file for its
  `secrets`, tries the bridge exactly as tailbus runs it, and prints the
  `[bridges.NAME]` table. It adds the table to tailbus's config and runs
  `tailbus bridge install` only after a yes, never changes a bridge
  that's already there, and never prints a key. See `docs/tailbus.md`.
- **`codesmith auth login PROVIDER --home DIR`** saves a login in another
  CodeSmith home's auth store, such as a bridge's, reading that home's
  config rather than yours or a project's. **`--to-file PATH`** writes
  the key, or a Claude Code token, to a 0600 file of its own for a
  bridge's `secrets`, and prints the line that reads it. A symlink there
  is refused, and an existing file is replaced only after a yes.
- **The sign-in picker ends with "For a bridge or another home…"**, in
  `/login` and in `codesmith auth login`: it leads to `bridge init`,
  `--home` or `--to-file`.
- `/bus share NAME` points at `codesmith bridge init`, and a bridge's run
  with no key now suggests `codesmith auth login PROVIDER --home DIR`
  instead of a `HOME=` prefix.
- **Fixed: in an editor (ACP), a prompt sent straight after a cancel could
  fail** with "Session already has an active ACP prompt" while the cancel
  reloaded the session. It now waits for the session and runs.

## 0.5.1 — 2026-11-25

0.5.0 was tagged but never released; its changes ship here.

- **A queued Claude Code request starts when a process frees up.** At the
  process cap, a request could miss the moment another session finished and
  wait until it timed out.
- **Stopping a command on Linux signals only that command.** CodeSmith ran
  `/bin/kill -TERM -<group>`, which procps's `kill` misreads. On Ubuntu
  24.04 and Debian 12 it keeps only the group's first digit, so the command
  ignored the stop, and a group starting with 1 signalled every process you
  own. On Ubuntu 22.04 it signalled CodeSmith's own process group, so a stop
  could end CodeSmith itself. CodeSmith now signals the group itself.
- **The local bus: sessions on one machine work together.** Every
  CodeSmith session you have open joins a bus that only you can reach: no
  network listener, nothing hosted. A session's model can list the others
  (`bus_peers`), send one a request (`bus_send`), and wait for the answer
  (`bus_wait`). A request starts a turn in the receiving session, under that
  session's own permission rules; a prompt it raises says who asked and
  offers allow once or allow for this session, never "always". `/bus` shows
  and names the session, `codesmith bus peers` and `inbox` look from the
  shell. A small broker starts with the first session and exits a minute
  after the last. See `docs/bus.md`.
- **tailbus can reach a CodeSmith session you have open.** `/bus share
  reviewer`, plus a tailbus bridge that runs `codesmith bus relay --to
  reviewer`, lets a Claude Code session (or any tailbus agent) send that
  session work and get its answer back. With `--offline run`, a closed
  session is continued headless. See `docs/tailbus.md`.
- **`codesmith run` works as a headless agent for other programs.** New
  flags: `--effort LEVEL`; `--tools LIST` and `--no-tools`, which offer only
  the named built-in tools and deny every other one, MCP and plugin tools
  included, past any configured rule; `--no-mcp`; and `--usage-log PATH`,
  one JSON line per model step and tool call while the run goes. The
  message can come on stdin alone, as before. These are what a tailbus
  bridge needs to run CodeSmith the way it runs pi or Claude Code.
- **A run with no API key stops at once and says how to give one.**
  Instead of a quiet wait and then the provider's 401, `codesmith run`
  names the missing variable and `codesmith auth login`, before anything
  is sent.
- **Starting outside a repository warns first.** The UI and `codesmith
  run` ask `Start here anyway?` at a terminal when the folder isn't in a
  repository, and remember a yes for that folder. Your home folder and `/`
  are asked about every time, and with no terminal (a tailbus bridge, a
  script) they're refused instead of starting. `--any-folder` skips the
  question; `"repo_warning": false` in your own config quiets it for other
  folders.
- **Fixed: a run with its own `HOME` could snapshot your whole home
  folder.** Undo never snapshots the home folder, but CodeSmith found it
  from `$HOME`, so a run started in your home with `HOME` set elsewhere (as
  a tailbus bridge does) copied all of it into a snapshot first, and seemed
  to hang. The home folder is now also your account's, from the user
  database.
- **The README leads with what keeps you safe**, and describes CodeSmith
  on its own terms.
- **Fixed: commands ignored the signal that stops them when CodeSmith was
  started with it ignored.** Some launchers and CI runners start programs
  with SIGTERM ignored, and every command CodeSmith ran inherited that, so
  stopping one waited out the grace period and killed it. Commands and
  terminals now start with SIGTERM, SIGINT and SIGQUIT at their defaults
  (SIGHUP is left alone, so `nohup` still works).
- **Fixed: `codesmith upgrade` could fail on Linux with "Text file busy"**
  when another thread started a process just as the new binary was written.
  It now tries again for up to a second.
- **The input box's title says what tab does and stands out.** "tab
  agents" is now "tab → Plan" (or "→ Build"), and the title is drawn in the
  text colour, apart from the placeholder and the usage line.
- **Homebrew, the built-in `codesmith` skill and the crate describe
  CodeSmith on its own terms.**
- **CI runs on GitHub Actions** for every pull request and push to `main`,
  on Linux (x86_64 and arm64) and macOS. Releases are still built and
  signed locally.

## 0.4.1 — 2026-11-23

- **Fixed: `/login`'s *Open the API key page* for Fireworks opened a page
  that no longer exists.** It now opens
  `https://app.fireworks.ai/settings/users/api-keys`. Anthropic's entry
  points to its new console address (`platform.claude.com`), and Poe's to
  `poe.com/api/keys`.
- **Releases check every outside link first.** `codesmith debug links`
  lists each page CodeSmith shows or opens (API key pages, setup and help
  pages), and `--check` requests them: a page that is gone stops a release,
  and one that moved permanently prints its new address. A test keeps the
  list in step with the code. The web fetch tool's user agent now names
  the project's current address.

## 0.4.0 — 2026-11-23

- **Untested providers are marked.** Only Anthropic, Claude Code
  (`claude-agent`) and Fireworks have been tested with CodeSmith. Every
  other provider, custom and local ones too, is tagged `untested` in
  `/provider`, `/login`, `codesmith auth login` and `codesmith auth list`,
  and CodeSmith warns the first time a run uses one. The warning asks
  anyone it works for to confirm it in an issue (a new *Provider verified*
  template), and anyone it doesn't to send a fix; see the new
  `CONTRIBUTING.md`.
- **Claude Code tokens: Claude Code works over SSH with no password.**
  `/login`, then Claude Pro/Max, then *Claude Code token*: CodeSmith runs
  `claude setup-token`, saves the token it prints (owner-only, never shown)
  and hands it to Claude Code, so it no longer needs its keychain login,
  which an SSH session can't open. The token lasts a year and can only
  send requests; CodeSmith warns before it expires, and Sign out removes
  it. `codesmith auth login claude-agent --token` does the same from the
  command line. Without a token, Claude Code's "Not logged in" over SSH now
  says the keychain is locked and points to the token.
- **Agents can't read the keychain or Claude Code's login unasked.** Shell
  commands that print keychain secrets (`security find-generic-password`
  and the like) and reads of `~/.claude/.credentials.json` now ask, like
  other secret files, and "always" doesn't lift it.
- **`/effort` picks the reasoning effort.** It lists the current model's
  effort levels with the provider's default first, and `/effort high` sets
  one directly. It is offered only for models that have levels, and the
  levels come from the provider's API where it lists them: Anthropic's
  `capabilities.effort` and OpenRouter's `reasoning.supported_efforts`
  replace the catalog's guesses, so a model gets exactly the levels it
  accepts. A model the API says doesn't reason (Anthropic, OpenRouter,
  Gemini) offers none.
- **Installs end with a forge banner.** `install.sh`, Homebrew (as the
  formula's caveats) and `codesmith upgrade` finish with the same
  "CodeSmith forged successfully" box: CODE in fire colours, SMITH in
  mithril. Any failure of `install.sh` or `codesmith upgrade` ends with
  "CodeSmith forge failed" instead, in cooled embers and ash, after the
  error. Both are plain under `NO_COLOR` or off a terminal, and `install.sh`
  waits for Enter only when run from a terminal (not under `CI` or
  `CODESMITH_NO_PROMPT`); an interrupt shows no banner.

## 0.3.0 — 2026-11-22

- **`/provider` switches provider; `/model` picks within it.** The
  provider picker lists every provider as `ready`, `local` or `sign in`;
  choosing a ready one switches to the model you used there last, else its
  newest, and choosing one that needs a key opens the sign-in picker on
  it. The model picker now lists only the current provider's models,
  newest first, with a row to switch provider.
- **Model lists come from each provider's API.** Anthropic, OpenAI,
  Gemini, OpenRouter, Groq, DeepSeek, Mistral, xAI, Together, Fireworks
  and Cerebras are asked for the models your key can use when a picker
  opens and the kept list is over a day old (never while idle), so new
  models appear without a CodeSmith update and can be run. Claude Code's
  list refreshes the same way. Lists are kept per key fingerprint, never
  the key; a failed request keeps the previous list.

## 0.2.0 — 2026-11-22

- **The busy indicator is a forge.** While idle, the input box title shows
  a cold steel hammer. When a turn starts, the hammer heats over 1.5 s
  through dark blue and purple to crimson, orange and white, then becomes
  an ember that flares and cools (`· • ✦ ✶ ✷ ✸`) along steel's heat
  colours, while a hot band runs along a rotating smithing verb
  (Forging, Tempering, Quenching, …). Light themes use a darker ramp;
  `NO_COLOR` keeps the motion without the colour. A busy tab shows `✶`.
- **Model specs are forgiving, and checked before anything is sent.**
  Spaces around the provider, model and variant are dropped
  (`anthropic/ opus` is `anthropic/opus`), providers and models are found
  ignoring case and `-`/`.`/`_` differences, and a partial name means the
  newest model containing it (`opus` is the newest `claude-*opus*`; a name
  alone is looked for among every runnable model). A spec naming no known
  model, or one that matches several equally new ones, is refused with the
  closest matches instead of being sent; providers without a model list
  and servers on this machine still take any model.
- **A signed-in Claude Code counts as available**, so a fresh machine
  defaults to its newest model rather than a local server that may not be
  running.
- **Signing in selects the provider.** After `/login` or
  `codesmith auth login`, when no model was chosen (by `-m`, `/model`, the
  agent or codesmith.json), the session switches to the provider's newest
  model and it is saved as `model` in the global codesmith.json (comments
  kept). A model a login chose may be changed by a later login; one you
  set is never overridden.
- **Claude without an Anthropic key runs through Claude Code.**
  `anthropic/<model>` with no Anthropic key while Claude Code is signed in
  runs the same model as `claude-agent/<model>`, or, without one exact
  equivalent, is refused with the one-line fix.
- **Provider errors lead with the fix.** A missing or rejected key names
  the login command (and, for Anthropic with Claude Code signed in, the
  `claude-agent/…` model to switch to); a local server that refuses the
  connection is named with its URL. The provider's own error follows.

## 0.1.0 — 2026-11-21

First public release.

- **Claude Agent processes are capped, and can start ahead of a turn.**
  The global `claude_agent` setting (`max_processes`, `prewarm`, `spare`;
  ignored in project config) bounds every `claude` CodeSmith runs, 4 by
  default where it was 32: at the cap a spare, then the least recently
  used idle session's process stops (it resumes next time); a running or
  parked turn is never stopped, and a request over the cap waits, failing
  after two minutes. `prewarm` (off by default) starts a session's own
  process as its turn begins; `spare` (0 by default) keeps never-used
  processes, each started like the session that made room for it, for new
  sessions launched the same way. A process still serves one session for
  good once it carried a turn, and each session keeps its own Claude
  session, history control, model and effort. A process's slot is now
  given back only once it has exited. See
  [Claude Code processes](docs/configuration.md#claude-code-processes-claude_agent).
- **One place to sign in:** `/login` in the UI, and `codesmith auth login`
  with no provider in a terminal, list every provider with where its login
  stands and run the right login for it: the browser OAuth login (with a
  paste box for the URL the browser ends up on, for SSH or another
  machine), a device code, a masked API key (offering the provider's key
  page where it is well known), an AWS profile, a Vertex project, the
  Azure CLI, or Claude Pro/Max through the existing Claude Code login
  check, plus signing out of a saved login. A login with no client id
  configured says where to register an OAuth app and its redirect URL,
  then asks for the client id; none is built in. Keys and pasted URLs are
  never drawn or sent to the model. Without a terminal, `auth login`
  prints the providers and how to sign in to each, and fails without
  asking. See [signing in](docs/getting-started.md#signing-in).
- **A key read without echo is no longer echoed when typed the moment the
  prompt appears:** `auth login` turns echo off before showing the prompt.
- **A trailing dot in a URL host no longer dodges a deny.** `https://host./` resolves to the same server as `https://host/` but parsed as a distinct host, so a `webfetch`/`fetch`/OpenAPI deny on the host could be bypassed; the dot is now stripped before allow/deny matching.
- **Browser attachments** (OpenCode's browser plugin): a browser attached
  to a session grants it `browser *` and the `browser` skill while the
  attachment lasts. Replacing, dropping, idling out (30 minutes) or
  disposing it revokes them, and a replaced attachment's revoke never
  takes its replacement's. The rules never lift a configured, built-in or
  policy deny or a secret guard, and reach no other session. No browser
  driver is built in; a custom build plugs one in. See
  [permissions](docs/permissions.md#browser-attachments).
- **A browser opens a workspace file only after the read tool's checks:**
  `open_file` resolves the path as `read` does and asks `read` under its
  project-relative, as-named and real names, so `secrets/./key` or
  `secrets//key` meet a `secrets/*` deny, a symlink out of the workspace
  is refused, names with `%`, `#` or `?` are refused, and the browser is
  handed the percent-encoded file:// URL of the real path.
- **A file:// URL a browser opens is checked as a file read:** `open`
  turns it into a path and checks it as `read` does, so a URL to `~/.ssh`
  asks for the outside folder and meets the secret guard, a `.env` asks,
  and `file:///w/../../etc/passwd` is checked as `/etc/passwd`, where it
  used to need only `browser`, which an attachment grants. `open` now
  takes the project root.
- **`browser` rules see a URL as it would be requested:** `open` parses
  an http(s) URL as webfetch does (scheme and host lowercased, default
  port dropped, `.` segments resolved) and drops trailing dots from the
  host, so `HTTPS://EVIL.test.:443/x` meets a `browser
  https://evil.test/*` deny, and its written and percent-decoded forms
  must pass the denies too. A URL with credentials is refused, as are
  schemes other than http, https and file. The browser is handed the URL
  the rules saw.
- **Documented: a browser attachment answers a `browser` ask** as an
  "always" approval would, for the attached session only; write `deny`
  to forbid a URL even with a browser attached.
- **A grant source can grant only `browser` and `skill`:** the gate keeps
  a granted rule only when its action is one of those, named literally,
  so a source that hands it `* * allow` or `webfetch * allow` grants
  nothing.
- **GitLab Duo is not supported, by decision.** It is a GitLab-subscription
  backend reached through GitLab's unpublished Duo workflow and
  agentic-chat SDK protocols; porting it would mean reimplementing a
  proprietary protocol with no spec, for a narrow audience. Open an issue
  to request it.
- **`codesmith upgrade` never downgrades unasked:** with no version named,
  it refuses when the latest release is older than the running copy, and
  the update notice stays quiet. Name the version to roll back.
- **Bidi and zero-width characters are stripped** from swap progress
  lines, swap errors and exported Markdown transcripts, along with the
  other Unicode format characters, so text can't read backwards or hide
  characters.
- **MCP OAuth ignores forged callbacks:** a browser callback whose `state`
  doesn't match the login is answered 400 and the login keeps waiting,
  instead of failing, so a stray or forged request can't cancel it.
- **Swap names can't look like remote paths:** a model name with both `@`
  and `:`, a `:` followed by `/`, or a one-letter head before `:` (`x:y`)
  is refused. Tags like `qwen:7b` still work.
- **Starting a model swap from the shell asks:** every agent asks before
  its shell runs `codesmith models swap`, even with a broad `shell` allow.
  The swap docs now say plainly that this and the session check are not a
  security boundary, and show `shell` deny rules for the swap commands.
- **A swap selects only a listed model:** when a swap's `use` command
  reports a `model_id` that is neither the requested model nor one `list`
  offered, CodeSmith keeps the requested model and shows a warning.
- **Model swap output is bounded:** `swap` commands' output is read in
  chunks; a line is kept up to 2000 characters (the rest, up to its
  newline, is dropped), each stream up to 8 MiB, and a `list` that prints
  more than 1 MiB is refused instead of filling memory. A JSON listing on
  one long line now parses: it is read from the whole output, not from a
  cut line.
- **`CODESMITH_DISABLE_PROJECT_CONFIG` covers nested instructions:** with
  project config off, reading a file no longer brings in the `AGENTS.md`
  or `CLAUDE.md` files of the folders around it.
- **Release signing checks the draft against the build:** `release.sh`
  writes `BUILT-SHA256SUMS`, a manifest of the tarballs it built (and of
  each macOS tarball's files), uploads it with the draft and prints its
  SHA-256. `sign-macos.sh` and `sign-release.sh` take that hash
  (`CODESMITH_BUILT_SUMS_SHA256`) and refuse a draft whose tarballs don't
  match the manifest. `sign-macos.sh` extracts only the binary, and refuses
  tarballs with links or members outside their folder; `sign-release.sh`
  also requires the macOS binaries' `TeamIdentifier` to be
  `CODESMITH_TEAM_ID`. See [RELEASING.md](RELEASING.md).
- **Secret files ask, for every agent:** reading `.env` files,
  `.git-credentials`, `~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.minisign`,
  `~/.netrc`, the GitHub CLI's `hosts.yml`, Docker and Kubernetes
  credentials, `~/.npmrc`, `~/.pypirc`, and CodeSmith's own `auth.json`,
  `mcp-auth.json` and global config file now asks, under `plan` too (which
  still reads other outside files without asking, as in OpenCode). A
  blanket allow, a saved approval or "always" no longer lifts these asks;
  only a configured allow naming the path does. `grep`, `glob`, folder
  listings, Code Mode's built-ins and shell commands that name such a file
  (`cat ~/.ssh/id_ed25519`) ask too. See
  [Permissions](docs/permissions.md#secret-files).
- **`/automation [request]`**, as in OpenCode: hands the request to the
  model with how to manage automations through the `automation` tool. It
  is only a prompt, so creating or changing one still asks (or follows the
  rules) as the tool does.
- **The tools an automation's program calls** are read from it when it is
  created, as in OpenCode: `automation add --code-file` lists them and
  refuses a program whose calls can't be read (a computed `tools[name]`,
  an alias of `tools`), that calls an unknown tool, `shell` or
  `automation`, or whose tools (or running it at all) would be denied or
  ask in an unattended run. Its runs are offered only those tools, checked
  again before each run.
- **Fixed:** an event watch whose run failed was paused twice, by the run
  and again by the watch once its stream closed, so resuming it in between
  could be undone. It is paused once, after the watch has stopped.
- **Automation expiry:** `codesmith automation add --expires "in 8 hours"`
  (and the tool's `expires`) stops an automation at a time, as in OpenCode.
  No slot after it runs, including one that only comes up after downtime,
  a restart or a backoff; resuming an expired one finishes it; an event
  watch ends at its expiry. `automation list` shows it.
- **Automation backoff:** a prompt whose handoff fails is retried five
  minutes later, as in OpenCode, rather than a minute later (a program's
  still waits a minute). A run handed off a minute or more after its slot,
  such as that retry, is logged as `late`.
- **Commands no longer see your credentials:** shell tool commands (local
  and in the shell daemon), background jobs, `!cmd`, command-template
  interpolation, MCP stdio servers, language servers, formatters and the
  worktree start command lose provider keys, configured key variables,
  `{env:}` credentials and anything named like a key, token, secret or
  password. Pass one through on purpose with `shell.env.pass` in the
  global config file; a project config cannot. OpenCode passes the whole
  environment.
- **Hardened host git:** every git command CodeSmith runs for itself goes
  through one builder: no hooks, fsmonitor, pager, external diff or
  textconv, and a repository's own program-running settings (filters,
  credential helpers, `core.sshCommand`, ...) are replaced by yours or
  turned off. Inherited `GIT_DIR`, `GIT_INDEX_FILE` and the other
  repository variables are cleared. A test fails on any new raw
  `git` call.
- **Project config trust:** a project's `codesmith.json[c]` or
  `.codesmith/codesmith.json[c]` that uses `{env:}` or `{file:}`, sets a
  provider URL, header, credential or host setting, an MCP server's URL,
  headers or command, an OpenAPI API, a web search or catalog URL, a
  program (`shell` path, `worktree.start`, a language server's or
  formatter's `command`), or reads files outside the project is asked
  about once per project, at a terminal. The answer is kept per project
  with what it covered (owner-only `trust.json` beside the session
  database) and asked again only when the config asks for more. Until a
  project is trusted (and always without a terminal, in `acp`, `serve`
  and automations) its `{env:}` and `{file:}` are empty and the rest is
  ignored in favour of the global config, with a one-line notice. A project
  that only picks models, agents or rules is never asked. `codesmith trust`
  trusts, distrusts, shows, lists and revokes. OpenCode trusts project
  config as written.
- **MCP Code Mode defaults for known servers:** without `codemode` set,
  Executor's tools are offered directly (it is a Code Mode server itself),
  and PostHog is asked for its plain tools (`x-posthog-mcp-mode: tools`,
  unless the URL or a header picks a mode), as OpenCode does.
- **`list_mcp_events` tool:** while a connected server offers MCP Events,
  the model can list the events one server pushes, to use as an
  automation's trigger. It asks `list_mcp_events` for the server, is denied
  wherever `watch_mcp_event` is denied on it, and is not offered where
  watching events is denied everywhere (unattended runs).
- **MCP events over HTTP:** an `events/stream` request (and the other
  events requests) to a Streamable HTTP server names its event in an
  `Mcp-Name` header, base64-encoded when it is not plain ASCII.
- **MCP resource blobs:** binary content in MCP tool results and resource
  reads that is not an image or PDF is no longer only noted: text blobs are
  decoded, and other blobs (and audio) are saved to an owner-only file in
  the session's tool-output folder, under a name CodeSmith picks, with the
  result naming the file.
- **MCP session recovery:** a remote server that forgot its session (it
  answers 404 to a request carrying the `Mcp-Session-Id`) is initialized
  again and the tool call or resource read is sent once more.
- **MCP output schemas:** a tool's `outputSchema` is kept (across paginated
  tool lists) and shown as its result type in the Code Mode catalog, and a
  program calling it gets the call's `structuredContent` as its value.
- **MCP OAuth login options:** `codesmith mcp auth` takes a redirect URL
  pasted into the terminal (the browser on another machine); one that is not
  the login's redirect address or carries another state is refused and the
  login keeps waiting. New `oauth` settings: `redirectUri` (a fixed redirect,
  registered dynamically), `authServerMetadataUrl` (metadata instead of
  discovery, also used to refresh) and `clientMetadataUrl` (a client ID
  metadata document you host, used with servers that accept them from public
  clients). The login asks for `offline_access` where offered, checks the
  redirect's `iss` against the issuer (RFC 9207), registers and redeems the
  `localhost` spelling of the loopback redirect, and its browser page reports
  a token exchange the server refused. A connection whose saved token is
  refused refreshes it once and retries; a `403` asking for more scope shows
  the server as needing a login, and the next login asks for that scope.
  OAuth requests go only to `https` (or loopback `http`) URLs, follow no
  redirects, read at most 1 MiB, and refuse metadata naming another issuer;
  server-sent error text is shown without control characters.
- **Automation runs survive restarts:** a run is saved as it goes (claimed,
  a Code Mode program's result, the prompt handed to its session, then the
  outcome), and the process holding the scheduler lease next picks up one
  that was left in the middle. A program is never run twice: one that was
  interrupted fails and counts as a strike, and a saved result is handed
  off. A prompt that was handed off but not answered is continued once.
  Resumed turns are set up like first attempts: unattended, every question
  refused, held to the directory's rules and the creating session's
  recorded rules. Retries reuse the run's session and prompt, which now
  have fixed ids.
- **Automation failures:** three failed Code Mode runs in a row pause the
  automation, with the reason, and a handoff that can't be written is
  retried a minute later (three failures pause it). An invalid target or a
  policy that refuses the run pauses it at once, with nothing committed. A
  program's `send.to.subagent` is checked against the creating session's
  policy as OpenCode does: unknown, primary-only and hidden agents, the
  subagent depth limit, `subagent` rules that deny or would ask, and agents
  an automation created there couldn't run as are refused. A run's detail,
  error and pause reason are kept up to 32 KiB.
- **At-least-once MCP events:** an event watch's cursor now moves when the
  run's prompt is handed off, not when the run starts, as in OpenCode. An
  event whose handoff is refused, or whose process stops first, is replayed;
  replays are skipped by event id. Pausing a watch in the middle of a run
  now lets that run finish.
- `session::Options` takes an optional fixed `id`; a stored session with it
  is adopted.

- **Export dialog:** `/export` (`session.export`, `<leader>x`, which did
  nothing before) exports the session as OpenCode's dialog does: a Markdown
  transcript (thinking and tools optional) or the JSON, raw or sanitized,
  copied through the terminal or saved to a file you name. A saved file is
  created 0600 and never replaces one without a `y`.
  `codesmith session export --sanitize` writes the sanitized JSON (every
  text, tool input and output, path and title replaced with a marker; it
  still imports). Every export, raw ones included, has the credentials
  CodeSmith holds replaced with `[redacted:credential]`.
- **ChatGPT and OpenAI requests:** the `openai` provider (a key or a
  ChatGPT sign-in) is sent no output limit on session steps and compaction
  summaries, as OpenCode sends none; the ChatGPT backend rejected one. A
  ChatGPT sign-in turns `effortUpdates` off, so a mid-session effort switch
  sends the new effort for the whole request instead of in-place updates
  its backend does not take. WebSocket selection stays an explicit
  `transport` policy (the built-in providers' defaults), with tests pinning
  it. No client id is built in: it stays yours or issued by the
  registration opt-in.
- **OpenAI verbosity defaults:** known OpenAI Responses models (GPT-5,
  5.1 to 5.6, mini, nano and GPT-6, on OpenAI, Azure, Bedrock Mantle and
  Cloudflare's OpenAI passthrough) are sent `text.verbosity: "low"` unless a
  `textVerbosity` is configured (`null` sends none), as OpenCode's
  verbosity plugin does.
- **Session diff ranges:** `codesmith session diff --from N [--to M]` shows
  what the turns of prompts `N` through `M` changed (start snapshot of the
  first against the last recorded end), as OpenCode's session diff does by
  busy period. `codesmith_core::session::diff` has the range for other
  callers; a turn still running can be compared against the working copy.
- **Code Mode rejection warnings:** a promise a Code Mode program rejects
  and never awaits or handles is reported in the result under `Warnings:`
  (`Unhandled rejection from an un-awaited promise: Error: boom`), as
  OpenCode reports it, instead of being dropped. The program still
  succeeds; at most ten warnings are listed, each bounded.
- **Default model fallback:** with no model chosen (no `-m`, agent model or
  `"model"`), a session runs the newest available chat model that takes and
  makes text, as OpenCode does, instead of refusing to start: the newest by
  catalog release date among configured providers, providers with a key and
  local servers. A configured `model` is still used as given.
- **`disabled_providers`:** OpenCode's config key. A disabled provider's
  models are not listed or picked, a model naming one is refused, and a
  default `model` on one is passed over for the newest available model.
  Every config file's list counts.
- **Plugin tool renaming:** a plugin's `tool_before` hook can send a call
  to another tool by setting `call.name`, as OpenCode's can. The call runs
  as the new tool, its input checked against that tool's schema and through
  that tool's own permission checks; a name that is not offered that step
  (denied outright, removed by a `context` hook, unknown) runs nothing and
  the model is told `Tool is not available for this request: NAME`. Inside a
  Code Mode program the new tool must be one of the program's own built-ins
  or MCP tools. MCP tools called from a Code Mode program now get the
  per-call hooks too, as built-ins there already did.
- **Signed releases:** the CodeSmith minisign release key
  (`RWTFKe6qhvSs57s1pw5x6aJRK0jdZr42tg1NgNp3a9rAJ3HersFsRoMV`) is pinned in
  `codesmith upgrade` and `install.sh`, so from this release on an upgrade
  refuses a release whose `SHA256SUMS.minisig` is missing or doesn't
  verify. Builds from before this upgrade into it on checksums once.
  Signing is two steps on two Macs: `scripts/sign-macos.sh` signs and
  notarizes the macOS binaries and no longer runs minisign, then
  `scripts/sign-release.sh TAG` checks the draft's final `SHA256SUMS`
  against its tarballs, signs it and uploads the signature (RELEASING.md).
- **Shell commands without a terminal:** commands the `shell` tool and
  `!command` run start a session of their own (as OpenCode's do), with no
  controlling terminal, so a prompt that opens `/dev/tty` (git or ssh
  asking for a password, `sudo`, `read < /dev/tty`) fails at once instead
  of stopping the command as a background job of the UI's terminal or
  drawing over the UI. Stopping a command still stops everything it
  started. Unless already set, `GIT_TERMINAL_PROMPT=0`,
  `SSH_ASKPASS_REQUIRE=never`, `GCM_INTERACTIVE=never` and
  `DEBIAN_FRONTEND=noninteractive` are set for those commands.
- **ChatGPT agent registration opt-in:** `codesmith auth login openai
  --oauth --register`, or `settings.register: true` on the `openai`
  provider, signs in with OpenAI's agent registration as OpenCode does
  (`dynamic_agent_client`, agent name CodeSmith), so OpenAI issues you a
  client of your own. The issued client is saved with the login and used
  to refresh it. OpenAI may reject the registration; the sign-in says so,
  and a refused one says what to use instead. Nothing is registered
  without the opt-in: `dynamic_agent_client` given as a client id (flag,
  `settings.clientId` or `CODESMITH_CHATGPT_CLIENT_ID`) no longer registers
  and is refused, naming the two opt-ins.
- **Plan agent outside the project:** the `plan` agent reaches folders
  outside the project (reads, searches, listings) without an
  `external_directory` prompt, as OpenCode's plan agent does. It still
  writes only plan files in the Plan directory. A configured
  `external_directory` deny or ask, and policies, still win.
- **Model swap:** a provider can have a `swap` setting: a `list` and a `use` command that
  list the models its server can load and load one, for servers that hold
  one model at a time (such as a two-Mac oMLX cluster run by tblink). The
  model picker lists those models and loads one when chosen, with a
  progress view, selecting it once it is loaded; `codesmith models
  PROVIDER` lists them and `codesmith models swap PROVIDER MODEL` loads one
  from a terminal. The commands run without a shell, take only a name the
  server listed, are read only from the global config file, and only a
  person can start a swap: it is not a tool, and `run`, automations,
  `serve`, ACP and CodeSmith's own shells cannot.
- Git's and ssh's passphrase and password prompts stay unrelayed, unlike
  OpenCode's askpass helper: the answer could reach the model, which runs
  the commands that ask. The troubleshooting guide says how to avoid the
  prompts (`ssh-agent`, a git credential helper).
- The transcript's activity summary counts the tool calls a Code Mode
  `execute` program finished (`+ 2 reads, 1 tool`) instead of the
  `execute` call itself, as OpenCode does, and shows the instruction files
  a read brought in: adjacent loads are one `◈ Instructions: 2 files` row
  (counted as `2 instructions` at the `low` verbosity), live and in a
  continued session.
- Code Mode's `console` shows values as OpenCode's Code Mode does instead
  of as JSON: getters, `toJSON` and proxy traps are no longer run to log a
  value (an accessor shows as `[Getter]`), a `Map`, `Set` or error shows its
  contents (`Map(1) [["a",1]]`, `Error: boom`), class instances carry
  their class name, and cycles and deep nesting are marked. `console.table`,
  `console.dir` and `console.debug` are added, and `warn`, `error` and
  `debug` lines start with `[warn]`, `[error]` and `[debug]`. A logged
  line is cut at 100,000 characters.
- The check that keeps a public host from redirecting `webfetch`, Code
  Mode `fetch`, OpenAPI calls and image input downloads to a local or
  private address now covers the connection itself: the target's name was
  looked up for the check and again to connect, so a name that answered
  with a public address and then a private one (DNS rebinding) got
  through. A redirect hop from a public host now resolves the name once,
  refuses it unless every address is public, and connects to those.
- jdtls's workspace data moved from a fixed folder in the shared temporary
  directory to `~/.cache/codesmith/jdtls/`, created owner-only (a symlink
  or another user's folder there is refused), and the external editor's
  prompt file is in a new owner-only folder with a random name: another
  local user could create or link the old paths first.
- A Code Mode automation's MCP tool calls are held to the creating
  session's own permission rules, as its prompt runs are: a deny set in
  that session was not applied to the program's calls.
- An automation keeps the creating session's own permission rules with it,
  recorded when it is created (and, for one created earlier, at its next
  run while that session exists), and every run is held to them. Once that
  session is deleted, runs go on in a session of their own with those
  rules, rather than unparented without them. Only an automation whose
  rules were never recorded and whose creator is gone is refused, with an
  error saying so, and paused.
- **Signed releases:** each release's `SHA256SUMS` is signed with minisign
  on the signing Mac (`SHA256SUMS.minisig`, made by the new
  `scripts/sign-release.sh`, which `scripts/sign-macos.sh` runs).
  `codesmith upgrade` verifies the signature, and its trusted comment naming
  the version asked for, against the public keys compiled in from
  `release_key.pub`, before it uses any checksum; a missing or bad signature,
  or one for another version, refuses the upgrade, with no override.
  `install.sh` checks the same signature when `minisign` is installed.
  Until the first release key is generated, the key file is a placeholder
  and upgrades check `SHA256SUMS` only, with a warning that releases aren't
  signed yet; `scripts/release.sh --draft-upload` refuses to upload a
  release then. Upgrades trusted `SHA256SUMS` from the same release, so
  anyone able to replace a release's files could ship a bad binary with a
  matching checksum.
- A project root of `/` or the home folder no longer puts every path inside
  the project: the working directory is the boundary then (OpenCode does
  this for `/`), and a session working in `/` or `~` itself has none, so
  reading `~/.ssh` there asks for `external_directory` first.
- **Context-tier pricing:** a step whose prompt passes one of the catalog's
  context tiers (such as over 200k tokens) is priced at that tier, as
  OpenCode prices it, for the session cost and `codesmith stats`. Every step
  was priced at the default price, and a model with only tiered prices at
  none.
- **Tool input validation:** a call's input is checked against the tool's
  JSON Schema after repair, as OpenCode checks it. Input that does not fit
  never reaches the tool: the call fails with the issues (up to five) and
  the arguments, for the model to call again. Built-in, MCP and plugin
  tools, and calls from Code Mode programs. Each schema is compiled once.
- An interrupted turn (**Esc**) keeps the text and reasoning the model had
  streamed, as a failed stream does: they are saved at once and replayed in
  the next turn, without the step's unfinished calls or provider state.
  They were lost.
- Plugins' `tool_before` and `tool_after` hooks run for each `fetch` (as
  `webfetch`) and OpenAPI call (as `openapi`) inside `execute`, as they do
  for built-ins: a veto refuses the call and `tool_after` can redact it.
- With `builtin_skills` on, `gh issue create` and `gh issue comment` always
  ask, through built-in rules a configured allow cannot lift, so the
  `report` skill's confirmation no longer rests on the model.
- Code Mode `fetch` and OpenAPI calls ask the permission again when a
  redirect leaves the origin (a 307 or 308 keeps the method and body), and
  `webfetch`, `fetch`, OpenAPI and image input downloads refuse a redirect
  from a public host to a local or private address.
- URL permission rules (`webfetch`, Code Mode `fetch`, `openapi`, image
  and video input URLs) match the URL as it is requested, not as written:
  `HTTPS://Internal.Corp:443/x`, a tab in the host or a `%XX` escape no
  longer gets past a deny rule or policy. Write URL rules with a lowercase
  host and no default port.
- A URL with `*` or `?` in its host is refused, and "always" never saves a
  `webfetch` or `openapi` rule with a wildcard in its origin: approving
  `https://*github.com/x` saved a rule that allowed almost every URL.
- `scripts/ci-linux.sh` runs local CI (fmt, clippy, tests, shellcheck) in a
  Linux container, arm64 or `--amd64`; the pre-push hook adds it with
  `CODESMITH_CI_LINUX=1`.
- **Shell permission fixes:** arithmetic the scan did not see is flagged
  as dynamic now: Zsh evaluates the operands of `shift`, `exit`, `return`,
  `break`, `continue`, `repeat` and the numeric conversions of `printf`
  and `print -f` (however the options are written: `print -rf %d`,
  `print -f%d`) as arithmetic, and Bash and Zsh a value assigned to `RANDOM`, `OPTIND` (and
  Zsh's `SECONDS`, `LINES`...), where an array subscript runs its command
  substitutions, so `shift 'a[$(rm -rf x)]'` ran `rm` but was checked as
  `shift`. A declaration (`export NULLCMD=rm`, `typeset ...`) is checked as
  a plain assignment is.
- **Shell permission fixes:** Bash 5.3's `${ cmd; }` and `${| cmd; }`
  command substitutions were read as parameter expansions, so the command
  inside was never checked (`echo "${ rm -rf x; }"` passed as `echo`); they
  are now refused as unanalyzable. An ANSI-C NUL (`$'curl\0z'`, which Bash
  runs as `curl`) and `\cX` escapes are refused too. A group's descriptor
  duplication (`(make) 2>&1`) no longer asks about `2>&1`, and
  `> # comment` is refused as the shell refuses it.
- Compaction checks the summary template by its heading lines: a reply
  that only mentions `## Objective` is not a summary, and a second reply
  without the template fails the compaction instead of replacing the
  history. The skill list leaves out the skills the agent's rules deny.
- **Permission fix:** a path rule written from the home folder
  (`"read": "~/.ssh/*"`) never matched, since paths are checked as
  absolute paths, so such a deny did nothing; it matches now.
- A tool path of a bare `~` is the home folder (it was a file named `~`
  in the working folder).
- A title written over OpenAI Responses leaves out the model's
  commentary, keeping only its final answer.
- A configured skill folder `~/x` is looked for in the home folder, not
  under the project.
- A prompt of attachments alone no longer carries an empty text part
  (sent to the Responses API as an empty `input_text`).
- Undo survives a snapshot capture that was killed: a stale `index.lock`
  or a corrupt index no longer breaks every later capture and undo, and a
  restore that cannot remove one file still restores the others.
- A turn's request fits its output limit to the room the prompt leaves in
  the context window (less 1%), and a configured output limit is capped at
  256k like a catalog one.
- An agent whose `system` prompt is empty gets the default prompt rather
  than none; a session started in `dir/` lists with `dir`; an unreachable
  provider host is named in the error ("Can't reach host. Check the network
  connection.").
- Mini mode moved out of the main branch to `feature/slim-mode` (#1).
- `codesmith upgrade` (also `codesmith update`): upgrades a copy installed
  from a release tarball to the latest or a given release, checking the
  tarball against `SHA256SUMS` and the new binary's `--version` before it
  renames it over the old one. Homebrew, `cargo install`, source-checkout
  and system-package copies are never replaced; it names the package
  manager's command instead. `--check` only reports.
- An update check, off by default (OpenCode's is on): `"update": "notify"`
  in the global config checks at most once a day with one plain GET and
  prints a line after the UI exits.
- `scripts/release.sh` builds, smoke-tests and packages all four release
  targets on one Apple Silicon Mac (static musl Linux builds through
  cargo-zigbuild), and with `--draft-upload` creates the draft release.
- **OpenAPI tools in Code Mode:** OpenAPI 3.x specs named in config
  (`openapi.<name>`) become `tools.<name>.<operation>(input)` inside
  `execute`. Each call asks the `openapi` permission ("always" covers the
  method on that origin); credentials come from config or `{env:}` and go
  only to `base_url`'s origin, and are dropped once a redirect leaves it.
- **`fetch` in Code Mode:** programs have OpenCode's `fetch` global, with
  the webfetch tool's checks (permission, redirect deny checks, no
  credentials, a 5 MiB cap). Under `full_codemode`, which hides `webfetch`,
  programs could not fetch at all before; a model offered no `execute`
  now keeps `webfetch`.
- **Client-attached MCP servers:** a client embedding the core can attach
  an MCP server it hosts over its own connection (`Mcp::attach`), scoped
  to the attachment it holds. Attaching under a name already attached
  stacks, and the connection below takes over when the top one closes.
  Attached tools go through the same permission rules, plugin hooks and
  Code Mode as a configured server's, and each call carries its session's
  ID. Configured servers can be added, removed and reconnected at runtime
  (`Mcp::add`, `Mcp::remove`, `Mcp::restart`).
- The TUI MCP dialog connects a server as soon as you sign in to it,
  without a restart.
- **Freeform tools:** for models that accept them (`capabilities.freeform`),
  `execute` takes its program and `patch` its patch as raw text, sent as
  custom tools on OpenAI Responses and Chat Completions (with OpenCode's
  patch grammar for `patch`). Calls and history keep the same input object,
  and past calls replay the way each tool is declared now. Inside Code Mode
  a freeform tool takes its string directly.
- ACP: an editor-supplied HTTP MCP server no longer uses CodeSmith's saved
  MCP OAuth logins. The headers the editor sends are its credentials, as
  in OpenCode.
- The open menu (`/open`, **ctrl+x o**) opens recent sessions and
  projects from any folder and a project's worktrees, where new ones can be
  made; `/worktrees` opens, makes and removes worktrees and moves the
  session to one. A session or folder elsewhere restarts the UI there;
  `tui.session.new_location` chooses where `/new` goes back to.
- Typing `@` offers the skills and subagents before the files, as
  OpenCode does.
- Text in the prompt can be selected from the keyboard (shift and a
  movement key) and copied with ctrl+c through the terminal (`OSC 52`);
  typing replaces it. Copies drop NUL characters. The mouse stays the
  terminal's: the UI never captures it.
- **Plan mode plugin:** the `plan` agent writes plan files in a Plan
  directory (`~/.local/share/codesmith/plan`) and nowhere else, and a
  blocked write names that directory. Plan mode is announced by enter and
  leave reminders saved in the conversation, reconciled with the history
  before each request, instead of in the system prompt. A new built-in
  `plan` plugin; `"plugins": {"plan": false}` turns it off.
- **The `codesmith` tool:** the model can search the chat, image and video
  models it can use (grouped by provider, own provider first, newest of
  each family, in pages) and list, create and remove the project's git
  worktrees. Creating or removing a worktree asks the same `edit` approval
  writing there does. It never changes configuration; `"plugins":
  {"codesmith": false}` turns it off.
- **GitHub Copilot Auto:** a session on `github-copilot/auto` asks
  Copilot's Auto router which model serves it and keeps the pick (and its
  session token, sent only with that model's requests) until the token
  nears expiry, the session is compacted, or the account changes; the
  account's chat fallback serves while the router fails.
- **Provider credentials:** several saved credentials per provider, one
  active (the others kept in `auth.json` beside it), and OAuth logins
  refreshed once per expiry for every request that needs them, keeping a
  login another process refreshed meanwhile.
- **xAI SuperGrok login:** `codesmith auth login xai --oauth` signs in
  through xAI's device flow with an OAuth client you register (CodeSmith
  ships none); the login is refreshed with that client.
- **Sign in with ChatGPT:** `codesmith auth login openai --oauth` lets a
  ChatGPT subscription pay for OpenAI requests (OpenAI token sharing),
  with an OAuth client of your own or one registered for you through
  OpenAI's agent registration; CodeSmith ships none. The ID token is
  verified; requests go over HTTP to ChatGPT's models only, with plan
  context caps, summary compaction, and no retries for usage limits.
- `codesmith stats`: the calendar shades each day by how its count ranks
  among the range's distinct counts, as OpenCode does, rather than by its
  share of the busiest day, and shows at most the latest 53 weeks.
- Long paths in the open menu, the worktrees dialog and the diff viewer are
  cut as OpenCode cuts them (`…/src/ui/dialog-se….tsx`), keeping the root,
  the nearest folders and the extension; long `@` and directory
  completions keep both ends.
- ACP: a `session/cancel` sent while a prompt is still being set up
  cancels its turn; it was lost, and the turn ran on. A cancel that came
  just as the turn asked a permission no longer hangs, and a turn cancelled
  as it started no longer keeps the session's turn lock, which made the next
  prompt wait 30 seconds.
- The config's `model` also takes OpenCode's object form,
  `{"providerID", "model", "variant"}`, as agents' and commands' models do.

## 0.1.0

First release. CodeSmith is a Rust port of OpenCode's terminal agent; this
release covers its feature set, checked against OpenCode by ported tests and
replays of its recorded provider traffic.

- **Providers:** Anthropic, OpenAI, Gemini, Azure and other hosted
  providers, plus local servers (Ollama, LM Studio, llama.cpp, vLLM, oMLX or
  any OpenAI-compatible endpoint). Provider options such as reasoning effort
  and thinking budgets, with named variants (`provider/model#high`).
  Finish reasons are normalized across providers (a content-filter stop
  names the policy area), and usage includes reasoning tokens.
- **Hosted tools:** provider-run web search, web fetch, code execution,
  file search and image generation, turned on with the `hostedTools`
  option, stored with the session and replayed to the provider that ran
  them.
- **Responses over WebSocket:** session steps go over one socket per
  session, sending only new input after each response. On by default for
  OpenAI, xAI (on Responses) and Azure's v1 API; `settings.transport`
  chooses per provider, and failures fall back to HTTP.
- **Provider state:** Responses message and tool call item ids and phases,
  Anthropic signatures and redacted thinking, and Gemini thought signatures
  (on text too) are kept and sent back. Compatibility overrides cover
  `maxTokensField`, `streamUsage`, `requireReasoning`, `reasoningField`,
  `requireAssistantAfterTool`, `requireSignature` and
  `requireFinishReason`.
- **Stream validation:** malformed stream events from any protocol fail
  the step as invalid output. A Chat stream that ends without a finish
  reason is retried unless `requireFinishReason` is `false`, and a Gemini
  response that drops past its last checkpoint is retried whole.
- **Interfaces:** an interactive terminal UI, `codesmith run` for one-shot
  and scripted use, ACP for editors such as Zed, and a token-protected local
  HTTP server. Tool calls appear in the UI and over ACP while their
  arguments are still streaming. The UI follows a running subagent in its
  call's row and names it in its permission prompts.
- **Themes and key bindings:** OpenCode's themes (its 33 built-in ones,
  theme files in either of its formats, and `system` from the terminal's
  colors) in light or dark mode following the terminal, picked with
  `/themes`; OpenCode's keymap, its command ids, leader key and defaults,
  rebound in `tui.keybinds`.
- **Grouped transcript:** OpenCode's verbosity levels
  (`tui.session.verbosity`, `/verbosity`): at `low` each run of tool calls
  and thoughts is one summary row, at `medium` and `high` reads and
  searches are grouped; ctrl+o opens the groups.
- **Diff viewer and review panel:** `/diff` opens OpenCode's viewer,
  docked beside the session or full screen, on the branch against its
  base, its commits, the uncommitted changes or the session's last turn:
  a file tree, split or unified patches with syntax colors, hunk and file
  navigation, review marks and single-file review, all on rebindable
  `diff.*` keys.
- **Session tabs:** as in OpenCode, sessions open as tabs (`/new`, a
  session picked in `/sessions`), each running its own turn, background
  commands and wake-ups while another is shown. The strip (or, with
  `tui.tabs.layout: vertical`, a column) shows each tab's status: running,
  waiting for a permission or an answer, or unread (failed in red).
  Keys cycle, select, close, reopen and move tabs, and go to the next tab
  waiting for you; a background permission request is announced in the
  shown tab. Open tabs are kept across restarts per folder (or globally),
  and `tui.tabs` takes OpenCode's `mode`, `scope`, `layout` and
  `indicators`. Switching sessions no longer stops the old one's
  background commands; closing its tab does.
- **Terminal title, notifications and exit summary:** the window title
  follows the shown session (`tui.terminal.title`); `tui.attention` shows
  system notifications (`OSC 9`/`777`) and plays sounds when a permission,
  a question, a finished or failed turn needs you, in any tab; terminals
  that read progress reports show when a session works or waits; on exit
  the session and the command that continues it are printed. Mentions of
  other sessions (`ses_…`) in replies are shown with their titles.
- **Turn footers:** each turn ends with its agent, model, duration and
  throughput, measured as OpenCode measures them (`tui.session.tps`);
  `tui.debug.turn_tokens` adds each turn's token usage and flags likely
  cache busts.
- **Prompt history:** kept across restarts in OpenCode's
  `prompt-history.jsonl` shape (the newest 50, shared by all tabs, with
  their attachments).
- **Model favourites and recents:** the model picker lists favourites
  (ctrl+f) and recent models first; F2 steps through the recent ones, and
  each model's variant is remembered, in OpenCode's `model.json`.
- **Shell mode label and failures:** a `!command` prompt is labelled
  `SHELL`, and one that cannot run comes back in the prompt with a toast.
- **Shell mode completion:** a `!command`'s arguments complete to
  directories, as OpenCode completes locations.
- **Question forms:** questions and MCP input requests open as OpenCode's
  form: tabs per question, choices with a cursor, multi-select checkboxes,
  a "Type your own answer" row, text and number fields, links to
  acknowledge, and a review before submitting.
- **Paste chips and prompt undo:** long pastes show as `[Pasted ~N
  lines]` chips (`tui.prompt.paste`), and super+z / super+shift+z undo and
  redo edits in the prompt.
- **Subagent and shell panel:** ↓ on an empty prompt lists the session's
  subagents (nested, with a finished filter) and background commands, and
  opens a command's live output, as OpenCode's composer panel does.
- **Toasts:** copied IDs and links, and failures in other tabs, show as
  OpenCode's toasts at the top right.
- **Models by agent:** switching agents brings back the model each had in
  the session, else the agent's configured one.
- **Line ranges:** `@file#12-20` attaches those lines of the file.
- **Goal in the status line:** `◎ goal`, `◎ goal paused` or `◎ goal met`
  while the session has a `/goal`.
- **Prompt stash and file frecency:** `prompt.stash` and
  `prompt.stash.pop` put a prompt aside and bring it back; `@` lists the
  files mentioned most and lately first.
- **MCP servers dialog:** `mcp.list` lists the MCP servers and their status,
  signs in to one that needs OAuth, and drafts an investigation of one that
  failed.
- **Command palette:** ctrl+p lists the UI's commands and slash
  commands to filter and run, `Copy session ID` among them.
- **Message navigation:** OpenCode's `session.message.*` commands jump
  to the next or previous prompt or answer; alt+end to the last prompt.
- **External editor:** `<leader>e` or `/editor` edits the prompt in
  `$VISUAL` or `$EDITOR`, handing it the terminal and taking it back.
- **Tools:** read, write, edit, glob, grep, shell, web fetch, self-hosted
  web search, todos, questions, and image, PDF and video input (video only
  for models that take it).
- **Shell:** background commands that report back when they finish,
  timeouts that move a foreground command to the background, moving a
  turn's commands to the background (**Ctrl+X b**, or the server's
  `background` route), cancelling one command, a per-session environment,
  and live output and shell ids for front ends.
- **Local server:** sessions, turns as Server-Sent Events (including
  `tool_progress`, `tool_output`, subagent activity as `child_start`,
  `child_text`, `child_reasoning` and `child_end`, and generated media's
  metadata as `media`), a follow stream for turns the server
  starts itself, permissions, questions, undo and redo, and routes for
  jobs, backgrounding, cancelling and the session environment, and
  `filesystem.changed` events for the branch metadata and files a client
  watches (`/fs/watch`).
- **ACP:** modes, models and an Effort option for variants, plans, diffs
  (replayed when a session is loaded), compaction progress and summaries,
  subagent activity (OpenCode's child-session updates), linked files
  attached as `read` sees them, paged `session/list` with additional
  directories, and background commands that wake an idle session.
- **Permissions:** last-match-wins rules; each command in a shell line is
  checked separately, and paths outside the project ask.
- **Agents:** `build`, a read-only `plan`, `explore` and `general`
  subagents, and user-defined agents, in config or as Markdown agent files
  (`agents/**/*.md`, `modes/*.md`, OpenCode's older format included), with
  hidden agents, per-agent request headers and body fields (`temperature`,
  `top_p`), and OpenCode's model-lab prompts for GPT, GPT Astra, Claude,
  Kimi, Trinity and Muse models.
- **Skills and commands:** `SKILL.md` folders, skills downloaded from
  catalog URLs, and prompt templates as `/commands` (nested `commands/**`
  files, `$ARGUMENTS`/`$1` arguments, `` !`cmd` `` output, and commands that
  run in a child session); plugins can add commands that run as code.
- **Instructions that change:** instruction files, skills, MCP server
  instructions, the Code Mode catalog and the date are read again before
  each request; a change reaches the model as a short update in place,
  and the system prompt (and its cached prefix) stays the same until a
  compaction or an undo that removes an update.
- **References:** other folders and Git repositories named under
  `references`, listed to the model when they have a description; Git
  checkouts are kept under the data folder and refreshed daily with `git`.
- **Sessions:** stored locally in SQLite, with continue, per-turn undo and
  redo, export and import, automatic compaction, usage and cost statistics,
  and git worktrees.
- **Code review:** `/calibrate` and `/review`.
- **MCP:** local and remote servers, OAuth, Code Mode, resources, prompts and
  events.
- **Automations:** scheduled and MCP-event-driven runs. An automation made
  from a session runs in a new child session of it each time; `--in-session`
  (CLI) or target `session` (tool) continues the creating session instead.
- **Language servers and formatters:** OpenCode's built-in lists, off by
  default. Files changed outside the agent reach the language servers.
- **File watching:** FSEvents, inotify or ReadDirectoryChangesW, started
  only when something uses it, honouring `.gitignore` and `watcher.ignore`;
  `CODESMITH_DISABLE_FILEWATCHER` turns it off.
- **Plugins:** native Rust plugins compiled into your own build, with
  OpenCode's hooks on prompts, the model context, raw HTTP requests and
  WebSocket frames, and going idle, and a host API for sessions, their
  instruction entries, compactions, permission checks and plugin storage.
  The goal plugin is built in: `/goal <objective>` keeps a session working
  until a reviewer finds the objective met.
- **Session correlation:** model requests carry the session's correlation
  headers, and a subagent's share its parent's cache affinity and prompt
  cache key.
- **Provider library:** `codesmith-ai` also carries per-part media options,
  per-message effort changes and tool namespaces, which sessions do not use
  yet.
- **Distribution:** signed and notarized macOS binaries (Apple Silicon and
  Intel), static musl Linux binaries (x86_64 and arm64), `install.sh` and a
  Homebrew formula.
