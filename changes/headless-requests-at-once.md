- **A headless agent runs several requests at once.** An agent with
  repositories runs up to `parallel` requests at once (set in the wizard,
  default 4, at most 16), each in its own worktree and session, with its
  asks going to its own sender. Requests over the limit wait their turn
  in the order they came, and each sender gets a progress note saying
  it's queued and where in line; none is refused. Two requests to one
  repository run in different sessions, and two naming the same `task`
  share its worktree. A cancel takes a waiting request out of the line,
  or stops only the running one. Stopping the agent answers every
  running and waiting request. Its peer entry in `bus_peers`, `/bus` and
  `telchar bus peers` (`--json`: `running`, `queued`), and its row on
  the `telchar headless` dashboard, show `2 running` and `1 queued`,
  without the limit, as Claude Code's agent view counts sessions
  ([D110](docs/decisions/d110.md)).
