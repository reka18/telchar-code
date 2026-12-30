//! The test command `[` (#468): a lone `[` is no pattern in Bash, Zsh or
//! Dash, so `[ … ]` is the test builtin, checked exactly as `test …` is,
//! and never a command name computed at run time. A bracket that is a
//! pattern (`[c]d`), and a `[` the line redefines, stay as cautious as
//! before.

use super::{analyze, Analysis, Write};
use std::path::Path;

fn full(src: &str) -> Analysis {
    analyze(src, Path::new("/workspace")).unwrap_or_else(|e| panic!("{src:?}: {e}"))
}

/// `a` with every `[ … ]` spelled `test …`, so the two readings compare.
fn as_test(mut a: Analysis) -> Analysis {
    let s = |t: &str| t.replace("[ ", "test ").replace(" ]", "");
    let pairs = |v: &mut Vec<(String, String)>| {
        for (r, p) in v.iter_mut() {
            (*r, *p) = (s(r), s(p));
        }
    };
    let writes = |v: &mut Vec<Write>| {
        for w in v.iter_mut() {
            w.raw = s(&w.raw);
            w.path = w.path.as_deref().map(s);
        }
    };
    pairs(&mut a.commands);
    pairs(&mut a.delegated);
    pairs(&mut a.deny_only);
    writes(&mut a.writes);
    writes(&mut a.reached);
    writes(&mut a.gnupg_homes);
    for t in a.unknown_targets.iter_mut() {
        *t = s(t);
    }
    a.unknown_target = a.unknown_target.as_deref().map(s);
    a
}

/// What a script does every day with `[`: nothing computed, and nothing
/// written or run unseen, so a read-only rule set asks nothing.
#[test]
fn everyday_tests_are_no_computed_command() {
    for src in [
        "[ -f x ]",
        "[ -f x ] && echo y",
        "[ -d build ] || echo missing",
        "if [ -n \"$CI\" ]; then echo ci; fi",
        "[ \"$a\" = \"$b\" ] || exit 1",
        "while [ ! -f done ]; do sleep 1; done",
        "for f in *.rs; do [ -f \"$f\" ] && wc -l \"$f\"; done",
        "[ -f x ] 2>/dev/null",
        "[ -x ./configure ] && echo yes",
        "! [ -e x ]",
        "[ ]",
        "command [ -f x ]",
        "env [ -f x ]",
        "HOME=/x [ -d sub ]",
        "sh -c '[ -f x ] && echo y'",
        "find . -name '*.rs' -exec [ -s {} ] \\; -print",
    ] {
        let a = full(src);
        assert_eq!(a.dynamic, None, "{src}: {a:?}");
        assert!(
            a.writes
                .iter()
                .all(|w| w.path.as_deref() == Some("/dev/null")),
            "{src}: {a:?}"
        );
        assert!(!a.unknown_cwd, "{src}: {a:?}");
    }
    for src in [
        "[ -f x ]",
        "[ -f x ] && echo y",
        "if [ -n \"$CI\" ]; then echo ci; fi",
    ] {
        assert!(!full(src).mutating, "{src}");
    }
}

/// `[ OPERANDS ]` and `test OPERANDS` give the same analysis, in every
/// place a command stands: substitutions, redirections and expansions in
/// the operands, secret files among them, wrappers and shell strings
/// around them.
#[test]
fn the_test_command_is_checked_as_test_is() {
    let operands = [
        "-f x",
        "-f \"$f\"",
        "x = y",
        "-f x -a -f y",
        "-z \"\"",
        "-f *.txt",
        "-d $HOME",
        "-t 0",
        "-v a",
        "\"$x\" -eq 1",
        // Command substitutions and expansions that run code.
        "-n \"$(rm x)\"",
        "-n \"`rm x`\"",
        "-n $(rm x)",
        "$(rm x) = y",
        "-f <(rm x)",
        "-e =(rm x)",
        "-f ${x:=$(rm y)}",
        "-n \"${!x}\"",
        "-f $((1+$(rm x)))",
        // Arithmetic in an operand: Bash's `-v`, Zsh's `-eq` evaluate it.
        "-v 'a[$(rm x)]'",
        "'a[$(rm x)]' -eq 1",
        // Secret files and paths outside the project.
        "-f ~/.ssh/id_rsa",
        "-r .env",
        "-f ~/.aws/credentials",
        "-f .git/config",
        "-f /etc/shadow",
        "-f ../x",
    ];
    let shapes = [
        "{T}",
        "{T} && echo y",
        "if {T}; then rm y; fi",
        "! {T}",
        "{T} > out",
        "{T} 2>/dev/null",
        "{T} > ../outside",
        "{T} > ~/.bashrc",
        "{T} >> .git/config",
        "{T} < ~/.ssh/id_rsa",
        "{T} > \"$(rm r)\"",
        "env {T}",
        "sudo {T}",
        "command {T}",
        "builtin {T}",
        "exec {T}",
        "nohup {T}",
        "timeout 1 {T}",
        "xargs {T}",
        "find . -exec {T} \\;",
        "sh -c '{T}'",
        "eval '{T}'",
        "x=$({T})",
        "while {T}; do :; done",
        "HOME=/etc {T}",
        "cd sub && {T} > ../y",
        "{T} | rm z",
        "{T} <<E\n$(rm h)\nE",
        // Dash runs `((…))` as a command in two subshells.
        "(( {T} ))",
    ];
    for op in operands {
        for shape in shapes {
            if shape.starts_with("((") && op.contains("=(") {
                // Dash reads `=(rm x)` as words and `(`: the `]` after it
                // is a command of its own there, one more deny-only check.
                continue;
            }
            let test = shape.replace("{T}", &format!("test {op}"));
            let bracket = shape.replace("{T}", &format!("[ {op} ]"));
            match (
                analyze(&test, Path::new("/workspace")),
                analyze(&bracket, Path::new("/workspace")),
            ) {
                (Ok(t), Ok(b)) => assert_eq!(as_test(b), t, "{bracket:?} vs {test:?}"),
                (Err(t), Err(b)) => assert_eq!(b, t, "{bracket:?} vs {test:?}"),
                (t, b) => panic!("{bracket:?}: {b:?}\n{test:?}: {t:?}"),
            }
        }
    }
}

/// A bracket that is a pattern names a file only the run knows, and a `[`
/// redefined by an alias, a table, a builtin switch or a function that
/// runs its operands is code the scan can't see: all still computed.
#[test]
fn patterns_and_redefinitions_stay_cautious() {
    for src in [
        "[c]d /etc",
        "[r]m x",
        "[x] y",
        "[] y",
        "x=[; $x -f a ]",
        "[() { \"$@\"; }; [ rm -rf x ]",
        "[() { eval \"$1\"; }; [ 'rm x' ]",
        "alias [='rm -rf'; [ x ]",
        "alias '['='rm'; [ x ]",
        "enable -n [; [ -f a ]",
        "enable -f ./x.so [; [ -f a ]",
        "hash -p /bin/rm [; [ x ]",
        "BASH_CMDS[\\[]=/bin/rm; [ x ]",
        "functions[\\[]='rm x'; [ a ]",
    ] {
        let a = full(src);
        assert!(a.dynamic.is_some(), "{src}: {a:?}");
    }
}

/// A function named `[` is checked through its body, as one named `test`
/// is.
#[test]
fn a_function_named_bracket_is_checked_as_one_named_test() {
    for (bracket, test) in [
        ("[() { rm x; }; [ -f a ]", "test() { rm x; }; test -f a"),
        (
            "function [ { rm x; }; [ -f a ]",
            "function test { rm x; }; test -f a",
        ),
    ] {
        let (b, t) = (full(bracket), full(test));
        assert!(
            b.commands.iter().any(|(r, _)| r == "rm x"),
            "{bracket}: {b:?}"
        );
        assert!(
            b.mutating && b.writes.iter().any(|w| w.raw == "x"),
            "{bracket}: {b:?}"
        );
        assert_eq!(b.dynamic, t.dynamic, "{bracket}: {b:?}");
    }
}
