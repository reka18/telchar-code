use super::*;
use crate::remote::mirror::{Info, Limits, Mirror, Origin, Out};
use crate::remote::owners::{frame, reset_frame};
use rand::{Rng, SeedableRng};
use std::sync::{Arc, Mutex};

/// An event in its envelope.
fn ev(seq: u64, session: &str, body: Value) -> Value {
    let mut v = json!({"v": 1, "epoch": "e1", "seq": seq, "session": session,
                       "turn": "trn_e1_1", "ts": 1000 + seq});
    for (k, x) in body.as_object().unwrap() {
        v[k] = x.clone();
    }
    v
}

/// Nothing sent.
fn none() -> Vec<Value> {
    vec![]
}

fn a(seq: u64, body: Value) -> Value {
    ev(seq, "ses_a", body)
}

fn lines(n: usize) -> String {
    (0..n).map(|i| format!("line {i}\n")).collect()
}

/// `out` as `cut` made it from `text`: the head's and the tail's lengths.
/// Tried for every head it could have, since the text may hold something
/// that looks like the marker.
fn parts_of(text: &str, out: &str) -> Option<(usize, usize)> {
    let common = text
        .bytes()
        .zip(out.bytes())
        .take_while(|(x, y)| x == y)
        .count();
    (0..=common.min(CUT_SIDE))
        .rev()
        .filter(|h| text.is_char_boundary(*h))
        .find_map(|h| {
            let mut rest = &out[h..];
            if h > 0 && !text[..h].ends_with('\n') {
                rest = rest.strip_prefix('\n')?;
            }
            let rest = rest.strip_prefix("[… ")?;
            let (n, rest) = rest.split_once(" bytes not sent]\n")?;
            let n: usize = n.parse().ok()?;
            let t = h.checked_add(n)?;
            (t <= text.len() && text.is_char_boundary(t) && &text[t..] == rest)
                .then_some((h, text.len() - t))
        })
}

#[test]
fn a_long_result_keeps_its_first_and_last_twenty_lines() {
    let text = lines(100);
    let out = cut(&text).unwrap();
    let head: String = (0..20).map(|i| format!("line {i}\n")).collect();
    let tail: String = (80..100).map(|i| format!("line {i}\n")).collect();
    let left = text.len() - head.len() - tail.len();
    assert_eq!(out, format!("{head}[… {left} bytes not sent]\n{tail}"));
    // Without a final newline the last line still counts as one.
    let text = text.trim_end().to_string();
    let out = cut(&text).unwrap();
    assert!(out.ends_with("line 98\nline 99"), "{out}");
    assert_eq!(out.lines().count(), 41);
}

#[test]
fn a_result_within_the_limits_or_not_made_shorter_is_left_alone() {
    assert_eq!(cut(""), None);
    assert_eq!(cut("one line"), None);
    assert_eq!(cut(&lines(CUT_OVER_LINES)), None, "forty lines are whole");
    assert_eq!(cut(&"x".repeat(CUT_OVER_BYTES)), None, "four KiB is whole");
    // Forty-one short lines: leaving one out would cost more than it saves.
    assert_eq!(cut(&lines(41)), None);
    // Forty-one lines with a long one in the middle are cut.
    let mut text = lines(20);
    text.push_str(&"m".repeat(500));
    text.push('\n');
    text.push_str(&lines(20));
    let out = cut(&text).unwrap();
    assert!(out.contains("[… 501 bytes not sent]\n"), "{out}");
    assert!(!out.contains("mmm"));
}

#[test]
fn a_long_line_is_cut_by_bytes_at_whole_characters() {
    for (c, n) in [("é", 9000), ("🦀", 5001), ("x", 5000), ("a🦀é", 3000)] {
        let text = c.repeat(n);
        let out = cut(&text).unwrap();
        let (h, t) = parts_of(&text, &out).unwrap_or_else(|| panic!("{c}: {out}"));
        assert!(h <= CUT_SIDE && t <= CUT_SIDE, "{c}: {h} {t}");
        assert!(
            h > CUT_SIDE - 4 && t > CUT_SIDE - 4,
            "as much as fits: {h} {t}"
        );
        assert!(out.len() < text.len());
    }
    // Just over the limit, a cut would be longer than the line: it's whole.
    assert_eq!(cut(&"x".repeat(CUT_OVER_BYTES + 1)), None);
    // One line over the limit after short ones: the head is the lines, the
    // tail the end of the long one.
    let text = format!("a\nb\n{}", "z".repeat(10_000));
    let out = cut(&text).unwrap();
    assert!(out.starts_with("a\nb\nzz"), "{}", &out[..40]);
    assert_eq!(parts_of(&text, &out), Some((CUT_SIDE, CUT_SIDE)));
}

/// Bounded property test: whatever the text, a cut is shorter than it,
/// is its own start and end around one marker that counts what's left
/// out, keeps at most twenty lines and 2 KiB a side, and is made exactly
/// when the text is over a limit and the cut saves something.
#[test]
fn a_cut_is_a_prefix_a_marker_and_a_suffix() {
    let mut rng = rand::rngs::StdRng::seed_from_u64(63);
    let pieces = [
        "a",
        "é",
        "🦀",
        "\n",
        "\n",
        " bytes not sent]\n",
        "[… 7",
        "\r\n",
        "\u{0}",
        "word ",
    ];
    for round in 0..400 {
        let n = match round % 4 {
            0 => rng.gen_range(0..60),
            1 => rng.gen_range(0..600),
            _ => rng.gen_range(0..6000),
        };
        let long = rng.gen_range(0..3) == 0;
        let text: String = (0..n)
            .map(|_| {
                let p = pieces[rng.gen_range(0..pieces.len())];
                if long && p == "\n" {
                    "-"
                } else {
                    p
                }
            })
            .collect();
        let over = text.len() > CUT_OVER_BYTES || text.lines().count() > CUT_OVER_LINES;
        match cut(&text) {
            None => {
                if over {
                    // Only when the cut wouldn't have been shorter: nearly
                    // nothing was there to leave out.
                    assert!(text.len() < CUT_OVER_BYTES + 64, "round {round}");
                }
            }
            Some(out) => {
                assert!(over, "round {round}: cut within the limits");
                assert!(out.len() < text.len(), "round {round}");
                let (h, t) = parts_of(&text, &out)
                    .unwrap_or_else(|| panic!("round {round}: not a head, marker and tail"));
                assert!(h <= CUT_SIDE && t <= CUT_SIDE, "round {round}");
                assert!(text[..h].lines().count() <= CUT_LINES, "round {round}");
                assert!(
                    text[text.len() - t..].lines().count() <= CUT_LINES,
                    "round {round}"
                );
                assert!(h + t < text.len(), "round {round}: something is left out");
            }
        }
    }
}

#[test]
fn a_low_message_cuts_results_and_sizes_reasoning() {
    let long = lines(300);
    let mut m = json!({"role": "assistant", "parts": [
        {"type": "text", "data": long},
        {"type": "reasoning", "data": "thinking it over"},
        {"type": "reasoning", "data": {"text": "héllo", "meta": {"signature": "s".repeat(4000)}}},
        {"type": "tool_call", "data": {"id": "c1", "name": "write", "input": {"content": long}}},
        {"type": "tool_result", "data": {"id": "c1", "name": "read", "content": long, "is_error": false,
            "media": [{"type": "image/png", "ref": "4/1/0"}]}},
        {"type": "tool_result", "data": {"id": "c2", "name": "shell", "content": "ok\n", "is_error": true}},
        {"type": "media", "data": {"type": "image/png", "ref": "4/6"}},
    ]});
    let before = m.clone();
    trim_message(&mut m);
    let p = &m["parts"];
    assert_eq!(p[0], before["parts"][0], "text is whole");
    assert_eq!(p[1], json!({"type": "reasoning", "data": {"bytes": 16}}));
    assert_eq!(p[2], json!({"type": "reasoning", "data": {"bytes": 6}}));
    assert!(!m.to_string().contains("signature"), "no provider state");
    assert_eq!(p[3], before["parts"][3], "a call's input is whole");
    let r = &p[4]["data"];
    assert_eq!(r["content"], cut(&long).unwrap());
    assert_eq!(
        (r["truncated"].clone(), r["full_bytes"].clone()),
        (json!(true), json!(long.len()))
    );
    assert_eq!(r["media"], before["parts"][4]["data"]["media"]);
    assert_eq!(
        (r["id"].clone(), r["is_error"].clone()),
        (json!("c1"), json!(false))
    );
    assert_eq!(p[5], before["parts"][5], "a short result has neither field");
    assert_eq!(p[6], before["parts"][6]);
    // A page of them, and things that aren't messages.
    let mut page = json!([before, {"role": "user", "text": "hi"}, 7, null]);
    trim_messages(&mut page);
    assert_eq!(page[0], m);
    assert_eq!(page[1], json!({"role": "user", "text": "hi"}));
    let mut odd = json!({"parts": "nope"});
    trim_message(&mut odd);
    trim_messages(&mut odd);
    assert_eq!(odd, json!({"parts": "nope"}));
}

#[test]
fn output_progress_and_reasoning_are_left_out() {
    let mut f = Filter::default();
    let now = Instant::now();
    assert_eq!(
        f.push(
            a(1, json!({"type": "tool_output", "id": "c1", "delta": "x"})),
            now
        ),
        none()
    );
    assert_eq!(
        f.push(
            a(
                2,
                json!({"type": "tool_progress", "id": "c1", "metadata": {}})
            ),
            now
        ),
        none()
    );
    let m = f.push(a(3, json!({"type": "reasoning", "delta": "hm"})), now);
    assert_eq!(
        m,
        vec![json!({"v": 1, "epoch": "e1", "seq": 3, "session": "ses_a",
                    "turn": "trn_e1_1", "ts": 1003, "type": "reasoning_start"})]
    );
    for seq in 4..9 {
        assert_eq!(
            f.push(a(seq, json!({"type": "reasoning", "delta": "m"})), now),
            none()
        );
    }
    assert_eq!(f.flush(), Vec::<Value>::new());
}

#[test]
fn thinking_is_marked_once_a_block_for_each_agent() {
    let mut f = Filter::default();
    let now = Instant::now();
    let kinds = |out: Vec<Value>| -> Vec<String> {
        out.iter()
            .map(|e| format!("{}@{}", e["type"].as_str().unwrap(), e["seq"]))
            .collect()
    };
    let child = |seq, t: &str| a(seq, json!({"type": t, "child": "ses_sub", "delta": "d"}));
    assert_eq!(
        kinds(f.push(a(1, json!({"type": "reasoning", "delta": "a"})), now)),
        ["reasoning_start@1"]
    );
    // A subagent's is its own, and names it.
    let m = f.push(child(2, "child_reasoning"), now);
    assert_eq!(kinds(m.clone()), ["child_reasoning_start@2"]);
    assert_eq!(m[0]["child"], "ses_sub");
    assert!(m[0].get("delta").is_none());
    assert_eq!(
        f.push(a(3, json!({"type": "reasoning", "delta": "b"})), now),
        none()
    );
    assert_eq!(f.push(child(4, "child_reasoning"), now), none());
    // Another session's block is another block.
    assert_eq!(
        kinds(f.push(
            ev(1, "ses_b", json!({"type": "reasoning", "delta": "x"})),
            now
        )),
        ["reasoning_start@1"]
    );
    // A notice doesn't end it; the agent's text does, for that agent only.
    assert_eq!(
        kinds(f.push(a(5, json!({"type": "notice", "message": "n"})), now)),
        ["notice@5"]
    );
    assert_eq!(
        f.push(a(6, json!({"type": "reasoning", "delta": "c"})), now),
        none()
    );
    assert_eq!(
        f.push(a(7, json!({"type": "text", "delta": "t"})), now),
        none()
    );
    assert_eq!(
        f.push(child(8, "child_reasoning"), now),
        none(),
        "the subagent still is"
    );
    assert_eq!(
        kinds(f.push(a(9, json!({"type": "reasoning", "delta": "d"})), now)),
        ["text@7", "reasoning_start@9"]
    );
    // Its call does too.
    let call = json!({"type": "tool_start", "id": "c1", "name": "read", "input": {}});
    assert_eq!(kinds(f.push(a(10, call), now)), ["tool_start@10"]);
    assert_eq!(
        kinds(f.push(a(11, json!({"type": "reasoning", "delta": "e"})), now)),
        ["reasoning_start@11"]
    );
    let call =
        json!({"type": "tool_start", "id": "c2", "name": "read", "input": {}, "child": "ses_sub"});
    assert_eq!(kinds(f.push(a(12, call), now)), ["tool_start@12"]);
    assert_eq!(
        kinds(f.push(child(13, "child_reasoning"), now)),
        ["child_reasoning_start@13"]
    );
    // `done` ends every block of the session, and no other session's.
    assert_eq!(
        kinds(f.push(a(14, json!({"type": "done", "error": null})), now)),
        ["done@14"]
    );
    assert_eq!(
        kinds(f.push(a(15, json!({"type": "reasoning", "delta": "f"})), now)),
        ["reasoning_start@15"]
    );
    assert_eq!(
        kinds(f.push(child(16, "child_reasoning"), now)),
        ["child_reasoning_start@16"]
    );
    assert_eq!(
        f.push(
            ev(2, "ses_b", json!({"type": "reasoning", "delta": "y"})),
            now
        ),
        none()
    );
    // A stream that starts inside a block (a resume) marks it again.
    let mut resumed = Filter::default();
    assert_eq!(
        kinds(resumed.push(
            a(
                17,
                json!({"type": "reasoning", "delta": "g", "merged_from": 16})
            ),
            now
        )),
        ["reasoning_start@17"]
    );
}

#[test]
fn text_is_held_and_sent_as_one_event() {
    let mut f = Filter::default();
    let t0 = Instant::now();
    let ms = Duration::from_millis;
    for (seq, d, at) in [(4, "Loo", 0), (5, "king", 100), (6, " at it", 499)] {
        assert_eq!(
            f.push(a(seq, json!({"type": "text", "delta": d})), t0 + ms(at)),
            none()
        );
    }
    assert_eq!(f.next_due(), Some(t0 + TEXT_WINDOW));
    assert_eq!(f.due(t0 + ms(499)), Vec::<Value>::new());
    let out = f.due(t0 + ms(500));
    assert_eq!(
        out,
        vec![
            json!({"v": 1, "epoch": "e1", "seq": 6, "session": "ses_a", "turn": "trn_e1_1",
                    "ts": 1006, "type": "text", "delta": "Looking at it", "merged_from": 4})
        ]
    );
    assert_eq!(f.next_due(), None);
    // One delta alone goes as it came, with no merged_from.
    assert_eq!(
        f.push(a(7, json!({"type": "text", "delta": "."})), t0 + ms(600)),
        none()
    );
    let other = a(
        8,
        json!({"type": "tool_start", "id": "c1", "name": "read", "input": {}}),
    );
    let out = f.push(other.clone(), t0 + ms(601));
    assert_eq!(
        out,
        vec![a(7, json!({"type": "text", "delta": "."})), other]
    );
    // The window is the first delta's: a later one starts another event.
    assert_eq!(
        f.push(a(9, json!({"type": "text", "delta": "a"})), t0 + ms(700)),
        none()
    );
    let out = f.push(a(10, json!({"type": "text", "delta": "b"})), t0 + ms(1200));
    assert_eq!(out, vec![a(9, json!({"type": "text", "delta": "a"}))]);
    assert_eq!(
        f.flush(),
        vec![a(10, json!({"type": "text", "delta": "b"}))]
    );
    assert_eq!(f.flush(), Vec::<Value>::new());
}

#[test]
fn another_block_or_event_sends_held_text_first() {
    let mut f = Filter::default();
    let now = Instant::now();
    let text = |seq, d: &str| a(seq, json!({"type": "text", "delta": d}));
    let child =
        |seq, c: &str, d: &str| a(seq, json!({"type": "child_text", "child": c, "delta": d}));
    assert_eq!(f.push(text(1, "a"), now), none());
    // A subagent's text is another block; so is another subagent's.
    assert_eq!(f.push(child(2, "ses_s", "b"), now), vec![text(1, "a")]);
    assert_eq!(f.push(child(3, "ses_s", "c"), now), none());
    let out = f.push(child(4, "ses_t", "d"), now);
    assert_eq!(out.len(), 1);
    assert_eq!(
        (
            out[0]["delta"].clone(),
            out[0]["seq"].clone(),
            out[0]["merged_from"].clone(),
            out[0]["child"].clone()
        ),
        (json!("bc"), json!(3), json!(2), json!("ses_s"))
    );
    // What's left out doesn't send it, and doesn't split it.
    assert_eq!(f.push(child(5, "ses_t", "e"), now), none());
    assert_eq!(
        f.push(
            a(6, json!({"type": "tool_output", "id": "c1", "delta": "x"})),
            now
        ),
        none()
    );
    assert_eq!(f.push(child(7, "ses_t", "f"), now), none());
    let out = f.push(a(8, json!({"type": "permission", "id": "p1"})), now);
    assert_eq!(out.len(), 2);
    assert_eq!(
        (
            out[0]["delta"].clone(),
            out[0]["seq"].clone(),
            out[0]["merged_from"].clone()
        ),
        (json!("def"), json!(7), json!(4))
    );
    assert_eq!(out[1]["type"], "permission");
    // Each session holds its own: one's events don't send another's text.
    assert_eq!(f.push(text(9, "g"), now), none());
    assert_eq!(
        f.push(ev(1, "ses_b", json!({"type": "text", "delta": "B"})), now),
        none()
    );
    let done_b = ev(2, "ses_b", json!({"type": "done", "error": null}));
    assert_eq!(
        f.push(done_b.clone(), now),
        vec![
            ev(1, "ses_b", json!({"type": "text", "delta": "B"})),
            done_b
        ]
    );
    assert_eq!(f.flush(), vec![text(9, "g")]);
}

#[test]
fn replayed_merged_text_keeps_where_it_began_and_large_text_is_split() {
    let mut f = Filter::default();
    let now = Instant::now();
    // A replay's merged event, alone: as it came.
    let merged = a(9, json!({"type": "text", "delta": "abc", "merged_from": 5}));
    assert_eq!(f.push(merged.clone(), now), none());
    assert_eq!(f.flush(), vec![merged.clone()]);
    // With more after it: from where it began.
    f.push(merged, now);
    f.push(a(10, json!({"type": "text", "delta": "d"})), now);
    let out = f.flush();
    assert_eq!(
        (
            out[0]["delta"].clone(),
            out[0]["seq"].clone(),
            out[0]["merged_from"].clone()
        ),
        (json!("abcd"), json!(10), json!(5))
    );
    // No merged event is over MERGED_TEXT, and none over an event's limit.
    let big = "y".repeat(MERGED_TEXT - 10);
    assert_eq!(
        f.push(a(11, json!({"type": "text", "delta": big})), now),
        none()
    );
    assert_eq!(
        f.push(a(12, json!({"type": "text", "delta": "0123456789"})), now),
        none()
    );
    let out = f.push(a(13, json!({"type": "text", "delta": "z"})), now);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["delta"].as_str().unwrap().len(), MERGED_TEXT);
    assert_eq!(
        (out[0]["seq"].clone(), out[0]["merged_from"].clone()),
        (json!(12), json!(11))
    );
    assert_eq!(
        f.flush(),
        vec![a(13, json!({"type": "text", "delta": "z"}))]
    );
    // One the owner already cut passes alone, as it is.
    let cut_one = a(
        14,
        json!({"type": "text", "delta": "long…", "truncated": true}),
    );
    f.push(a(13, json!({"type": "text", "delta": "q"})), now);
    let out = f.push(cut_one.clone(), now);
    assert_eq!(
        out,
        vec![a(13, json!({"type": "text", "delta": "q"})), cut_one]
    );
    // Text with no delta isn't held.
    let odd = a(15, json!({"type": "text"}));
    assert_eq!(f.push(odd.clone(), now), vec![odd]);
}

#[test]
fn a_tool_end_is_cut_and_says_so() {
    let mut f = Filter::default();
    let now = Instant::now();
    let long = lines(500);
    let out = f.push(
        a(
            3,
            json!({"type": "tool_end", "id": "c1", "name": "shell", "output": long, "error": true}),
        ),
        now,
    );
    assert_eq!(
        out,
        vec![a(
            3,
            json!({"type": "tool_end", "id": "c1", "name": "shell", "output": cut(&long).unwrap(),
                         "error": true, "truncated": true, "full_bytes": long.len()})
        )]
    );
    assert!(out[0].to_string().len() < 5000);
    let short = a(
        4,
        json!({"type": "tool_end", "id": "c2", "name": "read", "output": "ok", "error": false}),
    );
    assert_eq!(f.push(short.clone(), now), vec![short]);
    let none = a(
        5,
        json!({"type": "tool_end", "id": "c3", "name": "read", "error": false}),
    );
    assert_eq!(f.push(none.clone(), now), vec![none]);
}

/// L18 and L9: what a person decides on, and everything else, is never
/// trimmed, however large.
#[test]
fn prompts_and_everything_else_pass_whole() {
    let mut f = Filter::default();
    let now = Instant::now();
    let big = lines(5000);
    for (i, body) in [
        json!({"type": "turn_start", "origin": {"kind": "device", "name": "Phone"}}),
        json!({"type": "user_message", "text": big, "attachments": []}),
        json!({"type": "tool_start", "id": "c1", "name": "write", "input": {"path": "a", "content": big}}),
        json!({"type": "permission", "id": "p1", "action": "edit", "resources": ["a"], "title": "t",
               "save": [], "diff": big, "origin": {"kind": "terminal"}}),
        json!({"type": "question", "id": "q1", "prompts": [{"question": big}], "origin": {"kind": "terminal"}}),
        json!({"type": "prompt_resolved", "id": "p1", "kind": "permission", "reply": "once", "by": {"kind": "terminal"}}),
        json!({"type": "notice", "message": big}),
        json!({"type": "retry", "attempt": 1, "error": big, "wait_ms": 5}),
        json!({"type": "todos", "todos": [{"content": big}]}),
        json!({"type": "media", "mime": "image/png", "name": "a.png", "size": 9}),
        json!({"type": "step_end"}),
        json!({"type": "child_start", "child": "ses_s", "title": big}),
        json!({"type": "child_end", "child": "ses_s", "status": "done"}),
        json!({"type": "config", "agent": "plan", "model": "m/x", "effort": null}),
        json!({"type": "reset", "reason": "history"}),
        json!({"type": "done", "error": null}),
        json!({"type": "session_status", "busy": false}),
        json!({"type": "something_new", "delta": big, "output": big}),
    ]
    .into_iter()
    .enumerate()
    {
        let e = a(i as u64 + 1, body);
        assert_eq!(f.push(e.clone(), now), vec![e.clone()], "{}", e["type"]);
    }
}

/// What a low client shows, by the protocol's rules: text joined per
/// block, thinking marked once per block (it ends at that agent's next
/// text or call, or at `done`), everything else as it came.
pub(in crate::remote) fn shown(events: &[Value]) -> Vec<Value> {
    let mut out: Vec<Value> = vec![];
    let mut thinking = HashSet::new();
    for e in events {
        let kind = e["type"].as_str().unwrap();
        let child = e["child"].as_str().unwrap_or("").to_string();
        match kind {
            "text" | "child_text" => {
                thinking.remove(&child);
                let d = e["delta"].as_str().unwrap();
                match out.last_mut() {
                    Some(l) if l["block"] == kind && l["child"] == e["child"] => {
                        let joined = format!("{}{d}", l["delta"].as_str().unwrap());
                        l["delta"] = json!(joined);
                    }
                    _ => out.push(json!({"block": kind, "child": e["child"], "delta": d})),
                }
            }
            "reasoning_start" | "child_reasoning_start" => {
                if thinking.insert(child) {
                    out.push(json!({"thinking": e["child"]}));
                }
            }
            _ => {
                match kind {
                    "tool_start" => {
                        thinking.remove(&child);
                    }
                    "done" => thinking.clear(),
                    _ => {}
                }
                out.push(e.clone());
            }
        }
    }
    out
}

fn low(events: &[Value], spread: &mut impl FnMut() -> u64) -> Vec<Value> {
    let mut f = Filter::default();
    let mut now = Instant::now();
    let mut out = vec![];
    for e in events {
        now += Duration::from_millis(spread());
        out.extend(f.due(now));
        out.extend(f.push(e.clone(), now));
    }
    out.extend(f.flush());
    out
}

/// Bounded property test (L3, L4, L10), against the real numbering and
/// replay: for random turns, a low client that stops at any event it was
/// sent and resumes from that id ends with what a low client that stayed
/// shows. A low stream's seqs only rise, leave out exactly the left-out
/// kinds, and no replayed event begins at or before the cursor.
#[test]
fn a_resumed_low_stream_shows_what_a_live_one_does() {
    let mut rng = rand::rngs::StdRng::seed_from_u64(64);
    for round in 0..60 {
        let m = Arc::new(Mirror::new(
            "ses_a",
            "e1",
            Info::default(),
            0,
            Limits {
                merge_window: Duration::ZERO,
                ..Default::default()
            },
        ));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = seen.clone();
        m.connect(Some(Arc::new(move |_: &str, o: Out| {
            if let Out::Event(e) = o {
                s.lock().unwrap().push(e)
            }
        })));
        m.turn_start(&Origin::terminal(), Some("go"));
        for _ in 0..rng.gen_range(1..140) {
            let d: String = (0..rng.gen_range(0..6))
                .map(|_| ['a', 'é', '"', '\n', '🦀'][rng.gen_range(0..5)])
                .collect();
            let child = ["ses_s", "ses_t"][rng.gen_range(0..2)];
            let call = format!("c{}", rng.gen_range(0..3));
            let body = match rng.gen_range(0..16) {
                0..=3 => json!({"type": "text", "delta": d}),
                4..=5 => json!({"type": "reasoning", "delta": d}),
                6 => json!({"type": "child_reasoning", "session": child, "delta": d}),
                7 => json!({"type": "child_text", "session": child, "delta": d}),
                8 => json!({"type": "tool_output", "id": call, "delta": d}),
                9 => json!({"type": "tool_progress", "id": call, "metadata": {"n": 1}}),
                10 => {
                    json!({"type": "tool_start", "id": call, "name": "shell", "input": {"command": d}})
                }
                11 => {
                    json!({"type": "tool_start", "id": call, "name": "read", "input": {}, "session": child})
                }
                12 => {
                    let n = [1, 30, 60, 400][rng.gen_range(0..4)];
                    json!({"type": "tool_end", "id": call, "name": "shell", "output": lines(n), "error": false})
                }
                13 => {
                    json!({"type": "permission", "id": format!("p{}", rng.gen::<u16>()), "action": "edit",
                             "resources": [], "title": "t", "diff": lines(80)})
                }
                14 => json!({"type": "notice", "message": d}),
                _ => {
                    m.done(None, json!({}), 3, None);
                    m.turn_start(&Origin::terminal(), None);
                    continue;
                }
            };
            m.push(body);
        }
        if round % 2 == 0 {
            m.done(None, json!({}), 5, None);
        }
        let full = seen.lock().unwrap().clone();
        let live = low(&full, &mut || [0, 0, 40, 200, 600][rng.gen_range(0..5)]);
        let want = shown(&live);
        // The low stream: rising seqs, nothing renumbered, the left-out
        // kinds gone and nothing else.
        let mut prev = 0;
        for e in &live {
            let seq = e["seq"].as_u64().unwrap();
            let from = e["merged_from"].as_u64().unwrap_or(seq);
            assert!(from > prev && from <= seq, "round {round}: {e}");
            prev = seq;
            let orig = full.iter().find(|o| o["seq"] == e["seq"]).unwrap();
            assert_eq!(
                (e["ts"].clone(), e["turn"].clone()),
                (orig["ts"].clone(), orig["turn"].clone())
            );
            assert!(!matches!(
                e["type"].as_str().unwrap(),
                "tool_output" | "tool_progress" | "reasoning" | "child_reasoning"
            ));
        }
        let passes = |e: &&Value| {
            !matches!(
                e["type"].as_str().unwrap(),
                "tool_output"
                    | "tool_progress"
                    | "reasoning"
                    | "child_reasoning"
                    | "text"
                    | "child_text"
            )
        };
        let kept: Vec<_> = full
            .iter()
            .filter(passes)
            .map(|e| e["seq"].clone())
            .collect();
        let sent: Vec<_> = live
            .iter()
            .filter(|e| {
                !e["type"].as_str().unwrap().ends_with("_start")
                    || e["type"] == "tool_start"
                    || e["type"] == "turn_start"
                    || e["type"] == "child_start"
            })
            .filter(passes)
            .map(|e| e["seq"].clone())
            .collect();
        assert_eq!(sent, kept, "round {round}: every other event, once");
        // Stop at each event it was sent (and before any), then resume.
        let cursors = std::iter::once(0).chain(live.iter().map(|e| e["seq"].as_u64().unwrap()));
        for c in cursors {
            let r = m.subscribe(Some(("e1", c)));
            assert!(r.reset.is_none(), "round {round} cursor {c}");
            let mut got: Vec<Value> = live
                .iter()
                .filter(|e| e["seq"].as_u64().unwrap() <= c)
                .cloned()
                .collect();
            let resumed = low(&r.events, &mut || 0);
            for e in &resumed {
                let seq = e["seq"].as_u64().unwrap();
                assert!(
                    e["merged_from"].as_u64().unwrap_or(seq) > c,
                    "round {round} cursor {c}: {e}"
                );
            }
            got.extend(resumed);
            assert_eq!(shown(&got), want, "round {round} cursor {c}");
        }
    }
}

async fn take(rx: &mut mpsc::Receiver<Item>) -> Option<String> {
    match tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
    {
        Some(Item::Frame(f)) => Some(f.to_string()),
        Some(Item::End) | None => None,
    }
}

#[tokio::test]
async fn a_low_stream_trims_frames_and_passes_the_rest() {
    let (tx, rx) = mpsc::channel(64);
    let mut out = stream(rx);
    let send = |e: Value| tx.try_send(Item::Frame(event_frame(&e))).unwrap();
    send(a(
        1,
        json!({"type": "turn_start", "origin": {"kind": "terminal"}}),
    ));
    send(a(2, json!({"type": "reasoning", "delta": "hm"})));
    send(a(3, json!({"type": "reasoning", "delta": "hmm"})));
    send(a(4, json!({"type": "text", "delta": "Do"})));
    send(a(5, json!({"type": "text", "delta": "ne"})));
    send(a(
        6,
        json!({"type": "tool_output", "id": "c1", "delta": "noise"}),
    ));
    assert!(take(&mut out)
        .await
        .unwrap()
        .starts_with("id: e1:1\nevent: turn_start\n"));
    let marker = take(&mut out).await.unwrap();
    assert!(
        marker.starts_with("id: e1:2\nevent: reasoning_start\ndata: {"),
        "{marker}"
    );
    assert!(!marker.contains("hm"));
    // The text comes when its half second is up, as one event.
    let started = Instant::now();
    let text = take(&mut out).await.unwrap();
    assert!(
        started.elapsed() >= Duration::from_millis(300),
        "{:?}",
        started.elapsed()
    );
    assert!(text.starts_with("id: e1:5\nevent: text\n"), "{text}");
    let v = parse_frame(&text).unwrap();
    assert_eq!(
        (v["delta"].clone(), v["merged_from"].clone()),
        (json!("Done"), json!(4))
    );
    // A frame without an id (a prompt sent again, a reset) passes as it
    // is, after held text; then the end.
    send(a(7, json!({"type": "text", "delta": "!"})));
    let again = frame(None, &json!({"type": "permission", "id": "p1", "seq": 2}));
    tx.try_send(Item::Frame(again.clone())).unwrap();
    tx.try_send(Item::Frame(reset_frame("ses_a", "gap")))
        .unwrap();
    tx.try_send(Item::End).unwrap();
    assert!(take(&mut out)
        .await
        .unwrap()
        .starts_with("id: e1:7\nevent: text\n"));
    assert_eq!(take(&mut out).await.unwrap(), *again);
    assert_eq!(take(&mut out).await.unwrap(), *reset_frame("ses_a", "gap"));
    assert_eq!(take(&mut out).await, None);
    assert!(out.recv().await.is_none(), "and it's closed");
}

#[tokio::test]
async fn a_low_stream_ends_with_its_source_and_with_its_reader() {
    // The owners drop a stream (it fell behind): held text goes, then it
    // closes without an end.
    let (tx, rx) = mpsc::channel(8);
    let mut out = stream(rx);
    tx.try_send(Item::Frame(event_frame(&a(
        1,
        json!({"type": "text", "delta": "x"}),
    ))))
    .unwrap();
    drop(tx);
    assert!(take(&mut out).await.unwrap().starts_with("id: e1:1\n"));
    assert!(out.recv().await.is_none());
    // The device goes: the stream lets go of its source.
    let (tx, rx) = mpsc::channel(8);
    let out = stream(rx);
    drop(out);
    tokio::time::timeout(Duration::from_secs(5), tx.closed())
        .await
        .expect("the source is dropped");
}

/// Stress: thousands of events through a low stream whose reader is
/// slow. The stream reads its source only as fast as the reader takes
/// frames, so the source fills (and the owners would drop it); what the
/// reader does get is in order, with nothing twice.
#[tokio::test]
async fn a_slow_reader_backs_up_the_source_in_order() {
    let (tx, rx) = mpsc::channel(256);
    let mut out = stream(rx);
    let mut sent = 0u64;
    let mut full = false;
    for seq in 1..=20_000u64 {
        let body = match seq % 4 {
            0 => json!({"type": "tool_output", "id": "c1", "delta": "x"}),
            1 => json!({"type": "notice", "message": "n"}),
            2 => json!({"type": "tool_start", "id": "c1", "name": "read", "input": {}}),
            _ => {
                json!({"type": "tool_end", "id": "c1", "name": "read", "output": "o", "error": false})
            }
        };
        if tx
            .try_send(Item::Frame(event_frame(&a(seq, body))))
            .is_err()
        {
            full = true;
            break;
        }
        sent = seq;
        if seq % 64 == 0 {
            tokio::task::yield_now().await;
        }
    }
    assert!(
        full,
        "the source filled after {sent}: nothing is buffered without bound"
    );
    assert!(sent < 2_000, "{sent}");
    drop(tx);
    let mut prev = 0;
    let mut n = 0;
    while let Some(f) = take(&mut out).await {
        let seq = parse_frame(&f).unwrap()["seq"].as_u64().unwrap();
        assert!(seq > prev, "{seq} after {prev}");
        assert_ne!(seq % 4, 0, "output is left out");
        prev = seq;
        n += 1;
    }
    assert_eq!(
        n,
        sent - sent / 4,
        "everything sent before it filled, less the output"
    );
}

#[test]
fn detail_is_low_or_left_out() {
    let req = |q: &str| Request {
        method: "GET".into(),
        path: "/v1/events".into(),
        query: q.into(),
        headers: vec![],
        body: vec![],
    };
    assert_eq!(wants_low(&req("")).ok(), Some(false));
    assert_eq!(wants_low(&req("media=meta")).ok(), Some(false));
    assert_eq!(wants_low(&req("detail=low")).ok(), Some(true));
    assert_eq!(
        wants_low(&req("limit=3&detail=low&media=meta")).ok(),
        Some(true)
    );
    for bad in [
        "detail=",
        "detail=LOW",
        "detail=full",
        "detail=low%20",
        "detail=high&detail=low",
    ] {
        let e = wants_low(&req(bad)).unwrap_err();
        assert_eq!(
            (e.status, e.body["error"]["code"].clone()),
            (400, json!("bad_request")),
            "{bad}"
        );
    }
}

/// D109: a recorded report's text on a `notice` is cut to its first
/// `REPORT_BYTES` at a whole character, flagged with its full size; a
/// short one, a plain notice and `agent_started`/`agent_ended` pass as
/// they are; `agent_progress` is left out.
#[test]
fn a_long_report_is_cut_and_agent_progress_left_out() {
    let mut f = Filter::default();
    let now = Instant::now();
    let long = "é".repeat(REPORT_BYTES); // 2 bytes each
    let out = f.push(
        a(1, json!({"type": "notice", "message": "h", "report": long})),
        now,
    );
    assert_eq!(out.len(), 1);
    let r = out[0]["report"].as_str().unwrap();
    assert!(
        r.len() <= REPORT_BYTES && long.starts_with(r),
        "{}",
        r.len()
    );
    assert_eq!(out[0]["report_truncated"], true);
    assert_eq!(out[0]["report_bytes"], long.len());
    assert_eq!(out[0]["message"], "h");
    let short = json!({"type": "notice", "message": "h", "report": "done"});
    assert_eq!(f.push(a(2, short.clone()), now)[0]["report"], "done");
    assert!(f.push(a(3, short), now)[0]
        .get("report_truncated")
        .is_none());
    let plain = f.push(a(4, json!({"type": "notice", "message": "x"})), now);
    assert!(plain[0].get("report").is_none());
    for t in ["agent_started", "agent_ended"] {
        assert_eq!(f.push(a(5, json!({"type": t, "id": "a1"})), now).len(), 1);
    }
    assert_eq!(
        f.push(a(6, json!({"type": "agent_progress", "id": "a1"})), now),
        none()
    );
    // Exactly the limit is sent whole.
    let edge = "x".repeat(REPORT_BYTES);
    let out = f.push(
        a(7, json!({"type": "notice", "message": "h", "report": edge})),
        now,
    );
    assert!(out[0].get("report_truncated").is_none());
}
