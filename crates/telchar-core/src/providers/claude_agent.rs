//! Claude Agent: the user's own Claude Code as a provider (OpenCode's
//! `plugin/provider/claude-agent`; the runtime is
//! [`telchar_ai::claude_agent`]).
//!
//! Claude Code signs in one of two ways:
//!
//! - **A Claude Code token** (recommended): a one-year token from
//!   `claude setup-token`, saved in Telchar's `auth.json` (owner-only)
//!   and handed to Claude Code as `CLAUDE_CODE_OAUTH_TOKEN`. It works where
//!   the macOS keychain is locked, as over SSH, and can only make model
//!   requests. It is the one Claude Code credential Telchar keeps.
//! - **Claude Code's own login** (`claude auth login`), in the macOS
//!   keychain or Claude Code's own file: Telchar only checks it, never
//!   reads, stores or passes it.

use super::{Input, Route};
use crate::config::Cost;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::PathBuf;
use telchar_ai::claude_agent::catalog::{self, Catalog, State};
use telchar_ai::{Auth, Protocol, Variant};

pub const ID: &str = telchar_ai::claude_agent::ID;

/// The saved Claude Code token's entry in `auth.json`.
#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub token: String,
    /// When it was saved, in milliseconds since the epoch (it lasts a year
    /// from when `claude setup-token` made it, about then).
    pub created: u64,
}

/// The token saved in the auth file at `path`, if any.
pub fn token_in(path: &std::path::Path) -> Option<Token> {
    let e = crate::auth::entry_in(path, ID)?;
    if e["type"] != "token" {
        return None;
    }
    let token = e["token"].as_str().filter(|t| !t.is_empty())?.to_string();
    Some(Token {
        token,
        created: e["created"].as_u64().unwrap_or(0),
    })
}

/// Save a Claude Code token (checked first) in the auth file at `path`.
pub fn save_token_in(path: &std::path::Path, input: &str, now_ms: u64) -> anyhow::Result<Token> {
    let token = telchar_ai::claude_agent::token::validate(input).map_err(anyhow::Error::msg)?;
    crate::auth::set_entry_in(
        path,
        ID,
        json!({"type": "token", "token": token, "created": now_ms}),
    )?;
    Ok(Token {
        token,
        created: now_ms,
    })
}

/// Remove the saved token; false when there was none.
pub fn remove_token_in(path: &std::path::Path) -> anyhow::Result<bool> {
    if token_in(path).is_none() {
        return Ok(false);
    }
    crate::auth::remove_in(path, ID)
}

/// The saved token from the default auth file (the runtime's token
/// source, see [`telchar_ai::claude_agent::set_token_source`]).
pub fn saved_token() -> Option<String> {
    token_in(&crate::paths::auth_file()).map(|t| t.token)
}

/// Hand the saved token to Claude Code from now on.
pub fn use_saved_token() {
    telchar_ai::claude_agent::set_token_source(saved_token);
}

/// How the saved token stands, for the sign-in list: when it expires,
/// and a warning when that is close.
pub fn describe_token(t: &Token, now_ms: u64) -> String {
    use telchar_ai::claude_agent::token;
    let when = chrono::DateTime::from_timestamp_millis(token::expires(t.created) as i64)
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "in a year".into());
    if t.created == 0 {
        "Claude Code token".into()
    } else if token::expires(t.created) <= now_ms {
        format!("Claude Code token · expired {when}: make a new one")
    } else if token::expiring(t.created, now_ms) {
        format!("Claude Code token · expires {when}: make a new one soon")
    } else {
        format!("Claude Code token · until {when}")
    }
}

/// Where the provider keeps its records and model list (the runtime's
/// folder, in Telchar's data folder).
pub fn storage() -> PathBuf {
    crate::paths::data_dir().join(ID)
}

/// The saved model list.
pub fn catalog() -> Catalog {
    Catalog::load(&storage())
}

/// Requests run through Claude Code, so the route has no URL of its own;
/// a configured `baseURL` reaches Claude Code as `ANTHROPIC_BASE_URL`.
pub fn route(input: &Input) -> Route {
    Route {
        protocol: Protocol::ClaudeAgent,
        base_url: input.configured_url.unwrap_or_default().to_string(),
        auth: Auth::Default,
        api_key: None,
        headers: Vec::new(),
        model_id: None,
    }
}

/// Whether `claude` can be found.
pub fn available(env: &super::Env) -> bool {
    let mut vars = BTreeMap::new();
    for k in [telchar_ai::claude_agent::PATH_VAR, "PATH", "HOME"] {
        if let Some(v) = env(k) {
            vars.insert(k.to_string(), v);
        }
    }
    telchar_ai::claude_agent::which(&vars).is_some()
}

/// The `claude` Telchar uses with `env` (`$TELCHAR_CLAUDE_PATH`, `PATH`,
/// then `~/.local/bin/claude`), and where it was found (D114).
pub fn locate(env: &super::Env) -> Option<telchar_ai::claude_agent::Found> {
    let mut vars = BTreeMap::new();
    for k in [telchar_ai::claude_agent::PATH_VAR, "PATH", "HOME"] {
        if let Some(v) = env(k) {
            vars.insert(k.to_string(), v);
        }
    }
    telchar_ai::claude_agent::locate(&vars)
}

/// A model's effort variants, as Claude Code listed them.
pub fn variants(saved: &Catalog, model: &str) -> Vec<(String, Variant)> {
    saved
        .model(model)
        .map(|m| {
            m.efforts
                .iter()
                .map(|e| {
                    (
                        e.clone(),
                        Variant {
                            options: telchar_ai::Options::from_value(json!({"effort": e})),
                            ..Default::default()
                        },
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A model's price: none for a subscription, a custom base URL or a
/// gateway; else the catalog price of the model Claude Code resolves, at
/// the provider whose prices the login pays.
pub fn cost(saved: &Catalog, model: &str, models: &crate::catalog::Catalog) -> Option<Cost> {
    let m = saved.model(model)?;
    let Some(source) = &saved.price_source else {
        return Some(Cost::default());
    };
    let priced = catalog::price_ids(m)
        .iter()
        .find_map(|id| models.model(source, id))?;
    let c = priced.base_cost()?;
    Some(Cost {
        input: c.input,
        output: c.output,
        cache_read: c.cache.read,
        cache_write: c.cache.write,
    })
}

/// The connection Claude Code is given, from the provider's config.
pub fn connection(p: &crate::config::ProviderConfig) -> BTreeMap<String, String> {
    let headers: Vec<(String, String)> = p.headers.clone().into_iter().collect();
    telchar_ai::claude_agent::query::connection_env(
        p.settings.base_url.as_deref(),
        &headers,
        &p.body,
        p.settings.plugin.header_timeout,
        p.settings.plugin.chunk_timeout,
    )
}

/// Check Claude Code and save its models (`telchar auth login
/// claude-agent`, `telchar models claude-agent`).
pub async fn check(connection: &BTreeMap<String, String>) -> State {
    let registry = telchar_ai::claude_agent::Registry::new(
        telchar_ai::claude_agent::Io {
            storage: storage(),
            ..telchar_ai::claude_agent::Io::real()
        },
        Default::default(),
    );
    let state = registry.refresh(connection).await;
    record(&storage(), &state);
    state
}

/// The file whose presence says the last check found Claude Code signed
/// out (its model list is saved either way).
const SIGNED_OUT: &str = "signed-out";

/// Keep what a check found about the login: a signed-out Claude Code still
/// lists its models, so the saved list alone does not say it is signed in.
pub fn record(storage: &std::path::Path, state: &State) {
    let marker = storage.join(SIGNED_OUT);
    match state {
        State::Ready { probe, .. }
            if telchar_ai::claude_agent::probe::is_logged_in(&probe.account) =>
        {
            let _ = std::fs::remove_file(&marker);
        }
        State::Ready { .. } => {
            let _ = std::fs::create_dir_all(storage);
            let _ = std::fs::write(&marker, b"");
        }
        // Not installed or would not start: nothing new about the login.
        State::Missing | State::Failed(_) | State::Checking => {}
    }
}

/// Whether the saved state in `storage` says Claude Code is signed in: a
/// check listed its models and did not find it signed out.
pub fn signed_in_at(storage: &std::path::Path) -> bool {
    !storage.join(SIGNED_OUT).exists() && !Catalog::load(storage).models.is_empty()
}

/// Whether Claude Code can run models now without asking it: `claude` is
/// found and its last check found it signed in. Reads no credential.
pub fn signed_in(env: &super::Env) -> bool {
    available(env) && signed_in_at(&storage())
}

/// The models.dev entry of a Claude Code model (the model it resolves
/// to), for its release date: under the provider whose prices the login
/// pays, else Anthropic's.
pub fn catalog_model<'a>(
    saved: &Catalog,
    model: &str,
    models: &'a crate::catalog::Catalog,
) -> Option<&'a crate::catalog::Model> {
    let m = saved.model(model)?;
    let source = saved.price_source.as_deref().unwrap_or("anthropic");
    let mut ids = catalog::price_ids(m);
    // The catalog may list it only without its date (`claude-opus-4-5`).
    let undated: Vec<String> = ids
        .iter()
        .filter_map(|id| {
            let (head, date) = id.rsplit_once('-')?;
            (date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit())).then(|| head.to_string())
        })
        .collect();
    ids.extend(undated);
    [source, "anthropic"]
        .iter()
        .find_map(|p| ids.iter().find_map(|id| models.model(p, id)))
}

/// What `telchar auth login claude-agent` says after a check.
pub fn describe(state: &State) -> anyhow::Result<String> {
    if let Some(problem) = state.problem() {
        return Err(anyhow::anyhow!(problem));
    }
    let State::Ready { probe, .. } = state else {
        return Err(anyhow::anyhow!("Claude Code could not be checked"));
    };
    let n = probe
        .models
        .iter()
        .filter(|m| m["value"] != "default")
        .count();
    Ok(format!(
        "Claude Code {} is signed in; {n} models saved. Telchar stores no credential for it: Claude Code keeps its own login.",
        probe.version.as_deref().unwrap_or("(unknown version)")
    ))
}

/// Whether this run is read-only (D97's `--read-only`), which Claude
/// Code's own tools turn into its plan mode with only its reading tools.
pub fn read_only_run() -> bool {
    crate::permission::read_only()
}

/// Whether `config` runs Claude Code's own tools on `provider_id` (D96):
/// unless its `settings.tools` is `telchar`.
pub fn own_tools(config: &crate::config::Config, provider_id: &str) -> bool {
    config
        .providers
        .get(provider_id)
        .and_then(|p| p.settings.plugin.tools.as_deref())
        .map(str::trim)
        != Some(telchar_ai::claude_agent::TELCHAR_TOOLS)
}

/// Whether Telchar keeps offering a tool of its own when Claude Code runs
/// its own tools: only those Claude Code has no counterpart for (MCP
/// servers configured in Telchar, plugin tools, the local bus, the
/// automation and media tools), never Telchar's file, shell, search, web,
/// subagent, todo, skill or question tools.
pub fn kept_with_own_tools(name: &str) -> bool {
    match crate::tool::Tool::from_name(name) {
        Some(t) => t.is_bus(),
        None => name != crate::codemode::TOOL,
    }
}

/// Shows Claude Code's prompts as the session's own (D96): permission
/// requests through the session's asker (the terminal, a phone, or an ask
/// to a headless request's sender; a phone may answer "always" (D108),
/// another session never), questions through its questioner.
///
/// A front end keeps it registered for as long as it holds the session,
/// as Claude Code's background agents ask between turns too (D109). Then
/// it asks only where someone answers between turns (`between`: the
/// terminal UI, `serve`, an editor, `run`); anywhere else, and when the
/// asker found nobody to take it, the prompt is refused as nobody can
/// answer now, so the agent goes on (Q2).
pub struct SessionRelay {
    pub gate: crate::permission::Gate,
    pub questioner: Option<std::sync::Arc<dyn crate::question::Questioner>>,
    /// Set while the session runs a turn.
    pub turn: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Ask between turns as during them, rather than refuse.
    pub between: bool,
}

impl SessionRelay {
    /// Whether no turn of the session's runs now.
    fn between_turns(&self) -> bool {
        !self.turn.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// How a prompt Claude Code relays is headed: a background agent's names
/// it, a turn Claude Code started by itself says so (D109), any other says
/// it is Claude Code's.
pub fn heading(by: &telchar_ai::claude_agent::relay::By) -> String {
    by.heading()
        .unwrap_or_else(|| crate::permission::CLAUDE_CODE_ASKS.to_string())
}

/// Who a prompt Claude Code withdrew is said to be closed by (#203).
pub const WITHDRAWN_BY: &str = "Claude Code";

/// A race that Claude Code's withdrawal of the prompt (`cancel`, #203)
/// wins with `value`, so it closes wherever it shows. One that comes
/// after the prompt was answered, before the answer was sent, still wins
/// (#238): the answer is taken back, so whoever gave it says it was
/// withdrawn, and it isn't sent. One that couldn't be written to Claude
/// Code is taken back the same way, said as lost (#245).
fn withdrawn_race<T: Clone + Send + 'static>(
    cancel: Option<&telchar_ai::claude_agent::relay::Cancel>,
    value: T,
) -> crate::race::Race<T> {
    let race = crate::race::Race::new(false);
    if let Some(c) = cancel {
        let r = race.clone();
        c.on_cancel(move || {
            let by = crate::race::Answerer::withdrawn(WITHDRAWN_BY);
            if !r.settle(value, by.clone()) {
                r.revoke(by);
            }
        });
        // The answer was taken to be sent, but Claude Code's input had
        // closed (#245): taken back, as a withdrawal takes it, so whoever
        // gave it says it went nowhere.
        let r = race.clone();
        c.on_lost(move || {
            r.revoke(crate::race::Answerer::lost(WITHDRAWN_BY));
        });
    }
    race
}

/// Whether Claude Code withdrew the prompt `race` is for, before or after
/// it was answered.
fn withdrawn<T: Clone>(race: &crate::race::Race<T>) -> bool {
    race.revoked().is_some() || race.won().is_some_and(|(_, by)| by.is_withdrawn())
}

/// Settle `race` with the answer `value` that came back, unless it was
/// settled already (an asker that answers through the race does so
/// itself), so a withdrawal from now on takes this answer back and says
/// so wherever it was given. True unless Claude Code withdrew it.
fn claim<T: Clone>(race: &crate::race::Race<T>, value: &T) -> bool {
    race.settle(value.clone(), crate::race::Answerer::terminal());
    !withdrawn(race)
}

impl SessionRelay {
    /// Ask `ask`; `None` once Claude Code withdrew it (`cancel`).
    fn permission_racing(
        &self,
        ask: &telchar_ai::claude_agent::relay::Ask,
        cancel: Option<&telchar_ai::claude_agent::relay::Cancel>,
    ) -> Option<telchar_ai::claude_agent::relay::Answer> {
        use crate::permission::Reply;
        use telchar_ai::claude_agent::relay::Answer;
        let between = self.between_turns();
        if between && !self.between {
            return Some(Answer::Nobody);
        }
        if cancel.is_some_and(|c| c.is_cancelled()) {
            return None;
        }
        let asks = heading(&ask.by);
        // A plan to approve (D112): the plan after the first line, the
        // reason on it, and held once, not again as the resource.
        let plan = (ask.tool == "ExitPlanMode")
            .then(|| ask.title.strip_prefix("ExitPlanMode: "))
            .flatten();
        let (title, resources) = match (plan, &ask.reason) {
            (Some(p), r) => (
                crate::permission::plan_title(&asks, r.as_deref(), p),
                vec![ask.tool.clone()],
            ),
            (None, Some(r)) => (
                format!("{asks}{} ({r})", ask.title),
                vec![ask.title.clone()],
            ),
            (None, None) => (format!("{asks}{}", ask.title), vec![ask.title.clone()]),
        };
        let req = crate::permission::Request {
            action: ask.tool.clone(),
            resources,
            save: ask.save.clone(),
            title,
            access: None,
        };
        // A phone may answer this one "always" (D108).
        let relaying = crate::permission::relaying();
        // Saving a file tool's rule with no path: only a person may, so a
        // plugin's answer saves the other rules only (#301).
        let every_file = ask
            .saves_every_file()
            .then(crate::permission::saving_every_file);
        let marked = between.then(crate::permission::between_turns);
        let race = withdrawn_race(cancel, Reply::Reject(None));
        let reply = self.gate.ask_user_racing(&req, &race);
        let unseen = every_file.as_ref().is_some_and(|e| e.unseen());
        drop(marked);
        drop(every_file);
        drop(relaying);
        // Withdrawn: whatever came back answers nothing.
        if withdrawn(&race) {
            return None;
        }
        // A plugin's "always" or "for this session" (#301): Claude Code's
        // other rules are saved, a file tool's rule with no path never.
        // With nothing else to save, it is allowed once, and counts as
        // that.
        let keeps =
            unseen && !telchar_ai::claude_agent::relay::without_every_file(&ask.updates).is_empty();
        let reply = match reply? {
            Reply::Always(c) | Reply::Session(c) if unseen && !keeps => Reply::Once(c),
            r => r,
        };
        if !claim(&race, &reply) {
            return None;
        }
        let unseen = |a: Answer| {
            if keeps {
                Answer::Unseen(Box::new(a))
            } else {
                a
            }
        };
        Some(match reply {
            Reply::Once(c) => Answer::Once(c),
            Reply::Session(c) => unseen(Answer::Session(c)),
            Reply::Always(c) => unseen(Answer::Always(c)),
            // Shown to nobody, or nobody answered in time: not a person's
            // refusal, so the background agent goes on.
            Reply::Reject(Some(r))
                if (between || !ask.by.ours()) && crate::permission::nobody_answered(&r) =>
            {
                Answer::Nobody
            }
            Reply::Reject(f) => Answer::Deny(f),
        })
    }

    /// Ask `questions` for `by`; `None` once Claude Code withdrew them.
    fn questions_racing(
        &self,
        by: &telchar_ai::claude_agent::relay::By,
        questions: &[telchar_ai::claude_agent::relay::Question],
        cancel: Option<&telchar_ai::claude_agent::relay::Cancel>,
    ) -> Option<telchar_ai::claude_agent::relay::Asked> {
        use telchar_ai::claude_agent::relay::Asked;
        let between = self.between_turns();
        if between && !self.between {
            return Some(Asked::Nobody);
        }
        let Some(q) = self.questioner.as_ref() else {
            return Some(Asked::Nobody);
        };
        if cancel.is_some_and(|c| c.is_cancelled()) {
            return None;
        }
        let mut prompts: Vec<crate::question::Prompt> = questions
            .iter()
            .map(|x| crate::question::Prompt {
                question: x.question.clone(),
                header: x.header.clone(),
                options: x
                    .options
                    .iter()
                    .map(|(label, description)| crate::question::Choice {
                        label: label.clone(),
                        description: description.clone(),
                    })
                    .collect(),
                multiple: x.multiple,
            })
            .collect();
        // A background agent's questions, or those of a turn Claude Code
        // started by itself, say whose they are (D109).
        if let (Some(h), Some(first)) = (by.heading(), prompts.first_mut()) {
            first.question = format!("{h}{}", first.question);
        }
        let marked = between.then(crate::permission::between_turns);
        let race = withdrawn_race(cancel, None);
        let answer = q.ask_racing(&prompts, &race);
        drop(marked);
        if withdrawn(&race) {
            return None;
        }
        let answer = answer?;
        if !claim(&race, &answer) {
            return None;
        }
        Some(match answer {
            Some(a) => Asked::Answered(a),
            // A questioner says no answer the same way for a dismissal and
            // for nobody there in time; between turns, the agent goes on.
            None if between || !by.ours() => Asked::Nobody,
            None => Asked::Dismissed,
        })
    }
}

impl telchar_ai::claude_agent::relay::Relay for SessionRelay {
    fn permission(
        &self,
        ask: &telchar_ai::claude_agent::relay::Ask,
    ) -> telchar_ai::claude_agent::relay::Answer {
        self.permission_racing(ask, None)
            .unwrap_or(telchar_ai::claude_agent::relay::Answer::Nobody)
    }

    fn question(
        &self,
        questions: &[telchar_ai::claude_agent::relay::Question],
    ) -> Option<Vec<Vec<String>>> {
        match self.questions_for(&telchar_ai::claude_agent::relay::By::Turn, questions) {
            telchar_ai::claude_agent::relay::Asked::Answered(a) => Some(a),
            _ => None,
        }
    }

    fn questions_for(
        &self,
        by: &telchar_ai::claude_agent::relay::By,
        questions: &[telchar_ai::claude_agent::relay::Question],
    ) -> telchar_ai::claude_agent::relay::Asked {
        self.questions_racing(by, questions, None)
            .unwrap_or(telchar_ai::claude_agent::relay::Asked::Nobody)
    }

    fn permission_until(
        &self,
        ask: &telchar_ai::claude_agent::relay::Ask,
        cancel: &telchar_ai::claude_agent::relay::Cancel,
    ) -> Option<telchar_ai::claude_agent::relay::Answer> {
        self.permission_racing(ask, Some(cancel))
    }

    fn questions_until(
        &self,
        by: &telchar_ai::claude_agent::relay::By,
        questions: &[telchar_ai::claude_agent::relay::Question],
        cancel: &telchar_ai::claude_agent::relay::Cancel,
    ) -> Option<telchar_ai::claude_agent::relay::Asked> {
        self.questions_racing(by, questions, Some(cancel))
    }

    fn asks_questions(&self) -> bool {
        self.questioner.is_some()
    }
}

#[cfg(test)]
mod own_tools_tests {
    use super::*;

    fn config(v: serde_json::Value) -> crate::config::Config {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn claude_codes_own_tools_are_the_default_and_telchar_opts_out() {
        assert!(own_tools(&config(json!({})), ID));
        let c = config(json!({"providers": {"claude-agent": {"settings": {"tools": "claude"}}}}));
        assert!(own_tools(&c, ID));
        let c = config(json!({"providers": {"claude-agent": {"settings": {"tools": "telchar"}}}}));
        assert!(!own_tools(&c, ID));
        // Another provider's setting says nothing about this one.
        let c = config(json!({"providers": {"other": {"settings": {"tools": "telchar"}}}}));
        assert!(own_tools(&c, ID));
        assert!(!read_only_run());
    }

    #[test]
    fn only_tools_claude_code_lacks_are_kept() {
        for t in [
            "read",
            "write",
            "edit",
            "patch",
            "shell",
            "grep",
            "glob",
            "webfetch",
            "websearch",
            "subagent",
            "todowrite",
            "question",
            "skill",
            "lsp",
            crate::codemode::TOOL,
        ] {
            assert!(!kept_with_own_tools(t), "{t}");
        }
        for t in [
            "github_create_issue",
            "tailbus_msg_send",
            crate::tool::bus::SEND,
            // Claude Code has no artifacts of its own (D106).
            crate::artifact::TOOL,
        ] {
            assert!(kept_with_own_tools(t), "{t}");
        }
    }
}

#[cfg(test)]
mod lost_tests {
    use super::*;
    use crate::permission::Reply;
    use crate::race::Answerer;

    // #245: an answer taken to be sent that couldn't be written to Claude
    // Code (its input closed) is taken back, said as lost, and whoever
    // gave it hears so once; a withdrawal after that changes nothing. An
    // answer not given yet isn't taken back by it.
    #[test]
    fn an_answer_lost_on_its_way_is_taken_back() {
        let cancel = telchar_ai::claude_agent::relay::Cancel::default();
        let race = withdrawn_race(Some(&cancel), Reply::Reject(None));
        let heard = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let h = heard.clone();
        race.on_revoked(move |by| h.lock().unwrap().push(by.clone()));
        assert!(claim(&race, &Reply::Once(None)));
        cancel.lose();
        assert_eq!(race.revoked(), Some(Answerer::lost(WITHDRAWN_BY)));
        assert!(withdrawn(&race), "not used");
        cancel.lose();
        cancel.cancel();
        assert_eq!(*heard.lock().unwrap(), vec![Answerer::lost(WITHDRAWN_BY)]);
        assert_eq!(
            Answerer::lost(WITHDRAWN_BY).unsent_notice(),
            "Claude Code stopped before the answer reached it: nothing was answered."
        );

        let cancel = telchar_ai::claude_agent::relay::Cancel::default();
        let race = withdrawn_race(Some(&cancel), Reply::Reject(None));
        cancel.lose();
        assert_eq!(race.revoked(), None, "nothing given");
    }
}
