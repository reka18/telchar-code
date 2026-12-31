//! The check whether the sandbox works (#523): its time limit, its error
//! output, what a check that doesn't answer makes of commands, what is
//! kept and for how long, that callers at the same time share one check,
//! and how long a turn waits for it. Stand-in programs (`/bin/sh` scripts
//! that sleep, never spin) take `sandbox-exec`'s place, with limits of a
//! second or two; nothing here runs the real check.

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

/// The sandbox turned off, and `allowlist`, are decided without the
/// check, whatever it would say.
#[test]
fn the_off_switch_and_allowlist_are_decided_without_the_check() {
    let off = Settings {
        enabled: Some(false),
        ..Default::default()
    };
    let allowlist = Settings {
        network: Some(Network::Allowlist),
        ..Default::default()
    };
    assert!(matches!(
        decided_early(&off),
        Some(Decision::Unsandboxed { .. })
    ));
    assert!(matches!(
        decided_early(&allowlist),
        Some(Decision::Refuse { message }) if message.contains("allowlist")
    ));
    assert_eq!(decided_early(&Settings::default()), None);
    for s in [&off, &allowlist] {
        assert_eq!(decide(s, &unanswered()), decided_early(s).unwrap());
        assert_eq!(decide(s, &Support::Yes), decided_early(s).unwrap());
    }
}

/// A custom command is checked only when it runs a command.
#[test]
fn only_a_template_with_a_shell_expansion_needs_the_check() {
    assert!(crate::command::has_shell("see !`git status` here"));
    assert!(!crate::command::has_shell("no commands, just `code`"));
    assert!(!crate::command::has_shell("a bang! and `code`"));
}

// ---------- the probe's time limit (stand-in programs) ----------

#[cfg(unix)]
mod limit {
    use super::*;
    use std::path::Path;

    const SH: &str = "/bin/sh";
    /// Long enough for a script to start and write before it is stopped,
    /// even on a slow runner.
    const LIMIT: Duration = Duration::from_millis(1500);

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

    /// Each pid in `file` is gone soon (SIGKILL is delivered at once, but
    /// a process may take a moment to be gone).
    fn all_gone(file: &Path) {
        let pids = pids(file);
        assert!(!pids.is_empty(), "the script wrote no pids");
        let deadline = Instant::now() + Duration::from_secs(5);
        while pids.iter().any(|&p| alive(p)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        for p in pids {
            assert!(!alive(p), "{p} still running");
        }
    }

    #[test]
    fn a_check_that_answers_is_yes_or_no() {
        assert_eq!(probe("exit 0", LIMIT, 2), Support::Yes);
        match probe("echo 'not allowed here' >&2; exit 1", LIMIT, 2) {
            Support::No(why) => assert!(why.contains("not allowed here"), "{why}"),
            s => panic!("{s:?}"),
        }
        match probe("exit 3", LIMIT, 2) {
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
        let got = probe(&script, LIMIT, 2);
        let took = start.elapsed();
        match &got {
            Support::Unanswered(why) => {
                assert!(why.contains("didn't answer"), "{why}");
                assert!(why.contains("twice"), "{why}");
                assert!(why.contains(SH), "{why}");
            }
            s => panic!("{s:?}"),
        }
        assert!(took >= LIMIT * 2, "both tries waited: {took:?}");
        assert!(took < LIMIT * 2 + Duration::from_secs(5), "{took:?}");
        all_gone(&pidfile);
    }

    /// A check that fails while something it started keeps its error
    /// output open answers at once, with what it wrote, and what it left
    /// is killed (#528 review: it used to wait for that to end).
    #[test]
    fn a_failed_check_whose_output_stays_open_answers_at_once() {
        let d = tempfile::tempdir().unwrap();
        let pidfile = d.path().join("pids");
        let script = format!(
            "echo denied >&2; sleep 5 & echo $! > '{}'; exit 1",
            pidfile.display()
        );
        let start = Instant::now();
        let got = probe(&script, LIMIT, 2);
        let took = start.elapsed();
        match &got {
            Support::No(why) => assert!(why.contains("denied"), "{why}"),
            s => panic!("{s:?}"),
        }
        assert!(took < LIMIT, "{took:?}");
        all_gone(&pidfile);
    }

    /// The same for a check that answers yes.
    #[test]
    fn a_check_that_succeeds_with_its_output_open_answers_at_once() {
        let d = tempfile::tempdir().unwrap();
        let pidfile = d.path().join("pids");
        let script = format!("sleep 5 & echo $! > '{}'; exit 0", pidfile.display());
        let start = Instant::now();
        assert_eq!(probe(&script, LIMIT, 2), Support::Yes);
        assert!(start.elapsed() < LIMIT, "{:?}", start.elapsed());
        all_gone(&pidfile);
    }

    /// A check that writes more than a pipe holds isn't blocked on it (and
    /// so never called unanswered for it); its message keeps only the
    /// start.
    #[test]
    fn a_check_with_a_lot_of_error_output_is_no_with_a_short_message() {
        let start = Instant::now();
        let got = probe(
            "head -c 300000 /dev/zero | tr '\\000' x >&2; exit 1",
            LIMIT * 2,
            1,
        );
        match &got {
            Support::No(why) => {
                assert!(why.contains("xxxx"), "{}", &why[..why.len().min(200)]);
                assert!(why.len() <= 4096 + 100, "{}", why.len());
            }
            s => panic!("{s:?}"),
        }
        assert!(start.elapsed() < LIMIT * 2, "{:?}", start.elapsed());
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
        assert_eq!(probe(&script, LIMIT, 2), Support::Yes);
        let tries = std::fs::read_to_string(&count).unwrap().lines().count();
        assert_eq!(tries, 2);
    }

    /// With one try, a slow check is not tried again.
    #[test]
    fn tries_are_counted() {
        let d = tempfile::tempdir().unwrap();
        let count = d.path().join("count");
        let script = format!("echo x >> '{}'; exec sleep 30", count.display());
        match probe(&script, LIMIT, 1) {
            Support::Unanswered(why) => assert!(why.contains("once"), "{why}"),
            s => panic!("{s:?}"),
        }
        let tries = std::fs::read_to_string(&count).unwrap().lines().count();
        assert_eq!(tries, 1);
    }

    /// A check that answers inside the limit counts.
    #[test]
    fn an_answer_inside_the_limit_counts() {
        assert_eq!(probe("sleep 0.1; exit 0", LIMIT, 1), Support::Yes);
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
        // However short an unanswered check is kept.
        let p = Probe::with_unanswered_for(Duration::ZERO);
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

/// An unanswered check is the answer for a while (commands meanwhile are
/// refused at once), then the next caller checks again, and an answer
/// then is kept.
#[test]
fn an_unanswered_check_is_kept_for_a_while_only() {
    let p = Probe::with_unanswered_for(SHORT);
    let calls = Arc::new(AtomicUsize::new(0));
    assert_eq!(
        p.get(counted(&calls, unanswered(), Duration::ZERO)),
        unanswered()
    );
    let start = Instant::now();
    assert_eq!(
        p.get(counted(&calls, Support::Yes, Duration::from_secs(5))),
        unanswered()
    );
    assert!(start.elapsed() < Duration::from_secs(1), "at once");
    assert_eq!(p.settled(), Some(unanswered()));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    std::thread::sleep(SHORT + Duration::from_millis(100));
    assert_eq!(p.settled(), None);
    assert_eq!(
        p.get(counted(&calls, unanswered(), Duration::ZERO)),
        unanswered()
    );
    std::thread::sleep(SHORT + Duration::from_millis(100));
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

/// The process's own probe keeps an unanswered check for a minute.
#[test]
fn the_default_keeps_an_unanswered_check_for_a_minute() {
    assert_eq!(UNANSWERED_FOR, Duration::from_secs(60));
    let p = Probe::new();
    let calls = Arc::new(AtomicUsize::new(0));
    p.get(counted(&calls, unanswered(), Duration::ZERO));
    assert_eq!(
        p.get(counted(&calls, Support::Yes, Duration::ZERO)),
        unanswered()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

/// A check that panics is unanswered and doesn't leave later callers
/// waiting.
#[test]
fn a_check_that_panics_is_unanswered() {
    let p = Probe::with_unanswered_for(Duration::ZERO);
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
        let p = Arc::new(Probe::with_unanswered_for(Duration::ZERO));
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
    static P: Probe = Probe::with_unanswered_for(Duration::ZERO);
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
    let got = P
        .get_async(counted(&calls, unanswered(), Duration::from_millis(500)))
        .await;
    ticker.abort();
    assert_eq!(got, unanswered());
    let n = ticks.load(Ordering::SeqCst);
    assert!(
        n >= 3,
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

// ---------- the turn's wait for the notice ----------

#[derive(Default)]
struct Statuses(Vec<Option<String>>);

impl crate::session::Sink for Statuses {
    fn text(&mut self, _: &str) {}
    fn status(&mut self, s: Option<&str>) {
        self.0.push(s.map(str::to_string));
    }
}

fn after(d: Duration, n: Option<&str>) -> impl std::future::Future<Output = Option<String>> {
    let n = n.map(str::to_string);
    async move {
        tokio::time::sleep(d).await;
        n
    }
}

/// A quick check: its notice, and no status.
#[tokio::test(start_paused = true)]
async fn a_quick_check_gives_its_notice_without_a_status() {
    let mut sink = Statuses::default();
    let n = crate::session::wait_for_sandbox_notice(
        after(Duration::from_millis(10), Some("n")),
        &mut sink,
        Duration::from_secs(1),
        Duration::from_secs(3),
    )
    .await;
    assert_eq!(n.as_deref(), Some("n"));
    assert!(sink.0.is_empty(), "{:?}", sink.0);
}

/// A slow check shows the status while the turn waits, then clears it.
#[tokio::test(start_paused = true)]
async fn a_slow_check_shows_a_status_while_the_turn_waits() {
    let mut sink = Statuses::default();
    let n = crate::session::wait_for_sandbox_notice(
        after(Duration::from_secs(2), Some("n")),
        &mut sink,
        Duration::from_secs(1),
        Duration::from_secs(3),
    )
    .await;
    assert_eq!(n.as_deref(), Some("n"));
    assert_eq!(
        sink.0,
        [Some(crate::session::SANDBOX_CHECK_STATUS.to_string()), None]
    );
}

/// A check that takes longer than the wait doesn't hold the turn: it goes
/// on without the notice, the status cleared.
#[tokio::test(start_paused = true)]
async fn the_turn_doesnt_wait_for_the_whole_check() {
    let mut sink = Statuses::default();
    let start = tokio::time::Instant::now();
    let n = crate::session::wait_for_sandbox_notice(
        after(Duration::from_secs(20), Some("n")),
        &mut sink,
        Duration::from_secs(1),
        Duration::from_secs(3),
    )
    .await;
    assert_eq!(n, None);
    assert_eq!(start.elapsed(), Duration::from_secs(3));
    assert_eq!(sink.0.last(), Some(&None));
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
    let decision = jobs.sandbox_decision_async().await;
    let Err(e) = crate::tool::shell::prepare_template_decided(
        &ctx,
        "echo ran > marker",
        &env.root(),
        &decision,
    ) else {
        panic!("a template's command ran");
    };
    assert!(e.contains("simulated"), "{e}");
    assert!(!env.root().join("marker").exists());
    assert_eq!(jobs.take_sandbox_notice().await, None);
    // Once the check answers, the setting applies as before.
    jobs.set_sandbox_support(Some(Support::No("simulated".into())));
    assert!(jobs.take_sandbox_notice().await.is_some());
}
