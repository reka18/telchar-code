//! The agent loop: send the conversation, stream the reply, run any tool
//! calls, feed the results back, repeat until the model stops calling tools.
//! Every message is saved to the session store as it happens, history is
//! compacted near the context limit, and new sessions get a title.
//!
//! Pinned to OpenCode's session runner by `tests/runner_parity.rs` (ports of
//! `session-runner*.test.ts`, `session-revert.test.ts` and the subagent
//! tests); the loop's texts and rules live in `runner.rs` and `retry.rs`.
//! Deliberate differences, beyond those listed there:
//! - Subagents run to completion inside the tool call (OpenCode runs them in
//!   the background and reports later), so there are no steers, queues,
//!   background-subagent reports or restart recovery.
//! - A declined permission or dismissed question ends the turn normally
//!   (`stopped()` says why) instead of interrupting it; calls after the
//!   declined one in the same response are not run.
//! - Retries never consult `retry-after`; see `retry.rs`.
//! - Background commands: as in OpenCode, a turn ends when the model
//!   answers, even while its background commands run. A command that
//!   finishes is reported with [`Session::resume_background`] (OpenCode
//!   resumes the session by itself) or else at the next prompt. One-shot
//!   callers wait with [`Session::settle_background`], as OpenCode's `run`
//!   does; a subagent waits too before it reports, since it cannot be
//!   resumed later. Dropping a session stops the commands it still runs.

mod compact;
pub mod diff;

use crate::agent::{self, Agent};
use crate::compaction;
use crate::config::{Loaded, ModelRef};
use crate::permission::{Asker, Gate, Rule};
use crate::snapshot::{Restored, Snapshots};
use crate::store::{self, Info, Record, Store};
use crate::title;
use crate::tool::todo::Todo;
use crate::tool::{self, Ctx, Tool};
use crate::{instructions, paths, prompt, retry, runner};
use anyhow::{anyhow, Result};
use futures_util::StreamExt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use telchar_ai::{Event, FinishReason, Message, Part, Request, Role, Usage};

/// Where the loop reports progress (the CLI prints; tests record).
pub trait Sink: Send {
    fn text(&mut self, delta: &str);
    fn reasoning(&mut self, _delta: &str) {}
    /// An image (or other file) the model generated, as it arrives; it is
    /// kept as an assistant [`Part::Media`].
    fn media(&mut self, _media: &telchar_ai::Media) {}
    /// A tool call started streaming its arguments; its `tool_start` comes
    /// once the response is complete and the call runs.
    fn tool_input(&mut self, _id: &str, _name: &str) {}
    /// A call's arguments finished streaming: `call` is the id of the call
    /// they formed (which can differ from the streamed `id`: Gemini via Chat
    /// appends its signature), or `None` when the call was dropped (cut off
    /// by the output limit or a content filter, or the stream failed). A
    /// formed call may still not run, when the turn stops first.
    fn tool_input_end(&mut self, _id: &str, _call: Option<&str>) {}
    fn tool_start(&mut self, _id: &str, _name: &str, _input: &serde_json::Value) {}
    fn tool_end(&mut self, _id: &str, _name: &str, _output: &str, _is_error: bool) {}
    /// A built-in `edit`, `write` or `patch` call `id` changed `path`;
    /// `before` is its text before (`None`: it was new), read once the
    /// change was allowed. Sent before `tool_end`, after a failed patch too.
    fn tool_change(&mut self, _id: &str, _path: &Path, _before: Option<&str>) {}
    /// Images and PDFs a call returned, sent just before its `tool_end`.
    fn tool_media(&mut self, _id: &str, _media: &[telchar_ai::Media]) {}
    /// A running call's metadata (OpenCode's tool progress), such as the
    /// `shellID` of the command a `shell` call started, sent once it runs.
    fn tool_progress(&mut self, _id: &str, _metadata: &serde_json::Value) {}
    /// Output a running foreground command printed since the last report,
    /// a few times a second, until its call ends or moves it to the
    /// background. Under a flood only the latest output is sent.
    fn tool_output(&mut self, _id: &str, _delta: &str) {}
    /// A gateway named who served the step's response (Bifrost's request
    /// id and routed provider and model), as its stream started.
    fn served(&mut self, _served: &telchar_ai::Served) {}
    /// The cost the provider reported it billed for the step that ends next
    /// (`None`: it reported none), before any price Telchar works out;
    /// sent just before that step's `step_end`.
    fn step_billed(&mut self, _billed: Option<f64>) {}
    fn step_end(&mut self, _reason: &FinishReason, _usage: &Usage) {}
    fn retry(&mut self, _attempt: u32, _error: &str, _wait: Duration) {}
    /// A compaction started: its summary streams through
    /// `compaction_delta`, and it ends with `compaction_end` (which comes
    /// alone for a compaction that fails before it starts).
    fn compaction_start(&mut self) {}
    /// Summary text as the model writes it. A retried or nudged summary
    /// streams again from the start; `compaction_end` has the final one.
    fn compaction_delta(&mut self, _delta: &str) {}
    /// The compaction ended: `Ok` with the summary kept (then `compacted`
    /// follows), or `Err` with why it failed.
    fn compaction_end(&mut self, _outcome: Result<&str, &str>) {}
    fn compacted(&mut self, _before: u64, _after: u64) {}
    fn todos(&mut self, _todos: &[Todo]) {}
    /// An item of the session's bucket was created, updated or removed
    /// (D106): sent right after the `tool_end` of the call that did it, so
    /// a transcript puts its card at that call.
    fn artifact(&mut self, _change: &crate::artifact::Change) {}
    /// Something worth telling the user that is not part of the answer.
    fn notice(&mut self, _message: &str) {}
    /// What the provider is busy with apart from the answer, while it
    /// lasts (`Some("compacting")`: Claude Code compacting its context,
    /// D119), and `None` once it's over. A status line shows it; views
    /// without one ignore it (the notice that follows is what stays).
    fn status(&mut self, _status: Option<&str>) {}
    /// A request has had nothing back for a while (D130): `Some(note)`
    /// while it waits, `None` once anything comes, or the request ends,
    /// fails or is stopped. Passing, like Claude Code's banner: a view
    /// shows it beside the reply, never as an entry of its own, and a
    /// view without a place for it gives at most one line per request.
    fn waiting(&mut self, _note: Option<&str>) {}
    /// The context's size in tokens changed outside a step: Claude Code
    /// compacted its own (D119). A context gauge shows it; the history
    /// didn't change.
    fn context(&mut self, _tokens: u64) {}
    /// A notice of auto mode's (D113): a block says what was blocked, for
    /// views that show blocks apart (a phone's `auto_blocked` notice).
    /// Views without that show its text as a notice. A subagent's reach
    /// its parent's sink.
    ///
    /// Why a check had no usable answer (#457) follows as a notice of its
    /// own, so a terminal's transcript says it.
    fn auto_notice(&mut self, n: &crate::auto_mode::Notice) {
        self.notice(&n.text);
        if let Some(why) = &n.why {
            self.notice(&crate::auto_mode::why_line(why));
        }
    }
    /// A background task's report Telchar records in the history (D109):
    /// `heading` is how views show it, `text` what the model gets. Views
    /// that only show it give the heading as a notice.
    fn report(&mut self, heading: &str, _text: &str) {
        self.notice(heading);
    }
    /// Instruction files a step's reads brought in (see [`crate::nearby`]),
    /// given to the model in a message of their own: their paths, nearest
    /// first. A subagent's are its own and are not reported.
    fn instructions(&mut self, _paths: &[PathBuf]) {}
    /// A subagent session started. Until its `child_end`, the tool calls
    /// this sink sees are its own (or its subagents'), and its text and
    /// reasoning arrive as `child_text` and `child_reasoning`.
    fn child_start(&mut self, _child: &ChildSession) {}
    /// The subagent `id` ended: `completed`, `interrupted` or `failed`
    /// (with why).
    fn child_end(&mut self, _id: &str, _status: &str, _error: Option<&str>) {}
    fn child_text(&mut self, _delta: &str) {}
    fn child_reasoning(&mut self, _delta: &str) {}
}

/// A subagent session, as its parent's sink sees it start.
#[derive(Debug, Clone, PartialEq)]
pub struct ChildSession {
    pub id: String,
    /// The session that started it: the top session, or a subagent.
    pub parent_id: String,
    /// 1 for a subagent of the top session.
    pub depth: u32,
    pub title: String,
}

/// Claude Code compacting its own context (D119): a status while it runs,
/// then a notice saying what it came to.
fn show_context_compaction(sink: &mut dyn Sink, c: &telchar_ai::ContextCompaction) {
    use telchar_ai::ContextCompaction as C;
    match c {
        C::Started => sink.status(Some(COMPACTING_STATUS)),
        C::Done { before, after, .. } => {
            sink.status(None);
            sink.notice(&compacted_notice(*before, *after));
            if let Some(a) = after {
                sink.context(*a);
            }
        }
        C::Failed(why) => {
            sink.status(None);
            sink.notice(&format!(
                "Claude Code didn't compact its context: {}",
                one_line(why)
            ));
        }
    }
}

/// The status while Claude Code compacts its context (D119).
pub const COMPACTING_STATUS: &str = "compacting";

/// The status while a turn waits for the check whether the sandbox works
/// (#523), once it has taken [`SANDBOX_STATUS_AFTER`].
pub const SANDBOX_CHECK_STATUS: &str = "checking the sandbox";

const SANDBOX_STATUS_AFTER: std::time::Duration = std::time::Duration::from_secs(1);

/// How long a turn waits for the check before going on without the
/// notice; the check goes on, and a later turn gives the notice.
const SANDBOX_NOTICE_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// `notice` ([`tool::shell::Jobs::take_sandbox_notice`]) if it comes
/// within `wait`, with [`SANDBOX_CHECK_STATUS`] shown after `status_after`
/// until it does or the wait ends; `None` when it doesn't come in time.
/// Dropping `notice` leaves the notice untaken and the check running.
pub(crate) async fn wait_for_sandbox_notice(
    notice: impl std::future::Future<Output = Option<String>>,
    sink: &mut dyn Sink,
    status_after: std::time::Duration,
    wait: std::time::Duration,
) -> Option<String> {
    tokio::pin!(notice);
    if let Ok(n) = tokio::time::timeout(status_after, &mut notice).await {
        return n;
    }
    sink.status(Some(SANDBOX_CHECK_STATUS));
    let n = tokio::time::timeout(wait.saturating_sub(status_after), notice)
        .await
        .ok()
        .flatten();
    sink.status(None);
    n
}

/// What Claude Code's compaction came to (D119):
/// `Claude Code compacted its context (46.7k → 9.6k tokens)`.
pub fn compacted_notice(before: Option<u64>, after: Option<u64>) -> String {
    match (before, after) {
        (Some(b), Some(a)) => format!(
            "Claude Code compacted its context ({} → {} tokens)",
            short_tokens(b),
            short_tokens(a)
        ),
        (Some(b), None) => format!(
            "Claude Code compacted its context (from {} tokens)",
            short_tokens(b)
        ),
        _ => "Claude Code compacted its context".to_string(),
    }
}

/// Token counts as the notices give them: 950, 9.6k, 46.7k, 1.2M.
fn short_tokens(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=999_949 => format!("{:.1}k", n as f64 / 1e3).replace(".0k", "k"),
        _ => format!("{:.1}M", n as f64 / 1e6).replace(".0M", "M"),
    }
}

/// What "always" saves for a request about `resource`, a name (a skill,
/// an agent, a bus target or request): the name as written, when it
/// means only itself as a pattern (#502), and `*` for a request about no
/// resource in particular, which every caller passing it means as one.
fn name_save(resource: &str) -> Vec<String> {
    if resource == "*" {
        return vec![resource.into()];
    }
    crate::permission::literal_saves(&[resource.to_string()])
}

/// Text from Claude Code on one line, cut to 300 characters, without
/// control characters.
fn one_line(s: &str) -> String {
    let flat: String = s
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    match flat.char_indices().nth(300) {
        Some((at, _)) => format!("{}…", &flat[..at]),
        None => flat,
    }
}

fn forward_progress(sink: &mut dyn Sink, id: &str, p: tool::Progress) {
    match p {
        tool::Progress::Metadata(m) => sink.tool_progress(id, &m),
        tool::Progress::Output(o) => sink.tool_output(id, &o),
        tool::Progress::Change(_) => {}
    }
}

/// Relays a subagent's tool activity to the parent's sink under a label.
struct ChildSink<'a> {
    parent: &'a mut dyn Sink,
    label: String,
}

impl Sink for ChildSink<'_> {
    fn text(&mut self, delta: &str) {
        self.parent.child_text(delta);
    }
    fn reasoning(&mut self, delta: &str) {
        self.parent.child_reasoning(delta);
    }
    fn child_text(&mut self, delta: &str) {
        self.parent.child_text(delta);
    }
    fn child_reasoning(&mut self, delta: &str) {
        self.parent.child_reasoning(delta);
    }
    fn child_start(&mut self, child: &ChildSession) {
        self.parent.child_start(child);
    }
    fn child_end(&mut self, id: &str, status: &str, error: Option<&str>) {
        self.parent.child_end(id, status, error);
    }
    fn tool_start(&mut self, id: &str, name: &str, input: &serde_json::Value) {
        self.parent
            .tool_start(id, &format!("{} › {name}", self.label), input);
    }
    fn tool_end(&mut self, id: &str, name: &str, output: &str, is_error: bool) {
        self.parent
            .tool_end(id, &format!("{} › {name}", self.label), output, is_error);
    }
    fn tool_media(&mut self, id: &str, media: &[telchar_ai::Media]) {
        self.parent.tool_media(id, media);
    }
    fn tool_change(&mut self, id: &str, path: &Path, before: Option<&str>) {
        self.parent.tool_change(id, path, before);
    }
    fn artifact(&mut self, change: &crate::artifact::Change) {
        self.parent.artifact(change);
    }
    fn tool_progress(&mut self, id: &str, metadata: &serde_json::Value) {
        self.parent.tool_progress(id, metadata);
    }
    fn tool_output(&mut self, id: &str, delta: &str) {
        self.parent.tool_output(id, delta);
    }
    fn retry(&mut self, attempt: u32, error: &str, wait: Duration) {
        self.parent.retry(attempt, error, wait);
    }
    fn auto_notice(&mut self, n: &crate::auto_mode::Notice) {
        self.parent.auto_notice(n);
    }
    fn waiting(&mut self, note: Option<&str>) {
        self.parent.waiting(note);
    }
}

/// How deep subagents may nest unless `subagent_depth` says otherwise: a
/// subagent cannot start subagents of its own (OpenCode's default).
pub const MAX_DEPTH: u32 = 1;

pub const MAX_RETRIES: u32 = retry::MAX_RETRIES;
/// Steps for a headless agent without a `steps` setting (D117); the last
/// one is forced to answer in text. Every other session has no limit
/// unless one is set (D120).
pub const DEFAULT_MAX_STEPS: u32 = 200;

/// The answer to the step limit ask (D120).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GoOn {
    /// Another block of steps.
    Yes,
    /// The summary step.
    No,
    /// The front end stopped the turn while asking (Esc, an abort): no
    /// summary step.
    Stop,
}

/// Variant names that are reasoning efforts (OpenCode's `ReasoningEfforts`).
const EFFORTS: &[&str] = &["none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// The model spec a stored session's history last ran with: its latest
/// visible step's, with the variant of an effort update stored after that
/// step (written for a turn that then made no step).
fn last_step_model(entries: &[store::Entry]) -> Option<String> {
    let hidden = store::hidden_ranges(entries);
    let mut update: Option<Option<String>> = None;
    for e in entries.iter().rev() {
        if hidden
            .iter()
            .any(|(from, to)| e.seq >= *from && e.seq < *to)
        {
            continue;
        }
        match &e.record {
            Record::Message { message } if update.is_none() => {
                if let (Role::System, [Part::Effort { effort, .. }]) =
                    (&message.role, message.parts.as_slice())
                {
                    update = Some(effort.clone());
                }
            }
            Record::Step { model, .. } => {
                return Some(match update {
                    None => model.clone(),
                    Some(effort) => {
                        let base = crate::config::split_variant(model).0;
                        match effort {
                            Some(v) => format!("{base}#{v}"),
                            None => base.to_string(),
                        }
                    }
                });
            }
            _ => {}
        }
    }
    None
}

/// The metadata plugins' prompt hooks kept with the stored messages, by
/// sequence number (see [`crate::plugin::Prompt`]).
fn stored_metadata(entries: &[store::Entry]) -> std::collections::HashMap<i64, serde_json::Value> {
    entries
        .iter()
        .filter_map(|e| match &e.record {
            Record::Metadata { seq, metadata } => Some((*seq, metadata.clone())),
            _ => None,
        })
        .collect()
}

/// The [`Store::set_meta`] key of a session's unbilled usage (see
/// [`Session::spend`]).
const UNBILLED_META: &str = "unbilled_usage";

/// The unbilled part of stored session `id`'s `usage`: kept beside it, or,
/// for a session stored before it was, all of it unless it carries a billed
/// cost ([`crate::stats::Spend::of_total`]).
fn stored_unbilled(st: &Store, id: &str, usage: &Usage) -> Usage {
    st.meta(id, UNBILLED_META)
        .ok()
        .flatten()
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_else(|| crate::stats::Spend::of_total(usage).unbilled)
}

/// Count a model call made for stored session `id` while no [`Session`]
/// has it open, such as an import's summary from `telchar context
/// import`: priced at its context tier as a step is, added to the session's
/// usage (and its unbilled part), and kept as a [`Record::Step`] so
/// `telchar stats` counts it for `model`. A live session counts its own
/// side calls as it makes them.
///
/// Known limit: the session row's total is read, added to and written
/// back, so a live session that has this session open (the UI) keeps its
/// own total in memory and can write over this addition at its next
/// save. The `Step` record stays, and `telchar stats` counts from the
/// records.
pub fn record_side_call(
    st: &Store,
    id: &str,
    config: &crate::config::Config,
    model: &str,
    mut usage: Usage,
) -> Result<()> {
    if usage == Usage::default() {
        return Ok(());
    }
    let info = st.get(id)?.ok_or_else(|| anyhow!("no session {id}"))?;
    if usage.cost.is_none() {
        usage.cost = config.tier_price(model, &usage);
    }
    let mut total = info.usage;
    let mut unbilled = stored_unbilled(st, id, &total);
    add(&mut total, &usage);
    if usage.cost.is_none() {
        add(&mut unbilled, &usage);
    }
    st.append(
        id,
        &Record::Step {
            model: model.to_string(),
            usage,
        },
    )?;
    st.set_usage(id, &total)?;
    st.set_meta(id, UNBILLED_META, Some(&serde_json::to_string(&unbilled)?))?;
    Ok(())
}

/// A stored session being continued: its row and its history with sequence numbers.
type Resumed = (Info, Vec<(Option<i64>, Message)>);

/// Holds a flag set while it lives (a session's `claude_turn`), and puts
/// back what it was, so holds nest (a turn inside a wait that holds it).
struct TurnFlag(Arc<std::sync::atomic::AtomicBool>, bool);

impl TurnFlag {
    fn on(flag: &Arc<std::sync::atomic::AtomicBool>) -> TurnFlag {
        let was = flag.swap(true, std::sync::atomic::Ordering::SeqCst);
        TurnFlag(flag.clone(), was)
    }
}

impl Drop for TurnFlag {
    fn drop(&mut self) {
        self.0.store(self.1, std::sync::atomic::Ordering::SeqCst);
    }
}

pub struct Options {
    pub agent: Option<String>,
    pub model: Option<String>,
    /// Continue this stored session instead of starting a new one.
    pub resume: Option<String>,
    /// Use this title instead of generating one.
    pub title: Option<String>,
    /// The session that delegated to this one, for subagents.
    pub parent: Option<String>,
    /// Connected MCP servers, shared across the sessions of one process.
    pub mcp: Option<Arc<crate::mcp::Mcp>>,
    /// Who answers the `question` tool; without one the tool is not offered.
    pub questioner: Option<Arc<dyn crate::question::Questioner>>,
    /// A fixed id for the session (an automation run's deterministic
    /// child): a stored session with it is adopted, as with `resume`;
    /// otherwise a new session gets it. Ignored when `resume` is set.
    pub id: Option<String>,
}

/// A bus message body cut to the bus's limit, on a character boundary.
fn cap_body(s: &str) -> String {
    let max = crate::bus::protocol::MAX_BODY - 64;
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n[cut at {} KiB]", &s[..end], max / 1024)
}

/// Who wrote a prompt's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// The user typed it (the TUI, `telchar run`, a served or ACP
    /// client's message): its `@skill` mentions bring the skills in,
    /// asked for as the skill tool would.
    User,
    /// Anything else: a subagent task the model wrote, an automation's or
    /// Code Mode's prompt, an MCP server's prompt or event, a command's
    /// expanded text. `@skill` in it is plain text.
    Engine,
}

pub struct Session {
    /// Change it with [`Session::set_id`], which moves the session's
    /// tool-output allowance along.
    pub id: String,
    pub cwd: PathBuf,
    pub root: PathBuf,
    pub agent: Agent,
    pub model: ModelRef,
    pub model_spec: String,
    /// The model Copilot's Auto router picked for this step, when the
    /// session's model is `github-copilot/auto`.
    auto_route: Option<ModelRef>,
    /// The system prompt of the latest request: [`Session::base_system`]
    /// and the instruction baseline (see [`crate::instruction_state`]).
    pub system: String,
    /// The agent's own prompt, else the model's base prompt.
    base_system: String,
    /// The `<env>` block the environment instruction reads.
    env_block: String,
    /// The instruction baseline without the date and environment, which
    /// Claude Code writes itself (for Claude Agent models).
    claude_instructions: String,
    /// On a local server, the baseline's date ("Today's date: …"), sent as
    /// a system update before the history rather than at the end of the
    /// system prompt (where OpenCode has it, and where it stays for hosted
    /// providers), so the prefix the server caches (the system prompt, then
    /// the tools, in Qwen-style chat templates) does not change with the
    /// day. A date change during the session is an update in the history,
    /// as for any instruction.
    date_note: Option<String>,
    /// Today's date, as the date instruction reads it ([`prompt::today`]).
    today: Arc<dyn Fn() -> String + Send + Sync>,
    /// The instruction state; `None` until the next observation makes a
    /// baseline.
    instruction: Option<crate::instruction_state::State>,
    pub tools: Vec<Tool>,
    pub messages: Vec<Message>,
    /// Store sequence number of each message (`None` for a checkpoint).
    seqs: Vec<Option<i64>>,
    /// Metadata plugins' prompt hooks kept with messages, by sequence
    /// number (see [`crate::plugin::Prompt`]): read with the history when
    /// the session opens or another process moved it on (#341).
    metadata: std::collections::HashMap<i64, serde_json::Value>,
    /// The mark Telchar recorded with each stored prompt saying whose
    /// words it is (D113: `user` or `bus`), by its message's sequence
    /// number: read with the history when the session opens or another
    /// process moved it on, and added to as each prompt is recorded (see
    /// [`Session::said_marks`]). Sequence numbers are never reused, so
    /// undo, compaction and imports leave it right.
    said_marks: std::collections::HashMap<i64, String>,
    /// For the messages a native window put at the head of `messages`
    /// (and that a summary kept since), the stored message each is a copy
    /// of; none past its end. See [`Session::sources`] (#340).
    window_sources: Vec<Option<i64>>,
    /// The next prompt as the user typed it, when its owner says (see
    /// [`Session::set_typed`]).
    typed: Option<String>,
    /// The model spec the history last ran with (its latest step's), to
    /// tell a variant switch since then: see [`Session::effort_switch`].
    ran_with: Option<String>,
    pub usage: Usage,
    /// The part of `usage` from steps without a billed cost (priced from
    /// the model's configured cost), kept with the session so a reload
    /// can tell it from the billed part: see [`Session::spend`].
    unbilled: Usage,
    pub title: Option<String>,
    last_prompt_tokens: u64,
    gate: Gate,
    /// How many of the agent's rules, at the end, are the session's own
    /// (see [`Session::set_permissions`]).
    own_rules: usize,
    shell: String,
    limits: crate::config::ToolOutputConfig,
    client: reqwest::Client,
    /// The Responses WebSocket session steps reuse (see `ModelRef::websocket`).
    ws: Arc<telchar_ai::ws::SessionTransport>,
    store: Option<Arc<Store>>,
    stored: bool,
    /// What a step dropped part way (an interrupt) streamed: its assistant
    /// message, and its store sequence number when it was recorded then.
    /// The next turn takes it into the history (see [`Streamed`]).
    interrupted: InterruptedSlot,
    /// Tools' input schemas, compiled once each (see
    /// [`tool::input_schema`]).
    input_schemas: tool::input_schema::Cache,
    title_task: Option<TitleTask>,
    /// A title waiting for the turn's first response: its first message
    /// and how it is made (see [`TitlePlan::defer`]).
    title_pending: Option<(String, TitlePlan)>,
    /// Whether the user was told that compaction cannot help (said once).
    compaction_skipped: bool,
    /// Whether a tool that can change files ran since the instructions
    /// were last observed (see [`Session::observe_instructions`]).
    agent_changed_files: bool,
    compact: compact::State,
    loaded: Loaded,
    parent: Option<String>,
    depth: u32,
    /// The todo list: the stored one when the session opens or another
    /// process moved it on ([`tool::todo::current`], #379), then each
    /// `todowrite` call's.
    pub todos: Vec<Todo>,
    /// The stored message the list was kept with ([`Record::Todos`]'s
    /// `seq`); `None` for a list read from the history ([`Session::todos_after`]).
    todos_seq: Option<i64>,
    /// The list a `todowrite` call of the running step applied, stored
    /// with the step's results ([`Record::Todos`]).
    applied_todos: Option<Vec<Todo>>,
    skills: Vec<crate::skill::Skill>,
    jobs: tool::shell::Jobs,
    questioner: Option<Arc<dyn crate::question::Questioner>>,
    mcp: Arc<crate::mcp::Mcp>,
    format: Option<Arc<crate::format::Formatter>>,
    lsp: Option<Arc<crate::lsp::Lsp>>,
    turn: Turn,
    shared: Shared,
    /// Whether the image and video generation tools are offered: a model
    /// of that type is reachable and config leaves the tool on.
    media_tools: [bool; 2],
    /// This session's place on the local bus ([`Session::set_bus`]).
    bus: Option<crate::bus::Bus>,
    /// The bus tools the agent may use, offered once on the bus.
    bus_tools: Vec<Tool>,
    /// The bus member speaks for this session only while it's on it
    /// ([`Session::bus_only_as_self`]): a front end whose one member moves
    /// between its sessions (the UI's tabs, #512).
    bus_as_self: bool,
    /// The bus requests this session sent, whose replies alone its
    /// model's reads take, and the replies a read took that the model
    /// doesn't have yet: committed once the step's results are saved,
    /// released if they never are (#407, #410).
    bus_reads: crate::bus::client::Reads,
    /// The running turn, when a message from another agent started it,
    /// over any transport ([`crate::relayed::Turn`], #336): whose words
    /// its prompt is for auto mode, who sent it, where a reply goes.
    relayed_turn: Option<crate::relayed::Turn>,
    /// Messages from other agents this session answered, on every
    /// transport, so none is answered twice.
    answered: crate::relayed::Answered,
    /// The turns other agents' messages started here, for the limit on
    /// them (D125, layer 3); a handle, shared with the front end.
    relayed_limit: crate::relayed::Limit,
    /// The requests this session sent to other agents whose responses
    /// haven't come, on a transport that doesn't vouch for them (#397); a
    /// handle, shared with the front end.
    relayed_awaited: crate::relayed::Awaited,
    /// The line a headless agent writes first in a request's frame: where
    /// it runs (D110).
    bus_place: Option<String>,
    /// Nobody attends this session (a headless agent): an answer for a
    /// missing Claude Code says where to set it up, not "at its terminal"
    /// (D114).
    unattended: bool,
    /// Nobody reads this session's turns as they stream (`telchar run`, an
    /// automation; a headless agent's and a subagent's too): a response
    /// cut off with text and no tool calls is continued (#525).
    non_interactive: bool,
    /// The error of the step that just broke after part of it was kept
    /// (#525): set by [`Session::step`], taken by the step loop.
    cut_off: Option<String>,
    /// The worktree (`task`) a headless agent's request runs in (D110),
    /// and its repository when it isn't the agent's default: named in the
    /// answer of a turn stopped at the step limit, to carry on with a
    /// follow-up there (D117).
    bus_task: Option<String>,
    bus_repo: Option<String>,
    /// The MCP server this process is on tailbus through, when tailbus's
    /// launcher started it ([`crate::tailbus_peer::server_name`]).
    tailbus_server: Option<String>,
    /// tailbus requests their senders cancelled: never answered. Shared,
    /// so a front end can add one while a turn runs.
    tailbus_cancelled: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    /// The model (`provider/model`) whose provider refused its default
    /// search tool: it uses the built-in `websearch` for the rest of the
    /// session (D86). Kept in memory only.
    search_fallback: Option<String>,
    /// Claude Code didn't take the guard, so this session went on with
    /// Telchar's tools (D96); Claude Code then reads no CLAUDE.md itself.
    claude_fell_back: std::sync::atomic::AtomicBool,
    /// Set while a turn runs, for the relay of Claude Code's prompts, which
    /// stays registered between turns (D109).
    claude_turn: Arc<std::sync::atomic::AtomicBool>,
    /// The next step shows the turn Claude Code started by itself (D109)
    /// instead of sending the conversation.
    claude_adopt: bool,
    /// The history changed in this turn in a way that can't wait for
    /// Claude Code's background agents (the compaction after Claude Code
    /// rejected the prompt as too long, mid-turn, needed to go on): a
    /// request held for them stops them instead (D109, Q6; #212). A
    /// compaction at the ceiling waits, as `/compact` does.
    claude_history_urgent: bool,
    /// A person watches this session (the terminal UI, and a phone paired
    /// with it): at a step limit someone set, the turn asks to go on
    /// instead of stopping (D120).
    step_limit_asks: bool,
    /// The step limit `telchar run --max-steps` set (D120), over the
    /// agent's `steps`; `Some(0)`: none.
    max_steps: Option<u32>,
    /// The permission mode the front end chose (D113), when it chose one:
    /// on Claude Code's own tools it is passed to Claude Code, and accept
    /// edits is a check in the gate. `None`: Claude Code starts in the mode
    /// its own settings give it.
    permission_mode: Option<crate::permission_mode::Mode>,
    /// Auto mode's judge (D113), made when auto mode is entered on
    /// Telchar's own tools (here or through a [`ModeSwitch`]), with the
    /// session model spec it was made for.
    auto_cell: AutoCell,
    /// What auto mode's classifier reads besides the call (D113), kept
    /// current each turn whether or not auto mode is on (no git: the
    /// judge reads the repository at its first check): the words in this
    /// conversation labelled with whose they are (the user's prompts,
    /// requests from the user's own local sessions, external messages;
    /// never a tool's result or text the engine wrote), the instruction
    /// files and the working folder.
    auto_ctx: Arc<Mutex<crate::auto_mode::Context>>,
    /// The provider search assumed instead of detecting it from the base
    /// URL ([`Session::set_provider_search`]).
    provider_search: Option<Option<&'static str>>,
}

/// Switches a session's permission mode while a turn runs on it (D113),
/// from [`Session::mode_switch`]: accept edits and auto mode are checks in
/// the gate it shares. The session takes the mode for good when it is
/// next given it ([`Session::set_permission_mode`]).
#[derive(Clone)]
pub struct ModeSwitch {
    gate: Gate,
    edits: Option<crate::permission::AcceptEdits>,
    recipe: Option<AutoRecipe>,
    /// A read-only run on Claude Code's own tools (D96): Auto is Claude
    /// Code's alone there, with none of Telchar's tools, and changes
    /// nothing here.
    claude_read_only: bool,
}

impl ModeSwitch {
    /// Apply `mode` to the running turn's checks, its subagents' included.
    /// Auto with no classifier model changes nothing and says why.
    pub fn apply(
        &self,
        mode: Option<crate::permission_mode::Mode>,
    ) -> std::result::Result<(), String> {
        use crate::permission_mode::Mode;
        let judge = match (mode == Some(Mode::Auto), &self.recipe) {
            (true, Some(r)) => Some(r.judge()),
            (true, None) if self.claude_read_only => None,
            (true, None) => return Err(crate::auto_mode::NO_CLASSIFIER.into()),
            (false, _) => None,
        };
        let edits = (mode == Some(Mode::AcceptEdits))
            .then(|| self.edits.clone())
            .flatten();
        self.gate.set_accept_edits(edits);
        if let Some(j) = &judge {
            j.entering();
        }
        self.gate.set_auto(judge);
        Ok(())
    }
}

/// A session's auto mode judge, shared with its [`ModeSwitch`]: the
/// session model spec it was made for, and the judge.
type AutoCell = Arc<Mutex<Option<(String, Arc<crate::auto_mode::Judge>)>>>;

/// What makes a session's auto mode judge, from config alone, so it is
/// made only when auto mode is entered (D113).
#[derive(Clone)]
struct AutoRecipe {
    session_model: String,
    /// The classifier's spec and model, or why there is none: on Claude
    /// Code's own tools (D96) Claude Code's auto mode needs none of
    /// Telchar's, and Telchar's own tools beside them then ask a person
    /// ([`crate::auto_mode::Judge::asking`]).
    classifier: std::result::Result<(String, crate::config::ModelRef), String>,
    client: reqwest::Client,
    lists: crate::auto_mode::Lists,
    state: Arc<crate::auto_mode::State>,
    at: Option<crate::permission::AcceptEdits>,
    context: Arc<Mutex<crate::auto_mode::Context>>,
    cell: AutoCell,
}

impl AutoRecipe {
    /// The session's judge: the one made before for the same model, or a
    /// new one.
    fn judge(&self) -> Arc<crate::auto_mode::Judge> {
        use crate::auto_mode as am;
        let (spec, model) = match &self.classifier {
            Ok(c) => c,
            Err(why) => {
                return Arc::new(am::Judge::asking(
                    why.clone(),
                    self.lists.clone(),
                    self.state.clone(),
                    self.at.clone(),
                    self.context.clone(),
                ))
            }
        };
        let mut cell = self.cell.lock().unwrap();
        if let Some((m, j)) = cell.as_ref() {
            if *m == self.session_model {
                return j.clone();
            }
        }
        let classifier = Arc::new(am::ModelClassifier {
            client: self.client.clone(),
            model: model.clone(),
        });
        let j = Arc::new(am::Judge::sharing(
            classifier,
            spec.clone(),
            self.lists.clone(),
            self.state.clone(),
            self.at.clone(),
            self.context.clone(),
            model.local,
        ));
        *cell = Some((self.session_model.clone(), j.clone()));
        j
    }
}

/// What keeps a session consistent with other processes using the same
/// stored session (an automation run, another window).
struct Shared {
    /// The newest record sequence number this session has seen.
    seen: i64,
    /// Another writer appended in between this session's own records.
    stale: bool,
    /// This session's name in turn leases.
    holder: String,
    /// Wait for a turn another holder is running (else fail with `Busy`).
    wait: bool,
}

/// Per-session state of the running turn, kept apart from the rest.
struct Turn {
    /// Who answers permission requests, unwrapped (children get this one).
    asker: Arc<dyn Asker>,
    /// Set when the user declines a permission request without feedback.
    declined: Arc<AtomicBool>,
    /// What the user said with approvals given during the running call
    /// (D112): added to its result, after what the tool returned.
    approved: Approved,
    /// Why the current turn stopped early, if it did.
    stopped: Option<&'static str>,
    /// How often each tool call (name and input) was refused permission
    /// in this turn (D100): see [`runner::refusal_note`].
    refusals: std::collections::HashMap<String, u32>,
    /// Tool names offered to the model in the latest request, as offered.
    offered: Vec<String>,
    /// The names the latest request offered tools under (a context hook
    /// may have renamed some), and their input schemas there, for
    /// [`tool::input_repair`].
    schemas: Vec<(String, serde_json::Value)>,
    /// Tools a context hook renamed for the latest request: offered name,
    /// then the session's.
    renamed: std::collections::HashMap<String, String>,
    /// Scales retry waits (tests shorten them).
    retry_scale: f64,
    /// Resumes for finished background commands that failed in a row
    /// before reporting them, and when the next one may start.
    resume_failures: u32,
    resume_due: Option<std::time::Instant>,
    /// The turn already observed the instructions for its first step.
    observed: bool,
    /// Web searches the turn ran, the provider's and the `websearch`
    /// tool's, against `websearch.maxPerTurn` (D89). A subagent shares its
    /// parent's, so a fan-out can't search past the budget; a user's next
    /// message starts a fresh one.
    searches: Arc<AtomicU32>,
    /// The step limit the latest turn stopped at, if it did (D117, D120):
    /// its forced last step, or Claude Code's `--max-turns`. Cleared only
    /// where a new turn starts, never between a turn and its background
    /// commands' continuations.
    step_limit: Option<u32>,
}

/// [`tool::shell::ClaudeWatch`] for a session on Claude Code's own tools.
struct ClaudeWatchFor(String);

impl tool::shell::ClaudeWatch for ClaudeWatchFor {
    fn subscribe(&self) -> tokio::sync::watch::Receiver<u64> {
        telchar_ai::claude_agent::global().wake(&self.0)
    }
    fn due(&self) -> bool {
        telchar_ai::claude_agent::global().turn_waiting(&self.0)
    }
    fn wakeful(&self) -> bool {
        telchar_ai::claude_agent::global().wakeful(&self.0)
    }
}

/// What a front end does for an idle session's background commands, from
/// [`Session::idle_wake`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleWake {
    /// Resume it now ([`Session::resume_background`]).
    Resume,
    /// Look again at this instant: resumes failed and back off.
    At(std::time::Instant),
    /// Look again when more than this many commands are finished and
    /// unreported ([`tool::shell::Reaper::wait_more`]).
    Finish(usize),
    /// Nothing runs or waits.
    Idle,
}

/// The longest wait between resumes that keep failing (see
/// [`Session::resume_due`]).
const RESUME_BACKOFF_MAX: Duration = Duration::from_secs(30);

/// How often a request held for Claude Code's background agents looks
/// again when nothing it watches changed (see
/// [`Session::hold_for_claude_agents`]).
const CLAUDE_HOLD_POLL: Duration = Duration::from_secs(1);

/// The wait after `failures` resumes failed in a row: 1 s, doubling, at
/// most [`RESUME_BACKOFF_MAX`].
fn resume_backoff(failures: u32) -> Duration {
    Duration::from_secs(1)
        .saturating_mul(1u32 << failures.saturating_sub(1).min(16))
        .min(RESUME_BACKOFF_MAX)
}

/// Put the agent's request headers and body fields over the model's: a
/// numeric `temperature` sets the request's temperature, and the rest go
/// into the body as they are.
/// What a stream that failed for good keeps: what it showed, without its
/// calls, and its text without provider state (a Responses phase), since
/// that item never closed as the provider would replay it. Finished
/// reasoning keeps its signature.
fn failed_partial(parts: Vec<Part>) -> Vec<Part> {
    parts
        .into_iter()
        .filter(|p| !matches!(p, Part::ToolCall { .. }))
        .map(|p| match p {
            Part::Text(t) => Part::Text(telchar_ai::Text { meta: None, ..t }),
            p => p,
        })
        .collect()
}

/// Stamp the provider state in `parts` that names no model with `model`.
fn stamp_model(parts: &mut [Part], model: &str) {
    for p in parts {
        let meta = match p {
            Part::Text(t) => t.meta.as_mut(),
            Part::Reasoning(r) => r.meta.as_mut(),
            Part::ToolCall { meta, .. } => meta.as_mut(),
            _ => None,
        };
        if let Some(m) = meta.filter(|m| m.model.is_none()) {
            m.model = Some(model.to_string());
        }
    }
}

/// Drop the provider state another model produced (OpenCode's
/// model-scoped continuation metadata: reasoning signatures, encrypted
/// reasoning, Responses item ids and phases) before asking `model`.
/// Hosted tool results keep their payloads, which replay on any model of
/// the provider; state stamped with no model (stored before stamping)
/// replays as before.
fn scope_provider_state(messages: &mut [Message], model: &str) {
    let foreign = |m: &Option<telchar_ai::ReasoningMeta>| {
        m.as_ref()
            .and_then(|m| m.model.as_deref())
            .is_some_and(|made| made != model)
    };
    for m in messages.iter_mut().filter(|m| m.role == Role::Assistant) {
        for p in &mut m.parts {
            match p {
                Part::Text(t) if foreign(&t.meta) => t.meta = None,
                Part::Reasoning(r) if foreign(&r.meta) => r.meta = None,
                Part::ToolCall { meta, .. } if foreign(meta) => *meta = None,
                _ => {}
            }
        }
    }
}

fn apply_agent_request(model: &mut ModelRef, agent: &Agent) {
    for (k, v) in &agent.request.headers {
        model
            .provider
            .headers
            .retain(|(h, _)| !h.eq_ignore_ascii_case(k));
        model.provider.headers.push((k.clone(), v.clone()));
    }
    for (k, v) in &agent.request.body {
        match (k.as_str(), v.as_f64()) {
            ("temperature", Some(t)) => model.temperature = Some(t as f32),
            _ => {
                model.body.insert(k.clone(), v.clone());
            }
        }
    }
}

/// The comments given with approvals during a call (D112), in order.
type Approved = Arc<std::sync::Mutex<Vec<String>>>;

/// Passes permission questions through and notes a plain decline, which ends
/// the turn (OpenCode interrupts the run on one), and what the user said
/// with an approval, which the call's result carries (D112).
struct DeclineWatch {
    inner: Arc<dyn Asker>,
    declined: Arc<AtomicBool>,
    approved: Approved,
}

impl DeclineWatch {
    fn note(&self, reply: &crate::permission::Reply) {
        if matches!(reply, crate::permission::Reply::Reject(None)) {
            self.declined.store(true, Ordering::SeqCst);
        }
        // A Claude Code prompt's comment goes to Claude Code as a message
        // of its own (D112): no call of this session's carries it.
        if let Some(c) = reply.comment().filter(|_| !crate::permission::relayed()) {
            self.approved.lock().unwrap().push(c.to_string());
        }
    }
}

impl Asker for DeclineWatch {
    fn ask(&self, req: &crate::permission::Request) -> crate::permission::Reply {
        let reply = self.inner.ask(req);
        self.note(&reply);
        reply
    }

    /// Passed on, so a prompt in a turn another session started says who
    /// asked (#222).
    fn ask_for(&self, req: &crate::permission::Request, by: &str) -> crate::permission::Reply {
        let reply = self.inner.ask_for(req, by);
        self.note(&reply);
        reply
    }

    /// Passed on, so a prompt Claude Code withdraws closes (#203); one
    /// closed that way was declined by nobody.
    fn ask_racing(
        &self,
        req: &crate::permission::Request,
        by: Option<&str>,
        race: &crate::race::Race<crate::permission::Reply>,
    ) -> Option<crate::permission::Reply> {
        let reply = self.inner.ask_racing(req, by, race)?;
        self.note(&reply);
        Some(reply)
    }
}

pub(crate) fn watch(
    asker: Arc<dyn Asker>,
    declined: &Arc<AtomicBool>,
    approved: &Approved,
) -> Arc<dyn Asker> {
    Arc::new(DeclineWatch {
        inner: asker,
        declined: declined.clone(),
        approved: approved.clone(),
    })
}

impl Session {
    pub fn new(
        loaded: &Loaded,
        cwd: PathBuf,
        opts: Options,
        asker: Arc<dyn Asker>,
        store: Option<Store>,
    ) -> Result<Session> {
        // `dir/` and `dir` are one directory, listed together.
        let cwd: PathBuf = cwd.components().collect();
        let config = &loaded.config;
        if let Some(s) = &store {
            s.set_media_blob(config.media.blob.unwrap_or(true));
        }
        let mut seen = 0;
        let mut ran_with = None;
        let mut instruction = None;
        let mut metadata = std::collections::HashMap::new();
        let mut said_marks = std::collections::HashMap::new();
        let mut window_sources = Vec::new();
        let mut stored_todos = None;
        // A fixed id that is already stored is continued, like `resume`.
        let adopt = match (&opts.resume, &opts.id, &store) {
            (Some(r), _, _) => Some(r.clone()),
            (None, Some(id), Some(s)) if s.get(id)?.is_some() => Some(id.clone()),
            _ => None,
        };
        let resumed: Option<Resumed> = match (&adopt, &store) {
            (Some(id), Some(s)) => {
                let info = s.get(id)?.ok_or_else(|| anyhow!("no session {id}"))?;
                let entries = s.entries(id)?;
                seen = entries.last().map_or(0, |e| e.seq);
                ran_with = last_step_model(&entries);
                instruction = crate::instruction_state::fold(&entries);
                metadata = stored_metadata(&entries);
                said_marks = crate::auto_mode::marks(&entries);
                stored_todos = tool::todo::stored(&entries);
                // A native window replays only on the model that made it.
                let model = opts.model.as_deref().unwrap_or(&info.model);
                let history;
                (history, window_sources) = store::history_sourced(&entries, Some(model));
                Some((info, history))
            }
            (Some(_), None) => {
                return Err(anyhow!(
                    "cannot continue a session without the session store"
                ))
            }
            _ => None,
        };
        let agent_id = opts
            .agent
            // A session a plugin created without one takes the default.
            .or_else(|| {
                resumed
                    .as_ref()
                    .map(|r| r.0.agent.clone())
                    .filter(|a| !a.is_empty())
            })
            .unwrap_or_else(|| agent::default_id(config));
        let mut agent = agent::resolve(config, &agent_id).ok_or_else(|| {
            anyhow!(
                "unknown agent {agent_id:?}; available: {}",
                agent::list(config).join(", ")
            )
        })?;
        // A model asked for when a session starts (`-m`, the model picker,
        // `/model`) must name one the user can run, made canonical
        // (spacing, case, a partial name, Claude Code for Anthropic without
        // a key). A subagent's, a remembered or a configured one is made
        // canonical when it can be, and otherwise kept as it was.
        let access = crate::model_spec::Access::current(config);
        let strict = opts.parent.is_none();
        let asked = match opts.model {
            Some(m) if strict => Some(crate::model_spec::canonical(config, &m, &access)?.spec),
            m => m,
        };
        let model_spec = asked
            .or_else(|| resumed.as_ref().map(|r| r.0.model.clone()).filter(|m| !m.is_empty()))
            .or_else(|| agent.model.clone())
            // The configured default, or (none, or on a disabled provider)
            // the newest available model, as OpenCode picks one.
            .or_else(|| config.default_model())
            .ok_or_else(|| anyhow!("no model configured or available: pass -m provider/model, set \"model\" in telchar.json, or add a provider key"))?;
        let model_spec = crate::model_spec::canonical(config, &model_spec, &access)
            .map(|r| r.spec)
            .unwrap_or(model_spec);
        let mut model = config.resolve_model(&model_spec)?;
        apply_agent_request(&mut model, &agent);
        let subagents = agent::subagents(config);
        let skills = crate::skill::for_folder(&cwd, loaded);
        let mut tools = agent::tools(&agent);
        if subagents.is_empty() {
            tools.retain(|t| *t != Tool::Subagent);
        }
        if skills.is_empty() {
            tools.retain(|t| *t != Tool::Skill);
        }
        if opts.questioner.is_none() {
            tools.retain(|t| *t != Tool::Question);
        }
        // `websearch` stays in the list: whether a request offers it is
        // decided per request (see `Session::search_plan`), so a
        // `/web-search` choice takes effect on the next one.
        // GPT-5 and later edit with `patch`; other models with `edit` and `write`.
        tool::apply_patch::offer_for_spec(&mut tools, &model_spec, &model.model_id);
        let lsp = crate::lsp::Lsp::new(config.lsp.as_ref(), loaded.root.clone())
            .map(|l| l.watch_with(crate::watch::global(), config.watcher.ignore.clone()))
            .map(Arc::new);
        if lsp.is_none() {
            tools.retain(|t| *t != Tool::Lsp);
        }
        // The bus tools wait until the session is on the bus (see
        // `Session::set_bus`); a subagent's parent talks for it.
        let bus_tools: Vec<Tool> = if opts.parent.is_none() {
            tools.iter().copied().filter(|t| t.is_bus()).collect()
        } else {
            Vec::new()
        };
        tools.retain(|t| !t.is_bus());
        let mut names: Vec<&str> = tools.iter().map(|t| t.name()).collect();
        // The artifact tool's section (D106), when it's offered: every
        // session has a bucket, so it hangs on the tools, store and rules.
        if crate::artifact::offered(!tools.is_empty(), store.is_some(), true, &agent.permissions) {
            names.push(crate::artifact::TOOL);
        }
        let tmp = paths::tmp_dir();
        let _ = std::fs::create_dir_all(&tmp);
        let env_block = prompt::env_block(&prompt::Environment {
            cwd: &cwd,
            root: &loaded.root,
            is_git: loaded.root.join(".git").exists(),
            tmp: &tmp,
            date: String::new(),
        });
        let base_system = match &agent.system {
            Some(s) => prompt::own(s, &names),
            None => {
                // Chosen by the model's id in config or the catalog, as
                // OpenCode's model-lab prompts are.
                let base = crate::config::split_variant(&model_spec).0;
                let key = base.split_once('/').map_or(base, |(_, m)| m);
                prompt::base_named(key, &prompt::model_name(config, &model_spec), &names)
            }
        };
        // Until the first observation, the base alone.
        let system = assemble_system(&base_system, "");
        let shell = crate::shell_select::resolve(
            crate::shell_select::Priority::Compat,
            config.shell.as_deref(),
        );
        let declined = Arc::new(AtomicBool::new(false));
        let approved = Approved::default();
        let (id, messages, seqs, usage, title, stored) = match resumed {
            Some((info, hist)) => {
                let (seqs, messages): (Vec<_>, Vec<_>) = hist.into_iter().unzip();
                (
                    info.id,
                    messages,
                    seqs,
                    info.usage,
                    info.title.or(opts.title),
                    true,
                )
            }
            None => (
                opts.id.clone().unwrap_or_else(new_id),
                Vec::new(),
                Vec::new(),
                Usage::default(),
                opts.title,
                false,
            ),
        };
        // What auto mode's classifier reads of a conversation opened again.
        let said = crate::auto_mode::said_in(&seqs, &said_marks);
        // The todo list last applied, whichever process applied it (#379),
        // or for a session stored before Telchar kept it, the history's
        // last (#370).
        let (todos, todos_seq) = tool::todo::current(stored_todos, &messages, &seqs)
            .map_or((Vec::new(), None), |c| (c.todos, c.seq));
        let unbilled = match (&store, stored) {
            (Some(st), true) => stored_unbilled(st, &id, &usage),
            _ => Usage::default(),
        };
        // The session's own rules (OpenCode's `Session.permissions`): a new
        // child starts with its parent's. They only restrict, like a
        // built-in agent's own rules, so they never loosen a configured,
        // built-in or policy deny.
        let mut own_rules = 0;
        if let Some(st) = &store {
            let mut own = st.permissions(&id).ok().flatten();
            if own.is_none() && !stored {
                if let Some(parent) = opts.parent.as_deref() {
                    own = st.permissions(parent).ok().flatten();
                    // Recorded, or the child doesn't start: its turns
                    // take the stored rules (#341), and without them it
                    // would lose its parent's restrictions.
                    if let Some(rules) = &own {
                        st.set_meta(
                            &id,
                            crate::store::PERMISSIONS_META,
                            Some(&serde_json::to_string(rules)?),
                        )?;
                    }
                }
            }
            let own = own.unwrap_or_default();
            own_rules = own.len();
            agent
                .permissions
                .extend(own.into_iter().map(Rule::into_own));
        }
        let mut rules = agent.permissions.clone();
        crate::permission::scope_tool_output(&mut rules, &id);
        crate::plugin::plan::scope_to_root(
            &agent.id,
            &mut rules,
            &loaded.root,
            &crate::plugin::plan::directory(),
        );
        let mut gate = Gate::new(rules, watch(asker.clone(), &declined, &approved));
        // Its own shared folder (D105), its root session's for a subagent.
        let from = match (stored, opts.parent.as_deref()) {
            (false, Some(parent)) => parent,
            _ => id.as_str(),
        };
        gate.set_bucket(&crate::session_bucket::owner_of(store.as_ref(), from));
        // A browser attached to this session grants its rules while it lasts.
        gate.set_granted(Some(
            crate::plugin::browser::Browsers::global().grants_for(&id),
        ));
        // "Always" answers are kept for the project beside its sessions.
        if let Some(book) = store
            .as_ref()
            .and_then(|s| s.path())
            .and_then(|p| crate::approvals::Book::open(&p).ok())
        {
            gate.set_durable(
                std::sync::Arc::new(book),
                crate::approvals::project_key(&loaded.root),
            );
        }
        Ok(Session {
            id,
            cwd,
            root: loaded.root.clone(),
            agent,
            model,
            auto_route: None,
            model_spec,
            system,
            base_system,
            env_block,
            claude_instructions: String::new(),
            date_note: None,
            today: Arc::new(prompt::today),
            instruction,
            tools,
            messages,
            seqs,
            metadata,
            said_marks: said_marks
                .into_iter()
                .map(|(seq, (mark, _))| (seq, mark))
                .collect(),
            window_sources,
            typed: None,
            ran_with,
            usage,
            unbilled,
            title,
            last_prompt_tokens: 0,
            compaction_skipped: false,
            agent_changed_files: false,
            compact: Default::default(),
            gate,
            own_rules,
            shell,
            limits: config.tool_output,
            client: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(30))
                .build()?,
            ws: Arc::default(),
            store: store.map(Arc::new),
            stored,
            interrupted: Arc::default(),
            input_schemas: Default::default(),
            title_task: None,
            title_pending: None,
            loaded: loaded.clone(),
            parent: opts.parent,
            depth: 0,
            todos,
            todos_seq,
            applied_todos: None,
            skills,
            jobs: {
                // The session's own config decides what its commands may
                // pass through; what any config marked a credential stays
                // removed.
                let jobs = tool::shell::Jobs::default();
                let mut policy = crate::child_env::current();
                let own = crate::child_env::Policy::from_config(config);
                policy.known.extend(own.known);
                policy.pass = own.pass;
                jobs.set_env_policy(Some(policy));
                // The session's own config's sandbox settings.
                jobs.set_sandbox(Some(config.sandbox.clone()));
                jobs
            },
            questioner: opts.questioner,
            mcp: opts.mcp.unwrap_or_else(crate::mcp::Mcp::empty),
            format: {
                let f = crate::format::Formatter::new(
                    config.formatter.as_ref(),
                    loaded.root.clone(),
                    loaded.root.clone(),
                );
                f.enabled().then(|| Arc::new(f))
            },
            lsp,
            turn: Turn {
                asker,
                declined,
                approved,
                stopped: None,
                refusals: Default::default(),
                offered: Vec::new(),
                schemas: Vec::new(),
                renamed: Default::default(),
                retry_scale: 1.0,
                resume_failures: 0,
                resume_due: None,
                observed: false,
                searches: Arc::new(AtomicU32::new(0)),
                step_limit: None,
            },
            shared: Shared {
                seen,
                stale: false,
                holder: format!("{}-{}", std::process::id(), new_id()),
                wait: true,
            },
            media_tools: [tool::image_generate::offered(config), false],
            bus: None,
            bus_tools,
            bus_as_self: false,
            bus_reads: Default::default(),
            relayed_turn: None,
            answered: Default::default(),
            relayed_limit: Default::default(),
            relayed_awaited: Default::default(),
            bus_place: None,
            unattended: false,
            non_interactive: false,
            cut_off: None,
            bus_task: None,
            bus_repo: None,
            tailbus_cancelled: Default::default(),
            tailbus_server: crate::tailbus_peer::server_name(
                loaded.config.tailbus,
                &loaded.config.mcp.servers,
            ),
            search_fallback: None,
            claude_fell_back: Default::default(),
            claude_turn: Arc::default(),
            claude_adopt: false,
            claude_history_urgent: false,
            step_limit_asks: false,
            max_steps: None,
            permission_mode: None,
            auto_cell: Arc::default(),
            auto_ctx: Arc::new(Mutex::new(crate::auto_mode::Context {
                said,
                ..Default::default()
            })),
            provider_search: None,
        })
    }

    /// Put the session on the local bus (or take it off): its bus tools are
    /// offered from the next step. A subagent never is.
    /// Whether the model is offered the tool `name` of Telchar's own.
    pub(crate) fn offers(&self, name: &str) -> bool {
        self.tools.iter().any(|t| t.name() == name)
    }

    pub fn set_bus(&mut self, bus: Option<crate::bus::Bus>) {
        if self.parent.is_some() {
            return;
        }
        self.tools.retain(|t| !t.is_bus());
        if bus.is_some() {
            self.tools.extend(self.bus_tools.iter().copied());
        }
        self.bus = bus;
    }

    pub fn bus(&self) -> Option<&crate::bus::Bus> {
        self.bus.as_ref()
    }

    /// Its bus tools act only while the bus member is on this session: in
    /// the UI, one member follows the tab shown, and is held by a tab whose
    /// turn runs (#512), so a turn in another tab meanwhile would send, wait
    /// or acknowledge as that tab's session. Such a call is refused,
    /// saying why, as is one while the member is moving between sessions
    /// (#518); `bus_peers` still answers.
    pub fn bus_only_as_self(&mut self) {
        self.bus_as_self = true;
    }

    /// The line Telchar writes first in the frame of each request this
    /// session takes from the bus: where a headless agent's request runs
    /// (its repository, worktree, branch and folder, D110), so the
    /// request's own text can't tell the model another.
    pub fn set_bus_place(&mut self, place: Option<String>) {
        self.bus_place = place;
    }

    /// The answer to a request this session couldn't finish. Where nobody
    /// attends it, a missing Claude Code says where to set it up (D114).
    fn request_failed(&self, e: &anyhow::Error) -> String {
        let e = format!("{e:#}");
        let e = match telchar_ai::claude_agent::unattended(&e) {
            Some(t) if self.unattended => t.to_string(),
            _ => e,
        };
        format!("The session couldn't finish this request: {e}")
    }

    /// Mark the session as one nobody attends (a headless agent). Its
    /// answers to requests say when a turn stopped at the step limit, and
    /// on Claude Code's own tools the limit is Claude Code's `--max-turns`
    /// (D117).
    pub fn set_unattended(&mut self, unattended: bool) {
        self.unattended = unattended;
    }

    /// Mark the session as one whose turns nobody reads as they stream
    /// (`telchar run`, an automation's run), as Claude Code's
    /// non-interactive sessions: a response cut off with text and no tool
    /// calls is continued from where it stopped, a few times, before the
    /// turn ends with the error (#525).
    pub fn set_non_interactive(&mut self, non_interactive: bool) {
        self.non_interactive = non_interactive;
    }

    /// Whether a response cut off with text and no tool calls is continued
    /// (#525): where nobody reads the turn as it streams, and in a subagent
    /// whatever its session, as Claude Code.
    fn continues_cut_off(&self) -> bool {
        self.non_interactive || self.unattended || self.parent.is_some()
    }

    /// The worktree (`task`) the requests this session takes from the bus
    /// run in (D110), and its repository when it isn't the agent's
    /// default: a turn stopped at the step limit says to send a follow-up
    /// with them (D117).
    pub fn set_bus_follow_up(&mut self, task: Option<String>, repo: Option<String>) {
        self.bus_task = task;
        self.bus_repo = repo;
    }

    /// The most steps a turn takes: the agent's `steps`, or
    /// [`DEFAULT_MAX_STEPS`]; at least 1.
    pub fn step_limit(&self) -> u32 {
        self.agent.steps.unwrap_or(DEFAULT_MAX_STEPS).max(1)
    }

    /// The step limit the latest turn stopped at, if it did (D117, D120):
    /// its summary step ran, or Claude Code stopped at its `--max-turns`.
    /// The front end says so: a headless agent's answer, `telchar run`'s
    /// exit code 3, ACP's `max_turn_requests`, a subagent's
    /// `state="step_limit"`. A turn's background commands' continuations
    /// keep it; only a new turn clears it.
    pub fn stopped_at_step_limit(&self) -> Option<u32> {
        self.turn.step_limit
    }

    /// The session's permission gate (a clone sharing its approvals and
    /// asker), for checks made outside a turn, such as `bus_receive`.
    pub fn gate_for_bus(&self) -> Gate {
        self.gate.clone()
    }

    /// The MCP server this process is on tailbus through, if it is.
    pub fn tailbus_server(&self) -> Option<&str> {
        self.tailbus_server.as_deref()
    }

    /// Put this session on tailbus through MCP server `server` (or take it
    /// off): its runtime-only tools are hidden from the model, and requests
    /// are answered through it. Set from the environment at the start.
    pub fn set_tailbus_server(&mut self, server: Option<String>) {
        self.tailbus_server = server;
    }

    /// The MCP servers this session reaches.
    pub fn mcp(&self) -> &Arc<crate::mcp::Mcp> {
        &self.mcp
    }

    /// Whether this session takes `m`, a tailbus request, from its sender
    /// (D91): the `tailbus_receive` rule for the sender's address, asked
    /// about when it asks. `Err` says why not.
    pub fn tailbus_allows(
        &self,
        m: &crate::tailbus_peer::Incoming,
    ) -> std::result::Result<(), String> {
        let req = crate::permission::Request {
            action: "tailbus_receive".into(),
            resources: vec![m.from.clone()],
            save: crate::permission::literal_saves(std::slice::from_ref(&m.from)),
            title: format!(
                "Take a request from {}: {}",
                m.from,
                m.body.lines().next().unwrap_or("")
            ),
            access: None,
        };
        self.gate.set_origin(Some(m.from.clone()));
        let r = tokio::task::block_in_place(|| self.gate.assert_receive(&req));
        self.gate.set_origin(None);
        r.map_err(|e| e.to_string())
    }

    /// The billing label this session's model goes to tailbus with
    /// ([`crate::tailbus_peer::billing`]).
    pub fn tailbus_billing(&self) -> String {
        let local = self
            .loaded
            .config
            .providers
            .get(&self.model.provider_id)
            .map(|p| p.is_local(&self.model.provider.base_url))
            .unwrap_or_else(|| crate::config::is_local_url(&self.model.provider.base_url));
        let saved = crate::auth::entry(&self.model.provider_id);
        let kind = saved
            .as_ref()
            .and_then(|e| e.get("type"))
            .and_then(serde_json::Value::as_str);
        crate::tailbus_peer::billing(&self.model.provider_id, local, kind)
    }

    /// A model's successful MCP call `name`: each message a transport takes
    /// it as a reply to ([`crate::relayed::mcp_answers`]: the running
    /// turn's transport, for its message, and a built-in transport whose
    /// replies may answer any of its messages) is answered, on that
    /// transport (#346).
    fn note_mcp_reply(&self, name: &str, input: &serde_json::Value) {
        let Some(t) = self.mcp.tool(name) else { return };
        let call = crate::relayed::McpCall {
            server: &t.server,
            tool: &t.remote,
            args: input,
        };
        for (transport, id) in crate::relayed::mcp_answers(self.relayed_turn.as_ref(), self, &call)
        {
            self.note_relayed_answer(transport, &id);
        }
    }

    /// A turn for a message from another agent, over any transport
    /// (#336): `turn`'s prompt (its transport's frame), recorded as the
    /// words [`crate::relayed::Turn::said`] says it is, each permission
    /// prompt in it naming the sender, and the turn marked as `turn`'s
    /// while it runs. The transport answers it after
    /// ([`Session::relayed_owed`]).
    ///
    /// A message that came [`crate::relayed::MAX_HOPS`] or more along its
    /// chain of requests starts no turn (D125): the sink is told, and the
    /// error is the answer its sender gets. The front end checks this
    /// before (with [`crate::relayed::refuse_arrival`]) and so never gets
    /// here with one.
    pub async fn prompt_relayed(
        &mut self,
        turn: &crate::relayed::Turn,
        sink: &mut dyn Sink,
    ) -> Result<()> {
        if let Some(why) = self.refused_on_arrival(turn, sink) {
            return Err(anyhow::anyhow!(why));
        }
        let g = self.relayed(turn);
        g.0.prompt_from(Origin::Engine, turn.prompt(), vec![], sink)
            .await
    }

    /// Mark the turn about to run as `turn`'s, until the guard returned
    /// drops: when the turn ends, or when it is dropped partway (a
    /// headless agent's request called off), so no later turn inherits
    /// the marker or the sender on its permission prompts.
    ///
    /// The turn counts towards the limit on turns from other agents
    /// ([`crate::relayed::Limit`], D125).
    fn relayed(&mut self, turn: &crate::relayed::Turn) -> RelayedTurn<'_> {
        self.relayed_limit.start();
        self.gate.set_origin(Some(turn.from().to_string()));
        self.relayed_turn = Some(turn.clone());
        RelayedTurn(self)
    }

    /// The messages from other agents this session answered, on every
    /// transport: a handle sharing the session's set. A transport's own
    /// reply tool takes one before the turn and records the answer its
    /// model sends with [`crate::relayed::Answered::insert`], so the turn's
    /// final text isn't sent as a second answer.
    pub fn answers(&self) -> crate::relayed::Answered {
        self.answered.clone()
    }

    /// Record the messages this session answers in `answered`: one a front
    /// end shares between the sessions it shows over one transport (the UI
    /// on tailbus), so what one answered isn't answered again, as the UI
    /// closes, say (#397).
    pub fn set_answers(&mut self, answered: crate::relayed::Answered) {
        self.answered = answered;
    }

    /// Take message `id` on `transport` as answered (its model replied to
    /// it, or its sender cancelled it): `false` when it was already.
    pub fn note_relayed_answer(&self, transport: &dyn crate::relayed::Transport, id: &str) -> bool {
        self.answered.insert(transport, id)
    }

    /// Why `turn` starts no turn, when its transport carried a hop count of
    /// [`crate::relayed::MAX_HOPS`] or more (D125): the sink is told, and
    /// the answer its sender gets is returned.
    fn refused_on_arrival(
        &self,
        turn: &crate::relayed::Turn,
        sink: &mut dyn Sink,
    ) -> Option<String> {
        let why = crate::relayed::arrival_refusal(turn.counted().then_some(turn.hop()))?;
        sink.notice(&crate::relayed::arrival_line(turn.from(), turn.hop()));
        Some(why)
    }

    /// The limit on turns other agents' messages start in this session
    /// (D125): a handle, for the front end to ask before it starts one
    /// ([`crate::relayed::Limit::wait`]). Every turn
    /// [`Session::prompt_relayed`] or [`Session::prompt_from_bus`] runs
    /// counts; the person's own never do.
    pub fn relayed_limit(&self) -> crate::relayed::Limit {
        self.relayed_limit.clone()
    }

    /// Count this session's turns from other agents with `limit`: one a
    /// headless agent shares between the sessions its requests run in, so
    /// the agent as a whole is held to the rate, or a test's, with its own
    /// clock.
    pub fn set_relayed_limit(&mut self, limit: crate::relayed::Limit) {
        self.relayed_limit = limit;
    }

    /// The requests this session sent to other agents and waits to hear
    /// back about (#397): a handle, for the front end to ask whether a
    /// response is the session's own ([`crate::relayed::own_response`]),
    /// which the cap on messages waiting never turns away.
    pub fn relayed_awaited(&self) -> crate::relayed::Awaited {
        self.relayed_awaited.clone()
    }

    /// Record this session's requests in `awaited`: one a front end shares
    /// between the sessions it shows over one transport (the UI on
    /// tailbus, whose responses go to whichever session is shown).
    pub fn set_relayed_awaited(&mut self, awaited: crate::relayed::Awaited) {
        self.relayed_awaited = awaited;
    }

    /// The running turn, when a local bus message started it.
    fn bus_turn(&self) -> Option<&crate::relayed::Turn> {
        self.relayed_turn
            .as_ref()
            .filter(|t| t.by(&crate::bus::Transport))
    }

    /// Whether `turn`'s sender still waits for an answer: it was a request
    /// and nothing answered it yet.
    pub fn relayed_owed(&self, turn: &crate::relayed::Turn) -> bool {
        self.answered.owed(turn)
    }

    /// Take `turn`'s message as answered: `false` when it was already.
    pub fn relayed_answered(&self, turn: &crate::relayed::Turn) -> bool {
        self.answered.answer(turn)
    }

    /// A turn for `m`, a message from another agent over tailbus (D91): its
    /// text framed as data ([`crate::tailbus_peer::framed`]), each
    /// permission prompt in it saying who asked, and a request always
    /// answered: when the model doesn't reply to it itself, its final text
    /// goes back (or why the turn failed).
    pub async fn prompt_from_tailbus(
        &mut self,
        m: &crate::tailbus_peer::Incoming,
        sink: &mut dyn Sink,
    ) -> Result<()> {
        // tailbus carries no hop count: the turn is at UNCOUNTED_HOP, and a
        // request it sends on, over any transport, goes on from there
        // (D125).
        let request = m.kind == crate::tailbus_peer::Kind::Request;
        let turn = crate::relayed::Turn::new(
            &crate::tailbus_peer::Transport,
            &m.id,
            &m.from,
            &crate::tailbus_peer::framed(m),
            request,
            None,
        );
        if let Some(why) = self.refused_on_arrival(&turn, sink) {
            if self.answered.owed(&turn) {
                self.answer_tailbus(m, &why).await;
            }
            return Ok(());
        }
        let g = self.relayed(&turn);
        let mut r =
            g.0.prompt_from(Origin::Engine, turn.prompt(), vec![], sink)
                .await;
        // Claude Code's background agents the turn started keep the request
        // open until they end, as a local bus request's do (D109): their
        // asks still reach its sender, the answer is what the turn their
        // reports start says, and the sender gets progress notes saying
        // why it waits.
        if r.is_ok() && request {
            let client =
                g.0.tailbus_server
                    .as_deref()
                    .and_then(|n| g.0.mcp.client(n));
            let m2 = m.clone();
            let mut waiting = move |n: usize| {
                let Some(c) = client.clone() else { return };
                let args = crate::tailbus_peer::progress_args(&m2, &crate::bus::waiting_note(n));
                tokio::spawn(async move {
                    let _ = c.call_raw("msg_send", args).await;
                });
            };
            r = g.0.settle_claude(sink, &mut waiting).await;
        }
        drop(g);
        if self.answered.owed(&turn) {
            let body = match &r {
                Ok(()) if self.stopped().is_some() => crate::tailbus_peer::STOPPED.to_string(),
                r => self.relayed_answer_body(r),
            };
            self.answer_tailbus(m, &body).await;
        }
        r
    }

    /// What a request from another agent is answered with when its turn
    /// didn't answer it, over any transport: the turn's final text, after
    /// D117's line when a headless agent's turn stopped at the step limit,
    /// or why the turn failed.
    fn relayed_answer_body(&self, r: &Result<()>) -> String {
        match r {
            Ok(()) => {
                let a = self.last_answer();
                // A headless agent's turn stopped at the step limit says
                // so first, in Telchar's words (D117).
                let stopped = self.turn.step_limit.filter(|_| self.unattended).map(|n| {
                    crate::agent_requests::step_limit_line(
                        n,
                        self.bus_task.as_deref(),
                        self.bus_repo.as_deref(),
                    )
                });
                match stopped {
                    Some(line) if a.trim().is_empty() => line,
                    Some(line) => format!("{line}\n\n{a}"),
                    None if a.trim().is_empty() => {
                        "(The session finished without an answer.)".to_string()
                    }
                    None => a,
                }
            }
            Err(e) => self.request_failed(e),
        }
    }

    /// Take tailbus request `id` as answered, so nothing more is sent for
    /// it (its sender cancelled it).
    pub fn mark_tailbus_answered(&mut self, id: &str) {
        self.note_relayed_answer(&crate::tailbus_peer::Transport, id);
    }

    /// The set of cancelled tailbus requests, for a front end to add to
    /// while a turn runs: none of them is answered.
    pub fn tailbus_cancelled(&self) -> Arc<std::sync::Mutex<std::collections::HashSet<String>>> {
        self.tailbus_cancelled.clone()
    }

    /// Answer tailbus request `m` with `body`, once.
    pub async fn answer_tailbus(&mut self, m: &crate::tailbus_peer::Incoming, body: &str) {
        if self.tailbus_cancelled.lock().unwrap().contains(&m.id)
            || !self.note_relayed_answer(&crate::tailbus_peer::Transport, &m.id)
        {
            return;
        }
        if let Some(c) = self
            .tailbus_server
            .as_deref()
            .and_then(|n| self.mcp.client(n))
        {
            let body = cap_body(body);
            let _ = c
                .call_raw("msg_send", crate::tailbus_peer::answer_args(m, &body))
                .await;
        }
    }

    /// A turn for a message from another session: its text framed as data
    /// ([`crate::bus::framed`]), every permission prompt in it saying who
    /// asked (an "always" answer kept for this session only), and a request
    /// that the turn didn't answer with `bus_send` answered with the turn's
    /// final text, or its error.
    pub async fn prompt_from_bus(
        &mut self,
        m: &crate::bus::Message,
        sink: &mut dyn Sink,
    ) -> Result<()> {
        let turn = crate::relayed::Turn::new(
            &crate::bus::Transport,
            &m.id,
            &m.from_name,
            &crate::bus::framed_at(m, self.bus_place.as_deref()),
            m.kind == crate::bus::Kind::Request,
            Some(m.hop),
        );
        // Too far along its chain: no turn, and a request is answered at
        // once (D125).
        if let Some(why) = self.refused_on_arrival(&turn, sink) {
            if self.answered.owed(&turn) {
                if let Some(bus) = &self.bus {
                    let _ = bus
                        .send(
                            "",
                            crate::bus::Kind::Response,
                            &why,
                            Some(&m.id),
                            crate::relayed::answer_hop(m.hop),
                        )
                        .await;
                }
                self.answered.answer(&turn);
            }
            return Ok(());
        }
        let g = self.relayed(&turn);
        let mut r =
            g.0.prompt_from(Origin::Engine, turn.prompt(), vec![], sink)
                .await;
        // Claude Code's background agents the turn started keep the request
        // open until they end, so their asks still reach its sender and the
        // answer is what the turn their reports start says (D109, Q2). The
        // sender is told why it waits.
        if r.is_ok() && m.kind == crate::bus::Kind::Request {
            let (bus, id, hop) = (g.0.bus.clone(), m.id.clone(), m.hop);
            let mut waiting = move |n: usize| {
                let Some(bus) = bus.clone() else {
                    return;
                };
                let (id, note) = (id.clone(), crate::bus::waiting_note(n));
                tokio::spawn(async move {
                    let _ = bus
                        .send("", crate::bus::Kind::Progress, &note, Some(&id), hop)
                        .await;
                });
            };
            r = g.0.settle_claude(sink, &mut waiting).await;
        }
        drop(g);
        if self.answered.owed(&turn) {
            let body = self.relayed_answer_body(&r);
            if let Some(bus) = &self.bus {
                let body = cap_body(&body);
                let _ = bus
                    .send("", crate::bus::Kind::Response, &body, Some(&m.id), m.hop)
                    .await;
            }
            self.answered.answer(&turn);
        }
        r
    }

    /// A bus tool's call.
    async fn run_bus(&mut self, tool: Tool, input: &serde_json::Value) -> (String, bool) {
        use crate::bus::Kind;
        use tool::bus as tb;
        let Some(member) = self.bus.clone() else {
            return ("This session isn't on the bus.".into(), true);
        };
        if self.bus_as_self && tool != Tool::BusPeers && !member.speaks_as(&self.id) {
            return (crate::bus::NOT_ON_BUS_NOW.into(), true);
        }
        // Its calls go only as this session: one the member moved away
        // from meanwhile, or is moving away from, is refused as it's
        // queued, so nothing goes out as another tab's session (#518).
        let bus = if self.bus_as_self {
            member.as_session(&self.id)
        } else {
            member.clone()
        };
        match tool {
            // With this session's own name first (#406). In the UI the
            // one member follows the tab shown, so a tab it isn't on now
            // is told it has no name, never the shown tab's: the member is
            // checked after the list came, and the name is the entry with
            // this session's id. A headless agent's request sessions and a
            // run never move: their name is the member's.
            Tool::BusPeers => match bus.peers().await {
                Ok(p) => {
                    let text = if self.bus_as_self {
                        let on = if member.speaks_as(&self.id) {
                            tb::OnBus::Yes { fallback: None }
                        } else {
                            tb::OnBus::NotNow
                        };
                        tb::describe_peers_for(&self.id, on, &p)
                    } else {
                        let name = bus.name();
                        let on = tb::OnBus::Yes {
                            fallback: name.as_deref(),
                        };
                        tb::describe_peers_for(&bus.session(), on, &p)
                    };
                    (text, false)
                }
                Err(e) => (format!("The bus didn't answer: {e}"), true),
            },
            // Read here, a response or progress note is handled: it
            // starts no turn of its own (#407).
            Tool::BusInbox => match tb::inbox_id(input) {
                // One message's state now (#408).
                Some(id) => match bus.message_state(id).await {
                    Ok(st) => (tb::describe_status(&st), false),
                    Err(e) => (e, true),
                },
                None => match bus
                    .read_inbox(&self.bus_reads.mine(), tb::INBOX_TAKES)
                    .await
                {
                    Ok(read) => {
                        for id in &read.taken {
                            self.bus_reads.hold(&member, &self.id, id);
                        }
                        (tb::describe_read_inbox(&read), false)
                    }
                    Err(e) if e == crate::bus::NOT_ON_BUS_NOW => (e, true),
                    Err(e) => (format!("The bus didn't answer: {e}"), true),
                },
            },
            Tool::BusWait => {
                let secs = tb::wait_secs(input);
                let re = input
                    .get("reply_to")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty());
                // Only a reply to a request this session sent, unless it
                // names one (#410); taken once the model has it.
                let mine = self.bus_reads.mine();
                match bus.wait_mine(Duration::from_secs(secs), re, &mine).await {
                    Some(m) => {
                        self.bus_reads.hold(&member, &self.id, &m.id);
                        (tb::describe_message(&m), false)
                    }
                    None => (format!("No reply arrived in {secs} seconds."), false),
                }
            }
            Tool::BusCancel => {
                let Some(id) = input
                    .get("reply_to")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return (
                        "bus_cancel needs reply_to: the id of the request to call off".into(),
                        true,
                    );
                };
                // Gated like sending: the same action, on the request.
                if let Err(e) = self.allowed(tb::SEND, id, format!("Call off request {id}")) {
                    return (e, true);
                }
                match bus.cancel(id).await {
                    Ok(()) => (
                        format!("Called off request {id}: it won't be answered. A headless agent serving it stops where it is (nothing it did is undone); one that hadn't started it drops it."),
                        false,
                    ),
                    Err(e) => (e, true),
                }
            }
            Tool::BusSend => {
                let s = match tb::parse_send(input) {
                    Ok(s) => s,
                    Err(e) => return (e, true),
                };
                // A request sent from a turn another agent's message
                // started, over any transport, is one hop further along its
                // chain (D125); one from the person's own turn starts a
                // chain. Too far along, it is refused here, before anything
                // is asked or sent.
                let hop = self
                    .relayed_turn
                    .as_ref()
                    .map_or(0, |t| t.hop_of(s.kind == Kind::Request));
                if s.kind == Kind::Request {
                    if let Some(why) = crate::relayed::send_refusal(hop) {
                        return (why, true);
                    }
                }
                // The recipient: a request's `to`, or the sender of the
                // request a reply belongs to.
                // Only a turn the bus started: one another transport started
                // has no sender here.
                let to = match (&s.kind, self.bus_turn()) {
                    (Kind::Request, _) => s.to.clone(),
                    (_, Some(t)) => t
                        .reply_target(s.reply_to.as_deref())
                        .map_or_else(|| s.to.clone(), str::to_string),
                    _ => s.to.clone(),
                };
                // A repository or worktree (D110) goes only to a headless
                // agent that lists repositories, and must be one of its:
                // checked before anything is sent.
                let mut repo_wire = None;
                let mut repo_name = None;
                if s.repo.is_some() || s.task.is_some() {
                    let peers = match bus.peers().await {
                        Ok(p) => p,
                        Err(e) => return (format!("The bus didn't answer: {e}"), true),
                    };
                    let Some(peer) = peers.iter().find(|p| p.name == s.to) else {
                        return (
                            format!(
                                "{} isn't on the bus now, so its repositories can't be checked: nothing was sent. See bus_peers.",
                                s.to
                            ),
                            true,
                        );
                    };
                    if peer.repositories.is_empty() {
                        return (
                            format!(
                                "{} lists no repositories, so a request to it can't name a repo or task (it works in its own workspace, or runs an older Telchar): nothing was sent. Send it without them.",
                                peer.name
                            ),
                            true,
                        );
                    }
                    if let Some(r) = &s.repo {
                        match tb::match_repo(peer, r, &self.cwd, dirs::home_dir().as_deref()) {
                            Ok((wire, name)) => {
                                repo_wire = Some(wire);
                                repo_name = Some(name);
                            }
                            Err(e) => return (format!("{e}. Nothing was sent."), true),
                        }
                    }
                }
                let mut title = format!(
                    "Send a {} to {}",
                    s.kind.as_str(),
                    if to.is_empty() {
                        "a session"
                    } else {
                        to.as_str()
                    }
                );
                match (&repo_name, &s.task) {
                    (Some(r), Some(t)) => title.push_str(&format!(", for {r}, worktree {t}")),
                    (Some(r), None) => title.push_str(&format!(", for {r}")),
                    (None, Some(t)) => title.push_str(&format!(", worktree {t}")),
                    (None, None) => {}
                }
                let resource = if to.is_empty() {
                    "*".to_string()
                } else {
                    to.clone()
                };
                // A response or progress note on the request this turn
                // serves, to its sender (naming no one else), goes where
                // the turn's answer goes with no check anyway: judged as in
                // Build mode, never by auto mode's classifier (#457, D113
                // amended).
                let own_reply = s.kind != Kind::Request
                    && s.repo.is_none()
                    && s.task.is_none()
                    && self.bus_turn().is_some_and(|t| {
                        t.reply_owed()
                            && t.reply_target(s.reply_to.as_deref()).is_some()
                            && (s.to.is_empty() || s.to == t.from())
                    });
                let checked = if own_reply {
                    self.allowed_own_reply(tb::SEND, &resource, title)
                } else {
                    self.allowed(tb::SEND, &resource, title)
                };
                if let Err(e) = checked {
                    return (e, true);
                }
                let sent = if repo_wire.is_some() || s.task.is_some() {
                    bus.send_request(&s.to, &s.body, hop, repo_wire.as_deref(), s.task.as_deref())
                        .await
                } else {
                    bus.send(&s.to, s.kind, &s.body, s.reply_to.as_deref(), hop)
                        .await
                };
                match sent {
                    Ok(sent) => {
                        if s.kind == Kind::Request {
                            for v in &sent {
                                if let Some(id) = v["id"].as_str() {
                                    self.bus_reads.sent(&member, &self.id, id);
                                }
                            }
                        }
                        if s.kind == Kind::Response {
                            if let Some(r) = &s.reply_to {
                                self.note_relayed_answer(&crate::bus::Transport, r);
                            }
                        }
                        let lines: Vec<String> = sent
                            .iter()
                            .map(|v| {
                                format!(
                                    "Sent {} {} to {}: {}",
                                    s.kind.as_str(),
                                    v["id"].as_str().unwrap_or(""),
                                    v["to"].as_str().unwrap_or(""),
                                    if v["delivered"].as_bool() == Some(true) {
                                        "delivered"
                                    } else {
                                        "stored until that session opens"
                                    }
                                )
                            })
                            .collect();
                        let mut out = lines.join("\n");
                        if s.kind == Kind::Request {
                            out.push_str("\nWait for the answer with bus_wait (reply_to the id above), or carry on and it will arrive as a message.");
                        }
                        // The status above is a snapshot (#408), when the
                        // model can look it up.
                        use crate::relayed::Transport as _;
                        if let Some(lookup) = crate::bus::Transport.state_lookup(self) {
                            out.push('\n');
                            out.push_str(&crate::relayed::sent_note(&lookup));
                        }
                        (out, false)
                    }
                    Err(e) => (e, true),
                }
            }
            _ => (String::new(), true),
        }
    }

    /// Whether a turn waits while another process runs one in this session
    /// (the default), or fails at once with [`store::Busy`] (the automation
    /// scheduler, which defers the run instead).
    pub fn set_wait_for_turn(&mut self, wait: bool) {
        self.shared.wait = wait;
    }

    /// Take the session's turn lease, so one turn runs at a time across
    /// every process sharing the store, then pick up records another
    /// process appended since this session last looked (an automation run
    /// sent to it, a turn from another window).
    async fn take_turn(&mut self, sink: &mut dyn Sink) -> Result<Option<store::TurnLease>> {
        // Requests to headless agents sent from now on are this turn's: a
        // stopped turn calls off its own (D101). Counted only where a stop
        // does that, the UI's tabs, so a headless agent's member doesn't
        // remember every session it served (#520).
        if let (Some(b), true) = (&self.bus, self.bus_as_self) {
            b.begin_turn(&self.id);
        }
        let Some(path) = self.store.as_ref().and_then(|s| s.path()) else {
            return Ok(None);
        };
        let lease = store::TurnLease::acquire(
            &path,
            &self.id,
            &self.shared.holder,
            self.shared.wait,
            || sink.notice("Waiting for a turn running in this session elsewhere to finish"),
        )
        .await?;
        let st = self.store.as_ref().expect("checked above").clone();
        if self.stored {
            let last = st.last_seq(&self.id)?;
            let info = st.get(&self.id)?;
            // The history this session had, unchanged at the head of the
            // one read now (another process only added to it): what
            // compaction measured and held for it still applies.
            let mut kept_prefix = true;
            let moved_on = self.shared.stale || last > self.shared.seen;
            if moved_on {
                let entries = st.entries(&self.id)?;
                let (history, window_sources) =
                    store::history_sourced(&entries, Some(&self.model_spec));
                let (seqs, messages): (Vec<_>, Vec<_>) = history.into_iter().unzip();
                kept_prefix = messages.get(..self.messages.len()) == Some(&self.messages[..]);
                self.messages = messages;
                self.seqs = seqs;
                self.window_sources = window_sources;
                // The metadata plugins' prompt hooks kept with the other
                // process's prompts, for the context hook (#341).
                self.metadata = stored_metadata(&entries);
                // Another process moved the conversation on: its marked
                // words are what auto mode's classifier reads (D113).
                let marks = crate::auto_mode::marks(&entries);
                self.auto_ctx.lock().unwrap().said = crate::auto_mode::said_in(&self.seqs, &marks);
                self.said_marks = marks
                    .into_iter()
                    .map(|(seq, (mark, _))| (seq, mark))
                    .collect();
                self.ran_with = last_step_model(&entries);
                self.instruction = crate::instruction_state::fold(&entries);
                // The list another process applied, or an undo went back
                // to, is the session's, and the panels show it (#370,
                // #379): the one a session opened on the same log starts
                // with.
                let current =
                    tool::todo::current(tool::todo::stored(&entries), &self.messages, &self.seqs);
                let (todos, seq) = current.map_or((Vec::new(), None), |c| (c.todos, c.seq));
                self.todos_seq = seq;
                if todos != self.todos {
                    self.todos = todos;
                    sink.todos(&self.todos);
                }
                if let Some(info) = &info {
                    self.unbilled = stored_unbilled(&st, &self.id, &info.usage);
                    self.usage = info.usage;
                }
                self.shared.seen = last;
                self.shared.stale = false;
            }
            // What another process changes without a record (#341): a
            // rename (a plugin's, another window's) and the session's own
            // permission rules.
            if let Some(t) = info.and_then(|i| i.title) {
                self.title = Some(t);
            }
            // None stored is nothing to take (a failed read too); a stored
            // empty list is a clear made elsewhere.
            if let Ok(Some(own)) = st.permissions(&self.id) {
                if own != self.permissions() {
                    self.apply_own_rules(own);
                }
            }
            // Another process compacted, undid or rewrote the history: a
            // size measured, or a summary held, for the one this session
            // had no longer applies, as in a session just opened. Last, so
            // a held summary's cost counts on the usage just read.
            if moved_on && !kept_prefix {
                self.reset_cycle();
            }
        }
        Ok(Some(lease))
    }

    /// Take what a step dropped part way streamed into the history (see
    /// [`Streamed`]): recorded already unless the session had no store
    /// then, and already in the history when a reload picked it up.
    fn take_interrupted(&mut self) -> Result<()> {
        let Some((message, seq)) = self.interrupted.lock().ok().and_then(|mut s| s.take()) else {
            return Ok(());
        };
        match seq {
            None => self.push(message),
            Some(_) if self.seqs.contains(&seq) => Ok(()),
            Some(n) => {
                if n != self.shared.seen + 1 {
                    self.shared.stale = true;
                }
                self.shared.seen = self.shared.seen.max(n);
                self.messages.push(message);
                self.seqs.push(seq);
                Ok(())
            }
        }
    }

    /// The effort update a variant switch since the history last ran makes
    /// (OpenCode lowers its `model-switched` message the same way): on the
    /// same model, from one effort variant (or the default) to another.
    /// Routes that take it natively keep the request's top-level effort,
    /// and with it the cached prefix, as it was; the others drop it and
    /// send the new effort. Other switches (another model, or a variant
    /// that is not an effort name) make none.
    pub fn effort_switch(&self) -> Option<Message> {
        if self.messages.is_empty() {
            return None;
        }
        let (from_model, from) = crate::config::split_variant(self.ran_with.as_deref()?);
        let (to_model, to) = crate::config::split_variant(&self.model_spec);
        let effort = |v: Option<&str>| match v {
            None | Some("default") => Some(None),
            Some(v) if EFFORTS.contains(&v) => Some(Some(v.to_string())),
            Some(_) => None,
        };
        let (effort, previous) = (effort(to)?, effort(from)?);
        (from_model == to_model && effort != previous).then(|| Message {
            role: Role::System,
            parts: vec![Part::Effort { effort, previous }],
        })
    }

    /// Whether the session's rules (and saved approvals) allow `action` on
    /// `resource` without asking.
    pub fn allows(&self, action: &str, resource: &str) -> bool {
        self.gate.allows(action, &[resource.to_string()])
    }

    /// The session's own permission rules (OpenCode's
    /// `Session.permissions`).
    pub fn permissions(&self) -> Vec<Rule> {
        let all = &self.agent.permissions;
        all[all.len() - self.own_rules..]
            .iter()
            .cloned()
            .map(|mut r| {
                r.builtin = false;
                r
            })
            .collect()
    }

    /// Replace the session's own permission rules (OpenCode's
    /// `Session.setPermissions`): kept with the session, inherited by the
    /// children it starts, copied by forks, and in force from the next
    /// request. They only restrict: like a built-in agent's rules, they
    /// never loosen a configured, built-in or policy rule.
    pub fn set_permissions(&mut self, rules: Vec<Rule>) -> Result<()> {
        if let Some(st) = &self.store {
            st.set_meta(
                &self.id,
                crate::store::PERMISSIONS_META,
                Some(&serde_json::to_string(&rules)?),
            )?;
        }
        self.apply_own_rules(rules);
        Ok(())
    }

    /// Make `rules` the session's own rules in force, after the agent's.
    fn apply_own_rules(&mut self, rules: Vec<Rule>) {
        let keep = self.agent.permissions.len() - self.own_rules;
        self.agent.permissions.truncate(keep);
        self.own_rules = rules.len();
        self.agent
            .permissions
            .extend(rules.into_iter().map(Rule::into_own));
        let mut gate_rules = self.agent.permissions.clone();
        crate::permission::scope_tool_output(&mut gate_rules, &self.id);
        crate::plugin::plan::scope_to_root(
            &self.agent.id,
            &mut gate_rules,
            &self.root,
            &crate::plugin::plan::directory(),
        );
        self.gate.set_rules(gate_rules);
    }

    /// Store the effort update of a variant switch, if there was one.
    fn note_effort_switch(&mut self) -> Result<()> {
        if let Some(m) = self.effort_switch() {
            self.push(m)?;
        }
        self.ran_with = Some(self.model_spec.clone());
        Ok(())
    }

    /// A step of `model` the provider billed nothing for, priced now when
    /// its context passes one of the catalog's context tiers (OpenCode
    /// prices every step at the tier it reaches): it then counts as
    /// billed at that price. Other steps are priced later, together.
    fn price_step(&self, model: &str, mut usage: Usage) -> Usage {
        if usage.cost.is_none() {
            usage.cost = self.loaded.config.tier_price(model, &usage);
        }
        usage
    }

    /// Add one call's usage to the session's: to the unbilled part too
    /// when the provider reported no billed cost for it.
    fn count_usage(&mut self, usage: &Usage) {
        add(&mut self.usage, usage);
        if usage.cost.is_none() {
            add(&mut self.unbilled, usage);
        }
    }

    /// Store the session's usage, with its unbilled part beside it.
    fn save_usage(&self, st: &Store) {
        let _ = st.set_usage(&self.id, &self.usage);
        if let Ok(json) = serde_json::to_string(&self.unbilled) {
            let _ = st.set_meta(&self.id, UNBILLED_META, Some(&json));
        }
    }

    /// What the session has spent: the cost providers billed, and the
    /// tokens of the steps they billed nothing for, to price. A session
    /// mixing both (a model switch, a provider billing some calls only)
    /// counts each part, also after a reload.
    pub fn spend(&self) -> crate::stats::Spend {
        crate::stats::Spend {
            billed: self.usage.cost,
            unbilled: self.unbilled,
        }
    }

    /// Save a message (creating the session row on first use) and keep it in memory.
    /// An assistant message's provider state is stamped with the model
    /// that made it (see [`scope_provider_state`]).
    fn push(&mut self, mut message: Message) -> Result<()> {
        if message.role == Role::Assistant {
            let model = crate::config::split_variant(&self.model_spec).0.to_string();
            stamp_model(&mut message.parts, &model);
        }
        let seq = self.record(&Record::Message {
            message: message.clone(),
        })?;
        self.messages.push(message);
        self.seqs.push(seq);
        Ok(())
    }

    /// [`Session::push`] for a step's tool results, with the todo list a
    /// call of the step applied ([`Record::Todos`], #379) in the same
    /// transaction: a reader sees both or neither.
    fn push_results(&mut self, message: Message) -> Result<()> {
        let Some(todos) = self.applied_todos.take() else {
            return self.push(message);
        };
        if self.store.is_none() {
            return self.push(message);
        }
        self.ensure_stored()?;
        let st = self.store.as_ref().expect("checked above");
        let (seq, with) = st.append_kept(
            &self.id,
            &Record::Message {
                message: message.clone(),
            },
            |seq| Record::Todos {
                seq,
                todos: tool::todo::to_stored(&todos),
            },
        )?;
        if seq != self.shared.seen + 1 {
            self.shared.stale = true;
        }
        self.shared.seen = with;
        self.messages.push(message);
        self.seqs.push(Some(seq));
        self.todos_seq = Some(seq);
        Ok(())
    }

    /// Before a compaction replaces the history: a list read from the
    /// history (a session stored before Telchar kept its list, #379) is
    /// stored now, kept with the message of the call that wrote it, so a
    /// session opened again, or one taking the turn back, still has it
    /// once the call is gone.
    pub(super) fn keep_todos_from_history(&mut self) -> Result<()> {
        if self.todos_seq.is_some() || self.todos.is_empty() || !self.stored {
            return Ok(());
        }
        let Some(st) = &self.store else {
            return Ok(());
        };
        let Some(w) = tool::todo::latest(&self.messages).filter(|w| w.todos == self.todos) else {
            return Ok(());
        };
        let Some(seq) = self.source(w.at) else {
            return Ok(());
        };
        let at = st.append(
            &self.id,
            &Record::Todos {
                seq,
                todos: tool::todo::to_stored(&self.todos),
            },
        )?;
        if at != self.shared.seen + 1 {
            self.shared.stale = true;
        }
        self.shared.seen = at;
        self.todos_seq = Some(seq);
        Ok(())
    }

    /// Add imported context ([`Record::Import`], see [`crate::context`]) to
    /// this session, whatever it holds already (decision 1 of the context
    /// import design): recorded, and in the history as one user-role
    /// message from now on. Nothing is sent until the next prompt. A turn
    /// snapshot goes first, so undo removes the import alone. Call it
    /// between turns.
    pub fn import_context(&mut self, record: Record) -> Result<Option<i64>> {
        let Record::Import { text, media, .. } = &record else {
            return Err(anyhow!("not an import record"));
        };
        let message = store::import_message(text, media);
        if self.parent.is_none()
            && self.store.is_some()
            && self.loaded.config.snapshots.unwrap_or(true)
        {
            if let Some(snaps) = Snapshots::for_project(&self.root) {
                if let Ok(tree) = snaps.begin(&self.id) {
                    self.record(&Record::Snapshot { tree })?;
                }
            }
        }
        let seq = self.record(&record)?;
        self.messages.push(message);
        self.seqs.push(seq);
        Ok(seq)
    }

    /// Run `command` as the user (OpenCode's `Session.shell`, `!command` at
    /// the prompt): no permission check and no model call. When it ends, its
    /// notification joins the history for the model's next step (see
    /// [`crate::user_shell`]). The command outlives a dropped call, and
    /// then records its notification itself; one that cannot start is
    /// recorded as such before the error.
    pub async fn shell(&mut self, command: &str) -> Result<crate::user_shell::Ran> {
        use crate::user_shell as us;
        let started = tool::shell::start_user(
            &self.shell,
            &self.id,
            &self.cwd,
            command,
            &self.jobs,
            self.limits,
        )
        .await;
        let handle = match started {
            Ok((_, h)) => h,
            Err(e) => {
                self.push(Message::user(us::failed(command, &e)))?;
                return Err(anyhow!(e));
            }
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        let path = self.store.as_ref().and_then(|s| s.path());
        let (id, stored) = (self.id.clone(), self.stored);
        tokio::spawn(async move {
            let Ok(run) = handle.await else {
                return;
            };
            let text = us::notification(&run);
            if let Err((_, text)) = tx.send((run, text)) {
                if let Some(st) = path.filter(|_| stored).and_then(|p| Store::open(&p).ok()) {
                    let message = Message::user(text);
                    let _ = st.append(&id, &Record::Message { message });
                }
            }
        });
        let (run, text) = rx
            .await
            .map_err(|_| anyhow!("the command {command:?} could not be waited on"))?;
        self.push(Message::user(text.clone()))?;
        Ok(us::ran(&run, text))
    }

    /// The content of the skills `text` mentions (see
    /// [`crate::skill_mention`]), asked for like the skill tool's: fails
    /// for one the rules deny or the user refuses.
    fn mentioned_skills(&self, text: &str) -> Result<Vec<String>> {
        use crate::skill_mention as sm;
        let mentioned = sm::mentions(text, &self.skills, &self.cwd);
        for m in &mentioned {
            if self
                .gate
                .assert_not_denied("skill", std::slice::from_ref(&m.skill))
                .is_err()
            {
                return Err(sm::NotFound {
                    skill: m.skill.clone(),
                }
                .into());
            }
        }
        for m in &mentioned {
            let title = format!("Load the {} skill", m.skill);
            self.allowed("skill", &m.skill, title)
                .map_err(|e| anyhow!(e))?;
        }
        Ok(sm::contents(&mentioned, &self.skills))
    }

    /// Activate skill `id` on its own (OpenCode's `Session.skill`): its raw
    /// content joins the session for the model's next step, without a model
    /// call. Fails with [`crate::skill_mention::NotFound`] for a skill that
    /// is not available or that the rules deny, writing nothing.
    pub fn activate_skill(&mut self, id: &str) -> Result<()> {
        let skill = self
            .skills
            .iter()
            .find(|s| s.id == id)
            .filter(|_| {
                self.gate
                    .assert_not_denied("skill", &[id.to_string()])
                    .is_ok()
            })
            .ok_or_else(|| crate::skill_mention::NotFound { skill: id.into() })?;
        let text = skill.content.clone();
        self.push(Message::user(text))
    }

    /// A call as it runs: the name called, the name of the offered tool it
    /// reaches (another harness's name for an offered tool, see
    /// [`tool::input_repair::alias`]), the session's name for that tool (a
    /// context hook may have renamed it), and its input repaired against
    /// the schema it was offered with.
    fn repair_call(
        &self,
        name: String,
        input: serde_json::Value,
    ) -> (String, String, String, serde_json::Value) {
        // The name it was offered under: its own, or the one another
        // harness's name stands for (only a tool offered as itself, so an
        // alias never reaches a renamed or hidden tool).
        let offered = tool::input_repair::alias(&name, &self.turn.offered)
            .map_or_else(|| name.clone(), str::to_string);
        let ran = self
            .turn
            .renamed
            .get(&offered)
            .cloned()
            .unwrap_or_else(|| offered.clone());
        // Code Mode's input is trivial; the calls it makes are repaired.
        let schema = self
            .turn
            .schemas
            .iter()
            .find(|(n, _)| *n == offered && ran != crate::codemode::TOOL)
            .map(|(_, s)| s);
        let input = match schema {
            Some(s) if runner::invalid_json(&input).is_none() => {
                tool::input_repair::repair(&input, s)
            }
            _ => input,
        };
        (name, offered, ran, input)
    }

    /// The name a tool that runs as `ran` was offered under this step, if
    /// it was offered: a hook's rename reaches only these, so never a tool
    /// the agent's rules deny outright or a context hook removed.
    fn offered_as(&self, ran: &str) -> Option<String> {
        self.turn
            .offered
            .iter()
            .find(|o| self.turn.renamed.get(*o).map_or(o.as_str(), String::as_str) == ran)
            .cloned()
    }

    /// Check a call's `input` against the input schema of the tool as
    /// offered (OpenCode decodes it before the tool runs): `None` when it
    /// is valid, with the properties a closed object does not name
    /// dropped, or else the error the model gets to call again with.
    /// Code Mode's `execute` checks its own input; the calls its program
    /// makes are checked as they run.
    fn check_input(
        &self,
        offered: &str,
        ran: &str,
        input: &mut serde_json::Value,
    ) -> Option<String> {
        if ran == crate::codemode::TOOL {
            return None;
        }
        let (_, schema) = self.turn.schemas.iter().find(|(n, _)| n == offered)?;
        match self.input_schemas.check(offered, schema, input) {
            Ok(checked) => {
                *input = checked;
                None
            }
            Err(e) => Some(e),
        }
    }

    /// After a step's tool results: the instruction files its reads bring
    /// in (see [`crate::nearby`]).
    fn give_nearby_instructions(&mut self, sink: &mut dyn Sink) -> Result<()> {
        let n = self.messages.len();
        if n < 2 {
            return Ok(());
        }
        let texts = crate::nearby::after_step(
            &self.cwd,
            &self.root,
            &self.messages[n - 2],
            &self.messages[n - 1],
            &self.messages,
            &|names| self.gate.allows("read", names),
        );
        for text in texts {
            if let Some(paths) = crate::nearby::paths_of(&text) {
                sink.instructions(&paths);
            }
            self.push(Message::user(text))?;
        }
        Ok(())
    }

    /// The store sequence number of each of [`Session::messages`] (`None`
    /// for a checkpoint): a message's id, as a fork boundary takes it.
    /// The session that ran this one, for a subagent's session.
    pub fn parent(&self) -> Option<&str> {
        self.parent.as_deref()
    }

    pub fn seqs(&self) -> &[Option<i64>] {
        &self.seqs
    }

    /// The index of the message [`Session::todos`] goes after in a replay
    /// of [`Session::messages`]: the one with the result of the call that
    /// applied it (#379); `None` when it isn't in the history.
    pub fn todos_after(&self) -> Option<usize> {
        match self.todos_seq {
            // A native window's copy stands for the stored message it
            // copies, when the window says which (#340).
            Some(seq) => (0..self.messages.len()).rposition(|i| self.source(i) == Some(seq)),
            // Read from the history (a session stored before Telchar kept
            // the list): the call that wrote it.
            None => tool::todo::latest(&self.messages)
                .filter(|w| w.todos == self.todos)
                .map(|w| w.at),
        }
    }

    /// The mark Telchar recorded with each stored prompt saying whose
    /// words it is (D113: `user` or `bus`), by the store sequence number
    /// of its message (as [`Session::seqs`] gives it). Kept with the
    /// history, so asking reads nothing from the store. Empty for a
    /// session not stored; a prompt stored before marks existed has none.
    /// A reload reads each prompt with its mark
    /// ([`crate::relayed::stored`]), so a frame the user typed shows as
    /// typed.
    pub fn said_marks(&self) -> &std::collections::HashMap<i64, String> {
        &self.said_marks
    }

    /// The stored message each of [`Session::messages`] stands for, for
    /// reading what was recorded with it ([`Session::said_marks`]): its
    /// own sequence number ([`Session::seqs`]), or for a copy a provider's
    /// native compaction kept in its window, which has none there, the
    /// stored message it copies (#340). `None` for a summary, the
    /// provider's own items and a window recorded before Telchar kept its
    /// sources. Only for reading such records: a message's id (a fork
    /// boundary, an undo point, where an artifact was made) is its
    /// [`Session::seqs`] entry.
    pub fn sources(&self) -> Vec<Option<i64>> {
        (0..self.messages.len()).map(|i| self.source(i)).collect()
    }

    /// [`Session::sources`] for message `i`.
    pub(crate) fn source(&self, i: usize) -> Option<i64> {
        self.seqs
            .get(i)
            .copied()
            .flatten()
            .or_else(|| self.window_sources.get(i).copied().flatten())
    }

    /// Whether this session has been in the store: it has once something
    /// was sent, even if it was deleted since.
    pub fn stored(&self) -> bool {
        self.stored
    }

    /// The newest record this session has in its store (0 with none):
    /// its stored history up to here is what a remote snapshot shows.
    pub fn stored_seq(&self) -> i64 {
        self.store
            .as_ref()
            .filter(|_| self.stored)
            .and_then(|st| st.last_seq(&self.id).ok())
            .unwrap_or(0)
    }

    /// Give the session another id (a host that names its sessions itself
    /// before the first record is written). The rule letting it read its own
    /// saved tool output moves to the new id's directory: assigning
    /// [`Session::id`] directly leaves it on the generated one, so reading
    /// that output asks for `external_directory`. A browser attached under
    /// the new id grants its rules here too (see [`crate::plugin::browser`]).
    pub fn set_id(&mut self, id: impl Into<String>) {
        let id = id.into();
        self.gate.rescope_tool_output(&self.id, &id);
        // Its shared folder follows its id, unless it reads its root's.
        if self.gate.bucket_owner() == Some(self.id.as_str()) {
            self.gate.set_bucket(&id);
        }
        // Browser grants follow the session's id.
        self.gate.set_granted(Some(
            crate::plugin::browser::Browsers::global().grants_for(&id),
        ));
        self.id = id;
    }

    /// The "always" approvals given in this session, shared with it.
    pub fn approvals(&self) -> crate::permission::Approvals {
        self.gate.approvals()
    }

    /// Keep `approvals` (from an earlier copy of this session, before it
    /// was reloaded) in force here; later ones join them.
    pub fn share_approvals(&mut self, approvals: crate::permission::Approvals) {
        self.gate.share_approvals(approvals);
    }

    /// Replace who answers this session's permission requests.
    pub fn set_asker(&mut self, asker: Arc<dyn crate::permission::Asker>) {
        self.gate.set_asker(watch(
            asker.clone(),
            &self.turn.declined,
            &self.turn.approved,
        ));
        self.turn.asker = asker;
    }

    /// Assume the provider runs `tool` as its web search (or none),
    /// instead of judging by its base URL: for tests whose local server
    /// stands in for a first-party API.
    #[doc(hidden)]
    pub fn set_provider_search(&mut self, tool: Option<&'static str>) {
        self.provider_search = Some(tool);
    }

    /// Scale the waits between retried model calls (tests use a tiny factor).
    pub fn set_retry_scale(&mut self, scale: f64) {
        self.turn.retry_scale = scale;
    }

    /// Why the last turn stopped before the model finished, if it did: the
    /// user declined a tool call or dismissed a question.
    pub fn stopped(&self) -> Option<&'static str> {
        self.turn.stopped
    }

    /// Record a command and its result as a user/assistant exchange (used by
    /// native commands such as `/review`), so later turns can refer to it.
    pub fn append_exchange(&mut self, user: &str, assistant: &str, usage: &Usage) -> Result<()> {
        self.push(Message::user(user))?;
        self.push(Message {
            role: Role::Assistant,
            parts: vec![Part::text(assistant)],
        })?;
        self.count_usage(usage);
        // A title the store has (another process's rename, a plugin's)
        // wins, and is never written over with the one this session
        // opened with (#341); else this session's, or one made here.
        let stored_title = || {
            let st = self.store.as_ref()?;
            st.get(&self.id).ok().flatten()?.title
        };
        let untitled = match stored_title() {
            Some(t) => {
                self.title = Some(t);
                false
            }
            None => true,
        };
        if self.title.is_none() {
            self.title = Some(user.chars().take(60).collect());
        }
        if let Some(st) = &self.store {
            self.save_usage(st);
            if let (true, Some(t)) = (untitled, &self.title) {
                let _ = st.set_title(&self.id, t);
            }
        }
        Ok(())
    }

    /// Append a record, creating the session row on first use.
    fn record(&mut self, record: &Record) -> Result<Option<i64>> {
        if self.store.is_none() {
            return Ok(None);
        }
        self.ensure_stored()?;
        let s = self.store.as_ref().expect("checked above");
        let seq = s.append(&self.id, record)?;
        if seq != self.shared.seen + 1 {
            self.shared.stale = true;
        }
        self.shared.seen = seq;
        Ok(Some(seq))
    }

    /// Create the session's row in the store unless it has one.
    fn ensure_stored(&mut self) -> Result<()> {
        let Some(s) = &self.store else {
            return Ok(());
        };
        if !self.stored {
            let t = store::now();
            s.create(&Info {
                id: self.id.clone(),
                directory: self.cwd.display().to_string(),
                title: self.title.clone(),
                agent: self.agent.id.clone(),
                model: self.model_spec.clone(),
                parent_id: self.parent.clone(),
                created: t,
                updated: t,
                usage: Usage::default(),
            })?;
            self.stored = true;
        }
        Ok(())
    }

    fn request(&self) -> (Request, std::collections::HashMap<String, String>) {
        self.request_for(crate::plugin::RequestKind::Primary)
    }

    /// A step's request: [`Session::request`] with its output fitted to
    /// the window. `/compact` on Claude Code's own tools sends the same
    /// (D119), so it runs in the process the turns did.
    pub(super) fn step_request(&self) -> (Request, std::collections::HashMap<String, String>) {
        let (mut req, renamed) = self.request();
        self.fit_output(&mut req);
        (req, renamed)
    }

    /// The request a `kind` model call starts from, after the plugins'
    /// context and request hooks, and the tools a context hook renamed
    /// (offered name, then the session's).
    fn request_for(
        &self,
        kind: crate::plugin::RequestKind,
    ) -> (Request, std::collections::HashMap<String, String>) {
        let plugins = crate::plugin::active();
        let config = &self.loaded.config;
        let mut req = self.base_request(&plugins);
        let mut renamed = std::collections::HashMap::new();
        if plugins.wants(config, crate::plugin::Hook::Context, &self.id) {
            use crate::plugin::{Context, ContextMessage};
            let mut ctx = Context {
                session_id: self.id.clone(),
                agent: self.agent.id.clone(),
                model: self.model_spec.clone(),
                kind,
                system: std::mem::take(&mut req.system),
                messages: self
                    .messages
                    .iter()
                    .zip(&self.seqs)
                    .map(|(m, seq)| ContextMessage {
                        message: m.clone(),
                        metadata: seq.and_then(|s| self.metadata.get(&s).cloned()),
                    })
                    .collect(),
                tools: req.tools.iter().map(Context::tool).collect(),
            };
            plugins.context(config, &mut ctx);
            req.system = ctx.system;
            // Metadata stays behind: it is never sent.
            let messages: Vec<Message> = ctx.messages.into_iter().map(|m| m.message).collect();
            req.messages = self.sendable_history(&messages);
            let known = std::mem::take(&mut req.tools);
            for t in ctx.tools {
                if !known.iter().any(|k| k.name == t.original) {
                    continue;
                }
                if t.name != t.original {
                    renamed.insert(t.name.clone(), t.original.clone());
                }
                req.tools.push(telchar_ai::ToolSpec {
                    name: t.name,
                    description: t.description,
                    parameters: t.parameters,
                    freeform: None,
                });
            }
        }
        plugins.request(config, &self.id, &mut req);
        if self.model.provider.protocol == telchar_ai::Protocol::ClaudeAgent {
            self.claude_context(kind, &mut req);
        }
        (req, renamed)
    }

    /// As in OpenCode, the output limit leaves the prompt its room in the
    /// window, so a long conversation is not rejected for asking for more
    /// than is left.
    ///
    /// Not on Claude Code (#257): it takes the limit when it starts, so a
    /// limit that shrank with each turn needed a new process each turn. It
    /// gets one fixed limit for the session, or none
    /// ([`Session::claude_output_limit`]).
    fn fit_output(&self, req: &mut Request) {
        if self.model.provider.protocol == telchar_ai::Protocol::ClaudeAgent {
            req.max_tokens = self.claude_output_limit();
            return;
        }
        if let (Some(window), Some(max)) = (self.model.context.filter(|w| *w > 0), req.max_tokens) {
            let size = self.measured_prompt().unwrap_or(compaction::Estimate {
                measured: 0,
                estimated: compaction::estimate_request(req),
            });
            let fitted = compaction::turn_output_limit(window, max, size);
            req.max_tokens = Some(fitted.min(max as u64) as u32);
        }
    }

    /// The output limit Claude Code is started with (#257): none unless
    /// the model's `limit.output` is configured, so Claude Code picks its
    /// own (a catalog's limit, different for each model, would restart the
    /// process at every model switch). A configured one is capped at the
    /// room compaction leaves in the window, so the prompt and the reply
    /// always fit; it is the same for every turn of the session.
    fn claude_output_limit(&self) -> Option<u32> {
        if !self.model.output_configured {
            return None;
        }
        let max = self.requested_output()?;
        let Some(window) = self.model.context.filter(|w| *w > 0) else {
            return Some(max);
        };
        let room = window - self.loaded.config.compaction.ceiling(window);
        Some(
            (max as u64)
                .min(room.max(compaction::OUTPUT_TOKEN_MIN))
                .min(u32::MAX as u64) as u32,
        )
    }

    /// On a Claude Agent model: apply the global `claude_agent` pool
    /// settings, and with `prewarm` on start this session's Claude Code
    /// process now, from the request its first step would send (see
    /// [`telchar_ai::claude_agent::Registry::prewarm`]). Skipped while
    /// plugins are enabled, since their hooks may change that request.
    fn claude_prewarm(&self) {
        if self.model.provider.protocol != telchar_ai::Protocol::ClaudeAgent {
            return;
        }
        let config = &self.loaded.config;
        let pool = config.claude_agent.pool();
        telchar_ai::claude_agent::global().set_pool(pool);
        let plugins = crate::plugin::active();
        if !pool.prewarm || plugins.enabled(config).next().is_some() {
            return;
        }
        let mut req = self.base_request(&plugins);
        self.claude_context(crate::plugin::RequestKind::Primary, &mut req);
        self.fit_output(&mut req);
        self.auto_route
            .as_ref()
            .unwrap_or(&self.model)
            .provider
            .prewarm(&req);
    }

    /// What a Claude Agent request carries beside the conversation
    /// (OpenCode's session and instruction hooks for the provider): its
    /// kind, a fork's source, the agent's own prompt as its role,
    /// Telchar's instructions (Claude Code's own prompt replaces
    /// Telchar's base prompt, and it writes the date and environment
    /// itself), the tool calls that were stopped rather than run, and the
    /// session's folder.
    pub(crate) fn claude_context(&self, kind: crate::plugin::RequestKind, req: &mut Request) {
        use telchar_ai::claude_agent as ca;
        req.headers
            .push((ca::KIND_HEADER.into(), kind.name().into()));
        if kind == crate::plugin::RequestKind::Primary {
            let origin = self
                .store
                .as_ref()
                .and_then(|st| st.meta(&self.id, crate::fork::ORIGIN_META).ok().flatten())
                .and_then(|o| serde_json::from_str::<crate::fork::Origin>(&o).ok());
            if let Some(o) = origin {
                req.headers.push((ca::FORK_HEADER.into(), o.session));
            }
        }
        let mut instructions = self.claude_instructions.clone();
        // What plugins appended to the system prompt.
        if let Some(extra) = req.system.strip_prefix(self.system.as_str()) {
            let extra = extra.trim_start_matches('\n');
            if !extra.is_empty() {
                if !instructions.is_empty() {
                    instructions.push_str("\n\n");
                }
                instructions.push_str(extra);
            }
        }
        let o = &mut req.options;
        o.set(
            ca::AGENT_OPTION,
            self.agent.system.clone().unwrap_or_default().into(),
        );
        o.set(ca::INSTRUCTIONS_OPTION, instructions.into());
        o.set(ca::ABORTED_OPTION, aborted_calls(&req.messages).into());
        o.set(ca::DIRECTORY_OPTION, self.cwd.display().to_string().into());
        // Whose tools Claude Code runs (D96); only a session's own
        // requests run its own.
        if kind == crate::plugin::RequestKind::Primary && self.claude_own_tools() {
            let keep: Vec<serde_json::Value> = req
                .tools
                .iter()
                .filter(|t| crate::providers::claude_agent::kept_with_own_tools(&t.name))
                .map(|t| t.name.clone().into())
                .collect();
            let o = &mut req.options;
            o.set(ca::TOOLS_OPTION, ca::OWN_TOOLS.into());
            o.set(ca::KEEP_OPTION, keep.into());
            // Only this agent's own workspace and worktrees are open in
            // the agents' folder (#282), whatever agents there are.
            // And the sessions' buckets (D105): every other session's
            // can't even be read; this one's shared folder can.
            let mut protected = crate::agents::claude_protected(crate::host::protected_paths());
            protected.extend(crate::session_bucket::private_entries(
                &crate::session_bucket::root(),
                self.gate.bucket_owner(),
            ));
            o.set(ca::PROTECTED_OPTION, protected.into());
            o.set(
                ca::READ_ONLY_OPTION,
                crate::providers::claude_agent::read_only_run().into(),
            );
            if self.claude_adopt {
                o.set(ca::ADOPT_OPTION, true.into());
            }
            // The mode Telchar chose is Claude Code's (D113); without one,
            // Claude Code's own settings decide.
            if let Some(m) = self.permission_mode.filter(|m| m.settable()) {
                o.set(ca::PERMISSION_MODE_OPTION, m.claude().into());
            }
            // Claude Code runs its own loop, which Telchar's steps don't
            // count: a step limit is its `--max-turns`, a headless agent's
            // (D117) or one that was set, `telchar run --max-steps` or the
            // agent's `steps` (D120). Without one there is none, as in its
            // own terminal. Constant for the session, so it never restarts
            // Claude Code (#257).
            if let Some(n) = self.opted_step_limit() {
                o.set(ca::MAX_TURNS_OPTION, n.into());
            }
        }
    }

    /// The permission mode (D113): passed to Claude Code on its own
    /// tools, and accept edits checked in the gate. `None` leaves Claude
    /// Code's own settings to choose (Build on Telchar's tools).
    ///
    /// Auto mode on Telchar's own tools needs a classifier model: without
    /// one the mode stays as it was and `Err` says why (D113). On Claude
    /// Code's own tools (D96) the mode is Claude Code's, and Telchar's own
    /// tools beside them (MCP, the bus) are judged by Telchar's auto mode:
    /// its classifier, or a person when it has none. A subagent takes its
    /// session's ([`Session::pass_mode_to`]).
    pub fn set_permission_mode(
        &mut self,
        mode: Option<crate::permission_mode::Mode>,
    ) -> std::result::Result<(), String> {
        use crate::permission_mode::Mode;
        let claude = self.claude_own_tools();
        // With no mode of Telchar's, Claude Code's own settings may start
        // it in auto: then Telchar's tools are in auto too (#270).
        let auto = self.parent.is_none()
            && (mode == Some(Mode::Auto)
                || (mode.is_none() && claude && self.claude_reports_auto()));
        let judge = if !auto {
            None
        } else if claude {
            // Claude Code's auto mode: Telchar's judge, or a person.
            self.claude_recipe().map(|r| r.judge())
        } else {
            if let Some(why) = self.auto_unavailable() {
                return Err(why);
            }
            Some(self.auto_recipe()?.judge())
        };
        self.permission_mode = mode;
        let edits = mode == Some(Mode::AcceptEdits);
        self.gate
            .set_accept_edits(edits.then(|| self.gate_boundary()).flatten());
        // Auto mode on Telchar's own tools (D113): the classifier judges.
        // On Claude Code's own tools Claude Code's own auto mode decides on
        // its tools (relayed asks never reach this judge), and this one on
        // Telchar's own tools beside them.
        if self.parent.is_none() {
            if let Some(j) = &judge {
                j.entering();
            }
            self.gate.set_auto(judge);
        }
        Ok(())
    }

    /// Give a subagent's session this one's permission mode (D113): its
    /// gate is its own, so accept edits is set on it too, and it follows
    /// this session's auto mode, switching with it mid-turn, judged with
    /// this session's conversation and counts.
    fn pass_mode_to(&self, child: &mut Session) {
        let _ = child.set_permission_mode(self.permission_mode);
        let at = child.gate_boundary();
        let agent = child.agent.id.clone();
        child.gate.follow_auto(&self.gate, &agent, at);
    }

    /// Why auto mode isn't available in this session, or `None` when it
    /// is (D113): read-only, `autoMode.disable`, and on Telchar's own
    /// tools no classifier model.
    pub fn auto_unavailable(&self) -> Option<String> {
        use crate::permission_mode::{auto_unavailable, Route};
        let config = &self.loaded.config;
        let route = self.mode_route();
        let classifier = match route {
            Route::Telchar => {
                crate::auto_mode::classifier_spec(config, &self.model_spec, &self.model).err()
            }
            Route::ClaudeCode => None,
        };
        auto_unavailable(
            route,
            crate::permission::read_only(),
            crate::auto_mode::disabled(config),
            classifier.as_deref(),
        )
    }

    /// What makes this session's judge when auto mode is entered (D113),
    /// or why there is none. Reads only config: no request, no git.
    ///
    /// On Claude Code's own tools (D96) it judges Telchar's own tools
    /// beside Claude Code's: with `autoMode.model`, else the session's own
    /// model (a side call, never the session's Claude Code), and with no
    /// classifier (or `autoMode.disable`) by asking a person. A read-only
    /// run has none of Telchar's tools there, and no recipe.
    fn auto_recipe(&self) -> std::result::Result<AutoRecipe, String> {
        use crate::auto_mode as am;
        let claude = self.claude_own_tools();
        if claude && crate::permission::read_only() {
            return Err(crate::permission_mode::READ_ONLY_NO_AUTO.into());
        }
        let unavailable = self.auto_unavailable();
        if let (Some(why), false) = (&unavailable, claude) {
            return Err(why.clone());
        }
        let config = &self.loaded.config;
        let classifier = match unavailable {
            Some(why) => Err(why),
            None => am::classifier_spec(config, &self.model_spec, &self.model).and_then(|spec| {
                let model = if spec == self.model_spec {
                    self.model.clone()
                } else {
                    config.resolve_model(&spec).map_err(|e| format!("{e:#}"))?
                };
                Ok((spec, model))
            }),
        };
        if let (Err(why), false) = (&classifier, claude) {
            return Err(why.clone());
        }
        Ok(self.recipe_with(classifier))
    }

    /// A recipe for this session's judge with `classifier` (or why there
    /// is none, making a judge that asks a person).
    fn recipe_with(
        &self,
        classifier: std::result::Result<(String, crate::config::ModelRef), String>,
    ) -> AutoRecipe {
        use crate::auto_mode as am;
        AutoRecipe {
            session_model: self.model_spec.clone(),
            classifier,
            client: self.client.clone(),
            lists: am::Lists::of(self.loaded.config.auto_mode.as_ref()),
            state: am::state(&self.id),
            at: self.gate_boundary(),
            context: self.auto_ctx.clone(),
            cell: self.auto_cell.clone(),
        }
    }

    /// On Claude Code's own tools (D96), what judges Telchar's own tools
    /// in auto mode: `None` only in a read-only run, which offers none of
    /// them. Fails closed: with no classifier for any reason, a judge that
    /// asks a person, never no judge (#270).
    fn claude_recipe(&self) -> Option<AutoRecipe> {
        if crate::permission::read_only() {
            return None;
        }
        Some(
            self.auto_recipe()
                .unwrap_or_else(|why| self.recipe_with(Err(why))),
        )
    }

    /// Whether this session's Claude Code says it runs in auto mode (its
    /// `init` or a later status), whatever Telchar's mode.
    fn claude_reports_auto(&self) -> bool {
        crate::claude_agents::permission_mode(&self.id) == Some(crate::permission_mode::Mode::Auto)
    }

    /// Before a tool call runs: on Claude Code's own tools with no mode of
    /// Telchar's, a Claude Code its own settings put in auto puts
    /// Telchar's own tools in auto too, so none runs on the broad allows
    /// in between (#270). Only turns the judge on: a judge that stays
    /// after Claude Code left auto asks more, never less, until the mode
    /// is next set.
    fn follow_claude_auto(&mut self) {
        if self.permission_mode.is_some()
            || self.parent.is_some()
            || self.gate.auto().is_some()
            || !self.claude_own_tools()
            || !self.claude_reports_auto()
        {
            return;
        }
        if let Some(j) = self.claude_recipe().map(|r| r.judge()) {
            j.entering();
            self.gate.set_auto(Some(j));
        }
    }

    /// Bring what auto mode's classifier reads up to date: the
    /// instruction files and where the session works (the words are added
    /// as prompts are recorded).
    fn refresh_auto(&self) {
        let instructions = self
            .system
            .strip_prefix(&self.base_system)
            .unwrap_or("")
            .trim()
            .to_string();
        let mut ctx = self.auto_ctx.lock().unwrap();
        ctx.instructions = instructions;
        ctx.cwd = self.cwd.display().to_string();
    }

    /// Whether this session made its auto mode judge yet (tests: it is made
    /// only when auto mode is entered).
    #[doc(hidden)]
    pub fn auto_judge_made(&self) -> bool {
        self.auto_cell.lock().unwrap().is_some()
    }

    /// The words auto mode's classifier reads (tests).
    pub fn said(&self) -> Vec<crate::auto_mode::Said> {
        self.auto_ctx.lock().unwrap().said.clone()
    }

    /// A handle that switches this session's mode while a turn runs on it
    /// (D113: Build, Auto and accept edits switch at once): it shares the
    /// session's gate, and makes the judge only if Auto is entered.
    pub fn mode_switch(&mut self) -> ModeSwitch {
        let recipe = match (self.parent.is_none(), self.claude_own_tools()) {
            (false, _) => None,
            (true, true) => self.claude_recipe(),
            (true, false) => self.auto_recipe().ok(),
        };
        self.refresh_auto();
        ModeSwitch {
            gate: self.gate.clone(),
            edits: self.gate_boundary(),
            recipe,
            claude_read_only: self.claude_own_tools() && crate::permission::read_only(),
        }
    }

    /// Show auto mode's notices (blocks, a pause) and count what its
    /// classifier spent.
    fn auto_notices(&mut self, sink: &mut dyn Sink) {
        let Some(j) = self.gate.auto() else {
            return;
        };
        let state = j.state();
        for n in state.take_all() {
            sink.auto_notice(&n);
        }
        let usage = state.take_usage();
        let _ = self.count_side_call_for(j.spec().to_string(), usage);
    }

    /// The mode [`Session::set_permission_mode`] set.
    pub fn permission_mode(&self) -> Option<crate::permission_mode::Mode> {
        self.permission_mode
    }

    /// Whose checks this session's tool calls go through, for whether
    /// auto mode is available (D113).
    pub fn mode_route(&self) -> crate::permission_mode::Route {
        if self.claude_own_tools() {
            crate::permission_mode::Route::ClaudeCode
        } else {
            crate::permission_mode::Route::Telchar
        }
    }

    /// The root resources are named from, and the folder paths are
    /// inside the project under, for accept edits.
    fn gate_boundary(&self) -> Option<crate::permission::AcceptEdits> {
        let boundary = crate::tool::boundary_of(&self.root, &self.cwd)?;
        Some(crate::permission::AcceptEdits {
            root: self.root.clone(),
            cwd: self.cwd.clone(),
            boundary,
        })
    }

    /// Whether this session's model is Claude Code running its own tools
    /// (D96).
    pub fn claude_own_tools(&self) -> bool {
        self.model.provider.protocol == telchar_ai::Protocol::ClaudeAgent
            && !self
                .claude_fell_back
                .load(std::sync::atomic::Ordering::Relaxed)
            && crate::providers::claude_agent::own_tools(
                &self.loaded.config,
                &self.model.provider_id,
            )
    }

    /// Plugin tools this agent may use (hidden when its rules deny them).
    fn plugin_tools(&self, plugins: &crate::plugin::Registry) -> Vec<Arc<dyn crate::plugin::Tool>> {
        let rules = &self.agent.permissions;
        plugins
            .tools(&self.loaded.config)
            .into_iter()
            .filter(|t| {
                crate::permission::evaluate(t.name(), "*", rules) != crate::permission::Effect::Deny
            })
            // A name Telchar's own tools or intake checks use (D113).
            .filter(|t| !tool::reserved(t.name()))
            .collect()
    }

    fn base_request(&self, plugins: &crate::plugin::Registry) -> Request {
        let code = self.code_entries();
        Request {
            model: self
                .auto_route
                .as_ref()
                .unwrap_or(&self.model)
                .model_id
                .clone(),
            system: self.system_prompt(&code),
            messages: self.sendable_history(&self.messages),
            tools: self.tool_specs(plugins, &code),
            namespaces: Vec::new(),
            max_tokens: self.requested_output(),
            temperature: self.model.temperature,
            options: tool::websearch::budgeted(
                &tool::websearch::with_hosted(&self.model.options, self.search_plan()),
                self.model.provider.protocol,
                self.search_max(),
                self.searches_left(),
            ),
            body: self.model.body.clone(),
            cache: self.model.cache.clone(),
            // Stable for the session (a subagent shares its parent's), so
            // its requests reach the same cache.
            prompt_cache_key: Some(self.tag().cache_key),
            tool_choice: None,
            parallel_tool_calls: None,
            interaction: match self.parent {
                Some(_) => telchar_ai::Interaction::Subagent,
                None => telchar_ai::Interaction::Agent,
            },
            headers: self.tag().headers,
            headers_retry: false,
        }
    }

    /// Web search for the next request (D86): the provider's own search
    /// as a hosted tool where its first-party API runs one, else the local
    /// `websearch` tool, as the mode in effect says.
    pub fn search_plan(&self) -> tool::websearch::Plan {
        use tool::websearch::Mode;
        let p = &self.model.provider;
        let mut mode = tool::websearch::mode(&self.loaded.config.websearch);
        // The provider refused its search for this model: the built-in one.
        if mode == Mode::Provider && self.search_fallback.as_deref() == Some(&self.model_key()) {
            mode = Mode::Auto;
        }
        let provider_search = self
            .provider_search
            .unwrap_or_else(|| tool::websearch::provider_search(p.protocol, &p.base_url));
        tool::websearch::plan(mode, provider_search, p.protocol, &self.model.options)
    }

    /// The web searches a turn may run (D89); `None`: no limit.
    fn search_max(&self) -> Option<u32> {
        self.loaded.config.websearch.max_per_turn()
    }

    /// Whether this session's model can search at all: the local tool,
    /// the provider's search, or a search in the user's `hostedTools`.
    fn search_offered(&self) -> bool {
        let plan = self.search_plan();
        plan.local
            || plan.hosted.is_some()
            || self
                .model
                .options
                .get("hostedTools")
                .and_then(serde_json::Value::as_array)
                .is_some_and(|l| l.iter().any(tool::websearch::is_search_entry))
    }

    /// The web searches left in this turn (D89); `None`: no limit.
    fn searches_left(&self) -> Option<u32> {
        tool::websearch::remaining(&self.turn.searches, self.search_max())
    }

    /// Take one `websearch` call from the turn's budget (D89): `Err` with
    /// what the call returns instead when none is left.
    fn take_search(&self) -> std::result::Result<(), String> {
        tool::websearch::take(&self.turn.searches, self.search_max())
    }

    /// The current model as `provider/model`.
    fn model_key(&self) -> String {
        format!("{}/{}", self.model.provider_id, self.model.model_id)
    }

    /// What every model request of this session carries: its correlation
    /// headers and prompt cache key (see [`Tag`]).
    fn tag(&self) -> Tag {
        Tag::new(&self.id, self.parent.as_deref())
    }

    /// The model, with the plugins' HTTP hooks for a `kind` request when
    /// any plugin is enabled.
    fn model_for(&self, kind: crate::plugin::RequestKind) -> std::borrow::Cow<'_, ModelRef> {
        let scope = crate::plugin::RequestScope {
            session_id: self.id.clone(),
            agent: self.agent.id.clone(),
            model: self.model_spec.clone(),
            kind,
        };
        match crate::plugin::active().http_hooks(&self.loaded.config, scope) {
            Some(h) => {
                let mut m = self.auto_route.as_ref().unwrap_or(&self.model).clone();
                m.provider.hooks = Some(h);
                std::borrow::Cow::Owned(m)
            }
            None => std::borrow::Cow::Borrowed(self.auto_route.as_ref().unwrap_or(&self.model)),
        }
    }

    /// The system prompt: the base and the instruction baseline, Code Mode
    /// and MCP server instructions among them.
    fn system_prompt(&self, _code: &[crate::codemode::Entry]) -> String {
        self.system.clone()
    }

    /// The instruction sources, read fresh: most shared across sessions
    /// first (OpenCode's order), so the baseline stays a reusable cached
    /// prefix: the Code Mode catalog, MCP server instructions, references,
    /// skills, instruction files, then the date and environment, and the
    /// context a host attached.
    fn instruction_sources(&mut self) -> Result<crate::instruction_state::List> {
        let config = &self.loaded.config;
        let code = self.code_entries();
        let codemode = (!code.is_empty()).then(|| crate::codemode_catalog::inventory(&code));
        let mut lists = vec![
            crate::codemode_catalog::source(codemode, Some(crate::codemode_catalog::INLINE_BUDGET)),
            crate::mcp::instruction_source(&self.mcp_instructions(&code)),
        ];
        let references = crate::reference::configured(config, &self.root);
        crate::reference::refresh_in_background(references.clone());
        lists.push(crate::reference::source(&references));
        if self.tools.contains(&Tool::Skill) {
            self.skills = crate::skill::find(&self.cwd, &self.root, &config.skills);
            // A skill the agent's rules deny is not offered (its load would
            // be refused anyway).
            let gate = &self.gate;
            self.skills.retain(|s| {
                gate.assert_not_denied("skill", std::slice::from_ref(&s.id))
                    .is_ok()
            });
            lists.push(crate::skill::source(&self.skills));
        }
        let mut files = instructions::discover(
            &self.cwd,
            &self.root,
            &paths::config_dir(),
            &config.instructions,
        );
        if self.claude_own_tools() {
            // Claude Code reads its own CLAUDE.md files (D96).
            let home = dirs::home_dir().unwrap_or_else(|| std::path::PathBuf::from("/"));
            files.retain(|f| !instructions::loaded_by_claude_code(f, &self.cwd, &home));
        }
        lists.push(instructions::source(instructions::read(&files)));
        let today = self.today.clone();
        lists.push(prompt::builtin_sources(
            move || today(),
            self.env_block.clone(),
        ));
        let context = match &self.store {
            Some(st) => st.context(&self.id, true)?,
            None => Vec::new(),
        };
        lists.push(crate::instruction_state::context_sources(&context));
        Ok(crate::instruction_state::combine(lists)?)
    }

    /// Read the instruction sources and record what changed: the first
    /// time, the baseline; later, an update the model sees here as a system
    /// message. Then render the system prompt from the baseline. Fails while
    /// a source cannot be read and there is no baseline yet.
    fn observe_instructions(&mut self) -> Result<()> {
        use crate::instruction_state as is;
        let list = self.instruction_sources()?;
        let o = is::observe(&list, self.instruction.as_ref())?;
        // Files the agent may have written since the last look (its tools
        // ran, or its background jobs still run) are not the user's word:
        // a change to instruction files or skills is shown to the model as
        // attributed project content, not as a system update.
        let agent = std::mem::take(&mut self.agent_changed_files) || self.jobs.running() > 0;
        let (delta, files): (is::Delta, is::Delta) = o
            .delta
            .clone()
            .into_iter()
            .partition(|(k, _)| o.initial || !agent || !runner::agent_writable_source(k));
        if o.changed() {
            let text = if o.initial {
                is::update_text(&list, &o)?
            } else {
                is::render_update(&list, &o.previous, &delta)?
            };
            let note = is::render_update(&list, &o.previous, &files)?;
            let seq = self.record(&is::record(&o.delta, Some(text.clone()), o.initial))?;
            let at = seq.unwrap_or(0);
            match &mut self.instruction {
                Some(s) if !o.initial => {
                    s.current = o.current;
                    s.through = at;
                }
                _ => self.instruction = Some(is::State::baseline(at, o.current)),
            }
            if !text.is_empty() {
                self.messages.push(Message::system(text));
                self.seqs.push(seq);
            }
            if !note.is_empty() {
                self.push(Message::user(runner::agent_change_note(&note)))?;
            }
        }
        let initial = self
            .instruction
            .as_ref()
            .map(|s| s.initial.clone())
            .unwrap_or_default();
        let rendered = is::render_initial(&list, &initial)?;
        // On a local server the date goes before the history instead (see
        // `date_note`).
        let local = self.model.local;
        let is_note = |r: &is::Rendered| local && r.key == prompt::DATE_KEY;
        self.date_note = rendered.iter().find(|r| is_note(r)).map(|r| r.text.clone());
        let rest: Vec<is::Rendered> = rendered.iter().filter(|r| !is_note(r)).cloned().collect();
        let text = is::join(&rest);
        self.system = assemble_system(&self.base_system, &text);
        let own: Vec<is::Rendered> = rendered
            .into_iter()
            .filter(|r| !CLAUDE_WRITES.contains(&r.key.as_str()))
            .collect();
        let mut claude = is::join(&own);
        if self.agent.id == "plan" {
            if !claude.is_empty() {
                claude.push_str("\n\n");
            }
            claude.push_str(&agent::plan_reminder());
        }
        self.claude_instructions = claude;
        Ok(())
    }

    /// The model Copilot's Auto router picks for the next request, with its
    /// session token (see [`crate::providers::copilot_auto`]); `None` for
    /// any other model, or when nothing can serve.
    async fn route_auto(&self) -> Option<ModelRef> {
        use crate::providers::copilot_auto as auto;
        if !auto::is_auto(&self.model.provider_id, &self.model.model_id) {
            return None;
        }
        let kept = crate::providers::live::load(crate::providers::copilot::ID)?;
        let account = auto::Account::from_kept(&kept)?;
        let last =
            self.messages.iter().rev().find(|m| {
                m.role == Role::User && m.parts.iter().any(|p| matches!(p, Part::Text(_)))
            });
        let prompt = auto::Prompt {
            text: last
                .map(|m| {
                    m.parts
                        .iter()
                        .filter_map(|p| match p {
                            Part::Text(t) => Some(t.text.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default(),
            has_image: last.is_some_and(|m| {
                m.parts
                    .iter()
                    .any(|p| matches!(p, Part::Media(x) if x.mime.starts_with("image/")))
            }),
        };
        let now = crate::providers::oauth::now_ms() as i64;
        let pick = auto::resolve(
            &self.client,
            &self.model.provider,
            &self.id,
            false,
            &account,
            &prompt,
            now,
        )
        .await?;
        let spec = format!("{}/{}", crate::providers::copilot::ID, pick.model);
        let mut m = self.loaded.config.resolve_model(&spec).ok()?;
        if let Some(t) = auto::token(&self.id, &pick.model) {
            m.provider.headers.push((auto::TOKEN_HEADER.into(), t));
        }
        Some(m)
    }

    /// Save the Plan mode reminder the history lacks for this session's
    /// agent, if any (the plan plugin's; not for Claude Agent, whose
    /// instructions carry it).
    fn reconcile_plan(&mut self) -> Result<()> {
        if self.model.provider.protocol == telchar_ai::Protocol::ClaudeAgent
            || !crate::plugin::active().has(&self.loaded.config, crate::plugin::plan::ID)
        {
            return Ok(());
        }
        let dir = crate::plugin::plan::directory();
        match crate::plugin::plan::missing(&self.agent.id, &self.messages, &dir) {
            Some(text) => self.push(Message::user(text)),
            None => Ok(()),
        }
    }

    /// Set where the date the session is told comes from (tests pass a
    /// fixed one).
    #[doc(hidden)]
    pub fn set_today(&mut self, today: impl Fn() -> String + Send + Sync + 'static) {
        self.today = Arc::new(today);
    }

    /// `history` as a request sends it: the baseline's date first (see
    /// `date_note`), then the messages as the model sees them.
    pub(super) fn sendable_history(&self, history: &[Message]) -> Vec<Message> {
        let mut all = Vec::with_capacity(history.len() + 1);
        all.extend(self.date_note.clone().map(Message::system));
        all.extend_from_slice(history);
        scope_provider_state(&mut all, crate::config::split_variant(&self.model_spec).0);
        let xai = self.model.provider_id == "xai"
            || self.model.provider.base_url.contains("://api.x.ai/");
        crate::media::sendable_for(
            &runner::model_messages(&all),
            self.model.input.as_deref(),
            xai,
        )
    }

    /// Every tool offered to the model: built-in, MCP, resource, plugin,
    /// Code Mode and automation tools.
    fn tool_specs(
        &self,
        plugins: &crate::plugin::Registry,
        code: &[crate::codemode::Entry],
    ) -> Vec<telchar_ai::ToolSpec> {
        let automation = self
            .store
            .as_ref()
            .filter(|_| {
                crate::permission::evaluate(crate::automation::TOOL, "*", &self.agent.permissions)
                    != crate::permission::Effect::Deny
            })
            .map(|_| {
                let (description, parameters) = crate::automation::tool_spec();
                telchar_ai::ToolSpec {
                    name: crate::automation::TOOL.into(),
                    description,
                    parameters,
                    freeform: None,
                }
            });
        let media = [(
            tool::image_generate::NAME,
            tool::image_generate::spec as fn() -> _,
        )]
        .into_iter()
        .zip(self.media_tools)
        .filter(|((name, _), on)| {
            *on && crate::permission::evaluate(name, "*", &self.agent.permissions)
                != crate::permission::Effect::Deny
        })
        .map(|((name, spec), _)| {
            let (description, parameters) = spec();
            telchar_ai::ToolSpec {
                name: name.into(),
                description,
                parameters,
                freeform: None,
            }
        })
        .collect::<Vec<_>>();
        let execute = (!code.is_empty()).then(|| {
            let (description, parameters) = crate::codemode::spec();
            telchar_ai::ToolSpec {
                name: crate::codemode::TOOL.into(),
                description,
                parameters,
                // The program as raw text, for models that take it.
                freeform: Some(telchar_ai::Freeform::Text),
            }
        });
        let (mut hidden, inside) = self.placement();
        if !self.search_plan().local {
            hidden.push(Tool::Websearch);
        }
        // `webfetch` gives way to the `fetch` global only where there is
        // an `execute` to call it from.
        if execute.is_none() {
            hidden.retain(|t| *t != Tool::Webfetch);
        }
        self.tools
            .iter()
            .filter(|t| !hidden.contains(t) && !inside.contains(t))
            .map(|t| match t {
                Tool::Subagent => {
                    let (description, parameters) =
                        tool::subagent::spec(&agent::subagents(&self.loaded.config));
                    telchar_ai::ToolSpec {
                        name: t.name().into(),
                        description,
                        parameters,
                        freeform: None,
                    }
                }
                Tool::Skill => {
                    let (description, parameters) = crate::skill::tool_spec(&self.skills);
                    telchar_ai::ToolSpec {
                        name: t.name().into(),
                        description,
                        parameters,
                        freeform: None,
                    }
                }
                t => t.spec(&self.shell),
            })
            .chain(self.mcp_tools().into_iter().map(|t| telchar_ai::ToolSpec {
                name: t.name,
                description: t.description,
                parameters: t.schema,
                freeform: None,
            }))
            .chain(self.resource_tools())
            .chain(self.events_tools())
            .chain(
                self.plugin_tools(plugins)
                    .iter()
                    .map(|t| telchar_ai::ToolSpec {
                        name: t.name().to_string(),
                        description: t.description().to_string(),
                        parameters: t.parameters(),
                        freeform: None,
                    }),
            )
            .chain(execute)
            .chain(automation)
            .chain(media)
            .chain(self.artifact_offered().then(|| {
                let (description, parameters) = crate::artifact::spec();
                telchar_ai::ToolSpec {
                    name: crate::artifact::TOOL.into(),
                    description,
                    parameters,
                    freeform: None,
                }
            }))
            .map(|t| self.supported_freeform(t))
            .collect()
    }

    /// `t` advertising its freeform format only when the model accepts it
    /// (OpenCode's `capabilities.freeform`); otherwise the normal JSON
    /// tool. The tool itself stays offered either way.
    fn supported_freeform(&self, mut t: telchar_ai::ToolSpec) -> telchar_ai::ToolSpec {
        let supported = |f: &telchar_ai::Freeform| {
            self.model
                .freeform
                .as_ref()
                .is_some_and(|kinds| kinds.iter().any(|k| k == f.kind()))
        };
        if !t.freeform.as_ref().is_some_and(supported) {
            t.freeform = None;
        }
        t
    }

    /// The next prompt as its user typed it (the terminal's prompt, a
    /// client's or a phone's), when what the turn sends differs: the
    /// mentioned files, skills or command template joined in. Kept with
    /// the stored message for the phones (see [`Record::Typed`]); the next
    /// turn uses it, whether or not it sends a prompt.
    pub fn set_typed(&mut self, text: &str) {
        self.typed = Some(text.to_string());
    }

    /// The session whose bucket this one's agent reads (D105): its own, or
    /// for a subagent's its root session's.
    pub fn bucket_owner(&self) -> Option<&str> {
        self.gate.bucket_owner()
    }

    /// The user used this session (D105, D106): its bucket's clock moves
    /// on, when it has a bucket. Frontends call it for a person's prompt
    /// and for opening the session; an automation's turns never do.
    pub fn touch_bucket(&self) {
        if let Some(owner) = self.gate.bucket_owner() {
            crate::session_bucket::touch(owner);
        }
    }

    /// Whether the `artifact` tool is offered (D106): the agent has tools,
    /// the session a store (the bucket's index) and a bucket, and no rule
    /// denies it.
    pub fn artifact_offered(&self) -> bool {
        crate::artifact::offered(
            !self.tools.is_empty(),
            self.store.is_some(),
            self.gate.bucket_owner().is_some(),
            &self.agent.permissions,
        )
    }

    /// Session `owner`'s bucket and this session's store, for the bucket.
    fn bucket(&self) -> Option<(&crate::store::Store, &str)> {
        Some((self.store.as_ref()?, self.gate.bucket_owner()?))
    }

    /// The bucket's items now (D106), newest first.
    pub fn artifacts(&self) -> Vec<crate::artifact::Record> {
        match self.bucket() {
            Some((st, owner)) => {
                crate::artifact::list(st, &crate::session_bucket::Buckets::here(), owner)
            }
            None => vec![],
        }
    }

    /// Every item the bucket ever held, gone ones marked so, oldest first
    /// (D106): the cards of a transcript rebuilt from history.
    pub fn artifact_history(&self) -> Vec<crate::artifact::Record> {
        match self.bucket() {
            Some((st, owner)) => {
                crate::artifact::history(st, &crate::session_bucket::Buckets::here(), owner)
            }
            None => vec![],
        }
    }

    /// The bucket's items that went without the stream being told, each
    /// once (D106): checked now, so a file deleted since is among them.
    /// The turn's end tells its sink; a frontend may call this when it
    /// opens the session.
    pub fn removed_artifacts(&self) -> Vec<crate::artifact::Change> {
        match self.bucket() {
            Some((st, owner)) => {
                crate::artifact::take_removed(st, &crate::session_bucket::Buckets::here(), owner)
            }
            None => vec![],
        }
    }

    /// Run the `artifact` tool's call `call` (D106): the answer, whether
    /// it failed, and what it made.
    fn run_artifact(
        &mut self,
        call: &str,
        input: &serde_json::Value,
    ) -> (String, bool, Option<crate::artifact::Change>) {
        if let Err(e) = self.allowed(crate::artifact::TOOL, "*", "Make an artifact".into()) {
            return (e, true, None);
        }
        let ask = match crate::artifact::Ask::parse(&tool::repair(input)) {
            Ok(a) => a,
            Err(e) => return (e, true, None),
        };
        // The message holding the call is stored before the call runs: the
        // card goes there. A session not stored yet is stored now.
        if !self.stored && self.store.is_some() {
            return (
                "the artifact couldn't be kept: the session isn't stored".into(),
                true,
                None,
            );
        }
        let seq = self.seqs.last().copied().flatten();
        let Some((st, owner)) = self.bucket() else {
            return (
                "artifacts aren't available in this session".into(),
                true,
                None,
            );
        };
        let buckets = crate::session_bucket::Buckets::here();
        match crate::artifact::make(st, &buckets, owner, &self.id, &ask, seq, call) {
            Ok(change) => (
                crate::artifact::answer(change.record()),
                false,
                Some(change),
            ),
            Err(e) => (e, true, None),
        }
    }

    /// The files call `call` wrote, in the message last stored: the
    /// renderable ones are the bucket's items (D106).
    fn note_files(&self, paths: &[PathBuf], call: &str) -> Vec<crate::artifact::Change> {
        let Some((st, owner)) = self.bucket() else {
            return vec![];
        };
        if paths.is_empty() {
            return vec![];
        }
        let seq = self.seqs.last().copied().flatten();
        let buckets = crate::session_bucket::Buckets::here();
        paths
            .iter()
            .filter_map(|p| crate::artifact::note_file(st, &buckets, owner, &self.id, p, seq, call))
            .collect()
    }

    /// The shared files a prompt (stored as message `seq`) names (D105):
    /// their items are placed there (D106).
    fn name_shared(&self, text: &str, seq: i64) -> Vec<crate::artifact::Change> {
        match self.bucket() {
            Some((st, owner)) => crate::artifact::name_shared(
                st,
                &crate::session_bucket::Buckets::here(),
                owner,
                &self.id,
                text,
                seq,
            ),
            None => vec![],
        }
    }

    /// One user turn: runs steps until the model answers without tool calls.
    ///
    /// Boxed with an explicit `Send` bound: a subagent's turn runs inside its
    /// parent's, and naming the type breaks that recursive future.
    ///
    /// The text is the user's own: its `@skill` mentions are applied (see
    /// [`Origin`]). A prompt written by anything else goes through
    /// [`Session::prompt_from`] with [`Origin::Engine`].
    pub fn prompt<'a>(
        &'a mut self,
        text: &'a str,
        sink: &'a mut dyn Sink,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>> {
        Box::pin(self.prompt_inner(Origin::User, text, vec![], sink))
    }

    /// A user turn with images or PDFs attached after the text; the text is
    /// the user's own, as for [`Session::prompt`].
    pub fn prompt_with<'a>(
        &'a mut self,
        text: &'a str,
        media: Vec<telchar_ai::Media>,
        sink: &'a mut dyn Sink,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>> {
        let parts = media.into_iter().map(Part::Media).collect();
        Box::pin(self.prompt_inner(Origin::User, text, parts, sink))
    }

    /// A turn whose text comes from `origin`.
    pub fn prompt_from<'a>(
        &'a mut self,
        origin: Origin,
        text: &'a str,
        media: Vec<telchar_ai::Media>,
        sink: &'a mut dyn Sink,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>> {
        let parts = media.into_iter().map(Part::Media).collect();
        Box::pin(self.prompt_inner(origin, text, parts, sink))
    }

    /// A user turn with files attached after the text, local ones
    /// announced by their path (see [`crate::attachment::parts`]); the text
    /// is the user's own.
    pub fn prompt_attached<'a>(
        &'a mut self,
        text: &'a str,
        files: Vec<crate::attachment::Attached>,
        sink: &'a mut dyn Sink,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>> {
        Box::pin(self.prompt_inner(Origin::User, text, crate::attachment::parts(files), sink))
    }

    async fn prompt_inner(
        &mut self,
        origin: Origin,
        text: &str,
        attached: Vec<Part>,
        sink: &mut dyn Sink,
    ) -> Result<()> {
        // A turn dropped before it finishes was stopped: plugins hear of it.
        let plugins = crate::plugin::active();
        let mut stop = Stopped {
            plugins: if plugins.is_empty() {
                Vec::new()
            } else {
                plugins.enabled_list(&self.loaded.config)
            },
            id: self.id.clone(),
            finished: false,
        };
        // However the turn ends, a Claude turn still waiting for tool
        // results will not get them: it is interrupted after a while.
        let _idle = (self.model.provider.protocol == telchar_ai::Protocol::ClaudeAgent)
            .then(|| ClaudeIdle(self.id.clone()));
        // A turn of its own for auto mode's checks: a stop ends its checks,
        // never those of work that outlives it (#482).
        let id = self.id.clone();
        let r = crate::auto_mode::in_turn(id, self.turn_inner(origin, text, attached, sink)).await;
        // Items that went during the turn (a file the shell deleted) or
        // before it while nobody was watching (an expired bucket): their
        // `removed`, once each (D106).
        for c in self.removed_artifacts() {
            sink.artifact(&c);
        }
        stop.finished = true;
        r
    }

    async fn turn_inner(
        &mut self,
        origin: Origin,
        text: &str,
        attached: Vec<Part>,
        sink: &mut dyn Sink,
    ) -> Result<()> {
        // Only this turn's prompt was typed so.
        let as_typed = self.typed.take();
        // Whose words these are, for auto mode's classifier (D113): the
        // user's own, a request from one of the user's local sessions, or
        // external; text anything else wrote counts as nobody's.
        let said = match origin {
            Origin::User => Some(crate::auto_mode::Said::User(text.to_string())),
            // A turn another agent's message started: its marker carries
            // how its transport classified its prompt (#336).
            Origin::Engine => self.relayed_turn.as_ref().map(|t| t.said().clone()),
        };
        let _lease = self.take_turn(sink).await?;
        self.take_interrupted()?;
        // A turn Claude Code started by itself that nobody showed yet comes
        // first, in the order things happened (D109).
        if self.claude_turn_waiting() {
            self.adopt_claude_turns(sink).await?;
        }
        let plugins = crate::plugin::active();
        // Plugins check permissions for this session through the host
        // while the turn runs.
        let _gate =
            (!plugins.is_empty()).then(|| crate::plugin::host::live_gate(&self.id, &self.gate));
        // Plugins' prompt hooks may change the text and keep metadata with it.
        let mut prompt_metadata = None;
        let hooked;
        let text = if plugins.wants(&self.loaded.config, crate::plugin::Hook::Prompt, &self.id) {
            let mut p = crate::plugin::Prompt {
                session_id: self.id.clone(),
                text: text.to_string(),
                metadata: None,
            };
            plugins.prompt(&self.loaded.config, &mut p);
            prompt_metadata = p.metadata;
            hooked = p.text;
            hooked.as_str()
        } else {
            text
        };
        // A denied or refused skill mention refuses the prompt before
        // anything is written (mentions in the text as the prompt hooks
        // left it). Only the user's own prompts mention skills.
        let skills = match origin {
            Origin::User => self.mentioned_skills(text)?,
            Origin::Engine => Vec::new(),
        };
        // What changed since the last turn comes before the new prompt; a
        // baseline that cannot be made yet leaves the prompt unsent.
        self.mcp.refresh().await;
        // Once per session: commands run without the sandbox. Where that
        // needs the check whether the sandbox works here, the turn waits
        // for it only briefly; a later turn gives the notice.
        if let Some(n) = wait_for_sandbox_notice(
            self.jobs.take_sandbox_notice(),
            sink,
            SANDBOX_STATUS_AFTER,
            SANDBOX_NOTICE_WAIT,
        )
        .await
        {
            sink.notice(&n);
        }
        if self.codemode_on() && !self.loaded.config.openapi.is_empty() {
            let config = &self.loaded.config.openapi;
            for n in crate::codemode::openapi::load(config, &self.root).await {
                sink.notice(&n);
            }
        }
        self.observe_instructions()?;
        self.turn.observed = true;
        // The instructions are known now: Claude Code can start while the
        // rest of the turn's preparation runs.
        self.claude_prewarm();
        // A checkpoint for undo (D111): the turn's tools save a copy of
        // each file before they first change it. A subagent's edits aren't
        // tracked, as Claude Code doesn't track them. One that can't start
        // leaves the turn without undo, silently: nothing to say on every
        // prompt.
        let mut snapshots = None;
        if self.parent.is_none()
            && self.store.is_some()
            && self.loaded.config.snapshots.unwrap_or(true)
        {
            if let Some(snaps) = Snapshots::for_project(&self.root) {
                if let Ok(tree) = snaps.begin(&self.id) {
                    self.record(&Record::Snapshot { tree })?;
                    snapshots = Some(snaps);
                }
            }
        }
        // A title a plugin gave the stored session meanwhile wins.
        if self.title.is_none() && self.stored {
            if let Some(t) = self
                .store
                .as_ref()
                .and_then(|s| s.get(&self.id).ok().flatten())
            {
                self.title = t.title;
            }
        }
        // Photos sent without text leave the title to a later prompt that
        // has some: a title is never made up from nothing.
        let wordless = text.trim().is_empty() && !attached.is_empty();
        if self.title.is_none()
            && self.title_task.is_none()
            && self.title_pending.is_none()
            && !wordless
        {
            // On a local server the title waits for the turn's first
            // response rather than compete with it.
            match self.title_plan() {
                Some(plan) if plan.defer => self.title_pending = Some((text.to_string(), plan)),
                plan => self.title_task = Some(self.spawn_title(text, plan)),
            }
        }
        // A stopped turn can leave calls without results; providers reject those.
        if let Some(results) = runner::unsettled(&self.messages) {
            self.push(results)?;
        }
        self.note_effort_switch()?;
        self.turn.stopped = None;
        self.turn.step_limit = None;
        self.turn.refusals.clear();
        // A new turn searches afresh (D89); a subagent's turn is its
        // parent's.
        if self.parent.is_none() {
            self.turn.searches.store(0, Ordering::SeqCst);
        }
        // Commands that finished since the last turn ended come first, in
        // the order things happened.
        self.report_finished_jobs()?;
        self.run_admitted_compaction(sink, true).await?;
        // A fork is told it is one before its first prompt.
        if self.stored
            && self
                .store
                .as_ref()
                .is_some_and(|st| st.take_fork_notice(&self.id).unwrap_or(false))
        {
            self.push(Message::user(crate::fork::NOTICE))?;
        }
        // Plan mode is announced before the prompt (see `plugin::plan`).
        self.reconcile_plan()?;
        // Mentioned skills' content comes before the prompt's text; an empty
        // text before attachments is left out (providers reject empty text).
        let typed = (!text.is_empty() || attached.is_empty()).then(|| Part::text(text));
        let mut user = Message {
            role: Role::User,
            parts: skills.into_iter().map(Part::text).chain(typed).collect(),
        };
        user.parts.extend(attached);
        let as_typed = as_typed.filter(|t| *t != crate::store::stored_text(&user));
        self.push(user)?;
        if let Some(s) = said {
            // Recorded whose words they are (D113), so a conversation
            // opened again shows auto mode's classifier only those
            // ([`crate::auto_mode::said_in`]).
            if let Some(Some(seq)) = self.seqs.last().copied() {
                self.record(&Record::Said {
                    seq,
                    mark: s.mark().to_string(),
                    text: s.text().to_string(),
                })?;
                self.said_marks.insert(seq, s.mark().to_string());
            }
            self.auto_ctx.lock().unwrap().said.push(s);
        }
        self.refresh_auto();
        self.auto_notices(sink);
        // Shared files the prompt names (D105) are placed here (D106).
        if let Some(Some(seq)) = self.seqs.last().copied() {
            for c in self.name_shared(text, seq) {
                sink.artifact(&c);
            }
        }
        if let (Some(metadata), Some(Some(seq))) = (prompt_metadata, self.seqs.last().copied()) {
            self.record(&Record::Metadata {
                seq,
                metadata: metadata.clone(),
            })?;
            self.metadata.insert(seq, metadata);
        }
        if let (Some(text), Some(Some(seq))) = (as_typed, self.seqs.last().copied()) {
            self.record(&Record::Typed { seq, text })?;
        }
        plugins.event(
            &self.loaded.config,
            &crate::plugin::Event::TurnStart {
                session_id: &self.id,
                text,
            },
        );
        let result = self.run_steps(sink).await;
        // The session goes idle: unread until a viewer sees it.
        if let (Some(st), true) = (&self.store, self.stored) {
            let outcome = if result.is_ok() {
                "succeeded"
            } else {
                "failed"
            };
            let _ = st.set_idle(&self.id, outcome);
        }
        // The tracked files as the turn left them, for redo and diffs.
        if let Some(snaps) = snapshots {
            if let Some(tree) = tokio::task::block_in_place(|| snaps.end(&self.id)) {
                self.record(&Record::TurnEnd { tree })?;
            }
        }
        let err = result.as_ref().err().map(|e| format!("{e:#}"));
        plugins.event(
            &self.loaded.config,
            &crate::plugin::Event::TurnEnd {
                session_id: &self.id,
                error: err.as_deref(),
            },
        );
        // The title call's tokens count too, so finish it before saving
        // usage (a deferred one starts now if no response came).
        self.start_pending_title();
        self.finish_title().await;
        // Going idle leaves a background summary time to finish (after the
        // title, which a local server would otherwise also be busy with).
        if result.is_ok() {
            self.precompute_idle();
        }
        if let Some(s) = &self.store {
            if self.stored {
                self.save_usage(s);
            }
        }
        result
    }

    async fn run_steps(&mut self, sink: &mut dyn Sink) -> Result<()> {
        // Claude Code's own permission requests and questions are shown as
        // this session's prompts (D96): a new, resumed or continued turn
        // alike, and between turns for its background agents (D109).
        self.hold_claude_relay();
        let _turn = TurnFlag::on(&self.claude_turn);
        let mut overflow_compacted = false;
        let mut steps = 0;
        // A step limit is opt-in, as in Claude Code (D120): without one the
        // turn runs until the model stops calling tools, an error, or a stop.
        // A stop at it is recorded for the whole turn, its background
        // commands' continuations included, and cleared only when a new
        // turn starts.
        let limit = self.opted_step_limit();
        let max_steps = limit.unwrap_or(u32::MAX);
        // The previous step called tools, so the model wants another round:
        // only then is the person asked (D120), and never again in a turn
        // after they said No.
        let mut tool_round = false;
        let mut said_no = false;
        // At most one compaction between model steps, so a prompt that stays
        // over the limit after compacting cannot loop.
        let mut compacted_this_step = false;
        let mut repeats = RepeatGuard::default();
        let mut continued = 0u32;
        let mut idle_continued = 0u32;
        // Responses in a row cut off by the output token limit.
        let mut truncated = 0u32;
        // Responses in a row that broke part way and were kept (#525).
        let mut cut_offs = 0u32;
        // The no-reply nudge was sent this turn: at most once ([D90]).
        let mut nudged = false;
        self.claude_history_urgent = false;
        loop {
            // Stopped by its front end (#482): no further step.
            if hold_if_stopped().await {
                let why = self.turn.stopped.get_or_insert(TURN_STOPPED);
                sink.notice(&format!("stopped: {why}"));
                return Ok(());
            }
            // A deferred title finishes before this session's next request.
            self.settle_title().await;
            self.report_finished_jobs()?;
            if !compacted_this_step {
                compacted_this_step = self.run_admitted_compaction(sink, false).await?;
            }
            if !compacted_this_step && self.due_for_compaction() {
                if self.worth_compacting() {
                    self.compact_for(sink, compact::Reason::Auto).await?;
                    compacted_this_step = true;
                } else if !self.compaction_skipped {
                    self.compaction_skipped = true;
                    sink.notice(&format!(
                        "the prompt (~{} tokens) is over the compaction limit, but the recent history is already small: the system prompt and tool definitions take most of it, so it is not compacted. Use a model with a larger context or fewer tools.",
                        self.last_prompt_tokens.max(self.estimate_prompt())
                    ));
                }
            } else if !compacted_this_step {
                self.precompute_between_steps();
            }
            // Each step sees the instructions as they are now.
            if !std::mem::take(&mut self.turn.observed) {
                // Tool lists a server announced as changed count already.
                self.mcp.refresh().await;
                self.observe_instructions()?;
            }
            // A compaction may have dropped the Plan mode reminder; a
            // prompt or notice at the tail was reconciled before it joined.
            let prompt_last = self.messages.last().is_some_and(|m| {
                m.role == Role::User
                    && !m.parts.iter().any(|p| matches!(p, Part::ToolResult { .. }))
            });
            if !prompt_last {
                self.reconcile_plan()?;
            }
            // The last allowed step must answer in text (OpenCode's
            // MAX_STEPS), at a limit someone set (D120). Not on Claude
            // Code's own tools (D96): Claude Code runs its own loop, and a
            // limit there is its `--max-turns` alone (D117), so Telchar
            // neither asks, nor says "text only", nor drops the tools it
            // keeps beside Claude Code's (#306).
            let mut final_step =
                limit.is_some() && steps + 1 >= max_steps && !self.claude_own_tools();
            // Where a person watches, they're asked first, once the model
            // wants another round (D120): Yes goes on in the same turn,
            // with nothing added to the history and the count started over.
            if final_step && tool_round && !said_no && self.step_limit_asks && !self.claude_adopt {
                match self.ask_to_go_on(max_steps) {
                    GoOn::Yes => {
                        steps = 0;
                        final_step = false;
                    }
                    GoOn::No => said_no = true,
                    // Esc or an abort: the turn ends here, with no summary
                    // step, whenever the abort lands.
                    GoOn::Stop => return Ok(()),
                }
            }
            let before = self.messages.len();
            // A background summary never runs beside a local server's step.
            self.postpone_held();
            // Only the first step shows Claude Code's own turn (D109); any
            // step after it is Telchar's.
            let adopted = self.claude_adopt;
            let stepped = self.step(sink, final_step && !adopted).await;
            self.claude_adopt = false;
            if stepped.is_ok() {
                self.claude_history_urgent = false;
            }
            self.warm_end();
            // The turn's first response is in: a deferred title may run.
            self.start_pending_title();
            let (parts, reason, usage) = match stepped {
                Ok(r) => r,
                // A context overflow is recovered by compacting once, unless
                // the response had already streamed output (which the step
                // kept in the history): then it fails the turn, as in
                // OpenCode. When the summary fails, the overflow is what
                // the turn reports; the compaction's own error went to the
                // sink.
                // Not where Claude Code compacts (D119): it compacts on its
                // own, and its error is what's left when it couldn't. Where
                // it would start from Telchar's history, Telchar's history
                // is what's too long, and Telchar compacts it.
                Err(e)
                    if !overflow_compacted
                        && !self.claude_compacts()
                        && self.loaded.config.compaction.auto()
                        && self.messages.len() == before
                        && compaction::is_overflow(&e.to_string()) =>
                {
                    overflow_compacted = true;
                    if self
                        .compact_for(sink, compact::Reason::Overflow)
                        .await
                        .is_err()
                    {
                        return Err(e);
                    }
                    // Needed to go on: it doesn't wait for Claude Code's
                    // background agents (#212).
                    self.claude_history_urgent = true;
                    continue;
                }
                Err(e) => return Err(e),
            };
            // The provider's own searches count against the turn's budget
            // (D89), as the `websearch` tool's calls do when they run.
            let hosted_searches: u32 = parts
                .iter()
                .filter_map(|p| match p {
                    Part::Hosted(h) => Some(tool::websearch::hosted_searches(h)),
                    _ => None,
                })
                .sum();
            self.turn
                .searches
                .fetch_add(hosted_searches, Ordering::SeqCst);
            steps += 1;
            compacted_this_step = false;
            sink.step_billed(usage.cost);
            let usage = self.price_step(&self.model_spec, usage);
            self.count_usage(&usage);
            self.measured(&usage);
            sink.step_end(&reason, &usage);
            self.record(&Record::Step {
                model: self.model_spec.clone(),
                usage,
            })?;
            self.ran_with = Some(self.model_spec.clone());
            crate::plugin::active().event(
                &self.loaded.config,
                &crate::plugin::Event::StepEnd {
                    session_id: &self.id,
                    model: &self.model_spec,
                    usage: &usage,
                },
            );
            if reason.is_content_filter() {
                // Keep what was shown, but no calls: the response was blocked.
                let kept: Vec<Part> = parts
                    .into_iter()
                    .filter(|p| !matches!(p, Part::ToolCall { .. }))
                    .collect();
                self.push(Message {
                    role: Role::Assistant,
                    parts: kept,
                })?;
                return Err(anyhow!(runner::content_filtered(&reason)));
            }
            let length = reason.is_length();
            truncated = if length { truncated + 1 } else { 0 };
            let calls: Vec<(String, String, serde_json::Value)> = parts
                .iter()
                .filter_map(|p| match p {
                    Part::ToolCall {
                        id, name, input, ..
                    } => Some((id.clone(), name.clone(), input.clone())),
                    _ => None,
                })
                .collect();
            // A paused Anthropic turn isn't silence: the provider resumes
            // it from the assistant message, which must stay last.
            let no_reply = runner::no_reply(&parts) && reason.raw.as_deref() != Some("pause_turn");
            // The renderable files Claude Code's own tools wrote (D96) are
            // the bucket's (D106), once the message holding them is stored.
            let hosted: Vec<(String, Vec<PathBuf>)> = parts
                .iter()
                .filter_map(|p| match p {
                    Part::Hosted(h) if h.result.as_ref().is_some_and(|r| !r.is_error) => Some((
                        h.id.clone(),
                        crate::artifact::written_by(&h.name, &h.input, &self.cwd),
                    )),
                    _ => None,
                })
                .filter(|(_, p)| !p.is_empty())
                .collect();
            let said = parts
                .iter()
                .any(|p| matches!(p, Part::Text(t) if !t.trim().is_empty()));
            self.push(Message {
                role: Role::Assistant,
                parts,
            })?;
            // What background tasks Claude Code reported in this turn come
            // right after its reply, as the record of Claude's session has
            // them (D109).
            self.record_claude_reports(sink)?;
            for (call, paths) in hosted {
                for c in self.note_files(&paths, &call) {
                    sink.artifact(&c);
                }
            }
            // The response broke after part of it completed (#525), as
            // Claude Code: its finished calls run and the turn carries on
            // from their results, with the error shown. With text and no
            // calls, the turn ends with the error where a person reads it,
            // and is continued where nobody does (and in a subagent), but
            // never past the step limit's last step. A
            // provider that keeps breaking ends the turn after a few in a
            // row, its calls never run.
            match self.cut_off.take() {
                Some(notice) => {
                    cut_offs += 1;
                    let more = cut_offs <= runner::CUT_OFF_CONTINUATIONS;
                    if more && !calls.is_empty() {
                        sink.notice(&notice);
                    } else if more && said && !final_step && self.continues_cut_off() {
                        self.push(Message::user(runner::CONTINUE_AFTER_CUT_OFF))?;
                        continue;
                    } else {
                        if !calls.is_empty() {
                            self.push(Message {
                                role: Role::User,
                                parts: calls
                                    .iter()
                                    .map(|(id, name, _)| Part::ToolResult {
                                        id: id.clone(),
                                        name: name.clone(),
                                        content: runner::TOOLS_INTERRUPTED.into(),
                                        is_error: true,
                                        media: Vec::new(),
                                    })
                                    .collect(),
                            })?;
                        }
                        return Err(anyhow!(notice));
                    }
                }
                None => cut_offs = 0,
            }
            if truncated > runner::OUTPUT_LIMIT_CONTINUATIONS {
                if !calls.is_empty() {
                    self.push(Message {
                        role: Role::User,
                        parts: calls
                            .iter()
                            .map(|(id, name, _)| Part::ToolResult {
                                id: id.clone(),
                                name: name.clone(),
                                content: runner::TOOLS_INTERRUPTED.into(),
                                is_error: true,
                                media: Vec::new(),
                            })
                            .collect(),
                    })?;
                }
                return Err(anyhow!(runner::OUTPUT_LIMIT_EXHAUSTED));
            }
            tool_round = !calls.is_empty();
            if calls.is_empty() {
                // Claude Code stopped at its `--max-turns` (D117): the turn
                // ends here, with what it said, and is never nudged on.
                if reason.raw.as_deref() == Some(telchar_ai::claude_agent::MAX_TURNS) {
                    self.turn.step_limit = Some(max_steps);
                    return Ok(());
                }
                if final_step {
                    // Never on Claude Code's own tools, where only its
                    // `--max-turns` is a stop at the limit (above).
                    if !adopted {
                        self.turn.step_limit = Some(max_steps);
                    }
                    return Ok(());
                }
                if length {
                    // Cut off mid-answer: ask for the rest in smaller pieces.
                    self.push(Message::user(runner::CONTINUE_AFTER_OUTPUT_LIMIT))?;
                    continue;
                }
                if self.jobs_pending() > 0 {
                    // A background command finished meanwhile: report it
                    // (at the top of the loop) and let the model carry on.
                    continue;
                }
                // The turn would end with no reply: ask for one, once, as
                // a note the user doesn't see as theirs ([D90]). A forced
                // final step, a stop and an error never get here.
                if no_reply && !nudged && !adopted && self.turn.stopped.is_none() {
                    nudged = true;
                    self.push(Message::user(runner::NO_REPLY_NUDGE))?;
                    continue;
                }
                if self.jobs.running() == 0 {
                    let answer = self.last_answer();
                    let idle = crate::plugin::Idle {
                        session_id: &self.id,
                        parent_id: self.parent.as_deref(),
                        answer: &answer,
                        continued,
                    };
                    if let Some(next) = crate::plugin::active().idle(&self.loaded.config, &idle) {
                        continued += 1;
                        sink.notice("a plugin continued the turn");
                        self.push(Message::user(next))?;
                        continue;
                    }
                }
                // The async idle hooks run with background commands still
                // running too: they see them, and may wait for them.
                if let Some(next) = self.session_idle(sink, &mut idle_continued).await? {
                    self.push(Message::user(next))?;
                    continue;
                }
                // With background commands still running, the turn ends
                // here, as in OpenCode, and each command is reported when
                // it finishes (`resume_background`, or the next prompt).
                // One-shot callers (`telchar run`, subagents, automations)
                // wait with `settle_background`.
                return Ok(());
            }
            let mut results = Vec::new();
            let plugins = crate::plugin::active();
            // An error part way through still settles the batch: the calls
            // that ran keep their real results, the rest are interrupted.
            let mut failure: Option<anyhow::Error> = None;
            let mut pending = calls.into_iter();
            // A list a dropped step applied was never stored with results.
            self.applied_todos = None;
            for (id, name, input) in pending.by_ref() {
                if self.turn.stopped.is_some() {
                    // The user stopped the turn: leave the rest unrun.
                    results.push(Part::ToolResult {
                        id,
                        name,
                        content: runner::TOOLS_INTERRUPTED.into(),
                        is_error: true,
                        media: Vec::new(),
                    });
                    continue;
                }
                // Repaired against the schema of the tool as offered (a
                // context hook's rename and edits included), as OpenCode
                // does before checking it; `bash` runs as `shell` only when
                // `shell` is offered under its own name.
                let (called, offered, name, input) = self.repair_call(name, input);
                sink.tool_start(&id, &name, &input);
                if !runner::read_only_tool(&name) {
                    self.agent_changed_files = true;
                }
                plugins.event(
                    &self.loaded.config,
                    &crate::plugin::Event::ToolStart {
                        session_id: &self.id,
                        id: &id,
                        name: &name,
                        input: &input,
                    },
                );
                let mut call = crate::plugin::ToolCall {
                    session_id: self.id.clone(),
                    id: id.clone(),
                    name: name.clone(),
                    input,
                    agent: self.agent.id.clone(),
                };
                let refused = plugins.tool_before(&self.loaded.config, &mut call).err();
                // A hook may send the call to another tool offered this
                // step (OpenCode's `event.tool`); it then runs as that
                // tool, through that tool's own permission checks, and a
                // name not offered (denied, hidden, unknown) runs nothing.
                let aliased = offered.clone();
                let (offered, name, refused) = match refused {
                    None if call.name != name => match self.offered_as(&call.name) {
                        Some(o) => (o, call.name.clone(), None),
                        None => (offered, name, Some(runner::not_offered(&call.name))),
                    },
                    r => (offered, name, r),
                };
                if !runner::read_only_tool(&name) {
                    self.agent_changed_files = true;
                }
                let mut input = call.input.clone();
                // Checked against the schema as offered once repair and the
                // plugins' hooks are done, so no tool sees invalid input.
                let invalid = match runner::invalid_json(&input) {
                    None => self.check_input(&offered, &name, &mut input),
                    Some(_) => None,
                };
                let started = std::time::Instant::now();
                let verdict = repeats.check(&name, &input);
                if verdict == Repeat::Abort {
                    let why = format!(
                        "stopped: the model repeated the same {name} call {} times",
                        RepeatGuard::ABORT
                    );
                    sink.tool_end(&id, &name, &why, true);
                    results.push(Part::ToolResult {
                        id,
                        name,
                        content: why.clone(),
                        is_error: true,
                        media: Vec::new(),
                    });
                    failure = Some(anyhow!(why));
                    break;
                }
                self.turn.declined.store(false, Ordering::SeqCst);
                self.turn.approved.lock().unwrap().clear();
                // What the call reports it is about to change, once allowed.
                let mut before: Vec<tool::Before> = Vec::new();
                // What it did to the session's bucket (D106), sent after
                // its result.
                let mut changes: Vec<crate::artifact::Change> = Vec::new();
                // Changes already settled per inner call (`execute`'s).
                let mut settled: Vec<tool::Before> = Vec::new();
                let mut media = Vec::new();
                // Auto mode's classifier is shown the call (D113); on Claude
                // Code's route, Claude Code's own auto counts (#270).
                self.follow_claude_auto();
                let auto = self.gate.auto();
                if let Some(j) = &auto {
                    j.set_call(Some((name.clone(), input.clone())));
                }
                let (content, is_error) = match Tool::from_name(&name).filter(|t| t.session_level())
                {
                    _ if final_step => (runner::TOOLS_DISABLED.into(), true),
                    _ if !self.turn.offered.contains(&offered) => {
                        (runner::unavailable(&called), true)
                    }
                    _ if runner::invalid_json(&input).is_some() => (
                        runner::invalid_input(runner::invalid_json(&input).unwrap_or(""), length),
                        true,
                    ),
                    _ if invalid.is_some() => (invalid.clone().unwrap_or_default(), true),
                    _ if verdict == Repeat::Refuse => (RepeatGuard::refusal(&name), true),
                    _ if refused.is_some() => (refused.clone().unwrap_or_default(), true),
                    _ if name == crate::codemode::TOOL && !self.code_entries().is_empty() => {
                        // The program's call rows, as the call's progress.
                        let (tx, mut rows) = tokio::sync::mpsc::unbounded_channel();
                        let run = self.run_code(&id, &input, tx);
                        tokio::pin!(run);
                        let (text, failed, changed) = loop {
                            tokio::select! {
                                r = &mut run => break r,
                                Some(m) = rows.recv() => sink.tool_progress(&id, &m),
                            }
                        };
                        while let Ok(m) = rows.try_recv() {
                            sink.tool_progress(&id, &m);
                        }
                        // Each inner call's changes stand whether or not
                        // the program as a whole failed.
                        settled = changed;
                        (text, failed)
                    }
                    _ if name == crate::automation::TOOL && self.store.is_some() => {
                        self.run_automation(&input).await
                    }
                    _ if name == crate::artifact::TOOL && self.artifact_offered() => {
                        let (content, is_error, change) = self.run_artifact(&id, &input);
                        changes.extend(change);
                        (content, is_error)
                    }
                    _ if name == tool::image_generate::NAME && self.media_tools[0] => {
                        self.run_media_generate(&name, &input).await
                    }
                    _ if name == tool::video_generate::NAME && self.media_tools[1] => {
                        self.run_media_generate(&name, &input).await
                    }
                    _ if self.mcp_tools().iter().any(|t| t.name == name) => {
                        let (content, is_error, m) = self.run_mcp(&name, &input).await;
                        media = m;
                        if !is_error {
                            self.note_mcp_reply(&name, &input);
                        }
                        (content, is_error)
                    }
                    _ if self.resource_tools().iter().any(|t| t.name == name) => {
                        self.run_resource_tool(&name, &input).await
                    }
                    _ if self.events_tools().iter().any(|t| t.name == name) => {
                        self.run_events_tool(&input).await
                    }
                    _ if self.plugin_tools(&plugins).iter().any(|t| t.name() == name) => {
                        self.run_plugin_tool(&plugins, &name, &input).await
                    }
                    Some(Tool::Todowrite) => self.run_todowrite(&input, sink),
                    Some(t) if t.is_bus() => self.run_bus(t, &input).await,
                    Some(Tool::Subagent) => {
                        // A subagent's requests may reach the same server.
                        self.settle_title().await;
                        self.run_subagent(&input, sink).await
                    }
                    Some(Tool::Skill) => self.run_skill(&input),
                    Some(Tool::Question) => self.run_question(&input),
                    // Taken from the turn's budget here; with none left,
                    // the call is refused unrun (D89).
                    _ if name == Tool::Websearch.name() && self.take_search().is_err() => {
                        let max = self.search_max().unwrap_or_default();
                        (tool::websearch::limit_reached(max), true)
                    }
                    _ => {
                        let (progress, mut updates) = tokio::sync::mpsc::unbounded_channel();
                        let ctx = Ctx {
                            cwd: self.cwd.clone(),
                            root: self.root.clone(),
                            gate: &self.gate,
                            shell: self.shell.clone(),
                            session_id: self.id.clone(),
                            limits: self.limits,
                            client: self.client.clone(),
                            jobs: Some(self.jobs.clone()),
                            websearch: Some(self.loaded.config.websearch.clone()),
                            format: self.format.clone(),
                            lsp: self.lsp.clone(),
                            progress: Some(progress),
                        };
                        let r = {
                            let run = tool::run(&ctx, &name, &input);
                            tokio::pin!(run);
                            let r = loop {
                                tokio::select! {
                                    r = &mut run => break r,
                                    Some(p) = updates.recv() => match p {
                                        tool::Progress::Change(b) => before.push(b),
                                        p => forward_progress(sink, &id, p),
                                    },
                                }
                            };
                            while let Ok(p) = updates.try_recv() {
                                match p {
                                    tool::Progress::Change(b) => before.push(b),
                                    p => forward_progress(sink, &id, p),
                                }
                            }
                            r
                        };
                        media = r.media;
                        (r.content, r.is_error)
                    }
                };
                let (mut content, mut is_error) = (content, is_error);
                if let Some(j) = &auto {
                    j.set_call(None);
                }
                self.auto_notices(sink);
                if self.turn.declined.swap(false, Ordering::SeqCst) {
                    content = runner::DECLINED.into();
                    is_error = true;
                    self.turn.stopped = Some("you declined a tool call");
                }
                // Stopped by its front end while this call ran (an auto mode
                // check its stop ended, #482): no further call or step. A
                // turn that stops anyway (a declined prompt) ends as it
                // always has, its notice before the abort lands.
                if self.turn.stopped.is_none() && hold_if_stopped().await {
                    self.turn.stopped = Some(TURN_STOPPED);
                }
                // What the user said approving it (D112), after its result.
                for said in std::mem::take(&mut *self.turn.approved.lock().unwrap()) {
                    content.push_str("\n\n");
                    content.push_str(&crate::permission::approved_note(&said));
                }
                plugins.tool_after(&self.loaded.config, &call, &mut content, &mut is_error);
                // The same refused call, again and again (D100): told to
                // stop at the third refusal, and the turn ends at the next.
                // A call the loop guard didn't run counts when it was refused
                // before: it would have been refused again.
                let key = runner::refusal_key(&name, &input);
                let refusal = runner::refused(&content)
                    || (content.starts_with(runner::NOT_RUN_REPEAT)
                        && self.turn.refusals.contains_key(&key));
                if is_error && refusal {
                    let n = self.turn.refusals.entry(key).or_insert(0);
                    *n += 1;
                    if let Some((note, stop)) = runner::refusal_note(*n) {
                        content.push_str("\n\n");
                        content.push_str(note);
                        if stop {
                            self.turn.stopped.get_or_insert(runner::REFUSED_AGAIN);
                        }
                    }
                }
                if called != aliased {
                    content.push_str("\n\n");
                    content.push_str(&tool::input_repair::alias_note(&called, &aliased));
                }
                let (media, notes) =
                    crate::media::fit_tool_media(media, &self.loaded.config.media.image);
                for note in notes {
                    content.push('\n');
                    content.push_str(&note);
                }
                if let Err(e) = self.record(&Record::Tool {
                    name: name.clone(),
                    ms: started.elapsed().as_millis() as u64,
                    error: is_error,
                }) {
                    failure = Some(e);
                }
                // A patch that failed midway changed the files it wrote first.
                if is_error && name != Tool::Patch.name() {
                    before.clear();
                }
                before.extend(settled);
                // The renderable files it wrote are the bucket's (D106): a
                // failed call wrote nothing, but a patch that failed midway
                // wrote what it reports.
                let mut wrote = if is_error {
                    vec![]
                } else {
                    crate::artifact::written_by(&name, &input, &self.cwd)
                };
                for b in &before {
                    if !wrote.contains(&b.path) {
                        wrote.push(b.path.clone());
                    }
                }
                changes.extend(self.note_files(&wrote, &id));
                for b in before {
                    sink.tool_change(&id, &b.path, b.text.as_deref());
                    if self.store.is_none() {
                        continue;
                    }
                    if let Err(e) = self.record_change(&id, b.path, b.text) {
                        failure = Some(e);
                    }
                }
                if !media.is_empty() {
                    sink.tool_media(&id, &media);
                }
                sink.tool_end(&id, &name, &content, is_error);
                for c in &changes {
                    sink.artifact(c);
                }
                plugins.event(
                    &self.loaded.config,
                    &crate::plugin::Event::ToolEnd {
                        session_id: &self.id,
                        id: &id,
                        name: &name,
                        output: &content,
                        is_error,
                    },
                );
                // The result answers the call by the name it was made by.
                results.push(Part::ToolResult {
                    id,
                    name: called,
                    content,
                    is_error,
                    media,
                });
                if failure.is_some() {
                    break;
                }
            }
            for (id, name, _) in pending {
                results.push(Part::ToolResult {
                    id,
                    name,
                    content: runner::TOOLS_INTERRUPTED.into(),
                    is_error: true,
                    media: Vec::new(),
                });
            }
            let pushed = self.push_results(Message {
                role: Role::User,
                parts: results,
            });
            // Replies the step's reads took reach the model only now: taken
            // for good, or, unsaved, unhandled again (#410).
            match &pushed {
                Ok(()) => self.bus_reads.commit(),
                Err(_) => self.bus_reads.release(),
            }
            pushed?;
            self.give_nearby_instructions(sink)?;
            if let Some(e) = failure {
                return Err(e);
            }
            if let Some(why) = self.turn.stopped {
                sink.notice(&format!("stopped: {why}"));
                return Ok(());
            }
            if final_step {
                if !adopted && !self.claude_own_tools() {
                    self.turn.step_limit = Some(max_steps);
                }
                return Ok(());
            }
        }
    }

    /// Background commands still running.
    pub fn background_running(&self) -> usize {
        self.jobs.running()
    }

    /// Background commands that finished but were not reported to the model yet.
    pub fn background_finished(&self) -> usize {
        self.jobs_pending()
    }

    /// Wait until a background command finishes (at once if one already
    /// has, or if none are running).
    pub async fn wait_background(&self) {
        self.jobs.wait_any().await;
    }

    /// A handle on this session's commands (background jobs and their
    /// unreported results), for a front end that rebuilds the session
    /// (cancel, undo, a mode or model switch) to hand to the rebuilt one
    /// with [`Session::adopt_jobs`]. The commands run until the last
    /// handle goes or they are stopped, so one held across the rebuild
    /// keeps them alive while the old session is dropped.
    pub fn jobs(&self) -> tool::shell::Jobs {
        self.jobs.clone()
    }

    /// Take over `jobs` (from an earlier build of the same session): their
    /// results are reported by this session's turns and waits. Any job
    /// this session had started itself loses its handle here. The relay of
    /// Claude Code's prompts the front end holds with them now shows this
    /// build's prompts (D109).
    pub fn adopt_jobs(&mut self, jobs: tool::shell::Jobs) {
        let old = std::mem::replace(&mut self.jobs, jobs);
        self.hold_claude_relay();
        // Let go of the old handle only now: its relay going first would
        // read as the session closed, stopping its agents.
        drop(old);
    }

    /// At a step limit someone set, ask whether to go on (D120): for a
    /// front end a person watches, the terminal UI (and the phone paired
    /// with it, which answers the same ask). Elsewhere (`telchar run`,
    /// `serve`, ACP, automations, subagents) the turn stops and says so.
    pub fn ask_at_step_limit(&mut self) {
        self.step_limit_asks = true;
    }

    /// `telchar run --max-steps N` (D120): the turn's step limit, over the
    /// agent's `steps`; `0`, no limit. A headless agent keeps its own
    /// (D117).
    pub fn set_max_steps(&mut self, n: Option<u32>) {
        self.max_steps = n;
    }

    /// The step limit a turn of this session keeps to, if it has one
    /// (D120): none unless someone set one (`telchar run --max-steps`, or
    /// the agent's `steps`, `0` meaning none), as in Claude Code. A
    /// headless agent always has one: its `steps`, else
    /// [`DEFAULT_MAX_STEPS`] (D117).
    pub fn opted_step_limit(&self) -> Option<u32> {
        if self.unattended {
            return Some(self.step_limit());
        }
        self.max_steps.or(self.agent.steps).filter(|n| *n > 0)
    }

    /// Ask the person watching whether to go on at step limit `n` (D120),
    /// through the asker alone: no rule, plugin, `--auto` or auto mode
    /// answers it. Yes: another block of `n` steps.
    fn ask_to_go_on(&self, n: u32) -> GoOn {
        let req = crate::permission::step_limit_request(n);
        let gate = &self.gate;
        tokio::task::block_in_place(|| {
            let marked = crate::permission::asking_step_limit();
            let reply = gate.ask_user(&req);
            if marked.stopped() {
                GoOn::Stop
            } else if reply.allows() {
                GoOn::Yes
            } else {
                GoOn::No
            }
        })
    }

    /// Ask Claude Code's background agents' prompts between turns as the
    /// turn's are (D109, Q2): for a front end where someone answers then
    /// (the terminal UI, `serve`, an editor, `run`). Elsewhere they are
    /// refused as nobody can answer now. Kept with the jobs handle.
    pub fn answer_claude_between_turns(&mut self) {
        self.jobs.set_claude_between_turns(true);
        self.hold_claude_relay();
    }

    /// Register this session's relay of Claude Code's prompts with its jobs
    /// handle, which the front end holds for as long as it holds the
    /// session, so a background agent's prompt between turns reaches it
    /// (D109), and the session's id, so its Claude Code process stops once
    /// the session is let go (#257). The relay only when the session runs
    /// Claude Code's own tools.
    fn hold_claude_relay(&self) {
        // Its Claude Code process lives as long as the front end holds the
        // session (#257), whoever's tools it runs.
        if self.model.provider.protocol == telchar_ai::Protocol::ClaudeAgent {
            self.jobs.hold_claude_session(&self.id);
        } else {
            // It moved to another provider: its Claude Code process stops.
            self.jobs.release_claude_session();
        }
        if !self.claude_own_tools() {
            return;
        }
        let relay = crate::providers::claude_agent::SessionRelay {
            gate: self.gate.clone(),
            questioner: self.questioner.clone(),
            turn: self.claude_turn.clone(),
            between: self.jobs.claude_between_turns(),
        };
        self.jobs
            .hold_claude_relay(telchar_ai::claude_agent::relay::register(
                &self.id,
                Arc::new(relay),
            ));
        // A front end waiting on the idle session wakes when Claude Code
        // starts a turn by itself (D109).
        self.jobs
            .set_claude_watch(Arc::new(ClaudeWatchFor(self.id.clone())));
        // `telchar session list` reads what runs from the database (D109).
        if let Some(db) = &self.store {
            self.jobs.hold_claude_rows(&self.id, db.clone());
        }
    }

    /// Claude Code's background agents running for this session now
    /// (D109), oldest first.
    pub fn claude_agents(&self) -> Vec<telchar_ai::claude_agent::tasks::Task> {
        if self.model.provider.protocol != telchar_ai::Protocol::ClaudeAgent {
            return Vec::new();
        }
        telchar_ai::claude_agent::global().agents(&self.id)
    }

    /// Replace the environment this session's shell commands run in
    /// (OpenCode's `Session.environment`); see
    /// [`tool::shell::Jobs::set_environment`]. It goes with the jobs handle,
    /// so a rebuilt session that adopts them keeps it.
    pub fn set_environment(&self, variables: Option<std::collections::BTreeMap<String, String>>) {
        self.jobs.set_environment(variables);
    }

    /// The environment set with [`Session::set_environment`], if any.
    pub fn environment(&self) -> Option<std::collections::BTreeMap<String, String>> {
        self.jobs.environment()
    }

    /// Kills this session's commands from a signal handler, or waits for
    /// one to finish while the session is idle (see [`tool::shell::Reaper`]).
    pub fn reaper(&self) -> tool::shell::Reaper {
        self.jobs.reaper()
    }

    /// Stop every command this session still runs (SIGTERM to each process
    /// group, SIGKILL after a grace period).
    pub async fn stop_background(&self) {
        self.jobs.stop_all().await;
    }

    /// Report background commands that finished since the turn ended and
    /// let the model carry on (OpenCode resumes a session with each
    /// finished command's notice). Does nothing when none finished.
    pub fn resume_background<'a>(
        &'a mut self,
        sink: &'a mut dyn Sink,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>> {
        // A turn of its own for the front end (D120): a stop at the limit
        // before it was the earlier turn's. `settle_background`, which a
        // one-shot caller's turn goes on with, keeps it.
        self.turn.step_limit = None;
        Box::pin(self.resume_inner(sink))
    }

    /// When a resume may start again after the last ones failed before
    /// reporting their commands (`None`: now). A front end that wakes the
    /// session for finished commands waits until then instead of retrying
    /// at once, which with a persistent failure (the store, another
    /// process holding the turn) would spin; [`Session::resume_background`]
    /// called earlier waits for it itself.
    pub fn resume_due(&self) -> Option<std::time::Instant> {
        self.turn
            .resume_due
            .filter(|due| *due > std::time::Instant::now())
    }

    /// What to do for this idle session's background commands. `held` is
    /// the front end's hold after the user interrupted a turn (set it to
    /// `Some(background_finished())` then): the commands already finished
    /// are not resumed for until another one finishes, so an interrupt is
    /// not followed by a turn the user did not ask for. The hold lowers as
    /// commands are reported and ends when one more finishes.
    ///
    /// On Claude Code's own tools a turn Claude Code started by itself (a
    /// background agent's report, D109) resumes the session too, hold or
    /// not: Claude Code doesn't hold it. While its background tasks run,
    /// the front end waits ([`IdleWake::Finish`], whose
    /// [`tool::shell::Reaper::wait_more`] also wakes for them).
    pub fn idle_wake(&self, held: &mut Option<usize>) -> IdleWake {
        let finished = self.background_finished();
        if let Some(h) = *held {
            *held = (finished <= h).then_some(finished);
        }
        if (finished > 0 && held.is_none()) || self.claude_turn_waiting() {
            return match self.resume_due() {
                Some(due) => IdleWake::At(due),
                None => IdleWake::Resume,
            };
        }
        if self.background_running() > 0 || self.claude_wakeful() {
            IdleWake::Finish(finished)
        } else {
            IdleWake::Idle
        }
    }

    /// Whether a turn Claude Code started by itself waits to be shown
    /// (D109): [`Session::resume_background`] shows it.
    pub fn claude_turn_waiting(&self) -> bool {
        self.claude_own_tools() && telchar_ai::claude_agent::global().turn_waiting(&self.id)
    }

    /// Whether Claude Code may yet start a turn by itself for this
    /// session: one of its background tasks runs, or such a turn does.
    pub fn claude_wakeful(&self) -> bool {
        self.claude_own_tools() && telchar_ai::claude_agent::global().wakeful(&self.id)
    }

    /// Show every turn Claude Code started by itself that waits (D109), each
    /// as a turn of its own: headed with the background tasks it reports
    /// (`background agent "Review the parser" finished`), their reports
    /// recorded in the history before its reply (so the next request
    /// continues Claude's session), its reply read as Claude Code writes
    /// it. The turn is held already.
    async fn adopt_claude_turns(&mut self, sink: &mut dyn Sink) -> Result<()> {
        // Bounded: Claude Code can't start turns faster than they are read,
        // and the registry keeps a few at most.
        for _ in 0..telchar_ai::claude_agent::registry::MAX_SHOWN {
            if !self.claude_own_tools() {
                return Ok(());
            }
            let Some(reports) = telchar_ai::claude_agent::global().adoptable(&self.id).await else {
                return Ok(());
            };
            if let Some(results) = runner::unsettled(&self.messages) {
                self.push(results)?;
            }
            for r in &reports {
                sink.report(&r.heading(), &r.text());
            }
            if reports.is_empty() {
                sink.notice("Claude Code continued on its own");
            } else {
                // Once: a resume after a step that failed before the turn
                // was taken (it still waits) finds the report recorded.
                let m = telchar_ai::claude_agent::report::message(&reports);
                if self.messages.last() != Some(&m) {
                    self.push(m)?;
                }
            }
            self.turn.stopped = None;
            self.turn.refusals.clear();
            self.claude_adopt = true;
            let r = self.run_steps(sink).await;
            self.claude_adopt = false;
            r?;
            if self.turn.stopped.is_some() {
                return Ok(());
            }
        }
        Ok(())
    }

    /// Record the reports Claude Code folded into the turn that just
    /// replied (D109), right after its reply, as the record of Claude's
    /// session has them.
    fn record_claude_reports(&mut self, sink: &mut dyn Sink) -> Result<()> {
        if self.model.provider.protocol != telchar_ai::Protocol::ClaudeAgent {
            return Ok(());
        }
        let reports = telchar_ai::claude_agent::global().take_carried(&self.id);
        if reports.is_empty() {
            return Ok(());
        }
        for r in &reports {
            sink.report(&r.heading(), &r.text());
        }
        self.push(telchar_ai::claude_agent::report::message(&reports))
    }

    async fn resume_inner(&mut self, sink: &mut dyn Sink) -> Result<()> {
        if self.claude_turn_waiting() {
            let id = self.id.clone();
            return crate::auto_mode::in_turn(id, self.resume_claude(sink)).await;
        }
        let finished = self.jobs.finished();
        if finished.is_empty() {
            return Ok(());
        }
        if let Some(due) = self.resume_due() {
            tokio::time::sleep_until(due.into()).await;
        }
        let id = self.id.clone();
        let result = crate::auto_mode::in_turn(id, self.resume_turn(sink, &finished)).await;
        let still = self.jobs.finished();
        if result.is_err() && finished.iter().any(|j| still.iter().any(|s| s.id == j.id)) {
            // Failed before the model saw them: they are still waiting, so
            // a caller waking on them would come straight back.
            self.turn.resume_failures = self.turn.resume_failures.saturating_add(1);
            let wait = resume_backoff(self.turn.resume_failures).mul_f64(self.turn.retry_scale);
            self.turn.resume_due = Some(std::time::Instant::now() + wait);
        } else {
            self.turn.resume_failures = 0;
            self.turn.resume_due = None;
        }
        result
    }

    async fn resume_turn(
        &mut self,
        sink: &mut dyn Sink,
        finished: &[tool::shell::Job],
    ) -> Result<()> {
        // A turn like any other: one at a time across processes, after
        // what others appended meanwhile.
        let _lease = self.take_turn(sink).await?;
        for j in finished {
            sink.notice(&format!(
                "background command {} finished ({})",
                j.id,
                short_command(&j.command)
            ));
        }
        if let Some(results) = runner::unsettled(&self.messages) {
            self.push(results)?;
        }
        self.note_effort_switch()?;
        self.turn.stopped = None;
        self.turn.refusals.clear();
        let result = self.run_steps(sink).await;
        // Going idle leaves a background summary time to finish.
        if result.is_ok() {
            self.precompute_idle();
        }
        // Its edits went into the last turn's checkpoint: another end for
        // it, so its diff covers them too.
        if self.parent.is_none() && self.stored && self.loaded.config.snapshots.unwrap_or(true) {
            if let Some(snaps) = Snapshots::for_project(&self.root) {
                if let Some(tree) = tokio::task::block_in_place(|| snaps.end(&self.id)) {
                    self.record(&Record::TurnEnd { tree })?;
                }
            }
        }
        if let (Some(s), true) = (&self.store, self.stored) {
            self.save_usage(s);
        }
        result
    }

    /// Show the turns Claude Code started by itself as resumed turns (D109),
    /// backing off as a failed resume of commands does.
    async fn resume_claude(&mut self, sink: &mut dyn Sink) -> Result<()> {
        if let Some(due) = self.resume_due() {
            tokio::time::sleep_until(due.into()).await;
        }
        let result = async {
            let _lease = self.take_turn(sink).await?;
            self.note_effort_switch()?;
            let result = self.adopt_claude_turns(sink).await;
            if result.is_ok() {
                self.precompute_idle();
            }
            if let (Some(st), true) = (&self.store, self.stored) {
                let outcome = if result.is_ok() {
                    "succeeded"
                } else {
                    "failed"
                };
                let _ = st.set_idle(&self.id, outcome);
                self.save_usage(st);
            }
            result
        }
        .await;
        if result.is_err() && self.claude_turn_waiting() {
            self.turn.resume_failures = self.turn.resume_failures.saturating_add(1);
            let wait = resume_backoff(self.turn.resume_failures).mul_f64(self.turn.retry_scale);
            self.turn.resume_due = Some(std::time::Instant::now() + wait);
        } else {
            self.turn.resume_failures = 0;
            self.turn.resume_due = None;
        }
        result
    }

    /// Run a turn on the prompt already stored at the end of this session
    /// (an automation's admitted handoff): nothing is appended before the
    /// model runs, so a retry after a restart continues from the last saved
    /// message. Does nothing when the stored history already ends with an
    /// answer.
    pub fn continue_turn<'a>(
        &'a mut self,
        sink: &'a mut dyn Sink,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>> {
        let id = self.id.clone();
        Box::pin(crate::auto_mode::in_turn(id, async move {
            let _lease = self.take_turn(sink).await?;
            if !store::awaits_reply(&self.messages) {
                return Ok(());
            }
            if let Some(results) = runner::unsettled(&self.messages) {
                self.push(results)?;
            }
            self.note_effort_switch()?;
            self.turn.stopped = None;
            self.turn.step_limit = None;
            self.turn.refusals.clear();
            let result = self.run_steps(sink).await;
            if let (Some(st), true) = (&self.store, self.stored) {
                let outcome = if result.is_ok() {
                    "succeeded"
                } else {
                    "failed"
                };
                let _ = st.set_idle(&self.id, outcome);
            }
            self.finish_title().await;
            if result.is_ok() {
                self.precompute_idle();
            }
            if let (Some(s), true) = (&self.store, self.stored) {
                self.save_usage(s);
            }
            result
        }))
    }

    /// Wait for this session's background commands and let the model act on
    /// each result, until none are left: what a one-shot caller does after
    /// [`Session::prompt`] (OpenCode's `run` waits for the jobs its prompt
    /// started, then exits). A command that never ends (a dev server) keeps
    /// this waiting until it is stopped.
    pub fn settle_background<'a>(
        &'a mut self,
        sink: &'a mut dyn Sink,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>> {
        Box::pin(async move {
            self.settle_claude(sink, &mut |_| {}).await?;
            while self.jobs.running_or_unreported() > 0 {
                if self.turn.stopped.is_some() {
                    return Ok(());
                }
                if self.jobs_pending() == 0 {
                    let running = self.jobs.running_jobs();
                    let names: Vec<String> = running
                        .iter()
                        .map(|j| format!("{} ({})", j.id, short_command(&j.command)))
                        .collect();
                    sink.notice(&format!(
                        "waiting for {} background command{}: {}",
                        running.len(),
                        if running.len() == 1 { "" } else { "s" },
                        names.join(", ")
                    ));
                    self.jobs.wait_any().await;
                }
                self.resume_inner(sink).await?;
                self.settle_claude(sink, &mut |_| {}).await?;
            }
            Ok(())
        })
    }

    /// Wait for Claude Code's background agents and workflows (D109),
    /// showing each turn Claude Code starts by itself with their reports,
    /// until none runs and none waits: what a one-shot caller (`telchar
    /// run`, a headless agent's request) does after its turn, so the
    /// request stays open while they work and their prompts still reach
    /// whoever sent it (they are asked as the turn's). `waiting` is told
    /// how many agents run each time that changes, beside the notice.
    /// Background shells and monitors aren't waited for (Q4): they need
    /// not end.
    pub fn settle_claude<'a>(
        &'a mut self,
        sink: &'a mut dyn Sink,
        waiting: &'a mut (dyn FnMut(usize) + Send),
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>> {
        Box::pin(async move {
            if !self.claude_own_tools() {
                return Ok(());
            }
            let registry = telchar_ai::claude_agent::global();
            let flag = self.claude_turn.clone();
            let mut told: Option<usize> = None;
            loop {
                if self.turn.stopped.is_some() {
                    return Ok(());
                }
                let mut wake = registry.wake(&self.id);
                wake.mark_unchanged();
                if registry.turn_waiting(&self.id) {
                    // Asked as the turn's while the request stays open.
                    let _open = TurnFlag::on(&flag);
                    let id = self.id.clone();
                    crate::auto_mode::in_turn(id, self.resume_claude(sink)).await?;
                    continue;
                }
                let agents = registry.agents(&self.id);
                // An agent's end is followed by the turn its report starts:
                // waited for a while too (REPORT_GRACE).
                // Agents and workflows only: a background shell or monitor
                // (a dev server) may never end.
                if !registry.settling(&self.id) {
                    return Ok(());
                }
                if told != Some(agents.len()) && !agents.is_empty() {
                    told = Some(agents.len());
                    let names: Vec<String> = agents
                        .iter()
                        .map(|a| format!("\"{}\"", a.description))
                        .collect();
                    sink.notice(&format!(
                        "waiting for {} background agent{}: {}",
                        agents.len(),
                        if agents.len() == 1 { "" } else { "s" },
                        names.join(", ")
                    ));
                    waiting(agents.len());
                }
                let _open = TurnFlag::on(&flag);
                // Bounded, so a turn that never came is given up on.
                let grace = telchar_ai::claude_agent::REPORT_GRACE;
                if let Ok(Err(_)) = tokio::time::timeout(grace, wake.changed()).await {
                    return Ok(());
                }
            }
        })
    }

    /// A request Claude Code's registry held because the history changed
    /// (an undo, a branch, a compaction: a new Claude Code process) while
    /// background agents run, or the turn Claude Code starts with one's
    /// report runs or is expected (D109, Q6; #212). Nothing was sent or
    /// stopped.
    ///
    /// - **The change can wait** (anything but the compaction after Claude
    ///   Code rejected the prompt as too long, mid-turn): wait until the
    ///   agents end, and the turn their reports start, saying so once per
    ///   count of agents, or once for a report still to come. Whatever
    ///   stops the turn (Esc, a device's stop) calls the wait off with it.
    /// - **It can't:** stop them, each noted [`registry::STOPPED_RESTART`],
    ///   and say how many stopped, and that a report's turn was cut short
    ///   when one ran or was expected.
    ///
    /// On Claude Code's own tools Telchar compacts only while Claude Code
    /// would start from Telchar's history (D119): an undo or branch with
    /// no checkpoint to branch at can still get here with agents running.
    ///
    /// The caller then sends the request again.
    async fn hold_for_claude_agents(&mut self, sink: &mut dyn Sink) {
        use telchar_ai::claude_agent::registry;
        let claude = telchar_ai::claude_agent::global();
        if self.claude_history_urgent {
            // A report's turn beside the agents: the restart cuts it.
            let reporting = claude.own_turn_running(&self.id)
                || (claude.settling(&self.id) && claude.agents(&self.id).is_empty());
            let n = claude.allow_restart(&self.id).await;
            if n > 0 {
                sink.notice(&registry::history_stopped_notice(n));
            }
            if reporting {
                sink.notice(registry::HISTORY_CUT_NOTICE);
            }
            return;
        }
        let mut told: Option<usize> = None;
        let mut waited = false;
        loop {
            let mut wake = claude.wake(&self.id);
            wake.mark_unchanged();
            if !claude.settling(&self.id) {
                break;
            }
            let agents = claude.agents(&self.id);
            // A report still to come is said only when nothing else was:
            // after the agents' notice, it is part of their end.
            if told.is_none() || (!agents.is_empty() && told != Some(agents.len())) {
                told = Some(agents.len());
                if agents.is_empty() {
                    sink.notice(registry::HISTORY_REPORT_NOTICE);
                } else {
                    sink.notice(&registry::history_wait_notice(&agents));
                }
            }
            waited = true;
            // Bounded: the end of a report's grace period bumps nothing.
            let _ = tokio::time::timeout(CLAUDE_HOLD_POLL, wake.changed()).await;
        }
        if !waited {
            // It settled between the registry's look and this one: a
            // moment before the request goes again, never a tight loop.
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    fn jobs_pending(&self) -> usize {
        // Finished but not yet reported jobs (peek without taking), counted
        // under one lock: the difference of two counts taken apart
        // underflowed when a job started in between.
        self.jobs.finished().len()
    }

    /// Tell the model about background commands that finished since its last step.
    /// Also tells it about commands the user moved to the background
    /// ([`tool::shell::Jobs::background_all`]), first.
    fn report_finished_jobs(&mut self) -> Result<()> {
        let moved = self.jobs.take_moved();
        let done = self.jobs.take_finished();
        if done.is_empty() && moved.is_empty() {
            return Ok(());
        }
        let note = (!moved.is_empty()).then(|| Part::text(tool::shell::moved_note(&moved)));
        let parts = note
            .into_iter()
            .chain(
                done.iter()
                    .map(|j| Part::text(tool::shell::notification(j, self.limits))),
            )
            .collect();
        self.reconcile_plan()?;
        self.push(Message {
            role: Role::User,
            parts,
        })
    }

    fn allowed(&self, action: &str, resource: &str, title: String) -> Result<(), String> {
        self.allowed_with(action, vec![resource.into()], name_save(resource), title)
    }

    /// [`Session::allowed`] for a relayed turn's reply to its own
    /// request's sender ([`crate::permission::Gate::assert_own_reply`]):
    /// never sent to auto mode's classifier (#457).
    fn allowed_own_reply(&self, action: &str, resource: &str, title: String) -> Result<(), String> {
        let req = crate::permission::Request {
            action: action.into(),
            resources: vec![resource.into()],
            save: name_save(resource),
            title,
            access: None,
        };
        let gate = &self.gate;
        tokio::task::block_in_place(|| gate.assert_own_reply(&req)).map_err(|e| e.to_string())
    }

    /// A permission check whose remembered ("always") answer covers `save`.
    fn allowed_with(
        &self,
        action: &str,
        resources: Vec<String>,
        save: Vec<String>,
        title: String,
    ) -> Result<(), String> {
        let gate = &self.gate;
        let req = crate::permission::Request {
            action: action.into(),
            resources,
            save,
            title,
            access: None,
        };
        tokio::task::block_in_place(|| gate.assert(&req)).map_err(|e| e.to_string())
    }

    fn run_todowrite(&mut self, input: &serde_json::Value, sink: &mut dyn Sink) -> (String, bool) {
        if let Err(e) = self.allowed("todowrite", "*", "Update the todo list".into()) {
            return (e, true);
        }
        match tool::todo::parse(&tool::repair(input)) {
            Ok(todos) => {
                self.todos = todos;
                sink.todos(&self.todos);
                // Stored with the step's results (#379): what a session
                // opened again shows, whatever a hook did to the input.
                self.applied_todos = Some(self.todos.clone());
                (tool::todo::summarize(&self.todos), false)
            }
            Err(e) => (e, true),
        }
    }

    /// The model's final text in the latest assistant message: what a
    /// request a turn didn't answer itself is answered with.
    pub fn last_answer(&self) -> String {
        self.messages
            .iter()
            .rev()
            .find(|m| m.role == Role::Assistant)
            .map(|m| {
                m.parts
                    .iter()
                    .filter_map(|p| {
                        if let Part::Text(t) = p {
                            Some(t.as_str())
                        } else {
                            None
                        }
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    async fn run_plugin_tool(
        &self,
        plugins: &crate::plugin::Registry,
        name: &str,
        input: &serde_json::Value,
    ) -> (String, bool) {
        let Some(t) = self
            .plugin_tools(plugins)
            .into_iter()
            .find(|t| t.name() == name)
        else {
            return (
                format!("The {name} tool is not available to this agent."),
                true,
            );
        };
        if let Err(e) = self.allowed(name, "*", format!("Run plugin tool {name}")) {
            return (e, true);
        }
        let ctx = crate::plugin::ToolContext {
            cwd: self.cwd.clone(),
            root: self.root.clone(),
            session_id: self.id.clone(),
            model: self.model_spec.clone(),
            config: Arc::new(self.loaded.config.clone()),
        };
        match t.execute(ctx, tool::repair(input)).await {
            Ok(text) => (
                tool::truncate(&text, self.limits, &paths::session_output_dir(&self.id)),
                false,
            ),
            Err(e) => (e, true),
        }
    }

    /// MCP tools this agent may use: hidden when its rules deny the tool
    /// outright, by the name it is offered under or, for a tool renamed
    /// after a collision, by the shared name rules were written for.
    pub(crate) fn permitted_mcp(&self) -> Vec<crate::mcp::McpTool> {
        let rules = &self.agent.permissions;
        let denied = |name: &str| {
            crate::permission::evaluate(name, "*", rules) == crate::permission::Effect::Deny
        };
        self.mcp
            .tools()
            .into_iter()
            .filter(|t| !denied(&t.name) && !denied(&t.shared_name()))
            // A name Telchar's own tools or intake checks use (D113).
            .filter(|t| !tool::reserved(&t.name))
            // tailbus's tools that only the runtime calls (D91).
            .filter(|t| {
                !crate::tailbus_peer::runtime_only(
                    self.tailbus_server.as_deref(),
                    &t.server,
                    &t.remote,
                )
            })
            // tailbus's `hop`, which Telchar fills in itself (D125).
            .map(|mut t| {
                t.schema = crate::tailbus_peer::model_schema(
                    self.tailbus_server.as_deref(),
                    &t.server,
                    &t.remote,
                    &t.schema,
                );
                t
            })
            .collect()
    }

    /// `list_mcp_resources` and `read_mcp_resource`, when a connected server
    /// has resources and the rules do not deny them.
    fn resource_tools(&self) -> Vec<telchar_ai::ToolSpec> {
        if self.mcp.resource_servers().is_empty() {
            return vec![];
        }
        crate::mcp::resource_tools()
            .into_iter()
            .filter(|(name, ..)| {
                crate::permission::evaluate(name, "*", &self.agent.permissions)
                    != crate::permission::Effect::Deny
            })
            .map(|(name, description, parameters)| telchar_ai::ToolSpec {
                name: name.into(),
                description,
                parameters,
                freeform: None,
            })
            .collect()
    }

    /// `list_mcp_events`, when a connected server offers events and the
    /// rules deny neither it nor watching events everywhere
    /// (`watch_mcp_event`, as unattended runs do).
    fn events_tools(&self) -> Vec<telchar_ai::ToolSpec> {
        let rules = &self.agent.permissions;
        let denied = |action: &str| {
            crate::permission::evaluate(action, "*", rules) == crate::permission::Effect::Deny
        };
        if self.mcp.event_servers().is_empty()
            || denied(crate::mcp::LIST_EVENTS)
            || denied(crate::automation::WATCH_EVENT)
        {
            return vec![];
        }
        let (name, description, parameters) = crate::mcp::events_tool();
        vec![telchar_ai::ToolSpec {
            name: name.into(),
            description,
            parameters,
            freeform: None,
        }]
    }

    /// List one server's push events, asking `list_mcp_events` with the
    /// server as the resource; a rule denying `watch_mcp_event` on it denies
    /// this too, since the listing is only for watching them.
    async fn run_events_tool(&self, input: &serde_json::Value) -> (String, bool) {
        let input = tool::repair(input);
        let Some(server) = input["server"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return ("`server` is required".into(), true);
        };
        let server = server.to_string();
        if let Err(e) = self.gate.assert_not_denied(
            crate::automation::WATCH_EVENT,
            std::slice::from_ref(&server),
        ) {
            return (e.to_string(), true);
        }
        let title = format!(
            "List the events MCP server {} sends",
            crate::automation::quote(&server, 200)
        );
        if let Err(e) = self.allowed_with(
            crate::mcp::LIST_EVENTS,
            vec![server.clone()],
            crate::permission::literal_saves(std::slice::from_ref(&server)),
            title,
        ) {
            return (e, true);
        }
        match self.mcp.list_push_events(&server).await {
            Ok(v) => (
                tool::truncate(
                    &serde_json::to_string_pretty(&v).unwrap_or_default(),
                    self.limits,
                    &paths::session_output_dir(&self.id),
                ),
                false,
            ),
            Err(e) => (format!("{e:#}"), true),
        }
    }

    async fn run_resource_tool(&self, name: &str, input: &serde_json::Value) -> (String, bool) {
        let input = tool::repair(input);
        let server = input["server"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let result = if name == crate::mcp::LIST_RESOURCES {
            // Listing every server checks each name, so per-server rules still apply.
            let servers = match server {
                Some(s) => vec![s.to_string()],
                None => self.mcp.resource_servers(),
            };
            let title = format!("List MCP resources from {}", servers.join(", "));
            match self.allowed_with(
                name,
                servers.clone(),
                crate::permission::literal_saves(&servers),
                title,
            ) {
                Err(e) => return (e, true),
                Ok(()) => self
                    .mcp
                    .list_resources(server)
                    .await
                    .map(|v| serde_json::to_string_pretty(&v).unwrap_or_default()),
            }
        } else {
            let (Some(server), Some(uri)) = (server, input["uri"].as_str()) else {
                return ("`server` and `uri` are required".into(), true);
            };
            let resource = format!("{server}:{uri}");
            let title = format!("Read MCP resource {resource}");
            // Every resource of the server, when its name means only
            // itself as a pattern (#502); else nothing is saved.
            let save = crate::permission::literal_saves(&[server.to_string()])
                .into_iter()
                .map(|s| format!("{s}:*"))
                .collect();
            if let Err(e) = self.allowed_with(name, vec![resource], save, title) {
                return (e, true);
            }
            self.mcp
                .read_resource_in(server, uri, Some(&paths::session_output_dir(&self.id)))
                .await
                .map_err(|e| anyhow!("Unable to read MCP resource {server}:{uri}: {e:#}"))
        };
        match result {
            Ok(text) => (
                tool::truncate(&text, self.limits, &paths::session_output_dir(&self.id)),
                false,
            ),
            Err(e) => (format!("{e:#}"), true),
        }
    }

    /// The `<mcp_instructions>` block for servers whose tools this session can
    /// reach, directly or through Code Mode (OpenCode's rule).
    fn mcp_instructions(&self, code: &[crate::codemode::Entry]) -> Vec<(String, String, bool)> {
        let direct = self.mcp_tools();
        self.mcp
            .instructions()
            .into_iter()
            .filter_map(|(server, text)| {
                let in_code = code.iter().any(|e| e.namespace == server);
                let in_direct = direct.iter().any(|t| t.server == server);
                (in_code || in_direct).then_some((server, text, in_code))
            })
            .collect()
    }

    /// The prompt a custom command sends: its template filled in, or an MCP
    /// server's prompt fetched with the arguments.
    pub async fn expand_command(&self, c: &crate::command::Command, args: &str) -> Result<String> {
        match &c.mcp {
            Some((server, name)) => self.mcp.prompt_text(server, name, args).await,
            None => {
                let text = crate::command::expand(&c.template, args);
                // A command file may come from the repository: what it runs
                // asks permission as the `shell` tool would, and runs in the
                // same sandbox, with the session's own temp folder (held by
                // its jobs).
                let ctx = Ctx {
                    jobs: Some(self.jobs.clone()),
                    ..self.attach_ctx()
                };
                // Whether it runs sandboxed is settled here, off the async
                // workers, and only when it runs a command.
                let decision = if crate::command::has_shell(&text) {
                    Some(self.jobs.sandbox_decision_async().await)
                } else {
                    None
                };
                let allow = |cmd: &str| match &decision {
                    Some(d) => {
                        crate::tool::shell::prepare_template_decided(&ctx, cmd, &self.cwd, d)
                    }
                    None => crate::tool::shell::prepare_template(&ctx, cmd, &self.cwd),
                };
                crate::command::interpolate_shell(&text, &self.shell, &self.cwd, &allow).await
            }
        }
    }

    /// Run a custom or MCP command, shown in the history as `shown`: its
    /// prompt sent in this session, or, for a subagent command (see
    /// [`crate::command::Command::runs_as_subagent`]), sent to a child
    /// session of the command's agent (else this session's) on the
    /// command's model (else that agent's, else this session's), whose
    /// report then joins this session as an exchange. Switching this
    /// session's agent and model for other commands is the caller's (it
    /// builds the session).
    pub async fn run_command(
        &mut self,
        shown: &str,
        c: &crate::command::Command,
        args: &str,
        media: Vec<telchar_ai::Media>,
        sink: &mut dyn Sink,
    ) -> Result<()> {
        // Its prompt, if it sends one here, was typed as `shown`.
        self.typed = Some(shown.to_string());
        if let Some(name) = &c.plugin {
            let plugins = crate::plugin::active();
            let found = plugins
                .commands(&self.loaded.config)
                .into_iter()
                .find(|p| p.name() == name)
                .ok_or_else(|| anyhow!("Command not found: {name}"))?;
            let ctx = crate::plugin::CommandContext {
                session_id: self.id.clone(),
                cwd: self.cwd.clone(),
                root: self.root.clone(),
                args: args.to_string(),
                media: media.clone(),
            };
            return match found.execute(ctx).await {
                Ok(Some(text)) => self.prompt_from(Origin::Engine, &text, media, sink).await,
                Ok(None) => Ok(()),
                Err(e) => Err(anyhow!("{e}")),
            };
        }
        let text = self.expand_command(c, args).await?;
        if !c.runs_as_subagent(&self.loaded.config) {
            return self.prompt_from(Origin::Engine, &text, media, sink).await;
        }
        let agent_id = c.agent.clone().unwrap_or_else(|| self.agent.id.clone());
        let target = agent::resolve(&self.loaded.config, &agent_id)
            .ok_or_else(|| anyhow!("unknown agent {agent_id:?}"))?;
        let model = c
            .model
            .clone()
            .or(target.model)
            .unwrap_or_else(|| self.model_spec.clone());
        let name = shown
            .trim_start_matches('/')
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_string();
        let label = c.description.clone().unwrap_or(name);
        let store = self.child_store().map_err(|e| anyhow!(e))?;
        let task = format!("{}\n{text}", tool::subagent::PREAMBLE);
        let report = match self
            .spawn_child(agent_id, Some(model), label, task, None, store, sink)
            .await
        {
            Ok(r) | Err(r) => r,
        };
        self.append_exchange(shown, &report, &Usage::default())
    }

    /// The output limit a step or compaction asks for: the model's, except
    /// on the `openai` provider (key or ChatGPT sign-in), where OpenCode
    /// asks for none: the ChatGPT backend rejects a requested limit and
    /// OpenAI counts one against rate limits. The limit still sizes the
    /// context budget.
    pub(crate) fn requested_output(&self) -> Option<u32> {
        if self.model.provider_id == crate::providers::chatgpt::ID {
            return None;
        }
        self.model.max_output
    }

    fn codemode_on(&self) -> bool {
        self.loaded.config.codemode != Some(false)
            && crate::permission::evaluate(crate::codemode::TOOL, "*", &self.agent.permissions)
                != crate::permission::Effect::Deny
    }

    /// Where `full_codemode` puts this session's built-ins (see
    /// [`crate::codemode::placement`]): the ones hidden, and the ones
    /// called from inside `execute`. Both empty without it, or without
    /// `execute`.
    fn placement(&self) -> (Vec<Tool>, Vec<Tool>) {
        use crate::codemode::placement;
        if self.loaded.config.full_codemode != Some(true) || !self.codemode_on() {
            return (vec![], vec![]);
        }
        let (base, _) = crate::config::split_variant(&self.model_spec);
        let (pid, id) = base.split_once('/').unwrap_or(("", base));
        let family = self
            .loaded
            .config
            .models_dev
            .as_ref()
            .and_then(|c| c.catalog().model(pid, id).and_then(|m| m.family.clone()));
        let model = placement::Model {
            provider_id: self.model.provider_id.clone(),
            id: id.to_string(),
            model_id: self.model.model_id.clone(),
            family,
            canonical: None,
        };
        let placed = placement::model_tools(Some(&model), true, true);
        let hidden = self
            .tools
            .iter()
            .copied()
            .filter(|t| placement::FULL_CODE_MODE_HIDDEN.contains(&t.name()))
            .collect();
        let inside = if placement::strong(Some(&model)) {
            self.tools
                .iter()
                .copied()
                .filter(|t| {
                    placement::CODE_MODE_BUILTINS.contains(&t.name())
                        && !placed.hidden.contains(t.name())
                })
                .collect()
        } else {
            vec![]
        };
        (hidden, inside)
    }

    /// A built-in or MCP tool called from inside `execute` (inner call `n`
    /// of call `outer`), with plugins' per-call hooks as a direct call gets
    /// them: a `tool_before` veto refuses it, and `tool_after` sees (and
    /// may redact) its output. A hook may send the call to another of the
    /// program's own tools (`own`, with their input schemas), as OpenCode's
    /// may: the input is checked against that tool's schema and it runs as
    /// that tool, through that tool's own permission checks; any other name
    /// (a direct tool, `execute`, `fetch`, an unknown one) runs nothing.
    /// Returns the files a built-in changed, as a direct call's progress
    /// reports them.
    async fn run_hooked_in_code(
        &self,
        outer: &str,
        n: usize,
        name: &str,
        input: &serde_json::Value,
        own: &[(&str, &serde_json::Value)],
        builtins: &[&str],
    ) -> (String, bool, Vec<tool::Before>) {
        let plugins = crate::plugin::active();
        let mut call = crate::plugin::ToolCall {
            session_id: self.id.clone(),
            id: format!("{outer}/{n}"),
            name: name.to_string(),
            input: input.clone(),
            agent: self.agent.id.clone(),
        };
        if let Err(refused) = plugins.tool_before(&self.loaded.config, &mut call) {
            let (mut content, mut is_error) = (refused, true);
            plugins.tool_after(&self.loaded.config, &call, &mut content, &mut is_error);
            return (content, true, Vec::new());
        }
        if call.name != name {
            let Some((_, schema)) = own.iter().find(|(t, _)| *t == call.name) else {
                return (runner::not_offered(&call.name), true, Vec::new());
            };
            let repaired = tool::input_repair::repair(&call.input, schema);
            match self.input_schemas.check(&call.name, schema, &repaired) {
                Ok(checked) => call.input = checked,
                Err(e) => return (e, true, Vec::new()),
            }
        }
        let (mut text, mut is_error, before) = if builtins.contains(&call.name.as_str()) {
            self.run_builtin_in_code(&call.name, &call.input).await
        } else {
            // Code Mode hands results to code as JSON, so images and PDFs
            // are noted rather than passed on. A tool that declares an
            // output schema hands over its structured content, the type the
            // catalog shows.
            let (text, failed) = match self.call_mcp(&call.name, &call.input).await {
                Err(e) => (e, true),
                Ok((raw, declared)) => match crate::mcp::structured_result(&raw, declared) {
                    Some(v) => (format!("{}{v}", crate::codemode::JSON_RESULT), false),
                    None => {
                        let (text, failed, media) = self.mcp_content(&raw);
                        let text =
                            crate::mcp::with_media_note(text, &media, "Code Mode returns text");
                        (text, failed)
                    }
                },
            };
            // A reply sent from inside `execute` answers its message, as a
            // direct call's does (#351).
            if !failed {
                self.note_mcp_reply(&call.name, &call.input);
            }
            (text, failed, Vec::new())
        };
        plugins.tool_after(&self.loaded.config, &call, &mut text, &mut is_error);
        (text, is_error, before)
    }

    /// A built-in run from inside `execute`, its hooks already run
    /// ([`Self::run_hooked_in_code`]). Returns the files it changed when it
    /// succeeded (or was a patch, which may fail midway after writing).
    async fn run_builtin_in_code(
        &self,
        name: &str,
        input: &serde_json::Value,
    ) -> (String, bool, Vec<tool::Before>) {
        // A search from inside `execute` draws on the same budget (D89).
        if name == Tool::Websearch.name() {
            if let Err(refused) = self.take_search() {
                return (refused, true, Vec::new());
            }
        }
        let (progress, mut updates) = tokio::sync::mpsc::unbounded_channel();
        let ctx = Ctx {
            cwd: self.cwd.clone(),
            root: self.root.clone(),
            gate: &self.gate,
            shell: self.shell.clone(),
            session_id: self.id.clone(),
            limits: self.limits,
            client: self.client.clone(),
            jobs: Some(self.jobs.clone()),
            websearch: Some(self.loaded.config.websearch.clone()),
            format: self.format.clone(),
            lsp: self.lsp.clone(),
            progress: Some(progress),
        };
        let mut before = Vec::new();
        let r = {
            let run = tool::run(&ctx, name, input);
            tokio::pin!(run);
            let r = loop {
                tokio::select! {
                    r = &mut run => break r,
                    Some(p) = updates.recv() => if let tool::Progress::Change(b) = p {
                        before.push(b);
                    },
                }
            };
            while let Ok(p) = updates.try_recv() {
                if let tool::Progress::Change(b) = p {
                    before.push(b);
                }
            }
            r
        };
        let text = crate::mcp::with_media_note(r.content, &r.media, "Code Mode returns text");
        if r.is_error && name != Tool::Patch.name() {
            before.clear();
        }
        (text, r.is_error, before)
    }

    /// A `fetch` from inside `execute` (inner call `n` of call `outer`),
    /// with plugins' per-call hooks under the `webfetch` tool name, as
    /// built-ins get them ([`Self::run_builtin_in_code`]): `tool_before`
    /// sees (and may change) the request (`url`, `method`, `headers`,
    /// `body` in base64) and its veto refuses it; `tool_after` sees the
    /// response with a UTF-8 body as text ([`fetch::hook_text`]), so it can
    /// redact it.
    ///
    /// [`fetch::hook_text`]: crate::codemode::fetch::hook_text
    async fn run_fetch_in_code(
        &self,
        outer: &str,
        n: usize,
        input: &serde_json::Value,
    ) -> (String, bool) {
        use crate::codemode::fetch;
        let plugins = crate::plugin::active();
        let mut call = crate::plugin::ToolCall {
            session_id: self.id.clone(),
            id: format!("{outer}/{n}"),
            name: Tool::Webfetch.name().to_string(),
            agent: self.agent.id.clone(),
            input: input.clone(),
        };
        if let Err(refused) = plugins.tool_before(&self.loaded.config, &mut call) {
            let (mut content, mut is_error) = (refused, true);
            plugins.tool_after(&self.loaded.config, &call, &mut content, &mut is_error);
            return (content, true);
        }
        match fetch::run(&self.gate, &call.input).await {
            Ok(v) => {
                let (mut text, mut is_error) = (fetch::hook_text(&v), false);
                plugins.tool_after(&self.loaded.config, &call, &mut text, &mut is_error);
                if is_error {
                    return (text, true);
                }
                match fetch::from_hook_text(&text) {
                    Ok(v) => (fetch::result_text(&v), false),
                    Err(e) => (e, true),
                }
            }
            Err(e) => {
                let (mut text, mut is_error) = (e, true);
                plugins.tool_after(&self.loaded.config, &call, &mut text, &mut is_error);
                (text, true)
            }
        }
    }

    /// An OpenAPI call from inside `execute` (inner call `n` of call
    /// `outer`), with plugins' per-call hooks under the `openapi` tool
    /// name. The hooks see `{"tool": <name>, "input": <input>}`;
    /// `tool_before` may change the input (not the tool) and its veto
    /// refuses the call, and `tool_after` sees (and may redact) the result.
    async fn run_openapi_in_code(
        &self,
        outer: &str,
        n: usize,
        name: &str,
        input: &serde_json::Value,
    ) -> (String, bool) {
        let plugins = crate::plugin::active();
        let mut call = crate::plugin::ToolCall {
            session_id: self.id.clone(),
            id: format!("{outer}/{n}"),
            name: crate::codemode::openapi::ACTION.to_string(),
            agent: self.agent.id.clone(),
            input: serde_json::json!({"tool": name, "input": input}),
        };
        if let Err(refused) = plugins.tool_before(&self.loaded.config, &mut call) {
            let (mut content, mut is_error) = (refused, true);
            plugins.tool_after(&self.loaded.config, &call, &mut content, &mut is_error);
            return (content, true);
        }
        let input = call.input["input"].clone();
        let (mut text, mut is_error) = self.run_openapi(name, &input).await;
        plugins.tool_after(&self.loaded.config, &call, &mut text, &mut is_error);
        (text, is_error)
    }

    /// MCP tools offered as direct tool calls.
    fn mcp_tools(&self) -> Vec<crate::mcp::McpTool> {
        let on = self.codemode_on();
        self.permitted_mcp()
            .into_iter()
            .filter(|t| !(on && t.codemode))
            .collect()
    }

    /// Tools callable inside Code Mode.
    fn code_entries(&self) -> Vec<crate::codemode::Entry> {
        if !self.codemode_on() {
            return vec![];
        }
        let local_search = self.search_plan().local;
        let builtins = self
            .placement()
            .1
            .into_iter()
            .filter(|t| local_search || *t != Tool::Websearch)
            .map(|t| {
                let spec = t.spec(&self.shell);
                crate::codemode::Entry {
                    tool: spec.name.clone(),
                    namespace: String::new(),
                    name: spec.name,
                    description: spec.description,
                    schema: spec.parameters,
                    output: None,
                    freeform: spec.freeform.is_some(),
                }
            });
        let mut entries: Vec<_> = self
            .permitted_mcp()
            .into_iter()
            .filter(|t| t.codemode)
            .map(|t| crate::codemode::Entry {
                tool: t.name.clone(),
                namespace: t.server.clone(),
                name: t.remote.clone(),
                description: t.description.clone(),
                schema: t.schema.clone(),
                output: t.output_schema.clone(),
                freeform: false,
            })
            .chain(builtins)
            .collect();
        let rules = &self.agent.permissions;
        for api in crate::codemode::openapi::loaded(&self.loaded.config.openapi, &self.root) {
            let extra = api.entries(|t| {
                let r = crate::codemode::openapi::template_resource(t);
                crate::permission::evaluate(crate::codemode::openapi::ACTION, &r, rules)
                    != crate::permission::Effect::Deny
            });
            crate::codemode::openapi::merge_entries(&mut entries, extra);
        }
        entries
    }

    /// An OpenAPI operation called from Code Mode: its result as the
    /// program's value, or the error.
    async fn run_openapi(&self, name: &str, input: &serde_json::Value) -> (String, bool) {
        use crate::codemode::openapi;
        let apis = openapi::loaded(&self.loaded.config.openapi, &self.root);
        let Some((api, t)) = openapi::find(&apis, name) else {
            return (
                format!("The {name} tool is not available to this agent."),
                true,
            );
        };
        match openapi::call(api, t, input, &self.gate).await {
            Ok(v) => (openapi::result_text(&v), false),
            Err(e) => (e, true),
        }
    }

    /// An image or video generation call: it starts a background job.
    async fn run_media_generate(&self, name: &str, input: &serde_json::Value) -> (String, bool) {
        let input = tool::repair(input);
        let ctx = Ctx {
            cwd: self.cwd.clone(),
            root: self.root.clone(),
            gate: &self.gate,
            shell: self.shell.clone(),
            session_id: self.id.clone(),
            limits: self.limits,
            client: self.client.clone(),
            jobs: Some(self.jobs.clone()),
            websearch: None,
            format: None,
            lsp: None,
            progress: None,
        };
        let env = tool::image_generate::Env {
            config: &self.loaded.config,
            provider: Some(self.model.provider_id.as_str()),
            store: self.store.as_ref().and_then(|s| s.path()),
            gate: self.gate.clone(),
            jobs: self.jobs.clone(),
            retry: crate::generate::Options {
                retry_scale: self.turn.retry_scale,
                ..Default::default()
            },
        };
        let r = if name == tool::image_generate::NAME {
            tool::image_generate::run(&ctx, env, &input).await
        } else {
            tool::video_generate::run(&ctx, env, &input).await
        };
        match r {
            Ok(text) => (text, false),
            Err(e) => (e, true),
        }
    }

    async fn run_automation(&self, input: &serde_json::Value) -> (String, bool) {
        use crate::automation as au;
        let input = tool::repair(input);
        let Some(db) = &self.store else {
            return ("Automations need the session store.".into(), true);
        };
        let s = |k: &str| {
            input[k]
                .as_str()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        };
        let dir = self.cwd.display().to_string();
        let action = s("action").unwrap_or_default();
        // An event trigger needs a connected server offering that push event.
        let trigger = &input["trigger"];
        if action == "create" && trigger["type"] == "event" {
            let (server, event) = (
                trigger["server"].as_str().unwrap_or(""),
                trigger["event"].as_str().unwrap_or(""),
            );
            if let Err(e) = self
                .mcp
                .check_event(server, event, trigger.get("args").filter(|a| !a.is_null()))
                .await
            {
                return (format!("{e:#}"), true);
            }
        }
        // Managing automations outlives this session, so it asks unless a
        // rule names the action: the blanket allow agents start with does
        // not cover it. (Unattended runs deny the tool outright.)
        let explicit = |action: &str, resource: &str, title: String| {
            use crate::permission::{evaluate, policy_denial, Denied, Effect, Gate, Request};
            // A policy deny refuses whatever the rules say.
            if let Some(message) =
                policy_denial(action, &[resource.to_string()], self.gate.configured())
            {
                return Err(Denied::Policy { message }.to_string());
            }
            let rules = self.gate.rules();
            let named = au::explicit_effect(action, resource, &rules);
            // A saved approval must not hide a configured deny.
            let configured = self.gate.configured();
            if named == Effect::Deny
                || au::explicit_effect(action, resource, configured) == Effect::Deny
                || evaluate(action, resource, configured) == Effect::Deny
            {
                let (action, resource) = (action.into(), resource.into());
                return Err(Denied::Blocked { action, resource }.to_string());
            }
            if named == Effect::Allow {
                return self.allowed(action, resource, title);
            }
            let req = Request {
                action: action.into(),
                resources: vec![resource.into()],
                save: vec![],
                title,
                access: None,
            };
            let gate = Gate::new(vec![], self.gate.asker());
            tokio::task::block_in_place(|| gate.assert(&req)).map_err(|e| e.to_string())
        };
        let result: anyhow::Result<String> = (|| match action.as_str() {
            "list" => Ok(au::table(&au::list(db, Some(&dir))?)),
            "create" => {
                let trigger: au::Trigger = serde_json::from_value(input["trigger"].clone())
                    .map_err(|e| anyhow!("trigger: {e}"))?;
                let prompt = s("prompt").ok_or_else(|| anyhow!("`prompt` is required"))?;
                // By default each run is a new child of this session; only
                // `target: "session"` continues this session itself.
                let to = match (s("target").as_deref(), s("agent")) {
                    (Some("session"), Some(_)) => {
                        return Err(anyhow!(
                            "`agent` starts a new session each run, so it can't go with target \"session\""
                        ))
                    }
                    (Some("session"), None) => au::Target::Session {
                        session: self.id.clone(),
                    },
                    (None | Some("child"), Some(a)) => {
                        let target = crate::agent::resolve(&self.loaded.config, &a)
                            .ok_or_else(|| anyhow!("unknown agent {a}"))?;
                        au::check_target(&self.agent.id, &target)?;
                        au::Target::Subagent { subagent: a }
                    }
                    (None | Some("child"), None) => {
                        au::Target::child_of(&self.id, &self.agent.id, &self.model_spec)
                    }
                    (Some(other), _) => {
                        return Err(anyhow!(
                            "unknown target {other:?}; use \"child\" (the default) or \"session\""
                        ))
                    }
                };
                let name = s("name").unwrap_or_else(|| prompt.chars().take(40).collect());
                let action = au::Action::Prompt { prompt, to };
                let expires = s("expires");
                let mut title = au::create_title(&name, &trigger, &action);
                if let Some(e) = &expires {
                    title.push_str(&format!("\nIt stops at {}.", au::quote(e, 200)));
                }
                explicit(au::TOOL, "create", title).map_err(|e| anyhow!(e))?;
                if let au::Trigger::Event {
                    server,
                    event,
                    args,
                } = &trigger
                {
                    let args = match args.as_ref().filter(|a| !a.is_null()) {
                        Some(a) => format!(" with arguments {}", au::quote(&a.to_string(), 600)),
                        None => String::new(),
                    };
                    let title = format!(
                        "Watch {} events from MCP server {}{args}, for automation \"{}\": each event runs it unattended with the event as untrusted data",
                        au::quote(event, 200),
                        au::quote(server, 200),
                        au::quote(&name, 80),
                    );
                    explicit(au::WATCH_EVENT, server, title).map_err(|e| anyhow!(e))?;
                }
                let a = au::create_with(
                    db,
                    au::New {
                        name,
                        directory: dir.clone(),
                        session_id: Some(self.id.clone()),
                        trigger,
                        action,
                    },
                    &au::Opts { expires },
                )?;
                let first = match a.next_due {
                    Some(_) => format!("first run {}", au::when(a.next_due)),
                    None => "it runs once per event".into(),
                };
                Ok(format!("Created {} ({}); {first}. It runs while any Telchar is open, or under `telchar automation serve`.", a.id, au::describe(&a.trigger)))
            }
            "pause" | "resume" | "remove" => {
                let id = s("id").ok_or_else(|| anyhow!("`id` is required"))?;
                let a = au::get(db, &id)?
                    .filter(|a| a.directory == dir)
                    .ok_or_else(|| anyhow!("no automation {id} in this project"))?;
                // Resuming restarts unattended work, and pausing or removing
                // stops work the user set up, so each asks like create.
                let title = format!(
                    "{} automation \"{}\" ({id}, {}), which {}",
                    match action.as_str() {
                        "pause" => "Pause",
                        "resume" => "Resume",
                        _ => "Remove",
                    },
                    au::quote(&a.name, 80),
                    au::quote(&au::describe(&a.trigger), 600),
                    au::describe_action(&a.action, au::APPROVAL_PROMPT)
                );
                explicit(au::TOOL, &action, title).map_err(|e| anyhow!(e))?;
                if action == "remove" {
                    au::remove(db, &id)?;
                    Ok(format!("Removed {id}."))
                } else {
                    let a = au::set_status(
                        db,
                        &id,
                        if action == "pause" {
                            "paused"
                        } else {
                            "active"
                        },
                    )?;
                    Ok(format!(
                        "{id} is {}; next run {}.",
                        a.status,
                        au::when(a.next_due)
                    ))
                }
            }
            other => Err(anyhow!(
                "unknown action {other:?}; use create, list, pause, resume or remove"
            )),
        })();
        match result {
            Ok(t) => (t, false),
            Err(e) => (format!("{e:#}"), true),
        }
    }

    /// Run an `execute` call (`id`): its text, whether it failed, and the
    /// files its built-in calls changed.
    async fn run_code(
        &self,
        id: &str,
        input: &serde_json::Value,
        rows: tokio::sync::mpsc::UnboundedSender<serde_json::Value>,
    ) -> (String, bool, Vec<tool::Before>) {
        let input = tool::repair(input);
        let Some(code) = input["code"].as_str().filter(|c| !c.trim().is_empty()) else {
            return (
                "Missing required string parameter `code`".into(),
                true,
                vec![],
            );
        };
        let changed: std::sync::Mutex<Vec<tool::Before>> = Default::default();
        let changed = &changed;
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let calls = &calls;
        let last = rows.clone();
        let progress = crate::codemode::progress::Progress::new(move |m| {
            let _ = rows.send(m);
        });
        let progress = &progress;
        let entries = self.code_entries();
        let builtins: Vec<&str> = entries
            .iter()
            .filter(|e| e.namespace.is_empty())
            .map(|e| e.tool.as_str())
            .collect();
        let builtins = &builtins;
        let schemas: Vec<(&str, &serde_json::Value)> = entries
            .iter()
            .map(|e| (e.tool.as_str(), &e.schema))
            .collect();
        let schemas = &schemas;
        // The tools a hook may rename a call to: the program's built-ins
        // and MCP tools (not OpenAPI operations, whose hooks see another
        // shape, nor `fetch`).
        let own: Vec<(&str, &serde_json::Value)> = schemas
            .iter()
            .copied()
            .filter(|(t, _)| !crate::codemode::openapi::is_tool(t))
            .collect();
        let own = &own;
        // The helper runs under the OS sandbox where the session's
        // commands do (see `codemode::helper_sandbox`).
        let mut rules = self.gate.configured().to_vec();
        rules.extend(self.gate.saved());
        let sandbox = match crate::codemode::helper_sandbox_checked(
            &self.jobs.sandbox_settings(),
            self.jobs.sandbox_support_async(),
            &rules,
        )
        .await
        {
            Ok(s) => s,
            Err(message) => return (message, true, vec![]),
        };
        let out = crate::codemode::execute(
            sandbox.as_ref(),
            code,
            &entries,
            crate::codemode::MAX_TOOL_CALLS,
            crate::codemode::TIMEOUT,
            |tool, mut args| async move {
                // A call repaired and checked against the schema the
                // program was shown.
                if tool != crate::codemode::fetch::TOOL {
                    let schema = schemas.iter().find(|(t, _)| *t == tool).map(|(_, s)| *s);
                    if let Some(schema) = schema {
                        let repaired = tool::input_repair::repair(&args, schema);
                        match self.input_schemas.check(&tool, schema, &repaired) {
                            Ok(checked) => args = checked,
                            Err(e) => {
                                let row = progress.start(&tool, Some(&args));
                                progress.settle(row, false);
                                return Err(e);
                            }
                        }
                    }
                }
                let row = if tool == crate::codemode::fetch::TOOL {
                    progress.start("fetch", Some(&crate::codemode::fetch::display(&args)))
                } else {
                    progress.start(&tool, Some(&args))
                };
                let (text, failed) = if tool == crate::codemode::fetch::TOOL {
                    let n = calls.fetch_add(1, Ordering::SeqCst);
                    self.run_fetch_in_code(id, n, &args).await
                } else if crate::codemode::openapi::is_tool(&tool) {
                    let n = calls.fetch_add(1, Ordering::SeqCst);
                    self.run_openapi_in_code(id, n, &tool, &args).await
                } else {
                    let n = calls.fetch_add(1, Ordering::SeqCst);
                    let (text, failed, before) = self
                        .run_hooked_in_code(id, n, &tool, &args, own, builtins)
                        .await;
                    changed
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .extend(before);
                    (text, failed)
                };
                progress.settle(row, !failed);
                if failed {
                    Err(text)
                } else {
                    Ok(text)
                }
            },
        )
        .await;
        progress.finish(out.result.is_ok());
        // A program that ended well dropped its pending update; its final
        // rows go out once, before the call ends, as OpenCode's result
        // metadata carries them (the transcript counts them).
        let calls = progress.rows();
        if out.result.is_ok() && !calls.is_empty() {
            let _ = last.send(serde_json::json!({ "toolCalls": calls }));
        }
        let (text, is_error) = out.render();
        let changed = std::mem::take(&mut *changed.lock().unwrap_or_else(|e| e.into_inner()));
        (
            tool::truncate(&text, self.limits, &paths::session_output_dir(&self.id)),
            is_error,
            changed,
        )
    }

    /// Run an MCP tool: its text, whether it failed, and the images and
    /// PDFs it returned (fitted to the image limits by the caller).
    async fn run_mcp(
        &self,
        name: &str,
        input: &serde_json::Value,
    ) -> (String, bool, Vec<telchar_ai::Media>) {
        match self.call_mcp(name, input).await {
            Ok((raw, _)) => self.mcp_content(&raw),
            Err(e) => (e, true, vec![]),
        }
    }

    /// A `tools/call` result as the model gets it, its text cut to the
    /// output limits.
    fn mcp_content(&self, raw: &serde_json::Value) -> (String, bool, Vec<telchar_ai::Media>) {
        let dir = paths::session_output_dir(&self.id);
        let (text, is_error, media) = crate::mcp::result_content_in(raw, Some(&dir));
        (tool::truncate(&text, self.limits, &dir), is_error, media)
    }

    /// Call an MCP tool once its permission is granted: the raw result and
    /// whether the tool declares an output schema, or the error to report.
    async fn call_mcp(
        &self,
        name: &str,
        input: &serde_json::Value,
    ) -> Result<(serde_json::Value, bool), String> {
        let Some(t) = self.permitted_mcp().into_iter().find(|t| t.name == name) else {
            return Err(format!("The {name} tool is not available to this agent."));
        };
        let shared = t.shared_name();
        if shared != name {
            // Renamed after a collision: a rule denying the shared name
            // (configured or not) still denies it.
            self.gate
                .assert_not_denied(&shared, &["*".to_string()])
                .map_err(|e| e.to_string())?;
        }
        let mut args = tool::repair(&tool::input_repair::repair(input, &t.schema));
        // A new request to another agent through a transport's server is
        // one hop further along the running relayed turn's chain: refused
        // when too far, with the count added where the server takes one
        // (D125).
        let call = crate::relayed::McpCall {
            server: &t.server,
            tool: &t.remote,
            args: &args,
        };
        if let Some(stamped) =
            crate::relayed::mcp_outgoing(self.relayed_turn.as_ref(), self, &call)?
        {
            args = stamped;
        }
        let title = format!("Run MCP tool {name}");
        // The model's own answer (or progress note) to the tailbus request
        // this turn serves, to its sender, with nothing attached: judged
        // as in Build mode, never by auto mode's classifier (#457).
        let own_reply = self.relayed_turn.as_ref().is_some_and(|turn| {
            turn.by(&crate::tailbus_peer::Transport)
                && turn.reply_owed()
                && self.tailbus_server() == Some(t.server.as_str())
                && t.remote == "msg_send"
                && crate::tailbus_peer::own_reply(turn.id(), turn.from(), &args)
        });
        if own_reply {
            self.allowed_own_reply(name, "*", title)?;
        } else {
            self.allowed(name, "*", title)?;
        }
        let mut raw = self
            .mcp
            .call_raw_for(name, args.clone(), self.questioner.clone(), Some(&self.id))
            .await
            .map_err(|e| format!("MCP tool {name} failed: {e:#}"))?;
        // A request it sent to another agent: its response is awaited
        // (#397).
        let call = crate::relayed::McpCall {
            server: &t.server,
            tool: &t.remote,
            args: &args,
        };
        for (transport, id) in crate::relayed::mcp_sent(self, &call, &raw) {
            self.relayed_awaited.sent_by(transport, &id, &self.id);
        }
        // A message sent to another agent: the status it reports is a
        // snapshot, and the model is told where to look again (#408).
        if raw.get("isError").and_then(|e| e.as_bool()) != Some(true) {
            if let Some(note) = crate::relayed::mcp_send_note(self, &call) {
                if let Some(content) = raw.get_mut("content").and_then(|c| c.as_array_mut()) {
                    content.push(serde_json::json!({"type": "text", "text": note}));
                }
            }
        }
        Ok((raw, t.output_schema.is_some()))
    }

    /// A file attached to a prompt by path, as `read` would see it: the path
    /// is checked with the same `external_directory` and `read` permission
    /// requests, then taken as media when it is an image, PDF or video
    /// (`Ok(None)` for anything else).
    pub fn attach(&self, path: &str) -> std::result::Result<Option<telchar_ai::Media>, String> {
        let target = crate::tool::read::authorize(&self.attach_ctx(), path)?;
        crate::media::attachment(&target, path, &self.loaded.config.media.image)
    }

    /// The tool context an attachment's read, and a command template's
    /// shell, are authorized in.
    fn attach_ctx(&self) -> Ctx<'_> {
        Ctx {
            cwd: self.cwd.clone(),
            root: self.root.clone(),
            gate: &self.gate,
            shell: self.shell.clone(),
            session_id: self.id.clone(),
            limits: self.limits,
            client: self.client.clone(),
            jobs: None,
            websearch: None,
            format: None,
            lsp: None,
            progress: None,
        }
    }

    /// [`Session::attach`], with the file's absolute path as its source.
    pub fn attach_local(
        &self,
        path: &str,
    ) -> std::result::Result<Option<crate::attachment::Attached>, String> {
        let abs = self.cwd.join(path);
        let (target, is_dir) = crate::tool::read::authorize_any(&self.attach_ctx(), path)?;
        if is_dir {
            let listing = crate::tool::read::directory_listing(&target)?;
            return Ok(Some(crate::attachment::Attached::directory(
                &target, &listing,
            )));
        }
        Ok(
            crate::media::attachment(&target, path, &self.loaded.config.media.image)?
                .map(|m| crate::attachment::Attached::local(m, &abs)),
        )
    }

    fn run_question(&mut self, input: &serde_json::Value) -> (String, bool) {
        let Some(q) = self.questioner.clone() else {
            return ("No user is available to answer questions in this session. Make a reasonable assumption, state it, and continue.".into(), true);
        };
        if let Err(e) = self.allowed("question", "*", "Ask the user".into()) {
            return (format!("Permission denied: question ({e})"), true);
        }
        let prompts = match crate::question::parse(&tool::repair(input)) {
            Ok(p) => p,
            Err(e) => return (e, true),
        };
        match tokio::task::block_in_place(|| q.ask(&prompts)) {
            Some(answers) => (crate::question::to_model_content(&prompts, &answers), false),
            None => {
                // Dismissing a question stops the turn, as a decline does.
                self.turn.stopped = Some("you dismissed the question");
                (runner::QUESTION_DISMISSED.into(), true)
            }
        }
    }

    fn run_skill(&self, input: &serde_json::Value) -> (String, bool) {
        let input = tool::repair(input);
        let Some(id) = input.get("id").and_then(|v| v.as_str()) else {
            return ("Missing required string parameter `id`".into(), true);
        };
        // Accept a valid prefix: quantized models sometimes add stray characters.
        let clean: String = id
            .trim()
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            .collect();
        let Some(skill) = self.skills.iter().find(|s| s.id == id || s.id == clean) else {
            let ids: Vec<&str> = self.skills.iter().map(|s| s.id.as_str()).collect();
            return (
                format!("Unknown skill {id:?}. Available: {}", ids.join(", ")),
                true,
            );
        };
        if let Err(e) = self.allowed("skill", id, format!("Load the {id} skill")) {
            return (e, true);
        }
        (crate::skill::content(skill), false)
    }

    async fn run_subagent(
        &mut self,
        input: &serde_json::Value,
        sink: &mut dyn Sink,
    ) -> (String, bool) {
        match self.subagent(&tool::repair(input), sink).await {
            Ok(text) => (text, false),
            Err(e) => (e, true),
        }
    }

    async fn subagent(
        &mut self,
        input: &serde_json::Value,
        sink: &mut dyn Sink,
    ) -> Result<String, String> {
        let s = |k: &str| {
            input
                .get(k)
                .and_then(|v| v.as_str())
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        };
        let agent_id = s("agent").ok_or("Missing required string parameter `agent`")?;
        let task = s("prompt").ok_or("Missing required string parameter `prompt`")?;
        let label = s("description").unwrap_or_else(|| agent_id.clone());
        if !agent::delegable(&self.loaded.config, &agent_id) {
            let available = agent::subagents(&self.loaded.config);
            let names: Vec<&str> = available.iter().map(|a| a.0.as_str()).collect();
            return Err(format!(
                "Unknown subagent {agent_id:?}. Available: {}",
                names.join(", ")
            ));
        }
        let limit = self.loaded.config.subagent_depth.unwrap_or(MAX_DEPTH);
        if self.depth >= limit {
            return Err(format!("Subagent depth limit reached ({limit}). Increase \"subagent_depth\" to allow nested subagents."));
        }
        self.allowed(
            "subagent",
            &agent_id,
            format!("Run the {agent_id} agent: {label}"),
        )?;
        let store = self.child_store()?;
        // Only this session's own children can be continued.
        let resume = s("sessionID");
        if let Some(id) = &resume {
            let info = store
                .as_ref()
                .and_then(|st| st.get(id).ok().flatten())
                .ok_or_else(|| format!("Subagent session not found: {id}"))?;
            if info.parent_id.as_deref() != Some(self.id.as_str()) {
                return Err(format!(
                    "Session {id} is not a child of the current session"
                ));
            }
        }
        let task = match resume {
            Some(_) => task,
            None => format!("{}\n{task}", tool::subagent::PREAMBLE),
        };
        self.spawn_child(agent_id, s("model"), label, task, resume, store, sink)
            .await
    }

    fn child_store(&self) -> Result<Option<Store>, String> {
        match self.store.as_ref().and_then(|st| st.path()) {
            Some(p) => Ok(Some(Store::open(&p).map_err(|e| format!("{e:#}"))?)),
            None => Ok(None),
        }
    }

    /// Run `task` in a child session of `agent_id` to completion, and its
    /// report (`Err` when it failed or was cancelled).
    #[allow(clippy::too_many_arguments)]
    async fn spawn_child(
        &mut self,
        agent_id: String,
        model: Option<String>,
        label: String,
        task: String,
        resume: Option<String>,
        store: Option<Store>,
        sink: &mut dyn Sink,
    ) -> Result<String, String> {
        let opts = Options {
            id: None,
            questioner: None,
            mcp: Some(self.mcp.clone()),
            agent: Some(agent_id.clone()),
            model,
            resume,
            title: Some(label.clone()),
            parent: Some(self.id.clone()),
        };
        let mut child = Session::new(
            &self.loaded,
            self.cwd.clone(),
            opts,
            self.turn.asker.clone(),
            store,
        )
        .map_err(|e| format!("{e:#}"))?;
        child.depth = self.depth + 1;
        child.lsp = self.lsp.clone();
        // A headless agent's subagents are unattended too, and keep its
        // step limit (D117, D120).
        child.set_unattended(self.unattended);
        // Its requests to other agents are this session's: their responses
        // come back here, past the cap on messages waiting (#397).
        child.set_relayed_awaited(self.relayed_awaited());
        self.pass_mode_to(&mut child);
        child.turn.searches = self.turn.searches.clone();
        sink.child_start(&ChildSession {
            id: child.id.clone(),
            parent_id: self.id.clone(),
            depth: child.depth,
            title: label.clone(),
        });
        let mut csink = ChildSink {
            parent: sink,
            label: agent_id.to_string(),
        };
        // The child is dropped (stopping its commands) once it reports, so
        // it waits for its background commands first. OpenCode reports at
        // once and resumes the child later; a child here cannot be resumed.
        let outcome = match child
            .prompt_from(Origin::Engine, &task, vec![], &mut csink)
            .await
        {
            Ok(()) => child.settle_background(&mut csink).await,
            Err(e) => Err(e),
        };
        add(&mut self.usage, &child.usage);
        // The child's own split: its total may mix billed and unbilled steps.
        add(&mut self.unbilled, &child.unbilled);
        match &outcome {
            Ok(()) if child.stopped().is_some() => sink.child_end(&child.id, "interrupted", None),
            Ok(()) => sink.child_end(&child.id, "completed", None),
            Err(e) => sink.child_end(&child.id, "failed", Some(&format!("{e:#}"))),
        }
        let answer = child
            .messages
            .iter()
            .rev()
            .find(|m| {
                m.role == Role::Assistant
                    && m.parts
                        .iter()
                        .any(|p| matches!(p, Part::Text(t) if !t.is_empty()))
            })
            .map(|m| {
                m.parts
                    .iter()
                    .filter_map(|p| match p {
                        Part::Text(t) if !t.is_empty() => Some(t.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n")
            })
            .unwrap_or_default();
        use tool::subagent::{report, State};
        let judge = self.gate.auto();
        // In auto mode the body is fenced, so it can't forge auto mode's
        // note from inside the report (D113).
        let body = |b: &str| -> String {
            if judge.is_some() {
                tool::subagent::fenced(b)
            } else {
                b.to_string()
            }
        };
        let cancelled = matches!(outcome, Ok(()) if child.stopped().is_some());
        let delivered = match outcome {
            Ok(()) if cancelled => Err(report(
                &child.id,
                State::Cancelled,
                &label,
                &body(if answer.is_empty() {
                    "Subagent cancelled"
                } else {
                    &answer
                }),
            )),
            // Stopped at its step limit (D120): partial, and resumable.
            Ok(()) if child.stopped_at_step_limit().is_some() => Ok(report(
                &child.id,
                State::StepLimit,
                &label,
                &body(&format!("{}\n\n{answer}", tool::subagent::STEP_LIMIT_LINE)),
            )),
            Ok(()) => Ok(report(&child.id, State::Completed, &label, &body(&answer))),
            // A response that broke part way (#525): what the subagent
            // said is returned with a note that it was cut off, as Claude
            // Code's Agent tool does for a foreground subagent; one that
            // said nothing fails with the error.
            Err(e)
                if !answer.is_empty()
                    && format!("{e:#}").contains(telchar_ai::wait::INCOMPLETE) =>
            {
                Ok(report(
                    &child.id,
                    State::Completed,
                    &label,
                    &body(&format!(
                        "{}\n\n{answer}\n\n{e:#}",
                        tool::subagent::CUT_OFF_LINE
                    )),
                ))
            }
            Err(e) => Err(report(
                &child.id,
                State::Error,
                &label,
                &body(&format!("{e:#}")),
            )),
        };
        // Auto mode (D113, stage 3): the classifier reviews the subagent's
        // work and report before this session reads it, as Claude Code
        // does. Flagged, or not checked, it is still delivered, after a
        // note. A cancelled subagent's report isn't reviewed.
        let Some(judge) = judge else {
            return delivered;
        };
        if cancelled {
            let reviewed = judge.unreviewed(&agent_id, crate::auto_mode::Unseen::Cancelled);
            self.auto_notices(sink);
            return delivered.map_err(|r| reviewed.deliver(&r));
        }
        let actions: Vec<(String, serde_json::Value)> = child
            .messages
            .iter()
            .filter(|m| m.role == Role::Assistant)
            .flat_map(|m| m.parts.iter())
            .filter_map(|p| match p {
                Part::ToolCall { name, input, .. } => Some((name.clone(), input.clone())),
                _ => None,
            })
            .collect();
        let given = task
            .strip_prefix(tool::subagent::PREAMBLE)
            .map(|t| t.strip_prefix('\n').unwrap_or(t))
            .unwrap_or(&task);
        let text = match &delivered {
            Ok(r) | Err(r) => r.clone(),
        };
        let reviewed = tokio::task::block_in_place(|| {
            judge.review(crate::auto_mode::Review {
                agent: &agent_id,
                task: given,
                actions: &actions,
                report: &text,
            })
        });
        self.auto_notices(sink);
        match delivered {
            Ok(r) => Ok(reviewed.deliver(&r)),
            Err(r) => Err(reviewed.deliver(&r)),
        }
    }

    /// Run the plugins' async idle hooks (see
    /// [`crate::plugin::Plugin::session_idle`]): the message to continue
    /// the turn with, if one asks to. A hook asking to compact first gets
    /// its compaction (at most twice) and is asked again.
    async fn session_idle(
        &mut self,
        sink: &mut dyn Sink,
        continued: &mut u32,
    ) -> Result<Option<String>> {
        use crate::plugin::{Background, Hook, IdleAction, SessionIdle};
        let wanting =
            crate::plugin::active().wanting(&self.loaded.config, Hook::SessionIdle, &self.id);
        if wanting.is_empty() || *continued >= crate::plugin::MAX_IDLE_CONTINUATIONS {
            return Ok(None);
        }
        let mut compactions = 0;
        loop {
            let (action, usage) = {
                let generator = SideGenerator {
                    session: &*self,
                    usage: std::sync::Mutex::new(Usage::default()),
                };
                let idle = SessionIdle {
                    session_id: &self.id,
                    parent_id: self.parent.as_deref(),
                    messages: &self.messages,
                    background: self
                        .jobs
                        .running_jobs()
                        .into_iter()
                        .map(|j| Background::Shell {
                            id: j.id,
                            command: j.command,
                        })
                        .collect(),
                    generator: &generator,
                };
                let mut action = IdleAction::Idle;
                for p in &wanting {
                    action = p.session_idle(&idle).await;
                    if action != IdleAction::Idle {
                        break;
                    }
                }
                (action, generator.usage.into_inner().unwrap())
            };
            self.count_side_call(usage)?;
            match action {
                IdleAction::Idle => return Ok(None),
                IdleAction::Continue(text) => {
                    *continued += 1;
                    return Ok(Some(text));
                }
                IdleAction::Compact if compactions < 2 => {
                    compactions += 1;
                    if let Err(e) = self.compact(sink).await {
                        sink.notice(&format!(
                            "the compaction a plugin asked for did not run: {e:#}"
                        ));
                    }
                }
                IdleAction::Compact => return Ok(None),
            }
        }
    }

    /// A side request with this session's context (OpenCode's
    /// `session.generate`): the system prompt, history and tools the next
    /// step would send, then `prompt` as a user message, with tool calls
    /// switched off (the tools stay declared, and with them the cached
    /// prefix). Nothing is saved to the history; its tokens count toward
    /// the session's usage.
    ///
    /// The instructions are read fresh, as a step would read them, without
    /// recording anything: a change since the last step goes as an update
    /// before `prompt`, and a session whose instructions cannot be read yet
    /// fails before anything is sent.
    pub async fn generate(&mut self, prompt: &str) -> Result<String> {
        use crate::instruction_state as is;
        let list = self.instruction_sources()?;
        let o = is::observe(&list, self.instruction.as_ref())?;
        let preview = if o.initial {
            let text = is::join(&is::render_initial(&list, &o.current)?);
            let system = assemble_system(&self.base_system, &text);
            (Some(system), None)
        } else {
            let text = is::update_text(&list, &o)?;
            (None, (!text.is_empty()).then_some(text))
        };
        let (text, usage) = self.generate_with(prompt, preview).await?;
        self.count_side_call(usage)?;
        if let (Some(s), true) = (&self.store, self.stored) {
            self.save_usage(s);
        }
        Ok(text)
    }

    /// [`Session::generate`] without counting its usage.
    async fn generate_text(&self, prompt: &str) -> Result<(String, Usage)> {
        self.generate_with(prompt, (None, None)).await
    }

    /// A side request with `preview`'s system prompt (when it has one) and
    /// instruction update (when there is one) before `prompt`.
    async fn generate_with(
        &self,
        prompt: &str,
        preview: (Option<String>, Option<String>),
    ) -> Result<(String, Usage)> {
        let (mut req, _) = self.request_for(crate::plugin::RequestKind::Generate);
        if let Some(system) = preview.0 {
            req.system = system;
        }
        if let Some(update) = preview.1 {
            req.messages.push(Message::system(update));
        }
        req.messages.push(Message::user(prompt));
        req.tool_choice = Some(telchar_ai::ToolChoice::None);
        req.interaction = telchar_ai::Interaction::Background;
        let model = self.model_for(crate::plugin::RequestKind::Generate);
        let (text, usage, _) = stream_text(
            &self.client,
            &model,
            &req,
            retry::Policy::default(),
            &mut |_| {},
        )
        .await?;
        Ok((text, usage))
    }

    /// Run the compaction a plugin admitted for this session (see
    /// [`crate::plugin::Host::compact`]), if one waits: a `Queue` one only
    /// before a prompt. Whether one ran; one that fails is reported to the
    /// sink and dropped.
    async fn run_admitted_compaction(
        &mut self,
        sink: &mut dyn Sink,
        at_prompt: bool,
    ) -> Result<bool> {
        use crate::plugin::host;
        if !crate::plugin::host_in_use() || !self.stored {
            return Ok(false);
        }
        let Some(st) = &self.store else {
            return Ok(false);
        };
        let Some(c) = host::pending(st, &self.id).ok().flatten() else {
            return Ok(false);
        };
        if !at_prompt && c.delivery == host::Delivery::Queue {
            return Ok(false);
        }
        st.set_meta(&self.id, host::COMPACT_KEY, None)?;
        if let Err(e) = self.compact(sink).await {
            sink.notice(&format!(
                "the compaction a plugin asked for did not run: {e:#}"
            ));
            return Ok(false);
        }
        Ok(true)
    }

    /// Record what call `id` changed in `path`, when the change is small
    /// enough to keep. A file that existed and is gone was deleted: its new
    /// text is empty.
    fn record_change(&mut self, id: &str, path: PathBuf, old: Option<String>) -> Result<()> {
        let new = match tool::peek_text(&path, store::CHANGE_MAX) {
            tool::Peek::Text(new) => new,
            tool::Peek::Missing if old.is_some() => String::new(),
            _ => return Ok(()),
        };
        let size = new.len() + old.as_ref().map_or(0, String::len);
        if old.as_deref() == Some(new.as_str()) || size > store::CHANGE_MAX {
            return Ok(());
        }
        self.record(&Record::Change {
            call: id.to_string(),
            path,
            old,
            new,
        })?;
        Ok(())
    }

    /// Count a model call made outside the steps (a summary or a title):
    /// its tokens go into the session usage, and a step record lets
    /// `telchar stats` count them for the model that made the call.
    fn count_side_call(&mut self, usage: Usage) -> Result<()> {
        self.count_side_call_for(self.model_spec.clone(), usage)
    }

    /// Count a call `model` made for this session outside its steps, such
    /// as an import's summary from the UI (see [`crate::context::summary`]):
    /// priced, added to the session's usage and stored at once, as a step
    /// and in the session's total, so it stays counted whatever happens
    /// next (an interrupt that reloads the session, a failed summary, a
    /// quit with no turn after it).
    pub fn count_import_call(&mut self, model: &str, usage: Usage) -> Result<()> {
        self.count_side_call_for(model.to_string(), usage)?;
        if let (Some(st), true) = (&self.store, self.stored) {
            st.set_usage(&self.id, &self.usage)?;
            st.set_meta(
                &self.id,
                UNBILLED_META,
                Some(&serde_json::to_string(&self.unbilled)?),
            )?;
        }
        Ok(())
    }

    /// [`Session::count_side_call`] for a call another model made.
    fn count_side_call_for(&mut self, model: String, usage: Usage) -> Result<()> {
        if usage == Usage::default() {
            return Ok(());
        }
        let usage = self.price_step(&model, usage);
        self.count_usage(&usage);
        self.record(&Record::Step { model, usage })?;
        Ok(())
    }

    /// How this session's title is made: by which model, and whether it
    /// waits for the turn. `None` when titles are turned off. A title model
    /// that does not resolve falls back to the session's.
    fn title_plan(&self) -> Option<TitlePlan> {
        let spec = title::model_spec(&self.loaded.config, &self.model_spec)?;
        let kind = crate::plugin::RequestKind::Title;
        let own = || TitlePlan {
            spec: self.model_spec.clone(),
            model: self.model_for(kind).into_owned(),
            defer: false,
            explicit_variant: false,
        };
        let mut plan = if spec == self.model_spec {
            own()
        } else {
            match self.loaded.config.resolve_model(&spec) {
                Ok(mut model) => {
                    let scope = crate::plugin::RequestScope {
                        session_id: self.id.clone(),
                        agent: self.agent.id.clone(),
                        model: spec.clone(),
                        kind,
                    };
                    if let Some(h) = crate::plugin::active().http_hooks(&self.loaded.config, scope)
                    {
                        model.provider.hooks = Some(h);
                    }
                    TitlePlan {
                        explicit_variant: crate::config::split_variant(&spec).1.is_some(),
                        spec,
                        model,
                        defer: false,
                    }
                }
                Err(_) => own(),
            }
        };
        plan.defer = plan.model.local && same_server(&plan.model, &self.model);
        Some(plan)
    }

    /// Start the title that waited for the turn's first response.
    fn start_pending_title(&mut self) {
        if let Some((first, plan)) = self.title_pending.take() {
            if self.title.is_none() && self.title_task.is_none() {
                self.title_task = Some(self.spawn_title(&first, Some(plan)));
            }
        }
    }

    /// Finish a deferred title still running, so it never overlaps this
    /// session's next request to the same server.
    async fn settle_title(&mut self) {
        if self.title_task.as_ref().is_some_and(|t| t.deferred) {
            self.finish_title().await;
        }
    }

    fn spawn_title(&self, first: &str, plan: Option<TitlePlan>) -> TitleTask {
        let fallback = title::fallback(first);
        let Some(plan) = plan else {
            // Titles are off: the first line names the session.
            return TitleTask {
                spec: self.model_spec.clone(),
                deferred: false,
                handle: tokio::spawn(async move { (Some(fallback), Usage::default()) }),
            };
        };
        let client = self.client.clone();
        let prompt = title::request(first);
        let session_id = self.id.to_string();
        let tag = self.tag();
        let TitlePlan {
            spec,
            model,
            defer,
            explicit_variant,
        } = plan;
        // A local server gets a short, thinking-free request; elsewhere the
        // reasoning options are left out (a capped request has no room).
        let max_tokens = if model.local {
            title::LOCAL_MAX_TOKENS
        } else {
            title::MAX_TOKENS
        };
        let (options, body) = if explicit_variant {
            (model.options.clone(), model.body.clone())
        } else if model.local {
            title::thinking_off(&model)
        } else {
            (Default::default(), model.body.clone())
        };
        let req = Request {
            model: model.model_id.clone(),
            system: title::SYSTEM.to_string(),
            messages: vec![Message::user(prompt.clone())],
            max_tokens: Some(max_tokens),
            temperature: model.temperature,
            options,
            body,
            cache: model.cache.clone(),
            interaction: telchar_ai::Interaction::Background,
            prompt_cache_key: (!tag.cache_key.is_empty()).then(|| tag.cache_key.clone()),
            headers: tag.headers.clone(),
            ..Default::default()
        };
        let handle = tokio::spawn(async move {
            // GitHub Copilot names sessions with its free utility model;
            // when that fails the usual title request runs.
            if let Some(utility) = (model.provider_id == crate::providers::copilot::ID)
                .then(crate::providers::copilot::utility_title_model)
                .flatten()
            {
                let named = crate::providers::copilot::utility_title(
                    &client,
                    &model.provider,
                    utility,
                    &session_id,
                    title::SYSTEM,
                    &[("user", &prompt)],
                    Some(title::MAX_TOKENS),
                )
                .await;
                if let Some(t) = named.ok().and_then(|t| title::clean(&t)) {
                    return (Some(t), Usage::default());
                }
            }
            let reply = stream_text(
                &client,
                &model,
                &req,
                retry::Policy::one_shot(),
                &mut |_| {},
            )
            .await
            .ok();
            let usage = reply.as_ref().map(|r| r.1).unwrap_or_default();
            let title = reply.and_then(|r| title::clean(&r.0)).unwrap_or(fallback);
            (Some(title), usage)
        });
        TitleTask {
            spec,
            deferred: defer,
            handle,
        }
    }

    async fn finish_title(&mut self) {
        let Some(task) = self.title_task.take() else {
            return;
        };
        let timeout = tokio::time::timeout(Duration::from_secs(20), task.handle).await;
        if let Ok(Ok((title, usage))) = timeout {
            let _ = self.count_side_call_for(task.spec, usage);
            let Some(t) = title else {
                return;
            };
            // A title set while this one was generating wins: here, or
            // in the store (a plugin's rename, another process's, #341).
            if self.title.is_some() {
                return;
            }
            if let (Some(s), true) = (&self.store, self.stored) {
                if let Some(given) = s.get(&self.id).ok().flatten().and_then(|i| i.title) {
                    self.title = Some(given);
                    return;
                }
                let _ = s.set_title(&self.id, &t);
            }
            self.title = Some(t);
        }
    }

    /// One model call with retries (OpenCode's schedule, see `retry`). A
    /// response that fails part way, before any block of it finished, is
    /// retried from the prompt: its partial output is dropped, and no tool
    /// from it has run yet. One that breaks later is never sent again, as
    /// Claude Code (#525): what finished of it is returned as the step's
    /// response, its finish reason [`runner::CUT_OFF`] and the error in
    /// `cut_off`, for the step loop to run its finished calls. A failure that
    /// ends the turn keeps the text and reasoning that streamed before it in
    /// the history, as OpenCode does; its tool calls never ran and are left
    /// out. On the final step the model is told to answer in text and tool
    /// calls are switched off.
    async fn step(
        &mut self,
        sink: &mut dyn Sink,
        final_step: bool,
    ) -> Result<(Vec<Part>, FinishReason, Usage)> {
        // Pick up tool and prompt lists a server announced as changed.
        self.mcp.refresh().await;
        self.auto_route = self.route_auto().await;
        // An oMLX cluster's head is reached at the route found this run,
        // looked for now when there is none yet (D122).
        self.cluster_route().await?;
        // At most once per step: the route to an oMLX cluster's head found
        // again after a request couldn't reach it.
        let mut rerouted = false;
        // At most once per step: the request without the refused search.
        let mut search_retried = false;
        'build: loop {
            let hosted_search = self.search_plan().hosted.is_some();
            let (mut req, renamed) = self.step_request();
            self.turn.offered = req.tools.iter().map(|t| t.name.clone()).collect();
            self.turn.schemas = req
                .tools
                .iter()
                .map(|t| (t.name.clone(), t.parameters.clone()))
                .collect();
            self.turn.renamed = renamed;
            // The budget is spent (D89): the model is told to answer with
            // what it found. Sent with this request only, never stored.
            if !final_step
                && !self.claude_adopt
                && self.searches_left() == Some(0)
                && self.search_offered()
            {
                let max = self.search_max().unwrap_or_default();
                req.messages
                    .push(Message::system(tool::websearch::limit_reached(max)));
            }
            if final_step {
                req.messages.push(Message::system(runner::MAX_STEPS_PROMPT));
                // The tool definitions stay, so the cached prefix does too.
                req.tool_choice = Some(telchar_ai::ToolChoice::None);
            }
            self.warm_send(Some(&req));
            let mut policy = retry::Policy::default().for_protocol(self.model.provider.protocol);
            let mut attempt = 0;
            loop {
                match self.attempt(&req, sink).await.and_then(unknown_finish) {
                    Ok(r) => return Ok(r),
                    // The provider refused the search tool Telchar added by
                    // default (never one the user set): send the request again
                    // without it, and use the built-in search from now on.
                    // A refusal inside a stream drops its partial output, as
                    // any retried failure does.
                    Err(telchar_ai::Failure { error: e, .. })
                        if hosted_search
                            && !search_retried
                            && tool::websearch::is_search_refusal(
                                self.model.provider.protocol,
                                &e,
                            ) =>
                    {
                        search_retried = true;
                        self.search_fallback = Some(self.model_key());
                        sink.notice(&format!(
                        "Web search isn't available for this model at {}; using the built-in search.",
                        self.model.provider_id
                    ));
                        continue 'build;
                    }
                    // The history changed while Claude Code's background
                    // agents run (D109, Q6; #212): nothing was sent or
                    // stopped. Wait for them, or stop them when the change
                    // can't wait, and send the request again.
                    Err(telchar_ai::Failure { error: e, .. })
                        if self
                            .model_for(crate::plugin::RequestKind::Primary)
                            .provider
                            .protocol
                            == telchar_ai::Protocol::ClaudeAgent
                            && e.to_string()
                                .contains(telchar_ai::claude_agent::registry::HISTORY_HELD) =>
                    {
                        self.hold_for_claude_agents(sink).await;
                    }
                    Err(telchar_ai::Failure {
                        error: e,
                        partial,
                        progress,
                    }) => {
                        // Broken after a block of the answer completed, or
                        // started after thinking did (#525): never sent
                        // again, which could run the same calls twice. What
                        // completed is kept, and the loop runs its finished
                        // calls. Not Claude Code's own turn or provider,
                        // which keep their own handling (D109).
                        let kept = partial
                            .as_ref()
                            .filter(|_| {
                                progress.kept()
                                    && e.breaks_stream()
                                    && !self.claude_adopt
                                    && self
                                        .model_for(crate::plugin::RequestKind::Primary)
                                        .provider
                                        .protocol
                                        != telchar_ai::Protocol::ClaudeAgent
                            })
                            .map(|p| (telchar_ai::cut_off(p.parts.clone(), &progress), p.usage))
                            .filter(|(parts, _)| !parts.is_empty());
                        if let Some((parts, usage)) = kept {
                            self.cut_off = Some(retry::cut_off(
                                &e,
                                &retry::Target::of(&self.model, Some(&self.loaded.config)),
                            ));
                            let reason =
                                FinishReason::new(telchar_ai::Reason::Error, runner::CUT_OFF);
                            return Ok((parts, reason, usage));
                        }
                        let no_headers = retry::no_headers(&e);
                        // A ChatGPT sign-in's failures that retrying cannot fix.
                        let chatgpt = self.model.provider_id == crate::providers::chatgpt::ID
                            && self.loaded.config.chatgpt();
                        let text = e.to_string();
                        // Showing Claude Code's own turn is never retried:
                        // once taken it is recorded, and a retry would show
                        // another turn, or none (D109).
                        let wait = policy
                            .next(&e, std::time::Instant::now())
                            .filter(|_| !(chatgpt && crate::providers::chatgpt::is_final(&text)))
                            .filter(|_| !self.claude_adopt);
                        let guidance = chatgpt
                            .then(|| crate::providers::chatgpt::guidance(&text))
                            .flatten();
                        let cluster = self.model.provider_id == crate::providers::omlx_cluster::ID
                            && crate::providers::omlx_cluster::configured_base(&self.loaded.config)
                                .is_none();
                        let unreachable = matches!(e, telchar_ai::Error::Transport(_));
                        // A 507 from a head no deployment file named: it may
                        // not be the head (D122).
                        let cluster_note = match &e {
                            telchar_ai::Error::Status { status: 507, .. } if cluster => {
                                crate::providers::omlx_cluster::on_insufficient_storage(
                                    &self.loaded.config,
                                )
                            }
                            _ => None,
                        };
                        let explained = retry::explain(
                            &e,
                            &retry::Target::of(&self.model, Some(&self.loaded.config)),
                        );
                        let e = match (cluster_note, guidance) {
                            (Some(n), _) => anyhow!("{n}\n{explained}"),
                            (None, Some(g)) => anyhow!("{g}\n{text}"),
                            (None, None) => anyhow!("{explained}"),
                        };
                        // The head couldn't be reached after the retries: its
                        // route is found again, once, and the request sent
                        // there with the retries anew; never to this Mac's
                        // own server (D122).
                        if wait.is_none() && cluster && unreachable && !rerouted {
                            rerouted = true;
                            let base = crate::providers::omlx_cluster::reroute(&self.loaded.config)
                                .await
                                .map_err(|why| anyhow!("{why}\n{e}"))?;
                            self.model.provider.base_url = base;
                            policy =
                                retry::Policy::default().for_protocol(self.model.provider.protocol);
                            continue;
                        }
                        let Some(wait) = wait else {
                            let kept = failed_partial(partial.map(|p| p.parts).unwrap_or_default());
                            if !kept.is_empty() {
                                self.push(Message {
                                    role: Role::Assistant,
                                    parts: kept,
                                })?;
                            }
                            return Err(e);
                        };
                        attempt += 1;
                        // Sent again after no headers came, it waits the
                        // whole header limit (D130).
                        req.headers_retry |= no_headers;
                        let wait = wait.mul_f64(self.turn.retry_scale);
                        sink.retry(attempt, &e.to_string(), wait);
                        tokio::time::sleep(wait).await;
                    }
                }
            }
        }
    }

    /// On an oMLX cluster (D122): the route to its head this run found, or
    /// one found now without asking (a confirmed address, or Telchar's own
    /// tunnel after an earlier yes); else why there is none. A `baseURL`
    /// set by hand is used as it is.
    async fn cluster_route(&mut self) -> Result<()> {
        use crate::providers::omlx_cluster as cluster;
        if self.model.provider_id != cluster::ID
            || cluster::configured_base(&self.loaded.config).is_some()
        {
            return Ok(());
        }
        // A route through Telchar's own tunnel is used only while the
        // tunnel is still its ssh's.
        let base = match cluster::current_base().filter(|_| cluster::check_current()) {
            Some(b) => b,
            None => cluster::prepare(&self.loaded.config, &cluster::Places::real())
                .await
                .map_err(|n| anyhow!(n.message()))?
                .map(|r| r.base())
                .or_else(cluster::current_base)
                .ok_or_else(|| anyhow!("{} has no address", cluster::NAME))?,
        };
        self.model.provider.base_url = base;
        Ok(())
    }

    async fn attempt(
        &self,
        req: &Request,
        sink: &mut dyn Sink,
    ) -> Result<(Vec<Part>, FinishReason, Usage), telchar_ai::Failure> {
        let model = self.model_for(crate::plugin::RequestKind::Primary);
        // Boxed: a turn's future is deep enough already.
        let send = Box::pin(async {
            match model.websocket {
                Some(route) => {
                    self.ws
                        .stream(&model.provider, &self.client, req, route)
                        .await
                }
                None => model.provider.stream(&self.client, req).await,
            }
        });
        let name = retry::provider_name(&model.provider_id, Some(&self.loaded.config));
        // Whether the wait's status is up (D130): one per wait, from the
        // headers on, cleared by anything that comes, an end or a failure.
        let mut waiting = false;
        let stream = noting(send, &model.provider, req, &name, sink, &mut waiting).await;
        let stream = match stream {
            Ok(s) => s,
            Err(error) => {
                if waiting {
                    sink.waiting(None);
                }
                return Err(telchar_ai::Failure {
                    error,
                    partial: None,
                    progress: Default::default(),
                });
            }
        };
        // Parts in stream order, reasoning with its provider signature. A
        // stream that ends without finishing was cut off, and is retried.
        let mut inputs = InputPairs::default();
        let mut hosted = HostedRows::default();
        // Kept if the turn is dropped before the stream ends.
        let mut streamed = Streamed {
            parts: telchar_ai::Collector::default(),
            keep: Some(Keep {
                store: self.store.clone().filter(|_| self.stored),
                id: self.id.clone(),
                model: crate::config::split_variant(&self.model_spec).0.to_string(),
                slot: self.interrupted.clone(),
            }),
        };
        // Claude Code is compacting its context (D119).
        let mut compacting = false;
        let r = telchar_ai::assemble(stream, |ev| {
            match ev {
                // The stream has been silent a while (D130).
                Event::Waiting { quiet, limit } => {
                    if !waiting {
                        waiting = true;
                        sink.waiting(Some(&retry::waiting_note(&name, *quiet, *limit)));
                    }
                    return;
                }
                _ if waiting => {
                    waiting = false;
                    sink.waiting(None);
                }
                _ => {}
            }
            streamed.parts.push(ev);
            inputs.push(ev, &mut *sink);
            hosted.push(ev, &mut *sink);
            match ev {
                Event::TextDelta(d) => sink.text(d),
                Event::ReasoningDelta(d) => sink.reasoning(d),
                Event::Media(m) => sink.media(m),
                Event::Served(s) => sink.served(s),
                Event::ContextCompaction(c) => {
                    compacting = *c == telchar_ai::ContextCompaction::Started;
                    show_context_compaction(&mut *sink, c);
                }
                _ => {}
            }
        })
        .await;
        if waiting {
            sink.waiting(None);
        }
        // A compaction cut short never leaves its status up.
        if compacting {
            sink.status(None);
        }
        streamed.keep = None;
        inputs.settle(sink);
        hosted.settle(sink);
        if model.provider.protocol == telchar_ai::Protocol::ClaudeAgent {
            if let Some(n) = telchar_ai::claude_agent::global().take_notice(&self.id) {
                // Telchar's tools from now on, with the CLAUDE.md files
                // Claude Code no longer reads in Telchar's instructions.
                self.claude_fell_back
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                sink.notice(&n);
            }
            // A change that needs a new process waits for the background
            // agents (D109, Q6).
            if let Some(n) = telchar_ai::claude_agent::global().take_deferred(&self.id) {
                sink.notice(&n);
            }
            // A private folder denied whole in Claude Code's settings.
            if let Some(n) = telchar_ai::claude_agent::global().take_settings_notice(&self.id) {
                sink.notice(&n);
            }
            // Claude Code refused the session's permission mode (D113).
            if let Some(n) = telchar_ai::claude_agent::global().take_mode_notice(&self.id) {
                sink.notice(&n);
            }
        }
        match r {
            Ok(mut r) => {
                // A paused Anthropic turn resumes the call in the next
                // request; any other end leaves it failed for good.
                if r.reason.raw.as_deref() != Some("pause_turn") {
                    fail_unresolved_hosted(&mut r.parts);
                }
                Ok((r.parts, r.reason, r.usage))
            }
            Err(mut f) => {
                if let Some(p) = f.partial.as_mut() {
                    fail_unresolved_hosted(&mut p.parts);
                }
                Err(f)
            }
        }
    }
}

/// What a step's stream showed so far, kept when the turn is dropped
/// before the stream ends (an interrupt: the TUI's Esc aborts the turn's
/// task). As OpenCode closes an interrupted step's partial output, it is
/// kept as a failed stream's is ([`failed_partial`]): its text and
/// finished reasoning, without its calls or the text's provider state,
/// recorded at once (the session may be dropped with the turn) and taken
/// into the in-memory history by the next turn.
struct Streamed {
    parts: telchar_ai::Collector,
    /// Where to keep it; `None` once the stream ended.
    keep: Option<Keep>,
}

/// An interrupted step's message and its store sequence number.
type InterruptedSlot = Arc<std::sync::Mutex<Option<(Message, Option<i64>)>>>;

struct Keep {
    /// The session's store, once the session is recorded there.
    store: Option<Arc<Store>>,
    id: String,
    /// The model the step ran on (no variant), for its provider state.
    model: String,
    slot: InterruptedSlot,
}

impl Drop for Streamed {
    fn drop(&mut self) {
        let Some(keep) = self.keep.take() else {
            return;
        };
        let mut parts = failed_partial(std::mem::take(&mut self.parts).finish());
        fail_unresolved_hosted(&mut parts);
        if parts.is_empty() {
            return;
        }
        stamp_model(&mut parts, &keep.model);
        let message = Message {
            role: Role::Assistant,
            parts,
        };
        let seq = keep.store.and_then(|st| {
            st.append(
                &keep.id,
                &Record::Message {
                    message: message.clone(),
                },
            )
            .ok()
        });
        let slot = keep.slot.lock();
        if let Ok(mut slot) = slot {
            *slot = Some((message, seq));
        };
    }
}

/// Settle hosted calls whose result never came as failed (OpenCode's
/// durable "Provider did not return a tool result"), so the stored step
/// never keeps a call that is still open.
fn fail_unresolved_hosted(parts: &mut [Part]) {
    for p in parts {
        if let Part::Hosted(h) = p {
            if h.result.is_none() {
                h.result = Some(h.missing_result());
            }
        }
    }
}

/// Pairs streamed tool inputs with the calls they form, for the sink. A
/// call follows the end of its input straight away, so it pairs with the
/// input that just ended whatever its id; an input that ends without a
/// call after it was dropped.
#[derive(Default)]
struct InputPairs {
    /// Inputs still streaming.
    forming: Vec<String>,
    /// The input that just ended, waiting for its call.
    ended: Option<String>,
}

impl InputPairs {
    fn push(&mut self, ev: &Event, sink: &mut dyn Sink) {
        match ev {
            Event::ToolCall { id, .. } => {
                if let Some(input) = self.ended.take() {
                    sink.tool_input_end(&input, Some(id));
                }
                return;
            }
            Event::ToolInputDelta { .. } => return,
            _ => {}
        }
        if let Some(input) = self.ended.take() {
            sink.tool_input_end(&input, None);
        }
        match ev {
            Event::ToolInputStart { id, name } if !self.forming.contains(id) => {
                self.forming.push(id.clone());
                sink.tool_input(id, name);
            }
            Event::ToolInputEnd { id } => {
                if let Some(i) = self.forming.iter().position(|f| f == id) {
                    self.ended = Some(self.forming.remove(i));
                }
            }
            _ => {}
        }
    }

    /// The stream is over: inputs that formed no call were dropped.
    fn settle(self, sink: &mut dyn Sink) {
        for input in self.ended.into_iter().chain(self.forming) {
            sink.tool_input_end(&input, None);
        }
    }
}

/// Shows the tools the provider ran itself (web search, code execution) as
/// tool rows: started at their call, settled by their result. They never
/// run here, and a call whose result never came settles as an error, as in
/// OpenCode.
#[derive(Default)]
struct HostedRows {
    /// Calls shown without a result yet: id and name.
    open: Vec<(String, String)>,
}

impl HostedRows {
    fn push(&mut self, ev: &Event, sink: &mut dyn Sink) {
        match ev {
            Event::HostedCall(h) => {
                self.open.push((h.id.clone(), h.name.clone()));
                sink.tool_start(&h.id, &h.name, &h.input);
            }
            Event::HostedResult(h) => {
                match self.open.iter().position(|(id, _)| *id == h.id) {
                    Some(i) => {
                        self.open.remove(i);
                    }
                    None => sink.tool_start(&h.id, &h.name, &h.input),
                }
                if let Some(r) = &h.result {
                    if !r.media.is_empty() {
                        sink.tool_media(&h.id, &r.media);
                    }
                    let summary = h.summary().unwrap_or_default();
                    sink.tool_end(&h.id, &h.name, &summary, r.is_error);
                }
            }
            _ => {}
        }
    }

    fn settle(self, sink: &mut dyn Sink) {
        for (id, name) in self.open {
            sink.tool_end(&id, &name, "Tool result missing", true);
        }
    }
}

/// A response that ended with a finish reason the provider did not name
/// (OpenCode's normalized `unknown`) and ran no tool is treated as a failed
/// attempt, so it is retried from the prompt like an incomplete stream; its
/// text and reasoning are kept only if the retries run out.
fn unknown_finish(
    r: (Vec<Part>, FinishReason, Usage),
) -> Result<(Vec<Part>, FinishReason, Usage), telchar_ai::Failure> {
    let (parts, reason, usage) = r;
    let tools = parts
        .iter()
        .any(|p| matches!(p, Part::ToolCall { .. } | Part::Hosted(_)));
    if reason.normalized != telchar_ai::Reason::Unknown || tools {
        return Ok((parts, reason, usage));
    }
    Err(telchar_ai::Failure {
        error: telchar_ai::Error::Provider {
            message: format!(
                "the provider ended the response with an unknown finish reason ({})",
                reason.as_str()
            ),
            retryable: true,
        },
        partial: Some(Box::new(telchar_ai::Response {
            parts,
            reason,
            usage,
            ..Default::default()
        })),
        // A finished response: retried as before, never kept as cut off.
        progress: Default::default(),
    })
}

/// A tool-free model call that returns the whole text reply.
/// A command's first line, cut to 60 characters, for a progress notice.
fn short_command(command: &str) -> String {
    let line = command.lines().next().unwrap_or("").trim();
    if line.chars().count() > 60 || command.trim().contains('\n') {
        format!("{}…", line.chars().take(60).collect::<String>())
    } else {
        line.to_string()
    }
}

pub async fn complete(
    client: &reqwest::Client,
    model: &ModelRef,
    system: &str,
    messages: &[Message],
    max_tokens: Option<u32>,
) -> Result<(String, Usage)> {
    complete_with(
        client,
        model,
        &Tag::default(),
        system,
        messages,
        max_tokens,
        retry::Policy::default(),
    )
    .await
}

/// Holds a session while a turn another agent's message started runs
/// ([`Session::relayed`]); dropped, it clears the turn's marker and the
/// sender named on permission prompts, however the turn ended.
struct RelayedTurn<'a>(&'a mut Session);

impl Drop for RelayedTurn<'_> {
    fn drop(&mut self) {
        self.0.gate.set_origin(None);
        self.0.relayed_turn = None;
    }
}

/// Tells plugins about a turn dropped before it finished.
struct Stopped {
    plugins: Vec<Arc<dyn crate::plugin::Plugin>>,
    id: String,
    finished: bool,
}

impl Drop for Stopped {
    fn drop(&mut self) {
        if !self.finished {
            for p in &self.plugins {
                p.interrupted(&self.id);
            }
        }
    }
}

/// Side requests for an idle hook, with the session's context.
struct SideGenerator<'a> {
    session: &'a Session,
    usage: std::sync::Mutex<Usage>,
}

impl crate::plugin::Generate for SideGenerator<'_> {
    fn generate<'a>(
        &'a self,
        prompt: &'a str,
    ) -> crate::plugin::BoxFuture<'a, Result<String, crate::plugin::GenerateError>> {
        Box::pin(async move {
            match self.session.generate_text(prompt).await {
                Ok((text, usage)) => {
                    self.usage.lock().unwrap().add(&usage);
                    Ok(text)
                }
                Err(e) => {
                    let e = format!("{e:#}");
                    Err(if compaction::is_overflow(&e) {
                        crate::plugin::GenerateError::Overflow(e)
                    } else {
                        crate::plugin::GenerateError::Failed(e)
                    })
                }
            }
        })
    }
}

/// A running title request and the model it went to.
struct TitleTask {
    spec: String,
    /// It waited for the turn (see [`TitlePlan::defer`]).
    deferred: bool,
    handle: tokio::task::JoinHandle<(Option<String>, Usage)>,
}

/// How a session's title is made.
struct TitlePlan {
    spec: String,
    model: ModelRef,
    /// The title model is a local server the turn's model also runs on,
    /// which serves one request at a time: the title waits for the turn's
    /// first response and never runs beside this session's requests.
    defer: bool,
    /// The title spec chose a variant, whose options are kept.
    explicit_variant: bool,
}

/// Whether two models are served from one place: the same provider, or the
/// same host and port.
fn same_server(a: &ModelRef, b: &ModelRef) -> bool {
    let at = |m: &ModelRef| {
        url::Url::parse(&m.provider.base_url)
            .ok()
            .map(|u| (u.host_str().map(str::to_string), u.port_or_known_default()))
    };
    a.provider_id == b.provider_id || (at(a).is_some() && at(a) == at(b))
}

/// The headers and prompt cache key that tie a session's model requests
/// together (OpenCode's session correlation headers, with Telchar's
/// names for its own): a subagent's requests use its parent's id as their
/// affinity, so they reach the same provider cache.
#[derive(Debug, Clone, Default)]
pub(crate) struct Tag {
    pub headers: Vec<(String, String)>,
    pub cache_key: String,
}

impl Tag {
    pub(crate) fn new(id: &str, parent: Option<&str>) -> Tag {
        let affinity = parent.unwrap_or(id);
        let mut headers = vec![("x-telchar-session-id".to_string(), id.to_string())];
        if let Some(p) = parent {
            headers.push(("x-telchar-parent-session-id".into(), p.into()));
        }
        headers.push(("x-session-affinity".into(), affinity.into()));
        headers.push(("X-Session-Id".into(), affinity.into()));
        if let Some(p) = parent {
            headers.push(("x-parent-session-id".into(), p.into()));
        }
        headers.push((
            "User-Agent".into(),
            format!("telchar/{}", env!("CARGO_PKG_VERSION")),
        ));
        headers.push(("x-telchar-session".into(), affinity.into()));
        headers.push(("x-telchar-client".into(), "telchar".into()));
        Tag {
            headers,
            cache_key: prompt_cache_key(affinity),
        }
    }
}

/// The prompt cache key for a session id: OpenAI takes at most 64
/// characters, so a `ses_` id with a 64-digit hex body (OpenCode's, as
/// imported) loses its prefix instead of being cut at the end, which keeps
/// two such sessions apart.
pub fn prompt_cache_key(id: &str) -> String {
    match id.strip_prefix("ses_") {
        Some(hex) if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) => {
            hex.to_string()
        }
        _ => id.to_string(),
    }
}

/// `send`, a request on its way to its response headers, with a note
/// once it has had nothing back for a while (D130). A stream's own
/// silences are noted as they come ([`telchar_ai::Event::Waiting`]).
async fn noting(
    send: impl std::future::Future<Output = Result<telchar_ai::EventStream, telchar_ai::Error>>,
    provider: &telchar_ai::Provider,
    req: &Request,
    name: &str,
    sink: &mut dyn Sink,
    waiting: &mut bool,
) -> Result<telchar_ai::EventStream, telchar_ai::Error> {
    let limits = provider.limits;
    if limits.note.is_zero() {
        return send.await;
    }
    let limit = limits.header_wait(req);
    let after = limits.note_after(limit);
    tokio::pin!(send);
    tokio::select! {
        r = &mut send => return r,
        _ = tokio::time::sleep(after) => {}
    }
    *waiting = true;
    sink.waiting(Some(&retry::waiting_note(name, after, limit)));
    send.await
}

async fn complete_with(
    client: &reqwest::Client,
    model: &ModelRef,
    tag: &Tag,
    system: &str,
    messages: &[Message],
    max_tokens: Option<u32>,
    policy: retry::Policy,
) -> Result<(String, Usage)> {
    complete_streaming(
        client,
        model,
        tag,
        system,
        messages,
        max_tokens,
        policy,
        &mut |_| {},
    )
    .await
    .map(|(text, usage, _)| (text, usage))
}

/// [`complete_with`], handing each text delta to `delta` as it arrives (a
/// retried attempt streams again from the start).
#[allow(clippy::too_many_arguments)]
async fn complete_streaming(
    client: &reqwest::Client,
    model: &ModelRef,
    tag: &Tag,
    system: &str,
    messages: &[Message],
    max_tokens: Option<u32>,
    policy: retry::Policy,
    delta: &mut (dyn FnMut(&str) + Send),
) -> Result<(String, Usage, Option<FinishReason>)> {
    let req = Request {
        model: model.model_id.clone(),
        system: system.to_string(),
        messages: messages.to_vec(),
        tools: vec![],
        max_tokens: max_tokens.or(model.max_output),
        temperature: model.temperature,
        // A capped side request (the title) has no room for thinking, so it
        // leaves the reasoning options out.
        options: if max_tokens.is_some() {
            Default::default()
        } else {
            model.options.clone()
        },
        body: model.body.clone(),
        cache: model.cache.clone(),
        // Capped side requests are titles; the others summarize.
        interaction: if max_tokens.is_some() {
            telchar_ai::Interaction::Background
        } else {
            telchar_ai::Interaction::Compaction
        },
        prompt_cache_key: (!tag.cache_key.is_empty()).then(|| tag.cache_key.clone()),
        headers: tag.headers.clone(),
        ..Default::default()
    };
    stream_text(client, model, &req, policy, delta).await
}

/// Send `req`, retrying under `policy`, and collect its text.
pub(crate) async fn stream_text(
    client: &reqwest::Client,
    model: &ModelRef,
    req: &Request,
    policy: retry::Policy,
    delta: &mut (dyn FnMut(&str) + Send),
) -> Result<(String, Usage, Option<FinishReason>)> {
    let mut policy = policy.for_protocol(model.provider.protocol);
    // Sent again after no headers came, it waits the whole header limit
    // (D130).
    let mut req = std::borrow::Cow::Borrowed(req);
    loop {
        let mut out = String::new();
        let mut usage = Usage::default();
        let mut reason = None;
        // Where the latest text block began: a Responses message the model
        // marked as commentary (not its final answer) is dropped once its
        // phase is known, at the block's end.
        let mut block = 0;
        let res: Result<(), telchar_ai::Error> = async {
            let mut s = model.provider.stream(client, &req).await?;
            while let Some(ev) = s.next().await {
                match ev? {
                    Event::TextStart(_) => block = out.len(),
                    Event::PartMeta(meta)
                        if meta.phase.as_ref().and_then(|p| p.as_deref()) == Some("commentary") =>
                    {
                        out.truncate(block)
                    }
                    Event::TextDelta(d) => {
                        delta(&d);
                        out.push_str(&d)
                    }
                    Event::Finish {
                        usage: u,
                        reason: r,
                        ..
                    } => {
                        usage = u;
                        reason = Some(r);
                    }
                    _ => {}
                }
            }
            Ok(())
        }
        .await;
        match res {
            Ok(()) => return Ok((out, usage, reason)),
            Err(e) => match policy.next(&e, std::time::Instant::now()) {
                Some(wait) => {
                    if retry::no_headers(&e) && !req.headers_retry {
                        req.to_mut().headers_retry = true;
                    }
                    tokio::time::sleep(wait).await
                }
                None => {
                    let text = match retry::advice(&e, &retry::Target::of(model, None)) {
                        Some(a) => format!("{a}\n{e}"),
                        None => e.to_string(),
                    };
                    let retry_after = match &e {
                        telchar_ai::Error::Status { retry_after, .. } => *retry_after,
                        _ => None,
                    };
                    return Err(anyhow::Error::new(ProviderFailed {
                        text,
                        class: retry::classify(&e),
                        retry_after,
                    }));
                }
            },
        }
    }
}

/// Why a turn its front end stopped ended by itself (#482).
const TURN_STOPPED: &str = "the turn was stopped";

/// How long a turn its front end stopped waits for the front end's abort
/// before it ends by itself.
const STOP_HOLD: std::time::Duration = std::time::Duration::from_secs(5);

/// Whether the running turn was stopped by its front end
/// ([`crate::auto_mode::stop_checks`], called just before it aborts the
/// turn). An auto mode check ends at once then, and the turn could carry
/// on before the abort lands: it waits here instead, at an await where
/// the abort lands, so it neither asks the model again nor runs another
/// call, and what the front end records for a stopped turn is as before.
/// If no abort comes within [`STOP_HOLD`], `true`: the caller ends the
/// turn itself.
async fn hold_if_stopped() -> bool {
    if !crate::auto_mode::Stop::of_turn().is_set() {
        return false;
    }
    tokio::time::sleep(STOP_HOLD).await;
    true
}

/// A provider error [`stream_text`] gave up on: its text, as shown, and
/// its class, so a caller can tell one that may pass (auto mode's check
/// asks again, #482) from one that won't.
#[derive(Debug)]
pub(crate) struct ProviderFailed {
    pub text: String,
    pub class: retry::Class,
    /// The wait the provider asked for, when it said.
    pub retry_after: Option<std::time::Duration>,
}

impl std::fmt::Display for ProviderFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::error::Error for ProviderFailed {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Repeat {
    Run,
    Refuse,
    Abort,
}

/// Catches a model stuck repeating the identical tool call.
#[derive(Debug, Default)]
pub struct RepeatGuard {
    last: Option<String>,
    count: u32,
}

impl RepeatGuard {
    /// Identical calls in a row before further ones are refused.
    pub const REFUSE: u32 = 3;
    /// Identical calls in a row before the turn is stopped.
    pub const ABORT: u32 = 6;

    pub fn check(&mut self, name: &str, input: &serde_json::Value) -> Repeat {
        let key = format!("{name}\u{0}{input}");
        if self.last.as_deref() == Some(key.as_str()) {
            self.count += 1;
        } else {
            self.last = Some(key);
            self.count = 1;
        }
        if self.count > Self::ABORT {
            Repeat::Abort
        } else if self.count > Self::REFUSE {
            Repeat::Refuse
        } else {
            Repeat::Run
        }
    }

    pub fn refusal(name: &str) -> String {
        format!("{} {name} call with the same input {} times in a row. Repeating it will not change the result. Read the earlier result, then try a different approach or different input.", runner::NOT_RUN_REPEAT, Self::REFUSE + 1)
    }
}

/// Undo the newest turn of a stored session: put back the files its
/// checkpoint tracked (D111) and hide its messages. `None` if there is
/// nothing to undo. A turn whose copies are gone (or that an older
/// Telchar recorded as a git snapshot) is still hidden, and says so.
pub fn undo(db: &Store, id: &str, snaps: &Snapshots) -> Result<Option<Restored>> {
    let entries = db.entries(id)?;
    let Some((from_seq, tree)) = store::undo_target(&entries) else {
        return Ok(None);
    };
    // An imported session's records can't reach another session's copies.
    let tree = if crate::snapshot::allowed(&tree, &crate::snapshot::lineage(db, id)) {
        tree
    } else {
        String::new()
    };
    // The checkpoint for redo is written before the record that names it.
    let (restored, after) = snaps.undo(id, &tree)?;
    db.append(id, &Record::Revert { from_seq, after })?;
    Ok(Some(restored))
}

/// Redo the newest undo, if nothing was added since.
pub fn redo(db: &Store, id: &str, snaps: &Snapshots) -> Result<Option<Restored>> {
    let entries = db.entries(id)?;
    let Some((revert_seq, after)) = store::redo_target(&entries) else {
        return Ok(None);
    };
    let restored = snaps.redo(id, &after)?;
    db.append(id, &Record::Redo { revert_seq })?;
    Ok(Some(restored))
}

/// The unified diff of the tracked files changed since the newest visible
/// turn began, against the files now.
pub fn turn_diff(db: &Store, id: &str, snaps: &Snapshots) -> Result<Option<String>> {
    let entries = db.entries(id)?;
    let Some((_, tree)) = store::undo_target(&entries) else {
        return Ok(None);
    };
    let chain = crate::snapshot::session_chain(db, id, &entries);
    Ok(Some(snaps.diff(&chain, &tree, crate::snapshot::NOW)?))
}

/// Tells Claude Agent's registry the session stopped running (OpenCode's
/// `session.execution.*` events).
struct ClaudeIdle(String);

impl Drop for ClaudeIdle {
    fn drop(&mut self) {
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let id = std::mem::take(&mut self.0);
            rt.spawn(async move { telchar_ai::claude_agent::global().idle(&id).await });
        }
    }
}

/// The instruction sources Claude Code writes itself.
const CLAUDE_WRITES: [&str; 2] = ["core/date", "core/environment"];

/// The tool calls a stopped turn left with a result rather than run: a
/// declined call, a dismissed question, or a call the stop interrupted
/// (OpenCode's aborted tool results).
fn aborted_calls(messages: &[Message]) -> Vec<String> {
    messages
        .iter()
        .flat_map(|m| &m.parts)
        .filter_map(|p| match p {
            Part::ToolResult {
                id,
                content,
                is_error: true,
                ..
            } if content == runner::DECLINED
                || content == runner::QUESTION_DISMISSED
                || content.starts_with(runner::TOOLS_INTERRUPTED) =>
            {
                Some(id.clone())
            }
            _ => None,
        })
        .collect()
}

fn assemble_system(base: &str, instructions: &str) -> String {
    let mut parts = vec![base];
    if !instructions.is_empty() {
        parts.push(instructions);
    }
    parts.join("\n\n")
}

fn add(total: &mut Usage, u: &Usage) {
    crate::stats::add(total, u);
}

/// A new session id.
pub fn new_id() -> String {
    use rand::Rng;
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!(
        "ses_{t:x}{:06x}",
        rand::thread_rng().gen::<u32>() & 0xffffff
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A store in a temp folder with one empty session `ses_side`.
    fn side_store(dir: &std::path::Path) -> Store {
        let st = Store::open(&dir.join("db.sqlite")).unwrap();
        st.create(&Info {
            id: "ses_side".into(),
            directory: dir.display().to_string(),
            title: None,
            agent: "build".into(),
            model: "fake/priced".into(),
            parent_id: None,
            created: 1,
            updated: 1,
            usage: Default::default(),
        })
        .unwrap();
        st
    }

    /// `fake/priced` has a configured price; `cat/tiered` has a catalog
    /// price with a context tier over 1,000 tokens.
    fn side_config() -> crate::config::Config {
        let mut c: crate::config::Config = serde_json::from_value(serde_json::json!({
            "providers": {
                "fake": {"protocol": "openai-chat",
                    "settings": {"baseURL": "http://127.0.0.1:9/v1", "apiKey": "x"},
                    "models": {"priced": {"cost": {"input": 1.0, "output": 2.0}}, "free": {}}},
            }
        }))
        .unwrap();
        let catalog = crate::catalog::Json::parse(
            r#"{"cat": {"id": "cat", "name": "Cat", "env": [], "npm": "@ai-sdk/openai-compatible",
                "api": "https://api.test.invalid/v1",
                "models": {"tiered": {"id": "tiered", "name": "Tiered", "release_date": "2026-01-01",
                    "tool_call": true, "limit": {"context": 100000, "output": 8000},
                    "cost": {"input": 1, "output": 2, "tiers": [{"tier": {"type": "context", "size": 1000}, "input": 10, "output": 20}]}}}}}"#,
        )
        .unwrap();
        c.models_dev = Some(Arc::new(crate::catalog::ModelsDev::fixed(
            crate::catalog::normalize(&catalog),
        )));
        c
    }

    fn steps(st: &Store, id: &str) -> Vec<(String, Usage)> {
        st.entries(id)
            .unwrap()
            .into_iter()
            .filter_map(|e| match e.record {
                Record::Step { model, usage } => Some((model, usage)),
                _ => None,
            })
            .collect()
    }

    fn unbilled(st: &Store, id: &str) -> Usage {
        st.meta(id, UNBILLED_META)
            .unwrap()
            .map(|j| serde_json::from_str(&j).unwrap())
            .unwrap_or_default()
    }

    fn used(input: u64, output: u64) -> Usage {
        Usage {
            input,
            output,
            ..Default::default()
        }
    }

    #[test]
    fn a_side_call_is_a_step_in_the_stored_session() {
        let dir = tempfile::tempdir().unwrap();
        let st = side_store(dir.path());
        let c = side_config();
        // A configured price: stored unpriced (stats prices it), and
        // counted as unbilled.
        record_side_call(&st, "ses_side", &c, "fake/priced", used(100, 10)).unwrap();
        let s = steps(&st, "ses_side");
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].0, "fake/priced");
        assert_eq!((s[0].1.input, s[0].1.output, s[0].1.cost), (100, 10, None));
        let info = st.get("ses_side").unwrap().unwrap();
        assert_eq!((info.usage.input, info.usage.output), (100, 10));
        assert_eq!(info.usage.cost, None);
        assert_eq!(unbilled(&st, "ses_side").input, 100);
        // A model with no price at all: unbilled too, never priced as zero.
        record_side_call(&st, "ses_side", &c, "fake/free", used(50, 5)).unwrap();
        assert_eq!(unbilled(&st, "ses_side").input, 150);
        assert_eq!(steps(&st, "ses_side")[1].1.cost, None);
        // Usage the provider billed: its cost kept, not unbilled.
        let billed = Usage {
            cost: Some(0.25),
            ..used(7, 3)
        };
        record_side_call(&st, "ses_side", &c, "fake/priced", billed).unwrap();
        let info = st.get("ses_side").unwrap().unwrap();
        assert_eq!(info.usage.input, 157);
        assert_eq!(info.usage.cost, Some(0.25));
        assert_eq!(unbilled(&st, "ses_side").input, 150);
    }

    #[test]
    fn a_side_call_over_a_context_tier_is_stored_at_that_tier() {
        let dir = tempfile::tempdir().unwrap();
        let st = side_store(dir.path());
        let c = side_config();
        // Over the 1,000-token tier: $10 and $20 a million.
        record_side_call(&st, "ses_side", &c, "cat/tiered", used(2_000, 100)).unwrap();
        let want = (2_000.0 * 10.0 + 100.0 * 20.0) / 1e6;
        let s = steps(&st, "ses_side");
        assert!((s[0].1.cost.unwrap() - want).abs() < 1e-12, "{:?}", s[0].1);
        let info = st.get("ses_side").unwrap().unwrap();
        assert!((info.usage.cost.unwrap() - want).abs() < 1e-12);
        assert_eq!(unbilled(&st, "ses_side"), Usage::default());
        // Under it: left to the default price, so unpriced here.
        record_side_call(&st, "ses_side", &c, "cat/tiered", used(500, 10)).unwrap();
        assert_eq!(steps(&st, "ses_side")[1].1.cost, None);
    }

    #[test]
    fn an_empty_side_call_records_nothing_and_a_missing_session_fails() {
        let dir = tempfile::tempdir().unwrap();
        let st = side_store(dir.path());
        let c = side_config();
        let before = st.entries("ses_side").unwrap().len();
        record_side_call(&st, "ses_side", &c, "fake/priced", Usage::default()).unwrap();
        assert_eq!(st.entries("ses_side").unwrap().len(), before);
        assert_eq!(st.get("ses_side").unwrap().unwrap().usage, Usage::default());
        let e = record_side_call(&st, "ses_gone", &c, "fake/priced", used(1, 1)).unwrap_err();
        assert!(e.to_string().contains("no session ses_gone"), "{e}");
        assert!(st.entries("ses_gone").unwrap_or_default().is_empty());
    }

    /// #447: a session not stored yet, made again under its own id (a
    /// `/model` before anything was sent), keeps that id with the new
    /// model, and making it writes nothing to the store: it is stored
    /// only once something is sent, as a session with a new id is.
    #[test]
    fn a_given_id_for_an_unstored_session_is_kept_and_stores_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let st = side_store(dir.path());
        let loaded = Loaded {
            config: side_config(),
            files: vec![],
            root: dir.path().to_path_buf(),
            ..Default::default()
        };
        let path = dir.path().join("db.sqlite");
        let make = |model: &str, id: Option<String>| {
            Session::new(
                &loaded,
                dir.path().to_path_buf(),
                Options {
                    agent: None,
                    model: Some(model.into()),
                    resume: None,
                    title: None,
                    parent: None,
                    id,
                    questioner: None,
                    mcp: None,
                },
                Arc::new(crate::permission::Fixed(crate::permission::Reply::Reject(
                    None,
                ))),
                Some(Store::open(&path).unwrap()),
            )
            .unwrap()
        };
        let before = st.list(None, true).unwrap().len();
        let first = make("fake/priced", None);
        assert!(!first.stored);
        let again = make("fake/free", Some(first.id.clone()));
        assert_eq!(again.id, first.id);
        assert_eq!(again.model_spec, "fake/free");
        assert!(!again.stored());
        assert!(again.messages.is_empty());
        // And once more, as a second `/model` would: no collision.
        let third = make("fake/priced", Some(first.id.clone()));
        assert_eq!(third.id, first.id);
        assert!(st.get(&first.id).unwrap().is_none(), "no row made early");
        assert!(st.permissions(&first.id).unwrap().is_none());
        assert_eq!(st.list(None, true).unwrap().len(), before);
        // Without an id, a new one, as `/new` makes.
        assert_ne!(make("fake/priced", None).id, first.id);
    }

    #[test]
    fn a_renamed_session_reaches_its_own_tool_output() {
        let dir = tempfile::tempdir().unwrap();
        let config: crate::config::Config = serde_json::from_value(serde_json::json!({
            "model": "fake/m", "snapshots": false,
            "providers": {"fake": {"protocol": "openai-chat",
                "settings": {"baseURL": "http://127.0.0.1:9/v1", "apiKey": "x"}}}
        }))
        .unwrap();
        let loaded = Loaded {
            config,
            files: vec![],
            root: dir.path().to_path_buf(),
            ..Default::default()
        };
        let mut s = Session::new(
            &loaded,
            dir.path().to_path_buf(),
            Options {
                agent: None,
                model: None,
                resume: None,
                title: Some("t".into()),
                parent: None,
                id: None,
                questioner: None,
                mcp: None,
            },
            Arc::new(crate::permission::Fixed(crate::permission::Reply::Reject(
                None,
            ))),
            None,
        )
        .unwrap();
        let output = |id: &str| {
            vec![paths::session_output_dir(id)
                .join("tool_1")
                .display()
                .to_string()]
        };
        let generated = s.id.clone();
        assert!(s.gate.allows("external_directory", &output(&generated)));
        s.set_id("ses_hosted");
        assert_eq!(s.id, "ses_hosted");
        assert!(s.gate.allows("external_directory", &output("ses_hosted")));
        assert!(!s.gate.allows("external_directory", &output(&generated)));
        assert!(!s.gate.allows("external_directory", &output("ses_other")));
    }

    /// #518: in a UI tab (`bus_only_as_self`), a model's `bus_send` is
    /// refused while the bus member is moving between sessions, even away
    /// from another one, and nothing is sent; once the move is taken, it
    /// goes from the tab the member is on.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_tabs_bus_send_is_refused_while_the_member_moves() {
        use crate::bus::bus_tests::Fake;
        let dir = tempfile::tempdir().unwrap();
        let config: crate::config::Config = serde_json::from_value(serde_json::json!({
            "model": "fake/m", "snapshots": false,
            "providers": {"fake": {"protocol": "openai-chat",
                "settings": {"baseURL": "http://127.0.0.1:9/v1", "apiKey": "x"}}}
        }))
        .unwrap();
        let loaded = Loaded {
            config,
            files: vec![],
            root: dir.path().to_path_buf(),
            ..Default::default()
        };
        let mut s = Session::new(
            &loaded,
            dir.path().to_path_buf(),
            Options {
                agent: None,
                model: None,
                resume: None,
                title: Some("t".into()),
                parent: None,
                id: None,
                questioner: None,
                mcp: None,
            },
            Arc::new(crate::permission::Fixed(crate::permission::Reply::Once(
                None,
            ))),
            None,
        )
        .unwrap();
        s.set_id("ses_a");
        let mut f = Fake::start().await;
        let b = f.member("ses_a").await;
        s.set_bus(Some(b.clone()));
        s.bus_only_as_self();
        let send = serde_json::json!({"to": "worker", "body": "the numbers"});
        let mover = b.clone();
        let moving = tokio::spawn(async move {
            mover
                .update(crate::bus::client::Change {
                    session: Some("ses_b".into()),
                    ..Default::default()
                })
                .await
        });
        let update = f.line().await;
        assert_eq!(update["op"], "update", "{update}");
        // The move is on its way: the member here is still on this tab's
        // session, which is all the check used to look at.
        assert_eq!(b.session(), "ses_a");
        let (out, failed) = s.run_bus(Tool::BusSend, &send).await;
        assert!(failed, "{out}");
        assert_eq!(out, crate::bus::NOT_ON_BUS_NOW);
        assert!(f.quiet(Duration::from_millis(300)).await, "a call was sent");
        // The move is refused: this tab's session speaks again.
        f.reply(&update["rid"], false).await;
        assert!(moving.await.unwrap().is_err());
        let sending = tokio::spawn(async move { s.run_bus(Tool::BusSend, &send).await });
        let sent = f.line().await;
        assert_eq!(
            (sent["op"].as_str(), sent["body"].as_str()),
            (Some("send"), Some("the numbers")),
            "{sent}"
        );
        f.reply(&sent["rid"], true).await;
        let (out, failed) = sending.await.unwrap();
        assert!(!failed, "{out}");
    }

    /// A session on a fake model, with id `id`, for the bus tool tests.
    fn bus_test_session(dir: &std::path::Path, id: &str) -> Session {
        let config: crate::config::Config = serde_json::from_value(serde_json::json!({
            "model": "fake/m", "snapshots": false,
            "providers": {"fake": {"protocol": "openai-chat",
                "settings": {"baseURL": "http://127.0.0.1:9/v1", "apiKey": "x"}}}
        }))
        .unwrap();
        let loaded = Loaded {
            config,
            files: vec![],
            root: dir.to_path_buf(),
            ..Default::default()
        };
        let mut s = Session::new(
            &loaded,
            dir.to_path_buf(),
            Options {
                agent: None,
                model: None,
                resume: None,
                title: Some("t".into()),
                parent: None,
                id: None,
                questioner: None,
                mcp: None,
            },
            Arc::new(crate::permission::Fixed(crate::permission::Reply::Once(
                None,
            ))),
            None,
        )
        .unwrap();
        s.set_id(id);
        s
    }

    /// A peer entry as the broker lists it.
    fn peer_entry(session: &str, name: &str) -> serde_json::Value {
        serde_json::json!({
            "name": name, "session": session, "project": "/p", "agent": "build",
            "model": "fake/m", "busy": false, "accepts": true, "paused": false,
            "joined": 0,
        })
    }

    /// `s`'s `bus_peers`, the fake broker answering with `peers`.
    async fn peers_seen(
        s: &mut Session,
        f: &mut crate::bus::bus_tests::Fake,
        peers: serde_json::Value,
    ) -> String {
        let input = serde_json::json!({});
        let call = s.run_bus(Tool::BusPeers, &input);
        tokio::pin!(call);
        let line = tokio::select! {
            l = f.line() => l,
            r = &mut call => panic!("answered before asking the bus: {r:?}"),
        };
        assert_eq!(line["op"], "peers", "{line}");
        f.reply_with(&line["rid"], peers).await;
        let (out, failed) = call.await;
        assert!(!failed, "{out}");
        out
    }

    /// #406: `bus_peers` tells a tab the bus member is on its own name,
    /// taken from its own entry, first, and doesn't list it as a peer; it
    /// tells a tab the member isn't on (another tab is shown) that it has
    /// no name for now, never the shown tab's.
    #[tokio::test(flavor = "multi_thread")]
    async fn bus_peers_names_a_tab_only_while_the_member_is_on_it() {
        use crate::bus::bus_tests::Fake;
        let dir = tempfile::tempdir().unwrap();
        let mut f = Fake::start().await;
        let b = f.member("ses_a").await;
        let list =
            serde_json::json!([peer_entry("ses_a", "tab-a"), peer_entry("ses_w", "worker"),]);

        // The tab on the bus: its name first, the other session listed,
        // itself not.
        let mut a = bus_test_session(dir.path(), "ses_a");
        a.set_bus(Some(b.clone()));
        a.bus_only_as_self();
        let out = peers_seen(&mut a, &mut f, list.clone()).await;
        assert!(
            out.starts_with(
                "You are tab-a on the bus: other sessions send to this session by that name."
            ),
            "{out}"
        );
        assert!(out.contains("\n- worker — /p"), "{out}");
        assert!(!out.contains("- tab-a"), "{out}");

        // Another tab, not on the bus now: no name, and not tab-a's, which
        // it lists as the other session it is.
        let mut c = bus_test_session(dir.path(), "ses_c");
        c.set_bus(Some(b.clone()));
        c.bus_only_as_self();
        let out = peers_seen(&mut c, &mut f, list.clone()).await;
        assert!(
            out.starts_with("This session isn't on the bus now"),
            "{out}"
        );
        assert!(!out.contains("You are"), "{out}");
        assert!(out.contains("\n- tab-a — /p"), "{out}");

        // Even when the broker lists an entry with its id (another
        // Telchar holding that session): not this member's name to give.
        let held = serde_json::json!([peer_entry("ses_c", "held-elsewhere")]);
        let out = peers_seen(&mut c, &mut f, held).await;
        assert!(!out.contains("You are"), "{out}");
        assert!(!out.contains("- held-elsewhere"), "{out}");

        // The member on this tab, but the list taken before its entry
        // was there: the name isn't known yet, and no other name (the
        // member's own idea of it could be the last tab's) is given.
        let out = peers_seen(
            &mut a,
            &mut f,
            serde_json::json!([peer_entry("ses_w", "worker")]),
        )
        .await;
        assert!(
            out.starts_with("This session is on the bus, but its name there isn't known yet"),
            "{out}"
        );
        assert!(!out.contains("You are"), "{out}");
    }

    /// #406: a session whose member never moves (a headless agent's
    /// request session, whose id isn't the member's, and a `telchar run`)
    /// is told the member's name: its entry's, else the one it joined
    /// under. It still isn't listed as a peer of its own.
    #[tokio::test(flavor = "multi_thread")]
    async fn bus_peers_names_a_headless_agent_or_run_by_its_member() {
        use crate::bus::bus_tests::Fake;
        let dir = tempfile::tempdir().unwrap();
        let mut f = Fake::start().await;
        let b = f.member("ses_agent").await;
        let mut req = bus_test_session(dir.path(), "ses_request_1");
        req.set_bus(Some(b.clone()));
        let out = peers_seen(
            &mut req,
            &mut f,
            serde_json::json!([
                peer_entry("ses_agent", "sk-work"),
                peer_entry("ses_ui", "ui")
            ]),
        )
        .await;
        assert!(out.starts_with("You are sk-work on the bus"), "{out}");
        assert!(out.contains("\n- ui — /p"), "{out}");
        assert!(!out.contains("- sk-work"), "{out}");
        // Only itself on the bus.
        let out = peers_seen(
            &mut req,
            &mut f,
            serde_json::json!([peer_entry("ses_agent", "sk-work")]),
        )
        .await;
        assert_eq!(
            out.lines().nth(1),
            Some("No other session is on the bus."),
            "{out}"
        );
        // Its entry not listed (yet): the name it joined under (the fake
        // broker welcomes every member as `fake`).
        let out = peers_seen(&mut req, &mut f, serde_json::json!([])).await;
        assert!(out.starts_with("You are fake on the bus"), "{out}");
    }

    /// #406: a session off the bus is told so, and `bus_peers` asks
    /// nothing.
    #[tokio::test]
    async fn bus_peers_off_the_bus_names_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = bus_test_session(dir.path(), "ses_off");
        let (out, failed) = s.run_bus(Tool::BusPeers, &serde_json::json!({})).await;
        assert!(failed);
        assert_eq!(out, "This session isn't on the bus.");
    }

    /// Who each permission prompt was asked for, answered with its reply.
    struct AskedFor(
        std::sync::Mutex<Vec<Option<String>>>,
        crate::permission::Reply,
    );
    impl Asker for AskedFor {
        fn ask(&self, _: &crate::permission::Request) -> crate::permission::Reply {
            self.0.lock().unwrap().push(None);
            self.1.clone()
        }
        fn ask_for(&self, _: &crate::permission::Request, by: &str) -> crate::permission::Reply {
            self.0.lock().unwrap().push(Some(by.to_string()));
            self.1.clone()
        }
    }

    /// #502: a skill, agent or bus target is saved as written only when it
    /// means only itself as a pattern; `*`, a request about no resource
    /// in particular, is saved as before. An MCP server's name is saved
    /// only when literal, `*` included.
    #[test]
    fn a_name_is_saved_as_written_only_when_literal() {
        assert_eq!(super::name_save("review"), ["review"]);
        assert_eq!(super::name_save("*"), ["*"]);
        assert!(super::name_save("a?c").is_empty());
        assert!(super::name_save("re*").is_empty());
        let servers: Vec<String> = ["docs", "a?c", "*"].map(String::from).into();
        assert_eq!(crate::permission::literal_saves(&servers), ["docs"]);
    }

    /// D112: the decline watch keeps what the person said with an
    /// approval, for the call's result; never a refusal's reason, a blank
    /// comment, or a Claude Code prompt's (that goes to Claude Code).
    #[test]
    fn the_decline_watch_keeps_an_approvals_comment() {
        use crate::permission::{Reply, Request};
        let req = Request {
            action: "shell".into(),
            resources: vec!["x".into()],
            save: vec![],
            title: "x".into(),
            access: None,
        };
        for (reply, relayed, kept, declined) in [
            (
                Reply::Once(Some("use -v".into())),
                false,
                Some("use -v"),
                false,
            ),
            (Reply::Session(Some(" a ".into())), false, Some("a"), false),
            (Reply::Always(Some("b".into())), false, Some("b"), false),
            (Reply::Once(Some("  ".into())), false, None, false),
            (Reply::Once(None), false, None, false),
            (Reply::Reject(Some("why".into())), false, None, false),
            (Reply::Reject(None), false, None, true),
            (Reply::Once(Some("c".into())), true, None, false),
        ] {
            let d = Arc::new(AtomicBool::new(false));
            let approved = Approved::default();
            let w = watch(
                Arc::new(AskedFor(Default::default(), reply.clone())),
                &d,
                &approved,
            );
            let _r = relayed.then(crate::permission::relaying);
            assert_eq!(w.ask(&req), reply);
            let got = approved.lock().unwrap().clone();
            assert_eq!(got.first().map(String::as_str), kept, "{reply:?}");
            assert_eq!(d.load(Ordering::SeqCst), declined, "{reply:?}");
        }
    }

    /// #222: in a turn another session started, the session's asker (its
    /// decline watch) passes on who asked, as made and after `set_asker`,
    /// and a plain decline still ends the turn; one with feedback doesn't.
    #[test]
    fn the_decline_watch_passes_on_who_asked() {
        use crate::permission::{Reply, Request};
        let dir = tempfile::tempdir().unwrap();
        let config: crate::config::Config = serde_json::from_value(serde_json::json!({
            "model": "fake/m", "snapshots": false,
            "permissions": [{"action": "shell", "resource": "*", "effect": "ask"}],
            "providers": {"fake": {"protocol": "openai-chat",
                "settings": {"baseURL": "http://127.0.0.1:9/v1", "apiKey": "x"}}}
        }))
        .unwrap();
        let loaded = Loaded {
            config,
            files: vec![],
            root: dir.path().to_path_buf(),
            ..Default::default()
        };
        let first = Arc::new(AskedFor(Default::default(), Reply::Reject(None)));
        let mut s = Session::new(
            &loaded,
            dir.path().to_path_buf(),
            Options {
                agent: None,
                model: None,
                resume: None,
                title: Some("t".into()),
                parent: None,
                id: None,
                questioner: None,
                mcp: None,
            },
            first.clone(),
            None,
        )
        .unwrap();
        let shell = |cmd: &str| Request {
            action: "shell".into(),
            resources: vec![cmd.into()],
            save: vec![cmd.into()],
            title: cmd.into(),
            access: None,
        };
        s.gate.set_origin(Some("worker".into()));
        assert!(s.gate.assert(&shell("make test")).is_err());
        assert_eq!(*first.0.lock().unwrap(), vec![Some("worker".to_string())]);
        assert!(
            s.turn.declined.swap(false, Ordering::SeqCst),
            "a plain decline ends the turn"
        );
        // The asker set later passes it on too; a decline with feedback
        // goes to the model and doesn't end the turn.
        let later = Arc::new(AskedFor(
            Default::default(),
            Reply::Reject(Some("not now".into())),
        ));
        s.set_asker(later.clone());
        assert!(s.gate.assert(&shell("make lint")).is_err());
        assert_eq!(*later.0.lock().unwrap(), vec![Some("worker".to_string())]);
        assert!(!s.turn.declined.load(Ordering::SeqCst));
        // The session's own turn names nobody.
        s.gate.set_origin(None);
        assert!(s.gate.assert(&shell("make docs")).is_err());
        assert_eq!(later.0.lock().unwrap().last().unwrap(), &None);
        assert!(
            first.0.lock().unwrap().len() == 1,
            "the old asker isn't asked"
        );
    }

    #[test]
    fn failed_resumes_back_off_exponentially_up_to_30s() {
        let waits: Vec<u64> = (1..=8).map(|n| resume_backoff(n).as_secs()).collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 30, 30, 30]);
        assert_eq!(resume_backoff(u32::MAX), RESUME_BACKOFF_MAX);
    }

    #[test]
    fn ids_look_right() {
        let a = new_id();
        assert!(a.starts_with("ses_") && a.len() > 10);
        assert_ne!(a, new_id());
    }

    #[test]
    fn repeat_guard() {
        let mut g = RepeatGuard::default();
        let a = serde_json::json!({"id": "x"});
        let b = serde_json::json!({"id": "y"});
        assert_eq!(g.check("skill", &a), Repeat::Run);
        assert_eq!(g.check("skill", &a), Repeat::Run);
        assert_eq!(g.check("skill", &a), Repeat::Run);
        assert_eq!(g.check("skill", &a), Repeat::Refuse);
        assert_eq!(g.check("skill", &b), Repeat::Run, "different input resets");
        for _ in 0..5 {
            g.check("read", &a);
        }
        assert_eq!(g.check("read", &a), Repeat::Refuse);
        assert_eq!(g.check("read", &a), Repeat::Abort);
        assert!(RepeatGuard::refusal("read").contains("4 times"));
    }

    #[test]
    fn usage_adds_up() {
        let mut t = Usage::default();
        add(
            &mut t,
            &Usage {
                input: 1,
                output: 2,
                cache_read: 3,
                cache_write: 4,
                ..Default::default()
            },
        );
        add(
            &mut t,
            &Usage {
                input: 1,
                output: 2,
                cache_read: 3,
                cache_write: 4,
                ..Default::default()
            },
        );
        assert_eq!(
            t,
            Usage {
                input: 2,
                output: 4,
                cache_read: 6,
                cache_write: 8,
                ..Default::default()
            }
        );
    }

    // Ported from OpenCode's `session-runner-message.test.ts` (MIT):
    // provider state across model switches.

    fn meta(model: &str) -> Option<telchar_ai::ReasoningMeta> {
        Some(telchar_ai::ReasoningMeta {
            protocol: Some(telchar_ai::Protocol::OpenaiResponses),
            model: Some(model.into()),
            phase: Some(Some("commentary".into())),
            signature: Some("sig".into()),
            ..Default::default()
        })
    }

    fn answer(model: &str) -> Message {
        Message {
            role: Role::Assistant,
            parts: vec![
                Part::Reasoning(telchar_ai::Reasoning {
                    text: "Visible thought".into(),
                    meta: meta(model),
                }),
                Part::Text(telchar_ai::Text {
                    text: "Checking.".into(),
                    meta: meta(model),
                    report: None,
                }),
                Part::ToolCall {
                    id: "local".into(),
                    name: "read".into(),
                    input: serde_json::json!({"path": "README.md"}),
                    meta: meta(model),
                },
                Part::Hosted(telchar_ai::Hosted {
                    id: "hosted".into(),
                    name: "web_search".into(),
                    input: serde_json::json!({"query": "Effect"}),
                    protocol: telchar_ai::Protocol::OpenaiResponses,
                    result: Some(telchar_ai::HostedResult {
                        value: serde_json::json!({"signature": "result-sig"}),
                        is_error: false,
                        media: vec![],
                    }),
                }),
            ],
        }
    }

    fn metas(m: &Message) -> Vec<bool> {
        m.parts
            .iter()
            .map(|p| match p {
                Part::Text(t) => t.meta.is_some(),
                Part::Reasoning(r) => r.meta.is_some(),
                Part::ToolCall { meta, .. } => meta.is_some(),
                _ => true,
            })
            .collect()
    }

    #[test]
    fn oc_session_message_drops_model_scoped_continuation_metadata_after_a_model_switch_but_keeps_hosted_result_payloads(
    ) {
        let mut ms = vec![answer("provider/old-model")];
        let hosted = ms[0].parts[3].clone();
        scope_provider_state(&mut ms, "provider/new-model");
        assert_eq!(metas(&ms[0]), [false, false, false, true]);
        assert_eq!(ms[0].parts[3], hosted);
    }

    #[test]
    fn oc_session_message_preserves_provider_metadata_for_a_catalog_alias_with_a_different_api_model_id(
    ) {
        // State is scoped by the catalog id the session names, not the id
        // sent to the provider.
        let mut ms = vec![answer("provider/fast")];
        scope_provider_state(&mut ms, "provider/fast");
        assert_eq!(metas(&ms[0]), [true, true, true, true]);
    }

    #[test]
    fn oc_session_message_preserves_assistant_text_provider_state_for_the_same_model() {
        let mut ms = vec![answer("provider/same")];
        scope_provider_state(&mut ms, "provider/same");
        assert!(matches!(&ms[0].parts[1], Part::Text(t) if t.meta == meta("provider/same")));
        // Unstamped state (stored before stamping) replays as before.
        let mut old = answer("x");
        stamp_model(&mut old.parts, "x");
        for p in &mut old.parts {
            if let Part::Text(t) = p {
                t.meta.as_mut().unwrap().model = None;
            }
        }
        scope_provider_state(std::slice::from_mut(&mut old), "provider/other");
        assert!(matches!(&old.parts[1], Part::Text(t) if t.meta.is_some()));
    }

    #[test]
    fn oc_session_message_drops_assistant_text_provider_state_across_model_changes_aborts_and_provider_failures(
    ) {
        let mut switched = vec![answer("provider/old")];
        scope_provider_state(&mut switched, "provider/new");
        assert!(matches!(&switched[0].parts[1], Part::Text(t) if t.meta.is_none()));
        // A stream that failed for good keeps its text without state, its
        // finished reasoning with it, and no calls.
        let kept = failed_partial(answer("provider/same").parts);
        assert_eq!(
            metas(&Message {
                role: Role::Assistant,
                parts: kept.clone()
            }),
            [true, false, true]
        );
        assert!(!kept.iter().any(|p| matches!(p, Part::ToolCall { .. })));
    }

    #[test]
    fn stamping_keeps_a_model_already_named() {
        let mut parts = answer("provider/a").parts;
        if let Part::Text(t) = &mut parts[1] {
            t.meta.as_mut().unwrap().model = None;
        }
        stamp_model(&mut parts, "provider/b");
        assert!(
            matches!(&parts[0], Part::Reasoning(r) if r.meta.as_ref().unwrap().model.as_deref() == Some("provider/a"))
        );
        assert!(
            matches!(&parts[1], Part::Text(t) if t.meta.as_ref().unwrap().model.as_deref() == Some("provider/b"))
        );
    }

    /// #270 review: a Telchar subagent of a session on Claude Code's own
    /// tools follows its parent's judge of Telchar's tools in auto mode,
    /// with the parent's conversation and counts.
    #[test]
    fn a_subagent_follows_a_claude_route_parents_judge() {
        let dir = tempfile::tempdir().unwrap();
        let config: crate::config::Config = serde_json::from_value(serde_json::json!({
            "model": "claude-agent/haiku", "snapshots": false,
            "providers": {"judge": {"protocol": "openai-chat", "local": false,
                "settings": {"baseURL": "http://127.0.0.1:9/v1", "apiKey": "x"}}},
            "autoMode": {"model": "judge/c"}
        }))
        .unwrap();
        let loaded = Loaded {
            config,
            files: vec![],
            root: dir.path().to_path_buf(),
            ..Default::default()
        };
        let opts = |parent: Option<String>| Options {
            agent: None,
            model: None,
            resume: None,
            title: Some("t".into()),
            parent,
            id: None,
            questioner: None,
            mcp: None,
        };
        let asker = || -> Arc<dyn crate::permission::Asker> {
            Arc::new(crate::permission::Fixed(crate::permission::Reply::Reject(
                None,
            )))
        };
        let mut parent =
            Session::new(&loaded, dir.path().to_path_buf(), opts(None), asker(), None).unwrap();
        assert!(parent.claude_own_tools());
        parent
            .set_permission_mode(Some(crate::permission_mode::Mode::Auto))
            .unwrap();
        let judge = parent.gate.auto().expect("the parent's judge");
        let mut child = Session::new(
            &loaded,
            dir.path().to_path_buf(),
            opts(Some(parent.id.clone())),
            asker(),
            None,
        )
        .unwrap();
        parent.pass_mode_to(&mut child);
        let sub = child.gate.auto().expect("the subagent follows it");
        assert!(sub.same(&judge));
        // Leaving auto reaches the subagent too.
        parent
            .set_permission_mode(Some(crate::permission_mode::Mode::Build))
            .unwrap();
        assert!(child.gate.auto().is_none());
    }
}
