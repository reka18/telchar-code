//! The one way Telchar runs `git` on the host for itself: snapshots,
//! worktrees, `/review`, the diff viewer, the reference cache and project
//! ids. Every such command starts from [`command`] (or [`command_in`],
//! [`command_also_in`], [`remote_command`]); a guard test fails on a
//! `Command::new("git")` anywhere else. Commands the user or the model run
//! through the shell tool are theirs, and are not changed.
//!
//! A repository's own config (`.git/config`, `config.worktree`, what they
//! include, and a submodule's config) and its hooks may have been written
//! by the model's tools, or have come with a downloaded project, so
//! nothing there may run a program when Telchar runs git. The full list
//! of settings and variables, and how each is handled, is in
//! `docs/design/git-hardening.md`. In short:
//!
//! - hooks are off: `core.hooksPath=/dev/null` for hook scripts, and every
//!   hook defined in config (`hook.<name>.*`, any scope) is disabled and
//!   its events reset; so are `core.fsmonitor`, the pager (`--no-pager`,
//!   `core.pager=cat`), external diff (`diff.external=`; diffs also take
//!   [`DIFF_SAFETY`]), signature display in logs, submodule recursion and
//!   any submodule diff format that runs git inside the submodule;
//! - every setting that names a program and that git takes the last value
//!   of — `filter.*.clean`/`smudge`/`process`, `diff.*.textconv`/`command`,
//!   `merge.*.driver`, `credential.helper`, `core.sshCommand`,
//!   `core.askPass`, `gpg.program`, `pager.*`, and the like
//!   (`names_a_program`) — set in the repository's own config is
//!   overridden by the user's (global, system or the git installation's)
//!   value for it, else neutralized; the overrides go in
//!   `GIT_CONFIG_COUNT`, which takes names and values apart, so no
//!   subsection name can confuse them;
//! - the whole config is read with `-z` (`git config --show-scope -z
//!   --list`) and keys are matched here byte for byte, under any
//!   subsection name; an override names exactly the key the repository
//!   set;
//! - transports are limited with `GIT_ALLOW_PROTOCOL`, which overrides
//!   every `protocol.*.allow` setting: a local command ([`command`],
//!   [`command_in`]) may use none at all (so a partial clone's lazy fetch,
//!   the only way a local command reaches a remote, is refused; newer gits
//!   also get `GIT_NO_LAZY_FETCH=1`), and [`remote_command`] only git's
//!   built-in `https`, `http`, `ssh` and `git` (and `file` when asked).
//!   No `ext::` transport and no remote helper (`<name>::` URLs,
//!   `remote.*.vcs`) ever runs;
//! - git takes the *first* value of `remote.*.uploadpack`,
//!   `remote.*.receivepack` and `core.gitProxy` ([`first_wins`]), so no
//!   override can replace a repository's own: a [`remote_command`] in a
//!   repository whose own config sets one is refused before git starts
//!   (a local command can't reach a transport, so it runs as usual); and
//!   git runs every `gc.recentObjectsHook` it finds, so any command in a
//!   repository whose own config sets one is refused;
//! - a git older than 2.31 ignores `GIT_CONFIG_COUNT`, so there a command
//!   in a repository whose own config sets any such setting is refused,
//!   and so is every command when the config can't be listed (a git older
//!   than 2.26 has no `--show-scope`): Telchar's git fails rather than
//!   run the program;
//! - `GIT_TERMINAL_PROMPT=0`, and the repository-location variables git
//!   exports to hooks ([`LOCAL_ENV_VARS`]: `GIT_DIR`, `GIT_INDEX_FILE`,
//!   `GIT_CONFIG_PARAMETERS`, ...) are cleared, so Telchar's git always
//!   acts on the directory it was given, even when Telchar itself runs
//!   inside a git hook;
//! - every command loses `GIT_EXTERNAL_DIFF`, `GIT_PAGER` and the editor
//!   variables; local commands also lose `GIT_SSH_COMMAND`, `GIT_SSH`,
//!   `GIT_ASKPASS`, `GIT_PROXY_COMMAND` and the credentials
//!   [`crate::child_env`] removes; [`remote_command`] (fetching a
//!   reference) keeps the user's own ssh, askpass and proxy variables,
//!   which no repository can set.
//!
//! A refused command is still a `git` command: it fails at once, before
//! git reads any config, with `fatal: cannot change to
//! '/dev/null/telchar refused git here: <why>'` on stderr.
//!
//! OpenCode runs its git with `core.fsmonitor=false` and its diffs with
//! `--no-ext-diff`, and nothing more.

use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;

/// The program.
pub const GIT: &str = "git";

/// The diff option that keeps git from running `git status` inside each
/// submodule (a separate repository with its own config) to see whether
/// its files changed: a submodule whose recorded commit moved still shows.
/// Work-tree `status` calls take it too.
pub const SUBMODULE_SAFETY: &str = "--ignore-submodules=dirty";

/// Arguments every diff-producing subcommand (`diff`, `show`, `log -p`)
/// takes after its name: no external diff or text converter, no `git
/// status` inside a submodule, and a submodule whose commit moved shown
/// as its two commit ids (`--submodule=diff` or `log` would run git
/// inside it, under the submodule's own config).
pub const DIFF_SAFETY: [&str; 4] = [
    "--no-ext-diff",
    "--no-textconv",
    SUBMODULE_SAFETY,
    "--submodule=short",
];

/// The variables `git rev-parse --local-env-vars` names (what git exports
/// to a hook about the repository it runs in), and the config-injection
/// variables: inherited, they would point Telchar's git at another
/// repository or config.
pub const LOCAL_ENV_VARS: &[&str] = &[
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_OBJECT_DIRECTORY",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_GRAFT_FILE",
    "GIT_INDEX_FILE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_REPLACE_REF_BASE",
    "GIT_PREFIX",
    "GIT_INTERNAL_SUPER_PREFIX",
    "GIT_SHALLOW_FILE",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
    "GIT_CEILING_DIRECTORIES",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    "GIT_QUARANTINE_PATH",
];

/// Variables every command loses: programs git would run that no
/// Telchar command needs.
const PROGRAM_VARS: &[&str] = &[
    "GIT_EXTERNAL_DIFF",
    "GIT_PAGER",
    "GIT_EDITOR",
    "GIT_SEQUENCE_EDITOR",
    "GIT_PROTOCOL_FROM_USER",
];

/// Variables a local command also loses: the programs a transport runs.
/// A [`remote_command`] keeps the user's own.
const TRANSPORT_PROGRAM_VARS: &[&str] = &[
    "GIT_SSH_COMMAND",
    "GIT_SSH",
    "GIT_ASKPASS",
    "SSH_ASKPASS",
    "GIT_PROXY_COMMAND",
];

/// The transports a [`remote_command`] may use, besides `file` when it is
/// allowed: git's built-in network ones.
const REMOTE_TRANSPORTS: &[&str] = &["https", "http", "ssh", "git"];

/// A config key's section, subsection and name.
type KeyParts<'a> = (&'a [u8], Option<&'a [u8]>, &'a [u8]);

/// A config key split the way git splits it: the section before the
/// first dot, the name after the last one, and the subsection between
/// them, which may be empty (`remote..url`) and may hold any byte but a
/// newline. `None` for a key without a dot, which git never lists.
fn split_key(key: &[u8]) -> Option<KeyParts<'_>> {
    let first = key.iter().position(|&b| b == b'.')?;
    let last = key.iter().rposition(|&b| b == b'.')?;
    let sub = (last > first).then(|| &key[first + 1..last]);
    Some((&key[..first], sub, &key[last + 1..]))
}

/// Whether `key` (as `git config --list` spells it: section and name
/// lowercased, the subsection byte for byte as the repository wrote it)
/// names a program to run, or (`filter.*.required`) makes a missing one
/// fatal. The subsection isn't looked at: overriding a key git ignores
/// does no harm.
fn names_a_program(key: &[u8]) -> bool {
    let Some((section, _, name)) = split_key(key) else {
        return false;
    };
    let any = |names: &[&str]| names.iter().any(|n| n.as_bytes() == name);
    match section {
        b"core" => any(&[
            "hookspath",
            "fsmonitor",
            "pager",
            "sshcommand",
            "askpass",
            "gitproxy",
            "alternaterefscommand",
            "editor",
        ]),
        b"diff" => any(&["external", "textconv", "command"]),
        b"sequence" => any(&["editor"]),
        b"pager" | b"hook" => true,
        b"interactive" => any(&["difffilter"]),
        b"filter" => any(&["clean", "smudge", "process", "required"]),
        b"merge" => any(&["driver"]),
        b"credential" => any(&["helper"]),
        b"gpg" => any(&["program", "defaultkeycommand"]),
        b"remote" => any(&["uploadpack", "receivepack", "proxy"]),
        b"uploadpack" => any(&["packobjectshook"]),
        b"difftool" | b"mergetool" => any(&["cmd", "path"]),
        b"trailer" => any(&["command", "cmd"]),
        b"gc" => any(&["recentobjectshook"]),
        _ => false,
    }
}

/// Whether `key` (as `git config` lists it) is a credential helper:
/// `credential.helper` or `credential.<url>.helper`.
fn credential_helper(key: &[u8]) -> bool {
    matches!(split_key(key), Some((b"credential", _, b"helper")))
}

/// Whether git takes the first value of `key` (as `git config` lists
/// it), so that an override appended after the repository's own value is
/// ignored: `remote.<name>.uploadpack` and `receivepack` ("more than one
/// uploadpack given, using the first"), whatever the name, even an empty
/// one, and `core.gitProxy` (the first matching entry wins).
pub fn first_wins(key: &[u8]) -> bool {
    match split_key(key) {
        Some((b"remote", Some(_), name)) => name == b"uploadpack" || name == b"receivepack",
        Some((b"core", None, b"gitproxy")) => true,
        _ => false,
    }
}

/// Whether git runs every value of `key` and no value resets the list,
/// so no override can stop a repository's own: `gc.recentObjectsHook`
/// (which an automatic `gc` after a commit or fetch may run).
fn runs_every_value(key: &[u8]) -> bool {
    matches!(split_key(key), Some((b"gc", None, b"recentobjectshook")))
}

/// The hook a `hook.<name>.*` key defines, as its name.
fn hook_name(key: &[u8]) -> Option<&[u8]> {
    match split_key(key) {
        Some((b"hook", Some(name), _)) => Some(name),
        _ => None,
    }
}

/// The oldest git that reads `GIT_CONFIG_COUNT`.
const CONFIG_COUNT_SINCE: (u32, u32) = (2, 31);

fn null_device() -> &'static str {
    if cfg!(windows) {
        "NUL"
    } else {
        "/dev/null"
    }
}

/// The settings fixed on every command, whatever any config says. All are
/// single-valued and git takes the last value, so these, given last, win.
fn fixed(file: &str) -> Vec<(String, String)> {
    [
        ("core.hooksPath", null_device()),
        ("core.fsmonitor", "false"),
        ("core.pager", "cat"),
        ("diff.external", ""),
        // The default only: a submodule's own `ignore` setting wins over
        // it, so work-tree diffs and status also take `SUBMODULE_SAFETY`.
        ("diff.ignoreSubmodules", "dirty"),
        // `diff` and `log` would run git inside each submodule whose
        // commit moved, under the submodule's own config.
        ("diff.submodule", "short"),
        ("status.submoduleSummary", "false"),
        ("submodule.recurse", "false"),
        ("fetch.recurseSubmodules", "false"),
        ("log.showSignature", "false"),
        ("protocol.ext.allow", "never"),
        ("protocol.file.allow", file),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect()
}

/// The value a repository's own setting `key` is replaced with when the
/// user sets none.
fn neutral(key: &[u8]) -> &'static [u8] {
    match split_key(key) {
        Some((_, _, b"required")) => b"false",
        // Identity: an empty textconv would make a diff fail.
        Some((b"diff", _, b"textconv")) => b"cat",
        _ => b"",
    }
}

/// A config setting's name and value, byte for byte.
type Setting = (Vec<u8>, Vec<u8>);

/// What a command will run with: the overrides that put the user's own
/// values back in force, or why it is refused.
type Plan = Result<Vec<Setting>, String>;

/// Every scope's settings, as `git config --show-scope -z --list` lists
/// them, byte for byte; `None` when they couldn't be listed.
///
/// The whole config is listed, and [`plan_all`] matches its keys byte
/// for byte, under any subsection name.
///
/// The listing runs on every command and is not cached: which files git
/// reads is not knowable from their stamps alone. An `includeIf
/// "onbranch:..."` file starts applying when only `HEAD` changes, a
/// `gitdir:` one when the path does, and an included file may be named
/// relative to another; a cache keyed on the config files would miss
/// each of those and leave a planted program in force.
fn listing(
    dir: &Path,
    git_dir: Option<&Path>,
    work_tree: Option<&Path>,
    env: &[(&str, &OsStr)],
) -> Option<Vec<u8>> {
    let mut c = bare(dir, git_dir, work_tree, None);
    for (k, v) in env {
        c.env(k, v);
    }
    let out = c
        .args(["config", "--show-scope", "-z", "--list"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    // Anything else: an option this git lacks, a config it can't parse,
    // a signal.
    (out.status.code() == Some(0)).then_some(out.stdout)
}

/// Scopes whose settings are the user's own: `command` is only this
/// module's own `-c` settings (the user's `GIT_CONFIG_PARAMETERS` is
/// cleared), and `unknown` is the git installation's own config file,
/// which Apple's git reads (Xcode's `share/git-core/gitconfig`, which sets
/// the `osxkeychain` credential helper) and `GIT_CONFIG_NOSYSTEM` turns
/// off like the system file. A repository's own files, and every file
/// they include, are always listed as `local` or `worktree`.
fn trusted(scope: &[u8]) -> bool {
    matches!(scope, b"system" | b"global" | b"command" | b"unknown")
}

/// The plan for a command whose git reads the config of `listings[0]`
/// (its own repository) and of each other listing (another worktree it
/// runs git in): `count` says whether this git reads `GIT_CONFIG_COUNT`,
/// and `remote` whether the command may use a transport.
fn plan_all(listings: &[Option<&[u8]>], count: bool, remote: bool) -> Plan {
    let mut all = Vec::new();
    for (i, l) in listings.iter().enumerate() {
        let Some(l) = l else {
            return Err(
                "its config could not be listed (a config git can't parse, or a git older than \
                 2.26)"
                    .into(),
            );
        };
        // The user's own settings are the same in every listing.
        all.extend(entries(l).into_iter().filter(|e| i == 0 || !trusted(&e.0)));
    }
    let mut keys: Vec<&[u8]> = all
        .iter()
        .filter(|(s, k, _)| !trusted(s) && names_a_program(k))
        .map(|(_, k, _)| k.as_slice())
        .collect();
    keys.sort();
    keys.dedup();
    // Every hook defined in config, the user's too: hook scripts are off
    // as well (`core.hooksPath`).
    let mut hooks: Vec<&[u8]> = all.iter().filter_map(|(_, k, _)| hook_name(k)).collect();
    hooks.sort();
    hooks.dedup();
    if keys.is_empty() && hooks.is_empty() {
        return Ok(vec![]);
    }
    if !count {
        if let Some(first) = keys.first() {
            return Err(format!(
                "the repository's own config sets {}, and a git older than 2.31 cannot be made \
                 to ignore it",
                printable(first)
            ));
        }
        // Only the user's own hooks, and hooks in config came long after
        // `GIT_CONFIG_COUNT`.
        return Ok(vec![]);
    }
    if let Some(k) = keys.iter().find(|k| runs_every_value(k)) {
        return Err(format!(
            "the repository's own config sets {}, a program git would run",
            printable(k)
        ));
    }
    if remote {
        if let Some(k) = keys.iter().find(|k| first_wins(k)) {
            return Err(format!(
                "the repository's own config sets {}, a program git would run",
                printable(k)
            ));
        }
    }
    let mut out = Vec::new();
    // A first-value setting can't be overridden, and a local command
    // never reaches a transport that would run it. Credential helpers are
    // one list across all their keys, below.
    for k in keys
        .iter()
        .copied()
        .filter(|k| !first_wins(k) && hook_name(k).is_none() && !credential_helper(k))
    {
        let mine: Vec<&[u8]> = all
            .iter()
            .filter(|(s, key, _)| trusted(s) && key == k)
            .map(|(_, _, v)| v.as_slice())
            .collect();
        // An empty value resets a list (`credential.helper`); a single
        // value is the last one.
        out.push((k.to_vec(), Vec::new()));
        if mine.is_empty() {
            out.push((k.to_vec(), neutral(k).to_vec()));
        } else {
            out.extend(mine.into_iter().map(|v| (k.to_vec(), v.to_vec())));
        }
    }
    // Git keeps one list of credential helpers per URL, built in config
    // order from `credential.helper` and every `credential.<url>.helper`
    // that matches, and an empty value under any of them empties it. The
    // repository's own entries go with one empty plain `credential.helper`
    // (which applies to every URL), and then the user's own entries are
    // put back under their own keys, in their order (their own resets
    // too), so each URL gets exactly the helpers the user's config gives
    // it (#96). A user's helper is never put under the repository's URL.
    if keys.iter().any(|k| credential_helper(k)) {
        out.push((b"credential.helper".to_vec(), Vec::new()));
        out.extend(
            all.iter()
                .filter(|(s, k, _)| trusted(s) && credential_helper(k))
                .map(|(_, k, v)| (k.clone(), v.clone())),
        );
    }
    for h in hooks {
        let key = |name: &str| [b"hook.", h, b".", name.as_bytes()].concat();
        // An empty value resets the hook's list of events; `enabled`
        // turns it off where git knows that setting.
        out.push((key("event"), Vec::new()));
        out.push((key("enabled"), b"false".to_vec()));
    }
    Ok(out)
}

/// [`plan_all`] for a command that reads one repository's config.
#[cfg(test)]
fn plan(listing: Option<&[u8]>, count: bool, remote: bool) -> Plan {
    plan_all(&[listing], count, remote)
}

/// `git config --show-scope -z --list` output, `scope NUL key LF value
/// NUL` entries (`scope NUL key NUL` for a key with no value), as
/// (scope, key, value). A key never holds a newline.
fn entries(listing: &[u8]) -> Vec<(Vec<u8>, Vec<u8>, Vec<u8>)> {
    let mut parts = listing.split(|&b| b == 0);
    let mut entries = Vec::new();
    while let (Some(scope), Some(kv)) = (parts.next(), parts.next()) {
        if scope.is_empty() {
            break;
        }
        let (k, v) = match kv.iter().position(|&b| b == b'\n') {
            Some(i) => (&kv[..i], &kv[i + 1..]),
            None => (kv, &b""[..]),
        };
        entries.push((scope.to_vec(), k.to_vec(), v.to_vec()));
    }
    entries
}

/// A setting's name as a refusal shows it: a repository chooses its
/// subsection names, which may hold any byte but a newline.
fn printable(key: &[u8]) -> String {
    key.iter()
        .take(120)
        .map(|&b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'*' | b':' | b'/') {
                b as char
            } else {
                '?'
            }
        })
        .collect()
}

/// A config name or value as the environment takes it: any bytes on
/// Unix; elsewhere only valid UTF-8 (the environment is Unicode there).
fn os(b: &[u8]) -> Option<OsString> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Some(OsString::from_vec(b.to_vec()))
    }
    #[cfg(not(unix))]
    {
        String::from_utf8(b.to_vec()).ok().map(OsString::from)
    }
}

/// `(major, minor)` from `git --version` output such as `git version
/// 2.54.0 (Apple Git-157)` or `git version 2.43.0.windows.1`.
fn parse_version(s: &str) -> Option<(u32, u32)> {
    let v = s.trim().strip_prefix("git version ")?;
    let mut it = v.split(|c: char| !c.is_ascii_digit());
    let major = it.next()?.parse().ok()?;
    let minor = it.next()?.parse().ok()?;
    Some((major, minor))
}

/// Whether the installed git reads `GIT_CONFIG_COUNT`, asked once per
/// process. A version that can't be read counts as too old: commands
/// then run only where the repository sets nothing dangerous.
fn reads_config_count() -> bool {
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(|| {
        let mut c = Command::new(GIT);
        for v in LOCAL_ENV_VARS {
            c.env_remove(v);
        }
        c.arg("--version")
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()
            .and_then(|o| parse_version(&String::from_utf8_lossy(&o.stdout)))
            .is_some_and(|v| v >= CONFIG_COUNT_SINCE)
    })
}

/// The transports a [`remote_command`] may use: [`REMOTE_TRANSPORTS`] and
/// `file` when allowed, narrowed to the user's own `GIT_ALLOW_PROTOCOL`
/// list when they set one.
fn allowed_transports(allow_file: bool, user: Option<&str>) -> String {
    let mut ours: Vec<&str> = REMOTE_TRANSPORTS.to_vec();
    if allow_file {
        ours.push("file");
    }
    if let Some(user) = user {
        let theirs: Vec<&str> = user.split(':').collect();
        ours.retain(|t| theirs.contains(t));
    }
    ours.join(":")
}

/// A `git` command in `dir` with only the environment cleanup and the
/// fixed `-c` settings, for listing the config itself. A `refusal` makes
/// git fail before it reads any config, saying why.
fn bare(
    dir: &Path,
    git_dir: Option<&Path>,
    work_tree: Option<&Path>,
    refusal: Option<&str>,
) -> Command {
    let mut c = Command::new(GIT);
    if let Some(why) = refusal {
        // `-C` is acted on as it is parsed, before anything else is read:
        // a directory under the null device never exists.
        c.arg("-C")
            .arg(format!("{}/telchar refused git here: {why}", null_device()));
    }
    for v in LOCAL_ENV_VARS {
        c.env_remove(v);
    }
    // No transport until `build` allows one: the listing never needs one.
    c.env_remove(crate::SERVER_TOKEN_VAR)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_NO_LAZY_FETCH", "1")
        .current_dir(dir)
        .arg("--no-pager");
    for (k, v) in fixed("never") {
        c.arg("-c").arg(format!("{k}={v}"));
    }
    if let Some(g) = git_dir {
        c.arg("--git-dir").arg(g);
    }
    if let Some(w) = work_tree {
        c.arg("--work-tree").arg(w);
    }
    c
}

/// The hardened command: [`hardened`], with the tests' own git config
/// ([`test_config`]) in a test process. `env` still wins over it.
fn build(
    dir: &Path,
    git_dir: Option<&Path>,
    work_tree: Option<&Path>,
    allow_file: bool,
    remote: bool,
    also: &[&Path],
    env: &[(&str, &OsStr)],
) -> Command {
    match test_config() {
        Some(tests) => {
            let env: Vec<_> = tests.iter().chain(env).copied().collect();
            hardened(dir, git_dir, work_tree, allow_file, remote, also, &env)
        }
        None => hardened(dir, git_dir, work_tree, allow_file, remote, also, env),
    }
}

/// The hardened command, reading the user's own config. `also` are other
/// worktrees the subcommand makes git run git in; `env` is set on the
/// listing and the command alike (tests use it to stand in for the user's
/// own config).
fn hardened(
    dir: &Path,
    git_dir: Option<&Path>,
    work_tree: Option<&Path>,
    allow_file: bool,
    remote: bool,
    also: &[&Path],
    env: &[(&str, &OsStr)],
) -> Command {
    let mut listings = vec![listing(dir, git_dir, work_tree, env)];
    listings.extend(also.iter().map(|d| listing(d, None, None, env)));
    let listed: Vec<Option<&[u8]>> = listings.iter().map(|l| l.as_deref()).collect();
    let plan = plan_all(&listed, reads_config_count(), remote).and_then(|o| {
        o.iter()
            .map(|(k, v)| Some((os(k)?, os(v)?)))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| "its config holds a setting this system can't pass to git".to_string())
    });
    let mut c = bare(
        dir,
        git_dir,
        work_tree,
        plan.as_ref().err().map(String::as_str),
    );
    for (k, v) in env {
        c.env(k, v);
    }
    for v in PROGRAM_VARS {
        c.env_remove(v);
    }
    let file = if remote && allow_file {
        "always"
    } else {
        "never"
    };
    if remote {
        let user = std::env::var("GIT_ALLOW_PROTOCOL").ok();
        c.env(
            "GIT_ALLOW_PROTOCOL",
            allowed_transports(allow_file, user.as_deref()),
        );
    } else {
        // Not `scrub`: in a test, `build` decides on the tests' config.
        crate::child_env::scrub_for_git(&mut c);
        for v in TRANSPORT_PROGRAM_VARS {
            c.env_remove(v);
        }
    }
    // The repository's overrides, then the fixed settings again (so they
    // win there too, as `-c` does for a git without `GIT_CONFIG_COUNT`).
    let mut all = plan.unwrap_or_default();
    all.extend(
        fixed(file)
            .into_iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v))),
    );
    c.env("GIT_CONFIG_COUNT", all.len().to_string());
    for (i, (k, v)) in all.iter().enumerate() {
        c.env(format!("GIT_CONFIG_KEY_{i}"), k);
        c.env(format!("GIT_CONFIG_VALUE_{i}"), v);
    }
    // `-c` from `bare` is file.allow=never; a remote command may change it.
    if file != "never" {
        c.arg("-c").arg(format!("protocol.file.allow={file}"));
    }
    c
}

/// A hardened `git` command run in `dir`, for the repository there.
/// Callers add the subcommand and its arguments. It can use no transport.
pub fn command(dir: &Path) -> Command {
    build(dir, None, None, false, false, &[], &[])
}

/// [`command`] with `env` set on it and on the config listing that plans
/// its overrides: for a caller that must run git under other config
/// variables (`telchar headless sign`'s tests point `GIT_CONFIG_GLOBAL`
/// away from the user's config).
pub fn command_env(dir: &Path, env: &[(&str, &OsStr)]) -> Command {
    build(dir, None, None, false, false, &[], env)
}

/// [`command`] for a repository named explicitly: its git dir and work
/// tree (Telchar's snapshot repository).
pub fn command_in(dir: &Path, git_dir: &Path, work_tree: &Path) -> Command {
    build(dir, Some(git_dir), Some(work_tree), false, false, &[], &[])
}

/// [`command`] for a subcommand that makes git run git in other worktrees
/// of the repository, each of which may have its own `config.worktree`:
/// `worktree remove` runs `git status` in the worktree it removes. Their
/// settings are overridden (or refused) too.
pub fn command_also_in(dir: &Path, others: &[&Path]) -> Command {
    build(dir, None, None, false, false, others, &[])
}

/// A hardened command that may reach a remote (the reference cache): the
/// user's own ssh, askpass, proxy and credential settings stay in force,
/// only git's built-in network transports may be used, and `file://` (or
/// a plain path) only when `allow_file`.
pub fn remote_command(dir: &Path, allow_file: bool) -> Command {
    build(dir, None, None, allow_file, true, &[], &[])
}

/// Plain git for tests that build repository fixtures: none of the
/// hardening (a fixture may want hooks or filters), but the
/// [`LOCAL_ENV_VARS`] are cleared, so a test run inside a git hook (the
/// pre-push CI run) never writes to the hook's repository.
///
/// Nor does it read the developer's settings (#380): no system config,
/// none passed down in `GIT_CONFIG_COUNT` or `GIT_CONFIG_PARAMETERS`
/// (both among the [`LOCAL_ENV_VARS`]), and for the global config a
/// test-owned file with only a fixed `user.name` and `user.email` and
/// empty global ignore and attributes files (#385). So a fixture commits
/// the same on CI and on a machine whose `~/.gitconfig` signs commits,
/// runs hooks from `core.hooksPath` or names another default branch, or
/// whose `~/.config/git/ignore` or `attributes` would change what it
/// adds or how it diffs. The repository's own config, `-c` and the
/// `GIT_AUTHOR_*` variables still win over that identity, and a test that
/// wants a global config of its own sets `GIT_CONFIG_GLOBAL` on the
/// command. Only tests call this: Telchar's own git ([`command`]) keeps
/// the user's settings.
///
/// A process that builds a fixture is a test, so in a build with the
/// tests' switch this also switches Telchar's own git in the process to
/// the tests' config (`use_test_config`).
#[doc(hidden)]
pub fn fixture() -> Command {
    #[cfg(any(test, feature = "test-git-config"))]
    use_test_config();
    let mut c = Command::new(GIT);
    for v in LOCAL_ENV_VARS {
        c.env_remove(v);
    }
    c.env("GIT_CONFIG_GLOBAL", fixture_global_config())
        .env("GIT_CONFIG_NOSYSTEM", "1");
    c
}

/// Which git config Telchar's own git ([`command`] and the rest) reads in
/// this process (#382): the user's (a real user's signing, credential
/// helpers and hooks stay in force), or in a test the tests' own, so a
/// developer's `~/.gitconfig` or system config never changes what a test
/// sees. The switch exists only in this crate's unit tests and in builds
/// with the `test-git-config` feature, which only dev-dependencies turn
/// on: Telchar as built for users has no way to leave the user's config.
/// This crate's own unit tests start in the tests' config; any other test
/// process starts in the user's and switches at its first [`fixture`] or
/// `use_test_config` call.
///
/// In the tests' state a stand-in `GIT_CONFIG_GLOBAL` (or
/// `GIT_CONFIG_NOSYSTEM`) set on the whole process is ignored: a test
/// that wants its own global config passes it with [`command_env`], or
/// keeps the process's with `keep_users_config`.
#[cfg(any(test, feature = "test-git-config"))]
static CONFIG: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(if cfg!(test) {
    TESTS_CONFIG
} else {
    USERS_CONFIG
});
/// The user's global and system config, as for a real user.
#[cfg(any(test, feature = "test-git-config"))]
const USERS_CONFIG: u8 = 0;
/// The tests' own: [`fixture`]'s global config and no system config.
#[cfg(any(test, feature = "test-git-config"))]
const TESTS_CONFIG: u8 = 1;
/// The user's, kept for good by a test about the user's config.
#[cfg(any(test, feature = "test-git-config"))]
const USERS_CONFIG_KEPT: u8 = 2;

/// For tests only (the `test-git-config` feature): Telchar's own git in
/// this process reads the tests' global config (the one [`fixture`] uses:
/// the test identity and empty global ignore and attributes files) and
/// no system config, so a test sees the same on every machine. So does
/// git in every program Telchar starts in the process
/// ([`crate::child_env`]). Every [`fixture`] call makes it; a test that runs
/// Telchar's git without building a fixture first calls it before. A
/// process that has called [`keep_users_config`] keeps the user's config.
#[cfg(any(test, feature = "test-git-config"))]
#[doc(hidden)]
pub fn use_test_config() {
    use std::sync::atomic::Ordering;
    let _ = CONFIG.compare_exchange(
        USERS_CONFIG,
        TESTS_CONFIG,
        Ordering::Relaxed,
        Ordering::Relaxed,
    );
}

/// For tests only (the `test-git-config` feature): Telchar's own git in
/// this process reads the user's own config for good (in a test, the
/// stand-in the test points `GIT_CONFIG_GLOBAL` at), whatever
/// [`use_test_config`] or [`fixture`] asks later. It locks the whole
/// process, so it belongs in a test binary of its own, with one test (one
/// about the user's config, such as its credential helpers), called
/// before anything else.
#[cfg(any(test, feature = "test-git-config"))]
#[doc(hidden)]
pub fn keep_users_config() {
    CONFIG.store(USERS_CONFIG_KEPT, std::sync::atomic::Ordering::Relaxed);
}

/// The variables Telchar's own git gets in a test process in the tests'
/// state (see [`CONFIG`]), before a caller's own. Every program Telchar
/// starts gets them too ([`crate::child_env`]: shell tool commands,
/// worktree start commands, command templates, MCP and language servers,
/// formatters...), so git they run in a test reads the same config
/// (#385).
#[cfg(any(test, feature = "test-git-config"))]
pub(crate) fn test_config() -> Option<[(&'static str, &'static OsStr); 2]> {
    let state = CONFIG.load(std::sync::atomic::Ordering::Relaxed);
    (state == TESTS_CONFIG).then(|| {
        [
            ("GIT_CONFIG_GLOBAL", fixture_global_config().as_os_str()),
            ("GIT_CONFIG_NOSYSTEM", OsStr::new("1")),
        ]
    })
}

/// Without the tests' switch (Telchar as built for users): never any.
#[cfg(not(any(test, feature = "test-git-config")))]
pub(crate) fn test_config() -> Option<[(&'static str, &'static OsStr); 2]> {
    None
}

/// The global config [`fixture`] commands read, in [`fixture_dir`]: the
/// test identity, and empty test-owned files for the global ignore and
/// attributes files (#385). `GIT_CONFIG_GLOBAL` alone doesn't stop git
/// reading the default ones (`$XDG_CONFIG_HOME/git/ignore` and
/// `git/attributes`, or under `~/.config`), so without these a
/// developer's global ignore or attributes would reach test repositories.
/// Each file is written once per process, by rename, so another of this
/// user's test processes reading it at that moment sees the whole file.
/// Only tests get here, so a file that can't be written stops the test
/// with the reason.
fn fixture_global_config() -> &'static Path {
    static FILE: OnceLock<std::path::PathBuf> = OnceLock::new();
    FILE.get_or_init(|| {
        let dir = fixture_dir();
        let ignore = fixture_file(&dir, "ignore", "");
        let attributes = fixture_file(&dir, "attributes", "");
        // Not `gitconfig`, which test processes built before #385 write
        // with only the identity: a test run of another checkout at the
        // same time would swap the two back and forth. A change to what
        // the file holds takes a new name too.
        fixture_file(
            &dir,
            "global-config",
            &fixture_config_text(&ignore, &attributes),
        )
    })
}

/// What [`fixture_global_config`] holds: the test identity, and the
/// (empty) global ignore and attributes files.
fn fixture_config_text(ignore: &Path, attributes: &Path) -> String {
    // A quoted config value: only `\` and `"` need escaping.
    let quoted = |p: &Path| {
        let p = p.display().to_string();
        format!("\"{}\"", p.replace('\\', "\\\\").replace('"', "\\\""))
    };
    format!(
        "[user]\n\tname = Telchar Tests\n\temail = tests@telchar.invalid\n\
         [core]\n\texcludesFile = {}\n\tattributesFile = {}\n",
        quoted(ignore),
        quoted(attributes)
    )
}

/// `dir/name` holding `text`, written (by rename) unless it already does.
fn fixture_file(dir: &Path, name: &str, text: &str) -> std::path::PathBuf {
    let file = dir.join(name);
    if std::fs::read_to_string(&file).is_ok_and(|t| t == text) {
        return file;
    }
    let part = dir.join(format!("{name}.{}", std::process::id()));
    if let Err(e) = std::fs::write(&part, text).and_then(|()| std::fs::rename(&part, &file)) {
        let _ = std::fs::remove_file(&part);
        panic!("can't write the tests' git file {}: {e}", file.display());
    }
    file
}

/// The folder for [`fixture_global_config`]: one per user in the temporary
/// folder, which on Linux is `/tmp`, shared with other users. Git runs
/// what a config names (`core.fsmonitor`, `core.hooksPath`), so the folder
/// must be one only this user can write: made with mode 0700, and if it
/// was already there, a real folder (not a link) this user owns that
/// nobody else may write to. Anything else stops the test. A folder per
/// user, not per process, so test runs leave nothing new behind.
fn fixture_dir() -> std::path::PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};
        // SAFETY: geteuid has no preconditions.
        let uid = unsafe { libc::geteuid() };
        let dir = std::env::temp_dir().join(format!("telchar-test-git-{uid}"));
        match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => panic!("can't make the tests' git folder {}: {e}", dir.display()),
        }
        let meta = std::fs::symlink_metadata(&dir)
            .unwrap_or_else(|e| panic!("can't read the tests' git folder {}: {e}", dir.display()));
        assert!(
            meta.is_dir() && meta.uid() == uid && meta.mode() & 0o022 == 0,
            "{} isn't a folder only you can write to; remove it and run the tests again",
            dir.display()
        );
        dir
    }
    #[cfg(not(unix))]
    {
        // The temporary folder is the user's own here.
        let dir = std::env::temp_dir().join("telchar-test-git");
        std::fs::create_dir_all(&dir)
            .unwrap_or_else(|e| panic!("can't make the tests' git folder {}: {e}", dir.display()));
        dir
    }
}

/// [`plan`]'s overrides for a modern git and a local command, as text.
#[cfg(test)]
fn overrides_from(listing: &str) -> Vec<(String, String)> {
    texts(plan(Some(listing.as_bytes()), true, false).unwrap_or_default())
}

/// Settings as (lossy) text, for comparing in tests.
#[cfg(test)]
fn texts(settings: Vec<Setting>) -> Vec<(String, String)> {
    settings
        .into_iter()
        .map(|(k, v)| {
            (
                String::from_utf8_lossy(&k).into_owned(),
                String::from_utf8_lossy(&v).into_owned(),
            )
        })
        .collect()
}

#[cfg(test)]
#[path = "git_hardening_tests.rs"]
mod hardening_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repository_settings_are_replaced_by_the_users_or_neutralized() {
        let listing = concat!(
            "global\0credential.helper\nosxkeychain\0",
            "local\0credential.helper\n!evil\0",
            "local\0filter.lfs.process\nevil\0",
            "global\0filter.lfs.process\ngit-lfs filter-process\0",
            "local\0filter.x=y.clean\nevil\0",
            "local\0diff.pic.textconv\nevil\0",
            "global\0core.sshcommand\nssh -i k\0",
            "worktree\0core.askpass\nevil\0",
        );
        let o = overrides_from(listing);
        let pairs: Vec<(&str, &str)> = o.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        assert_eq!(
            pairs,
            [
                ("core.askpass", ""),
                ("core.askpass", ""),
                ("diff.pic.textconv", ""),
                ("diff.pic.textconv", "cat"),
                ("filter.lfs.process", ""),
                ("filter.lfs.process", "git-lfs filter-process"),
                ("filter.x=y.clean", ""),
                ("filter.x=y.clean", ""),
                ("credential.helper", ""),
                ("credential.helper", "osxkeychain"),
            ]
        );
        assert!(overrides_from("").is_empty());
    }

    /// #96: a repository's URL-scoped helper is reset with one plain
    /// `credential.helper` reset, and every helper of the user's (plain and
    /// URL-scoped, their own resets too) comes back under its own key, in
    /// order; the user's own helpers alone change nothing.
    #[test]
    fn a_repositorys_url_helper_keeps_all_of_the_users_helpers() {
        let listing = concat!(
            "system\0credential.helper\nosxkeychain\0",
            "global\0credential.https://github.com.helper\n\0",
            "global\0credential.https://github.com.helper\n!gh auth git-credential\0",
            "global\0credential.helper\nstore\0",
            "local\0credential.https://example.com.helper\n!evil\0",
            "local\0credential.helper\n!evil too\0",
        );
        let pairs = overrides_from(listing);
        let pairs: Vec<(&str, &str)> = pairs
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(
            pairs,
            [
                ("credential.helper", ""),
                ("credential.helper", "osxkeychain"),
                ("credential.https://github.com.helper", ""),
                (
                    "credential.https://github.com.helper",
                    "!gh auth git-credential"
                ),
                ("credential.helper", "store"),
            ]
        );
        // Only the URL-scoped one in the repository: the same.
        let only_url = concat!(
            "global\0credential.helper\nosxkeychain\0",
            "local\0credential.https://example.com.helper\n!evil\0",
        );
        assert_eq!(
            overrides_from(only_url),
            [
                ("credential.helper".to_string(), String::new()),
                ("credential.helper".to_string(), "osxkeychain".to_string()),
            ]
        );
        // No helper of the user's: just the reset.
        assert_eq!(
            overrides_from("local\0credential.https://x.helper\n!evil\0"),
            [("credential.helper".to_string(), String::new())]
        );
        // The user's own helpers alone: nothing to override.
        assert!(overrides_from(concat!(
            "global\0credential.helper\nosxkeychain\0",
            "global\0credential.https://github.com.helper\n!gh\0",
        ))
        .is_empty());
    }

    /// A `Command::new("git")` anywhere in the workspace's sources outside
    /// this module, or a raw `hg` command outside [`crate::hg`],
    /// bypasses the hardening. Tests build repository fixtures with
    /// [`fixture`]; a raw one must say `git-guard: test fixture` (or
    /// `hg-guard: test fixture`) on the line or the one above, and the
    /// test-only files listed here are fixtures throughout.
    #[test]
    fn every_host_git_and_hg_command_comes_from_the_hardened_builder() {
        const TEST_ONLY_FILES: &[&str] = &["tui/diff_source_oc.rs", "tui/parity_browser.rs"];
        // (program, its builder, the fixture marker)
        const GUARDED: &[(&str, &str, &str)] = &[
            ("git", "telchar-core/src/git.rs", "git-guard: test fixture"),
            ("hg", "telchar-core/src/hg.rs", "hg-guard: test fixture"),
        ];
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut offenders = Vec::new();
        let mut stack = vec![crates.to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                let name = e.file_name();
                if p.is_dir() {
                    if name != "target" && name != "tests" && name != "benches" {
                        stack.push(p);
                    }
                    continue;
                }
                let Some(rel) = p.to_str() else { continue };
                if !rel.ends_with(".rs")
                    || !rel.contains("/src/")
                    || TEST_ONLY_FILES.iter().any(|f| rel.ends_with(f))
                {
                    continue;
                }
                let text = std::fs::read_to_string(&p).unwrap();
                offenders.extend(raw_commands(rel, &text, GUARDED));
            }
        }
        assert!(
            offenders.is_empty(),
            "run host git through telchar_core::git::command and hg through \
             telchar_core::hg::command: {offenders:#?}"
        );
    }

    /// The unmarked raw `Command::new` of a guarded program in `text`
    /// (the file `rel`), as `rel:line`.
    fn raw_commands(rel: &str, text: &str, guarded: &[(&str, &str, &str)]) -> Vec<String> {
        let lines: Vec<&str> = text.lines().collect();
        let mut out = Vec::new();
        for (program, builder, mark) in guarded {
            if rel.ends_with(builder) {
                continue;
            }
            let needle = format!("Command::new(\"{program}\"");
            for (i, l) in lines.iter().enumerate() {
                let squashed: String = l.chars().filter(|c| !c.is_whitespace()).collect();
                if !squashed.contains(&needle) {
                    continue;
                }
                let marked = |j: usize| lines.get(j).is_some_and(|x| x.contains(mark));
                if !(marked(i) || (i > 0 && marked(i - 1))) {
                    out.push(format!("{rel}:{}", i + 1));
                }
            }
        }
        out
    }

    #[test]
    fn the_guard_catches_raw_git_and_hg() {
        let guarded = &[
            ("git", "src/git.rs", "git-guard: test fixture"),
            ("hg", "src/hg.rs", "hg-guard: test fixture"),
        ];
        let text = concat!(
            "let a = Command::new(\"hg\");\n",
            "let b = Command :: new( \"git\" );\n",
            "// hg-guard: test fixture\n",
            "let c = Command::new(\"hg\");\n",
            "let d = Command::new(\"hg\"); // git-guard: test fixture\n",
        );
        assert_eq!(
            raw_commands("x/src/vcs.rs", text, guarded),
            ["x/src/vcs.rs:2", "x/src/vcs.rs:1", "x/src/vcs.rs:5"]
        );
        assert_eq!(
            raw_commands("x/src/hg.rs", text, guarded),
            ["x/src/hg.rs:2"]
        );
    }

    /// A fixture reads none of the developer's git settings (#380): not a
    /// `~/.gitconfig` that signs commits with a key nobody has, runs a
    /// failing hook and names another default branch, nor the system
    /// config, nor the global ignore and attributes files (#385). It
    /// commits, unsigned, as the fixed test identity, which the
    /// repository's own config still overrides.
    #[test]
    fn fixtures_leave_out_the_developers_git_config() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let hooks = tmp.path().join("hooks");
        let repo = tmp.path().join("repo");
        for d in [&home, &hooks, &repo] {
            std::fs::create_dir_all(d).unwrap();
        }
        telchar_test_support::write_executable(hooks.join("pre-commit"), "#!/bin/sh\nexit 1\n");
        let config = format!(
            "[user]\n\tname = Developer\n\temail = dev@example.invalid\n\t\
             signingkey = 0000000000000000DEADBEEF00000000\n\
             [commit]\n\tgpgsign = true\n[tag]\n\tgpgsign = true\n\
             [init]\n\tdefaultBranch = elsewhere\n[core]\n\thooksPath = {}\n",
            hooks.display()
        );
        std::fs::write(home.join(".gitconfig"), &config).unwrap();
        std::fs::create_dir_all(home.join(".config/git")).unwrap();
        std::fs::write(home.join(".config/git/config"), &config).unwrap();
        std::fs::write(home.join(".config/git/ignore"), "*.rs\n").unwrap();
        std::fs::write(home.join(".config/git/attributes"), "*.txt binary\n").unwrap();
        let git = |args: &[&str]| {
            let o = fixture()
                .current_dir(&repo)
                .env("HOME", &home)
                .env("XDG_CONFIG_HOME", home.join(".config"))
                .env("GNUPGHOME", home.join(".gnupg"))
                .args(args)
                .output()
                .unwrap();
            let err = String::from_utf8_lossy(&o.stderr);
            assert!(o.status.success(), "git {args:?}: {err}");
            String::from_utf8_lossy(&o.stdout).trim().to_string()
        };
        git(&["init", "-q"]);
        git(&["commit", "-q", "--allow-empty", "-m", "one"]);
        git(&["tag", "-a", "-m", "t", "v1"]);
        assert_ne!(git(&["branch", "--show-current"]), "elsewhere");
        assert_eq!(
            git(&["log", "-1", "--format=%G?|%an <%ae>"]),
            "N|Telchar Tests <tests@telchar.invalid>"
        );
        let scopes = git(&["config", "--list", "--show-scope"]);
        let file = fixture_global_config().parent().unwrap();
        assert!(
            scopes.lines().all(|l| l.starts_with("local\t")
                || l.starts_with("global\tuser.")
                || l == format!(
                    "global\tcore.excludesfile={}",
                    file.join("ignore").display()
                )
                || l == format!(
                    "global\tcore.attributesfile={}",
                    file.join("attributes").display()
                )),
            "{scopes}"
        );
        // The developer's global ignore and attributes files are not read.
        std::fs::write(repo.join("a.rs"), "fn main() {}\n").unwrap();
        assert_eq!(git(&["status", "--porcelain", "a.rs"]), "?? a.rs");
        assert_eq!(
            git(&["check-attr", "binary", "a.txt"]),
            "a.txt: binary: unspecified"
        );
        git(&["config", "user.name", "Repo Owner"]);
        git(&["commit", "-q", "--allow-empty", "-m", "two"]);
        assert_eq!(git(&["log", "-1", "--format=%an"]), "Repo Owner");
    }

    /// A fixture never passes on the settings a parent process hands down
    /// in `GIT_CONFIG_COUNT` or `GIT_CONFIG_PARAMETERS` (how an agent's
    /// shell signs commits); `tests/fixture_git_env.rs` runs one with them
    /// set.
    #[test]
    fn fixtures_drop_the_config_passed_down_in_the_environment() {
        let c = fixture();
        let envs: Vec<_> = c.get_envs().collect();
        for v in ["GIT_CONFIG_COUNT", "GIT_CONFIG_PARAMETERS"] {
            assert!(envs.contains(&(OsStr::new(v), None)), "{v}: {envs:?}");
        }
    }

    /// The fixtures' global config sits in a folder only this user can
    /// write (on Linux, the temporary folder is shared), and holds only
    /// the test identity and the global ignore and attributes files, both
    /// empty and in the same folder.
    #[test]
    fn the_fixture_config_is_private_and_holds_the_identity_and_empty_files() {
        let file = fixture_global_config();
        let dir = file.parent().unwrap();
        let (ignore, attributes) = (dir.join("ignore"), dir.join("attributes"));
        assert_eq!(
            std::fs::read_to_string(file).unwrap(),
            format!(
                "[user]\n\tname = Telchar Tests\n\temail = tests@telchar.invalid\n\
                 [core]\n\texcludesFile = \"{}\"\n\tattributesFile = \"{}\"\n",
                ignore.display(),
                attributes.display()
            )
        );
        for f in [&ignore, &attributes] {
            assert_eq!(std::fs::read_to_string(f).unwrap(), "", "{}", f.display());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            // SAFETY: geteuid has no preconditions.
            let uid = unsafe { libc::geteuid() };
            for p in [file, ignore.as_path(), attributes.as_path(), dir] {
                let m = std::fs::symlink_metadata(p).unwrap();
                assert!(!m.file_type().is_symlink(), "{}", p.display());
                assert_eq!(m.uid(), uid, "{}", p.display());
            }
            let dir = std::fs::metadata(file.parent().unwrap()).unwrap();
            assert_eq!(dir.mode() & 0o022, 0, "{:o}", dir.mode());
        }
        let c = fixture();
        let global = c
            .get_envs()
            .find(|(k, _)| *k == "GIT_CONFIG_GLOBAL")
            .and_then(|(_, v)| v);
        assert_eq!(global, Some(file.as_os_str()));
    }
}
