# Contributing to Telchar

Thanks for helping. Issues and pull requests are welcome. Every change is
reviewed by the maintainer before it merges.

## Getting set up

```sh
git clone https://github.com/reka18/telchar-code.git
cd telchar
cargo build
```

## CI

CI runs on GitHub Actions, so you don't need to run anything before
opening a pull request. Every pull request is checked on Linux (x86_64
and arm64) and macOS: formatting, Clippy with warnings as errors, every
test, and shellcheck on the scripts. The results show on the pull
request, and it merges once all three pass. If one fails, its log says
what to fix; push again and CI reruns.

To check something before you push, `scripts/ci.sh` runs the same steps
on your machine, but that's up to you.

## Pull requests

- Keep one change per pull request, with a description of what it changes
  and why.
- Follow the code around you: module and function doc comments that say
  what a thing is for, plain error messages that say what to do next, and
  no secrets in output or logs.
- Add tests with the change: the regression it fixes, and the failure,
  edge and security cases around it. Tests sit next to the code
  (`#[cfg(test)]` modules or a `*_tests.rs` file) and end to end in
  `crates/telchar/tests/e2e/`, which runs the real binary against a
  scripted model server, so no test needs a real account or network.
- Tests never touch your real config, data, state, cache or keychain.
  `.cargo/config.toml` points the XDG folders of everything cargo runs
  here (tests, and `cargo run` too) at `target/test-xdg/`; a test that
  needs its own folders sets them itself. A check that would ask the
  system (the keychain's lock state, say) takes an override the tests
  set.
- Tests pass the same with your git config as on CI, which has none:
  build a test's repositories with `telchar_core::git::fixture()`, never
  a bare `Command::new("git")`. It leaves out your global and system git
  config (commit signing, hooks, a default branch) and your global ignore
  and attributes files (`~/.config/git/ignore` and `attributes`), and
  commits as a fixed test identity. Building one also switches Telchar's
  own git in that test process (worktrees, `/review`, project ids,
  anything from `telchar_core::git::command`) to the same config, for the
  rest of the process, and git run by every program Telchar starts there
  too (shell commands, worktree start commands, command templates, MCP
  and language servers, formatters), while Telchar for a real user keeps
  reading yours. The switch only exists in tests: the
  `test-git-config` feature, which only dev-dependencies turn on, so a
  call to it in Telchar itself doesn't compile (CI's `cargo run` step
  builds without it).
  - Only `telchar-core`'s own unit tests start in the tests' config.
    Every other test process starts in yours and switches at its first
    `fixture()`, so a test that runs Telchar's git without building a
    fixture first (say, a session in a folder that isn't a repository)
    calls `telchar_core::git::use_test_config()` before it, or its result
    could depend on which test ran first.
  - In the tests' config, a stand-in `GIT_CONFIG_GLOBAL` set on the whole
    process is ignored: pass one to Telchar's git with
    `telchar_core::git::command_env`.
  - A test about the user's own config (its credential helpers) calls
    `telchar_core::git::keep_users_config()` before anything else and
    points `GIT_CONFIG_GLOBAL` at a stand-in. That locks the whole process
    to the user's config for good, so it goes in a test binary of its
    own, with one test.

  `.cargo/config.toml` also empties `GIT_CONFIG_COUNT`
  and `GIT_CONFIG_PARAMETERS` for everything cargo runs, so settings your
  shell passes down that way never reach a test, and you don't need to
  turn signing off to run the tests. That holds for `cargo run` too: the
  shell commands that Telchar runs lose those settings (a `git commit`
  the model makes through the shell tool, say), so if your signing comes
  only from `GIT_CONFIG_COUNT`, commits made that way are unsigned.
- Update the docs in `docs/`, and for anything a user notices add a
  changelog entry as a file of its own in [`changes/`](changes/README.md),
  not in `CHANGELOG.md` ([D102](docs/decisions/d102.md)).
- If the change carries a decision (a choice someone might later ask "why
  is it like this?" about), record it as a file of its own in
  [`docs/decisions/`](docs/decisions/README.md) under the next free id
  (D102 on; D1 to D101 are in [`DECISIONLOG.md`](DECISIONLOG.md)): the
  decision, the date and the reason, with links to its design doc or pull
  request. End the changelog entry with a link to it, such as
  `([D102](docs/decisions/d102.md))`. A decision that replaces an older
  one says so in both.
- `scripts/changelog.py check` checks both, as CI does.
- CI runs on every pull request commit, except one that only merges the
  base branch cleanly into a branch whose previous commit already passed
  ([D103](docs/decisions/d103.md)): bring a branch up to date with
  `git merge main` and, when git needs no help, CI passes at once. A merge
  where you resolved a conflict runs CI in full, as does every push to
  main.

## Providers

Only Anthropic, Claude Code (`claude-agent`), Fireworks and oMLX have been
tested with Telchar. Every other provider is tagged `untested` in
`/provider`, `/login` and `telchar auth list`.

**If an untested provider works for you,** please open a
[Provider verified](https://github.com/reka18/telchar-code/issues/new?template=provider-verified.md)
issue saying what you tried. Once it's confirmed, the provider moves to
`VERIFIED` in `crates/telchar-core/src/providers/verified.rs` and the
tag goes away.

**If it doesn't work,** a pull request that fixes it is welcome. Where
things live:

| What | Where |
|---|---|
| Built-in providers: id, name, protocol, base URL, key variables | `BUILTIN` in `crates/telchar-core/src/config.rs` |
| Protocols (Anthropic Messages, OpenAI Chat and Responses, Gemini, Bedrock) | `crates/telchar-ai/src/` |
| Provider-specific sign-in and requests (Azure, Bedrock, Vertex, Copilot, …) | `crates/telchar-core/src/providers/<provider>.rs` |
| Model lists read from a provider's API | `crates/telchar-core/src/providers/hosted.rs` (tests in `hosted_tests.rs`) |
| The `/login` entries and key pages | `crates/telchar-core/src/providers/signin.rs` |
| Provider docs | the providers section of `docs/configuration.md` |

A fix should come with tests that replay the provider's real responses
(saved from the provider's API, with keys and account details removed) so
it keeps working without an account. A pull request that makes a provider
work can also move it to `VERIFIED`, when it says how it was tested
against the real service.

## Security issues

Please don't open a public issue for a security problem. Use GitHub's
[private vulnerability reporting](https://github.com/reka18/telchar-code/security/advisories/new)
instead.

## License

Telchar is MIT licensed. By contributing, you agree that your
contributions are licensed under the same terms.
