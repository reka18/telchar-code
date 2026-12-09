# Core parity with OpenCode

Telchar's agent core (`telchar-core`: the session loop, tools, permissions, shell scanning, config, compaction, MCP, automations, skills and commands) is pinned to OpenCode's `packages/core` by porting its unit tests (MIT) as Rust tests. Existing ports are the `oc_*` tests and those that cite an OpenCode test by name: inline in the modules (`src/tool/*.rs`, `src/permission.rs`, `src/config.rs`, `src/compaction.rs`, `src/retry.rs`, `src/runner.rs`, `src/title.rs`, `src/instructions.rs`, `src/skill.rs`, `src/command.rs`, `src/media.rs`), in [`tests/runner_parity.rs`](tests/runner_parity.rs), [`tests/parity.rs`](tests/parity.rs) and [`tests/websocket_session.rs`](tests/websocket_session.rs), and, added with this inventory, in [`tests/oc_tools.rs`](tests/oc_tools.rs), [`tests/oc_runner.rs`](tests/oc_runner.rs), [`tests/oc_compaction.rs`](tests/oc_compaction.rs) and [`tests/oc_config.rs`](tests/oc_config.rs). The provider protocols have their own matrix in [`telchar-ai/PARITY.md`](../telchar-ai/PARITY.md).

Every test in `packages/core/test` was examined: 332 files, 3826 test sites, 5588 test cases. Parametrized tests count once per generated case, as in the provider matrix: a `test.each` row, or a pass of a `for` loop over a literal list, is one case. (Cases come from the literal tables; a loop over a computed list counts once.) Each case is in one bucket:

- **ported**: Telchar already behaved this way, and a Telchar test pins it.
- **ported after a fix**: Telchar was wrong in a way that matters; it was fixed and the test ported.
- **gap: missing feature**: the test needs a feature Telchar does not have (grouped in the [roadmap](#roadmap)).
- **gap: by design / not applicable**: Telchar differs on purpose (a documented deliberate difference), or the test is about OpenCode's own machinery (Effect layers, its SQLite event store, its client/server Locations, hosted services, Windows/PowerShell, npm packages).
- **gap: not yet ported**: Telchar has the behaviour (or its equivalent) but no test pins it yet; these need no new feature and are the [porting backlog](#porting-backlog).
- **gap: found bug**: porting showed Telchar wrong and it is [recorded](#found-bugs-and-differences) rather than fixed.

How the buckets were decided: a test is **ported** only when a Telchar test named for it (or citing it) checks the same behaviour; "adapted" notes say where a port asserts Telchar's wording or message model instead of OpenCode's. **Not yet ported** is a judgement that Telchar has the behaviour, made by reading its code, not by running the test, so porting a backlog test can still turn up a bug (as the ports in this change did). Where one table mixes PowerShell and POSIX rows, the rows were counted from the table and split between the two buckets.

## Summary

| Area | Tests examined | Ported | Ported after a fix | Gap: missing feature | Gap: by design / n.a. | Gap: not yet ported | Gap: found bug |
|---|---:|---:|---:|---:|---:|---:|---:|
| Session runner | 393 | 160 | 22 | 0 | 211 | 0 | 0 |
| Subagents | 46 | 11 | 0 | 0 | 35 | 0 | 0 |
| Compaction | 51 | 43 | 0 | 0 | 8 | 0 | 0 |
| Titles | 26 | 9 | 2 | 0 | 15 | 0 | 0 |
| Model requests and transport | 68 | 28 | 0 | 0 | 40 | 0 | 0 |
| Snapshots and undo | 15 | 7 | 1 | 0 | 7 | 0 | 0 |
| Sessions and their store | 308 | 107 | 3 | 0 | 198 | 0 | 0 |
| Tool: read | 82 | 80 | 0 | 0 | 2 | 0 | 0 |
| Tool: edit | 22 | 22 | 0 | 0 | 0 | 0 | 0 |
| Tool: write | 19 | 11 | 1 | 0 | 7 | 0 | 0 |
| Tool: apply_patch | 90 | 90 | 0 | 0 | 0 | 0 | 0 |
| Tools: glob and grep | 39 | 22 | 5 | 0 | 12 | 0 | 0 |
| Tool: webfetch | 100 | 100 | 0 | 0 | 0 | 0 | 0 |
| Tool: websearch | 55 | 4 | 0 | 0 | 51 | 0 | 0 |
| Tools: question, todo, skill | 9 | 7 | 0 | 0 | 2 | 0 | 0 |
| Tool output | 17 | 12 | 0 | 0 | 5 | 0 | 0 |
| Tool registry, schemas, placement | 100 | 40 | 0 | 0 | 60 | 0 | 0 |
| Media tools | 39 | 23 | 0 | 3 | 13 | 0 | 0 |
| Tool target environments | 7 | 2 | 0 | 0 | 5 | 0 | 0 |
| Shell tool and runtime | 207 | 129 | 2 | 0 | 76 | 0 | 0 |
| Shell scan and parse | 1465 | 943 | 13 | 0 | 509 | 0 | 0 |
| Permission | 177 | 119 | 2 | 0 | 56 | 0 | 0 |
| Agents | 65 | 49 | 1 | 0 | 15 | 0 | 0 |
| Skills and commands | 59 | 33 | 5 | 0 | 21 | 0 | 0 |
| Instructions and references | 78 | 64 | 1 | 0 | 13 | 0 | 0 |
| Config | 164 | 37 | 0 | 0 | 127 | 0 | 0 |
| MCP | 212 | 126 | 6 | 0 | 80 | 0 | 0 |
| Code Mode | 67 | 39 | 8 | 0 | 20 | 0 | 0 |
| Automations | 107 | 54 | 6 | 0 | 47 | 0 | 0 |
| Formatters | 26 | 23 | 0 | 0 | 3 | 0 | 0 |
| Worktrees, VCS and projects | 158 | 42 | 1 | 0 | 115 | 0 | 0 |
| Providers, models and credentials | 796 | 419 | 0 | 0 | 377 | 0 | 0 |
| Plugins | 90 | 21 | 0 | 0 | 69 | 0 | 0 |
| Storage, state and bus | 189 | 0 | 0 | 0 | 189 | 0 | 0 |
| Runtime, locations and filesystem | 242 | 31 | 0 | 0 | 211 | 0 | 0 |
| **Total** | **5588** | **2907** | **79** | **3** | **2599** | **0** | **0** |

OpenCode's `packages/core` has no LSP tests (Telchar's language-server client is tested on its own in `tests/lsp.rs`). Shell scan and parse is large because its tables expand into many cases; most of what is left there is PowerShell (by design: Telchar runs commands with `<shell> -c` and ports only the POSIX grammar) and Bash/Zsh table rows Telchar's scanner should already pass but no test runs yet.

## Fixes made while porting

- `automation-event.test.ts`: "pauses after three consecutive reconnects without confirmed stream output" (1 case): the opening acknowledgement no longer counts as stream output, so a stream that breaks right after it is not reconnected forever. Pinned by `tests/oc_automation_stream.rs::oc_automation_event_pauses_after_three_consecutive_reconnects_without_confirmed_stream_output`.
- `automation.test.ts`: "creates, lists, pauses, resumes and deletes" (1 case): a resumed interval was due a whole interval after the resume rather than at its next slot; slots now fall on the interval's grid from its creation (adapted: listed by directory). Pinned by `tests/oc_automation_backlog3.rs::oc_automation_creates_lists_pauses_resumes_and_deletes`.
- `automation.test.ts`: "runs once after downtime, marked late, and keeps the phase" (1 case): an interval's next run was counted from when the last one ran, so a late run, a downtime or a resume shifted every later slot; slots now fall on the interval's grid from its creation. Pinned by `tests/oc_automation_backlog3.rs::oc_automation_runs_once_after_downtime_marked_late_and_keeps_the_phase`.
- `automation.test.ts`: "keeps automations when their creating Session is deleted, and pauses when a target is gone" (1 case): an automation whose target session was deleted failed at every slot and stayed active; it is paused with the reason now. Pinned by `tests/oc_automation_backlog3.rs::oc_automation_keeps_automations_when_the_creator_goes_and_pauses_when_the_target_does`.
- `automation.test.ts`: "pauses with a reason when its directory disappears" (1 case): an automation whose directory was deleted failed at every slot and stayed active; it is paused with the reason now (adapted: no creation check, the tool creates in the session's folder). Pinned by `tests/oc_automation_backlog3.rs::oc_automation_pauses_with_a_reason_when_its_directory_disappears`.
- `automation.test.ts`: "backs off for five minutes when a prompt fails, then runs once" (1 case): a prompt whose handoff failed was retried a minute later and kept the label of its claim; it waits five minutes and is late when handed off a minute or more after its slot (adapted: counted at claim, so the retry is the same run). Pinned by `tests/oc_automation_roadmap.rs::oc_automation_backs_off_for_five_minutes_when_a_prompt_fails_then_runs_once`.
- `config/agent.test.ts`: "matches POSIX paths against home-relative permissions" (1 case): a path rule written from the home folder (`~/p/**`) never matched, as paths are checked absolute, so a deny such as `read ~/.ssh/*` did nothing; it matches the absolute paths now (a shell rule's `~` and `$HOME` stay literal). Pinned by `tests/oc_agents_backlog2.rs::oc_agent_matches_paths_against_home_relative_permissions`.
- `config/skill.test.ts`: "maps config entry types to skill directories" (1 case): a configured `~/shared` skill folder was looked for under the project (`<project>/~/shared`); it is the home folder's now. Pinned by `tests/oc_skills_backlog2.rs::oc_skill_roots_map_config_entries_to_skill_directories`.
- `file-access-path.test.ts`: "does not treat a filesystem-root project sentinel as an internal boundary" (1 case): a project root of `/` put every path inside the project, so nothing asked `external_directory`; the working directory is the boundary then, as OpenCode's Location is. Decided, safer than OpenCode: the home folder is no boundary either, and a session working in `/` or `~` has none (oc_file_access_treats_a_home_folder_project_as_no_boundary, oc_file_access_gives_a_session_working_in_root_or_home_no_boundary). Pinned by `tests/oc_file_access_boundary.rs::oc_file_access_does_not_treat_a_filesystem_root_project_as_an_internal_boundary`.
- `file-access-path.test.ts`: "expands a leading tilde against the home directory" (1 case): a bare `~` was a file named `~` in the working folder; it is the home folder now. Pinned by `tests/oc_permission_backlog2.rs::oc_file_access_expands_a_leading_tilde_against_home`.
- `generate.test.ts`: "sends a variant's reasoning setting and maps provider rejections" (1 case): a provider's 400 was reported as a local invalid request, without its status. Pinned by `tests/oc_decisions.rs::oc_generate_sends_a_variants_reasoning_setting_and_maps_provider_rejections`.
- `generate.test.ts`: "rejects models of another type and unknown models" (1 case): text from an unknown model of a catalog provider was sent to the provider instead of failing as not found. Pinned by `tests/oc_decisions.rs::oc_generate_rejects_models_of_another_type_and_unknown_models`.
- `instruction-discovery.test.ts`: "canonicalizes boundaries and honors project opt-out" (1 case): with `$TELCHAR_DISABLE_PROJECT_CONFIG` set the project's AGENTS.md files were still read (only its config files were skipped), and a working folder outside the project had its AGENTS.md read; neither is read now, as in OpenCode (adapted: the files found, not the walks asked for). Pinned by `tests/oc_instructions_backlog3.rs::oc_instructions_canonicalize_boundaries_and_honor_project_opt_out`.
- `mcp-oauth.test.ts`: "keeps waiting for the redirect after callback requests without OAuth parameters" (1 case): a request to the loopback callback without the redirect's parameters (a prefetch, a probe) ended the login with a state mismatch; it is answered 400 and the login keeps waiting for the redirect. Pinned by `tests/oc_mcp_oauth_backlog3.rs::oc_mcp_oauth_completes_authorization_through_the_loopback_callback`.
- `mcp-oauth.test.ts`: "sends the current token when the refresh fails" (1 case): a refresh that failed sent no token at all (and a login without a refresh token near expiry none either), so a server that would still take it was reported as needing a login; the saved token is sent. Pinned by `tests/oc_mcp_oauth_backlog3.rs::oc_mcp_oauth_sends_the_current_token_and_keeps_the_login_when_the_refresh_fails`.
- `mcp-oauth.test.ts`: "signs out when the token endpoint answers invalid_grant" (1 case): a refresh the authorization server refused with invalid_grant kept the spent login, so every connection retried it; the login is removed now and the server reported as needing one. Pinned by `tests/oc_mcp_oauth_backlog3.rs::oc_mcp_oauth_signs_out_when_the_token_endpoint_answers_invalid_grant`.
- `mcp-oauth.test.ts`: "keeps the credential when the refresh times out" (1 case): a token endpoint that never answered hung the server's connection, outside its startup timeout; a refresh now gets at most that timeout (30 seconds at most), and the saved token is sent. Pinned by `tests/oc_mcp_oauth_backlog3.rs::oc_mcp_oauth_keeps_the_credential_when_the_refresh_times_out`.
- `mcp-stdio.test.ts`: "resolves cwd from the workspace and expands ~ to the home directory" (1 case): a local server's configured `cwd` of `~` or `~/tools` was a folder named `~` in the project; it is the home folder now. Pinned by `tests/oc_mcp_backlog3.rs::oc_mcp_stdio_resolves_cwd_from_the_workspace_and_expands_home`.
- `mcp.test.ts`: "terminates MCP descendants after the wrapper exits successfully" (1 case): closing a local server's connection killed only its own process, so a wrapper's descendants (a shell or npx starting the real server) kept running; servers start in a process group of their own, and the group is killed. Pinned by `tests/oc_mcp_backlog3.rs::oc_mcp_terminates_descendants_of_a_stdio_server`.
- `ripgrep.test.ts`: "greps lines that are not valid UTF-8" (1 case): grep dropped every line of a file with invalid UTF-8; now decoded lossily. Pinned by `tests/oc_tools.rs::oc_ripgrep_greps_lines_that_are_not_valid_utf8`.
- `session-create.test.ts`: "stores a trailing-slash directory in the same session list" (1 case): a session started in `dir/` was stored under `dir/`, so the list for `dir` did not show it. Pinned by `tests/oc_sessions_backlog.rs::oc_session_create_stores_a_trailing_slash_directory_in_the_same_list`.
- `session-runner-message.test.ts`: "uses materialized image and PDF data as provider media" (1 case): an attachment-only prompt stored an empty text part before its attachments, sent as an empty `input_text` to the Responses API or a leading blank line to Chat Completions; it is left out now. Pinned by `tests/oc_sessions_backlog2.rs::oc_runner_message_omits_empty_prompt_text_before_an_attachment`.
- `session-runner-retry.test.ts`: "names the network when the provider's host can't be reached" (1 case): an unreachable host failed the turn with reqwest's text; the error now names the host and the network (a refused connection keeps its own text). Pinned by `src/retry.rs::oc_session_runner_retry_names_the_network_when_the_providers_host_cant_be_reached`.
- `session-runner.test.ts`: "uses the selected model family prompt when the agent system override is empty" (1 case): an agent's empty `system` replaced the model's prompt with nothing; it now keeps the default. Pinned by `tests/oc_runner_backlog.rs::oc_session_uses_the_model_family_prompt_when_the_agent_override_is_empty`.
- `session-runner.test.ts`: "updates selected-agent skill instructions after an agent switch" (1 case): the skill list offered every discovered skill whatever the agent's rules, so a skill an agent denies was still advertised (its load refused); the list now leaves out the skills the agent's rules deny, and a switch withdraws them. Pinned by `tests/oc_runner_backlog2.rs::oc_session_updates_the_skill_list_after_an_agent_switch`.
- `session-runner.test.ts`: "compaction ${summary ? "recovers" : "stops"} after one template reminder for ${response}" (6 cases): a summary that only mentioned a heading ("I will fill in ## Objective later") was taken as a summary, and a second reply without the template replaced the history after the reminder; a heading must be a line of its own, and a second miss fails the compaction (adapted: the reminder request carries the rejected reply). Pinned by `tests/oc_compaction.rs::oc_compaction_stops_or_recovers_after_one_template_reminder`.
- `session-runner.test.ts`: "explains a compaction blocked by the provider" (1 case): a blocked summary was nudged and retried; it now fails as blocked (adapted: no refusal category). Pinned by `tests/oc_compaction.rs::oc_compaction_explains_a_compaction_blocked_by_the_provider`.
- `session-runner.test.ts`: "rejects compaction ${response} without retrying or committing its draft" (2 cases): the summary's finish reason was ignored, so a summary cut off by the output limit or a content filter replaced the history. Pinned by `tests/oc_compaction.rs::oc_compaction_rejects_a_cut_short_summary_without_retrying_or_committing_it`.
- `session-runner.test.ts`: "fits the output limit to the prompt size" (1 case): a turn's request asked for the model's whole output limit however full the window was; it is now fitted to the room left, less 1% of the window. Pinned by `tests/oc_runner_backlog.rs::oc_session_fits_the_output_limit_to_the_prompt_size`.
- `session-runner.test.ts`: "caps the output limit a large model advertises" (1 case): the 256k output cap applied to catalog limits only, not configured ones. Pinned by `tests/oc_runner_backlog.rs::oc_session_caps_the_output_limit_a_large_model_advertises`.
- `session-runner.test.ts`: "publishes the original overflow when recovery summarization fails" (1 case): the failed summary's error was reported instead of the overflow. Pinned by `tests/oc_compaction.rs::oc_compaction_reports_the_original_overflow_when_recovery_fails`.
- `session-runner.test.ts`: "does not recover context overflow after durable assistant output" (1 case): an overflow after partial output was compacted and retried; it now fails the turn. Pinned by `tests/oc_runner.rs::oc_session_does_not_recover_context_overflow_after_output`.
- `session-runner.test.ts`: "retries an unknown finish before output" (1 case): an "unknown" finish ended the turn as a normal stop; it is now retried when no tool ran. Pinned by `tests/oc_runner.rs::oc_session_retries_an_unknown_finish_before_output`.
- `session-runner.test.ts`: "retries an unknown finish cleanly after observable text when no tool ran" (1 case): as above, dropping the text it streamed. Pinned by `tests/oc_runner.rs::oc_session_retries_an_unknown_finish_cleanly_after_text`.
- `session-runner.test.ts`: "durably closes partial ${kind} when the provider stream is interrupted" (3 cases): an interrupt (the TUI's Esc drops the turn) lost the text and reasoning streamed so far; they are now recorded at once, as a failed stream's are: no calls, no unfinished provider state. Also oc_session_replays_an_interrupted_steps_output_once_in_the_next_prompt and oc_session_keeps_no_provider_state_from_an_interrupted_step. Pinned by `tests/oc_runner_backlog.rs::oc_session_closes_partial_output_when_the_stream_is_interrupted`.
- `session-title.test.ts`: "excludes commentary from titles when the response phase arrives at ${timing}" (2 cases): a title written over OpenAI Responses took every message's text, so the model's commentary came before its final answer in the title; text the response marks as commentary is left out now. Pinned by `tests/oc_titles_backlog2.rs::oc_title_excludes_commentary_from_titles`.
- `shell-parse-syntax.test.ts`: "%s rejects variable sinks when a substitution can build the subscript: %s" (5 cases): these rows passed (adapted: flagged dynamic, so asked about and refused under any deny rule), but porting them against real shells showed more arithmetic the scan did not see: Zsh evaluates the operands of `shift`, `exit`, `return`, `break`, `continue`, `repeat` and of `printf`'s numeric conversions as arithmetic, and Bash and Zsh evaluate a value assigned to `RANDOM`, `OPTIND` (and Zsh's `SECONDS`, `LINES`...), where a subscript runs its substitutions (with `a=(1)`, `shift 'a[$(rm x)]'` runs `rm x` but was checked as `shift`); these are sinks now, and `export`/`typeset` assignments are flagged as plain ones are (`export NULLCMD=rm; >f` ran `rm` in Zsh). Pinned by `tests/oc_shell_scan_backlog2.rs::oc_scan_rejects_variable_sinks_when_a_substitution_can_build_the_subscript`.
- `shell-scan/bash-safety.test.ts`: "still requires redirect targets: %s" (1 case): `X=x > # comment` read `#` as the redirect's target and `comment` as a command; a `#` after a blank starts a comment, so the redirect has no target and the input is refused, as the shell refuses it. Pinned by `tests/oc_shell_scan_backlog.rs::oc_scan_still_requires_redirect_targets`.
- `shell-scan/bash-safety.test.ts`: "does not invent redirect commands for pure group descriptor duplications: %s" (3 cases): a group's descriptor duplication (`(make) 2>&1`) became a resource of its own, so the command also asked about `2>&1`; pure duplications and closes are no resource now. Pinned by `tests/oc_shell_scan_backlog.rs::oc_scan_invents_no_redirect_commands_for_group_descriptor_duplications`.
- `shell-scan/bash-syntax.test.ts`: "rejects ANSI-C escapes whose value differs between shells in %s: %s" (2 cases): `$'a\0b'` was read as `ab` where Bash ends the word at the NUL (so `$'curl\0z'` runs `curl` but was checked as `curlz`), and `\cX` was decoded although the shells read it differently; both are refused now. Pinned by `tests/oc_shell_scan_backlog.rs::oc_scan_rejects_ansi_c_escapes_whose_value_differs_between_shells`.
- `shell-scan/bash-syntax.test.ts`: "retains explicit substitutions without evaluating expressions: %s" (2 cases): Bash 5.3's `${ cmd; }` and `${| cmd; }` run `cmd` in the current shell, but the scan read them as parameter expansions and saw no command, so `echo "${ rm -rf x; }"` was checked as `echo` alone and passed a deny rule on `rm`; they are refused as unanalyzable now (OpenCode reads the commands inside). Pinned by `tests/oc_shell_scan_backlog.rs::oc_scan_retains_explicit_substitutions_without_evaluating_expressions`.
- `shell.test.ts`: "builds command args per shell family" (1 case): POSIX families; Zsh now gets `+o nomatch`. Pinned by `tests/oc_tools.rs::oc_shell_passes_an_unmatched_zsh_glob_through_to_the_command`.
- `shell.test.ts`: "passes an unmatched zsh glob through to the command" (1 case): an unmatched glob failed the whole Zsh line. Pinned by `tests/oc_tools.rs::oc_shell_passes_an_unmatched_zsh_glob_through_to_the_command`.
- `skill.test.ts`: "hides and refuses denied skills while organization policy overrides local allows" (1 case): the skill list offered every discovered skill whatever the agent's rules (a denied one was advertised, its load refused); the skills the agent's rules deny are left out now (adapted: the agent's rules stand in for an organization policy; the refusal is pinned by tests/oc_skills_backlog2.rs::oc_skill_tool_refuses_a_denied_skill_before_loading_it). Pinned by `tests/oc_skills_backlog2.rs::oc_skill_list_follows_the_agents_skill_rules`.
- `skill.test.ts`: "filters values by agent permissions" (1 case): as above. Pinned by `tests/oc_skills_backlog2.rs::oc_skill_list_follows_the_agents_skill_rules`.
- `skill/instructions.test.ts`: "renders described agent skills and updates the complete available list" (1 case): as above. Pinned by `tests/oc_skills_backlog2.rs::oc_skill_list_follows_the_agents_skill_rules`.
- `skill/instructions.test.ts`: "retains specifically allowed skills after a global denial" (1 case): as above. Pinned by `tests/oc_skills_backlog2.rs::oc_skill_list_follows_the_agents_skill_rules`.
- `snapshot.test.ts`: "restores the other files when removing one path fails" (1 case): the first added file that could not be removed stopped the restore, so the files after it kept the turn's changes; the others are now restored, and the file that couldn't be removed isn't counted as restored. Pinned by `tests/oc_snapshot_backlog.rs::oc_snapshot_restores_the_other_files_when_removing_one_fails`.
- `tool-execute.test.ts`: "execute rejects filesystem fetches" (1 case): Code Mode had no `fetch` global, so with `full_codemode` (which hides webfetch) a program could not fetch a page; it now has one, with the webfetch tool's checks. Pinned by `src/codemode/fetch/tests.rs::oc_execute_rejects_filesystem_fetches`.
- `tool-execute.test.ts`: "whole-body methods share consumption and expose Bun's empty body" (1 case): as above (adapted: the server's content type). Pinned by `src/codemode/fetch/tests.rs::oc_whole_body_methods_share_consumption_and_expose_an_empty_body`.
- `tool-execute.test.ts`: "discards a redirect body before reading the destination" (1 case): as above (adapted: the body arrives whole). Pinned by `src/codemode/fetch/tests.rs::oc_discards_a_redirect_body_before_reading_the_destination`.
- `tool-execute.test.ts`: "fetch asks the webfetch permission for its URL as the execute call" (1 case): as above (adapted: "always" saves the origin, not `*`). Pinned by `src/codemode/fetch/tests.rs::oc_fetch_asks_the_webfetch_permission_for_its_url_as_the_execute_call`.
- `tool-execute.test.ts`: "a redirect to a URL denied for webfetch is never requested" (1 case): as above. Pinned by `src/codemode/fetch/tests.rs::oc_a_redirect_to_a_url_denied_for_webfetch_is_never_requested`.
- `tool-execute.test.ts`: "fetch matches rules without the fragment and rejects credentials in the URL" (1 case): as above. Pinned by `src/codemode/fetch/tests.rs::oc_fetch_matches_rules_without_the_fragment_and_rejects_credentials_in_the_url`.
- `tool-execute.test.ts`: "a rejection with feedback reaches the program as the error message" (1 case): as above. Pinned by `src/codemode/fetch/tests.rs::oc_a_rejection_with_feedback_reaches_the_program_as_the_error_message`.
- `tool-execute.test.ts`: "a URL denied for webfetch is never requested and rejects like a failed fetch" (1 case): as above. Pinned by `src/codemode/fetch/tests.rs::oc_a_url_denied_for_webfetch_is_never_requested_and_rejects_like_a_failed_fetch`.
- `tool-search.test.ts`: "${name} distinguishes a malformed filename glob from an empty search" (2 cases): the glob error read "Invalid glob in pattern error parsing glob ...". Pinned by `tests/oc_tools.rs::oc_search_distinguishes_a_malformed_glob_from_an_empty_search`.
- `tool-search.test.ts`: "${name} reports a missing search path" (2 cases): glob said "not a directory", grep "Unable to grep for ...". Pinned by `tests/oc_tools.rs::oc_search_reports_a_missing_search_path`.
- `tool-write.test.ts`: "preserves exactly one BOM when overwriting existing files" (1 case): overwriting a file dropped its byte order mark. Pinned by `tests/oc_tools.rs::oc_write_preserves_exactly_one_bom`.
- `vcs.test.ts`: "scopes committed diffs to nested paths and retains binary, rename, and deletion metadata" (1 case): the diff viewer compared the whole repository whatever folder the session worked in, so a session in `nested/` was shown changes outside it; the comparison is limited to the session's folder now, paths still relative to the repository's top (adapted: a binary file has no hunks rather than a "Binary files" patch). Pinned by `../telchar/src/tui/diff_source_oc.rs::oc_vcs_scopes_committed_diffs_to_nested_paths_with_binary_rename_and_deletion`.

## Found bugs and differences

Recorded rather than fixed here; the repro tests are in the files named, `#[ignore]`d where they would fail.

- **Difference to decide**, `automation-event.test.ts` "stops the stream without a wake: ${stop}" (1): the permission-revoked row: a watch reads its project's rules when it connects, so a rule denying watch_mcp_event added mid-stream stops it at its next connection, not its next event (pausing or removing the automation stops it at once).
- **Difference to decide**, `model-resolver.test.ts` "rejects unresolved variables in constructed provider routes" (1): a configured URL's {env:NAME} with the variable unset is replaced with nothing, as OpenCode's config replaces it, and a catalog URL with an unset variable is not used; neither is refused up front naming the variables.
- **Difference to decide**, `model-resolver.test.ts` "prefers stored credentials over configured auth" (1): a key in the config wins over one saved with `telchar auth` (then the key variables, then the saved key), where OpenCode prefers the stored credential.
- **Difference to decide**, `session-generate.test.ts` "runs generate hooks instead of context hooks" (1): one context hook runs for every request, generations included, told their kind (`generate`), instead of a separate generate hook.
- **Difference to decide**, `session-runner.test.ts` "records malformed provider-executed input as executed" (1): a hosted call is kept once its input block ends; a failure while its input still streams leaves no call to record.

## Roadmap

Missing features, by how many OpenCode test cases each would unlock (3 cases in 1 groups). Each group lists its tests as `file`: name.

| Feature | Cases | What is missing |
|---|---:|---|
| [Voice](#voice) | 3 | voice models / GPT-Live |

### Voice

3 cases.

- `voice.test.ts`: uses the first key or env connection Integration lists and never a ChatGPT sign-in
- `voice.test.ts`: starts GPT-Live on OpenCode's hosted endpoint with an OpenCode Console connection only without an OpenAI key
- `voice.test.ts`: lists voice models with availability and default without resolving credentials

## Porting backlog

Tests for behaviour Telchar already has but no test pins (0 cases), by area, with what to drive and assert. Sizes: S a few lines on an existing harness, M a new fixture or scripted model.

## By design or not applicable

| Reason | Cases |
|---|---:|
| Windows, PowerShell, Bun/Node and npm/AI SDK packages | 696 |
| Deliberate differences, documented in the module headers (no steers, queues or session moves; subagents run inside the tool call; no live config reload or v1 config migration; compiled-in plugins; a fixed keyless web search chain; ...) | 692 |
| OpenCode's SQLite/drizzle event store, projector rows and bus (Telchar has its own session store) | 352 |
| OpenCode internals with no counterpart: Effect layers, services, fibers and schema types | 316 |
| OpenCode's client/server architecture: Locations, instances, workspaces, RPC and API shapes | 262 |
| Hosted OpenCode services: Zen, Console, free models, organizations, integrations, well-known config | 160 |
| Other (each says why) | 98 |
| declined | 16 |
| Behaviour that differs and is for the maintainer to decide (see above) | 5 |

## Per-test inventory

The tests not listed in the roadmap or the backlog, by file: `P` ported, `F` ported after a fix, `D` by design / n.a., `X` found bug; `×n` is the number of cases. Consecutive by-design tests with the same reason share a line.

<details><summary>Session runner (393 of 393)</summary>


**`generate.test.ts`**

- D loads dynamic AI SDK models — platform: dynamic AI SDK models
- P retries a stateless call the provider never received — `tests/oc_generate.rs::oc_generate_retries_a_stateless_call_the_provider_never_received` (adapted: the one-shot rule driven with a refused connection's error)
- P does not retry a stateless ${reason._tag} failure the provider may have run ×3 — `tests/oc_generate.rs::oc_generate_does_not_retry_a_stateless_failure_the_provider_may_have_run`
- P does not retry stateless ${reason._tag} failures ×3 — `tests/oc_generate.rs::oc_generate_does_not_retry_stateless_authentication_quota_or_invalid_request_failures`
- P honors provider backoff and cancels without another generation — `tests/oc_generate.rs::oc_generate_waits_out_a_throttle_and_cancels_without_another_generation` (adapted: provider errors carry no headers, so the schedule's backoff applies instead of retry-after)
- P retries an overloaded provider at most three times — `tests/oc_generate.rs::oc_generate_retries_an_overloaded_provider_at_most_three_times`
- D resolves dynamic models with their catalog metadata — platform: dynamic AI SDK models
- P attributes each stateless completion without creating a stored session — `tests/oc_generate.rs::oc_generate_attributes_each_stateless_completion_without_creating_a_stored_session` (adapted: a fresh session id as the prompt cache key, no gateway session header)
- P generates images through the model's image entrypoint with the provider key — `tests/oc_image_generate.rs::oc_generate_generates_images_through_the_models_image_entrypoint_with_the_provider_key`
- P keeps credential metadata out of image requests — `tests/oc_image_generate.rs::oc_generate_keeps_credential_metadata_out_of_image_requests` (adapted: a catalog provider's key, no Console token)
- P downloads URL images and detects their type from the bytes — `tests/oc_image_generate.rs::oc_generate_downloads_url_images_and_detects_their_type_from_the_bytes`
- P sends keyless local decisions without auth, with images at the body root — `tests/oc_decisions.rs::oc_generate_sends_keyless_local_decisions_without_auth_with_images_at_the_body_root`
- P answers decision questions and reports the provider's cost — `tests/oc_decisions.rs::oc_generate_answers_decision_questions_and_reports_the_providers_cost`
- P places decision media where the catalog's media_input says — `tests/oc_decisions.rs::oc_generate_places_decision_media_where_the_catalogs_media_input_says`
- P routes a gemini-decisions catalog entry to the Google decisions entrypoint — `tests/oc_decisions.rs::oc_generate_routes_a_gemini_decisions_catalog_entry_to_the_google_decisions_entrypoint`
- F sends a variant's reasoning setting and maps provider rejections — `tests/oc_decisions.rs::oc_generate_sends_a_variants_reasoning_setting_and_maps_provider_rejections` (a provider's 400 was reported as a local invalid request, without its status)
- P returns a typed error for an invalid request instead of crashing — `tests/oc_decisions.rs::oc_generate_returns_a_typed_error_for_an_invalid_request_instead_of_crashing`
- F rejects models of another type and unknown models — `tests/oc_decisions.rs::oc_generate_rejects_models_of_another_type_and_unknown_models` (text from an unknown model of a catalog provider was sent to the provider instead of failing as not found)

**`session-error.test.ts`**

- D maps every AI error reason to the open wire type — client-server: maps AI error reasons onto OpenCode's wire error schema
- P separates the free and Go usage limits from paid rate limits, credit limits, and other providers' 429s — `src/retry.rs::oc_session_error_separates_quota_caps_from_rate_limits` (quota vs rate limit only; the OpenCode Free/Go plan limits are cloud)
- D tells a budget on the requested model from one pausing all model use — cloud: OpenCode Console model budgets
- P types the ChatGPT usage limit whichever way the failure arrives — `src/providers/chatgpt.rs::oc_chatgpt_types_the_usage_limit_whichever_way_it_arrives` (adapted: the failure's text leads with the guidance (Telchar has no typed session errors))
- P types the ChatGPT workspace usage limit — `src/providers/chatgpt.rs::oc_chatgpt_types_the_workspace_usage_limit`
- D preserves the permission rejection type without exposing internal fields · preserves provider HTTP status without exposing runtime diagnostics · preserves provider response body without HTTP status · maps token-sharing failures while preserving HTTP and stream bodies · preserves unresolved provider endpoint errors · preserves provider configuration and initialization errors — client-server: which error fields OpenCode's API exposes
- P retries rate limits, provider-internal, transport, and unrecognized failures — `src/retry.rs::oc_session_error_retries_rate_limits_provider_internal_transport_and_unrecognized_failures`
- D retries accepted transport reads but not accepted writes or rejected requests — other: transport failures carry no delivery phase (accepted, rejected, ambiguous); any transport failure before output is retried
- D honors provider retry header overrides — deliberate: retry.rs: retry-after / x-should-retry headers are not kept, so not honoured

**`session-execution.test.ts`**

- D classifies success and typed failure terminals · defaults owner-scope interruption to shutdown and preserves explicit reasons — effect-internal: execution terminal classification and owner-scope interruption
- D resumes a directly driven child after execution teardown · leaves a child parked when its parent is gone or its restart budget is exhausted · claims at execution start, releases on completion, and preserves through teardown · a user interrupt releases the claim so the turn never resurrects · tells the drain once the user stopped it · reports an idle interrupt as a no-op · does not resume a user-cancelled background child whose notification was not admitted · honors a job cancellation persisted before its child could release the claim · starts every claimed execution without waiting for earlier drains to finish · resumes each claimed Session at most once · terminalizes a turn that exhausts its resume budget instead of crash-looping · counts every resume durably and never consumes the claim it recovers · the sweep leaves Sessions already draining in this process untouched · keeps shell owners idle until a user prompt delivers recovered notices exactly once · counts a suspended parent's restart attempt before its shell-woken child can wake it · watches shell jobs whose commands survived the restart · settles a shell call a killed server left running as moved to the background · reattaches once a ${exited ? "finished" : "running"} shell a killed server backgrounded without settling its call ×2 · settles a recovered child's unsettled shell call before the child resumes · preserves locally running background work · wakes the owner for a silent shell failure persisted before its completion notification · delivers an image outcome persisted before its notification, and cancels one still running · waits again for a running video after a restart, then saves it and delivers the notice · does not duplicate a shell notification already ${delivered ? "delivered" : "admitted"} ×2 · acknowledges recovery markers when their owning session is deleted · delivers cancellation at the resumed parent's next step · does not bypass a claimed owner's restart budget for a shell notice · recovers a child's shell ${shellFirst ? "before" : "after"} its job record without bypassing attempt ${resumeAttempts + 1} ×4 · resumes a background subagent and notifies its parent exactly once · delivers a subagent result persisted before restart without rerunning the child · delivers a completed outbox row at boot without touching the child · wakes the parent of an admitted report if the restart sweep fails afterward · reconciles an outbox row whose notification was already delivered · retains a subagent completion marker when synthetic admission conflicts · honors a suspended parent's restart budget after ${resumeAttempts} attempts before notifying it ×2 · terminalizes a recovered subagent that exhausts its resume budget · charges a suspended parent's restart attempt before a fast child can wake it — deliberate: session.rs: subagents run inside the tool call; no background-subagent reports, job claims or restart recovery
- D resumes only steering input after an interrupt with continue · stays parked after an interrupt with continue when only queued work remains · an idle interrupt with continue resumes pending steers · an interrupt with continue resumes a queued compaction next in line · keeps a control item parked behind a queued prompt on continue — deliberate: session.rs: no steers or queues

**`session-generate.test.ts`**

- P generates from fresh settled Session context and records only its usage — `tests/oc_generate.rs::oc_session_generates_from_fresh_settled_context_and_records_only_its_usage`
- D runs generate hooks instead of context hooks — differs: one context hook runs for every request, generations included, told their kind (`generate`), instead of a separate generate hook
- P regenerates a failed partial answer without mutating Session history — `tests/oc_generate.rs::oc_session_regenerates_a_failed_partial_answer_without_mutating_history`
- P blocks unavailable initial instructions before generation — `tests/oc_generate.rs::oc_session_generate_blocks_unavailable_initial_instructions_before_generation`

**`session-live-tool-metadata.test.ts`**

- P adds progress to running tool parts until the call settles — `tests/oc_runner_backlog.rs::oc_session_reports_tool_progress_until_the_call_settles` (adapted: the front end's tool_output and tool_progress events)

**`session-run-coordinator.test.ts`**

- D joins concurrent resumes for one key · joins a wake-started execution without forcing a successor · starts execution when woken while idle · snapshots only active executions · cleans active executions after failure and defect · preserves settlement hook defects while releasing ownership · cleans active executions when its scope closes · coalesces wakes received during active execution · runs again when woken during the follow-up · does nothing when interrupted while idle · does not attach a late interrupt reason after terminal settlement starts · a settlement-window wake starts a fresh execution with its own scope · interrupts active execution and clears its pending wake · tells why an execution is being stopped while it cleans up · runs a wake registered during interruption cleanup · coalesces drain scopes with input taking precedence · does not carry a completed input scope into a steer drain · a cleanup-era wake starts a successor with its own scope · starts a resume registered during interruption cleanup · starts one follow-up when a wake races with failure · does not cancel execution when a joined waiter is interrupted · runs different keys concurrently · settles once per execution across coalesced drains · settles interrupted executions before waiters resolve · acknowledges interruption before cleanup settles · an interrupt during terminal settlement claims the recorded wake · trampolines synchronous self-waking execution — effect-internal: execution coordinator (wake/join/interrupt fibers)

**`session-runner.test.ts`**

- P calculates step cost using the matching context tier — `tests/oc_tier_pricing.rs::oc_usage_calculates_step_cost_using_the_matching_context_tier` (adapted: Telchar's output count includes reasoning. In a session: tests/oc_tier_pricing.rs::oc_session_prices_each_step_at_its_context_tier (a step past a tier is priced when it ends and counts as billed; the others are priced together at the default price, as before))
- D ignores malformed model cost fields — other: prices are typed numbers once decoded; a catalog model with a malformed price is dropped at decoding, so no step is priced from it
- P does not apply an ineligible tier without base pricing — `tests/oc_tier_pricing.rs::oc_usage_does_not_apply_an_ineligible_tier_without_base_pricing` (adapted: no price is `None` (unknown, not shown) where OpenCode records zero)
- P generates the title while the first model step is still running — `tests/oc_runner_backlog.rs::oc_session_requests_the_title_while_the_first_step_is_still_running` (adapted: the title request goes out while the step runs; the session takes the title when the turn ends)
- P does not automatically replace an existing session title — `tests/oc_runner_backlog.rs::oc_session_does_not_replace_an_existing_title`
- P coalesces title generation while a request is active — `tests/parity.rs::oc_title_generates_from_the_first_user_message_only_once` (adapted: one title request across prompts; the title settles before the first turn ends, so it cannot outlive it)
- D retries title generation from the first prompt after title and execution failures — deliberate: title.rs: a failed title falls back to the first line instead of retrying
- D advertises and executes a location registered tool — client-server: Location tool registry / registry reload
- P executes a tool renamed by a session context hook — `tests/oc_context_hooks.rs::oc_executes_a_tool_renamed_by_a_session_context_hook` (adapted: `Plugin::context` renames a `ContextTool` by its `name`)
- P passes stored message metadata to the context hook but not to the model request — `tests/oc_context_hooks.rs::oc_passes_stored_message_metadata_to_the_context_hook_but_not_to_the_model_request` (adapted: `Plugin::prompt` keeps the metadata as a session record)
- P keeps context hook edits to messages without stored metadata — `tests/oc_context_hooks.rs::oc_keeps_context_hook_edits_to_messages_without_stored_metadata`
- P continues instead of going idle when a session idle hook admits input (resume: ${resume}) ×2 — `tests/oc_runner_backlog2.rs::oc_session_continues_instead_of_going_idle_when_the_idle_hook_admits_input` (adapted: the hook's message continues the turn whether or not the session would resume for it)
- P runs the session idle hook only once the session would go idle — `tests/oc_runner_backlog2.rs::oc_session_runs_the_idle_hook_only_once_the_session_would_go_idle`
- D passes background work of the session and its descendants to the idle hook — deliberate: the idle hook sees the session's own background shell commands; subagents run inside their tool call, so a child leaves no background work behind (pinned by tests/oc_runner_backlog2.rs::oc_session_passes_its_background_work_to_the_idle_hook)
- P runs the idle hook again when a background notice wakes the session — `tests/oc_runner_backlog2.rs::oc_session_runs_the_idle_hook_again_when_a_background_notice_wakes_it`
- D runs the idle hook after a move delivered at the idle boundary · keeps idle hook input pending across a compaction admitted with it · does not run the session idle hook after manual compaction of an idle session — deliberate: session.rs: no moves or queued input
- D executes the tool advertised before a registry reload — client-server: Location tool registry / registry reload
- D starts a real runner step after default prompt recording · runs a follow-up when synthetic input arrives during an active continuation — storage-model: default prompt recording / synthetic input
- D streams one request with registry definitions from chronological user history — client-server: Location tool registry / registry reload
- P marks the initial instruction sync as baseline metadata — `tests/oc_instruction_state.rs::oc_session_marks_the_initial_instruction_sync_as_the_baseline`
- P retries the first request after system context becomes available — `tests/oc_instruction_state.rs::oc_session_retries_the_first_request_once_context_is_readable` (adapted: the prompt fails before anything is recorded and is sent again)
- D preserves instruction state and interrupts the source Location runner after a Session moves · settles compaction and delivers a move while initial instructions are unavailable · delivers a queued move atomically at the idle boundary · preserves a tool continuation and step allowance across chained moves (${delivery}) ×2 · keeps queued input parked across a mid-turn move · runs a queued control on Location entry before a carried continuation — client-server: a Session moving between Locations
- P restores installed native context with auto disabled and preserves it across fork and revert — `tests/oc_native_compaction.rs::oc_native_restores_installed_native_context_with_auto_disabled_and_across_a_fork` (adapted: resumed and forked with the store; no revert)
- P seeds a fork with the parent's newest instruction values — `tests/oc_instruction_state.rs::oc_session_seeds_a_fork_with_the_newest_values` (adapted: Store::fork copies the whole session)
- P keeps nested forks self-contained — `tests/oc_instruction_state.rs::oc_session_keeps_nested_forks_self_contained`
- P re-establishes a fresh baseline when instruction state is missing — `tests/oc_instruction_state.rs::oc_session_makes_a_fresh_baseline_when_the_state_is_missing` (adapted: a log without instruction records)
- P keeps the initial instructions stable and derives a chronological update from values — `tests/oc_instruction_state.rs::oc_session_keeps_the_baseline_stable_and_narrates_an_update`
- P keeps the system prompt stable across a committed revert — `tests/oc_instruction_state.rs::oc_session_keeps_the_system_prompt_across_an_undo` (adapted: undo of the newest turn)
- P resyncs the instruction state when a committed revert removes an update — `tests/oc_instruction_state.rs::oc_session_resyncs_when_an_undo_removes_an_update` (adapted: two undos)
- P hides an update a revert left behind once the source is removed — `tests/oc_instruction_state.rs::oc_session_hides_an_update_an_undo_left_behind_once_the_source_is_gone` (adapted: two undos)
- P uses the selected model family prompt when the agent does not override it — `tests/oc_runner_backlog.rs::oc_session_uses_the_model_family_prompt_without_an_agent_override`
- F uses the selected model family prompt when the agent system override is empty — `tests/oc_runner_backlog.rs::oc_session_uses_the_model_family_prompt_when_the_agent_override_is_empty` (an agent's empty `system` replaced the model's prompt with nothing; it now keeps the default)
- P includes the effective default agent system before durable context — `tests/oc_runner_backlog.rs::oc_session_puts_the_default_agents_system_before_durable_context`
- P uses the configured default agent system for omitted-agent sessions — `tests/oc_runner_backlog.rs::oc_session_uses_the_configured_default_agents_system`
- P uses an explicitly selected non-build agent system — `tests/oc_runner_backlog.rs::oc_session_uses_an_explicitly_selected_agents_system`
- P fails before the model request when the selected agent is unavailable — `tests/oc_runner.rs::oc_session_fails_before_the_model_request_when_the_agent_is_unavailable`
- F updates selected-agent skill instructions after an agent switch — `tests/oc_runner_backlog2.rs::oc_session_updates_the_skill_list_after_an_agent_switch` (the skill list offered every discovered skill whatever the agent's rules, so a skill an agent denies was still advertised (its load refused); the list now leaves out the skills the agent's rules deny, and a switch withdraws them)
- D keeps the sampled agent when selection changes during observation · keeps the sampled model when selection changes during model resolution — effect-internal: selection sampled once during observation
- P admits removed context as a chronological System message — `tests/oc_instruction_state.rs::oc_session_admits_removed_context_as_a_system_message`
- P renders API context entries through add, change, and removal — `tests/oc_instruction_state.rs::oc_session_renders_context_entries_through_add_change_and_removal` (adapted: Store::put_context, no per-source request metadata)
- P retains JSON null API entries as values — `tests/oc_instruction_state.rs::oc_session_retains_null_context_entries_as_values`
- P accepts API instruction entries up to 256 KiB — `tests/oc_instruction_state.rs::oc_store_accepts_context_entries_up_to_256_kib`
- P rejects API instruction entries larger than 256 KiB — `tests/oc_instruction_state.rs::oc_store_rejects_context_entries_over_256_kib`
- P keeps initial instructions and chronological updates after a model switch — `tests/oc_instruction_state.rs::oc_session_keeps_instructions_and_updates_after_a_model_switch` (adapted: the session reopened on another model)
- P records a same-model effort switch as a cache-preserving effort update — `tests/oc_effort_switch.rs::oc_session_records_a_same_model_effort_switch_as_a_cache_preserving_effort_update`
- P preserves instruction values while a source is temporarily unavailable — `tests/oc_instruction_state.rs::oc_session_keeps_values_while_a_source_is_unreadable`
- P narrates only the Code Mode tools that change, through compaction and fork — `tests/oc_instruction_state.rs::oc_session_narrates_only_the_code_mode_tools_that_change` (adapted: an MCP server that grows a tool when one is called)
- P moves the epoch at compaction and narrates later changes — `tests/oc_instruction_state.rs::oc_session_moves_the_epoch_at_compaction_and_narrates_later_changes`
- D prioritizes manual compaction admitted ${order} two steers at the safe boundary ×3 · waits for active tools before prioritizing compaction over pending steers · rechecks compaction admitted during boundary context preparation · preserves both earlier steers when prioritized compaction is ${outcome} ×2 · keeps steers durable across interrupted priority compaction and replay · does not pull compaction across an earlier move · runs steers before queued compaction and later queued input · releases queued prompts when durable compaction fails — deliberate: session.rs: no steers or queues, so no compaction priority against them
- P explains when manual compaction has no history — `tests/parity.rs::oc_compaction_nothing_to_compact_in_an_empty_session`
- D delivers steered manual compaction when the model has no context limit · runs manual compaction at the next step boundary before queued prompts · runs manual compaction before the continuation of an active tool turn — deliberate: session.rs: manual compaction runs between turns, not at a step boundary
- P preserves provider errors from manual compaction — `tests/oc_compaction.rs::oc_compaction_preserves_provider_errors_from_manual_compaction`
- P preserves the session request prefix during ${reason} compaction (${route.id}) ×6 — `tests/oc_compaction_cache.rs::oc_compaction_preserves_the_session_request_prefix_during_compaction` (adapted: no hooks or tool call)
- F compaction ${summary ? "recovers" : "stops"} after one template reminder for ${response} ×6 — `tests/oc_compaction.rs::oc_compaction_stops_or_recovers_after_one_template_reminder` (a summary that only mentioned a heading ("I will fill in ## Objective later") was taken as a summary, and a second reply without the template replaced the history after the reminder; a heading must be a line of its own, and a second miss fails the compaction (adapted: the reminder request carries the rejected reply))
- D waits for plugin activation before each step and tool call — effect-internal: plugin activation waits
- P restarts compaction drafts after transient failures and unsuccessful finishes — `tests/oc_runner_backlog2.rs::oc_session_restarts_compaction_drafts_after_transient_failures` (adapted: a dropped stream, an unavailable provider and a rate limit, retried with the same request)
- P bounds compaction network retries across a template correction — `tests/oc_runner_backlog2.rs::oc_session_bounds_compaction_retries_across_a_template_correction`
- F explains a compaction blocked by the provider — `tests/oc_compaction.rs::oc_compaction_explains_a_compaction_blocked_by_the_provider` (a blocked summary was nudged and retried; it now fails as blocked (adapted: no refusal category))
- D stops compaction retries through the ${header ? "provider header" : "retry hook"} ×2 — deliberate: retry.rs: retry headers and retry hooks not honoured
- F rejects compaction ${response} without retrying or committing its draft ×2 — `tests/oc_compaction.rs::oc_compaction_rejects_a_cut_short_summary_without_retrying_or_committing_it` (the summary's finish reason was ignored, so a summary cut off by the output limit or a content filter replaced the history)
- D stops after four smaller compaction inputs overflow · resends compaction as text after payload too large, then shrinks later rejections · shortens the only exchange's user text when it does not fit · shrinks after payload too large on a compaction already sent as text · does not resend a rejected conversation unchanged when compacting · aims the first overflow compaction below the rejected context · serializes history without tools or media after a summary input overflow · drops tool output in serialized compaction history before omitting exchanges · fits serialized compaction history by omitting oldest exchanges — deliberate: compaction.rs: a summary request is not shrunk and retried
- P records cancelled manual compaction without surfacing an internal failure — `tests/oc_runner_backlog2.rs::oc_session_cancelled_manual_compaction_leaves_the_history` (adapted: the interrupt drops the compaction; nothing is recorded)
- D settles an admitted manual compaction when pre-start resolution throws · records manual compaction model resolution failures without calling the model — deliberate: compaction runs on the session's model, resolved when the session starts (an unknown model fails `Session::new`), so there is no later model resolution to fail
- P automatically compacts into a completed summary and retained recent turn — `tests/parity.rs::oc_compaction_auto_compacts_past_the_buffered_ceiling`
- P automatically persists native windows, retains earlier users, and waits for fresh usage — `tests/oc_native_compaction.rs::oc_native_automatically_persists_windows_retains_users_and_waits_for_fresh_usage` (adapted: one compaction, then none until measured)
- P recovers an overflowing native window with another native compaction — `tests/oc_native_compaction.rs::oc_native_recovers_an_overflowing_native_window_with_another_native_compaction`
- P does not compact immediately when the advertised output limit fills the context — `tests/oc_runner_backlog.rs::oc_session_does_not_compact_when_the_advertised_output_limit_fills_the_context`
- P stops after required automatic compaction fails — `tests/oc_runner_backlog2.rs::oc_session_stops_after_required_automatic_compaction_fails`
- P forces one compaction and retries after provider context overflow — `tests/parity.rs::oc_compaction_an_overflow_compacts_and_retries`
- D refreshes preparation after overflow compaction without promoting new input — deliberate: session.rs: no queued input to promote
- P does not recover provider context overflow when automatic compaction is disabled — `tests/parity.rs::oc_compaction_overflow_is_left_to_the_user_when_auto_is_disabled`
- P recovers from provider context overflow without a configured context limit — `tests/parity.rs::oc_compaction_an_overflow_compacts_and_retries` (the scripted model has no configured limit and fails with a raw overflow)
- P compacts before requesting an undersized configured context limit — `tests/oc_runner_backlog2.rs::oc_session_compacts_before_requesting_an_undersized_context_limit`
- P persists a second context overflow after one recovery — `tests/oc_compaction.rs::oc_compaction_a_second_overflow_after_one_recovery_fails_the_turn`
- P recovers once from a raw context overflow failure — `tests/parity.rs::oc_compaction_an_overflow_compacts_and_retries` (the scripted model has no configured limit and fails with a raw overflow)
- F fits the output limit to the prompt size — `tests/oc_runner_backlog.rs::oc_session_fits_the_output_limit_to_the_prompt_size` (a turn's request asked for the model's whole output limit however full the window was; it is now fitted to the room left, less 1% of the window)
- F caps the output limit a large model advertises — `tests/oc_runner_backlog.rs::oc_session_caps_the_output_limit_a_large_model_advertises` (the 256k output cap applied to catalog limits only, not configured ones)
- D gives the summary its full output limit when the conversation overshot the threshold · keeps the summary its room on a small window — deliberate: past the ceiling the whole conversation still goes to the summary unchanged while the window can fit one (keeping the provider's cache), with the output limit fitted to the room it leaves, where OpenCode shrinks the request and gives the summary the whole reserve; pinned by tests/oc_runner_backlog2.rs::oc_session_fits_the_summary_output_to_the_room_an_unchanged_conversation_leaves
- F publishes the original overflow when recovery summarization fails — `tests/oc_compaction.rs::oc_compaction_reports_the_original_overflow_when_recovery_fails` (the failed summary's error was reported instead of the overflow)
- P interrupts overflow recovery while the summary provider is running — `tests/oc_runner_backlog2.rs::oc_session_interrupts_overflow_recovery_while_the_summary_streams` (adapted: the interrupt drops the turn; no summary replaces the history)
- P uses epoch values after compaction while a source is unavailable — `tests/oc_instruction_state.rs::oc_session_uses_the_epoch_values_after_compaction_while_unreadable`
- D projects reasoning and tool events without executing or continuing tools — storage-model: projection-only replay of events
- P continues with reloaded history after durably settling one local tool call — `tests/oc_runner_backlog.rs::oc_session_continues_with_reloaded_history_after_settling_a_local_tool`
- D reloads a model switch before a tool-driven continuation step — deliberate: a model or agent switch takes effect at the next prompt; a running turn keeps its model
- P consumes the full provider stream before recording its boundary and settling local tools — `tests/oc_runner_backlog.rs::oc_session_consumes_the_whole_stream_before_running_local_tools` (adapted: what follows the call in the stream arrives before the tool starts)
- P restores durable reasoning provider metadata in the next request — `tests/oc_runner_backlog.rs::oc_session_restores_durable_reasoning_metadata_in_the_next_request` (adapted: signed Chat Completions reasoning details, after a reload)
- P keeps one durable reasoning part when reasoning closes after text — `tests/oc_runner_backlog.rs::oc_session_keeps_one_reasoning_part_when_reasoning_closes_after_text`
- P restores durable text provider metadata in the next request — `tests/oc_runner_backlog.rs::oc_session_restores_durable_text_metadata_in_the_next_request` (adapted: a Responses message item's phase, after a reload)
- P replays durable provider-executed tool results inline in the next request — `tests/oc_hosted_session.rs::oc_hosted_replays_durable_provider_executed_tool_results_inline_in_the_next_request` (adapted: over Anthropic, whose calls and results come as separate blocks)
- D starts recorded local tools eagerly and awaits settlement before continuing — deliberate: tools run after the model's stream ends, not while it streams (runner.rs), so a failed stream never leaves a half-run tool
- P settles repeated provider-local tool call IDs against their owning assistant messages — `tests/oc_runner_backlog.rs::oc_session_settles_repeated_tool_call_ids_against_their_own_messages`
- D joins concurrent resume calls into one active provider run — effect-internal: concurrent resume joining / run fan-out
- D steers an active step with newly recorded prompts · promotes queued input after continuation ends · keeps queued input parked when a steer is cancelled during preparation · dispatches a queued move when a steer is cancelled during preparation · preserves durable queued input for a later wake after interruption · preserves durable steering input for a later resume after interruption · promotes queued inputs one at a time in FIFO order · stops a steer-scoped drain before queued input · a steer-scoped drain runs a queued manual compaction next in line · a steer-scoped drain leaves a compaction parked behind a queued prompt · promotes queued input after steering continuation ends · promotes steers before the next queued input · coalesces multiple active steering prompts into one continuation step · runs steering input accepted while the active step fails — deliberate: session.rs: no steers, queues or inbox
- D settles abandoned compactions before continuing after a process crash · settles an abandoned compaction before delivering another manual compaction — deliberate: session.rs: no restart recovery of compactions
- P durably fails local tools left running by a prior process before continuing — `tests/runner_parity.rs::oc_session_durably_fails_local_tools_left_running_by_a_prior_process_before_continuing`
- D preserves a stale subagent child session in its model-visible failure — deliberate: session.rs: subagents run inside the tool call
- D settles only unfinished tools after the latest compaction after a process crash — deliberate: session.rs: no restart recovery of compactions
- D durably fails hosted tools left running by a prior process before continuing inline · durably fails pending tool input left by a prior process before continuing — storage-model: a step is recorded whole once its stream ends, so no process leaves a hosted tool running or tool input pending in the store
- D promotes the first queued input when woken while idle · retries inbox input after prompt projection rolls back · does not strand a committed promotion when a post-commit listener defects — deliberate: session.rs: no steers, queues or inbox
- P adds session correlation headers to model requests — `tests/oc_request_headers.rs::oc_adds_session_correlation_headers_to_model_requests` (adapted: `x-telchar-*` names for OpenCode's `x-opencode-*`, and no project header (Telchar has no project ids))
- P uses parent cache affinity for child model requests — `tests/oc_request_headers.rs::oc_uses_parent_cache_affinity_for_child_model_requests` (adapted: `x-telchar-*` names)
- D runs different sessions concurrently — effect-internal: concurrent resume joining / run fan-out
- P bounds 64-character session prompt cache keys — `tests/oc_request_headers.rs::oc_bounds_64_character_session_prompt_cache_keys`
- D fans out one failed run and allows a later retry — effect-internal: concurrent resume joining / run fan-out
- P durably settles local tool failures before continuing — `tests/runner_parity.rs::oc_session_durably_settles_local_tool_failures_before_continuing`
- P returns unexpected local tool defects to the model and continues — `tests/oc_runner.rs::oc_session_returns_tool_failures_to_the_model_and_continues` (adapted: a failing tool call stands in for a tool defect)
- D preserves each parallel Promise hook failure — effect-internal: Promise hook failures
- P returns tool-wrapped policy blocks to the model and continues — `tests/oc_runner_backlog.rs::oc_session_returns_policy_blocks_to_the_model_and_continues` (adapted: a configured policy blocks the call)
- P interrupts runner continuation on a decline after settling an ordinary tool error — `tests/runner_parity.rs::oc_session_interrupts_runner_continuation_on_a_decline_after_settling_an_ordinary_tool_error`
- P returns permission corrections to the model and continues — `tests/runner_parity.rs::oc_session_returns_permission_corrections_to_the_model_and_continues`
- P returns configured permission denials to the model and continues — `tests/runner_parity.rs::oc_session_returns_configured_permission_denials_to_the_model_and_continues`
- P interrupts runner continuation when a question is cancelled — `tests/runner_parity.rs::oc_session_interrupts_runner_continuation_when_a_question_is_cancelled`
- D awaits started local tools before surfacing provider stream failure · durably fails blocked local tools when a step is interrupted · interrupts a blocked step without local tool execution · durably fails blocked local tools when interrupted while awaiting settlement · keeps closed blocks and drops uncalled tool inputs when interrupted mid-stream — deliberate: runner.rs: tools run after the stream ends, so none is in flight when it fails or is interrupted
- P forces a text response on an agent's configured final step — `tests/runner_parity.rs::oc_session_forces_a_text_response_on_an_agents_configured_final_step`
- D resets the configured step allowance when steering input promotes — deliberate: session.rs: no steers, queues or inbox
- P projects provider errors as terminal assistant step failures — `tests/oc_runner.rs::oc_session_projects_provider_errors_as_terminal_failures` (adapted: the prompt stays in history for the next turn)
- P projects provider errors emitted before assistant step start — `tests/oc_runner.rs::oc_session_projects_provider_errors_as_terminal_failures` (adapted: the prompt stays in history for the next turn)
- D persists raw finish reasons and provider state — storage-model: an assistant message keeps no raw finish reason or response-level provider state
- P projects content-filter finishes as visible terminal failures — `tests/runner_parity.rs::oc_session_projects_content_filter_finishes_as_visible_terminal_failures`
- P settles a local tool before one content-filter step failure — `tests/oc_runner.rs::oc_session_settles_a_local_tool_before_a_content_filter_failure`
- F does not recover context overflow after durable assistant output — `tests/oc_runner.rs::oc_session_does_not_recover_context_overflow_after_output` (an overflow after partial output was compacted and retried; it now fails the turn)
- P projects raw provider stream failures as terminal assistant step failures — `tests/oc_runner_backlog.rs::oc_session_records_a_raw_stream_failure_and_keeps_the_prompt` (adapted: the failed step leaves no assistant message; the prompt stays, also after a reload)
- P bounds jittered exponential backoff before output for ${failure.name} ×2 — `src/retry.rs::oc_session_retry_keeps_the_general_allowance_for_other_transient_failures` (backoff schedule bounds)
- P does not start another physical attempt after interruption during retry backoff — `tests/oc_runner_backlog.rs::oc_session_makes_no_new_attempt_after_an_interrupt_during_backoff` (adapted: an interrupt drops the turn's future)
- D immediately rebuilds once after explicit continuation rejection · bounds repeated continuation rejection to one immediate recovery — other: explicit continuation rejection is a Responses-WebSocket transport detail (tests/websocket_session.rs covers the transport)
- P retries an incomplete stream before output — `tests/runner_parity.rs::oc_session_retries_an_incomplete_stream_before_output`
- D marks only the retried attempt span with its attempt number ${failed.name} ×2 — effect-internal: tracing span attributes
- F retries an unknown finish before output — `tests/oc_runner.rs::oc_session_retries_an_unknown_finish_before_output` (an "unknown" finish ended the turn as a normal stop; it is now retried when no tool ran)
- D uses a larger provider retry-after delay · caps an excessive provider retry-after delay at fifteen minutes — deliberate: retry.rs: retry-after not honoured
- P continues ${type} after an output token limit ×2 — `tests/runner_parity.rs::oc_session_continues_text_after_an_output_token_limit`
- P compacts when the provider cuts an oversized prompt to its window and replies with nothing — `tests/runner_parity.rs::oc_session_compacts_when_the_provider_cuts_an_oversized_prompt_to_its_window_and_replies_with_nothing`
- P caps output token limit continuations and resets for new input (${tools}) ×2 — `tests/runner_parity.rs::oc_session_caps_output_token_limit_continuations_and_resets_for_new_input`
- P retries an incomplete stream cleanly from the prompt when no tool ran — `tests/oc_runner.rs::oc_session_retries_an_incomplete_stream_cleanly_from_the_prompt`
- F retries an unknown finish cleanly after observable text when no tool ran — `tests/oc_runner.rs::oc_session_retries_an_unknown_finish_cleanly_after_text` (as above, dropping the text it streamed)
- D retries after a mid-stream rate limit honoring retry-after without partial text — deliberate: retry.rs: retry-after not honoured
- P retries after an unrecognized mid-stream provider failure when no tool ran — `tests/oc_runner.rs::oc_session_retries_after_an_unrecognized_mid_stream_failure`
- P drops interrupted reasoning and retries cleanly without continuation prompt — `tests/oc_runner.rs::oc_session_drops_interrupted_reasoning_and_retries_cleanly`
- P retries cleanly after ${failure.name} during reasoning ×2 — `tests/oc_runner_backlog.rs::oc_session_retries_cleanly_after_a_failure_during_reasoning` (adapted: a failure frame and a dropped connection)
- D retries an incomplete stream from a settled local tool · retries an incomplete stream from a settled local tool defect — deliberate: runner.rs: a failed stream is retried from the prompt, never resumed from a tool
- P shares retry accounting and assistant identity across transparent retries and retries after output — `tests/oc_runner_backlog.rs::oc_session_shares_one_retry_allowance_across_both_kinds_of_retry` (adapted: a retry after output drops the partial step, so there is no assistant identity to share)
- P stops incomplete stream retries once the retry allowance is spent — `tests/oc_runner.rs::oc_session_stops_incomplete_stream_retries_once_the_allowance_is_spent`
- P stops once the retry allowance is spent — `tests/runner_parity.rs::oc_session_stops_once_the_retry_allowance_is_spent`
- P retries a model call without consuming the logical agent step — `tests/runner_parity.rs::oc_session_retries_a_model_call_without_consuming_the_logical_agent_step`
- P does not retry non-eligible provider failures — `tests/runner_parity.rs::oc_session_does_not_retry_non_eligible_provider_failures`
- P records OpenCode Console's Go usage limit 429 as a typed step failure without retrying — `tests/runner_parity.rs::oc_session_records_a_usage_limit_429_without_retrying` (adapted: a provider usage limit, not OpenCode Console's)
- D settles malformed streamed tool input before the provider failure — storage-model: an incomplete tool call is not kept when the stream fails (see tests/runner_parity.rs::oc_session_durably_closes_partial_tool_input_when_the_provider_stream_fails)
- P settles unfinished tool input after an output limit — `tests/runner_parity.rs::oc_session_settles_unfinished_tool_input_after_an_output_limit`
- P continues malformed local tool input with a bounded excerpt (${finish}) ×2 — `src/runner.rs::oc_session_invalid_tool_input_explains_and_quotes_the_input` (the excerpt text; tests/runner_parity.rs covers the continuation)
- P settles a valid sibling before recovering malformed tool input — `tests/oc_runner_backlog.rs::oc_session_settles_a_valid_sibling_before_recovering_malformed_input`
- D does not recover malformed input after sibling execution is interrupted — deliberate: tools run after the stream ends and an interrupt drops the turn, so there is no running sibling to interrupt beside a malformed call
- D records malformed provider-executed input as executed — differs: a hosted call is kept once its input block ends; a failure while its input still streams leaves no call to record
- P records a provider failure after malformed input — `tests/oc_runner_backlog.rs::oc_session_records_a_provider_failure_after_malformed_input`
- P continues after repeated malformed tool input — `tests/runner_parity.rs::oc_session_continues_after_repeated_malformed_tool_input`
- P does not continue malformed tool input past the agent step limit — `tests/runner_parity.rs::oc_session_does_not_continue_malformed_tool_input_past_the_agent_step_limit`
- P does not continue automatically after a provider error follows a local tool call — `tests/oc_runner.rs::oc_session_does_not_continue_after_a_provider_error_follows_a_tool_call`
- P durably fails a hosted tool when its provider errors before returning a result — `tests/oc_hosted_session.rs::oc_hosted_durably_fails_a_hosted_tool_left_unresolved_by_a_provider_failure`
- D preserves a tool defect before provider failure settlement · preserves the provider failure when tool output persistence also fails — deliberate: tools run after the model's stream ends (runner.rs), so a provider failure mid-stream leaves no tool run, defect or output to settle beside it
- P durably fails a hosted tool left unresolved at normal provider EOF — `tests/oc_hosted_session.rs::oc_hosted_durably_fails_a_hosted_tool_left_unresolved_at_provider_eof` (adapted: an unfinished stream is retried as cut off first)
- P fails an unresolved hosted tool before one clean step end — `tests/oc_hosted_session.rs::oc_hosted_fails_an_unresolved_hosted_tool_before_one_clean_step_end`
- D settles unresolved local and hosted tools before one raw provider failure — deliberate: runner.rs: tool calls from a failed stream are never run; the hosted call alone is settled failed (tests/oc_hosted_session.rs)
- P durably fails a hosted tool left unresolved by a raw provider stream failure — `tests/oc_hosted_session.rs::oc_hosted_durably_fails_a_hosted_tool_left_unresolved_by_a_provider_failure`
- D rejects a second text start before the open fragment ends · projects sequential text fragments as separate content parts · broadcasts pending text while the provider stream is paused — storage-model: streamed part ordering in OpenCode's event model
- P durably closes partial ${kind} when the provider stream fails ×3 — `tests/runner_parity.rs::oc_session_durably_closes_partial_text_when_the_provider_stream_fails` (text, reasoning and tool input cases)
- F durably closes partial ${kind} when the provider stream is interrupted ×3 — `tests/oc_runner_backlog.rs::oc_session_closes_partial_output_when_the_stream_is_interrupted` (an interrupt (the TUI's Esc drops the turn) lost the text and reasoning streamed so far; they are now recorded at once, as a failed stream's are: no calls, no unfinished provider state. Also oc_session_replays_an_interrupted_steps_output_once_in_the_next_prompt and oc_session_keeps_no_provider_state_from_an_interrupted_step)
- D rejects duplicate streamed text starts · transitions streamed raw tool input to parsed called input · rejects malformed streamed tool input ordering — storage-model: streamed part ordering in OpenCode's event model

**`session-shell.test.ts`**

- D runs shells concurrently with an active model and waits for each shell's own completion — deliberate: a user's `!command` (`Session::shell`) runs between turns, holding the session, not beside a running model
- D routes shell completion to the moved Session while retaining output from its original Location — deliberate: session.rs: no session moves
- D does not suppress a normal prompt wake while a shell is running or wake again when it completes — deliberate: a user's `!command` (`Session::shell`) runs between turns, holding the session, not beside a running model
- P records output and admits one completion without waking the model after exit ${exit} ×2 — `tests/oc_session_shell.rs::oc_session_shell_records_output_and_one_completion_without_waking_the_model`
- P records a ${outcome.status} shell and admits its completion without waking the model ×2 — `tests/oc_session_shell.rs::oc_session_shell_records_a_cancelled_or_timed_out_command`
- D names the session, a truncated command and the exit on shell spans outside any turn — effect-internal: tracing spans
- P admits a spawn failure without waking the model before failing the caller — `tests/oc_session_shell.rs::oc_session_shell_records_a_spawn_failure_before_failing`
- P keeps the shell and completion alive when the waiting caller is interrupted — `tests/oc_session_shell.rs::oc_session_shell_outlives_an_interrupted_caller`

**`session-skill.test.ts`**

- P refuses blocked skill mentions and standalone activation without writing their content — `tests/oc_session_skill_mention.rs::oc_session_refuses_blocked_skill_mentions_and_activation`
- P materializes mentioned skills on their owning prompt — `tests/oc_session_skill_mention.rs::oc_session_materializes_mentioned_skills_on_their_prompt`
- P excludes mentioned skills when forking before their prompt — `tests/oc_session_skill_mention.rs::oc_session_excludes_mentioned_skills_when_forking_before_their_prompt`
- P publishes raw standalone content under the caller-supplied ID without inbox admission — `tests/oc_session_skill_mention.rs::oc_session_activates_a_skill_with_its_raw_content_without_the_model` (adapted: no caller-supplied ID or event)

**`session-step.test.ts`**

- P settles ${fixture.finish} with tool choice ${fixture.toolChoice ?? "default"} — `tests/oc_runner_backlog.rs::oc_step_settles_a_tool_call_in_a_stopped_response_and_continues` (the stop case)
- P settles ${fixture.finish} with tool choice ${fixture.toolChoice ?? "default"} — `tests/oc_runner.rs::oc_session_settles_a_local_tool_before_a_content_filter_failure` (the content-filter case)
- P settles ${fixture.finish} with tool choice ${fixture.toolChoice ?? "default"} — `tests/runner_parity.rs::oc_session_forces_a_text_response_on_an_agents_configured_final_step` (the tool-choice none case (the final step))
- P records the cost the endpoint reports instead of the catalog price — `tests/oc_runner_backlog.rs::oc_session_records_the_cost_the_endpoint_reports_over_the_catalog_price`
- D lets a tool the user stopped fail with its own error and interrupts the others at once${locationClosed ? ", after a Location reload" : ""} ×2 · classifies what a tool raises while the user's stop settles it: a decline · classifies what a tool raises while the user's stop settles it: a defect · settles every call as interrupted on ${reason === "shutdown" ? "a server shutdown" : "an unexplained interrupt"} without a handoff ×2 · leaves an interrupted step as a crash would while the server hands its daemon over — deliberate: runner.rs: tools run after the stream; stop/shutdown hand-off semantics of OpenCode's daemon

**`session-tool-progress.test.ts`**

- D keeps progress live-only and terminal settlements durable — storage-model: live-only progress vs durable settlement rows

</details>

<details><summary>Subagents (46 of 46)</summary>


**`session-background.test.ts`**

- D includes active descendants with their agent and title · does not duplicate running background children or include itself and unrelated sessions · skips cancelled descendants when job state is available — deliberate: session.rs: no background subagents

**`subagent-completion.test.ts`**

- P leaves the report body unchanged when no background work runs — `src/tool/subagent.rs::oc_subagent_report_format`
- D formats shell, image, and subagent items with descendant session context · labels a completed report with pending background work as running, only in the model text · preserves a pre-formatted cancelled body so restart replay keeps running-work context — deliberate: session.rs: no background work runs past a subagent's report

**`subagent-idle-e2e.test.ts`**

- D a slow script returns a receipt, then wakes its session with the result · reports immediately with running background work and again after the shell exits · reports every directly prompted busy period on a finished background child · reports once for each background follow-up to an idle child · nested subagents report one level at a time · replays the report committed before a crash without running the child again · resumes a background child killed mid-turn and reports exactly once · deleting a parent mid-run settles cleanly without leftover job rows · deleting a child mid-run settles cleanly and clears its job — deliberate: session.rs: subagents run inside the tool call (no background reports or restart replay)

**`subagent-lifetime.test.ts`**

- D notifies an idle parent exactly once after its moved child ${outcome} (evict=${evict}) ×3 — deliberate: session.rs: no session moves or background subagents

**`subagent-report.test.ts`**

- P reports a directly prompted child when it goes idle — `tests/runner_parity.rs::oc_subagent_starts_a_child_session_and_returns_its_report` (adapted: reported when the tool call returns)
- D keeps an automation run's child quiet unless the parent followed up through a Job · reports immediately with still-running background work and skips non-running descendants · reports each later busy period with its own boundary and without stale running work · keeps control-only periods quiet while background jobs still report their own completion — deliberate: session.rs: subagents run inside the tool call (no idle reports, claims or outbox)
- P reports failures and user interruptions with running work preserved — `tests/runner_parity.rs::oc_subagent_reports_failures`
- D reports a creation-tick cancellation exactly once without a bound started event · sends nothing on shutdown and preserves the claim and running job marker · rolls back the idle projection and claim release when the report insert fails · commits the report and release before delivery, then acknowledges and wakes the parent · acknowledges a parent deleted before or after commit without crashing · retains a conflicted marker and keeps the settled hook alive — deliberate: session.rs: subagents run inside the tool call (no idle reports, claims or outbox)

**`tool-subagent.test.ts`**

- D admits one durable completion across live delivery and restart replay — deliberate: session.rs: subagents run inside the tool call (no background steering or notices)
- D registers globally while resolving agents from the caller location — client-server: global registration across Locations
- P prevents subagents from launching subagents by default — `tests/runner_parity.rs::oc_subagent_prevents_subagents_from_launching_subagents_by_default`
- P allows nested subagents up to the configured depth — `tests/runner_parity.rs::oc_subagent_allows_nested_subagents_up_to_the_configured_depth`
- P starts a child session and returns the running handle — `tests/runner_parity.rs::oc_subagent_starts_a_child_session_and_returns_its_report` (adapted: returns the report, not a running handle)
- P continues an existing child session — `tests/runner_parity.rs::oc_subagent_continues_an_existing_child_session`
- D steers a running child session in the background · follow-ups to a running child return immediately and notify once — deliberate: session.rs: subagents run inside the tool call (no background steering or notices)
- P rejects unrelated children and switches agents on continuation — `tests/runner_parity.rs::oc_subagent_rejects_unrelated_children`
- P runs the child on an explicitly requested model — `tests/oc_requests_backlog2.rs::oc_subagent_runs_the_child_on_an_explicitly_requested_model` (the first call; continuing a child with another model and the model errors are not covered)
- D notifies once when background work completes — deliberate: session.rs: subagents run inside the tool call (no background steering or notices)
- P reports the child's final answer to the parent — `tests/runner_parity.rs::oc_subagent_starts_a_child_session_and_returns_its_report`
- D reports only the current busy period when an idle child is continued — deliberate: session.rs: subagents run inside the tool call (no background steering or notices)
- P reports a child runner failure to the parent — `tests/runner_parity.rs::oc_subagent_reports_failures`
- D interrupts the child only for an explicit cancel and preserves shutdown claims — deliberate: session.rs: subagents run inside the tool call (no background steering or notices)

</details>

<details><summary>Compaction (51 of 51)</summary>


**`config/compaction.test.ts`**

- P merges settings and reloads changed config — `src/config.rs::oc_config_compaction_buffer_shares_and_invalid_values` (merge half; reload is not supported (no live reload))

**`session-compact.test.ts`**

- D durably coalesces manual compaction · coalesces concurrent manual compaction · commits a staged revert before admitting manual compaction — storage-model: coalescing manual compaction requests in the inbox

**`session-compaction.test.ts`**

- P compaction prompt preserves detailed work state and relevant files — `src/compaction.rs::oc_compaction_prompt_preserves_detailed_work_state_and_relevant_files`
- P compaction describes tool media without embedding base64 — `tests/oc_requests_backlog2.rs::oc_compaction_describes_tool_media_without_embedding_base64` (adapted: Telchar's media label)
- P compaction truncation does not split surrogate pairs — `src/compaction.rs::oc_compaction_truncation_does_not_split_characters`
- D summaries written before kept-message references keep their stored recent text · forks rebuild the recent text of a summary they copied · ignores non-message keepID strings when loading history or forking · history from the latest completed compaction matches the full transcript cut there · history never decodes rows before the latest compaction or its kept tail — deliberate: compaction.rs: the kept tail stays as real messages (no kept-message references or forks)
- P compaction prompt requires the checkpoint headings in order — `src/compaction.rs::oc_compaction_prompt_requires_the_checkpoint_headings_in_order`
- P compaction update prompt rewrites legacy checkpoints only when asked — `src/compaction.rs::oc_compaction_update_prompt_has_no_legacy_rewrite` (deliberate: no legacy rewrite variant)
- P compaction prompts prohibit task execution — `src/compaction.rs::oc_compaction_prompts_prohibit_task_execution`
- P auto compaction estimates current content against the buffered prompt ceiling — `src/compaction.rs::oc_compaction_auto_ceiling_and_buffers` (cases without input-only limits)
- P manual compaction summarizes short context instead of no-op — `tests/parity.rs::oc_compaction_manual_compaction_summarizes_short_context`
- P summary updates include the retained tail in compaction hooks and the model request — `tests/oc_compaction_hooks.rs::oc_compaction_summary_updates_include_the_retained_tail_in_hooks_and_the_request`
- P summary compaction past the ceiling keeps the conversation unchanged while the window fits — `tests/oc_compaction_cache.rs::oc_compaction_summary_past_the_ceiling_keeps_the_conversation_unchanged_while_the_window_fits` (adapted: the system prompt and tools counted in)
- P summary compaction sends the history before the tail unchanged when the whole conversation does not fit — `tests/oc_compaction_cache.rs::oc_compaction_summary_sends_the_history_before_the_tail_unchanged_when_the_whole_does_not_fit` (adapted: keep raised to make the latest exchange the tail)
- P compaction lowers the output limit when it sends a request it could not shrink — `tests/oc_compaction_cache.rs::oc_compaction_lowers_the_output_limit_when_it_sends_a_request_it_could_not_shrink`
- P compaction keeps the output limit for a request that fits its target — `tests/oc_compaction_cache.rs::oc_compaction_keeps_the_output_limit_for_a_request_that_fits_its_target`
- P compaction hooks can supply the summary instead of the model — `tests/oc_compaction_hooks.rs::oc_compaction_hooks_can_supply_the_summary_instead_of_the_model`
- P native compaction fails without a model call on a route that cannot compact — `tests/oc_native_compaction.rs::oc_native_compaction_fails_without_a_model_call_on_a_route_that_cannot_compact`
- P forked session compaction reuses the fork root prompt cache key — `tests/oc_compaction_cache.rs::oc_compaction_summary_request_reuses_the_session_prompt_cache_key` (adapted: no forks; the session's own key)
- P summary cache prefix uses measured input with old reasoning (background=${background}) — `tests/oc_compaction_cache.rs::oc_compaction_summary_cache_prefix_uses_measured_input_with_old_reasoning` (background=false)
- P summary cache prefix uses measured input with old reasoning (background=${background}) — `tests/oc_compaction_cache.rs::oc_compaction_summary_cache_prefix_uses_measured_input_with_old_reasoning_in_the_background` (background=true)
- P summary cache prefix still flattens genuinely oversized measured input — `tests/oc_compaction_cache.rs::oc_compaction_summary_cache_prefix_still_flattens_genuinely_oversized_measured_input`
- P summary measured recovery shrinks from the rejected measured size — `tests/oc_compaction_cache.rs::oc_compaction_summary_measured_recovery_shrinks_from_the_rejected_measured_size`
- P summary cache prefix survives hooks that shape every request alike — `tests/oc_compaction_hooks.rs::oc_compaction_summary_cache_prefix_survives_hooks_that_shape_every_request_alike` (adapted: one request hook shapes both)
- P summary resends as text when a hook makes the request larger than the measured count — `tests/oc_compaction_hooks.rs::oc_compaction_summary_resends_as_text_when_a_hook_makes_the_request_larger_than_measured`
- P summary measured recovery reuses usage only for the matching agent — `tests/oc_compaction_cache.rs::oc_compaction_summary_measured_recovery_reuses_usage_only_for_the_matching_agent` (adapted: the agent switched in place)
- P background summaries stay off when disabled — `tests/oc_compaction_background.rs::oc_compaction_background_summaries_stay_off_when_disabled`
- P automatic compaction swaps in the background summary without another model call — `tests/oc_compaction_background.rs::oc_compaction_automatic_compaction_swaps_in_the_background_summary`
- P automatic compaction waits for a background summary still being written — `tests/oc_compaction_background.rs::oc_compaction_automatic_compaction_waits_for_a_background_summary_still_being_written`
- P a model switch waits for the new model's first response before summarizing in the background — `tests/oc_compaction_background.rs::oc_compaction_a_model_switch_waits_for_the_new_models_first_response` (adapted: the model spec switched in place)
- P a background summary that fell too far behind is replaced from a newer response — `tests/oc_compaction_background.rs::oc_compaction_a_background_summary_that_fell_behind_is_replaced_from_a_newer_response` (adapted: a 100k window, where such a tail is not yet due)
- P a failed background summary is retried from a newer response, then left until compaction — `tests/oc_compaction_background.rs::oc_compaction_a_failed_background_summary_is_retried_then_left_until_compaction`
- P compaction summarizes as usual when the background summary no longer fits the conversation — `tests/oc_compaction_background.rs::oc_compaction_summarizes_as_usual_when_the_background_summary_no_longer_fits` (adapted: the burst is the prompt that finds compaction due)
- P a background summary is swapped in for a different model — `tests/oc_compaction_background.rs::oc_compaction_a_background_summary_is_swapped_in_for_a_different_model` (adapted: the model spec switched in place)
- P an overflow compaction swaps in the background summary — `tests/oc_compaction_background.rs::oc_compaction_an_overflow_compaction_swaps_in_the_background_summary`
- P a background summary starts when the latest response already passed the threshold — `tests/oc_compaction_background.rs::oc_compaction_a_background_summary_starts_when_the_latest_response_passed_the_threshold` (adapted: the second answer under the start)
- P a background summary keeps a tail longer than twice keep while it stays under 40% of the budget — `tests/oc_compaction_background.rs::oc_compaction_a_background_summary_keeps_a_tail_longer_than_twice_keep_under_40_percent` (adapted: a 100k window)
- P a background summary starts a fixed lead before the threshold, not at a share of it — `tests/oc_compaction_background.rs::oc_compaction_a_background_summary_starts_a_fixed_lead_before_the_threshold`
- P a background summary starts on a window whose threshold is under 64k — `tests/oc_compaction_background.rs::oc_compaction_a_background_summary_starts_on_a_window_whose_threshold_is_under_64k`
- P a background summary waits for a response whose prompt is still cached — `tests/oc_compaction_background.rs::oc_compaction_a_background_summary_waits_for_a_response_whose_prompt_is_still_cached` (adapted: a 32s cache cold after two seconds)

**`session-native-compaction.test.ts`**

- P manual trigger persists and continues, retains earlier users repeatedly, and preserves context on failure/cancellation — `tests/oc_native_compaction.rs::oc_native_manual_trigger_persists_continues_retains_users_and_preserves_context` (adapted: no synthetic messages or retry hook)
- P manual and automatic endpoint compaction keep the provider replacement unchanged — `tests/oc_native_compaction.rs::oc_native_manual_and_automatic_endpoint_compaction_keep_the_replacement_unchanged` (adapted: the endpoint chosen with mechanism)
- P automatic native failures, interruptions, and overflows retain the checkpoint — `tests/oc_native_compaction.rs::oc_native_automatic_failures_interruptions_and_overflows_retain_the_checkpoint` (adapted: no interruption of an automatic compaction)
- P compaction hooks supply the summary instead of provider compaction — `tests/oc_compaction_hooks.rs::oc_compaction_hooks_supply_the_summary_instead_of_provider_compaction` (adapted: a summary checkpoint, no plugin native state)
- P retained user budget counts attachments and drops whole oldest messages — `tests/oc_native_compaction.rs::oc_native_retained_user_budget_counts_attachments_and_drops_whole_oldest_messages`

</details>

<details><summary>Titles (26 of 26)</summary>


**`session-title.test.ts`**

- P generates a title from the sole user message and renames the session — `tests/parity.rs::oc_title_generates_a_title_from_the_sole_user_message`
- F excludes commentary from titles when the response phase arrives at ${timing} ×2 — `tests/oc_titles_backlog2.rs::oc_title_excludes_commentary_from_titles` (a title written over OpenAI Responses took every message's text, so the model's commentary came before its final answer in the title; text the response marks as commentary is left out now)
- P runs title hooks instead of context hooks — `tests/parity.rs::oc_title_uses_a_given_title_without_a_model_request` (adapted: a caller-given title, no title hooks)
- P uses a hook-provided title without a model request — `tests/parity.rs::oc_title_uses_a_given_title_without_a_model_request` (adapted: a caller-given title, no title hooks)
- D uses a small model from the primary provider · falls back to the primary model when the small model fails · uses the primary model at its lowest variant without a small model · falls back to the selected primary variant when the lowest variant fails · uses the selected primary variant when no lower variant exists · keeps the primary default variant instead of a low variant that may enable reasoning · uses the primary none variant from its default variant — deliberate: title.rs: titles use the session's own model (no small model or variant selection)
- P generates from the first user message after later messages exist — `tests/parity.rs::oc_title_generates_from_the_first_user_message_only_once`
- D retries a legacy persisted fallback title — storage-model: legacy persisted fallback titles
- D generates a title for an explicitly requested child session — deliberate: a subagent's child session is named by the task description its parent gave it; there is no separate title request for it
- P does not generate when the title agent is removed — `tests/oc_titles_backlog2.rs::oc_title_does_not_generate_when_the_title_agent_is_removed` (adapted: no title request; the session is named by its first line)
- D regenerates an existing title using the title agent · bounds regeneration context while preserving the original request and recent conversation · keeps the clipped regeneration context well formed — deliberate: title.rs: no regeneration from later history
- P clips a long generated title without splitting an emoji after ${prefix} letters ×3 — `src/title.rs::oc_title_clips_a_long_title_without_splitting_an_emoji`
- D preserves the existing title when regeneration fails — deliberate: title.rs: no regeneration from later history
- P retries after a failed title request — `tests/parity.rs::oc_title_a_failed_request_falls_back_to_the_first_line` (deliberate: falls back instead of retrying)
- D does not rename after a failed title stream — deliberate: a failed title request names the session by its first line rather than leaving it untitled (pinned by tests/parity.rs::oc_title_a_failed_request_falls_back_to_the_first_line)
- D preserves a manual rename completed while generation is in flight — deliberate: title.rs: no regeneration from later history

</details>

<details><summary>Model requests and transport (68 of 68)</summary>


**`session-checkpoint-transport.test.ts`**

- P trigger reuses the append baseline and clears it before the next generation — `../telchar-ai/tests/oc_checkpoint_transport.rs::oc_trigger_reuses_the_append_baseline_and_clears_it_before_the_next_generation`
- P invalid trigger output does not retry or commit a continuation checkpoint — `../telchar-ai/tests/oc_checkpoint_transport.rs::oc_invalid_trigger_output_does_not_retry_or_commit_a_continuation_checkpoint`
- P trigger recovers over SSE with complete input after the old socket closes and reconnect is rejected — `../telchar-ai/tests/oc_checkpoint_transport.rs::oc_trigger_recovers_over_sse_with_complete_input_after_the_socket_closes_and_reconnect_is_rejected`

**`session-compaction-transport.test.ts`**

- P compaction survives ${recovery} without stale response IDs ×3 — `../telchar-ai/tests/oc_checkpoint_transport.rs::oc_compaction_survives_reconnect_without_stale_response_ids` (with the http-fallback and ambiguous-send cases beside it)

**`session-model-request-hooks.test.ts`**

- P advertises only supported freeform formats without removing tools or changing the shared definitions — `tests/oc_freeform.rs::oc_session_model_request_advertises_only_supported_freeform_formats` (adapted: Telchar's freeform tools are execute (text) and patch (lark), offered to a GPT model; the formats come from the model's capabilities.freeform)
- P tags every Session request kind on http.request and http.response — `tests/oc_http_hooks.rs::oc_tags_every_session_request_kind_on_http_request_and_http_response` (adapted: `Plugin::http_request`/`http_response` with a `RequestScope`)
- P sends a kept request's original body and a replaced request's new body — `tests/oc_http_hooks.rs::oc_sends_a_kept_requests_original_body_and_a_replaced_requests_new_body` (adapted: the hook gets the `reqwest::Request`)
- P keeps hook edits to a tool schema out of later requests — `tests/oc_context_hooks.rs::oc_keeps_hook_edits_to_a_tool_schema_out_of_later_requests`
- P offers the WebSocket executor alongside HTTP hooks and routes the WebSocket hooks — `tests/oc_http_hooks.rs::oc_offers_the_websocket_executor_alongside_http_hooks_and_routes_the_websocket_hooks` (adapted: a scripted `Connector`; the hooks ride on the provider)

**`session-model-request.test.ts`**

- P replaces unsupported user media with a visible error — `tests/oc_requests_backlog2.rs::oc_model_request_replaces_unsupported_user_media_with_a_visible_error`
- P replaces unsupported media nested in tool results — `tests/oc_requests_backlog2.rs::oc_model_request_replaces_unsupported_media_nested_in_tool_results`
- P replaces images xAI cannot decode and keeps png, jpeg and webp — `tests/oc_image_eviction.rs::oc_replaces_images_xai_cannot_decode_and_keeps_png_jpeg_and_webp` (adapted: a replaced tool-result image's note joins the result's text)
- P preserves supported media — `tests/oc_requests_backlog2.rs::oc_model_request_preserves_supported_media` (adapted: the same messages compare equal (no object identity))
- P returns the same messages when nothing is unsupported — `tests/oc_requests_backlog2.rs::oc_model_request_preserves_supported_media` (adapted: the same messages compare equal (no object identity))
- P rebuilds only messages with unsupported media — `tests/oc_requests_backlog2.rs::oc_model_request_rebuilds_only_messages_with_unsupported_media`
- P preserves images below the trigger — `tests/oc_image_eviction.rs::oc_images_below_the_trigger_are_kept`
- P replaces oldest images until the retained payload reaches the target — `tests/oc_image_eviction.rs::oc_oldest_images_are_replaced_down_to_the_target`
- P keeps the replaced prefix stable as new images arrive, so the prompt cache survives — `tests/oc_image_eviction.rs::oc_the_replaced_prefix_stays_stable_as_images_arrive`
- P replaces images nested in tool results — `tests/oc_image_eviction.rs::oc_images_in_tool_results_are_replaced` (the note joins the result's text)

**`session-model-transport-live.test.ts`**

- P continues a real Responses connection with only the appended input — `tests/websocket_session.rs` (one connection for the whole turn (see also telchar-ai src/parity_ws.rs))
- D clears a rejected continuation and keeps one provider request per attempt — other: WebSocket edge cases are covered at the provider layer (telchar-ai/src/parity_ws.rs) or not reproduced
- P reuses one real connection with handshake headers and ping/pong — `tests/websocket_session.rs` (one connection for the whole turn (see also telchar-ai src/parity_ws.rs))
- P closes a real active connection on cancellation — `tests/websocket_session.rs` (one connection for the whole turn (see also telchar-ai src/parity_ws.rs))
- D poisons a real connection after an unsupported binary frame · closes a real connection after an oversized frame · falls back once after a real rejected upgrade — other: WebSocket edge cases are covered at the provider layer (telchar-ai/src/parity_ws.rs) or not reproduced

**`session-model-transport.test.ts`**

- D exposes response metadata once the lazy connection opens · commits checkpoints only after successful outer completion · selects the connection from the handshake and reopens when it changes · sends the frame the send tap returns and observes the frame the receive tap returns · does not carry a checkpoint across physical connection rotation · clears a rejected checkpoint before the runner retries full · rotates after the provider rejects the connection generation · closes the connection after a provider error frame so the next call reconnects — other: WebSocket connection pool internals (affinity, rotation, poisoning); the provider layer covers the protocol in telchar-ai/src/parity_ws.rs
- P reuses one physical connection for sequential Session calls — `tests/websocket_session.rs` (one physical connection for sequential calls)
- D serializes concurrent calls for one Session · isolates connections and permits concurrency across Sessions · cancels a queued call without affecting the active exchange · closes the connection when an active exchange is interrupted · classifies active and queued close (observed: %s) ×2 · times out a hanging connect and falls back to http · times out an idle accepted request and poisons its socket · disables the idle timeout when chunkTimeout is false · closes a newly opened connection when request creation is interrupted · closes a connection returned after its owner closes during setup · falls back when connection setup fails and keeps the Session on HTTP · keeps the Session on HTTP after repeated mid-stream socket losses · falls back to HTTP after close code 1009 and keeps the Session on HTTP · preserves ${fromConnection ? "connection" : "error"} HTTP context on an ambiguous send failure without fallback ×2 · rotates when refreshed authorization changes handshake affinity · rotates when the connection exceeds its requested age limit · poisons a socket that receives data while idle · buffers a synchronous burst of frames larger than any fixed capacity · poisons unsupported binary frames after provider observation · closes individual and all owned connections · closes owned connections when the Location scope ends · records metadata-only lifecycle metrics — other: WebSocket connection pool internals (affinity, rotation, poisoning); the provider layer covers the protocol in telchar-ai/src/parity_ws.rs

**`session-native.test.ts`**

- D reads pre-2.0.15 checkpoint media without rewriting the stored payload · reads mixed legacy and current media without overriding an existing asset · loads and replays a pre-v2.1 providerContext checkpoint with pre-2.0.15 media — storage-model: legacy checkpoint and media formats (Telchar's native windows are new)
- P a native window round-trips tools, opaque checkpoints and binary media through JSON — `../telchar-ai/src/compaction_tests.rs::oc_native_window_round_trips_tools_checkpoints_and_media_through_json` (adapted: serde of the window's messages)
- P advances the native instruction epoch and omits superseded chronological updates after durable replay and provider switches — `tests/oc_native_backlog3.rs::oc_native_advances_the_instruction_epoch_and_omits_superseded_updates` (adapted: instructions are the project's AGENTS.md; the replay is a resume from the store, the switch one to another model)
- P falls back to an earlier compatible native or local checkpoint — `tests/oc_native_compaction.rs::oc_native_falls_back_to_an_earlier_compatible_checkpoint` (adapted: on resume with another model)
- D skips a malformed native window and replays the history before it — storage-model: records are typed: a window that does not decode is not a native record

</details>

<details><summary>Snapshots and undo (15 of 15)</summary>


**`session-diff.test.ts`**

- P diffs the busy period containing a user message and ranges across later turns — `tests/oc_session_diff.rs::oc_diffs_the_turn_containing_a_prompt_and_ranges_across_later_turns` (adapted: no steers, so every prompt is its own busy period; prompts are named by record number; no fork or location-switch half)

**`session-revert.test.ts`**

- P undoes and restores a file rename without losing either path — `tests/runner_parity.rs::oc_session_revert_undoes_and_restores_a_file_rename_without_losing_either_path` (adapted: the rename is a patch move, since undo restores what Telchar's tools changed, D111)

**`snapshot.test.ts`**

- D keeps lazy repository discovery after the first caller is interrupted — effect-internal: lazy discovery, cross-process capture, availability transforms
- P captures and restores Location-scoped changes — `tests/oc_snapshot_backlog.rs::oc_snapshot_captures_and_restores_only_the_selected_paths` (adapted: the files the turn's tools changed are the checkpoint's scope, D111)
- D recovers from a corrupt index and ignores a stale index lock — deliberate: undo keeps copies of the files Telchar's tools change, with no git index to corrupt or lock (D111)
- D captures concurrently from independent processes — effect-internal: lazy discovery, cross-process capture, availability transforms
- P captures a Location in a directory whose name starts with two dots — `tests/oc_snapshot_backlog.rs::oc_snapshot_captures_a_root_whose_name_starts_with_two_dots`
- P captures and restores a Location opened through a symlinked path — `tests/oc_snapshot_backlog.rs::oc_snapshot_captures_and_restores_a_root_opened_through_a_symlink`
- D captures a Location opened with different letter case — platform: Windows only (case-insensitive paths); OpenCode skips it elsewhere
- P restores many files from several trees and removes paths absent from them — `tests/oc_snapshot_backlog.rs::oc_snapshot_restores_files_from_several_trees_and_removes_absent_ones` (adapted: one undo per turn, newest first, each from the turn's own copies)
- P restores and diffs a selection too long for one command line — `tests/oc_snapshot_backlog.rs::oc_snapshot_restores_and_diffs_a_selection_too_long_for_one_command_line` (adapted: the diff is of the turn's start and end)
- F restores the other files when removing one path fails — `tests/oc_snapshot_backlog.rs::oc_snapshot_restores_the_other_files_when_removing_one_fails` (the first added file that could not be removed stopped the restore, so the files after it kept the turn's changes; the others are now restored, and the file that couldn't be removed isn't counted as restored)
- D applies availability transforms — effect-internal: lazy discovery, cross-process capture, availability transforms
- D treats capture outside Git as unavailable — deliberate: undo uses no git at all, so it works in any folder (D111)
- D isolates snapshot indexes by canonical Git worktree — deliberate: checkpoints are kept per session, not per Git worktree, and hold only the files Telchar's tools changed (D111)

</details>

<details><summary>Sessions and their store (308 of 308)</summary>


**`bus-session-routing.test.ts`**

- D delivers workspace-only moves to both owners without duplicating same-location moves · routes forks through their parent before the child exists · routes existing Sessions without changing public events or global delivery · applies the same routing to typed and multi-type subscriptions · snapshots routing across creation and moves for slow subscribers · routes a cold Session deletion before its projector removes ownership · preserves routing through a batch that moves and deletes a Session · does not change ownership when single or batched moves roll back · updates cached ownership on silent replay and filters published replay — storage-model: OpenCode's event bus routing of sessions between Locations

**`plugin/session-compact.test.ts`**

- P Effect plugins can admit session compaction — `tests/oc_plugin_session.rs::oc_plugins_can_admit_session_compaction` (adapted: `Host::compact`; it waits in the store for the session's next step (Telchar has no inbox))
- P Promise plugins can admit session compaction — `tests/oc_plugin_session.rs::oc_an_admitted_compaction_runs_at_the_sessions_next_step` (adapted: one Rust API; checks the default delivery and that the session runs it)

**`plugin/session-instructions.test.ts`**

- P Effect plugins can put, list, and remove session instruction entries seen by the next model request — `tests/oc_plugin_session.rs::oc_plugins_put_list_and_remove_session_instruction_entries_seen_by_the_next_model_request` (adapted: `Host::put_instruction`, `list_instructions`, `remove_instruction`)
- P Promise plugins can put, list, and remove session instruction entries seen by the next model request — `tests/oc_plugin_session.rs::oc_plugins_remove_an_instruction_entry_before_the_session_runs_again` (adapted: one Rust API)

**`plugin/session-list.test.ts`**

- P Effect plugins list sessions with the same pages as Core — `tests/oc_plugin_session.rs::oc_plugins_list_sessions_in_pages` (adapted: `Host::list`; the cursor carries its query)
- P Promise plugins list sessions and follow cursors — `tests/oc_plugin_session.rs::oc_plugins_list_sessions_and_follow_cursors`

**`plugin/session-remove.test.ts`**

- P Effect plugins can remove sessions and their children — `tests/oc_plugin_session.rs::oc_plugins_can_remove_sessions_and_their_children`
- P Promise plugins can remove sessions and their children — `tests/oc_plugin_session.rs::oc_removing_a_session_leaves_only_the_unrelated_ones_listed` (adapted: one Rust API)

**`session-activation.test.ts`**

- D runs prompt hooks from a cold Location before admitting a prompt · resolves plugin commands from a cold Location — client-server: cold Location activation

**`session-archive.test.ts`**

- P archives and unarchives through one durable event each — `tests/oc_session_archive.rs::oc_session_archives_and_unarchives` (adapted: kept as session meta; archiving twice keeps the first time)
- P filters listed sessions by archive state — `tests/oc_session_archive.rs::oc_session_lists_filter_by_archive_state`
- P rejects an unknown session — `tests/oc_session_archive.rs::oc_session_archiving_rejects_an_unknown_session`

**`session-create.test.ts`**

- D preserves the project canonical directory when creating a session in another clone · repeat Session.create on the same location spawns no git · follows the directory's project identity established after creation · does not adopt nested repositories or sessions in another workspace — client-server: project identity across clones/workspaces
- P persists a missing title until one is generated or supplied — `tests/oc_sessions_backlog.rs::oc_session_create_keeps_a_missing_title_unset_until_one_is_supplied` (adapted: store rows, no create event)
- P creates a fresh projected session when the ID is omitted — `tests/oc_sessions_backlog.rs::oc_session_create_makes_a_fresh_session_each_time`
- F stores a trailing-slash directory in the same session list — `tests/oc_sessions_backlog.rs::oc_session_create_stores_a_trailing_slash_directory_in_the_same_list` (a session started in `dir/` was stored under `dir/`, so the list for `dir` did not show it)
- D returns the original session when the ID is retried — client-server: sessions are created by the process that runs them, with a fresh ID; no client retries a create with its own ID
- D stores supplied immutable create attributes · stores creation metadata and inherits it through children and forks — storage-model: immutable create attributes and creation metadata
- P stores permission rules, inherits them through children and forks, and replaces them — `tests/oc_session_permissions.rs::oc_session_stores_permission_rules_inherits_them_through_children_and_forks_and_replaces_them` (adapted: kept as session meta; the rules only restrict)
- P inherits location from an existing parent when omitted — `tests/oc_sessions_backlog.rs::oc_session_create_gives_a_child_its_parents_directory` (adapted: a subagent's child session)
- D rejects child creation when the parent does not exist — client-server: child sessions are created only by the subagent tool of a running parent, so there is no create call naming a missing parent
- P filters root sessions before applying the page limit — `tests/oc_sessions_backlog.rs::oc_session_list_filters_root_sessions_before_the_newest` (adapted: the list has no page limit; roots are filtered in the query)
- P orders sessions by their latest prompt — `tests/oc_sessions_backlog.rs::oc_session_list_orders_sessions_by_their_latest_prompt`
- P filters direct child sessions by parent ID — `tests/oc_sessions_backlog2.rs::oc_session_list_filters_direct_child_sessions_by_parent` (adapted: the list with children, filtered by parent as the session tree is)
- P filters project sessions by subpath — `tests/oc_session_list.rs::oc_session_filters_project_sessions_by_subpath` (adapted: the subpath is the folder under the project root a session started in)
- P forks a session by replaying a durable fork event into copied projected rows — `tests/oc_session_fork.rs::oc_session_forks_a_session_into_copied_history` (adapted: records copied, not an event replayed)
- P queues a fork notice after copied history and before the first prompt — `tests/oc_session_fork.rs::oc_session_queues_a_fork_notice_before_the_first_prompt`
- P keeps a fork untitled when its parent is untitled — `tests/oc_session_fork.rs::oc_session_keeps_a_fork_untitled_when_its_parent_is_untitled`
- D replays a fork with stable projected identities — storage-model: a fork copies records with their sequence numbers; there is no event to replay
- P inherits instruction entries when forking — `tests/oc_session_fork.rs::oc_session_inherits_instruction_entries_when_forking` (attached context)
- P does not copy a running assistant into a fork — `tests/oc_session_fork.rs::oc_session_does_not_copy_a_running_assistant_into_a_fork`
- P copies only settled shell messages into forks — `tests/oc_session_shell.rs::oc_session_copies_only_settled_shell_messages_into_forks` (a running command is not in the log yet)
- P rejects forking an empty session — `tests/oc_session_fork.rs::oc_session_rejects_forking_an_empty_session`
- P forks before the selected boundary message — `tests/oc_session_fork.rs::oc_session_forks_before_the_selected_boundary_message` (a message is its record sequence number)
- D returns the existing Session when one ID is reused with different create arguments · returns one recorded session to concurrent exact retries — client-server: sessions are created by the process that runs them, with a fresh ID; no client retries a create with its own ID
- D returns the current Session projection after updates · persists creation through the current created event · persists caller-ID creation through the existing created event · includes current creation rows in the Session event stream · replays one prompt lifecycle into a fresh target database · does not mask unrelated created projector defects — storage-model: projector created events and replay
- P runs a shell command and projects the started/ended shell message — `tests/oc_session_shell.rs::oc_session_runs_a_shell_command_in_the_session_environment` (adapted: the notification, not a projected shell message)
- P still emits shell ended for a failing command — `tests/oc_session_shell.rs::oc_session_still_records_a_failing_command`
- P switches the selected agent through the durable Session event — `tests/oc_sessions_backlog.rs::oc_session_switches_keep_the_selected_agent_and_model` (adapted: the stored selection; no switch event or message)
- D rejects an agent switch for a missing Session — storage-model: a session's row is written with its first message; a switch before then stays with the live session, so a switch names no stored session to reject
- P switches the selected model through the durable Session event — `tests/oc_sessions_backlog.rs::oc_session_switches_keep_the_selected_agent_and_model` (adapted: the stored selection; no switch event or message)
- D ignores a model switch when the selected model is unchanged · treats an omitted variant as the default variant — storage-model: a switch rewrites the stored selection; there are no switch events to deduplicate
- D rejects a model switch for a missing Session — storage-model: a session's row is written with its first message; a switch before then stays with the live session, so a switch names no stored session to reject
- D exports only settled projected messages · imports only settled projected messages — storage-model: only settled records are ever stored (a step is recorded once its stream ends), so export and import carry nothing unsettled
- D imports projected messages and reserves their aggregate sequence — storage-model: aggregate sequences, watermarks and bound-parameter limits
- P rejects an existing session ID without changing its transcript — `tests/oc_sessions_backlog.rs::oc_session_import_rejects_an_existing_id_without_changing_it`
- D clamps imported busy and viewed watermarks to their idle transition · imports a long transcript in statements under 100 bound parameters — storage-model: aggregate sequences, watermarks and bound-parameter limits

**`session-environment.test.ts`**

- P stores replacement snapshots by session — `src/tool/shell.rs::oc_session_environment_stores_replacement_snapshots_by_session`

**`session-instructions.test.ts`**

- P injects AGENTS.md files above a read, excludes the Location root, and dedups across reads — `tests/oc_session_nearby.rs::oc_session_injects_agents_files_above_a_read_once`
- P falls back to CLAUDE.md above a read where a directory has no AGENTS.md — `tests/oc_session_nearby.rs::oc_session_falls_back_to_claude_md_above_a_read`
- P does not re-inject paths already recorded in durable session history — `tests/oc_session_nearby.rs::oc_session_does_not_reinject_paths_in_the_stored_history` (the message is its own ledger)
- P discovers AGENTS.md on a directory listing, including the listed directory's own, and dedups with a later file read — `tests/oc_session_nearby.rs::oc_session_discovers_agents_files_on_a_directory_listing`
- P re-injects nested instructions dropped from history by compaction — `tests/oc_session_nearby.rs::oc_session_reinjects_nested_instructions_dropped_by_compaction`
- P listing the Location root directory injects no instructions — `tests/oc_session_nearby.rs::oc_session_listing_the_working_directory_injects_nothing`
- P loads instructions directly without a read — `tests/oc_sessions_backlog2.rs::oc_session_instructions_load_directly_without_a_read` (adapted: the files read and rendered as the instruction source renders them)
- D toLLMMessages does not forward synthetic metadata to the provider — storage-model: synthetic metadata stripping

**`session-list.test.ts`**

- D pages through the filtered store results in both directions · returns 50 sessions when no limit is given · rejects an invalid cursor — storage-model: cursor paging of the session list (Telchar lists in full)

**`session-log.test.ts`**

- D replays public session events and marks synced at the aggregate watermark · continues with live public events when following · fails with NotFound for an unknown session · reads across undecodable gaps in aggregate order and marks the true log position · completes with a bare synced marker for a migrated Session with no event sequence — storage-model: public session event log replay

**`session-move.test.ts`**

- D moves through the bound service without depending on the Session facade · delegates to the provided move service · moves an idle session from ${broken ? "broken" : "healthy"} source configuration ×2 · recovers an idle session from an unreadable source directory · uses the ${broken ? "broken" : "healthy discovery-disabled"} selected instance rather than the default Location ×2 · does not recover or enqueue a move when the ${interrupt} interrupts the probe ×2 · does not recover if execution starts during the source probe · recovers a missing source without initializing its instance and retains destination workspace identity · allows inbox cancellation during a source probe and rejects stale ${changed} recovery ×2 · rejects an unavailable destination before admitting the move · applies a move immediately when the source directory no longer exists · defers an active move when the source directory no longer exists · keeps a moved session out of its former directory's new identity — deliberate: session.rs: no moving sessions between Locations

**`session-owned.test.ts`**

- D owns state changes and message reads without caller services or Location acquisition · acquires Location only for new prompt preparation and persists before waking · keeps the first admission across handles, including delivered retries and identity conflicts · reads fresh placement through an existing handle after a projected move · activates skills through detached handles using fresh placement and ambient publication context · checks Session existence before skill lookup and leaves missing activations untouched · publishes skills before detached resumes and owns those resumes in the host scope · keeps prompt wakes independent of shell work across handles · mutates only this handle's pending inbox and preserves public conflict tags · joins same-ID resumes without transferring execution ownership to a cancelled caller · keeps preparation interruptible without admitting input or committing a staged revert · selects the destination's snapshot service after a move · prepares repeatable input without admitting it · captures snapshots when staging and restores them when clearing · captures the provided Inbox service when constructing Session · captures the host dependencies for detached commands · returns checked user and synthetic admissions and typed pending or delivered conflicts · checks the winner of concurrent admissions before returning it · exposes failed pending transitions as typed conflicts and rolls back their events · does not turn unrelated projector defects into conflicts — client-server: session handles, inbox ownership and Location placement

**`session-projector.test.ts`**

- D does not settle a pending manual compaction on an auto failure · loads legacy revert storage into canonical state · projects staged, cleared, and committed reverts · orders projected messages and context by durable aggregate sequence · maps malformed persisted rows consistently while single-message lookup defects · checks session existence before resolving a missing message cursor · consumes the pending row and projects the message at promotion · projects durable context messages supported by the updater · rejects distinct creator events that reuse one projected message ID · projects retry state and clears it at the next step or execution terminal · does not infer restart continuation from lifecycle history · records each execution's start, including a resume after shutdown · updates only the newest incomplete assistant projection · reads and replays native data stored under its pre-v2.1 names · merges tool result native data into the call's native data · projects ended and failed step terminal state · does not revive a stale incomplete assistant projection · bumps session time_updated on step lifecycle events · leaves a settled inline assistant message untouched when a new step starts — storage-model: OpenCode's event projector rows
- P hydrates media:&lt;hash> refs on message and inbox reads — `tests/oc_media_blob.rs::oc_blob_hydrates_media_refs_on_reads` (adapted: refs live in the session's records, not message and inbox rows)
- P replaces refs to missing blobs with an unavailable placeholder on read — `tests/oc_media_blob.rs::oc_blob_replaces_refs_to_missing_blobs_with_an_unavailable_placeholder`
- D names ref attachments in kept text without reading their blobs — storage-model: Telchar hydrates records on read; a compaction's kept text names media from the record's own type and name
- P keeps media inline unless experimental.media_blob is on — `tests/oc_media_blob.rs::oc_blob_keeps_media_inline_when_media_blob_is_off` (adapted: `media.blob` is on by default, off with `false`)
- P stores media once and refs it from inbox, message, and tool rows when experimental.media_blob is on — `tests/oc_media_blob.rs::oc_blob_stores_media_once_and_refs_it_from_messages_and_tool_results` (adapted: no inbox rows)
- D deletes a cancelled inbox row's blob refs and blobs — storage-model: OpenCode's inbox rows; Telchar has no inbox
- P deletes reverted messages' blob refs and the blobs only they referenced — `tests/oc_media_blob.rs::oc_blob_deletes_undone_turns_refs_and_the_blobs_only_they_referenced` (adapted: an undo stays redoable until a new message, so its blobs go then)
- P keeps a blob while a fork references it and deletes it with the last session — `tests/oc_media_blob.rs::oc_blob_keeps_a_blob_while_a_fork_references_it_and_deletes_it_with_the_last_session`
- P keeps a tool part's blob while a fork references it — `tests/oc_media_blob.rs::oc_blob_keeps_a_tool_results_blob_while_a_fork_references_it`
- D releases a tool's blob when a content update drops its ref — storage-model: Telchar's records are append-only; no content update rewrites a tool result
- D stores interleaved assistant parts in session_part by ordinal across out-of-order tool completions and forks · appends inline content after existing session_part rows when splitting an inline assistant row — storage-model: OpenCode's event projector rows
- P splits inline media out of a session_part tool row for offline blob backfills — `tests/oc_media_blob.rs::oc_blob_splits_inline_media_out_of_stored_records_for_offline_backfills` (adapted: `Store::migrate_media` / `telchar session migrate-media`)
- D keeps projecting into session_part rows a newer release wrote for an in-progress message · forks a settled message whose parts are in session_part with its content · keeps session_part rows when an older build left inline content on the same message — storage-model: OpenCode's event projector rows
- P stores a fork's copies of inline parent media as blobs and leaves the parent's rows inline — `tests/oc_media_blob.rs::oc_blob_stores_a_forks_copies_of_inline_parent_media_as_blobs_and_leaves_the_parent_inline`
- D copies inline parent media inline into a fork unless the parent's location stores media as blobs — client-server: per-Location media_blob settings; Telchar's store has one setting
- D reads a split message an older build added inline content to as its parts then that content · forks a split message an older build added inline media to · deletes a reverted message's session_part rows and the blobs only they referenced — storage-model: OpenCode's event projector rows
- P moves a legacy inline media message's rewritten content to session_part with its media as a blob — `tests/oc_media_blob.rs::oc_blob_moves_a_legacy_inline_media_message_into_a_blob` (adapted: no session_part rows; the record keeps its content)
- D forks and reads a long session in statements under 100 bound parameters · hydrates parts when envelope content is omitted or non-array, and fails to decode non-array content without parts · writes whole messages inline with experimental.part_rows off · reads the same reply when experimental.part_rows is switched on, off and on again mid-session — storage-model: OpenCode's event projector rows

**`session-prompt.test.ts`**

- D exposes the execution registry · delegates execution continuation through SessionExecution · delegates process-local interruption through SessionExecution · forwards interrupt continuation policy · delegates interruption without requiring a recorded Session — effect-internal: execution delegation
- D durably admits one user message before transcript promotion — storage-model: inbox admission before promotion
- P commits a staged revert before admitting a new prompt — `tests/oc_sessions_backlog2.rs::oc_session_prompt_commits_an_undo_before_admitting_a_new_prompt` (adapted: an undo hides its turn at once and can be redone until the next prompt, which commits it)
- D holds synthetic input behind a staged revert and discards it when committed — deliberate: an undo applies at once and there is no inbox of synthetic input to hold behind it
- P resolves attachment MIME before admission — `tests/oc_sessions_backlog2.rs::oc_session_prompt_resolves_attachment_mime` (adapted: a data URL taken as media)
- D materializes selected source file content — client-server: a text file is read into the prompt by the front end (the TUI's `@file#L1-L2` mentions read a line range), not attached as content
- P materializes directories as directory attachments — `tests/oc_sessions_backlog2.rs::oc_session_prompt_materializes_directories_as_directory_attachments` (adapted: `Session::attach_local`, as the front ends attach a path)
- P materializes local image content before admission — `tests/oc_sessions_backlog2.rs::oc_session_prompt_materializes_local_image_content` (adapted: `Session::attach_local`)
- P admits captured image bytes with their source path after the source disappears — `tests/oc_sessions_backlog2.rs::oc_session_prompt_admits_captured_image_bytes_after_the_source_disappears`
- P stores media refs at admission when the session's config enables media_blob — `tests/oc_media_blob.rs::oc_blob_stores_media_refs_at_admission_when_config_enables_media_blob`
- P forks a session's inline media into blobs when its location enables media_blob — `tests/oc_media_blob.rs::oc_blob_stores_a_forks_copies_of_inline_parent_media_as_blobs_and_leaves_the_parent_inline` (adapted: the store's setting, not the location's)
- D forks inline media inline when the parent's location doesn't enable media_blob, whatever the caller's — client-server: per-Location media_blob settings; Telchar's store has one setting
- D forks and imports with media inline when the location's instance can't boot — client-server: Location instances that fail to boot
- P records refs on import only for the blobs it took out of its own inline media — `tests/oc_media_blob.rs::oc_blob_records_refs_on_import_only_for_the_blobs_it_took_out_of_its_own_inline_media` (adapted: a carried-in ref reads as unavailable)
- P admits and imports media into blobs by default on a dev-channel server with no config — `tests/oc_media_blob.rs::oc_blob_media_blob_is_on_by_default` (adapted: Telchar has no release channels; on by default everywhere)
- P imports media into blobs only where the location enables media_blob — `tests/oc_media_blob.rs::oc_blob_imports_media_into_blobs_only_where_enabled` (adapted: the store's setting, not the location's)
- P normalizes large image content before validating persisted Base64 — `tests/oc_sessions_backlog2.rs::oc_session_prompt_normalizes_large_image_content` (adapted: the oversized image is re-encoded below the byte limit (OpenCode's photon gives an empty one))
- D passes images the resizer cannot decode through unchanged — deliberate: media is detected from its bytes and HEIC or AVIF is not taken as media (see `media::detect`), so there is no undecodable image to pass through
- P sniffs data URL content instead of trusting its declared MIME — `tests/oc_sessions_backlog2.rs::oc_session_prompt_sniffs_content_instead_of_trusting_its_declared_mime` (adapted: `media::detect` on the bytes)
- D rejects malformed base64 data URLs · rejects oversized inline attachments without echoing their bytes — client-server: a data URL is decoded by the front end that receives it (ACP refuses bad base64 as an invalid prompt), so none reaches the session; a local file over 20 MiB is refused by `media::attachment`
- D streams durable Session events after an aggregate sequence · resumes through a recorded message without appending another prompt · records distinct messages when the ID is omitted · returns the original recorded message when the ID is retried · reconciles an exact retry from the promoted message without admission history · ignores delivery when retrying a promoted message · wakes execution when an exact prompt retry recovers a committed message · keeps the first admission when one ID is reused with a different prompt · keeps the first admission's delivery mode when one ID is reused with another · returns one recorded message to concurrent exact retries · promotes one message once under concurrent promotion attempts · reprojects pending inbox input without scheduling execution · rejects reuse of one globally unique message ID across sessions · rejects a prompt ID already used by visible Session history — storage-model: idempotent prompt admission and event streams
- D starts execution by default after recording the prompt · starts execution when resume is explicitly true · only records the prompt when resume is false — client-server: resume flag on the prompt API
- D keeps the first admission's metadata when one ID is reused with other metadata — storage-model: idempotent prompt admission and event streams
- D durably admits synthetic input before transcript promotion — storage-model: inbox admission before promotion
- D reconciles synthetic retries from the promoted message regardless of payload — storage-model: idempotent prompt admission and event streams
- D keeps queued input pending until the idle boundary · promotes prompt and synthetic steers in admission order — deliberate: session.rs: no steers or queues
- P fails for an unknown session — `tests/oc_sessions_backlog2.rs::oc_session_fails_for_an_unknown_session` (adapted: resuming a session the store does not have fails)
- D lists admitted work in admission order until promotion · lists an unhandled compaction until it is cancelled · cancels pending input and allows its ID to be admitted again · moves pending input between steer and queue delivery — deliberate: session.rs: no steers or queues

**`session-remove.test.ts`**

- P removes a session and its children — `tests/oc_sessions_backlog.rs::oc_session_remove_removes_a_session_and_its_children` (adapted: the store's rows, metadata (the environment) included)
- D removes unloaded sessions and children without initializing an instance — client-server: removal without an instance
- P fails when the session does not exist — `tests/oc_sessions_backlog.rs::oc_session_remove_reports_a_missing_session` (adapted: `delete` reports that it removed nothing)

**`session-runner-message.test.ts`**

- P background user shells enter model context only through their completion notification — `tests/oc_session_shell.rs::oc_session_user_shells_reach_the_model_only_through_their_notification`
- P omits empty assistant turns — `src/runner.rs::oc_session_message_omits_empty_assistant_turns`
- D maps every top-level Session message type — storage-model: maps OpenCode's stored message types
- D leaves out the recent context of a checkpoint that kept none — deliberate: compaction.rs: the kept tail stays as real messages
- P records a same-model effort switch as an effort update — `tests/oc_effort_switch.rs::oc_session_records_a_same_model_effort_switch_as_a_cache_preserving_effort_update` (adapted: through a session's stored update, not the lowering function)
- P maps the default variant and no variant to the model default effort — `tests/oc_effort_switch.rs::oc_session_maps_the_default_variant_and_no_variant_to_the_model_default_effort`
- P ignores switches that are not effort changes on the requested model — `tests/oc_effort_switch.rs::oc_session_ignores_switches_that_are_not_effort_changes_on_the_requested_model`
- D lowers text attachments after the prompt in one user message — client-server: a text file's content is put in the prompt by the front end that read it (the TUI's `@file` mentions), so the session has no text attachments to lower
- P lowers each prepared skill once before the prompt — `tests/oc_session_skill_mention.rs::oc_session_lowers_each_mentioned_skill_once_before_the_prompt`
- P does not inject skill content for reference-only attachments — `tests/oc_session_skill_mention.rs::oc_session_does_not_inject_skill_content_for_mere_references` (adapted: a reference is an @word that is not a mention)
- P decodes inline text attachment content — `tests/oc_sessions_backlog2.rs::oc_runner_message_restores_openai_encrypted_reasoning_metadata` (adapted: a Responses reasoning item, after a reload)
- P exposes admitted reference directory source paths in model context — `tests/oc_attachments.rs::oc_runner_message_exposes_admitted_reference_directory_source_paths_in_model_context` (adapted: the path and listing are their own text part)
- D preserves attachment order after the prompt — client-server: a text file's content is put in the prompt by the front end that read it (the TUI's `@file` mentions), so the session has no text attachments to lower
- P omits empty prompt text before an attachment — `tests/oc_sessions_backlog2.rs::oc_runner_message_preserves_attachment_order_after_the_prompt` (adapted: a directory and an image)
- F uses materialized image and PDF data as provider media — `tests/oc_sessions_backlog2.rs::oc_runner_message_omits_empty_prompt_text_before_an_attachment` (an attachment-only prompt stored an empty text part before its attachments, sent as an empty `input_text` to the Responses API or a leading blank line to Chat Completions; it is left out now)
- P exposes admitted local image source paths before provider media — `tests/oc_attachments.rs::oc_runner_message_exposes_admitted_local_image_source_paths_before_provider_media` (adapted: the announcement is part of the stored user message (`Session::prompt_attached`; the server's path attachments))
- P falls back to attachment names for invalid local source paths — `tests/oc_attachments.rs::oc_runner_message_falls_back_to_attachment_names_for_invalid_local_source_paths` (adapted: the media part keeps its name; directory attachments are a separate group)
- P does not add attachment location text for non-local provider media — `tests/oc_attachments.rs::oc_runner_message_does_not_add_attachment_location_text_for_non_local_provider_media`
- P deduplicates provider media while preserving durable attachment references — `tests/oc_attachments.rs::oc_runner_message_deduplicates_provider_media_while_preserving_durable_attachment_references` (adapted: the duplicate is left out of the stored user message)
- P preserves provider media with distinct labels or URI sources — `tests/oc_attachments.rs::oc_runner_message_preserves_provider_media_with_distinct_labels_or_uri_sources`
- P replays durable tool media into canonical tool messages without structured base64 — `tests/oc_sessions_backlog2.rs::oc_runner_message_uses_materialized_image_and_pdf_data_as_provider_media`
- P restores OpenAI encrypted reasoning metadata — `tests/oc_sessions_backlog2.rs::oc_runner_message_replays_durable_tool_media_without_structured_base64` (adapted: after a reload, the image goes back once, as media)
- D replays flat state under an OpenCode hosted model's route key — cloud: OpenCode hosted model route key
- D retries a failed stream from its last local call that ran — deliberate: runner.rs: tools run after the stream ends, a failed stream is retried from the prompt
- P omits unfinished reasoning from an interrupted assistant message — `src/runner.rs::oc_session_message_omits_reasoning_only_assistant_turns`
- P drops model-scoped continuation metadata after a model switch but keeps hosted result payloads — `src/session.rs::oc_session_message_drops_model_scoped_continuation_metadata_after_a_model_switch_but_keeps_hosted_result_payloads` (adapted: state is stamped with the model that made it and dropped on another)
- P preserves provider metadata for a catalog alias with a different API model ID — `src/session.rs::oc_session_message_preserves_provider_metadata_for_a_catalog_alias_with_a_different_api_model_id`
- P drops assistant text provider state across model changes, aborts, and provider failures — `src/session.rs::oc_session_message_drops_assistant_text_provider_state_across_model_changes_aborts_and_provider_failures` (adapted: an aborted step keeps nothing in Telchar, so only model changes and failed streams are checked)
- D replays tools migrated from V1, which never recorded when they ran — storage-model: V1-migrated tool rows
- P preserves assistant text provider state for the same model — `src/session.rs::oc_session_message_preserves_assistant_text_provider_state_for_the_same_model`

**`session-runner-recorded.test.ts`**

- D executes one recorded prompt through the recorded HTTP transport — other: OpenCode's recorded-HTTP transport harness (Telchar replays recordings in telchar-ai/src/replay_tests.rs)

**`session-runner-retry.test.ts`**

- P stops retrying transport timeouts after three attempts — `src/retry.rs::oc_session_retry_stops_retrying_transport_timeouts_after_three_attempts`
- P keeps the general allowance for other transient failures — `src/retry.rs::oc_session_retry_keeps_the_general_allowance_for_other_transient_failures`
- P keeps retrying an unreachable host for an hour with gaps of at most 30 seconds — `src/retry.rs::oc_session_retry_keeps_retrying_an_unreachable_host_for_an_hour_with_gaps_of_at_most_30_seconds`
- P keeps a refused connection on the general allowance — `src/retry.rs::oc_session_retry_keeps_a_refused_connection_on_the_general_allowance`
- P doesn't spend the general allowance on an unreachable host — `src/retry.rs::oc_session_retry_doesnt_spend_the_general_allowance_on_an_unreachable_host`
- P doesn't replay a call whose response was cut off by the network going down — `src/retry.rs::oc_model_retry_one_shot_doesnt_replay_a_call_cut_off_by_the_network_going_down`
- F names the network when the provider's host can't be reached — `src/retry.rs::oc_session_runner_retry_names_the_network_when_the_providers_host_cant_be_reached` (an unreachable host failed the turn with reqwest's text; the error now names the host and the network (a refused connection keeps its own text))

**`session-runner-tool-events.test.ts`**

- P local tool success serializes media base64 once through canonical content — `tests/oc_sessions_backlog2.rs::oc_tool_success_stores_media_base64_once` (adapted: the stored records hold the image once)
- D provider-executed success derives content and retains provider result state · commits a hosted tool result when cancellation races with the aggregate lock — storage-model: OpenCode's tool event publisher and projector; Telchar stores a hosted call and its result as one part carrying the provider's payload
- D interrupted progress metadata remains in the terminal failure snapshot — storage-model: progress/failure snapshots of OpenCode's tool parts
- D interrupted subagent failures expose their existing child session to the model · interrupted non-subagent failures do not expose their progress session IDs — deliberate: subagents run to completion inside the tool call and an interrupt drops the turn, so no interrupted subagent result is recorded
- D local failure metadata completes the progress snapshot · failure snapshot retains canonical progress above the default byte limit · failure before progress omits partial output fields — storage-model: progress/failure snapshots of OpenCode's tool parts
- D provider metadata is flattened using the route key · reasoning state from start, empty delta, and end is merged — storage-model: provider metadata flattening and reasoning-state merging in event rows
- D publishes the trailing ${kind} chunk while the provider is paused ×2 · batches text deltas and flushes pending text before the terminal event · publishes batched deltas before the next block starts · retains new chunks and orders text-end behind an in-flight timer publication · batches reasoning deltas and flushes pending reasoning before the terminal event — storage-model: event batching/publishing order of the projector
- D authoritative end values replace accumulated deltas in the durable ended events — storage-model: provider metadata flattening and reasoning-state merging in event rows
- D tool input deltas are accumulated without being published — storage-model: event batching/publishing order of the projector
- D provider-executed tool metadata is flattened using the route key — storage-model: OpenCode's tool event publisher and projector; Telchar stores a hosted call and its result as one part carrying the provider's payload
- D binary failure emits no success event — storage-model: binary failure events
- D success event data can carry provider-executed native data — storage-model: OpenCode's tool event publisher and projector; Telchar stores a hosted call and its result as one part carrying the provider's payload
- D step start waits for the pending start snapshot · step finish records settlement without publishing step ended — storage-model: event batching/publishing order of the projector
- P content-filter finish retains failure evidence until step closeout — `tests/oc_runner.rs::oc_session_settles_a_local_tool_before_a_content_filter_failure` (adapted: the tool's result is kept and the step fails)
- P content-filter finish preserves partial streamed text and never ends the step successfully — `tests/oc_sessions_backlog.rs::oc_session_content_filter_keeps_partial_text_and_fails_the_step`
- P content-filter failure explains the refusal when the provider gives a reason — `src/runner.rs::oc_content_filter_failure_explains_the_refusal`

**`session-stats.test.ts`**

- P aggregates activity and tool reliability without reading message payloads outside the range — `tests/oc_sessions_backlog2.rs::oc_stats_aggregates_activity_and_tool_reliability_over_a_range` (adapted: Telchar's step and tool records; no unfinished calls are stored, and a fork's copied history is its own)
- D counts tool calls in both session_part rows and inline content an older build left on one message · aggregates compaction usage across more than 100 sessions under the 100-parameter limit — storage-model: OpenCode's part-row layouts and parameter limits

**`session-store.test.ts`**

- D lists by updated time and ID with exclusive two-item pages in either direction — storage-model: OpenCode's message paging and part-row hydration
- P searches titles case-insensitively beyond ASCII and keeps LIKE wildcard semantics — `tests/oc_session_list.rs::oc_session_searches_titles_case_insensitively_beyond_ascii_and_keeps_like_wildcard_semantics`
- D pages messages by durable sequence, not timestamp or ID, and scopes cursor lookup · hydrates and settles assistant messages across session_part rows and legacy inline content rows · lastAssistantAfter returns the newest completed error-free assistant after the boundary with parts hydrated · lastAssistantAfter pages past more than twenty incomplete or errored assistant messages · lastAssistantAfter returns undefined without a qualifying assistant after the boundary — storage-model: OpenCode's message paging and part-row hydration

**`session-system-prompt.test.ts`**

- P renders the default system prompt instructions — `tests/oc_sessions_backlog.rs::oc_session_system_prompt_renders_the_default_instructions`

**`session-usage.test.ts`**

- P prices the tokens from the catalog when the endpoint reports no cost — `tests/oc_runner_backlog.rs::oc_session_prices_the_tokens_when_the_endpoint_reports_no_cost`
- P records the cost the endpoint reports instead of the catalog price — `tests/oc_runner_backlog.rs::oc_session_records_the_cost_the_endpoint_reports_over_the_catalog_price`
- P keeps a reported zero cost, as for a request a subscription covered — `tests/oc_runner_backlog.rs::oc_session_keeps_a_reported_zero_cost`

**`session-view.test.ts`**

- P copies the latest idle time without changing session recency — `tests/oc_session_view.rs::oc_session_view_copies_the_latest_idle_time_without_changing_session_recency` (adapted: read state is session meta; a user abort is recorded by the local server)
- P keeps a newer completion unread when the viewed watermark is stale — `tests/oc_session_view.rs::oc_session_view_keeps_a_newer_completion_unread_when_the_viewed_watermark_is_stale`
- P rejects an unknown session — `tests/oc_session_view.rs::oc_session_view_rejects_an_unknown_session`
- P replays viewed state into a fresh database — `tests/oc_session_view.rs::oc_session_view_keeps_viewed_state_when_the_store_is_reopened` (adapted: no event replay; reopening the store keeps it)

**`session-wait.test.ts`**

- D delegates to SessionExecution.awaitIdle — effect-internal: awaitIdle delegation

</details>

<details><summary>Tool: read (82 of 82)</summary>


**`tool-read-filesystem.test.ts`**

- P {input.name} ×15 — `tests/oc_tools.rs::oc_read_text_serialization`
- P applies the default line limit to small files at physical line boundaries — `src/tool/read.rs::oc_read_applies_the_default_line_limit_at_physical_line_boundaries`
- P applies the byte limit to the returned content of small files — `src/tool/read.rs::oc_read_applies_the_byte_limit_to_the_returned_content`
- P reads extensionless and renamed GIFs as images — `src/tool/read.rs::oc_read_reads_extensionless_and_renamed_gifs_as_images`
- D preserves the environment not-found error — client-server: Environment not-found error
- P returns a listing when read reports a directory — `src/tool/read.rs::oc_read_returns_a_listing_for_a_directory`
- P reads malformed UTF-8 lossily and still rejects null-byte binary content — `tests/oc_tools.rs::oc_read_reads_malformed_utf8_lossily_and_rejects_binary`
- P reads text despite a binary-associated extension — `tests/oc_tools.rs::oc_read_reads_text_despite_a_binary_extension`
- P lists unresolved symlinks, including broken and escaping links — `src/tool/read.rs::oc_read_lists_unresolved_symlinks_including_broken_and_escaping_links`
- P reads a symlinked directory as a listing — `src/tool/read.rs::oc_read_reads_a_symlinked_directory_as_a_listing`
- P returns the last lines when the offset is past the end — `tests/oc_tools.rs::oc_read_returns_the_last_lines_when_the_offset_is_past_the_end`
- P returns the last lines of a file larger than the first chunk when the offset is past the end — `tests/oc_tools.rs::oc_read_returns_the_last_lines_of_a_large_file_past_the_end`
- P starts a negative offset that many lines before the end — `tests/oc_tools.rs::oc_read_starts_a_negative_offset_that_many_lines_before_the_end`
- P starts a negative offset from the end of a file larger than the first chunk — `tests/oc_tools.rs::oc_read_starts_a_negative_offset_from_the_end_of_a_large_file` (without the 300 KB last-line case)
- P reads the end of a file many chunks long — `tests/oc_tools.rs::oc_read_reads_the_end_of_a_file_many_chunks_long`
- P rejects a negative offset for a directory — `src/tool/read.rs::oc_read_negative_directory_offset_error`
- P pages text with one-based offsets — `tests/oc_tools.rs::oc_read_pages_text_with_one_based_offsets`
- P truncates long lines — `tests/oc_tools.rs::oc_read_truncates_long_lines`
- P enforces line and byte budgets with continuation offsets — `src/tool/read.rs::oc_read_enforces_line_and_byte_budgets_with_continuation_offsets` (adapted: the file is read whole, so there are no read ranges to count)
- P sorts and pages directory entries — `src/tool/read.rs::oc_read_sorts_and_pages_directory_entries`
- P stops checking for null bytes after the requested page — `src/tool/read.rs::oc_read_stops_checking_for_null_bytes_after_the_requested_page`
- P ignores a NUL after a chunked page but rejects it for a past-end offset — `src/tool/read.rs::oc_read_ignores_a_nul_after_a_page_but_rejects_it_for_a_past_end_offset`
- D keeps a split byte order mark in a past-end tail and strips it at a negative offset — deliberate: only a file's leading byte order mark is dropped; one starting a later line is text at any offset (OpenCode's chunked decoder also drops it where a chunk starts). Pinned by src/tool/read.rs::oc_read_keeps_a_byte_order_mark_that_is_not_at_the_start_of_the_file
- P checks skipped lines for null bytes — `src/tool/read.rs::oc_read_checks_skipped_lines_for_null_bytes`
- P reads page two after fetching more than the first 256KB range — `src/tool/read.rs::oc_read_reads_page_two_after_a_long_first_line` (adapted: the file is read whole, so a chunk boundary is any long first line)
- P reads after a newline at the first chunk boundary — `src/tool/read.rs::oc_read_reads_page_two_after_a_long_first_line` (adapted: the file is read whole, so a chunk boundary is any long first line)
- P preserves the media ingestion limit message — `src/tool/read.rs::oc_read_preserves_the_media_ingestion_limit_message`
- P reads PDFs as bounded media — `src/tool/read.rs::oc_read_pdfs_as_media`

**`tool-read.test.ts`**

- P registers, authorizes, and reads through the location filesystem — `src/tool/read.rs::oc_read_registers_authorizes_and_reads`
- P places read in Code Mode with full_codemode unless demoted to direct — `src/tool/read.rs::oc_read_code_mode_placement`
- P rejects a zero limit before reading — `src/tool/read.rs::oc_read_rejects_zero_limit_before_reading`
- P asks for external_directory approval before reading an external absolute path — `src/tool/read.rs::oc_read_asks_external_directory_before_external_read`
- P returns a small PNG as native media instead of durable base64 text — `src/tool/read.rs::oc_read_small_png_as_media`
- P preserves a PNG above the generic text limit as native media — `src/tool/read.rs::oc_read_png_above_text_limit_as_media`
- P returns the original image when the resizer is unavailable — `src/tool/read.rs::oc_read_original_image_when_resizer_unavailable`
- P drops undecodable image data from the outcome — `src/tool/read.rs::oc_read_drops_undecodable_image_data`
- P drops oversized images from the outcome when resizing is disabled — `src/media.rs::oc_image_drops_oversized_images_when_resizing_is_disabled, src/tool/read.rs::oc_read_drops_oversized_images_without_resizing`
- P resizes images to configured dimensions before returning media — `src/media.rs::oc_image_resizes_to_configured_dimensions, src/tool/read.rs::oc_read_resizes_images_to_configured_dimensions`
- P stores large opaque PNG screenshots as JPEG — `src/media.rs::oc_image_stores_large_opaque_png_screenshots_as_jpeg, src/tool/read.rs::oc_read_large_opaque_png_screenshots_as_jpeg`
- P keeps fitting PNGs that are small, transparent, or smaller than their JPEG — `src/media.rs::oc_image_keeps_fitting_pngs_that_are_small_transparent_or_smaller_than_their_jpeg, src/tool/read.rs::oc_read_keeps_fitting_pngs`
- P accepts PNG candidates at the exact base64 limit and skips them one byte below — `src/media.rs::oc_image_accepts_png_candidates_at_the_exact_base64_limit_and_skips_them_one_byte_below, src/tool/read.rs::oc_read_png_candidates_at_base64_limit`
- P drops images that cannot fit max base64 bytes after resize attempts — `src/tool/read.rs::oc_read_drops_images_that_cannot_fit_max_bytes`
- P returns supported image contents despite a misleading binary extension — `src/tool/read.rs::oc_read_image_despite_misleading_extension`
- P returns PDFs as native media — `src/tool/read.rs::oc_read_pdfs_as_media`
- P attaches real image and PDF files without their bytes in the structured output — `src/tool/read.rs::oc_read_real_image_and_pdf_files`
- P returns expected filesystem failures to the model — `src/tool/read.rs::oc_read_binary_failure_returned_to_model`
- P preserves actionable read failure messages — `src/tool/read.rs::oc_read_preserves_actionable_failure_messages`
- P preserves unexpected filesystem defects — `src/tool/read.rs::oc_read_unexpected_filesystem_failures`
- P does not read when permission is denied — `src/tool/read.rs::oc_read_denied_permission_does_not_read`
- P returns missing paths as model-visible tool failures — `src/tool/read.rs::oc_read_missing_paths_are_tool_failures`
- P names the first missing folder and its nearest existing parent — `src/tool/read.rs::oc_read_names_first_missing_folder_and_nearest_parent`
- P trusts the environment, not this host, about which folders exist — `src/tool/read.rs::oc_read_trusts_the_filesystem_about_folders`
- P suggests close names from the same folder — `src/tool/read.rs::oc_read_suggests_close_names_from_same_folder`
- P ranks same-folder suggestions and shows at most three — `src/tool/read.rs::oc_read_ranks_suggestions_and_shows_three`
- P suggests a path written from the parent of the location first — `src/tool/read.rs::oc_read_suggests_path_from_parent_of_location_first`
- P suggests close folder names from the nearest existing folder — `src/tool/read.rs::oc_read_suggests_close_folder_names`
- P recovers a unique file whose non-breaking spaces differ — `src/tool/read.rs::oc_read_recovers_file_whose_nonbreaking_spaces_differ`
- P recovers an external filename without repeating directory approval — `src/tool/read.rs::oc_read_recovers_external_name_without_repeating_directory_approval`
- P does not read a recovered filename denied by its own read rules — `src/tool/read.rs::oc_read_recovered_name_denied_by_own_rules`
- P does not recover ambiguous files — `src/tool/read.rs::oc_read_does_not_recover_ambiguous_files`
- P does not recover a directory — `src/tool/read.rs::oc_read_does_not_recover_a_directory`
- P lists a bounded directory page through read — `src/tool/read.rs::oc_read_lists_bounded_directory_page`
- P normalizes a zero directory offset in the model heading — `src/tool/read.rs::oc_read_zero_directory_offset_heading`
- P does not list a directory when permission is denied — `src/tool/read.rs::oc_read_denied_directory_is_not_listed`
- P forwards pagination and returns bounded text pages with continuation — `src/tool/read.rs::oc_read_pagination_with_continuation`
- P forwards a negative offset and shows the real line numbers and continuation — `src/tool/read.rs::oc_read_negative_offset_shows_real_line_numbers`
- P returns the negative directory offset error to the model — `src/tool/read.rs::oc_read_negative_directory_offset_error`
- P reads virtual skill:// files and directories from Skill.Service without external_directory approval — `src/tool/read.rs::oc_read_virtual_skill_paths`

</details>

<details><summary>Tool: edit (22 of 22)</summary>


**`tool-edit.test.ts`**

- P registers and replaces relative exact text through FileMutation once — `src/tool/edit.rs::oc_edit_replaces_relative_exact_text_once`
- P returns the diff for final formatted content — `src/tool/edit.rs::oc_edit_reports_final_formatted_content`
- P accepts an absolute file path inside the active Location — `src/tool/edit.rs::oc_edit_accepts_absolute_path_inside_location`
- P edits an external symlink target with only its in-location permission — `src/tool/edit.rs::oc_edit_external_symlink_target_needs_external_approval`
- P approves an explicit external absolute path before edit — `src/tool/edit.rs::oc_edit_approves_external_absolute_path_before_edit`
- P does not write when external_directory or edit approval is denied — `src/tool/edit.rs::oc_edit_no_write_when_external_or_edit_denied`
- P denied edit does not disclose whether oldString matches — `src/tool/edit.rs::oc_edit_denied_edit_does_not_disclose_match`
- P rejects no-op, empty, missing, and ambiguous exact replacements — `src/tool/edit.rs::oc_edit_rejects_noop_empty_missing_and_ambiguous`
- P points a missed oldString at the closest lines, or at newString already applied, when read is allowed — `src/tool/edit.rs::oc_edit_miss_points_at_closest_lines_or_applied_new_string`
- P returns specific missing file and directory errors — `src/tool/edit.rs::oc_edit_missing_file_and_directory_errors`
- P replaces every exact occurrence when replaceAll is true — `src/tool/edit.rs::oc_edit_replace_all_replaces_every_occurrence`
- P normalizes Unicode typography only after exact matching fails — `src/tool/edit.rs::oc_edit_normalizes_typography_only_after_exact_fails`
- P ignores trailing whitespace while preserving untouched lines — `src/tool/edit.rs::oc_edit_ignores_trailing_whitespace_preserving_untouched_lines`
- P uses non-overlapping trailing-whitespace matches and preserves CRLF — `src/tool/edit.rs::oc_edit_non_overlapping_trailing_matches_and_crlf`
- P preserves BOM and CRLF line endings — `src/tool/edit.rs::oc_edit_preserves_bom_and_crlf`
- P refuses to rewrite a file that is not valid UTF-8 — `src/tool/edit.rs::oc_edit_refuses_invalid_utf8`
- P matches across mixed line endings and keeps each region's endings — `src/tool/edit.rs::oc_edit_mixed_endings_keep_each_regions_endings`
- P keeps the endings of unchanged and in-place lines inside a multi-line match — `src/tool/edit.rs::oc_edit_keeps_endings_of_unchanged_and_in_place_lines`
- P applies edits that differ only in \r to the exact bytes — `src/tool/edit.rs::oc_edit_carriage_return_only_edits_apply_to_bytes`
- P fails instead of reporting success when the edit leaves the file unchanged — `src/tool/edit.rs::oc_edit_fails_when_edit_leaves_file_unchanged`
- P serializes concurrent edit transactions — `src/tool/edit.rs::oc_edit_serializes_concurrent_edits`
- P applies the edit when content changes after matching — `src/tool/edit.rs::oc_edit_applies_when_content_changes_after_matching`

</details>

<details><summary>Tool: write (19 of 19)</summary>


**`file-mutation.test.ts`**

- P writes an existing internal file and returns a stable result — `tests/oc_tools.rs::oc_write_overwrites_an_existing_file` (adapted: through the write tool)
- P writes a prospective internal file and creates parent directories — `tests/oc_tools.rs::oc_write_creates_a_relative_file_and_its_parents` (adapted: through the write tool)
- D appends bytes to a file, creating it when missing — other: append API of OpenCode's FileMutation service (no tool appends)
- P preserves exactly one BOM for text writes and normalizes created text — `tests/oc_tools_backlog2.rs::oc_write_normalizes_the_bom_of_created_text` (the overwrite half is tests/oc_tools.rs::oc_write_preserves_exactly_one_bom)
- P writes an explicitly resolved external target — `tests/oc_tools.rs::oc_write_approves_an_external_path_before_edit` (adapted: through the write tool)
- D serializes concurrent writes to the same absolute target — deliberate: a step's tool calls run one at a time (runner.rs), so two writes to one file never overlap
- D shares transaction locks across Location service instances · allows transaction locks for distinct resolved paths to proceed independently · allows distinct absolute targets to proceed independently — effect-internal: transaction locks across service instances

**`tool-write.test.ts`**

- P registers and creates a relative file through FileMutation once — `tests/oc_tools.rs::oc_write_creates_a_relative_file_and_its_parents`
- P formats the committed file — `tests/oc_tools_backlog2.rs::oc_write_formats_the_committed_file`
- P overwrites a relative existing file and reports that it wrote the file — `tests/oc_tools.rs::oc_write_overwrites_an_existing_file`
- F preserves exactly one BOM when overwriting existing files — `tests/oc_tools.rs::oc_write_preserves_exactly_one_bom` (overwriting a file dropped its byte order mark)
- P accepts an absolute file path inside the active Location — `tests/oc_tools.rs::oc_write_accepts_an_absolute_path_inside_the_project`
- D writes an external symlink target with only its in-location permission — deliberate: Telchar follows the link and asks external_directory for its target (tests/oc_tools.rs::oc_write_external_symlink_target_needs_external_approval pins it)
- P approves an explicit external absolute path before edit — `tests/oc_tools.rs::oc_write_approves_an_external_path_before_edit` (adapted: names the file, saves its folder)
- P saves external directory approval at the nearest project directory — `tests/oc_external_approvals.rs::oc_write_saves_external_directory_approval_at_the_nearest_project_directory` (adapted: the request names the file; the saved approval is the repository's)
- P does not write when external_directory or edit approval is denied — `tests/oc_tools.rs::oc_write_does_not_write_when_denied`
- D creates a new unformatted file without span failures or post-write reads — effect-internal: tracing spans and post-write reads

</details>

<details><summary>Tool: apply_patch (90 of 90)</summary>


**`patch.test.ts`**

- P parses add, update, and delete hunks — `src/tool/apply_patch_tests.rs::oc_patch_parses_add_update_and_delete_hunks`
- P parses an empty patch — `src/tool/apply_patch_tests.rs::oc_patch_parses_an_empty_patch`
- P ignores a Codex environment preamble — `src/tool/apply_patch_tests.rs::oc_patch_ignores_a_codex_environment_preamble`
- P parses an update followed by an add — `src/tool/apply_patch_tests.rs::oc_patch_parses_an_update_followed_by_an_add`
- P parses a file move — `src/tool/apply_patch_tests.rs::oc_patch_parses_a_file_move`
- P identifies the missing patch boundary — `src/tool/apply_patch_tests.rs::oc_patch_identifies_the_missing_patch_boundary`
- P allows whitespace after the end marker — `src/tool/apply_patch_tests.rs::oc_patch_allows_whitespace_after_the_end_marker`
- P strips a heredoc wrapper — `src/tool/apply_patch_tests.rs::oc_patch_strips_a_heredoc_wrapper`
- P strips a heredoc wrapper without cat — `src/tool/apply_patch_tests.rs::oc_patch_strips_a_heredoc_wrapper_without_cat`
- P strips quoted heredoc wrappers — `src/tool/apply_patch_tests.rs::oc_patch_strips_quoted_heredoc_wrappers`
- P rejects malformed heredoc wrappers — `src/tool/apply_patch_tests.rs::oc_patch_rejects_malformed_heredoc_wrappers`
- P parses a whitespace-padded hunk header — `src/tool/apply_patch_tests.rs::oc_patch_parses_a_whitespace_padded_hunk_header`
- P parses leading and trailing whitespace around patch markers — `src/tool/apply_patch_tests.rs::oc_patch_parses_leading_and_trailing_whitespace_around_patch_markers`
- P parses whitespace on the inner sides of patch marker lines — `src/tool/apply_patch_tests.rs::oc_patch_parses_whitespace_on_the_inner_sides_of_patch_marker_lines`
- P parses relative and absolute hunk paths — `src/tool/apply_patch_tests.rs::oc_patch_parses_relative_and_absolute_hunk_paths`
- P strips one carriage return from CRLF patch lines — `src/tool/apply_patch_tests.rs::oc_patch_strips_one_carriage_return_from_crlf_patch_lines`
- P preserves an extra carriage return in CRLF patch lines — `src/tool/apply_patch_tests.rs::oc_patch_preserves_an_extra_carriage_return_in_crlf_patch_lines`
- P preserves the end-of-file marker — `src/tool/apply_patch_tests.rs::oc_patch_preserves_the_end_of_file_marker`
- P allows an end-of-file marker before an explicit chunk — `src/tool/apply_patch_tests.rs::oc_patch_allows_an_end_of_file_marker_before_an_explicit_chunk`
- P allows an end-of-file marker before an implicit chunk and move — `src/tool/apply_patch_tests.rs::oc_patch_allows_an_end_of_file_marker_before_an_implicit_chunk_and_move`
- P derives fuzzy line updates while preserving BOM — `src/tool/apply_patch_tests.rs::oc_patch_derives_fuzzy_line_updates_while_preserving_bom`
- P derives multiple update chunks — `src/tool/apply_patch_tests.rs::oc_patch_derives_multiple_update_chunks`
- P appends a pure-addition chunk to a nonempty file — `src/tool/apply_patch_tests.rs::oc_patch_appends_a_pure_addition_chunk_to_a_nonempty_file`
- P preserves equal-offset insertion order and frozen chunks for %j — `src/tool/apply_patch_tests.rs::oc_patch_preserves_equal_offset_insertion_order_and_frozen_chunks_for_empty`
- P preserves equal-offset insertion order and frozen chunks for %j — `src/tool/apply_patch_tests.rs::oc_patch_preserves_equal_offset_insertion_order_and_frozen_chunks_for_original`
- P applies a pure-addition chunk after an earlier replacement — `src/tool/apply_patch_tests.rs::oc_patch_applies_a_pure_addition_chunk_after_an_earlier_replacement`
- P applies a deletion-only update chunk — `src/tool/apply_patch_tests.rs::oc_patch_applies_a_deletion_only_update_chunk`
- P updates empty files and adds a trailing newline — `src/tool/apply_patch_tests.rs::oc_patch_updates_empty_files_and_adds_a_trailing_newline`
- P disambiguates updates with change context — `src/tool/apply_patch_tests.rs::oc_patch_disambiguates_updates_with_change_context`
- P matches leading, trailing, and Unicode punctuation differences — `src/tool/apply_patch_tests.rs::oc_patch_matches_leading_trailing_and_unicode_punctuation_differences`
- P matches Unicode minus signs and spaces — `src/tool/apply_patch_tests.rs::oc_patch_matches_unicode_minus_signs_and_spaces`
- P does not normalize ellipses — `src/tool/apply_patch_tests.rs::oc_patch_does_not_normalize_ellipses`
- P prefers a later exact match over an earlier normalized match — `src/tool/apply_patch_tests.rs::oc_patch_prefers_a_later_exact_match_over_an_earlier_normalized_match`
- P matches EOF-anchored chunks from the end — `src/tool/apply_patch_tests.rs::oc_patch_matches_eof_anchored_chunks_from_the_end`
- P does not fall back to a non-EOF match — `src/tool/apply_patch_tests.rs::oc_patch_does_not_fall_back_to_a_non_eof_match`
- P identifies a missing blank line — `src/tool/apply_patch_tests.rs::oc_patch_identifies_a_missing_blank_line`
- P parses an update without an explicit first chunk header — `src/tool/apply_patch_tests.rs::oc_patch_parses_an_update_without_an_explicit_first_chunk_header`
- P keeps indented update markers as context lines — `src/tool/apply_patch_tests.rs::oc_patch_keeps_indented_update_markers_as_context_lines`
- P keeps indented move and EOF markers as context lines — `src/tool/apply_patch_tests.rs::oc_patch_keeps_indented_move_and_eof_markers_as_context_lines`
- P preserves update context indentation — `src/tool/apply_patch_tests.rs::oc_patch_preserves_update_context_indentation`
- P preserves bare empty update lines as context — `src/tool/apply_patch_tests.rs::oc_patch_preserves_bare_empty_update_lines_as_context`
- P rejects invalid add and delete lines — `src/tool/apply_patch_tests.rs::oc_patch_rejects_invalid_add_and_delete_lines`
- P rejects an empty update hunk — `src/tool/apply_patch_tests.rs::oc_patch_rejects_an_empty_update_hunk`
- P rejects an empty update chunk — `src/tool/apply_patch_tests.rs::oc_patch_rejects_an_empty_update_chunk`
- P rejects an invalid update line — `src/tool/apply_patch_tests.rs::oc_patch_rejects_an_invalid_update_line`
- P rejects invalid and pathless hunk headers — `src/tool/apply_patch_tests.rs::oc_patch_rejects_invalid_and_pathless_hunk_headers`

**`tool-patch.test.ts`**

- P registers and sequentially applies add, update, and delete hunks — `src/tool/apply_patch_tests.rs::oc_tool_patch_registers_and_sequentially_applies_add_update_and_delete_hunks`
- P replaces a file with a directory containing an added file — `src/tool/apply_patch_tests.rs::oc_tool_patch_replaces_a_file_with_a_directory_containing_an_added_file`
- P counts deleted lines with and without a trailing newline — `src/tool/apply_patch_tests.rs::oc_tool_patch_counts_deleted_lines_with_and_without_a_trailing_newline`
- P serializes concurrent patch transactions — `src/tool/apply_patch_tests.rs::oc_tool_patch_serializes_concurrent_patch_transactions`
- P returns file diffs for final formatted content — `src/tool/apply_patch_tests.rs::oc_tool_patch_returns_file_diffs_for_final_formatted_content`
- P moves and updates a file — `src/tool/apply_patch_tests.rs::oc_tool_patch_moves_and_updates_a_file`
- P moves a file over an existing destination — `src/tool/apply_patch_tests.rs::oc_tool_patch_moves_a_file_over_an_existing_destination`
- P moves a file without changing its contents — `src/tool/apply_patch_tests.rs::oc_tool_patch_moves_a_file_without_changing_its_contents`
- P refuses to rewrite a file that is not valid UTF-8 and applies none of the patch — `src/tool/apply_patch_tests.rs::oc_tool_patch_refuses_to_rewrite_a_file_that_is_not_valid_utf8_and_applies_none_of_the_patch`
- P renames a file when the move only changes its case — `src/tool/apply_patch_tests.rs::oc_tool_patch_renames_a_file_when_the_move_only_changes_its_case`
- P moves into a directory whose name differs only in case — `src/tool/apply_patch_tests.rs::oc_tool_patch_moves_into_a_directory_whose_name_differs_only_in_case`
- P moves a symlink without deleting its target — `src/tool/apply_patch_tests.rs::oc_tool_patch_moves_a_symlink_without_deleting_its_target`
- P includes move file info in metadata — `src/tool/apply_patch_tests.rs::oc_tool_patch_includes_move_file_info_in_metadata`
- P includes the move destination in edit permission resources — `src/tool/apply_patch_tests.rs::oc_tool_patch_includes_the_move_destination_in_edit_permission_resources`
- P uses Location-relative resources for move targets in a nested Location — `src/tool/apply_patch_tests.rs::oc_tool_patch_uses_location_relative_resources_for_move_targets_in_a_nested_location`
- P inserts lines with an insert-only hunk — `src/tool/apply_patch_tests.rs::oc_tool_patch_inserts_lines_with_an_insert_only_hunk`
- P rejects deleting a directory — `src/tool/apply_patch_tests.rs::oc_tool_patch_rejects_deleting_a_directory`
- P rejects a missing second chunk context — `src/tool/apply_patch_tests.rs::oc_tool_patch_rejects_a_missing_second_chunk_context`
- P requires patchText — `src/tool/apply_patch_tests.rs::oc_tool_patch_requires_patch_text`
- P rejects invalid patch format — `src/tool/apply_patch_tests.rs::oc_tool_patch_rejects_invalid_patch_format`
- P rejects an empty patch — `src/tool/apply_patch_tests.rs::oc_tool_patch_rejects_an_empty_patch`
- P rejects an invalid hunk header — `src/tool/apply_patch_tests.rs::oc_tool_patch_rejects_an_invalid_hunk_header`
- P applies successive update operations to one file — `src/tool/apply_patch_tests.rs::oc_tool_patch_applies_successive_update_operations_to_one_file`
- P preserves files across self-moves and multi-hunk moves in one patch — `src/tool/apply_patch_tests.rs::oc_tool_patch_preserves_files_across_self_moves_and_multi_hunk_moves_in_one_patch`
- P does not invent a first-line diff for BOM files — `src/tool/apply_patch_tests.rs::oc_tool_patch_does_not_invent_a_first_line_diff_for_bom_files`
- P rejects an update with missing context — `src/tool/apply_patch_tests.rs::oc_tool_patch_rejects_an_update_with_missing_context`
- P rejects an update when the target file is missing — `src/tool/apply_patch_tests.rs::oc_tool_patch_rejects_an_update_when_the_target_file_is_missing`
- P identifies a directory used as an update target — `src/tool/apply_patch_tests.rs::oc_tool_patch_identifies_a_directory_used_as_an_update_target`
- P identifies a missing delete target — `src/tool/apply_patch_tests.rs::oc_tool_patch_identifies_a_missing_delete_target`
- P reports the failing destination and filesystem error — `src/tool/apply_patch_tests.rs::oc_tool_patch_reports_the_failing_destination_and_filesystem_error`
- P reports the successful prefix and filesystem error — `src/tool/apply_patch_tests.rs::oc_tool_patch_reports_the_successful_prefix_and_filesystem_error`
- P reports a destination written before move removal fails — `src/tool/apply_patch_tests.rs::oc_tool_patch_reports_a_destination_written_before_move_removal_fails`
- P approves an external directory before reading and requests edit permission afterward — `src/tool/apply_patch_tests.rs::oc_tool_patch_approves_an_external_directory_before_reading_and_requests_edit_permission_afterward`
- P does not inspect an external file when external permission is denied — `src/tool/apply_patch_tests.rs::oc_tool_patch_does_not_inspect_an_external_file_when_external_permission_is_denied`
- P preserves edit permission rejection — `src/tool/apply_patch_tests.rs::oc_tool_patch_preserves_edit_permission_rejection`
- P treats a sibling path inside the project worktree as internal — `src/tool/apply_patch_tests.rs::oc_tool_patch_treats_a_sibling_path_inside_the_project_worktree_as_internal`
- P follows an internal symlink to an external file without external permission — `src/tool/apply_patch_tests.rs::oc_tool_patch_follows_an_internal_symlink_to_an_external_file_without_external_permission`
- P approves a relative external target before reading and requests edit permission afterward — `src/tool/apply_patch_tests.rs::oc_tool_patch_approves_a_relative_external_target_before_reading_and_requests_edit_permission_afterward`
- P uses canonical external permissions and resources for a move destination — `src/tool/apply_patch_tests.rs::oc_tool_patch_uses_canonical_external_permissions_and_resources_for_a_move_destination`
- P approves each external file under the same parent — `src/tool/apply_patch_tests.rs::oc_tool_patch_approves_each_external_file_under_the_same_parent`
- P rejects invalid later update before applying an earlier add — `src/tool/apply_patch_tests.rs::oc_tool_patch_rejects_invalid_later_update_before_applying_an_earlier_add`
- P adds files by overwriting existing targets — `src/tool/apply_patch_tests.rs::oc_tool_patch_adds_files_by_overwriting_existing_targets`
- P overwrites an add target that appears during permission approval — `src/tool/apply_patch_tests.rs::oc_tool_patch_overwrites_an_add_target_that_appears_during_permission_approval`
- P preserves a later commit defect after earlier sequential applications — `src/tool/apply_patch_tests.rs::oc_tool_patch_preserves_a_later_commit_defect_after_earlier_sequential_applications`

</details>

<details><summary>Tools: glob and grep (39 of 39)</summary>


**`filesystem/search.test.ts`**

- D creates the fff picker on first search and waits for its initial scan · returns partial fff results once the initial scan wait times out · keeps the fff picker owned by the layer when the first search is interrupted — other: OpenCode's fff/ripgrep index layers; Telchar walks the tree per call
- P honors wildcard directory rules from .gitignore — `tests/oc_tools_backlog2.rs::oc_glob_honors_wildcard_directory_rules_from_gitignore` (adapted: the glob tool)
- D real fff finds files on first search · selects the ripgrep layer for workspace-backed locations even when vcs would pick fff — other: OpenCode's fff/ripgrep index layers; Telchar walks the tree per call
- D bounds a home scan even when home is detected as a repository — other: Telchar keeps no background file index (OpenCode's fff search); glob and grep scan the session's folder when called
- D refreshes a stale ripgrep index atomically without blocking search · reuses location-owned fuzzy targets across index refreshes — other: OpenCode's fff/ripgrep index layers; Telchar walks the tree per call

**`ripgrep.test.ts`**

- P keeps matching files when an ignore glob is malformed and a symlink is broken — `tests/oc_tools.rs::oc_ripgrep_keeps_matches_despite_a_malformed_ignore_glob_and_a_broken_symlink`
- P glob honors hidden=${hidden} before limit=${limit} ×3 — `tests/oc_tools.rs::oc_search_glob_honors_hidden_before_limit` (through the glob tool)
- P globs files as an array — `tests/oc_tools.rs::oc_ripgrep_globs_files`
- P greps files with include filtering — `tests/oc_tools.rs::oc_ripgrep_greps_files_with_include_filtering`
- F greps lines that are not valid UTF-8 — `tests/oc_tools.rs::oc_ripgrep_greps_lines_that_are_not_valid_utf8` (grep dropped every line of a file with invalid UTF-8; now decoded lossily)
- P keeps ignored files out of catch-all find results — `tests/oc_tools.rs::oc_ripgrep_keeps_ignored_files_out_of_catch_all_results`
- P never includes git metadata — `tests/oc_tools.rs::oc_ripgrep_never_includes_git_metadata`
- D excludes protected directory trees from catch-all find results — other: the `exclude` option of OpenCode's internal find (home scans); the tools have no such input
- P returns a bounded preview for matches on oversized lines — `tests/oc_tools.rs::oc_ripgrep_bounds_previews_of_oversized_lines_on_whole_characters` (adapted: 2,000 characters and "…")
- P ends oversized line previews on a whole character — `tests/oc_tools.rs::oc_ripgrep_bounds_previews_of_oversized_lines_on_whole_characters` (adapted: 2,000 characters and "…")
- D accepts a download matching the pinned hash · refuses a download whose hash does not match — platform: downloading a pinned ripgrep binary (Telchar links ripgrep's crates)

**`tool-search.test.ts`**

- F ${name} distinguishes a malformed filename glob from an empty search ×2 — `tests/oc_tools.rs::oc_search_distinguishes_a_malformed_glob_from_an_empty_search` (the glob error read "Invalid glob in pattern error parsing glob ...")
- P glob honors hidden=${hidden} before limit=${limit} ×3 — `tests/oc_tools.rs::oc_search_glob_honors_hidden_before_limit`
- P bounds omitted glob and grep limits — `tests/oc_tools.rs::oc_search_bounds_omitted_glob_and_grep_limits`
- P rejects an empty grep pattern — `tests/oc_tools.rs::oc_search_rejects_an_empty_grep_pattern` (adapted: no argument-validation envelope)
- P handles explicit grep file and directory paths — `tests/oc_tools.rs::oc_search_handles_explicit_grep_file_and_directory_paths`
- P reports no grep matches — `tests/oc_tools.rs::oc_search_reports_no_grep_matches`
- P reports invalid grep regex details — `tests/oc_tools.rs::oc_search_reports_invalid_grep_regex_details`
- P requires external_directory approval for external grep files and directories — `tests/oc_tools.rs::oc_search_external_grep_needs_external_directory_approval` (adapted: a file is named, its folder saved)
- F ${name} reports a missing search path ×2 — `tests/oc_tools.rs::oc_search_reports_a_missing_search_path` (glob said "not a directory", grep "Unable to grep for ...")
- P reports a file used as the glob search path — `tests/oc_tools.rs::oc_search_reports_a_file_used_as_the_glob_search_path`
- P requires external_directory approval for an explicit external glob path — `tests/oc_tools.rs::oc_search_external_glob_path_needs_external_directory_approval`
- D globs through an in-location external symlink without external approval — deliberate: Telchar follows the link and asks external_directory for its target (tests/oc_tools.rs::oc_search_globs_through_an_in_location_symlink_after_external_approval pins it)

</details>

<details><summary>Tool: webfetch (100 of 100)</summary>


**`tool-html-markdown-budget.test.ts`**

- P finishes bounded code conversion: %s ×9 — `src/tool/html_markdown.rs::oc_html_markdown_budget_finishes_bounded_code_conversion`

**`tool-webfetch.test.ts`**

- P defaults format and rejects invalid timeout controls — `src/tool/webfetch.rs::oc_webfetch_defaults_format_and_rejects_invalid_timeouts`
- P ports HTML text and markdown conversions without active content — `src/tool/html_markdown.rs::oc_webfetch_ports_text_and_markdown_without_active_content`
- P renders headings, inline semantics, links, images, breaks, and thematic breaks — `src/tool/html_markdown.rs::oc_webfetch_renders_headings_links_images_breaks_and_rules`
- P preserves inline and preformatted code verbatim with safe fences — `src/tool/html_markdown.rs::oc_webfetch_preserves_inline_and_preformatted_code`
- P preserves inline code boundaries for %j ×14 — `src/tool/html_markdown.rs::oc_webfetch_preserves_inline_code_boundaries`
- P fits inline code to its emitted boundaries: %s ×17 — `src/tool/html_markdown.rs::oc_webfetch_fits_inline_code_to_its_emitted_boundaries`
- P keeps nested ordered and unordered lists structurally readable — `src/tool/html_markdown.rs::oc_webfetch_keeps_nested_lists_readable`
- P renders blockquotes and tables as readable Markdown — `src/tool/html_markdown.rs::oc_webfetch_renders_blockquotes_and_tables`
- P decodes entities and normalizes prose whitespace without joining words — `src/tool/html_markdown.rs::oc_webfetch_decodes_entities_and_normalizes_whitespace`
- P omits active and fallback content while retaining surrounding prose — `src/tool/html_markdown.rs::oc_webfetch_omits_active_and_fallback_content`
- P is deterministic and bounded for malformed input across parser chunks — `src/tool/html_markdown.rs::oc_webfetch_is_deterministic_and_bounded_for_malformed_input`
- P defaults to the production byte budget with room for closing syntax — `src/tool/html_markdown.rs::oc_webfetch_defaults_to_the_production_byte_budget`
- P preserves UTF-8 boundaries at the content limit for %s ×3 — `src/tool/html_markdown.rs::oc_webfetch_preserves_utf8_boundaries_at_the_content_limit`
- P bounds deeply nested list output and fragmented code fences — `src/tool/html_markdown.rs::oc_webfetch_bounds_deep_lists_and_fragmented_fences`
- P escapes prose that would otherwise become Markdown structure — `src/tool/html_markdown.rs::oc_webfetch_escapes_prose_that_would_become_structure`
- P preserves code whitespace and quotes every line of multiline blocks — `src/tool/html_markdown.rs::oc_webfetch_quotes_every_line_of_multiline_blocks`
- P keeps nested blockquotes inside their outer quote — `src/tool/html_markdown.rs::oc_webfetch_keeps_nested_blockquotes_inside_the_outer_quote`
- P keeps visible whitespace around inline emphasis — `src/tool/html_markdown.rs::oc_webfetch_keeps_whitespace_around_inline_emphasis`
- P captures formatting elements inside preformatted content as code only — `src/tool/html_markdown.rs::oc_webfetch_formatting_inside_pre_is_code_only`
- P normalizes multiline table cells without changing their columns — `src/tool/html_markdown.rs::oc_webfetch_normalizes_multiline_table_cells`
- P flattens nested tables without corrupting the outer table — `src/tool/html_markdown.rs::oc_webfetch_flattens_nested_tables`
- P preserves loose text around malformed table rows — `src/tool/html_markdown.rs::oc_webfetch_preserves_loose_text_around_malformed_rows`
- P escapes tilde fences and removes empty emphasis markers — `src/tool/html_markdown.rs::oc_webfetch_escapes_tilde_fences_and_drops_empty_emphasis`
- P does not confuse source NUL text with buffered code — `src/tool/html_markdown.rs::oc_webfetch_does_not_confuse_nul_text_with_code`
- P preserves multiline inline code verbatim — `src/tool/html_markdown.rs::oc_webfetch_preserves_multiline_inline_code`
- P prefixes inline code at the start of a blockquote line — `src/tool/html_markdown.rs::oc_webfetch_prefixes_inline_code_at_a_blockquote_line_start`
- P keeps links nested in inline code associated with their text — `src/tool/html_markdown.rs::oc_webfetch_keeps_links_in_inline_code_with_their_text`
- P indents nested list continuations and preserves ordered numbering — `src/tool/html_markdown.rs::oc_webfetch_indents_list_continuations_and_numbering`
- P renders block content outside link syntax — `src/tool/html_markdown.rs::oc_webfetch_renders_block_content_outside_link_syntax`
- P recovers nested anchors without unmatched Markdown syntax — `src/tool/html_markdown.rs::oc_webfetch_recovers_nested_anchors`
- P keeps emphasis whitespace through neutral wrappers — `src/tool/html_markdown.rs::oc_webfetch_keeps_emphasis_whitespace_through_wrappers`
- P flattens preformatted content inside table cells — `src/tool/html_markdown.rs::oc_webfetch_flattens_pre_inside_table_cells`
- P preserves Unicode in inline constructs — `src/tool/html_markdown.rs::oc_webfetch_preserves_unicode_in_inline_constructs`
- P preserves block content and following lists — `src/tool/html_markdown.rs::oc_webfetch_preserves_block_content_and_following_lists`
- P keeps quoted code with long delimiter runs inside a safe closed fence — `src/tool/html_markdown.rs::oc_webfetch_long_delimiter_runs_stay_in_a_closed_fence`
- P separates reconstructed tables from adjacent inline and quoted content — `src/tool/html_markdown.rs::oc_webfetch_separates_tables_from_adjacent_content`
- P keeps multiline quoted code closed before following prose — `src/tool/html_markdown.rs::oc_webfetch_closes_multiline_quoted_code_before_prose`
- P keeps active content suppressed when depth fallback begins — `src/tool/html_markdown.rs::oc_webfetch_active_content_stays_suppressed_in_depth_fallback`
- P keeps visible text after depth fallback begins inside preformatted content — `src/tool/html_markdown.rs::oc_webfetch_visible_text_survives_depth_fallback_inside_pre`
- P resumes links around every block structure — `src/tool/html_markdown.rs::oc_webfetch_resumes_links_around_every_block`
- P indents child lists from the actual parent marker width — `src/tool/html_markdown.rs::oc_webfetch_indents_child_lists_from_the_marker_width`
- P renders captions and definition lists with readable boundaries — `src/tool/html_markdown.rs::oc_webfetch_renders_captions_and_definition_lists`
- P falls back to row-oriented text for table spans — `src/tool/html_markdown.rs::oc_webfetch_falls_back_to_rows_for_table_spans`
- P suppresses head and hidden subtrees while retaining visible body content — `src/tool/html_markdown.rs::oc_webfetch_suppresses_head_and_hidden_subtrees`
- P preserves pre breaks and normalizes multiline link titles — `src/tool/html_markdown.rs::oc_webfetch_preserves_pre_breaks_and_normalizes_link_titles`
- P renders closed and open details according to visibility — `src/tool/html_markdown.rs::oc_webfetch_renders_details_by_visibility`
- P registers and fetches an ordinary hostname HTTP URL without rewriting it — `src/tool/webfetch.rs::oc_webfetch_fetches_a_hostname_url_without_rewriting_it`
- P accepts localhost URLs with the same requested-URL permission check — `src/tool/webfetch.rs::oc_webfetch_accepts_localhost_urls_with_the_same_check`
- P follows redirects, checking each target against the rules without asking — `src/tool/webfetch.rs::oc_webfetch_follows_redirects_checking_targets_without_asking`
- P stops at a redirect target the rules deny — `src/tool/webfetch.rs::oc_webfetch_stops_at_a_denied_redirect_target`
- P matches rules against the URL as written without the fragment and rejects credentials — `src/tool/webfetch.rs::oc_webfetch_matches_the_url_as_requested_and_rejects_credentials`
- P rejects redirects to non-HTTP schemes and endless redirect chains — `src/tool/webfetch.rs::oc_webfetch_rejects_non_http_redirects_and_endless_chains`
- P rejects non-HTTP schemes before permission or transport — `src/tool/webfetch.rs::oc_webfetch_rejects_non_http_schemes_before_permission`
- P converts HTML to requested markdown and text — `src/tool/webfetch.rs::oc_webfetch_converts_html_to_markdown_and_text`
- P converts deeply nested HTML without overflowing — `src/tool/webfetch.rs::oc_webfetch_converts_deeply_nested_html`
- P rejects declared and streamed oversized bodies — `src/tool/webfetch.rs::oc_webfetch_rejects_declared_and_streamed_oversized_bodies`
- P keeps images and files unsupported until typed outcomes can carry attachments — `src/tool/webfetch.rs::oc_webfetch_keeps_images_and_files_unsupported`
- P retries Cloudflare challenges with an honest user agent — `src/tool/webfetch.rs::oc_webfetch_retries_cloudflare_challenges_with_an_honest_agent`
- P does not retry ordinary 403 responses — `src/tool/webfetch.rs::oc_webfetch_does_not_retry_ordinary_403s`
- P times out stalled requests — `src/tool/webfetch.rs::oc_webfetch_times_out_stalled_requests`

</details>

<details><summary>Tool: websearch (55 of 55)</summary>


**`plugin/websearch.test.ts`**

- D releases rate-limited HTTP requests for ${plugin.id} before caching their errors ×5 · registers a provider without an integration · registers Firecrawl with the standard key method · registers Exa with its MCP schema · registers Parallel and keeps its credential in the authorization header · registers Tavily with keyless and keyed Search API access · registers TinyFish with keyless and keyed MCP search access — deliberate: tool/websearch.rs: a fixed keyless chain (SearXNG, Exa, Parallel, DuckDuckGo, Wikipedia), no provider registry or integrations

**`tool-websearch.test.ts`**

- P asserts permission before delegating to WebSearch — `tests/oc_tools_backlog2.rs::oc_websearch_asks_permission_before_searching`
- P returns flat results and keeps the provider in metadata — `tests/oc_tools_backlog2.rs::oc_websearch_returns_flat_results` (adapted: SearXNG alone; the result names the service that answered in its first line)
- P uses the concise no-results fallback — `tests/oc_tools_backlog2.rs::oc_websearch_uses_the_concise_no_results_fallback`
- D asks once and uses the default provider when web search is first enabled · honors automatic consent when the configured provider is unavailable · asks a second form when choosing another provider · shares provider consent across concurrent searches · persists the choice to disable web search · keeps provider progress, output, and metadata accurate across automatic failover · does not reopen consent when all automatic providers are cooling down — deliberate: tool/websearch.rs: no provider consent forms, provider choice or failover
- P reports safe HTTP failures with the attempted provider — `tests/oc_tools_backlog2.rs::oc_websearch_reports_safe_http_failures` (adapted: the status, without the service's reply)

**`websearch.test.ts`**

- D shares the normal and test interfaces without installing live providers · executes an explicit provider without changing the default · requires a provider when no default is set · uses the default set by a transform · reloads active transforms from their current source · persists the selected provider in KV · keeps config transforms above the persisted selection · keeps the random provider across queries, default lookups, and reloads · preserves persisted random selection and keeps its provider · fails over on rate limits with random and keeps the replacement after cooldown · reselects when a concurrent query cools down the provider while progress is pending · fails promptly when all providers are cooling down without asking for a provider · tries each provider only once per query even with a zero cooldown · respects Retry-After ${JSON.stringify(header)} and recovers after cooldown ×6 · does not rotate or cool down providers for other failures · does not fail over fixed or explicitly requested providers · reselects when the active provider is removed · uses updated registrations for the sticky provider · keeps independent session affinities across parallel initial and subsequent searches · does not overwrite peer or Location affinity when a session switches providers · shares cooldowns without sending a peer back to the rate-limited provider · converges overlapping session failures and ignores a late success on the old provider · keeps fixed and explicit providers pinned with session context · forgets affinity on session ${operation} without retaining it through an in-flight query ×2 · fails when web search is explicitly disabled · falls back when the configured default is unavailable · removes scoped provider registrations — deliberate: tool/websearch.rs: one SearXNG backend, no provider registry, consent or failover

</details>

<details><summary>Tools: question, todo, skill (9 of 9)</summary>


**`tool-question.test.ts`**

- P emits one item schema for the nonempty questions array — `tests/oc_question_backlog2.rs::oc_question_emits_one_item_schema_for_the_nonempty_questions_array`
- P omits a catalog-denied question and enforces its leaf permission — `tests/oc_question_backlog2.rs::oc_question_omits_a_denied_question_and_refuses_it`
- P registers question and projects user answers without a permission assertion — `tests/oc_question_backlog2.rs::oc_question_returns_answers_without_a_permission_prompt`
- D does not invent tool ownership metadata without a durable registry source — storage-model: tool ownership metadata
- P keeps dismissed questions out of model-facing output — `tests/oc_question_backlog2.rs::oc_question_keeps_dismissed_questions_out_of_model_facing_output` (adapted: the dismissal is the tool's result and stops the turn)

**`tool-skill.test.ts`**

- P refuses a policy-blocked skill before authorization or content preparation — `tests/oc_skills_backlog2.rs::oc_skill_tool_refuses_a_denied_skill_before_loading_it` (adapted: an agent's deny rule stands in for a policy)
- P lists available skills, authorizes the selected ID, and loads model-facing content — `tests/oc_skills_backlog2.rs::oc_skill_tool_lists_skills_and_loads_the_chosen_ones_content`

**`tool-todo.test.ts`**

- D is absent unless experimental.todo is enabled — deliberate: todowrite is always on in Telchar
- P registers todowrite on the native tool list and summarizes the update — `tests/oc_question_backlog2.rs::oc_todo_registers_todowrite_and_summarizes_the_update`

</details>

<details><summary>Tool output (17 of 17)</summary>


**`tool-output.test.ts`**

- P writes oversized text and returns a bounded preview — `src/tool/mod.rs::oc_tool_output_writes_oversized_text_and_returns_a_preview`
- P keeps the preview when the full output cannot be saved — `src/tool/mod.rs::oc_tool_output_keeps_the_preview_when_saving_fails`
- P cuts at the byte limit, inside a line when it falls there — `src/tool/mod.rs::oc_tool_output_cuts_at_the_byte_limit_inside_a_line`
- P shows the start of a single line longer than the byte limit — `src/tool/mod.rs::oc_tool_output_shows_the_start_of_a_long_single_line`
- P never splits a character or an emoji at the cut — `src/tool/mod.rs::oc_tool_output_never_splits_a_character_or_emoji`
- P keeps flags and long clusters whole however long the text before them — `src/tool/mod.rs::oc_tool_output_keeps_flags_and_long_clusters_whole`
- D cuts inside a later text part and leaves out the parts after it — other: multi-part tool results (Telchar tool output is one string)
- P ends a line cut before its line break — `src/tool/mod.rs::oc_tool_output_ends_a_line_cut_before_its_line_break`
- P counts a blank last line of the preview — `src/tool/mod.rs::oc_tool_output_counts_a_blank_last_line_of_the_preview`
- P shows nothing under a zero line limit — `src/tool/mod.rs::oc_tool_output_shows_nothing_under_a_zero_line_limit`
- D joins text parts with a line break only where one is missing · preserves mixed content ordering · skips results that report a truncation state · marks results that fit without changing their content — other: multi-part tool results (Telchar tool output is one string)
- P does not count a trailing newline as another line — `src/tool/mod.rs::oc_tool_output_does_not_count_a_trailing_newline_as_a_line`
- P reports a trailing newline omitted by the byte limit — `src/tool/mod.rs::oc_tool_output_reports_a_trailing_newline_cut_by_the_byte_limit`
- P uses file modification time when IDs wrap — `src/tool/mod.rs::oc_tool_output_cleans_up_by_modification_time`

</details>

<details><summary>Tool registry, schemas, placement (100 of 100)</summary>


**`plugin/tool-input-repair-integration.test.ts`**

- P repairs tool input before validating its original schema — `tests/oc_tool_input_repair.rs::oc_repair_repairs_tool_input_before_running_it` (adapted: an MCP tool's schema; schemas are not re-registered mid-session)
- P runs a call to another harness's tool name as the matching tool and says so — `tests/oc_tool_input_repair.rs::oc_repair_runs_bash_as_shell_and_says_so` (the note follows the result text)
- P repairs namespaced inner tool input called from Code Mode — `tests/oc_tool_input_repair.rs::oc_repair_repairs_inner_tool_input_called_from_code_mode`
- P repairs nested Code Mode calls against the Code Mode input schema — `tests/oc_tool_input_repair.rs::oc_repair_repairs_code_mode_calls_against_the_tool_schema` (adapted: Code Mode calls use the tool's one schema)

**`plugin/tool-input-repair.test.ts`**

- P preserves valid input identity, nested containers, and unknown properties — `tests/oc_tool_input_repair.rs::oc_repair_preserves_valid_input_and_unknown_properties` (identity checked as equality)
- P parses root objects and repairs nested stringified containers — `tests/oc_tool_input_repair.rs::oc_repair_parses_root_objects_and_nested_stringified_containers`
- P removes extras only from explicitly closed objects without mutating inputs — `tests/oc_tool_input_repair.rs::oc_repair_removes_extras_only_from_closed_objects`
- P preserves unknown keys when patterned ownership cannot be determined — `tests/oc_tool_input_repair.rs::oc_repair_preserves_unknown_keys_under_pattern_properties`
- P preserves properties that may belong to composed object schemas — `tests/oc_tool_input_repair.rs::oc_repair_preserves_properties_of_composed_schemas`
- P removes only optional nonnullable nulls and non-object empty placeholders — `tests/oc_tool_input_repair.rs::oc_repair_removes_only_optional_nulls_and_placeholders`
- P preserves nulls whose validity is hidden inside compositions — `tests/oc_tool_input_repair.rs::oc_repair_preserves_nulls_hidden_inside_compositions`
- P preserves optional-looking nulls when the parent composes requirements — `tests/oc_tool_input_repair.rs::oc_repair_preserves_nulls_when_the_parent_composes_requirements`
- P coerces numeric and boolean strings while preserving invalid and existing values — `tests/oc_tool_input_repair.rs::oc_repair_coerces_numeric_and_boolean_strings`
- P wraps compatible scalars after repairing array items — `tests/oc_tool_input_repair.rs::oc_repair_wraps_compatible_scalars_in_arrays`
- P repairs nested question-like inputs without mutating original containers — `tests/oc_tool_input_repair.rs::oc_repair_repairs_nested_question_like_inputs`
- P repairs unique nullable alternatives while preserving accepted union values — `tests/oc_tool_input_repair.rs::oc_repair_repairs_unique_nullable_alternatives`
- P repairs tuple positions and rest items while preserving valid array identity — `tests/oc_tool_input_repair.rs::oc_repair_repairs_tuple_positions_and_rest_items`
- P repairs typed dictionaries and straightforward local references — `tests/oc_tool_input_repair.rs::oc_repair_repairs_typed_dictionaries_and_local_references`
- P leaves ambiguous unions, compositions, and unsupported roots unchanged — `tests/oc_tool_input_repair.rs::oc_repair_leaves_ambiguous_unions_compositions_and_other_roots_unchanged`

**`tool-model-policy.test.ts`**

- P gives GPT-5+ patch and leaves file tools, shell, and websearch in Code Mode when fullCodeMode is on — `src/tool/apply_patch_tests.rs::oc_model_policy_gives_gpt_5_and_later_patch`
- P keeps edit and write instead of patch for gpt-4 and gpt-oss models — `src/tool/apply_patch_tests.rs::oc_model_policy_keeps_edit_and_write_instead_of_patch_for_gpt_4_and_gpt_oss_models`
- P treats Anthropic, Claude, and claude-agent models as strong when fullCodeMode is on — `tests/oc_tool_placement.rs::oc_model_tools_treats_anthropic_claude_and_claude_agent_models_as_strong_when_full_code_mode_is_on`
- P hides glob, grep, and webfetch for every model when fullCodeMode is on — `tests/oc_tool_placement.rs::oc_model_tools_hides_glob_grep_and_webfetch_for_every_model_when_full_code_mode_is_on`
- P needs no demotion when fullCodeMode is off while still applying patch and websearch rules — `src/tool/apply_patch_tests.rs::oc_model_policy_needs_no_demotion_when_full_code_mode_is_off_while_still_applying_patch_rules`
- P keeps non-strong and absent models direct when fullCodeMode is on, hiding websearch when unavailable — `tests/oc_tool_placement.rs::oc_model_tools_keeps_non_strong_and_absent_models_direct_when_full_code_mode_is_on_hiding_websearch_when_unavailable`
- P keeps strong-model tools direct when full_codemode is off — `tests/oc_tool_placement.rs::oc_select_keeps_strong_model_tools_direct_when_full_codemode_is_off`
- P places tools per model, propagates Code Mode to MCP instructions, and uses configured ref fallback — `tests/oc_tool_placement.rs::oc_select_places_tools_per_model_under_full_codemode` (adapted: `full_codemode` in config; MCP instruction wording and an unavailable model's ref fallback are not covered)

**`tool-registry.test.ts`**

- P are not available without full_codemode — `tests/oc_tools_backlog.rs::oc_registry_code_mode_programs_have_no_path_or_bun` (adapted: Boa has neither, with full_codemode or without)
- D are available with full_codemode — platform: Bun/Node globals (Telchar's Code Mode runs in Boa without them)
- D reads the current editor tools by effective name · replays mutations on refreshed sources and restores tools on disposal and scope cleanup · updates schemas and executors without renaming tools and applies removal in order · converts schemas at registration and reuses them in every snapshot · skips invalid updates without dropping the existing definition · replays empty sources on reload and keeps advertised snapshots · disposes overlays once and replays remaining transforms in order · reads pending tools inside a batch and suppresses terminal teardown replay · uses the last valid addition on replay and restores earlier transforms on disposal · logs and skips invalid dotted namespaces · skips invalid and reserved names while letting the last normalized name win · executes native tools without requiring letter-leading names or namespace segments · executes Code Mode tools without requiring letter-leading names or namespace segments · keeps healthy tools when another namespace is invalid · keeps namespace descriptions beside catalog tools · retains namespace descriptions in executable snapshots after appended transforms · preserves a top-level tool that also has child tools · logs invalid tool definitions without dropping healthy tools · skipped registrations leave existing tools and scoped cleanup intact · canonicalizes effective definitions and keeps Code Mode last · snapshots external tools with missing input schemas — effect-internal: OpenCode's tool registry overlays, transforms, scopes and codecs
- D keeps execute available without Code Mode tools unless explicitly denied — deliberate: `execute` is offered only when it has tools to call (see tests/oc_tool_placement.rs::oc_select_places_tools_per_model_under_full_codemode, which pins the deny half)
- D places tools with options.codemode overrides in Code Mode by default, honors direct policy demotion, and resolves pinned · caches the 5 most recently used Code Mode catalogs and invalidates on registry changes — effect-internal: OpenCode's tool registry overlays, transforms, scopes and codecs
- P exposes Code Mode tools directly when execute is denied — `tests/oc_tools_backlog3.rs::oc_tool_registry_exposes_code_mode_tools_directly_when_execute_is_denied`
- P filters disabled tools with edit aliases and ordered wildcard precedence — `tests/oc_tools_backlog.rs::oc_registry_filters_disabled_tools_with_edit_aliases_and_ordered_wildcards`
- D keeps permission options isolated between registrations · removes a scoped registration · preserves an interrupted registration until its scope closes · returns model errors without swallowing interruption or defects · exposes execution only through a snapshot · passes complete call identity to tool execution · lists registered tools by effective name — effect-internal: OpenCode's tool registry overlays, transforms, scopes and codecs
- P normalizes ${input.name} after the final tool hook — `tests/oc_tools_backlog3.rs::oc_tool_registry_normalizes_output_after_the_final_tool_hook` (the string row; adapted: a hook replaces the result's text)
- D normalizes ${input.name} after the final tool hook ×3 — deliberate: a tool result is text, so there is no structured output for missing or empty content to fall back to, and an empty result is sent as "(no tool output)", which every provider accepts; pinned by tests/oc_tools_backlog3.rs::oc_tool_registry_normalizes_output_after_the_final_tool_hook
- P a hook can rename a call inside a Code Mode program to another of its tools — `tests/oc_plugin_rename.rs::oc_a_hook_can_rename_a_call_inside_a_code_mode_program_to_another_of_its_tools` (adapted: the program's tools are the built-ins a strong model calls from inside execute; there is no automation check)
- P a call renamed inside a Code Mode program returns the renamed tool's structured output — `tests/oc_plugin_rename.rs::oc_a_call_renamed_inside_a_code_mode_program_returns_the_renamed_tools_output` (adapted: results are text; a built-in renamed to an MCP tool)
- P hooks see one ID per call inside a Code Mode program — `tests/oc_tools_backlog3.rs::oc_tool_registry_hooks_see_one_id_per_call_inside_a_code_mode_program`
- P normalizes image tool output once and drops unresizable images — `src/tool/read.rs::oc_read_drops_undecodable_image_data` (image normalization through read)
- D publishes progress metadata unchanged · enforces transformed codecs at execution and projection boundaries · registers, advertises, and executes a Zod tool · executes the tool advertised in a model request · reveals the previous registration after an overlay closes · executes and reports progress for codemode tools advertised in a model request — effect-internal: OpenCode's tool registry overlays, transforms, scopes and codecs

**`tool-schema.test.ts`**

- D tools are structural values · Effect tool schemas use exact optional keys and flatten compatible constraints · empty $name Effect input structs describe callable object parameters ×2 · empty input normalization preserves explicit Effect overrides and raw JSON schemas · Effect inputs delegate empty-input projection to the shared helper · empty input normalization leaves nested empty structs unchanged · Effect tool schemas inline named child schemas · Effect tool schemas resolve escaped definition names · definitions keep their pinned serialization · Effect tool schemas inline URI-encoded definition %s ×3 — effect-internal: Effect/Zod schema projection
- D portable schemas validate and describe typed tools — platform: Standard Schema validators are JavaScript's interface for typed tools; Telchar's tools take JSON Schema
- D Zod schemas validate, transform, and describe typed tools — effect-internal: Effect/Zod schema projection
- D portable schema failures become tool failures — platform: Standard Schema validators are JavaScript's interface for typed tools; Telchar's tools take JSON Schema
- D Effect schema failures use normalized input issues — effect-internal: Effect/Zod schema projection
- P input error prompts limit normalized issues — `src/tool/input_schema.rs::oc_tool_schema_input_error_prompts_limit_normalized_issues`
- D canonical results carry metadata with typed output — effect-internal: Effect/Zod schema projection
- P raw JSON schemas validate and decode tool input — `src/tool/input_schema.rs::oc_tool_schema_raw_json_schemas_validate_and_decode_tool_input` (adapted: issues and the echoed arguments come in property name order (Telchar's JSON maps are sorted). In a session: tests/oc_tool_input_validation.rs (built-in, MCP, Code Mode and plugin tools))
- P raw JSON schemas resolve draft-07 definitions — `src/tool/input_schema.rs::oc_tool_schema_raw_json_schemas_resolve_draft_07_definitions` (adapted: the issue names what the reference expects ("Expected string" where OpenCode says "Expected value"))
- P raw JSON schemas pass input through when they cannot be imported — `src/tool/input_schema.rs::oc_tool_schema_raw_json_schemas_pass_input_through_when_they_cannot_be_imported`
- D raw JSON schema validation does not keep the caller alive — effect-internal: Effect/Zod schema projection
- P missing external input schemas fall back to an empty schema — `tests/oc_tools_backlog3.rs::oc_tool_schema_missing_external_input_schemas_fall_back_to_an_empty_schema` (adapted: an MCP tool listed without a schema is offered with an empty object schema)

</details>

<details><summary>Media tools (36 of 39)</summary>


**`image-photon.test.ts`**

- D resizes in a worker to the same bytes as before · shares one resizer across the process · falls back to resizing in-process when the worker cannot start, warning once · queues concurrent calls on one worker · fails only the request a crash interrupts, then runs the queue on a fresh worker · terminates a worker when interrupted between acquiring it and sending the request · terminates the worker once it has been idle · an idle worker does not keep the process alive · terminates a worker whose startup is interrupted — platform: Photon WASM worker pool (Telchar resizes in-process with the image crate)

**`mime.test.ts`**

- P leaves samples without media headers to the text fallback: %j ×3 — `tests/oc_tools_backlog2.rs::oc_mime_leaves_samples_without_media_headers_to_the_text_fallback` (adapted: `media::detect` (Telchar's text fallback is not a MIME type))
- P keeps ordinary text starting with BM as text — `tests/oc_tools_backlog2.rs::oc_mime_leaves_samples_without_media_headers_to_the_text_fallback` (adapted: `media::detect` (Telchar's text fallback is not a MIME type))
- D detects Windows and OS/2 bitmaps from a prefix — deliberate: BMP is not one of the image types the providers take, so it is not detected as media
- P tells ISO-BMFF brands apart — `tests/oc_tools_backlog2.rs::oc_mime_tells_iso_bmff_brands_apart` (adapted: AVIF, HEIC and M4A are not media here)

**`tool-image-generate.test.ts`**

- P is registered only while an image model is available — `tests/oc_image_generate.rs::oc_image_tool_is_registered_only_while_an_image_model_is_available` (adapted: decided when the session starts)
- P is on by default and off with experimental.image_generate: false — `tests/oc_image_generate.rs::oc_image_tool_is_on_by_default_and_off_with_experimental_image_generate_false`
- P uses the configured model unless the agent picks one, and falls back with a note — `tests/oc_image_generate.rs::oc_image_tool_uses_the_configured_model_unless_the_agent_picks_one_and_falls_back_with_a_note`
- P reads input images, asks permission, and saves the result, overwriting an existing file — `tests/oc_image_generate.rs::oc_image_tool_reads_input_images_asks_permission_and_saves_the_result_overwriting_an_existing_file` (adapted: against a scripted images endpoint, which gets the edit as multipart)
- P saves with the extension of the image's real format — `tests/oc_image_generate.rs::oc_image_tool_saves_with_the_extension_of_the_images_real_format`
- P reports a failed generation in the completion notice — `tests/oc_image_generate.rs::oc_image_tool_reports_a_failed_generation_in_the_completion_notice`
- P cancels a running generation through its job — `tests/oc_image_generate.rs::oc_image_tool_cancels_a_running_generation_through_its_job`
- P starts no job when a permission is denied — `tests/oc_image_generate.rs::oc_image_tool_starts_no_job_when_a_permission_is_denied`
- P validates an explicit model and its support for input images — `tests/oc_image_generate.rs::oc_image_tool_validates_an_explicit_model_and_its_support_for_input_images` (adapted: no `models` tool to point to)
- P passes a model variant through, from the input or from config — `tests/oc_image_generate.rs::oc_image_tool_passes_a_model_variant_through_from_the_input_or_from_config`
- P asks webfetch permission before downloading an image URL — `tests/oc_image_generate.rs::oc_image_tool_asks_webfetch_permission_before_downloading_an_image_url`
- P rejects input files that are not images — `tests/oc_image_generate.rs::oc_image_tool_rejects_input_files_that_are_not_images`
- P lists image models through the models tool type filter — `tests/oc_telchar_tool.rs::oc_telchar_lists_image_models_through_the_models_type_filter` (the `telchar` tool's `models` action (see zz_ports_groups.txt))
- P prefers the session's provider, then the newest — `tests/oc_image_generate.rs::oc_image_default_model_prefers_the_sessions_provider_then_the_newest`
- P only considers models that accept input images when images are passed — `tests/oc_image_generate.rs::oc_image_default_model_only_considers_models_that_accept_input_images_when_images_are_passed`

**`tool-media-target-environment.test.ts`**

- D reads its input and saves its output in the resolved target's environment, not the session's · asks only the deny rules before replacing the file its real extension renames · reads its input and saves its output in the resolved target's environment, not the session's — client-server: target environments

**`tool-video-generate.test.ts`**

- P starts the job, saves every video it returns and lists them all in the notice — `tests/oc_video_generate.rs::oc_video_tool_starts_the_job_saves_every_video_it_returns_and_lists_them_all_in_the_notice` (adapted: against a scripted Google Interactions endpoint)

**`video-generation.test.ts`**

- P keeps video jobs across restarts and forgets them a day after they finish — `tests/oc_video_generate.rs::oc_video_keeps_jobs_across_restarts_and_forgets_them_a_day_after_they_finish` (adapted: the stored videos go with the job's row)
- P waits for a job to finish and cancels a running one — `tests/oc_video_generate.rs::oc_video_waits_for_a_job_to_finish_and_cancels_a_running_one`

</details>

<details><summary>Tool target environments (7 of 7)</summary>


**`tool-opencode.test.ts`**

- P groups available models by provider with paging — `src/plugin/telchar.rs::oc_telchar_groups_available_models_by_provider_with_paging` (adapted: the `telchar` tool's `models` action, called directly rather than through Code Mode)
- P creates, lists, and removes worktrees for the plugin's project — `tests/oc_telchar_tool.rs::oc_telchar_creates_lists_and_removes_worktrees` (adapted: `worktree_*` actions of the `telchar` tool over git worktrees; creating one asks the same `edit` approval removing one does)
- D adapts the worktree session_move hint to execute, direct tools, or neither — deliberate: Telchar sessions keep their directory: there is no session_move, so no hint for it

**`tool-search-target-environment.test.ts`**

- D check and search the resolved target's environment, not the session's — client-server: target environments

**`tool-shell-target-environment.test.ts`**

- D runs its command in the resolved working directory's environment, not the session's — client-server: target environments

**`tool-target-environment.test.ts`**

- D read and write the resolved target's environment, not the session's · reads, writes and deletes in the resolved target's environment, not the session's — client-server: target environments

</details>

<details><summary>Shell tool and runtime (207 of 207)</summary>


**`persistent-pty-daemon.test.ts`**

- P rediscovers a same-protocol daemon after its registration rotates — `tests/oc_shell_daemon.rs::oc_rediscovers_a_same_protocol_daemon_after_its_registration_rotates`
- P rediscovers a rotated registration when acquiring a subscription — `tests/oc_shell_daemon.rs::oc_rediscovers_a_rotated_registration_when_acquiring_a_subscription` (adapted: a terminal attachment is the subscription)
- P waits on its own connection until the process exits — `tests/oc_shell_daemon.rs::oc_waits_on_its_own_connection_until_the_process_exits`
- P closes the wait connection when the wait is interrupted — `tests/oc_shell_daemon.rs::oc_closes_the_wait_connection_when_the_wait_is_interrupted`
- P reports a daemon that goes away during a wait as unreachable — `tests/oc_shell_daemon.rs::oc_reports_a_daemon_that_goes_away_during_a_wait_as_unreachable`
- P retries a start-required request when connection fails before dispatch — `tests/oc_shell_daemon.rs::oc_retries_a_start_required_request_when_connection_fails_before_dispatch`
- P does not replay a dispatched mutating request when its response is lost — `tests/oc_shell_daemon.rs::oc_does_not_replay_a_dispatched_mutating_request_when_its_response_is_lost`
- P rejects incompatible daemons without replacing or killing them — `tests/oc_shell_daemon.rs::oc_rejects_incompatible_daemons_without_replacing_or_killing_them`
- P starts fresh instead of failing when an inherited registration is gone or expired — `tests/oc_shell_daemon.rs::oc_starts_fresh_instead_of_failing_when_an_inherited_registration_is_gone_or_expired`
- P stops a discovered inherited daemon when adoption fails — `tests/oc_shell_daemon.rs::oc_stops_a_discovered_inherited_daemon_when_adoption_fails` (a daemon that refuses the claim (its ticket was used, so another server owns it) is left alone)
- P gives up at once on a daemon binary that speaks another protocol, and never starts it again — `tests/oc_shell_daemon.rs::oc_gives_up_at_once_on_a_daemon_binary_that_speaks_another_protocol_and_never_starts_it_again`

**`persistent-pty-session.test.ts`**

- P removes a deleted session's terminals — `tests/oc_pty.rs::oc_persistent_pty_removes_a_deleted_sessions_terminals`
- D keeps cleaning up later deletions after a terminal fails to stop — deliberate: removing an in-process terminal cannot fail, so nothing is left stuck to block later cleanups
- P renames a terminal, publishes the update and clears the user title — `tests/oc_pty.rs::oc_persistent_pty_renames_a_terminal_publishes_the_update_and_clears_the_user_title` (adapted: the update event carries the terminal, whose sessionId names the session)
- P knows a handoff is prepared until a shutdown or until its ticket expires — `tests/oc_shell_daemon.rs::oc_knows_a_handoff_is_prepared_until_a_shutdown_or_until_its_ticket_expires`
- P creates, inspects, signals and waits for a pipe process — `tests/oc_shell_daemon.rs::oc_creates_inspects_signals_and_waits_for_a_pipe_process` (against the real daemon)
- P keeps pipe processes and terminals apart — `tests/oc_shell_daemon.rs::oc_keeps_pipe_processes_and_terminals_apart`
- P reports daemon rejections as request errors and a terminated wait as one — `tests/oc_shell_daemon.rs::oc_reports_daemon_rejections_as_request_errors_and_a_terminated_wait_as_one`
- P prepares a handoff more than once on the same owner connection — `tests/oc_shell_daemon.rs::oc_prepares_a_handoff_more_than_once_on_the_same_owner_connection`

**`process/process.test.ts`**

- D captures stdout and exit code zero · maps command setup failures to AppProcessError · captures stdout and stderr in emission order · non-zero exit returns RunResult; caller can require success · requireSuccess fails on non-zero exit · requireSuccess succeeds on exit 0 · requireExitIn allowlists multiple exit codes · truncates stdout when maxOutputBytes is set · truncates stderr when maxErrorBytes is set · result includes command description · timeout cleans up the scoped child process · fiber interruption cleans up the scoped child process after readiness · string returns stdout as string · lines returns the platform's array of lines · feeds a string to stdin and returns it on stdout · feeds a Uint8Array to stdin · feeds a Stream of Uint8Array chunks to stdin · completes correctly with empty input · carries existing Command options like env · carries existing Command options like cwd · maps streaming command setup failures to AppProcessError · emits lines incrementally and ends cleanly on exit 0 · okExitCodes determines whether a non-zero exit fails the stream · includes stderr in output while retaining capped failure diagnostics · without okExitCodes, never fails on exit code · AbortSignal interrupts the stream · returns the platform ChildProcessHandle for advanced use — effect-internal: OpenCode's Effect process wrapper (Telchar uses tokio::process directly)

**`pty/info-schema.test.ts`**

- P accepts pid 0 (Windows ConPTY assigns the pid asynchronously) — `tests/oc_pty.rs::oc_info_accepts_pid_0`
- P accepts a positive pid — `tests/oc_pty.rs::oc_info_accepts_a_positive_pid`
- P rejects a negative pid — `tests/oc_pty.rs::oc_info_rejects_a_negative_pid`
- P accepts an exit code for retained exited sessions — `tests/oc_pty.rs::oc_info_accepts_an_exit_code_for_retained_exited_sessions`

**`pty/protocol.test.ts`**

- P drops invalid binary input frames and decodes valid ones — `tests/oc_pty.rs::oc_protocol_drops_invalid_binary_input_frames_and_decodes_valid_ones`
- P encodes the cursor as a 0x00-prefixed JSON control frame — `tests/oc_pty.rs::oc_protocol_encodes_the_cursor_as_a_0x00_prefixed_json_control_frame`
- P splits replay into bounded frames — `tests/oc_pty.rs::oc_protocol_splits_replay_into_bounded_frames` (adapted: frames are at most 64 KiB of UTF-8, cut on character boundaries)

**`pty/pty-session.test.ts`**

- P returns typed not found errors for missing sessions — `tests/oc_pty.rs::oc_pty_returns_typed_not_found_errors_for_missing_sessions`
- P retains exited sessions until removed — `tests/oc_pty.rs::oc_pty_retains_exited_sessions_until_removed`
- P replays buffered output and streams live output to attachments — `tests/oc_pty.rs::oc_pty_replays_buffered_output_and_streams_live_output_to_attachments`
- P stops delivering output after detach — `tests/oc_pty.rs::oc_pty_stops_delivering_output_after_detach` (adapted: detaching consumes the attachment, so the check is that output still flows to others)
- P isolates output between sessions — `tests/oc_pty.rs::oc_pty_isolates_output_between_sessions`
- P notifies attachments with the exit code and rejects attach after exit — `tests/oc_pty.rs::oc_pty_notifies_attachments_with_the_exit_code_and_rejects_attach_after_exit`
- P defaults command, login args, and cwd from shell selection and location — `tests/oc_pty.rs::oc_pty_defaults_command_login_args_and_cwd_from_shell_selection_and_location`

**`pty/ticket.test.ts`**

- P consumes tickets once — `tests/oc_pty.rs::oc_ticket_consumes_tickets_once`
- P rejects tickets scoped to a different request — `tests/oc_pty.rs::oc_ticket_rejects_tickets_scoped_to_a_different_request`
- P rejects tickets after the TTL elapses — `tests/oc_pty.rs::oc_ticket_rejects_tickets_after_the_ttl_elapses`
- P rejects tickets scoped to a different workspace — `tests/oc_pty.rs::oc_ticket_rejects_tickets_scoped_to_a_different_workspace`
- P keeps PTY and client MCP targets apart — `tests/oc_pty.rs::oc_ticket_keeps_pty_and_client_mcp_targets_apart`

**`shell-cleanup.test.ts`**

- P removes expired output files across projects — `tests/oc_tools_backlog.rs::oc_shell_cleanup_removes_expired_output_files_across_sessions` (adapted: Telchar's own tool-output folders, where every file ages out)

**`shell-daemon.test.ts`**

- P runs a command with the server's environment, an absolute cwd and its metadata — `tests/oc_shell_daemon.rs::oc_runs_a_command_with_the_servers_environment_an_absolute_cwd_and_its_metadata` (adapted: the session environment stands in for the server's, the server token is kept out)
- D pages shell output at UTF-8 boundaries with byte cursors — client-server: OpenCode's Shell service pages a command's output by byte cursor for its clients; Telchar has no paged-output API (the model reads the output file)
- D retries an incomplete live character and consumes malformed bytes at exit — client-server: the same paged-output API (incomplete characters at a cursor)
- P counts lines like the spawner and reads only what reached the file after a write error — `tests/oc_shell_daemon.rs::oc_counts_lines_like_the_spawner` (adapted: a daemon command's result equals the spawner's, line counts and truncation notice included)
- D bounds what it reads to number lines the daemon has not counted yet — client-server: bounded reads for line counts the daemon has not reported; Telchar captures a daemon command's output from its file exactly as a spawned one's
- P reports a command lost with the daemon as killed, with what it wrote — `tests/oc_shell_daemon.rs::oc_reports_a_command_lost_with_the_daemon_as_killed_with_what_it_wrote`
- P records successful and failed exits without signalling a finished command — `tests/oc_shell_daemon.rs::oc_records_successful_and_failed_exits_without_signalling_a_finished_command`
- P recreates the output directory removed while the Location is open — `tests/oc_shell_daemon.rs::oc_recreates_the_output_directory_removed_while_the_location_is_open`
- P fails a command the daemon rejected instead of spawning it — `tests/oc_shell_daemon.rs::oc_fails_a_command_the_daemon_rejected_instead_of_spawning_it`
- P stops a timed-out command with SIGTERM, then SIGKILL after the grace period, and keeps it — `tests/oc_shell_daemon.rs::oc_stops_a_timed_out_command_with_sigterm_then_sigkill_after_the_grace_period_and_keeps_it`
- P forgets a command in the daemon before deleting its file, on remove and on eviction — `tests/oc_shell_daemon.rs::oc_forgets_a_command_in_the_daemon_once_it_is_reported` (adapted: no shell records to remove or evict; the daemon forgets a command once its result is reported)
- P takes its commands back after a restart and leaves other Locations' alone — `tests/oc_shell_daemon.rs::oc_takes_its_commands_back_after_a_restart_and_leaves_other_locations_alone`
- D a Location closed while the server runs keeps enforcing its commands' timeouts — client-server: Locations closed and reopened while the server runs; Telchar's server keeps one set of jobs per session for its whole life (reloads share it)
- D a closed Location and its replacement see the same commands, with one timer and one report each — client-server: the same (a closed Location and its replacement); nothing is taken back twice (tests/oc_shell_daemon.rs::oc_takes_its_commands_back_after_a_restart_and_leaves_other_locations_alone adopts twice)
- D finishes taking a Location's commands back even if the call that started it is interrupted — client-server: a Location's recovery interrupted by its caller; Telchar's server runs a session's recovery on a task of its own, so a dropped request cannot cut it short
- D the sweep keeps a running command's file, and deletes a finished one's file and forgets it — storage-model: the shell sweep's daemon side; Telchar removes output files by age, and the daemon forgets a command once it is reported
- P the spawner recreates the output directory removed while the Location is open — `tests/oc_shell_daemon.rs::oc_recreates_the_output_directory_removed_while_the_location_is_open` (both the daemon and the spawner)
- P starts the daemon on the first command, never on boot or sweep, and runs it with the server's environment — `../telchar/tests/e2e/serve.rs::a_background_command_survives_a_graceful_restart` (the real binary: no daemon at boot, one at the first command; the environment in oc_runs_a_command_with_the_servers_environment_an_absolute_cwd_and_its_metadata)

**`shell-restart.test.ts`**

- P settles a foreground call ${finished ? "whose command finished during the restart" : "whose command still runs"} and resumes its session ×2 — `../telchar/tests/e2e/serve.rs::a_foreground_command_survives_a_graceful_restart, a_background_command_survives_a_graceful_restart` (adapted: the interrupted call is settled as interrupted, and the command's result reaches the resumed session as its background notification)
- P stops a command ${starting ? "still being created" : "a foreground call waits on"} when the server shuts down without a handoff ×2 — `../telchar/tests/e2e/serve.rs::a_server_stopped_without_a_handoff_stops_its_commands` (adapted: without a handoff the daemon stops everything once its owner is gone, whether the call waited on it or it was still being created)

**`shell-result.test.ts`**

- D names the output file and the shell even when the output fits · keeps a truncated tail's own notice · says once that there was no output, and that a command still stopping is not done — deliberate: a stopped foreground call fails with "Command cancelled" without its output (see the deliberate differences in src/tool/shell.rs's tests)
- P reports a command killed without an exit code or signal of its own — `tests/oc_tools_backlog.rs::oc_shell_reports_a_command_killed_without_an_exit_code_of_its_own` (adapted: the notice, no metadata flag)
- D keeps a removed command's result unchanged — storage-model: removed command rows

**`shell-retention.test.ts`**

- D eviction makes progress past an already-removed shell — storage-model: eviction of retained shell records; Telchar keeps none beyond a session's jobs
- D does not inherit host process.env when creating a shell in a workspace-backed location — client-server: workspace-backed Locations

**`shell.test.ts`**

- P normalizes shell names — `tests/oc_shell_select.rs::oc_shell_normalizes_shell_names`
- P detects login shells — `tests/oc_shell_select.rs::oc_shell_detects_login_shells`
- P falls back when configured shell cannot be resolved — `tests/oc_shell_select.rs::oc_shell_falls_back_when_configured_shell_cannot_be_resolved`
- P falls back for terminal-only shells when compatibility is required — `tests/oc_shell_select.rs::oc_shell_falls_back_for_terminal_only_shells_when_compatibility_is_required`
- F builds command args per shell family — `tests/oc_tools.rs::oc_shell_passes_an_unmatched_zsh_glob_through_to_the_command` (POSIX families; Zsh now gets `+o nomatch`)
- F passes an unmatched zsh glob through to the command — `tests/oc_tools.rs::oc_shell_passes_an_unmatched_zsh_glob_through_to_the_command` (an unmatched glob failed the whole Zsh line)
- P resolves the environment shell without retaining a removed executable — `tests/oc_shell_select.rs::oc_shell_resolves_the_environment_shell_without_retaining_a_removed_executable`
- P rejects blacklisted shells case-insensitively — `tests/oc_shell_select.rs::oc_shell_rejects_blacklisted_shells_case_insensitively` (adapted: names compare case-insensitively on every platform)
- D normalizes Git Bash shell paths from env · resolves /usr/bin/bash from env to Git Bash · resolves bare bash to Git Bash before PATH · resolves bare PowerShell shells · resolves a configured app execution alias — platform: Windows / Git Bash / PowerShell / app execution aliases

**`tool-shell.test.ts`**

- P declarations reuse approvals while substitutions retain reject/once/always behavior — `src/tool/shell.rs::oc_shell_declarations_reuse_approvals_while_substitutions_ask`
- P pipeline redirect keeps the redirect target visible to exact approval and denial — `src/tool/shell.rs::oc_shell_pipeline_redirect_target_stays_visible`
- P external-directory rejection stops execution before a workspace marker is written — `src/tool/shell.rs::oc_shell_external_directory_rejection_stops_execution`
- P a numeric symlink operand still reaches outside without an external-directory prompt — `src/tool/shell.rs::oc_shell_numeric_symlink_operand_enforces_external_deny`
- P a continued directory operand resolves to the destination and enforces external-directory deny — `src/tool/shell.rs::oc_shell_continued_directory_operand_enforces_external_deny`
- P a nested deny prevents the substitution from running — `src/tool/shell.rs::oc_shell_conditional_substitution_nested_deny`
- P conditional substitutions respect ${reply} ×3 — `src/tool/shell.rs::oc_shell_conditional_substitutions_respect_reject, src/tool/shell.rs::oc_shell_conditional_substitutions_respect_once, src/tool/shell.rs::oc_shell_conditional_substitutions_respect_always`
- P ${fixture.shell}: ${fixture.command} ×5 — `src/tool/shell.rs::oc_shell_compound_syntax_approval_compatibility`
- P ${shell}: ${fixture.name} reuses existing approvals ×10 — `src/tool/shell.rs::oc_shell_ordinary_syntax_reuses_existing_approvals` (bash and zsh rows)
- D ${shell}: ${fixture.name} reuses existing approvals ×4 — platform: PowerShell rows
- P ${shell}: a loop body deny prevents execution ×2 — `src/tool/shell.rs::oc_shell_loop_body_deny_prevents_execution`
- D PowerShell: ordinary syntax reuses approvals: ${command} ×8 · PowerShell: always allow covers repeat execution and preserves exact deny: ${command} ×3 — platform: PowerShell
- P returns both parallel CodeMode shell results — `tests/oc_tools_backlog.rs::oc_shell_returns_both_parallel_code_mode_shell_results`
- P runs parallel Code Mode shells with the long default and notifies after a shorter timeout — `tests/oc_shell_backlog3.rs::oc_shell_runs_parallel_code_mode_shells_and_notifies_after_a_shorter_timeout` (adapted: results are text, and the default inside Code Mode stays the shell's two minutes, under the program's three-minute limit)
- P registers and returns real successful output from the active Location — `src/tool/shell.rs::oc_shell_registers_and_returns_real_output`
- P uses the session environment instead of the server environment — `src/tool/shell.rs::oc_shell_uses_the_session_environment_instead_of_the_process_one`
- P identifies agent shell commands without inheriting a stale session ID — `src/tool/shell.rs::oc_shell_identifies_agent_commands, src/tool/shell.rs::oc_shell_identifies_agent_commands_without_a_stale_session_id`
- P preserves an outer AI_AGENT marker in agent shell commands — `src/tool/shell.rs::oc_shell_preserves_an_outer_ai_agent_marker`
- P resolves a relative workdir from the active Location — `src/tool/shell.rs::oc_shell_resolves_a_relative_workdir`
- P reports a missing workdir — `src/tool/shell.rs::oc_shell_reports_a_missing_workdir`
- P permissions compound commands separately — `src/tool/shell.rs::oc_shell_permissions_compound_commands_separately`
- P captures stderr-only and mixed stdout/stderr output — `src/tool/shell.rs::oc_shell_captures_stderr_only_and_mixed_output`
- P rejects a workdir that stops being a directory during approval — `src/tool/shell.rs::oc_shell_rejects_a_workdir_that_stops_being_a_directory`
- P approves an explicit external workdir before shell execution — `src/tool/shell.rs::oc_shell_approves_an_explicit_external_workdir_first`
- P deduplicates external directory approvals across workdir and directory-change commands — `src/tool/shell.rs::oc_shell_deduplicates_external_approvals_across_workdir_and_cd`
- P approves an expanded external home directory — `src/tool/shell.rs::oc_shell_approves_an_expanded_external_home`
- P does not execute after external-directory or shell denial — `src/tool/shell.rs::oc_shell_does_not_execute_after_denial`
- P rejects malformed syntax across channels without partial execution — `src/tool/shell.rs::oc_shell_rejects_malformed_syntax_without_partial_execution`
- P preserves arithmetic and directory permissions in ${shell} ×2 — `src/tool/shell.rs::oc_shell_preserves_arithmetic_and_directory_permissions`
- P keeps non-zero exits useful — `src/tool/shell.rs::oc_shell_keeps_non_zero_exits_useful`
- P puts the exit status after the truncation marker when overflowing output fails — `src/tool/shell.rs::oc_shell_exit_status_follows_the_truncation_marker`
- P moves a foreground timeout to the background and delivers its original process result once — `src/tool/shell.rs::oc_shell_foreground_timeout_moves_to_background_and_reports_once`
- P returns a fast foreground result directly — `src/tool/shell.rs::oc_shell_returns_a_fast_foreground_result_directly`
- P preserves a timeout-promoted command's eventual failure — `src/tool/shell.rs::oc_shell_preserves_a_timeout_promoted_failure`
- P treats a foreground timeout of zero as the default timeout — `src/tool/shell.rs::oc_shell_foreground_timeout_of_zero_is_the_default`
- P still cancels a timeout-promoted shell through its existing job handle — `src/tool/shell.rs::oc_shell_still_cancels_a_timeout_promoted_command_through_its_job`
- P stops a background command when its explicit timeout expires — `src/tool/shell.rs::oc_shell_stops_a_background_command_at_its_timeout`
- P truncates the model view and points at the saved output file when output overflows — `src/tool/shell.rs::oc_shell_truncates_overflowing_output_from_the_end`
- P uses configured line limits — `src/tool/shell.rs::oc_shell_uses_configured_line_limits`
- P drops the partial first line so the truncation note counts only whole lines — `src/tool/shell.rs::oc_shell_drops_the_partial_first_line`
- P says how much of a single long line is shown — `src/tool/shell.rs::oc_shell_says_how_much_of_a_long_line_is_shown`
- P starts the truncated view on a whole UTF-8 character — `src/tool/shell.rs::oc_shell_truncated_view_starts_on_a_whole_character`
- P numbers lines exactly when the line limit truncates — `src/tool/shell.rs::oc_shell_numbers_lines_exactly_at_the_line_limit`
- P reports the shell ID for a running command — `src/tool/shell.rs::oc_shell_reports_the_shell_id_for_a_running_command`
- P reports shell ID progress once — `src/tool/shell.rs::oc_shell_reports_shell_id_progress_once`
- D names the tool call and background on the spans of the shell it starts — effect-internal: tracing spans
- D keeps a background daemon command's job across a Location reload and reports how it ended — client-server: Location reload / daemon hand-off
- P returns the shell id and PID for a background command — `src/tool/shell.rs::oc_shell_returns_the_shell_id_and_pid_for_a_background_command`
- P preserves a background command's non-zero exit — `src/tool/shell.rs::oc_shell_preserves_a_background_non_zero_exit`
- P persists a silent command that finishes before backgrounding — `src/tool/shell.rs::oc_shell_reports_a_silent_background_command`
- P updates and clears a running shell timeout — `src/tool/shell.rs::oc_shell_updates_and_clears_a_running_timeout`
- P escalates a shell timeout when the ready process ignores SIGTERM — `src/tool/shell.rs::oc_shell_escalates_a_timeout_when_sigterm_is_ignored`
- P words the status as an exit code — `src/tool/shell.rs::oc_shell_words_the_status_as_an_exit_code`
- P settles a shell terminated by an external signal — `src/tool/shell.rs::oc_shell_settles_a_command_ended_by_an_external_signal`
- P backgrounds a foreground command when the session is signaled — `src/tool/shell.rs::oc_shell_backgrounds_a_foreground_command_when_the_session_is_signaled`
- D stops a command the user stopped, keeps its file and fails the call with the tail, file and shell ID · ends a call the user stopped before its command started, without starting it · ends a call the user stopped while its working directory resolved, without starting it · says once that a stopped command wrote nothing · settles a stopped call without waiting for a command that ignores SIGTERM · stops a command the user stopped while it was being created — deliberate: a user's stop drops the running call, whose guard stops the command's process group (SIGTERM, then SIGKILL); a stopped foreground call fails with "Command cancelled" (see src/tool/shell.rs's a_dropped_foreground_call_stops_its_process_group)
- D stops a command the user stopped after its Location reloaded — client-server: Location reload / daemon hand-off
- D ${handoff ? "leaves a command running" : "stops a command"} when an interrupt ${handoff ? "during a handoff " : ""}cuts its call off while it ${starting ? "starts" : "runs"} ×4 — deliberate: tool/shell.rs: commands never outlive the session (no daemon hand-off)
- D records which call waits on a daemon command, and keeps no timeout for a restart — client-server: Location reload / daemon hand-off
- P lets an execute.after hook replace a stopped call's failure — `tests/oc_shell_backlog3.rs::oc_shell_lets_an_after_hook_replace_a_stopped_calls_failure` (adapted: the hook sees the failure's text)
- D stops a command whose call an interrupt cut off, with no handoff to take it over — deliberate: a user's stop drops the running call, whose guard stops the command's process group (SIGTERM, then SIGKILL); a stopped foreground call fails with "Command cancelled" (see src/tool/shell.rs's a_dropped_foreground_call_stops_its_process_group)

</details>

<details><summary>Shell scan and parse (1465 of 1465)</summary>


**`shell-parse-compatibility.test.ts`**

- P extracts resources, saved prefixes, and directories: %s %s %j ×25 — `tests/oc_shell_scan_backlog.rs::oc_scan_extracts_resources_saved_prefixes_and_directories` (POSIX rows)
- D extracts resources, saved prefixes, and directories: %s %s %j ×3 — deliberate: a bare `cd` is the home directory (unknown, so asked, when the script changes HOME), not a `cd *` command, and a quoted `~` is checked both as written and expanded; pinned by tests/oc_shell_scan_backlog.rs::oc_scan_extracts_resources_saved_prefixes_and_directories
- D extracts resources, saved prefixes, and directories: %s %s %j ×10 — platform: PowerShell rows
- P derives the prefix for long argument lists — `tests/oc_shell_scan_backlog2.rs::oc_scan_derives_the_prefix_for_long_argument_lists`
- D extracts inline PowerShell directory flags with case-insensitive names and quoted values · retains statement-head ForEach-Object cmdlet calls when non-scriptblock parameters are present — platform: PowerShell
- P {fixture.name} ×6 — `tests/oc_shell_scan_backlog2.rs::oc_scan_handles_the_former_tree_sitter_gaps` (POSIX rows)
- D {fixture.name} ×5 — platform: PowerShell rows
- D retains the shared directory command set: %s ×2 — deliberate: `chdir` changes directory as in OpenCode, but `set-location` and `push-location` are PowerShell's names; under a POSIX shell they are commands looked up on PATH, so they are checked as commands; pinned by tests/oc_shell_scan_backlog2.rs::oc_scan_retains_the_shared_directory_command_set
- D retains the shared directory command set: %s — platform: PowerShell row

**`shell-parse-parity.test.ts`**

- P scans generated supported syntax with valid saved prefixes and no fallback — `tests/oc_shell_scan_backlog2.rs::oc_scan_scans_generated_supported_syntax_with_valid_saved_prefixes` (the POSIX half of the generator)
- P extracts resources, saved prefixes, and directories in %s: %s ×22 — `tests/oc_shell_scan_backlog.rs::oc_scan_scans_the_native_parity_commands` (POSIX rows)
- D extracts resources, saved prefixes, and directories in %s: %s ×5 — platform: PowerShell rows
- P returns an explicit empty result for pure variable assignments without redirects — `src/tool/shell_scan.rs::oc_scan_assignment_only_input_has_no_command`
- P retains commandless redirects with matching saved prefixes: %s ×2 — `tests/oc_shell_scan_backlog2.rs::oc_scan_retains_commandless_redirects_with_matching_saved_prefixes`
- P fails explicitly for malformed %s syntax: %s ×6 — `src/tool/shell_scan.rs::oc_scan_malformed_structure_is_opaque` (POSIX rows)
- D fails explicitly for malformed %s syntax: %s ×3 — platform: PowerShell rows

**`shell-parse-syntax.test.ts`**

- D PowerShell invocation approvals include the operator instead of saving an ineffective prefix · PowerShell scriptblock callers preserve permission resources and usable approvals: %s ×8 — platform: PowerShell
- P ${shell} extracts commands without rejecting ordinary syntax: %s ×70 — `tests/oc_shell_scan_backlog.rs::oc_scan_extracts_commands_without_rejecting_ordinary_syntax` (the Bash and Zsh rows, one check each)
- P does not invent commands from a quoted second heredoc body — `tests/oc_shell_scan_backlog2.rs::oc_scan_does_not_invent_commands_from_a_quoted_second_heredoc_body`
- D keeps heredoc and here-string spans attached to their own commands across lists and pipelines — deliberate: a heredoc's owner's resource runs from its first word to the end of its body, so rules see what is fed to it, and so takes in the rest of its line; every other command on the line is still a resource of its own, in order; pinned by tests/oc_shell_scan_backlog2.rs::oc_scan_keeps_heredoc_and_here_string_commands_in_order
- D scans Zsh glob qualifiers, indirect parameter flags, and disown operators while rejecting code qualifiers — deliberate: a Zsh glob qualifier (`*(N)`, a syntax error in Bash) is refused as unanalyzable, the code-running ones included, rather than read with one shell's grammar; pinned by tests/oc_shell_scan_backlog2.rs::oc_scan_refuses_zsh_glob_qualifiers_including_code_qualifiers
- F %s rejects variable sinks when a substitution can build the subscript: %s ×5 — `tests/oc_shell_scan_backlog2.rs::oc_scan_rejects_variable_sinks_when_a_substitution_can_build_the_subscript` (these rows passed (adapted: flagged dynamic, so asked about and refused under any deny rule), but porting them against real shells showed more arithmetic the scan did not see: Zsh evaluates the operands of `shift`, `exit`, `return`, `break`, `continue`, `repeat` and of `printf`'s numeric conversions as arithmetic, and Bash and Zsh evaluate a value assigned to `RANDOM`, `OPTIND` (and Zsh's `SECONDS`, `LINES`...), where a subscript runs its substitutions (with `a=(1)`, `shift 'a[$(rm x)]'` runs `rm x` but was checked as `shift`); these are sinks now, and `export`/`typeset` assignments are flagged as plain ones are (`export NULLCMD=rm; >f` ran `rm` in Zsh))
- D PowerShell extracts commands without rejecting ordinary syntax: %s ×14 — platform: PowerShell

**`shell-parse.test.ts`**

- P splits bash commands and derives reusable prefixes — `src/tool/shell_scan.rs::oc_shell_parse_splits_commands_and_derives_prefixes`
- P rejects malformed syntax with an explicit scanner error — `src/tool/shell_scan.rs::oc_shell_parse_rejects_malformed_syntax`
- P preserves command resources and directories across compound forms — `src/tool/shell_scan.rs::oc_shell_parse_preserves_resources_across_compound_forms`
- P handles heredocs with the command permission resource — `src/tool/shell_scan.rs::oc_shell_parse_heredoc_resource_is_the_whole_command`
- P keeps source-shaped command heads under shell authorization: %s ×4 — `src/tool/shell_scan.rs::oc_shell_parse_source_shaped_heads_stay_under_shell_rules`
- P preserves declaration permission behavior for %s without hiding nested commands ×7 — `src/tool/shell_scan.rs::oc_shell_parse_declarations_keep_nested_commands`
- P declaration filtering retains directory checks inside command substitutions — `src/tool/shell_scan.rs::oc_shell_parse_declarations_keep_directory_checks_in_substitutions`
- D does not treat PowerShell commands as Bash declarations · splits PowerShell commands case-insensitively — platform: PowerShell
- P does not permission directory changes separately — `src/tool/shell_scan.rs::oc_shell_parse_directory_changes_are_not_shell_resources`
- P extracts static directory targets across escapes, end-of-options, literal dollars, and precommands — `src/tool/shell_scan.rs::oc_shell_parse_static_directory_targets`
- P retains commandless redirects, redirected declarations, and PowerShell method calls as permission resources — `src/tool/shell_scan.rs::oc_shell_parse_commandless_and_redirected_declarations`
- D extracts PowerShell directory parameters — platform: PowerShell
- P expands deterministic directory variables — `src/tool/shell_scan.rs::oc_shell_parse_expands_deterministic_directories`

**`shell-scan/adversarial.test.ts`**

- P scans visible Bash command positions: %s ×32 — `tests/oc_shell_scan_backlog.rs::oc_scan_scans_visible_bash_command_positions`
- P scans subscript-shaped text outside shell sinks: %s ×9 — `src/tool/shell_scan.rs::oc_scan_adversarial_subscript_text_outside_sinks`
- P keeps structurally uncertain Bash input opaque: %s ×4 — `src/tool/shell_scan.rs::oc_scan_adversarial_uncertain_input_is_opaque`
- P scans adversarial Bash input in bounded time: %s ×6 — `src/tool/shell_scan.rs::oc_scan_adversarial_input_in_bounded_time`
- P scans repeated zsh q flags in bounded time — `tests/oc_shell_scan_backlog2.rs::oc_scan_scans_repeated_zsh_q_flags_in_bounded_time`
- D scans visible PowerShell command positions: %s ×14 · reports incomplete PowerShell input: %s ×2 — platform: PowerShell

**`shell-scan/arithmetic.test.ts`**

- P preserves arithmetic without evaluating it: %s ×14 — `tests/oc_shell_scan_backlog.rs::oc_scan_preserves_arithmetic_without_evaluating_it`
- P reports explicit commands inside arithmetic: %s ×6 — `tests/oc_shell_scan_backlog.rs::oc_scan_reports_explicit_commands_inside_arithmetic`
- P recognizes arithmetic in existing shell contexts: %s ×5 — `tests/oc_shell_scan_backlog.rs::oc_scan_recognizes_arithmetic_in_existing_shell_contexts`
- P does not expand arithmetic inside single quotes — `tests/oc_shell_scan_backlog.rs::oc_scan_does_not_expand_arithmetic_inside_single_quotes`
- P rejects malformed arithmetic syntax: %s ×4 — `tests/oc_shell_scan_backlog.rs::oc_scan_rejects_malformed_arithmetic_syntax`
- D rejects malformed arithmetic syntax: %s — deliberate: `$((1; printf 2))` is read as an arithmetic expansion that names no command (every shell fails it as arithmetic when it runs); pinned by tests/oc_shell_scan_backlog.rs::oc_scan_rejects_malformed_arithmetic_syntax
- P bounds arithmetic nesting, input size, and repeated conditional work — `tests/oc_shell_scan_backlog.rs::oc_scan_bounds_arithmetic_nesting_input_size_and_repeated_work` (adapted: deep parentheses in one expansion scan (they name no command); conditionals around substitutions are refused past eleven levels, not sixteen)
- P ${shell} evaluates %s independently ×20 — `tests/oc_shell_scan_backlog2.rs::oc_scan_arithmetic_agrees_with_real_shells`

**`shell-scan/bash-safety.test.ts`**

- P ${shell} command syntax is visible: %s ×2 — `tests/oc_shell_scan_backlog2.rs::oc_scan_command_syntax_is_visible`
- P rejects malformed command positions: %s ×7 — `src/tool/shell_scan.rs::oc_scan_adversarial_command_positions`
- P recognizes shell whitespace %j ×2 — `tests/oc_shell_scan_backlog.rs::oc_scan_recognizes_shell_whitespace`
- D does not normalize non-shell whitespace %j ×5 — deliberate: a non-shell space (CR, VT, FF, NBSP, BOM) is refused or kept in its word, as the shell reads it (`printf\rok` is checked as that name), rather than always refused; pinned by tests/oc_shell_scan_backlog.rs::oc_scan_does_not_normalize_non_shell_whitespace
- P does not consume quoted command names as fd prefixes: %s ×3 — `tests/oc_shell_scan_backlog.rs::oc_scan_does_not_consume_quoted_command_names_as_fd_prefixes`
- P keeps unsupported group positions and empty command names opaque: %s ×6 — `src/tool/shell_scan.rs::oc_scan_keeps_dynamic_command_names`
- P retains commandless redirects as explicit permission resources: %s ×6 — `tests/oc_shell_scan_backlog.rs::oc_scan_retains_commandless_redirects_as_permission_resources` (adapted: a commandless command has no words; its saved prefix is the operator's)
- P still requires redirect targets: %s ×5 — `tests/oc_shell_scan_backlog.rs::oc_scan_still_requires_redirect_targets`
- F still requires redirect targets: %s — `tests/oc_shell_scan_backlog.rs::oc_scan_still_requires_redirect_targets` (`X=x > # comment` read `#` as the redirect's target and `comment` as a command; a `#` after a blank starts a comment, so the redirect has no target and the input is refused, as the shell refuses it)
- P retains file redirects on compound groups and trailing assignments: %s ×5 — `tests/oc_shell_scan_backlog.rs::oc_scan_retains_file_redirects_on_groups_and_trailing_assignments` (adapted: the redirect's resource has no words)
- F does not invent redirect commands for pure group descriptor duplications: %s ×3 — `tests/oc_shell_scan_backlog.rs::oc_scan_invents_no_redirect_commands_for_group_descriptor_duplications` (a group's descriptor duplication (`(make) 2>&1`) became a resource of its own, so the command also asked about `2>&1`; pure duplications and closes are no resource now)
- P retains both redirect resources and explicit substitutions in commandless redirects: %s ×4 — `tests/oc_shell_scan_backlog.rs::oc_scan_retains_redirect_resources_and_substitutions_in_commandless_redirects` (adapted: resources, since the redirect's has no words)
- P scans a list following a group redirect suffix — `tests/oc_shell_scan_backlog.rs::oc_scan_scans_a_list_following_a_group_redirect_suffix` (adapted: the redirect's resource has no words)
- P retains explicit colon commands and their redirects after a group — `tests/oc_shell_scan_backlog.rs::oc_scan_retains_colon_commands_and_their_redirects_after_a_group`
- P does not repeatedly rescan nested conditionals — `tests/oc_shell_scan_backlog.rs::oc_scan_does_not_repeatedly_rescan_nested_conditionals` (adapted: eleven levels (deeper ones are refused))
- P does not lose commands through delimiter or quote confusion: %s ×3 — `tests/oc_shell_scan_backlog.rs::oc_scan_does_not_lose_commands_through_delimiter_or_quote_confusion`
- D does not lose commands through delimiter or quote confusion: %s — deliberate: a quoted `)` in a substitution nested in a quoted one is refused as unanalyzable, which asks rather than guesses; pinned by tests/oc_shell_scan_backlog.rs::oc_scan_does_not_lose_commands_through_delimiter_or_quote_confusion
- P ${shell}: %s ×3 — `tests/oc_shell_scan_backlog2.rs::oc_scan_names_every_probe_the_shell_runs_in_every_context`
- P ${shell} preserves commands around redirect-only syntax: %s ×12 — `tests/oc_shell_scan_backlog2.rs::oc_scan_preserves_commands_around_redirect_only_syntax`

**`shell-scan/bash-syntax.test.ts`**

- P extracts actual command nodes: %s ×62 — `tests/oc_shell_scan_backlog.rs::oc_scan_extracts_actual_command_nodes`
- D extracts actual command nodes: %s ×8 — deliberate: valid syntax the scanner refuses as unanalyzable (an unparenthesized case or a heredoc inside a quoted substitution, a delimiter split by a line continuation, `time` before `[[`/`!`), so it is asked about rather than guessed at, and an arithmetic command or subscript assignment kept as a command of its own; pinned by tests/oc_shell_scan_backlog.rs::oc_scan_extracts_actual_command_nodes
- P ${shell} accepts the source grammar: ${source} ×140 — `tests/oc_shell_scan_backlog.rs::oc_scan_fixtures_are_accepted_by_bash_and_zsh`
- P ${shell} runs only the explicitly found probes: %s ×22 — `tests/oc_shell_scan_backlog2.rs::oc_scan_finds_only_the_probes_the_shell_runs`
- P rejects incomplete syntax: %s ×7 — `tests/oc_shell_scan_backlog.rs::oc_scan_rejects_incomplete_syntax`
- D scans a Zsh brace group closed after a redirect — deliberate: `}` right after a redirect closes a group only in Zsh, so the scan refuses `{ a && >f }` rather than pick a reading; pinned by tests/oc_shell_scan_backlog.rs::oc_scan_refuses_a_brace_group_closed_after_a_redirect
- P preserves raw lexical spelling of ANSI-C and locale quoted words — `tests/oc_shell_scan_backlog.rs::oc_scan_preserves_the_raw_spelling_of_ansi_c_and_locale_quoted_words`
- D decodes unknown ANSI-C escapes like %s: %s ×6 · decodes unknown escapes in ANSI-C heredoc delimiters like each dialect — deliberate: Telchar reads one grammar for every POSIX shell and refuses an ANSI-C escape the shells decode differently, rather than decoding it per dialect
- P rejects ANSI-C escapes whose value differs between shells in %s: %s ×5 — `tests/oc_shell_scan_backlog.rs::oc_scan_rejects_ansi_c_escapes_whose_value_differs_between_shells`
- F rejects ANSI-C escapes whose value differs between shells in %s: %s ×2 — `tests/oc_shell_scan_backlog.rs::oc_scan_rejects_ansi_c_escapes_whose_value_differs_between_shells` (`$'a\0b'` was read as `ab` where Bash ends the word at the NUL (so `$'curl\0z'` runs `curl` but was checked as `curlz`), and `\cX` was decoded although the shells read it differently; both are refused now)
- P retains explicit substitutions without evaluating expressions: %s ×2 — `tests/oc_shell_scan_backlog.rs::oc_scan_retains_explicit_substitutions_without_evaluating_expressions`
- F retains explicit substitutions without evaluating expressions: %s ×2 — `tests/oc_shell_scan_backlog.rs::oc_scan_retains_explicit_substitutions_without_evaluating_expressions` (Bash 5.3's `${ cmd; }` and `${| cmd; }` run `cmd` in the current shell, but the scan read them as parameter expansions and saw no command, so `echo "${ rm -rf x; }"` was checked as `echo` alone and passed a deny rule on `rm`; they are refused as unanalyzable now (OpenCode reads the commands inside))
- D retains explicit substitutions without evaluating expressions: %s ×2 — deliberate: a named `coproc` with a compound body and an extglob pattern in `case` are refused as unanalyzable, which asks rather than guesses
- P preserves heredoc permission resources and saved prefixes: %s ×4 — `tests/oc_shell_scan_backlog.rs::oc_scan_preserves_heredoc_permission_resources_and_saved_prefixes`
- P does not reinterpret the tail of a here-string operator: %s ×4 — `tests/oc_shell_scan_backlog.rs::oc_scan_does_not_reinterpret_the_tail_of_a_here_string_operator`
- P uses identical delimiter decoding in every command context: %j ×12 — `tests/oc_shell_scan_backlog.rs::oc_scan_uses_identical_delimiter_decoding_in_every_context` (adapted: an empty delimiter's line stays in the cat command's resource)
- P real Bash agrees with delimiter quoting: %s ×8 — `tests/oc_shell_scan_backlog2.rs::oc_scan_real_bash_agrees_with_delimiter_quoting`
- D posix reports both readings of a double parenthesis · reads Bash and Zsh syntax precisely where Dash diverges: %s ×2 · reads a reserved word after a redirect as a Zsh keyword · scans safe Zsh parameter flags, Zsh repeat loops, and Bash extglob arguments · derives the dialect from the shell executable: %s ×5 — deliberate: Telchar reads one grammar for every POSIX shell, whatever the executable; a reading only some shells give is kept as an alternate, checked against deny rules

**`shell-scan/closure.test.ts`**

- P {source} ×8 — `tests/oc_shell_scan_backlog.rs::oc_scan_keeps_an_unterminated_quote_opaque_in_every_context`
- P single quotes suppress active syntax: %s — `tests/oc_shell_scan_backlog.rs::oc_scan_single_quotes_suppress_active_syntax`
- P {source} ×16 — `tests/oc_shell_scan_backlog.rs::oc_scan_keeps_parameter_expansions_in_command_position_in_every_context`

**`shell-scan/compound-parity.test.ts`**

- P ${shell}: ${source} ×160 — `tests/oc_shell_scan_backlog.rs::oc_scan_accepts_compound_function_bodies_as_braced_ones`
- P keeps compound function bodies inside command substitutions: %s ×3 — `tests/oc_shell_scan_backlog2.rs::oc_scan_keeps_compound_function_bodies_inside_command_substitutions`
- D keeps compound function bodies inside command substitutions: %s — deliberate: an unparenthesized `case` inside a quoted substitution is refused as unanalyzable, which asks; pinned by tests/oc_shell_scan_backlog2.rs::oc_scan_keeps_compound_function_bodies_inside_command_substitutions
- P {source} ×5 — `tests/oc_shell_scan_backlog2.rs::oc_scan_reads_zsh_short_for_loops_as_their_long_form`
- P retains commands in nested shorthand loops: %s ×7 — `tests/oc_shell_scan_backlog2.rs::oc_scan_retains_commands_in_nested_shorthand_loops`
- P ${shell}: %s ×6 — `tests/oc_shell_scan_backlog2.rs::oc_scan_real_shells_run_compound_function_bodies` (adapted: the `case` body inside a substitution is refused (see above))

**`shell-scan/generated.test.ts`**

- P decomposes every combination of static commands and separators — `tests/oc_shell_scan_backlog2.rs::oc_scan_decomposes_every_combination_of_static_commands_and_separators`
- P keeps quoted and escaped separators in arguments — `tests/oc_shell_scan_backlog2.rs::oc_scan_keeps_quoted_and_escaped_separators_in_arguments`
- P fails closed when valid commands are mutated with malformed syntax — `tests/oc_shell_scan_backlog2.rs::oc_scan_fails_closed_when_valid_commands_are_mutated_with_malformed_syntax`
- P retains generated dynamic command heads without resolving them — `tests/oc_shell_scan_backlog2.rs::oc_scan_retains_generated_dynamic_command_heads_without_resolving_them`
- P keeps wrappers and shell evaluators at their delegated boundary — `tests/oc_shell_scan_backlog2.rs::oc_scan_keeps_wrappers_and_shell_evaluators_at_their_delegated_boundary`
- D decomposes every combination of static commands and separators · keeps quoted and escaped separators in arguments · fails closed when valid commands are mutated with malformed syntax · distinguishes variable expressions from delegated execution · extracts nested commands in directory expressions without evaluating variables — platform: PowerShell

**`shell-scan/mutation.test.ts`**

- P keeps malformed Bash input opaque: %s ×4 — `src/tool/shell_scan.rs::oc_scan_malformed_structure_is_opaque` (malformed Bash input stays opaque)
- D keeps incomplete PowerShell input opaque: %s ×3 — platform: PowerShell

**`shell-scan/oracle.test.ts`**

- P discovers at least bash on PATH — `tests/shell_differential.rs` (real-shell oracle (Telchar's differential runner checks the scanner against Bash, Zsh, sh, Dash and Bash 3.2))
- P reports or rejects real-shell execution: %j ×2 — `tests/shell_differential.rs` (real-shell oracle (Telchar's differential runner checks the scanner against Bash, Zsh, sh, Dash and Bash 3.2))
- P reports or rejects in %s: %j ×8 — `tests/shell_differential.rs` (real-shell oracle (Telchar's differential runner checks the scanner against Bash, Zsh, sh, Dash and Bash 3.2))
- P reports the directory a real shell changes to: %s ×4 — `tests/shell_differential.rs` (real-shell oracle (Telchar's differential runner checks the scanner against Bash, Zsh, sh, Dash and Bash 3.2))

**`shell-scan/parity-regressions.test.ts`**

- P preserves deeply indented function definitions: %s — `tests/oc_shell_scan_backlog.rs::oc_scan_preserves_deeply_indented_function_definitions`
- D preserves deeply indented function definitions: %s — deliberate: Zsh's anonymous function `() { ... }` is refused as unanalyzable, which asks
- P retains conditional process substitutions and permission resources: %s ×2 — `tests/oc_shell_scan_backlog.rs::oc_scan_retains_conditional_process_substitutions`
- P ${shell} preserves line continuations at function boundaries: %s ×6 — `tests/oc_shell_scan_backlog.rs::oc_scan_preserves_line_continuations_at_function_boundaries` (51 of the 72 sources)
- D ${shell} preserves line continuations at function boundaries: %s ×2 — deliberate: a continuation between a function's name and its `()`, or one ending a comment inside a quoted substitution, is refused as unanalyzable (21 of 72 sources), which asks; none is read without its command (tests/oc_shell_scan_backlog.rs::oc_scan_preserves_line_continuations_at_function_boundaries)
- P ${shell} preserves comments between a function head and its body: %s ×5 — `tests/oc_shell_scan_backlog.rs::oc_scan_preserves_comments_between_a_function_head_and_its_body` (48 of the 54 sources)
- D ${shell} preserves comments between a function head and its body: %s — deliberate: a comment holding `)` between a function's head and body inside a quoted substitution is refused (6 of 54 sources), which asks
- P ${shell} preserves function resources, saved prefixes, and directories: %s — `tests/oc_shell_scan_backlog.rs::oc_scan_preserves_function_resources` (52 of the 60 sources)
- D ${shell} preserves function resources, saved prefixes, and directories: %s — deliberate: `function name` followed by a bare subshell or arithmetic body is refused (8 of 60 sources), which asks
- P ${shell} really executes the extracted command: %s ×11 — `tests/oc_shell_scan_backlog.rs::oc_scan_finds_the_command_the_shell_really_executes` (against real bash and zsh)
- D ${shell} really executes the extracted command: %s ×3 — deliberate: a continuation between a function's name and its `()`, and Zsh's anonymous function, are refused, which asks (tests/oc_shell_scan_backlog.rs::oc_scan_finds_the_command_the_shell_really_executes)
- D preserves Zsh anonymous functions and parenthesized loop permissions: %s ×5 · accepts anonymous-function compositions without recovery artifacts: $source ×3 — deliberate: Zsh's anonymous functions and `while() { ... }` loops are refused as unanalyzable, which asks; pinned by tests/oc_shell_scan_backlog.rs::oc_scan_refuses_zsh_anonymous_functions_and_parenthesized_loops
- P does not turn quoted process-substitution text into commands: %s ×5 — `tests/oc_shell_scan_backlog.rs::oc_scan_does_not_turn_quoted_process_substitution_text_into_commands`

**`shell-scan/powershell-runtime.test.ts`**

- D accepts supported PowerShell syntax without an opaque escape hatch: %s ×24 · successful PowerShell scans cover real parser boundaries and executed probe calls — platform: PowerShell

**`shell-scan/powershell-safety.test.ts`**

- D backticks in single quotes cannot hide subsequent executions · recognizes comments after escaped whitespace at a token boundary %j ×11 · keeps backtick whitespace inside strings literal: %j ×8 · keeps embedded greater-than text distinct from redirects: %s ×2 · recognizes expression-mode comments without inventing command heads: %s ×16 · ends nested block comments at %j ×3 · keeps block delimiters inside strings: %s ×5 · preserves doubled double quotes in argument values · recognizes comments after complete literal tokens: %s ×3 · keeps generic-token quotes distinct from standalone strings · block matching agrees with tokenization after a merging redirect · refuses unsupported lexical modes: %s ×3 · ends stop-parsing at %j even adjacent to completed tokens ×3 · reports malformed or unsupported lexical syntax: %s ×21 · preserves commands with directory variables for Core policy through %s ×7 · preserves directory command syntax without deciding directory policy: %s ×11 · keeps command aliases visible: %s ×5 · retains command names and paths without resolving them: %s ×6 · recursively extracts commands from nested script blocks · keeps hashes within words out of block-comment detection · never invents a command after a trailing %j ×5 · does not clear a dangling pipeline with a new empty statement: %s ×4 · scans valid redirects without consuming command arguments · bounds script block nesting and input size · scans compound subexpressions with expression-mode comments inside expandable strings · recognizes block comments immediately after expression tokens: %s ×7 · rejects mid-token here-string openers and preserves subsequent commands · does not hide commands across lexical mode boundaries: %s ×108 — platform: PowerShell

**`shell-scan/powershell-syntax.test.ts`**

- D extracts command resources from %s ×50 · distinguishes standalone continuations from escapes inside tokens: %j ×3 · decodes literal backtick escapes without evaluating expressions · preserves word offsets relative to each raw command, including nested invocations · retains caller and lexical statement-head context: %s ×9 · bounds and reports incomplete lexical structures: %s ×8 · bounds mixed expression, string, and block recursion — platform: PowerShell

**`shell-scan/redirect.test.ts`**

- P keeps redirects visible across lists and pipelines: %s ×8 — `src/tool/shell_scan.rs::oc_scan_redirects_stay_visible_across_lists_and_pipelines`
- P scans redirect positions across generated list and pipeline boundaries — `src/tool/shell_scan.rs::oc_scan_redirect_positions_across_generated_boundaries`
- P keeps full redirect resource, lexical words, and nested redirect-target commands — `src/tool/shell_scan.rs::oc_scan_redirect_keeps_full_resource_and_nested_target_commands`
- P retains trailing redirect span after a continuation on pipeline RHS — `src/tool/shell_scan.rs::oc_scan_redirect_after_continuation_on_pipeline_rhs`
- P saved prefixes cover their standalone continuation command: %j ×6 — `src/tool/shell_scan.rs::oc_scan_saved_prefixes_cover_standalone_continuations`
- P preserves meaningful raw syntax before an ignored trailing continuation: %j ×4 — `src/tool/shell_scan.rs::oc_scan_meaningful_raw_syntax_before_trailing_continuation`
- P assignment then redirect on a pipeline RHS retains the full command and trailing redirect — `src/tool/shell_scan.rs::oc_scan_assignment_then_redirect_on_pipeline_rhs`
- P redirect before cd operand retains the target directory — `src/tool/shell_scan.rs::oc_scan_redirect_before_cd_operand_keeps_the_directory`

**`shell-scan/scan.test.ts`**

- P accepts empty scripts and blank lines: %j ×6 — `src/tool/shell_scan.rs::oc_scan_accepts_empty_scripts_and_blank_lines`
- P does not treat blank lines or comments as missing commands: %j ×3 — `src/tool/shell_scan.rs::oc_scan_blank_lines_and_comments_are_not_missing_commands`
- P retains required operands across line breaks after %s ×4 — `src/tool/shell_scan.rs::oc_scan_retains_required_operands_across_line_breaks`
- P scans a static command — `src/tool/shell_scan.rs::oc_scan_scans_a_static_command`
- P scans every command in lists and pipelines — `src/tool/shell_scan.rs::oc_scan_scans_every_command_in_lists_and_pipelines`
- P does not split operators inside quoted or escaped arguments — `src/tool/shell_scan.rs::oc_scan_does_not_split_operators_inside_quotes_or_escapes`
- P scans commands substituted into an argument — `src/tool/shell_scan.rs::oc_scan_scans_commands_substituted_into_an_argument`
- P scans substitutions in assignment values and redirect targets — `src/tool/shell_scan.rs::oc_scan_scans_substitutions_in_assignments_and_redirect_targets`
- P scans substitutions inside parameter operators — `src/tool/shell_scan.rs::oc_scan_scans_substitutions_inside_parameter_operators`
- P recursively scans substitutions and preserves shell quote rules — `src/tool/shell_scan.rs::oc_scan_recursively_scans_substitutions_with_quote_rules`
- P makes the whole result opaque when a nested scan is opaque: %s ×2 — `src/tool/shell_scan.rs::oc_scan_whole_result_is_opaque_when_a_nested_scan_is`
- P bounds substitution nesting and input size — `src/tool/shell_scan.rs::oc_scan_bounds_substitution_nesting_and_input_size`
- P preserves dynamic command syntax without resolving its name — `src/tool/shell_scan.rs::oc_scan_keeps_dynamic_command_names`
- P finds the command after static assignment prefixes — `src/tool/shell_scan.rs::oc_scan_finds_the_command_after_assignment_prefixes`
- P keeps delegated execution at the invoked command boundary: %s ×5 — `src/tool/shell_scan.rs::oc_scan_keeps_delegated_execution_at_the_invoked_command`
- P scans common compound execution: %s ×8 — `src/tool/shell_scan.rs::oc_scan_scans_common_compound_execution`
- P returns opaque for malformed conditionals: %s ×3 — `src/tool/shell_scan.rs::oc_scan_malformed_conditionals_are_opaque`
- P keeps redirects in resources across list operators — `src/tool/shell_scan.rs::oc_scan_keeps_redirects_in_resources_across_lists`
- P recognizes redirects without surrounding whitespace — `src/tool/shell_scan.rs::oc_scan_recognizes_redirects_without_whitespace`
- P returns opaque for malformed command structure: %s ×7 — `src/tool/shell_scan.rs::oc_scan_malformed_structure_is_opaque`
- P ignores comments outside words — `src/tool/shell_scan.rs::oc_scan_ignores_comments_outside_words`
- P scans heredoc commands and expansions: %s ×2 — `src/tool/shell_scan.rs::oc_scan_scans_heredoc_commands_and_expansions`
- P does not invent a command for assignment-only input — `src/tool/shell_scan.rs::oc_scan_assignment_only_input_has_no_command`
- P scans assignment-only boundaries without evaluating their effects: %s ×7 — `src/tool/shell_scan.rs::oc_scan_assignment_only_boundaries`
- P scans parameter operator grammar without interpreting values: %s ×2 — `src/tool/shell_scan.rs::oc_scan_parameter_operator_grammar`
- P scans Bash lexical forms without interpreting shell values: %s ×6 — `src/tool/shell_scan.rs::oc_scan_bash_lexical_forms`
- P bounds nested parameter expansions — `src/tool/shell_scan.rs::oc_scan_bounds_nested_parameter_expansions`
- P retains Bash quotes and escapes while excluding assignment prefixes and redirects — `src/tool/shell_scan.rs::oc_scan_lexical_provenance_quotes_assignments_and_redirects`
- P does not mistake quoted assignment-like words or fd numbers for shell syntax — `src/tool/shell_scan.rs::oc_scan_quoted_assignment_like_words_and_fd_numbers_are_words`
- P retains nested Bash substitutions and continuations from the original token — `src/tool/shell_scan.rs::oc_scan_retains_nested_substitutions_and_continuations`
- D retains PowerShell invocation quotes, escaped words, and empty arguments · keeps separate PowerShell literal tokens and nested script block spans · keeps adjacent invocation operators in resources · does not carry redirect state through comments · scans module-qualified commands · splits carriage-return statement separators · splits CRLF statement separators · ends comments at carriage returns · scans static commands and pipelines · keeps separators inside strings · keeps escaped command separators in the argument · keeps escaped newlines in a started generic token · uses PowerShell quote escaping rules · does not treat backticks as escapes in verbatim strings · fails closed for PowerShell smart quotes · excludes PowerShell redirects and their targets from words · returns opaque for malformed PowerShell tokens: %s ×2 · keeps delegated PowerShell execution at the invoked command boundary: %s ×11 · recursively scans PowerShell script blocks · scans PowerShell commands separated by the background operator · ignores braces in PowerShell script-block comments · ignores comments and keeps redirects in resources · accepts empty PowerShell statements: %s ×3 · reports incomplete PowerShell syntax: %s ×2 — platform: PowerShell

</details>

<details><summary>Permission (177 of 177)</summary>


**`config/policy.test.ts`**

- P preserves last-match precedence for tool.use without granting approvals — `tests/oc_policy.rs::oc_policy_preserves_last_match_precedence_for_tool_use_without_granting_approvals`
- D organization tool.use policy overrides authored policy — cloud: organization / Console / integration policies
- P matches tool.use file policies without case where file systems ignore it by default — `tests/oc_policy.rs::oc_policy_matches_tool_use_file_policies_without_case_where_file_systems_ignore_it_by_default` (adapted: an authored policy (organization policies are OpenCode Console's))
- D filters plugin-provided providers with ordered wildcard policies — cloud: organization / Console / integration policies
- D prevents project policy from overriding user-global policy — deliberate: config.rs: project rules come after (and so override) global ones
- D reloads changed policies — cloud: organization / Console / integration policies
- P denies permissions matched as action:resource — `tests/oc_policy.rs::oc_policy_denies_permissions_matched_as_action_resource`
- P turns an ask into a deny but never grants — `tests/oc_policy.rs::oc_policy_turns_an_ask_into_a_deny_but_never_grants`
- P lets a later allow lift an earlier broad deny — `tests/oc_policy.rs::oc_policy_lets_a_later_allow_lift_an_earlier_broad_deny`
- P denies every permission with a bare wildcard — `tests/oc_policy.rs::oc_policy_denies_every_permission_with_a_bare_wildcard`
- D lets organization provider statements override authored documents · lets an organization allow restore a provider denied by the user · names the organization when its permission statement decides: ${input.organization} ×2 · rebuilds the catalog when the organization's policy changes · requires one Console organization through MDM policy alone · keeps an integration's account out of a bare-ID allow · decides a well-known origin's providers by the origin: ${effect} ×2 · removes built-in and plugin web search providers that websearch.use denies · converts legacy statements in Console config before enforcement sees them — cloud: organization / Console / integration policies

**`file-access-path.test.ts`**

- P resolves an active relative existing file target — `tests/oc_permission_backlog2.rs::oc_file_access_resolves_targets_inside_the_project` (adapted: `Ctx::resolve`)
- P resolves an active relative prospective file target — `tests/oc_permission_backlog2.rs::oc_file_access_resolves_targets_inside_the_project` (adapted: `Ctx::resolve`)
- P requires external-directory authorization for a relative lexical escape — `tests/oc_permission_backlog2.rs::oc_file_access_requires_external_approval_outside_the_project` (adapted: the request names the file and saves its folder (or repository))
- P allows a relative path outside the Location but inside the project worktree — `tests/oc_permission_backlog2.rs::oc_file_access_allows_a_path_outside_the_folder_but_inside_the_project`
- F does not treat a filesystem-root project sentinel as an internal boundary — `tests/oc_file_access_boundary.rs::oc_file_access_does_not_treat_a_filesystem_root_project_as_an_internal_boundary` (a project root of `/` put every path inside the project, so nothing asked `external_directory`; the working directory is the boundary then, as OpenCode's Location is. Decided, safer than OpenCode: the home folder is no boundary either, and a session working in `/` or `~` has none (oc_file_access_treats_a_home_folder_project_as_no_boundary, oc_file_access_gives_a_session_working_in_root_or_home_no_boundary))
- D resolves a prospective target below an external symlink lexically — deliberate: a path is judged by where it really is, so a file created through a link out of the project asks `external_directory` first (pinned by tests/oc_permission_backlog2.rs::oc_file_access_judges_a_target_below_an_external_symlink_by_where_it_is)
- P follows an in-location symlink using ordinary filesystem semantics — `tests/oc_permission_backlog2.rs::oc_file_access_resolves_targets_inside_the_project` (adapted: `Ctx::resolve`)
- P accepts an explicit absolute in-location target without external approval — `tests/oc_permission_backlog2.rs::oc_file_access_resolves_targets_inside_the_project` (adapted: `Ctx::resolve`)
- P requires external-directory authorization for an explicit external absolute target — `tests/oc_permission_backlog2.rs::oc_file_access_requires_external_approval_outside_the_project` (adapted: the request names the file and saves its folder (or repository))
- P resolves an existing external file target — `tests/oc_permission_backlog2.rs::oc_file_access_requires_external_approval_outside_the_project` (adapted: the request names the file and saves its folder (or repository))
- D uses an explicit file kind without treating an existing directory as the target boundary — other: each tool resolves the kind of path it takes (write a file, glob a folder), so there is no explicit kind to pass
- P authorizes prospective external descendants at their lexical parent — `tests/oc_permission_backlog2.rs::oc_file_access_requires_external_approval_outside_the_project` (adapted: the request names the file and saves its folder (or repository))
- P saves external approval at the enclosing repository on the host filesystem — `tests/oc_external_approvals.rs::oc_file_access_saves_external_approval_at_the_enclosing_repository_on_the_host_filesystem`
- D stats and finds the repository through the Location's Environment driver — client-server: Location Environment driver
- D ignores unknown path input fields — effect-internal: schema input decoding
- F expands a leading tilde against the home directory — `tests/oc_permission_backlog2.rs::oc_file_access_expands_a_leading_tilde_against_home` (a bare `~` was a file named `~` in the working folder; it is the home folder now)
- D normalizes Windows shell drive path %s before resolution ×4 — platform: Windows drive paths
- P resolves a tilde path as an external home target — `tests/oc_permission_backlog2.rs::oc_file_access_expands_a_leading_tilde_against_home`
- D treats a tilde path as in-location when the location is home — deliberate: a session working in the home folder itself has no project boundary, so a `~/` path still asks `external_directory` (decided with the `/` and home project-root fix; pinned by tests/oc_permission_backlog2.rs::oc_file_access_expands_a_leading_tilde_against_home)

**`file-access.test.ts`**

- D returns an absolute target and preserves invocation identity on the read assertion — effect-internal: invocation identity on the assertion
- P authorizes an external directory before the file's read rules — `tests/oc_permission_backlog2.rs::oc_file_access_authorizes_an_external_directory_before_the_read`
- P propagates ${action} denial without continuing authorization ×2 — `tests/oc_permission_backlog2.rs::oc_file_access_propagates_a_denial_without_continuing`
- P reuses a sibling's directory approval only for the supplied recovery call — `tests/oc_permission_backlog2.rs::oc_file_access_reuses_a_siblings_directory_approval_only_for_its_recovery` (adapted: the read tool's near-miss recovery)
- P checks the external directory for a target that is not a sibling — `tests/oc_permission_backlog2.rs::oc_file_access_reuses_a_siblings_directory_approval_only_for_its_recovery` (adapted: the read tool's near-miss recovery)
- P batches external resources in first-seen order and preserves broader repository saves — `tests/oc_permission_backlog3.rs::oc_file_access_batches_external_resources_in_first_seen_order` (adapted: the folders the paths are in, as the shell tool batches them)

**`permission.test.ts`**

- P returns the evaluated effect and only queues prompts — `src/permission.rs::oc_permission_returns_the_evaluated_effect_and_only_asks_when_needed`
- P evaluates against an explicit agent — `src/permission.rs::oc_permission_evaluates_against_an_explicit_agent`
- P allows and denies from explicit rules without asking — `src/permission.rs::oc_permission_allows_and_denies_from_explicit_rules_without_asking`
- P checks for a deny without asking — `src/permission.rs::oc_permission_checks_for_a_deny_without_asking`
- P reports whether a request is already allowed without asking — `src/permission.rs::oc_permission_reports_whether_a_request_is_already_allowed`
- P matches Windows rule resources against slash-normalized file access resources — `src/permission.rs::oc_permission_matches_windows_rules_against_slash_normalized_resources`
- P matches file rules without case where file systems ignore it by default — `src/permission.rs::oc_permission_matches_file_rules_without_case_where_files_ignore_it`
- P allows managed output reads without granting external directory access — `src/permission.rs::oc_permission_allows_managed_output_reads_without_external_access`
- P uses build permissions when the Session agent is omitted — `tests/oc_permission_backlog2.rs::oc_permission_uses_build_permissions_when_the_agent_is_omitted`
- D denies omitted-agent permissions when no primary default agent exists — deliberate: a session always runs as an agent and the built-in agents always exist, so there is no omitted agent without a default to deny for
- P evaluates bash with the normal configured-rule semantics — `src/permission.rs::oc_permission_evaluates_shell_with_normal_rule_semantics`
- P merges session rules after agent rules and before saved approvals — `src/permission.rs::oc_permission_session_rules_after_agent_rules_before_saved_approvals`
- P uses saved bash approvals while preserving configured deny precedence — `src/permission.rs::oc_permission_saved_approvals_keep_configured_deny_precedence`
- P resolves an asked permission once — `src/permission.rs::oc_permission_resolves_an_asked_permission_once`
- D shows a nested call's request on its parent's row until the scope closes · drops undefined metadata values so pending requests encode as JSON — client-server: pending-request rows and JSON encoding
- P defects when an asked permission is declined — `src/permission.rs::oc_permission_declining_fails_the_request`
- P rejects sibling requests in the same step and leaves another step's request pending — `tests/oc_permission_backlog2.rs::oc_permission_rejecting_a_call_stops_its_sibling` (adapted: a rejection stops the turn, so the step's other calls are not run or asked about)
- P stores and removes saved resources for a project — `tests/oc_saved_approvals.rs::oc_permission_stores_and_removes_saved_resources_for_a_project` (adapted: kept in the session database per project; `telchar permissions` and `/permissions/saved` list and remove them)
- P edits saved approvals and enforces the edited rule — `tests/oc_saved_approvals.rs::oc_permission_edits_saved_approvals_and_enforces_the_edited_rule`
- D skips pending auto-approval after always for ${guard} ×2 — deliberate: a session asks one permission request at a time, so there are no pending requests for an "always" to auto-approve
- P ${fixture.name}: ${scenario.name} ×72 — `src/permission.rs::oc_permission_shell_scanner_impact` (Bash/Zsh fixtures)
- D ${fixture.name}: ${scenario.name} ×24 — platform: PowerShell fixtures
- P ${fixture.name}: always allow covers repeat execution and narrows prefix scope ×5 — `src/permission.rs::oc_permission_always_covers_repeats_and_narrows_prefix_scope` (Bash fixtures)
- D ${fixture.name}: always allow covers repeat execution and narrows prefix scope ×2 — platform: PowerShell fixtures

**`plugin/permission-assert.test.ts`**

- P Effect plugins assert permissions and receive outcomes as tool errors — `tests/oc_plugin_permission.rs::oc_plugins_assert_permissions_and_receive_outcomes_as_tool_errors` (adapted: `Host::assert_permission` against the running session's rules and asker; outcomes as `PermissionError`)
- P Promise plugins assert permissions with plain input — `tests/oc_plugin_permission.rs::oc_plugins_assert_permissions_with_plain_input` (adapted: one Rust API)

</details>

<details><summary>Agents (65 of 65)</summary>


**`agent.test.ts`**

- D publishes an updated event after agent changes — effect-internal: agent service events and replayable transforms
- D starts without agents — deliberate: the built-in agents (build, plan, explore, general...) always exist; there is no empty agent service to start from
- D materializes replayable agent transforms — effect-internal: agent service events and replayable transforms
- P lists the selected default agent first — `tests/oc_agents_backlog2.rs::oc_agent_creates_agents_with_runtime_defaults` (adapted: an agent defined in config, and one disabled there)
- D rebuilds state when a transform is replaced · removes a transform when its scope closes · applies direct agent updates — effect-internal: agent service events and replayable transforms
- P creates agents with runtime defaults and supports direct removal — `tests/oc_agents_backlog2.rs::oc_agent_selects_the_configured_default` (adapted: the configured default is the one a session starts with; the list keeps built-ins first)
- P allows external directories without opting built-in agents into bash — `tests/oc_config.rs::oc_agent_explore_is_read_only_and_asks_for_env_files` (the explore rules; Telchar has no compaction/summary/title agents)
- P denies the subagent tool for built-in subagents — `tests/oc_config.rs::oc_agent_built_in_subagents_deny_the_subagent_tool`

**`config/agent.test.ts`**

- P ignores named agent color tokens — `tests/oc_agents.rs::oc_agent_ignores_named_agent_color_tokens`
- P keeps schema fields and name out of legacy agent options — `tests/oc_agents.rs::oc_agent_keeps_schema_fields_and_name_out_of_legacy_agent_options` (adapted: the options are request body fields, with temperature and top_p)
- P loads Markdown ${item.name}${native ? " with native request and permissions" : ""} ×16 — `tests/oc_agents.rs::oc_agent_loads_markdown_model_selections_with_and_without_native_fields` (adapted: model references are provider/model#variant specs; no request settings)
- P keeps Markdown legacy permission precedence in source order — `tests/oc_agents.rs::oc_agent_keeps_markdown_legacy_permission_precedence_in_source_order`
- P loads Markdown legacy temperature ${variant ? "with" : "without"} a separate variant ×2 — `tests/oc_agents.rs::oc_agent_loads_markdown_legacy_temperature_with_and_without_a_variant`
- F matches POSIX paths against home-relative permissions — `tests/oc_agents_backlog2.rs::oc_agent_matches_paths_against_home_relative_permissions` (a path rule written from the home folder (`~/p/**`) never matched, as paths are checked absolute, so a deny such as `read ~/.ssh/*` did nothing; it matches the absolute paths now (a shell rule's `~` and `$HOME` stay literal))
- D matches Windows paths against home-relative permissions — platform: Windows paths
- D applies remote permission defaults before explicit global and build rules — cloud: remote (well-known) permission defaults
- P applies all global permissions before agent-specific permissions — `tests/oc_config.rs::oc_agent_global_permissions_come_before_agent_specific_ones` (without the later-document removal and model fields)
- P maps configured agent fields and preserves an unspecified model variant — `tests/oc_agents.rs::oc_agent_maps_configured_agent_fields_and_merges_request_maps` (adapted: two config files)
- P removes a built-in agent disabled by configuration — `tests/oc_config.rs::oc_agent_a_built_in_agent_disabled_by_config_is_removed`
- P loads legacy file-based agents from config directories — `tests/oc_agents.rs::oc_agent_loads_legacy_file_based_agents_from_config_directories` (adapted: the global config folder and its telchar.json)
- P reads agent files that use V2 fields as V2 — `tests/oc_agents.rs::oc_agent_reads_agent_files_that_use_v2_fields_as_v2`
- D rebuilds agents when a source file is ${testCase.name} · coalesces updates inside the debounce window into one rebuild · rebuilds on a config update published immediately after startup · ignores updates outside agent source directories — deliberate: config.rs: no live reload or file watching

**`plugin/optimize.test.ts`**

- D enables prompt plugins without model-specific tool optimization — deliberate: prompt.rs: the model prompts are built in, not plugins that can be listed or enabled one by one
- P selects model-lab prompts through session context hooks — `tests/oc_prompts.rs::oc_prompt_selects_model_lab_prompts_by_model_id` (adapted: rebranded prompts chosen by prompt::base_named)
- P renders the OpenAI prompt without changing tools or project instructions — `tests/oc_prompts.rs::oc_prompt_renders_the_openai_prompt_with_tool_guidance`
- P appends the Anthropic prompt to the baseline without changing tools or project instructions — `tests/oc_prompts.rs::oc_prompt_appends_the_anthropic_prompt_to_the_baseline`
- P uses catalog names in Meta prompts for Muse model IDs — `tests/oc_prompts.rs::oc_prompt_uses_model_names_in_meta_prompts_for_muse_models` (adapted: names from config (or the catalog))
- P preserves tools and an explicit agent system prompt by default — `tests/oc_prompts.rs::oc_prompt_preserves_an_explicit_agent_system_prompt`
- D allows one model-lab optimization plugin to be enabled independently — deliberate: prompt.rs: the model prompts are built in, not plugins that can be listed or enabled one by one
- P preserves tools for model aliases and catalog-ID prompt selection by default — `tests/oc_prompts.rs::oc_prompt_selects_by_the_configured_model_id_not_the_api_model` (adapted: Telchar reads no model family)
- D lists models once per step across prompt and identity plugins — effect-internal: one model-catalog lookup per step shared across prompt and identity plugins

**`plugin/plan.test.ts`**

- P injects enter and leave reminders on agent switches — `src/plugin/plan.rs::oc_plan_injects_enter_and_leave_reminders_on_agent_switches` (adapted: also through a session resumed with another agent (tests/oc_plan_session.rs::oc_plan_session_leaves_plan_mode_when_the_agent_changes))
- P reconciles a missing enter reminder into the request and persists it — `tests/oc_plan_session.rs::oc_plan_session_saves_the_enter_reminder_before_the_prompt` (adapted: the session saves the reminder in its history before the prompt (also src/plugin/plan.rs::oc_plan_reconciles_a_missing_enter_reminder_into_the_request))
- P does nothing when the transcript already has a live enter reminder — `src/plugin/plan.rs::oc_plan_does_nothing_with_a_live_enter_reminder`
- P reconciles a stale enter reminder with a leave reminder — `src/plugin/plan.rs::oc_plan_reconciles_a_stale_enter_reminder_with_a_leave_reminder`
- P does nothing for non-plan sessions without plan history — `src/plugin/plan.rs::oc_plan_does_nothing_for_other_agents_without_plan_history`
- P does nothing when a leave reminder already follows the enter reminder — `src/plugin/plan.rs::oc_plan_does_nothing_when_a_leave_reminder_follows_the_enter_reminder`
- P treats reminder text quoted inside a larger message as not live — `src/plugin/plan.rs::oc_plan_treats_a_quoted_reminder_as_not_live`
- P does not create the Plan directory during activation — `src/plugin/plan.rs::oc_plan_does_not_create_the_plan_directory_during_activation`
- P allows edits only inside the Plan directory — `src/plugin/plan.rs::oc_plan_allows_edits_only_inside_the_plan_directory` (also through the write tool (tests/oc_plan_session.rs::oc_plan_session_writes_only_plan_files))
- P allows external directories without asking — `src/plugin/plan.rs::oc_plan_allows_external_directories_without_asking` (also through the read tool, with a configured deny still winning (tests/oc_plan_session.rs::oc_plan_session_reads_outside_the_project_without_asking))
- P rewrites blocked mutation failures with the Plan directory — `src/plugin/plan.rs::oc_plan_rewrites_blocked_mutation_failures_with_the_plan_directory` (adapted: a rule's block is recognized by its permission error)
- P preserves mutation failures unrelated to permissions — `src/plugin/plan.rs::oc_plan_preserves_mutation_failures_unrelated_to_permissions`

**`plugin/verbosity.test.ts`**

- P sets known OpenAI Responses defaults without overriding configured or unknown models — `../telchar-ai/src/parity_options.rs::oc_sets_known_openai_responses_verbosity_defaults_without_overriding_configured_or_unknown_models` (adapted: a Responses route default by URL and the model id sent; configured layering in tests/oc_verbosity.rs; no Vercel gateway)

</details>

<details><summary>Skills and commands (59 of 59)</summary>


**`command.test.ts`**

- P registers and executes callback commands — `tests/oc_plugin_commands.rs::oc_command_registers_and_executes_callback_commands` (a plugin's Command)
- P replaces commands with later definitions — `tests/oc_commands.rs::oc_command_replaces_commands_with_later_definitions` (adapted: config layers)
- P returns callback error messages without stack traces — `tests/oc_plugin_commands.rs::oc_command_registers_and_executes_callback_commands` (in the same test (the plugin registry is process-wide))

**`config/command-subagent.test.ts`**

- P runs ${fixture.name} in the background without switching the parent ×3 — `tests/oc_commands.rs::oc_command_runs_subagent_commands_in_a_child_without_switching_the_parent` (adapted: the child runs to completion and its report joins the parent as an exchange)
- P subagent: false overrides subagent mode and the legacy alias — `tests/oc_commands.rs::oc_command_subagent_false_overrides_subagent_mode_and_the_legacy_alias` (adapted: the front end switches the session through Command::switches)

**`config/command.test.ts`**

- P interpolates ${JSON.stringify(item.template)} with literal input ${JSON.stringify(item.input)} ×7 — `src/command.rs::oc_command_interpolates_literal_input`
- P loads inline and file-based commands in config order — `tests/oc_commands.rs::oc_command_loads_inline_and_file_based_commands_in_config_order` (adapted: the global telchar.json below the repository's .telchar/commands/, since a repository's telchar.json is never read; no live reload)
- D rebuilds commands when a source file is ${testCase.name} · coalesces updates inside the debounce window into one rebuild · rebuilds on a config update published immediately after startup · ignores updates outside command source directories · ConfigCommandPlugin native watcher — deliberate: config.rs: no live reload or file watching

**`config/markdown.test.ts`**

- P recovers unquoted-colon frontmatter via the sanitize fallback — `src/skill.rs::oc_skill_frontmatter_values_with_colons_and_brackets`
- P recovers a frontmatter value that starts with a bracketed tag — `src/skill.rs::oc_skill_frontmatter_values_with_colons_and_brackets`
- D recovers the same content again after a previous failed parse · keeps throwing for the same unparseable content on every call — deliberate: skill.rs: frontmatter is read as flat key: value lines, so nothing fails to parse
- P parses plain content without frontmatter — `tests/oc_skills_backlog2.rs::oc_markdown_parses_plain_content_without_frontmatter` (adapted: a skill file's frontmatter)

**`config/skill.test.ts`**

- D reads disable-model-invocation as autoinvoke — deliberate: skill.rs: disable-model-invocation not supported
- P parses root and nested skill ids and metadata flags — `src/skill.rs::oc_skill_ids_come_from_the_folder_and_name_defaults_to_it`
- F maps config entry types to skill directories — `tests/oc_skills_backlog2.rs::oc_skill_roots_map_config_entries_to_skill_directories` (a configured `~/shared` skill folder was looked for under the project (`<project>/~/shared`); it is the home folder's now)
- P loads directory and individual downloaded skill roots with later-source precedence — `tests/oc_skill_remote.rs::oc_skill_loads_directory_and_downloaded_skill_roots_with_later_source_precedence` (adapted: against a local catalog)
- P prefers a worktree skill over the parent checkout copy — `tests/oc_skills_backlog2.rs::oc_skill_prefers_a_worktree_skill_over_the_parent_checkout_copy`
- P keeps directory skills when a URL source fails — `tests/oc_skill_remote.rs::oc_skill_keeps_directory_skills_when_a_url_source_fails` (adapted: an unreachable catalog)
- D rescans directory sources when watched files change · watches canonical files behind symlinked skills · reloads symlinked sources when their target changes · follows missing source directories as their parents appear · ignores unrelated config updates and coalesces compatibility bursts into one reload — deliberate: config.rs: no file watching

**`plugin/command.test.ts`**

- P registers built-in init and review commands — `tests/oc_skills_backlog2.rs::oc_command_registers_builtin_init_and_review_commands`

**`plugin/skill.test.ts`**

- P registers built-in skills — `tests/oc_builtin_skills.rs::oc_skill_registers_built_in_skills` (adapted: `telchar` for `opencode`, and only with builtin_skills on)
- D reports canonical configured plugin sources with existing labels and ordering — effect-internal: plugin source labels

**`skill-discovery.test.ts`**

- P downloads safe nested files under the skill root — `tests/oc_skill_remote.rs::oc_skill_discovery_downloads_safe_nested_files_under_the_skill_root`
- P refreshes cached files when the version changes — `tests/oc_skill_remote.rs::oc_skill_discovery_refreshes_cached_files_when_the_version_changes`
- P publishes complete updates and removes stale files — `tests/oc_skill_remote.rs::oc_skill_discovery_publishes_complete_updates_and_removes_stale_files`

**`skill.test.ts`**

- F hides and refuses denied skills while organization policy overrides local allows — `tests/oc_skills_backlog2.rs::oc_skill_list_follows_the_agents_skill_rules` (the skill list offered every discovered skill whatever the agent's rules (a denied one was advertised, its load refused); the skills the agent's rules deny are left out now (adapted: the agent's rules stand in for an organization policy; the refusal is pinned by tests/oc_skills_backlog2.rs::oc_skill_tool_refuses_a_denied_skill_before_loading_it))
- D applies configuration precedence to skills without changing their registered values — effect-internal: skill registry transforms and events
- D publishes catalog updates when organization policy changes — cloud: organization policy
- D reads the current editor entry by ID · registers values with last-write-wins precedence · updates and removes registered values · restores earlier values when an updating transform is disposed · publishes updates after committed values are visible — effect-internal: skill registry transforms and events
- F filters values by agent permissions — `tests/oc_skills_backlog2.rs::oc_skill_list_follows_the_agents_skill_rules` (as above)
- P stores virtual skill files, notifies when they change, and prepares skill:// output without disk scans — `src/tool/read.rs::oc_read_virtual_skill_paths`

**`skill/instructions.test.ts`**

- F renders described agent skills and updates the complete available list — `tests/oc_skills_backlog2.rs::oc_skill_list_follows_the_agents_skill_rules` (as above)
- P announces added and removed skills as deltas without restating the list — `tests/oc_instruction_state.rs::oc_skills_announce_added_and_removed_skills_as_deltas`
- P renders only the changed skill when a description changes — `tests/oc_instruction_state.rs::oc_skills_render_only_the_changed_skill`
- P omits instructions when the selected agent denies all skills — `tests/oc_skills_backlog2.rs::oc_skill_list_follows_the_agents_skill_rules` (an agent denying every skill has no skill tool, so no list)
- P omits instructions when a resource-specific denial follows the global denial — `tests/oc_skills_backlog2.rs::oc_skill_list_follows_the_agents_skill_rules` (an agent denying every skill has no skill tool, so no list)
- F retains specifically allowed skills after a global denial — `tests/oc_skills_backlog2.rs::oc_skill_list_follows_the_agents_skill_rules` (as above)
- P omits instructions when a specifically allowed skill is denied again — `tests/oc_skills_backlog2.rs::oc_skill_list_follows_the_agents_skill_rules` (an agent denying every skill has no skill tool, so no list)

</details>

<details><summary>Instructions and references (78 of 78)</summary>


**`instruction-discovery.test.ts`**

- P stores ordered values with last-write-wins precedence — `tests/oc_instruction_state.rs::oc_instruction_files_store_ordered_values_with_the_latest_content` (adapted: discovery lists each file once at its first position, with the content it has when read)
- P preserves admitted values while the source is unavailable — `tests/oc_instruction_state.rs::oc_instruction_files_keep_admitted_values_while_unreadable` (adapted: an unreadable file)
- P renders granular instruction updates — `tests/oc_instruction_state.rs::oc_instruction_files_render_granular_updates`
- P loads global and upward project files and rescans them on change — `src/instructions.rs::oc_instructions_loads_global_and_upward_project_files`
- P loads configured files, globs, home paths, and URLs alongside AGENTS.md — `src/instructions.rs::oc_instructions_loads_configured_files_globs_and_home_paths`
- D reloads configured sources on config updates and keeps the last fetched URL — deliberate: instructions.rs: configured URLs are not fetched
- P falls back to CLAUDE.md where no AGENTS.md exists — `src/instructions.rs::oc_instructions_falls_back_to_claude_md_where_no_agents_md_exists`
- P keeps an empty AGENTS.md as available context — `src/instructions.rs::oc_instructions_keeps_an_empty_agents_md`
- P discovers a newly created instruction file above the project root — `src/instructions.rs::oc_instructions_finds_a_file_above_the_project_root_inside_home`
- P stops instruction candidates at the project root outside home — `src/instructions.rs::oc_instructions_stop_at_the_project_root_outside_home`
- D stops at the project root when the location drive letter differs in case — platform: Windows drive letters
- P isolates source failure without failing activation — `tests/oc_agents_backlog2.rs::oc_instructions_isolate_a_source_failure` (adapted: an unreadable discovered file leaves the source unavailable, so its stored value stands)
- P marks a discovered file that disappears before read as unavailable — `tests/oc_instruction_state.rs::oc_instruction_files_that_vanish_before_the_read_are_unavailable`
- D skips discovered files a sandbox denies and keeps the rest available — client-server: sandbox-denied files
- F canonicalizes boundaries and honors project opt-out — `tests/oc_instructions_backlog3.rs::oc_instructions_canonicalize_boundaries_and_honor_project_opt_out` (with `$TELCHAR_DISABLE_PROJECT_CONFIG` set the project's AGENTS.md files were still read (only its config files were skipped), and a working folder outside the project had its AGENTS.md read; neither is read now, as in OpenCode (adapted: the files found, not the walks asked for))

**`instruction-state.test.ts`**

- D observes each source once without publishing events or inserting blobs · commits initial metadata and changed and removed deltas without rereading sources · records reordered instructions without emitting update text · keeps no-op observations free of events and blobs — storage-model: instruction_state.rs: the state is folded from the session's record log, not projected rows, events and blobs
- P treats a missing state row as a fresh baseline without repairing it — `tests/oc_instruction_state.rs::oc_session_makes_a_fresh_baseline_when_the_state_is_missing` (adapted: a log without instruction records)
- D trusts the projected state without consulting durable events · previews changed and removed instructions from observed blobs — storage-model: instruction_state.rs: the state is folded from the session's record log, not projected rows, events and blobs
- P persists chronological updates as system messages — `tests/oc_instruction_state.rs::oc_session_keeps_the_baseline_stable_and_narrates_an_update` (adapted: through a session; the update is a record the history shows as a system message)
- D assembles initial instructions without persisting a baseline — storage-model: instruction_state.rs: the state is folded from the session's record log, not projected rows, events and blobs
- P retains a committed value when fresh instructions are unavailable — `tests/oc_instruction_state.rs::oc_session_keeps_values_while_a_source_is_unreadable` (adapted: through a session)
- P blocks an unavailable initial instruction without persisting a baseline — `tests/oc_instruction_state.rs::oc_session_retries_the_first_request_once_context_is_readable` (adapted: through a session)
- D keeps prepare equivalent to observe followed by commit — storage-model: instruction_state.rs: the state is folded from the session's record log, not projected rows, events and blobs

**`instructions/builtins.test.ts`**

- P loads location-scoped environment and host-local date instructions — `tests/oc_instruction_state.rs::oc_builtins_load_the_environment_and_date`
- P updates the date without repeating unchanged environment instructions — `tests/oc_instruction_state.rs::oc_builtins_update_the_date_without_repeating_the_environment`
- P does not update again within the same local calendar day — `tests/oc_instruction_state.rs::oc_builtins_do_not_update_again_the_same_day`

**`instructions/index.test.ts`**

- P reads each source once and derives the initial delta and text — `tests/oc_instruction_state.rs::oc_instructions_reads_each_source_once_and_derives_the_initial_delta_and_text`
- P derives no delta when the encoded value is unchanged — `tests/oc_instruction_state.rs::oc_instructions_derives_no_delta_when_the_value_is_unchanged`
- P renders a changed value from stored values — `tests/oc_instruction_state.rs::oc_instructions_renders_a_changed_value_from_stored_values`
- P admits and renders an observed removal — `tests/oc_instruction_state.rs::oc_instructions_admits_and_renders_an_observed_removal`
- P treats JSON null as a value rather than a removal — `tests/oc_instruction_state.rs::oc_instructions_treats_json_null_as_a_value`
- P blocks the initial delta while any source is unavailable — `tests/oc_instruction_state.rs::oc_instructions_blocks_the_initial_delta_while_a_source_is_unavailable`
- P keeps the stored value while a source is unavailable mid-session — `tests/oc_instruction_state.rs::oc_instructions_keeps_the_stored_value_while_unavailable_mid_session`
- P does not infer removal when a source is absent from the current version — `tests/oc_instruction_state.rs::oc_instructions_does_not_infer_removal_for_an_absent_source`
- P renders a newly added source with its initial renderer — `tests/oc_instruction_state.rs::oc_instructions_renders_a_new_source_with_its_initial_renderer`
- P hashes objects independently of key order — `tests/oc_instruction_state.rs::oc_instructions_hashes_objects_independently_of_key_order`
- P renders sources in composition order — `tests/oc_instruction_state.rs::oc_instructions_renders_sources_in_composition_order`
- P rejects duplicate source keys — `tests/oc_instruction_state.rs::oc_instructions_rejects_duplicate_source_keys`
- P rejects empty model-visible renderings while allowing silent updates — `tests/oc_instruction_state.rs::oc_instructions_rejects_empty_renderings_while_allowing_silent_updates`
- P diffs list values by key — `tests/oc_instruction_state.rs::oc_instructions_diffs_list_values_by_key`

**`reference-instructions.test.ts`**

- P lists available references in the instructions — `tests/oc_references.rs::oc_reference_instructions_list_available_references`
- P omits instructions when no references are available — `tests/oc_references.rs::oc_reference_instructions_are_omitted_without_references`
- P omits references without descriptions — `tests/oc_references.rs::oc_reference_instructions_omit_references_without_descriptions`
- P announces added and removed references as deltas — `tests/oc_references.rs::oc_reference_instructions_announce_added_and_removed_references`
- P announces added, changed, and removed references in one delta — `tests/oc_references.rs::oc_reference_instructions_announce_one_delta_for_several_changes`

**`reference.test.ts`**

- P reads the current editor source by name — `tests/oc_references.rs::oc_reference_reads_each_configured_source_by_name` (adapted: config names each source; there is no editor)
- D reads batched references before cache work and update events · lets update listeners replace references and refetch current info — effect-internal: batched state transforms and update listeners
- P registers normalized sources for the owning scope — `tests/oc_references.rs::oc_reference_lists_normalized_sources` (adapted: no owning scope)
- P derives Git paths without exposing cache operations — `tests/oc_references.rs::oc_reference_derives_git_paths_without_cache_work`
- P preserves configured Git descriptions — `tests/oc_references.rs::oc_reference_preserves_configured_git_descriptions`

**`repository-cache.test.ts`**

- P persists the daily throttle across cache recreation and serializes competing refreshes — `tests/oc_references.rs::oc_repository_cache_persists_the_daily_throttle_and_serializes_refreshes`
- P honors legacy attempt records while allowing forced refreshes — `tests/oc_references.rs::oc_repository_cache_honors_older_attempt_records_and_forced_refreshes`
- P throttles failed refresh attempts until the next interval — `tests/oc_references.rs::oc_repository_cache_throttles_failed_refreshes`
- P refreshes existing untracked checkouts and keeps branch freshness independent — `tests/oc_references.rs::oc_repository_cache_refreshes_untracked_checkouts_per_branch`
- P replaces a stale cache directory before cloning — `tests/oc_references.rs::oc_repository_cache_replaces_a_stale_directory_before_cloning`
- P serializes concurrent materialization for the same checkout — `tests/oc_references.rs::oc_repository_cache_serializes_concurrent_clones`
- P replaces an existing checkout whose origin does not match — `tests/oc_references.rs::oc_repository_cache_replaces_a_checkout_with_another_origin`
- P keeps branch checkouts isolated from branchless refreshes — `tests/oc_references.rs::oc_repository_cache_keeps_branch_checkouts_apart`
- P does not mistake an enclosing repository for the cache checkout — `tests/oc_references.rs::oc_repository_cache_does_not_take_an_enclosing_repository_for_the_checkout`
- P returns typed branch validation and clone failures — `tests/oc_references.rs::oc_repository_cache_returns_typed_branch_and_clone_failures`

**`repository.test.ts`**

- P parses github shorthand and builds an explicit-root cache path — `tests/oc_references.rs::oc_repository_parses_github_shorthand_and_builds_a_cache_path`
- P parses host path and scp remote references — `tests/oc_references.rs::oc_repository_parses_host_path_and_scp_references`
- P caches a host with a port under a directory per host part — `tests/oc_references.rs::oc_repository_caches_a_host_with_a_port_per_host_part`
- P keeps local file repositories distinct from remote repositories — `tests/oc_references.rs::oc_repository_keeps_local_file_repositories_apart`
- P rejects unsafe remote references and branches with typed errors — `tests/oc_references.rs::oc_repository_rejects_unsafe_references_and_branches`
- P rejects %s because its host contains a relative path segment ×7 — `tests/oc_references.rs::oc_repository_rejects_hosts_with_relative_path_segments`
- P compares cache identity independent of input spelling — `tests/oc_references.rs::oc_repository_compares_identity_independent_of_spelling`

</details>

<details><summary>Config (164 of 164)</summary>


**`config/config.test.ts`**

- P excludes home-level claude and agents directories when global is disabled — `tests/oc_config_sources.rs::oc_config_excludes_home_level_claude_and_agents_directories_when_global_is_disabled` (adapted: `$TELCHAR_DISABLE_GLOBAL_CONFIG`; skills, commands and instructions (Telchar watches no config folders))
- P excludes claude directories when claude is disabled — `tests/oc_config_env.rs::oc_config_excludes_claude_directories_when_claude_is_disabled` (adapted: the skill roots, with `TELCHAR_DISABLE_CLAUDE_CODE`)
- P excludes global config reached through the project walk when global is disabled — `tests/oc_config_sources.rs::oc_config_excludes_global_config_reached_through_the_project_walk_when_global_is_disabled`
- P treats unreadable discovery roots as absent — `tests/oc_agents_backlog2.rs::oc_config_treats_unreadable_discovery_roots_as_absent`
- P discovers the global config directory once when the project walk reaches it — `src/config.rs::oc_config_loads_the_global_config_once_when_the_project_walk_reaches_it`
- D loads system configuration at highest priority · resolves the system configuration directory per platform · resolves macOS managed preferences with user-specific profiles first · strips MDM payload metadata from managed preferences — deliberate: config.rs: no system, MDM, well-known or integration config
- P loads explicit file and content overrides in priority order — `src/config.rs::oc_config_loads_explicit_file_and_content_overrides_in_priority_order`
- D layers integration documents below remote and user config and reloads when they change · ranks integration policies below managed policies and above user and project policies · keeps only the policies of documents from integrations managed policy denies — deliberate: config.rs: no system, MDM, well-known or integration config
- P skips project configuration when project discovery is disabled — `src/config.rs::oc_config_skips_the_repositorys_commands_when_project_discovery_is_disabled` (adapted: a repository's config files are never read, so only its command files are left to skip; per-repo files in the global folder still load)
- D reloads file substitutions when their source changes — deliberate: config.rs: no live reload or file watching
- P excludes missing files under symlinked global roots when global is disabled — `tests/oc_config_sources.rs::oc_config_excludes_missing_files_under_symlinked_global_roots_when_global_is_disabled` (adapted: no config layer at the global folder, by any name (Telchar watches none))
- D exposes filesystem updates under config roots through changes · does not reload when an unrelated file under a config root changes · reloads canonical events for a symlinked global root, even after removal · reloads ${source} config when its symlink target changes under a watched root ×2 · keeps watching a deleted config file so recreating it reloads · backs Config.Service and Config.Test with one shared test implementation — deliberate: config.rs: no live reload or file watching
- P returns the latest defined scalar from priority-ordered documents — `src/config.rs::oc_config_returns_the_latest_defined_scalar`
- D tolerates unavailable authenticated wellknown config and reloads it later · keeps the last resolved wellknown config across failures and restarts while a credential exists — deliberate: config.rs: no system, MDM, well-known or integration config
- D logs redacted source-aware diagnostics for every config source — other: OpenCode's source-aware config diagnostics logging
- D migrates arbitrary v1 configuration into valid v2 configuration — deliberate: config.rs: no v1 format migration
- D decodes configuration maps in source order — deliberate: config.rs: named maps ordered by key, not source order
- D decodes v1 permissions in source order at every level · migrates the v1 experimental subagent depth · migrates the v1 update policy · normalizes the native auto update policy · migrates v1 provider lists to policies · migrates v1 provider setup options into AISDK settings · renames old provider IDs while migrating v1 configuration · preserves the generated base URL for v1 Azure OpenAI-compatible providers · ignores old provider IDs when the current provider ID is configured · preserves the built-in package for v1 Vertex Anthropic custom models · migrates v1 interleaved fields to compatibility · migrates v1 command configuration with subtask: ${subtask} ×2 · normalizes renamed permission actions when migrating v1 permissions — deliberate: config.rs: no v1 format migration
- P returns an empty configuration when directory files do not exist — `src/config.rs::oc_config_returns_an_empty_configuration_when_no_files_exist`
- P deduplicates global ecosystem directories found during upward discovery — `tests/oc_agents_backlog2.rs::oc_config_lists_the_home_ecosystem_folders_once` (adapted: the skill roots)
- D does not recursively watch ecosystem config roots — deliberate: config.rs: no live reload or file watching
- P loads opencode JSON and JSONC files from lowest to highest priority — `src/config.rs::oc_config_loads_json_and_jsonc_files_from_lowest_to_highest_priority`
- P substitutes environment variables and relative file contents — `src/config.rs::oc_config_substitutes_environment_variables_and_relative_file_contents`
- P keeps env values unescaped when the config already parses — `src/config.rs::oc_config_keeps_env_values_unescaped_when_the_config_already_parses`
- P does not load legacy config.json files — `src/config.rs::oc_config_does_not_load_legacy_or_opencode_config_files`
- P accepts $schema metadata without writing it into config files — `src/config.rs::oc_config_accepts_schema_metadata_without_writing_it_into_config_files`
- P loads supported scalar and resource configuration — `src/config.rs::oc_config_loads_supported_scalar_and_resource_configuration`
- D migrates the deprecated reference key into references · migrates v1 configuration when a v1-only key is present — deliberate: config.rs: no v1 format migration
- D ignores an invalid file while loading valid config values — deliberate: config.rs: an invalid file is an error naming it (src/config.rs::oc_config_an_invalid_file_is_an_error_naming_it pins the difference)
- D loads global and ancestor configuration across the project boundary — deliberate: config.rs: a repository's config files are never read, only the global ones (src/config.rs::oc_config_loads_global_but_never_ancestor_configuration pins the difference)

**`config/discovery.test.ts`**

- D skips resolve and stat calls for absent ancestor candidates while keeping watch paths · falls back to direct candidate probes when listing an ancestor directory is denied · probes candidates when readDirectory reports a differently cased entry — effect-internal: filesystem probe minimization during discovery

**`config/entry-observer.test.ts`**

- D closes the startup race and reloads later updates — deliberate: config.rs: no live reload

**`config/image.test.ts`**

- D merges image limits and reloads changed config · refetches config after subscribing to updates — deliberate: config.rs: no live reload (image limits merge is covered by read/media tests)

**`config/model.test.ts`**

- P normalizes short and explicit model selections — `src/config.rs::oc_config_normalizes_short_model_selections`
- P rejects malformed selections and reserved fragments — `tests/oc_agents_backlog2.rs::oc_config_rejects_a_model_without_its_provider` (adapted: an empty `#` is read as no variant rather than refused)

**`config/normalization.test.ts`**

- D accepts tool.use without losing statement order · drops unsupported policy actions without losing supported policies · rejects every non-object root with one root diagnostic · keeps unrelated native fields when a legacy field is present · canonicalizes transformed native values through decode then encode · preserves arbitrary JSON-round-tripped native configuration · merges named maps by entry and gives valid native entries precedence · does not report canonical-equal duplicates as conflicts · uses agent then mode then native agent precedence · renames legacy provider IDs in the top-level model · keeps an inline variant in legacy model references · migrates the legacy small model to the title agent · merges the legacy small model with the title agent · omits an invalid legacy small model without exposing its value · recovers malformed named entries and retains a valid legacy collision · accepts partial model capabilities without reporting a diagnostic · uses a valid retired provider alias when the canonical legacy entry is malformed · preserves permission source order and appends native rules · preserves legacy %s permission source order ×2 · redacts permission resource keys from invalid diagnostics · recovers list items for skills, instructions, and permissions · omits malformed collection roots instead of synthesizing empty values · omits all-invalid formatter and LSP maps while preserving explicit empty maps · combines legacy and native MCP servers and merges timeout leaves · preserves codemode: false for legacy $type MCP servers ×2 · leaves codemode unset for legacy $type MCP servers when omitted ×2 · expands numeric MCP timeouts to every phase · uses raw MCP discriminators for reserved server names · normalizes MCP timeout fields in schema order with per-leaf recovery · merges bounded compaction leaves and omits unsupported leaves · distinguishes empty, mixed, and wholly malformed enabled provider lists · merges migrated, experimental, and native policies in order · normalizes the image_generate setting · normalizes every registered flag as a boolean · accepts deprecated codemode_vm and ignores retired codemodeVm without diagnostics · passes experimental.all_flags through as a boolean · never emits experimental policies · converts legacy prefixed integration.use statements from config and MDM files · reports unsupported legacy settings without including their values · diagnoses unsupported legacy model selections without dropping their entries · migrates the legacy thinking block-binding opt-out into model compatibility · migrates the legacy setCacheKey provider option into provider compatibility · invalid legacy provider overlays skip only that provider · preserves explicit false, zero, empty list, and empty map presence — deliberate: config.rs: no v1 format migration or normalization layer

**`config/reload.test.ts`**

- D loads skills when ${input.root} appears after startup ×4 · retains readiness signalled synchronously during initial config startup · loads the first config written while a new directory watch is starting · loads references when ${input.file} is first created and keeps watching it ×4 · preserves reference precedence and insertion order across documents · reloads config-backed domains without reloading external plugins · publishes catalog updates on boot and real changes but skips unchanged reloads — deliberate: config.rs: no live reload

**`config/shell.test.ts`**

- D applies the preferred shell and reloads changed config — deliberate: config.rs: no live reload

**`config/snapshot.test.ts`**

- D applies availability and reloads changed config — deliberate: config.rs: no live reload

**`config/tool-output.test.ts`**

- D applies limits and reloads changed config — deliberate: config.rs: no live reload

**`config/watch.test.ts`**

- D groups missing candidates and keeps parent watches when roots appear · adds exact watches for explicit files only when not already covered — deliberate: config.rs: no file watching

**`config/websearch.test.ts`**

- D reloads changed default selection — deliberate: config.rs: no live reload

**`flag.test.ts`**

- D applies %s build defaults ×6 · todo is opt-in only: on only when named in OPENCODE_FLAGS or experimental.todo · full_codemode defaults to on in local and dev builds, off in releases, and follows overrides and wildcards · config overrides the default and OPENCODE_FLAGS overrides config · a flag given settings is on · reads the old schedules key for automations, below the new key · reads experimental from the highest-priority document that sets it, as before · OPENCODE_FLAGS=all turns every flag on, and a -key in the same list still wins · experimental.all_flags turns every flag on below OPENCODE_FLAGS and below a per-flag setting · experimental.all_flags: false is not a kill switch, and all_flags in OPENCODE_FLAGS does nothing · a global all_flags survives a project experimental block, and a project all_flags: false stops it · reads the Config, channel and OPENCODE_FLAGS in scope and follows config updates — deliberate: Telchar has no OPENCODE_FLAGS experimental-flag system; features are config settings

**`variant.test.ts`**

- P spells Messages variants for each provider — `tests/oc_variant.rs::oc_variant_spells_messages_variants_for_each_provider`
- P recognizes Claude version spellings and future models — `tests/oc_variant.rs::oc_variant_recognizes_claude_version_spellings_and_future_models`
- P spells Cloudflare AI Gateway variants for their upstream routes — `tests/oc_variant.rs::oc_variant_spells_cloudflare_ai_gateway_variants_for_their_upstream_routes`
- P spells Vercel AI Gateway variants for their selected routes — `tests/oc_variant.rs::oc_variant_spells_vercel_ai_gateway_variants_for_their_selected_routes`
- P spells xAI Responses variants with catalog effort levels — `tests/oc_variant.rs::oc_variant_spells_xai_responses_variants_with_catalog_effort_levels`
- P spells Chat Completions variants for direct providers — `tests/oc_variant.rs::oc_variant_spells_chat_completions_variants_for_direct_providers`
- P spells Bedrock Converse Claude budgets as a thinking setting — `tests/oc_variant.rs::oc_variant_spells_bedrock_converse_claude_budgets_as_a_thinking_setting`
- P spells Bedrock Converse effort for Grok and Nova — `tests/oc_variant.rs::oc_variant_spells_bedrock_converse_effort_for_grok_and_nova`
- P caps Alibaba thinking budget variants at 64k — `tests/oc_variant.rs::oc_variant_caps_alibaba_thinking_budget_variants_at_64k`
- P spells Workers AI thinking controls through the chat template — `tests/oc_variant.rs::oc_variant_spells_workers_ai_thinking_controls_through_the_chat_template`
- P spells Cohere native thinking and compatibility effort variants — `tests/oc_variant.rs::oc_variant_spells_cohere_native_thinking_and_compatibility_effort_variants`
- P spells Chat Completions variants for hosting providers — `tests/oc_variant.rs::oc_variant_spells_chat_completions_variants_for_hosting_providers`
- P spells GitLab Duo variants for gitlab-ai-provider routes — `tests/oc_variant.rs::oc_variant_spells_gitlab_duo_variants_for_gitlab_ai_provider_routes` (GitLab Duo's catalog package keeps its `aisdk:` name)
- P spells reasoning variants for every bundled native package — `tests/oc_variant.rs::oc_variant_spells_reasoning_variants_for_every_bundled_native_package`
- P spells Mantle variants for the API each model is routed through — `tests/oc_variant.rs::oc_variant_spells_mantle_variants_for_the_api_each_model_is_routed_through`
- P spells Google Interactions variants as thinking levels — `tests/oc_variant.rs::oc_variant_spells_google_interactions_variants_as_thinking_levels`
- P reads models.dev v2 reasoning as variant support — `tests/oc_variant.rs::oc_variant_reads_models_dev_v2_reasoning_as_variant_support`

</details>

<details><summary>MCP (212 of 212)</summary>


**`form.test.ts`**

- P validates absolute URI formats without restricting schemes — `tests/oc_mcp_elicitation.rs::oc_form_validates_absolute_uris_without_restricting_schemes`
- P returns a terminal cancelled state from ask — `tests/oc_mcp_elicitation.rs::oc_form_returns_a_terminal_cancelled_state_from_ask`
- P supports the temporary global mcp elicitation owner — `tests/oc_mcp_elicitation.rs::oc_form_supports_the_global_mcp_elicitation_owner`
- P gates required fields and rejects inactive answers via when — `tests/oc_mcp_elicitation.rs::oc_form_gates_required_fields_and_rejects_inactive_answers`
- P evaluates when against multiselect answers as inclusion — `tests/oc_mcp_elicitation.rs::oc_form_evaluates_when_against_multiselect_answers_as_inclusion`
- P requires every when condition to match and treats empty when as active — `tests/oc_mcp_elicitation.rs::oc_form_requires_every_condition_and_treats_empty_when_as_active`
- P evaluates neq against multiselect answers as non-inclusion — `tests/oc_mcp_elicitation.rs::oc_form_evaluates_neq_against_multiselect_answers_as_non_inclusion`
- P treats unanswered when references as false and cascades inactivity — `tests/oc_mcp_elicitation.rs::oc_form_treats_unanswered_references_as_false_and_cascades`
- P rejects invalid when definitions at creation — `tests/oc_mcp_elicitation.rs::oc_form_rejects_invalid_when_definitions_at_creation`
- P requires external field acknowledgements — `tests/oc_mcp_elicitation.rs::oc_form_requires_external_field_acknowledgements`
- P cleans up created forms when event publication fails — `tests/oc_mcp_elicitation.rs::oc_form_cleans_up_created_forms_when_a_listener_fails` (adapted: a failing listener stands for a failing event publication)
- P keeps forms pending when reply event publication fails — `tests/oc_mcp_elicitation.rs::oc_form_keeps_forms_pending_when_a_reply_listener_fails` (adapted: a failing listener stands for a failing event publication)

**`mcp-attach.test.ts`**

- P attaches a client MCP server and routes its tools with the session — `tests/oc_mcp_attach.rs::oc_mcp_attaches_a_client_server_and_routes_its_tools_with_the_session` (adapted: through a session calling it in Code Mode; the session ID goes in _meta["telchar/sessionId"])
- P removes an attached entry when its scope closes — `tests/oc_mcp_attach.rs::oc_mcp_removes_an_attached_entry_when_its_scope_closes` (adapted: the scope is the Attachment the caller holds)
- P fails an attach whose initial tool list fails and closes its transport — `tests/oc_mcp_attach.rs::oc_mcp_fails_an_attach_whose_initial_tool_list_fails_and_closes_its_transport`
- P routes an unknown tool on an attached-only name to the client — `tests/oc_mcp_attach.rs::oc_mcp_routes_an_unknown_tool_on_an_attached_only_name_to_the_client`
- P removes an attached entry when the client closes the connection — `tests/oc_mcp_attach.rs::oc_mcp_removes_an_attached_entry_when_the_client_closes_the_connection`
- P stacks a second attach under the same name and keeps the first connected — `tests/oc_mcp_attach.rs::oc_mcp_stacks_a_second_attach_under_the_same_name_and_keeps_the_first_connected`
- P falls back to the previous connection when the top one closes — `tests/oc_mcp_attach.rs::oc_mcp_falls_back_to_the_previous_connection_when_the_top_one_closes`
- P falls back to a connection with the same tools without publishing a change — `tests/oc_mcp_attach.rs::oc_mcp_falls_back_to_a_connection_with_the_same_tools_without_publishing_a_change`
- P keeps the stored tools when the fallback re-list fails — `tests/oc_mcp_attach.rs::oc_mcp_keeps_the_stored_tools_when_the_fallback_re_list_fails`
- P refreshes the top connection's tools when it reports a change — `tests/oc_mcp_attach.rs::oc_mcp_refreshes_the_top_connections_tools_when_it_reports_a_change`
- P closing a connection below the top changes nothing visible — `tests/oc_mcp_attach.rs::oc_mcp_closing_a_connection_below_the_top_changes_nothing_visible`
- P removes the entry once every stacked connection closes — `tests/oc_mcp_attach.rs::oc_mcp_removes_the_entry_once_every_stacked_connection_closes`
- P hides attached entries from server status and keeps them across config reconciles — `tests/oc_mcp_attach.rs::oc_mcp_hides_attached_entries_from_server_status_and_keeps_them_across_config_reconciles` (adapted: adding and removing configured servers stands for a reconcile)

**`mcp-events.test.ts`**

- P declares the extension and lists every page of event types — `tests/oc_mcp_backlog3.rs::oc_mcp_events_declare_the_extension_and_list_every_page`
- P delivers every message of a stream in order and ends when the server closes it — `tests/oc_mcp_backlog3.rs::oc_mcp_events_deliver_every_message_in_order_until_the_server_closes`
- P fails a stream the server terminates, and cancels its request — `tests/oc_mcp_backlog3.rs::oc_mcp_events_fail_a_stream_the_server_terminates_and_cancel_it`
- P routes concurrent streams by subscription id — `tests/oc_mcp_backlog3.rs::oc_mcp_events_route_concurrent_streams_and_cancel_when_dropped`
- P cancels the request when the consumer stops reading — `tests/oc_mcp_backlog3.rs::oc_mcp_events_route_concurrent_streams_and_cancel_when_dropped`
- D fails a stream that sends nothing for a minute — deliberate: a quiet stream is caught by the watch that follows it (a minute without a message ends the connection, automation.rs's EVENT_IDLE), not by the client's stream
- P offers no events when the server does not, or when the connection does not declare them — `tests/oc_mcp_backlog3.rs::oc_mcp_events_offers_none_when_the_server_does_not` (adapted: Telchar always declares the extension, so only the server's side is checked)

**`mcp-import-boundary.test.ts`**

- D loads the MCP SDK only when connecting or authorizing — effect-internal: lazy SDK import

**`mcp-instructions.test.ts`**

- P renders instructions for servers with at least one reachable snapshot tool — `tests/oc_mcp_backlog3.rs::oc_mcp_instructions_follow_the_reachable_tools` (adapted: the instructions in a session's system prompt)
- P lists Code Mode servers as direct tools when the snapshot has no Code Mode catalog — `tests/oc_mcp_backlog3.rs::oc_mcp_instructions_follow_the_reachable_tools` (adapted: the instructions in a session's system prompt)
- P keeps MCP instructions when Code Mode is disabled for the server and execute is denied — `tests/oc_mcp_backlog3.rs::oc_mcp_instructions_follow_the_reachable_tools` (adapted: the instructions in a session's system prompt)
- D replaces a server entry when Code Mode is disabled for it — deliberate: the MCP server instructions are one instruction source, so a change is sent as that source's update rather than per server entry
- P renders additions, changes, and removal — `tests/oc_instruction_state.rs::oc_mcp_instructions_render_additions_changes_and_removal` (adapted: from the session's (server, instructions, Code Mode) list)

**`mcp-oauth.test.ts`**

- P completes interactive authorization through the loopback callback — `tests/oc_mcp_oauth_backlog3.rs::oc_mcp_oauth_completes_authorization_through_the_loopback_callback`
- F keeps waiting for the redirect after callback requests without OAuth parameters — `tests/oc_mcp_oauth_backlog3.rs::oc_mcp_oauth_completes_authorization_through_the_loopback_callback` (a request to the loopback callback without the redirect's parameters (a prefetch, a probe) ended the login with a state mismatch; it is answered 400 and the login keeps waiting for the redirect)
- P completes from a pasted redirect URL and keeps waiting after a wrong paste — `tests/oc_mcp_roadmap_oauth.rs::oc_mcp_oauth_completes_from_a_pasted_redirect_url_and_keeps_waiting_after_a_wrong_paste` (adapted: a paste must also go to the login's redirect address; Telchar's notices)
- P reports a rejected token exchange on the callback page — `tests/oc_mcp_roadmap_oauth.rs::oc_mcp_oauth_reports_a_rejected_token_exchange_on_the_callback_page`
- P generates a loopback redirect URL when none is configured — `tests/oc_mcp_oauth_backlog3.rs::oc_mcp_oauth_completes_authorization_through_the_loopback_callback`
- P preserves a configured redirect URL and fixed port — `tests/oc_mcp_roadmap_oauth.rs::oc_mcp_oauth_preserves_a_configured_redirect_url_and_fixed_port` (adapted: redirectUri in the oauth setting)
- P rejects an invalid redirect URL — `tests/oc_mcp_roadmap_oauth.rs::oc_mcp_oauth_rejects_an_invalid_redirect_url` (adapted: only http and https redirects are taken)
- P rejects an authorization endpoint that is not http or https — `tests/oc_mcp_oauth_backlog3.rs::oc_mcp_oauth_rejects_an_authorization_endpoint_that_is_not_http_or_https`
- P finds resource metadata through the 401 header when the well-known path is not served — `tests/oc_mcp_oauth_backlog3.rs::oc_mcp_oauth_finds_resource_metadata_through_the_401_header`
- P uses configured authorization server metadata when the resource publishes none — `tests/oc_mcp_roadmap_oauth.rs::oc_mcp_oauth_uses_and_refreshes_through_configured_authorization_server_metadata` (adapted: the login saves the configured server's token endpoint, which refreshes use)
- P requests offline_access without forcing a consent prompt — `tests/oc_mcp_roadmap_oauth.rs::oc_mcp_oauth_requests_offline_access_without_forcing_a_consent_prompt`
- P forwards iss from the redirect so issuer-advertising servers can complete — `tests/oc_mcp_roadmap_oauth.rs::oc_mcp_oauth_accepts_the_iss_of_an_issuer_advertising_server` (adapted: Telchar checks the iss against the issuer itself (RFC 9207))
- P uses the client metadata document when the server supports public CIMD clients — `tests/oc_mcp_roadmap_oauth.rs::oc_mcp_oauth_uses_a_configured_client_metadata_document_with_public_cimd_servers` (adapted: the document is one the user hosts (clientMetadataUrl); Telchar publishes none)
- P registers dynamically when the server does not accept public clients — `tests/oc_mcp_oauth_backlog3.rs::oc_mcp_oauth_completes_authorization_through_the_loopback_callback`
- P redeems the code with the localhost redirect a server sent the browser back to — `tests/oc_mcp_roadmap_oauth.rs::oc_mcp_oauth_redeems_with_the_localhost_redirect_the_browser_came_back_to`
- P reuses the client registered by an earlier login — `tests/oc_mcp_oauth_backlog3.rs::oc_mcp_oauth_completes_authorization_through_the_loopback_callback`
- P registers dynamically when a custom redirect_uri is configured — `tests/oc_mcp_roadmap_oauth.rs::oc_mcp_oauth_preserves_a_configured_redirect_url_and_fixed_port` (adapted: redirectUri in the oauth setting)
- P refreshes a refused token and retries with the new one — `tests/oc_mcp_roadmap_oauth.rs::oc_mcp_oauth_refreshes_a_refused_token_and_retries_with_the_new_one`
- P refreshes a token that expires within 30 seconds with the saved discovery before sending it — `tests/oc_mcp_oauth_backlog3.rs::oc_mcp_oauth_refreshes_a_token_about_to_expire_with_the_saved_endpoint` (adapted: within a minute of expiry)
- F sends the current token when the refresh fails — `tests/oc_mcp_oauth_backlog3.rs::oc_mcp_oauth_sends_the_current_token_and_keeps_the_login_when_the_refresh_fails` (a refresh that failed sent no token at all (and a login without a refresh token near expiry none either), so a server that would still take it was reported as needing a login; the saved token is sent)
- P leaves tokens with time left, without a lifetime, or saved without discovery to the 401 — `tests/oc_mcp_oauth_backlog3.rs::oc_mcp_oauth_leaves_tokens_with_time_left_or_without_a_lifetime_alone` (adapted: a login is always saved with its token endpoint)
- D refreshes the credential it was made with, not the one signed in since — deliberate: a connection takes the login saved when it connects, refreshing it under the store's lock; it does not hold on to the one it was first made with
- P reports needs_auth for an unauthorized server without a credential or any OAuth request — `tests/oc_mcp_oauth_backlog3.rs::oc_mcp_oauth_reports_needs_auth_without_a_credential_or_any_oauth_request`
- P sends the configured URL when the server publishes no metadata — `tests/oc_mcp_oauth_backlog3.rs::oc_mcp_oauth_falls_back_to_the_origin_when_the_server_publishes_no_metadata`
- D keeps the configured URL when metadata echoes the dialed query — deliberate: the configured URL is dialed as given, with no query of its own added, so there is no dialed query for metadata to echo
- D discovers the resource for a login saved without one · follows the 401 to the resource for a login saved without discovery, and saves it — deliberate: a login is always saved with its URL, token endpoint and client, so there is none saved without discovery, a resource or client information
- P refreshes through configured authorization server metadata — `tests/oc_mcp_roadmap_oauth.rs::oc_mcp_oauth_uses_and_refreshes_through_configured_authorization_server_metadata` (adapted: the login saves the configured server's token endpoint, which refreshes use)
- P sends one refresh when two instances refresh the same credential at once — `tests/oc_mcp_oauth_backlog3.rs::oc_mcp_oauth_sends_one_refresh_when_two_refresh_at_once`
- P uses the stored tokens instead of spending a refresh token another instance already spent — `tests/oc_mcp_oauth_backlog3.rs::oc_mcp_oauth_sends_one_refresh_when_two_refresh_at_once`
- P needs auth without a request when the credential was signed out — `tests/oc_mcp_oauth_backlog3.rs::oc_mcp_oauth_reports_needs_auth_without_a_credential_or_any_oauth_request`
- P fails without signing out when the token endpoint answers 503 — `tests/oc_mcp_oauth_backlog3.rs::oc_mcp_oauth_sends_the_current_token_and_keeps_the_login_when_the_refresh_fails`
- P fails without signing out when the token endpoint is unreachable — `tests/oc_mcp_oauth_backlog3.rs::oc_mcp_oauth_keeps_the_login_when_the_token_endpoint_is_unreachable`
- F signs out when the token endpoint answers invalid_grant — `tests/oc_mcp_oauth_backlog3.rs::oc_mcp_oauth_signs_out_when_the_token_endpoint_answers_invalid_grant` (a refresh the authorization server refused with invalid_grant kept the spent login, so every connection retried it; the login is removed now and the server reported as needing one)
- F keeps the credential when the refresh times out — `tests/oc_mcp_oauth_backlog3.rs::oc_mcp_oauth_keeps_the_credential_when_the_refresh_times_out` (a token endpoint that never answered hung the server's connection, outside its startup timeout; a refresh now gets at most that timeout (30 seconds at most), and the saved token is sent)
- P sends nothing to an authorization server other than the one that issued the credential — `tests/oc_mcp_oauth_backlog3.rs::oc_mcp_oauth_refreshes_only_at_the_server_that_issued_the_credential`
- D names only the error code of a token endpoint that answers without an OAuth error — deliberate: a failed token request is reported with its HTTP status and the endpoint's error description or body
- D signs out a credential without client information — deliberate: a login is always saved with its URL, token endpoint and client, so there is none saved without discovery, a resource or client information
- P tries the next metadata URL when one answers 502 — `tests/oc_mcp_oauth_backlog3.rs::oc_mcp_oauth_tries_the_next_metadata_url_when_one_answers_502`
- P reports needs_auth when the server asks for more scope — `tests/oc_mcp_roadmap_oauth.rs::oc_mcp_oauth_reports_needs_auth_when_the_server_asks_for_more_scope`

**`mcp-socket-client.test.ts`**

- D buffers frames that arrive before start · sends one JSON frame per message and delivers inbound frames · reports invalid frames and stays open · fires onclose once when the socket ends · rejects send after close · close() closes the socket with 1000 and fires onclose once · fires onclose when the socket ends before start, then rejects start · close() before start drops buffered frames and rejects start · close() fires onclose and rejects when the socket close throws · keeps FIFO order for frames delivered while flushing the buffer · send resolves to undefined · rejects a second start · rejects send before start · stops flushing buffered frames once closed · carries an MCP session between the SDK client and server — other: OpenCode's WebSocket MCP transport (Telchar speaks stdio and Streamable HTTP/SSE)

**`mcp-stdio.test.ts`**

- F resolves cwd from the workspace and expands ~ to the home directory — `tests/oc_mcp_backlog3.rs::oc_mcp_stdio_resolves_cwd_from_the_workspace_and_expands_home` (a local server's configured `cwd` of `~` or `~/tools` was a folder named `~` in the project; it is the home folder now)
- P receives a frame between 10 and 16 MiB split into pipe-sized chunks — `tests/oc_mcp_backlog3.rs::oc_mcp_stdio_receives_frames_up_to_16_mib`
- P frames CRLF, blank lines, several messages per chunk and split UTF-8 — `tests/oc_mcp_backlog3.rs::oc_mcp_stdio_frames_crlf_blank_lines_several_messages_and_split_utf8`
- P accepts a frame of exactly 16 MiB — `tests/oc_mcp_backlog3.rs::oc_mcp_stdio_receives_frames_up_to_16_mib`
- P closes the connection on a line one byte over 16 MiB — `tests/oc_mcp_backlog3.rs::oc_mcp_stdio_closes_the_connection_on_a_line_over_16_mib`

**`mcp.test.ts`**

- P expose useful messages — `tests/oc_mcp_backlog3.rs::oc_mcp_exposes_useful_messages` (adapted: Telchar's wording of the not-found error)
- P MCP tool names match V1 sanitization — `tests/oc_mcp_backlog3.rs::oc_mcp_tool_names_match_v1_sanitization`
- P passes session IDs as MCP request metadata — `tests/oc_mcp_backlog3.rs::oc_mcp_passes_session_ids_as_request_metadata` (adapted: no progress token)
- D preserves output schema validation across paginated tool discovery — deliberate: results are returned as the server sent them, not checked against the tool's output schema (pinned by tests/oc_mcp_backlog3.rs::oc_mcp_returns_results_that_miss_or_break_the_output_schema)
- P retains output schemas across paginated MCP discovery — `tests/oc_mcp_roadmap.rs::oc_mcp_retains_output_schemas_across_paginated_discovery`
- P accepts legacy MCP tools whose output schema is not a root object — `tests/oc_mcp_backlog3.rs::oc_mcp_accepts_tools_whose_output_schema_is_not_a_root_object`
- P lists paginated prompts and invokes them through the MCP client — `tests/oc_mcp_backlog3.rs::oc_mcp_lists_paginated_prompts_and_invokes_them`
- D spawns local MCP servers through the location environment · reports a local MCP server as failed when the location has no execution plane — client-server: MCP connections pooled across Locations
- D rejects sends before the stdio transport is started · joins concurrent stdio transport closes — effect-internal: the MCP SDK transport's start, close and spawn ordering
- F terminates MCP descendants after the wrapper exits successfully — `tests/oc_mcp_backlog3.rs::oc_mcp_terminates_descendants_of_a_stdio_server` (closing a local server's connection killed only its own process, so a wrapper's descendants (a shell or npx starting the real server) kept running; servers start in a process group of their own, and the group is killed)
- D closes a stdio process that finishes spawning after close — effect-internal: the MCP SDK transport's start, close and spawn ordering
- D falls back to legacy when a stdio server ignores the version probe — deliberate: Telchar speaks one protocol version (2025-06-18) and probes for no other
- P applies the configured MCP catalog timeout — `tests/oc_mcp_backlog3.rs::oc_mcp_applies_the_configured_timeouts`
- P applies the configured MCP execution timeout — `tests/oc_mcp_backlog3.rs::oc_mcp_applies_the_configured_timeouts`
- P applies the configured MCP execution timeout to prompts — `tests/oc_mcp_backlog3.rs::oc_mcp_applies_the_configured_timeouts`
- P applies configured MCP timeouts to resource operations — `tests/oc_mcp_backlog3.rs::oc_mcp_applies_the_configured_timeouts`
- P remote MCP code mode preference: ${entry.name} ×4 — `tests/oc_mcp_backlog3.rs::oc_mcp_dials_a_remote_servers_url_as_given_for_its_code_mode_preference` (adapted: the configured URL is dialed as given)
- P does not retry MCP beyond the query fallback: ${entry.name} ×11 — `tests/oc_mcp_backlog3.rs::oc_mcp_does_not_retry_a_refused_connection` (adapted: there is no query fallback; a 401 is a server needing a login)
- P reconnects and retries a tool call after the MCP session expires — `tests/oc_mcp_roadmap.rs::oc_mcp_reconnects_and_retries_a_tool_call_after_the_session_expires` (adapted: a 404 to a request in a session starts a new one (initialize, tool list) and the call is sent once more)
- P exposes every connection operation — `tests/oc_mcp_backlog3.rs::oc_mcp_exposes_every_connection_operation` (adapted: the 2025 protocol; resources are listed afresh, so there are no change notifications to follow)
- P skips unusable tools and keeps the rest of the server's tools — `tests/oc_mcp_backlog3.rs::oc_mcp_skips_unusable_tools_and_keeps_the_rest` (adapted: a tool without a name is the unusable one)
- P returns results that miss or break the called tool's output schema — `tests/oc_mcp_backlog3.rs::oc_mcp_returns_results_that_miss_or_break_the_output_schema`
- D retries a modern MCP tool call whose listed header declaration went stale — deliberate: the 2026 protocol's x-mcp-header parameters are not spoken (see 1038)
- P lists, reads, and reports MCP resource changes — `tests/oc_mcp_backlog3.rs::oc_mcp_lists_and_reads_resources` (adapted: listed afresh on each call)
- D does not reconnect an SSE stream after a JSON-RPC error response — deliberate: Telchar opens no standalone SSE stream to reconnect: a POST's event stream ends with its reply
- P skips MCP resource requests when the capability is absent — `tests/oc_mcp_backlog3.rs::oc_mcp_skips_resource_requests_without_the_capability`
- P accepts empty MCP elicitations without creating forms — `tests/oc_mcp_elicitation.rs::oc_mcp_accepts_empty_elicitations_without_creating_forms`
- P acknowledges completed MCP URL elicitations without returning internal content — `tests/oc_mcp_elicitation.rs::oc_mcp_acknowledges_completed_url_elicitations`
- P cancels MCP elicitation forms when the server gives up on them — `tests/oc_mcp_elicitation.rs::oc_mcp_cancels_elicitation_forms_when_the_server_gives_up`
- P settles modern MCP URL elicitations when the user confirms — `tests/oc_mcp_elicitation.rs::oc_mcp_settles_url_elicitations_when_the_user_confirms` (adapted: a URL elicitation without an elicitationId; no 2026-07-28 input_required retries)
- P loads and reads MCP resources — `tests/oc_mcp_backlog3.rs::oc_mcp_lists_and_reads_resources` (adapted: listed afresh on each call)
- D discovers and reads MCP resources through Code Mode — deliberate: list_mcp_resources and read_mcp_resource are direct tools, not offered inside Code Mode (tests/mcp_session.rs::mcp_in_a_session)
- P adds, disconnects, and reconnects MCP servers at runtime — `tests/oc_mcp_backlog3.rs::oc_mcp_adds_disconnects_and_reconnects_servers_at_runtime` (adapted: disconnecting is configuring the server disabled)
- P marks a remote MCP server with an invalid URL as failed — `tests/oc_mcp_backlog3.rs::oc_mcp_marks_a_remote_server_with_an_invalid_url_as_failed`
- D merges MCP defaults into the winning configured server without changing runtime overrides — deliberate: a server's definition merges field by field across config layers (so a project can turn a global server off with {"disabled": true}), where OpenCode replaces it whole
- D manages live MCP servers entirely through scoped transforms · restores runtime MCP config when a transform is disposed · isolates nested configured MCP mutations and reconciles them · publishes MCP changes while live but not while the location shuts down · batches MCP transforms without connecting intermediate configurations · reconciles only changed MCP server config · keeps MCP config snapshots stable during an in-flight replacement · discards in-flight and queued MCP notifications after its layer closes · is not undone by the queued startup · serializes concurrent MCP lifecycle operations · finishes an MCP connect whose caller is interrupted during the handshake · finishes an MCP disconnect whose caller is interrupted while the session ends · preserves plugin transforms through MCP catalog updates · coalesces queued MCP tool notifications after initial registration — effect-internal: scoped MCP config transforms and lifecycle serialization
- P flush waits for a server that connects within its startup window — `tests/oc_mcp_backlog3.rs::oc_mcp_waits_for_a_server_that_connects_within_its_startup_window`
- P flush stops waiting for a hung server when its startup window ends — `src/mcp/mod.rs::startup_timeout` (adapted: past its startup window a server is failed, not pending)
- P advertises MCP output schemas to Code Mode — `tests/oc_mcp_roadmap.rs::oc_mcp_advertises_output_schemas_to_code_mode` (adapted: the catalog in the session's request; a program gets the call's structuredContent as the declared value)
- P forwards the invoking session through direct and Code Mode MCP tools — `tests/oc_mcp_attach.rs::oc_mcp_attaches_a_client_server_and_routes_its_tools_with_the_session, tests/oc_mcp_backlog3.rs::oc_mcp_passes_session_ids_as_request_metadata` (adapted: the Code Mode path through a session, the direct one through the client)
- P returns content-only MCP results through Code Mode — `tests/oc_mcp_backlog3.rs::oc_mcp_returns_content_and_parses_json_text_through_code_mode`
- P parses JSON text results from MCP tools without an output schema — `tests/oc_mcp_backlog3.rs::oc_mcp_returns_content_and_parses_json_text_through_code_mode`
- P advertises MCP tools directly when Code Mode is disabled for the server — `tests/oc_mcp_backlog3.rs::oc_mcp_advertises_tools_directly_when_code_mode_is_disabled`
- P fails the call when MCP reports isError — `tests/oc_mcp_backlog3.rs::oc_mcp_fails_on_is_error_and_keeps_text_and_media`
- P preserves MCP text and media content for the model — `tests/oc_mcp_backlog3.rs::oc_mcp_fails_on_is_error_and_keeps_text_and_media`
- P decodes text blobs and saves other MCP blobs instead of attaching them — `tests/oc_mcp_roadmap.rs::oc_mcp_decodes_text_blobs_and_saves_other_blobs_instead_of_attaching_them` (adapted: saved in the session's tool-output folder; read_mcp_resource does the same)
- P waits for permission before calling an MCP tool — `tests/oc_mcp_backlog3.rs::oc_mcp_asks_before_calling_and_calls_nothing_when_refused`
- P does not call MCP when permission is blocked — `tests/oc_mcp_backlog3.rs::oc_mcp_asks_before_calling_and_calls_nothing_when_refused`
- P returns permission feedback instead of calling MCP — `tests/oc_mcp_backlog3.rs::oc_mcp_asks_before_calling_and_calls_nothing_when_refused`
- D integration policy denies MCP startup (${modern ? "modern" : "legacy"}) ×2 · revokes and restores a connected MCP through ${source} policy ×2 — cloud: integration/organization policy
- D shares one connection and one tool list between Locations · keeps connections apart when the configs differ · keys connections on everything that changes them, and on no secret or name · keeps a server that negotiates legacy private to each Location · connects on its own when a server refuses the pooled handshake · keeps pooling a server that ${what} when first tried ×3 · decides a legacy server is private right after the handshake, before listing its tools · fails a pooled server that can't be spawned after one attempt · connects each Location on its own without pool · closes the shared connection when its last Location lets go · connects with the credential its key was made from, even when a sign-in lands mid-start · registers a server's prompt commands again after reconnecting${shared ? " to a connection another Location holds" : ""} ×2 · routes an elicitation to the Location whose call caused it · asks every holder about an elicitation no request claims, and takes the first answer · fans tool list changes out to every Location · answers no roots on a shared connection · shares a local server across directories only when its cwd is fixed · shares one local process, fails every holder when it dies, and closes it after the last · keeps nothing of a Location that let go of a shared connection — client-server: MCP connections pooled across Locations
- P streams a server's events over Streamable HTTP, naming the event in Mcp-Name — `tests/oc_mcp_roadmap.rs::oc_mcp_streams_events_over_streamable_http_naming_the_event_in_mcp_name` (adapted: a name that is not plain ASCII is sent base64-encoded)
- D publishes a subscription's events on the bus and follows its status — storage-model: subscriptions published on OpenCode's bus
- P backs off failed opens, resets after active, and resumes with a replay gap once — `tests/oc_automation_stream.rs::oc_automation_event_reopens_after_four_healthy_streams_disconnect_each_from_its_last_committed_cursor, tests/oc_automation_stream.rs::oc_automation_event_pauses_after_three_consecutive_reconnects_without_confirmed_stream_output` (adapted: a replay gap pauses the watch rather than resuming once)
- P ends a subscription the server terminates or rejects, without reopening it — `tests/oc_automation_backlog3.rs::oc_automation_event_stops_the_stream_without_a_wake, tests/automation.rs::event_triggered_runs` (adapted: a terminated or refused stream ends the watch, paused with the reason)
- D reopens without a replay gap when cursorless, and ends when disabled — deliberate: a watch whose server gives no cursor cannot resume safely, so it is paused rather than reopened from now (events in the gap would go unseen)
- D refuses to subscribe with the flag off, and ends at a server without events · offers no events with the mcp_events flag off, or from a server without them — deliberate: MCP events are not behind a flag

**`plugin/mcp-codemode-defaults.test.ts`**

- P applies Code Mode defaults for known MCP servers unless codemode is configured — `src/mcp/defaults.rs::oc_mcp_codemode_defaults_apply_to_known_servers_unless_codemode_is_configured` (adapted: applied to the config servers connect with (Mcp::connect, Mcp::add))

**`tool-mcp-events.test.ts`**

- D is absent while the mcp_events flag is off — deliberate: MCP events are not behind a flag
- P lists one server's push events after asking permission — `tests/oc_mcp_roadmap.rs::oc_tool_mcp_events_lists_one_servers_push_events_after_asking_permission` (adapted: named list_mcp_events, a direct tool; a rule denying watch_mcp_event on the server denies it too)
- P fails for a server that sends no events — `tests/oc_mcp_roadmap.rs::oc_tool_mcp_events_fails_for_a_server_that_sends_no_events`

</details>

<details><summary>Code Mode (67 of 67)</summary>


**`codemode.test.ts`**

- D owns registrations, execute, and catalog materialization — effect-internal: registration ownership
- D never hands a stop to a nested call, so its error cannot replace the execute call's result — deliberate: a stop drops the execute call and every nested call with it; no cancel signal is handed to a nested call, so none can fail into the execute call's result
- D renders Effect numbers in built-in tool signatures as number — effect-internal: Effect number rendering

**`codemode/catalog.test.ts`**

- P retains namespace inventory without retaining tools outside the inline budget — `tests/oc_instruction_state.rs::oc_codemode_catalog_keeps_the_inventory_without_listing_past_the_budget`
- P retains every namespace when no full tool listing fits — `tests/oc_instruction_state.rs::oc_codemode_catalog_keeps_every_namespace_when_nothing_fits`
- P always retains pinned tools beyond the inline budget — `tests/oc_instruction_state.rs::oc_codemode_catalog_always_lists_pinned_tools`
- P spends the budget remaining after pinned tools on unpinned tools — `tests/oc_instruction_state.rs::oc_codemode_catalog_spends_what_pinned_tools_leave`
- P retains only the rendered portion of inline descriptions — `tests/oc_instruction_state.rs::oc_codemode_catalog_keeps_only_the_first_description_line`
- P limits inline descriptions to 500 characters — `tests/oc_instruction_state.rs::oc_codemode_catalog_limits_descriptions_to_500_characters`
- P always retains namespace descriptions and charges them before tool listings — `tests/oc_instruction_state.rs::oc_codemode_catalog_charges_namespace_descriptions_first`
- P selects tools in path order, whatever their cost — `tests/oc_instruction_state.rs::oc_codemode_catalog_selects_tools_in_path_order`
- D renders only the signatures it selects, and the next one it tries — other: codemode_catalog.rs: signatures are strings built from the schema up front, not rendered lazily
- P inlines complete catalogs without search guidance — `tests/oc_instruction_state.rs::oc_codemode_catalog_inlines_a_complete_catalog_without_search`
- P adds search guidance when the catalog exceeds the budget — `tests/oc_instruction_state.rs::oc_codemode_catalog_adds_search_guidance_past_the_budget` (the budgeted form only; sessions list the whole catalog, since Telchar's Code Mode has no `search`)
- P budgets signatures round-robin so every namespace remains visible — `tests/oc_instruction_state.rs::oc_codemode_catalog_budgets_round_robin_across_namespaces`
- P charges inline JSDoc in signatures against the catalog token budget — `tests/oc_instruction_state.rs::oc_codemode_catalog_charges_jsdoc_against_the_budget`
- P renders only the no-tools notice for an empty catalog — `tests/oc_instruction_state.rs::oc_codemode_catalog_renders_only_the_notice_when_empty`
- P renders additions, changes, and removals as a compact semantic delta — `tests/oc_instruction_state.rs::oc_codemode_catalog_renders_a_compact_semantic_delta`
- P names removed tools with exact callable expressions including bracket notation — `tests/oc_instruction_state.rs::oc_codemode_catalog_names_removed_tools_with_callable_expressions`
- P restates a namespace whose description changed — `tests/oc_instruction_state.rs::oc_codemode_catalog_restates_a_namespace_whose_description_changed`
- P says nothing when only which tools are shown changes — `tests/oc_instruction_state.rs::oc_codemode_catalog_says_nothing_when_only_the_shown_tools_change`
- P shows a new tool's signature even when the catalog would not — `tests/oc_instruction_state.rs::oc_codemode_catalog_shows_a_new_signature_the_catalog_would_not`
- P counts new tools past the update budget — `tests/oc_instruction_state.rs::oc_codemode_catalog_counts_new_tools_past_the_update_budget`
- P shows a changed signature the model was shown even when the tool is no longer shown — `tests/oc_instruction_state.rs::oc_codemode_catalog_shows_a_changed_signature_no_longer_shown`
- P shows every new tool, without pointing to search, while the catalog lists every tool — `tests/oc_instruction_state.rs::oc_codemode_catalog_shows_every_new_tool_while_complete`
- P introduces search once, when the catalog stops listing every tool — `tests/oc_instruction_state.rs::oc_codemode_catalog_introduces_search_once` (the budgeted form only (see 164))
- P falls back to full replacement when the delta is larger than the catalog — `tests/oc_instruction_state.rs::oc_codemode_catalog_falls_back_to_full_replacement`

**`codemode/instructions.test.ts`**

- P instructs the model not to call execute while the catalog is empty — `tests/oc_instruction_state.rs::oc_codemode_instructions_say_not_to_call_execute_while_empty` (sessions with no Code Mode tools leave the catalog out instead)
- P renders the initial catalog, semantic deltas, and removal — `tests/oc_instruction_state.rs::oc_codemode_instructions_render_the_catalog_deltas_and_removal`
- P stores a canonical sorted snapshot so registration order does not churn history — `tests/oc_instruction_state.rs::oc_codemode_instructions_store_a_canonical_sorted_snapshot`

**`tool-execute.test.ts`**

- P execute takes raw code as freeform text, and Code Mode calls freeform tools with a string — `tests/oc_freeform.rs::oc_tool_execute_takes_raw_code_as_freeform_text_and_code_mode_calls_freeform_tools_with_a_string` (adapted: results are Promise<unknown> (no output schemas); execute's own freeform format is pinned by the session test)
- P execute describes invariant Code Mode behavior — `tests/oc_codemode_backlog3.rs::oc_execute_describes_invariant_code_mode_behavior` (adapted: Telchar's wording of the same rules)
- D with full_codemode, execute names Bun's file APIs instead of ruling out filesystem access — platform: Bun/Node globals and live fetch bodies (Telchar's Code Mode runs in Boa without them, and `fetch` reads a response whole)
- D canonical execution distinguishes declared, model-only, and raw schema outputs · declared outputs cannot bypass validation and raw outputs stay JSON-compatible — deliberate: tool results are text (parsed as JSON in the program when they are JSON); there are no declared output schemas to encode, validate or bypass
- P foreign typed failures settle as Tool.Error at the untrusted boundary — `tests/oc_codemode_backlog3.rs::oc_execute_settles_tool_failures_as_errors_in_the_program` (adapted: any tool failure reaches the program as an Error with its message)
- F execute rejects filesystem fetches — `src/codemode/fetch/tests.rs::oc_execute_rejects_filesystem_fetches` (Code Mode had no `fetch` global, so with `full_codemode` (which hides webfetch) a program could not fetch a page; it now has one, with the webfetch tool's checks)
- D without the experimental flag there is no path · path is the host's path module, resolving against the session's directory · the other platform's flavour resolves from its own root, not the server's working directory · path is importable by its Node module names · Bun and the bun module exist only with the experimental flag · Bun.file reads a file, a slice of it, and fails on a missing one with a Node-shaped error · Bun.write writes text, bytes and copies, and a writer replaces then appends · Bun.Glob scans for files, with dot files, folders and absolute paths on request · Bun asks the permissions the file tools ask — platform: Bun/Node globals and live fetch bodies (Telchar's Code Mode runs in Boa without them, and `fetch` reads a response whole)
- P a denied permission reaches the program and changes nothing — `tests/oc_codemode_backlog3.rs::oc_execute_a_denied_permission_reaches_the_program_and_changes_nothing` (adapted: the built-ins called inside execute, not Bun's file APIs)
- P a program that only logs shows just its logs — `tests/oc_codemode_backlog3.rs::oc_execute_a_program_that_only_logs_shows_its_logs` (adapted: checked as the outcome's result and logs)
- P a program that only warns shows just its warnings — `tests/oc_codemode_warnings.rs::oc_execute_a_program_that_only_warns_shows_its_warnings` (adapted: Telchar's result also shows its value (null), and the warning has no diagnostic kind)
- P a null result with nothing else still shows null — `tests/oc_codemode_backlog3.rs::oc_execute_a_null_result_with_nothing_else_still_shows_null`
- P a returned value keeps its line before the logs — `tests/oc_codemode_backlog3.rs::oc_execute_a_returned_value_keeps_its_line_before_the_logs`
- D reads the first chunk before EOF: %s ×3 — platform: Bun/Node globals and live fetch bodies (Telchar's Code Mode runs in Boa without them, and `fetch` reads a response whole)
- P interrupting execute aborts a pending request — `tests/oc_codemode_backlog3.rs::oc_execute_interrupting_execute_aborts_a_pending_request` (adapted: the stop drops the turn)
- F whole-body methods share consumption and expose Bun's empty body — `src/codemode/fetch/tests.rs::oc_whole_body_methods_share_consumption_and_expose_an_empty_body` (as above (adapted: the server's content type))
- F discards a redirect body before reading the destination — `src/codemode/fetch/tests.rs::oc_discards_a_redirect_body_before_reading_the_destination` (as above (adapted: the body arrives whole))
- F fetch asks the webfetch permission for its URL as the execute call — `src/codemode/fetch/tests.rs::oc_fetch_asks_the_webfetch_permission_for_its_url_as_the_execute_call` (as above (adapted: "always" saves the origin, not `*`))
- F a redirect to a URL denied for webfetch is never requested — `src/codemode/fetch/tests.rs::oc_a_redirect_to_a_url_denied_for_webfetch_is_never_requested` (as above)
- F fetch matches rules without the fragment and rejects credentials in the URL — `src/codemode/fetch/tests.rs::oc_fetch_matches_rules_without_the_fragment_and_rejects_credentials_in_the_url` (as above)
- F a rejection with feedback reaches the program as the error message — `src/codemode/fetch/tests.rs::oc_a_rejection_with_feedback_reaches_the_program_as_the_error_message` (as above)
- F a URL denied for webfetch is never requested and rejects like a failed fetch — `src/codemode/fetch/tests.rs::oc_a_url_denied_for_webfetch_is_never_requested_and_rejects_like_a_failed_fetch` (as above)
- P execute supports callable namespace tools — `tests/oc_codemode_backlog3.rs::oc_execute_supports_callable_namespace_tools`
- P each call in a program gets its own ID and is marked as nested in execute — `tests/oc_tools_backlog3.rs::oc_tool_registry_hooks_see_one_id_per_call_inside_a_code_mode_program` (adapted: the IDs plugins' hooks see, each under the execute call's)
- D executions share the prepared runtime of an inventory while keeping per-call state — effect-internal: shared prepared runtime
- P execute sends at most one progress update per 100 ms with the latest rows — `tests/oc_codemode_progress.rs::oc_execute_sends_at_most_one_progress_update_per_100_ms_with_the_latest_rows` (adapted: the row throttle driven directly; the session sends the rows as `tool_progress`)
- P interrupted execute sends its latest progress rows before it settles — `tests/oc_codemode_progress.rs::oc_execute_interrupted_sends_its_latest_progress_rows_before_it_settles` (adapted: a stopped turn drops the program; the rows go out from the drop)

</details>

<details><summary>Automations (107 of 107)</summary>


**`automation-event.test.ts`**

- P pushes pending then ${terminal} through one automation, with no timer or tool poll ×2 — `tests/automation.rs::event_triggered_runs` (adapted: a program gets each event as input.event and finishes the watch on the last one)
- D a timer added to a running watch fires without reopening its stream — deliberate: an automation has one trigger, so a watch takes no timer
- P continues on the same stream after a nonterminal producer error — `tests/automation.rs::event_triggered_runs` (adapted: the default stream sends a nonterminal error after its tickets, and the watch stays on it)
- D retains the location only while its quiet subscription is open — client-server: Location retention and prompt-preparation hooks
- P settles a durable handoff before expiry: ${outcome} — `tests/oc_automation_handoffs.rs::oc_automation_event_settles_a_durable_handoff_continue` (adapted: the run continues; an expiry ends a watch only between deliveries, never in the middle of one)
- P settles a durable handoff before expiry: ${outcome} — `tests/oc_automation_handoffs.rs::oc_automation_event_settles_a_durable_handoff_done`
- P settles a durable handoff before expiry: ${outcome} — `tests/oc_automation_handoffs.rs::oc_automation_event_settles_a_durable_handoff_reject` (adapted: the handoff's write is refused (OpenCode's wake fails before commit))
- P a broken stream opens on the replacement connection, replaying from the last committed event — `tests/oc_automation_stream.rs::oc_automation_event_a_broken_stream_opens_on_the_replacement_connection_replaying_from_the_last_committed_event` (adapted: a prompt automation; every reconnect connects the server afresh)
- P reopens after four healthy streams disconnect, each from its last committed cursor — `tests/oc_automation_stream.rs::oc_automation_event_reopens_after_four_healthy_streams_disconnect_each_from_its_last_committed_cursor`
- F pauses after three consecutive reconnects without confirmed stream output — `tests/oc_automation_stream.rs::oc_automation_event_pauses_after_three_consecutive_reconnects_without_confirmed_stream_output` (the opening acknowledgement no longer counts as stream output, so a stream that breaks right after it is not reconnected forever)
- P pause, restart, resume and delete cancel and reacquire exactly one stream — `tests/automation.rs::event_triggered_runs` (adapted: pause, resume and removal stop and restart the one watch (no restart in place))
- P checkpoints an accepted handoff across a ${pause} pause — `tests/oc_automation_handoffs.rs::oc_automation_event_checkpoints_an_accepted_handoff_across_a_local_pause`
- P checkpoints an accepted handoff across a ${pause} pause — `tests/oc_automation_handoffs.rs::oc_automation_event_checkpoints_an_accepted_handoff_across_a_reconciled_pause`
- D pause cancels a prompt still preparing without waiting for its hook or admitting it on resume — client-server: Location retention and prompt-preparation hooks
- P does not checkpoint a rejected handoff or commit its terminal state — `tests/oc_automation_handoffs.rs::oc_automation_event_does_not_checkpoint_a_rejected_handoff_or_commit_its_terminal_state` (adapted: runs are counted at claim, so the refused run counts)
- P validates permission, push capability and arguments before creating a watch — `tests/oc_automation_backlog3.rs::oc_automation_event_validates_permission_push_capability_and_arguments`
- P plain prompt events stay distinct and quote untrusted fields; oversized input does not run — `tests/oc_automation_backlog3.rs::oc_automation_event_prompts_stay_distinct_and_quote_untrusted_fields`
- P rejects an oversized rendered event prompt before creating a child — `tests/oc_automation_backlog3.rs::oc_automation_event_rejects_an_oversized_rendered_prompt_before_creating_a_child`
- P stops the stream without a wake: ${stop} ×4 — `tests/oc_automation_backlog3.rs::oc_automation_event_stops_the_stream_without_a_wake` (the malformed, truncated, terminated and no-replay rows; adapted: paused with the reason)
- D stops the stream without a wake: ${stop} — differs: the permission-revoked row: a watch reads its project's rules when it connects, so a rule denying watch_mcp_event added mid-stream stops it at its next connection, not its next event (pausing or removing the automation stops it at once)
- P stops the stream without a wake: ${stop} — `tests/oc_automation_roadmap.rs::oc_automation_event_stops_the_stream_without_a_wake_when_it_expires` (the expired row; adapted: the expiry is moved to now once the stream is open)

**`automation.test.ts`**

- P runs an at automation once, into the creating Session by default — `tests/oc_automation_backlog3.rs::oc_automation_runs_an_at_automation_once` (adapted: claimed at chosen times; a new automation's default target is a child of its session (tests/automation.rs::runs_start_a_child_of_the_creating_session_unless_told_to_continue_it))
- P parses at times with offsets or in the automation's zone — `tests/oc_automation_backlog3.rs::oc_automation_parses_at_times_with_offsets_or_in_the_automations_zone`
- F creates, lists, pauses, resumes and deletes — `tests/oc_automation_backlog3.rs::oc_automation_creates_lists_pauses_resumes_and_deletes` (a resumed interval was due a whole interval after the resume rather than at its next slot; slots now fall on the interval's grid from its creation (adapted: listed by directory))
- D rejects tool-created code and child actions if the session switched agents during the model request — storage-model: agent switches during the model request / inbox IDs
- P sends a prompt to another existing Session — `tests/automation.rs::scheduled_runs` (adapted: a prompt into an existing session)
- P starts a child of the creating Session with the agent on each run, without waking the parent — `tests/automation.rs::runs_start_a_child_of_the_creating_session_unless_told_to_continue_it`
- P adopts the child a crashed run already started — `tests/automation_handoffs.rs::restart_after_checked_admits_the_saved_result_once` (adapted: the stopped run's recorded child or session is adopted on resume)
- D allows any agent that can run as a subagent, and rejects hidden and primary-only agents — deliberate: an automation created in a session runs only as that session's agent or a read-only subagent (automation::check_target), so a restricted agent cannot schedule work for a more capable one
- P runs without a Session in the given directory, and needs a target for a prompt — `tests/oc_automation_backlog3.rs::oc_automation_runs_without_a_session_in_the_given_directory` (adapted: a prompt always names its target)
- P stops at expires — `tests/oc_automation_roadmap.rs::oc_automation_stops_at_expires` (adapted: claimed at chosen times)
- P never runs a slot that only comes up after expires, after downtime or on resume — `tests/oc_automation_roadmap.rs::oc_automation_never_runs_a_slot_that_only_comes_up_after_expires` (adapted: claimed and resumed at chosen times)
- P drops a run's result when another process recorded a run meanwhile — `src/automation.rs::an_admission_is_refused_once_paused_or_overtaken` (adapted: the admission's compare-and-set on the run count)
- F runs once after downtime, marked late, and keeps the phase — `tests/oc_automation_backlog3.rs::oc_automation_runs_once_after_downtime_marked_late_and_keeps_the_phase` (an interval's next run was counted from when the last one ran, so a late run, a downtime or a resume shifted every later slot; slots now fall on the interval's grid from its creation)
- D skips a run while the previous prompt is unconsumed — storage-model: there is no inbox of unconsumed prompts: a run's prompt is a turn that runs at once, and a run into a busy session is deferred (tests/automation.rs::a_busy_session_defers_runs_and_a_live_session_catches_up)
- P does not duplicate a prompt admitted before a crash — `tests/automation_handoffs.rs::restart_after_admitted_resumes_the_turn_with_exactly_one_reply` (adapted: the prompt is tagged with the run's message id and written once)
- F keeps automations when their creating Session is deleted, and pauses when a target is gone — `tests/oc_automation_backlog3.rs::oc_automation_keeps_automations_when_the_creator_goes_and_pauses_when_the_target_does` (an automation whose target session was deleted failed at every slot and stayed active; it is paused with the reason now)
- D rejects creation when experimental.automations is off · rechecks hourly while its location has the flag off, then catches up once it is on — deliberate: automations are not behind an experimental flag
- D keeps the run count when paused while a prompt is being admitted — storage-model: no inbox admission to be paused in the middle of
- P does not start queued timers that were paused, deleted or rescheduled — `tests/oc_automation_backlog3.rs::oc_automation_does_not_start_timers_that_were_paused_or_deleted` (adapted: there is no rescheduling in place)
- F pauses with a reason when its directory disappears — `tests/oc_automation_backlog3.rs::oc_automation_pauses_with_a_reason_when_its_directory_disappears` (an automation whose directory was deleted failed at every slot and stayed active; it is paused with the reason now (adapted: no creation check, the tool creates in the session's folder))
- D run sleeps until the next automation is due — deliberate: the scheduler ticks every 15 seconds rather than sleeping until the next due time
- D wakes a Session on start when its automation prompt was never claimed — deliberate: automation.rs: a lease keeps processes apart; no crash adoption or inbox replay
- F backs off for five minutes when a prompt fails, then runs once — `tests/oc_automation_roadmap.rs::oc_automation_backs_off_for_five_minutes_when_a_prompt_fails_then_runs_once` (a prompt whose handoff failed was retried a minute later and kept the label of its claim; it waits five minutes and is late when handed off a minute or more after its slot (adapted: counted at claim, so the retry is the same run))
- P keeps cron at the same wall-clock time across DST changes — `tests/oc_automation_backlog3.rs::oc_automation_keeps_cron_at_the_same_wall_clock_time_across_dst`
- D does not call a tool while another server holds the lease, then takes over when it expires · picks up an automation created by another process sharing the DB while idle — deliberate: automation.rs: a lease keeps processes apart; no crash adoption or inbox replay
- P keeps state across runs, stays quiet without a return, and stops when done — `tests/automation.rs::scheduled_runs, tests/oc_automation_backlog3.rs::oc_automation_a_program_that_returns_nothing_leaves_state_unchanged` (adapted: state across runs, done finishes it, and a run that sends nothing starts no session)
- P a program that returns nothing leaves state unchanged — `tests/oc_automation_backlog3.rs::oc_automation_a_program_that_returns_nothing_leaves_state_unchanged`
- P keeps state on failure, retries a minute later, and pauses after 3 failed runs — `tests/oc_automation_handoffs.rs::oc_automation_keeps_state_on_failure_and_pauses_after_3_failed_runs` (adapted: a failed run counts at claim and the next slot retries it)
- P pauses at once when a run returns an invalid shape — `tests/oc_automation_handoffs.rs::oc_automation_pauses_at_once_when_a_run_returns_an_invalid_shape` (adapted: the refused run counts at claim)
- P stays quiet while pending, then admits both a progress and a terminal send to the creator — `tests/oc_automation_handoffs.rs::oc_automation_stays_quiet_while_pending_then_admits_both_a_progress_and_a_terminal_send_to_the_creator`
- P hands a failed check to one quiet child with the creator's permissions — `tests/oc_automation_handoffs.rs::oc_automation_hands_a_failed_check_to_one_quiet_child_with_the_creators_permissions`
- P keeps the handoff visible and logs within the UTF-8 output budget — `tests/oc_automation_handoffs.rs::oc_automation_keeps_the_handoff_visible_and_logs_within_the_utf8_output_budget` (adapted: the reply follows the summary and logs)
- P bounds failed code output including the pause reason in UTF-8 bytes — `tests/oc_automation_handoffs.rs::oc_automation_bounds_failed_code_output_including_the_pause_reason_in_utf8_bytes`
- P bad targets and session or agent policy never deliver or commit the rest of the result — `tests/oc_automation_handoffs.rs::oc_automation_bad_targets_and_session_or_agent_policy_never_deliver_or_commit_the_rest_of_the_result` (adapted: runs are counted at claim; a session target is refused as not a subagent)
- P retries failed admission without committing state or done, then settles the handoff once — `tests/oc_automation_handoffs.rs::oc_automation_retries_failed_admission_without_committing_state_or_done_then_settles_the_handoff_once` (adapted: the check's saved result is handed off, not run again)
- P pauses on a missing handoff directory without rerunning the check — `tests/oc_automation_handoffs.rs::oc_automation_pauses_on_a_missing_handoff_directory_without_rerunning_the_check` (adapted: the folder goes while the handoff waits, and a new runner resumes it)
- D keeps distinct child handoffs pending and rewakes the recorded child on restart — deliberate: automation.rs: one run of an automation is in progress at a time, so handoffs do not pile up
- P does not use an inbox ID to override changed authority when retrying an admitted child prompt — `tests/automation_handoffs.rs::a_resumed_child_whose_creator_rules_changed_is_failed_not_run` (adapted: checked when the admitted turn is resumed)
- P reconciles a child handoff already delivered before settlement — `tests/automation_handoffs.rs::a_resume_leaves_a_session_busy_elsewhere_and_settles_an_answered_one`
- P extracts tools at creation, asks once without save, and runs unattended after — `tests/oc_automation_roadmap.rs::oc_automation_extracts_tools_at_creation_and_runs_unattended_after` (adapted: the user creates a program from the CLI, which checks the tools read from it then; automation.permissions is the unattended grant, and nothing asks at run time)
- P asks for resource-scoped ask rules at creation, and still needs a person for them at run time — `tests/oc_automation_roadmap.rs::oc_automation_checks_ask_rules_at_creation_and_still_needs_a_person_at_run_time` (adapted: an MCP call has no resource, so a rule asking about the tool refuses the program at creation, a resource-scoped one does not apply, and one added later fails the run before it runs)
- P asks for execute when its tools are already allowed — `tests/oc_automation_roadmap.rs::oc_automation_checks_execute_when_its_tools_are_already_allowed` (adapted: an execute rule that asks or denies refuses the program at creation, since nobody is there to approve it at run time)
- P rejects dynamic tool access, unknown tools, shell, recursive automation tools and denied permissions — `tests/oc_automation_roadmap.rs::oc_automation_rejects_dynamic_access_unknown_tools_shell_recursive_tools_and_denies` (adapted: the shortest interval is a minute; a tool no opt-in allows is refused too)
- D waits for plugins when authorizing, but counts activation against the run timeout — effect-internal: plugin activation

**`job.test.ts`**

- D tracks process-local work through explicit observation · publishes jobs before starting immediately settling work · preserves authorization and complete failure details without stacks · reuses running work when started again with the same ID · ignores an obsolete callback after a cancellation waiter starts a same-ID replacement · returns finished from a blocking wait when completion wins · returns backgrounded from a blocking wait when background wins · backgrounds only jobs actively blocking a session · retains background ownership and terminal output until notification acknowledgment · persists backgroundAll ownership before releasing a blocked subagent · retains terminal errors for recovery until notification acknowledgment · durably backgrounds recoverable work that has already failed · recovers a background marker after its process-local registry closes · preserves running background ownership when its work is interrupted · interrupts live work without promising settlement after the owning process-local scope closes · interrupts observers without settling a background job, or running its cancel hook, on teardown · runs a job's cancel hook when it is cancelled, alone or with its session · cancels running session jobs and removes unacknowledged SQLite job rows on cancelSession · does not restore a consumed background row when its running work settles · classifies a backgrounded subagent report and marks it settling · starts a fresh generation while the previous subagent report is settling · matches an external cancel to its busy period through the bound generation · writes subagent outbox rows with pure SQL upserts outside the live registry · persists a background marker before forking background work · distinguishes caller cancellation from teardown · matches a creation-tick cancellation without a bound generation exactly once · excludes settling and consumed work from running background snapshots · migrates legacy kv job.background/* markers into the job table — deliberate: session.rs: background work is the shell tool's Jobs; no durable job table, outbox or background subagents

**`tool-automation.test.ts`**

- D are absent unless experimental.automations is enabled — deliberate: automations are not behind an experimental flag
- D passes the originating tool call to the service when creating an event watch — deliberate: the creating session is recorded with an automation, not the tool call that created it
- P creates, lists, pauses, resumes and deletes this project's automations — `tests/oc_automation_backlog3.rs::oc_tool_automation_creates_lists_pauses_resumes_and_deletes`
- P /automation hands the request to the model with the automation instructions — `tests/oc_automation_roadmap.rs::oc_tool_automation_hands_the_request_to_the_model_with_the_automation_instructions` (adapted: a built-in command run in the session, which the model answers through the automation tool)
- D rechecks the flag on each call, since a request keeps its tools after config reloads — deliberate: automations are not behind an experimental flag
- P rejects a malformed trigger, target or empty name — `tests/oc_automation_backlog3.rs::oc_tool_automation_rejects_a_malformed_trigger_or_target` (adapted: an empty name is taken from the prompt)
- P puts each automation's id, trigger, status, next run and action in the text without Code Mode — `tests/oc_automation_backlog3.rs::oc_tool_automation_lists_id_trigger_status_next_run_and_action` (adapted: Telchar's listing)
- P treats another project's automation as missing — `tests/oc_automation_backlog3.rs::oc_tool_automation_treats_another_projects_automation_as_missing`

</details>

<details><summary>Formatters (26 of 26)</summary>


**`formatter.test.ts`**

- P {entry.name} ×9 — `tests/oc_tools_backlog2.rs::oc_formatter_layers_merge_as_configured` (adapted: the layers merged as config files merge; custom extensions so no installed formatter takes the file first)
- P matches ${entry.file} against ${JSON.stringify(entry.extension)}: ${entry.matches} ×10 — `tests/oc_tools.rs::oc_format_matches_files_against_configured_extensions`
- P does not run formatters marked as disabled in config — `tests/oc_tools.rs::oc_format_skips_disabled_formatters`
- P file() returns false when no formatter runs — `tests/oc_tools.rs::oc_format_returns_none_when_no_formatter_runs`
- D loads formatter state per directory — deliberate: config.rs: no live reload (formatter state is per session)
- P stops after the first matching formatter succeeds — `tests/oc_tools.rs::oc_format_stops_after_the_first_formatter_that_succeeds` (adapted: configured formatters run in key order)
- P tries the next matching formatter when the first fails — `tests/oc_tools.rs::oc_format_tries_the_next_formatter_when_the_first_fails`
- D rebuilds formatter state and clears resolved commands · does not cache a command resolved before reload — deliberate: config.rs: no live reload (formatter state is per session)

</details>

<details><summary>Worktrees, VCS and projects (158 of 158)</summary>


**`git.test.ts`**

- D discovers repository metadata without a work tree · clones a remote and reads checkout metadata · fetches, checks out, and resets remote changes — other: OpenCode's Git service (clone/fetch, tree capture with a private index); Telchar shells out per feature
- P creates, lists, and removes linked worktrees — `tests/oc_worktree_backlog2.rs::oc_worktree_creates_lists_and_removes_a_worktree`
- P reads no remote and no root commits from an unborn repository — `tests/oc_worktree_backlog2.rs::oc_project_id_of_an_unborn_repository_is_its_path` (adapted: without a commit the project is named by its path)
- D fingerprint changes with repository metadata, including from a linked worktree · refresh handles check-ignore exit ${exitCode} ×3 · lists both sides of a rename as separate file changes · caps batched tree patches, keeps per-file stats past the cap, and matches non-ASCII names · diffs a path selection longer than any platform command line · captures, compares, previews, and restores scoped trees · packs loose objects and combines packs without losing or delegating any object · applies both the store's own and the source's ignore rules and never splits the index · queued captures share one capture that still sees changes made before the call · skips repeat ignore checks for oversized and info/exclude-only untracked files · seeds and rebuilds the store from a source with a split index · sweeps abandoned temporary indexes by their creation time, not their mtime · records a tracked file replaced by an embedded repository as a gitlink · keeps the index when Git cannot even start — other: OpenCode's Git service (clone/fetch, tree capture with a private index); Telchar shells out per feature

**`plugin/vcs-init.test.ts`**

- D Promise VCS initializer reaches the registered provider with its location scope — client-server: VCS init plugin RPC

**`plugin/worktree.test.ts`**

- D Promise worktree callbacks receive interruption through their AbortSignal — client-server: worktree plugin RPC (Telchar's worktrees are a CLI flag)

**`project.test.ts`**

- D returns complete projects ordered by recent activity · updates and clears project metadata · records activity without editing metadata time and throttles repeats · lists archived projects only when requested · archives projects whose directories are gone and unarchives them on resolve · moves the canonical directory to a surviving clone instead of archiving · skips projects updated or active within the last sweep interval · never archives the global project · creates distinct deterministic projects for exact markerless directories · repository markers override markerless directory projects · does not publish project updates for first or repeated resolutions · publishes preserved project metadata when its canonical directory is renamed · keeps the canonical project directory when opening another clone — client-server: OpenCode's project registry (list, archive, activity)
- P returns git global for repo with no commits and no remote — `tests/oc_worktree_backlog2.rs::oc_project_id_of_an_unborn_repository_is_its_path` (adapted: named by its path rather than a shared global project)
- P falls back to root commit when origin is missing and the cached id is corrupt — `tests/oc_worktree_backlog2.rs::oc_project_id_is_the_root_commit_from_anywhere_in_the_repository` (adapted: the id is the root commit's, never cached)
- D prefers normalized origin over root commit · normalizes ssh and https remotes to the same id · ignores file remotes and falls back to root commit — deliberate: a project is identified by its root commit only, which every clone and worktree shares; remotes are not read
- D returns previous cached id from common dir — deliberate: the project id is computed from the repository each time; there is no cached id to return
- D does not write the cache while resolving — client-server: OpenCode's project registry (list, archive, activity)
- P resolves from nested directories to repo root — `tests/oc_worktree_backlog2.rs::oc_project_id_is_the_root_commit_from_anywhere_in_the_repository` (adapted: the id is the root commit's, never cached)
- P prefers git when both git and mercurial metadata exist — `tests/oc_vcs.rs::oc_project_prefers_git_when_both_git_and_mercurial_metadata_exist`
- P prefers the nearest mercurial marker over an outer git repository — `tests/oc_vcs.rs::oc_project_prefers_the_nearest_mercurial_marker_over_an_outer_git_repository`
- P prefers the nearest git marker over an outer mercurial repository — `tests/oc_vcs.rs::oc_project_prefers_the_nearest_git_marker_over_an_outer_mercurial_repository`
- P returns global id for unreadable mercurial metadata — `tests/oc_vcs.rs::oc_project_returns_global_id_for_unreadable_mercurial_metadata`
- P linked worktree returns opened worktree directory and previous from common dir — `tests/oc_worktree_backlog2.rs::oc_project_id_is_the_root_commit_from_anywhere_in_the_repository` (adapted: the id is the root commit's, never cached)
- D reuses git discovery until git metadata changes · does not cache a transient git failure · sees the first commit in a reftable repository — client-server: OpenCode's project registry (list, archive, activity)

**`util/git-executable.test.ts`**

- D uses an absolute executable on Windows · uses a non-shim PATH executable on macOS without probing developer directories · resolves the Apple shim on macOS from developer directories · falls back to PATH lookup on macOS when no developer tools exist or candidate is invalid · orders macOS developer directory candidates by DEVELOPER_DIR then xcode-select link · leaves lookup to the process on Linux · falls back to PATH lookup when Git is unresolved — platform: locating git on macOS/Windows

**`vcs-hg.test.ts`**

- P Mercurial rejects unsupported review modes and bases without requiring hg — `tests/oc_vcs.rs::oc_mercurial_rejects_unsupported_review_modes_and_bases_without_requiring_hg` (adapted: `/review <target>` in a Mercurial project is refused the same way)
- P Vcs mercurial — `tests/oc_vcs.rs::oc_vcs_mercurial` (adapted: status, working-copy and named-branch diffs; skipped without hg, as OpenCode's are)

**`vcs.test.ts`**

- D routes initialization through the requested provider before a repository exists · returns empty results outside version control · serves scoped providers and restores the fallback after disposal · automatically selects a provider matching the resolved repository · reads batched providers without refreshing intermediate selections · passes location scope and bounded diff options to providers · validates provider results and bounds oversized patches · preserves provider interruption · stops in-flight and queued VCS reloads when its layer closes · keeps watching HEAD changes after a transform replay failure · serializes filesystem and config refreshes while reading the latest desired provider · keeps branch streams current when listeners change the selected provider — client-server: OpenCode's VCS provider service, streams and branch watching
- P lists local branches by recent activity — `../telchar/src/tui/diff_source_oc.rs::oc_vcs_lists_local_branches_by_recent_activity` (adapted: the base picker searches and limits the list)
- P lists remote branches without remote HEAD symrefs — `../telchar/src/tui/diff_source_oc.rs::oc_vcs_lists_remote_branches_without_remote_head_symrefs`
- P reports modified, deleted, and untracked files — `../telchar/src/tui/diff_source_oc.rs::oc_vcs_reports_modified_deleted_and_untracked_files` (adapted: a status is the working diff's files and counts)
- D batches untracked files without spawning Git per file or touching the index · lists an untracked folder as one entry and its entries from inside it when asked for folders · stops listing an untracked folder after its scan budget and says more were not checked · caches branch info and publishes HEAD changes — client-server: OpenCode's VCS provider service, streams and branch watching
- P diffs the working copy against HEAD with patches — `../telchar/src/tui/diff_source_oc.rs::oc_vcs_diffs_the_working_copy_against_head_with_patches`
- P respects the repository's line-ending conversion — `../telchar/src/tui/diff_source_oc.rs::oc_vcs_respects_the_repositorys_line_ending_conversion`
- P respects the repository's symlink setting — `../telchar/src/tui/diff_source_oc.rs::oc_vcs_respects_the_repositorys_symlink_setting`
- P respects the context option — `../telchar/src/tui/diff_source_oc.rs::oc_vcs_respects_the_context_option` (adapted: the context is fixed at OpenCode's default of twelve lines; there is no per-call option)
- P diffs before the first commit — `../telchar/src/tui/diff_source_oc.rs::oc_vcs_diffs_before_the_first_commit`
- P diffs a feature branch against the default branch — `../telchar/src/tui/diff_source_oc.rs::oc_vcs_diffs_a_feature_branch_against_the_default_branch`
- P separates committed, combined, and staged/unstaged/untracked working changes — `../telchar/src/tui/diff_source_oc.rs::oc_vcs_separates_committed_combined_and_working_changes`
- P keeps a locally undone commit visible only in committed and working modes — `../telchar/src/tui/diff_source_oc.rs::oc_vcs_keeps_a_locally_undone_commit_visible_only_in_committed_and_working`
- P shows local WIP on the default branch — `../telchar/src/tui/diff_source_oc.rs::oc_vcs_shows_local_wip_on_the_default_branch`
- P keeps unpushed default-branch commits in the resolved review — `../telchar/src/tui/diff_source_oc.rs::oc_vcs_keeps_unpushed_default_branch_commits_in_the_resolved_review`
- F scopes committed diffs to nested paths and retains binary, rename, and deletion metadata — `../telchar/src/tui/diff_source_oc.rs::oc_vcs_scopes_committed_diffs_to_nested_paths_with_binary_rename_and_deletion` (the diff viewer compared the whole repository whatever folder the session worked in, so a session in `nested/` was shown changes outside it; the comparison is limited to the session's folder now, paths still relative to the repository's top (adapted: a binary file has no hunks rather than a "Binary files" patch))
- P uses an explicit diff base without treating upstream or Git config as a parent — `../telchar/src/tui/diff_source_oc.rs::oc_vcs_uses_an_explicit_diff_base_without_treating_upstream_as_a_parent`
- P reports missing explicit bases and missing default bases without calling them clean — `../telchar/src/tui/diff_source_oc.rs::oc_vcs_reports_missing_bases_without_calling_them_clean`
- P diffs explicit remote-only bases without borrowing another fork's branch — `../telchar/src/tui/diff_source_oc.rs::oc_vcs_diffs_explicit_remote_only_bases_without_borrowing_another_forks`
- D reports ${scenario.name} base metadata as unavailable rather than absent ×2 — deliberate: Git and Mercurial are built in; there are no VCS provider plugins whose base metadata could fail or be malformed
- D reports provider failures and validates optional base metadata — client-server: OpenCode's VCS provider service, streams and branch watching
- P reviews every feature commit and local changes against inferred v2, not the unrelated default — `../telchar/src/tui/diff_source_oc.rs::oc_vcs_reviews_against_the_inferred_parent_not_the_unrelated_default`
- P ignores stale, deleted, renamed, and self-mirroring creation hints — `../telchar/src/tui/diff_source_oc.rs::oc_vcs_ignores_stale_deleted_renamed_and_self_mirroring_creation_hints`
- P creates detached worktrees without review metadata and requires an explicit base without a named hint — `../telchar/src/tui/diff_source_oc.rs::oc_vcs_detached_worktrees_have_no_review_metadata_and_need_an_explicit_base` (adapted: the worktrees come from `worktree::create`)
- P rejects a branch creation anchor removed by rebase — `../telchar/src/tui/diff_source_oc.rs::oc_vcs_rejects_a_branch_creation_anchor_removed_by_rebase`
- P does not infer beyond the bounded creation-reflog window — `../telchar/src/tui/diff_source_oc.rs::oc_vcs_does_not_infer_beyond_the_bounded_creation_reflog_window`

**`workspace.test.ts`**

- D rejects unregistered workspace providers · creates and persists an ID without provisioning · creates a workspace with a caller-supplied ID · reuses a caller-supplied ID with the same provider · rejects a caller-supplied ID already assigned to another provider · resolves an existing caller-supplied ID before provider lookup · destroys an unprovisioned workspace through the driver with a null binding · succeeds without calling the driver when the workspace does not exist · reports whether destroy removed an existing workspace · starts eager provisioning in the background and lets callers join it · starts lazy provisioning on the first spawn · shares provisioning between concurrent first spawns · keeps shared provisioning alive when a waiter is interrupted · interrupts in-flight provisioning on destroy and fails waiters with NotFound · shares a failed attempt and retries the same workspace ID · persists the workspace lifecycle and reconnects after idle suspension · surfaces wake failures through the spawn error channel · routes file overrides through the workspace connection without spawning processes · falls back to execDefaults over the connection spawner for unprovided overrides · tracks active operations and lastActivity across file overrides · surfaces wake failures during file overrides as Environment.Failed — client-server: workspaces: remote or sandboxed environments a provider driver provisions, wakes from idle suspension and routes spawns and file operations through (OpenCode's Environment layer); Telchar runs tools on the local machine, with git worktrees for isolation

**`worktree.test.ts`**

- D tracks canonical and linked worktrees when a project resolves · accepts arbitrary non-empty strategy ids · reports unavailable recorded strategy ids · requires a tracked project worktree — client-server: OpenCode's worktree inventory, strategies and refresh
- P creates and removes a git worktree directory — `tests/oc_worktree_backlog2.rs::oc_worktree_creates_lists_and_removes_a_worktree` (adapted: no project rows or update event)
- P defaults to the TUI worktree directory and suffixes duplicate names — `tests/oc_worktree_backlog2.rs::oc_worktree_suffixes_duplicate_names_and_gives_up_after_ten` (adapted: the default folder is `<data>/worktree/<project>`)
- P runs the project setup script with worktree paths — `tests/oc_worktree_backlog2.rs::oc_worktree_runs_the_setup_command_with_worktree_paths` (adapted: `worktree.start` and `TELCHAR_WORKTREE_*`)
- D uses canonical configuration with an explicit source clone — client-server: OpenCode's worktree inventory, strategies and refresh
- P creates a git worktree from a selected branch — `tests/oc_worktree_backlog2.rs::oc_worktree_creates_a_worktree_from_a_selected_branch`
- P does not interpret a branch as a git option — `tests/oc_worktree_backlog2.rs::oc_worktree_does_not_interpret_a_branch_as_a_git_option`
- P rejects a missing source directory — `tests/oc_worktree_backlog2.rs::oc_worktree_rejects_a_missing_source_directory`
- D creates from another managed worktree — client-server: OpenCode's worktree inventory, strategies and refresh
- P requires force to remove a dirty git worktree — `tests/oc_worktree_backlog2.rs::oc_worktree_requires_force_to_remove_a_dirty_worktree`
- D preserves worktrees whose stored strategy is unavailable — client-server: OpenCode's worktree inventory, strategies and refresh
- P adds a numeric suffix when a worktree directory already exists — `tests/oc_worktree_backlog2.rs::oc_worktree_suffixes_duplicate_names_and_gives_up_after_ten` (adapted: the default folder is `<data>/worktree/<project>`)
- P fails after ten worktree directory conflicts — `tests/oc_worktree_backlog2.rs::oc_worktree_suffixes_duplicate_names_and_gives_up_after_ten` (adapted: the default folder is `<data>/worktree/<project>`)
- D does not publish an event when refresh finds no directory changes · refresh finds and prunes an externally managed git worktree · refresh ignores stale git worktree registrations · refresh ignores existing directories that are no longer git checkouts · refresh seeds the canonical checkout when inventory is empty · refresh removes missing ordinary checkouts · defaults to Git and configured directory without depending on Config · selects the last active registration and restores earlier strategies on disposal · does not fall back to Git when a registered strategy fails · rejects a source override belonging to another project · cannot remove a worktree belonging to another project · list is independent of an ambient workspace-qualified location · only refresh scans and prunes; list reads saved inventory · a failed strategy does not block list or other discovery · applies directory config through the adapter and restores defaults after config removal · resolves ${mode} global directory config from a linked checkout's subdirectory ×3 · normalization retains worktree directory and rejects invalid configuration — client-server: OpenCode's worktree inventory, strategies and refresh

</details>

<details><summary>Providers, models and credentials (796 of 796)</summary>


**`aisdk-native.test.ts`**

- D keeps Cloudflare AI Gateway models on its native gateway package · maps Vercel AI Gateway packages to native routes · maps OpenAI-family packages and request options to native providers · maps Anthropic settings and request options to the native provider · maps Cerebras, DeepInfra, Groq, and Together AI settings, headers, and reasoning options to native providers · maps Google Vertex settings to the native provider · maps supported Mistral settings and request overlays to the native provider · maps both models.dev Cohere packages to native routes · maps both models.dev Bedrock packages to native providers · translates settings for every bundled native package named in config · maps Azure deployments and settings to native routes · maps Bedrock provider and request options · maps Bedrock Mantle models to their supported native APIs · maps static Bedrock Mantle credentials without leaking connection options · forwards Bedrock profile and auth mode for the default credential chain · maps the legacy Bedrock endpoint override · maps OpenRouter settings to native destinations · maps every Google thinking setting · maps Google thinking settings independently · maps Google request options without thinking settings · maps Vertex Gemini settings to the native Gemini route · maps Vertex Anthropic settings to native Messages · maps supported xAI settings — platform: AI SDK npm packages (Telchar implements the wire protocols natively in telchar-ai)

**`aisdk.test.ts`**

- D rejects native provider compaction rather than silently dropping replay state · keys language models by package and flattened overlays · uses canonical names and metadata without merging connection cache partitions · projects request settings, headers, and body overlays · uses only the provider timeout signal when the request signal is null · lowers chronological system updates to wrapped user messages · leaves max output tokens unset when the request omits them · maps pro reasoning bodies to AI SDK provider options · maps package-specific AI SDK provider option keys · forces reasoning and projects both Azure AI SDK namespaces · routes AI Gateway model options by upstream prefix · closes the open AI SDK reasoning part when the next one starts · normalizes repeated, reopened, and overlapping AI SDK fragment boundaries · projects replay metadata onto AI SDK prompt parts · normalizes file data across AI SDK prompt parts · does not treat SSE comment heartbeats as model progress · sends AI SDK requests through the embedder's fetch when the provider names none · routes AI SDK requests and responses through HTTP hook middleware · sends AI SDK requests directly when no HTTP hook middleware is attached · fails with a retryable transport error when response headers time out · emits malformed AI SDK tool input without executing it · keeps malformed provider-executed AI SDK input terminal · preserves non-empty AI SDK error messages · preserves ${typeof payload} AI SDK stream error payloads in the runtime body ×2 · reads gateway ${shape} stream errors as invalid requests ×2 · does not copy Error request internals into the provider body · preserves existing AI errors and their retry semantics unchanged · derives status and code when the AI SDK error message is empty · preserves complete HTTP context on AI SDK call errors · classifies retryable AI SDK failures with retry-after details · classifies data-only AI SDK provider codes · classifies data-only AI SDK authentication errors · classifies SDK data alongside the original ${kind} response body ×3 · detects context overflow from data-only AI SDK errors · retries status-less AI SDK transport failures · classifies native fetch failures as request transport errors · keeps the code of a host name that didn't resolve · classifies mid-stream socket drops as read transport errors · classifies the SSE chunk timeout as a read transport error · keeps unrecognized error codes on the unknown provider path · prefers a structured provider message over the code fallback · falls back to the status alone for malformed response bodies — platform: AI SDK bridging (Telchar implements the wire protocols natively in telchar-ai)

**`catalog.test.ts`**

- D keeps nested model values editable after ${path} model resolution ×4 · publishes an updated event after provider changes · preserves provider identity when updating new and existing providers · derives availability from active credentials without changing provider state · reuses the model catalog across credential switches · persists direct edits to models returned by list and get · gives foreign definitions the registering provider's identity · keeps materialized models when another provider becomes available · derives availability from a provider's integration · makes an explicitly enabled provider available without a connection · projects environment connections without a catalog plugin · stores provider package settings · uses model package settings over provider settings · resolves default model package settings from the provider · rewrites AI SDK packages and their options on write · keeps settings scoped while resolving request overlay merges — storage-model: OpenCode's editable provider/model store, its events and credential-derived availability (Telchar resolves config over the catalog at each model resolution; see tests/oc_catalog.rs)
- P falls back to newest available model when no default is configured — `tests/oc_default_model.rs::oc_falls_back_to_the_newest_available_model_when_no_default_is_configured` (adapted: the catalog drops video and speech models, so a configured audio-only model stands in as the newest non-text one)
- D defaults to big-pickle when only free OpenCode models are available · keeps the newest default when a paid model is available — cloud: OpenCode free models
- D uses a transform-provided default model until that transform is replaced — storage-model: OpenCode's editable provider/model store, its events and credential-derived availability (Telchar resolves config over the catalog at each model resolution; see tests/oc_catalog.rs)
- P ignores a configured default on a disabled provider — `tests/oc_default_model.rs::oc_ignores_a_configured_default_on_a_disabled_provider` (adapted: disabled by OpenCode's disabled_providers config)
- D small model uses the newest release in the first matching family · small model returns undefined without a matching family — deliberate: title.rs: no small model

**`config/provider-options.test.ts`**

- D splits provider overlays without changing package settings · moves openai-compatible options the package does not read into the body · keeps model and variant options unchanged · uses mechanical lowering for custom provider options — deliberate: config.rs: no v1 format migration; a provider's settings, headers, body and options are separate config fields, so there is no options object to split

**`config/provider.test.ts`**

- D inherits the provider compaction setting with model overrides and rejects unsupported routes — other: provider-native compaction settings (Telchar always compacts by summary)
- P keeps provider and model compatibility precedence across config documents — `tests/oc_providers_backlog3.rs::oc_provider_keeps_compatibility_precedence_across_config_documents` (adapted: requireFinishReason and maxTokensField; there is no supportsPromptCacheKey)
- D lets configured provider compatibility override built-in provider defaults — deliberate: there is no supportsPromptCacheKey flag or built-in per-provider default for it: a stable prompt_cache_key goes to every OpenAI Chat and Responses request unless caching is off (see telchar-ai's cache.rs)
- D carries a configured provider cache format to the runtime model — other: Telchar detects the cache marker format from the endpoint; there is no cacheFormat setting
- P applies provider compatibility to every provider model with model overrides — `tests/oc_providers_backlog3.rs::oc_provider_applies_provider_compatibility_to_every_model_with_model_overrides` (adapted: without supportsPromptCacheKey)
- P passes configured stream usage compatibility to the runtime model — `tests/oc_providers_backlog3.rs::oc_provider_passes_configured_stream_usage_compatibility_to_the_model`
- D keeps the provider websocket policy out of model settings — other: model-level transport settings (Telchar's transport is a provider setting only)
- P configured provider transport overrides ${builtin.id} defaults ×2 — `tests/oc_catalog.rs::oc_catalog_configured_provider_transport_overrides_builtin_defaults` (the openai and azure rows)
- D configured provider transport overrides ${builtin.id} defaults ×2 — other: xAI is OpenAI Chat in Telchar, and only the azure provider defaults to WebSocket
- P adds key auth for custom providers without env credentials — `tests/oc_providers_backlog3.rs::oc_provider_takes_a_saved_key_for_a_custom_provider_without_env_credentials` (adapted: any provider takes a saved key; there is no list of login methods)
- D defaults custom model metadata — deliberate: a custom model's unset limits stay unknown (compaction then follows the provider's overflow error) and its unset input is taken as text, images and PDFs, rather than defaulting to 200k/32k
- P lists a custom model by its configured type and an untyped one as chat — `tests/oc_providers_backlog3.rs::oc_provider_lists_a_custom_model_by_its_configured_type` (adapted: an image model still resolves when named)
- P lets config change a catalog model's type and keeps it when unset — `tests/oc_catalog.rs::oc_catalog_lets_config_change_a_catalog_models_type_and_keeps_it_when_unset`
- P preserves catalog capabilities unless config overrides them — `tests/oc_catalog.rs::oc_catalog_preserves_catalog_capabilities_unless_config_overrides_them`
- P merges partial config capabilities onto the base model's existing fields — `tests/oc_catalog.rs::oc_catalog_merges_partial_config_capabilities_onto_the_base_models_existing_fields`
- P resolves a config model with only input/output capabilities using default tools — `tests/oc_providers_backlog3.rs::oc_provider_resolves_a_model_with_only_input_and_output_capabilities` (adapted: tools are always offered)
- D uses native model defaults for migrated ${scenario.name} ×7 · matches native configuration for migrated ${scenario.name} ×7 · preserves existing catalog metadata when migrated fields are omitted · keeps catalog capabilities that a migrated override omits — deliberate: config.rs: no v1 format migration
- P lets a configured provider baseURL override catalog model baseURLs — `tests/oc_providers_backlog3.rs::oc_provider_lets_a_configured_base_url_serve_every_model` (adapted: a model has no URL of its own in config)
- P generates variants after rewriting a configured model package — `tests/oc_catalog.rs::oc_catalog_generates_variants_after_rewriting_a_configured_model_package` (adapted: a configured protocol for the package)
- D preserves plugin-supplied variants on custom models when config omits variants — deliberate: plugin.rs: plugins supplying variants to custom models
- P respells inherited variants when config moves a catalog model to another package — `tests/oc_catalog.rs::oc_catalog_respells_inherited_variants_when_config_moves_a_catalog_model_to_another_package` (adapted: moved to another protocol)
- P keeps a moved catalog model without reasoning variants free of variants — `tests/oc_catalog.rs::oc_catalog_keeps_a_moved_catalog_model_without_reasoning_variants_free_of_variants`
- P builds configured reasoning variants after provider and model package normalization — `tests/oc_catalog.rs::oc_catalog_builds_configured_reasoning_variants_after_provider_and_model_package_normalization` (adapted: one provider per protocol)
- P applies configured release date, temperature support, and reasoning field — `tests/oc_catalog.rs::oc_catalog_applies_configured_release_date_temperature_support_and_reasoning_field` (adapted: no release dates or freeform formats kept)
- P keeps configured model variant bodies unchanged — `tests/oc_providers_backlog3.rs::oc_provider_keeps_configured_model_variant_bodies_unchanged`
- P keeps layered model variant bodies unchanged — `tests/oc_providers_backlog3.rs::oc_provider_keeps_layered_model_variant_bodies_unchanged`
- P loads configured providers and applies later model overrides — `tests/oc_providers_backlog3.rs::oc_provider_loads_configured_providers_and_applies_later_model_overrides` (adapted: no canonical providers, integrations or model transforms)

**`config/warming.test.ts`**

- P accepts boolean enablement — `src/warming.rs::oc_warming_config_accepts_boolean_enablement`
- P decodes custom durations — `src/warming.rs::oc_warming_config_decodes_custom_durations`

**`credential-refresh.test.ts`**

- P saves the refreshed value — `src/providers/credentials.rs::oc_credential_refresh_saves_the_refreshed_value`
- P returns the stored row when another caller already refreshed it — `src/providers/credentials.rs::oc_credential_refresh_returns_the_stored_row_when_not_stale`
- P keeps a row that changed while the refresh ran — `src/providers/credentials.rs::oc_credential_refresh_keeps_a_row_that_changed_while_it_ran`
- P resolves undefined for a missing credential — `src/providers/credentials.rs::oc_credential_refresh_resolves_none_for_a_missing_credential`
- P shares failures but allows a later refresh — `src/providers/credentials.rs::oc_credential_refresh_shares_failures_but_allows_a_later_refresh`
- P is due within five minutes of expiry — `src/providers/credentials.rs::oc_credential_is_due_within_five_minutes_of_expiry`
- P never expires a token without a lifetime — `src/providers/credentials.rs::oc_credential_never_expires_a_token_without_a_lifetime`

**`credential.test.ts`**

- P stores, updates, lists, and removes credentials — `src/providers/credentials.rs::oc_credential_stores_updates_lists_and_removes`
- P reads key form answers stored in configuration before v2.1 as metadata — `src/providers/credentials.rs::oc_credential_reads_legacy_configuration_as_metadata`
- D publishes global events only for observable credential mutations — storage-model: Telchar keeps credentials in auth.json and publishes no credential events; the mutations themselves are pinned by the other credential ports
- P promotes the newest remaining legacy credential when the effective selection is removed — `src/providers/credentials.rs::oc_credential_promotes_the_newest_remaining_when_the_active_one_is_removed`
- P activates older credentials without affecting other integrations — `src/providers/credentials.rs::oc_credential_activates_older_credentials_without_affecting_others`
- P creates credentials with a requested ID without taking over the current selection — `src/providers/credentials.rs::oc_credential_creates_with_a_requested_id_without_taking_over` (adapted: with nothing active, an inactive create still becomes the active credential (there is no unselected state))

**`github-copilot/models.test.ts`**

- P defensively syncs advertised Copilot models — `tests/oc_providers.rs::oc_copilot_models_defensively_syncs_advertised_copilot_models` (adapted: the list `telchar models github-copilot` keeps)
- P prices cache reads from either token price spelling — `tests/oc_providers.rs::oc_copilot_models_prices_cache_reads_from_either_token_price_spelling`

**`integration-refresh.test.ts`**

- D shares refresh across Locations${cancel ? " after the first caller is interrupted" : ""} ×2 · bounds a stuck integration refresh and allows a later attempt — cloud: OpenCode integrations

**`integration.test.ts`**

- D registers integrations through the editor · reveals the previous registration when an override closes · registers and overrides methods independently · connects with a key and stores the credential · names unlabeled credentials after the integration · runs command authentication and stores the final output line · completes code OAuth once and stores the credential · keeps code attempts open when the code is missing and closes them on cancel · completes auto OAuth in the background · fails the attempt when credential persistence fails · fails and closes OAuth attempts when a pending transform throws during persistence · expires abandoned OAuth attempts · uses provider-defined OAuth attempt expirations · projects credential and env connections · reports the underlying cause message · falls back when the cause carries no message — cloud: OpenCode integrations (key/command/OAuth credential connections); Telchar's `auth login` covers keys

**`modal/models.test.ts`**

- P modal plugin is registered — `tests/oc_providers.rs::oc_modal_modal_plugin_is_registered` (adapted: `telchar models modal` fetches and keeps the live list)
- P maps live Modal models onto catalog templates — `tests/oc_providers.rs::oc_modal_maps_live_modal_models_onto_catalog_templates`
- P keeps template cost and limits when the proxy omits them — `tests/oc_providers.rs::oc_modal_keeps_template_cost_and_limits_when_the_proxy_omits_them`
- P throws on proxy failure so the plugin can fail soft — `tests/oc_providers.rs::oc_modal_throws_on_proxy_failure_so_the_plugin_can_fail_soft`

**`model-free.test.ts`**

- D ${providerID} catalog with OPENCODE_DISABLE_FREE_MODELS=${flag} ×8 — cloud: OpenCode free models

**`model-plugins.test.ts`**

- D composes source, configuration, and restriction plugins across reload and unload · shares a plugin's definitions across locations while keeping model edits and cached results local · replays cross-provider policies when shared access changes, including reads inside a batch · removes a failed model plugin's access and providers without retaining its partial model edits · hides an account-specific inventory after switching credentials until its source refreshes · derives a custom provider from inactive templates independently of the upstream account's model policies — deliberate: plugin.rs: plugins are compiled in, so no plugin edits the model catalog

**`model-resolver.test.ts`**

- P constructs native Azure requests with deployment IDs and projected resource URLs — `tests/oc_providers_backlog3.rs::oc_resolver_constructs_azure_requests_with_deployment_ids_and_resource_urls`
- D routes compatible packages to the host's dedicated package when one exists · resolves environment templates before native providers inspect endpoints — platform: AI SDK / native package routing and loaders
- P maps Bedrock Mantle GPT-OSS models to Chat and other models to Responses — `tests/oc_providers.rs::oc_resolver_maps_bedrock_mantle_chat_and_responses_packages` (adapted: by the catalog's native Mantle packages)
- P resolves Bedrock Mantle catalog endpoints from the configured region — `tests/oc_providers.rs::oc_resolver_resolves_bedrock_mantle_catalog_endpoints_from_the_configured_region`
- P fills Mantle catalog URLs from the provider region — `tests/oc_providers.rs::oc_resolver_fills_mantle_catalog_urls_from_the_provider_region`
- P prefers the configured Mantle region over the environment — `tests/oc_providers.rs::oc_resolver_prefers_the_configured_mantle_region_over_the_environment`
- P uses the API modelID instead of the catalog ID for native OpenAI routes — `tests/oc_providers_backlog3.rs::oc_resolver_uses_the_api_model_id_instead_of_the_catalog_id`
- D keeps catalog apiKey credentials out of provider JSON — platform: AI SDK / native package routing and loaders
- P treats an empty configured API key as omitted — `tests/oc_providers_backlog3.rs::oc_resolver_treats_an_empty_configured_api_key_as_omitted`
- D uses no native API-key auth for explicitly enabled providers without credentials · keeps native provider environment auth strict when no API key is configured — platform: AI SDK / native package routing and loaders
- P uses merged API settings for OpenAI-compatible auth and request defaults — `tests/oc_providers_backlog3.rs::oc_resolver_uses_merged_api_settings_for_openai_compatible_auth_and_defaults`
- P resolves provider URLs from environment without mutating the catalog model — `tests/oc_providers_backlog3.rs::oc_resolver_resolves_provider_urls_from_the_environment` (adapted: a configured URL takes a variable as {env:NAME})
- D rejects unresolved variables in constructed provider routes — differs: a configured URL's {env:NAME} with the variable unset is replaced with nothing, as OpenCode's config replaces it, and a catalog URL with an unset variable is not used; neither is refused up front naming the variables
- P overlays selected OpenAI variant settings and bodies — `tests/oc_providers_backlog3.rs::oc_resolver_overlays_selected_openai_variant_settings_and_bodies`
- P sends xAI Responses effort variants with reasoning summaries — `tests/oc_providers_backlog3.rs::oc_resolver_sends_xai_responses_effort_variants_with_reasoning_summaries` (adapted: xAI configured on the Responses protocol (the built-in xAI is OpenAI Chat))
- P overlays selected OpenAI-compatible variant bodies — `tests/oc_providers_backlog3.rs::oc_resolver_overlays_selected_openai_compatible_variant_bodies`
- P rejects an explicit unavailable variant during model resolution — `tests/oc_providers_backlog3.rs::oc_resolver_rejects_an_explicit_unavailable_variant`
- P overlays selected Anthropic variant settings — `tests/oc_providers_backlog3.rs::oc_resolver_overlays_selected_anthropic_variant_settings`
- D maps catalog Anthropic AI SDK models into native routes — platform: AI SDK / native package routing and loaders
- P uses resolved credentials for bearer auth — `tests/oc_providers_backlog3.rs::oc_resolver_uses_resolved_credentials_for_bearer_auth`
- D prefers stored credentials over configured auth — differs: a key in the config wins over one saved with `telchar auth` (then the key variables, then the saved key), where OpenCode prefers the stored credential
- P lets Azure CLI requests past package auth for the Azure plugin to authorize — `tests/oc_providers_backlog3.rs::oc_resolver_lets_azure_cli_requests_past_key_auth` (adapted: an Azure CLI login sends no key; its token is added per request (oc_azure.rs))
- D does not project API key metadata into settings or the request body · does not project OAuth account metadata into the request body · applies plugin-projected OpenAI endpoint and headers · does not route native OpenAI-compatible packages to the codex backend · maps legacy OpenAI organization and project settings to headers · keeps non-ChatGPT OAuth credentials on the configured endpoint · loads dynamic native provider packages through the injected package loader · maps OAuth credentials to native provider auth settings without their metadata · routes supported AISDK catalog packages through native provider packages · never loads the AI SDK for packages with native implementations — platform: AI SDK / native package routing and loaders
- P routes Vertex Anthropic catalog models through native Messages — `tests/oc_providers.rs::oc_resolver_routes_vertex_anthropic_catalog_models_through_native_messages`
- D merges mapped OpenRouter headers and body with catalog overlays · merges mapped Mistral headers and body with catalog overlays — platform: the AI SDK OpenRouter and Mistral packages' own settings (appName, appUrl, extraBody); Telchar takes headers and body as given
- D loads supported AISDK catalog packages as native routes · loads arbitrary AISDK packages through the injected AISDK loader · rejects unresolved variables before loading opaque AISDK packages · rejects placeholders introduced by environment expansion before loading providers · rejects unresolved variables before loading native provider packages · rejects AISDK packages without an available loader · reports provider configuration errors from supported packages · distinguishes unexpected constructor failures from configuration errors · reports package load and AISDK initialization failures with their causes · drops an empty API key before loading an AISDK package · applies provider timeouts to resolved image, video, and decision models · reports whether a catalog model declares a provider package — platform: AI SDK / native package routing and loaders

**`model.test.ts`**

- P parses %j at the first slash ×7 — `src/config.rs::oc_config_normalizes_short_model_selections` (model selection parsing)
- P accepts a model selection without a variant — `src/config.rs::oc_config_normalizes_short_model_selections` (model selection parsing)
- P preserves an explicit model variant — `src/config.rs::oc_config_normalizes_short_model_selections` (model selection parsing)

**`models.test.ts`**

- P normalizes permissive interleaved values to compatibility — `tests/oc_catalog.rs::oc_catalog_normalizes_permissive_interleaved_values_to_compatibility` (config's `interleaved`)
- P get() returns normalized snapshots from KV when a cache entry exists — `tests/oc_catalog.rs::oc_catalog_get_returns_normalized_snapshots_from_kv_when_a_cache_entry_exists`
- P takes each model's package from its first API and skips URLs packages build themselves — `tests/oc_catalog.rs::oc_catalog_takes_each_models_package_from_its_first_api_and_skips_urls_packages_build_themselves`
- P keeps non-chat models with their type, maps MIME modalities, and skips malformed models — `tests/oc_catalog.rs::oc_catalog_keeps_non_chat_models_with_their_type_maps_mime_modalities_and_skips_malformed_models`
- P maps per-token text prices, context tiers, and mode multipliers onto cost — `tests/oc_catalog.rs::oc_catalog_maps_per_token_text_prices_context_tiers_and_mode_multipliers_onto_cost`
- P skips APIs whose opencode entrypoint this build doesn't have — `tests/oc_catalog.rs::oc_catalog_skips_apis_whose_opencode_entrypoint_this_build_doesnt_have`
- P skips non-chat models whose only opencode package serves another type — `tests/oc_catalog.rs::oc_catalog_skips_non_chat_models_whose_only_opencode_package_serves_another_type`
- P drops model types opencode doesn't keep — `tests/oc_catalog.rs::oc_catalog_drops_model_types_not_kept`
- P skips API entries and modes it can't read and keeps the model — `tests/oc_catalog.rs::oc_catalog_skips_api_entries_and_modes_it_cant_read_and_keeps_the_model`
- P reads a models.dev v1 catalog by converting it to v2 — `tests/oc_catalog.rs::oc_catalog_reads_a_models_dev_v1_catalog_by_converting_it_to_v2`
- P falls back to /api.json when a custom mirror has no v2 catalog — `tests/oc_catalog.rs::oc_catalog_falls_back_to_api_json_when_a_custom_mirror_has_no_v2_catalog` (adapted: a local server)
- P get() returns empty catalog when KV is empty, fetch disabled, and the bundled snapshot is disabled — `tests/oc_catalog.rs::oc_catalog_get_returns_empty_catalog_when_kv_is_empty_fetch_disabled_and_the_bundled_snapshot_is_disabled`
- P get() falls back to the bundled snapshot when KV is empty and fetch is disabled — `tests/oc_catalog.rs::oc_catalog_get_falls_back_to_the_bundled_snapshot_when_kv_is_empty_and_fetch_is_disabled`
- P get() recovers from a corrupted KV entry by fetching a fresh catalog — `tests/oc_catalog.rs::oc_catalog_get_recovers_from_a_corrupted_kv_entry_by_fetching_a_fresh_catalog`
- P get() still populates the catalog when the KV cache write fails — `tests/oc_catalog.rs::oc_catalog_get_still_populates_the_catalog_when_the_kv_cache_write_fails`
- P uses the default models URL when the configured URL is empty — `tests/oc_catalog.rs::oc_catalog_uses_the_default_models_url_when_the_configured_url_is_empty` (adapted: checks the source rather than sending the request; Telchar defaults to models.dev v1)
- P get() is single-flight under concurrent calls — `tests/oc_catalog.rs::oc_catalog_get_is_single_flight_under_concurrent_calls`
- P get() caches across calls (later KV writes are ignored until invalidate) — `tests/oc_catalog.rs::oc_catalog_get_caches_across_calls_later_kv_writes_are_ignored_until_invalidate`
- P refresh(true) fetches via HttpClient and updates the cache — `tests/oc_catalog.rs::oc_catalog_refresh_true_fetches_via_http_and_updates_the_cache` (adapted: a generic telchar/<version> User-Agent; fetching is opt-in in Telchar)
- P refresh(false) skips fetch when the KV entry is fresh — `tests/oc_catalog.rs::oc_catalog_refresh_false_skips_fetch_when_the_kv_entry_is_fresh`
- P refresh(false) fetches when the KV entry is stale — `tests/oc_catalog.rs::oc_catalog_refresh_false_fetches_when_the_kv_entry_is_stale` (adapted: the subscribe channel for the Refreshed event)
- D refresh publishes Refreshed globally across locations — client-server: the Refreshed event across OpenCode Locations; Telchar has one catalog per process
- P refresh(false) stays quiet when the fetched body matches the cached digest — `tests/oc_catalog.rs::oc_catalog_refresh_false_stays_quiet_when_the_fetched_body_matches_the_cached_digest`
- P refresh(false) revalidates with the stored ETag and treats 304 as unchanged — `tests/oc_catalog.rs::oc_catalog_refresh_false_revalidates_with_the_stored_etag_and_treats_304_as_unchanged` (adapted: no tracing spans)
- P refresh(false) republishes once for legacy cache entries without a digest — `tests/oc_catalog.rs::oc_catalog_refresh_false_republishes_once_for_legacy_cache_entries_without_a_digest`
- P refresh swallows HTTP errors and leaves cache intact — `tests/oc_catalog.rs::oc_catalog_refresh_swallows_http_errors_and_leaves_cache_intact`

**`network-guard.test.ts`**

- D refuses requests to hosts other than loopback · the default http client node requests through the harness fetch · an explicit HttpClient replacement is what the node sees · loopback requests pass through to the real fetch — platform: Bun network guard for tests

**`npm-config.test.ts`**

- D reads registry from project .npmrc · reads scoped registries from project .npmrc · flattens boolean and list options · normalizes configured registry without trailing slash · leaves configured registry without trailing slash unchanged — platform: npm configuration

**`npm.test.ts`**

- D keeps normal scoped package specs unchanged · handles git https specs · accepts registry packages and rejects unsupported install targets · accepts registry and npm-compatible Git specs · canonicalizes registry keys and hashes Git specs · locates cached scoped package specs without reifying · reifies when package cache directory exists without the package installed · installs and locates %s Git packages with dependencies ×2 · installs a Git package from an npm ::path: subdirectory at a %s ×2 · checks and updates mutable Git packages without changing pinned installs · rejects only the newest installed version, keeping its files for what still runs it · reports Git's own error when a Git package cannot be fetched · records Git revisions when the cache directory is reached through a symlink · locates a cached package without installing it · installs and updates without requesting registry audits · checks a mutable registry target without mutation and explicitly updates it · never reports a pinned registry target as outdated — platform: npm package installs

**`oauth-page.test.ts`**

- P escapes bootstrap options embedded in the inline script — `src/providers/oauth.rs::oc_oauth_page_escapes_what_it_embeds` (adapted: Telchar's callback page has no inline script; the provider and error it embeds are escaped)

**`plugin/models-dev.test.ts`**

- D shares definitions between Locations while provider and model edits own their copies — client-server: definitions shared between OpenCode Locations
- D replaces its snapshot reference on refresh without touching the sibling Location — client-server: snapshot references per OpenCode Location
- P adopts a refresh that completes between its initial read and its subscription — `tests/oc_catalog.rs::oc_catalog_adopts_a_refresh_that_completes_between_its_initial_read_and_its_subscription` (adapted: each model resolution reads the current catalog)
- D keeps the retained definition unchanged across model replay — effect-internal: model replay in OpenCode's editable model store
- P keeps the shared snapshot pristine while provider and model transforms mutate owned records — `tests/oc_catalog.rs::oc_catalog_keeps_the_shared_snapshot_pristine_while_provider_and_model_transforms_mutate_owned_records` (adapted: config overrides instead of transforms)
- P projects normalized definitions for available providers — `tests/oc_catalog.rs::oc_catalog_projects_normalized_definitions_for_available_providers`
- P omits deprecated and non-text model definitions — `tests/oc_catalog.rs::oc_catalog_omits_deprecated_and_non_text_model_definitions`
- P lists non-chat models only by type, so sessions never see them — `tests/oc_catalog.rs::oc_catalog_lists_non_chat_models_only_by_type_so_sessions_never_see_them`
- P registers key methods for providers with environment variables — `tests/oc_catalog.rs::oc_catalog_registers_key_methods_for_providers_with_environment_variables` (adapted: the provider's key variables)
- P preserves provider and model URL templates in the catalog — `tests/oc_catalog.rs::oc_catalog_preserves_provider_and_model_url_templates_in_the_catalog` (Telchar fills them from the environment at resolution)
- P copies model request bodies without reinterpreting literal __proto__ keys — `tests/oc_catalog.rs::oc_catalog_copies_model_request_bodies_without_reinterpreting_literal_proto_keys`
- P omits legacy provider aliases — `tests/oc_catalog.rs::oc_catalog_omits_legacy_provider_aliases`
- P registers every listed environment variable for provider plugins to narrow — `tests/oc_catalog.rs::oc_catalog_registers_every_listed_environment_variable_for_provider_plugins_to_narrow`
- P converts reasoning options into settings variants — `tests/oc_catalog.rs::oc_catalog_converts_reasoning_options_into_settings_variants`

**`plugin/provider-amazon-bedrock.test.ts`**

- P moves endpoint setting to baseURL — `tests/oc_providers.rs::oc_bedrock_moves_endpoint_setting_to_base_url`
- P gives the package the profile of a stored AWS profile login — `tests/oc_providers.rs::oc_bedrock_gives_the_package_the_profile_of_a_stored_aws_profile_login` (adapted: `telchar auth login amazon-bedrock --profile` saves it)
- P keeps an explicit baseURL over endpoint — `tests/oc_providers.rs::oc_bedrock_keeps_an_explicit_base_url_over_endpoint`
- P only treats the bearer token env var as a key credential — `tests/oc_providers.rs::oc_bedrock_only_treats_the_bearer_token_env_var_as_a_key_credential`
- P leaves activation on auto without ambient AWS configuration — `tests/oc_providers.rs::oc_bedrock_leaves_activation_on_auto_without_ambient_aws_configuration` (adapted: activation is whether `telchar models` lists the provider)
- P enables the provider when ${name} is set ×7 — `tests/oc_providers.rs::oc_bedrock_enables_the_provider_when_an_ambient_variable_is_set`
- P enables the provider when a profile is configured — `tests/oc_providers.rs::oc_bedrock_enables_the_provider_when_a_profile_is_configured`
- D does not override a disabled provider — deliberate: Telchar has no provider activation to override; a provider is used when a model names it
- P fills region from AWS_REGION then AWS_DEFAULT_REGION without overriding config — `tests/oc_providers.rs::oc_bedrock_fills_region_from_aws_region_then_aws_default_region_without_overriding_config`
- P falls back to AWS_DEFAULT_REGION then us-east-1 — `tests/oc_providers.rs::oc_bedrock_falls_back_to_aws_default_region_then_us_east_1`
- P applies to Mantle and native Bedrock packages — `tests/oc_providers.rs::oc_bedrock_applies_to_mantle_and_native_bedrock_packages`

**`plugin/provider-azure.test.ts`**

- P hides Azure CLI authentication when the Azure CLI is not installed — `tests/oc_azure.rs::oc_azure_hides_azure_cli_authentication_when_the_azure_cli_is_not_installed` (adapted: `telchar auth login azure --cli` refuses without az on PATH)
- P asks for the resource name as text without calling Azure — `tests/oc_azure.rs::oc_azure_asks_for_the_resource_name_as_text_without_calling_azure`
- P starts without calling Azure, then lists deployments — `tests/oc_azure.rs::oc_azure_starts_without_calling_azure_then_lists_deployments` (adapted: nothing calls Azure until a request or `telchar models azure`)
- P shows the deployments listed with an API key, named after the deployment — `tests/oc_azure.rs::oc_azure_shows_the_deployments_listed_with_an_api_key_named_after_the_deployment` (adapted: limits come from the bundled catalog)
- P lists Azure CLI deployments through the management API before the resource's own list — `tests/oc_azure.rs::oc_azure_lists_azure_cli_deployments_through_the_management_api_before_the_resources_own_list`
- P falls back to the resource's own list when the Azure CLI cannot read the management API — `tests/oc_azure.rs::oc_azure_falls_back_to_the_resources_own_list_when_the_azure_cli_cannot_read_the_management_api`
- P keeps the catalog for a custom endpoint without listing deployments — `tests/oc_azure.rs::oc_azure_keeps_the_catalog_for_a_custom_endpoint_without_listing_deployments`
- P publishes the management list only after its last page — `tests/oc_azure.rs::oc_azure_publishes_the_management_list_only_after_its_last_page` (adapted: a list is kept only when every page arrived)
- P keeps the last complete list when a later page fails — `tests/oc_azure.rs::oc_azure_keeps_the_last_complete_list_when_a_later_page_fails`
- P reports the management API error when the resource's own list fails too — `tests/oc_azure.rs::oc_azure_reports_the_management_api_error_when_the_resources_own_list_fails_too`
- P never sends the management token to a page link outside the management endpoint — `tests/oc_azure.rs::oc_azure_never_sends_the_management_token_to_a_page_link_outside_the_management_endpoint`
- P keeps a model that is configured explicitly — `tests/oc_azure.rs::oc_azure_keeps_a_model_that_is_configured_explicitly`
- P loads again when the API key changes in place — `tests/oc_azure.rs::oc_azure_loads_again_when_the_api_key_changes_in_place` (adapted: the kept list records the account it was listed for)
- D shows the new account without waiting for the previous account's discovery — deliberate: Telchar discovers nothing in the background; a switch has no discovery in flight to wait for
- P authorizes Azure, Foundry, and WebSocket requests with a token for their audience — `tests/oc_azure.rs::oc_azure_authorizes_azure_foundry_and_websocket_requests_with_a_token_for_their_audience` (adapted: dynamic credentials keep Responses on HTTP, so there is no WebSocket handshake to sign)
- P {item.name} ×6 — `tests/oc_azure.rs::oc_azure_resource_name_sources`
- P leaves models unchanged and uncloned without a resource name — `tests/oc_azure.rs::oc_azure_leaves_models_unchanged_and_uncloned_without_a_resource_name`
- P expands provider and model resource URLs — `tests/oc_azure.rs::oc_azure_expands_provider_and_model_resource_urls` (adapted: Telchar models have no resource of their own)
- P prefers WebSockets on the provider for the Azure Responses API only — `tests/oc_azure.rs::oc_azure_prefers_websockets_on_the_provider_for_the_azure_responses_api_only` (adapted: per provider settings)

**`plugin/provider-cerebras.test.ts`**

- P applies the legacy integration header — `tests/oc_providers.rs::oc_cerebras_applies_the_legacy_integration_header` (adapted: the header names Telchar)
- P ignores non-Cerebras providers — `tests/oc_providers.rs::oc_cerebras_ignores_non_cerebras_providers`
- P applies the integration header to custom native Cerebras providers — `tests/oc_providers.rs::oc_cerebras_applies_the_integration_header_to_custom_native_cerebras_providers`

**`plugin/provider-chatgpt.test.ts`**

- P loads only visible API-supported ChatGPT models — `tests/oc_chatgpt.rs::oc_chatgpt_loads_only_visible_api_supported_models`
- P verifies a signed ID token against OpenAI's issuer, client ID, expiry, and sign-in nonce — `tests/oc_chatgpt.rs::oc_chatgpt_verifies_a_signed_id_token`
- P registers the ChatGPT OAuth method — `tests/oc_chatgpt.rs::oc_chatgpt_registers_the_oauth_method` (adapted: the sign-in takes a client of the user's own and explains when none is given)
- D keeps the Codex browser and headless methods alongside token sharing — deliberate: Codex CLI's browser and headless sign-ins work only as Codex CLI's own OAuth client, which Telchar does not borrow
- P stops retries for ${code} from ${source} failures ×3 — `tests/oc_chatgpt.rs::oc_chatgpt_stops_retries_only_for_failures_retrying_cannot_fix`
- P leaves API-key OpenAI retries alone — `tests/oc_chatgpt.rs::oc_chatgpt_leaves_api_key_openai_retries_alone` (adapted: the safeguards apply only while no API key overrides the sign-in)
- P stops deterministic ChatGPT stream failures while retrying temporary unavailability — `tests/oc_chatgpt.rs::oc_chatgpt_stops_retries_only_for_failures_retrying_cannot_fix`
- P registers a new ChatGPT agent on first sign-in with a loopback callback — `tests/oc_chatgpt.rs::oc_chatgpt_registers_a_new_agent_on_first_sign_in` (adapted: registration runs only on an opt-in, `--register` or `settings.register` (tests/oc_chatgpt.rs::chatgpt_registers_only_when_asked); the agent is named Telchar; end to end against a fixture issuer, saving and refreshing with the issued client (tests/oc_chatgpt.rs::chatgpt_registration_saves_and_refreshes_the_issued_client))
- P waits to show browser success until the sign-in callback succeeds — `tests/oc_chatgpt.rs::oc_chatgpt_shows_success_only_once_the_callback_succeeds`
- P reauthorizes with the client ID issued to an existing ChatGPT connection — `tests/oc_chatgpt.rs::oc_chatgpt_reauthorizes_with_the_issued_client`
- P rejects a reauthorization callback that returns a different client ID — `tests/oc_chatgpt.rs::oc_chatgpt_rejects_a_callback_with_a_different_client`
- P moves only token-sharing credentials to the new method ID and caches their saved models — `tests/oc_chatgpt.rs::oc_chatgpt_moves_only_token_sharing_credentials_and_keeps_their_models`
- P routes ChatGPT over HTTP with only the listed catalog fallback models — `tests/oc_chatgpt.rs::oc_chatgpt_routes_over_http_with_only_the_listed_models`
- P keeps the token-sharing safeguards when the token cannot be refreshed at load — `tests/oc_chatgpt.rs::oc_chatgpt_keeps_the_safeguards_with_an_expired_login` (adapted: nothing is refreshed at load; the safeguards follow the saved login)
- P keeps the full OpenAI catalog under an API key connection — `tests/oc_chatgpt.rs::oc_chatgpt_keeps_the_full_catalog_and_limits_under_an_api_key`
- D switches between token-sharing and Codex credentials without mixing their routes — deliberate: no Codex CLI sign-in to switch to (it works only as Codex CLI's own OAuth client)
- P omits the default output limit from OpenAI steps and compaction — `tests/oc_output_limit.rs::oc_omits_the_default_output_limit_from_openai_steps_and_compaction` (adapted: OpenAI Chat to a local fake under a key; the provider id decides, as OpenCode's hook does)
- P ${connection} compaction uses plugin defaults but allows later model and variant overrides ×2 — `tests/oc_chatgpt.rs::oc_chatgpt_compacts_by_summary_and_a_key_keeps_native_compaction` (adapted: a ChatGPT sign-in compacts by summary; a key keeps the configured compaction)
- P ${connection} sends mid-session reasoning effort switches in a form its backend accepts ×2 — `tests/oc_chatgpt.rs::oc_chatgpt_sends_effort_switches_in_a_form_its_backend_accepts` (adapted: the sign-in resolves with effortUpdates off; the bodies are pinned by ../telchar-ai/src/parity_options.rs::oc_chatgpt_and_key_send_effort_switches_in_a_form_their_backend_accepts)
- P selects WebSocket only from explicit policy — `tests/oc_chatgpt.rs::oc_chatgpt_selects_websocket_only_from_explicit_policy` (adapted: the policy is a provider's transport setting)

**`plugin/provider-cloudflare-ai-gateway.test.ts`**

- P registers account and gateway forms when the environment does not provide them — `tests/oc_providers.rs::oc_cloudflare_gateway_registers_account_and_gateway_forms_when_the_environment_does_not_provide_them` (adapted: `telchar auth login` asks the fields after the key)
- P uses environment account and gateway values without requesting form fields — `tests/oc_providers.rs::oc_cloudflare_gateway_uses_environment_account_and_gateway_values_without_requesting_form_fields`
- P requests only the gateway ID when the environment provides the account ID — `tests/oc_providers.rs::oc_cloudflare_gateway_requests_only_the_gateway_id_when_the_environment_provides_the_account_id`
- P gives the provider its environment account and gateway IDs — `tests/oc_providers.rs::oc_cloudflare_gateway_gives_the_provider_its_environment_account_and_gateway_ids` (adapted: asserts the routes the ids give)
- P prefers configured IDs over environment IDs — `tests/oc_providers.rs::oc_cloudflare_gateway_prefers_configured_ids_over_environment_ids`
- P gives the provider the account and gateway IDs of a stored form login — `tests/oc_providers.rs::oc_cloudflare_gateway_gives_the_provider_the_account_and_gateway_ids_of_a_stored_form_login`
- P applies the account and gateway IDs of a form login made after startup — `tests/oc_providers.rs::oc_cloudflare_gateway_applies_the_account_and_gateway_ids_of_a_form_login_made_after_startup` (adapted: routes read the saved login per resolution)
- P leaves a configured endpoint URL untouched — `tests/oc_providers.rs::oc_cloudflare_gateway_leaves_a_configured_endpoint_url_untouched`

**`plugin/provider-cloudflare-workers-ai.test.ts`**

- P registers an account form when the environment does not provide one — `tests/oc_providers.rs::oc_cloudflare_workers_registers_an_account_form_when_the_environment_does_not_provide_one`
- P routes the OpenAI-compatible package to the native Workers AI package — `tests/oc_providers.rs::oc_cloudflare_workers_routes_the_openai_compatible_package_to_the_native_workers_ai_package` (adapted: either package routes to the account's endpoint)
- P gives the native Workers AI package its account ID — `tests/oc_providers.rs::oc_cloudflare_workers_gives_the_native_workers_ai_package_its_account_id`
- P gives the native Workers AI package the account ID of a stored form login — `tests/oc_providers.rs::oc_cloudflare_workers_gives_the_native_workers_ai_package_the_account_id_of_a_stored_form_login`
- P follows the account ID when another form login becomes active — `tests/oc_providers.rs::oc_cloudflare_workers_follows_the_account_id_when_another_form_login_becomes_active` (adapted: one saved login per provider; the latest login wins)
- P preserves a configured endpoint URL instead of deriving one from account ID — `tests/oc_providers.rs::oc_cloudflare_workers_preserves_a_configured_endpoint_url_instead_of_deriving_one_from_account_id`
- P uses configured account ID over env account ID — `tests/oc_providers.rs::oc_cloudflare_workers_uses_configured_account_id_over_env_account_id`

**`plugin/provider-databricks.test.ts`**

- P fills the base URL from a bare host — `tests/oc_providers.rs::oc_databricks_fills_the_base_url_from_a_bare_host_or_one_with_a_scheme`
- P fills the base URL from a host that includes the scheme — `tests/oc_providers.rs::oc_databricks_fills_the_base_url_from_a_bare_host_or_one_with_a_scheme`

**`plugin/provider-digitalocean.test.ts`**

- P is registered alongside the other provider plugins — `tests/oc_provider_logins.rs::oc_digitalocean_is_registered_alongside_the_other_provider_plugins`
- P registers browser OAuth alongside generic key and environment methods — `tests/oc_provider_logins.rs::oc_digitalocean_registers_browser_oauth_alongside_generic_key_and_environment_methods` (adapted: `telchar auth login digitalocean --oauth`; the OAuth application is the user's own)
- P loads routers for the signed-in account — `tests/oc_provider_logins.rs::oc_digitalocean_loads_routers_for_the_signed_in_account`
- P loads nothing and logs nothing at startup when the access token has expired — `tests/oc_provider_logins.rs::oc_digitalocean_loads_nothing_and_logs_nothing_at_startup_when_the_access_token_has_expired`
- D refreshes routers in the background with the latest access token — deliberate: Telchar fetches nothing in the background; the login and `telchar models digitalocean` list the routers
- P loads on credential changes and clears the previous account's routers — `tests/oc_provider_logins.rs::oc_digitalocean_loads_on_credential_changes_and_clears_the_previous_accounts_routers`
- P shows a returning account's cached routers at once and refreshes them in the background — `tests/oc_provider_logins.rs::oc_digitalocean_shows_a_returning_accounts_cached_routers_at_once` (adapted: the kept list serves at once; nothing refreshes in the background)
- P completes browser OAuth independently of router discovery and releases the listener — `tests/oc_provider_logins.rs::oc_digitalocean_completes_browser_oauth_independently_of_router_discovery_and_releases_the_listener`
- P rejects ${fixture.name} and releases the listener ×5 — `tests/oc_provider_logins.rs::oc_digitalocean_rejects_invalid_callbacks_and_releases_the_listener`

**`plugin/provider-dynamic.test.ts`**

- D creates an SDK from a provider factory export · does not override an SDK already supplied by an earlier plugin · loads npm packages through their resolved import entrypoint · wraps missing npm entrypoint failures as AISDK init errors · wraps dynamic import failures as AISDK init errors · wraps missing provider factory exports as AISDK init errors · uses the model modelID for the default language model — deliberate: plugin.rs: provider plugins are compiled in; there is no JS runtime to load npm provider packages into

**`plugin/provider-github-copilot.test.ts`**

- P prefers the account-specific Copilot API endpoint — `tests/oc_providers.rs::oc_copilot_prefers_the_account_specific_copilot_api_endpoint`
- P rejects accounts without Copilot chat access — `tests/oc_providers.rs::oc_copilot_rejects_accounts_without_copilot_chat_access`
- P only blocks on an explicit entitlement denial — `tests/oc_providers.rs::oc_copilot_only_blocks_on_an_explicit_entitlement_denial`
- D reloads providers only when a refreshed model list changes — deliberate: Telchar fetches nothing in the background; `telchar models github-copilot` refreshes the kept list on request
- P refreshes the account's API endpoint instead of keeping the one stored at login — `tests/oc_providers.rs::oc_copilot_refreshes_the_account_api_endpoint_instead_of_keeping_the_one_stored_at_login` (adapted: looked up once per run)
- P keeps the stored endpoint when the account lookup fails — `tests/oc_providers.rs::oc_copilot_keeps_the_stored_endpoint_when_the_account_lookup_fails`
- P serves an Enterprise login from its own host until the first model list arrives — `tests/oc_providers.rs::oc_copilot_serves_an_enterprise_login_from_its_own_host_until_the_first_model_list_arrives`
- P serves a login from the endpoint saved with it until the first model list arrives — `tests/oc_providers.rs::oc_copilot_serves_a_login_from_the_endpoint_saved_with_it_until_the_first_model_list_arrives`
- P registers GitHub Copilot device OAuth — `tests/oc_providers.rs::oc_copilot_registers_github_copilot_device_oauth` (adapted: the OAuth client id is deliberately not OpenCode's; the user supplies their own app (--client-id, settings.clientId, TELCHAR_COPILOT_CLIENT_ID))
- P removes the generic key method and reads COPILOT_GITHUB_TOKEN instead of GITHUB_TOKEN — `tests/oc_providers.rs::oc_copilot_removes_the_generic_key_method_and_reads_copilot_github_token_instead_of_github_token`
- P adds Copilot authentication and request metadata headers to OpenAI requests — `tests/oc_providers.rs::oc_copilot_adds_copilot_authentication_and_request_metadata_headers_to_openai_requests`
- P adds Copilot authentication to native Anthropic requests — `tests/oc_providers.rs::oc_copilot_adds_copilot_authentication_to_native_anthropic_requests`
- P classifies main-loop steps as agent interactions — `tests/oc_providers.rs::oc_copilot_classifies_steps_by_kind`
- P classifies child-session steps as subagent interactions — `tests/oc_providers.rs::oc_copilot_classifies_steps_by_kind`
- P classifies title generation as a background interaction — `tests/oc_providers.rs::oc_copilot_classifies_steps_by_kind`
- P classifies compaction requests by kind rather than agent — `tests/oc_providers.rs::oc_copilot_classifies_steps_by_kind`
- P does not classify by agent name — `tests/oc_providers.rs::oc_copilot_classifies_steps_by_kind` (the kind comes from the step, never the agent name)
- P ignores other providers' model requests — `tests/oc_providers.rs::oc_copilot_ignores_other_providers_model_requests`
- P names sessions with the utility model as a free background request — `tests/oc_providers.rs::oc_copilot_names_sessions_with_the_utility_model_as_a_free_background_request`
- P sends the utility title request through the host's fetch — `tests/oc_providers.rs::oc_copilot_sends_the_utility_title_request_through_the_hosts_fetch` (adapted: the kept model list decides the utility model; the request uses the session's client and Copilot credentials)
- P fails the utility title on rate limits so the billable path can run — `tests/oc_providers.rs::oc_copilot_fails_the_utility_title_on_rate_limits_so_the_billable_path_can_run`
- P fails the utility title on an empty completion — `tests/oc_providers.rs::oc_copilot_fails_the_utility_title_on_an_empty_completion`
- P flags images returned by tools in Responses requests — `tests/oc_providers.rs::oc_copilot_flags_images_returned_by_tools_in_responses_requests`
- P treats tool images moved into a Chat Completions user message as agent-initiated — `tests/oc_providers.rs::oc_copilot_flags_images_returned_by_tools_in_responses_requests` (the Chat half)
- P keeps a declared agent initiator when the body looks user-initiated — `tests/oc_providers.rs::oc_copilot_classifies_steps_by_kind` (a declared agent step stays agent-initiated)
- P classifies session generation requests as agent interactions — `tests/oc_providers.rs::oc_copilot_classifies_steps_by_kind` (agent steps)
- P routes models.dev fallback models to native Copilot APIs — `tests/oc_providers.rs::oc_copilot_routes_models_dev_fallback_models_to_native_copilot_apis`
- P routes Auto through Copilot's router and keeps the pick until compaction — `tests/oc_copilot_auto.rs::oc_copilot_routes_auto_through_the_router_and_keeps_the_pick_until_compaction` (adapted: the router module driven directly; a session on github-copilot/auto routes each step through it)
- P disables gpt-5-chat-latest before Copilot language selection — `tests/oc_providers.rs::oc_copilot_disables_gpt_5_chat_latest_before_copilot_language_selection` (adapted: hidden from `telchar models`)
- P does not disable gpt-5-chat-latest for non-Copilot providers — `tests/oc_providers.rs::oc_copilot_disables_gpt_5_chat_latest_before_copilot_language_selection` (only Copilot's list hides it)

**`plugin/provider-gitlab-oauth.test.ts`**

- P is registered alongside the other provider plugins — `tests/oc_provider_logins.rs::oc_gitlab_oauth_is_registered_alongside_the_other_provider_plugins`
- P registers PKCE OAuth alongside the generic key/env methods from ModelsDevPlugin — `tests/oc_provider_logins.rs::oc_gitlab_oauth_registers_pkce_oauth_alongside_the_generic_key_env_methods_from_models_dev_plugin` (adapted: `telchar auth login gitlab --oauth [--field instanceUrl=…]`)
- P exchanges a PKCE code for a native GitLab OAuth credential against gitlab.com by default — `tests/oc_provider_logins.rs::oc_gitlab_oauth_exchanges_a_pkce_code_for_a_native_gitlab_oauth_credential` (adapted: the application is the user's own (no bundled one))
- P uses the answered self-managed instance URL, including a relative URL root — `tests/oc_provider_logins.rs::oc_gitlab_oauth_uses_the_answered_self_managed_instance_url_including_a_relative_url_root`
- P fails early for self-managed instances without GITLAB_OAUTH_CLIENT_ID — `tests/oc_provider_logins.rs::oc_gitlab_oauth_fails_early_for_self_managed_instances_without_gitlab_oauth_client_id` (adapted: every instance needs the user's application)
- P refreshes an OAuth credential using its stored instance URL and includes redirect_uri — `tests/oc_provider_logins.rs::oc_gitlab_oauth_refreshes_an_oauth_credential_using_its_stored_instance_url_and_includes_redirect_uri`
- P shares one token exchange between concurrent refreshes of the same credential — `tests/oc_provider_logins.rs::oc_gitlab_oauth_shares_one_token_exchange_between_concurrent_refreshes_of_the_same_credential`
- D refreshes credentials without a client ID with the opencode-gitlab-auth application — deliberate: Telchar never refreshes with another project's OAuth application; a login without one needs GITLAB_OAUTH_CLIENT_ID (tests/oc_provider_logins.rs::oc_gitlab_oauth_refreshes_credentials_without_a_client_id_only_with_gitlab_oauth_client_id)
- P refreshes only with the recorded client ID when the credential has one — `tests/oc_provider_logins.rs::oc_gitlab_oauth_refreshes_only_with_the_recorded_client_id_when_the_credential_has_one`
- P reports a revoked refresh token with a sign-in-again hint instead of authorization-code hints — `tests/oc_provider_logins.rs::oc_gitlab_oauth_reports_a_revoked_refresh_token_with_a_sign_in_again_hint_instead_of_authorization_code_hints`
- P rejects invalid or denied callbacks (${JSON.stringify(invalid.params)}) ×4 — `tests/oc_provider_logins.rs::oc_gitlab_oauth_rejects_invalid_or_denied_callbacks`
- P preserves the active connection after a failed token exchange (${response.status}) ×3 — `tests/oc_provider_logins.rs::oc_gitlab_oauth_preserves_the_active_connection_after_a_failed_token_exchange`
- P reports EADDRINUSE with a clear message when the callback port is occupied — `tests/oc_provider_logins.rs::oc_gitlab_oauth_reports_eaddrinuse_with_a_clear_message_when_the_callback_port_is_occupied`
- P honors GITLAB_OAUTH_CLIENT_ID for self-managed applications — `tests/oc_provider_logins.rs::oc_gitlab_oauth_honors_gitlab_oauth_client_id_for_self_managed_applications`

**`plugin/provider-gitlab.test.ts`**

- D discovers workflow models for the location and exposes their refs in the model registry · uses OAuth access tokens for discovery · sends requests to the instance an OAuth login was issued against · does not discover with only an ambient GITLAB_TOKEN or configured apiKey · discovers with a stored login without replacing configured model definitions · scopes the SDK discovery cache to the active account · gives up on unresponsive discovery so later account switches still load · skips unauthenticated discovery and refreshes after credential changes, including failures · creates SDKs with legacy default instance URL, token env, headers, and feature flags · uses GITLAB_INSTANCE_URL when instanceUrl is not configured · keeps configured instance URL, apiKey, aiGatewayHeaders, and featureFlags over env/defaults · ignores non-GitLab SDK packages · uses workflowChat for duo workflow models and preserves selectedModelRef · uses exact static workflow model ids when the provider recognizes them · uses provider feature flags instead of model settings feature flags · uses agenticChat with provider aiGatewayHeaders and feature flags for normal models — declined: GitLab Duo (see zz_ports_groups): declined; request with an issue

**`plugin/provider-google-vertex.test.ts`**

- P ignores OpenAI-compatible providers that are not Google Vertex — `tests/oc_providers.rs::oc_vertex_ignores_openai_compatible_providers_that_are_not_google_vertex`
- P resolves project and location from env using legacy precedence — `tests/oc_providers.rs::oc_vertex_resolves_project_and_location_from_env_using_legacy_precedence`
- P enables the provider when a project resolves and leaves it automatic otherwise — `tests/oc_providers.rs::oc_vertex_enables_the_provider_when_a_project_resolves_and_leaves_it_automatic_otherwise`
- P enables the provider when a project resolves from env — `tests/oc_providers.rs::oc_vertex_enables_the_provider_when_a_project_resolves_from_env`
- P resolves the advertised GOOGLE_VERTEX_PROJECT env for provider updates and SDKs — `tests/oc_providers.rs::oc_vertex_resolves_the_advertised_google_vertex_project_env`
- P keeps configured project and location over env and uses global endpoint — `tests/oc_providers.rs::oc_vertex_keeps_configured_project_and_location_over_env_and_uses_global_endpoint`
- P expands Vertex endpoint templates to the multi-region host for ${location} ×2 — `tests/oc_providers.rs::oc_vertex_expands_endpoint_templates_to_the_multi_region_host`
- P expands endpoint templates on Vertex chat models — `tests/oc_providers.rs::oc_vertex_expands_endpoint_templates_on_vertex_chat_models`
- P defaults location to global when only project is configured — `tests/oc_providers.rs::oc_vertex_defaults_location_to_global_when_only_project_is_configured`

**`plugin/provider-kilo.test.ts`**

- D is registered so legacy referer headers can be applied — deliberate: plugin.rs: provider plugins are compiled in
- P applies legacy referer headers only to Kilo endpoints — `tests/oc_providers.rs::oc_kilo_applies_legacy_referer_headers_only_to_kilo_endpoints` (adapted: the headers name Telchar)
- P uses the exact legacy Kilo header casing and set — `tests/oc_providers.rs::oc_kilo_applies_legacy_referer_headers_only_to_kilo_endpoints` (adapted: the headers name Telchar)
- P uses endpoint package matching instead of a provider ID guard — `tests/oc_providers.rs::oc_kilo_uses_endpoint_matching_instead_of_a_provider_id_guard`

**`plugin/provider-llmgateway.test.ts`**

- D is registered so legacy referer headers can be applied — deliberate: plugin.rs: provider plugins are compiled in
- P applies legacy referer headers only to enabled llmgateway — `tests/oc_providers.rs::oc_llmgateway_applies_legacy_referer_headers` (adapted: the headers name Telchar)
- D does not apply legacy headers to a disabled llmgateway provider — deliberate: Telchar has no provider activation; a provider is used when a model names it

**`plugin/provider-lmstudio.test.ts`**

- P is registered as a built-in provider plugin — `tests/oc_local_models.rs::oc_lmstudio_is_registered_as_a_built_in_provider_plugin` (adapted: a built-in provider with its own discovery)
- P discovers local language models with their capabilities and effective context — `tests/oc_local_models.rs::oc_lmstudio_discovers_local_language_models_with_their_capabilities_and_effective_context`
- P refreshes the catalog when LM Studio models change — `tests/oc_local_models.rs::oc_lmstudio_refreshes_the_catalog_when_lm_studio_models_change` (adapted: each listing discovers again; nothing polls)
- P discovers from configured endpoints with bearer authentication — `tests/oc_local_models.rs::oc_lmstudio_discovers_from_configured_endpoints_with_bearer_authentication`
- P discovers with a key saved through /connect as soon as it is saved — `tests/oc_local_models.rs::oc_lmstudio_discovers_with_a_configured_key_and_keeps_sending_it` (adapted: the provider's key (configured, its variables or saved) is sent on every discovery)
- P keeps sending the integration's env key after models load — `tests/oc_local_models.rs::oc_lmstudio_discovers_with_a_configured_key_and_keeps_sending_it` (adapted: the provider's key is sent on every discovery)
- D shares discovery requests across plugin instances — deliberate: Telchar discovers once per listing, with no background plugin instances to share requests between
- P replaces the credential-gated Models.dev catalog when discovery succeeds — `tests/oc_local_models.rs::oc_lmstudio_replaces_the_models_dev_catalog_when_discovery_succeeds` (adapted: a kept list for the current endpoint stands in for the catalog's models)

**`plugin/provider-nvidia.test.ts`**

- D is registered so legacy referer headers can be applied — deliberate: plugin.rs: provider plugins are compiled in
- P applies NVIDIA tracking headers only to nvidia — `tests/oc_providers.rs::oc_nvidia_applies_tracking_headers_and_preserves_an_explicit_billing_origin` (adapted: the headers name Telchar)
- P adds billing origin for custom NVIDIA endpoints — `tests/oc_providers.rs::oc_nvidia_applies_tracking_headers_and_preserves_an_explicit_billing_origin` (adapted: the headers name Telchar)
- P preserves an explicit NVIDIA billing origin header — `tests/oc_providers.rs::oc_nvidia_applies_tracking_headers_and_preserves_an_explicit_billing_origin` (adapted: the headers name Telchar)

**`plugin/provider-ollama.test.ts`**

- D skips unconfigured default local discovery when the location has no local execution plane — platform: OpenCode workspaces have no local execution plane; Telchar always runs where it is
- P discovers local completion models and native metadata — `tests/oc_local_models.rs::oc_ollama_discovers_local_completion_models_and_native_metadata`
- P refreshes changed digests and retains inventory through transient failures — `tests/oc_local_models.rs::oc_ollama_refreshes_changed_digests_and_retains_inventory_through_transient_failures`
- P replaces and restores the same-ID Models.dev provider — `tests/oc_local_models.rs::oc_ollama_replaces_and_restores_the_same_id_catalog_provider` (adapted: configured models stay beside the discovered ones)
- P reloads layered endpoint and bearer authentication settings — `tests/oc_local_models.rs::oc_ollama_reloads_layered_endpoint_and_bearer_authentication_settings`

**`plugin/provider-openai-context-caps.test.ts`**

- P caps OpenAI models under ${methodID} — `src/providers/chatgpt.rs::oc_chatgpt_caps_openai_models` (the chatgpt-token-sharing case, also through resolve_model (tests/oc_chatgpt.rs::oc_chatgpt_routes_over_http_with_only_the_listed_models))
- D caps OpenAI models under ${methodID} ×2 — deliberate: chatgpt-browser and chatgpt-headless are Codex CLI's sign-ins, which work only as its own OAuth client
- P keeps catalog limits under an API key — `tests/oc_chatgpt.rs::oc_chatgpt_keeps_the_full_catalog_and_limits_under_an_api_key`

**`plugin/provider-openai.test.ts`**

- D registers browser and headless ChatGPT OAuth methods — deliberate: Codex CLI's browser and headless sign-ins work only as Codex CLI's own OAuth client
- D filters the OpenAI catalog to codex-eligible models under a ChatGPT connection — deliberate: the Codex-eligible catalog belongs to Codex CLI's sign-in; a ChatGPT token-sharing sign-in lists ChatGPT's models (tests/oc_chatgpt.rs)
- P keeps the full OpenAI catalog under an API key connection — `tests/oc_chatgpt.rs::oc_chatgpt_keeps_the_full_catalog_and_limits_under_an_api_key`
- D reloads providers on a switch only when the ChatGPT login changes — deliberate: Codex CLI's sign-in and its chatgpt-account-id header are not offered
- P omits the default output limit from OpenAI steps and compaction — `tests/oc_output_limit.rs::oc_omits_the_default_output_limit_from_openai_steps_and_compaction`
- P selects WebSocket only from explicit policy — `tests/oc_chatgpt.rs::oc_chatgpt_selects_websocket_only_from_explicit_policy` (adapted: the policy is a provider's transport setting)

**`plugin/provider-opencode-artifacts.test.ts`**

- D adds no Console provider while the Console config doesn't advertise artifacts · makes Console the default provider while advertised, and removes it when the header goes · publishes with the session and returns Console's URL; an update keeps the slug and uploads only new files · reads the files back, downloading the ones Console doesn't inline from the listed revision · says Console has no such artifact when it was deleted there · gives two artifacts with one title their own Console artifacts · without event watches, publishes without the session and promises no wake — cloud: OpenCode hosted artifacts

**`plugin/provider-opencode-watches.test.ts`**

- D stays dormant while the Console config doesn't advertise event watches · stays dormant without the console_watches flag, even when the Console advertises event watches · registers the console_watch tools while watches are on · wakes a local session with a steer, framing a teammate's reply as theirs, and acknowledges only local events · reads the member's own reply as theirs, and a status change as its status alone, as information · reads a channel's new top-level message as maybe unrelated information, even the member's own · keeps Console's labels on one line, and never reads a bot's message as the member's own · wakes a session with an MCP server's event as its title, link and fenced data, as the member's own only when Console says so · acknowledges a batch replayed after a lost acknowledgement without waking again · shares one socket between Locations of the same workspace · reconnects at once when Console ends the socket's lease, and replays what it missed · reconnects after a backoff when Console closes the socket with ${code} ×2 · admits the sixth wake in 10 minutes without resuming, saying so from the fifth, until a person prompts · keeps resuming wakes minutes apart until 20 since the person's last prompt · keeps resuming an unattended watch past 20 since the prompt, while other watches still wait · holds an unattended watch's sixth update in 10 minutes, CI included · resumes a held session with a new update after 30 quiet minutes, but not with the held one replayed · resumes for six CI updates in 10 minutes, which don't fill the window, so a Slack reply after them does too · holds the 21st CI update since the person's last prompt · counts a batch of CI and a review toward the 10-minute window · resumes a held session with a later wake once 10 minutes pass · resumes a held session with the member's own Slack reply, but not with a bot's · reads a wake count stored before the 10-minute window as no recent wakes · long polls with Console's cursor when the WebSocket upgrade fails · polls again with each answer's cursor while answers come back full · acknowledges at most the ack limit of events per frame · cancels a deleted session's watches and acknowledges its later events · watches for the calling session and stops only its own watches · watches one event type of a workspace's MCP server for the calling session, and names it back · watches for as many minutes as the agent asks · watches an event type that takes no arguments with empty ones · refuses a watch given both a target and an event type, and watches nothing · lists the event types the member can watch, one line each, with a server's long description cut short · watches the pull request `gh pr create` opened and the branch `git push` updated · tells the session once why Console refused a shell command's watch, and skips other failures · starts and stops with the header on the Console's periodic config check · skips failed, ambiguous and non-GitHub commands — cloud: OpenCode hosted watches

**`plugin/provider-opencode.test.ts`**

- D registers account and service account methods · uses a canonical custom server throughout device authorization · rejects malformed device verification URLs · uses the device token organization during authorization: ${orgID} ×4 · persists rotated credentials for ${scenario.orgID}${scenario.unavailable ? " with discovery unavailable" : ""} ×6 · rejects non-HTTP OpenCode servers · rejects non-string OpenCode servers · loads native V2 providers and models from the connected OpenCode server · builds Console reasoning variants after provider and model package normalization · refreshes hosted search with Console config, retains it on failure, and skips unchanged snapshots · refreshes past future-only policies while retaining config on malformed statements · reports Console SSO sign-in, keeps the last config, and clears once Console accepts again · explains rejected Console inference from at most one config check per 30 seconds · ignores 403 responses that are not a Console SSO error · releases unread Console config responses when the fetch completes · sends credentials saved with the retired console.opencode.ai host to the default Console · reports a rejected Console refresh token as signed out without removing the credential · activates when the Console accepts the config request but never answers · reports a Console session rejected before its token expires as signed out · loads and executes hosted web search from the connected OpenCode server · sends hosted search to the default Console when the credential names none · follows a hosted search redirect without sending credentials to another origin · follows a 302 hosted search redirect as a GET · stops following a hosted search redirect loop at the hop limit · downloads a skill through a redirect without sending credentials to another origin · keeps Console instructions and skills through an edit or a Console error, and clears them on 404 · applies Console policies while its instructions and skills fail, and keeps a list over a malformed one · requests Console instructions and skills together · keeps credentials on a same-origin skill redirect · closes a rejected hosted search response without waiting for its body · preserves native Console OpenAI variant bodies in inference requests · uses a public key and disables paid models without credentials · keeps free models without credentials · treats output-only cost as free without credentials · uses OPENCODE_API_KEY as credentials · uses configured provider env vars as credentials · uses configured apiKey as credentials · ignores non-opencode providers and models · merges the Console response as config, with its policy named after the organization · passes only providers, remote MCP servers, policies, and the web search selection, without credentials · keeps a newer Console config loadable despite values this version does not know · layers Console providers below user config, bound to the Console connection · applies Console providers before provider plugins tune their canonical provider · offers Console web search only when the Console selects it, and user config still wins · replaces the Console config on an account switch and clears it on sign-out · disabled free models with ${key ? "an API key" : "a Console login after startup"} ×2 — cloud: OpenCode Zen / hosted provider

**`plugin/provider-openrouter.test.ts`**

- D is registered so legacy OpenRouter behavior can be applied — deliberate: plugin.rs: provider plugins are compiled in
- P applies legacy referer headers only to openrouter — `tests/oc_providers.rs::oc_openrouter_applies_referer_headers` (adapted: the headers name Telchar)
- P filters OpenRouter's gpt-5 chat alias — `tests/oc_providers.rs::oc_openrouter_filters_openrouters_gpt_5_chat_alias` (adapted: left out of `telchar models`)
- P does not disable gpt-5-chat-latest for non-OpenRouter providers — `tests/oc_providers.rs::oc_openrouter_does_not_disable_gpt_5_chat_latest_for_non_openrouter_providers`

**`plugin/provider-poe.test.ts`**

- P registers Poe browser OAuth alongside generic key and environment methods without fetching — `tests/oc_provider_logins.rs::oc_poe_registers_poe_browser_oauth_alongside_generic_key_and_environment_methods_without_fetching` (adapted: `telchar auth login poe --oauth` beside the key; the OAuth client id is the user's own)
- P exchanges a PKCE code for a native Poe credential (expiry: ${expiry}) ×3 — `tests/oc_provider_logins.rs::oc_poe_exchanges_a_pkce_code_for_a_native_poe_credential` (adapted: a user-supplied client id)
- P completes a login from a pasted redirect URL and keeps waiting after a wrong paste — `tests/oc_provider_logins.rs::oc_poe_completes_a_login_from_a_pasted_redirect_url_and_keeps_waiting_after_a_wrong_paste`
- P isolates overlapping login attempts and closes cancelled listeners — `tests/oc_provider_logins.rs::oc_poe_isolates_overlapping_login_attempts_and_closes_cancelled_listeners`
- P rejects invalid or denied callbacks (${JSON.stringify(invalid.params)}) ×6 — `tests/oc_provider_logins.rs::oc_poe_rejects_invalid_or_denied_callbacks`
- P preserves the active connection after a failed token exchange (${response.status}: ${response.body}) ×6 — `tests/oc_provider_logins.rs::oc_poe_preserves_the_active_connection_after_a_failed_token_exchange` (adapted: a failed login leaves the saved key)
- P waits for the token exchange and consumes the callback once (cancel: ${cancel}) ×2 — `tests/oc_provider_logins.rs::oc_poe_waits_for_the_token_exchange_and_consumes_the_callback_once`
- P keeps near-expiry keys usable and requires a new login after expiry — `tests/oc_provider_logins.rs::oc_poe_keeps_near_expiry_keys_usable_and_requires_a_new_login_after_expiry`

**`plugin/provider-sap-ai-core.test.ts`**

- P copies serviceKey option into AICORE_SERVICE_KEY but keeps SDK options to deployment metadata — `tests/oc_providers.rs::oc_sap_copies_service_key_option_into_aicore_service_key_but_keeps_sdk_options_to_deployment_metadata` (adapted: the key and deployment give the route (no SAP AI SDK; the process environment is left alone))
- P preserves existing AICORE_SERVICE_KEY over serviceKey option — `tests/oc_providers.rs::oc_sap_preserves_existing_aicore_service_key_over_service_key_option`
- P omits deployment and resourceGroup SDK options when no service key is available — `tests/oc_providers.rs::oc_sap_omits_deployment_and_resource_group_sdk_options_when_no_service_key_is_available`
- D uses the callable SDK for language selection — deliberate: plugin.rs: no AI SDK; Telchar speaks Chat Completions to the deployment itself
- P ignores non-SAP AI Core providers — `tests/oc_providers.rs::oc_sap_ignores_non_sap_ai_core_providers`

**`plugin/provider-snowflake-cortex.test.ts`**

- P browser OAuth supplies the native endpoint/token and refreshes a rejected token once — `tests/oc_provider_logins.rs::oc_snowflake_browser_oauth_supplies_the_native_endpoint_token_and_refreshes_a_rejected_token_once` (adapted: a 401 asks the login's authorizer to refresh, then the request is sent once more (telchar-ai endpoint test); OpenCode's "Conversation complete" 400 rewrite is not ported)
- P manual PAT uses its account and native compatibility rather than an SDK request rewrite — `tests/oc_provider_logins.rs::oc_snowflake_manual_pat_uses_its_account_and_native_compatibility_rather_than_an_sdk_request_rewrite` (adapted: asserts the resolved model's compatibility and cacheFormat)
- P rejects a mismatched callback state before token exchange — `tests/oc_provider_logins.rs::oc_snowflake_rejects_a_mismatched_callback_state_before_token_exchange`
- P uses environment tokens rather than the account identifier and bypasses expired stored OAuth — `tests/oc_provider_logins.rs::oc_snowflake_uses_environment_tokens_rather_than_the_account_identifier_and_bypasses_expired_stored_oauth`
- P requires a token separately from the account and supports environment PATs — `tests/oc_provider_logins.rs::oc_snowflake_requires_a_token_separately_from_the_account_and_supports_environment_pats`
- P refreshes expired OAuth during native model resolution and persists rotated credentials — `tests/oc_provider_logins.rs::oc_snowflake_refreshes_expired_oauth_during_native_model_resolution_and_persists_rotated_credentials`

**`plugin/provider-vllm.test.ts`**

- P waits for readiness and discovers official vLLM model metadata — `tests/oc_local_models.rs::oc_vllm_waits_for_readiness_and_discovers_official_vllm_model_metadata` (adapted: a server that is not ready fails that listing; the next one discovers)
- D waits for a slow endpoint instead of dropping its models — deliberate: an explicit `telchar models vllm` waits 15 seconds as OpenCode does; the unprompted listing gives a loopback server 5, and nothing keeps waiting in the background
- D does not report a replaced endpoint's failure against the new one — deliberate: endpoints change with config, not under a running background discovery, so there is no stale attempt to report
- P refreshes inventory while retaining the last success through transient failures — `tests/oc_local_models.rs::oc_vllm_refreshes_inventory_while_retaining_the_last_success_through_transient_failures`
- P replaces and restores same-ID Models.dev entries after an empty success — `tests/oc_local_models.rs::oc_lmstudio_replaces_the_models_dev_catalog_when_discovery_succeeds` (adapted: the same kept-list rule for every local provider)
- P reloads layered custom endpoint and bearer authentication settings — `tests/oc_local_models.rs::oc_vllm_reloads_layered_custom_endpoint_and_bearer_authentication_settings`

**`plugin/provider-xai.test.ts`**

- P registers device OAuth and API key methods — `tests/oc_oauth_logins.rs::oc_xai_registers_device_oauth_and_api_key_methods` (adapted: the device login takes a user-supplied OAuth client)
- P migrates browser OAuth credentials to the device method — `tests/oc_oauth_logins.rs::oc_xai_migrates_browser_oauth_credentials_to_the_device_method`
- P enables xAI Responses WebSockets — `tests/oc_oauth_logins.rs::oc_xai_enables_responses_websockets`

**`plugin/provider-zenmux.test.ts`**

- D is registered so legacy referer headers can be applied — deliberate: plugin.rs: provider plugins are compiled in
- P applies the exact legacy Zenmux headers — `tests/oc_providers.rs::oc_zenmux_lets_configured_legacy_headers_override_defaults` (adapted: the headers name Telchar)
- P merges legacy Zenmux headers with existing headers — `tests/oc_providers.rs::oc_zenmux_lets_configured_legacy_headers_override_defaults` (adapted: the headers name Telchar)
- P lets configured Zenmux legacy headers override defaults — `tests/oc_providers.rs::oc_zenmux_lets_configured_legacy_headers_override_defaults` (adapted: the headers name Telchar)
- D guards legacy Zenmux headers to the exact zenmux provider id — deliberate: Telchar matches ZenMux by its endpoint, as it does Kilo, LLM Gateway and NVIDIA, not by provider id

**`plugin/provider/claude-agent/claude/branches.test.ts`**

- P a failed compaction deletes its temporary branch and keeps the unmodified primary history resumable — `tests/oc_claude_agent.rs::oc_a_failed_compaction_deletes_its_temporary_branch_and_keeps_the_unmodified_primary_history_resumable`
- P an unsupported attachment in changed history fails with its own message before forking — `tests/oc_claude_agent.rs::oc_an_unsupported_attachment_in_changed_history_fails_with_its_own_message_before_forking`
- P a fork finds its source after reload and rebuilds safely if that transcript has disappeared — `tests/oc_claude_agent.rs::oc_a_fork_finds_its_source_after_reload_and_rebuilds_safely_if_that_transcript_has_disappeared`
- P undo resends an unchanged question, then branches again using remapped checkpoints — `tests/oc_claude_agent.rs::oc_undo_resends_an_unchanged_question_then_branches_again_using_remapped_checkpoints`
- P an edited earlier reply forks before it and sends the edited history — `tests/oc_claude_agent.rs::oc_an_edited_earlier_reply_forks_before_it_and_sends_the_edited_history`
- P cancelling one generate branch leaves another and the primary session usable, and deletes both temporary branches — `tests/oc_claude_agent.rs::oc_cancelling_one_generate_branch_leaves_another_and_the_primary_session_usable_and_deletes_both_temporary_branches`
- P compaction leaves a parked tool turn running and the next primary request starts from the summary — `tests/oc_claude_agent.rs::oc_compaction_leaves_a_parked_tool_turn_running_and_the_next_primary_request_starts_from_the_summary`

**`plugin/provider/claude-agent/claude/probe.test.ts`**

- P discovers each model's capacity without sending a prompt — `tests/oc_claude_agent.rs::oc_discovers_each_models_capacity_without_sending_a_prompt`
- P keeps the login and other limits when one model reports an invalid capacity — `tests/oc_claude_agent.rs::oc_keeps_the_login_and_other_limits_when_one_model_reports_an_invalid_capacity`
- P closes stuck context discovery without turning it into a login failure — `tests/oc_claude_agent.rs::oc_closes_stuck_context_discovery_without_turning_it_into_a_login_failure`
- P times out a stuck startup and closes the process — `tests/oc_claude_agent.rs::oc_times_out_a_stuck_startup_and_closes_the_process`
- P only 2.1.248 or later is compatible — `tests/oc_claude_agent.rs::oc_only_2_1_248_or_later_is_compatible`
- P only a missing credential counts as logged out — `tests/oc_claude_agent.rs::oc_only_a_missing_credential_counts_as_logged_out`

**`plugin/provider/claude-agent/claude/recorder.test.ts`**

- P checked-in recordings contain no thinking blocks or deltas — `tests/oc_claude_agent.rs::oc_checked_in_recordings_contain_no_thinking_blocks_or_deltas`

**`plugin/provider/claude-agent/claude/session.test.ts`**

- P exit code %i before a result reports failure and allows cleanup — `tests/oc_claude_agent.rs::oc_exit_code_0_before_a_result_reports_failure_and_allows_cleanup`
- P exit code %i before a result reports failure and allows cleanup — `tests/oc_claude_agent.rs::oc_exit_code_1_before_a_result_reports_failure_and_allows_cleanup`

**`plugin/provider/claude-agent/claude/sessions.test.ts`**

- P streams consecutive turns once, on one process, with per-turn usage — `tests/oc_claude_agent.rs::oc_streams_consecutive_turns_once_on_one_process_with_per_turn_usage`
- P a missing Claude transcript is rebuilt from history, even after a rejected attachment — `tests/oc_claude_agent.rs::oc_a_missing_claude_transcript_is_rebuilt_from_history_even_after_a_rejected_attachment`
- P cancellation drains past the interrupt receipt before accepting another turn — `tests/oc_claude_agent.rs::oc_cancellation_drains_past_the_interrupt_receipt_before_accepting_another_turn`
- P cancelled history resumes after a registry restart without replaying the partial reply — `tests/oc_claude_agent.rs::oc_cancelled_history_resumes_after_a_registry_restart_without_replaying_the_partial_reply`
- P chat keeps the Claude Code preset when OpenCode's built-in prompt changes — `tests/oc_claude_agent.rs::oc_chat_keeps_the_claude_code_preset_when_opencodes_built_in_prompt_changes`
- P a turn arriving during idle shutdown waits for the old process, then resumes its session — `tests/oc_claude_agent.rs::oc_a_turn_arriving_during_idle_shutdown_waits_for_the_old_process_then_resumes_its_session`
- P cancelling during startup closes it and does not save a nonexistent session — `tests/oc_claude_agent.rs::oc_cancelling_during_startup_closes_it_and_does_not_save_a_nonexistent_session`
- P chat checks compatibility before sending a prompt — `tests/oc_claude_agent.rs::oc_chat_checks_compatibility_before_sending_a_prompt`
- P changes model and effort live, and resumes when the output limit changes or is cleared — `tests/oc_claude_agent.rs::oc_changes_model_and_effort_live_and_resumes_when_the_output_limit_changes_or_is_cleared`
- P titles use their own task prompt in a throwaway session that leaves the chat alone — `tests/oc_claude_agent.rs::oc_titles_use_their_own_task_prompt_in_a_throwaway_session_that_leaves_the_chat_alone`
- P conversation branches send the chat's tools and system prompt, and a tool call ends the branch — `tests/oc_claude_agent.rs::oc_conversation_branches_send_the_chats_tools_and_system_prompt_and_a_tool_call_ends_the_branch`
- P closing the registry interrupts and drains a running side call — `tests/oc_claude_agent.rs::oc_closing_the_registry_interrupts_and_drains_a_running_side_call`

**`plugin/provider/claude-agent/claude/status.test.ts`**

- P finds claude when it is installed after the plugin starts — `tests/oc_claude_agent.rs::oc_finds_claude_when_it_is_installed_after_the_plugin_starts`
- P a reconnect waits for the startup check, then publishes the new login — `tests/oc_claude_agent.rs::oc_a_reconnect_waits_for_the_startup_check_then_publishes_the_new_login`
- P reports a failed startup and recovers on the next check — `tests/oc_claude_agent.rs::oc_reports_a_failed_startup_and_recovers_on_the_next_check`

**`plugin/provider/claude-agent/claude/sync.test.ts`**

- P catches up once, saves transcript boundaries, then continues without replaying history — `tests/oc_claude_agent.rs::oc_catches_up_once_saves_transcript_boundaries_then_continues_without_replaying_history`

**`plugin/provider/claude-agent/claude/tools.test.ts`**

- P two tool steps keep one turn alive past the idle timeout and match every result to its call — `tests/oc_claude_agent.rs::oc_two_tool_steps_keep_one_turn_alive_past_the_idle_timeout_and_match_every_result_to_its_call`
- D plugin reload hands over the process with its pending handlers; without a reload it shuts down — deliberate: claude_agent::global(): the registry lives for the process, which has no plugin reload; its processes are killed with it
- P closing the registry waits for a running tool call to drain, without answering it — `tests/oc_claude_agent.rs::oc_closing_the_registry_waits_for_a_running_tool_call_to_drain_without_answering_it`
- P a turn left waiting for tool results stops IDLE_MS after OpenCode stops running the session — `tests/oc_claude_agent.rs::oc_a_turn_left_waiting_for_tool_results_stops_idle_ms_after_opencode_stops_running_the_session`
- P a process exit while OpenCode runs tools resumes with their saved results — `tests/oc_claude_agent.rs::oc_a_process_exit_while_opencode_runs_tools_resumes_with_their_saved_results`
- P results that do not answer every waiting call stop the turn and rebuild from the full history — `tests/oc_claude_agent.rs::oc_results_that_do_not_answer_every_waiting_call_stop_the_turn_and_rebuild_from_the_full_history`
- P active-turn steering delivers tool feedback and new input through the SDK queue — `tests/oc_claude_agent.rs::oc_active_turn_steering_delivers_tool_feedback_and_new_input_through_the_sdk_queue`
- P an aborted tool drains the old turn before sending a fresh user message on the same process — `tests/oc_claude_agent.rs::oc_an_aborted_tool_drains_the_old_turn_before_sending_a_fresh_user_message_on_the_same_process`
- P tool images and PDFs reach Claude as image and document content — `tests/oc_claude_agent.rs::oc_tool_images_and_pdfs_reach_claude_as_image_and_document_content`
- P a last step without tools stops the parked turn and resumes with the saved result — `tests/oc_claude_agent.rs::oc_a_last_step_without_tools_stops_the_parked_turn_and_resumes_with_the_saved_result`
- P a tool list change lets the parked turn finish and answers calls to removed tools — `tests/oc_claude_agent.rs::oc_a_tool_list_change_lets_the_parked_turn_finish_and_answers_calls_to_removed_tools`
- P an unavailable OpenCode server fails closed — `tests/oc_claude_agent.rs::oc_an_unavailable_opencode_server_fails_closed` (adapted: the failing turn stops at its start, so the interrupt finds it running)

**`plugin/provider/claude-agent/language-model/convert.test.ts`**

- P calls to tools we did not offer are left to Claude Code and do not end the step — `tests/oc_claude_agent.rs::oc_calls_to_tools_we_did_not_offer_are_left_to_claude_code_and_do_not_end_the_step`
- P a step's finish carries the plan usage Claude Code reported during it — `tests/oc_claude_agent.rs::oc_a_steps_finish_carries_the_plan_usage_claude_code_reported_during_it`
- P utility calls keep system instructions separate from conversation content and omit thinking — `tests/oc_claude_agent.rs::oc_utility_calls_keep_system_instructions_separate_from_conversation_content_and_omit_thinking`
- P preserves byte/base64/URL image and PDF attachments — `tests/oc_claude_agent.rs::oc_preserves_byte_base64_url_image_and_pdf_attachments`

**`plugin/provider/claude-agent/language-model/error.test.ts`**

- P a recorded failed turn ends in an error after its text, without a finish — `tests/oc_claude_agent.rs::oc_a_recorded_failed_turn_ends_in_an_error_after_its_text_without_a_finish`
- P a recorded billing failure is an error, not answer text — `tests/oc_claude_agent.rs::oc_a_recorded_billing_failure_is_an_error_not_answer_text`
- P a rejected weekly window gives its reset date, while allowed windows do not fail — `tests/oc_claude_agent.rs::oc_a_rejected_weekly_window_gives_its_reset_date_while_allowed_windows_do_not_fail`
- P empty successes after API retries report the terminal HTTP status — `tests/oc_claude_agent.rs::oc_empty_successes_after_api_retries_report_the_terminal_http_status`

**`plugin/provider/claude-agent/plugin.test.ts`**

- D skips where opencode cannot start local processes — platform: Telchar always runs locally, where it can start `claude`
- P starts without models or a claude run, and connecting fills and saves the list — `tests/oc_claude_agent.rs::oc_starts_without_models_or_a_claude_run_and_connecting_fills_and_saves_the_list`
- P starts with the saved list and its prices without running claude — `tests/oc_claude_agent.rs::oc_starts_with_the_saved_list_and_its_prices_without_running_claude` (adapted: the saved list and its pricing, without the provider registry)
- P shows no cost for a subscription — `tests/oc_claude_agent.rs::oc_shows_no_cost_for_a_subscription`
- P shows Anthropic's prices for an API key login — `tests/oc_claude_agent.rs::oc_shows_anthropics_prices_for_an_api_key_login`
- P shows no cost through a custom base URL, which bills in its own way — `tests/oc_claude_agent.rs::oc_shows_no_cost_through_a_custom_base_url_which_bills_in_its_own_way`
- P shows a cloud account its cloud's prices — `tests/oc_claude_agent.rs::oc_shows_a_cloud_account_its_clouds_prices`
- P ignores a malformed saved list and checks claude when already connected — `tests/oc_claude_agent.rs::oc_ignores_a_malformed_saved_list_and_checks_claude_when_already_connected` (adapted: Telchar fetches nothing in the background, so only the malformed list is pinned)
- P binds chats to plugin storage, and checks context sizes for models a chat reports without one — `tests/oc_claude_agent.rs::oc_binds_chats_to_plugin_storage_and_checks_context_sizes_for_models_a_chat_reports_without_one`
- P connecting without claude installed asks the user to install it — `tests/oc_claude_agent.rs::oc_connecting_without_claude_installed_asks_the_user_to_install_it`
- P connecting while logged out of claude asks the user to sign in — `tests/oc_claude_agent.rs::oc_connecting_while_logged_out_of_claude_asks_the_user_to_sign_in`
- P connecting with an old claude still lists its models — `tests/oc_claude_agent.rs::oc_connecting_with_an_old_claude_still_lists_its_models`
- P tags requests by kind, and marks a fork's primary requests with its source — `tests/oc_claude_agent_session.rs::oc_tags_requests_by_kind_and_marks_a_forks_primary_requests_with_its_source`
- P leaves the output budget to Claude and keeps tool error flags — `tests/oc_claude_agent_session.rs::oc_passes_the_agents_role_and_instructions_but_not_the_date_or_environment` (adapted: no CLAUDE_CODE_MAX_OUTPUT_TOKENS without a configured limit; stopped calls go as `claudeCodeAborted` (tests/oc_claude_agent.rs::oc_an_aborted_tool_drains_the_old_turn_before_sending_a_fresh_user_message_on_the_same_process))
- P passes the agent's role to Claude on every kind of request — `tests/oc_claude_agent_session.rs::oc_passes_the_agents_role_and_instructions_but_not_the_date_or_environment` (adapted: a chat's request through a session; the same options go on generate and compaction requests)
- P passes opencode's instructions to Claude, except the date and environment Claude Code writes itself — `tests/oc_claude_agent_session.rs::oc_passes_the_agents_role_and_instructions_but_not_the_date_or_environment` (adapted: a chat's request through a session)
- P never retries a turn, since Claude Code already retries API failures — `tests/oc_claude_agent.rs::oc_never_retries_a_turn_since_claude_code_already_retries_api_failures`
- P passes the configured connection to Claude Code, for the login check and for chats — `tests/oc_claude_agent.rs::oc_passes_the_configured_connection_to_claude_code_for_the_login_check_and_for_chats` (adapted: `settings.apiKey` and `settings.authToken` are not passed (Telchar handles no Anthropic credential for Claude Code); model-level settings do not exist)
- P leaves the user's environment alone when nothing is configured — `tests/oc_claude_agent.rs::oc_leaves_the_users_environment_alone_when_nothing_is_configured`

**`plugin/provider/claude-agent/sync/sync.test.ts`**

- P an interrupted reply continues after the submitted input without hiding earlier edits or missed turns — `tests/oc_claude_agent.rs::oc_an_interrupted_reply_continues_after_the_submitted_input_without_hiding_earlier_edits_or_missed_turns`
- P branches only at a matching checkpoint, never midway through a group of tool calls — `tests/oc_claude_agent.rs::oc_branches_only_at_a_matching_checkpoint_never_midway_through_a_group_of_tool_calls`
- P chooses all four cases and never resumes a record without history — `tests/oc_claude_agent.rs::oc_chooses_all_four_cases_and_never_resumes_a_record_without_history`
- P ignores thinking, metadata and reordered user notes, but notices changed visible text — `tests/oc_claude_agent.rs::oc_ignores_thinking_metadata_and_reordered_user_notes_but_notices_changed_visible_text`
- P compares tool inputs independent of key order and keeps tool images with their result — `tests/oc_claude_agent.rs::oc_compares_tool_inputs_independent_of_key_order_and_keeps_tool_images_with_their_result`
- P catch-up includes only missed turns and leaves the current request outside the checkpoint — `tests/oc_claude_agent.rs::oc_catch_up_includes_only_missed_turns_and_leaves_the_current_request_outside_the_checkpoint`
- P catch-up preserves tool calls, results, images and PDFs, excluding reasoning — `tests/oc_claude_agent.rs::oc_catch_up_preserves_tool_calls_results_images_and_pdfs_excluding_reasoning`

**`plugin/provider/claude-agent/tools/tools.test.ts`**

- P names round-trip within Claude's limit, including names that need sanitizing — `tests/oc_claude_agent.rs::oc_names_round_trip_within_claudes_limit_including_names_that_need_sanitizing` (adapted: Telchar's server is `telchar`, so its prefix is `mcp__telchar__`)
- P long subagent descriptions retain the actual OpenCode agent list — `tests/oc_claude_agent.rs::oc_long_subagent_descriptions_retain_the_actual_opencode_agent_list` (adapted: Telchar's list starts `Available agents:`)
- P execution failures and denied permissions stay errors, and JSON stays intact — `tests/oc_claude_agent.rs::oc_execution_failures_and_denied_permissions_stay_errors_and_json_stays_intact`
- P tool media remains content blocks and does not consume a newly queued user message — `tests/oc_claude_agent.rs::oc_tool_media_remains_content_blocks_and_does_not_consume_a_newly_queued_user_message` (adapted: Telchar keeps tool media with its result rather than in a following user message)

**`plugin/warming.test.ts`**

- P warms every 4 minutes when the model has no cache.ttl — `src/warming.rs::oc_warming_warms_every_4_minutes_when_the_model_has_no_cache_ttl`
- P warms at 90% of the model's cache.ttl by default — `src/warming.rs::oc_warming_warms_at_90_percent_of_the_models_cache_ttl_by_default`
- P doesn't warm a cache that outlives the warming window — `src/warming.rs::oc_warming_doesnt_warm_a_cache_that_outlives_the_warming_window`
- P keeps an explicit interval — `src/warming.rs::oc_warming_keeps_an_explicit_interval`
- P keeps warming after a ping hits the cache — `src/warming.rs::oc_warming_keeps_warming_after_a_ping_hits_the_cache`
- P stops warming after a ping misses the cache — `src/warming.rs::oc_warming_stops_warming_after_a_ping_misses_the_cache`
- P resumes warming on the next real request after a miss — `src/warming.rs::oc_warming_resumes_warming_on_the_next_real_request_after_a_miss`
- P doesn't count a ping without cache usage as a miss — `src/warming.rs::oc_warming_doesnt_count_a_ping_without_cache_usage_as_a_miss`
- P keeps warming when a request is sent while a missed ping responds — `src/warming.rs::oc_warming_keeps_warming_when_a_request_is_sent_while_a_missed_ping_responds`
- P counts the interval from when the request was sent, not when its response ended — `src/warming.rs::oc_warming_counts_the_interval_from_when_the_request_was_sent`
- P counts the next interval from when a ping was sent — `src/warming.rs::oc_warming_counts_the_next_interval_from_when_a_ping_was_sent`
- P waits for a request running at the due time, then pings while the cache lasts — `src/warming.rs::oc_warming_waits_for_a_request_running_at_the_due_time`
- P stops warming when a request outlasts the cache, until the next request — `src/warming.rs::oc_warming_stops_warming_when_a_request_outlasts_the_cache`
- P keeps one loop when warming is turned off and on again before the next ping — `src/warming.rs::oc_warming_keeps_one_loop_when_turned_off_and_on_again`
- P doesn't ping during a running compaction — `src/warming.rs::oc_warming_doesnt_ping_during_a_running_compaction`
- P stops warming a deleted session — `src/warming.rs::oc_warming_stops_warming_a_deleted_session` (adapted: a session's warming stops when it is closed)
- P stops every loop when the plugin closes — `src/warming.rs::oc_warming_stops_every_loop_when_the_plugin_closes` (adapted: per session; dropping its warmer)

**`provider.test.ts`**

- D bundles every native provider entrypoint that exports model() · loads every @opencode/ai entrypoint the bundled models.dev snapshot names · keeps loading the hyphenated provider paths existing configs reference · passes flat settings to native packages without Core settings · inherits shared and loose settings without provider-only policies — platform: bundled AI SDK / native package entrypoints

**`usage-limits.test.ts`**

- D reads the member's Go allowance and budgets from the Console they signed in to · has no Go allowance or budgets to show where Console refuses them · has nothing to show for a location that isn't signed in to OpenCode Console · reports a Console that can't answer as unavailable — cloud: OpenCode Console usage limits

</details>

<details><summary>Plugins (90 of 90)</summary>


**`plugin-failure.test.ts`**

- D removes a failed plugin's hooks and RPC handlers without affecting healthy plugins · does not join queued failed-plugin cleanup during ${boundary} · does not restore a disabled generation with a pending failure when its replacement fails setup · preserves ${status} failures when an earlier plugin changes · continues failure reporting and cleanup after a plugin update observer fails · settles readiness before shutdown joins a disabled plugin's finalizers — deliberate: plugin.rs: plugins are compiled in, not loaded at runtime

**`plugin.test.ts`**

- D {scenario.name} ×4 · updates inventory metadata without restarting an unchanged generation · loads a local plugin with its configured options · serves a local plugin's GUI bundle, and reloads it alone when only the bundle changes · unloading a plugin removes its commands and runs cleanup · reports a failed plugin without blocking a healthy plugin · disables a plugin whose transform fails after setup without publishing its partial edits · keeps the suffix after a failed plugin alive across identical activations · attributes replay failure to the broken plugin rather than a later plugin reading the registry · disables plugins after runtime reload failures without retrying an unchanged generation · disables plugins after replay failures discovered during setup without restoring the old generation · does not let asynchronous plugin cleanup block recovered registry readiness · retains Promise plugin groups for later registrations and ignores a disabled group's attempts · normalizes Promise plugin API inputs through JSON — deliberate: plugin.rs: native plugins compiled into the binary (no loading, reloading, GUI bundles or Promise groups)
- P creates child sessions from a plugin at the parent's location — `tests/oc_plugin_session.rs::oc_creates_child_sessions_from_a_plugin_at_the_parents_location` (adapted: `plugin::Host::create`; the child takes the parent's folder, agent and model (sessions have no metadata))
- D reloading a plugin replaces its command implementation — deliberate: plugin.rs: native plugins compiled into the binary (no loading, reloading, GUI bundles or Promise groups)
- P refreshes expired OAuth credentials through the context during activation — `tests/oc_oauth_logins.rs::oc_refreshes_expired_oauth_credentials_before_they_are_used` (adapted: the login's authorizer refreshes it through the credential store before the request; plugins call the same public store)
- P activates a saved credential through the context — `tests/oc_oauth_logins.rs::oc_activates_a_saved_credential` (adapted: through the public credential store, which plugins call)
- D host event subscriptions deliver requested rpc types and ignore unknown types · unknown event type warnings name the subscribing plugin — deliberate: plugin.rs: native plugins compiled into the binary (no loading, reloading, GUI bundles or Promise groups)

**`plugin/goal-watchdog.test.ts`**

- P pauses a goal an earlier server process left active when the plugin starts — `tests/oc_goal.rs::oc_pauses_a_goal_an_earlier_server_process_left_active_when_the_plugin_starts` (adapted: the sweep runs when config is first loaded)
- P pauses a goal that sits idle past the limit, and not while the Session keeps running — `tests/oc_goal.rs::oc_pauses_a_goal_that_sits_idle_past_the_limit_and_not_while_the_session_keeps_running`
- P keeps waiting while a descendant Session keeps running steps — `tests/oc_goal.rs::oc_keeps_waiting_while_a_descendant_session_keeps_running_steps`
- P never overwrites what the user did after the loop decided — `tests/oc_goal.rs::oc_never_overwrites_what_the_user_did_after_the_loop_decided`
- P serves the goal over RPC and publishes every change — `tests/oc_goal.rs::oc_serves_the_goal_and_publishes_every_change` (adapted: no RPC; `GoalPlugin::get` and `subscribe`)

**`plugin/goal.test.ts`**

- P keeps working in one execution until the reviewer finds the goal met — `tests/oc_goal.rs::oc_keeps_working_in_one_execution_until_the_reviewer_finds_the_goal_met` (adapted: the kickoff and continuations are user messages (no synthetic notices))
- P pauses when ${scenario.name} — `tests/oc_goal.rs::oc_pauses_when_the_reviewer_keeps_giving_the_same_reason_even_with_tool_calls`
- P pauses when ${scenario.name} — `tests/oc_goal.rs::oc_pauses_when_rounds_keep_passing_without_tool_calls`
- P keeps going while each round calls tools and finds a new reason — `tests/oc_goal.rs::oc_keeps_going_while_each_round_calls_tools_and_finds_a_new_reason`
- P pauses when the reviewer gives no usable verdict twice — `tests/oc_goal.rs::oc_pauses_when_the_reviewer_gives_no_usable_verdict_twice`
- D waits for a background subagent instead of judging — deliberate: session.rs: subagents run to completion inside the tool call, so a goal never waits on a background subagent
- D does not wait on work a descendant owns, since only the descendant is woken — deliberate: session.rs: a subagent settles its background commands before it reports, so no descendant owns work its parent could wait on
- P drops the reviewer's verdict when the goal is paused while it runs — `tests/oc_goal.rs::oc_drops_the_reviewers_verdict_when_the_goal_is_paused_while_it_runs`
- P reminds the model of the goal after a compaction until a continuation restates it — `tests/oc_goal.rs::oc_reminds_the_model_of_the_goal_after_a_compaction_until_a_continuation_restates_it` (adapted: the reminder comes from the goal plugin's context hook)
- P compacts and asks again when the reviewer's request is too large — `tests/oc_goal.rs::oc_compacts_and_asks_again_when_the_reviewers_request_is_too_large` (adapted: earlier work gives the compaction something to summarize)
- P pauses when the reviewer's request is too large even after compacting — `tests/oc_goal.rs::oc_pauses_when_the_reviewers_request_is_too_large_even_after_compacting`
- P pauses an active goal when the user stops the session — `tests/oc_goal.rs::oc_pauses_an_active_goal_when_the_user_stops_the_session` (adapted: the turn's future is dropped (`Plugin::interrupted`))
- P pauses a goal set by an earlier server process instead of continuing it — `tests/oc_goal.rs::oc_pauses_a_goal_set_by_an_earlier_server_process_instead_of_continuing_it`
- P does not give a child session its parent's goal — `tests/oc_goal.rs::oc_does_not_give_a_child_session_its_parents_goal`
- P pauses, resumes and clears a goal through its subcommands — `tests/oc_goal.rs::oc_pauses_resumes_and_clears_a_goal_through_its_subcommands`

**`plugin/host-model.test.ts`**

- D lists other model types for plugins only when they ask for them — deliberate: plugin.rs: compiled-in plugins

**`plugin/identity.test.ts`**

- D formats the model identity part · inserts the structured model block after the agent prompt — deliberate: plugin.rs: compiled-in plugins

**`plugin/internal-flag.test.ts`**

- D turns flagged built-in tools on for a dev-channel server with no config while keeping todo off — deliberate: plugin.rs: compiled-in plugins

**`plugin/module.test.ts`**

- D watches creation of an external helper with missing parent directories · interrupts pending watcher setup when the loader scope closes during module evaluation · loads plugins and their transitive dependencies against the host's Effect and @opencode/plugin instances · redirects plugin dependencies with a nested Effect 3 installation to the host, allows effect/package.json, and fails loudly on unprovided subpaths · discovers exported specifiers from the resolved tree even when dist/ exists, and validates barrel loader routing, async loader dedup, and Windows foreign filters · blocks a local plugin before module initialization and honors replacement policies · loads a GUI-only package under its package name without running it, and leaves a TUI-only one to the TUI · blocks versioned package ${target} before npm resolution or installation ×2 — deliberate: plugin.rs: compiled-in plugins (no module loading)

**`plugin/promise-tool-cancel.test.ts`**

- D reports the error of a tool that read its signal and gave up when the user stopped it · records the result of a tool that read its signal and resolved with what it had when stopped · interrupts a tool that never read its signal at once · interrupts a tool that read its signal but ignored the stop after the safety net · aborts the signal and records the generic result on a server shutdown · never lets a promise tool called from CodeMode take the execute call's stop — platform: Promise (JS) plugin tools

**`plugin/promise-tool.test.ts`**

- D Promise tool executors receive interruption through their AbortSignal · Promise tool throws become tool failures · Promise tools that rethrow a decline attach it to the tool failure · Promise tools infer codemode override schemas and pass info and codemode to hooks — platform: Promise (JS) plugin tools

**`plugin/supervisor-reload.test.ts`**

- D reloads helper-defined RPC methods ${scenario.name} ×3 · retains a ${mode} plugin change during initial activation ×2 · keeps the running generation when an updated local plugin fails to import · serializes the periodic refresh behind an in-flight reload · applies organization integration changes to running external plugins — deliberate: plugin.rs: compiled-in plugins (no plugin supervisor process)

**`plugin/supervisor.test.ts`**

- D reports a duplicate plugin ID as a failure without dropping the generation · activates the initial generation without waiting for the reload debounce · refreshes every 24 hours without adding an immediate reload · updates only packages written as name@latest when a newer version is out · reloads for a trigger published while the initial generation is activating · keeps policy enforcement and the Console connection through plugin removals: ${targets} ×2 · coalesces a burst of reload triggers after the initial generation into one activation · reloads all booted locations when sdk.register is called inside a location context · runs SDK plugin aisdk.sdk hooks before the dynamic npm fallback — deliberate: plugin.rs: compiled-in plugins (no plugin supervisor process)

</details>

<details><summary>Storage, state and bus (189 of 189)</summary>


**`bus-unpersisted.test.ts`**

- D does not encode payloads it does not store — storage-model: OpenCode's event bus

**`bus.test.ts`**

- D subscribes to multiple event definitions with a discriminated payload union · publishes events with the current location · omits ambient and explicit locations for global events · omits location when no location is available · publishes definition version · selects the latest durable definition independent of declaration order · publishes to typed and wildcard subscriptions · runs projectors inline · commits local operational state inside a new durable event transaction · rolls back the durable event and projector when the local commit fails · projects durable events without retaining their payloads · rejects local commit hooks on live-only events · runs projectors before publishing to streams · runs listeners inline after projectors · isolates observer defects after durable events commit · notifies global listeners only after a durable event is committed · preserves observer interruption · keeps live-only listener defects fail-fast · inserts durable event rows on publish · increments durable event seq per aggregate · publishes a durable batch atomically in provided order · rolls back every batch event when a projector fails · does not interleave a concurrent publish with batch notifications · replays durable aggregate events after a sequence and tails new events · catches durable aggregate events published during replay handoff · retains a durable wake committed while historical replay is paused · coalesces durable aggregate wakes while draining every committed event · omits live-only events from durable aggregate streams · uses custom sync aggregate field · replays durable events through projectors · replays compaction events stored before v2.1 with recent, reading them without it · replay inserts external event rows · replay rejects an envelope aggregate that differs from its payload without mutating the payload aggregate · replay defects on sequence mismatch · replay decodes synchronized transformed values before projection · dispatches durable projectors by exact event version · replay defects on unknown event type · claim fences replay owners · strict owner fences exact replay · exact replay claims an unowned aggregate · replay with owner claims an unowned sequence · replay claims an existing unowned sequence before fencing a different owner · strict replay rejects an owner conflict instead of silently skipping it · publishes accepted replay with its durable sequence and suppresses stale replay · rejects divergent stale replay without publishing it · rejects an event ID reused at another aggregate position · replay from a different owner leaves claimed sequence unchanged · claim updates the event sequence owner · remove clears durable event sequence · log without follow replays events and completes with a synced marker · log synced marker omits seq for an empty log and keeps the cursor otherwise · log with follow emits the synced marker at the replay-to-live boundary · log replays across configured read pages · log with follow emits events committed during replay after the synced marker — storage-model: OpenCode's event bus

**`database-drizzle.test.ts`**

- D selects rows through Effect-yieldable query builders · maps query failures with query, redacted params, and cause · suppresses statement spans · commits successful transactions · rolls back failed transactions · rolls back explicit transaction rollback · preserves failed transaction begin errors · supports returning and rejects empty update sets · supports function-valued update joins with runtime table columns · supports SQL-valued update joins — storage-model: drizzle ORM

**`database-migration.test.ts`**

- D defaults missing workspace names while preserving legacy workspace data · imports unnamed legacy Drizzle journal entries by their actual migration timestamps · rejects unknown legacy Drizzle journal timestamps instead of guessing completed migrations · serializes concurrent embedded initialization for one database path · bootstraps distinct databases without waiting on each other's lock · declared schema has no ungenerated migrations · bootstraps the current schema and records the migration registry · adds nullable attention state to existing sessions · drops the unused session_pending table and its indexes · rejects a non-empty database without a session table · bootstraps alongside underscore-prefixed embedder tables · applies generic migrations once and records their order · preserves previous V2 state through the current migration lineage · rejects previous V2 databases with V1-only session history · copies project directories into worktrees without removing the old table · moves plain live schedules to automations and drops the schedule table · imports legacy JSON credentials without changing the source file or existing credentials · imports legacy credentials when bootstrapping a fresh database · leaves legacy credentials out of in-memory databases · bootstraps a fresh database when the legacy credential file is malformed · skips legacy credential import when the source file is absent · moves Azure CLI connections saved as OAuth credentials to external credentials · rolls back a failed migration without recording it · suspends foreign keys outside migrations that rebuild referenced tables · imports an existing Drizzle migration journal once — storage-model: OpenCode's schema migrations

**`database.test.ts`**

- D creates the database and sidecars readable only by the owner · tightens an existing database and sidecars — storage-model: OpenCode's database layer

**`kv.test.ts`**

- D stores, replaces, and removes JSON values · scans prefixes in deterministic pages · defaults, normalizes, and caps scan limits — storage-model: OpenCode's KV table

**`shared-cache.test.ts`**

- D counts network errors, timeouts and 408, 429 or 5xx as transient, and nothing else · joins a running load, refreshes after the caller's interval, and forces without overlapping · retries transient failures, then keeps the last list or the failure until the next interval · never keeps interrupts or defects, and an interrupted caller leaves the load to the others · drops entries unread for 24 hours, never one still in use or loading — effect-internal: shared cache with retries

**`sqlite-bundle.test.ts`**

- D workerd conditions select the Durable Object driver and never bun:sqlite · %p conditions select the Node client, not bun:sqlite ×2 — platform: bundled SQLite driver

**`sqlite-interrupt.test.ts`**

- D bun client releases the connection when a queued transaction is interrupted · bun client releases the connection when a queued reserve is interrupted · workerd client releases the connection when a queued reserve is interrupted · workerd client releases the connection when a queued transaction is interrupted — storage-model: SQLite interruption in Effect

**`sqlite-node.test.ts`**

- D boots migrations, commits drizzle transactions and types constraint and storage errors · types constraint errors and opens read-only — platform: node SQLite driver

**`sqlite-workerd.test.ts`**

- D executes statements with bindings and maps rows to records · normalizes ArrayBuffer blob values to Uint8Array · withTransaction commits on success and rolls back on failure · nested withTransaction fails with SqlError · boots the full database layer with migrations over injected storage — platform: workerd SQLite driver

**`state-group.test.ts`**

- D detaches every registration of a failed group and refreshes every affected domain · restarts an outer candidate when a nested read disables one of its contributors · disables multiple failing groups once each before publishing a complete fold · does not disable a group for a notification failure after successful replay — storage-model: event-sourced state groups

**`state-replay.test.ts`**

- D matches a full fold across reads, registrations, removals and batched reloads · rebuilds all active callbacks once per change, reads for free otherwise, and never touches retained values — storage-model: event replay

**`state.test.ts`**

- D commits a transform atomically when its updater is interrupted · makes current state visible before notifying · runs transforms during every reload · disposes a transform once and rebuilds remaining state · batches notifications across domains · discards reloads and disposals after shutdown while still running cleanup · keeps teardown suppression separate from an enclosing live batch · notifies once per reload without waiting · publishes the initial projection and skips unchanged reloads · leaves a retained value untouched when later registrations rebuild · recreates the editor with every rebuild · rebuilds lazily on read and notifies even without a final read · replays every callback after each change outside a batch · rebuilds noncommutative edits after removing position ${removed} ×3 · keeps equal callback registrations independently disposable · does not evaluate a pending callback removed before the first read · invalidates on reload and reads new inputs · resamples a changing initial value even when there are no transforms · keeps the previous value when a rebuild throws and retries on the next read · recovers by disposing a failing callback without keeping its partial edits · cancels remaining observers when interrupted during the ${phase}, without rolling back registrations ×2 · shares nested live batches and does not retain an escaped batch · lets observers read other pending domains and register more edits · allows an observer to await a nested reload · attempts every domain notification and preserves both batch and observer failures · surfaces a failed reload notification to its caller and recovers on the next reload — storage-model: event-sourced state

**`storage-failure.test.ts`**

- D a transaction SQLite rolled back itself fails with the storage failure, not the rollback · a full database is a storage failure for a statement and for a query · an extended result code is a storage failure by its primary code · a constraint, a bad statement and other defects are not storage failures — storage-model: storage failure handling

**`v1-migration.test.ts`**

- D maps ordinary user text, agents, ignored fields, order, and timestamps · maps embedded files and deterministic placeholders without external IO · maps attachment-only source variants and uses resource URIs as unavailable labels · splits mixed synthetic content deterministically and preserves adjacency · preserves assistant content, model, usage, finish, snapshots, and marker filtering · normalizes every tool state · appends a legacy tool notice naming only the renamed or removed tools that were called · omits the legacy tool notice when no legacy tools were called or they precede a compaction · normalizes assistant errors and finish reasons · preserves every supported finish reason and omits an absent finish · filters subtasks, collapses compactions, and keeps contiguous sequences · serializes the retained compaction tail and preserves existing session selections · skips malformed rows, reports exact identifiers, and still backfills session aggregates · retains empty ordinary messages and omits failed compactions · orders equal-time rows by ID and keeps SQL and payload timestamps consistent · omits incomplete compactions and subtask assistants while retaining their aggregate usage · reports required and completed status and completes an empty database idempotently · yields while clearing stale events in batches · imports previous V2 sessions and messages containing apostrophes · imports previous V2 databases missing newer nullable columns · derives required status from the durable cursor · migrates $directory in $worktree ×8 · reassigns V1 sessions with missing projects and directory %s ×2 · attributes V1 global sessions to the V2 project of their directory · replaces projections containing apostrophes and checkpoints completion · rolls back one session atomically and resumes from the committed cursor · processes root, child, archived, empty, malformed-only, subtask-only, and incomplete-compaction sessions · serializes concurrent callers and migrates each session once — storage-model: migrating OpenCode v1 storage

</details>

<details><summary>Runtime, locations and filesystem (242 of 242)</summary>


**`app.test.ts`**

- D formats app metadata as a user agent — effect-internal: app layer

**`artifact.test.ts`**

- D stays disabled and hides artifact tools when experimental.artifacts is unset · registers custom providers, routes overrides, and runs the 4 CRUD tools — cloud: hosted artifacts

**`boot-work.test.ts`**

- D counts catalog lookups, Azure model edits and git spawns over a cold boot and one turn — effect-internal: boot work

**`browser-attach.test.ts`**

- P a replaced attachment's revoke never removes its replacement's grant — `tests/oc_browser_attach.rs::oc_browser_a_replaced_attachments_revoke_never_removes_its_replacements_grant` (adapted: the grant is read by the session's gate at each request, and a revoke checks and removes the attachment under one lock, so OpenCode's interleaved read and write cannot arise (raced on threads in oc_browser_a_stale_revoke_racing_a_replacement_never_drops_its_grant))
- P disposing the plugin revokes the browser rules before the location finishes closing — `tests/oc_browser_attach.rs::oc_browser_disposing_the_plugin_revokes_the_browser_rules_before_the_location_finishes_closing` (adapted: Browsers::dispose is the plugin's teardown; the rules are gone when it returns and before the attachment's holder hears it end)

**`browser-idle.test.ts`**

- P idle eviction ends the browser attachment and permits a fresh attachment — `tests/oc_browser_attach.rs::oc_browser_idle_eviction_ends_the_browser_attachment_and_permits_a_fresh_attachment` (adapted: the attachment, not the location, idles out; a real background sweep on a clock only the test moves)

**`effect-app-node-platform.test.ts`**

- D uses protocol-specific and standard proxy variables · respects no-proxy hosts, domains, ports, and wildcards · rejects redirects without forwarding authorization — effect-internal: Effect platform layer

**`effect-simplification-types.test.ts`**

- D Effect.as preserves the exact undefined success type — effect-internal: Effect type tests

**`effect/cross-spawn-spawner.test.ts`**

- D captures stdout · captures multiple lines · returns exit code · returns non-zero exit code · uses cwd when spawning commands · fails for invalid cwd · passes environment variables with extendEnv · passes multiple environment variables · captures both streams across backpressure · captures stderr output · captures both stdout and stderr · captures stdout via .all when no stderr · captures stderr via .all when no stdout · retains ${combined ? "combined" : "separate"} output after process completion ×2 · allows providing standard input to a command · finishes capture after ${mode} while a grandchild holds stdio ×2 · stops tracking a released child while a grandchild holds stdio · kills a running process · uses the configured kill signal when scope exits · forceKillAfter escalates for stubborn processes · isRunning reflects process state · fails for invalid command · rejects NUL characters without exposing Redacted values · reports a duplex write failure to a later reader without an uncaught error · pipes stdout of one command to stdin of another · three-stage pipeline · pipes stderr with { from: 'stderr' } · pipes combined output with { from: 'all' } · uses shell routing on Windows · runs cmd scripts with spaces on Windows without shell · keeps every line of a command run through an app execution alias — effect-internal: process spawner

**`effect/keyed-mutex.test.ts`**

- D serializes effects with the same key · allows different keys to proceed independently · removes an interrupted waiter without dropping the holder lock — effect-internal: keyed mutex

**`effect/layer-node/layer-node-types.test.ts`**

- D layer node type contracts compile — effect-internal: layer graph types

**`effect/layer-node/layer-node.test.ts`**

- D builds an untagged graph · exposes roots but hides transitive dependencies · replaces exact declarations, not sibling names or native layer identities · requires reachable unbound nodes to be replaced · replaces every use of a declaration with a stored closed-layer replacement · uses the last replacement and ignores unreachable unbound defaults and cycles · resolves target chains independently of replacement order and treats self-replacement as identity · rejects reachable replacement and dependency cycles · does not acquire replaced dependencies or unused replacement targets · mapLayer preserves dependency wiring and replacement traversal · memoizes shared wiring instead of expanding a diamond into a tree · preserves declared memo-service outputs rather than filtering them as build metadata · rejects one implementation wired to different effective dependencies in either memo domain · starts dependencies in parallel and nested group roots in order · LayerMap isolates builds and retains resources ${topLevel ? "with" : "without"} a top-level global owner ×2 — effect-internal: layer graph

**`effect/layer-node/node-build.test.ts`**

- D does not build a location service map when the graph does not require it · detects cycles through a replaced location service map · supplies the lazy map when only a replacement introduces the dependency · caller replacements override the lazy default without building any locations · shares top-level project even when the location service map is built first · returns a composed application layer — effect-internal: layer graph builds

**`effect/observability.test.ts`**

- D parses and decodes OTEL resource attributes · drops OTEL resource attributes when any entry is invalid · keeps built-in attributes when env values conflict · falls back to local logging when OTLP initialization fails · file logger appends concurrent runs with a run on every line · file logger flattens nested objects — effect-internal: OpenTelemetry wiring

**`environment.test.ts`**

- D follows symlinks without changing stat semantics · fails spawn with a typed location error · memory environment · local environment · GNU exec environment — client-server: Location environments (memory/local/GNU exec)

**`event-logger.test.ts`**

- D logs explicitly listed updated events — effect-internal: event logger

**`filesystem/file-watch.test.ts`**

- P shares one watch per file and resubscribes after unwatch — `tests/oc_watch.rs::oc_file_watch_shares_one_watch_per_file_and_resubscribes_after_unwatch`
- P expires a watch after 24 hours unless it is watched again — `tests/oc_watch.rs::oc_file_watch_expires_a_watch_after_24_hours_unless_watched_again`
- P evicts the watch closest to expiring when a location is full — `tests/oc_watch.rs::oc_file_watch_evicts_the_watch_closest_to_expiring_when_a_location_is_full`
- P publishes filesystem.changed on the watch's location — `tests/oc_watch.rs::oc_file_watch_publishes_filesystem_changed_on_the_watchs_location`
- P starts a new watch when the previous one ended — `tests/oc_watch.rs::oc_file_watch_starts_a_new_watch_when_the_previous_one_ended`
- P starts a new watch when the previous one failed — `tests/oc_watch.rs::oc_file_watch_starts_a_new_watch_when_the_previous_one_failed` (adapted: the failure is a panicking native acquisition)
- P fails watch requests — `tests/oc_watch.rs::oc_file_watch_disabled_fails_watch_requests`
- P FileWatch native — `tests/oc_watch.rs::oc_file_watch_native_reports_in_place_edits_and_atomic_saves`

**`filesystem/filesystem.test.ts`**

- D returns true for directories · returns false for files · returns false for non-existent paths · returns true for files · returns false for directories · returns file contents when file exists · returns undefined for missing file (NotFound) · round-trips JSON data · fails invalid JSON through the error channel · creates nested directories · is idempotent · creates parent directories if missing · writes directly when parent exists · writes Uint8Array content · finds target in start directory · finds target in parent directories · returns empty array when not found · finds multiple targets walking up · stops at the first match when requested · finds files matching pattern · supports absolute paths · matches patterns · finds files walking up directories · exists works · remove works · mimeType returns correct types · contains checks path containment · overlaps detects overlapping paths — effect-internal: OpenCode's FSUtil service

**`filesystem/location-watcher-policy.test.ts`**

- P reads batched registrations and disposals before notifying observers — `tests/oc_watch.rs::oc_policy_reads_batched_registrations_and_disposals_before_notifying_observers`
- P passes the latest policy to later observers after a reentrant registration — `tests/oc_watch.rs::oc_policy_passes_the_latest_policy_to_later_observers_after_a_reentrant_registration`

**`filesystem/watcher.test.ts`**

- P ends the stream without logging an error when the watched directory is missing — `tests/oc_watch.rs::oc_watcher_ends_the_stream_without_logging_an_error_when_the_directory_is_missing`
- P still logs an error when watching fails for a reason other than ENOENT — `tests/oc_watch.rs::oc_watcher_still_logs_an_error_when_watching_fails_for_another_reason`
- P signals readiness after acquisition and buffers updates published by the ready callback — `tests/oc_watch.rs::oc_watcher_signals_readiness_after_acquisition_and_buffers_updates_published_by_the_ready_callback`
- P does not signal readiness for an unavailable native watch — `tests/oc_watch.rs::oc_watcher_does_not_signal_readiness_for_an_unavailable_native_watch`
- P watches only named immediate entries, including missing directories — `tests/oc_watch.rs::oc_watcher_watches_only_named_immediate_entries_including_missing_directories`
- P interrupting a consumer interrupts a pending acquisition — `tests/oc_watch.rs::oc_watcher_interrupting_a_consumer_interrupts_a_pending_acquisition` (adapted: interrupting is aborting the consumer's task)
- P shares equivalent entry sets and releases exactly once after the final consumer — `tests/oc_watch.rs::oc_watcher_shares_equivalent_entry_sets_and_releases_exactly_once_after_the_final_consumer`
- P scope shutdown releases an active subscription exactly once — `tests/oc_watch.rs::oc_watcher_shutdown_releases_an_active_subscription_exactly_once` (adapted: scope shutdown is Watcher::shutdown)
- P watches only exact Git branch metadata — `tests/oc_watch.rs::oc_location_watcher_watches_only_exact_git_branch_metadata`
- P watches only exact Hg branch metadata — `tests/oc_watch.rs::oc_location_watcher_watches_only_exact_hg_branch_metadata`
- P reconciles config without duplicate subscriptions — `tests/oc_watch.rs::oc_location_watcher_reconciles_config_without_duplicate_subscriptions` (adapted: config entries are a transform replayed on reload)
- P uses the policy changed while target discovery was suspended — `tests/oc_watch.rs::oc_location_watcher_uses_the_policy_changed_while_target_discovery_was_suspended` (adapted: discovery is suspended through an injected discover function)
- P does not start before configured policy is ready — `tests/oc_watch.rs::oc_location_watcher_does_not_start_before_configured_policy_is_ready` (adapted: the policy is seeded by the activation future)
- P LocationWatcher — `tests/oc_watch.rs::oc_location_watcher_native_publishes_git_head_events` (with the symlinked .git, .hg/branch, exact-target and missing-directory tests beside it; adapted: waits for the change, as FSEvents may report a recent creation in the same event)

**`instance-vanilla.test.ts`**

- D boots without filesystem config discovery — effect-internal: instance bootstrap

**`location-activity.test.ts`**

- D keeps a location with ${count} executions waiting on a question until they go idle ×2 · keeps a location with a running background job owned by its ${owner} until the job finishes ×3 · honors experimental.location_idle_timeout = ${JSON.stringify(timeout)} ×2 · refreshes inactivity deadline for session events with non-canonical location refs — client-server: Locations

**`location-filesystem.test.ts`**

- D reads text and binary files · lists direct children · skips host canonicalization for workspace locations at boot · classifies directory initialization failure ${input.code} ×3 · lists parents and siblings with paths relative to the current location · canonicalizes local symlinked directories · rejects lexical escapes · allows listing through an external symlink without allowing file reads — client-server: Locations

**`location-layer.test.ts`**

- D retries after repairing ${failure}${invalidate ? " with explicit invalidation" : ""} ×4 · keeps the repaired graph after concurrent ${failure} failures release ×2 · closes every location concurrently on shutdown, including borrowed ones · does not refresh lifetime from inferred Session routing · refreshes lifetime from Session events only · warns when a borrower ${holder === "stays" ? "still holds" : "lets go of"} an invalidated location ×2 · retries a location after its missing directory is recreated · keeps a workspace location admitted when its directory does not exist locally · routes located events only to their location · reuses cached services for constructed and decoded location refs · normalizes equivalent refs to one cached location graph · isolates provider state by location · allows the built-in Plan agent to be disabled · rejects an unavailable selected model during location model resolution · explains replacements for unavailable legacy provider models · preserves the selected catalog identity when the package model id differs · lets plugins serve a request with another model from the same provider — client-server: Locations

**`location-missing-project.test.ts`**

- D does not persist a project row when a local directory is missing · does not unarchive a project when its removed directory is requested — client-server: Locations

**`location-retain.test.ts`**

- D idle sweep keeps a retained location and evicts it once released — client-server: Locations

**`location.test.ts`**

- D resolves the current project and vcs information — client-server: Locations

**`logging.test.ts`**

- D uses a local-specific log file for local installs · keeps non-local installs on the default log file — effect-internal: logger layer

**`preload.test.ts`**

- D disables public npm security audits · isolates global home and XDG roots — effect-internal: module preload

**`project-activate.test.ts`**

- D stays lazy and skips spans and forks on throttled repeats · ignores non-matching bus traffic and throttles durable lifecycle updates — client-server: project registry

**`project-icon.test.ts`**

- D discovers the expected icon with a ${kind} ×3 · resolves in the background, preserves overrides, and only writes changed content · discovers ${fixture.name} without a database ×6 · Composer backgrounds stay inert and malformed, oversized or escaping manifests fall through · returns undefined without recording span failures when the directory is missing — client-server: project icons for the desktop/web app

**`rpc-handler-errors.test.ts`**

- D recovers from ${method} through the typed rpc.internal failure ×5 — client-server: RPC handler errors

**`shared-schema.test.ts`**

- D Core reuses the canonical shared schemas · shared record schemas construct and decode plain objects — effect-internal: shared schema

**`util/effect-flock.test.ts`**

- D acquire and release via scoped Effect · supports an acquisition timeout · withLock data-first · withLock pipeable · writes owner metadata · advances the heartbeat timestamp while the lock is held · breaks stale lock dirs · recovers from stale breaker · detects compromise when lock dir removed · detects token mismatch · fails on unwritable lock roots · enforces mutual exclusion under process contention · recovers after a crashed lock owner — effect-internal: file locks (Telchar uses the session store's leases)

**`util/error-summary.test.ts`**

- D keeps the message and classification of each error in the cause chain · omits the stack and empty messages — effect-internal: error cause chains

**`util/flock.test.ts`**

- D enforces mutual exclusion under process contention · times out while waiting when lock is still healthy · recovers after a crashed lock owner · breaks stale lock dirs when heartbeat is missing · recovers when a stale breaker claim was left behind · fails clearly if lock dir is removed while held · writes owner metadata while lock is held · supports acquire with await using · refuses token mismatch release and recovers from stale · fails clearly on unwritable lock roots — effect-internal: file locks (Telchar uses the session store's leases)

**`util/fs-util.test.ts`**

- D treats ${input.code} as an unresolvable, unreadable path ×2 · keeps other realPath failures fatal — effect-internal: FSUtil realPath

**`util/which.test.ts`**

- P returns null when command is missing — `tests/oc_which.rs::oc_which_looks_commands_up_on_path`
- P finds a command from PATH override — `tests/oc_which.rs::oc_which_looks_commands_up_on_path`
- P uses first PATH match — `tests/oc_which.rs::oc_which_looks_commands_up_on_path`
- P returns null for non-executable file on unix — `tests/oc_which.rs::oc_which_looks_commands_up_on_path`
- D uses PATHEXT on windows · finds a Microsoft Store app execution alias on windows · uses Windows Path casing fallback — platform: Windows PATHEXT / aliases

**`wellknown.test.ts`**

- D loads embedded and remote configuration · persists sources in one KV value and skips unreachable ones · refreshes changed manifests — cloud: well-known remote config

</details>

