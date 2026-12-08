//! `telchar headless sign` (D101): the command line around
//! [`telchar_core::sign_work`].
//!
//! Two ways to the go-ahead, and no `--yes`:
//! - a person at a terminal confirms the plan there (a pager shows the
//!   diff, `$EDITOR` writes a squash message unless one is given);
//! - otherwise (a model's command: no terminal, a terminal inside the
//!   sandbox, or one the shell tool started), only a single-use approval
//!   bound to the plan signs: Telchar's shell tool gives one to this one
//!   process once the person approves the plan in its permission prompt
//!   ([`sign_work::Approvals`]). The squash message then comes from `-m`
//!   or `--message-file`.
//!
//! NAME is a `telchar headless` agent: its `agent.json` gives the
//! repositories, its worktrees folder and the signing profile. `--repo`,
//! `--worktrees` and the profile flags override them; with `--repo` and
//! `--worktrees`, NAME may be left out (`--branch` then names the branch).
//! An agent with several repositories (D110): `--repo NAME|PATH` picks
//! one; at a terminal without it, each comes in turn; for a model, the one
//! with work ready (several are refused: sign one at a time).

use anyhow::{anyhow, Context, Result};
use std::io::{IsTerminal, Read, Write};
use std::path::PathBuf;
use telchar_core::sign_work::{self, Args, Git, Io, Plan};

#[derive(clap::Subcommand, Debug, Clone)]
pub(crate) enum HeadlessCmd {
    /// Sign a headless agent's work: show its branches, scan them for
    /// forbidden terms and AI attribution, squash each into one commit
    /// (or --keep them), re-sign them as you, verify, and print the push
    /// and pull request commands without running them.
    Sign(SignArgs),
}

#[derive(clap::Args, Debug, Clone, Default)]
pub(crate) struct SignArgs {
    /// The agent whose work to sign (as `telchar headless` saved it: its
    /// repository, worktrees and signing profile). May be left out with
    /// --repo and --worktrees.
    #[arg(value_name = "NAME")]
    name: Option<String>,
    /// Sign only this branch.
    #[arg(value_name = "BRANCH")]
    branch: Option<String>,
    /// Sign only this branch (for when NAME is left out).
    #[arg(
        long = "branch",
        value_name = "BRANCH",
        id = "branch_flag",
        conflicts_with = "branch"
    )]
    branch_flag: Option<String>,
    /// The repository: one of the agent's, by name or path (default: each
    /// of them in turn), or with --worktrees any.
    #[arg(long, value_name = "NAME|PATH")]
    repo: Option<PathBuf>,
    /// The folder holding the worktrees (default: the agent's).
    #[arg(long, value_name = "DIR")]
    worktrees: Option<PathBuf>,
    /// Keep each branch's commits instead of squashing them into one.
    #[arg(long)]
    keep: bool,
    /// Compare branches with this ref (default: origin/HEAD, else main or
    /// master).
    #[arg(long, value_name = "REF")]
    base: Option<String>,
    /// A forbidden term, as a pattern matched without regard to case
    /// (repeatable). AI attribution is always looked for.
    #[arg(long = "forbid", value_name = "PATTERN")]
    forbid: Vec<String>,
    /// Sign even when forbidden terms or AI attribution are found.
    #[arg(long)]
    yes_forbidden: bool,
    /// The signer's name (default: your global git user.name).
    #[arg(long = "name", value_name = "NAME", id = "signer_name")]
    signer_name: Option<String>,
    /// The signer's email (default: your global git user.email).
    #[arg(long, value_name = "EMAIL")]
    email: Option<String>,
    /// The signing key (default: your global git user.signingkey).
    #[arg(long, value_name = "KEY")]
    key: Option<String>,
    /// The GPG home holding the key (default: $GNUPGHOME, else gpg's own).
    #[arg(long, value_name = "DIR")]
    gnupghome: Option<PathBuf>,
    /// The gpg program (default: your global git gpg.program, else gpg).
    #[arg(long, value_name = "PROGRAM")]
    gpg_program: Option<PathBuf>,
    /// The squash message (instead of the editor; needed without a
    /// terminal).
    #[arg(
        short = 'm',
        long,
        value_name = "MESSAGE",
        conflicts_with = "message_file"
    )]
    message: Option<String>,
    /// A file holding the squash message.
    #[arg(long, value_name = "FILE")]
    message_file: Option<PathBuf>,
    /// Show the plan (branches, commits, diff --stat, scan, message) and
    /// change nothing.
    #[arg(long)]
    preview: bool,
}

impl SignArgs {
    /// The core's arguments (the shell tool reads a command into the same,
    /// with [`Args::parse`]; a test keeps the two readings the same).
    pub(crate) fn args(&self) -> Args {
        Args {
            name: self.name.clone(),
            branch: self.branch.clone(),
            branch_flag: self.branch_flag.clone(),
            repo: self.repo.clone(),
            worktrees: self.worktrees.clone(),
            keep: self.keep,
            base: self.base.clone(),
            forbid: self.forbid.clone(),
            yes_forbidden: self.yes_forbidden,
            signer_name: self.signer_name.clone(),
            email: self.email.clone(),
            key: self.key.clone(),
            gnupghome: self.gnupghome.clone(),
            gpg_program: self.gpg_program.clone(),
            message: self.message.clone(),
            message_file: self.message_file.clone(),
            preview: self.preview,
        }
    }
}

/// Run `telchar headless ...`.
pub(crate) fn run(what: HeadlessCmd) -> Result<()> {
    match what {
        HeadlessCmd::Sign(args) => {
            let git = Git::new();
            let person = person_here();
            let cwd = std::env::current_dir()?;
            let a = args.args();
            let reqs = a.requests(&git, &cwd, person)?;
            let mut io = Terminal { person };
            sign_each(&reqs, &mut io, |req, io| {
                sign_work::sign(&git, req, io, a.preview).map(|_| ())
            })
        }
    }
}

/// Sign each repository's request in turn (D110: an agent's repositories
/// one after another at a terminal, each with its own plan, scan and
/// question). A no, or a failure, in one moves on to the next and changes
/// nothing in it; the run fails if any failed.
fn sign_each<I: sign_work::Io>(
    reqs: &[sign_work::Request],
    io: &mut I,
    mut sign: impl FnMut(&sign_work::Request, &mut I) -> Result<()>,
) -> Result<()> {
    let several = reqs.len() > 1;
    let mut failed = Vec::new();
    for req in reqs {
        if several {
            io.say(&format!("\n== {} ==\n", req.repo.display()));
        }
        if let Err(e) = sign(req, io) {
            if !several {
                return Err(e);
            }
            io.say(&format!("{}: {e:#}\n", req.repo.display()));
            failed.push(req.repo.display().to_string());
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(anyhow!("nothing was signed in {}", failed.join(", ")))
    }
}

/// Whether a person is at a terminal here: there is one, and this isn't a
/// command Telchar's shell tool runs for a model (its marker, or the
/// sandbox, which a model can't leave: a terminal made with `script`
/// inside it is still the model's).
fn person_here() -> bool {
    person_here_given(
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/tty")
            .is_ok(),
        std::env::var_os(sign_work::SHELL_TOOL_VAR).is_some(),
        sign_work::sandboxed(),
    )
}

fn person_here_given(tty: bool, shell_tool: bool, sandboxed: bool) -> bool {
    tty && !shell_tool && !sandboxed
}

/// What the person sees and answers on: stdout, a pager, `$EDITOR`, and
/// `/dev/tty` for the confirmation; or, with no person here, the
/// approval Telchar's shell tool gave.
struct Terminal {
    person: bool,
}

/// Only a typed yes signs.
fn yes(line: &str) -> bool {
    matches!(line.trim(), "y" | "Y" | "yes" | "Yes" | "YES")
}

/// What the command says when there's neither a person nor an approval.
pub(crate) const NO_APPROVAL: &str = "signing needs a person to approve it: in their own terminal, or in the permission prompt when a model runs this command through Telchar's shell tool. There's neither here, so nothing was signed.";

impl Io for Terminal {
    fn say(&mut self, text: &str) {
        print!("{}", crate::render::safe(text));
        let _ = std::io::stdout().flush();
    }

    fn show_diff(&mut self, branch: &str, diff: &[u8]) {
        let text = crate::render::safe(&String::from_utf8_lossy(diff));
        if !self.person || !std::io::stdout().is_terminal() {
            println!("{text}");
            return;
        }
        let pager = std::env::var("PAGER")
            .ok()
            .filter(|p| !p.trim().is_empty())
            .unwrap_or_else(|| "less".into());
        let child = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(&pager)
            .stdin(std::process::Stdio::piped())
            .spawn();
        match child {
            Ok(mut c) => {
                if let Some(mut i) = c.stdin.take() {
                    let _ = i.write_all(text.as_bytes());
                }
                let _ = c.wait();
            }
            Err(_) => println!("{branch}:\n{text}"),
        }
    }

    fn confirm(&mut self, question: &str, plan: &Plan) -> Result<bool> {
        if !self.person {
            let id = std::env::var(sign_work::APPROVAL_VAR).map_err(|_| anyhow!(NO_APPROVAL))?;
            sign_work::Approvals::system()
                .claim(&Git::new(), &plan.repo, &id, &plan.hash)
                .context("nothing was signed")?;
            return Ok(true);
        }
        let mut tty = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/tty")
            .map_err(|_| anyhow!(NO_APPROVAL))?;
        write!(tty, "{} [y/N] ", crate::render::safe(question))?;
        tty.flush()?;
        let mut line = Vec::new();
        let mut b = [0u8; 1];
        while let Ok(1) = tty.read(&mut b) {
            if b[0] == b'\n' {
                break;
            }
            line.push(b[0]);
        }
        Ok(yes(&String::from_utf8_lossy(&line)))
    }

    fn edit(&mut self, initial: &[u8]) -> Result<Vec<u8>> {
        sign_work::edit_with(&editor(), initial).context("editing the squash message")
    }
}

/// `$VISUAL`, else `$EDITOR`, else `vi`.
fn editor() -> String {
    ["VISUAL", "EDITOR"]
        .iter()
        .find_map(|v| std::env::var(v).ok().filter(|e| !e.trim().is_empty()))
        .unwrap_or_else(|| "vi".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use std::path::Path;
    use telchar_core::sign_work::{Mode, Profile};

    #[derive(Parser)]
    struct T {
        #[command(subcommand)]
        what: HeadlessCmd,
    }

    fn parse(argv: &[&str]) -> std::result::Result<SignArgs, clap::Error> {
        let mut all = vec!["t"];
        all.extend(argv);
        T::try_parse_from(all).map(|t| match t.what {
            HeadlessCmd::Sign(a) => a,
        })
    }

    fn request(a: &SignArgs) -> Result<sign_work::Request> {
        // No agents here: an empty folder stands in for theirs.
        let none = tempfile::tempdir().unwrap();
        a.args().request_in(
            &Git::new(),
            Path::new("/"),
            true,
            &none.path().join("agents"),
        )
    }

    #[test]
    fn without_a_name_the_overrides_and_branch_flag_say_it_all() {
        let a = parse(&[
            "sign",
            "--repo",
            "/r",
            "--worktrees",
            "/w",
            "--branch",
            "task-1",
            "--name",
            "S",
            "--email",
            "s@example.invalid",
            "--key",
            "ABCD",
        ])
        .unwrap();
        let r = request(&a).unwrap();
        assert_eq!(
            (r.repo, r.worktrees, r.branch.as_deref()),
            (PathBuf::from("/r"), PathBuf::from("/w"), Some("task-1"))
        );
        assert!(parse(&["sign", "x", "b", "--branch", "c"]).is_err());
        let e = request(&parse(&["sign"]).unwrap()).unwrap_err().to_string();
        assert!(e.contains("NAME"), "{e}");
        let e = request(&parse(&["sign", "--repo", "/r"]).unwrap())
            .unwrap_err()
            .to_string();
        assert!(e.contains("--worktrees"), "{e}");
    }

    #[test]
    fn there_is_no_yes_flag() {
        for flag in ["--yes", "-y", "--no-confirm", "--force", "--approval"] {
            assert!(
                parse(&["sign", "--repo", "/r", "--worktrees", "/w", flag]).is_err(),
                "{flag} must not exist: the go-ahead stays a person's"
            );
        }
    }

    #[test]
    fn only_a_typed_yes_confirms() {
        for l in ["y", "Y", "yes", " yes \r"] {
            assert!(yes(l), "{l:?}");
        }
        for l in ["", "n", "no", "yess", "sure", "ye"] {
            assert!(!yes(l), "{l:?}");
        }
    }

    #[test]
    fn a_terminal_is_a_persons_only_outside_the_shell_tool_and_the_sandbox() {
        assert!(person_here_given(true, false, false));
        assert!(!person_here_given(false, false, false));
        assert!(!person_here_given(true, true, false), "the shell tool's");
        assert!(
            !person_here_given(true, false, true),
            "a terminal made in the sandbox"
        );
    }

    #[test]
    fn profile_flags_win_over_config() {
        let a = parse(&[
            "sign",
            "--repo",
            "/nonexistent-repo",
            "--worktrees",
            "/w",
            "--name",
            "Signer",
            "--email",
            "signer@example.invalid",
            "--key",
            "ABCDEF0123456789",
            "--gnupghome",
            "/g",
            "--gpg-program",
            "/p/gpg",
            "--keep",
            "--forbid",
            "secret-client",
            "--yes-forbidden",
            "--base",
            "main",
        ])
        .unwrap();
        let r = request(&a).unwrap();
        assert_eq!(
            r.profile,
            Profile {
                name: "Signer".into(),
                email: "signer@example.invalid".into(),
                key: "ABCDEF0123456789".into(),
                gnupghome: Some("/g".into()),
                program: Some("/p/gpg".into()),
            }
        );
        assert_eq!(r.mode, Mode::Keep);
        assert_eq!(r.forbidden, ["secret-client"]);
        assert!(r.yes_forbidden);
        assert_eq!(r.base.as_deref(), Some("main"));
    }

    /// The shell tool reads a command's arguments with `Args::parse`, the
    /// command line with clap: they must agree, or an approved plan
    /// wouldn't match the command's (it then refuses, but it shouldn't).
    #[test]
    fn the_shell_tools_reading_matches_the_command_lines() {
        let cases: &[&[&str]] = &[
            &["--repo", "/r", "--worktrees", "/w"],
            &["--repo=/r", "--worktrees=/w", "task"],
            &[
                "--repo",
                "/r",
                "--worktrees",
                "/w",
                "--keep",
                "--base",
                "origin/dev",
            ],
            &[
                "--repo",
                "/r",
                "--worktrees",
                "/w",
                "-m",
                "Subject\n\nBody",
                "t",
            ],
            &["--repo", "/r", "--worktrees", "/w", "--message", "x"],
            &[
                "--repo",
                "/r",
                "--worktrees",
                "/w",
                "--message-file",
                "m.txt",
                "--preview",
            ],
            &[
                "--repo",
                "/r",
                "--worktrees",
                "/w",
                "--forbid",
                "a",
                "--forbid=b",
                "--yes-forbidden",
            ],
            &[
                "--repo",
                "/r",
                "--worktrees",
                "/w",
                "--name",
                "S",
                "--email",
                "s@example.invalid",
                "--key",
                "K",
                "--gnupghome",
                "/g",
                "--gpg-program",
                "/p",
            ],
            &["--repo", "/r", "--worktrees", "/w", "--", "--preview"],
            &["sk-work"],
            &["sk-work", "task"],
            &["--repo", "/r", "--worktrees", "/w", "--branch", "t"],
            &["--repo=/r", "--worktrees", "/w", "--branch=t", "--keep"],
            &["sk-work", "--repo", "/elsewhere"],
        ];
        for c in cases {
            let mut argv = vec!["sign"];
            argv.extend_from_slice(c);
            let by_clap = parse(&argv).unwrap_or_else(|e| panic!("{c:?}: {e}")).args();
            let words: Vec<String> = c.iter().map(|s| s.to_string()).collect();
            let by_core = Args::parse(&words).unwrap_or_else(|e| panic!("{c:?}: {e}"));
            assert_eq!(by_clap, by_core, "{c:?}");
        }
        // What clap refuses, the shell tool's reading refuses too.
        let bad: &[&[&str]] = &[
            &["--repo", "/r", "--worktrees", "/w", "--yes"],
            &["a", "b", "--branch", "c"],
            &["--repo", "/r", "--worktrees", "/w", "--keep=1"],
            &["--repo", "/r", "--worktrees", "/w", "a", "b", "c"],
            &[
                "--repo",
                "/r",
                "--worktrees",
                "/w",
                "-m",
                "x",
                "--message-file",
                "f",
            ],
        ];
        for c in bad {
            let mut argv = vec!["sign"];
            argv.extend_from_slice(c);
            assert!(parse(&argv).is_err(), "clap took {c:?}");
            let words: Vec<String> = c.iter().map(|s| s.to_string()).collect();
            assert!(Args::parse(&words).is_err(), "core took {c:?}");
        }
    }

    #[test]
    fn the_help_says_nothing_is_pushed() {
        let h = crate::cli::help(&["headless", "sign"]);
        assert!(h.contains("without running them"), "{h}");
        assert!(h.contains("--keep") && h.contains("--yes-forbidden"), "{h}");
        assert!(
            h.contains("--message-file") && h.contains("--preview"),
            "{h}"
        );
    }

    struct Said(String);
    impl Io for Said {
        fn say(&mut self, text: &str) {
            self.0.push_str(text);
        }
        fn show_diff(&mut self, _branch: &str, _diff: &[u8]) {}
        fn confirm(&mut self, _question: &str, _plan: &Plan) -> Result<bool> {
            Ok(false)
        }
        fn edit(&mut self, initial: &[u8]) -> Result<Vec<u8>> {
            Ok(initial.to_vec())
        }
    }

    fn req(repo: &str) -> sign_work::Request {
        sign_work::Request {
            repo: PathBuf::from(repo),
            worktrees: PathBuf::from("/w"),
            branch: None,
            base: None,
            mode: Mode::Keep,
            forbidden: Vec::new(),
            yes_forbidden: false,
            profile: Profile {
                name: "S".into(),
                email: "s@example.invalid".into(),
                key: "0123456789ABCDEF".into(),
                gnupghome: None,
                program: None,
            },
            message: None,
            interactive: true,
            held: None,
        }
    }

    /// D110: each repository in turn, under its own heading; a failure in
    /// one is reported and the next still comes; the run fails naming it.
    #[test]
    fn each_repository_is_signed_in_turn_and_a_failure_doesnt_stop_the_rest() {
        let mut io = Said(String::new());
        let mut seen = Vec::new();
        let r = sign_each(&[req("/a"), req("/b"), req("/c")], &mut io, |r, _| {
            seen.push(r.repo.clone());
            if r.repo == Path::new("/b") {
                anyhow::bail!("no key")
            }
            Ok(())
        });
        assert_eq!(seen, [Path::new("/a"), Path::new("/b"), Path::new("/c")]);
        assert_eq!(r.unwrap_err().to_string(), "nothing was signed in /b");
        assert!(
            io.0.contains("== /a ==") && io.0.contains("== /c =="),
            "{}",
            io.0
        );
        assert!(io.0.contains("/b: no key"), "{}", io.0);
        // One repository: as before, no heading, its own error.
        let mut io = Said(String::new());
        let r = sign_each(&[req("/a")], &mut io, |_, _| anyhow::bail!("no key"));
        assert_eq!(r.unwrap_err().to_string(), "no key");
        assert!(io.0.is_empty());
    }
}
