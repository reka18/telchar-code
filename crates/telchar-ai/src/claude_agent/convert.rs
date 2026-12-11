//! Claude Code's stream as Telchar events (OpenCode's
//! `convert-claude-stream`, `usage` and `claude-agent-error`).

use super::tools;
use crate::{
    ContextCompaction, Error, Event, FinishReason, Hosted, HostedResult, Protocol, Reason,
    ReasoningMeta, ToolSpec, Usage,
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Default, Clone, Copy)]
struct Counts {
    input: u64,
    read: u64,
    write: u64,
    output: u64,
    reasoning: u64,
}

/// Usage for one Telchar step. Claude Code reports one model response's
/// usage several times while it streams, and again summed for the turn:
/// each response keeps its highest counts, output adds up across the
/// step's responses, and the input (the context size) is the last one's.
#[derive(Debug, Default)]
pub struct Tally {
    messages: Vec<(String, Counts)>,
}

fn n(v: &Value) -> u64 {
    v.as_u64().unwrap_or(0)
}

impl Tally {
    pub fn update(&mut self, id: &str, usage: &Value) {
        let i = match self.messages.iter().position(|(m, _)| m == id) {
            Some(i) => i,
            None => {
                self.messages.push((id.to_string(), Counts::default()));
                self.messages.len() - 1
            }
        };
        let c = &mut self.messages[i].1;
        c.input = c.input.max(n(&usage["input_tokens"]));
        c.read = c.read.max(n(&usage["cache_read_input_tokens"]));
        c.write = c.write.max(n(&usage["cache_creation_input_tokens"]));
        c.output = c.output.max(n(&usage["output_tokens"]));
        c.reasoning = c
            .reasoning
            .max(n(&usage["output_tokens_details"]["thinking_tokens"]));
    }

    /// The turn's total, used only when the turn made one model call.
    pub fn result(&mut self, usage: &Value) {
        if self.messages.len() <= 1 {
            let id = self
                .messages
                .last()
                .map_or("result".to_string(), |m| m.0.clone());
            self.update(&id, usage);
        }
    }

    pub fn snapshot(&self) -> Usage {
        let output: u64 = self.messages.iter().map(|m| m.1.output).sum();
        let reasoning: u64 = self.messages.iter().map(|m| m.1.reasoning).sum();
        let last = self.messages.last().map(|m| m.1).unwrap_or_default();
        Usage {
            input: last.input,
            output,
            cache_read: last.read,
            cache_write: last.write,
            cost: None,
            reasoning,
            total: None,
        }
    }
}

/// Turns Claude Code's terminal result into an error when the turn failed,
/// with what came before it (the assistant's error code, a rejected plan
/// window). A usage warning alone is no failure; Claude Code has already
/// retried.
#[derive(Debug, Default)]
pub struct Failures {
    code: Option<String>,
    rejected: Option<Value>,
    /// Telchar asked for `--max-turns` (D117): Claude Code stopping there
    /// is a stop, not a failure. Unasked, it fails as any error does.
    max_turns: bool,
}

impl Failures {
    pub fn check(&mut self, m: &Value) -> Option<String> {
        if m["type"] == "rate_limit_event" {
            let info = &m["rate_limit_info"];
            self.rejected = (info["status"] == "rejected").then(|| info.clone());
        }
        if m["type"] == "assistant" && m["parent_tool_use_id"].is_null() {
            if let Some(e) = m["error"].as_str() {
                self.code = Some(e.to_string());
            }
        }
        if m["type"] != "result" {
            return None;
        }
        // Stopped at the `--max-turns` Telchar asked for (D117): a stop at
        // the limit, which the finish says, not a failure.
        if self.max_turns && m["subtype"] == super::MAX_TURNS {
            return None;
        }
        let success = m["subtype"] == "success";
        let status = if success {
            m["api_error_status"].as_u64()
        } else {
            None
        };
        let http = status.is_some_and(|s| s >= 400);
        if success && m["is_error"] != true && !http {
            return None;
        }
        let result = if success {
            m["result"].as_str().unwrap_or_default().to_string()
        } else {
            m["errors"]
                .as_array()
                .map(|e| {
                    e.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default()
        }
        .replace("Please run /login", "Run `claude auth login` in a terminal");
        let failure = match status {
            Some(s) if s >= 500 => format!(
                "{} Claude Code exhausted its retries. Try again shortly.",
                if s == 529 {
                    "Anthropic is overloaded (529).".to_string()
                } else {
                    format!("Anthropic returned HTTP {s}.")
                }
            ),
            _ => super::login_hint(
                &result,
                super::saved_token().is_some(),
                super::keychain_locked,
            ),
        };
        let limited = self.code.as_deref() == Some("rate_limit")
            || (self.rejected.is_some() && status == Some(429));
        let window = self
            .rejected
            .as_ref()
            .and_then(|r| r["rateLimitType"].as_str())
            .map(|w| w.replace('_', " "));
        let limit = if limited && failure.is_empty() {
            format!(
                "Claude Code subscription limit reached{}.",
                window.map(|w| format!(" ({w})")).unwrap_or_default()
            )
        } else {
            failure
        };
        let reset = match self.rejected.as_ref().and_then(|r| r["resetsAt"].as_i64()) {
            Some(at) if limited => chrono::DateTime::from_timestamp(at, 0)
                .map(|t| {
                    format!(
                        " Resets at {}.",
                        t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
                    )
                })
                .unwrap_or_default(),
            _ => String::new(),
        };
        let billing = if self.code.as_deref() == Some("billing_error") {
            " Check your Claude plan and extra-usage settings."
        } else {
            ""
        };
        let text = format!("{limit}{reset}{billing}");
        Some(if !text.is_empty() {
            text
        } else if let Some(s) = status {
            format!("Claude Code could not finish its reply (HTTP {s})")
        } else {
            "Claude Code could not finish its reply".to_string()
        })
    }
}

/// The error a failed turn ends with. Claude Code already retried it, so
/// Telchar does not.
pub fn failure(message: impl Into<String>) -> Error {
    Error::Provider {
        message: message.into(),
        retryable: false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Block {
    Text,
    Reasoning,
}

/// Claude Code's messages for one step as Telchar events.
pub struct Converter {
    tools: Vec<ToolSpec>,
    usage: Tally,
    failures: Failures,
    streamed: HashSet<String>,
    blocks: HashMap<u64, Block>,
    message_id: String,
    called: bool,
    rate_limit: Option<Value>,
    /// Claude Code runs its own tools (D96): its calls and results become
    /// hosted parts.
    hosted: bool,
    /// Its calls still waiting for their results: name and input.
    open: HashMap<String, (String, Value)>,
    /// Claude Code is compacting its context (D119).
    compacting: bool,
    /// The step sends Claude Code's `/compact` (D119): a result with no
    /// compaction says why none ran.
    command: bool,
    /// The step told how a compaction ended (done or failed): a command's
    /// result then adds nothing.
    told: bool,
}

/// The tools whose results carry a diff worth keeping (`tool_use_result`).
const DIFFS: &[&str] = &["Edit", "MultiEdit", "Write", "NotebookEdit"];

/// A tool result's content as text: a string, or its text blocks.
fn result_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .map(|b| match b["type"].as_str() {
                Some("text") => b["text"].as_str().unwrap_or_default().to_string(),
                Some("image") => "[image]".to_string(),
                Some(other) => format!("[{other}]"),
                None => String::new(),
            })
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

impl Converter {
    /// Telchar asked for `--max-turns` (D117): Claude Code's
    /// `error_max_turns` finishes the step as a stop at the limit. Without
    /// it, that result is a failure like any other error.
    pub fn with_max_turns(mut self, on: bool) -> Converter {
        self.failures.max_turns = on;
        self
    }

    /// Claude Code's own tool calls as hosted parts (D96).
    pub fn with_hosted(mut self, on: bool) -> Converter {
        self.hosted = on;
        self
    }

    /// A step that sends Claude Code's own `/compact` (D119).
    pub fn with_command(mut self, on: bool) -> Converter {
        self.command = on;
        self
    }

    /// For a step that offered `tools`.
    pub fn new(tools: &[ToolSpec]) -> Converter {
        Converter {
            tools: tools.to_vec(),
            usage: Tally::default(),
            failures: Failures::default(),
            streamed: HashSet::new(),
            blocks: HashMap::new(),
            message_id: String::new(),
            called: false,
            rate_limit: None,
            hosted: false,
            open: HashMap::new(),
            compacting: false,
            command: false,
            told: false,
        }
    }

    /// The plan usage Claude Code reported during the step, which a finish
    /// carries (plugins read it there instead of polling for it).
    fn raw(&self) -> Option<Value> {
        self.rate_limit
            .as_ref()
            .map(|r| json!({super::ID: {"rateLimit": r}}))
    }

    fn finish(&self, reason: FinishReason) -> Event {
        Event::Finish {
            reason,
            usage: self.usage.snapshot(),
            raw_usage: self.raw(),
        }
    }

    pub fn push(&mut self, m: &Value) -> Vec<Result<Event, Error>> {
        let mut out: Vec<Result<Event, Error>> = Vec::new();
        if let Some(e) = self.failures.check(m) {
            return vec![Err(failure(e))];
        }
        let top = m["parent_tool_use_id"].is_null();
        match m["type"].as_str() {
            Some("system") if top => {
                if let Some(c) = self.compaction(m) {
                    out.push(Ok(Event::ContextCompaction(c)));
                }
            }
            Some("rate_limit_event") => self.rate_limit = Some(m["rate_limit_info"].clone()),
            Some("stream_event") if top => {
                let ev = &m["event"];
                let index = ev["index"].as_u64().unwrap_or(0);
                let id = format!("{}:{index}", self.message_id);
                match ev["type"].as_str() {
                    Some("message_start") => {
                        self.message_id = ev["message"]["id"].as_str().unwrap_or_default().into();
                        self.streamed.insert(self.message_id.clone());
                        let usage = ev["message"]["usage"].clone();
                        self.usage.update(&self.message_id.clone(), &usage);
                    }
                    Some("content_block_start") => {
                        let block = &ev["content_block"];
                        match block["type"].as_str() {
                            Some("text") => {
                                self.blocks.insert(index, Block::Text);
                                out.push(Ok(Event::TextStart(id)));
                                if let Some(t) = block["text"].as_str().filter(|t| !t.is_empty()) {
                                    out.push(Ok(Event::TextDelta(t.into())));
                                }
                            }
                            Some("thinking") => {
                                self.blocks.insert(index, Block::Reasoning);
                                out.push(Ok(Event::ReasoningStart(id)));
                                if let Some(t) =
                                    block["thinking"].as_str().filter(|t| !t.is_empty())
                                {
                                    out.push(Ok(Event::ReasoningDelta(t.into())));
                                }
                            }
                            _ => {}
                        }
                    }
                    Some("content_block_delta") => {
                        let delta = &ev["delta"];
                        match delta["type"].as_str() {
                            Some("text_delta") => out.push(Ok(Event::TextDelta(
                                delta["text"].as_str().unwrap_or_default().into(),
                            ))),
                            Some("thinking_delta") => {
                                if let Some(t) =
                                    delta["thinking"].as_str().filter(|t| !t.is_empty())
                                {
                                    out.push(Ok(Event::ReasoningDelta(t.into())));
                                }
                            }
                            _ => {}
                        }
                    }
                    Some("content_block_stop") => match self.blocks.remove(&index) {
                        Some(Block::Text) => out.push(Ok(Event::TextEnd(id))),
                        Some(Block::Reasoning) => out.push(Ok(Event::ReasoningEnd(
                            ReasoningMeta::of(Protocol::ClaudeAgent),
                        ))),
                        None => {}
                    },
                    Some("message_delta") => {
                        let usage = ev["usage"].clone();
                        self.usage.update(&self.message_id.clone(), &usage);
                    }
                    // The same boundary at which the turn parks, or the step
                    // would end without a finish.
                    Some("message_stop") if self.called => {
                        out.push(Ok(
                            self.finish(FinishReason::new(Reason::ToolCalls, "tool_use"))
                        ));
                    }
                    _ => {}
                }
            }
            Some("assistant") if top => {
                // Synthetic API errors are diagnostics, not answers.
                if !m["error"].is_null() {
                    return out;
                }
                let msg = &m["message"];
                let api_id = msg["id"].as_str().unwrap_or_default().to_string();
                self.usage.update(&api_id, &msg["usage"]);
                let content = msg["content"].as_array().cloned().unwrap_or_default();
                for block in &content {
                    if block["type"] != "tool_use" {
                        continue;
                    }
                    let called = block["name"].as_str().unwrap_or_default();
                    let Some(name) = tools::original(called, &self.tools) else {
                        let id = block["id"].as_str().unwrap_or_default().to_string();
                        if self.hosted
                            && !called.starts_with(tools::PREFIX)
                            && !id.is_empty()
                            && !self.open.contains_key(&id)
                        {
                            self.open
                                .insert(id.clone(), (called.to_string(), block["input"].clone()));
                            out.push(Ok(Event::HostedCall(Hosted::call(
                                Protocol::ClaudeAgent,
                                id,
                                called,
                                block["input"].clone(),
                            ))));
                        }
                        continue;
                    };
                    self.called = true;
                    out.push(Ok(Event::ToolCall {
                        id: block["id"].as_str().unwrap_or_default().into(),
                        name: name.into(),
                        input: block["input"].clone(),
                    }));
                }
                // A complete message repeats what streamed; use it only
                // when nothing did.
                if !self.streamed.contains(&api_id) {
                    let uuid = m["uuid"].as_str().unwrap_or_default();
                    for (i, block) in content.iter().enumerate() {
                        let id = format!("{uuid}:{i}");
                        match block["type"].as_str() {
                            Some("text") => {
                                out.push(Ok(Event::TextStart(id.clone())));
                                out.push(Ok(Event::TextDelta(
                                    block["text"].as_str().unwrap_or_default().into(),
                                )));
                                out.push(Ok(Event::TextEnd(id)));
                            }
                            Some("thinking") => {
                                out.push(Ok(Event::ReasoningStart(id)));
                                out.push(Ok(Event::ReasoningDelta(
                                    block["thinking"].as_str().unwrap_or_default().into(),
                                )));
                                out.push(Ok(Event::ReasoningEnd(ReasoningMeta::of(
                                    Protocol::ClaudeAgent,
                                ))));
                            }
                            _ => {}
                        }
                    }
                }
            }
            Some("user") if top && self.hosted => {
                for block in m["message"]["content"].as_array().into_iter().flatten() {
                    if block["type"] != "tool_result" {
                        continue;
                    }
                    let id = block["tool_use_id"].as_str().unwrap_or_default();
                    let Some((name, input)) = self.open.remove(id) else {
                        continue;
                    };
                    let mut value = json!({"output": result_text(&block["content"])});
                    if DIFFS.contains(&name.as_str()) && m["tool_use_result"].is_object() {
                        value["detail"] = m["tool_use_result"].clone();
                    }
                    let call = Hosted::call(Protocol::ClaudeAgent, id.to_string(), &name, input);
                    out.push(Ok(Event::HostedResult(call.with(HostedResult {
                        is_error: block["is_error"] == true,
                        value,
                        media: Vec::new(),
                    }))));
                }
            }
            Some("result") => {
                // `/compact` with nothing to compact ends in a success
                // whose text says why (D119).
                if self.command && !self.told {
                    let why = m["result"].as_str().unwrap_or_default().trim();
                    self.compacting = false;
                    out.push(Ok(Event::ContextCompaction(ContextCompaction::Failed(
                        if why.is_empty() {
                            "Claude Code didn't compact".to_string()
                        } else {
                            why.to_string()
                        },
                    ))));
                }
                if m["num_turns"] == 1 {
                    self.usage.result(&m["usage"]);
                }
                let raw = m["stop_reason"].as_str();
                let reason = match raw {
                    // At `--max-turns`, whatever the last reply's reason
                    // (one Telchar didn't ask for failed above).
                    _ if m["subtype"] == super::MAX_TURNS => {
                        FinishReason::new(Reason::Stop, super::MAX_TURNS)
                    }
                    Some("max_tokens") => FinishReason::new(Reason::Length, "max_tokens"),
                    Some(r) => FinishReason::new(Reason::Stop, r),
                    None => FinishReason::inferred(Reason::Stop),
                };
                out.push(Ok(self.finish(reason)));
            }
            _ => {}
        }
        out
    }

    /// Claude Code compacting its own context (D119): its `status`
    /// messages (`compacting`, then `null` with `compact_result`) and its
    /// `compact_boundary`. Each start is told once.
    fn compaction(&mut self, m: &Value) -> Option<ContextCompaction> {
        match m["subtype"].as_str()? {
            "status" if m["status"] == "compacting" => {
                (!std::mem::replace(&mut self.compacting, true))
                    .then_some(ContextCompaction::Started)
            }
            "status" if m["status"].is_null() && m.get("compact_result").is_some() => {
                let ok = m["compact_result"] == "success";
                if ok {
                    // Its boundary follows with the sizes.
                    return None;
                }
                self.compacting = false;
                self.told = true;
                let why = m["compact_error"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("it failed");
                Some(ContextCompaction::Failed(why.to_string()))
            }
            "compact_boundary" => {
                self.compacting = false;
                self.told = true;
                let meta = &m["compact_metadata"];
                Some(ContextCompaction::Done {
                    trigger: meta["trigger"].as_str().map(str::to_string),
                    before: meta["pre_tokens"].as_u64(),
                    after: meta["post_tokens"].as_u64(),
                })
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod compaction_tests {
    use super::*;

    fn events(c: &mut Converter, m: Value) -> Vec<ContextCompaction> {
        c.push(&m)
            .into_iter()
            .filter_map(|e| match e {
                Ok(Event::ContextCompaction(c)) => Some(c),
                _ => None,
            })
            .collect()
    }

    /// The shapes Claude Code 2.1.345 sends when it compacts (#177): a
    /// start, its end, and the boundary with the sizes.
    #[test]
    fn claude_codes_compaction_is_told_from_its_status_and_boundary() {
        let mut c = Converter::new(&[]).with_hosted(true);
        let requesting = json!({"type": "system", "subtype": "status", "status": "requesting"});
        assert!(events(&mut c, requesting).is_empty());
        let compacting = json!({"type": "system", "subtype": "status", "status": "compacting",
            "compact_output_chars": 0});
        assert_eq!(
            events(&mut c, compacting.clone()),
            [ContextCompaction::Started]
        );
        // Repeated while it runs: told once.
        assert!(events(&mut c, compacting).is_empty());
        let ended = json!({"type": "system", "subtype": "status", "status": null,
            "compact_result": "success"});
        assert!(events(&mut c, ended).is_empty());
        let boundary = json!({"type": "system", "subtype": "compact_boundary",
            "compact_metadata": {"trigger": "auto", "pre_tokens": 46664, "post_tokens": 9584,
                "duration_ms": 5491}});
        assert_eq!(
            events(&mut c, boundary),
            [ContextCompaction::Done {
                trigger: Some("auto".into()),
                before: Some(46664),
                after: Some(9584),
            }]
        );
        // A subagent's messages are its own.
        let sub = json!({"type": "system", "subtype": "status", "status": "compacting",
            "parent_tool_use_id": "toolu_1"});
        assert!(events(&mut c, sub).is_empty());
    }

    #[test]
    fn a_failed_compaction_says_why_and_an_old_boundary_without_sizes_still_counts() {
        let mut c = Converter::new(&[]);
        events(
            &mut c,
            json!({"type": "system", "subtype": "status", "status": "compacting"}),
        );
        let failed = json!({"type": "system", "subtype": "status", "status": null,
            "compact_result": "failed", "compact_error": "Conversation too long."});
        assert_eq!(
            events(&mut c, failed),
            [ContextCompaction::Failed("Conversation too long.".into())]
        );
        // Another one may start again.
        assert_eq!(
            events(
                &mut c,
                json!({"type": "system", "subtype": "status", "status": "compacting"})
            ),
            [ContextCompaction::Started]
        );
        let bare = json!({"type": "system", "subtype": "compact_boundary",
            "compact_metadata": {"trigger": "manual"}});
        assert_eq!(
            events(&mut c, bare),
            [ContextCompaction::Done {
                trigger: Some("manual".into()),
                before: None,
                after: None,
            }]
        );
    }

    /// A failed `/compact` is told once: its failure, not its result too.
    #[test]
    fn a_failed_compact_command_is_told_once() {
        let mut c = Converter::new(&[]).with_command(true);
        events(
            &mut c,
            json!({"type": "system", "subtype": "status", "status": "compacting"}),
        );
        let failed = json!({"type": "system", "subtype": "status", "status": null,
            "compact_result": "failed", "compact_error": "Conversation too long."});
        let mut told = events(&mut c, failed);
        told.extend(events(
            &mut c,
            json!({"type": "result", "subtype": "success", "is_error": false,
                "result": "Compaction failed.", "num_turns": 0, "usage": {}}),
        ));
        assert_eq!(
            told,
            [ContextCompaction::Failed("Conversation too long.".into())]
        );
    }

    /// `/compact` with nothing to compact: Claude Code's result says why.
    /// Without the command, a result is only a finish.
    #[test]
    fn a_compact_command_that_compacted_nothing_says_why() {
        let done = json!({"type": "result", "subtype": "success", "is_error": false,
            "result": "Not enough messages to compact.", "num_turns": 0, "usage": {}});
        let mut c = Converter::new(&[]).with_command(true);
        assert_eq!(
            events(&mut c, done.clone()),
            [ContextCompaction::Failed(
                "Not enough messages to compact.".into()
            )]
        );
        let mut c = Converter::new(&[]);
        assert!(events(&mut c, done.clone()).is_empty());
        let mut c = Converter::new(&[]).with_command(true);
        events(
            &mut c,
            json!({"type": "system", "subtype": "compact_boundary",
                "compact_metadata": {"trigger": "manual", "pre_tokens": 10}}),
        );
        assert!(events(&mut c, done).is_empty());
    }
}

#[cfg(test)]
mod hosted_tests {
    use super::*;

    fn assistant(content: Value) -> Value {
        json!({"type": "assistant", "uuid": "u1", "parent_tool_use_id": null,
            "message": {"id": "msg_1", "content": content, "usage": {}}})
    }

    fn result_msg(id: &str, content: Value, detail: Value) -> Value {
        json!({"type": "user", "uuid": "u2", "parent_tool_use_id": null,
            "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": id, "content": content}]},
            "tool_use_result": detail})
    }

    #[test]
    fn claude_codes_own_calls_become_hosted_parts_with_their_results() {
        let telchar = vec![ToolSpec {
            name: "mcp_tool".into(),
            description: String::new(),
            parameters: json!({}),
            freeform: None,
        }];
        let mut c = Converter::new(&telchar).with_hosted(true);
        let call = assistant(json!([
            {"type": "tool_use", "id": "t1", "name": "Edit", "input": {"file_path": "/a"}},
            {"type": "tool_use", "id": "t2", "name": "mcp__telchar__mcp_tool", "input": {}},
        ]));
        let ev: Vec<Event> = c.push(&call).into_iter().map(Result::unwrap).collect();
        assert!(matches!(&ev[0], Event::HostedCall(h) if h.name == "Edit" && h.id == "t1"));
        assert!(matches!(&ev[1], Event::ToolCall { name, .. } if name == "mcp_tool"));
        // A repeated message adds nothing.
        assert!(c
            .push(&call)
            .iter()
            .all(|e| !matches!(e, Ok(Event::HostedCall(_)))));
        let ev = c.push(&result_msg(
            "t1",
            json!([{"type": "text", "text": "done"}]),
            json!({"structuredPatch": [{"lines": ["-a", "+b"]}]}),
        ));
        let Ok(Event::HostedResult(h)) = &ev[0] else {
            panic!("{ev:?}")
        };
        assert_eq!(h.name, "Edit");
        assert_eq!(h.input, json!({"file_path": "/a"}));
        let r = h.result.as_ref().unwrap();
        assert_eq!(r.value["output"], "done");
        assert_eq!(r.value["detail"]["structuredPatch"][0]["lines"][1], "+b");
        assert_eq!(h.summary().as_deref(), Some("done"));
        // A result for no open call, or a subagent's, is ignored.
        assert!(c
            .push(&result_msg("t1", json!("x"), json!(null)))
            .is_empty());
    }

    /// Claude Code's `error_max_turns` (D117) finishes the step as a stop
    /// at the limit, its last reply's reason aside, when Telchar asked for
    /// the limit; unasked, or any other error result, is still a failure.
    #[test]
    fn a_stop_at_max_turns_finishes_and_other_errors_fail() {
        let at_limit = json!({"type": "result", "subtype": crate::claude_agent::MAX_TURNS,
            "is_error": true, "num_turns": 4, "stop_reason": "tool_use", "result": null,
            "errors": ["Reached maximum number of turns (3)"], "usage": {}});
        // Unasked (Telchar passed no `--max-turns`): a failure, as before.
        let mut c = Converter::new(&[]).with_hosted(true);
        let ev = c.push(&at_limit);
        assert!(
            matches!(&ev[..], [Err(Error::Provider { message, .. })] if message.contains("maximum number of turns")),
            "{ev:?}"
        );
        let mut c = Converter::new(&[]).with_hosted(true).with_max_turns(true);
        let ev = c.push(&at_limit);
        assert_eq!(ev.len(), 1, "{ev:?}");
        let Ok(Event::Finish { reason, .. }) = &ev[0] else {
            panic!("{ev:?}")
        };
        assert_eq!(reason.raw.as_deref(), Some(crate::claude_agent::MAX_TURNS));
        assert_eq!(reason.normalized, Reason::Stop);
        for subtype in ["error_during_execution", "error_max_budget_usd"] {
            let mut c = Converter::new(&[]).with_max_turns(true);
            let ev = c.push(&json!({"type": "result", "subtype": subtype,
                "is_error": true, "errors": ["it broke"], "usage": {}}));
            assert!(
                matches!(&ev[..], [Err(Error::Provider { message, .. })] if message.contains("it broke")),
                "{subtype}: {ev:?}"
            );
        }
    }

    #[test]
    fn without_own_tools_nothing_is_hosted() {
        let mut c = Converter::new(&[]);
        let ev = c.push(&assistant(json!([
            {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "ls"}}])));
        assert!(ev.iter().all(|e| !matches!(e, Ok(Event::HostedCall(_)))));
        assert!(c
            .push(&result_msg("t1", json!("x"), json!(null)))
            .is_empty());
    }

    #[test]
    fn read_results_keep_no_detail_and_errors_are_flagged() {
        let mut c = Converter::new(&[]).with_hosted(true);
        c.push(&assistant(json!([
            {"type": "tool_use", "id": "r", "name": "Read", "input": {"file_path": "/a"}}])));
        let mut m = result_msg(
            "r",
            json!("no such file"),
            json!({"file": {"content": "big"}}),
        );
        m["message"]["content"][0]["is_error"] = json!(true);
        let ev = c.push(&m);
        let Ok(Event::HostedResult(h)) = &ev[0] else {
            panic!()
        };
        let r = h.result.as_ref().unwrap();
        assert!(r.is_error);
        assert!(r.value.get("detail").is_none());
    }
}
