//! How `claude` is started (OpenCode's `query-options`): its flags, its
//! environment and its `initialize` request.
//!
//! With Telchar's tools, Claude Code reads none of the user's Claude
//! settings: settings files, CLAUDE.md files, hooks, MCP servers, skills,
//! auto compaction, auto memory and its built-in tools are all off, and
//! only Telchar's tools may run, without Claude Code asking (anything else
//! is refused). With its own tools ([`Own`], D96) it runs as in its own
//! terminal, with the user's settings, and asks Telchar where it would ask
//! the user. The user's own login is used as Claude Code finds it;
//! Telchar never reads or passes a credential for it.

use super::tools;
use crate::ToolSpec;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Claude Code features that duplicate Telchar's, turned off (`Some`) or
/// cleared from the user's environment (`None`).
pub const ISOLATION: &[(&str, Option<&str>)] = &[
    ("CLAUDE_CODE_DISABLE_CLAUDE_MDS", Some("1")),
    ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", Some("1")),
    ("DISABLE_AUTO_COMPACT", Some("1")),
    ("CLAUDE_CODE_ENABLE_AWAY_SUMMARY", Some("0")),
    ("ENABLE_TOOL_SEARCH", Some("false")),
    ("CLAUDE_CODE_DISABLE_ADVISOR_TOOL", Some("1")),
    ("CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK", Some("1")),
    ("CLAUDE_CODE_DISABLE_REFUSAL_FALLBACK", Some("1")),
    // Telchar's own truncation applies instead.
    ("MAX_MCP_OUTPUT_TOKENS", Some("200000")),
    // The system prompt and tools change mid-session (agent switches,
    // instruction edits); without this Claude Code replays thinking bound
    // to the old ones and the API rejects the request.
    ("CLAUDE_CODE_POLISHED_DEWDROP", Some("drop")),
    // Skips the subscription login.
    ("CLAUDE_CODE_SIMPLE", None),
    // Would override the effort chosen in Telchar.
    ("CLAUDE_CODE_EFFORT_LEVEL", None),
    // Would cap every Telchar tool call, failing subagents and
    // permission prompts that run longer.
    ("MCP_TOOL_TIMEOUT", None),
    // Telchar's server token is never handed to a child.
    ("TELCHAR_SERVER_TOKEN", None),
];

/// The [`ISOLATION`] entries that turn off Claude Code's own features.
/// With Claude Code's own tools ([`Own`]) they are left to the user's
/// setup; the rest (the connection, credentials, token limits, timeouts,
/// how replies stream back) still apply.
pub const OWN_FEATURES: &[&str] = &[
    "CLAUDE_CODE_DISABLE_CLAUDE_MDS",
    "CLAUDE_CODE_DISABLE_AUTO_MEMORY",
    "DISABLE_AUTO_COMPACT",
    "ENABLE_TOOL_SEARCH",
    "CLAUDE_CODE_DISABLE_ADVISOR_TOOL",
];

/// The tools Claude Code keeps in a read-only run (D97): its own
/// read-only mode, plan mode, with only its reading tools.
pub const READ_ONLY_TOOLS: &str = "Read,Grep,Glob,WebFetch,WebSearch,TodoWrite";

/// Claude Code running its own tools (D96): its built-in tools, the
/// user's settings, plugins, skills, hooks, MCP servers and permission
/// rules, with Telchar's guard on the hosting files.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Own {
    /// A read-only run: Claude Code's plan mode with its reading tools.
    pub read_only: bool,
    /// The paths no tool call may change (D92's hosting files): each a
    /// path, or `<path>/*` for a folder's contents; in the forms of
    /// Telchar's guard ([`super::guard::Guard::new`]), carve-outs (`!…`)
    /// and private folders (`?…`, `?!…`) included.
    pub protected: Vec<String>,
}

impl Own {
    /// The `--settings` Claude Code is given (see [`Own::rules`]).
    pub fn settings(&self) -> Value {
        self.rules().0
    }

    /// The `--settings` Claude Code is given: the protected paths as deny
    /// rules for its file tools, a second layer under Telchar's hook; the
    /// private folders' paths ([`Own::protected`]'s `?…` entries, D105) as
    /// `Read` deny rules (see [`listed`]); and in a read-only run
    /// every MCP tool denied ([`DENY_MCP`]), so no allow rule, one "always"
    /// saved included, lets one act (D108, a small exception to D97's
    /// "Claude Code's own protection only"). And what went wrong listing a
    /// folder with a carve-out in it, for the session's notice.
    ///
    /// No rule starts with `?` or `!`. Claude Code reads a deny pattern
    /// starting with `!` as a gitignore negation relative to the current
    /// folder, which can't reach the `//` rules here, and has no other way
    /// to make an exception to a deny: a deny always wins, over any allow,
    /// and a pattern that matches a folder matches everything in it. So a
    /// carve-out (`!…`, `?!…`) is never a rule: it's kept by denying the
    /// paths around it one by one instead of the folder around it whole
    /// ([`listed`]). A `?!` one for reads (the session's own shared files,
    /// D105); a `!` one for changes (#282: the running headless agent's
    /// own `workspace` and `worktrees` in the agents' folder, D101).
    pub fn rules(&self) -> (Value, Vec<String>) {
        let mut deny = Vec::new();
        let mut problems = Vec::new();
        let mut push = |r: String| {
            if !deny.contains(&r) {
                deny.push(r);
            }
        };
        let reopened: Vec<PathBuf> = self
            .protected
            .iter()
            .filter_map(|e| e.strip_prefix("?!"))
            .filter_map(private_folder)
            .collect();
        let open: Vec<PathBuf> = self
            .protected
            .iter()
            .filter_map(|e| e.strip_prefix('!'))
            .filter_map(private_folder)
            .collect();
        // Rule text listed so far, for every folder together.
        let mut size = 0;
        // The protected folders listed for their carve-outs (a folder and
        // its contents are two entries, `<dir>` and `<dir>/*`).
        let mut around: Vec<PathBuf> = Vec::new();
        for p in &self.protected {
            if let Some(rest) = p.strip_prefix('?') {
                if rest.starts_with('!') {
                    continue;
                }
                let Some(dir) = private_folder(rest) else {
                    continue;
                };
                let mut paths = Vec::new();
                let listing = listed(&dir, &reopened, Deny::Reads, &mut paths, &mut size);
                let paths = match listing {
                    Ok(()) => paths,
                    Err(e) => {
                        problems.push(listing_problem(&dir, &e));
                        vec![dir.clone()]
                    }
                };
                for path in paths {
                    // Every path here reads as UTF-8 ([`listed`]).
                    let rule = rule_path(&escape(&path.to_string_lossy()));
                    push(format!("Read({rule})"));
                    push(format!("Read({rule}/**)"));
                }
                continue;
            }
            if p.starts_with('!') {
                continue;
            }
            // A protected folder with a carve-out in it: what's around the
            // carve-out, path by path (#282).
            if let Some(dir) = private_folder(p).filter(|d| open.iter().any(|k| k.starts_with(d))) {
                if around.contains(&dir) {
                    continue;
                }
                around.push(dir.clone());
                let mut paths = Vec::new();
                let paths = match listed(&dir, &open, Deny::Changes, &mut paths, &mut size) {
                    Ok(()) => paths,
                    Err(e) => {
                        problems.push(changes_problem(&dir, &e));
                        vec![dir.clone()]
                    }
                };
                for path in paths {
                    let rule = rule_path(&escape(&path.to_string_lossy()));
                    for tool in CHANGES {
                        push(format!("{tool}({rule})"));
                        push(format!("{tool}({rule}/**)"));
                    }
                }
                continue;
            }
            let rule = match p.strip_suffix("/*") {
                Some(dir) => format!("{}/**", rule_path(dir)),
                None => rule_path(p),
            };
            for tool in CHANGES {
                push(format!("{tool}({rule})"));
            }
        }
        if self.read_only {
            deny.push(DENY_MCP.to_string());
        }
        (json!({"permissions": {"deny": deny}}), problems)
    }
}

/// Claude Code's tools whose deny rules keep a path from being changed.
const CHANGES: [&str; 3] = ["Edit", "Write", "NotebookEdit"];

/// The most rule text the folders' listings ([`listed`]) may come to.
/// Claude Code takes a settings file of 2 MiB at most; past this, a folder
/// is denied whole instead.
pub const MAX_LISTED: usize = 1024 * 1024;

/// What a listed folder's rules deny ([`listed`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Deny {
    /// Reads, for a private folder (`?…`, D105): two rules a path.
    Reads,
    /// Changes, for a protected folder (#282): six rules a path.
    Changes,
}

/// How many bytes of settings `path`'s rules come to ([`listed`]): for
/// each tool, `Tool(//<path>)` and `Tool(//<path>/**)` with the path
/// escaped ([`escape`]) and then as JSON (quotes, a `\` doubled again),
/// and the commas between them.
fn rule_bytes(path: &str, deny: Deny) -> usize {
    let tools: &[&str] = match deny {
        Deny::Reads => &["Read"],
        Deny::Changes => &CHANGES,
    };
    // `"Tool(/` + the escaped path as JSON (its quotes counted there) +
    // `)"` and a comma; again with `/**`.
    let json = serde_json::to_string(&escape(path)).map_or(0, |j| j.len());
    tools.iter().map(|t| 2 * (t.len() + json + 4) + 3).sum()
}

/// What the session is told when protected folder `dir`, with a carve-out
/// in it, was denied whole.
fn changes_problem(dir: &std::path::Path, why: &str) -> String {
    format!(
        "Telchar couldn't list {} ({why}), so Claude Code is told to deny changing anything in it, this agent's own workspace and worktrees included.",
        dir.display()
    )
}

/// What the session is told when private folder `dir` was denied whole.
fn listing_problem(dir: &std::path::Path, why: &str) -> String {
    format!(
        "Telchar couldn't list {} ({why}), so Claude Code is told to deny reading anything in it, this session's own shared files and artifacts included. Telchar's own read tool still reads them.",
        dir.display()
    )
}

/// `path` as a gitignore pattern that matches only itself: `*`, `?`,
/// `[`, `]` and `\` escaped with `\`, and so are trailing spaces.
fn escape(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        if matches!(c, '*' | '?' | '[' | ']' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    let kept = out.trim_end_matches(' ').len();
    let spaces = out.len() - kept;
    out.truncate(kept);
    for _ in 0..spaces {
        out.push_str("\\ ");
    }
    out
}

/// The folder a `?<path>/*` or `?!<path>/*` entry names (without its
/// marker): an absolute path without a wildcard, as Telchar's guard reads
/// them; `None` for any other form, which the guard skips too.
fn private_folder(e: &str) -> Option<PathBuf> {
    let p = e.strip_suffix("/*").unwrap_or(e).trim_end_matches('/');
    let path = std::path::Path::new(p);
    (!p.is_empty() && !p.contains('*') && path.is_absolute()).then(|| path.to_path_buf())
}

/// The paths Claude Code is told to deny (`deny`) for folder `dir`, into
/// `out`: `dir` whole when no carve-out in `reopened` is inside it;
/// otherwise, since a deny on `dir` would deny the carve-outs too, what is
/// in `dir` now except the carve-outs and the folders on the way to them,
/// which are looked into the same way.
///
/// For the sessions' buckets ([`Deny::Reads`], D105): everything in the
/// sessions folder but this session's own `shared` and `artifacts`. For
/// the agents' folder ([`Deny::Changes`], #282): every other agent's
/// folder whole, and everything in the running agent's but its
/// `workspace` and `worktrees` (its config, its `home` with its saved
/// logins, its keys and its log).
///
/// Only what is there when Claude Code starts is named: a bucket or an
/// agent made later is covered by Telchar's hook alone, which checks every
/// call first. A private folder that isn't there (no bucket made yet)
/// needs no rule; a protected one that isn't there is denied whole, as it
/// was without a carve-out.
///
/// An error fails closed: a folder that can't be listed (other than not
/// being there), an entry that can't be read, a name that isn't UTF-8, or
/// a listing past [`MAX_LISTED`] (`size` counts it) is an `Err`, and the
/// caller denies the folder whole.
fn listed(
    dir: &std::path::Path,
    reopened: &[PathBuf],
    deny: Deny,
    out: &mut Vec<PathBuf>,
    size: &mut usize,
) -> Result<(), String> {
    let inside: Vec<&PathBuf> = reopened.iter().filter(|k| k.starts_with(dir)).collect();
    if inside.iter().any(|k| k.as_path() == dir) {
        return Ok(());
    }
    let whole = |out: &mut Vec<PathBuf>, size: &mut usize| {
        let p = dir.to_str().ok_or("a name that isn't UTF-8")?;
        *size += rule_bytes(p, deny);
        if *size > MAX_LISTED {
            return Err(format!("more than {MAX_LISTED} bytes of rules"));
        }
        out.push(dir.to_path_buf());
        Ok(())
    };
    if inside.is_empty() {
        return whole(out, size);
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return match deny {
                Deny::Reads => Ok(()),
                Deny::Changes => whole(out, size),
            }
        }
        Err(e) => return Err(e.to_string()),
    };
    let mut names = Vec::new();
    for e in entries {
        let e = e.map_err(|e| e.to_string())?;
        let n = e.file_name();
        names.push(n.to_str().ok_or("a name that isn't UTF-8")?.to_string());
    }
    names.sort();
    for n in names {
        listed(&dir.join(n), reopened, deny, out, size)?;
    }
    Ok(())
}

/// A `--settings` file Telchar wrote for one Claude Code process: owner
/// only, removed when dropped (once the process was reaped).
#[derive(Debug)]
pub struct SettingsFile(PathBuf);

impl SettingsFile {
    pub fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for SettingsFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Write `settings` to a new file in folder `dir` (made owner-only when
/// missing): `<random>.json`, 0600, never over an existing file.
pub fn write_settings(dir: &std::path::Path, settings: &Value) -> std::io::Result<SettingsFile> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)?;
    let path = dir.join(format!("{}.json", super::uuid()));
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(&path)?;
    let file = SettingsFile(path);
    std::io::Write::write_all(&mut f, settings.to_string().as_bytes())?;
    Ok(file)
}

/// The permission modes Telchar sets on Claude Code (D113): Build, Plan,
/// Auto and accept edits as Claude Code names them. Telchar never sets
/// `bypassPermissions` or `dontAsk`.
pub const SETTABLE_MODES: &[&str] = &["default", "plan", "auto", "acceptEdits"];

/// Whether Telchar sets mode `m` on Claude Code.
pub fn settable(m: &str) -> bool {
    SETTABLE_MODES.contains(&m)
}

/// Claude Code's deny rule for every MCP tool of every server: a bare-name
/// glob, which takes them out of Claude's context and outranks any allow
/// rule in every mode.
pub const DENY_MCP: &str = "mcp__*";

/// A path in Claude Code's rule syntax: an absolute path starts with `//`.
fn rule_path(p: &str) -> String {
    if p.starts_with('/') {
        format!("/{p}")
    } else {
        p.to_string()
    }
}

/// Names Telchar to Claude Code (which adds it to its user agent), so
/// requests say honestly which program drove them.
pub const CLIENT_APP_VAR: &str = "CLAUDE_AGENT_SDK_CLIENT_APP";

/// How Claude is prompted.
#[derive(Debug, Clone, PartialEq)]
pub enum System {
    /// Claude Code's own prompt, with this appended.
    Preset(String),
    /// This prompt instead (a title is a standalone task).
    Custom(String),
}

/// Everything a `claude` is started with.
#[derive(Debug, Clone, Default)]
pub struct Launch {
    pub executable: PathBuf,
    /// The user's environment, before Telchar's settings.
    pub env: BTreeMap<String, String>,
    /// The configured connection (base URL, headers, body, timeouts).
    pub connection: BTreeMap<String, String>,
    pub directory: Option<PathBuf>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub max_output: Option<u32>,
    pub system: Option<System>,
    pub tools: Vec<ToolSpec>,
    /// A chat (it streams partial messages and takes hooks); otherwise the
    /// login check.
    pub chat: bool,
    pub persist: bool,
    pub resume: Option<String>,
    pub session_id: Option<String>,
    /// Claude Code's own tools instead of Telchar's (D96).
    pub own: Option<Own>,
    /// With Claude Code's own tools: the permission mode it starts in, as
    /// Claude Code names it (D113). `None`: its own settings decide.
    pub permission_mode: Option<String>,
    /// With Claude Code's own tools: the file its `--settings` were written
    /// to ([`write_settings`]), named in place of the JSON itself, which
    /// grows with the sessions' buckets past what one argument may hold.
    pub settings_path: Option<PathBuf>,
    /// With Claude Code's own tools: `--max-turns`, a headless agent's
    /// step limit (D117). Claude Code counts it afresh for each message.
    pub max_turns: Option<u32>,
}

impl Launch {
    pub fn args(&self) -> Vec<String> {
        let mut a: Vec<String> = [
            "--output-format",
            "stream-json",
            "--verbose",
            "--input-format",
            "stream-json",
            // Without summaries there is no reasoning text to show.
            "--thinking=adaptive",
            "--thinking-display=summarized",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        if let Some(e) = &self.effort {
            a.push(format!("--effort={e}"));
        }
        if let Some(m) = &self.model {
            a.push(format!("--model={m}"));
        }
        if let Some(r) = &self.resume {
            a.push(format!("--resume={r}"));
        }
        if let Some(own) = &self.own {
            return self.own_args(a, own);
        }
        a.push(format!("--allowedTools={}*", tools::PREFIX));
        a.push("--tools=".into());
        a.push("--setting-sources=".into());
        a.push("--strict-mcp-config".into());
        a.push("--permission-mode=dontAsk".into());
        if self.chat {
            a.push("--include-partial-messages".into());
        }
        if let Some(s) = &self.session_id {
            a.push(format!("--session-id={s}"));
        }
        if !self.persist {
            a.push("--no-session-persistence".into());
        }
        a.push("--settings".into());
        a.push(r#"{"disableAllHooks":true}"#.into());
        a
    }

    /// Claude Code's own tools: the user's settings, tools, hooks, MCP
    /// servers and permission mode, with Telchar's tools allowed (Telchar
    /// checks them itself), Claude Code's permission prompts sent to
    /// Telchar, and the protected paths denied. A read-only run is Claude
    /// Code's plan mode with only its reading tools.
    fn own_args(&self, mut a: Vec<String>, own: &Own) -> Vec<String> {
        a.push(format!("--allowedTools={}*", tools::PREFIX));
        a.push("--permission-prompt-tool=stdio".into());
        if own.read_only {
            a.push("--permission-mode=plan".into());
            a.push(format!("--tools={READ_ONLY_TOOLS}"));
        } else if let Some(m) = self.permission_mode.as_deref().filter(|m| settable(m)) {
            // The mode Telchar's session is in (D113).
            a.push(format!("--permission-mode={m}"));
        }
        if let Some(n) = self.max_turns {
            a.push(format!("--max-turns={n}"));
        }
        if self.chat {
            a.push("--include-partial-messages".into());
        }
        if let Some(s) = &self.session_id {
            a.push(format!("--session-id={s}"));
        }
        if !self.persist {
            a.push("--no-session-persistence".into());
        }
        a.push("--settings".into());
        match &self.settings_path {
            Some(p) => a.push(p.display().to_string()),
            None => a.push(own.settings().to_string()),
        }
        a
    }

    /// The user's environment, then the configured connection, then the
    /// settings Telchar turns off, later ones winning. With Claude Code's
    /// own tools, its features ([`OWN_FEATURES`]) are left as the user
    /// has them.
    pub fn environment(&self) -> BTreeMap<String, String> {
        let mut env = self.env.clone();
        env.extend(self.connection.clone());
        for (k, v) in ISOLATION {
            if self.own.is_some() && OWN_FEATURES.contains(k) {
                continue;
            }
            match v {
                Some(v) => env.insert(k.to_string(), v.to_string()),
                None => env.remove(*k),
            };
        }
        env.entry(CLIENT_APP_VAR.into())
            .or_insert_with(|| format!("telchar/{}", env!("CARGO_PKG_VERSION")));
        if let Some(n) = self.max_output {
            env.insert("CLAUDE_CODE_MAX_OUTPUT_TOKENS".into(), n.to_string());
        }
        env
    }

    pub fn initialize(&self) -> Value {
        let mut r = json!({"subtype": "initialize"});
        if self.chat && self.own.is_some() {
            // The guard runs before every call, its subagents' included; a
            // failed answer blocks the call rather than let it through.
            r["hooks"] = json!({
                "PreToolUse": [{"hookCallbackIds": [HOOK_BEFORE], "onFailure": "block"}],
                "PostToolUse": [{"hookCallbackIds": [HOOK_AFTER]}],
                "PreSkillShellCommand": [{"hookCallbackIds": [HOOK_SKILL], "onFailure": "block"}],
            });
            // Telchar can stop one task (`stop_task`), so an interrupt (Esc)
            // stops only the turn and spares background agents (D109).
            // Without it Claude Code kills them with the turn.
            r["perTaskStopAffordance"] = Value::Bool(true);
        } else if self.chat {
            r["hooks"] = json!({
                "PreToolUse": [{"hookCallbackIds": [HOOK_BEFORE]}],
                "PostToolUse": [{"hookCallbackIds": [HOOK_AFTER]}],
            });
        }
        if !self.tools.is_empty() {
            r["sdkMcpServers"] = json!([tools::SERVER]);
            r["sdkMcpServerManifests"] = json!({
                tools::SERVER: {
                    "initializeResult": tools::initialize_result(),
                    "toolsListResult": {"tools": tools::definitions(&self.tools)},
                }
            });
        }
        match &self.system {
            Some(System::Preset(append)) => {
                r["appendSystemPrompt"] = Value::String(append.clone());
                // Agent changes take effect when a process resumes the same
                // session.
                r["systemPromptSnapshot"] = Value::Bool(false);
            }
            Some(System::Custom(text)) => r["systemPrompt"] = json!([text]),
            None => r["systemPrompt"] = json!([""]),
        }
        if self.own.is_none() {
            r["skills"] = json!([]);
        }
        r
    }
}

pub const HOOK_BEFORE: &str = "hook_0";
pub const HOOK_AFTER: &str = "hook_1";
/// The guard on the shell commands skills inject (D96).
pub const HOOK_SKILL: &str = "hook_2";

/// The configured connection as Claude Code's environment: a base URL,
/// header and stream timeouts, headers and extra body fields. Keys are not
/// passed: Claude Code uses its own login.
pub fn connection_env(
    base_url: Option<&str>,
    headers: &[(String, String)],
    body: &serde_json::Map<String, Value>,
    header_timeout: Option<u64>,
    chunk_timeout: Option<u64>,
) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    if let Some(u) = base_url.filter(|u| !u.is_empty()) {
        env.insert("ANTHROPIC_BASE_URL".into(), u.to_string());
    }
    if let Some(t) = header_timeout {
        env.insert("API_TIMEOUT_MS".into(), t.to_string());
    }
    if let Some(t) = chunk_timeout {
        env.insert("CLAUDE_STREAM_IDLE_TIMEOUT_MS".into(), t.to_string());
    }
    if !headers.is_empty() {
        let lines: Vec<String> = headers.iter().map(|(k, v)| format!("{k}: {v}")).collect();
        env.insert("ANTHROPIC_CUSTOM_HEADERS".into(), lines.join("\n"));
    }
    if !body.is_empty() {
        env.insert(
            "CLAUDE_CODE_EXTRA_BODY".into(),
            Value::Object(body.clone()).to_string(),
        );
    }
    env
}

/// The note Claude Code's prompt is given in a chat.
pub const RUNTIME_INFO: &str = "<runtime_info>You are running in Telchar through the Claude Code harness. Mention this only when asked.</runtime_info>";

/// A chat's appended prompt: the note, the agent's role and Telchar's
/// instructions.
pub fn preset(role: Option<&str>, instructions: Option<&str>) -> System {
    let mut blocks = vec![RUNTIME_INFO.to_string()];
    if let Some(r) = role.filter(|r| !r.is_empty()) {
        blocks.push(format!("# Agent role (from Telchar)\n{r}"));
    }
    if let Some(i) = instructions.filter(|i| !i.is_empty()) {
        blocks.push(i.to_string());
    }
    System::Preset(blocks.join("\n\n"))
}

/// A side call's own prompt, or a plain helper's.
pub fn utility(system: &str) -> System {
    System::Custom(if system.trim().is_empty() {
        "You are a text generation helper. Return only the requested output.".into()
    } else {
        system.to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn chat(own: Option<Own>) -> Launch {
        Launch {
            executable: "claude".into(),
            model: Some("m".into()),
            effort: Some("high".into()),
            chat: true,
            persist: true,
            session_id: Some("s".into()),
            own,
            ..Default::default()
        }
    }

    fn own(read_only: bool) -> Own {
        Own {
            read_only,
            protected: vec![
                "/data/telchar/hosting.json".into(),
                "/data/telchar/host".into(),
                "/data/telchar/host/*".into(),
            ],
        }
    }

    /// Telchar's tools: exactly the flags and start-up request of before.
    #[test]
    fn telchar_mode_is_unchanged() {
        let l = chat(None);
        let expected: Vec<String> = [
            "--output-format",
            "stream-json",
            "--verbose",
            "--input-format",
            "stream-json",
            "--thinking=adaptive",
            "--thinking-display=summarized",
            "--effort=high",
            "--model=m",
            "--allowedTools=mcp__telchar__*",
            "--tools=",
            "--setting-sources=",
            "--strict-mcp-config",
            "--permission-mode=dontAsk",
            "--include-partial-messages",
            "--session-id=s",
            "--settings",
            r#"{"disableAllHooks":true}"#,
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(l.args(), expected);
        let init = l.initialize();
        assert_eq!(init["skills"], json!([]));
        assert_eq!(
            init["hooks"],
            json!({
                "PreToolUse": [{"hookCallbackIds": [HOOK_BEFORE]}],
                "PostToolUse": [{"hookCallbackIds": [HOOK_AFTER]}],
            })
        );
        let env = l.environment();
        for (k, v) in ISOLATION {
            assert_eq!(env.get(*k).map(String::as_str), *v, "{k}");
        }
    }

    #[test]
    fn own_mode_never_passes_the_flags_that_turn_claude_code_off() {
        for read_only in [false, true] {
            let a = chat(Some(own(read_only))).args();
            for banned in [
                "--tools=",
                "--setting-sources=",
                "--strict-mcp-config",
                "--permission-mode=dontAsk",
            ] {
                assert!(!a.iter().any(|x| x == banned), "{banned} in {a:?}");
            }
            assert!(!a.iter().any(|x| x.contains("disableAllHooks")), "{a:?}");
            assert!(!a.iter().any(|x| x.starts_with("--setting-sources")));
            assert!(a.iter().any(|x| x == "--permission-prompt-tool=stdio"));
            assert!(a.iter().any(|x| x == "--allowedTools=mcp__telchar__*"));
            let at = a.iter().position(|x| x == "--settings").unwrap();
            let settings: Value = serde_json::from_str(&a[at + 1]).unwrap();
            let deny: Vec<&str> = settings["permissions"]["deny"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap())
                .collect();
            for rule in [
                "Edit(//data/telchar/hosting.json)",
                "Write(//data/telchar/hosting.json)",
                "NotebookEdit(//data/telchar/hosting.json)",
                "Edit(//data/telchar/host)",
                "Edit(//data/telchar/host/**)",
            ] {
                assert!(deny.contains(&rule), "{rule} not in {deny:?}");
            }
        }
    }

    /// D108: a read-only run denies every MCP tool in `--settings`; any
    /// other run doesn't.
    #[test]
    fn a_read_only_run_denies_every_mcp_tool() {
        let deny = |read_only: bool| own(read_only).settings()["permissions"]["deny"].clone();
        let ro = deny(true);
        assert!(ro.as_array().unwrap().iter().any(|r| r == DENY_MCP), "{ro}");
        assert!(ro
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r.as_str().unwrap().starts_with("Edit(")));
        let rw = deny(false);
        assert!(
            !rw.as_array().unwrap().iter().any(|r| r == DENY_MCP),
            "{rw}"
        );
    }

    #[test]
    fn a_read_only_run_is_claude_codes_plan_mode_with_its_reading_tools() {
        let a = chat(Some(own(true))).args();
        assert!(a.iter().any(|x| x == "--permission-mode=plan"));
        assert!(a
            .iter()
            .any(|x| x == "--tools=Read,Grep,Glob,WebFetch,WebSearch,TodoWrite"));
        // So no agent, background or not, can be started (D109).
        for t in READ_ONLY_TOOLS.split(',') {
            assert!(!["Agent", "Task"].contains(&t), "{t}");
        }
        let a = chat(Some(own(false))).args();
        assert!(!a.iter().any(|x| x.starts_with("--permission-mode")));
        assert!(!a.iter().any(|x| x.starts_with("--tools")));
    }

    /// The deny rules `settings` gives for `protected`.
    fn denied(protected: Vec<String>) -> Vec<String> {
        let o = Own {
            read_only: false,
            protected,
        };
        o.settings()["permissions"]["deny"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r.as_str().unwrap().to_string())
            .collect()
    }

    /// Whether a deny rule `rule` for `tool` covers absolute `path`, for
    /// the rule shapes `settings` writes: `Tool(//p)` covers `p` and what
    /// is in it (a pattern matching a folder matches what is under it),
    /// `Tool(//p/**)` what is in `p`.
    fn covers(rule: &str, tool: &str, path: &Path) -> bool {
        let Some(pat) = rule
            .strip_prefix(tool)
            .and_then(|r| r.strip_prefix("(/"))
            .and_then(|r| r.strip_suffix(')'))
        else {
            return false;
        };
        match pat.strip_suffix("/**") {
            Some(dir) => path.starts_with(dir) && path != Path::new(dir),
            None => path.starts_with(pat),
        }
    }

    fn covered(deny: &[String], tool: &str, path: &Path) -> bool {
        deny.iter().any(|r| covers(r, tool, path))
    }

    /// A sessions' folder with this session's bucket (`own`) and another's.
    fn buckets() -> (tempfile::TempDir, String, Vec<String>) {
        let t = tempfile::tempdir().unwrap();
        let r = t.path().join("sessions");
        for d in [
            "own/shared",
            "own/artifacts/a1",
            "other/shared",
            ".viewer/x",
        ] {
            std::fs::create_dir_all(r.join(d)).unwrap();
        }
        std::fs::write(r.join("own/bucket.json"), "{}").unwrap();
        std::fs::write(r.join("other/bucket.json"), "{}").unwrap();
        let r = r.display().to_string();
        let entries = vec![
            format!("?{r}/*"),
            format!("?!{r}/own/shared/*"),
            format!("?!{r}/own/artifacts/*"),
        ];
        (t, r, entries)
    }

    /// No rule Claude Code is given starts with a marker of Telchar's own
    /// (#258): `?` and `?!` aren't Claude Code syntax, and a `!` is its
    /// gitignore negation, relative to the current folder.
    #[test]
    fn no_rule_starts_with_a_marker() {
        let (_t, r, mut entries) = buckets();
        entries.extend([
            "/data/telchar/hosting.json".to_string(),
            "/data/agents".into(),
            "/data/agents/*".into(),
            "!/data/agents/a/workspace/*".into(),
            "/data/services/telchar-agent-*.plist".into(),
            r.clone(),
            format!("{r}/*"),
        ]);
        let deny = denied(entries);
        assert!(!deny.is_empty());
        for rule in &deny {
            let (_, path) = rule.split_once('(').unwrap();
            assert!(
                !path.starts_with('?') && !path.starts_with('!'),
                "{rule} in {deny:?}"
            );
            assert!(
                path.starts_with("//") || rule == DENY_MCP,
                "{rule} in {deny:?}"
            );
        }
    }

    /// `?<dir>/*` with no carve-out in it: every read in `dir` denied,
    /// and no change rule from it (the plain entries deny changes).
    #[test]
    fn a_private_folder_is_a_read_deny() {
        let deny = denied(vec!["?/data/telchar/sessions/*".into()]);
        assert_eq!(
            deny,
            [
                "Read(//data/telchar/sessions)",
                "Read(//data/telchar/sessions/**)"
            ]
        );
    }

    /// With this session's `?!` carve-outs, every other session's bucket
    /// and what else is in this one are denied reads, but the carve-outs
    /// aren't, nor the folders on the way to them.
    #[test]
    fn a_private_carve_out_stays_readable_and_the_rest_is_denied() {
        let (_t, r, entries) = buckets();
        let deny = denied(entries);
        let r = Path::new(&r);
        for open in [
            "own/shared",
            "own/shared/photo.jpg",
            "own/artifacts",
            "own/artifacts/a1/1.html",
        ] {
            assert!(!covered(&deny, "Read", &r.join(open)), "{open}: {deny:?}");
        }
        for private in [
            "other",
            "other/shared/photo.jpg",
            "other/bucket.json",
            ".viewer/x/f.png",
            "own/bucket.json",
        ] {
            assert!(
                covered(&deny, "Read", &r.join(private)),
                "{private}: {deny:?}"
            );
        }
        // Never the whole folder or this session's: that would deny the
        // carve-outs too, since a deny always wins in Claude Code.
        for folder in [r.to_path_buf(), r.join("own")] {
            let rule = format!("Read(/{})", folder.display());
            assert!(!deny.contains(&rule), "{rule}: {deny:?}");
        }
        assert!(deny.iter().all(|d| d.starts_with("Read(")), "{deny:?}");
    }

    /// A name Claude Code would read as a pattern is escaped, so its rule
    /// matches only that name; an entry the guard skips (not absolute, a
    /// wildcard) gives no rule.
    #[test]
    fn odd_names_are_escaped() {
        let (_t, r, mut entries) = buckets();
        for n in ["*", "o[w]n", "a?b", "back\\slash", "trail "] {
            std::fs::create_dir_all(Path::new(&r).join(n)).unwrap();
        }
        let deny = denied(entries.clone());
        for want in [
            format!("Read(/{r}/\\*)"),
            format!("Read(/{r}/\\*/**)"),
            format!("Read(/{r}/o\\[w\\]n)"),
            format!("Read(/{r}/a\\?b)"),
            format!("Read(/{r}/back\\\\slash)"),
            format!("Read(/{r}/trail\\ )"),
            format!("Read(/{r}/trail\\ /**)"),
        ] {
            assert!(deny.contains(&want), "{want} not in {deny:?}");
        }
        // No unescaped wildcard but the `/**` ending.
        for d in &deny {
            let body = d.strip_suffix("/**)").unwrap_or(d);
            let mut chars = body.chars();
            while let Some(c) = chars.next() {
                match c {
                    '\\' => {
                        chars.next();
                    }
                    '*' | '?' | '[' | ']' => panic!("{d}"),
                    _ => {}
                }
            }
        }
        entries.extend(["?relative/*".to_string(), "?/data/*/x/*".into()]);
        assert_eq!(denied(entries), deny);
    }

    /// Folders with long names in `dir` until their own rules (`deny`)
    /// come to more than [`MAX_LISTED`], counted as [`listed`] counts
    /// them, so it doesn't rest on how long the temporary folder's path
    /// is (short on Linux, long on macOS).
    fn fill_past_the_cap(dir: &Path, deny: Deny) {
        let long = "x".repeat(200);
        let mut size = 0;
        let mut i = 0;
        while size <= MAX_LISTED {
            let d = dir.join(format!("{long}{i:06}"));
            std::fs::create_dir(&d).unwrap();
            size += rule_bytes(d.to_str().unwrap(), deny);
            i += 1;
        }
    }

    /// The rules and problems `rules` gives for `protected`.
    fn rules_of(protected: Vec<String>) -> (Vec<String>, Vec<String>) {
        let (v, problems) = Own {
            read_only: false,
            protected,
        }
        .rules();
        let deny = v["permissions"]["deny"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r.as_str().unwrap().to_string())
            .collect();
        (deny, problems)
    }

    /// A private folder that isn't there (no bucket made yet) needs no
    /// rule, and nothing is wrong.
    #[test]
    fn a_missing_private_folder_gives_no_rule() {
        let t = tempfile::tempdir().unwrap();
        let gone = t.path().join("gone").display().to_string();
        let (deny, problems) =
            rules_of(vec![format!("?{gone}/*"), format!("?!{gone}/own/shared/*")]);
        assert!(deny.is_empty(), "{deny:?}");
        assert!(problems.is_empty(), "{problems:?}");
    }

    fn denied_whole(r: &str, deny: &[String], problems: &[String]) {
        assert_eq!(deny, [format!("Read(/{r})"), format!("Read(/{r}/**)")]);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains(r), "{problems:?}");
    }

    /// A private folder that can't be listed fails closed: it's denied
    /// whole, its carve-outs too, and the session is told.
    #[cfg(unix)]
    #[test]
    fn an_unreadable_private_folder_is_denied_whole() {
        use std::os::unix::fs::PermissionsExt;
        let (_t, r, entries) = buckets();
        std::fs::set_permissions(&r, std::fs::Permissions::from_mode(0o000)).unwrap();
        let listed = std::fs::read_dir(&r).is_ok();
        let (deny, problems) = rules_of(entries);
        std::fs::set_permissions(&r, std::fs::Permissions::from_mode(0o700)).unwrap();
        if listed {
            // Running as root: nothing to show.
            return;
        }
        denied_whole(&r, &deny, &problems);
    }

    /// A name that isn't UTF-8 can't be written as a rule: the folder is
    /// denied whole.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_name_that_isnt_utf8_denies_the_folder_whole() {
        use std::os::unix::ffi::OsStrExt;
        let (_t, r, entries) = buckets();
        let odd = std::ffi::OsStr::from_bytes(b"ses_\xff");
        std::fs::create_dir_all(Path::new(&r).join(odd)).unwrap();
        let (deny, problems) = rules_of(entries);
        denied_whole(&r, &deny, &problems);
    }

    /// Past [`MAX_LISTED`] of rules, the folder is denied whole, so the
    /// settings stay under Claude Code's 2 MiB.
    #[test]
    fn too_many_buckets_deny_the_folder_whole() {
        let (_t, r, entries) = buckets();
        fill_past_the_cap(Path::new(&r), Deny::Reads);
        let (deny, problems) = rules_of(entries);
        denied_whole(&r, &deny, &problems);
        // And under it, every bucket is named, none denied whole.
        let (_t, r, entries) = buckets();
        for i in 0..2000 {
            std::fs::create_dir(Path::new(&r).join(format!("ses_{i:05}"))).unwrap();
        }
        let (deny, problems) = rules_of(entries);
        assert!(problems.is_empty(), "{problems:?}");
        assert!(deny.len() > 4000);
        assert!(!deny.contains(&format!("Read(/{r})")));
    }

    /// The settings go in a new owner-only file in an owner-only folder,
    /// named in place of the JSON, and removed when dropped.
    #[cfg(unix)]
    #[test]
    fn settings_are_written_to_an_owner_only_file() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("settings");
        let o = own(false);
        let f = write_settings(&dir, &o.settings()).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(f.path()), 0o600);
        let text = std::fs::read_to_string(f.path()).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), o.settings());
        let g = write_settings(&dir, &o.settings()).unwrap();
        assert_ne!(f.path(), g.path());
        let mut l = chat(Some(o));
        l.settings_path = Some(f.path().to_path_buf());
        let a = l.args();
        let at = a.iter().position(|x| x == "--settings").unwrap();
        assert_eq!(a[at + 1], f.path().display().to_string());
        let path = f.path().to_path_buf();
        drop(f);
        assert!(!path.exists());
        assert!(g.path().exists());
    }

    /// An agents' folder (D101) with the running agent `me` and another,
    /// and its entries as a headless agent's session passes them (#282):
    /// the folder whole, and only `me`'s `workspace` and `worktrees` open.
    fn agents() -> (tempfile::TempDir, String, Vec<String>) {
        let t = tempfile::tempdir().unwrap();
        let r = t.path().join("agents");
        for d in [
            "me/home/.local/share/telchar",
            "me/secrets",
            "me/workspace/home",
            "me/worktrees/repo/t1/src",
            "other/workspace",
            "other/worktrees",
        ] {
            std::fs::create_dir_all(r.join(d)).unwrap();
        }
        for f in [
            "me/agent.json",
            "me/agent.log",
            "me/home/.local/share/telchar/auth.json",
            "other/agent.json",
            ".DS_Store",
        ] {
            std::fs::write(r.join(f), "{}").unwrap();
        }
        let r = r.display().to_string();
        let entries = vec![
            r.clone(),
            format!("{r}/*"),
            format!("!{r}/me/workspace/*"),
            format!("!{r}/me/worktrees/*"),
        ];
        (t, r, entries)
    }

    /// Whether any of Claude Code's change tools is denied `path`.
    fn unchangeable(deny: &[String], path: &Path) -> Vec<&'static str> {
        CHANGES
            .into_iter()
            .filter(|t| covered(deny, t, path))
            .collect()
    }

    /// #282: the running agent's own `workspace` and `worktrees` aren't
    /// denied changes, deep paths and names that are also its folder's
    /// (`workspace/home`) included; its config, its `home` with its saved
    /// logins, its keys and log, the other agents' folders and anything
    /// else in the agents' folder are. Never the agents' folder or the
    /// agent's own whole, which would cover its workspace too.
    #[test]
    fn an_agents_own_workspace_and_worktrees_stay_changeable() {
        let (_t, r, entries) = agents();
        let (deny, problems) = rules_of(entries);
        assert!(problems.is_empty(), "{problems:?}");
        let r = Path::new(&r);
        for open in [
            "me/workspace/notes.md",
            "me/workspace/home/x",
            "me/workspace/new/deep/file.rs",
            "me/worktrees/repo/t1/src/main.rs",
            "me/worktrees/another/t2/x",
        ] {
            let p = r.join(open);
            assert!(unchangeable(&deny, &p).is_empty(), "{open}: {deny:?}");
        }
        for shut in [
            "me/agent.json",
            "me/agent.log",
            "me/home/.local/share/telchar/auth.json",
            "me/home/.gitconfig",
            "me/secrets/key",
            "other",
            "other/agent.json",
            "other/workspace/notes.md",
            "other/worktrees/repo/t1/x",
            ".DS_Store",
        ] {
            let p = r.join(shut);
            assert_eq!(unchangeable(&deny, &p), CHANGES, "{shut}: {deny:?}");
        }
        for folder in [r.to_path_buf(), r.join("me")] {
            let rule = format!("Edit(/{})", folder.display());
            assert!(!deny.contains(&rule), "{rule}: {deny:?}");
        }
        // No rule reads: the agents' folder is only kept from changes.
        assert!(deny.iter().all(|d| !d.starts_with("Read(")), "{deny:?}");
    }

    /// A session that isn't a headless agent's has no carve-out by name
    /// in the agents' folder, only the hook's wildcard ones, which no rule
    /// reads: it's denied whole, as before (#282).
    #[test]
    fn without_a_carve_out_the_agents_folder_is_denied_whole() {
        let (_t, r, entries) = agents();
        let mut entries = entries[..2].to_vec();
        entries.extend([format!("!{r}/*/workspace/*"), format!("!{r}/*/worktrees/*")]);
        let (deny, problems) = rules_of(entries);
        assert!(problems.is_empty(), "{problems:?}");
        let mut want = Vec::new();
        for rule in [format!("/{r}"), format!("/{r}/**")] {
            for tool in CHANGES {
                want.push(format!("{tool}({rule})"));
            }
        }
        assert_eq!(deny, want);
    }

    /// An agents' folder that can't be listed fails closed: it's denied
    /// whole, the agent's own workspace too, and the session is told.
    #[cfg(unix)]
    #[test]
    fn an_unreadable_agents_folder_is_denied_whole() {
        use std::os::unix::fs::PermissionsExt;
        let (_t, r, entries) = agents();
        let me = Path::new(&r).join("me");
        std::fs::set_permissions(&me, std::fs::Permissions::from_mode(0o000)).unwrap();
        let listed = std::fs::read_dir(&me).is_ok();
        let (deny, problems) = rules_of(entries);
        std::fs::set_permissions(&me, std::fs::Permissions::from_mode(0o700)).unwrap();
        if listed {
            // Running as root: nothing to show.
            return;
        }
        for rule in [format!("/{r}"), format!("/{r}/**")] {
            for tool in CHANGES {
                let want = format!("{tool}({rule})");
                assert!(deny.contains(&want), "{want} not in {deny:?}");
            }
        }
        assert_eq!(unchangeable(&deny, &me.join("workspace/notes.md")), CHANGES);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains(&r), "{problems:?}");
        assert!(problems[0].contains("workspace"), "{problems:?}");
    }

    /// An agents' folder that isn't there is denied whole, with nothing
    /// wrong: there is no workspace in it to keep open.
    #[test]
    fn a_missing_agents_folder_is_denied_whole() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path().join("gone").display().to_string();
        let (deny, problems) = rules_of(vec![
            r.clone(),
            format!("{r}/*"),
            format!("!{r}/me/workspace/*"),
        ]);
        assert!(problems.is_empty(), "{problems:?}");
        assert!(deny.contains(&format!("Edit(/{r})")), "{deny:?}");
        assert!(deny.contains(&format!("Edit(/{r}/**)")), "{deny:?}");
    }

    /// Names in the agents' folder Claude Code would read as patterns are
    /// escaped, so a rule matches only that name, never the workspace.
    #[test]
    fn odd_names_in_the_agents_folder_are_escaped() {
        let (_t, r, entries) = agents();
        let base = Path::new(&r);
        for n in ["*", "me/w*", "me/[w]orkspace", "me/work?pace", "trail "] {
            std::fs::create_dir_all(base.join(n)).unwrap();
        }
        let (deny, problems) = rules_of(entries);
        assert!(problems.is_empty(), "{problems:?}");
        for want in [
            format!("Edit(/{r}/\\*)"),
            format!("Write(/{r}/me/w\\*)"),
            format!("Edit(/{r}/me/\\[w\\]orkspace/**)"),
            format!("NotebookEdit(/{r}/me/work\\?pace)"),
            format!("Edit(/{r}/trail\\ )"),
        ] {
            assert!(deny.contains(&want), "{want} not in {deny:?}");
        }
        for d in &deny {
            let body = d.strip_suffix("/**)").unwrap_or(d);
            let mut chars = body.chars();
            while let Some(c) = chars.next() {
                match c {
                    '\\' => {
                        chars.next();
                    }
                    '*' | '?' | '[' | ']' => panic!("{d}"),
                    _ => {}
                }
            }
        }
    }

    /// Past [`MAX_LISTED`] of rules, the agents' folder is denied whole,
    /// its running agent's workspace too, and the session is told.
    #[test]
    fn too_many_agents_deny_the_folder_whole() {
        let (_t, r, entries) = agents();
        fill_past_the_cap(Path::new(&r), Deny::Changes);
        let (deny, problems) = rules_of(entries);
        assert!(deny.contains(&format!("Edit(/{r})")), "{deny:?}");
        assert!(deny.contains(&format!("Edit(/{r}/**)")), "{deny:?}");
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("workspace"), "{problems:?}");
    }

    /// The listings share one [`MAX_LISTED`]: when the agents' folder,
    /// listed first, comes to it, it's denied whole and the sessions'
    /// buckets after it fail closed too, each with its own notice.
    #[test]
    fn the_listings_share_one_cap() {
        let (_a, r, mut entries) = agents();
        fill_past_the_cap(Path::new(&r), Deny::Changes);
        let (_b, sessions, buckets) = buckets();
        entries.extend(buckets);
        let (deny, problems) = rules_of(entries);
        assert!(deny.contains(&format!("Edit(/{r})")), "{deny:?}");
        assert!(deny.contains(&format!("Read(/{sessions})")), "{deny:?}");
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems[0].contains(&r), "{problems:?}");
        assert!(problems[1].contains(&sessions), "{problems:?}");
    }

    /// The size counted for a path is what its rules come to in the
    /// settings file, escaping and JSON included, never less.
    #[test]
    fn the_size_counted_is_the_settings_size() {
        for p in ["/data/agents/a", "/d/a\\b \"q\"/*[x]?/trail "] {
            for (deny, tools) in [(Deny::Reads, &["Read"][..]), (Deny::Changes, &CHANGES[..])] {
                let rule = rule_path(&escape(p));
                let rules: Vec<String> = tools
                    .iter()
                    .flat_map(|t| [format!("{t}({rule})"), format!("{t}({rule}/**)")])
                    .collect();
                // In a list, each with its comma.
                let text = serde_json::to_string(&rules).unwrap();
                assert_eq!(rule_bytes(p, deny), text.len() - 2 + 1, "{p}");
            }
        }
    }

    /// D113: Telchar's mode is Claude Code's starting `--permission-mode`
    /// on its own tools; a read-only run stays plan mode whatever the mode,
    /// and Telchar's tools never take one.
    #[test]
    fn the_permission_mode_is_passed_to_claude_codes_own_tools() {
        let modes = |l: &Launch| -> Vec<String> {
            l.args()
                .into_iter()
                .filter(|a| a.starts_with("--permission-mode"))
                .collect()
        };
        for m in SETTABLE_MODES {
            let mut l = chat(Some(own(false)));
            l.permission_mode = Some(m.to_string());
            assert_eq!(modes(&l), vec![format!("--permission-mode={m}")]);
        }
        // Read-only is absolute: plan mode, once.
        let mut l = chat(Some(own(true)));
        l.permission_mode = Some("auto".into());
        assert_eq!(modes(&l), vec!["--permission-mode=plan".to_string()]);
        // Telchar's tools: Claude Code asks nothing, whatever the mode.
        let mut l = chat(None);
        l.permission_mode = Some("auto".into());
        assert_eq!(modes(&l), vec!["--permission-mode=dontAsk".to_string()]);
    }

    /// A headless agent's step limit is Claude Code's `--max-turns`, on
    /// its own tools only (D117): Telchar's tools are counted by Telchar's
    /// own loop, and without a limit none is passed.
    #[test]
    fn the_turn_limit_is_passed_to_claude_codes_own_tools_only() {
        let limits = |l: &Launch| -> Vec<String> {
            l.args()
                .into_iter()
                .filter(|a| a.starts_with("--max-turns"))
                .collect()
        };
        for (read_only, n) in [(false, 1), (false, 200), (true, 7)] {
            let mut l = chat(Some(own(read_only)));
            l.max_turns = Some(n);
            assert_eq!(limits(&l), vec![format!("--max-turns={n}")]);
        }
        assert!(limits(&chat(Some(own(false)))).is_empty());
        let mut l = chat(None);
        l.max_turns = Some(5);
        assert!(limits(&l).is_empty());
    }

    /// Negative: a mode Telchar never sets, or text that isn't a mode, is
    /// never passed on.
    #[test]
    fn modes_telchar_never_sets_are_not_passed() {
        for m in [
            "bypassPermissions",
            "dontAsk",
            "",
            "auto --dangerously-skip-permissions",
            "Default",
        ] {
            let mut l = chat(Some(own(false)));
            l.permission_mode = Some(m.to_string());
            assert!(
                !l.args().iter().any(|a| a.starts_with("--permission-mode")),
                "{m:?}"
            );
            assert!(!settable(m), "{m:?}");
        }
    }

    #[test]
    fn own_mode_registers_the_guard_and_leaves_claude_codes_features_on() {
        let l = chat(Some(own(false)));
        let init = l.initialize();
        assert!(init.get("skills").is_none(), "skills are Claude Code's own");
        assert_eq!(
            init["hooks"]["PreToolUse"],
            json!([{"hookCallbackIds": [HOOK_BEFORE], "onFailure": "block"}])
        );
        assert!(init["hooks"]["PreToolUse"][0].get("matcher").is_none());
        assert_eq!(
            init["hooks"]["PreSkillShellCommand"],
            json!([{"hookCallbackIds": [HOOK_SKILL], "onFailure": "block"}])
        );
        let mut user = BTreeMap::new();
        user.insert("CLAUDE_CODE_SIMPLE".to_string(), "1".to_string());
        user.insert("TELCHAR_SERVER_TOKEN".to_string(), "t".to_string());
        let env = Launch { env: user, ..l }.environment();
        for k in OWN_FEATURES {
            assert!(!env.contains_key(*k), "{k} is left to the user");
        }
        // The rest still applies.
        assert!(!env.contains_key("CLAUDE_CODE_SIMPLE"));
        assert!(!env.contains_key("TELCHAR_SERVER_TOKEN"));
        assert_eq!(env["MAX_MCP_OUTPUT_TOKENS"], "200000");
        assert_eq!(env["CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK"], "1");
    }

    /// D109: only a chat on Claude Code's own tools declares that Telchar
    /// stops tasks one by one, so Esc spares its background agents; a
    /// chat on Telchar's tools (no Claude Code agents) and a login check
    /// never do.
    #[test]
    fn only_own_tools_chats_declare_the_per_task_stop() {
        for read_only in [false, true] {
            let init = chat(Some(own(read_only))).initialize();
            assert_eq!(init["perTaskStopAffordance"], json!(true), "{init}");
        }
        assert!(chat(None)
            .initialize()
            .get("perTaskStopAffordance")
            .is_none());
        let check = Launch {
            chat: false,
            ..chat(Some(own(false)))
        };
        assert!(check.initialize().get("perTaskStopAffordance").is_none());
    }

    #[test]
    fn a_login_check_never_runs_own_mode_hooks() {
        let l = Launch {
            chat: false,
            ..chat(Some(own(false)))
        };
        assert!(l.initialize().get("hooks").is_none());
    }
}
