//! Models served by local servers (after OpenCode's `plugin/provider/local`,
//! `lmstudio`, `ollama` and `vllm`): LM Studio's `/api/v1/models`, Ollama's
//! `/api/tags` with `/api/show`, vLLM's `/health` and `/v1/models`, oMLX's
//! `/health` and `/v1/models`, and the OpenAI-compatible `/v1/models` of
//! llama.cpp and other servers.
//!
//! A discovered list is kept like any live list (see [`super::live`]), for
//! the endpoint it came from, so model resolution reads the models' context
//! windows and capabilities without asking again. Only the configured base
//! URL, or a built-in provider's default loopback address, is contacted:
//! `telchar models <provider>` asks any configured endpoint, and the
//! listings that discover on their own ([`discover_local`]: `telchar
//! models`, the model picker) ask only the ones
//! [`ProviderConfig::probe_unprompted`](crate::config::ProviderConfig::probe_unprompted)
//! allows: loopback ones, or any a provider's `local: true` vouches for.

use anyhow::{anyhow, Context, Result};
use serde_json::{json, Map, Value};
use std::path::Path;
use std::time::Duration;

/// How a server lists its models.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    LmStudio,
    Ollama,
    Vllm,
    /// oMLX: its `/health` (which says it's oMLX, without a key), then its
    /// `/v1/models` (its own models, with `max_model_len`).
    Omlx,
    /// OpenAI's `GET /v1/models` (llama.cpp and the like).
    OpenAi,
}

/// The local providers built in, with their discovery and display name.
pub const BUILTIN: &[(&str, Kind, &str)] = &[
    ("lmstudio", Kind::LmStudio, "LM Studio"),
    ("ollama", Kind::Ollama, "Ollama"),
    ("vllm", Kind::Vllm, "vLLM"),
    ("llamacpp", Kind::OpenAi, "llama.cpp"),
    ("omlx", Kind::Omlx, "oMLX"),
    // Listed only on a cluster's worker (see [`providers`]).
    (super::omlx_cluster::ID, Kind::Omlx, "oMLX cluster"),
];

/// How a provider's models are discovered: a built-in local provider's own
/// way, or `settings.discovery` (`lmstudio`, `ollama`, `vllm`, `omlx` or
/// `openai`) on a configured one.
pub fn kind(provider_id: &str, settings: &crate::config::ProviderSettings) -> Option<Kind> {
    if let Some(k) = settings.discovery.as_deref() {
        return match k {
            "lmstudio" => Some(Kind::LmStudio),
            "ollama" => Some(Kind::Ollama),
            "vllm" => Some(Kind::Vllm),
            "omlx" => Some(Kind::Omlx),
            "openai" => Some(Kind::OpenAi),
            _ => None,
        };
    }
    BUILTIN.iter().find(|b| b.0 == provider_id).map(|b| b.1)
}

/// Remote hosts and tunnels can take several seconds to connect.
const TIMEOUT: Duration = Duration::from_secs(15);

/// The server root of a base URL: the URL without its API suffix
/// (`/v1`, LM Studio's `/api/v1`, Ollama's `/api`), query or fragment.
/// `None` when it is not an http(s) URL.
pub fn root(kind: Kind, base_url: &str) -> Option<String> {
    let u = url::Url::parse(base_url.trim_end_matches('/')).ok()?;
    if u.scheme() != "http" && u.scheme() != "https" {
        return None;
    }
    let path = u.path().trim_end_matches('/');
    let suffixes: &[&str] = match kind {
        Kind::LmStudio => &["/api/v1", "/v1"],
        Kind::Ollama => &["/v1", "/api"],
        Kind::Vllm | Kind::Omlx | Kind::OpenAi => &["/v1"],
    };
    let prefix = suffixes
        .iter()
        .find_map(|s| path.strip_suffix(s))
        .unwrap_or(path)
        .to_string();
    let mut r = u.clone();
    r.set_path(&prefix);
    r.set_query(None);
    r.set_fragment(None);
    Some(r.to_string().trim_end_matches('/').to_string())
}

/// A discovered model, as kept (OpenCode's `LocalModel`).
fn model(id: &str, name: Option<&str>, family: Option<&str>) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("id".into(), json!(id));
    m.insert(
        "name".into(),
        json!(name.filter(|n| !n.is_empty()).unwrap_or(id)),
    );
    if let Some(f) = family.filter(|f| !f.is_empty()) {
        m.insert("family".into(), json!(f));
    }
    m
}

async fn get(client: &reqwest::Client, url: &str, key: Option<&str>) -> Result<reqwest::Response> {
    let mut rb = client
        .get(url)
        .header("accept", "application/json")
        .timeout(TIMEOUT);
    if let Some(k) = key.filter(|k| !k.is_empty()) {
        rb = rb.bearer_auth(k);
    }
    let r = rb
        .send()
        .await
        .map_err(|e| anyhow!("{}", telchar_ai::Error::from(e)))?;
    if !r.status().is_success() {
        let code = r.status().as_u16();
        let body = body_capped(r).await.unwrap_or_default();
        return Err(Status {
            url: url.to_string(),
            code,
            reason: reason_of(&body),
        }
        .into());
    }
    Ok(r)
}

/// A server's answer that wasn't a success: where it came from, its HTTP
/// status and the reason it gave, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub url: String,
    pub code: u16,
    pub reason: Option<String>,
}

impl std::fmt::Display for Status {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: HTTP {}", self.url, self.code)?;
        match &self.reason {
            Some(r) => write!(f, ": {r}"),
            None => Ok(()),
        }
    }
}

/// Most of a reason kept from an error body.
const MAX_REASON: usize = 200;

/// The reason in an error body: OpenAI's `error.message`, a string
/// `error`, FastAPI's `detail` or a `message`; printable and short.
pub fn reason_of(body: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(body).ok()?;
    let r = [
        &v["error"]["message"],
        &v["error"],
        &v["detail"],
        &v["message"],
    ]
    .into_iter()
    .find_map(|r| r.as_str().filter(|s| !s.trim().is_empty()))?;
    let clean: String = r
        .chars()
        .filter(|c| !c.is_control() && !crate::unicode::format_char(*c))
        .take(MAX_REASON)
        .collect();
    Some(clean.trim().to_string()).filter(|s| !s.is_empty())
}

/// The refused answer in an error's chain (401 or 403), if that's what
/// it was.
pub fn refused(e: &anyhow::Error) -> Option<&Status> {
    e.chain()
        .find_map(|c| c.downcast_ref::<Status>())
        .filter(|s| s.code == 401 || s.code == 403)
}

/// Where provider `pid`'s key comes from, as said to the user, with its
/// last four characters: `the saved key (…Hlub)`, `the key in $VAR
/// (…Hlub)`, `the key in settings.apiKey (…Hlub)`. `None`
/// when it has none. The key itself is never in it.
pub fn key_source(config: &crate::config::Config, pid: &str) -> Option<String> {
    let p = config.provider(pid)?;
    let tail = |k: &str| {
        let c: Vec<char> = k.chars().collect();
        if c.len() >= 8 {
            format!("…{}", c[c.len() - 4..].iter().collect::<String>())
        } else {
            "…".into()
        }
    };
    if let Some(k) = p.settings.api_key.as_deref().filter(|k| !k.is_empty()) {
        return Some(format!("the key in settings.apiKey ({})", tail(k)));
    }
    for v in &p.env {
        if let Some(k) = std::env::var(v).ok().filter(|k| !k.is_empty()) {
            return Some(format!("the key in ${v} ({})", tail(&k)));
        }
    }
    crate::auth::key(pid).map(|k| format!("the saved key ({})", tail(&k)))
}

/// Why provider `pid`'s server at `base` refused: where it is, what key
/// went (and from where), the server's reason, and where the right key
/// lives. For oMLX: its settings on the machine running it.
pub fn refusal(
    config: &crate::config::Config,
    pid: &str,
    base: &str,
    keyed: bool,
    reason: Option<&str>,
) -> String {
    let name = config
        .provider(pid)
        .and_then(|p| p.name)
        .unwrap_or_else(|| pid.to_string());
    let at = reqwest::Url::parse(base)
        .ok()
        .and_then(|u| {
            let h = u.host_str()?.to_string();
            Some(match u.port_or_known_default() {
                Some(p) => format!("{h}:{p}"),
                None => h,
            })
        })
        .unwrap_or_else(|| base.to_string());
    let source = keyed.then(|| key_source(config, pid)).flatten();
    let what = match &source {
        Some(s) => format!("{name} at {at} rejected {s}"),
        None => format!("{name} at {at} wants an API key"),
    };
    let why = reason.map(|r| format!(": {r}")).unwrap_or_default();
    let here = reqwest::Url::parse(base)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .is_some_and(|h| crate::config::is_loopback_url(&format!("http://{h}/")));
    let head = (pid == super::omlx_cluster::ID)
        .then(|| {
            super::omlx_cluster::detect(config)
                .head()
                .map(|p| p.name.clone())
        })
        .flatten()
        .unwrap_or_else(|| "the head".into());
    let hint = match (pid, here) {
        (super::omlx_cluster::ID, _) => format!("Use the API key from the oMLX settings on the cluster's head, {head} (oMLX app → Settings, or ~/.omlx/settings.json auth.api_key, on the head); a worker's key won't work."),
        ("omlx", true) => "Use the API key from this machine's oMLX settings (oMLX app → Settings, or ~/.omlx/settings.json auth.api_key); a key from another machine's oMLX won't work here.".to_string(),
        ("omlx", false) => format!("Use the API key from the oMLX settings on {at}'s machine (oMLX app → Settings, or ~/.omlx/settings.json auth.api_key, on the machine running it)."),
        _ => "Use the API key that server was started with.".to_string(),
    };
    let wins = match &source {
        Some(s) if !s.starts_with("the saved key") => {
            " That key wins over one saved with /login: change it or remove it.".to_string()
        }
        _ => String::new(),
    };
    format!("{what}{why}. {hint}{wins}")
}

impl std::error::Error for Status {}

/// What answers on a provider's address is another kind of server (vLLM
/// where oMLX was looked for, say).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotThisServer(pub String);

impl std::fmt::Display for NotThisServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for NotThisServer {}

/// How a local server answered when last asked for its models.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    /// It listed this many models.
    Listed(usize),
    /// It wants a key (HTTP 401 or 403): none was sent, or the one sent
    /// was refused.
    NeedsKey,
    /// Something else answers there.
    NotThisServer,
    /// Nothing answered, or not in time.
    NotAnswering,
    /// It answered, but not with a model list (busy, loading, an error).
    Failed(String),
}

impl Probe {
    /// What a discovery's result says about the server.
    pub fn of(r: &Result<Vec<String>>) -> Probe {
        let e = match r {
            Ok(ids) => return Probe::Listed(ids.len()),
            Err(e) => e,
        };
        for c in e.chain() {
            if let Some(s) = c.downcast_ref::<Status>() {
                return match s.code {
                    401 | 403 => Probe::NeedsKey,
                    _ => Probe::Failed(format!("{e:#}")),
                };
            }
            if c.downcast_ref::<NotThisServer>().is_some() {
                return Probe::NotThisServer;
            }
        }
        let text = format!("{e:#}");
        if text.contains("not JSON") || text.contains("has no") || text.contains("larger than") {
            Probe::Failed(text)
        } else {
            Probe::NotAnswering
        }
    }
}

static PROBES: std::sync::Mutex<Option<std::collections::HashMap<String, Probe>>> =
    std::sync::Mutex::new(None);

/// How provider `id`'s server answered the last time it was asked in this
/// process, if it was.
pub fn probe(id: &str) -> Option<Probe> {
    PROBES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(id).cloned())
}

/// Record how provider `id`'s server answered.
pub fn set_probe(id: &str, p: Probe) {
    PROBES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(Default::default)
        .insert(id.to_string(), p);
}

/// The most of a model list or model details read from a server.
pub const MAX_ANSWER: usize = 4 * 1024 * 1024;

/// A response's JSON body, read up to [`MAX_ANSWER`] bytes.
async fn json_capped(mut r: reqwest::Response, url: &str) -> Result<Value> {
    if r.content_length().is_some_and(|n| n > MAX_ANSWER as u64) {
        anyhow::bail!("{url}: the answer is larger than {} MiB", MAX_ANSWER >> 20);
    }
    let mut body = Vec::new();
    while let Some(chunk) = r
        .chunk()
        .await
        .map_err(|e| anyhow!("{}", telchar_ai::Error::from(e)))?
    {
        if body.len() + chunk.len() > MAX_ANSWER {
            anyhow::bail!("{url}: the answer is larger than {} MiB", MAX_ANSWER >> 20);
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| anyhow!("{url}: the answer is not JSON"))
}

async fn get_json(client: &reqwest::Client, url: &str, key: Option<&str>) -> Result<Value> {
    let r = get(client, url, key).await?;
    json_capped(r, url).await
}

/// What is kept of an Ollama `/api/show` answer: only what the model list
/// reads (its capabilities, family and context length).
fn show_summary(info: &Value) -> Value {
    let context: Map<String, Value> = info["model_info"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(k, _)| k.ends_with(".context_length"))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let mut out = json!({
        "capabilities": info["capabilities"].as_array().cloned().unwrap_or_default(),
        "model_info": context,
    });
    if let Some(f) = info["details"]["family"].as_str() {
        out["details"] = json!({"family": f});
    }
    out
}

/// The server's models, as kept: `{id, name, family?, tools?, vision?,
/// context?, type?}`, sorted by id. `previous` is the list kept before,
/// whose Ollama details are reused for an unchanged digest.
pub async fn discover(
    client: &reqwest::Client,
    kind: Kind,
    root: &str,
    key: Option<&str>,
    previous: &[Value],
) -> Result<Vec<Value>> {
    let mut out: Vec<Map<String, Value>> = match kind {
        Kind::LmStudio => {
            lmstudio(&get_json(client, &format!("{root}/api/v1/models"), key).await?)?
        }
        Kind::Ollama => ollama(client, root, key, previous).await?,
        Kind::Vllm => {
            // oMLX answers `/health` too, with a body that says it's oMLX.
            let health = get(client, &format!("{root}/health"), key).await?;
            if is_omlx_health(&body_capped(health).await.unwrap_or_default()) {
                return Err(NotThisServer(format!("{root} is an oMLX server, not vLLM")).into());
            }
            vllm(&get_json(client, &format!("{root}/v1/models"), key).await?)?
        }
        Kind::Omlx => {
            // Only once it's known to be oMLX does the key go out.
            omlx_health(client, root).await?;
            omlx(&get_json(client, &format!("{root}/v1/models"), key).await?)
                .map_err(|e| anyhow::Error::new(NotThisServer(format!("{root}: {e}"))))?
        }
        Kind::OpenAi => openai(&get_json(client, &format!("{root}/v1/models"), key).await?)?,
    };
    out.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    Ok(out.into_iter().map(Value::Object).collect())
}

/// A response's body, read up to [`MAX_ANSWER`] bytes.
async fn body_capped(mut r: reqwest::Response) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = r.chunk().await.ok()? {
        if body.len() + chunk.len() > MAX_ANSWER {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    Some(body)
}

/// Whether a `/health` body is oMLX's: `{"status": …, "engine_pool": …}`,
/// which it gives without a key.
pub fn is_omlx_health(body: &[u8]) -> bool {
    serde_json::from_slice::<Value>(body)
        .is_ok_and(|v| v["status"].is_string() && v.get("engine_pool").is_some())
}

/// Check that oMLX answers at `root`: its `/health` says so, and oMLX
/// answers it without a key. It's asked without one, so nothing that
/// isn't oMLX ever gets the key; any other answer (a 401 included) is
/// another server's.
async fn omlx_health(client: &reqwest::Client, root: &str) -> Result<()> {
    let url = format!("{root}/health");
    let r = client
        .get(&url)
        .header("accept", "application/json")
        .timeout(TIMEOUT)
        .send()
        .await
        .map_err(|e| anyhow!("{}", telchar_ai::Error::from(e)))?;
    // A 503 while it loads its models still carries oMLX's body.
    let body = body_capped(r).await.unwrap_or_default();
    if is_omlx_health(&body) {
        return Ok(());
    }
    Err(NotThisServer(format!("what answers at {root} is not oMLX")).into())
}

/// The kinds of model oMLX serves that don't chat: embeddings, rerankers,
/// speech and its document converter.
const OMLX_NOT_CHAT: &[&str] = &[
    "embedding",
    "embeddings",
    "reranker",
    "rerank",
    "audio_tts",
    "audio_stt",
    "tts",
    "stt",
    "markitdown",
];

/// oMLX: its own models (`owned_by: "omlx"`), with `max_model_len` as the
/// context and images for a vision model (`model_type: "vlm"`), leaving
/// out the ones that don't chat. A list with models but none of oMLX's is
/// another server's.
pub fn omlx(v: &Value) -> Result<Vec<Map<String, Value>>> {
    let all = list(v, "data")?;
    let mine: Vec<&Value> = all.iter().filter(|m| m["owned_by"] == "omlx").collect();
    if mine.is_empty() && !all.is_empty() {
        anyhow::bail!("the models listed there are not oMLX's");
    }
    Ok(mine
        .into_iter()
        .filter(|m| {
            !m["model_type"]
                .as_str()
                .is_some_and(|t| OMLX_NOT_CHAT.contains(&t.to_ascii_lowercase().as_str()))
        })
        .filter_map(|m| {
            let id = m["id"].as_str().filter(|i| !i.is_empty())?;
            let mut e = model(id, m["display_name"].as_str(), None);
            if let Some(c) = whole_positive(&m["max_model_len"]) {
                e.insert("context".into(), json!(c));
            }
            if m["model_type"].as_str() == Some("vlm") {
                e.insert("vision".into(), json!(true));
            }
            Some(e)
        })
        .collect())
}

/// A positive whole number, written as an integer or as a float with
/// nothing after the point (`32768.0`).
fn whole_positive(v: &Value) -> Option<i64> {
    if let Some(n) = v.as_i64() {
        return (n > 0).then_some(n);
    }
    let f = v.as_f64()?;
    (f.is_finite() && f >= 1.0 && f.fract() == 0.0 && f <= i64::MAX as f64).then_some(f as i64)
}

fn list<'a>(v: &'a Value, field: &str) -> Result<&'a Vec<Value>> {
    v[field]
        .as_array()
        .ok_or_else(|| anyhow!("the answer has no {field} list"))
}

/// LM Studio: language and decision models, with the smallest loaded
/// context (else the maximum).
pub fn lmstudio(v: &Value) -> Result<Vec<Map<String, Value>>> {
    let mut out = vec![];
    for m in list(v, "models")? {
        let kind = m["type"].as_str().unwrap_or("");
        let Some(key) = m["key"].as_str().filter(|k| !k.is_empty()) else {
            continue;
        };
        if kind != "llm" && kind != "decision" {
            continue;
        }
        let mut e = model(key, m["display_name"].as_str(), m["architecture"].as_str());
        if kind == "decision" {
            e.insert("type".into(), json!("decision"));
        }
        if let Some(t) = m["capabilities"]["trained_for_tool_use"].as_bool() {
            e.insert("tools".into(), json!(t));
        }
        if let Some(v) = m["capabilities"]["vision"]
            .as_bool()
            .or(m["has_vision_adapter"].as_bool())
        {
            e.insert("vision".into(), json!(v));
        }
        let loaded: Vec<i64> = m["loaded_instances"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|i| i["config"]["context_length"].as_i64())
            .collect();
        let context = loaded
            .iter()
            .min()
            .copied()
            .or(m["max_context_length"].as_i64());
        if let Some(c) = context {
            e.insert("context".into(), json!(c));
        }
        out.push(e);
    }
    Ok(out)
}

/// vLLM: the models it serves itself, with their maximum length.
pub fn vllm(v: &Value) -> Result<Vec<Map<String, Value>>> {
    Ok(list(v, "data")?
        .iter()
        .filter(|m| m["owned_by"] == "vllm")
        .filter_map(|m| {
            let id = m["id"].as_str().filter(|i| !i.is_empty())?;
            let mut e = model(id, None, None);
            if let Some(c) = m["max_model_len"].as_i64() {
                e.insert("context".into(), json!(c));
            }
            Some(e)
        })
        .collect())
}

/// OpenAI's model list, with the context window the server reports, if it
/// reports one (vLLM's `max_model_len`, llama.cpp's `meta.n_ctx_train`,
/// `context_length` and the like).
pub fn openai(v: &Value) -> Result<Vec<Map<String, Value>>> {
    Ok(list(v, "data")?
        .iter()
        .filter_map(|m| {
            let id = m["id"].as_str().filter(|i| !i.is_empty())?;
            let mut e = model(id, m["name"].as_str(), None);
            let context = [
                &m["max_model_len"],
                &m["context_length"],
                &m["context_window"],
                &m["max_context_length"],
                &m["meta"]["n_ctx"],
                &m["meta"]["n_ctx_train"],
            ]
            .into_iter()
            .find_map(|c| c.as_i64());
            if let Some(c) = context {
                e.insert("context".into(), json!(c));
            }
            Some(e)
        })
        .collect())
}

/// Ollama: the models that complete text, with `/api/show`'s capabilities
/// and context, asked again only when a model's digest changed. A model
/// whose details cannot be read is left out.
async fn ollama(
    client: &reqwest::Client,
    root: &str,
    key: Option<&str>,
    previous: &[Value],
) -> Result<Vec<Map<String, Value>>> {
    let tags = get_json(client, &format!("{root}/api/tags"), key).await?;
    let mut summaries: Vec<Value> = list(&tags, "models")?
        .iter()
        .filter(|m| m["model"].as_str().is_some_and(|m| !m.is_empty()))
        .cloned()
        .collect();
    summaries.sort_by(|a, b| a["model"].as_str().cmp(&b["model"].as_str()));
    let show = |m: Value| async move {
        let id = m["model"].as_str().unwrap_or_default().to_string();
        let digest = m["digest"].as_str().unwrap_or_default().to_string();
        let saved = previous
            .iter()
            .find(|p| p["id"] == id.as_str() && p["digest"] == digest.as_str())
            .and_then(|p| p.get("show").cloned());
        let info = match saved {
            Some(s) => s,
            None => {
                let mut rb = client
                    .post(format!("{root}/api/show"))
                    .header("accept", "application/json")
                    .json(&json!({"model": id}))
                    .timeout(TIMEOUT);
                if let Some(k) = key.filter(|k| !k.is_empty()) {
                    rb = rb.bearer_auth(k);
                }
                let r = rb.send().await.ok()?;
                if !r.status().is_success() {
                    return None;
                }
                show_summary(&json_capped(r, &format!("{root}/api/show")).await.ok()?)
            }
        };
        Some((m, digest, info))
    };
    use futures_util::StreamExt;
    let shown: Vec<_> = futures_util::stream::iter(summaries)
        .map(show)
        .buffered(4)
        .collect()
        .await;
    let mut out = vec![];
    for (m, digest, info) in shown.into_iter().flatten() {
        let caps: Vec<&str> = info["capabilities"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| c.as_str())
            .collect();
        if !caps.contains(&"completion") {
            continue;
        }
        let id = m["model"].as_str().unwrap_or_default();
        let family = info["details"]["family"]
            .as_str()
            .filter(|f| !f.is_empty())
            .or(m["details"]["family"].as_str());
        let mut e = model(id, m["name"].as_str(), family);
        e.insert("tools".into(), json!(caps.contains(&"tools")));
        e.insert("vision".into(), json!(caps.contains(&"vision")));
        let context = info["model_info"].as_object().and_then(|i| {
            i.iter()
                .filter(|(k, _)| k.ends_with(".context_length"))
                .find_map(|(_, v)| v.as_i64().filter(|c| *c > 0))
        });
        if let Some(c) = context {
            e.insert("context".into(), json!(c));
        }
        e.insert("digest".into(), json!(digest));
        e.insert("show".into(), info);
        out.push(e);
    }
    Ok(out)
}

/// A kept list as catalog models: OpenCode's defaults for a custom model
/// (200,000 tokens of context, 32,000 out) under what the server said.
/// Decision models are kept as `decision` models.
pub fn derive(provider_id: &str, raw: &[Value]) -> Vec<crate::catalog::Model> {
    raw.iter()
        .filter_map(|m| {
            let id = m["id"].as_str()?;
            let mut c = super::live::blank(provider_id, id);
            c.name = m["name"].as_str().unwrap_or(id).to_string();
            c.family = m["family"].as_str().map(str::to_string);
            c.capabilities.tools = m["tools"].as_bool().unwrap_or(false);
            if m["vision"].as_bool() == Some(true) {
                c.capabilities.input.push("image".into());
            }
            if let Some(n) = m["context"].as_i64().filter(|n| *n > 0) {
                c.limit.context = n as u64;
            }
            if m["type"] == "decision" {
                c.kind = "decision".into();
                c.capabilities.output = vec!["decision".into()];
            }
            Some(c)
        })
        .collect()
}

/// The account a local list is kept for: the endpoint it came from, so a
/// list from another endpoint is not used.
pub fn account(root: &str) -> String {
    format!("endpoint:{root}")
}

/// Discover and keep a local provider's models: their ids. On a failure
/// the list kept before stays.
pub async fn refresh(
    client: &reqwest::Client,
    path: &Path,
    provider_id: &str,
    kind: Kind,
    base_url: &str,
    key: Option<&str>,
) -> Result<Vec<String>> {
    let root = root(kind, base_url)
        .ok_or_else(|| anyhow!("{provider_id}: {base_url:?} is not an http(s) URL"))?;
    let account = account(&root);
    // Details are reused only for the same endpoint and key.
    let auth = key.map(super::live::fingerprint).unwrap_or_default();
    let previous: Vec<Value> = super::live::load_in(path, provider_id)
        .filter(|k| k["account"] == account.as_str())
        .and_then(|k| k["models"].as_array().cloned())
        .unwrap_or_default()
        .into_iter()
        .filter(|m| m["auth"] == auth.as_str())
        .collect();
    let mut raw = discover(client, kind, &root, key, &previous)
        .await
        .with_context(|| format!("discovering {provider_id} models at {root}"))?;
    for m in &mut raw {
        m["auth"] = json!(auth);
    }
    let ids = raw
        .iter()
        .filter(|m| m["type"] != "decision")
        .filter_map(|m| m["id"].as_str().map(str::to_string))
        .collect();
    super::live::save_in(path, provider_id, &account, base_url, raw)?;
    Ok(ids)
}

/// The local providers: the built-in ones and those configured with
/// `settings.discovery`.
pub fn providers(config: &crate::config::Config) -> Vec<String> {
    let cluster = super::omlx_cluster::listed(config, &super::omlx_cluster::detect(config));
    let mut ids: Vec<String> = BUILTIN
        .iter()
        .map(|b| b.0.to_string())
        .filter(|id| cluster || id != super::omlx_cluster::ID)
        .collect();
    for (id, p) in &config.providers {
        if p.settings.discovery.is_some() && !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    ids
}

/// Discover the models of every local provider that may be asked without
/// being asked (see [`discover_providers`]).
pub async fn discover_local(config: &crate::config::Config, path: &Path) -> Vec<String> {
    let ids = providers(config);
    // An oMLX cluster's head is looked for first, and used when the key may
    // go there without asking (D122); else its row says why.
    if ids.iter().any(|i| i == super::omlx_cluster::ID)
        && super::omlx_cluster::current_base().is_none()
    {
        let places = super::omlx_cluster::Places::real();
        if let Err(n) = super::omlx_cluster::prepare(config, &places).await {
            if !matches!(n, super::omlx_cluster::Needs::NoCluster(_)) {
                set_probe(super::omlx_cluster::ID, Probe::Failed(n.message()));
            }
        }
    }
    discover_providers(config, path, &ids).await
}

/// The key an unprompted discovery of provider `id` sends: its key only
/// when the user configured its base URL, never to a built-in default port,
/// where whoever listens (another local user, say) is not vouched for.
pub fn unprompted_key(
    config: &crate::config::Config,
    id: &str,
    p: &crate::config::ProviderConfig,
) -> Option<String> {
    let configured = config
        .providers
        .get(id)
        .is_some_and(|c| c.settings.base_url.is_some());
    // An oMLX cluster's route in use is one the user vouched for (D122).
    let cluster_route = id == super::omlx_cluster::ID
        && super::omlx_cluster::current_base().is_some()
        && p.settings.base_url == super::omlx_cluster::current_base();
    config
        .provider_key(id, p)
        .filter(|_| configured || cluster_route)
}

/// Ask local provider `id`'s server at `base_url` for its models because
/// the user asked (choosing it in the picker, giving its port or key), so
/// with `key` wherever the address is; keep the list and record how it
/// answered.
pub async fn connect(
    config: &crate::config::Config,
    path: &Path,
    id: &str,
    base_url: &str,
    key: Option<&str>,
) -> Probe {
    connect_with_reason(config, path, id, base_url, key).await.0
}

/// [`connect`], with the reason the server gave when it refused (the
/// message of its 401 or 403).
pub async fn connect_with_reason(
    config: &crate::config::Config,
    path: &Path,
    id: &str,
    base_url: &str,
    key: Option<&str>,
) -> (Probe, Option<String>) {
    let Some(kind) = config.provider(id).and_then(|p| kind(id, &p.settings)) else {
        return (Probe::Failed(format!("{id} is not a local provider")), None);
    };
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_millis(500))
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap_or_default();
    let (p, reason) = match tokio::time::timeout(
        Duration::from_secs(6),
        refresh(&client, path, id, kind, base_url, key),
    )
    .await
    {
        Ok(r) => {
            let reason = r
                .as_ref()
                .err()
                .and_then(refused)
                .and_then(|s| s.reason.clone());
            (Probe::of(&r), reason)
        }
        Err(_) => (Probe::NotAnswering, None),
    };
    set_probe(id, p.clone());
    (p, reason)
}

/// A port, or `host:port`, as typed for a server's address: the base URL
/// with `/v1`, or why it isn't one. A port alone is on this machine
/// (`127.0.0.1`); an IPv6 address goes in brackets (`[::1]:8000`).
pub fn base_from_port(typed: &str) -> std::result::Result<String, String> {
    let t = typed.trim();
    if t.is_empty() {
        return Err("type the port the server listens on, such as 8000".into());
    }
    let (host, port) = if let Some(rest) = t.strip_prefix('[') {
        let Some((h, after)) = rest.split_once(']') else {
            return Err(format!(
                "{t:?}: close the IPv6 address with ], as in [::1]:8000"
            ));
        };
        let Some(p) = after.strip_prefix(':') else {
            return Err(format!(
                "{t:?}: add the port after the address, as in [::1]:8000"
            ));
        };
        (format!("[{h}]"), p)
    } else {
        match t.rsplit_once(':') {
            Some((h, _)) if h.contains(':') => {
                return Err(format!(
                    "{t:?}: put an IPv6 address in brackets, as in [::1]:8000"
                ))
            }
            Some((h, p)) => (h.to_string(), p),
            None => ("127.0.0.1".to_string(), t),
        }
    };
    let n: u32 = port
        .bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| port.parse().ok())
        .flatten()
        .filter(|_| !port.is_empty())
        .ok_or_else(|| format!("{port:?} isn't a port number (1-65535)"))?;
    if !(1..=65535).contains(&n) {
        return Err(format!("{n} isn't a port number (1-65535)"));
    }
    let bad_host = || format!("{host:?} isn't a host name or IP address");
    match url::Host::parse(&host).map_err(|_| bad_host())? {
        url::Host::Domain(d) if !valid_domain(&d) || d != host.to_ascii_lowercase() => {
            return Err(bad_host())
        }
        _ => {}
    }
    let url = format!("http://{host}:{n}/v1");
    url::Url::parse(&url).map_err(|e| format!("{t}: {e}"))?;
    Ok(url)
}

/// A DNS name: dot-separated labels of letters, digits and inner hyphens,
/// each 1 to 63 long, 253 in all.
fn valid_domain(d: &str) -> bool {
    d.len() <= 253
        && d.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !l.starts_with('-')
                && !l.ends_with('-')
        })
}

/// Discover the models of the providers `ids` whose endpoint (the
/// configured base URL, or the built-in default) is on this machine, or
/// that `local: true` vouches for, at once and briefly: a server that is
/// not running is skipped and its kept list stays. The providers that
/// answered.
pub async fn discover_providers(
    config: &crate::config::Config,
    path: &Path,
    ids: &[String],
) -> Vec<String> {
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_millis(500))
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap_or_default();
    let jobs = ids.iter().filter_map(|id| {
        let p = config.provider(id)?;
        let kind = kind(id, &p.settings)?;
        let base = p
            .settings
            .base_url
            .clone()
            .filter(|u| p.probe_unprompted(u))?;
        let key = unprompted_key(config, id, &p);
        let client = client.clone();
        Some(async move {
            let r = refresh(&client, path, id, kind, &base, key.as_deref()).await;
            set_probe(id, Probe::of(&r));
            r.ok().map(|_| id.clone())
        })
    });
    futures_util::future::join_all(jobs)
        .await
        .into_iter()
        .flatten()
        .collect()
}

/// Save `url` as provider `id`'s `settings.baseURL` in the global config
/// file in `dir` (telchar.json, or the telchar.jsonc there), keeping
/// everything else, comments included; never a project's config. A base
/// URL saved this way vouches for the address: the provider's key is then
/// sent there when its models are listed unprompted. The file written.
pub fn save_base_url(dir: &Path, id: &str, url: &str) -> Result<std::path::PathBuf> {
    save_setting(dir, id, BASE_URL_KEYS, json!(url))
}

/// The spellings of `settings.baseURL`, the one written first.
const BASE_URL_KEYS: &[&str] = &["baseURL", "baseUrl", "base_url"];

/// Save `value` as provider `id`'s `settings.<keys[0]>` (or the spelling
/// of `keys` already there) in the global config file in `dir`, keeping
/// everything else, comments included; never a project's config. The file
/// written.
pub fn save_setting(
    dir: &Path,
    id: &str,
    keys: &[&str],
    value: Value,
) -> Result<std::path::PathBuf> {
    if crate::config::global_disabled() {
        anyhow::bail!("the global config is turned off (TELCHAR_DISABLE_GLOBAL_CONFIG)");
    }
    let path = crate::remote::settings::global_files(dir)
        .into_iter()
        .next()
        .unwrap_or_else(|| dir.join(crate::config::NAMES[0]));
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(anyhow!("reading {}: {e}", path.display())),
    };
    let next = set_setting_text(&text, id, keys, &value)
        .map_err(|e| anyhow!("{}: {e}", path.display()))?;
    if next == text {
        return Ok(path);
    }
    crate::paths::private_dir(dir)?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("telchar.json")
        .to_string();
    let tmp = dir.join(format!(".{name}.{}.tmp", crate::paths::random_token(6)));
    std::fs::write(&tmp, &next)?;
    match std::fs::metadata(&path) {
        Ok(meta) => {
            let _ = std::fs::set_permissions(&tmp, meta.permissions());
        }
        Err(_) => {
            let _ = crate::paths::tighten(&tmp);
        }
    }
    if let Err(e) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(path)
}

/// `text` (a JSON or JSONC config, possibly empty) with
/// `providers.<id>.settings.baseURL` set to `url`, keeping everything
/// else, comments included. A `baseUrl` or `base_url` spelling already
/// there is the one changed.
pub fn set_base_url_text(text: &str, id: &str, url: &str) -> Result<String> {
    set_setting_text(text, id, BASE_URL_KEYS, &json!(url))
}

/// `text` (a JSON or JSONC config, possibly empty) with
/// `providers.<id>.settings.<key>` set to `value`, where the key is the
/// spelling of `keys` already there, else the first; everything else kept,
/// comments included.
pub fn set_setting_text(text: &str, id: &str, keys: &[&str], value: &Value) -> Result<String> {
    let first = *keys.first().ok_or_else(|| anyhow!("no setting named"))?;
    let value_text = serde_json::to_string(value)?;
    let first_json = serde_json::to_string(first)?;
    if text.trim().is_empty() {
        let id_json = serde_json::to_string(id)?;
        return Ok(format!(
            "{{\n  \"providers\": {{{id_json}: {{\"settings\": {{{first_json}: {value_text}}}}}}}\n}}\n"
        ));
    }
    use crate::remote::settings::jsonc;
    let b = text.as_bytes();
    let top = jsonc::skip(b, 0);
    if b.get(top) != Some(&b'{') {
        anyhow::bail!("the config is not a JSON object");
    }
    let mut open = top;
    let path = ["providers", id, "settings"];
    let mut out = None;
    for (depth, key) in path.iter().enumerate() {
        match jsonc::member(text, open, key)? {
            Some((vs, _)) if b[vs] == b'{' => open = vs,
            Some(_) => anyhow::bail!("{:?} is not an object", path[..=depth].join(".")),
            None => {
                // The rest of the path, as one new member.
                let mut inner = format!("{{{first_json}: {value_text}}}");
                for k in path[depth + 1..].iter().rev() {
                    inner = format!("{{{}: {inner}}}", serde_json::to_string(k)?);
                }
                let member = format!("{}: {inner}", serde_json::to_string(key)?);
                out = Some(insert_member(text, open, &member));
                break;
            }
        }
    }
    let out = match out {
        Some(o) => o,
        None => {
            let found = keys
                .iter()
                .map(|k| jsonc::member(text, open, k))
                .collect::<Result<Vec<_>>>()?
                .into_iter()
                .flatten()
                .next();
            match found {
                Some((vs, ve)) => format!("{}{value_text}{}", &text[..vs], &text[ve..]),
                None => insert_member(text, open, &format!("{first_json}: {value_text}")),
            }
        }
    };
    // Only a change that reads back as intended is written.
    let back: Value = serde_json::from_str(&crate::config::strip_jsonc(&out))
        .map_err(|e| anyhow!("the edit would not parse: {e}"))?;
    let s = &back["providers"][id]["settings"];
    let got = keys.iter().find_map(|k| s.get(*k));
    if got != Some(value) {
        anyhow::bail!("the edit did not take");
    }
    Ok(out)
}

/// `text` with `member` added first in the object whose `{` is at `open`.
fn insert_member(text: &str, open: usize, member: &str) -> String {
    use crate::remote::settings::jsonc;
    let b = text.as_bytes();
    let empty = b.get(jsonc::skip(b, open + 1)) == Some(&b'}');
    let sep = if empty { "" } else { "," };
    let lead = if open == jsonc::skip(b, 0) {
        "\n  "
    } else {
        ""
    };
    format!(
        "{}{lead}{member}{sep}{}",
        &text[..open + 1],
        &text[open + 1..]
    )
}
