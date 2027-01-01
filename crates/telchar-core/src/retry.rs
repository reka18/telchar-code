//! Which model failures are worth retrying, and how long to wait between
//! attempts. Ported from OpenCode's `classifyProviderFailure`
//! (`packages/ai/src/provider-error.ts`), `ModelRetry.policy`
//! (`packages/core/src/model-retry.ts`) and the retry half of
//! `toSessionError`; the tests at the bottom port
//! `session-runner-retry.test.ts` and `session-error.test.ts`.
//!
//! Deliberate differences:
//! - `telchar_ai::Error` keeps the status, the body and a `retry-after`
//!   wait, but no other header, so `x-should-retry` is not honoured, and
//!   neither is `retry-after` here: the schedule's own delays apply. Only
//!   auto mode's check, which leaves throttles to itself
//!   ([`Policy::leaving_throttles`]), waits what the provider asked.
//! - Transport failures arrive as reqwest's message text, so timeouts and
//!   unreachable hosts are recognised by wording rather than by error code.
//! - Error frames inside a stream carry no status; they are classified by
//!   their codes and wording like OpenCode's status-less failures, and a frame
//!   that is not JSON at all is invalid provider output (not retried).

use rand::Rng;
use std::time::{Duration, Instant};
use telchar_ai::Error;

/// What kind of failure a provider error is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// The prompt does not fit the model's context window.
    ContextOverflow,
    /// The request body is too large to send.
    PayloadTooLarge,
    /// The provider refused the content.
    ContentPolicy,
    /// The account is out of credit or over a usage cap (not a throttle).
    Quota,
    Authentication,
    RateLimit,
    /// A server-side failure: 5xx, 408, 409, overloaded.
    ProviderInternal,
    /// A deterministic rejection of this request (any other 4xx).
    InvalidRequest,
    /// The stream could not be parsed.
    InvalidOutput,
    /// The connection failed or dropped.
    Transport,
    /// Nothing recognisable: retried, as transient failures come in odd shapes.
    Unknown,
}

impl Class {
    /// Whether the same request may succeed if sent again.
    pub fn retryable(self) -> bool {
        matches!(
            self,
            Class::RateLimit | Class::ProviderInternal | Class::Transport | Class::Unknown
        )
    }
}

const QUOTA_CODES: &[&str] = &[
    "insufficient_quota",
    "usage_not_included",
    "billing_error",
    "gousagelimiterror",
    "budgetlimiterror",
    "freeusagelimiterror",
    "creditlimitexceeded",
];
const AUTH_CODES: &[&str] = &[
    "authentication_error",
    "permission_error",
    "permission_denied",
    "api_key_invalid",
];
const SERVER_CODES: &[&str] = &[
    "api_error",
    "internal_error",
    "internalserverexception",
    "modelstreamerrorexception",
    "overloaded_error",
    "server_error",
    "server_is_overloaded",
    "slow_down",
    "serviceunavailableexception",
];
const INVALID_REQUEST_CODES: &[&str] = &[
    "model_not_found",
    "invalid_prompt",
    "invalid_request",
    "invalid_request_error",
    "validationexception",
];
const CONTENT_POLICY_CODES: &[&str] = &[
    "content_filter",
    "content_moderation",
    "responsibleaipolicyviolation",
    "content_policy_violation",
    "image_content_policy_violation",
    "cyber_policy",
    "refusal",
    "datainspectionfailed",
    "moderation_blocked",
    "safety",
    "prohibited_content",
    "blocklist",
    "image_safety",
    "content_blocked",
];

fn re(pattern: &str) -> regex::Regex {
    regex::RegexBuilder::new(pattern)
        .case_insensitive(true)
        .build()
        .expect("valid pattern")
}

/// The `code` and `type` strings anywhere in a JSON error body.
fn codes(body: &str) -> Vec<String> {
    fn walk(v: &serde_json::Value, out: &mut Vec<String>) {
        match v {
            serde_json::Value::Object(m) => {
                for (k, v) in m {
                    if matches!(k.as_str(), "code" | "type" | "status" | "error_type") {
                        if let Some(s) = v.as_str() {
                            out.push(s.to_lowercase());
                        }
                    }
                    walk(v, out);
                }
            }
            serde_json::Value::Array(a) => a.iter().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(body) {
        walk(&v, &mut out);
    }
    out
}

fn quota_text(text: &str) -> bool {
    let t = text.to_lowercase();
    if re(r"insufficient[-_\s]?(?:quota|balance)|budget exceeded|usage limit|package has expired|plan does not yet include").is_match(&t) {
        return true;
    }
    // Cerebras's per-minute `token_quota_exceeded` is a throttle, not a cap.
    let quota = re(r"quota[-_\s]?exceeded");
    if quota
        .find_iter(&t)
        .any(|m| !t[..m.start()].ends_with("token_"))
    {
        return true;
    }
    let exhausted = re(r"limit exhausted");
    let capped = exhausted.find_iter(&t).any(|m| {
        let before = t[..m.start()].trim_end_matches([' ', '-', '_']);
        !before.ends_with("rate")
    });
    capped
}

/// Classify a failure from its HTTP status (when there is one) and body text.
pub fn classify_failure(status: Option<u16>, body: &str) -> Class {
    let codes = codes(body);
    let has = |set: &[&str]| codes.iter().any(|c| set.contains(&c.as_str()));
    let client = status.is_none_or(|s| (400..500).contains(&s));
    let lower = body.to_lowercase();
    if client
        && (codes.iter().any(|c| {
            matches!(
                c.as_str(),
                "context_length_exceeded" | "model_context_window_exceeded" | "request_too_large"
            )
        }) || (status != Some(429)
            && !codes.iter().any(|c| c == "throttlingexception")
            && crate::compaction::is_overflow(body)))
    {
        return Class::ContextOverflow;
    }
    if status == Some(413)
        || lower.contains("payload too large")
        || lower.contains("request entity too large")
    {
        return Class::PayloadTooLarge;
    }
    if has(CONTENT_POLICY_CODES)
        || (client && re(r"violating our usage policy|blocked by content filtering policy|content[-_\s]?policy|rejected (?:as a result of our|by the) safety system|detected potentially unsafe or sensitive content|rejected in accordance with our terms of use").is_match(body))
    {
        return Class::ContentPolicy;
    }
    if status == Some(402) || has(QUOTA_CODES) || (status == Some(429) && quota_text(body)) {
        return Class::Quota;
    }
    if matches!(status, Some(401 | 403))
        || has(AUTH_CODES)
        || (status == Some(400) && lower.contains("incorrect api key provided"))
    {
        return Class::Authentication;
    }
    if status == Some(429)
        || codes.iter().any(|c| {
            c.contains("rate_limit") || c == "too_many_requests" || c == "throttlingexception"
        })
        || re(r"rate increased too quickly|rate[-_\s]?limit|too[_\s]?many[_\s]?requests")
            .is_match(body)
    {
        return Class::RateLimit;
    }
    let server_text = re(
        r"\b(?:try again|(?:please |you can )?retry (?:the |this |your )?request|try (?:the |this |your )?request again|(?:currently |temporarily )?at capacity|overloaded|temporarily unavailable|service[-_\s]?unavailable|(?:server|internal)[-_\s]?error|server (?:is )?busy|provider returned (?:an )?error|resource[-_\s]?exhausted|upstream (?:connect|connection|request)|request buffer limit while retrying upstream)\b",
    );
    // Insufficient storage: the server can't hold the model (oMLX's
    // memory ceiling). Asking again won't make room.
    if status == Some(507) {
        return Class::InvalidRequest;
    }
    if matches!(status, Some(408 | 409))
        || status.is_some_and(|s| s >= 500)
        || (status.is_none_or(|s| s < 400)
            && ((!has(INVALID_REQUEST_CODES) && server_text.is_match(body))
                || codes.iter().any(|c| {
                    SERVER_CODES.contains(&c.as_str())
                        || c.contains("exhausted")
                        || c.contains("unavailable")
                })))
    {
        return Class::ProviderInternal;
    }
    if has(INVALID_REQUEST_CODES) || status.is_some_and(|s| (400..500).contains(&s)) {
        return Class::InvalidRequest;
    }
    Class::Unknown
}

/// Classify a provider error.
pub fn classify(e: &Error) -> Class {
    match e {
        Error::Status { status, body, .. } => classify_failure(Some(*status), body),
        Error::Transport(_) => Class::Transport,
        // Providers report a stream's error frame as its JSON; anything else
        // here is a frame that could not be parsed.
        Error::Decode(body) if body.trim_start().starts_with('{') => classify_failure(None, body),
        // The provider's safety filter refused the prompt (Gemini's
        // `blockReason`): a refusal of the content, as a status error
        // saying so is (#487).
        Error::Decode(body) if body.starts_with(telchar_ai::PROMPT_BLOCKED) => Class::ContentPolicy,
        Error::Decode(_) => Class::InvalidOutput,
        // Rejected before sending (e.g. media the protocol cannot carry).
        Error::Invalid(_) => Class::InvalidRequest,
        // No headers, or a silent stream (D130): the connection's fault.
        Error::Timeout(_) => Class::Transport,
        // An error a provider reported inside its stream, already judged
        // retryable or not by the protocol; its text refines the class.
        // A response that failed at its end is judged as the same words in
        // the stream would be (#525).
        Error::Provider { message, retryable } | Error::Finished { message, retryable } => {
            match classify_failure(None, message) {
                // The text did not decide it: trust the protocol's judgement,
                // and never retry what it marked non-retryable.
                Class::Unknown if *retryable => Class::ProviderInternal,
                Class::Unknown => Class::InvalidRequest,
                c => c,
            }
        }
    }
}

/// A transport failure that timed out (it already waited a long time).
pub fn is_timeout(e: &Error) -> bool {
    matches!(e, Error::Timeout(_))
        || matches!(e, Error::Transport(m) if { let m = m.to_lowercase(); m.contains("timed out") || m.contains("timeout") })
}

/// A request that got no response headers in time (D130): sent again, it
/// waits the provider's whole header limit
/// ([`telchar_ai::Request::headers_retry`]).
pub fn no_headers(e: &Error) -> bool {
    matches!(e, Error::Timeout(t) if t.stage == telchar_ai::wait::Stage::Headers)
}

/// The note shown once a request to `name` has had nothing back for
/// `quiet` (D130); `limit` is when the wait ends, if it does.
pub fn waiting_note(name: &str, quiet: Duration, limit: Option<Duration>) -> String {
    use telchar_ai::wait::words;
    match limit {
        Some(l) => format!(
            "Waiting for {name} · nothing for {} · stops after {} · check your network",
            words(quiet),
            words(l)
        ),
        None => format!("Waiting for {name} · nothing for {}", words(quiet)),
    }
}

/// A transport failure meaning this machine has no network path to the
/// provider's host (OpenCode's `ENOTFOUND`, `EAI_AGAIN`, `ENETUNREACH`,
/// `EHOSTUNREACH`, `ENETDOWN`). A refused connection is not one: something
/// answered.
pub fn is_unreachable(e: &Error) -> bool {
    let Error::Transport(m) = e else {
        return false;
    };
    let m = m.to_lowercase();
    [
        "dns error",
        "failed to lookup address",
        "name or service not known",
        "nodename nor servname",
        "temporary failure in name resolution",
        "network is unreachable",
        "no route to host",
        "host is unreachable",
        "network is down",
    ]
    .iter()
    .any(|p| m.contains(p))
}

/// A provider failure as the session reports it. An unreachable host names
/// the network as the problem (OpenCode's `toSessionError`), so a DNS
/// outage does not read like a broken model or provider; anything else is
/// the error's own text.
pub fn message(e: &Error) -> String {
    match e {
        Error::Transport(m) if is_unreachable(e) => {
            // reqwest names the URL as "... for url (https://host/...)".
            let host = m
                .split_once("for url (")
                .and_then(|(_, rest)| rest.split(')').next())
                .and_then(|u| reqwest::Url::parse(u).ok())
                .and_then(|u| u.host_str().map(str::to_string));
            format!(
                "Can't reach {}. Check the network connection. ({m})",
                host.as_deref().unwrap_or("the provider")
            )
        }
        // The server's own words, not its JSON.
        Error::Status { status, body, .. } => match server_message(body) {
            Some(m) => format!("HTTP {status}: {m}"),
            None => e.to_string(),
        },
        _ => e.to_string(),
    }
}

/// The message in an OpenAI-style error body (`error.message`, a string
/// `error`, `detail` or `message`), printable; `None` when the body isn't
/// one.
pub fn server_message(body: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(body.trim()).ok()?;
    let m = [
        &v["error"]["message"],
        &v["error"],
        &v["detail"],
        &v["message"],
    ]
    .into_iter()
    .find_map(|m| m.as_str().filter(|s| !s.trim().is_empty()))?;
    let clean: String = m
        .chars()
        .filter(|c| !c.is_control() && !crate::unicode::format_char(*c))
        .take(2000)
        .collect();
    Some(clean.trim().to_string()).filter(|s| !s.is_empty())
}

/// Where a failed request went, for naming the step that fixes it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Target {
    pub provider_id: String,
    /// The provider's name (`LM Studio`), else its id.
    pub provider_name: String,
    pub base_url: String,
    /// A server on this machine or network.
    pub local: bool,
    /// Whether the request carried a key.
    pub has_key: bool,
    /// For Anthropic while Claude Code is signed in: the Claude Code model
    /// to switch to (`claude-agent/opus`).
    pub claude_code: Option<String>,
}

impl Target {
    /// The target of requests to `model`; `config` names the provider and
    /// says whether Claude Code is signed in.
    pub fn of(model: &crate::config::ModelRef, config: Option<&crate::config::Config>) -> Target {
        let pid = model.provider_id.clone();
        let provider_name = provider_name(&pid, config);
        let claude_code = config.filter(|_| pid == "anthropic").and_then(|c| {
            let access = crate::model_spec::Access::current(c);
            crate::model_spec::claude_code_for(c, &model.model_id, &access)
        });
        Target {
            provider_id: pid,
            provider_name,
            base_url: model.provider.base_url.clone(),
            local: model.local,
            has_key: model
                .provider
                .api_key
                .as_deref()
                .is_some_and(|k| !k.trim().is_empty()),
            claude_code,
        }
    }
}

/// The name of provider `pid` for a sentence (`LM Studio`), else its id.
pub fn provider_name(pid: &str, config: Option<&crate::config::Config>) -> String {
    config
        .and_then(|c| c.provider(pid))
        .and_then(|p| p.name)
        // "LM Studio (local)": the sentence says it is a server.
        .map(|n| n.trim_end_matches(" (local)").to_string())
        .unwrap_or_else(|| pid.to_string())
}

/// Why a run can't start: `model`'s provider is one signed in to with a
/// plain API key (a built-in with key variables), and no key was found, in
/// the environment or among the keys saved for this home. Checked before
/// anything is sent, so a headless run (a tailbus bridge's, with its own
/// `HOME`) fails at once and says how to give it one.
pub fn missing_key(model: &crate::config::ModelRef) -> Option<String> {
    let (_, name, _, _, vars) = crate::config::BUILTIN
        .iter()
        .find(|(id, ..)| *id == model.provider_id)?;
    let p = &model.provider;
    let keyless = vars.is_empty()
        || model.local
        || p.hooks.is_some()
        || p.auth != telchar_ai::Auth::Default
        || p.api_key.as_deref().is_some_and(|k| !k.trim().is_empty());
    if keyless {
        return None;
    }
    let pid = &model.provider_id;
    let saved = crate::paths::auth_file();
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let own = crate::bus::user_home();
    let login = login_command(pid, home.as_deref(), own.as_deref());
    Some(format!(
        "No API key for {name}: none in {} or in the keys saved at {}.\n  Save one for this home:  {login}\n  or set {}.",
        vars.join(" or "),
        saved.display(),
        vars[0],
    ))
}

/// The command that saves a key for `pid` where a run with `HOME=home`
/// reads it: plain `auth login` in your own home, else `auth login
/// --home`, which you run as yourself in your own shell.
fn login_command(
    pid: &str,
    home: Option<&std::path::Path>,
    own: Option<&std::path::Path>,
) -> String {
    match (home, own) {
        (Some(h), Some(o)) if h != o => format!(
            "telchar auth login {pid} --home {}",
            shell_word(&h.display().to_string())
        ),
        _ => format!("telchar auth login {pid}"),
    }
}

/// `s` as one word for a POSIX shell: as it is when nothing in it is
/// special, else in single quotes.
pub fn shell_word(s: &str) -> String {
    let plain = !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+:@%=,".contains(c));
    if plain {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

/// The scheme, host and port of the URL a transport error names.
fn error_origin(m: &str) -> Option<String> {
    let url = m.split_once("for url (")?.1.split(')').next()?;
    let u = reqwest::Url::parse(url).ok()?;
    let host = u.host_str()?;
    Some(match u.port() {
        Some(p) => format!("{}://{host}:{p}", u.scheme()),
        None => format!("{}://{host}", u.scheme()),
    })
}

/// The step that fixes `e`, when it is a missing or rejected login or a
/// server that is not there, named for where the request went.
pub fn advice(e: &Error, t: &Target) -> Option<String> {
    let name = if t.provider_name.is_empty() {
        t.provider_id.as_str()
    } else {
        t.provider_name.as_str()
    };
    let pid = t.provider_id.as_str();
    let switch = "switch models with ctrl+x m";
    // A limit on waiting ran out (D130): the setting that changes it.
    if let Error::Timeout(w) = e {
        let (what, setting) = match w.stage {
            telchar_ai::wait::Stage::Headers => ("didn't answer", "headerTimeout"),
            telchar_ai::wait::Stage::Silence => ("went quiet", "chunkTimeout"),
        };
        let local = match (t.local, w.stage) {
            (true, _) => " A local server can take many minutes to read a long prompt.",
            (false, telchar_ai::wait::Stage::Silence) => {
                " A reasoning model (OpenAI's, DeepSeek's or another thinking model) can think for many minutes without sending anything."
            }
            _ => "",
        };
        return Some(format!(
            "{name} {what}.{local} If it needs longer, raise settings.{setting} on the provider (milliseconds; 0 for no limit)."
        ));
    }
    if let Error::Transport(m) = e {
        // A hosted provider refusing is reported in its own words
        // (OpenCode's `toSessionError`); a local server is most likely
        // just not started.
        if !t.local || !m.to_lowercase().contains("connection refused") {
            return None;
        }
        let url = Some(t.base_url.as_str())
            .filter(|u| !u.is_empty())
            .map(str::to_string)
            .or_else(|| error_origin(m))
            .unwrap_or_else(|| "its configured URL".into());
        return Some(format!(
            "The {name} server isn't running at {url}; start it, or {switch}."
        ));
    }
    if let Error::Status { status: 507, .. } = e {
        return Some(format!(
            "{name} can't load this model: it doesn't have the memory for it. Close other apps or choose a smaller model (ctrl+x m)."
        ));
    }
    let (status, body) = match e {
        Error::Status { status, body, .. } => (Some(*status), body.as_str()),
        Error::Provider { message, .. } | Error::Finished { message, .. } => {
            (None, message.as_str())
        }
        Error::Decode(body) => (None, body.as_str()),
        _ => return None,
    };
    if classify(e) != Class::Authentication {
        return None;
    }
    // Claude Code's own login failed: it is fixed there.
    if pid == crate::providers::claude_agent::ID {
        return Some(telchar_ai::claude_agent::login_hint(
            "Claude Code isn't signed in. Run `claude auth login` in a terminal, then /login → Claude Pro/Max; or switch models with ctrl+x m.",
            telchar_ai::claude_agent::saved_token().is_some(),
            telchar_ai::claude_agent::keychain_locked,
        ));
    }
    let lower = body.to_lowercase();
    let missing = !t.has_key
        || [
            "is required",
            "missing",
            "no api key",
            "not provided",
            "no auth",
        ]
        .iter()
        .any(|w| lower.contains(w));
    let login = format!("`telchar auth login {pid}`");
    Some(match (&t.claude_code, missing) {
        (Some(m), true) if pid == "anthropic" => format!(
            "No Anthropic API key. You're signed into Claude Code — switch to {m}, or run {login}."
        ),
        (Some(m), false) if pid == "anthropic" => format!(
            "Anthropic rejected the API key. You're signed into Claude Code — switch to {m}, or run {login} with a valid key."
        ),
        (_, true) => format!("No API key for {name}. Run {login}, or {switch}."),
        _ if status == Some(403) => format!(
            "{name} refused the request (HTTP 403): the key may not have access to this model. Run {login} with another key, or {switch}."
        ),
        _ => format!(
            "{name} rejected the API key{}. Run {login} to sign in again, or {switch}.",
            status.map(|s| format!(" (HTTP {s})")).unwrap_or_default()
        ),
    })
}

/// A provider failure as the session reports it: the step that fixes it
/// first, when there is one ([`advice`]), then [`message`].
pub fn explain(e: &Error, t: &Target) -> String {
    let raw = message(e);
    match advice(e, t) {
        Some(a) => format!("{a}\n{raw}"),
        None => raw,
    }
}

/// The error for a response that broke after part of it was kept (#525),
/// in Claude Code's words: what broke it, then that the response above
/// may be incomplete. A stall names the setting that changes the wait.
pub fn cut_off(e: &Error, t: &Target) -> String {
    use telchar_ai::wait::INCOMPLETE;
    let what = match e {
        Error::Timeout(w) => {
            let line = format!(
                "The response stopped arriving (nothing new for {}). {INCOMPLETE}",
                telchar_ai::wait::words(w.waited)
            );
            return match advice(e, t) {
                Some(a) => format!("{a}\n{line}"),
                None => line,
            };
        }
        Error::Decode(m) => format!("The response stream was malformed ({m})"),
        Error::Provider { message, .. } => format!("Server error mid-response ({message})"),
        Error::Transport(m) => format!("Connection lost mid-response ({m})"),
        e => format!("Connection lost mid-response ({e})"),
    };
    format!("{what}. {INCOMPLETE}")
}

/// Retries within one model step.
pub const MAX_RETRIES: u32 = 10;
/// Timed-out attempts already waited minutes, so they get fewer retries.
pub const MAX_TIMEOUT_RETRIES: u32 = 3;
/// How long an unreachable host keeps being retried.
pub const UNREACHABLE_WINDOW: Duration = Duration::from_secs(3600);
const UNREACHABLE_GAP_MAX: Duration = Duration::from_secs(30);

/// OpenCode's step retry schedule: exponential from 2s, capped at 10s per
/// gap, for 10 retries (about 84s of waiting in all); timeouts stop after 3;
/// an unreachable host retries on its own budget, gaps up to 30s, for an hour.
#[derive(Debug, Default)]
pub struct Policy {
    /// Retry only failures the provider never ran, at most this many times.
    one_shot: Option<u32>,
    /// Never retry.
    never: bool,
    /// Leave throttles (rate limits) to the caller, who honours the
    /// provider's wait ([`Policy::leaving_throttles`]).
    leave_throttles: bool,
    general: u32,
    timeouts: u32,
    /// Attempts that got no response headers, and streams that stalled,
    /// each sent again at most once (D130, as Claude Code).
    no_headers: u32,
    stalls: u32,
    unreachable: u32,
    unreachable_since: Option<Instant>,
}

fn jitter(d: Duration) -> Duration {
    d.mul_f64(rand::thread_rng().gen_range(0.8..=1.2))
}

fn exponential(n: u32, cap: Duration) -> Duration {
    let base = Duration::from_secs(2).saturating_mul(1u32 << n.min(16));
    base.min(cap)
}

/// Whether the provider clearly never ran the request: a throttle, an
/// overloaded server, or a connection that was never made.
fn not_run(e: &Error) -> bool {
    match e {
        Error::Status { status, .. } if matches!(*status, 503 | 529) => true,
        // Only failures before a connection exists: a dropped interface or
        // route can also fail a response already being read.
        Error::Transport(m) => {
            let m = m.to_lowercase();
            [
                "connection refused",
                "dns error",
                "failed to lookup address",
                "name or service not known",
                "nodename nor servname",
                "temporary failure in name resolution",
            ]
            .iter()
            .any(|p| m.contains(p))
        }
        _ => classify(e) == Class::RateLimit,
    }
}

impl Policy {
    /// For one-shot calls (titles), which can be billed per attempt: retry
    /// only failures the provider never ran, three times (OpenCode's
    /// `retryOneShot`).
    pub fn one_shot() -> Policy {
        Policy {
            one_shot: Some(3),
            ..Policy::default()
        }
    }

    /// This policy, with throttles (rate limits) never retried: the
    /// caller decides, with the wait the provider asked for (auto mode's
    /// check, #482).
    pub fn leaving_throttles(self) -> Policy {
        Policy {
            leave_throttles: true,
            ..self
        }
    }

    /// This policy for a request on `protocol`. Claude Code already retries
    /// API failures (Claude Agent), so retrying its turn would only repeat
    /// permanent ones, such as a billing error (OpenCode's retry hook).
    pub fn for_protocol(self, protocol: telchar_ai::Protocol) -> Policy {
        Policy {
            never: self.never || protocol == telchar_ai::Protocol::ClaudeAgent,
            ..self
        }
    }

    /// The wait before the next attempt, or `None` to give up. `now` is
    /// passed in so tests can step a clock.
    pub fn next(&mut self, e: &Error, now: Instant) -> Option<Duration> {
        if self.never {
            return None;
        }
        if self.leave_throttles && classify(e) == Class::RateLimit {
            return None;
        }
        if let Some(left) = &mut self.one_shot {
            if *left == 0 || !not_run(e) {
                return None;
            }
            *left -= 1;
        }
        // A wait that ran out (D130): sent again only while nothing of the
        // answer had arrived, never to a local server, and once per kind.
        if let Error::Timeout(t) = e {
            if !t.retryable() {
                return None;
            }
            let seen = match t.stage {
                telchar_ai::wait::Stage::Headers => &mut self.no_headers,
                telchar_ai::wait::Stage::Silence => &mut self.stalls,
            };
            if *seen >= 1 {
                return None;
            }
            *seen += 1;
        }
        if !classify(e).retryable() {
            return None;
        }
        if is_unreachable(e) {
            let since = *self.unreachable_since.get_or_insert(now);
            if now.duration_since(since) >= UNREACHABLE_WINDOW {
                return None;
            }
            let n = self.unreachable;
            self.unreachable += 1;
            return Some(jitter(exponential(n, UNREACHABLE_GAP_MAX)).min(UNREACHABLE_GAP_MAX));
        }
        if self.general >= MAX_RETRIES {
            return None;
        }
        if is_timeout(e) {
            self.timeouts += 1;
            if self.timeouts > MAX_TIMEOUT_RETRIES {
                return None;
            }
        }
        let n = self.general;
        self.general += 1;
        Some(jitter(exponential(n, Duration::from_secs(10))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(s: u16, body: &str) -> Error {
        Error::Status {
            status: s,
            body: body.into(),
            retry_after: None,
        }
    }

    const NO_ROOM: &str = r#"{"error":{"message":"Model 'test-model' (42.30GB) does not fit under the dynamic memory ceiling (12.51GB). Close other apps and retry.","type":"server_error","param":null,"code":null}}"#;

    /// Regression (maintainer's first oMLX run): a 507 was retried, each
    /// line showing the raw JSON. It isn't retried, and the server's words
    /// are shown.
    #[test]
    fn a_507_is_not_retried_and_says_the_servers_message() {
        let e = status(507, NO_ROOM);
        assert!(!classify(&e).retryable());
        assert!(!e.retryable());
        assert_eq!(Policy::default().next(&e, Instant::now()), None);
        let m = message(&e);
        assert_eq!(
            m,
            "HTTP 507: Model 'test-model' (42.30GB) does not fit under the dynamic memory ceiling (12.51GB). Close other apps and retry."
        );
        let t = Target {
            provider_id: "omlx".into(),
            provider_name: "oMLX (local)".into(),
            base_url: "http://127.0.0.1:8000/v1".into(),
            local: true,
            ..Default::default()
        };
        let x = explain(&e, &t);
        assert!(x.starts_with("oMLX (local) can't load this model"), "{x}");
        assert!(x.ends_with(&m), "{x}");
        assert!(!x.contains("{\""), "{x}");
    }

    #[test]
    fn error_bodies_show_their_message_not_their_json() {
        for (body, want) in [
            (
                r#"{"error":{"message":"bad things"}}"#,
                "HTTP 500: bad things",
            ),
            (r#"{"error":"Unauthorized"}"#, "HTTP 500: Unauthorized"),
            (r#"{"detail":"Not Found"}"#, "HTTP 500: Not Found"),
            (r#"{"message":"m"}"#, "HTTP 500: m"),
            ("plain text", "HTTP 500: plain text"),
            (
                r#"{"error":{"code":5}}"#,
                r#"HTTP 500: {"error":{"code":5}}"#,
            ),
            ("", "HTTP 500: "),
        ] {
            assert_eq!(message(&status(500, body)), want, "{body}");
        }
        // Control characters never reach the screen from a server message.
        let m = message(&status(500, "{\"error\":{\"message\":\"a\\u001b[2Jb\"}}"));
        assert_eq!(m, "HTTP 500: a[2Jb");
        // Other 5xx are still retried.
        for s in [500, 502, 503, 504] {
            assert!(classify(&status(s, NO_ROOM)).retryable(), "{s}");
        }
    }

    fn decisions(e: &Error, n: usize) -> Vec<bool> {
        let mut p = Policy::default();
        let now = Instant::now();
        (0..n).map(|_| p.next(e, now).is_some()).collect()
    }

    // session-runner-retry.test.ts

    #[test]
    fn oc_session_runner_retry_names_the_network_when_the_providers_host_cant_be_reached() {
        let dns = Error::Transport("error sending request for url (https://opencode.ai/zen/v1/responses): client error (Connect): dns error: failed to lookup address information: nodename nor servname provided, or not known".into());
        assert_eq!(
            message(&dns),
            format!(
                "Can't reach opencode.ai. Check the network connection. ({})",
                match &dns {
                    Error::Transport(m) => m,
                    _ => unreachable!(),
                }
            )
        );
        // Without a URL it names the provider.
        let bare = Error::Transport("dns error: failed to lookup address information".into());
        assert!(
            message(&bare).starts_with("Can't reach the provider. Check the network connection. (")
        );
        // A refused connection reached something: its own text.
        let refused = Error::Transport("error sending request for url (http://127.0.0.1:9/v1): client error (Connect): tcp connect error: Connection refused (os error 61)".into());
        assert_eq!(message(&refused), refused.to_string());
    }

    #[test]
    fn oc_session_retry_stops_retrying_transport_timeouts_after_three_attempts() {
        let timeout = Error::Transport("error sending request: operation timed out".into());
        assert_eq!(decisions(&timeout, 4), [true, true, true, false]);
    }

    #[test]
    fn oc_session_retry_keeps_the_general_allowance_for_other_transient_failures() {
        let internal = status(500, "internal");
        let mut want = vec![true; 10];
        want.push(false);
        assert_eq!(decisions(&internal, 11), want);
    }

    #[test]
    fn oc_session_retry_keeps_retrying_an_unreachable_host_for_an_hour_with_gaps_of_at_most_30_seconds(
    ) {
        let dns = Error::Transport(
            "error sending request for url (https://opencode.ai/zen/v1/responses): client error (Connect): dns error: failed to lookup address information: nodename nor servname provided, or not known".into(),
        );
        let mut p = Policy::default();
        let start = Instant::now();
        let mut now = start;
        let mut delays = vec![];
        while let Some(d) = p.next(&dns, now) {
            delays.push(d);
            now += d;
        }
        let waited = now - start;
        assert!(delays.len() > 100, "{}", delays.len());
        assert!(delays.iter().all(|d| *d <= UNREACHABLE_GAP_MAX));
        assert!(waited >= UNREACHABLE_WINDOW);
        assert!(waited <= UNREACHABLE_WINDOW + UNREACHABLE_GAP_MAX);
    }

    #[test]
    fn oc_session_retry_keeps_a_refused_connection_on_the_general_allowance() {
        let refused = Error::Transport(
            "error sending request: client error (Connect): tcp connect error: Connection refused (os error 61)".into(),
        );
        assert!(!is_unreachable(&refused));
        let mut want = vec![true; 10];
        want.push(false);
        assert_eq!(decisions(&refused, 11), want);
    }

    #[test]
    fn oc_session_retry_doesnt_spend_the_general_allowance_on_an_unreachable_host() {
        let dns = Error::Transport("dns error: failed to lookup address information".into());
        let internal = status(503, "overloaded");
        let mut p = Policy::default();
        let now = Instant::now();
        for _ in 0..20 {
            assert!(p.next(&dns, now).is_some());
        }
        let got: Vec<bool> = (0..11).map(|_| p.next(&internal, now).is_some()).collect();
        let mut want = vec![true; 10];
        want.push(false);
        assert_eq!(got, want);
    }

    #[test]
    fn oc_model_retry_one_shot_doesnt_replay_a_call_cut_off_by_the_network_going_down() {
        let cut = Error::Transport("error decoding response body: Network is down".into());
        // A dropped interface can also fail a response already being read.
        let mut p = Policy::one_shot();
        assert!(p.next(&cut, Instant::now()).is_none());
        let mut p = Policy::one_shot();
        let limited = status(429, "slow down");
        let got: Vec<bool> = (0..4)
            .map(|_| p.next(&limited, Instant::now()).is_some())
            .collect();
        assert_eq!(got, [true, true, true, false]);
        assert!(Policy::one_shot()
            .next(&status(500, "x"), Instant::now())
            .is_none());
    }

    #[test]
    fn general_gaps_grow_from_two_seconds_to_a_ten_second_cap() {
        let mut p = Policy::default();
        let now = Instant::now();
        let e = status(500, "x");
        let gaps: Vec<Duration> = (0..10).map(|_| p.next(&e, now).unwrap()).collect();
        for (gap, nominal) in gaps.iter().zip([2u64, 4, 8, 10, 10, 10, 10, 10, 10, 10]) {
            let n = Duration::from_secs(nominal);
            assert!(
                *gap >= n.mul_f64(0.8) && *gap <= n.mul_f64(1.2),
                "{gap:?} vs {n:?}"
            );
        }
    }

    // session-error.test.ts

    #[test]
    fn oc_session_error_retries_rate_limits_provider_internal_transport_and_unrecognized_failures()
    {
        let eligible = [
            status(
                429,
                r#"{"error":{"message":"rate","type":"rate_limit_error"}}"#,
            ),
            status(500, "internal"),
            Error::Transport("connection reset by peer".into()),
            Error::Decode(r#"{"type":"mystery","message":"unknown"}"#.into()),
        ];
        let ineligible = [
            status(401, r#"{"error":{"message":"auth"}}"#),
            status(
                429,
                r#"{"error":{"message":"You exceeded your current quota","code":"insufficient_quota"}}"#,
            ),
            status(
                400,
                r#"{"error":{"message":"blocked","code":"content_policy_violation"}}"#,
            ),
            Error::Decode("expected value at line 1 column 1: not json".into()),
            status(
                400,
                r#"{"error":{"message":"bad request","type":"invalid_request_error"}}"#,
            ),
            status(404, "unsupported"),
        ];
        assert!(
            eligible.iter().all(|e| classify(e).retryable()),
            "{eligible:?}"
        );
        for e in &ineligible {
            assert!(!classify(e).retryable(), "{e:?} -> {:?}", classify(e));
        }
    }

    #[test]
    fn oc_session_error_separates_quota_caps_from_rate_limits() {
        assert_eq!(classify(&status(402, "pay")), Class::Quota);
        assert_eq!(
            classify(&status(429, "Your package has expired")),
            Class::Quota
        );
        assert_eq!(
            classify(&status(
                429,
                r#"{"error":{"code":"token_quota_exceeded","message":"Tokens per minute limit exceeded"}}"#
            )),
            Class::RateLimit
        );
        assert_eq!(
            classify(&status(429, "Too many requests")),
            Class::RateLimit
        );
    }

    #[test]
    fn mid_stream_error_frames_are_classified_by_their_codes() {
        // Anthropic reports overload inside a 200 stream.
        let overloaded =
            Error::Decode(r#"{"type":"overloaded_error","message":"Overloaded"}"#.into());
        assert_eq!(classify(&overloaded), Class::ProviderInternal);
        let overflow = Error::Decode(
            r#"{"message":"This model's maximum context length is 8192 tokens"}"#.into(),
        );
        assert_eq!(classify(&overflow), Class::ContextOverflow);
        let gateway = status(400, r#"{"error":{"type":"server_error","message":"x"}}"#);
        assert_eq!(
            classify(&gateway),
            Class::InvalidRequest,
            "a 4xx stays a rejection"
        );
    }

    #[test]
    fn non_retryable_failures_are_not_retried_at_all() {
        assert_eq!(decisions(&status(400, "bad"), 1), [false]);
        assert_eq!(decisions(&status(401, "no"), 1), [false]);
    }

    #[cfg(test)]
    mod provider_error_tests {
        use super::*;

        #[test]
        fn stream_errors_from_providers_are_classified() {
            let p = |m: &str, r: bool| {
                classify(&Error::Provider {
                    message: m.into(),
                    retryable: r,
                })
            };
            assert_eq!(
                p("overloaded_error: Overloaded", true),
                Class::ProviderInternal
            );
            assert_eq!(
                p("something odd happened", true),
                Class::ProviderInternal,
                "the protocol's retryable judgement is kept"
            );
            assert_eq!(
                p("something odd happened", false),
                Class::InvalidRequest,
                "a non-retryable error is not retried"
            );
            assert!(!p("something odd happened", false).retryable());
            assert_ne!(
                p("insufficient_quota: You exceeded your current quota", false),
                Class::ProviderInternal,
                "quota is not a transient failure"
            );
        }
    }
}

/// [`advice`]: provider failures named by the step that fixes them.
#[cfg(test)]
mod advice_tests {
    use super::*;

    fn anthropic(claude_code: Option<&str>, has_key: bool) -> Target {
        Target {
            provider_id: "anthropic".into(),
            provider_name: "Anthropic".into(),
            base_url: "https://api.anthropic.com/v1".into(),
            local: false,
            has_key,
            claude_code: claude_code.map(str::to_string),
        }
    }

    fn lmstudio() -> Target {
        Target {
            provider_id: "lmstudio".into(),
            provider_name: "LM Studio".into(),
            base_url: "http://127.0.0.1:1234/v1".into(),
            local: true,
            has_key: false,
            claude_code: None,
        }
    }

    const NO_KEY: &str = r#"{"type":"error","error":{"type":"authentication_error","message":"x-api-key header is required"}}"#;
    const BAD_KEY: &str =
        r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#;
    const REFUSED: &str = "error sending request for url (http://127.0.0.1:1234/v1/chat/completions): client error (Connect): tcp connect error: Connection refused (os error 61)";

    fn status(s: u16, body: &str) -> Error {
        Error::Status {
            status: s,
            body: body.into(),
            retry_after: None,
        }
    }

    // Regression: "HTTP 401: x-api-key header is required" was all a
    // Claude Code user without an Anthropic key was told.
    #[test]
    fn a_missing_anthropic_key_with_claude_code_signed_in_names_both_fixes() {
        let e = status(401, NO_KEY);
        let t = anthropic(Some("claude-agent/opus"), false);
        assert_eq!(
            advice(&e, &t).as_deref(),
            Some("No Anthropic API key. You're signed into Claude Code — switch to claude-agent/opus, or run `telchar auth login anthropic`.")
        );
        // The summary leads; the server's own words follow, not its JSON.
        let full = explain(&e, &t);
        let mut lines = full.lines();
        assert!(lines.next().unwrap().starts_with("No Anthropic API key."));
        assert_eq!(
            lines.next().unwrap(),
            "HTTP 401: x-api-key header is required"
        );
    }

    #[test]
    fn a_rejected_anthropic_key_with_claude_code_signed_in_says_it_was_rejected() {
        let a = advice(
            &status(401, BAD_KEY),
            &anthropic(Some("claude-agent/opus"), true),
        )
        .unwrap();
        assert!(a.starts_with("Anthropic rejected the API key."), "{a}");
        assert!(a.contains("claude-agent/opus"), "{a}");
    }

    #[test]
    fn a_missing_key_in_another_home_names_auth_login_with_that_home() {
        use std::path::Path;
        let own = Path::new("/Users/me");
        assert_eq!(
            login_command("fireworks", Some(own), Some(own)),
            "telchar auth login fireworks"
        );
        assert_eq!(
            login_command("fireworks", None, Some(own)),
            "telchar auth login fireworks"
        );
        // A bridge's home: `--home`, not a `HOME=` prefix (which would also
        // move the config and the rest of what `auth login` reads).
        assert_eq!(
            login_command("fireworks", Some(Path::new("/b/home")), Some(own)),
            "telchar auth login fireworks --home /b/home"
        );
        assert_eq!(
            login_command("groq", Some(Path::new("/b/my home's")), Some(own)),
            r"telchar auth login groq --home '/b/my home'\''s'"
        );
    }

    #[test]
    fn shell_words_quote_only_what_needs_it() {
        assert_eq!(shell_word("/a/b-c_d.e"), "/a/b-c_d.e");
        assert_eq!(shell_word(""), "''");
        assert_eq!(shell_word("a b"), "'a b'");
        assert_eq!(shell_word("$(rm -rf ~)"), "'$(rm -rf ~)'");
        assert_eq!(shell_word("it's"), r"'it'\''s'");
        assert_eq!(shell_word("鍵"), "'鍵'");
    }

    #[test]
    fn without_claude_code_a_missing_key_names_the_login_command() {
        let a = advice(&status(401, NO_KEY), &anthropic(None, false)).unwrap();
        assert_eq!(
            a,
            "No API key for Anthropic. Run `telchar auth login anthropic`, or switch models with ctrl+x m."
        );
        // A key that was sent and refused.
        let a = advice(&status(401, BAD_KEY), &anthropic(None, true)).unwrap();
        assert_eq!(
            a,
            "Anthropic rejected the API key (HTTP 401). Run `telchar auth login anthropic` to sign in again, or switch models with ctrl+x m."
        );
        // A 403 is about access, not the key's existence.
        let a = advice(
            &status(403, r#"{"error":{"type":"permission_error"}}"#),
            &anthropic(None, true),
        )
        .unwrap();
        assert!(a.contains("HTTP 403") && a.contains("access"), "{a}");
    }

    #[test]
    fn other_providers_auth_failures_name_their_own_login() {
        // Never the real keychain's lock state (#125): unlocked.
        telchar_ai::claude_agent::set_keychain_check(|| false);
        let t = Target {
            provider_id: "openai".into(),
            provider_name: "OpenAI".into(),
            has_key: true,
            ..Target::default()
        };
        let a = advice(&status(401, r#"{"error":{"code":"invalid_api_key"}}"#), &t).unwrap();
        assert!(a.contains("`telchar auth login openai`"), "{a}");
        // An auth error inside a stream (no status).
        let e = Error::Provider {
            message: r#"{"error":{"type":"authentication_error"}}"#.into(),
            retryable: false,
        };
        assert!(advice(&e, &t).unwrap().contains("rejected the API key"));
        // Claude Code's own login.
        let t = Target {
            provider_id: "claude-agent".into(),
            ..Target::default()
        };
        let a = advice(&status(401, "{}"), &t).unwrap();
        assert!(a.contains("claude auth login"), "{a}");
        // No name: the id.
        let t = Target {
            provider_id: "p".into(),
            ..Target::default()
        };
        assert!(advice(&status(401, "{}"), &t)
            .unwrap()
            .contains("No API key for p."));
    }

    // Regression: a fresh install's local default whose server was not
    // running reported only "Connection refused (os error 61)".
    #[test]
    fn a_refused_local_server_is_named_with_its_url() {
        let e = Error::Transport(REFUSED.into());
        assert_eq!(
            advice(&e, &lmstudio()).as_deref(),
            Some("The LM Studio server isn't running at http://127.0.0.1:1234/v1; start it, or switch models with ctrl+x m.")
        );
        let full = explain(&e, &lmstudio());
        assert!(full.ends_with(&message(&e)), "{full}");
        // No configured URL: the one the error names.
        let t = Target {
            base_url: String::new(),
            ..lmstudio()
        };
        assert!(advice(&e, &t)
            .unwrap()
            .contains("at http://127.0.0.1:1234;"));
        // Neither: still a sentence.
        let bare = Error::Transport("tcp connect error: Connection refused".into());
        assert!(advice(&bare, &t).unwrap().contains("its configured URL"));
    }

    #[test]
    fn failures_with_no_step_to_name_keep_their_own_words() {
        let hosted = Target {
            provider_id: "fake".into(),
            local: false,
            ..lmstudio()
        };
        // A hosted provider refusing (OpenCode reports it as is).
        let e = Error::Transport(REFUSED.into());
        assert_eq!(advice(&e, &hosted), None);
        assert_eq!(explain(&e, &hosted), message(&e));
        for e in [
            status(500, "internal"),
            status(429, "rate limited"),
            status(400, r#"{"error":{"type":"invalid_request_error"}}"#),
            Error::Transport("dns error: failed to lookup address information".into()),
            Error::Transport("operation timed out".into()),
            Error::Decode("garbage".into()),
            Error::Invalid("no images".into()),
        ] {
            assert_eq!(advice(&e, &lmstudio()), None, "{e}");
            assert_eq!(
                advice(&e, &anthropic(Some("claude-agent/opus"), false)),
                None,
                "{e}"
            );
            assert_eq!(explain(&e, &lmstudio()), message(&e));
        }
    }

    // Retrying is unchanged: advice only words the final error.
    #[test]
    fn advice_does_not_change_what_is_retried() {
        let auth = status(401, NO_KEY);
        let mut p = Policy::default();
        assert_eq!(p.next(&auth, Instant::now()), None);
        let refused = Error::Transport(REFUSED.into());
        assert!(Policy::default().next(&refused, Instant::now()).is_some());
    }
}

/// A wait that ran out (D130): sent again at most once per kind, only
/// while nothing of the answer had arrived, never to a local server, and
/// within the usual budget.
#[cfg(test)]
mod timeout_tests {
    use super::*;
    use telchar_ai::wait::{Stage, Timeout};

    fn timeout(stage: Stage, answered: bool, retry: bool) -> Error {
        Error::Timeout(Timeout {
            stage,
            waited: Duration::from_secs(300),
            answered,
            retry,
        })
    }

    #[test]
    fn no_headers_and_a_stall_are_each_sent_again_once() {
        let now = Instant::now();
        let headers = timeout(Stage::Headers, false, true);
        let stall = timeout(Stage::Silence, false, true);
        let mut p = Policy::default();
        assert!(p.next(&headers, now).is_some());
        assert_eq!(p.next(&headers, now), None, "a second time ends the step");
        // A stall is counted apart: a re-send that got its headers and
        // then stalled is sent once more.
        let mut p = Policy::default();
        assert!(p.next(&headers, now).is_some());
        assert!(p.next(&stall, now).is_some());
        assert_eq!(p.next(&stall, now), None);
        assert_eq!(classify(&stall), Class::Transport);
        assert!(is_timeout(&stall));
        assert!(no_headers(&headers));
        assert!(!no_headers(&stall));
    }

    #[test]
    fn an_answer_under_way_or_a_local_server_is_never_sent_again() {
        let now = Instant::now();
        for e in [
            timeout(Stage::Silence, true, true),
            timeout(Stage::Headers, false, false),
            timeout(Stage::Silence, false, false),
        ] {
            assert_eq!(Policy::default().next(&e, now), None, "{e:?}");
        }
    }

    #[test]
    fn one_shot_calls_and_claude_code_never_send_a_timed_out_request_again() {
        let now = Instant::now();
        let e = timeout(Stage::Headers, false, true);
        // A title or a check may have been run by the provider already.
        assert_eq!(Policy::one_shot().next(&e, now), None);
        assert_eq!(
            Policy::default()
                .for_protocol(telchar_ai::Protocol::ClaudeAgent)
                .next(&e, now),
            None
        );
    }

    #[test]
    fn the_timeout_budget_still_applies() {
        // Three earlier timeouts used the budget: no fourth, even the
        // first of its kind.
        let now = Instant::now();
        let mut p = Policy::default();
        let slow = Error::Transport("operation timed out".into());
        for _ in 0..MAX_TIMEOUT_RETRIES {
            assert!(p.next(&slow, now).is_some());
        }
        assert_eq!(p.next(&timeout(Stage::Silence, false, true), now), None);
    }

    #[test]
    fn the_error_names_the_setting_that_changes_the_wait() {
        let hosted = Target {
            provider_id: "openai".into(),
            provider_name: "OpenAI".into(),
            ..Default::default()
        };
        let x = explain(&timeout(Stage::Headers, false, true), &hosted);
        assert_eq!(
            x,
            "OpenAI didn't answer. If it needs longer, raise settings.headerTimeout on the provider (milliseconds; 0 for no limit).\nNo response from the provider (waited 5m)."
        );
        let x = explain(&timeout(Stage::Silence, true, true), &hosted);
        assert!(x.starts_with("OpenAI went quiet."), "{x}");
        assert!(x.contains("settings.chunkTimeout"), "{x}");
        assert!(x.ends_with("The response above may be incomplete."), "{x}");
        let local = Target {
            provider_id: "omlx".into(),
            provider_name: "oMLX".into(),
            local: true,
            ..Default::default()
        };
        let x = explain(&timeout(Stage::Silence, false, false), &local);
        assert!(
            x.contains("A local server can take many minutes to read a long prompt."),
            "{x}"
        );
    }

    #[test]
    fn a_cut_off_response_says_what_broke_it_and_that_it_may_be_incomplete() {
        let t = Target {
            provider_id: "openai".into(),
            provider_name: "OpenAI".into(),
            ..Default::default()
        };
        let cases = [
            (
                Error::Transport("connection reset".into()),
                "Connection lost mid-response (connection reset). The response above may be incomplete.",
            ),
            (
                Error::Provider {
                    message: "Overloaded".into(),
                    retryable: true,
                },
                "Server error mid-response (Overloaded). The response above may be incomplete.",
            ),
            (
                Error::Decode("bad event".into()),
                "The response stream was malformed (bad event). The response above may be incomplete.",
            ),
        ];
        for (e, want) in cases {
            assert_eq!(cut_off(&e, &t), want);
        }
        // A stall names the setting, whatever the answered flag says.
        let x = cut_off(&timeout(Stage::Silence, false, true), &t);
        assert!(x.starts_with("OpenAI went quiet."), "{x}");
        assert!(x.contains("settings.chunkTimeout"), "{x}");
        assert!(
            x.ends_with("The response stopped arriving (nothing new for 5m). The response above may be incomplete."),
            "{x}"
        );
    }

    #[test]
    fn the_note_says_how_long_and_until_when() {
        assert_eq!(
            waiting_note(
                "OpenAI",
                Duration::from_secs(20),
                Some(Duration::from_secs(300))
            ),
            "Waiting for OpenAI · nothing for 20s · stops after 5m · check your network"
        );
        assert_eq!(
            waiting_note("oMLX", Duration::from_secs(45), None),
            "Waiting for oMLX · nothing for 45s"
        );
    }

    /// #487: a provider's refusal of the content is told apart on every
    /// protocol: a status error saying so (Azure's and OpenAI's codes), a
    /// stream error frame saying so, and Gemini's blocked prompt; a
    /// malformed frame or a rejected request for another reason isn't.
    #[test]
    fn a_content_refusal_is_told_apart_on_every_protocol() {
        let status = |s: u16, body: &str| Error::Status {
            status: s,
            body: body.into(),
            retry_after: None,
        };
        let refusals = [
            status(
                400,
                r#"{"error":{"message":"filtered","code":"content_filter","status":400}}"#,
            ),
            status(
                400,
                r#"{"error":{"message":"Your request was rejected as a result of our safety system.","code":"content_policy_violation"}}"#,
            ),
            Error::Decode(r#"{"error":{"code":"content_filter","message":"filtered"}}"#.into()),
            Error::Decode(format!("{}SAFETY", telchar_ai::PROMPT_BLOCKED)),
            Error::Decode(format!("{}PROHIBITED_CONTENT", telchar_ai::PROMPT_BLOCKED)),
        ];
        for e in &refusals {
            assert_eq!(classify(e), Class::ContentPolicy, "{e:?}");
            assert!(!classify(e).retryable(), "{e:?}");
        }
        let others = [
            Error::Decode("expected value at line 1 column 1: not json".into()),
            Error::Decode("bad frame: prompt blocked: SAFETY".into()),
            status(
                400,
                r#"{"error":{"message":"bad request","type":"invalid_request_error"}}"#,
            ),
            status(401, r#"{"error":{"message":"auth"}}"#),
            status(500, "internal"),
        ];
        for e in &others {
            assert_ne!(classify(e), Class::ContentPolicy, "{e:?}");
        }
    }
}
