//! The check whether the sandbox works (#523): its time limit, what a
//! check that doesn't answer makes of commands, and that callers at the
//! same time share one check. Stand-in programs (`/bin/sh` scripts that
//! sleep, never spin) take `sandbox-exec`'s place, with limits of a
//! fraction of a second; nothing here runs the real check.

use super::*;
use crate::tool::testing::Env;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SHORT: Duration = Duration::from_millis(300);

fn unanswered() -> Support {
    Support::Unanswered("the check didn't answer (simulated)".into())
}

// ---------- decide ----------

/// A check that didn't answer never counts as supported, and doesn't run
/// commands unsandboxed even where the settings run them on a machine
/// that can't sandbox: a busy machine isn't one that can't.
#[test]
fn an_unanswered_check_refuses_commands_even_with_unsupported_run() {
    for unsupported in [None, Some(Unsupported::Refuse), Some(Unsupported::Run)] {
        let s = Settings {
            unsupported,
            ..Default::default()
        };
        match decide(&s, &unanswered()) {
            Decision::Refuse { message } => {
                assert!(message.starts_with("Not run"), "{message}");
                assert!(message.contains("simulated"), "{message}");
                assert!(message.contains("checks again"), "{message}");
                // Not the advice to opt out: that wouldn't help here.
                assert!(!message.contains(RUN_SETTING), "{message}");
            }
            d => panic!("{unsupported:?}: {d:?}"),
        }
    }
}

/// A failed check is handled as before: refused, or run unsandboxed with
/// `"unsupported": "run"`.
#[test]
fn a_failed_check_is_handled_as_before() {
    let no = Support::No("simulated".into());
    assert!(matches!(
        decide(&Settings::default(), &no),
        Decision::Refuse { message } if message.contains(RUN_SETTING)
    ));
    let run = Settings {
        unsupported: Some(Unsupported::Run),
        ..Default::default()
    };
    assert!(matches!(decide(&run, &no), Decision::Unsandboxed { .. }));
}

/// The sandbox turned off, and `allowlist`, come before the check, as
/// they do for a failed one.
#[test]
fn an_unanswered_check_doesnt_change_the_off_switch_or_allowlist() {
    let off = Settings {
        enabled: Some(false),
        ..Default::default()
    };
    assert!(matches!(
        decide(&off, &unanswered()),
        Decision::Unsandboxed { .. }
    ));
    let allowlist = Settings {
        network: Some(Network::Allowlist),
        ..Default::default()
    };
    assert!(matches!(
        decide(&allowlist, &unanswered()),
        Decision::Refuse { message } if message.contains("allowlist")
    ));
}

// ---------- the probe's time limit (stand-in programs) ----------

#[cfg(unix)]
mod limit {
    use super::*;
    use std::path::Path;

    const SH: &str = "/bin/sh";

    fn probe(script: &str, limit: Duration, tries: u32) -> Support {
        macos::probe_with(Path::new(SH), &["-c", script], limit, tries)
    }

    fn alive(pid: i32) -> bool {
        // SAFETY: kill with signal 0 only checks; it takes no pointers.
        unsafe { libc::kill(pid, 0) == 0 }
    }

    fn pids(file: &Path) -> Vec<i32> {
        std::fs::read_to_string(file)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.trim().parse().ok())
            .collect()
    }

    #[test]
    fn a_check_that_answers_is_yes_or_no() {
        assert_eq!(probe("exit 0", SHORT * 10, 2), Support::Yes);
        match probe("echo 'not allowed here' >&2; exit 1", SHORT * 10, 2) {
            Support::No(why) => assert!(why.contains("not allowed here"), "{why}"),
            s => panic!("{s:?}"),
        }
        match probe("exit 3", SHORT * 10, 2) {
            Support::No(why) => assert!(why.contains("failed"), "{why}"),
            s => panic!("{s:?}"),
        }
    }

    #[test]
    fn a_missing_program_is_no() {
        let d = tempfile::tempdir().unwrap();
        let missing = d.path().join("sandbox-exec");
        match macos::probe_with(&missing, &[], SHORT, 2) {
            Support::No(why) => assert!(why.contains("missing"), "{why}"),
            s => panic!("{s:?}"),
        }
    }

    /// The check that hangs: each try stops at the limit, the program and
    /// what it started are killed and reaped, and after the last try the
    /// answer is `Unanswered`, never `Yes`.
    #[test]
    fn a_check_that_hangs_is_unanswered_and_leaves_nothing_running() {
        let d = tempfile::tempdir().unwrap();
        let pidfile = d.path().join("pids");
        // The shell and a child of its own, both asleep.
        let script = format!(
            "sleep 30 & echo $! >> '{p}'; echo $$ >> '{p}'; wait",
            p = pidfile.display()
        );
        let start = Instant::now();
        let got = probe(&script, SHORT, 2);
        let took = start.elapsed();
        match &got {
            Support::Unanswered(why) => {
                assert!(why.contains("didn't answer"), "{why}");
                assert!(why.contains("twice"), "{why}");
                assert!(why.contains(SH), "{why}");
            }
            s => panic!("{s:?}"),
        }
        assert!(took >= SHORT * 2, "both tries waited: {took:?}");
        assert!(took < SHORT * 2 + Duration::from_secs(5), "{took:?}");
        let pids = pids(&pidfile);
        assert_eq!(pids.len(), 4, "two tries, two processes each: {pids:?}");
        // SIGKILL is delivered at once, but a process may take a moment
        // to be gone.
        let deadline = Instant::now() + Duration::from_secs(5);
        while pids.iter().any(|&p| alive(p)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        for p in pids {
            assert!(!alive(p), "{p} still running");
        }
    }

    /// One slow try is tried again: a check that answers the second time
    /// is that answer.
    #[test]
    fn a_slow_first_try_is_tried_again() {
        let d = tempfile::tempdir().unwrap();
        let count = d.path().join("count");
        let script = format!(
            "echo x >> '{c}'; [ \"$(wc -l < '{c}')\" -ge 2 ] && exit 0; exec sleep 30",
            c = count.display()
        );
        assert_eq!(probe(&script, SHORT, 2), Support::Yes);
        let tries = std::fs::read_to_string(&count).unwrap().lines().count();
        assert_eq!(tries, 2);
    }

    /// With one try, a slow check is not tried again.
    #[test]
    fn tries_are_counted() {
        let d = tempfile::tempdir().unwrap();
        let count = d.path().join("count");
        let script = format!("echo x >> '{}'; exec sleep 30", count.display());
        match probe(&script, Duration::from_millis(100), 1) {
            Support::Unanswered(why) => assert!(why.contains("once"), "{why}"),
            s => panic!("{s:?}"),
        }
        let tries = std::fs::read_to_string(&count).unwrap().lines().count();
        assert_eq!(tries, 1);
    }

    /// A check that answers just inside the limit counts.
    #[test]
    fn an_answer_inside_the_limit_counts() {
        assert_eq!(probe("sleep 0.1; exit 0", SHORT * 3, 1), Support::Yes);
    }
}

// ---------- what is kept, and callers at the same time ----------

fn counted(calls: &Arc<AtomicUsize>, answer: Support, wait: Duration) -> impl FnOnce() -> Support {
    let calls = calls.clone();
    move || {
        calls.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(wait);
        answer
    }
}

#[test]
fn yes_and_no_are_kept_for_the_life_of_the_process() {
    for answer in [Support::Yes, Support::No("simulated".into())] {
        let p = Probe::new();
        let calls = Arc::new(AtomicUsize::new(0));
        assert_eq!(
            p.get(counted(&calls, answer.clone(), Duration::ZERO)),
            answer
        );
        assert_eq!(p.get(counted(&calls, Support::Yes, Duration::ZERO)), answer);
        assert_eq!(p.settled(), Some(answer));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}

/// An unanswered check isn't kept: the next caller checks again, and an
/// answer then is kept.
#[test]
fn an_unanswered_check_is_not_kept() {
    let p = Probe::new();
    let calls = Arc::new(AtomicUsize::new(0));
    assert_eq!(
        p.get(counted(&calls, unanswered(), Duration::ZERO)),
        unanswered()
    );
    assert_eq!(p.settled(), None);
    assert_eq!(
        p.get(counted(&calls, unanswered(), Duration::ZERO)),
        unanswered()
    );
    assert_eq!(
        p.get(counted(&calls, Support::Yes, Duration::ZERO)),
        Support::Yes
    );
    assert_eq!(
        p.get(counted(&calls, unanswered(), Duration::ZERO)),
        Support::Yes
    );
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

/// A check that panics is unanswered, not kept, and doesn't leave later
/// callers waiting.
#[test]
fn a_check_that_panics_is_unanswered() {
    let p = Probe::new();
    let got = p.get(|| panic!("simulated"));
    assert!(matches!(got, Support::Unanswered(_)), "{got:?}");
    assert_eq!(p.settled(), None);
    assert_eq!(p.get(|| Support::Yes), Support::Yes);
}

/// Callers while a check runs wait for it and share its answer, an
/// unanswered one included: checks don't pile up.
#[test]
fn callers_at_the_same_time_share_one_check() {
    for answer in [Support::Yes, unanswered()] {
        let p = Arc::new(Probe::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let p = p.clone();
                let check = counted(&calls, answer.clone(), SHORT);
                std::thread::spawn(move || p.get(check))
            })
            .collect();
        for t in threads {
            assert_eq!(t.join().unwrap(), answer);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1, "{answer:?}");
    }
}

/// The async check runs on a blocking thread: the async worker (here the
/// only one) keeps running other tasks while it waits.
#[tokio::test]
async fn the_async_check_doesnt_block_the_worker() {
    static P: Probe = Probe::new();
    let ticks = Arc::new(AtomicUsize::new(0));
    let ticker = {
        let ticks = ticks.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(10)).await;
                ticks.fetch_add(1, Ordering::SeqCst);
            }
        })
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let got = P.get_async(counted(&calls, unanswered(), SHORT)).await;
    ticker.abort();
    assert_eq!(got, unanswered());
    let n = ticks.load(Ordering::SeqCst);
    assert!(
        n >= 5,
        "the worker ran other tasks during the check: {n} ticks"
    );
    // A kept answer comes back without a blocking thread.
    assert_eq!(
        P.get_async(counted(&calls, Support::Yes, Duration::ZERO))
            .await,
        Support::Yes
    );
    assert_eq!(
        P.get_async(counted(&calls, unanswered(), Duration::ZERO))
            .await,
        Support::Yes
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

// ---------- through the session's commands ----------

/// A command, a background one, a command template and the notice, where
/// the check didn't answer and the settings say `"unsupported": "run"`:
/// all refused, nothing run, no notice that commands run unsandboxed.
#[tokio::test(flavor = "multi_thread")]
async fn an_unanswered_check_refuses_the_sessions_commands() {
    let env = Env::new();
    let ctx = env.ctx();
    let jobs = ctx.jobs.clone().unwrap();
    jobs.set_sandbox_support(Some(unanswered()));
    jobs.set_sandbox(Some(Settings {
        unsupported: Some(Unsupported::Run),
        ..Default::default()
    }));
    let e = crate::tool::shell::run(&ctx, &json!({"command": "echo ran > marker"}))
        .await
        .map(|o| o.content)
        .unwrap_err();
    assert!(e.contains("simulated") && e.starts_with("Not run"), "{e}");
    let e = crate::tool::shell::run(
        &ctx,
        &json!({"command": "echo ran > marker", "background": true}),
    )
    .await
    .map(|o| o.content)
    .unwrap_err();
    assert!(e.contains("simulated"), "{e}");
    assert_eq!(jobs.running(), 0);
    let Err(e) = crate::tool::shell::prepare_template(&ctx, "echo ran > marker", &env.root())
    else {
        panic!("a template's command ran");
    };
    assert!(e.contains("simulated"), "{e}");
    assert!(!env.root().join("marker").exists());
    assert_eq!(jobs.take_sandbox_notice().await, None);
    // Once the check answers, the setting applies as before.
    jobs.set_sandbox_support(Some(Support::No("simulated".into())));
    assert!(jobs.take_sandbox_notice().await.is_some());
}
