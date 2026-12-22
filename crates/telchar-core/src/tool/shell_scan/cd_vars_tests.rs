//! `HOME=…`, `CDPATH=…`, `PWD=…`, `OLDPWD=…` on a command line (#456):
//! the working folder is only known when the line runs when something
//! the assignment reaches resolves against the variable (`cd`, `~`,
//! `$HOME`...), not for any assignment at all. A prefix assignment
//! reaches its own command; one that lasts in the shell, the whole line.

use super::{analyze, home, Analysis};
use std::path::Path;

fn full(src: &str) -> Analysis {
    analyze(src, Path::new("/workspace")).unwrap_or_else(|e| panic!("{src:?}: {e}"))
}

fn unknown(src: &str) -> bool {
    full(src).unknown_cwd
}

/// The command from #450 and #456, and others the variables change
/// nothing in: checked command by command, as without the assignment.
#[test]
fn an_assignment_nothing_uses_leaves_the_folder_known() {
    for src in [
        "HOME=x go build",
        "HOME=/w/home PATH=/w/bin:/usr/bin GOTOOLCHAIN=local GOPATH=/w/go GOCACHE=/w/cache go tool mage docs impact 2>&1; echo \"exit: $?\"",
        "HOME=/w PATH=/usr/bin go tool mage docs impact 2>&1; echo \"exit: $?\"",
        "HOME=/w/home GOPATH=/w/go go test ./... | tee out.txt",
        "env HOME=/x go build",
        "CDPATH=/etc ls",
        "PWD=/ make",
        "OLDPWD=/etc git status",
        "home=/x cargo build",
        "HOME=/x go build && cd sub",
        "HOME=/x go build; echo done; ls -la",
        "HOME=/x cat /etc/hosts",
        "HOME=/x ls $HOMEX $GOPATH ${GOCACHE}/x",
    ] {
        assert!(!unknown(src), "{src}: {:?}", full(src));
    }
}

/// A prefix assignment is in its command's environment only: a `cd`
/// after it goes to the real home, which is checked as such.
#[test]
fn a_prefix_assignment_does_not_reach_the_next_command() {
    let h = home().display().to_string();
    for src in ["HOME=/etc go build; cd", "HOME=/etc go build && cd && ls"] {
        let a = full(src);
        assert!(!a.unknown_cwd, "{src}: {a:?}");
        assert!(a.directories.contains(&h), "{src}: {a:?}");
    }
}

/// What the variables change keeps the folder only known at run time:
/// `cd` and its kin (in the command or a string it runs), `~`, the
/// variables expanded or reached indirectly, and anything the scan can't
/// see into.
#[test]
fn an_assignment_something_uses_keeps_the_folder_unknown() {
    for src in [
        "HOME=x cd",
        "HOME=x; cd",
        "HOME=x\ncd",
        "HOME=/etc; ls ~",
        "HOME=/etc ls ~",
        "HOME=/etc ls ~/x",
        "HOME=/etc ls ~root",
        "HOME=/etc ls $HOME/x",
        "HOME=/etc ls \"$HOME\"/x",
        "HOME=/etc ls ${HOME}/x",
        "HOME=/etc ls ${#HOME}",
        "HOME=/etc ls ${HOME:-/x}",
        "home=/etc ls $~home",
        "HOME=/etc ls ${!x}",
        "HOME=/etc ls ${(P)x}",
        "HOME=/etc ls $'\\x7e'",
        "CDPATH=/etc cd ssh",
        "cdpath=(/etc); cd ssh",
        "cdpath[1]=/etc; cd ssh",
        "CDPATH=/etc pushd ssh",
        "PWD=/ cd ..",
        "PWD=/ ls $PWD",
        "OLDPWD=/etc cd -",
        "OLDPWD=/etc ls ~-",
        "HOME+=/x; cd",
        "HOME=/etc pushd",
        "HOME=/etc popd",
        "HOME=/etc chdir",
        "HOME=/etc /usr/bin/cd",
        "HOME=/etc c''d",
        "HOME=/etc c\\d",
        "HOME=/etc command cd",
        "HOME=/etc builtin cd",
        "HOME=/etc echo $(cd; pwd)",
        "HOME=/etc echo `cd; pwd`",
        "echo `HOME=/etc; cd`",
        "HOME=/etc sh -c 'cd; rm x'",
        "HOME=/etc sh -c 'c\\d; rm x'",
        "HOME=/etc bash -c $'\\x63d; rm x'",
        "HOME=/etc zsh -c 'ls ~'",
        "env HOME=/etc sh -c 'cd'",
        "HOME=/etc; zsh -c 'cd; rm x'",
        "HOME=/etc; for d in a; do cd; done",
        "for d in a b; do cd; HOME=/etc; done",
        "HOME=/etc :; cd",
        "HOME=/etc eval cd",
        "HOME=/etc $cmd",
        "HOME=/etc exec go build",
        "HOME=/etc cat <<EOF\nx\nEOF",
        "f() { cd; rm x; }; HOME=/etc f",
        "function f { cd; }; HOME=/etc f",
        "HOME=/etc f; f() { :; }",
        ". ./env.sh; HOME=/etc go build",
        "source env.sh; HOME=/etc g",
        "eval 'f() { cd; }'; HOME=/etc f",
        "autoload f; HOME=/etc f",
        "HOME=/etc; . ./x.sh",
        "HOME=/etc; source x.sh",
        "export HOME=/etc; go build",
        "local CDPATH=/etc",
        "read HOME",
        "set -P; cd sub/..",
        "HOME=/etc git log HEAD~1",
    ] {
        assert!(unknown(src), "{src}: {:?}", full(src));
    }
}

/// Every variable, with what it may change and with what it can't.
/// Bounded: a few hundred short lines.
#[test]
fn every_variable_with_every_use() {
    let uses = [
        "cd",
        "cd x",
        "cd -",
        "pushd x",
        "popd",
        "ls ~",
        "ls ~/x",
        "ls $HOME",
        "ls ${PWD}/x",
        "ls $OLDPWD",
        "ls $CDPATH",
        "ls $home",
        "ls ${cdpath}",
        "sh -c 'cd x'",
    ];
    let others = [
        "go build",
        "make -j4",
        "cat notes",
        "git status",
        "cargo test 2>&1",
    ];
    for var in ["HOME", "home", "CDPATH", "cdpath", "PWD", "OLDPWD"] {
        for u in uses {
            for src in [
                format!("{var}=/etc {u}"),
                format!("{var}=/etc; {u}"),
                format!("{var}=/etc; true && {u}"),
                format!("env {var}=/etc {u}"),
            ] {
                assert!(unknown(&src), "{src}");
            }
        }
        for o in others {
            for src in [
                format!("{var}=/etc {o}"),
                format!("{var}=/etc; {o}"),
                format!("env {var}=/etc {o}"),
                format!("{var}=/etc {o}; cd sub"),
                format!("{var}=/etc {o} | {o}"),
            ] {
                assert!(!unknown(&src), "{src}: {:?}", full(&src));
            }
        }
    }
}
