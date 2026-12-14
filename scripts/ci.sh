#!/bin/sh
# CI: what must pass before anything merges. GitHub Actions runs it on
# Linux (x86_64, arm64) and macOS for every pull request and push to main
# (.github/workflows/ci.yml). Running it locally is optional.
set -eu
cd "$(dirname "$0")/.."

# Git sets GIT_DIR, GIT_INDEX_FILE and friends for the hooks it runs (if you
# run this from one of your own). A test
# that runs git in a temporary repository would inherit them and act on this
# repository instead (it once rewrote .git/config and a worktree's index), so
# clear every repository-local variable git knows before anything runs.
for v in $(git rev-parse --local-env-vars 2>/dev/null) GIT_DIR GIT_WORK_TREE \
  GIT_INDEX_FILE GIT_COMMON_DIR GIT_OBJECT_DIRECTORY GIT_PREFIX; do
  unset "$v"
done

step() { printf '\n== %s\n' "$*"; }

# Changelog fragments and decision files are well formed (D102).
step "scripts/changelog.py check"
python3 -I -B scripts/changelog_test.py
python3 -I -B scripts/ci_skip_test.py
python3 -I -B scripts/changelog.py check

step "cargo fmt --all --check"
cargo fmt --all --check

step "cargo clippy --all-targets --workspace -- -D warnings"
cargo clippy --all-targets --workspace -- -D warnings

# Remote access is a cargo feature (on by default): the workspace must
# build without it too.
step "cargo clippy --all-targets --workspace --no-default-features -- -D warnings"
cargo clippy --all-targets --workspace --no-default-features -- -D warnings

# Run every test target even after one fails, so one run shows all failures.
step "cargo test --workspace"
# The signing tests (telchar headless sign, D101) fail here instead of
# skipping when gpg is missing, so a runner without it is noticed.
TELCHAR_REQUIRE_GPG=1 cargo test --workspace --no-fail-fast

# Whether this machine can sandbox shell commands, for the log: where it
# can't (no Landlock), the sandbox tests check the refusal instead. This
# is also the build of Telchar as users get it, without dev-dependencies
# and so without the tests' git switch (`test-git-config`, #382): a call
# to that switch outside tests fails to compile here. (Clippy and the
# tests above build with dev-dependencies, which turn it on.)
step "telchar debug sandbox"
cargo run -q -p telchar -- debug sandbox | sed -n '1,2p'

if command -v shellcheck >/dev/null 2>&1; then
  step "shellcheck"
  shellcheck install.sh scripts/*.sh
else
  printf '\n(shellcheck not installed; skipped)\n'
fi

printf '\nCI passed\n'
