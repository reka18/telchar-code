//! Choosing a session's agent, model and effort from outside the TUI: what
//! ACP's `session/set_config_option` and a phone's `PUT
//! /v1/sessions/{id}/config` offer and accept (OpenCode's `configOptions`,
//! `parseModelSelection` and `selectVariant`). One place, so every owner
//! of a session takes the same values.
//!
//! A model is `provider/model`, with `#variant` for its effort; the effort
//! `default` is no variant.

use crate::agent;
use crate::config::{self, Config};
use std::collections::BTreeMap;

/// The effort value that selects no variant (OpenCode's
/// `DEFAULT_VARIANT_VALUE`).
pub const DEFAULT_VARIANT: &str = "default";

/// Why a selection was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    Model(String),
    Effort(String),
    Agent(String),
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::Model(v) => write!(f, "model not found: {v}"),
            Refused::Effort(v) => write!(f, "effort not found: {v}"),
            Refused::Agent(v) => write!(f, "agent not found: {v}"),
        }
    }
}

impl std::error::Error for Refused {}

/// The agents a session may run as (not subagents).
pub fn primary_agents(config: &Config) -> Vec<agent::Agent> {
    agent::list(config)
        .into_iter()
        .filter_map(|id| agent::resolve(config, &id))
        .filter(|a| a.mode != "subagent")
        .collect()
}

/// The agent `id`, when a session may run as it.
pub fn agent(config: &Config, id: &str) -> Result<agent::Agent, Refused> {
    agent::resolve(config, id)
        .filter(|a| a.mode != "subagent")
        .ok_or_else(|| Refused::Agent(id.to_string()))
}

/// Models worth offering, as `(spec, name)`: the configured default,
/// agents' models, every model listed under a provider, and the session's
/// own `current` (all without their `#variant`).
pub fn models(config: &Config, current: &str) -> Vec<(String, String)> {
    let mut specs: BTreeMap<String, String> = BTreeMap::new();
    for (pid, p) in &config.providers {
        for (mid, m) in &p.models {
            let name = m.name.clone().unwrap_or_else(|| mid.clone());
            specs.insert(format!("{pid}/{mid}"), format!("{pid}/{name}"));
        }
    }
    let extra = config
        .model
        .iter()
        .chain(config.agents.values().filter_map(|a| a.model.as_ref()))
        .map(String::as_str)
        .chain(std::iter::once(current))
        .map(|s| config::split_variant(s).0.to_string())
        .collect::<Vec<_>>();
    for spec in extra {
        specs.entry(spec.clone()).or_insert(spec);
    }
    specs.into_iter().collect()
}

/// The variants a `provider/model` offers (none when it does not resolve).
pub fn variants_of(config: &Config, base: &str) -> Vec<String> {
    config
        .resolve_model(base)
        .map(|m| m.variants)
        .unwrap_or_default()
}

/// The effort values a `provider/model` offers: its variants, and
/// [`DEFAULT_VARIANT`] (none when it has no variants).
pub fn efforts(config: &Config, base: &str) -> Vec<String> {
    let mut values = variants_of(config, base);
    if !values.is_empty() && !values.iter().any(|v| v == DEFAULT_VARIANT) {
        values.push(DEFAULT_VARIANT.into());
    }
    values
}

/// The effort selector's current value (OpenCode's `selectVariant`).
pub fn current_variant(variant: Option<&str>, variants: &[String]) -> String {
    match variant {
        None | Some(DEFAULT_VARIANT) => DEFAULT_VARIANT.into(),
        Some(v) if variants.iter().any(|x| x == v) => v.into(),
        _ if variants.iter().any(|x| x == DEFAULT_VARIANT) => DEFAULT_VARIANT.into(),
        _ => variants
            .first()
            .cloned()
            .unwrap_or_else(|| DEFAULT_VARIANT.into()),
    }
}

/// The spec a `model` selection picks (OpenCode's `parseModelSelection` and
/// `requireModel`): `provider/model`, `provider/model#variant`, or
/// `provider/model/variant` when no listed model has that whole id. Without
/// a variant, the current one is kept if the model is the same.
pub fn model(config: &Config, value: &str, current: &str) -> Result<String, Refused> {
    let listed = models(config, current);
    let is_listed = |spec: &str| listed.iter().any(|(v, _)| v == spec);
    let (base, variant) = match config::split_variant(value) {
        (base, Some(v)) => (base, Some(v)),
        _ if is_listed(value) => (value, None),
        _ => match value.rsplit_once('/') {
            Some((base, v))
                if is_listed(base) && variants_of(config, base).iter().any(|x| x == v) =>
            {
                (base, Some(v))
            }
            _ => (value, None),
        },
    };
    config
        .resolve_model(base)
        .map_err(|_| Refused::Model(value.to_string()))?;
    let variants = variants_of(config, base);
    let variant = match variant {
        Some(DEFAULT_VARIANT) => None,
        Some(v) if variants.iter().any(|x| x == v) => Some(v),
        Some(v) => return Err(Refused::Effort(v.to_string())),
        None => match config::split_variant(current) {
            (b, Some(v)) if b == base && variants.iter().any(|x| x == v) => Some(v),
            _ => None,
        },
    };
    Ok(match variant {
        Some(v) => format!("{base}#{v}"),
        None => base.to_string(),
    })
}

/// The spec running `current`'s model at effort `value` (`default`: no
/// variant).
pub fn effort(config: &Config, value: &str, current: &str) -> Result<String, Refused> {
    let base = config::split_variant(current).0;
    if value == DEFAULT_VARIANT {
        Ok(base.to_string())
    } else if variants_of(config, base).iter().any(|v| v == value) {
        Ok(format!("{base}#{value}"))
    } else {
        Err(Refused::Effort(value.to_string()))
    }
}

/// A requested change of agent, model and effort, and (D113) of the
/// permission mode, as a phone sends it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Change {
    pub agent: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// The permission mode as `session_status` names it (`build`, `plan`,
    /// `auto`, `acceptEdits`): see [`permission_mode`].
    pub permission_mode: Option<String>,
}

impl Change {
    pub fn is_empty(&self) -> bool {
        self.agent.is_none()
            && self.model.is_none()
            && self.effort.is_none()
            && self.permission_mode.is_none()
    }
}

/// Why an owner without permission modes (`telchar serve`, an editor over
/// ACP) refuses a change of mode.
pub const NO_MODES: &str =
    "this session's owner has no permission modes: only the terminal app's sessions do";

/// The permission mode a phone's change asks for (D113): one Telchar sets,
/// `build` (or Claude Code's `default`, `manual`), `plan`, `auto` or
/// `acceptEdits`. Claude Code's `bypassPermissions` and `dontAsk` are
/// refused: Telchar never sets them.
pub fn permission_mode(value: &str) -> Result<crate::permission_mode::Mode, String> {
    match value.trim() {
        v @ ("bypassPermissions" | "dontAsk") => Err(format!(
            "permission_mode {v} is one only Claude Code's own settings start in: Telchar never sets it; use build, plan, auto or acceptEdits"
        )),
        v => crate::permission_mode::Mode::parse(v).ok_or_else(|| {
            format!("unknown permission_mode {v:?}: use build, plan, auto or acceptEdits")
        }),
    }
}

/// `change` applied to a session running `agent` on `model`: the agent id
/// and model spec it runs on next, checked. The model comes first, then
/// the effort on whichever model that leaves.
pub fn apply(
    config: &Config,
    change: &Change,
    agent_id: &str,
    model_spec: &str,
) -> Result<(String, String), Refused> {
    let agent_id = match &change.agent {
        Some(a) => agent(config, a)?.id,
        None => agent_id.to_string(),
    };
    let mut spec = match &change.model {
        Some(m) => model(config, m, model_spec)?,
        None => model_spec.to_string(),
    };
    if let Some(e) = &change.effort {
        spec = effort(config, e, &spec)?;
    }
    Ok((agent_id, spec))
}

/// What a client shows to choose from, for a session on `agent` and
/// `model`: `{agent, model, effort, agents, models, efforts}`.
pub fn choices(config: &Config, agent_id: &str, model_spec: &str) -> serde_json::Value {
    let (base, variant) = config::split_variant(model_spec);
    let agents: Vec<serde_json::Value> = primary_agents(config)
        .into_iter()
        .map(|a| serde_json::json!({"id": a.id, "name": a.name, "description": a.description}))
        .collect();
    let models: Vec<serde_json::Value> = models(config, base)
        .into_iter()
        .map(|(id, name)| serde_json::json!({"id": id, "name": name}))
        .collect();
    let efforts = efforts(config, base);
    let effort =
        (!efforts.is_empty()).then(|| current_variant(variant, &variants_of(config, base)));
    serde_json::json!({"agent": agent_id, "model": base, "effort": effort,
        "agents": agents, "models": models, "efforts": efforts})
}
