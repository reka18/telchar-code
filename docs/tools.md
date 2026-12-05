# Tools

These are the tools the model can call. Each is checked against
[permissions](permissions.md) before it runs. An agent sees only the tools
its rules don't deny outright (`telchar debug agents` lists them).

| Tool | What it does | Offered when |
|---|---|---|
| `read` | Read a file (numbered lines, paged), an image or PDF (sent to the model as media), or list a directory. | always |
| `write` | Create or overwrite a file. | the model is not one that edits with `patch` |
| `edit` | Exact find-and-replace. It tolerates typographic quotes, dashes and trailing whitespace in the search text, and keeps the file's CRLF or LF line endings. | the model is not one that edits with `patch` |
| `patch` | Add, update, move and delete files with one patch. See [below](#patch). | GPT-5 and later models, instead of `write` and `edit` |
| `glob` | Find files by glob pattern, respecting `.gitignore`. | always |
| `grep` | Search file contents with ripgrep's regex engine. | always |
| `shell` | Run a command. See [below](#shell). | always |
| `webfetch` | Fetch a URL as Markdown, text or HTML. | always |
| `websearch` | Search the web with no key or account: your SearXNG if set, then Exa, Parallel, DuckDuckGo and Wikipedia in turn. | the model has no search of its own from its provider, and web search isn't off ([config](configuration.md#web-search), `/web-search`) |
| `todowrite` | Keep a visible todo list for multi-step work. | always |
| `subagent` | Delegate a task to a subagent in a child session. | the agent has subagents to call ([agents](agents-and-subagents.md#subagents)) |
| `skill` | Load a skill's instructions. | skills exist ([skills](skills-and-commands.md#skills)) |
| `question` | Ask you multiple-choice or free-form questions. | someone can answer (not with `--auto` or without a terminal) |
| `lsp` | Definitions, references, hover, symbols, implementations and call hierarchy. | `lsp` is on ([language servers](language-servers-and-formatters.md#the-lsp-tool)) |
| `artifact` | Make a document, code, a diagram, a table or a page the user can open, save and see on the phone, kept in the session's bucket. See [below](#artifact). | the session is stored and `artifact` is not denied |
| `automation` | Schedule, list, pause, resume or remove automations. | the session is stored and `automation` is not denied ([automations](automations.md)) |
| `execute` | Run a Code Mode program over MCP tools. | MCP tools are in Code Mode ([MCP](mcp.md#code-mode)) |
| `<server>_<tool>` | An MCP tool, as a direct call. | `codemode` is off for that server |
| `list_mcp_resources`, `read_mcp_resource` | Browse and read MCP resources. | a connected server has resources ([MCP](mcp.md#resources)) |
| `list_mcp_events` | List the events an MCP server pushes, to use as an automation's trigger. | a connected server offers events and `watch_mcp_event` is not denied everywhere ([MCP](mcp.md#instructions-notifications-and-events)) |
| `telchar` | Manage Telchar itself: search the available chat, image and video models (`models`), and list, create or remove the project's git worktrees. See [below](#telchar). | the `telchar` plugin is on (the default) |
| `experimental_image_generate` | Make or edit an image with an image model, in the background. See [below](#generating-images-and-videos). | an image model is reachable and `experimental.image_generate` is not `false` |
| `experimental_video_generate` | Make a video with a video model, in the background. See [below](#generating-images-and-videos). | a video model is reachable, the session is stored, and `experimental.video_generate` is `true` or `{"model": …}` (off by default) |

[Plugins](plugins.md) can add tools of their own.

There is no terminal tool: the model runs commands with
`shell`, and the server's [terminals](local-server.md#terminals) are for the
people using a client, not the model.

Providers can also run tools of their own, such as web search or code
execution, when a model's `hostedTools` option turns them on
([config](configuration.md#hosted-tools)). Their calls show as tool rows but
never run locally.

Before a call runs, its input is repaired against the tool's input schema
where the schema leaves no doubt: an object or array sent
as a JSON string is parsed, `"20"` becomes `20` for a number and `"false"`
`false` for a boolean, a lone value becomes a one-item array, an optional
field sent as `null` is dropped, and extras are dropped from an object that
allows none. MCP tools called from Code Mode are repaired the same way. A
call to `bash` when no tool has that name runs as `shell`, and its result
tells the model to call `shell` next time.

Then the input is checked against that schema: input
that still does not fit (a wrong type, a missing required field, a value out
of range or not among the allowed ones) never reaches the tool. The call
fails with what is wrong, up to five issues, and the arguments as given, so
the model can call again:

```text
Invalid arguments for tool "write":
- content: Expected string

Arguments provided:
{
  "content": 5,
  "path": "out.txt"
}

Update the arguments and call the tool again.
```

This covers built-in, MCP and plugin tools, and the calls a Code Mode
program makes (the program gets the error). Fields an object that allows no
extras does not name are dropped. The check covers the parts of JSON Schema
tool schemas use (`type`, `enum`, `const`, bounds, lengths, `pattern`,
`items`, `properties`, `required`, `additionalProperties`, `allOf`/`anyOf`/
`oneOf` and local `$ref`s) and ignores the rest (`format`, `not`, ...); a
schema with a `$ref` it cannot resolve checks nothing. Each schema is
compiled once.

### Freeform tools

`execute` and `patch` can take their one input as raw text
instead of JSON arguments: `execute` its program as plain text, `patch` its
patch constrained by the patch format's Lark grammar. This is offered only to
models that list the format among their capabilities (`text`, `regex` or
`lark`, from the models.dev catalog or `capabilities.freeform` in the model's
config; see [configuration](configuration.md)), and only on OpenAI Responses
and Chat Completions, which send such a tool as a custom tool. Every other
model and protocol gets the normal JSON tool. Either way the call runs with
the same input object (`{"code": ...}`, `{"patchText": ...}`) and the same
permission checks. Inside Code Mode, a freeform tool can be called with its
string directly: `tools.patch("*** Begin Patch\n...")`.

Each agent has a step limit, 200 by default (`agents.<id>.steps`). On the
last step, the model has to answer in text.

## Shell

- Commands run with `<shell> -c`, where the shell is `shell` from config,
  else `$SHELL`, else the platform default (`/bin/zsh` on macOS, Bash
  elsewhere). Fish and Nushell, and a shell that cannot be found, fall back
  to that default. `$TELCHAR_SESSION_ID` is set.
- Commands run without a terminal: each starts a session of its own, with no
  controlling terminal and stdin closed, so a
  prompt that opens `/dev/tty` (git or ssh asking for a password, `sudo`,
  gpg's pinentry, `read < /dev/tty`) fails at once instead of stopping the
  command or drawing over the UI. `!command` at the prompt runs the same
  way: its output goes to the session, not the terminal. Run a program
  that needs a terminal in your own terminal, or in a terminal of
  [`telchar serve`](local-server.md), which has one of its own.
- Unless the command's environment already sets them (even to an empty
  value), Telchar also sets `GIT_TERMINAL_PROMPT=0`,
  `SSH_ASKPASS_REQUIRE=never`, `GCM_INTERACTIVE=never` and
  `DEBIAN_FRONTEND=noninteractive`, so git, ssh, Git Credential Manager and
  Debian's package tools give up instead of asking. Set one in your shell
  or the [session environment](local-server.md#session-environment) to
  keep your own value. `GIT_ASKPASS` is left as it is: set empty, it would
  also override a `core.askPass` in your git config.
- No editor can open for a command, so when its environment names none
  (`GIT_EDITOR`, `VISUAL` or `EDITOR`, even empty), Telchar sets
  `GIT_EDITOR=true` and, unless you set it, `GIT_SEQUENCE_EDITOR=true`:
  `git commit --amend` keeps its message, `git rebase --continue` goes on,
  and `git rebase -i` runs its list as written, instead of failing with
  "Terminal is dumb, but EDITOR unset". It overrides a `core.editor` in your
  git config, which couldn't open either; a graphical editor that waits
  (`code --wait`) works if you set `GIT_EDITOR` or `EDITOR` to it.
  ([D98](../DECISIONLOG.md#d98))
- Each command in a shell line is checked separately, including wrapped
  commands and redirect targets. See [shell commands](permissions.md#shell-commands).
- The default timeout is two minutes. A command that outlives its timeout,
  or one started with `background: true`, keeps running in the background
  with its output streaming to a file, and the agent is told when it
  finishes.
- Large output is shown from its end, and the full output is saved to a file
  the model can read ([tool output](configuration.md#tool-output)).
- While a command runs, front ends see its shell ID and its output as it
  comes (the server's `tool_progress` and `tool_output`
  [events](local-server.md#turn-events)).
- You can move the commands a turn is waiting on to the background
  (**Ctrl+X b** in the [UI](interactive-ui.md#keys), or the server's
  [`background`](local-server.md#stopping-and-backgrounding-commands)
  route): each call returns at once, the model is told you moved the work,
  and the command is reported when it finishes. The server can also cancel
  one command. A background command's timeout stops it; a foreground
  command's moves it to the background instead.
- A session can have its own environment for its commands
  ([server](local-server.md#session-environment)); otherwise they inherit
  Telchar's.

## Files and paths

Relative paths resolve against the working directory. Paths outside the
project need `external_directory` approval first
([details](permissions.md#paths-outside-the-project)). Telchar's own
scratch folder (`<data>/tmp`) is always allowed, and the model is told about
it for temporary files.

After `write`, `edit` or `patch`, the optional [formatter](language-servers-and-formatters.md#formatters)
runs, and [language server](language-servers-and-formatters.md#language-servers)
errors are added to the result.

## `patch`

GPT models from GPT-5 on edit files with `patch`, the format OpenAI's
models are trained on, and are not offered `write` and `edit`; every other
model gets `write` and `edit` and not `patch`. A model
counts when its name in the config or its provider id contains `gpt-`, and
neither contains `gpt-4` or `oss` (so `gpt-4.1`, `gpt-4o` and `gpt-oss-*`
keep `write` and `edit`). There is no setting to swap them; `edit`
[permission](permissions.md) rules govern all three, so denying `edit`
hides `patch` too.

A patch looks like this:

```
*** Begin Patch
*** Add File: hello.txt
+Hello world
*** Update File: src/app.py
*** Move to: src/main.py
@@ def greet():
-print("Hi")
+print("Hello, world!")
*** Delete File: obsolete.txt
*** End Patch
```

- An update's `@@` line may name a line to find first (to pick the right
  place among similar ones); lines starting with a space are context, `-`
  removed, `+` added. `*** End of File` after a chunk anchors it to the
  end of the file.
- Context and removed lines match exactly first, then ignoring trailing
  whitespace, then surrounding whitespace, then typographic quotes, dashes
  and spaces. A BOM is kept, and the file ends with a newline.
- A heredoc wrapper (`cat <<'EOF'` … `EOF`) around the patch is ignored.
- Every hunk is checked against the files first, in order (a later hunk
  sees what earlier ones did), so a patch that does not apply changes
  nothing. One `edit` request then covers every file, and the permission
  dialog shows each file's diff. Paths outside the project are approved
  one by one before anything is read.
- The files are then written in order. If a write fails, the error names
  the files already changed (`Completed before failure: …`); they stay
  changed, and [undo](sessions.md) restores them with the rest of the turn.
- An `Add File` overwrites a file that exists. A file that is not valid
  UTF-8 can be deleted but not updated.
- When a file the patch reads is not plainly readable (a `read` rule asks
  or denies, as for `.env`), the `edit` request comes before the files are
  read, so a patch that does not match cannot reveal their contents.

## `artifact`

For substantial, standalone content the user is likely to keep, reuse or
look at outside the conversation ([D106](decisions/d106.md)): a report, a
document, a diagram, a data table, a page. Short answers and small snippets
stay in the reply.

```json
{"type": "markdown", "title": "Release notes", "content": "# 1.0\n…"}
```

- **`type`:** `markdown`, `code` (with `language`), `mermaid`, `svg`,
  `html`, `csv`, `tsv`, `json` or `text`.
- **`title`:** what the user sees, at most 200 characters.
- **`content`:** the whole content, at most 2 MiB.
- **`id`:** an existing artifact's id makes a new version of it (the same
  type); every version is kept, up to 100. Left out, a new artifact.
- **`name`:** a file name for saving it; by default one made from the
  title and type.

The answer is short, `{"id", "version", "bytes"}`, so the content isn't in
the history twice. A session keeps at most 200 artifacts.

It writes nothing in the project, so a [read-only run](permissions.md#read-only-runs)
may use it, and every agent with tools has it. On the Claude Code route it
comes through Telchar's MCP server. When it's offered, the system prompt
says when to use it.

**The session's bucket** holds what the terminal and the phone show from
a session: the artifacts, the renderable files its tools wrote (Markdown,
CSV, TSV, XLSX, PDF, Mermaid, SVG, HTML, JSON, text and images) and the
files shared from the phone ([in the terminal](interactive-ui.md#artifacts),
[remote access](remote.md#artifacts)). Artifacts and shared files are kept
until 30 days after the session was last used; a file the session wrote is
yours and never deleted. `/artifacts save ID` in the terminal copies one
into the project. `telchar session list` and the UI's session lists flag a
session whose unsaved artifacts expire within 7 days.

## `webfetch`

Fetches over HTTP(S) and converts HTML to Markdown unless asked for text or
raw HTML. Each redirect target is checked against your `deny` rules, so a
denied host can't be reached through a redirect, and a public host may not
redirect to `localhost` or a loopback, private or link-local address: the
redirect target's name is checked in the same lookup its connection uses,
so a name that answers differently the second time (DNS rebinding) cannot
get around it (except through a proxy, which looks names up itself). A
redirect to another origin is not asked about: `webfetch`
only sends GETs, without a body or credentials. (Code Mode's `fetch` does
ask; see [fetch](mcp.md#fetch).)

## Images and PDFs

PNG, JPEG, GIF, WebP and PDF files, and MP4, QuickTime (`.mov`) and WebM
video, are sent to the model natively. Telchar recognizes them by their
bytes, not their names. They arrive through:

- `read` on the file,
- `@path` mentions and pasted paths in the [UI](interactive-ui.md#attaching-images-and-pdfs),
- `telchar run -f FILE`,
- `attachments` on the [local server](local-server.md#attachments), ACP
  prompts, and images, PDFs and videos that MCP tools return.

Each provider gets its native form: image and document blocks on Anthropic;
`image_url` and `file` parts on OpenAI Chat (where media from a tool result
follows the tool messages as a user message, since Chat has no images in tool
results); `input_image` and `input_file` on Responses; `inlineData` on
Gemini. Video goes as `video_url` on Chat, `input_video` on Responses and
`inlineData` on Gemini.

Limits:

- Files over 20 MiB are refused. Videos are sent as they are, never
  re-encoded.
- Images are fitted to 2000×2000 pixels and 5 MiB of base64 before they are
  sent. Larger ones are scaled down, and opaque screenshots are re-encoded as
  JPEG when that is smaller. An image that can't be decoded or fitted is
  dropped with a note to the model. The limits are the
  [`media`](configuration.md#media-limits) settings.
- Once a conversation's images pass 25 MiB, the oldest are replaced by a
  note until 15 MiB remain.

A model's input modalities come from its config, else from the
[model catalog](configuration.md#the-model-catalog-modelsdev). For a model
neither knows, Telchar assumes it accepts images and PDFs (DeepSeek models
other than `-vl` ones are taken as text-only). To mark a model text-only, set
its input modalities:

```jsonc
"models": { "qwen3-coder": { "modalities": { "input": ["text"], "output": ["text"] } } }
// ["text", "image"] for images without PDFs; "attachment": false also means text only
```

The model then gets `ERROR: Cannot read "shot.png" (this model does not
support image input). Inform the user.` in place of the file. The session
keeps the file, so switching to a vision model shows it again.

Video is different: it goes only to a model whose input modalities list
`video`, since most models refuse it. Gemini models (`gemini-*`, other than
embedding, image, live and TTS ones) are known to take it; for any other
model that does, add `"video"` to its `modalities.input`. Other models get
a note in place of the video saying it can't be read.

## Generating images and videos

`experimental_image_generate` makes an image, or edits the images it is
given, with an image model from the
[model catalog](configuration.md#the-model-catalog-modelsdev) (`type:
image`) of a provider Telchar has a key for. OpenAI and OpenAI-compatible
image APIs, OpenRouter, xAI and Google's Gemini image models are supported.
The model is, in order: the one the call names
(`provider/model#variant`), `experimental.image_generate.model` in config,
the newest image model of the session's provider, then the newest one
anywhere; with input images, only models that take images count. A
configured model that can't serve a call is skipped, and the result says so.

```jsonc
"experimental": { "image_generate": { "model": "openai/gpt-image-1" } }  // or false to turn it off
```

Both tools ask before every call by default, since generating images and
videos is billed by the provider; an `allow` rule for
`experimental_image_generate` or `experimental_video_generate` in
[`permissions`](permissions.md) stops the asking.

A call asks for `experimental_image_generate` permission (on the model),
`edit` on the path it saves to, `read` on input files and `webfetch` on
input URLs, then starts a background job and returns. Input images are PNG,
JPEG, WebP or GIF, at most 20 MiB each. When the image is ready it is saved
with the extension of its real format (to `path`, or the session's temp
folder) and the session is told, like a [background
command](sessions.md#background-commands); `telchar run` waits for it.
Generated images are at most 20 MiB and are kept in the session's [blob
store](configuration.md#media-limits) too. Cancelling the job (as a
background command is cancelled) stops it.

`experimental_video_generate` is off until config turns it on
(`"experimental": {"video_generate": true}` or `{"model": …}`). It makes a
video from a prompt, optionally
starting (`start`) or ending (`end`) on given images and guided by
`references` (images, videos or audio), with `duration`, `aspect`
(`16:9`, `auto`), `resolution` and `sound`. xAI and Google video models are
supported; the model is the call's, else `experimental.video_generate.model`,
else the session provider's newest, else the newest. URLs go to the provider
as they are (after a `webfetch` check); local files are read (at most 20
MiB) and sent inline. The job is submitted at once, so a rejected request
fails the call; then Telchar checks it every 5 seconds, for up to two
hours, and keeps each finished video (at most 20 MiB) in the [blob
store](configuration.md#media-limits). The job is kept in the session
database, so it survives a restart; it is forgotten, with its stored videos,
a day after it finishes. Each video is copied to `path` (the first) and next
to it with `-1`, `-2`, … (the others), and the session is told.

## `telchar`

The `telchar` tool lets the model look
Telchar up and manage worktrees. `action` picks what it does:

- `models` searches the models the session can use: chat models by default,
  or `type: "image"` or `"video"`. They're grouped by provider, the
  session's own provider first, newest first, and only the newest of each
  model family unless `all` is set. `query` keeps models whose reference or
  name contains every word, `provider` filters by provider id or name, and
  `limit` (1 to 100, default 20) and `offset` page through them. Each model
  has its `provider/model` reference, name, release date, variants, prices
  and status.
- `worktree_list` lists the project's git worktrees.
- `worktree_create` creates a named worktree under `worktree.directory`
  (default `<repo>/.worktrees`, inside the main checkout and kept out of
  git by `.git/info/exclude`; see [worktrees](sessions.md#worktrees)) and
  returns its directory.
- `worktree_remove` removes a linked worktree (a path relative to the
  working directory, or absolute). A worktree with modified or untracked
  files, or with commits on no remote branch and not on its base, is kept
  unless `force` is set; the main checkout is never removed.

Listing never asks. Creating or removing a worktree needs the approval
editing files there needs: an `edit` request on the worktree's directory
("always" saves `*`), so the `plan` agent can't. The tool never changes
configuration. Its rules action is `telchar`, and `"plugins":
{"telchar": false}` turns it off.
