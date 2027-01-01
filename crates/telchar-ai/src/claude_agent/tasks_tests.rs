//! The task table (D109): each way a task starts, progresses and ends, what
//! keeps a process alive (Q4), bounds, and a bounded property over random
//! orders of events.

use super::*;
use serde_json::{json, Value};

fn started(id: &str, kind: &str, background: bool) -> Value {
    json!({"type": "system", "subtype": "task_started", "task_id": id,
        "tool_use_id": format!("toolu_{id}"), "description": format!("Task {id}"),
        "subagent_type": "general-purpose", "task_type": kind,
        "is_backgrounded": background, "uuid": "u", "session_id": "s"})
}

fn progress(id: &str, tokens: u64, tool: &str) -> Value {
    json!({"type": "system", "subtype": "task_progress", "task_id": id,
        "description": format!("Task {id}"),
        "usage": {"total_tokens": tokens, "tool_uses": 3, "duration_ms": 1200},
        "last_tool_name": tool, "summary": "Reading the parser", "uuid": "u", "session_id": "s"})
}

fn updated(id: &str, patch: Value) -> Value {
    json!({"type": "system", "subtype": "task_updated", "task_id": id, "patch": patch,
        "uuid": "u", "session_id": "s"})
}

fn notification(id: &str, status: &str) -> Value {
    json!({"type": "system", "subtype": "task_notification", "task_id": id,
        "status": status, "output_file": "/tmp/out", "summary": "Found two bugs",
        "uuid": "u", "session_id": "s"})
}

#[test]
fn a_background_agent_holds_the_process_until_it_ends() {
    for end in ["completed", "failed", "stopped"] {
        let mut t = Table::default();
        assert_eq!(
            t.apply(&started("a", "local_agent", true)),
            Some(Change::Started("a".into()))
        );
        assert_eq!(t.holding(), 1);
        assert_eq!(
            t.apply(&progress("a", 1500, "Grep")),
            Some(Change::Progress("a".into()))
        );
        let row = t.get("a").unwrap();
        assert_eq!(row.tokens, 1500);
        assert_eq!(row.tool_uses, 3);
        assert_eq!(row.last_tool.as_deref(), Some("Grep"));
        assert_eq!(row.summary.as_deref(), Some("Reading the parser"));
        assert_eq!(row.tool_use_id.as_deref(), Some("toolu_a"));
        assert_eq!(row.subagent_type.as_deref(), Some("general-purpose"));
        assert_eq!(t.background_agent("a").as_deref(), Some("Task a"));
        assert_eq!(
            t.apply(&notification("a", end)),
            Some(Change::Ended("a".into()))
        );
        assert_eq!(t.holding(), 0, "{end}");
        assert_eq!(t.get("a").unwrap().status.as_deref(), Some(end));
        assert!(t.background_agent("a").is_none());
        // A second notification changes nothing.
        assert_eq!(t.apply(&notification("a", end)), None);
    }
}

/// #497: a `killed` patch ends it as `stopped`, the status every front
/// end shows, also when the process ends before Claude Code's
/// `task_notification` says `stopped`.
#[test]
fn killed_by_a_patch_ends_it_as_stopped() {
    let mut t = Table::default();
    t.apply(&started("a", "local_agent", true));
    assert_eq!(
        t.apply(&updated("a", json!({"status": "killed", "end_time": 5}))),
        Some(Change::Ended("a".into()))
    );
    assert_eq!(t.holding(), 0);
    assert_eq!(t.get("a").unwrap().status.as_deref(), Some("stopped"));
    // The process goes before the notification: still stopped.
    assert!(t.end_all("stopped").is_empty());
    assert_eq!(t.get("a").unwrap().status.as_deref(), Some("stopped"));
    // The notification that follows agrees.
    assert_eq!(t.apply(&notification("a", "stopped")), None);
    assert_eq!(t.get("a").unwrap().status.as_deref(), Some("stopped"));
}

/// #497, the negative side: only `killed` becomes `stopped`. A task that
/// failed stays `failed`, by a patch or a notification, and one reported
/// killed and then failed ends failed; a notification saying `killed`
/// reads as stopped too, and so does `end_all` given `killed`.
#[test]
fn only_killed_reads_as_stopped() {
    assert_eq!(ended_status("killed"), "stopped");
    assert_eq!(ended_status(" killed\n"), "stopped");
    for s in ["completed", "failed", "stopped", "Killed", "killedx", ""] {
        assert_eq!(ended_status(s), one_line(s, 20), "{s:?}");
    }
    let mut t = Table::default();
    t.apply(&started("f", "local_agent", true));
    t.apply(&updated("f", json!({"status": "failed"})));
    assert_eq!(t.get("f").unwrap().status.as_deref(), Some("failed"));
    t.apply(&notification("f", "failed"));
    assert_eq!(t.get("f").unwrap().status.as_deref(), Some("failed"));

    t.apply(&started("kf", "local_agent", true));
    t.apply(&updated("kf", json!({"status": "killed"})));
    t.apply(&notification("kf", "failed"));
    assert_eq!(t.get("kf").unwrap().status.as_deref(), Some("failed"));

    t.apply(&started("n", "local_agent", true));
    t.apply(&notification("n", "killed"));
    assert_eq!(t.get("n").unwrap().status.as_deref(), Some("stopped"));

    t.apply(&started("e", "local_agent", true));
    t.end_all("killed");
    assert_eq!(t.get("e").unwrap().status.as_deref(), Some("stopped"));
}

#[test]
fn stopped_by_a_patch_ends_it_too() {
    let mut t = Table::default();
    t.apply(&started("a", "local_agent", true));
    assert_eq!(
        t.apply(&updated("a", json!({"status": "stopped"}))),
        Some(Change::Ended("a".into()))
    );
    assert_eq!(t.holding(), 0);
    assert_eq!(t.get("a").unwrap().status.as_deref(), Some("stopped"));
}

/// Nit (a): an agent started inside a background agent runs under it, at
/// any depth; one inside a foreground agent doesn't; a cycle in what was
/// reported ends the walk.
#[test]
fn nested_agents_run_under_the_background_agent_above_them() {
    let mut t = Table::default();
    t.apply(&started("bg", "local_agent", true));
    let mut child = started("child", "local_agent", false);
    child["parent_task_id"] = json!("bg");
    t.apply(&child);
    let mut grand = started("grand", "local_agent", false);
    grand["parent_task_id"] = json!("child");
    t.apply(&grand);
    assert_eq!(t.under_background("grand").unwrap().id, "bg");
    assert_eq!(t.under_background("child").unwrap().id, "bg");
    assert_eq!(t.root("grand").unwrap().id, "bg");
    assert_eq!(t.holding(), 1, "a nested foreground agent holds nothing");

    t.apply(&started("fg", "local_agent", false));
    let mut inner = started("inner", "local_agent", false);
    inner["parent_task_id"] = json!("fg");
    t.apply(&inner);
    assert!(t.under_background("inner").is_none());
    assert_eq!(t.root("inner").unwrap().id, "fg");

    // Once the background agent ended, nothing runs under it.
    t.apply(&notification("bg", "completed"));
    assert!(t.under_background("grand").is_none());

    // A reported cycle, and a parent naming itself.
    let mut x = started("x", "local_agent", false);
    x["parent_task_id"] = json!("y");
    t.apply(&x);
    let mut y = started("y", "local_agent", false);
    y["parent_task_id"] = json!("x");
    t.apply(&y);
    assert!(t.under_background("x").is_none());
    assert!(t.root("x").is_some());
    let mut me = started("me", "local_agent", true);
    me["parent_task_id"] = json!("me");
    t.apply(&me);
    assert_eq!(t.get("me").unwrap().parent, None);
    t.set_why("me", "Stopped: test");
    assert_eq!(t.get("me").unwrap().why.as_deref(), Some("Stopped: test"));
}

#[test]
fn the_waiting_note_does_not_end_it() {
    for flag in ["summary_ends_in_waiting_note", "waiting_on_agents"] {
        let mut t = Table::default();
        t.apply(&started("a", "local_agent", true));
        let mut n = notification("a", "completed");
        n[flag] = json!(true);
        assert_eq!(t.apply(&n), Some(Change::Progress("a".into())), "{flag}");
        assert_eq!(t.holding(), 1, "{flag}: still waiting on its own agents");
        assert_eq!(
            t.apply(&notification("a", "completed")),
            Some(Change::Ended("a".into()))
        );
        assert_eq!(t.holding(), 0);
    }
}

#[test]
fn a_foreground_agent_holds_nothing_until_moved_to_the_background() {
    let mut t = Table::default();
    t.apply(&started("a", "local_agent", false));
    assert_eq!(t.holding(), 0);
    assert!(t.background_agent("a").is_none(), "its turn waits on it");
    assert!(t.agents().is_empty());
    t.apply(&updated("a", json!({"is_backgrounded": true})));
    assert_eq!(t.holding(), 1);
    assert_eq!(t.background_agent("a").as_deref(), Some("Task a"));
}

#[test]
fn shells_and_monitors_are_listed_but_hold_nothing() {
    let mut t = Table::default();
    for (id, kind) in [
        ("s", "local_bash"),
        ("m", "monitor"),
        ("p", "mcp_task"),
        ("w", "local_workflow"),
        ("x", ""),
    ] {
        t.apply(&started(id, kind, true));
    }
    assert_eq!(t.all().len(), 5);
    assert_eq!(t.holding(), 1, "only the workflow");
    assert_eq!(t.agents()[0].id, "w");
    // A workflow is not an agent that asks for permission.
    assert!(t.background_agent("w").is_none());
    assert!(t.background_agent("s").is_none());
}

#[test]
fn a_resumed_agent_runs_again_under_its_id() {
    let mut t = Table::default();
    t.apply(&started("a", "local_agent", true));
    t.apply(&notification("a", "completed"));
    let mut again = started("a", "local_agent", true);
    again["description"] = json!("");
    t.apply(&again);
    assert_eq!(t.holding(), 1);
    assert_eq!(t.get("a").unwrap().description, "Task a", "kept");
    assert_eq!(t.get("a").unwrap().status, None);
    assert_eq!(t.all().len(), 1);
}

#[test]
fn events_for_unknown_tasks_and_other_messages_are_ignored() {
    let mut t = Table::default();
    assert_eq!(t.apply(&progress("ghost", 1, "Bash")), None);
    assert_eq!(
        t.apply(&updated("ghost", json!({"status": "killed"}))),
        None
    );
    assert_eq!(t.apply(&notification("ghost", "completed")), None);
    assert_eq!(t.apply(&json!({"type": "assistant"})), None);
    assert_eq!(
        t.apply(&json!({"type": "system", "subtype": "task_started"})),
        None
    );
    assert_eq!(
        t.apply(&json!({"type": "system", "subtype": "task_started", "task_id": ""})),
        None
    );
    // A user message claiming to be a task event is not one.
    assert_eq!(
        t.apply(&json!({"type": "user", "subtype": "task_started", "task_id": "u"})),
        None
    );
    assert!(t.all().is_empty());
}

#[test]
fn descriptions_are_kept_to_one_bounded_line() {
    let mut t = Table::default();
    let mut m = started("a", "local_agent", true);
    m["description"] = json!("Review\nthe parser\u{1b}[31m\t now  ".to_string() + &"x".repeat(400));
    t.apply(&m);
    let d = &t.get("a").unwrap().description;
    assert!(!d.contains(['\n', '\t', '\u{1b}']), "{d:?}");
    assert!(d.starts_with("Review the parser [31m now x"), "{d:?}");
    assert!(d.chars().count() <= MAX_DESCRIPTION + 1, "{}", d.len());
    assert!(d.ends_with('…'));
    assert_eq!(one_line("", 10), "");
    assert_eq!(one_line("  a  b  ", 10), "a b");
    assert_eq!(one_line("abcdef", 3), "abc…");
}

#[test]
fn the_table_stays_bounded_and_never_drops_a_running_task() {
    let mut t = Table::default();
    t.apply(&started("keep", "local_agent", true));
    for i in 0..(MAX_ROWS * 3) {
        let id = format!("s{i}");
        t.apply(&started(&id, "local_bash", true));
        t.apply(&notification(&id, "completed"));
    }
    assert!(t.all().len() <= MAX_ROWS, "{}", t.all().len());
    assert!(t.get("keep").is_some_and(|r| r.running));
    assert_eq!(t.holding(), 1);
    // The newest ended rows are the ones kept.
    assert!(t.get(&format!("s{}", MAX_ROWS * 3 - 1)).is_some());
    assert!(t.get("s0").is_none());
}

#[test]
fn ending_everything_ends_every_running_task() {
    let mut t = Table::default();
    t.apply(&started("a", "local_agent", true));
    t.apply(&started("b", "local_bash", true));
    t.apply(&started("c", "local_agent", true));
    t.apply(&notification("c", "completed"));
    let mut ended = t.end_all("stopped");
    ended.sort();
    assert_eq!(ended, vec!["a", "b"]);
    assert_eq!(t.holding(), 0);
    assert_eq!(t.get("c").unwrap().status.as_deref(), Some("completed"));
}

/// Bounded property: 20 agents (background and foreground, agents, shells
/// and workflows) starting, progressing, moving and ending in random order,
/// over many seeds. The count of holding tasks always equals a plain model
/// of it, a task never ends twice, and none is left `killed`.
#[test]
fn random_orders_of_events_keep_the_count_exact() {
    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _round in 0..300 {
        let mut t = Table::default();
        // id → (kind, background, running, ever started)
        let mut model: Vec<(String, &str, bool, bool, bool)> = (0..20)
            .map(|i| {
                let kind = ["local_agent", "local_bash", "local_workflow", "monitor"]
                    [(next() % 4) as usize];
                (format!("t{i}"), kind, next() % 3 != 0, false, false)
            })
            .collect();
        for _ in 0..120 {
            let i = (next() % 20) as usize;
            let (id, kind, bg, running, started_) = model[i].clone();
            let change = match next() % 6 {
                0 | 1 => {
                    let r = t.apply(&started(&id, kind, bg));
                    model[i].3 = true;
                    model[i].4 = true;
                    assert_eq!(r, Some(Change::Started(id.clone())));
                    r
                }
                2 => t.apply(&progress(&id, next() % 10_000, "Read")),
                3 => {
                    let r = t.apply(&updated(&id, json!({"is_backgrounded": true})));
                    if started_ {
                        model[i].2 = true;
                    }
                    r
                }
                4 => {
                    let r = t.apply(&notification(&id, "completed"));
                    if started_ {
                        model[i].3 = false;
                    }
                    if running {
                        assert_eq!(r, Some(Change::Ended(id.clone())));
                    } else {
                        assert_ne!(r, Some(Change::Ended(id.clone())), "ended twice");
                    }
                    r
                }
                _ => {
                    let r = t.apply(&updated(&id, json!({"status": "killed"})));
                    if started_ {
                        model[i].3 = false;
                    }
                    if !running {
                        assert_ne!(r, Some(Change::Ended(id.clone())), "ended twice");
                    }
                    r
                }
            };
            if !started_ && !model[i].4 {
                assert_eq!(change, None, "no event for a task never started");
            }
            let expected = model
                .iter()
                .filter(|(_, k, bg, run, _)| *run && *bg && HOLDING_KINDS.contains(k))
                .count();
            assert_eq!(t.holding(), expected);
            assert_eq!(t.agents().len(), expected);
            // Never `killed` on a row, whatever the order (#497).
            assert_ne!(t.get(&id).and_then(|r| r.status.as_deref()), Some("killed"));
        }
    }
}

/// D109: why Telchar stopped a task is forgotten when the stop failed and
/// it still runs, kept once it ended; each end is timed, a resumed task's
/// time cleared.
#[test]
fn a_failed_stop_forgets_why_and_ends_are_timed() {
    let mut t = Table::default();
    t.apply(&started("a1", "local_agent", true));
    assert_eq!(t.get("a1").unwrap().ended, None);
    t.set_why("a1", "Stopped: you stopped it in the terminal");
    t.clear_why("a1");
    assert_eq!(t.get("a1").unwrap().why, None, "the stop failed");
    t.set_why("a1", "Stopped: you stopped it in the terminal");
    t.apply(&updated("a1", json!({"status": "killed"})));
    let ended = t.get("a1").unwrap().ended.expect("timed");
    assert!(ended >= t.get("a1").unwrap().started);
    t.clear_why("a1");
    assert!(t.get("a1").unwrap().why.is_some(), "it did stop: kept");
    t.apply(&started("a1", "local_agent", true));
    assert_eq!(t.get("a1").unwrap().ended, None, "running again");
    t.apply(&notification("a1", "completed"));
    assert!(t.get("a1").unwrap().ended.is_some());
    t.apply(&started("a2", "local_agent", true));
    t.end_all("stopped");
    assert!(t.get("a2").unwrap().ended.is_some());
    t.clear_why("nope");
}
