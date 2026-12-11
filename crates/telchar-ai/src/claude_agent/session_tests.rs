//! Which turn each message belongs to (D109): a turn Claude Code starts by
//! itself is never filed into Telchar's, including when it races Telchar's
//! next user message, and a bounded property over random interleavings.

use super::*;
use crate::claude_agent::relay::By;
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

/// Item 3: Claude Code 2.1.337 names a folded message only in the turn's
/// result, in `user_message_uuids` (with `user_message_uuid` the last one
/// consumed). That result ends Telchar's turn, the held turn first.
#[test]
fn a_result_listing_telchars_message_ends_telchars_turn_with_the_whole_turn() {
    let board = Board::default();
    let mut s = State::default();
    take(&mut s, &board, start(Some("u0")));
    take(&mut s, &board, result(Some("u0")));
    s.turn = Some(Turn {
        uuid: Some("u1".into()),
        ..Turn::default()
    });
    board.turn_open.store(true, Ordering::SeqCst);
    // The racing Claude-started turn: unstamped first frames.
    take(&mut s, &board, start(None));
    assert!(s.router.own);
    assert!(!board.turn_bound(), "Telchar's turn isn't the one running");
    take(&mut s, &board, delta());
    take(&mut s, &board, assistant(None));
    assert!(s.turn.as_ref().unwrap().messages.is_empty());
    // Its result lists u1 among what it consumed, after another message.
    let mut end = result(Some("u1"));
    end["user_message_uuids"] = json!(["other", "u1"]);
    take(&mut s, &board, end);
    let t = s.turn.as_ref().unwrap();
    assert!(t.finished && t.bound);
    let kinds: Vec<&str> = t
        .messages
        .iter()
        .map(|m| m["type"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        ["stream_event", "stream_event", "assistant", "result"]
    );
    assert!(!s.router.own);
    // The u0 turn came with no Telchar turn open: Claude Code's too.
    assert_eq!(s.router.own_turns, 2);
    // Only in the list (the last consumed is another message): still bound.
    let mut r = Router::default();
    let mut o = open("u1");
    r.route(&start(Some("u0")), None);
    r.route(&result(Some("u0")), None);
    assert_eq!(r.route(&start(None), Some(&mut o)), Dest::Own);
    let mut end = result(Some("u2"));
    end["user_message_uuids"] = json!(["u1", "u2"]);
    assert_eq!(r.route(&end, Some(&mut o)), Dest::Fold);
    // A first frame listing u1 binds Telchar's turn too.
    let mut r = Router::default();
    let mut o = open("u1");
    let mut first = start(Some("u9"));
    first["user_message_uuids"] = json!(["u1", "u9"]);
    assert_eq!(r.route(&first, Some(&mut o)), Dest::Turn);
    assert!(o.bound);
    // A result naming someone else ends the Claude-started turn only.
    let mut r = Router::default();
    let mut o = open("u1");
    r.route(&start(Some("u0")), None);
    r.route(&result(Some("u0")), None);
    r.route(&start(None), Some(&mut o));
    let mut end = result(Some("u3"));
    end["user_message_uuids"] = json!(["u3"]);
    assert_eq!(r.route(&end, Some(&mut o)), Dest::Own);
    assert!(!o.bound);
}

/// Item 1: calls are classified by whose turn they were read in, and who
/// asks follows the table and the turn (nit a).
#[test]
fn calls_and_askers_are_classified_by_turn_and_agent() {
    let board = Board::default();
    let mut s = State::default();
    let call = |id: &str| {
        json!({"type": "assistant", "parent_tool_use_id": null,
            "message": {"content": [{"type": "tool_use", "id": id, "name": "Agent", "input": {}}]}})
    };
    // Between turns: Claude Code's own turn.
    take(&mut s, &board, call("own-call"));
    assert_eq!(board.call("own-call"), Some(false));
    assert_eq!(board.by(None), By::Own);
    assert_eq!(board.by(Some("forged")), By::Other);
    take(&mut s, &board, result(None));
    // Telchar's turn starts a foreground agent and a background one.
    s.turn = Some(Turn {
        uuid: Some("u1".into()),
        ..Turn::default()
    });
    board.turn_open.store(true, Ordering::SeqCst);
    take(&mut s, &board, start(Some("u1")));
    take(&mut s, &board, call("fg-call"));
    assert_eq!(board.call("fg-call"), Some(true));
    for (id, tool, bg) in [("fg", "fg-call", false), ("bg", "bg-call", true)] {
        take(
            &mut s,
            &board,
            json!({"type": "system", "subtype": "task_started", "task_id": id,
                "tool_use_id": tool, "task_type": "local_agent",
                "is_backgrounded": bg, "description": format!("{id} agent")}),
        );
    }
    take(
        &mut s,
        &board,
        json!({"type": "system", "subtype": "task_started", "task_id": "wf-inner",
            "task_type": "local_agent", "is_backgrounded": false, "description": "inner"}),
    );
    assert_eq!(board.by(None), By::Turn);
    assert_eq!(board.by(Some("fg")), By::Turn, "Telchar's turn waits on it");
    assert_eq!(board.by(Some("bg")), By::Agent("bg agent".into()));
    assert_eq!(board.by(Some("wf-inner")), By::Agent("inner".into()));
    assert_eq!(board.by(Some("forged")), By::Turn);
    assert_eq!(board.call("never-read"), None);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    assert_eq!(
        rt.block_on(board.classified("never-read", std::time::Duration::from_millis(20))),
        None
    );
    assert_eq!(
        rt.block_on(board.classified("fg-call", std::time::Duration::from_millis(20))),
        Some(true)
    );
    // Bounded: past the limit the calls start over.
    for i in 0..(MAX_CALLS + 10) {
        take(&mut s, &board, call(&format!("c{i}")));
    }
    assert!(board.calls.lock().unwrap().len() <= MAX_CALLS);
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

// ---------------------------------------------------------------------------
// Stage 2: the turn Claude Code starts by itself, shown, and the reports

fn started(id: &str, background: bool, parent: Option<&str>) -> Value {
    let mut m = json!({"type": "system", "subtype": "task_started", "task_id": id,
        "task_type": "local_agent", "is_backgrounded": background,
        "description": format!("Agent {id}"), "tool_use_id": format!("toolu_{id}")});
    if let Some(p) = parent {
        m["parent_task_id"] = json!(p);
    }
    m
}

fn notified(id: &str) -> Value {
    json!({"type": "system", "subtype": "task_notification", "task_id": id,
        "status": "completed", "summary": format!("{id} done")})
}

fn ids(r: &[Report]) -> Vec<String> {
    r.iter().map(|r| r.task_id.clone()).collect()
}

fn feed(s: &mut State, board: &Board, ms: impl IntoIterator<Item = Value>) {
    for m in ms {
        take(s, board, m);
    }
}

/// A background agent's end the main conversation started is a report for
/// the next turn; a waiting note, a nested agent's end and a foreground
/// agent's are not. A Claude-started turn takes the waiting reports; one
/// arriving while Telchar's turn runs is that turn's, at its result.
#[test]
fn reports_go_to_the_turn_that_takes_them() {
    let board = Board::default();
    let mut s = State::default();
    feed(
        &mut s,
        &board,
        [
            started("a", true, None),
            started("n", true, Some("a")),
            started("f", false, None),
            started("b", true, None),
        ],
    );
    let mut waiting = notified("a");
    waiting["summary_ends_in_waiting_note"] = json!(true);
    feed(&mut s, &board, [waiting, notified("n"), notified("f")]);
    assert!(s.pending_reports.is_empty(), "{:?}", s.pending_reports);
    feed(&mut s, &board, [notified("a")]);
    assert_eq!(ids(&s.pending_reports), ["a"]);
    assert_eq!(s.pending_reports[0].description, "Agent a");
    // Claude Code starts its own turn: it takes the report.
    feed(&mut s, &board, own_turn());
    assert!(s.pending_reports.is_empty());
    assert_eq!(s.own.len(), 1);
    assert!(s.own[0].finished);
    assert_eq!(ids(&s.own[0].reports), ["a"]);
    assert_eq!(s.adoptable().map(|r| ids(&r)), Some(vec!["a".to_string()]));
    // Telchar's turn: b ends while it runs, and is its report at its result.
    s.turn = Some(Turn {
        uuid: Some("u1".into()),
        ..Turn::default()
    });
    assert_eq!(s.adoptable(), None, "not while Telchar's turn runs");
    assert_eq!(s.adopt(), None);
    feed(&mut s, &board, [start(Some("u1")), notified("b")]);
    assert!(s.carried.is_empty(), "only at the result");
    feed(&mut s, &board, [result(Some("u1"))]);
    assert_eq!(ids(&s.carried), ["b"]);
    assert_eq!(s.own.len(), 1, "the earlier own turn still waits");
}

/// A Claude-started turn folding Telchar's message hands its reports to
/// Telchar's turn, and leaves the queue.
#[test]
fn a_folded_turns_reports_are_telchars() {
    let board = Board::default();
    let mut s = State::default();
    // A Claude Code that stamps (an earlier turn said so).
    feed(&mut s, &board, [start(Some("u0")), result(Some("u0"))]);
    s.own.clear();
    feed(&mut s, &board, [started("a", true, None), notified("a")]);
    s.turn = Some(Turn {
        uuid: Some("u1".into()),
        ..Turn::default()
    });
    feed(&mut s, &board, [start(None), assistant(None)]);
    assert_eq!(s.own.len(), 1);
    let mut end = result(Some("u1"));
    end["user_message_uuids"] = json!(["u1"]);
    feed(&mut s, &board, [end]);
    assert!(s.own.is_empty(), "folded, so never shown apart");
    assert_eq!(ids(&s.carried), ["a"]);
    assert!(s.turn.as_ref().unwrap().finished);
}

/// Showing a finished turn reads all of it; showing a running one reads
/// what came and then the rest as it comes. While shown, Telchar's turn
/// isn't the one running: Telchar's tools are refused and its prompts are
/// Claude Code's own turn's.
#[test]
fn an_adopted_turn_is_read_from_its_first_message_to_its_result() {
    let board = Board::default();
    let mut s = State::default();
    feed(&mut s, &board, own_turn());
    let reports = s.adopt().unwrap();
    assert!(reports.is_empty());
    let t = s.turn.as_ref().unwrap();
    assert!(t.finished && t.bound && t.uuid.is_none());
    assert_eq!(t.messages.len(), 4, "{:?}", t.messages);
    assert_eq!(t.messages.back().unwrap()["type"], "result");
    assert!(s.own.is_empty());
    assert_eq!(s.adopt(), None);

    // A running one.
    let board = Board::default();
    let mut s = State::default();
    feed(&mut s, &board, [started("a", true, None), notified("a")]);
    feed(&mut s, &board, [start(None), delta()]);
    assert_eq!(ids(&s.adopt().unwrap()), ["a"]);
    board.turn_open.store(s.turn_open(), Ordering::SeqCst);
    assert!(s.adopted_running);
    assert_eq!(board.by(None), By::Own);
    assert!(!board.turn_bound());
    let call = json!({"type": "assistant", "parent_tool_use_id": null,
        "message": {"content": [{"type": "tool_use", "id": "toolu_x", "name": "mcp__telchar__bus_send"}]}});
    feed(&mut s, &board, [call]);
    assert_eq!(board.call("toolu_x"), Some(false), "not Telchar's turn");
    assert_eq!(s.turn.as_ref().unwrap().messages.len(), 3);
    feed(&mut s, &board, [subagent(), result(None)]);
    let t = s.turn.as_ref().unwrap();
    assert!(t.finished);
    assert_eq!(t.messages.back().unwrap()["type"], "result");
    assert!(!s.adopted_running);
    assert!(s.own.is_empty(), "nothing queued for it");
    assert!(!board.busy());
}

/// A huge Claude-started turn stays bounded: past the bound its stream
/// events go (its whole messages say the same), and its result is kept.
#[test]
fn a_huge_claude_started_turn_stays_bounded() {
    let board = Board::default();
    let mut s = State::default();
    feed(&mut s, &board, [start(None)]);
    for _ in 0..(MAX_HELD + 50) {
        take(&mut s, &board, delta());
    }
    for _ in 0..(2 * MAX_HELD + 50) {
        take(&mut s, &board, assistant(None));
    }
    take(&mut s, &board, result(None));
    let t = &s.own[0];
    assert!(t.finished);
    assert!(t.messages.len() <= 2 * MAX_HELD + 1, "{}", t.messages.len());
    assert!(t.messages.iter().all(|m| m["type"] != "stream_event"));
    assert_eq!(t.messages.back().unwrap()["type"], "result");
}

/// Bounded property: background agents end, Claude Code starts turns of
/// its own and Telchar runs turns, at random, and the front end shows
/// Claude-started turns whenever it can. Then every report is in exactly
/// one place (waiting, a queued turn's, Telchar's turn's or shown) unless
/// the bounded queue dropped its turn; each place keeps the order the
/// agents ended in; the queue never passes its bound; and a shown turn is
/// exactly that turn's messages up to its result.
#[test]
fn random_runs_never_lose_or_repeat_a_report() {
    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _round in 0..300 {
        let board = Board::default();
        let mut s = State::default();
        let mut ended: Vec<String> = Vec::new();
        let mut shown: Vec<String> = Vec::new();
        let mut telchar: Vec<String> = Vec::new();
        let mut dropped = 0usize;
        let mut agent = 0usize;
        let mut turn = 0usize;
        for _step in 0..(5 + next() % 25) {
            match next() % 5 {
                // An agent starts and ends.
                0 | 1 => {
                    let id = format!("a{agent}");
                    agent += 1;
                    feed(&mut s, &board, [started(&id, true, None), notified(&id)]);
                    ended.push(id);
                }
                // Claude Code runs a turn by itself.
                2 => {
                    if s.own.len() == MAX_OWN_TURNS {
                        dropped += s.own[0].reports.len();
                    }
                    feed(&mut s, &board, own_turn());
                }
                // Telchar runs a turn.
                3 => {
                    let u = format!("u{turn}");
                    turn += 1;
                    s.turn = Some(Turn {
                        uuid: Some(u.clone()),
                        ..Turn::default()
                    });
                    feed(&mut s, &board, telchar_turn(&u));
                    assert!(s.turn.as_ref().unwrap().finished);
                    telchar.extend(ids(&std::mem::take(&mut s.carried)));
                }
                // The front end shows what waits.
                _ => {
                    while let Some(r) = s.adopt() {
                        let t = s.turn.as_ref().unwrap();
                        assert!(t.finished);
                        assert_eq!(t.messages.len(), 4);
                        assert_eq!(t.messages.back().unwrap()["type"], "result");
                        shown.extend(ids(&r));
                    }
                }
            }
            assert!(s.own.len() <= MAX_OWN_TURNS);
        }
        let queued: Vec<String> = s.own.iter().flat_map(|t| ids(&t.reports)).collect();
        let waiting = ids(&s.pending_reports);
        let all: Vec<String> = shown
            .iter()
            .chain(&telchar)
            .chain(&queued)
            .chain(&waiting)
            .cloned()
            .collect();
        assert_eq!(all.len() + dropped, ended.len(), "lost or repeated");
        let unique: std::collections::HashSet<&String> = all.iter().collect();
        assert_eq!(unique.len(), all.len(), "repeated: {all:?}");
        for id in &all {
            assert!(ended.contains(id));
        }
        // Each place in the order the agents ended.
        let at = |id: &String| ended.iter().position(|e| e == id).unwrap();
        for place in [&shown, &telchar, &queued, &waiting] {
            let order: Vec<usize> = place.iter().map(at).collect();
            assert!(order.windows(2).all(|w| w[0] < w[1]), "{ended:?} {place:?}");
        }
        // Waiting reports are the latest ends.
        assert!(ended.ends_with(&waiting), "{ended:?} {waiting:?}");
    }
}

/// A report waiting with no turn running makes the turn it starts
/// expected (a front end keeps watching); the turn taking it, or Telchar's
/// turn carrying it, ends the wait.
#[test]
fn a_waiting_report_keeps_the_front_end_watching() {
    let board = Board::default();
    let mut s = State::default();
    feed(&mut s, &board, [started("a", true, None)]);
    assert!(board.wakeful() && !board.expecting_report());
    feed(&mut s, &board, [notified("a")]);
    assert!(board.expecting_report());
    assert!(board.wakeful(), "the agent ended, its turn is expected");
    feed(&mut s, &board, [start(None)]);
    assert!(!board.expecting_report(), "taken by the turn");
    feed(&mut s, &board, [result(None)]);
    assert!(!board.wakeful());
    // Telchar's turn running takes it instead.
    feed(&mut s, &board, [started("b", true, None)]);
    s.turn = Some(Turn {
        uuid: Some("u1".into()),
        ..Turn::default()
    });
    feed(&mut s, &board, [start(Some("u1")), notified("b")]);
    assert!(!board.expecting_report());
    feed(&mut s, &board, [result(Some("u1"))]);
    assert!(!board.expecting_report() && !board.wakeful());
}

/// D113: the mode Claude Code reports is read from its own top-level
/// system messages only, as a plain mode name.
#[test]
fn the_reported_mode_comes_only_from_top_level_system_messages() {
    let sys = |mode: Value, parent: Value| {
        json!({"type": "system", "subtype": "status", "permissionMode": mode,
            "parent_tool_use_id": parent})
    };
    assert_eq!(
        reported_mode(&sys(json!("auto"), Value::Null)).as_deref(),
        Some("auto")
    );
    // A subagent's says nothing of the session's mode.
    assert_eq!(reported_mode(&sys(json!("plan"), json!("toolu_1"))), None);
    // Not a system message, not a name, too long, or with controls.
    assert_eq!(
        reported_mode(&json!({"type": "assistant", "permissionMode": "auto"})),
        None
    );
    for bad in [
        json!(""),
        json!(3),
        json!("a".repeat(33)),
        json!("plan\u{1b}[0m"),
        json!("plan mode"),
    ] {
        assert_eq!(reported_mode(&sys(bad.clone(), Value::Null)), None, "{bad}");
    }
}

/// D113: a refusal names the mode in Telchar's words and carries Claude
/// Code's reason, bounded and without control characters.
#[test]
fn a_refused_mode_is_said_in_telchars_words() {
    use crate::claude_agent::registry::mode_refused;
    assert_eq!(
        mode_refused("auto", "not on this plan"),
        "Claude Code didn't switch to auto mode: not on this plan"
    );
    assert!(mode_refused("default", "x").contains("build mode"));
    assert!(mode_refused("acceptEdits", "x").contains("accept edits"));
    let long = mode_refused("plan", &format!("\u{7}{}", "y".repeat(1000)));
    assert!(long.starts_with("Claude Code didn't switch to plan mode: yyy"));
    assert!(long.chars().count() < 400, "{}", long.len());
    assert!(!long.contains('\u{7}'));
}

/// D119: a turn of Telchar's opened after a Claude-started turn nobody
/// showed yet puts that turn behind it (it came first in Claude's
/// transcript); `/compact` adds nothing to Telchar's history, so it
/// doesn't.
#[test]
fn a_command_turn_puts_no_claude_started_turn_behind() {
    for (command, behind) in [(false, true), (true, false)] {
        let board = Board::default();
        let mut s = State::default();
        feed(&mut s, &board, own_turn());
        assert_eq!(s.own.len(), 1);
        s.open_turn(if command { "" } else { "u1" }, command);
        assert_eq!(s.own[0].behind, behind, "command {command}");
    }
}
