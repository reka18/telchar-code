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
