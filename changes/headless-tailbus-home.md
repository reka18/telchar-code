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
