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
