# MCP servers

Telchar is a [Model Context Protocol](https://modelcontextprotocol.io)
client. Tools, resources, prompts and events from MCP servers become
available to the agent. The config shape follows OpenCode's.

- [Configuring servers](#configuring-servers)
- [Permissions](#permissions)
- [Code Mode](#code-mode)
- [OAuth](#oauth)
- [Resources](#resources)
- [Prompts](#prompts)
- [Elicitation](#elicitation)
- [Servers a client attaches](#servers-a-client-attaches)
- [Instructions, notifications and events](#instructions-notifications-and-events)

## Configuring servers

```jsonc
{
  "mcp": {
    "servers": {
      "fs": {
        "type": "local",
        "command": ["npx", "-y", "@modelcontextprotocol/server-filesystem", "."],
        "environment": { "LOG_LEVEL": "warn" },
        "cwd": "tools"
      },
      "docs": {
        "type": "remote",
        "url": "http://127.0.0.1:8080/mcp",
        "headers": { "Authorization": "Bearer {env:DOCS_TOKEN}" }
      },
      "slow": { "type": "local", "command": ["./slow-server"], "timeout": { "startup": 60000 } },
      "old": { "type": "local", "command": ["old-server"], "disabled": true }
    },
    "timeout": { "execution": 600000 }
  }
}
```

- **`local`** servers are programs Telchar starts and talks to over stdio.
  Their stderr goes to the data folder's `log/mcp-<name>.log`. Fields:
  `command`, `environment`, `cwd` (relative to the project root, which is
  also the default), `disabled`, `codemode`, `timeout`.
- **`remote`** servers are reached over streamable HTTP. Fields: `url`,
  `headers`, `oauth`, `disabled`, `codemode`, `timeout`.
- **`timeout`**, per server or for all servers under `mcp.timeout`, in
  milliseconds: `startup` (connect and initialize, default 30 s), `catalog`
  (listing tools, resources and prompts, default 30 s) and `execution` (one
  tool call, default 5 minutes).

A single message from a server is limited to 16 MiB, over stdio (one line)
as over HTTP. A local server that sends a longer line is treated as exited:
its pending requests fail with that reason.

A tool call that times out is cancelled on the server
(`notifications/cancelled`). If a local server's process exits, its tools
stop being offered and calls to them say the server exited. Telchar
starts it again once, on the next call or before the model's next step;
if that fails too, the server stays unavailable until the session is
restarted.
A remote server that answers `404` to a request in its session (it
restarted, or expired the session) gets a new session, as the MCP spec
asks: Telchar initializes again, lists its tools, and sends the tool call
or resource read once more. That happens once per call; concurrent calls
share the one new session, and a 404 outside a session is an error like
any other.

`telchar mcp list` connects to each server and shows its status and tools.

MCP servers come only from your own config: the global file, a
[per-repo file](configuration.md#per-repo-config), `$TELCHAR_CONFIG` or
`$TELCHAR_CONFIG_CONTENT`. A repository's `telchar.json` is never read,
so a repository can't add a server or change where one connects.

## Permissions

The model sees each tool as `<server>_<tool>`, and calls go through
permissions under that name with resource `*`:

```jsonc
{
  "permissions": [
    { "action": "github_*", "resource": "*", "effect": "ask" },
    { "action": "github_delete_*", "resource": "*", "effect": "deny" }
  ]
}
```

A tool whose name would be one of Telchar's own (a built-in tool such as
`bus_send`, `list_mcp_resources`, or the `bus_receive` and
`tailbus_receive` checks of taking in a request: a server `bus` with a
tool `receive`, say) isn't offered, so no rule or check meant for
Telchar's own applies to it. The same goes for a plugin's tools.

Names keep only `[A-Za-z0-9_-]`, so two tools can end up with the same name
(server `x` with tool `y_z`, and server `x_y` with tool `z`, are both
`x_y_z`). Then neither gets it: each is named with a suffix from a hash of
its server and tool, such as `x_y_z_1a2b3c4d`, stable across restarts, and
its description says which server and tool it is. A rule denying the
shared name still denies both; one allowing it (or asking) applies to
neither, so use the suffixed names for those (`telchar mcp list` shows
them) or rename a server.

Providers accept tool names of at most 64 characters. A longer name is cut
and given a hash suffix the same way (stable, and distinct from other cut
names), and so is a suffixed name.

A tool denied for `*` is hidden from the model. In Code Mode, every call a
program makes is checked the same way as a direct call.

[Automations](automations.md#permissions-for-unattended-runs) run with every
MCP tool denied, including the resource tools and tools reached through
Code Mode. Allow the ones a run needs under `automation.permissions`, for
example `{"action": "github_create_issue", "resource": "*", "effect": "allow"}`.

## Code Mode

MCP tools are offered through Code Mode by default. Instead
of calling them one at a time, the model writes a short JavaScript program in
a single `execute` call, and gets back the result and any `console.log`
output:

```js
const issues = await tools.github.list_issues({ repo: "acme/api", state: "open" });
return issues.filter(i => i.labels.some(l => l.name === "bug")).map(i => i.title);
```

`console.log`, `info`, `debug`, `warn`, `error`, `dir` and `table` each add
a line (`warn`, `error` and `debug` lines start `[warn]`, `[error]` and
`[debug]`). Values are shown without
running any of the program's code: objects and arrays as compact JSON with
accessors as `[Getter]`, `[Setter]` or `[Getter/Setter]`, an error as
`Name: message`, `Map(1) [["a",1]]` and `Set(1) [1]`, a class instance
with its class name (`Cache {"size":2}`), a class as `[class Cache]`, a
function as `[opaque reference]`, a cycle as `[Circular]` and anything
nested more than 32 levels deep as `...`. `console.table(rows, columns?)`
prints a tab-separated table. A line is cut at 100,000 characters.

A promise the program rejects and never awaits or handles (a tool call it
forgot to `await` that failed, say) does not fail the program, but it is not
dropped either: the result ends with a `Warnings:` list, one
`Unhandled rejection from an un-awaited promise: <reason>` line each. At
most ten are listed (then a count of the rest), each cut
at 500 characters with control characters escaped. A rejection the program
returns is its error instead.

The tools are listed in the system prompt with TypeScript-style signatures.
When a server's tools come, go or change mid-session, the model is told what
changed in a short update at that point in the conversation (new and removed
tools, changed signatures), and the system prompt stays as it was; see
[instructions that change](configuration.md#when-instructions-change).

Programs run in [Boa](https://boajs.dev), a JavaScript engine written in
Rust. They have no filesystem, process, network, environment, timer or
native-module access of their own: the only ways out are the listed tools
and the [`fetch`](#fetch) global, which goes through the same checks as the
`webfetch` tool. Limits:

- at most 50 tool calls and three minutes per program, with bounded loops and
  recursion;
- each program runs in a child `telchar` process that is killed at the
  timeout, with a CPU-time limit, a 512 MiB resident-memory limit, and on
  Linux an address-space limit. It starts with an empty environment, so your
  API keys never reach it, and where the session's shell commands are
  sandboxed it runs under the [sandbox](sandbox.md#code-mode) too, allowed
  to write nowhere and connect nowhere;
- single buffers, typed arrays and repeated strings are capped, so
  `new ArrayBuffer(2**30)` fails with a `RangeError`.

(A program that embeds `telchar-core` without calling
`codemode::child_main_if_requested` runs programs on a thread instead, where
only the loop, recursion and size caps apply.)

While a program runs, its `execute` call reports a row for each tool call
it makes (the server's `tool_progress`): at most one
update per 100 ms, and a failed program's latest rows before its result.

A tool that declares an `outputSchema` is listed with that result type
(`Promise<{ ok: boolean }>`), and a program calling it gets the call's
`structuredContent` as its value, as the server sent it (not checked
against the schema). A failed call, or a result without structured content,
falls back to the text, as for tools without a schema; called directly, the
model reads the text. Schemas that are not JSON objects, or larger than
256 KiB, are left out.

Images in tool results reach the model as images when tools are called
directly. In Code Mode, whose results are JSON for the program, images are
replaced by a note.

Set `"codemode": false` on a server, or at the top level of the config, to
offer its tools as direct calls instead. That suits models that write
JavaScript poorly. An agent whose rules deny `execute` gets every MCP tool
as a direct call too.

Known servers that have a Code Mode of their own get defaults, so one Code
Mode is never nested in the other. A server with
`codemode` set is left exactly as configured:

- [Executor](https://executor.sh) (`https://executor.sh/<workspace>/mcp`,
  or `executor mcp` run locally) is a Code Mode server itself, so its tools
  are offered directly (`codemode: false`).
- PostHog (`mcp.posthog.com`, `mcp-eu.posthog.com`, `mcp.us.posthog.com`,
  `mcp.eu.posthog.com`) wraps its tools in one Code Mode tool unless asked
  for plain ones, so Telchar sends `x-posthog-mcp-mode: tools` and keeps
  its own Code Mode, unless the URL's `?mode=` or a header of yours already
  picks a mode.

### `fetch`

Programs have a `fetch` global for HTTP requests, with the
`webfetch` tool's checks:

```js
const res = await fetch("https://api.example.com/status", { headers: { accept: "application/json" } });
return res.ok ? await res.json() : res.status;
```

- The URL, without its fragment, must be `http(s)://` with no user name or
  password in it, and asks the `webfetch` permission (a rule for
  `webfetch` covers `fetch` too) for the URL as it is requested (see
  [URL rules](permissions.md#actions-and-resources)). "Always" saves the
  URL's origin, not the whole URL.
- Redirects are followed one hop at a time, at most 10; each target must
  be `http(s)` without credentials, and is checked against `webfetch` deny
  rules. A redirect to another origin asks the `webfetch` permission for
  its target, like the first URL, since a 307 or 308 keeps the method and
  body; it drops the `Authorization`, `Cookie`
  and `Proxy-Authorization` headers. A 303, or a 301 or 302 after a POST,
  becomes a GET without a body. A public host may not redirect to
  `localhost` or a loopback, private or link-local address. The time spent
  answering does not count toward the 30 seconds.
- Telchar adds no credentials and keeps no cookies. Its own User-Agent is
  `telchar`.
- A response is read whole, at most 5 MiB, within 30 seconds; `fetch`
  resolves to a `Response` with `status`, `ok`, `headers`, `url`,
  `redirected`, `text()`, `json()`, `bytes()`, `arrayBuffer()` and a
  one-chunk `body` reader. Bodies are strings, bytes, `URLSearchParams` or
  `ArrayBuffer`s.
- Each request counts as one of the program's 50 calls.

### OpenAPI tools

An OpenAPI 3.x spec named in config becomes Code Mode tools, one for each
operation: `tools.<name>.<operationId>(input)`,
where the input holds the path, query and header parameters and the JSON
body's fields, and the result is the decoded response.

```jsonc
"openapi": {
  "billing": {
    "spec": "specs/billing.json",          // a file (relative to the project), a URL, or the document itself
    "base_url": "https://billing.example.com/v2",
    "auth": { "BearerAuth": { "type": "bearer", "token": "{env:BILLING_TOKEN}" } },
    "headers": { "X-Tenant": "acme" },
    "timeout": 60                          // seconds a request may take
  }
}
```

```js
const invoice = await tools.billing.invoices.get({ invoiceId: "inv_42" });
```

- Specs come only from config, never from the model. They must be JSON
  (YAML is not read), at most 20 MiB, and are loaded once per process (a
  failed load is tried again after a minute and reported once). Swagger
  2.0, cookie parameters and authentication, binary bodies and responses,
  SSE and WebSocket operations are left out.
- Each call asks the `openapi` permission for `<METHOD> <url>`, for
  example `GET https://billing.example.com/v2/invoices/inv_42`; "always"
  saves that method on that origin (`GET https://billing.example.com/*`).
  An operation whose URL a rule denies is not listed.
- Credentials (`auth`, keyed by the spec's security scheme names, with
  `type` `bearer`, `basic`, `api_key` or `header`) and `headers` come from
  config, usually as `{env:VAR}`, and need `base_url`: they are sent only to
  its origin. An unset variable leaves the credential out, so the next
  alternative the spec allows is tried. Credentials are applied last, so a
  header parameter cannot replace them.
- Redirects are followed one hop at a time, at most 10, each target
  checked against `openapi` deny rules. A redirect to another origin asks
  the `openapi` permission for its target, and a public host may not
  redirect to a local or private address. Once a redirect leaves the
  origin, credentials and configured headers are dropped for the rest of
  the chain, even if it comes back.
- Responses are capped at 10 MiB. A non-2xx status fails the call with the
  start of the response, with any credential in it replaced by
  `[redacted]`; secrets never appear in debug output or error messages.
- `"enabled": false` leaves an API out. Its tools take no path an MCP tool
  already has.

### Built-in tools in Code Mode: `full_codemode`

`"full_codemode": true` (off by default)
moves the built-in tools as well, per model:

- `glob`, `grep` and `webfetch` are hidden for every model: programs search
  through `shell` and fetch with the [`fetch`](#fetch) global. A model
  offered no `execute` (no Code Mode tools at all) keeps `webfetch`, since
  it has nowhere to call `fetch` from.
- GPT and Claude models (by provider `anthropic`, or a model id or catalog
  family naming `gpt` or `claude`) call `read`, `write`, `edit`, `patch`,
  `shell` and `websearch` from inside `execute`, as `tools.read({...})` and
  so on; they are always listed in the catalog. Each call goes through the
  same permission checks as a direct one.
- Every other model keeps them as direct tools.

Without `execute` (an agent whose rules deny it), nothing moves and nothing
is hidden.

## OAuth

Remote servers that require OAuth show as needing authorization in
`telchar mcp list`. Log in with:

```sh
telchar mcp auth docs      # opens the browser
telchar mcp logout docs    # forget the tokens
```

Without a name, `telchar mcp auth` lists the remote servers that take an
OAuth sign-in (marking those signed in, and those whose tokens expired with
no way to refresh them) and asks for one; without a terminal it needs the
name.

This follows the MCP authorization spec: discovery, dynamic client
registration and PKCE, with the callback on `127.0.0.1:19876` (both
`127.0.0.1` and `localhost` are registered, since some servers send the
browser back to the other spelling, and both loopback addresses are
listened on). If the browser runs on another machine, paste the URL it ends
up on into the terminal: it must be this login's redirect address with this
login's `state`, or it is refused and the login keeps waiting. The
browser's page says whether the login worked only once the code has been
redeemed.

Tokens are saved in the data folder's `mcp-auth.json` (readable only by
you), are only ever sent to the URL they were issued for, and are refreshed
at the token endpoint that issued them: shortly before they expire, and
once when the server refuses one with time left. A server that answers
`403` asking for more scope (`insufficient_scope`) shows as needing
authorization; the next login asks for the scope it named.

Where OAuth requests go: discovery, metadata, client documents, tokens and
registrations are fetched from or sent to `https` URLs only (or plain
`http` to localhost), redirects are not followed, and responses are capped
at 1 MiB. Authorization server metadata must name the issuer it was found
for, and a redirect's `iss` (RFC 9207) must name that issuer; one from a
server that says it sends `iss` must carry it. `offline_access` is asked for
when the server offers it, without forcing a consent prompt. What a server
says in an error is shown without control characters.

To use a pre-registered client, a different callback port, or a fixed
redirect URL:

```jsonc
"docs": { "type": "remote", "url": "https://mcp.example.com/mcp",
          "oauth": { "clientId": "...", "clientSecret": "{env:DOCS_SECRET}", "scope": "read", "port": 19876 } }
```

Other `oauth` settings:

- `redirectUri`: the redirect URL to register and send, for an OAuth app
  registered with a fixed one (`http` or `https`). The login listens on its
  path, and on its port when it is a loopback URL (`port` still wins). With
  one set, a client is always registered (or `clientId` used).
- `authServerMetadataUrl`: an authorization server metadata document to
  use instead of discovery, for a server that publishes no
  protected-resource metadata. It must load; the login uses its endpoints
  and refreshes at its token endpoint.
- `clientMetadataUrl`: a client ID metadata document you host (an `https`
  URL with a path). When the authorization server accepts such documents
  from public clients (`client_id_metadata_document_supported` and the
  `none` auth method), its URL is the client ID instead of registering a
  client. Telchar publishes no document of its own and never uses another
  application's client ID; without this setting it registers a client.

`"oauth": false` turns OAuth off for a server.

## Resources

When a connected server has resources, the model gets two tools:

- `list_mcp_resources` lists the resources and URI templates of one server,
  or all of them. It is checked with the server name as the resource.
- `read_mcp_resource` reads one URI. It is checked as `server:uri`.

```jsonc
{ "action": "read_mcp_resource", "resource": "docs:secret://*", "effect": "deny" }
```

Images, PDFs and videos embedded in a resource or tool result are sent to the
model as media, fitted to the same [limits](tools.md#images-and-pdfs) as
`read` (video only to models that take it).

Other binary content (a resource's `blob`, audio) is not attached. Text
(a `text/*`, JSON, XML or YAML media type, valid UTF-8) is decoded in place,
as `[Resource <uri> (<type>)]` and the text. Anything else is saved to a
file in the session's tool-output folder (owner-only, kept for a week like
other saved output) and the result says where:
`[Binary resource <uri> (<type>, <n> bytes) saved to <path>]`. The file is
named by Telchar (`tool_<id>` and an extension chosen from its media
type); nothing the server sends, such as the URI, goes into the path. This
applies to tool results, in Code Mode too, and to `read_mcp_resource`.

## Prompts

A server's prompts become slash commands named `/<server>:<prompt>`.
Arguments fill the prompt's declared arguments in order. Quote an argument
that contains spaces:

```text
/docs:summarize "getting started" short
```

`telchar commands` lists them with their argument names.

## Elicitation

A server can ask you for input while one of its tools runs
(`elicitation/create`). The request is asked in the
question UI of the session whose call it came from: the UI's question
dialog, a `question` event on the [server's](local-server.md) turn stream
(answered with `POST /sessions/{id}/questions/{qid}`), or ACP's question
requests.

- A form request asks each field: free text, a number, Yes or No, a choice
  or several. A field that depends on another's answer is asked once it
  applies. An empty form is accepted without asking.
- A URL request asks you to open the URL and confirm with Done; Telchar
  shows the URL and never opens it. Only `https` URLs are shown; any other
  is declined without asking. A server that announces the request complete
  (`notifications/elicitation/complete`) settles it without you.
- A server may have 4 requests waiting on you at once and start 10 a
  minute; more are declined without asking.
- Dismissing the question declines it, and so does the server giving up
  (`notifications/cancelled`). Where nobody can answer (`telchar run
  --auto`, automations), the request is declined at once.

## Servers a client attaches

Besides the configured servers, a client embedding Telchar's core can
attach an MCP server it hosts itself over a connection it opened
(`Mcp::attach`, newline-delimited JSON-RPC), scoped to whoever holds the
attachment: dropping it, or the connection closing, detaches it. An attached
server:

- Its tools are offered as `<name>_<tool>` (in Code Mode by default) and
  go through the same permission rules, plugin hooks and output handling as
  a configured server's. Each call carries the session's ID in
  `_meta["telchar/sessionId"]`.
- Attaching again under the same name stacks: the newest connection serves
  the name's tools, and when it closes the one below takes over, listing
  its tools again (and keeping those it had if that fails). A connection
  below the top that closes changes nothing visible.
- An attached connection's tools shadow a configured server's tools of the
  same name, and it never shows in `telchar mcp list` or the MCP dialog.

A configured server can also be added, removed or reconnected while the
session runs (`Mcp::add`, `Mcp::remove`, `Mcp::restart`); the MCP dialog
reconnects a server after its sign-in.

## Instructions, notifications and events

- A server's `instructions` (from its `initialize` reply) join the system
  prompt in an `<mcp_instructions>` block, but only while the session can
  reach at least one of its tools. Instructions that change, appear or go
  away later reach the model as an update.
- `tools/list_changed` and `prompts/list_changed` notifications refresh the
  lists before the next model request. `notifications/message` log lines go
  to the server's log file. Over HTTP, notifications and server requests
  inside a response's SSE stream are handled too.
- Servers that offer **MCP Events** (the draft
  `io.modelcontextprotocol/events` extension) can trigger
  [automations](automations.md#mcp-events): `--event server:event` runs once
  for each event the server pushes. Over Streamable HTTP, an events request
  (`events/stream`, and `events/poll`, `events/subscribe`,
  `events/unsubscribe`) names its event in an `Mcp-Name` header too, so a
  server or proxy can route it without reading the body; a name that is not
  plain printable ASCII is sent as `=?base64?<name in base64>?=`.
- While a connected server offers events, the model gets a
  `list_mcp_events` tool that lists the events one server pushes, shaped
  like the trigger they feed (`{server, event, description, args, data}`,
  `args` and `data` being the JSON Schemas of the trigger's arguments and
  of each event's data). It is checked as `list_mcp_events` with the server
  as the resource, and a rule denying `watch_mcp_event` on the server
  denies it too; where `watch_mcp_event` is denied everywhere (as in
  unattended runs) it is not offered. Descriptions are shown without
  control characters and cut at 1,000 characters.
