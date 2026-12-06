//! Which turn each message belongs to (D109): a turn Claude Code starts by
//! itself is never filed into Telchar's, including when it races Telchar's
//! next user message, and a bounded property over random interleavings.

use super::*;
use serde_json::{json, Value};

fn start(stamp: Option<&str>) -> Value {
    let mut m = json!({"type": "stream_event", "parent_tool_use_id": null,
        "event": {"type": "message_start"}});
    if let Some(s) = stamp {
        m["user_message_uuid"] = json!(s);
    }
    m
}

fn delta() -> Value {
    json!({"type": "stream_event", "parent_tool_use_id": null,
        "event": {"type": "content_block_delta"}})
}

fn assistant(stamp: Option<&str>) -> Value {
    let mut m = json!({"type": "assistant", "parent_tool_use_id": null,
        "message": {"content": [{"type": "text", "text": "x"}]}});
    if let Some(s) = stamp {
        m["user_message_uuid"] = json!(s);
    }
    m
}

fn result(stamp: Option<&str>) -> Value {
    let mut m = json!({"type": "result", "subtype": "success", "result": "x"});
    if let Some(s) = stamp {
        m["user_message_uuid"] = json!(s);
    }
    m
}

fn preamble() -> Vec<Value> {
    vec![
        json!({"type": "system", "subtype": "session_state_changed", "state": "running"}),
        json!({"type": "system", "subtype": "init"}),
        json!({"type": "system", "subtype": "status"}),
    ]
}

fn subagent() -> Value {
    json!({"type": "assistant", "parent_tool_use_id": "toolu_agent",
        "message": {"content": [{"type": "text", "text": "sub"}]}})
}

fn task_event() -> Value {
    json!({"type": "system", "subtype": "task_progress", "task_id": "a",
        "usage": {"total_tokens": 1, "tool_uses": 1, "duration_ms": 1}})
}

/// A Claude-started turn's messages: nothing stamped.
fn own_turn() -> Vec<Value> {
    let mut v = preamble();
    v.extend([start(None), delta(), assistant(None), result(None)]);
    v
}

/// A turn answering user message `u`.
fn telchar_turn(u: &str) -> Vec<Value> {
    let mut v = preamble();
    v.extend([
        start(Some(u)),
        delta(),
        assistant(Some(u)),
        delta(),
        result(Some(u)),
    ]);
    v
}

fn open(u: &str) -> Open {
    Open {
        uuid: Some(u.into()),
        bound: false,
    }
}

#[test]
fn between_turns_a_claude_started_turn_is_its_own() {
    let mut r = Router::default();
    for m in [task_event(), subagent(), preamble()[0].clone()] {
        assert_eq!(r.route(&m, None), Dest::Drop, "{m}");
        assert!(!r.own);
    }
    let routed: Vec<Dest> = own_turn().iter().map(|m| r.route(m, None)).collect();
    assert_eq!(
        routed,
        vec![
            Dest::Drop,
            Dest::Drop,
            Dest::Drop,
            Dest::Own,
            Dest::Own,
            Dest::Own,
            Dest::Own
        ]
    );
    assert!(!r.own, "over at its result");
    assert_eq!(r.own_turns, 1);
    // A subagent's message or a task event inside it never ends it early.
    r.route(&start(None), None);
    assert!(r.own);
    r.route(&task_event(), None);
    let mut sub_result = result(None);
    sub_result["parent_tool_use_id"] = json!("toolu_agent");
    assert_eq!(r.route(&sub_result, None), Dest::Own);
    assert!(r.own);
    r.route(&result(None), None);
    assert!(!r.own);
    assert_eq!(r.own_turns, 2);
}

#[test]
fn telchar_turn_takes_its_own_messages() {
    let mut r = Router::default();
    let mut o = open("u1");
    for m in telchar_turn("u1") {
        assert_eq!(r.route(&m, Some(&mut o)), Dest::Turn, "{m}");
    }
    assert!(o.bound);
    assert_eq!(r.own_turns, 0);
}

#[test]
fn a_claude_started_turn_that_races_telchar_message_is_not_telchar_reply() {
    let mut r = Router::default();
    // An earlier turn showed this Claude Code stamps.
    let mut first = open("u0");
    for m in telchar_turn("u0") {
        r.route(&m, Some(&mut first));
    }
    // Telchar sends u1 just as Claude Code began its own turn.
    let mut o = open("u1");
    let mut to_turn = Vec::new();
    for m in own_turn().into_iter().chain(telchar_turn("u1")) {
        if r.route(&m, Some(&mut o)) == Dest::Turn {
            to_turn.push(m);
        }
    }
    let results: Vec<&Value> = to_turn.iter().filter(|m| m["type"] == "result").collect();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["user_message_uuid"], "u1");
    assert!(
        !to_turn
            .iter()
            .any(|m| m["type"] == "assistant" && m["user_message_uuid"].is_null() && !o.bound),
        "no unstamped reply before Telchar's was bound"
    );
    assert_eq!(r.own_turns, 1);
}

#[test]
fn a_stale_stamp_before_binding_is_not_telchar_reply() {
    let mut r = Router::default();
    let mut o = open("u2");
    assert_eq!(r.route(&start(Some("u1")), Some(&mut o)), Dest::Own);
    assert_eq!(r.route(&result(Some("u1")), Some(&mut o)), Dest::Own);
    assert!(!o.bound);
    assert_eq!(r.route(&result(Some("u2")), Some(&mut o)), Dest::Turn);
}

#[test]
fn a_claude_code_that_never_stamps_reads_as_before() {
    let mut r = Router::default();
    let mut o = open("u1");
    for m in own_turn() {
        assert_eq!(r.route(&m, Some(&mut o)), Dest::Turn, "{m}");
    }
    assert_eq!(r.own_turns, 0);
    // And a turn sent without a uuid is never second-guessed either.
    let mut r = Router::default();
    r.route(&start(Some("u0")), Some(&mut open("u0")));
    let mut anon = Open::default();
    assert_eq!(r.route(&start(None), Some(&mut anon)), Dest::Turn);
}

#[test]
fn telchar_message_folded_into_a_claude_started_turn_takes_the_rest() {
    let mut r = Router::default();
    assert_eq!(r.route(&start(None), None), Dest::Own);
    let mut o = open("u1");
    assert_eq!(r.route(&delta(), Some(&mut o)), Dest::Own);
    // Claude Code folds u1 in mid-turn: the next reply is stamped with it.
    assert_eq!(r.route(&assistant(Some("u1")), Some(&mut o)), Dest::Turn);
    assert!(o.bound);
    assert!(!r.own);
    assert_eq!(r.route(&result(Some("u1")), Some(&mut o)), Dest::Turn);
}

#[test]
fn after_binding_everything_is_telchar_turn() {
    let mut r = Router::default();
    let mut o = open("u1");
    r.route(&start(Some("u1")), Some(&mut o));
    // Later replies in the same turn are unstamped (only the first is).
    for m in [start(None), assistant(None), subagent(), result(None)] {
        assert_eq!(r.route(&m, Some(&mut o)), Dest::Turn, "{m}");
    }
}

#[test]
fn the_board_counts_own_turns_and_agents_as_busy() {
    let board = Board::default();
    let mut s = State::default();
    assert!(!board.busy());
    let mut changed = board.watch();
    changed.mark_unchanged();
    take(
        &mut s,
        &board,
        json!({"type": "system", "subtype": "task_started", "task_id": "a",
            "task_type": "local_agent", "is_backgrounded": true, "description": "Review"}),
    );
    assert!(board.busy());
    assert!(changed.has_changed().unwrap());
    assert_eq!(board.background_agent("a").as_deref(), Some("Review"));
    take(
        &mut s,
        &board,
        json!({"type": "system", "subtype": "task_notification", "task_id": "a",
            "status": "completed", "summary": "done", "output_file": "f"}),
    );
    assert!(!board.busy());
    take(&mut s, &board, start(None));
    assert!(board.busy(), "a Claude-started turn runs");
    assert!(s.turn.is_none(), "and Telchar's turn isn't made for it");
    take(&mut s, &board, result(None));
    assert!(!board.busy());
    assert_eq!(s.router.own_turns, 1);
    assert!(!board.turn_open());
}

/// One piece of Claude Code's output in a generated run.
#[derive(Clone, Debug)]
enum Piece {
    /// A message of Telchar's turn `i`.
    Telchar(usize, Value),
    /// A message of a Claude-started turn.
    Own(Value),
    /// Noise between or inside turns: task events, subagent messages.
    Noise(Value),
}

/// Bounded property: Claude Code answers one turn at a time, Claude-started
/// turns and Telchar's interleaved at random, with task events and subagent
/// messages anywhere; Telchar opens each of its turns at a random point at
/// or before that turn's first message (so sometimes during a
/// Claude-started turn) and closes it at its result. Then every message the
/// router files into Telchar's turn `i` is turn `i`'s, its result included,
/// and every Claude-started turn's message goes to it or is dropped.
#[test]
fn random_interleavings_never_misfile_a_claude_started_turn() {
    let mut seed: u64 = 0xD1B5_4A32_D192_ED03;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _round in 0..400 {
        // Claude Code's output: a stamped first turn of Telchar's (as every
        // background agent is started by one), then random turns.
        let mut out: Vec<Piece> = Vec::new();
        let mut telchar = 0usize;
        let push_telchar = |out: &mut Vec<Piece>, i: usize| {
            for m in telchar_turn(&format!("u{i}")) {
                out.push(Piece::Telchar(i, m));
            }
        };
        push_telchar(&mut out, telchar);
        telchar += 1;
        for _ in 0..(3 + next() % 6) {
            if next() % 2 == 0 {
                for m in own_turn() {
                    out.push(Piece::Own(m));
                }
            } else {
                push_telchar(&mut out, telchar);
                telchar += 1;
            }
            for _ in 0..(next() % 3) {
                out.push(Piece::Noise(if next() % 2 == 0 {
                    task_event()
                } else {
                    subagent()
                }));
            }
        }
        // Where Telchar opens each of its turns: at or before its first
        // message, but after the previous Telchar turn's result.
        let mut opens_at = vec![0usize; telchar];
        for (i, at) in opens_at.iter_mut().enumerate() {
            let first = out
                .iter()
                .position(|p| matches!(p, Piece::Telchar(j, _) if *j == i))
                .unwrap();
            let floor = if i == 0 {
                0
            } else {
                out.iter()
                    .rposition(|p| {
                        matches!(p, Piece::Telchar(j, m) if *j == i - 1 && m["type"] == "result")
                    })
                    .unwrap()
                    + 1
            };
            *at = floor + (next() as usize) % (first - floor + 1);
        }
        let mut r = Router::default();
        let mut current: Option<(usize, Open)> = None;
        let mut got_result = vec![false; telchar];
        for (k, piece) in out.iter().enumerate() {
            if let Some(i) = opens_at.iter().position(|a| *a == k) {
                assert!(current.is_none(), "turns open one at a time");
                current = Some((i, open(&format!("u{i}"))));
            }
            let (m, owner) = match piece {
                Piece::Telchar(i, m) => (m, Some(*i)),
                Piece::Own(m) | Piece::Noise(m) => (m, None),
            };
            let dest = r.route(m, current.as_mut().map(|(_, o)| o));
            match (dest, owner, &current) {
                (Dest::Turn, Some(i), Some((open_i, _))) => {
                    assert_eq!(i, *open_i, "turn {i}'s message filed elsewhere");
                }
                (Dest::Turn, None, _) => {
                    // Noise inside Telchar's own turn (a subagent of its
                    // own) is fine; a Claude-started turn's message is not.
                    // Its preamble (`system` messages) carries nothing to
                    // tell, and nothing of the reply.
                    assert!(
                        matches!(piece, Piece::Noise(_)) || m["type"] == "system",
                        "a Claude-started turn's {m} went to Telchar's turn"
                    );
                }
                (Dest::Turn, Some(i), None) => panic!("turn {i} filed with no turn open"),
                (Dest::Own | Dest::Drop, Some(i), Some((open_i, _))) if *open_i == i => {
                    // Only the preamble before its stamp may miss.
                    assert!(
                        m["type"] == "system",
                        "turn {i}'s {m} was not filed into it"
                    );
                }
                _ => {}
            }
            if dest == Dest::Turn && m["type"] == "result" {
                let (i, _) = current.take().unwrap();
                got_result[i] = true;
            }
        }
        assert!(got_result.iter().all(|g| *g), "every Telchar turn ended");
        assert!(!r.own);
    }
}
