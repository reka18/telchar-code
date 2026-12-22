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
/// A line continuation inside a string a shell runs joins `c\<newline>d`
/// into `cd` there (sh, Bash and Zsh): the text check drops it, and any
/// `cd` the analysis finds in a string the assignment reaches counts,
/// however it is spelled.
#[test]
fn a_cd_split_by_a_line_continuation_is_seen() {
    for src in [
        "CDPATH=/etc sh -c 'c\\\nd ssh && echo x > moduli'",
        "HOME=/etc sh -c 'c\\\nd && rm -rf passwd'",
        "HOME=/etc bash -c 'pu\\\nshd'",
        "HOME=/etc zsh -c 'c\\\nd; rm x'",
        "HOME=/etc; sh -c 'c\\\nd && rm -rf passwd'",
        "CDPATH=/etc; sh -c 'c\\\nd ssh'",
        "sh -c 'HOME=/etc; c\\\nd && rm -rf passwd'",
        "sh -c 'HOME=/etc c\\\nd && rm -rf passwd'",
        "HOME=/etc eval 'c\\\nd && rm -rf passwd'",
        "HOME=/etc; eval 'c\\\nd && rm -rf passwd'",
        "HOME=/etc find . -exec sh -c 'c\\\nd && rm -rf passwd' \\;",
        "HOME=/etc; find . -exec sh -c 'c\\\nd' \\;",
        "HOME=/etc command c\\\nd",
        "HOME=/etc sh -c \"c\\\\\nd && rm -rf passwd\"",
        "HOME=/etc env sh -c 'c\\\nd'",
        "env HOME=/etc sh -c 'c\\\nd'",
    ] {
        assert!(unknown(src), "{src:?}: {:?}", full(src));
    }
    // What the assignment check rests on beyond the text: the analysis
    // finds the `cd` in the string.
    for src in [
        "sh -c 'c\\\nd sub'",
        "eval 'c\\\nd sub'",
        "find . -exec sh -c 'c\\\nd' \\;",
    ] {
        assert!(full(src).cd_seen, "{src:?}");
    }
    assert!(!full("sh -c 'ls sub'").cd_seen);
    // In front of a command, still that command's only.
    assert!(!unknown("HOME=/etc go build; sh -c 'c\\\nd sub'"));
}

/// A computed command name may be `cd`, after `HOME=…` for the rest of
/// the shell or not: `x=c; ${x}d sub` goes where only the run knows.
#[test]
fn a_computed_command_name_counts() {
    for src in [
        "HOME=/etc; x=c; ${x}d; rm -rf passwd",
        "HOME=/etc; $cmd",
        "CDPATH=/etc; \"$c\" ssh",
        "x=c; ${x}d sub",
    ] {
        assert!(unknown(src), "{src}: {:?}", full(src));
    }
}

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

/// Every way the line can set one of the variables, past a plain
/// assignment, `export` or `read`: each followed by what uses it. The
/// scan can't follow these to their uses, so any of them keeps the
/// folder only known at run time.
#[test]
fn every_way_of_setting_the_variables_counts() {
    for src in [
        // A loop variable.
        "for HOME in /etc; do cd; rm -rf passwd; done",
        "for CDPATH in /etc; do cd ssh && echo x > moduli; done",
        "for PWD in /; do cd ..; done",
        "for HOME (/etc) cd",
        "for x HOME in a /etc; do cd; done",
        "select HOME in /etc; do cd; rm -rf passwd; done",
        "for HOME in /etc; do sh -c 'cd; rm x'; done",
        // A nameref.
        "declare -n r=HOME; r=/etc; cd; rm -rf passwd",
        "typeset -n r=CDPATH; r=/etc; cd ssh",
        "local -n r=HOME; r=/etc; cd",
        "declare -gn r=HOME; r=/etc; cd",
        "declare -n r; r=HOME; r=/etc; cd",
        "declare -n r=x; for r in HOME; do r=/etc; done; cd",
        "nameref r=HOME; r=/etc; cd",
        // A computed name.
        "x=HOME; printf -v \"$x\" /etc; cd; rm -rf passwd",
        "x=HOME; printf -v\"$x\" /etc; cd",
        "printf -v \"${x}\" %s /etc; cd",
        "print -v \"$x\" /etc; cd",
        "x=HOME; declare \"$x=/etc\"; cd",
        "x=HOME; export \"$x\"=/etc; cd",
        "x=HOME; local $x=/etc; cd",
        "read \"$x\" <<< /etc; cd",
        "getopts a: \"$x\"; cd",
        // A default assignment.
        ": ${CDPATH:=/etc}; cd ssh && echo x > moduli",
        ": ${HOME=/etc}; cd; rm -rf passwd",
        ": \"${HOME:=/etc}\"; cd",
        "echo ${PWD:=/}; cd ..",
        ": ${HOME::=/etc}; cd",
        ": ${=HOME:=/etc}; cd",
        ": ${cdpath[1]:=/etc}; cd ssh",
        ": ${!x:=/etc}; cd",
        ": ${(P)x:=/etc}; cd",
        "echo $(: ${HOME:=/etc}); cd",
        // `env` with options before the assignment.
        "env -i HOME=/etc sh -c 'cd; rm -rf passwd'",
        "env -u X HOME=/etc sh -c 'cd'",
        "env -- HOME=/etc sh -c 'cd'",
        "env -i -- CDPATH=/etc sh -c 'cd ssh'",
        "env -0 HOME=/etc sh -c 'cd'",
        "env - HOME=/etc sh -c 'cd'",
        "env -S 'HOME=/etc sh -c cd'",
        "env -i HOME=/etc sh -c 'c\\\nd && rm -rf passwd'",
        // Wrappers.
        "sudo HOME=/etc sh -c 'cd; rm -rf passwd'",
        "sudo -u root HOME=/etc sh -c 'cd'",
        "sudo env HOME=/etc sh -c 'cd'",
        "sudo -E env -i HOME=/etc sh -c 'cd'",
        "doas env HOME=/etc sh -c 'cd'",
        "nice env HOME=/etc sh -c 'cd'",
        "nice -n 5 env -i HOME=/etc sh -c 'cd'",
        "time HOME=/etc sh -c 'cd'",
        "time -p HOME=/etc sh -c 'cd'",
        "nohup env HOME=/etc sh -c 'cd'",
        "nohup env -i HOME=/etc sh -c 'cd'",
        "exec env -i HOME=/etc sh -c 'cd'",
        "command env -u X HOME=/etc sh -c 'cd'",
        "builtin env -i HOME=/etc sh -c 'cd'",
        "sudo nice env HOME=/etc sh -c 'cd'",
        "sudo HOME=/etc sh -c 'c\\\nd && rm -rf passwd'",
        "timeout 5 env -i HOME=/etc sh -c 'cd'",
        // A computed command name, which may be `cd`.
        "x=c; ${x}d /etc; rm -rf passwd",
        "x=c; ${x}d /etc && echo x > hosts",
        "c=cd; $c /etc; rm -rf passwd",
        "\"$c\" /etc; rm x",
        "command \"$c\" /etc; rm x",
        "builtin ${x}d /etc; rm x",
        "x=c; echo $(${x}d /etc; rm x)",
        // Zsh's `dirstack`, Bash's `DIRSTACK`.
        "dirstack=(/etc); cd -1; rm x",
        "dirstack[1]=/etc; cd -1; rm x",
        "DIRSTACK=(/etc); cd -1; rm x",
        "export dirstack=/etc; cd -1",
        "for dirstack in /etc; do cd -1; done",
        ": ${dirstack:=/etc}; cd -1",
        "env -i dirstack=/etc zsh -c 'cd -1'",
        "env -i HOME=/etc zsh -c 'cd -1'",
    ] {
        assert!(unknown(src), "{src:?}: {:?}", full(src));
    }
    // Ones the scan already caught some other way (`cd -`, `popd`, `~1`
    // are unknown whatever the variables hold), kept as guards.
    for src in [
        "for OLDPWD in /etc; do cd -; done",
        ": ${OLDPWD:=/etc}; cd -",
        "env --unset=X HOME=/etc sh -c 'cd'",
        "dirstack=(/etc); popd; rm -rf passwd",
        "dirstack[1]=/etc; cd ~1; rm x",
        "DIRSTACK[1]=/etc; cd ~1; rm x",
        "for dirstack in /etc; do popd; done",
    ] {
        assert!(unknown(src), "{src:?}: {:?}", full(src));
    }
}

/// #456 still holds for the forms above: an assignment in front of a
/// command, whatever wrappers and options carry it, is checked path by
/// path when nothing it reaches uses it.
#[test]
fn wrapped_assignments_nothing_uses_leave_the_folder_known() {
    for src in [
        "HOME=x go build",
        "env -i HOME=x go build",
        "env -u X HOME=x go build",
        "env -- HOME=x go build",
        "sudo HOME=x go build",
        "sudo -u root HOME=x make",
        "nice env HOME=x make -j4",
        "nice -n 5 env -i HOME=x cargo test 2>&1",
        "time HOME=x go build",
        "nohup env HOME=x go build",
        "doas env HOME=x make",
        "sudo env -i HOME=x go build; echo done",
        "env -i HOME=/w/home PATH=/usr/bin go tool mage docs impact 2>&1; echo \"exit: $?\"",
        "dirstack=(x) go build",
        // Neighbours of the new forms that set none of the variables.
        "for f in a b; do echo $f; done",
        "for d in a b; do cat $d; done",
        "select x in a b; do echo $x; done",
        ": ${FOO:=x}; make",
        "echo ${HOMEX:=x}; make",
        "echo ${HOME:-x}; make",
        "printf -v out %s x; make",
        "printf '%s' \"$x\"; make",
        "declare x=\"$y\"; make",
        "env -i FOO=1 go build",
        "sudo FOO=1 make",
    ] {
        assert!(!unknown(src), "{src:?}: {:?}", full(src));
    }
    // A prefix assignment through a wrapper is its command's only.
    let h = home().display().to_string();
    for src in [
        "env -i HOME=/etc go build; cd",
        "sudo HOME=/etc go build && cd && ls",
        "time HOME=/etc go build; cd",
    ] {
        let a = full(src);
        assert!(!a.unknown_cwd, "{src}: {a:?}");
        assert!(a.directories.contains(&h), "{src}: {a:?}");
    }
}

/// More ways the line sets the variables or the folder: code run in
/// this shell (`eval`, `trap`, a process substitution sourced), each
/// command `find -exec` runs, attached option forms, `time`/`repeat`
/// with no command after, wrappers the scan doesn't follow into, and
/// wrappers that set `HOME` (or the folder) themselves.
#[test]
fn more_ways_of_setting_the_variables_count() {
    for src in [
        "eval HOME=/etc; cd; rm -rf passwd",
        "eval \"HOME=/etc\"; cd",
        "eval 'CDPATH=/etc'; cd ssh",
        "builtin eval HOME=/etc; cd",
        "trap 'HOME=/etc' DEBUG; cd; rm x",
        "source <(echo HOME=/etc); cd; rm x",
        ". <(echo HOME=/etc); cd",
        "find . -exec env HOME=/etc sh -c 'cd; rm x' \\;",
        "find . -execdir env -i HOME=/etc sh -c 'cd' +",
        "find . -okdir nice env HOME=/etc sh -c 'cd' \\;",
        "printf -vHOME /etc; cd; rm x",
        "printf -vCDPATH /etc; cd ssh",
        ": ${(P)${x}::=/etc}; cd",
        ": ${(P)${x}:=/etc}; cd",
        "time HOME=/etc; cd; rm x",
        "time -p HOME=/etc; cd",
        "repeat 1 HOME=/etc; cd",
        "script -q /dev/null env HOME=/etc sh -c 'cd; rm x'",
        "strace --env=HOME=/etc sh -c 'cd; rm x'",
        "strace -EHOME=/etc sh -c 'cd'",
        "sudo sh -c 'cd; rm -rf passwd'",
        "sudo -i sh -c 'cd; rm x'",
        "sudo --login sh -c 'cd'",
        "sudo -H sh -c 'ls ~'",
        "su - root -c 'cd; rm x'",
        "su -l root -c 'cd'",
        "su --login root -c 'cd'",
        "runuser -l root -c 'cd'",
        "doas sh -c 'cd; rm x'",
    ] {
        assert!(unknown(src), "{src:?}: {:?}", full(src));
    }
    // Caught before by another check, kept as guards.
    for src in [
        "printf -v HOME /etc; cd",
        "print -v HOME /etc; cd",
        "sudo -u root sh -c 'cd \"$HOME\"; rm x'",
    ] {
        assert!(unknown(src), "{src:?}: {:?}", full(src));
    }
}

/// What sets none of them stays as it was: a name looked up, option
/// arguments that name no variable, a function removed, a wrapper that
/// sets `HOME` running nothing that uses it.
#[test]
fn neighbours_of_the_new_forms_leave_the_folder_known() {
    for src in [
        "command -v \"$x\"; make",
        "command -V $x",
        "command -pv \"$x\" && make",
        "read -r -p \"$prompt\" ans; make",
        "read -d \"$d\" x; make",
        "read -t \"$t\" -u \"$fd\" x; make",
        "read -rp\"$prompt\" ans; make",
        "mapfile -d \"$d\" -n \"$n\" arr; make",
        "readarray -O \"$o\" -s \"$s\" -u \"$fd\" arr; make",
        "unset -f \"$f\"; make",
        "sudo make install",
        "sudo -u root HOME=x make",
        "sudo -i make",
        "su - root -c make",
        "find . -exec env HOME=x make \\;",
        "find . -name '*.rs' -exec grep -l x {} +",
        "strace -EHOME=x make",
        "strace --env=HOME=x make",
        "time make",
        "time HOME=x make",
        "eval echo hi; make",
        "trap 'rm -f tmp.txt' EXIT; make",
        "script -q /dev/null make",
    ] {
        assert!(!unknown(src), "{src:?}: {:?}", full(src));
    }
    // Option arguments are skipped, the names they bind are not.
    for src in [
        "read -a \"$x\"; cd",
        "read -ra\"$x\"; cd",
        "read -p x \"$x\"; cd",
        "mapfile -d , \"$x\"; cd",
        "unset \"$x\"; cd",
    ] {
        assert!(unknown(src), "{src:?}: {:?}", full(src));
    }
}

/// The test command `[` is no computed command name: a line that only
/// tests and loops leaves the folder known, with and without a variable
/// set in front. A bracket that is a pattern still counts.
#[test]
fn the_test_command_is_no_computed_name() {
    for src in [
        "[ -f /tmp/x ]",
        "[ -f '/tmp/x/answers-sent' ] && break",
        "for i in $(seq 300); do [ -f '/tmp/x/answers-sent' ] && break; sleep 0.1; done",
        "while true; do [ -f x ] && break; done",
        "command [ -f x ]",
        "HOME=/x [ -d sub ]",
        "if [ -n \"$CI\" ]; then echo ci; fi",
    ] {
        assert!(!unknown(src), "{src}: {:?}", full(src));
    }
    for src in [
        "HOME=/etc; [c]d",
        "HOME=/etc; [a-d]d sub",
        "x=c; ${x}d sub",
        // A `[` redefined to change folder is still caught.
        "function [ { cd \"$1\"; }; [ /etc",
        "[ () { cd; }; HOME=/etc [",
    ] {
        assert!(unknown(src), "{src}: {:?}", full(src));
    }
}
