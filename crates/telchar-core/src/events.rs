//! A session's events as JSON: what `telchar serve` streams for a turn,
//! and what the remote adapters send a phone (wrapped in their envelope,
//! see [`crate::remote::tap`]). One [`JsonEvents`] sink makes both, so the
//! two can't drift apart.
//!
//! Each event is an object with a `type`. A subagent's tool calls name it
//! in `session` (serve's field; the remote envelope moves it to `child`).

use crate::session::{ChildSession, Sink};
use crate::tool::todo::Todo;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use telchar_ai::{FinishReason, Usage};

/// The subagents a turn runs, as its events name them.
#[derive(Debug, Default)]
pub struct Children {
    /// Running subagent sessions, outermost first.
    stack: Vec<String>,
    /// The latest `subagent` call and the agent it named, for the next
    /// `child_start`.
    call: Option<(String, Option<String>)>,
}

impl Children {
    /// The running subagent whose events these are, if any.
    pub fn current(&self) -> Option<String> {
        self.stack.last().cloned()
    }
}

/// [`Children`] shared between a sink and the prompts asked meanwhile (a
/// subagent's permission request names it too).
pub type SharedChildren = Arc<Mutex<Children>>;

/// A [`Sink`] that turns each event into JSON and gives it to `out`.
pub struct JsonEvents<F: FnMut(Value) + Send> {
    children: SharedChildren,
    out: F,
    /// The request's wait was said (D130): once per request.
    waited: bool,
}

impl<F: FnMut(Value) + Send> JsonEvents<F> {
    pub fn new(children: SharedChildren, out: F) -> Self {
        JsonEvents {
            children,
            out,
            waited: false,
        }
    }

    fn child(&self) -> Option<String> {
        self.children.lock().unwrap().current()
    }

    fn send(&mut self, v: Value) {
        (self.out)(v);
    }

    /// Send a tool event, naming the subagent whose call it is.
    fn send_tool(&mut self, mut v: Value) {
        if let Some(child) = self.child() {
            v["session"] = json!(child);
        }
        self.send(v);
    }
}

/// A generated file's metadata (its bytes are in the session's messages).
pub fn media_event(m: &telchar_ai::Media) -> Value {
    let mut ev = json!({"type": "media", "mime": m.mime, "name": m.filename});
    match &m.source {
        telchar_ai::Source::Base64(b) => {
            let pad = b.bytes().rev().take_while(|c| *c == b'=').count();
            ev["size"] = json!((b.len() / 4 * 3).saturating_sub(pad));
        }
        telchar_ai::Source::Url(u) => ev["url"] = json!(u),
    }
    ev
}

impl<F: FnMut(Value) + Send> Sink for JsonEvents<F> {
    fn text(&mut self, delta: &str) {
        self.send(json!({"type": "text", "delta": delta}));
    }
    fn reasoning(&mut self, delta: &str) {
        self.send(json!({"type": "reasoning", "delta": delta}));
    }
    fn media(&mut self, media: &telchar_ai::Media) {
        self.send(media_event(media));
    }
    fn tool_start(&mut self, id: &str, name: &str, input: &Value) {
        if name.rsplit(" › ").next() == Some("subagent") {
            let agent = input["agent"].as_str().map(str::to_string);
            self.children.lock().unwrap().call = Some((id.to_string(), agent));
        }
        self.send_tool(json!({"type": "tool_start", "id": id, "name": name, "input": input}));
    }
    fn tool_end(&mut self, id: &str, name: &str, output: &str, is_error: bool) {
        self.send_tool(
            json!({"type": "tool_end", "id": id, "name": name, "output": output, "error": is_error}),
        );
    }
    fn child_start(&mut self, child: &ChildSession) {
        let (call, agent) = {
            let mut c = self.children.lock().unwrap();
            c.stack.push(child.id.clone());
            c.call.take().unzip()
        };
        self.send(json!({
            "type": "child_start",
            "session": child.id,
            "parent": child.parent_id,
            "depth": child.depth,
            "title": child.title,
            "agent": agent.flatten(),
            "tool": call,
        }));
    }
    fn child_end(&mut self, id: &str, status: &str, error: Option<&str>) {
        {
            let mut c = self.children.lock().unwrap();
            if let Some(at) = c.stack.iter().rposition(|s| s == id) {
                c.stack.truncate(at);
            }
        }
        self.send(json!({"type": "child_end", "session": id, "status": status, "error": error}));
    }
    fn child_text(&mut self, delta: &str) {
        let child = self.child();
        self.send(json!({"type": "child_text", "session": child, "delta": delta}));
    }
    fn child_reasoning(&mut self, delta: &str) {
        let child = self.child();
        self.send(json!({"type": "child_reasoning", "session": child, "delta": delta}));
    }
    fn step_end(&mut self, reason: &FinishReason, usage: &Usage) {
        self.waited = false;
        self.send(json!({"type": "step_end", "reason": reason.normalized, "finish": reason, "usage": usage}));
    }
    fn retry(&mut self, attempt: u32, error: &str, wait: Duration) {
        self.waited = false;
        self.send(json!({"type": "retry", "attempt": attempt, "error": error, "wait_ms": wait.as_millis() as u64}));
    }
    fn compacted(&mut self, before: u64, after: u64) {
        self.send(json!({"type": "compacted", "before": before, "after": after}));
    }
    fn todos(&mut self, todos: &[Todo]) {
        self.send(json!({"type": "todos", "todos": todos}));
    }
    fn artifact(&mut self, change: &crate::artifact::Change) {
        let mut ev = change.event();
        ev["type"] = json!("artifact");
        self.send(ev);
    }
    fn notice(&mut self, message: &str) {
        self.send(json!({"type": "notice", "message": message}));
    }
    /// No passing status in these events: one `notice` per request that
    /// waits (D130).
    fn waiting(&mut self, note: Option<&str>) {
        if let Some(n) = note.filter(|_| !self.waited) {
            self.waited = true;
            self.notice(n);
        }
    }
    /// Auto mode's notice (D113): a block is `kind` `auto_blocked`, with
    /// the tool, the rule (`null` when the check had no verdict) and the
    /// reason, the same text in `message`.
    fn auto_notice(&mut self, n: &crate::auto_mode::Notice) {
        let mut ev = json!({"type": "notice", "message": n.text});
        if let Some(b) = &n.blocked {
            ev["kind"] = json!("auto_blocked");
            ev["tool"] = json!(b.tool);
            ev["rule"] = json!(b.rule);
            ev["reason"] = json!(b.reason);
        }
        self.send(ev);
    }
    /// A recorded report (D109): its heading as a notice, with the text the
    /// history keeps under it in `report`, so a rebuilt turn has it.
    fn report(&mut self, heading: &str, text: &str) {
        self.send(json!({"type": "notice", "message": heading, "report": text}));
    }
    fn tool_progress(&mut self, id: &str, metadata: &Value) {
        self.send_tool(json!({"type": "tool_progress", "id": id, "metadata": metadata}));
    }
    fn tool_output(&mut self, id: &str, delta: &str) {
        self.send_tool(json!({"type": "tool_output", "id": id, "delta": delta}));
    }
}

/// Two sinks as one: every event goes to `first`, then to `second`. The
/// remote adapters tee an owner's own sink with a [`JsonEvents`] this way.
/// Either may be a sink or a `&mut` one.
pub struct Tee<A: Sink, B: Sink> {
    pub first: A,
    pub second: B,
}

/// A borrowed sink is a sink.
pub struct Borrowed<'a>(pub &'a mut dyn Sink);

impl<A: Sink, B: Sink> Sink for Tee<A, B> {
    fn text(&mut self, d: &str) {
        self.first.text(d);
        self.second.text(d);
    }
    fn reasoning(&mut self, d: &str) {
        self.first.reasoning(d);
        self.second.reasoning(d);
    }
    fn media(&mut self, m: &telchar_ai::Media) {
        self.first.media(m);
        self.second.media(m);
    }
    fn tool_input(&mut self, id: &str, name: &str) {
        self.first.tool_input(id, name);
        self.second.tool_input(id, name);
    }
    fn tool_input_end(&mut self, id: &str, call: Option<&str>) {
        self.first.tool_input_end(id, call);
        self.second.tool_input_end(id, call);
    }
    fn tool_start(&mut self, id: &str, name: &str, input: &Value) {
        self.first.tool_start(id, name, input);
        self.second.tool_start(id, name, input);
    }
    fn tool_end(&mut self, id: &str, name: &str, output: &str, is_error: bool) {
        self.first.tool_end(id, name, output, is_error);
        self.second.tool_end(id, name, output, is_error);
    }
    fn tool_change(&mut self, id: &str, path: &std::path::Path, before: Option<&str>) {
        self.first.tool_change(id, path, before);
        self.second.tool_change(id, path, before);
    }
    fn tool_media(&mut self, id: &str, media: &[telchar_ai::Media]) {
        self.first.tool_media(id, media);
        self.second.tool_media(id, media);
    }
    fn tool_progress(&mut self, id: &str, metadata: &Value) {
        self.first.tool_progress(id, metadata);
        self.second.tool_progress(id, metadata);
    }
    fn tool_output(&mut self, id: &str, delta: &str) {
        self.first.tool_output(id, delta);
        self.second.tool_output(id, delta);
    }
    fn served(&mut self, served: &telchar_ai::Served) {
        self.first.served(served);
        self.second.served(served);
    }
    fn step_billed(&mut self, billed: Option<f64>) {
        self.first.step_billed(billed);
        self.second.step_billed(billed);
    }
    fn step_end(&mut self, reason: &FinishReason, usage: &Usage) {
        self.first.step_end(reason, usage);
        self.second.step_end(reason, usage);
    }
    fn retry(&mut self, attempt: u32, error: &str, wait: Duration) {
        self.first.retry(attempt, error, wait);
        self.second.retry(attempt, error, wait);
    }
    fn compaction_start(&mut self) {
        self.first.compaction_start();
        self.second.compaction_start();
    }
    fn compaction_delta(&mut self, d: &str) {
        self.first.compaction_delta(d);
        self.second.compaction_delta(d);
    }
    fn compaction_end(&mut self, outcome: Result<&str, &str>) {
        self.first.compaction_end(outcome);
        self.second.compaction_end(outcome);
    }
    fn compacted(&mut self, before: u64, after: u64) {
        self.first.compacted(before, after);
        self.second.compacted(before, after);
    }
    fn todos(&mut self, todos: &[Todo]) {
        self.first.todos(todos);
        self.second.todos(todos);
    }
    fn artifact(&mut self, change: &crate::artifact::Change) {
        self.first.artifact(change);
        self.second.artifact(change);
    }
    fn notice(&mut self, m: &str) {
        self.first.notice(m);
        self.second.notice(m);
    }
    fn status(&mut self, s: Option<&str>) {
        self.first.status(s);
        self.second.status(s);
    }
    fn waiting(&mut self, note: Option<&str>) {
        self.first.waiting(note);
        self.second.waiting(note);
    }
    fn context(&mut self, tokens: u64) {
        self.first.context(tokens);
        self.second.context(tokens);
    }
    fn auto_notice(&mut self, n: &crate::auto_mode::Notice) {
        self.first.auto_notice(n);
        self.second.auto_notice(n);
    }
    fn auto_allowed(&mut self, line: &str) {
        self.first.auto_allowed(line);
        self.second.auto_allowed(line);
    }
    fn report(&mut self, heading: &str, text: &str) {
        self.first.report(heading, text);
        self.second.report(heading, text);
    }
    fn instructions(&mut self, paths: &[std::path::PathBuf]) {
        self.first.instructions(paths);
        self.second.instructions(paths);
    }
    fn child_start(&mut self, child: &ChildSession) {
        self.first.child_start(child);
        self.second.child_start(child);
    }
    fn child_end(&mut self, id: &str, status: &str, error: Option<&str>) {
        self.first.child_end(id, status, error);
        self.second.child_end(id, status, error);
    }
    fn child_text(&mut self, d: &str) {
        self.first.child_text(d);
        self.second.child_text(d);
    }
    fn child_reasoning(&mut self, d: &str) {
        self.first.child_reasoning(d);
        self.second.child_reasoning(d);
    }
}

impl Sink for Borrowed<'_> {
    fn text(&mut self, d: &str) {
        self.0.text(d);
    }
    fn reasoning(&mut self, d: &str) {
        self.0.reasoning(d);
    }
    fn media(&mut self, m: &telchar_ai::Media) {
        self.0.media(m);
    }
    fn tool_input(&mut self, id: &str, name: &str) {
        self.0.tool_input(id, name);
    }
    fn tool_input_end(&mut self, id: &str, call: Option<&str>) {
        self.0.tool_input_end(id, call);
    }
    fn tool_start(&mut self, id: &str, name: &str, input: &Value) {
        self.0.tool_start(id, name, input);
    }
    fn tool_end(&mut self, id: &str, name: &str, output: &str, is_error: bool) {
        self.0.tool_end(id, name, output, is_error);
    }
    fn tool_change(&mut self, id: &str, path: &std::path::Path, before: Option<&str>) {
        self.0.tool_change(id, path, before);
    }
    fn tool_media(&mut self, id: &str, media: &[telchar_ai::Media]) {
        self.0.tool_media(id, media);
    }
    fn tool_progress(&mut self, id: &str, metadata: &Value) {
        self.0.tool_progress(id, metadata);
    }
    fn tool_output(&mut self, id: &str, delta: &str) {
        self.0.tool_output(id, delta);
    }
    fn served(&mut self, served: &telchar_ai::Served) {
        self.0.served(served);
    }
    fn step_billed(&mut self, billed: Option<f64>) {
        self.0.step_billed(billed);
    }
    fn step_end(&mut self, reason: &FinishReason, usage: &Usage) {
        self.0.step_end(reason, usage);
    }
    fn retry(&mut self, attempt: u32, error: &str, wait: Duration) {
        self.0.retry(attempt, error, wait);
    }
    fn compaction_start(&mut self) {
        self.0.compaction_start();
    }
    fn compaction_delta(&mut self, d: &str) {
        self.0.compaction_delta(d);
    }
    fn compaction_end(&mut self, outcome: Result<&str, &str>) {
        self.0.compaction_end(outcome);
    }
    fn compacted(&mut self, before: u64, after: u64) {
        self.0.compacted(before, after);
    }
    fn todos(&mut self, todos: &[Todo]) {
        self.0.todos(todos);
    }
    fn artifact(&mut self, change: &crate::artifact::Change) {
        self.0.artifact(change);
    }
    fn notice(&mut self, m: &str) {
        self.0.notice(m);
    }
    fn status(&mut self, s: Option<&str>) {
        self.0.status(s);
    }
    fn waiting(&mut self, note: Option<&str>) {
        self.0.waiting(note);
    }
    fn context(&mut self, tokens: u64) {
        self.0.context(tokens);
    }
    fn auto_notice(&mut self, n: &crate::auto_mode::Notice) {
        self.0.auto_notice(n);
    }
    fn auto_allowed(&mut self, line: &str) {
        self.0.auto_allowed(line);
    }
    fn report(&mut self, heading: &str, text: &str) {
        self.0.report(heading, text);
    }
    fn instructions(&mut self, paths: &[std::path::PathBuf]) {
        self.0.instructions(paths);
    }
    fn child_start(&mut self, child: &ChildSession) {
        self.0.child_start(child);
    }
    fn child_end(&mut self, id: &str, status: &str, error: Option<&str>) {
        self.0.child_end(id, status, error);
    }
    fn child_text(&mut self, d: &str) {
        self.0.child_text(d);
    }
    fn child_reasoning(&mut self, d: &str) {
        self.0.child_reasoning(d);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_subagents_tool_calls_name_it_until_it_ends() {
        let out = Arc::new(Mutex::new(Vec::new()));
        let o = out.clone();
        let mut s = JsonEvents::new(SharedChildren::default(), move |v| {
            o.lock().unwrap().push(v)
        });
        s.tool_start("c1", "subagent", &json!({"agent": "explore"}));
        s.child_start(&ChildSession {
            id: "ses_child".into(),
            parent_id: "ses_top".into(),
            depth: 1,
            title: "look".into(),
        });
        s.tool_start("c2", "explore › read", &json!({}));
        s.child_end("ses_child", "completed", None);
        s.tool_end("c1", "subagent", "ok", false);
        let v = out.lock().unwrap();
        assert_eq!(v[1]["agent"], "explore");
        assert_eq!(v[1]["tool"], "c1");
        assert_eq!(v[2]["session"], "ses_child");
        assert!(v[4].get("session").is_none());
        assert_eq!(v[4]["error"], json!(false), "a JSON boolean");
    }

    /// D113: auto mode's block is a `notice` with `kind` `auto_blocked`,
    /// its tool, rule (null with no verdict) and reason beside the same
    /// text, through a tee and a borrowed sink alike; its other notices
    /// are plain, and a sink that doesn't tell blocks apart gets the text.
    #[test]
    fn auto_modes_blocks_are_auto_blocked_notices() {
        use crate::auto_mode::{Blocked, Notice};
        let out = Arc::new(Mutex::new(Vec::new()));
        let o = out.clone();
        let json = JsonEvents::new(SharedChildren::default(), move |v| {
            o.lock().unwrap().push(v)
        });
        struct Plain(Arc<Mutex<Vec<String>>>);
        impl Sink for Plain {
            fn text(&mut self, _: &str) {}
            fn notice(&mut self, m: &str) {
                self.0.lock().unwrap().push(m.into());
            }
        }
        let plain = Arc::new(Mutex::new(Vec::new()));
        let mut tee = Tee {
            first: json,
            second: Plain(plain.clone()),
        };
        let mut s = Borrowed(&mut tee);
        s.auto_notice(&Notice {
            text: "shell blocked by auto mode · Destructive git".into(),
            blocked: Some(Blocked {
                tool: "shell".into(),
                rule: Some("Destructive git".into()),
                reason: "force push".into(),
            }),
            why: None,
        });
        s.auto_notice(&Notice {
            text: "Not run · auto mode's check had no usable answer".into(),
            blocked: Some(Blocked {
                tool: "webfetch".into(),
                rule: None,
                reason: "auto mode's check had no usable answer".into(),
            }),
            why: Some("no answer within 30 seconds".into()),
        });
        s.auto_notice(&Notice {
            text: "Auto mode paused".into(),
            blocked: None,
            why: None,
        });
        let v = out.lock().unwrap();
        assert_eq!(
            v[0],
            json!({"type": "notice", "message": "shell blocked by auto mode · Destructive git",
                   "kind": "auto_blocked", "tool": "shell", "rule": "Destructive git",
                   "reason": "force push"})
        );
        assert_eq!(v[1]["rule"], Value::Null);
        assert_eq!(v[1]["kind"], "auto_blocked");
        assert_eq!(
            v[2],
            json!({"type": "notice", "message": "Auto mode paused"})
        );
        // A phone's events don't carry why a check had no answer; a
        // terminal's transcript shows it as a notice of its own (#457).
        assert_eq!(v.len(), 3);
        assert!(v[1].get("why").is_none());
        let plain = plain.lock().unwrap();
        assert_eq!(plain.len(), 4, "{plain:?}");
        assert_eq!(
            plain[2],
            "Why auto mode's check had no usable answer: no answer within 30 seconds"
        );
    }

    /// #471: a call the classifier allowed reaches a sink that logs it
    /// through a tee and a borrowed sink, and shows nothing on a phone or
    /// in a terminal (the default).
    #[test]
    fn a_call_auto_mode_allowed_shows_nowhere_but_a_log() {
        let out = Arc::new(Mutex::new(Vec::new()));
        let o = out.clone();
        let json = JsonEvents::new(SharedChildren::default(), move |v| {
            o.lock().unwrap().push(v)
        });
        struct Log(Arc<Mutex<Vec<String>>>);
        impl Sink for Log {
            fn text(&mut self, _: &str) {}
            fn notice(&mut self, m: &str) {
                self.0.lock().unwrap().push(format!("notice: {m}"));
            }
            fn auto_allowed(&mut self, line: &str) {
                self.0.lock().unwrap().push(line.into());
            }
        }
        struct Plain(Arc<Mutex<Vec<String>>>);
        impl Sink for Plain {
            fn text(&mut self, _: &str) {}
            fn notice(&mut self, m: &str) {
                self.0.lock().unwrap().push(m.into());
            }
        }
        let logged = Arc::new(Mutex::new(Vec::new()));
        let plain = Arc::new(Mutex::new(Vec::new()));
        let mut tee = Tee {
            first: json,
            second: Tee {
                first: Log(logged.clone()),
                second: Plain(plain.clone()),
            },
        };
        let mut s = Borrowed(&mut tee);
        s.auto_allowed("shell allowed by auto mode · fake/m · \"$ ls\"");
        assert!(out.lock().unwrap().is_empty());
        assert!(plain.lock().unwrap().is_empty());
        assert_eq!(
            *logged.lock().unwrap(),
            vec!["shell allowed by auto mode · fake/m · \"$ ls\"".to_string()]
        );
    }

    /// The bucket's events (D106): `{"type": "artifact", "action",
    /// "artifact"}`, through a tee and a borrowed sink alike.
    #[test]
    fn an_artifact_event_carries_its_action_and_record() {
        let out = Arc::new(Mutex::new(Vec::new()));
        let o = out.clone();
        let mut s = JsonEvents::new(SharedChildren::default(), move |v| {
            o.lock().unwrap().push(v)
        });
        let rec = crate::artifact::Record {
            id: "a_q3x9abcd".into(),
            source: "tool".into(),
            kind: "markdown".into(),
            mime: "text/markdown; charset=utf-8".into(),
            language: None,
            title: "Notes".into(),
            name: "notes.md".into(),
            size: 3,
            version: 1,
            versions: 1,
            path: None,
            created: 1,
            updated: 1,
            seq: Some(4),
            call: Some("c1".into()),
            session: "ses_a".into(),
            expires_at: Some(2),
            first: true,
            saved: vec![],
            gone: false,
        };
        let mut other = JsonEvents::new(SharedChildren::default(), |_| {});
        let mut t = Tee {
            first: Borrowed(&mut s),
            second: Borrowed(&mut other),
        };
        for c in [
            crate::artifact::Change::Created(rec.clone()),
            crate::artifact::Change::Updated(rec.clone()),
            crate::artifact::Change::Removed(rec.clone()),
        ] {
            t.artifact(&c);
        }
        let v = out.lock().unwrap();
        assert_eq!(v.len(), 3);
        for (ev, action) in v.iter().zip(["created", "updated", "removed"]) {
            assert_eq!(ev["type"], "artifact");
            assert_eq!(ev["action"], action);
            assert_eq!(ev["artifact"], rec.json());
        }
    }

    /// Every method reaches both sides of a tee (each is forwarded, so
    /// none falls back to the trait's default).
    #[test]
    fn a_tee_forwards_every_event_to_both() {
        struct Count(usize);
        impl Sink for Count {
            fn text(&mut self, _: &str) {
                self.0 += 1;
            }
            fn tool_output(&mut self, _: &str, _: &str) {
                self.0 += 1;
            }
            fn compaction_delta(&mut self, _: &str) {
                self.0 += 1;
            }
        }
        let (mut a, mut b) = (Count(0), Count(0));
        let mut t = Tee {
            first: Borrowed(&mut a),
            second: Borrowed(&mut b),
        };
        t.text("x");
        t.tool_output("c", "y");
        t.compaction_delta("z");
        assert_eq!((a.0, b.0), (3, 3));
    }
}
