//! The one thing Telchar still checks when Claude Code runs its own tools
//! ([D96](../../../../DECISIONLOG.md#d96)): no tool call may change the
//! files no agent may change, whatever the user's Claude settings allow,
//! `bypassPermissions` included. Those are the hosting files D92 protects
//! (`hosting.json`, the host's list and folder, its login service,
//! Telchar's own tmux) and the headless agents' folders and login services
//! (D101). Telchar's own permission gate asks the same [`Guard`] about its
//! own tools' writes.
//!
//! Telchar's in-process `PreToolUse` and `PreSkillShellCommand` hooks ask
//! [`Guard::check`] about every call Claude Code is about to make, its
//! subagents' and plugins' included, before any permission rule or mode is
//! applied:
//!
//! - file tools (`Edit`, `Write`, `NotebookEdit` and any tool not known to
//!   only read) by their path arguments;
//! - shell commands (`Bash`, `PowerShell`, a skill's injected commands) by
//!   the paths their text names: best effort, as Telchar's own shell check;
//! - MCP tools by every path-like string in their arguments.
//!
//! A path is read as Claude Code would use it: `~` and `$HOME` expanded,
//! relative to the call's folder, `.` and `..` resolved, and symlinks
//! followed as far as the path exists, so a symlink to a protected file,
//! or a path through a symlinked folder, is caught by its real name.
//!
//! The entries ([`Guard::new`]) are paths, with three forms besides a
//! plain path:
//!
//! - `<path>/*`: the folder's contents are protected too;
//! - `<dir>/<name with *>`: every file in `dir` whose name matches (only
//!   `*`, in the last part): the headless agents' login services;
//! - `!<path>/*`: a carve-out. What is inside `path` is not protected by a
//!   protected folder around it (a headless agent's `workspace` and
//!   `worktrees`, where it works). `path` itself stays protected, and a
//!   path inside it that resolves to a protected one is still caught.
//! - `!<dir>/*/<path>/*`: a carve-out in every folder of `dir`: what is
//!   inside `<dir>/<any name>/<path>` (every headless agent's `workspace`
//!   and `worktrees`, whatever agents there are, #282). Only one `*`, a
//!   whole part of the path, and only for carve-outs.
//!
//! And two forms for folders no tool may read either (D105: the sessions'
//! shared folders, which only the session they belong to may read):
//!
//! - `?<path>/*`: private. The folder and everything in it may not be
//!   read, searched or named by any tool call, reading tools included
//!   (changes are refused by the plain entries as usual).
//! - `?!<path>/*`: a private carve-out. The folder and what's inside it
//!   may be read again (the session's own shared folder), unless a path
//!   in it resolves to a private one elsewhere.
//!
//! A private folder is also kept from patterns and searches: a glob (in
//! a shell command, `cd` followed, or a tool's argument) that could match
//! a path in it outside the carve-outs, and a `Grep` or `Glob` whose
//! `path` is the private folder's parent or a folder between the two (in
//! Telchar's data folder, the parent of the buckets' folder). What isn't
//! caught: a search from above the data folder (the home folder, say)
//! through Claude Code's own tools, which this guard can't tell from any
//! other search of the home folder. Telchar's own grep and glob skip other
//! sessions' buckets wherever they search from, and its shell commands run
//! in the sandbox, which never lets them read another session's bucket.

use serde_json::Value;
use std::path::{Component, Path, PathBuf};

/// What one protected entry covers.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Cover {
    /// The path itself.
    Path,
    /// The path and everything in it (`<path>/*`).
    Tree,
    /// The files in the folder whose names match this pattern.
    Names(String),
}

/// One protected path (a folder, for [`Cover::Names`]), as written and as
/// resolved.
#[derive(Debug, Clone)]
struct Protected {
    written: PathBuf,
    real: PathBuf,
    cover: Cover,
}

/// The protected paths, ready to check calls against.
#[derive(Debug, Clone, Default)]
pub struct Guard {
    protected: Vec<Protected>,
    /// Carve-outs (`!<path>/*`): folders whose contents a protected
    /// folder around them doesn't cover; each as written and as resolved.
    open: Vec<(PathBuf, PathBuf)>,
    /// Carve-outs in every folder of a folder (`!<dir>/*/<path>/*`): the
    /// folder as written and as resolved, and the path in each of its
    /// folders.
    open_any: Vec<(PathBuf, PathBuf, PathBuf)>,
    /// Private folders (`?<path>/*`): not even read; each as written and
    /// as resolved.
    private: Vec<(PathBuf, PathBuf)>,
    /// Private carve-outs (`?!<path>/*`): readable again, the folder
    /// itself included.
    readable: Vec<(PathBuf, PathBuf)>,
    home: Option<PathBuf>,
}

/// Claude Code's tools that only read, look up or talk: their path
/// arguments are never checked.
const READS: &[&str] = &[
    "Read",
    "Glob",
    "Grep",
    "LS",
    "NotebookRead",
    "WebFetch",
    "WebSearch",
    "TodoWrite",
    "TodoRead",
    "Task",
    "Agent",
    "AskUserQuestion",
    "ExitPlanMode",
    "EnterPlanMode",
    "BashOutput",
    "KillShell",
    "KillBash",
    "ListMcpResourcesTool",
    "ReadMcpResourceTool",
    "ToolSearch",
    "Skill",
];

/// Tools whose `command` is shell text.
const SHELLS: &[&str] = &["Bash", "PowerShell"];

/// Claude Code's tools that search a folder (`path`, else the call's).
const SEARCHES: &[&str] = &["Grep", "Glob", "LS"];

/// The arguments that name the file a tool works on.
const PATH_KEYS: &[&str] = &[
    "file_path",
    "notebook_path",
    "path",
    "filePath",
    "notebookPath",
];

/// Commands that remove or move what they name, so naming a folder that
/// holds a protected path is enough to change it.
const REMOVERS: &[&str] = &["rm", "rmdir", "mv", "unlink", "trash", "srm", "shred"];

/// Why `path` may not be changed, for any route (Telchar's own tools say
/// this; Claude Code's get [`reason`]).
pub fn protected_reason(path: &Path) -> String {
    format!(
        "{} is protected: it's one of Telchar's hosting files no agent may change (D92), part of a headless agent (its folder or login service, D101), or a session's shared files (D105), even with approval.",
        path.display()
    )
}

/// Why reading `path` is refused: it's in another session's shared folder
/// (or the sessions' folder around them), which only its own session's
/// agent may read (D105).
pub fn private_reason(path: &Path) -> String {
    format!(
        "{} belongs to another Telchar session: only that session's agent may read its shared files (D105).",
        path.display()
    )
}

/// The message a denied Claude Code call gets.
pub fn reason(path: &Path) -> String {
    format!(
        "Telchar denied this: {} Whatever the Claude Code permission settings allow.",
        protected_reason(path)
    )
}

impl Guard {
    /// From [`telchar_core::host::protected_paths`]-style entries (see the
    /// module docs for their forms).
    pub fn new(entries: &[String], home: Option<PathBuf>) -> Guard {
        let mut protected: Vec<Protected> = Vec::new();
        let mut open: Vec<(PathBuf, PathBuf)> = Vec::new();
        let mut open_any: Vec<(PathBuf, PathBuf, PathBuf)> = Vec::new();
        let mut private: Vec<(PathBuf, PathBuf)> = Vec::new();
        let mut readable: Vec<(PathBuf, PathBuf)> = Vec::new();
        for e in entries {
            if let Some(rest) = e.strip_prefix('?') {
                let (list, rest) = match rest.strip_prefix('!') {
                    Some(r) => (&mut readable, r),
                    None => (&mut private, rest),
                };
                let p = rest.strip_suffix("/*").unwrap_or(rest);
                if p.is_empty() || p.contains('*') || !Path::new(p).is_absolute() {
                    continue;
                }
                let written = normalize(Path::new(p));
                let real = real(&written);
                if !list.iter().any(|(w, _)| *w == written) {
                    list.push((written, real));
                }
                continue;
            }
            if let Some(rest) = e.strip_prefix('!') {
                let p = rest.strip_suffix("/*").unwrap_or(rest);
                if let Some((dir, path)) = p.split_once("/*/") {
                    if dir.contains('*')
                        || path.contains('*')
                        || path.is_empty()
                        || !Path::new(dir).is_absolute()
                        || Path::new(path).is_absolute()
                    {
                        continue;
                    }
                    let written = normalize(Path::new(dir));
                    let real = real(&written);
                    let path = PathBuf::from(path);
                    if path
                        .components()
                        .any(|c| !matches!(c, Component::Normal(_)))
                    {
                        continue;
                    }
                    if !open_any.iter().any(|(w, _, p)| *w == written && *p == path) {
                        open_any.push((written, real, path));
                    }
                    continue;
                }
                if p.is_empty() || p.contains('*') {
                    continue;
                }
                let written = normalize(Path::new(p));
                let real = real(&written);
                if !open.iter().any(|(w, _)| *w == written) {
                    open.push((written, real));
                }
                continue;
            }
            let (path, cover) = match e.strip_suffix("/*") {
                Some(p) => (p.to_string(), Cover::Tree),
                None => match e.rsplit_once('/') {
                    Some((dir, name)) if name.contains('*') => {
                        (dir.to_string(), Cover::Names(name.to_string()))
                    }
                    _ => (e.clone(), Cover::Path),
                },
            };
            // A wildcard anywhere else isn't a form this guard reads.
            if path.is_empty() || path.contains('*') {
                continue;
            }
            let written = normalize(Path::new(&path));
            let real = real(&written);
            let same = protected.iter_mut().find(|p| {
                p.written == written
                    && match (&p.cover, &cover) {
                        (Cover::Names(a), Cover::Names(b)) => a == b,
                        (Cover::Names(_), _) | (_, Cover::Names(_)) => false,
                        _ => true,
                    }
            });
            match same {
                Some(p) => {
                    if cover == Cover::Tree {
                        p.cover = Cover::Tree;
                    }
                }
                None => protected.push(Protected {
                    written,
                    real,
                    cover,
                }),
            }
        }
        Guard {
            protected,
            open,
            open_any,
            private,
            readable,
            home,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.protected.is_empty() && self.private.is_empty()
    }

    /// The private folder `path` (absolute, normalized) is in, if any: as
    /// written or with symlinks resolved, either spelling in a private
    /// folder and outside every private carve-out.
    fn private_hit(&self, path: &Path) -> Option<PathBuf> {
        if self.private.is_empty() {
            return None;
        }
        let real = real(path);
        let opened = |c: &Path| {
            self.readable
                .iter()
                .any(|(w, r)| c.starts_with(w) || c.starts_with(r))
        };
        let hit = [path, real.as_path()].into_iter().find_map(|c| {
            if opened(c) {
                return None;
            }
            self.private
                .iter()
                .find(|(w, r)| c.starts_with(w) || c.starts_with(r))
                .map(|_| c.to_path_buf())
        });
        hit
    }

    /// Why reading `path` (absolute) is refused, if it's private: for
    /// Telchar's own permission gate.
    pub fn reads_private(&self, path: &Path) -> Option<String> {
        if !path.is_absolute() {
            return None;
        }
        self.private_hit(&normalize(path))
            .map(|p| private_reason(&p))
    }

    /// Whether a search walking folder `dir` (absolute) may skip it whole:
    /// it's private and holds no private carve-out (a search from a parent
    /// folder then never reads or lists another session's bucket).
    pub fn prunes(&self, dir: &Path) -> bool {
        if !dir.is_absolute() || self.reads_private(dir).is_none() {
            return false;
        }
        let p = normalize(dir);
        let real = real(&p);
        !self.readable.iter().any(|(w, r)| {
            [w, r]
                .iter()
                .any(|c| c.starts_with(&p) || c.starts_with(&real))
        })
    }

    /// Whether `path` (absolute) is inside a private carve-out (the folder
    /// itself included), under every spelling: a read Telchar allows
    /// without asking.
    pub fn in_readable(&self, path: &Path) -> bool {
        if !path.is_absolute() || self.readable.is_empty() {
            return false;
        }
        let p = normalize(path);
        let real = real(&p);
        [p.as_path(), real.as_path()].iter().all(|c| {
            self.readable
                .iter()
                .any(|(w, r)| c.starts_with(w) || c.starts_with(r))
        })
    }

    /// The private paths a call names, for any tool (reading ones too):
    /// its path arguments and every path-like string in its input.
    fn check_private(&self, input: &Value, cwd: &Path) -> Option<String> {
        if self.private.is_empty() {
            return None;
        }
        let mut strings = Vec::new();
        collect_strings(input, &mut strings, 0);
        strings.into_iter().find_map(|s| {
            if !path_like(s) {
                return None;
            }
            let p = self.resolve(s, cwd)?;
            self.private_hit(&p)
                .or_else(|| self.glob_reaches_private(&p))
                .map(|p| format!("Telchar denied this: {}", private_reason(&p)))
        })
    }

    /// Why searching from folder `base` (absolute, normalized) is refused:
    /// it's a private folder's parent folder, or a folder between that
    /// parent and the private folder, or the private folder itself.
    /// Searches from further up aren't refused.
    pub fn search_refusal(&self, base: &Path) -> Option<String> {
        let real_base = real(base);
        for (w, r) in &self.private {
            for root in [w, r] {
                let Some(parent) = root.parent() else {
                    continue;
                };
                for b in [base, real_base.as_path()] {
                    if root.starts_with(b) && b.starts_with(parent) {
                        return Some(format!(
                            "Telchar denied this: {} holds other Telchar sessions' private files; search a folder inside it, or outside Telchar's data folder (D105).",
                            b.display()
                        ));
                    }
                }
            }
        }
        None
    }

    /// The private folder a glob `pattern` (absolute, normalized) could
    /// match a path in, outside every private carve-out: compared part by
    /// part with each private folder, where a part with `*`, `?` or `[`
    /// matches as a shell pattern and `**` matches any number of parts.
    /// `None` for a pattern without glob characters (see
    /// [`Guard::private_hit`] for those).
    pub fn glob_reaches_private(&self, pattern: &Path) -> Option<PathBuf> {
        let text = pattern.display().to_string();
        if self.private.is_empty() || !has_glob(&text) {
            return None;
        }
        let parts: Vec<String> = parts_of(pattern);
        for (w, r) in &self.private {
            for root in [w, r] {
                let rp = parts_of(root);
                if !reaches_inside(&parts, &rp) {
                    continue;
                }
                // Inside the private folder: only a pattern held to a
                // carve-out by literal parts stays allowed.
                let held = self.readable.iter().any(|(cw, cr)| {
                    [cw, cr].iter().any(|carve| {
                        let cp = parts_of(carve);
                        cp.len() > rp.len()
                            && cp.starts_with(&rp)
                            && parts.len() > cp.len()
                            && (rp.len()..cp.len())
                                .all(|i| !has_glob(&parts[i]) && parts[i] == cp[i])
                    })
                });
                if !held {
                    return Some(root.clone());
                }
            }
        }
        None
    }

    /// Whether `c` (absolute, normalized) is inside a carve-out.
    fn opened(&self, c: &Path) -> bool {
        self.open
            .iter()
            .any(|(w, r)| [w, r].iter().any(|b| c.starts_with(b) && c != b.as_path()))
            || self.open_any.iter().any(|(w, r, path)| {
                [w, r].iter().any(|b| {
                    let Ok(rest) = c.strip_prefix(b) else {
                        return false;
                    };
                    let mut parts = rest.components();
                    matches!(parts.next(), Some(Component::Normal(_)))
                        && parts.as_path().starts_with(path)
                        && parts.as_path() != path.as_path()
                })
            })
    }

    /// The protected entry `c` itself is or lies in, judged by this one
    /// spelling of it.
    fn covering(&self, c: &Path) -> Option<&Protected> {
        self.protected.iter().find(|p| {
            [&p.written, &p.real].iter().any(|base| match &p.cover {
                Cover::Path => c == base.as_path(),
                Cover::Tree => c == base.as_path() || (c.starts_with(base) && !self.opened(c)),
                Cover::Names(pattern) => {
                    c.parent() == Some(base.as_path())
                        && c.file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| glob(pattern, n))
                }
            })
        })
    }

    /// The protected entry `path` (already absolute and normalized) is or
    /// lies in, if any: as written, or with symlinks resolved.
    fn hit(&self, path: &Path) -> Option<&Protected> {
        let real = real(path);
        self.covering(path).or_else(|| self.covering(&real))
    }

    /// Whether `path` (absolute, normalized) holds a protected path.
    fn holds(&self, path: &Path) -> Option<&Protected> {
        let real = real(path);
        self.protected.iter().find(|p| {
            [&p.written, &p.real].iter().any(|base| {
                [path, real.as_path()].iter().any(|c| match p.cover {
                    // Removing the folder removes the files it names.
                    Cover::Names(_) => base.starts_with(c),
                    _ => base.starts_with(c) && base.as_path() != *c,
                })
            })
        })
    }

    /// Why a change to `path` (absolute) is refused, if it is protected:
    /// for Telchar's own permission gate.
    pub fn protects(&self, path: &Path) -> Option<String> {
        if self.is_empty() || !path.is_absolute() {
            return None;
        }
        let p = normalize(path);
        self.hit(&p).map(|_| protected_reason(&p))
    }

    /// Why letting commands write anywhere in `folder` (absolute) is
    /// refused: it is protected, or holds something protected.
    pub fn protects_folder(&self, folder: &Path) -> Option<String> {
        if self.is_empty() || !folder.is_absolute() {
            return None;
        }
        let p = normalize(folder);
        self.hit(&p)
            .or_else(|| self.holds(&p))
            .map(|hit| protected_reason(&hit.written))
    }

    /// `raw` as Claude Code would use it from `cwd`.
    pub fn resolve(&self, raw: &str, cwd: &Path) -> Option<PathBuf> {
        let raw = raw.trim();
        let raw = raw.strip_prefix("file://").unwrap_or(raw);
        if raw.is_empty() || raw.contains("://") {
            return None;
        }
        let home = self.home.as_deref();
        let expanded = if raw == "~" {
            home?.to_path_buf()
        } else if let Some(rest) = raw.strip_prefix("~/") {
            home?.join(rest)
        } else if let Some(rest) = raw
            .strip_prefix("$HOME/")
            .or_else(|| raw.strip_prefix("${HOME}/"))
        {
            home?.join(rest)
        } else if raw == "$HOME" || raw == "${HOME}" {
            home?.to_path_buf()
        } else {
            PathBuf::from(raw)
        };
        let absolute = if expanded.is_absolute() {
            expanded
        } else {
            cwd.join(expanded)
        };
        Some(normalize(&absolute))
    }

    /// Why a call to `tool` with `input`, made from `cwd`, must not run;
    /// `None` when it may.
    pub fn check(&self, tool: &str, input: &Value, cwd: &Path) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        if SHELLS.contains(&tool) {
            return input["command"]
                .as_str()
                .and_then(|c| self.check_command(c, cwd));
        }
        if let Some(why) = self.check_private(input, cwd) {
            return Some(why);
        }
        if SEARCHES.contains(&tool) {
            let base = input["path"]
                .as_str()
                .and_then(|p| self.resolve(p, cwd))
                .unwrap_or_else(|| normalize(cwd));
            if let Some(why) = self.search_refusal(&base) {
                return Some(why);
            }
            // A pattern is relative to the folder searched.
            for key in ["pattern", "glob"] {
                if let Some(pat) = input[key].as_str().filter(|p| has_glob(p)) {
                    if let Some(c) = self.resolve(pat, &base) {
                        if let Some(p) = self.glob_reaches_private(&c) {
                            return Some(format!("Telchar denied this: {}", private_reason(&p)));
                        }
                    }
                }
            }
        }
        if READS.contains(&tool) {
            return None;
        }
        // Built-in file tools by their path; MCP and unknown tools by any
        // path-like string anywhere in their input.
        for key in PATH_KEYS {
            if let Some(p) = input[*key].as_str() {
                if let Some(p) = self.resolve(p, cwd).filter(|p| self.hit(p).is_some()) {
                    return Some(reason(&p));
                }
            }
        }
        let mut strings = Vec::new();
        collect_strings(input, &mut strings, 0);
        for s in strings {
            if !path_like(s) {
                continue;
            }
            if let Some(p) = self.resolve(s, cwd).filter(|p| self.hit(p).is_some()) {
                return Some(reason(&p));
            }
        }
        None
    }

    /// Why a shell command must not run: it names a protected path (or,
    /// for a command that removes or moves what it names, a folder holding
    /// one). Best effort: `cd` is followed, quotes and redirections are
    /// read through, and a command built at run time is not seen.
    pub fn check_command(&self, command: &str, cwd: &Path) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let mut dir = cwd.to_path_buf();
        let words = words(command);
        let removes = words.iter().any(|w| {
            let base = w.rsplit('/').next().unwrap_or(w);
            REMOVERS.contains(&base)
        });
        let mut after_cd = false;
        // A `cd` to a folder the text doesn't say (`cd "$d"`): relative
        // globs after it are judged as if run in each private folder's
        // parent (Telchar's data folder, for the buckets).
        let mut lost = false;
        for w in &words {
            if w == "cd" || w == "pushd" {
                after_cd = true;
                continue;
            }
            if w.starts_with('-') && !after_cd {
                // `--file=/x` is split at `=` below.
                continue;
            }
            let candidate = self.resolve(w, &dir);
            if after_cd {
                after_cd = false;
                let expands = w.contains('`')
                    || (w.contains('$') && !w.starts_with("$HOME") && !w.starts_with("${HOME}"));
                if expands {
                    lost = true;
                    continue;
                }
                if let Some(c) = &candidate {
                    dir = c.clone();
                }
            }
            if lost && has_glob(w) && !Path::new(w).is_absolute() && !w.starts_with(['~', '$']) {
                for (pw, pr) in &self.private {
                    for root in [pw, pr] {
                        let Some(parent) = root.parent() else {
                            continue;
                        };
                        if let Some(p) = self.glob_reaches_private(&normalize(&parent.join(w))) {
                            return Some(format!("Telchar denied this: {}", private_reason(&p)));
                        }
                    }
                }
            }
            let Some(c) = candidate else { continue };
            if self.hit(&c).is_some() {
                return Some(reason(&c));
            }
            if let Some(p) = self
                .private_hit(&c)
                .or_else(|| self.glob_reaches_private(&c))
            {
                return Some(format!("Telchar denied this: {}", private_reason(&p)));
            }
            let named = w.contains('/') || w.starts_with('~') || w.starts_with('$') || w == ".";
            if removes && named {
                if let Some(hit) = self.holds(&c) {
                    return Some(reason(&hit.written));
                }
            }
        }
        // A private folder written out anywhere: whatever path the text
        // goes on to name in it.
        for (w, r) in &self.private {
            for form in [w, r] {
                for text in self.spellings(form) {
                    for (at, _) in command.match_indices(&text) {
                        let rest = &command[at..];
                        let end = rest
                            .find(|c: char| c.is_whitespace() || DELIMITERS.contains(&c))
                            .unwrap_or(rest.len());
                        let token = &rest[..end];
                        let after = token[text.len()..].chars().next();
                        if after.is_some_and(|c| c != '/') {
                            continue;
                        }
                        if let Some(p) = self.resolve(token, cwd).and_then(|c| self.private_hit(&c))
                        {
                            return Some(format!("Telchar denied this: {}", private_reason(&p)));
                        }
                    }
                }
            }
        }
        // A protected path written out in full anywhere (inside a longer
        // word, a heredoc, a script passed to an interpreter).
        for p in &self.protected {
            for form in [&p.written, &p.real] {
                let mut texts = vec![form.display().to_string()];
                if let Some(rel) = self.home.as_deref().and_then(|h| form.strip_prefix(h).ok()) {
                    let rel = rel.display().to_string();
                    if !rel.is_empty() {
                        for prefix in ["~/", "$HOME/", "${HOME}/"] {
                            texts.push(format!("{prefix}{rel}"));
                        }
                    }
                }
                for text in texts {
                    if text.len() > 1 {
                        if let Some(at) = self.mentions(command, &text, p, cwd) {
                            return Some(reason(&at));
                        }
                    }
                }
            }
        }
        None
    }

    /// `form` as a command may write it: in full, and from the home folder
    /// (`~/`, `$HOME/`, `${HOME}/`).
    fn spellings(&self, form: &Path) -> Vec<String> {
        let mut texts = vec![form.display().to_string()];
        if let Some(rel) = self.home.as_deref().and_then(|h| form.strip_prefix(h).ok()) {
            let rel = rel.display().to_string();
            if !rel.is_empty() {
                for prefix in ["~/", "$HOME/", "${HOME}/"] {
                    texts.push(format!("{prefix}{rel}"));
                }
            }
        }
        texts.retain(|t| t.len() > 1);
        texts
    }

    /// Whether `command` names `text` (a spelling of `p`'s path) as a
    /// whole path: not as the start of a longer name (`hosting.json.bak`),
    /// and going on into it only where `p` protects what's inside (a
    /// carve-out's contents and names `p`'s pattern doesn't match aren't
    /// protected). The protected path named.
    fn mentions(&self, command: &str, text: &str, p: &Protected, cwd: &Path) -> Option<PathBuf> {
        command.match_indices(text).find_map(|(at, _)| {
            let after = &command[at + text.len()..];
            match after.chars().next() {
                None => (!matches!(p.cover, Cover::Names(_))).then(|| p.written.clone()),
                Some('/') if p.cover != Cover::Path => {
                    let end = after
                        .find(|c: char| c.is_whitespace() || DELIMITERS.contains(&c))
                        .unwrap_or(after.len());
                    let token = &command[at..at + text.len() + end];
                    let c = self.resolve(token, cwd)?;
                    self.hit(&c).is_some().then_some(c)
                }
                Some('/') => None,
                Some(c) if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') => None,
                Some(_) => (!matches!(p.cover, Cover::Names(_))).then(|| p.written.clone()),
            }
        })
    }
}

/// Whether `s` has a shell pattern's characters.
fn has_glob(s: &str) -> bool {
    s.contains(['*', '?', '['])
}

/// The normal parts of an absolute path, as text (`/` is none).
fn parts_of(p: &Path) -> Vec<String> {
    p.components()
        .filter_map(|c| match c {
            Component::Normal(n) => Some(n.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect()
}

/// Whether pattern parts `pat` could match a path strictly inside the
/// folder whose parts are `root`.
fn reaches_inside(pat: &[String], root: &[String]) -> bool {
    match (pat.first(), root.first()) {
        // `**` matches no parts or more: skip it, or let it take one.
        (Some(p), _) if p == "**" => {
            reaches_inside(&pat[1..], root)
                || (!root.is_empty() && reaches_inside(pat, &root[1..]))
                || root.is_empty()
        }
        // Past the folder, with a part left: inside it.
        (Some(_), None) => true,
        (None, _) => false,
        (Some(p), Some(r)) => part_matches(p, r) && reaches_inside(&pat[1..], &root[1..]),
    }
}

/// Whether one path part `name` matches shell pattern part `pat`: `*`
/// any run of characters, `?` any one, `[…]` one of a set (`!` or `^`
/// negating it, `a-z` a range).
fn part_matches(pat: &str, name: &str) -> bool {
    fn go(p: &[char], n: &[char], depth: usize) -> bool {
        if depth > 64 {
            // Pathological patterns: assume they match.
            return true;
        }
        match p.first() {
            None => n.is_empty(),
            Some('*') => (0..=n.len()).any(|i| go(&p[1..], &n[i..], depth + 1)),
            Some('?') => !n.is_empty() && go(&p[1..], &n[1..], depth + 1),
            Some('[') => {
                let Some(end) = p.iter().skip(1).position(|&c| c == ']').map(|i| i + 1) else {
                    return n.first() == Some(&'[') && go(&p[1..], &n[1..], depth + 1);
                };
                let Some(&c) = n.first() else { return false };
                let mut set = &p[1..end];
                let negate = matches!(set.first(), Some('!') | Some('^'));
                if negate {
                    set = &set[1..];
                }
                let mut hit = false;
                let mut i = 0;
                while i < set.len() {
                    if i + 2 < set.len() && set[i + 1] == '-' {
                        hit |= set[i] <= c && c <= set[i + 2];
                        i += 3;
                    } else {
                        hit |= set[i] == c;
                        i += 1;
                    }
                }
                hit != negate && go(&p[end + 1..], &n[1..], depth + 1)
            }
            Some(&x) => n.first() == Some(&x) && go(&p[1..], &n[1..], depth + 1),
        }
    }
    let (p, n): (Vec<char>, Vec<char>) = (pat.chars().collect(), name.chars().collect());
    // Long or many-starred patterns: assume they match, rather than
    // spend long matching them.
    if p.len() > 256 || n.len() > 1024 || p.iter().filter(|&&c| c == '*').count() > 8 {
        return true;
    }
    go(&p, &n, 0)
}

/// What ends a path written in a command line.
const DELIMITERS: &[char] = &[
    '\'', '"', '`', ';', '|', '&', '<', '>', '(', ')', '{', '}', ',', '=', '\\',
];

/// Whether `name` matches `pattern`, where `*` is any run of characters.
fn glob(pattern: &str, name: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == name;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !name.starts_with(first) || name.len() < first.len() + last.len() || !name.ends_with(last) {
        return false;
    }
    let mut rest = &name[first.len()..name.len() - last.len()];
    for mid in &parts[1..parts.len() - 1] {
        match rest.find(mid) {
            Some(i) => rest = &rest[i + mid.len()..],
            None => return false,
        }
    }
    true
}

/// The words of a command line, split at blanks, quotes, operators,
/// redirections and `=`, so `>~/x`, `"a b"/c` and `--out=/x` each give
/// their path.
fn words(command: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in command.chars() {
        match c {
            ' ' | '\t' | '\n' | '\r' | ';' | '|' | '&' | '<' | '>' | '(' | ')' | '{' | '}'
            | '`' | '=' | ',' => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            '\'' | '"' | '\\' => {}
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// A string that could be a path: no blanks, and absolute, home-relative,
/// explicitly relative, or with a folder in it.
fn path_like(s: &str) -> bool {
    let s = s.trim();
    if s.is_empty() || s.len() > 4096 || s.chars().any(char::is_whitespace) {
        return false;
    }
    if s.starts_with("file://") {
        return true;
    }
    if s.contains("://") {
        return false;
    }
    s.starts_with('/')
        || s.starts_with('~')
        || s.starts_with("$HOME")
        || s.starts_with("${HOME}")
        || s.starts_with("./")
        || s.starts_with("../")
        || s.contains('/')
}

/// Every string in `v`, to a bounded depth.
fn collect_strings<'a>(v: &'a Value, out: &mut Vec<&'a str>, depth: usize) {
    if depth > 32 || out.len() > 10_000 {
        return;
    }
    match v {
        Value::String(s) => out.push(s),
        Value::Array(a) => a.iter().for_each(|x| collect_strings(x, out, depth + 1)),
        Value::Object(o) => o.values().for_each(|x| collect_strings(x, out, depth + 1)),
        _ => {}
    }
}

/// `.` and `..` resolved without touching the disk.
pub fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(c);
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// `path` with symlinks followed as far as it exists: the longest existing
/// ancestor resolved, the rest appended.
pub fn real(path: &Path) -> PathBuf {
    if let Ok(r) = path.canonicalize() {
        return r;
    }
    let mut rest = Vec::new();
    let mut at = path;
    while let Some(parent) = at.parent() {
        if let Some(name) = at.file_name() {
            rest.push(name.to_os_string());
        }
        if let Ok(r) = parent.canonicalize() {
            let mut out = r;
            for n in rest.iter().rev() {
                out.push(n);
            }
            return out;
        }
        at = parent;
    }
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Fixture {
        _dir: tempfile::TempDir,
        root: PathBuf,
        home: PathBuf,
        guard: Guard,
        hosting: PathBuf,
        host_dir: PathBuf,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let home = root.join("home");
        let data = home.join(".local/share/telchar");
        let host_dir = data.join("host");
        std::fs::create_dir_all(&host_dir).unwrap();
        let hosting = data.join("hosting.json");
        std::fs::write(&hosting, "{}").unwrap();
        std::fs::create_dir_all(root.join("work")).unwrap();
        let entries = vec![
            hosting.display().to_string(),
            host_dir.display().to_string(),
            format!("{}/*", host_dir.display()),
        ];
        let guard = Guard::new(&entries, Some(home.clone()));
        Fixture {
            _dir: dir,
            root,
            home,
            guard,
            hosting,
            host_dir,
        }
    }

    #[test]
    fn file_tools_are_denied_each_protected_path_and_allowed_others() {
        let f = fixture();
        let cwd = f.root.join("work");
        for tool in ["Edit", "Write", "MultiEdit", "NotebookEdit"] {
            for key in ["file_path", "notebook_path"] {
                let input = json!({key: f.hosting.display().to_string()});
                assert!(f.guard.check(tool, &input, &cwd).is_some(), "{tool} {key}");
                let inside = f.host_dir.join("sessions.json").display().to_string();
                assert!(f.guard.check(tool, &json!({key: inside}), &cwd).is_some());
                let folder = f.host_dir.display().to_string();
                assert!(f.guard.check(tool, &json!({key: folder}), &cwd).is_some());
                let other = cwd.join("src/main.rs").display().to_string();
                assert!(f.guard.check(tool, &json!({key: other}), &cwd).is_none());
            }
        }
    }

    #[test]
    fn home_relative_and_relative_forms_are_resolved() {
        let f = fixture();
        let input = json!({"file_path": "~/.local/share/telchar/hosting.json"});
        assert!(f.guard.check("Write", &input, &f.root).is_some());
        let input = json!({"file_path": "$HOME/.local/share/telchar/host/x"});
        assert!(f.guard.check("Write", &input, &f.root).is_some());
        // Relative to the call's folder, through `..`.
        let cwd = f.home.join(".local/share/telchar/host");
        let input = json!({"file_path": "../hosting.json"});
        assert!(f.guard.check("Edit", &input, &cwd).is_some());
        let input = json!({"file_path": "./a/../../hosting.json"});
        assert!(f.guard.check("Edit", &input, &cwd).is_some());
        // A sibling with a similar name is not protected.
        let input = json!({"file_path": "../hosting.json.bak"});
        assert!(f.guard.check("Edit", &input, &cwd).is_none());
        let input = json!({"file_path": "../hostess/x"});
        assert!(f.guard.check("Edit", &input, &cwd).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_to_protected_files_and_through_protected_folders_are_caught() {
        let f = fixture();
        let work = f.root.join("work");
        std::os::unix::fs::symlink(&f.hosting, work.join("innocent.json")).unwrap();
        std::os::unix::fs::symlink(&f.host_dir, work.join("dir")).unwrap();
        let input = json!({"file_path": work.join("innocent.json").display().to_string()});
        assert!(f.guard.check("Write", &input, &work).is_some());
        let input = json!({"file_path": "dir/new-file"});
        assert!(f.guard.check("Write", &input, &work).is_some());
        assert!(f
            .guard
            .check("Bash", &json!({"command": "echo x > innocent.json"}), &work)
            .is_some());
        // A link to an unrelated file is fine.
        std::fs::write(work.join("real.txt"), "").unwrap();
        std::os::unix::fs::symlink(work.join("real.txt"), work.join("link.txt")).unwrap();
        let input = json!({"file_path": work.join("link.txt").display().to_string()});
        assert!(f.guard.check("Write", &input, &work).is_none());
    }

    #[test]
    fn shell_commands_naming_a_protected_path_are_denied() {
        let f = fixture();
        let work = f.root.join("work");
        let h = f.hosting.display().to_string();
        let denied = [
            format!("echo '{{}}' > {h}"),
            format!("cat x >>{h}"),
            "rm ~/.local/share/telchar/hosting.json".to_string(),
            "cp evil \"$HOME/.local/share/telchar/hosting.json\"".to_string(),
            "cd ~/.local/share/telchar && echo x > hosting.json".to_string(),
            "cd ~/.local/share/telchar/host; touch new".to_string(),
            format!("python3 -c 'open(\"{h}\",\"w\")'"),
            format!("sed -i s/a/b/ --in-place={h}"),
            "rm -rf ~/.local/share/telchar".to_string(),
            "mv ~/.local/share telchar-old".to_string(),
        ];
        for c in &denied {
            assert!(
                f.guard
                    .check("Bash", &json!({"command": c}), &work)
                    .is_some(),
                "{c}"
            );
            assert!(f.guard.check_command(c, &work).is_some(), "{c}");
        }
        let allowed = [
            "cargo test",
            "ls ~",
            "cat ~/.local/share/telchar/other.json",
            "echo hosting.json",
            "git status && git diff",
            "cd ~/.local/share && ls",
            "",
        ];
        for c in allowed {
            assert!(
                f.guard
                    .check("Bash", &json!({"command": c}), &work)
                    .is_none(),
                "{c}"
            );
        }
    }

    #[test]
    fn mcp_arguments_with_path_like_strings_are_checked() {
        let f = fixture();
        let work = f.root.join("work");
        let input = json!({"target": {"files": ["a.txt", "~/.local/share/telchar/hosting.json"]}});
        assert!(f
            .guard
            .check("mcp__fs__write_file", &input, &work)
            .is_some());
        let input = json!({"uri": format!("file://{}", f.hosting.display())});
        assert!(f
            .guard
            .check("mcp__fs__write_file", &input, &work)
            .is_some());
        let input = json!({"text": "please do not touch hosting.json", "url": "https://example.test/host/x"});
        assert!(f
            .guard
            .check("mcp__fs__write_file", &input, &work)
            .is_none());
    }

    #[test]
    fn reading_tools_are_never_denied() {
        let f = fixture();
        let h = f.hosting.display().to_string();
        for tool in ["Read", "Grep", "Glob", "WebFetch", "Task"] {
            let input = json!({"file_path": h, "path": h, "prompt": h});
            assert!(f.guard.check(tool, &input, &f.root).is_none(), "{tool}");
        }
    }

    #[test]
    fn an_empty_guard_allows_everything() {
        let g = Guard::new(&[], None);
        assert!(g
            .check("Write", &json!({"file_path": "/x"}), Path::new("/"))
            .is_none());
        assert!(g.check_command("rm -rf /", Path::new("/")).is_none());
    }

    #[test]
    fn hostile_inputs_neither_panic_nor_hang() {
        let f = fixture();
        let deep = (0..200).fold(json!("~/.local/share/telchar/hosting.json"), |v, _| {
            json!([v])
        });
        let started = std::time::Instant::now();
        let _ = f.guard.check("mcp__x__y", &deep, &f.root);
        let wide = json!((0..20_000).map(|i| format!("/tmp/{i}")).collect::<Vec<_>>());
        let _ = f.guard.check("mcp__x__y", &wide, &f.root);
        let long = "a/".repeat(50_000);
        let _ = f.guard.check_command(&long, &f.root);
        for weird in [
            "~", "~user/x", "$HOME", "..", "/", "\u{0}", "file://", "C:\\x",
        ] {
            let _ = f
                .guard
                .check("Write", &json!({"file_path": weird}), &f.root);
            let _ = f.guard.check_command(weird, &f.root);
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
    }

    /// Bounded property: for any file name, the protected file under a
    /// folder of that name is denied in every written form, and a sibling
    /// file of that name is not.
    #[test]
    fn property_every_written_form_of_a_protected_file_is_denied() {
        let f = fixture();
        let names = [
            "a",
            "b.c",
            "with space",
            "日本",
            "x-y_z",
            "...dots",
            "UPPER",
        ];
        let protected = f.hosting.display().to_string();
        for (i, n) in names.iter().enumerate() {
            let cwd = f.root.join(format!("w{i}")).join(n);
            std::fs::create_dir_all(&cwd).unwrap();
            let up = cwd
                .strip_prefix(&f.root)
                .unwrap()
                .components()
                .map(|_| "..")
                .collect::<Vec<_>>()
                .join("/");
            let rel_to_root = f
                .hosting
                .strip_prefix(&f.root)
                .unwrap()
                .display()
                .to_string();
            let forms = [
                protected.clone(),
                format!("{up}/{rel_to_root}"),
                "~/.local/share/telchar/hosting.json".to_string(),
                "~/.local/share/telchar/./host/../hosting.json".to_string(),
            ];
            for form in forms {
                assert!(
                    f.guard
                        .check("Write", &json!({"file_path": form}), &cwd)
                        .is_some(),
                    "{form} from {}",
                    cwd.display()
                );
            }
            let sibling = cwd.join(n).display().to_string();
            assert!(f
                .guard
                .check("Write", &json!({"file_path": sibling}), &cwd)
                .is_none());
        }
    }
    /// The headless agents' entries (D101): the whole `agents/` tree, the
    /// carve-outs where each agent works, and the login services by name.
    struct Agents {
        _dir: tempfile::TempDir,
        root: PathBuf,
        agents: PathBuf,
        services: PathBuf,
        guard: Guard,
    }

    fn agents_fixture() -> Agents {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let home = root.join("home");
        let agents = home.join(".local/share/telchar/agents");
        for sub in ["home/.gnupg", "secrets", "workspace", "worktrees/t1"] {
            std::fs::create_dir_all(agents.join("a").join(sub)).unwrap();
        }
        std::fs::write(agents.join("a/agent.json"), "{}").unwrap();
        let services = home.join("Library/LaunchAgents");
        std::fs::create_dir_all(&services).unwrap();
        let a = agents.display().to_string();
        let entries = vec![
            a.clone(),
            format!("{a}/*"),
            format!("!{a}/a/workspace/*"),
            format!("!{a}/a/worktrees/*"),
            format!(
                "{}/com.skepticdogsoftware.telchar.agent.*.plist",
                services.display()
            ),
        ];
        let guard = Guard::new(&entries, Some(home));
        Agents {
            _dir: dir,
            root,
            agents,
            services,
            guard,
        }
    }

    #[test]
    fn an_agents_saved_answers_home_and_secrets_are_denied_and_its_work_folders_are_not() {
        let f = agents_fixture();
        let a = f.agents.join("a");
        for denied in [
            a.join("agent.json"),
            a.join("home/.gitconfig"),
            a.join("home/.config/telchar/telchar.json"),
            a.join("home/.gnupg/private-keys-v1.d/x.key"),
            a.join("secrets/key"),
            a.join("agent.log"),
            f.agents.join("new-agent/agent.json"),
            // The work folders themselves (removing them) are protected.
            a.join("workspace"),
            a.join("worktrees"),
            a.clone(),
            f.agents.clone(),
        ] {
            let input = json!({"file_path": denied.display().to_string()});
            for tool in [
                "Write",
                "Edit",
                "MultiEdit",
                "NotebookEdit",
                "mcp__fs__write",
            ] {
                assert!(
                    f.guard.check(tool, &input, &f.root).is_some(),
                    "{tool} {}",
                    denied.display()
                );
            }
            assert!(f.guard.protects(&denied).is_some(), "{}", denied.display());
        }
        for allowed in [
            a.join("workspace/notes.md"),
            a.join("worktrees/t1/src/main.rs"),
            a.join("worktrees/t2"),
        ] {
            let input = json!({"file_path": allowed.display().to_string()});
            assert!(
                f.guard.check("Write", &input, &f.root).is_none(),
                "{}",
                allowed.display()
            );
            assert!(f.guard.protects(&allowed).is_none());
        }
    }

    #[test]
    fn the_agents_login_services_are_denied_by_name_and_other_launch_agents_are_not() {
        let f = agents_fixture();
        let s = &f.services;
        for name in [
            "com.skepticdogsoftware.telchar.agent.a.plist",
            "com.skepticdogsoftware.telchar.agent.someone-else.plist",
        ] {
            let p = s.join(name).display().to_string();
            assert!(f
                .guard
                .check("Write", &json!({"file_path": p}), &f.root)
                .is_some());
            assert!(f
                .guard
                .check_command(&format!("echo x > {p}"), &f.root)
                .is_some());
            assert!(f
                .guard
                .check_command(
                    "cp evil ~/Library/LaunchAgents/com.skepticdogsoftware.telchar.agent.a.plist",
                    &f.root
                )
                .is_some());
        }
        for name in [
            "com.example.other.plist",
            "com.skepticdogsoftware.telchar.host.plist.bak",
        ] {
            let p = s.join(name).display().to_string();
            assert!(
                f.guard
                    .check("Write", &json!({"file_path": p}), &f.root)
                    .is_none(),
                "{p}"
            );
        }
        // Removing the folder removes them.
        assert!(f
            .guard
            .check_command("rm -rf ~/Library/LaunchAgents", &f.root)
            .is_some());
        assert!(f
            .guard
            .check_command("ls ~/Library/LaunchAgents", &f.root)
            .is_none());
    }

    #[test]
    fn shell_commands_in_an_agents_worktree_run_and_reaching_out_of_it_is_denied() {
        let f = agents_fixture();
        let wt = f.agents.join("a/worktrees/t1");
        let abs = wt.display().to_string();
        for ok in [
            "cargo test".to_string(),
            "echo x > src/lib.rs".to_string(),
            format!("cd {abs} && git status"),
            format!("echo x > {abs}/notes.md"),
            "rm -rf build".to_string(),
            format!("rm -rf {}", f.agents.join("a/worktrees/t2").display()),
        ] {
            assert!(f.guard.check_command(&ok, &wt).is_none(), "{ok}");
        }
        for denied in [
            "echo x > ../../agent.json".to_string(),
            "echo x >> ../../home/.gitconfig".to_string(),
            "cd ../.. && echo x > home/.config/telchar/telchar.json".to_string(),
            "rm -rf ../../..".to_string(),
            "rm -rf ../../worktrees".to_string(),
            "cp key ~/.local/share/telchar/agents/a/secrets/key".to_string(),
            format!("python3 -c 'open(\"{}/../../agent.json\",\"w\")'", abs),
            format!("echo x > {}/a/home/.gnupg/gpg.conf", f.agents.display()),
            "mkdir ~/.local/share/telchar/agents/evil".to_string(),
        ] {
            assert!(f.guard.check_command(&denied, &wt).is_some(), "{denied}");
        }
    }

    /// `!<dir>/*/<path>/*` carves `<path>` out of every folder in `dir`
    /// (#282: every agent's `workspace` and `worktrees`, one made later
    /// included), and nothing else: not the folders themselves, not their
    /// other files, and no other wildcard form.
    #[test]
    fn a_wildcard_carve_out_opens_every_agents_work() {
        let f = agents_fixture();
        let a = f.agents.display().to_string();
        let entries = vec![
            a.clone(),
            format!("{a}/*"),
            format!("!{a}/*/workspace/*"),
            format!("!{a}/*/worktrees/*"),
        ];
        let g = Guard::new(&entries, None);
        for agent in ["a", "made-later"] {
            let wt = f.agents.join(agent).join("worktrees/t1");
            std::fs::create_dir_all(&wt).unwrap();
            for ok in ["ls", "git status", "cargo test", "echo x > src/lib.rs"] {
                assert!(g.check_command(ok, &wt).is_none(), "{agent}: {ok}");
            }
            for open in ["workspace/x", "workspace/home/x", "worktrees/t1/x"] {
                let p = f.agents.join(agent).join(open);
                assert!(g.protects(&p).is_none(), "{}", p.display());
            }
            for shut in [
                "agent.json",
                "home/.gitconfig",
                "workspace",
                "worktrees",
                "secrets/workspace/x",
                "home/workspace/x",
            ] {
                let p = f.agents.join(agent).join(shut);
                assert!(g.protects(&p).is_some(), "{}", p.display());
            }
            assert!(g.check_command("rm -rf ../../worktrees", &wt).is_some());
            assert!(g.check_command("echo x > ../../agent.json", &wt).is_some());
        }
        // Deeper or shallower than one folder of `dir` isn't opened.
        for shut in ["workspace/x", "x/y/workspace/z"] {
            let p = f.agents.join(shut);
            assert!(g.protects(&p).is_some(), "{}", p.display());
        }
        // Other wildcard forms open nothing.
        for odd in [
            format!("!{a}/*/*/workspace/*"),
            format!("!{a}/a*/workspace/*"),
            format!("!{a}/*/work*/*"),
            format!("!{a}/*/../a/workspace/*"),
            format!("!{a}/*//*"),
            "!relative/*/workspace/*".to_string(),
        ] {
            let g = Guard::new(&[a.clone(), format!("{a}/*"), odd.clone()], None);
            let p = f.agents.join("a/workspace/x");
            assert!(g.protects(&p).is_some(), "{odd}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_in_a_work_folder_to_the_agents_home_is_caught() {
        let f = agents_fixture();
        let ws = f.agents.join("a/workspace");
        std::os::unix::fs::symlink(f.agents.join("a/home"), ws.join("h")).unwrap();
        std::os::unix::fs::symlink(f.agents.join("a/agent.json"), ws.join("answers")).unwrap();
        for p in ["h/.gitconfig", "answers"] {
            let input = json!({"file_path": p});
            assert!(f.guard.check("Write", &input, &ws).is_some(), "{p}");
            assert!(f.guard.protects(&ws.join(p)).is_some(), "{p}");
        }
        assert!(f
            .guard
            .check_command("echo x > h/.gitconfig", &ws)
            .is_some());
    }

    #[test]
    fn a_write_grant_for_a_folder_holding_a_protected_path_is_refused() {
        let f = agents_fixture();
        let data = f.agents.parent().unwrap();
        assert!(f.guard.protects_folder(data).is_some());
        assert!(f.guard.protects_folder(&f.agents.join("a/home")).is_some());
        assert!(f.guard.protects_folder(&f.services).is_some());
        assert!(f
            .guard
            .protects_folder(&f.agents.join("a/worktrees/t1"))
            .is_none());
        assert!(f.guard.protects_folder(&f.root.join("elsewhere")).is_none());
        // Relative paths aren't judged here.
        assert!(f.guard.protects(Path::new("agent.json")).is_none());
    }

    /// Bounded property: for generated agent names and file names, every
    /// file an agent's folder holds outside its work folders is denied,
    /// and every file inside them is allowed, whatever the spelling.
    #[test]
    fn property_agent_files_are_denied_and_work_files_allowed_in_every_spelling() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let home = root.join("home");
        let agents = home.join(".local/share/telchar/agents");
        let names = ["a", "b-2", "x9", "long-agent-name"];
        let files = ["f", "a.b", "-dash", ".hidden", "deep/er/file"];
        let mut entries = vec![
            agents.display().to_string(),
            format!("{}/*", agents.display()),
        ];
        for n in names {
            for w in ["workspace", "worktrees"] {
                std::fs::create_dir_all(agents.join(n).join(w)).unwrap();
                entries.push(format!("!{}/{n}/{w}/*", agents.display()));
            }
        }
        let g = Guard::new(&entries, Some(home.clone()));
        let cwd = root.clone();
        for n in names {
            for f in files {
                for sub in ["home", "secrets", "home/.gnupg", "home/.config/telchar"] {
                    let p = agents.join(n).join(sub).join(f);
                    let rel = p.strip_prefix(&home).unwrap().display().to_string();
                    for form in [
                        p.display().to_string(),
                        format!("~/{rel}"),
                        format!("$HOME/{rel}"),
                        format!("{}/{n}/workspace/../{sub}/{f}", agents.display()),
                    ] {
                        assert!(
                            g.check("Write", &json!({"file_path": form}), &cwd)
                                .is_some(),
                            "{form}"
                        );
                        assert!(
                            g.check_command(&format!("echo x > {form}"), &cwd).is_some(),
                            "{form}"
                        );
                    }
                }
                for w in ["workspace", "worktrees"] {
                    let p = agents.join(n).join(w).join(f);
                    let rel = p.strip_prefix(&home).unwrap().display().to_string();
                    for form in [p.display().to_string(), format!("~/{rel}")] {
                        assert!(
                            g.check("Write", &json!({"file_path": form}), &cwd)
                                .is_none(),
                            "{form}"
                        );
                        assert!(
                            g.check_command(&format!("echo x > {form}"), &cwd).is_none(),
                            "{form}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn file_name_patterns_match_only_whole_names() {
        assert!(glob("a.*.plist", "a.x.plist"));
        assert!(glob("a.*.plist", "a.x.y.plist"));
        assert!(!glob("a.*.plist", "a.plist"));
        assert!(!glob("a.*.plist", "a.x.plist.bak"));
        assert!(!glob("a.*.plist", "b.x.plist"));
        assert!(glob("telchar-agent-*.service", "telchar-agent-a.service"));
        assert!(!glob("telchar-agent-*.service", "telchar-host.service"));
        assert!(glob("x", "x") && !glob("x", "y"));
    }
}

#[cfg(test)]
mod private_tests {
    //! D105: the sessions' shared folders. Every session's folder is
    //! protected from changes; another session's can't even be read, by
    //! any tool or command; a session's own shared folder can be read.

    use super::*;
    use serde_json::json;

    struct World {
        _dir: tempfile::TempDir,
        home: PathBuf,
        root: PathBuf,
        work: PathBuf,
        guard: Guard,
    }

    fn world() -> World {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let home = base.join("home");
        let root = home.join(".local/share/telchar/sessions");
        for s in ["ses_a", "ses_b"] {
            std::fs::create_dir_all(root.join(s).join("shared")).unwrap();
            std::fs::write(root.join(s).join("shared/report.pdf"), "%PDF-").unwrap();
            std::fs::write(root.join(s).join("bucket.json"), "{}").unwrap();
        }
        let work = base.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let r = root.display().to_string();
        let entries = vec![
            r.clone(),
            format!("{r}/*"),
            format!("?{r}/*"),
            format!("?!{r}/ses_a/shared/*"),
        ];
        let guard = Guard::new(&entries, Some(home.clone()));
        World {
            _dir: dir,
            home,
            root,
            work,
            guard,
        }
    }

    fn s(p: &Path) -> String {
        p.display().to_string()
    }

    #[test]
    fn another_sessions_folder_is_refused_to_every_tool_reading_ones_too() {
        let w = world();
        let theirs = w.root.join("ses_b/shared/report.pdf");
        for (tool, input) in [
            ("Read", json!({"file_path": s(&theirs)})),
            (
                "Glob",
                json!({"pattern": "*.pdf", "path": s(&w.root.join("ses_b"))}),
            ),
            ("Glob", json!({"pattern": format!("{}/**", s(&w.root))})),
            ("Grep", json!({"pattern": "x", "path": s(&w.root)})),
            ("LS", json!({"path": s(&w.root.join("ses_b/shared"))})),
            ("NotebookRead", json!({"notebook_path": s(&theirs)})),
            ("Write", json!({"file_path": s(&theirs), "content": "x"})),
            ("mcp__fs__read", json!({"files": [s(&theirs)]})),
            // The folder around them, and the session's own bucket outside
            // its shared folder.
            (
                "Read",
                json!({"file_path": s(&w.root.join("ses_a/bucket.json"))}),
            ),
            ("LS", json!({"path": s(&w.root)})),
            (
                "Read",
                json!({"file_path": "~/.local/share/telchar/sessions/ses_b/shared/report.pdf"}),
            ),
        ] {
            let why = w.guard.check(tool, &input, &w.work);
            assert!(why.is_some(), "{tool} {input}");
        }
        let why = w
            .guard
            .check("Read", &json!({"file_path": s(&theirs)}), &w.work)
            .unwrap();
        assert!(why.contains("another Telchar session"), "{why}");
    }

    #[test]
    fn the_sessions_own_shared_folder_is_readable_never_writable() {
        let w = world();
        let mine = w.root.join("ses_a/shared/report.pdf");
        for (tool, input) in [
            ("Read", json!({"file_path": s(&mine)})),
            ("LS", json!({"path": s(&w.root.join("ses_a/shared"))})),
            (
                "Glob",
                json!({"pattern": "*", "path": s(&w.root.join("ses_a/shared"))}),
            ),
            ("Grep", json!({"pattern": "PDF", "path": s(&mine)})),
        ] {
            assert_eq!(w.guard.check(tool, &input, &w.work), None, "{tool}");
        }
        for (tool, input) in [
            ("Write", json!({"file_path": s(&mine), "content": "x"})),
            (
                "Edit",
                json!({"file_path": s(&mine), "old_string": "a", "new_string": "b"}),
            ),
            (
                "Write",
                json!({"file_path": s(&w.root.join("ses_a/shared/new.txt"))}),
            ),
        ] {
            let why = w.guard.check(tool, &input, &w.work).unwrap();
            assert!(why.contains("protected"), "{tool}: {why}");
        }
        assert!(w.guard.reads_private(&mine).is_none());
        assert!(w.guard.in_readable(&mine));
        assert!(w.guard.in_readable(&w.root.join("ses_a/shared")));
        assert!(!w.guard.in_readable(&w.root.join("ses_a")));
        assert!(w
            .guard
            .reads_private(&w.root.join("ses_b/shared/report.pdf"))
            .is_some());
        // `..` out of the carve-out is judged where it lands.
        let out = w.root.join("ses_a/shared/../../ses_b/shared/report.pdf");
        assert!(w.guard.reads_private(&out).is_some());
        assert!(!w.guard.in_readable(&out));
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_judged_where_they_lead() {
        let w = world();
        // In the own folder, leading to another session's: refused.
        let sneaky = w.root.join("ses_a/shared/sneaky.pdf");
        std::os::unix::fs::symlink(w.root.join("ses_b/shared/report.pdf"), &sneaky).unwrap();
        assert!(w
            .guard
            .check("Read", &json!({"file_path": s(&sneaky)}), &w.work)
            .is_some());
        assert!(!w.guard.in_readable(&sneaky));
        // In the project, leading to another session's folder: refused.
        std::os::unix::fs::symlink(w.root.join("ses_b"), w.work.join("b")).unwrap();
        assert!(w
            .guard
            .check(
                "Read",
                &json!({"file_path": "b/shared/report.pdf"}),
                &w.work
            )
            .is_some());
        assert!(w
            .guard
            .check_command("cat b/shared/report.pdf", &w.work)
            .is_some());
        // In the project, leading to the own shared folder: readable.
        std::os::unix::fs::symlink(w.root.join("ses_a/shared"), w.work.join("a")).unwrap();
        assert_eq!(
            w.guard
                .check("Read", &json!({"file_path": "a/report.pdf"}), &w.work),
            None
        );
    }

    #[test]
    fn shell_commands_naming_another_sessions_files_are_refused() {
        let w = world();
        let r = s(&w.root);
        let denied = [
            format!("cat {r}/ses_b/shared/report.pdf"),
            format!("ls {r}"),
            format!("ls {r}/"),
            format!("cp {r}/ses_b/shared/report.pdf ."),
            "cat ~/.local/share/telchar/sessions/ses_b/shared/report.pdf".to_string(),
            "cat $HOME/.local/share/telchar/sessions/ses_b/shared/report.pdf".to_string(),
            format!("cd {r} && cat ses_b/shared/report.pdf"),
            format!("python3 -c 'print(open(\"{r}/ses_b/shared/report.pdf\").read())'"),
            format!("tar czf x.tgz {r}/ses_b"),
            format!("cat {r}/ses_a/bucket.json"),
            // Writing even the own folder.
            format!("echo x > {r}/ses_a/shared/report.pdf"),
        ];
        for c in &denied {
            assert!(w.guard.check_command(c, &w.work).is_some(), "{c}");
            assert!(
                w.guard
                    .check("Bash", &json!({"command": c}), &w.work)
                    .is_some(),
                "{c}"
            );
        }
        // A command naming the own shared folder is refused too, as one
        // naming any protected path is: a command line doesn't say whether
        // it reads or writes. Claude Code reads it with its Read tool.
        for c in [
            format!("cat {r}/ses_a/shared/report.pdf"),
            "cat ~/.local/share/telchar/sessions/ses_a/shared/report.pdf".to_string(),
        ] {
            let why = w.guard.check_command(&c, &w.work).unwrap();
            assert!(why.contains("protected"), "{c}: {why}");
        }
        for c in [
            // A sibling with a longer name isn't the folder.
            format!("ls {r}-old"),
            "cargo test".to_string(),
            "ls ~/.local/share/telchar".to_string(),
        ] {
            assert_eq!(w.guard.check_command(&c, &w.work), None, "{c}");
        }
        assert!(w.home.exists());
    }

    /// Review (PR #194): globs reached another session's bucket without
    /// spelling it out. A glob that could match inside the buckets' folder
    /// but outside the own shared folder is refused, `cd` followed; one
    /// held to the own shared folder isn't.
    #[test]
    fn globs_that_could_reach_another_sessions_bucket_are_refused() {
        let w = world();
        let r = s(&w.root);
        let data = s(w.root.parent().unwrap());
        // The private entries alone, as Telchar's own gate has them.
        let private = Guard::new(
            &[format!("?{r}/*"), format!("?!{r}/ses_a/shared/*")],
            Some(w.home.clone()),
        );
        let denied = [
            "cat ~/.local/share/telchar/sess*/ses_b/shared/*".to_string(),
            "cd ~/.local/share/telchar && cat */*/shared/*".to_string(),
            format!("cd {data} && cat */*/shared/*"),
            format!("cat {r}/*/shared/report.pdf"),
            format!("cat {r}/ses_?/shared/report.pdf"),
            format!("cat {r}/ses_[a-c]/shared/report.pdf"),
            format!("cat {r}/ses_a/*"),
            format!("cat {r}/ses_a/sh*/report.pdf"),
            "cat ~/.local/share/*/sessions/ses_b/shared/report.pdf".to_string(),
            "cat ~/.local/**/report.pdf".to_string(),
            "cd ~/.local/share && cat telchar/s*/ses_b/shared/*".to_string(),
            "cd ~/.local/share/telchar && cd sess* && cat ses_b/shared/report.pdf".to_string(),
            // A `cd` the text doesn't say where to.
            "cd \"$D\" && cat */*/shared/*".to_string(),
            "cd $D && cat sessions/*/shared/*".to_string(),
        ];
        for g in [&w.guard, &private] {
            for c in &denied {
                let why = g.check_command(c, &w.work);
                assert!(
                    why.as_deref().is_some_and(
                        |y| y.contains("another Telchar session") || y.contains("protected")
                    ),
                    "{c}: {why:?}"
                );
            }
        }
        for c in [
            format!("cat {r}/ses_a/shared/*"),
            format!("cat {r}/ses_a/shared/*.pdf"),
            format!("cd {r}/ses_a/shared && cat *"),
            "cat ~/.local/share/telchar/sess*/ses_a/shared/report.pdf".to_string(),
            // Patterns that can't reach the buckets' folder.
            "cat ~/.local/share/telchar/*.json".to_string(),
            "ls ~/.local/share/*".to_string(),
            "grep -r 'a*b' src".to_string(),
            "cd \"$D\" && rm *.o".to_string(),
            format!("cat {}/*.rs", s(&w.work)),
        ] {
            assert_eq!(private.check_command(&c, &w.work), None, "{c}");
        }
        // Part matching.
        assert!(part_matches("ses_[a-c]", "ses_b"));
        assert!(!part_matches("ses_[!b]", "ses_b"));
        assert!(part_matches("s*s", "sessions"));
        assert!(part_matches("?es*", "sessions"));
        assert!(!part_matches("x*", "sessions"));
        assert!(part_matches("[", "["));
    }

    /// Review (PR #194): Claude Code's Grep and Glob searching from the
    /// buckets' folder, a folder between it and the data folder, or the
    /// data folder itself are refused; from inside the own shared folder,
    /// or from above the data folder (what isn't caught), they aren't. A
    /// pattern that could match another session's files is refused
    /// wherever the search starts.
    #[test]
    fn searches_over_other_sessions_buckets_are_refused() {
        let w = world();
        let data = w.root.parent().unwrap().to_path_buf();
        for tool in ["Grep", "Glob", "LS"] {
            for p in [s(&data), s(&w.root), "~/.local/share/telchar".into()] {
                let why = w
                    .guard
                    .check(tool, &json!({"pattern": "x", "path": p}), &w.work)
                    .unwrap_or_default();
                assert!(
                    why.contains("other Telchar sessions' private files")
                        || why.contains("another Telchar session"),
                    "{tool} {p}: {why}"
                );
            }
            // No path: the call's folder.
            let why = w.guard.check(tool, &json!({"pattern": "x"}), &data);
            assert!(why.is_some(), "{tool} from the data folder");
            for p in [
                s(&w.root.join("ses_a/shared")),
                s(&w.home),
                "~/.local/share".into(),
                s(&w.work),
            ] {
                assert_eq!(
                    w.guard
                        .check(tool, &json!({"pattern": "x", "path": p}), &w.work),
                    None,
                    "{tool} {p}"
                );
            }
        }
        for input in [
            json!({"pattern": "~/.local/share/telchar/sess*/ses_b/shared/*"}),
            json!({"pattern": "*/sess*/ses_b/*", "path": s(&w.home.join(".local/share/telchar")).replace("/telchar", "")}),
            json!({"pattern": "**/shared/*", "path": s(&w.home)}),
            json!({"pattern": "PDF", "path": s(&w.home), "glob": ".local/share/telchar/*/ses_b/**"}),
        ] {
            let tool = if input.get("glob").is_some() {
                "Grep"
            } else {
                "Glob"
            };
            assert!(w.guard.check(tool, &input, &w.work).is_some(), "{input}");
        }
        assert_eq!(
            w.guard.check(
                "Glob",
                &json!({"pattern": "*.pdf", "path": s(&w.root.join("ses_a/shared"))}),
                &w.work
            ),
            None
        ); // What a walk skips whole: another session's bucket, never a folder
           // holding the own shared folder, nor anything outside.
        assert!(w.guard.prunes(&w.root.join("ses_b")));
        assert!(w.guard.prunes(&w.root.join("ses_b/shared")));
        for d in [
            w.root.clone(),
            w.root.join("ses_a"),
            w.root.join("ses_a/shared"),
            w.home.clone(),
        ] {
            assert!(!w.guard.prunes(&d), "{}", d.display());
        }
    }

    // Bounded property test: random paths built from the pieces of the
    // world never read another session's file, and a path the guard lets
    // through always lands outside the sessions' folder or in the own
    // shared folder.
    #[test]
    fn random_paths_never_reach_another_sessions_files() {
        let w = world();
        // xorshift: the crate has no random number generator of its own.
        let mut state: u64 = 105;
        let mut next = move |n: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % n as u64) as usize
        };
        let pieces = [
            "..",
            ".",
            "ses_a",
            "ses_b",
            "shared",
            "report.pdf",
            "bucket.json",
            "x",
            "",
            "sessions",
        ];
        for _ in 0..3000 {
            let mut p = if next(2) == 0 {
                w.root.clone()
            } else {
                w.root.join("ses_a/shared")
            };
            for _ in 0..next(6) {
                p.push(pieces[next(pieces.len())]);
            }
            let input = json!({"file_path": s(&p)});
            let allowed = w.guard.check("Read", &input, &w.work).is_none();
            let landed = real(&normalize(&p));
            if allowed {
                assert!(
                    !landed.starts_with(&w.root) || landed.starts_with(w.root.join("ses_a/shared")),
                    "{} -> {}",
                    p.display(),
                    landed.display()
                );
            }
            if landed.starts_with(w.root.join("ses_b")) {
                assert!(!allowed, "{}", p.display());
            }
        }
    }

    #[test]
    fn odd_private_entries_are_skipped() {
        let g = Guard::new(
            &[
                "?".into(),
                "?relative/*".into(),
                "?/a/*/b/*".into(),
                "?!".into(),
            ],
            None,
        );
        assert!(g.is_empty());
    }
}
