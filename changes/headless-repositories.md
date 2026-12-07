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
  listed repository's name or path for an agent with several.
  How a request names a repository comes in the next stage
  ([D110](docs/decisions/d110.md)).
