//! `websearch`: search the web with no setup (D86). Which search the model
//! gets is the [`Mode`]: by default the provider's own search where the
//! model's API runs one (sent as a hosted tool, see [`plan`]), else this
//! tool, which tries keyless backends in turn ([`backends`]): your SearXNG
//! (`websearch.url`), Exa, Parallel, DuckDuckGo (its HTML page, then its
//! Lite page) and Wikipedia. Queries go from this machine straight to the
//! search service, as `webfetch`'s requests do; no Telchar server is in
//! between. The model-facing description and result format follow OpenCode.

use super::{opt_u64, str_arg, Ctx, Outcome, Output};
use crate::permission::Request;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[path = "websearch_backends.rs"]
pub mod backends;

pub const NO_RESULTS: &str = "No search results found. Please try a different query.";
pub const DEFAULT_RESULTS: usize = 8;
/// Web searches a turn may run when `websearch.maxPerTurn` is unset (D89).
pub const DEFAULT_MAX_PER_TURN: u32 = 5;

/// Which search the model uses (`websearch.mode`, or `/web-search`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// The provider's own search where the model's API runs one; else
    /// [`Mode::Auto`].
    #[default]
    Provider,
    /// Telchar's own backends, each tried until one gives results.
    Auto,
    Exa,
    Parallel,
    Duckduckgo,
    Wikipedia,
    /// Only the SearXNG instance at `websearch.url`.
    Searxng,
    /// No web search at all.
    Off,
}

impl Mode {
    /// Every choice, in the order the picker lists them.
    pub const ALL: [Mode; 8] = [
        Mode::Provider,
        Mode::Auto,
        Mode::Exa,
        Mode::Parallel,
        Mode::Duckduckgo,
        Mode::Wikipedia,
        Mode::Searxng,
        Mode::Off,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Mode::Provider => "provider",
            Mode::Auto => "auto",
            Mode::Exa => "exa",
            Mode::Parallel => "parallel",
            Mode::Duckduckgo => "duckduckgo",
            Mode::Wikipedia => "wikipedia",
            Mode::Searxng => "searxng",
            Mode::Off => "off",
        }
    }

    /// One line for the picker and `/web-search` listings.
    pub fn describe(self) -> &'static str {
        match self {
            Mode::Provider => {
                "the model provider's own search (Anthropic, OpenAI, Gemini APIs); else auto"
            }
            Mode::Auto => {
                "Telchar's search: SearXNG if set, Exa, Parallel, DuckDuckGo, Wikipedia, in turn"
            }
            Mode::Exa => "Exa's hosted search, no account needed",
            Mode::Parallel => "Parallel's hosted search, no account needed",
            Mode::Duckduckgo => "DuckDuckGo's results page (then its Lite page)",
            Mode::Wikipedia => "Wikipedia articles only",
            Mode::Searxng => "your SearXNG instance (websearch.url)",
            Mode::Off => "no web search",
        }
    }

    pub fn parse(s: &str) -> Option<Mode> {
        let s = s.trim().to_ascii_lowercase();
        Mode::ALL.into_iter().find(|m| m.key() == s)
    }
}

/// `websearch` in telchar.json: `false` (no web search), or an object.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WebSearchConfig {
    /// Base URL of a SearXNG instance with the JSON format enabled.
    pub url: Option<String>,
    /// Comma-separated SearXNG engines to use (instance defaults otherwise).
    pub engines: Option<String>,
    /// Maximum results returned to the model.
    pub results: Option<usize>,
    /// `false` turns web search off, as `"mode": "off"` does (a `mode`
    /// set as well wins).
    pub enabled: Option<bool>,
    /// Which search the model uses; [`Mode::Provider`] when unset.
    pub mode: Option<Mode>,
    /// Searches a turn may run (`maxPerTurn`, D89); [`DEFAULT_MAX_PER_TURN`]
    /// when unset, no limit when `0`. See [`WebSearchConfig::max_per_turn`].
    pub max_per_turn: Option<u32>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Table {
    url: Option<String>,
    engines: Option<String>,
    results: Option<usize>,
    enabled: Option<bool>,
    mode: Option<Mode>,
    #[serde(rename = "maxPerTurn")]
    max_per_turn: Option<u32>,
}

impl<'de> Deserialize<'de> for WebSearchConfig {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        match Value::deserialize(d)? {
            Value::Null => Ok(WebSearchConfig::default()),
            Value::Bool(on) => Ok(WebSearchConfig {
                enabled: Some(on),
                ..Default::default()
            }),
            v @ Value::Object(_) => {
                let t: Table = serde_json::from_value(v).map_err(D::Error::custom)?;
                Ok(WebSearchConfig {
                    url: t.url,
                    engines: t.engines,
                    results: t.results,
                    enabled: t.enabled,
                    mode: t.mode,
                    max_per_turn: t.max_per_turn,
                })
            }
            _ => Err(D::Error::custom(
                "websearch is false or an object such as {\"mode\": \"auto\"}",
            )),
        }
    }
}

impl WebSearchConfig {
    /// Whether a SearXNG instance is configured.
    pub fn searxng(&self) -> bool {
        self.url
            .as_deref()
            .map(|u| !u.trim().is_empty())
            .unwrap_or(false)
    }

    /// The searches a turn may run (D89): `maxPerTurn`, else
    /// [`DEFAULT_MAX_PER_TURN`]; `None` (no limit) when it is `0`.
    pub fn max_per_turn(&self) -> Option<u32> {
        match self.max_per_turn {
            Some(0) => None,
            Some(n) => Some(n),
            None => Some(DEFAULT_MAX_PER_TURN),
        }
    }

    /// The configured mode: `mode`, else off when `enabled` is `false`,
    /// else [`Mode::Provider`].
    pub fn configured_mode(&self) -> Mode {
        match (self.mode, self.enabled) {
            (Some(m), _) => m,
            (None, Some(false)) => Mode::Off,
            _ => Mode::Provider,
        }
    }
}

/// The choice `/web-search` made in this process, which wins over the
/// config until the process ends (the config file is updated too).
static CHOSEN: std::sync::RwLock<Option<Mode>> = std::sync::RwLock::new(None);

/// Use `mode` from the next request on, in every session of this process.
pub fn choose(mode: Mode) {
    if let Ok(mut c) = CHOSEN.write() {
        *c = Some(mode);
    }
}

/// The mode in effect for `cfg`: a `/web-search` choice, else the config's.
pub fn mode(cfg: &WebSearchConfig) -> Mode {
    resolve(CHOSEN.read().ok().and_then(|c| *c), cfg)
}

/// [`mode`], with the process's choice given.
pub fn resolve(chosen: Option<Mode>, cfg: &WebSearchConfig) -> Mode {
    chosen.unwrap_or_else(|| cfg.configured_mode())
}

/// The hosted search tool a provider's first-party API is known to run,
/// judged by its protocol and base URL: Anthropic's Messages API and
/// OpenAI's Responses API (`web_search`) and the Gemini API
/// (`google_search`). Gateways, proxies, other base URLs and OpenAI Chat
/// get none, as they may reject the tool.
pub fn provider_search(protocol: telchar_ai::Protocol, base_url: &str) -> Option<&'static str> {
    use telchar_ai::Protocol;
    let url = reqwest::Url::parse(base_url.trim()).ok()?;
    if url.scheme() != "https" || url.port().is_some() {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    match (protocol, host.as_str()) {
        (Protocol::AnthropicMessages, "api.anthropic.com") => Some("web_search"),
        (Protocol::OpenaiResponses, "api.openai.com") => Some("web_search"),
        (Protocol::GoogleGemini, "generativelanguage.googleapis.com") => Some("google_search"),
        _ => None,
    }
}

/// Whether a `hostedTools` entry is a web search.
pub fn is_search_entry(e: &Value) -> bool {
    const NAMES: [&str; 5] = [
        "web_search",
        "web_search_preview",
        "google_search",
        "googleSearch",
        "googleSearchRetrieval",
    ];
    match e {
        Value::String(s) => NAMES.contains(&s.as_str()),
        Value::Object(m) => {
            let named = |k: &str| {
                m.get(k)
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.starts_with("web_search"))
            };
            named("type")
                || named("name")
                || m.keys()
                    .any(|k| NAMES.contains(&k.as_str()) || k == "google_search_retrieval")
        }
        _ => false,
    }
}

/// What one request carries for web search.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plan {
    /// The hosted search tool added by default (`hostedTools`), when the
    /// user's options set none.
    pub hosted: Option<&'static str>,
    /// Whether the local `websearch` tool is offered.
    pub local: bool,
}

/// The web search plan for a request in `mode` to a provider that runs
/// `provider_search` (see [`provider_search`]), whose options are
/// `options`:
/// - the user's `hostedTools` always wins: an explicit list, even an
///   empty one, replaces the default;
/// - in [`Mode::Provider`], the provider's search is added when there is
///   one, and the local tool is offered only when no hosted search is
///   active, so the model never sees two search tools;
/// - any other mode offers the local tool (and adds no hosted default);
///   [`Mode::Off`] offers neither.
pub fn plan(
    mode: Mode,
    provider_search: Option<&'static str>,
    protocol: telchar_ai::Protocol,
    options: &telchar_ai::Options,
) -> Plan {
    let explicit = options.get("hostedTools");
    let hosted = match (mode, explicit) {
        (Mode::Provider, None) => provider_search,
        _ => None,
    };
    let explicit_search = protocol != telchar_ai::Protocol::OpenaiChat
        && explicit
            .and_then(Value::as_array)
            .is_some_and(|l| l.iter().any(is_search_entry));
    let local = match mode {
        Mode::Off => false,
        Mode::Provider => hosted.is_none() && !explicit_search,
        _ => true,
    };
    Plan { hosted, local }
}

/// Whether `e` is the provider refusing the hosted search tool itself:
/// an Anthropic organization with web search turned off, or a model that
/// doesn't take `web_search` (Anthropic, OpenAI Responses) or
/// `google_search` (Gemini, including older models that can't combine it
/// with function calling). Matched narrowly: a 400 or 403 (or an error
/// inside the stream) whose message names the search tool and says it is
/// not enabled, not supported or not available, so every other error
/// surfaces as before.
pub fn is_search_refusal(protocol: telchar_ai::Protocol, e: &telchar_ai::Error) -> bool {
    use telchar_ai::{Error, Protocol};
    let text = match e {
        Error::Status {
            status: 400 | 403,
            body,
            ..
        } => body,
        Error::Provider { message, .. } => message,
        _ => return false,
    };
    let t = text.to_ascii_lowercase();
    let refused = [
        "not enabled",
        "not supported",
        "unsupported",
        "does not support",
        "doesn't support",
        "not available",
        "is disabled",
        "been disabled",
    ]
    .iter()
    .any(|w| t.contains(w));
    if !refused {
        return false;
    }
    let names: &[&str] = match protocol {
        Protocol::AnthropicMessages | Protocol::OpenaiResponses => {
            &["web_search", "web search", "websearch"]
        }
        Protocol::GoogleGemini => &[
            "google_search",
            "googlesearch",
            "google search",
            "search grounding",
            "grounding with google",
            // Gemini 2.x: built-in tools can't be combined with functions.
            "tool use with function calling is unsupported",
        ],
        _ => return false,
    };
    names.iter().any(|n| t.contains(n))
}

/// `options` with the plan's hosted search added.
pub fn with_hosted(options: &telchar_ai::Options, plan: Plan) -> telchar_ai::Options {
    let mut out = options.clone();
    if let Some(t) = plan.hosted {
        out.set("hostedTools", json!([t]));
    }
    out
}

/// What a search the turn's budget refuses returns (D89), and what the
/// model is told once the budget is spent: answer with what it has, and
/// leave a deeper search to the user's next message.
pub fn limit_reached(max: u32) -> String {
    format!(
        "Web search limit reached: this turn already ran {max} web searches, the most allowed. Don't search again in this turn. Answer the user now with what you found, say what is still unknown, and tell them they can ask you to search further."
    )
}

/// Take one search from a turn's budget, `used` of at most `max` (`None`:
/// no limit): `Err` with [`limit_reached`] when none is left.
pub fn take(used: &std::sync::atomic::AtomicU32, max: Option<u32>) -> Result<(), String> {
    use std::sync::atomic::Ordering;
    let Some(max) = max else {
        used.fetch_add(1, Ordering::SeqCst);
        return Ok(());
    };
    let mut n = used.load(Ordering::SeqCst);
    loop {
        if n >= max {
            return Err(limit_reached(max));
        }
        match used.compare_exchange_weak(n, n + 1, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return Ok(()),
            Err(now) => n = now,
        }
    }
}

/// The searches left in a turn's budget (`None`: no limit).
pub fn remaining(used: &std::sync::atomic::AtomicU32, max: Option<u32>) -> Option<u32> {
    max.map(|m| m.saturating_sub(used.load(std::sync::atomic::Ordering::SeqCst)))
}

/// The web searches a provider-run call made: one per search (an OpenAI
/// call that only opened or searched within a page is none), Gemini's
/// grounding one per query; other hosted tools none.
pub fn hosted_searches(h: &telchar_ai::Hosted) -> u32 {
    match h.name.as_str() {
        "web_search" | "web_search_preview" => match h.input.get("type").and_then(Value::as_str) {
            Some("open_page" | "find_in_page") => 0,
            _ => 1,
        },
        "google_search" => h
            .input
            .get("queries")
            .and_then(Value::as_array)
            .map_or(1, |q| q.len().max(1) as u32),
        _ => 0,
    }
}

/// `options` with the hosted search held to the turn's budget (D89): at
/// most `max` searches a turn, `left` of them left (`None`: no limit).
/// With none left, the search entries leave `hostedTools`. On the
/// Anthropic Messages API a search entry's `max_uses` is at most `max`:
/// the whole budget, not what is left, so the tool definitions (the start
/// of the cached prompt) don't change between a turn's requests. Other
/// protocols can't cap searches within a response; the count is checked
/// between requests.
pub fn budgeted(
    options: &telchar_ai::Options,
    protocol: telchar_ai::Protocol,
    max: Option<u32>,
    left: Option<u32>,
) -> telchar_ai::Options {
    let (Some(max), Some(list)) = (max, options.get("hostedTools").and_then(Value::as_array))
    else {
        return options.clone();
    };
    let spent = left == Some(0);
    let anthropic = protocol == telchar_ai::Protocol::AnthropicMessages;
    let entries: Vec<Value> = list
        .iter()
        .filter(|e| !spent || !is_search_entry(e))
        .map(|e| match e {
            Value::String(s) if anthropic && s == "web_search" => {
                json!({"type": "web_search_20250305", "name": "web_search", "max_uses": max})
            }
            Value::Object(m) if anthropic && is_search_entry(e) => {
                let mut m = m.clone();
                let camel = m.remove("maxUses");
                let had = m.remove("max_uses").or(camel).and_then(|v| v.as_u64());
                let cap = had.map_or(max as u64, |h| h.min(max as u64));
                m.insert("max_uses".into(), json!(cap));
                Value::Object(m)
            }
            _ => e.clone(),
        })
        .collect();
    let mut out = options.clone();
    out.set("hostedTools", Value::Array(entries));
    out
}

pub fn spec() -> (String, Value) {
    let year = chrono::Local::now().format("%Y");
    (
        format!("Search the web using the user's selected search integration. Use this for current information beyond knowledge cutoff.\n\nThe current year is {year}. Use this year when searching for recent information or current events."),
        json!({
            "type": "object",
            "properties": {
                "query": {"type": "string", "description": "Websearch query"},
                "limit": {"type": "integer", "minimum": 1, "maximum": 20, "description": format!("Maximum number of results (default {DEFAULT_RESULTS})")}
            },
            "required": ["query"]
        }),
    )
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub url: String,
    pub title: Option<String>,
    pub content: Option<String>,
    pub published: Option<String>,
}

/// Parse a SearXNG JSON response.
pub fn parse(v: &Value) -> Vec<Hit> {
    v["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let url = r["url"].as_str()?.to_string();
            let s = |k: &str| {
                r[k].as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            };
            Some(Hit {
                url,
                title: s("title"),
                content: s("content"),
                published: s("publishedDate"),
            })
        })
        .collect()
}

/// Model-facing text (OpenCode's format).
pub fn format(hits: &[Hit]) -> String {
    if hits.is_empty() {
        return NO_RESULTS.into();
    }
    hits.iter()
        .map(|h| {
            let title = h.title.as_deref().unwrap_or(&h.url);
            let published = h
                .published
                .as_deref()
                .map(|p| format!(" (published {p})"))
                .unwrap_or_default();
            let content = h
                .content
                .as_deref()
                .map(|c| format!("\n\n{c}"))
                .unwrap_or_default();
            format!("## [{title}]({}){published}{content}", h.url)
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The answer's text: which backend answered, in one line, then the
/// results; notes (a refused key) after them.
pub fn answer_text(a: &backends::Answer) -> String {
    if a.hits.is_empty() && a.notes.is_empty() {
        return NO_RESULTS.into();
    }
    let mut out = match a.backend {
        Some(b) if !a.hits.is_empty() => {
            format!("Results from {}.\n\n{}", b.name(), format(&a.hits))
        }
        _ => NO_RESULTS.to_string(),
    };
    for n in &a.notes {
        out.push_str("\n\nNote: ");
        out.push_str(n);
    }
    out
}

pub async fn run(ctx: &Ctx<'_>, input: &Value) -> Outcome {
    run_with(
        ctx,
        input,
        &backends::Endpoints::default(),
        &backends::Keys::from_env(),
        backends::Cooldown::global(),
        mode(
            ctx.websearch
                .as_ref()
                .unwrap_or(&WebSearchConfig::default()),
        ),
    )
    .await
}

/// [`run`] against `endpoints`, with `keys`, `cooldown` and `mode` given
/// (tests point the backends at local servers).
pub async fn run_with(
    ctx: &Ctx<'_>,
    input: &Value,
    endpoints: &backends::Endpoints,
    keys: &backends::Keys,
    cooldown: &backends::Cooldown,
    mode: Mode,
) -> Outcome {
    let query = str_arg(input, "query")?.trim();
    if query.is_empty() {
        return Err("Query must not be empty".into());
    }
    let cfg = ctx
        .websearch
        .as_ref()
        .ok_or("Web search is not available here.")?;
    let order = backends::order(mode, cfg.searxng());
    if order.is_empty() {
        return Err(
            "Web search is off. Turn it on with /web-search, or set websearch.mode in telchar.json."
                .into(),
        );
    }
    if mode == Mode::Searxng && !cfg.searxng() {
        return Err(
            "Web search is set to SearXNG, but websearch.url is not set in telchar.json.".into(),
        );
    }
    let limit = opt_u64(input, "limit")
        .map(|l| l.clamp(1, 20) as usize)
        .unwrap_or(cfg.results.unwrap_or(DEFAULT_RESULTS));
    ctx.ask(Request {
        action: "websearch".into(),
        resources: vec![query.to_string()],
        save: vec!["*".into()],
        title: format!("Search the web for {query:?}"),
        access: None,
    })?;
    let chain = matches!(mode, Mode::Provider | Mode::Auto);
    let search = backends::Search {
        ctx,
        cfg,
        query,
        limit,
        endpoints,
        keys,
    };
    let answer = backends::run(&search, &order, chain, cooldown).await?;
    Ok(Output::text(answer_text(&answer)))
}

// ---------------------------------------------------------------------------
// Saving the `/web-search` choice in the global config
// ---------------------------------------------------------------------------

/// Set `websearch.mode` in the global config file in `dir` (telchar.json,
/// or the telchar.jsonc there), keeping everything else, comments
/// included. The file it wrote.
pub fn save_global_mode(dir: &std::path::Path, mode: Mode) -> anyhow::Result<std::path::PathBuf> {
    use anyhow::anyhow;
    let path = crate::config::NAMES
        .iter()
        .map(|n| dir.join(n))
        .find(|p| p.exists())
        .unwrap_or_else(|| dir.join(crate::config::NAMES[0]));
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(anyhow!("reading {}: {e}", path.display())),
    };
    let next = set_mode_text(&text, mode).map_err(|e| anyhow!("{}: {e}", path.display()))?;
    std::fs::create_dir_all(dir)?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("telchar.json");
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, &next)?;
    if let Ok(meta) = std::fs::metadata(&path) {
        let _ = std::fs::set_permissions(&tmp, meta.permissions());
    }
    if let Err(e) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(path)
}

/// Past the object's `{`, whether it is empty, and the key's value range.
type KeySlot = (usize, bool, Option<(usize, usize)>);

/// Where `key`'s value is in the JSON(C) object starting at `text`'s first
/// non-blank byte: the offset just past the object's `{`, whether it is
/// empty, and the byte range of the value when the key is there.
fn find_key(text: &str, key: &str) -> Result<KeySlot, String> {
    let b = text.as_bytes();
    let skip = |mut i: usize| -> usize {
        loop {
            while i < b.len() && b[i].is_ascii_whitespace() {
                i += 1;
            }
            if b[i..].starts_with(b"//") {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            } else if b[i..].starts_with(b"/*") {
                i += 2;
                while i < b.len() && !b[i..].starts_with(b"*/") {
                    i += 1;
                }
                i = (i + 2).min(b.len());
            } else {
                return i;
            }
        }
    };
    let string_end = |mut i: usize| -> Result<usize, String> {
        i += 1;
        while i < b.len() {
            match b[i] {
                b'\\' => i += 2,
                b'"' => return Ok(i + 1),
                _ => i += 1,
            }
        }
        Err("an unterminated string".into())
    };
    // Past the value starting at `i`.
    let value_end = |i: usize| -> Result<usize, String> {
        match b.get(i) {
            Some(b'"') => string_end(i),
            Some(b'{' | b'[') => {
                let mut depth = 0usize;
                let mut j = i;
                while j < b.len() {
                    j = skip(j);
                    match b.get(j) {
                        Some(b'"') => j = string_end(j)?,
                        Some(b'{' | b'[') => {
                            depth += 1;
                            j += 1;
                        }
                        Some(b'}' | b']') => {
                            depth -= 1;
                            j += 1;
                            if depth == 0 {
                                return Ok(j);
                            }
                        }
                        Some(_) => j += 1,
                        None => break,
                    }
                }
                Err("an unclosed object".into())
            }
            Some(_) => {
                let mut j = i;
                while j < b.len()
                    && !matches!(b[j], b',' | b'}' | b']' | b'/')
                    && !b[j].is_ascii_whitespace()
                {
                    j += 1;
                }
                Ok(j)
            }
            None => Err("a key without a value".into()),
        }
    };
    let mut i = skip(0);
    if b.get(i) != Some(&b'{') {
        return Err("not a JSON object".into());
    }
    let open = i + 1;
    let empty = b.get(skip(open)) == Some(&b'}');
    i = open;
    loop {
        i = skip(i);
        match b.get(i) {
            None => return Err("an unclosed object".into()),
            Some(b'}') => return Ok((open, empty, None)),
            Some(b',') => i += 1,
            Some(b'"') => {
                let end = string_end(i)?;
                let k: String = serde_json::from_str(&text[i..end]).unwrap_or_default();
                let colon = skip(end);
                if b.get(colon) != Some(&b':') {
                    return Err("a key without a value".into());
                }
                let v = skip(colon + 1);
                let ve = value_end(v)?;
                if k == key {
                    return Ok((open, empty, Some((v, ve))));
                }
                i = ve;
            }
            Some(_) => return Err("unexpected text in an object".into()),
        }
    }
}

/// `text` (a JSON or JSONC config, possibly empty) with `websearch.mode`
/// set to `mode`, keeping everything else, comments included. A
/// `websearch` that is not an object (`false`) becomes `{"mode": …}`.
pub fn set_mode_text(text: &str, mode: Mode) -> Result<String, String> {
    let value = format!("\"{}\"", mode.key());
    if text.trim().is_empty() {
        return Ok(format!(
            "{{\n  \"websearch\": {{ \"mode\": {value} }}\n}}\n"
        ));
    }
    let (open, empty, slot) = find_key(text, "websearch")?;
    let out = match slot {
        None if empty => format!(
            "{}\n  \"websearch\": {{ \"mode\": {value} }}\n{}",
            &text[..open],
            &text[open..]
        ),
        None => format!(
            "{}\n  \"websearch\": {{ \"mode\": {value} }},{}",
            &text[..open],
            &text[open..]
        ),
        Some((s, e)) if text.as_bytes()[s] == b'{' => {
            let inner = &text[s..e];
            let (iopen, iempty, islot) = find_key(inner, "mode")?;
            let edited = match islot {
                Some((ms, me)) => format!("{}{value}{}", &inner[..ms], &inner[me..]),
                None if iempty => format!(
                    "{} \"mode\": {value} {}",
                    &inner[..iopen],
                    inner[iopen..].trim_start()
                ),
                None => format!("{} \"mode\": {value},{}", &inner[..iopen], &inner[iopen..]),
            };
            format!("{}{edited}{}", &text[..s], &text[e..])
        }
        Some((s, e)) => format!("{}{{ \"mode\": {value} }}{}", &text[..s], &text[e..]),
    };
    // Only a change that reads back as intended is written.
    let back: Value = serde_json::from_str(&crate::config::strip_jsonc(&out))
        .map_err(|e| format!("the edit would not parse: {e}"))?;
    if back["websearch"]["mode"].as_str() != Some(mode.key()) {
        return Err("the edit did not take".into());
    }
    Ok(out)
}

#[cfg(test)]
#[path = "websearch_tests.rs"]
mod tests;
