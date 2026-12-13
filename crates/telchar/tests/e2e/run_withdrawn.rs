//! `telchar run`'s terminal prompt for a request Claude Code withdraws
//! (`control_cancel_request`, #203, #223): the prompt closes with a notice
//! instead of waiting for an answer nobody needs, what was typed for it is
//! held and never answers the next prompt, an answer and a withdrawal
//! answer at most once in either order, keys typed before a prompt shows
//! are held and never answer it (the end of the turn quotes them), a
//! question closes the same way, and a prompt nobody withdraws is answered
//! as before. With no terminal, the request is refused at once.
//!
//! Claude Code is a fake `claude` (`TELCHAR_CLAUDE_PATH`): a script that
//! answers Telchar's control requests, sends the permission requests the
//! test plans (with the rules an `ask` step suggests saving), waits for
//! the test's go-ahead files, then replays the text turn of the `text`
//! recording. It logs everything Telchar sends it. No real `claude`,
//! config or home.

use crate::harness::{self, Env};
use crate::tui::Ui;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;

const FAKE: &str = r#"
import json, os, sys, threading, time
D = os.environ["FAKE_DIR"]
lines = [json.loads(l) for l in open(os.environ["FAKE_REC"]) if l.strip()]
init = next(l["message"]["response"]["response"] for l in lines
            if l.get("from") == "claude" and l["message"].get("type") == "control_response"
            and "models" in (l["message"]["response"].get("response") or {}))
# The mode it was started in, as Claude Code reports it: the recording
# was made on Telchar's tools, in dontAsk, which these runs aren't.
mode = next((a.split("=", 1)[1] for a in sys.argv if a.startswith("--permission-mode=")), "default")
if "current_permission_mode" in init:
    init["current_permission_mode"] = mode
turn, found = [], False
for l in lines[1:]:
    if l.get("from") == "sdk":
        if found:
            break
        found = l["message"].get("type") == "user"
        continue
    if found and l.get("from") == "claude":
        m = l["message"]
        # Telchar's tool server, connected.
        if m.get("type") == "system" and m.get("subtype") == "init":
            m["mcp_servers"] = [{"name": "telchar", "status": "connected"}]
        if "permissionMode" in m:
            m["permissionMode"] = mode
        turn.append(m)
old = next(m["session_id"] for m in turn if "session_id" in m)
new = next((a.split("=", 1)[1] for a in sys.argv if a.startswith("--session-id=")), None)
out_lock = threading.Lock()
answers = {}
cv = threading.Condition()
log = open(os.path.join(D, "received.jsonl"), "a")

def send(m):
    s = json.dumps(m)
    if new:
        s = s.replace(old, new)
    with out_lock:
        sys.stdout.write(s + "\n")
        sys.stdout.flush()

def until(f, secs):
    end = time.time() + secs
    while not f() and time.time() < end:
        time.sleep(0.02)

def play(plan):
    for step in plan:
        if "ask" in step:
            i = step["ask"]
            r = {"subtype": "can_use_tool", "tool_name": "Bash", "display_name": "Bash",
                 "input": {"command": "touch " + i, "description": "mark"},
                 "tool_use_id": "toolu_" + i}
            if "suggestions" in step:
                r["permission_suggestions"] = step["suggestions"]
            send({"type": "control_request", "request_id": i, "request": r})
        elif "question" in step:
            i = step["question"]
            send({"type": "control_request", "request_id": i, "request": {
                "subtype": "can_use_tool", "tool_name": "AskUserQuestion",
                "input": {"questions": [{"question": "Review the lexer too?", "header": "Scope",
                    "options": [{"label": "Yes", "description": "Review it too"},
                                {"label": "No", "description": "Parser only"}],
                    "multiSelect": False}]},
                "tool_use_id": "toolu_" + i}})
        elif "plan" in step:
            i = step["plan"]
            send({"type": "control_request", "request_id": i, "request": {
                "subtype": "can_use_tool", "tool_name": "ExitPlanMode",
                "input": {"plan": "\x23 Fix the parser\n\n- **Read** the failing test\n- Change `parse_expr`"},
                "decision_reason": "Claude is ready to code",
                "permission_suggestions": [{"type": "setMode", "mode": "default",
                                            "destination": "session"}],
                "tool_use_id": "toolu_" + i}})
        elif "wait" in step:
            until(lambda: os.path.exists(os.path.join(D, step["wait"])), 30)
        elif "sleep" in step:
            time.sleep(step["sleep"])
        elif "cancel" in step:
            send({"type": "control_cancel_request", "request_id": step["cancel"]})
        elif "answered" in step:
            with cv:
                cv.wait_for(lambda: step["answered"] in answers, step.get("within", 30))

def turn_of(first):
    if first:
        play(json.load(open(os.path.join(D, "plan.json"))))
    for m in turn:
        send(m)
    open(os.path.join(D, "done"), "a").close()

for raw in sys.stdin:
    try:
        m = json.loads(raw)
    except ValueError:
        continue
    log.write(raw if raw.endswith("\n") else raw + "\n")
    log.flush()
    t = m.get("type")
    if t == "control_request":
        r = {"subtype": "success", "request_id": m["request_id"]}
        if m["request"].get("subtype") == "initialize":
            # Telchar's guard on its hosting files registered: Claude
            # Code's own tools, whose prompts Telchar relays.
            r["response"] = dict(init, pid=os.getpid(), hooks_applied=True,
                                 hook_on_failure_supported=True)
        send({"type": "control_response", "response": r})
    elif t == "control_response":
        with cv:
            answers[m["response"].get("request_id")] = m
            cv.notify_all()
    elif t == "user":
        # Only the first turn anywhere plays the plan.
        try:
            os.close(os.open(os.path.join(D, "planned"), os.O_CREAT | os.O_EXCL))
            first = True
        except FileExistsError:
            first = False
        threading.Thread(target=turn_of, args=(first,), daemon=True).start()
"#;

/// What the fake says, as the `text` recording has it.
pub(crate) const REPLY: &str = "COPPER-OTTER";

pub(crate) struct Fake {
    dir: PathBuf,
    vars: Vec<(String, String)>,
}

impl Fake {
    /// The fake `claude` in `e`, playing `plan` in its first turn; `None`
    /// without `python3`.
    pub(crate) fn new(e: &Env, plan: Value) -> Option<Fake> {
        let Some(py) = harness::python() else {
            eprintln!("skipped: python3 is not installed");
            return None;
        };
        let dir = e.root.join("fake-claude");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("fake.py"), FAKE).unwrap();
        std::fs::write(dir.join("plan.json"), plan.to_string()).unwrap();
        let bin = dir.join("claude");
        telchar_test_support::write_executable(
            &bin,
            format!(
                "#!/bin/sh\nexec '{py}' -I -B '{}' \"$@\"\n",
                dir.join("fake.py").display()
            ),
        );
        let rec = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../telchar-core/tests/fixtures/claude-agent/recordings/text.jsonl");
        std::fs::write(
            e.config_dir.join("telchar.json"),
            json!({"model": "claude-agent/haiku", "permissions": []}).to_string(),
        )
        .unwrap();
        let p = |p: &std::path::Path| p.display().to_string();
        let vars = vec![
            ("TELCHAR_CLAUDE_PATH".to_string(), p(&bin)),
            ("FAKE_DIR".to_string(), p(&dir)),
            ("FAKE_REC".to_string(), p(&rec)),
        ];
        Some(Fake { dir, vars })
    }

    pub(crate) fn vars(&self) -> Vec<(&str, &str)> {
        self.vars
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect()
    }

    /// Let the plan's `wait` for `name` go on.
    pub(crate) fn go(&self, name: &str) {
        std::fs::write(self.dir.join(name), "").unwrap();
    }

    /// Telchar's answers to permission request `id`.
    fn answers_to(&self, id: &str) -> Vec<Value> {
        std::fs::read_to_string(self.dir.join("received.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter(|m| m["type"] == "control_response" && m["response"]["request_id"] == id)
            .collect()
    }

    /// Wait (polling, at most 20 s) until `id` has an answer.
    pub(crate) async fn answered(&self, id: &str) -> Vec<Value> {
        for _ in 0..400 {
            let a = self.answers_to(id);
            if !a.is_empty() {
                return a;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        self.answers_to(id)
    }
}

fn behavior(answer: &Value) -> &str {
    answer["response"]["response"]["behavior"]
        .as_str()
        .unwrap_or_default()
}

const RUN: &str = "run --title Marker 'Remember the marker.'";
const WITHDREW: &str = "Claude Code withdrew the prompt: nothing was answered.";
const NOT_SENT: &str = "Not sent, typed while Telchar worked:";

/// The note at the end quoting what was held, if any.
fn not_sent(ui: &Ui) -> Option<String> {
    let shown = crate::tui::plain(&ui.screen);
    let at = shown.find(NOT_SENT)?;
    Some(shown[at + NOT_SENT.len()..].trim().to_string())
}

/// Wait until the withdrawal notice is drawn to its end, its line ended
/// (the reset and the newline come in the same write), so keys typed next
/// echo after it, never inside it (#242).
async fn notice_drawn(ui: &mut Ui) {
    let end = format!("{WITHDREW}\x1b[0m");
    ui.wait_until("the withdrawal notice was drawn", |s| s.contains(&end))
        .await;
}

/// The run in a terminal, with the fake.
fn start(e: &Env, fake: &Fake) -> Option<Ui> {
    Ui::start_with(e, RUN, &fake.vars())
}

/// The run ends with the fake's reply, and well.
async fn finishes(ui: &mut Ui) {
    ui.wait_for(REPLY).await;
    ui.read_to_end().await;
    assert!(
        ui.status().await.success(),
        "{}",
        crate::tui::plain(&ui.screen)
    );
}

// A prompt Claude Code withdraws while it shows closes with a notice, and
// is never answered. What was typed for it (no Enter yet) is held, not
// sent: the next prompt's answer is only what's typed for that one, and
// the end of the turn says what wasn't sent.
#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_claude_code_withdraws_closes_on_the_terminal() {
    let e = Env::new();
    let Some(fake) = Fake::new(
        &e,
        json!([
            {"ask": "w1"}, {"wait": "go"}, {"cancel": "w1"},
            {"ask": "w2"}, {"answered": "w2"}
        ]),
    ) else {
        return;
    };
    let Some(mut ui) = start(&e, &fake) else {
        return;
    };
    ui.wait_for("touch w1").await;
    ui.wait_for("[y/a/v/N] >").await;
    // Typed, not sent: a stale `y` would answer the next prompt "zqy".
    ui.send(b"zq").await;
    ui.wait_for("> zq").await;
    fake.go("go");
    ui.wait_for(WITHDREW).await;
    ui.wait_for("touch w2").await;
    ui.send(b"y\n").await;
    let w2 = fake.answered("w2").await;
    finishes(&mut ui).await;
    assert!(
        fake.answers_to("w1").is_empty(),
        "{:?}",
        fake.answers_to("w1")
    );
    assert_eq!(w2.len(), 1, "{w2:?}");
    assert_eq!(behavior(&w2[0]), "allow", "{}", w2[0]);
    // The notice shows once, for the withdrawn prompt only.
    assert_eq!(
        crate::tui::plain(&ui.screen).matches(WITHDREW).count(),
        1,
        "{}",
        crate::tui::plain(&ui.screen)
    );
    assert_eq!(not_sent(&ui).as_deref(), Some("\"zq\""), "{}", ui.screen);
}

// A prompt asked while another still shows waits for it (#289): drawn
// only once the one before closed, never under it. Here Claude Code asks
// w2 while w1 shows, then withdraws w1 a second later: w1 closes with its
// notice, holding what was typed for it, and only then w2 shows and takes
// its own answer. (Before the fix, w2 was drawn under w1 at once, took
// w1's keys, and w1 could be left reading the terminal, its notice
// never shown.)
#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_asked_while_another_shows_waits_for_it() {
    let e = Env::new();
    let Some(fake) = Fake::new(
        &e,
        json!([
            {"ask": "w1"}, {"wait": "go"}, {"ask": "w2"}, {"sleep": 1},
            {"cancel": "w1"}, {"answered": "w2"}
        ]),
    ) else {
        return;
    };
    let Some(mut ui) = start(&e, &fake) else {
        return;
    };
    ui.wait_for("touch w1").await;
    ui.wait_for("[y/a/v/N] >").await;
    ui.send(b"zq").await;
    ui.wait_for("> zq").await;
    fake.go("go");
    ui.wait_for(WITHDREW).await;
    ui.wait_for("touch w2").await;
    ui.wait_for("[y/a/v/N] >").await;
    ui.send(b"y\n").await;
    let w2 = fake.answered("w2").await;
    finishes(&mut ui).await;
    let shown = crate::tui::plain(&ui.screen);
    // The notice came first, and w2 was drawn once, after it.
    let notice = shown.find(WITHDREW).expect("the notice");
    assert_eq!(shown.matches("touch w2").count(), 1, "{shown}");
    assert!(shown.find("touch w2").unwrap() > notice, "{shown}");
    assert!(
        fake.answers_to("w1").is_empty(),
        "{:?}",
        fake.answers_to("w1")
    );
    assert_eq!(w2.len(), 1, "{w2:?}");
    assert_eq!(behavior(&w2[0]), "allow", "{}", w2[0]);
    assert_eq!(not_sent(&ui).as_deref(), Some("\"zq\""), "{}", ui.screen);
}

// A question Claude Code withdraws while it shows closes the same way,
// and what was typed for it is held: it doesn't answer the prompt after it.
#[tokio::test(flavor = "multi_thread")]
async fn a_question_claude_code_withdraws_closes_on_the_terminal() {
    let e = Env::new();
    let Some(fake) = Fake::new(
        &e,
        json!([
            {"question": "q1"}, {"wait": "go"}, {"cancel": "q1"},
            {"ask": "w2"}, {"answered": "w2"}
        ]),
    ) else {
        return;
    };
    let Some(mut ui) = start(&e, &fake) else {
        return;
    };
    ui.wait_for("Review the lexer too?").await;
    ui.wait_for("q to dismiss all").await;
    ui.send(b"zq").await;
    ui.wait_for("> zq").await;
    fake.go("go");
    ui.wait_for(WITHDREW).await;
    ui.wait_for("touch w2").await;
    ui.send(b"y\n").await;
    let w2 = fake.answered("w2").await;
    finishes(&mut ui).await;
    assert!(
        fake.answers_to("q1").is_empty(),
        "{:?}",
        fake.answers_to("q1")
    );
    assert_eq!(w2.len(), 1, "{w2:?}");
    assert_eq!(behavior(&w2[0]), "allow", "{}", w2[0]);
    assert_eq!(not_sent(&ui).as_deref(), Some("\"zq\""), "{}", ui.screen);
}

// An answer and a withdrawal of the same prompt, in both orders (the
// test orders them; no timing decides). Answered first: Claude Code gets
// that answer once, and the later withdrawal changes nothing. Withdrawn
// first: the notice shows, the `y` typed after it answers nothing (held
// until the next prompt shows, then quoted at the end), and nothing is
// ever sent for the withdrawn prompt. Either way the next prompt gets
// only its own answer.
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_and_a_withdrawal_answer_at_most_once_in_either_order() {
    for answer_first in [true, false] {
        let e = Env::new();
        let Some(fake) = Fake::new(
            &e,
            json!([
                {"ask": "r1"}, {"wait": "go"}, {"cancel": "r1"},
                {"wait": "go2"}, {"ask": "r2"}, {"answered": "r2"}
            ]),
        ) else {
            return;
        };
        let Some(mut ui) = start(&e, &fake) else {
            return;
        };
        ui.wait_for("touch r1").await;
        ui.wait_for("[y/a/v/N] >").await;
        if answer_first {
            ui.send(b"y\n").await;
            let r1 = fake.answered("r1").await;
            assert_eq!(r1.len(), 1, "{r1:?}");
            fake.go("go");
        } else {
            fake.go("go");
            notice_drawn(&mut ui).await;
            ui.send(b"y\n").await;
            // In the terminal's input before the next prompt shows: its
            // echo, wherever it lands after the notice (#242).
            ui.wait_until("the y was echoed after the notice", |s| {
                s.rfind(WITHDREW)
                    .is_some_and(|i| s[i + WITHDREW.len()..].contains('y'))
            })
            .await;
        }
        fake.go("go2");
        ui.wait_for("touch r2").await;
        ui.wait_for("[y/a/v/N] >").await;
        ui.send(b"n\n").await;
        let r2 = fake.answered("r2").await;
        finishes(&mut ui).await;
        let r1 = fake.answers_to("r1");
        let shown = crate::tui::plain(&ui.screen);
        if answer_first {
            assert_eq!(r1.len(), 1, "{r1:?}");
            assert_eq!(behavior(&r1[0]), "allow", "{}", r1[0]);
            assert!(!shown.contains(WITHDREW), "{shown}");
            assert_eq!(not_sent(&ui), None, "{shown}");
        } else {
            assert!(r1.is_empty(), "answered after the notice: {r1:?}");
            assert_eq!(not_sent(&ui).as_deref(), Some("\"y\""), "{shown}");
        }
        assert_eq!(r2.len(), 1, "{answer_first}: {r2:?}");
        assert_eq!(behavior(&r2[0]), "deny", "{answer_first}: {}", r2[0]);
    }
}

// Keys typed while the model works, before a prompt shows, never answer
// it: they're held, the prompt takes only what's typed after it shows, and
// the end of the turn quotes what wasn't sent.
#[tokio::test(flavor = "multi_thread")]
async fn keys_typed_before_a_prompt_shows_are_held_not_sent() {
    let e = Env::new();
    let Some(fake) = Fake::new(
        &e,
        json!([{"wait": "typed"}, {"ask": "h1"}, {"answered": "h1"}]),
    ) else {
        return;
    };
    let Some(mut ui) = start(&e, &fake) else {
        return;
    };
    // The start line drawn to its end, so nothing more is written while
    // the model works (#242).
    ui.wait_until("the start line was drawn", |s| {
        s.find("claude-agent/haiku")
            .is_some_and(|i| s[i..].contains("\x1b[0m"))
    })
    .await;
    // A whole line and the start of another.
    ui.send(b"y\nalso fix").await;
    // In the terminal's input: echoed, wherever the echo lands.
    ui.wait_until("the keys were echoed", |s| s.contains("also fix"))
        .await;
    fake.go("typed");
    ui.wait_for("touch h1").await;
    ui.wait_for("[y/a/v/N] >").await;
    ui.send(b"n\n").await;
    let h1 = fake.answered("h1").await;
    finishes(&mut ui).await;
    assert_eq!(h1.len(), 1, "{h1:?}");
    assert_eq!(behavior(&h1[0]), "deny", "{}", h1[0]);
    // Plain denial: the held text wasn't taken as feedback either.
    assert!(!h1[0].to_string().contains("also fix"), "{}", h1[0]);
    assert_eq!(
        not_sent(&ui).as_deref(),
        Some("\"y ⏎ also fix\""),
        "{}",
        ui.screen
    );
}

// A prompt nobody withdraws is answered as before: `v` shows it in full,
// then `y` allows it, and no notice shows.
#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_nobody_withdraws_is_answered_as_before() {
    let e = Env::new();
    let Some(fake) = Fake::new(&e, json!([{"ask": "n1"}, {"answered": "n1"}])) else {
        return;
    };
    let Some(mut ui) = start(&e, &fake) else {
        return;
    };
    ui.wait_for("touch n1").await;
    ui.wait_for("[y/a/v/N] >").await;
    ui.send(b"v\n").await;
    ui.wait_for("[y/a/v/N] >").await;
    ui.send(b"y\n").await;
    let n1 = fake.answered("n1").await;
    finishes(&mut ui).await;
    assert_eq!(n1.len(), 1, "{n1:?}");
    assert_eq!(behavior(&n1[0]), "allow", "{}", n1[0]);
    assert!(
        !ui.screen.contains("withdrew"),
        "{}",
        crate::tui::plain(&ui.screen)
    );
    assert_eq!(not_sent(&ui), None, "{}", ui.screen);
}

// With no terminal, Claude Code's request is refused at once (D100) and
// says why; a withdrawal after that changes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn with_no_terminal_a_request_is_refused_at_once() {
    let e = Env::new();
    let Some(fake) = Fake::new(
        &e,
        json!([{"ask": "t1"}, {"answered": "t1"}, {"cancel": "t1"}]),
    ) else {
        return;
    };
    let mut c = e.command(&[
        "run",
        "--format",
        "json",
        "--title",
        "Marker",
        "Remember the marker.",
    ]);
    c.envs(fake.vars());
    let out = harness::finish(c.spawn().unwrap()).await;
    out.ok();
    assert_eq!(out.text(), REPLY, "{}", out.both());
    let t1 = fake.answers_to("t1");
    assert_eq!(t1.len(), 1, "{t1:?}");
    assert_eq!(behavior(&t1[0]), "deny", "{}", t1[0]);
    assert!(t1[0].to_string().contains("no terminal"), "{}", t1[0]);
}

/// The interactive UI with the fake, its first prompt given. No title
/// request: the fake plays its plan in the first turn it's sent.
fn start_ui(e: &Env, fake: &Fake) -> Option<Ui> {
    start_ui_with(e, fake, "")
}

fn start_ui_with(e: &Env, fake: &Fake, args: &str) -> Option<Ui> {
    std::fs::write(
        e.config_dir.join("telchar.json"),
        json!({"model": "claude-agent/haiku", "permissions": [], "title": false}).to_string(),
    )
    .unwrap();
    Ui::start_with(
        e,
        &format!("{args} --prompt 'Remember the marker.'"),
        &fake.vars(),
    )
}

/// The user messages Telchar sent the fake.
pub(crate) fn user_messages(fake: &Fake) -> Vec<Value> {
    std::fs::read_to_string(fake.dir.join("received.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|m| m["type"] == "user")
        .collect()
}

// D112: in the interactive UI, Claude Code's prompt is asked inline; a
// comment on Yes is sent after the approval as a user message Claude reads
// beside the call, and the answer leaves its record in the transcript.
#[tokio::test(flavor = "multi_thread")]
async fn a_comment_on_yes_reaches_claude_code_after_the_approval() {
    let e = Env::new();
    let Some(fake) = Fake::new(&e, json!([{"ask": "c1"}, {"answered": "c1"}])) else {
        return;
    };
    let Some(mut ui) = start_ui(&e, &fake) else {
        return;
    };
    ui.wait_for("Do you want to proceed?").await;
    ui.wait_for("touch c1").await;
    // Claude Code suggested nothing: Yes and No only.
    assert!(
        !crate::tui::plain(&ui.screen).contains("don't ask again"),
        "{}",
        crate::tui::plain(&ui.screen)
    );
    ui.send(b"\t").await;
    ui.wait_for("Enter to send").await;
    ui.send(b"use -v").await;
    ui.wait_for("> use -v").await;
    ui.send(b"\r").await;
    let c1 = fake.answered("c1").await;
    assert_eq!(c1.len(), 1, "{c1:?}");
    assert_eq!(behavior(&c1[0]), "allow", "{}", c1[0]);
    ui.wait_for("Allowed once").await;
    ui.wait_for(REPLY).await;
    // Sent after the answer: the prompt's own turn, then the comment.
    let mut said = Vec::new();
    for _ in 0..200 {
        said = user_messages(&fake);
        if said.len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let text = said.last().map(|m| m.to_string()).unwrap_or_default();
    assert!(
        text.contains("The user approved the Bash call and said: use -v"),
        "{said:?}"
    );
    ui.quit().await;
}

// #238 in the interactive UI: a prompt Claude Code withdraws closes with
// the notice and is never answered; Enter afterwards answers nothing.
// The reply streams only once the notice shows: the asker says the prompt
// was withdrawn from its own thread, so a reply streamed at once could
// have the notice land between its deltas, splitting it on screen.
#[tokio::test(flavor = "multi_thread")]
async fn a_withdrawn_inline_ask_closes_unanswered() {
    let e = Env::new();
    let Some(fake) = Fake::new(
        &e,
        json!([{"ask": "w1"}, {"wait": "go"}, {"cancel": "w1"}, {"wait": "shown"}]),
    ) else {
        return;
    };
    let Some(mut ui) = start_ui(&e, &fake) else {
        return;
    };
    ui.wait_for("Do you want to proceed?").await;
    fake.go("go");
    ui.wait_for("withdrew the prompt").await;
    ui.wait_gone("Do you want to proceed?").await;
    fake.go("shown");
    ui.wait_for(REPLY).await;
    assert!(fake.answers_to("w1").is_empty());
    ui.quit().await;
}

// D112: Claude Code's plan approval is asked inline with the plan as
// markdown and its plan options; Yes allows ExitPlanMode and the session
// goes on in Build once the turn ends.
#[tokio::test(flavor = "multi_thread")]
async fn a_plan_is_approved_inline_and_goes_on_in_build() {
    let e = Env::new();
    let Some(fake) = Fake::new(&e, json!([{"plan": "p1"}, {"answered": "p1"}])) else {
        return;
    };
    let Some(mut ui) = start_ui_with(&e, &fake, "--agent plan") else {
        return;
    };
    ui.wait_for("Ready to code? Here is Claude's plan:").await;
    ui.wait_for("Fix the parser").await;
    // Claude Code's own tools: auto mode is there, first (D113).
    ui.wait_for("4. No, keep planning").await;
    let s = crate::tui::plain(&ui.screen);
    assert!(s.contains("1. Yes, and use auto mode"), "{s}");
    assert!(s.contains("2. Yes, and accept edits"), "{s}");
    assert!(s.contains("❯ 3. Yes, and manually approve edits"), "{s}");
    assert!(!s.contains("{\"plan\"") && !s.contains("**Read**"), "{s}");
    assert!(!s.contains("don't ask again"), "{s}");
    assert!(!s.contains("Build"), "still planning: {s}");
    // Claude Code's reason, on its own line.
    assert!(s.contains("Claude is ready to code"), "{s}");
    ui.send(b"3").await;
    let p1 = fake.answered("p1").await;
    assert_eq!(p1.len(), 1, "{p1:?}");
    assert_eq!(behavior(&p1[0]), "allow", "{}", p1[0]);
    ui.wait_for("Plan approved").await;
    ui.wait_for(REPLY).await;
    ui.wait_for("Build").await;
    ui.quit().await;
}

// D113: where auto mode isn't available (a read-only run) the plan
// approval doesn't offer it: accept edits, manual, No.
#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_plan_approval_offers_no_auto_mode() {
    let e = Env::new();
    let Some(fake) = Fake::new(&e, json!([{"plan": "p3"}, {"answered": "p3"}])) else {
        return;
    };
    let Some(mut ui) = start_ui_with(&e, &fake, "--read-only") else {
        return;
    };
    ui.wait_for("3. No, keep planning").await;
    let s = crate::tui::plain(&ui.screen);
    assert!(s.contains("1. Yes, and accept edits"), "{s}");
    assert!(s.contains("2. Yes, and manually approve edits"), "{s}");
    assert!(!s.contains("auto mode"), "{s}");
    ui.send(b"3").await;
    let p3 = fake.answered("p3").await;
    assert_eq!(behavior(&p3[0]), "deny", "{}", p3[0]);
    ui.quit().await;
}

// D112: No keeps Claude planning, with a comment that says what to change.
#[tokio::test(flavor = "multi_thread")]
async fn no_keeps_planning_with_what_to_change() {
    let e = Env::new();
    let Some(fake) = Fake::new(&e, json!([{"plan": "p2"}, {"answered": "p2"}])) else {
        return;
    };
    let Some(mut ui) = start_ui(&e, &fake) else {
        return;
    };
    ui.wait_for("4. No, keep planning").await;
    // The header shows the mode Claude Code was started in (default),
    // never one carried over from elsewhere (D113).
    assert!(
        !crate::tui::plain(&ui.screen).contains("don't ask on"),
        "{}",
        crate::tui::plain(&ui.screen)
    );
    ui.send(b"\x1b[B").await;
    ui.send(b"\t").await;
    ui.wait_for("Enter to send").await;
    ui.send(b"test first").await;
    ui.wait_for("> test first").await;
    ui.send(b"\r").await;
    let p2 = fake.answered("p2").await;
    assert_eq!(p2.len(), 1, "{p2:?}");
    assert_eq!(behavior(&p2[0]), "deny", "{}", p2[0]);
    assert!(p2[0].to_string().contains("test first"), "{}", p2[0]);
    ui.wait_for("Kept planning").await;
    ui.quit().await;
}

// D112: Claude Code's AskUserQuestion is asked inline, with the decided
// layout, and a number answers it.
#[tokio::test(flavor = "multi_thread")]
async fn claude_codes_question_is_asked_inline() {
    let e = Env::new();
    let Some(fake) = Fake::new(&e, json!([{"question": "q9"}, {"answered": "q9"}])) else {
        return;
    };
    let Some(mut ui) = start_ui(&e, &fake) else {
        return;
    };
    ui.wait_for("Review the lexer too?").await;
    ui.wait_for("Esc to cancel").await;
    // The question is drawn over several frames: read it once the
    // screen has settled, not at the first frame with its keys line.
    ui.wait_still(crate::tui::SETTLE).await;
    let s = crate::tui::plain(&ui.screen);
    assert!(
        s.contains("❯ 1. Yes") && s.contains("3. Type something"),
        "{s}"
    );
    assert!(s.contains("Parser only"), "{s}");
    // Drawn above the input box, not in a dialog over it: the keys come
    // before the box's last row.
    let keys = s.rfind("Esc to cancel").unwrap();
    assert!(s[keys..].contains('└'), "{s}");
    ui.send(b"2").await;
    let q9 = fake.answered("q9").await;
    assert_eq!(q9.len(), 1, "{q9:?}");
    assert!(
        q9[0].to_string().contains("Parser only") || q9[0].to_string().contains("\"No\""),
        "{}",
        q9[0]
    );
    ui.wait_for(REPLY).await;
    ui.quit().await;
}

// #257: every Claude Code process Telchar started has its stop in
// `processes.log` once Telchar quits, with why: none is left to die
// unlogged with the program, not even a spare kept ready.
#[tokio::test(flavor = "multi_thread")]
async fn quitting_logs_every_claude_code_process_stopped() {
    let e = Env::new();
    let Some(fake) = Fake::new(&e, json!([])) else {
        return;
    };
    std::fs::write(
        e.config_dir.join("telchar.json"),
        json!({"model": "claude-agent/haiku", "permissions": [],
            "claude_agent": {"prewarm": true, "spare": 1}})
        .to_string(),
    )
    .unwrap();
    let mut c = e.command(&["run", "--format", "json", "Remember the marker."]);
    c.envs(fake.vars());
    let out = harness::finish(c.spawn().unwrap()).await;
    out.ok();
    assert_eq!(out.text(), REPLY, "{}", out.both());
    let log = std::fs::read_to_string(
        e.data
            .join("telchar")
            .join("claude-agent")
            .join("processes.log"),
    )
    .unwrap_or_default();
    let pid = |l: &str| {
        l.split_whitespace()
            .find_map(|w| w.strip_prefix("pid="))
            .unwrap_or_default()
            .to_string()
    };
    let started: Vec<String> = log
        .lines()
        .filter(|l| l.contains(" started: "))
        .map(pid)
        .collect();
    assert!(started.len() >= 2, "the session's and a spare: {log}");
    assert!(
        log.contains("stopped: Telchar closed its Claude Code processes"),
        "{log}"
    );
    for p in started {
        assert!(
            log.lines().any(|l| pid(l) == p && l.contains(" stopped: ")),
            "pid {p} has no stop: {log}"
        );
    }
}
