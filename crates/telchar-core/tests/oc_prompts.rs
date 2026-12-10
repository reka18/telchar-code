//! Ports of OpenCode's model-lab prompt tests
//! (`packages/core/test/plugin/optimize.test.ts`, MIT) against
//! `prompt::base_named`, `prompt::model_name` and the session's system
//! prompt. Each test names the OpenCode test it ports; see
//! `crates/telchar-core/PARITY.md`.
//!
//! Adapted: OpenCode's prompts are plugins rewriting the first system
//! part; Telchar picks the base prompt itself (project instructions
//! follow it in the system prompt), and the prompts are rebranded.

use serde_json::json;
use std::sync::Arc;
use telchar_core::config::{Config, Loaded};
use telchar_core::permission::{Fixed, Reply};
use telchar_core::prompt;
use telchar_core::session::{Options, Session};

const TOOLS: [&str; 7] = ["shell", "read", "grep", "glob", "edit", "write", "patch"];

const SYSTEM: &str = include_str!("../src/prompt/system.txt");
const GPT: &str = include_str!("../src/prompt/gpt.txt");
const ASTRA: &str = include_str!("../src/prompt/gpt-astra.txt");
const KIMI: &str = include_str!("../src/prompt/kimi.txt");
const TRINITY: &str = include_str!("../src/prompt/trinity.txt");
const META: &str = include_str!("../src/prompt/meta.txt");
const ANTHROPIC: &str = include_str!("../src/prompt/anthropic.txt");

/// A base prompt with what every base prompt ends with for `tools` (the
/// guidance on separate checkouts and signed commits when the shell is
/// offered, and on briefs and attachments when a file can be read).
fn guided(base: String, tools: &[&str]) -> String {
    match prompt::guidance(tools) {
        Some(g) => format!("{}\n\n{g}", base.trim_end()),
        None => base,
    }
}

fn plain(t: &str) -> String {
    prompt::render(t, &TOOLS)
}

fn render(t: &str) -> String {
    guided(plain(t), &TOOLS)
}

/// The general prompt for the model named `name`.
fn system(name: &str) -> String {
    SYSTEM.replace("{{MODEL_NAME}}", name)
}

fn appended(name: &str) -> String {
    guided(
        format!(
            "{}\n\n{}",
            plain(&system(name)),
            plain(ANTHROPIC).trim_end()
        ),
        &TOOLS,
    )
}

/// "selects model-lab prompts through session context hooks": the prompt
/// each model id gets.
#[test]
fn oc_prompt_selects_model_lab_prompts_by_model_id() {
    let meta = render(&META.replace("{{MODEL_NAME}}", "Muse Spark"));
    let cases: [(&str, String); 13] = [
        ("gpt-5", render(GPT)),
        ("gpt-4.1", render(GPT)),
        ("o3", render(&system("o3"))),
        ("gpt-5-codex", render(GPT)),
        ("gpt-6", render(GPT)),
        ("gpt-6-astra", render(ASTRA)),
        ("gpt-5-astra", render(ASTRA)),
        ("gemini-2.5-pro", render(&system("gemini-2.5-pro"))),
        ("claude-sonnet-4", appended("claude-sonnet-4")),
        ("kimi-k2", render(KIMI)),
        ("trinity", render(TRINITY)),
        ("meta/muse-spark-1.1", meta),
        ("llama-3.3", render(&system("llama-3.3"))),
    ];
    for (id, want) in cases {
        let name = if id.contains("muse") {
            "Muse Spark"
        } else {
            id
        };
        assert_eq!(prompt::base_named(id, name, &TOOLS), want, "{id}");
    }
}

/// "renders the OpenAI prompt without changing tools or project
/// instructions": the tool guidance is filled in for the tools offered.
#[test]
fn oc_prompt_renders_the_openai_prompt_with_tool_guidance() {
    let p = prompt::base_named("gpt-5", "gpt-5", &TOOLS);
    assert_eq!(p, render(GPT));
    assert!(!p.contains("${"), "no placeholder left");
    assert!(p.contains("Use the edit tool for targeted changes"));
    assert!(!prompt::base_named("gpt-5", "gpt-5", &["read"]).contains("edit tool"));
}

/// "appends the Anthropic prompt to the baseline without changing tools or
/// project instructions"
#[test]
fn oc_prompt_appends_the_anthropic_prompt_to_the_baseline() {
    let p = prompt::base_named("claude-sonnet-4", "Claude Sonnet 4", &TOOLS);
    assert!(p.starts_with(&plain(&system("Claude Sonnet 4"))));
    assert_eq!(p, appended("Claude Sonnet 4"));
}

/// Regression (a Qwen fine-tune said it was Claude): the general prompt
/// names the model, by its configured or catalog name, else its id; the
/// family prompts that name it already (Meta's) don't get it twice, and
/// no placeholder is left anywhere.
#[test]
fn the_general_prompt_says_which_model_it_is() {
    let c: Config = serde_json::from_value(json!({
        "providers": {"test": {"protocol": "openai-chat", "settings": {"baseURL": "http://127.0.0.1:9/v1"},
            "models": {"qwen-ft": {"name": "Qwen Fine-tune"}}}}
    }))
    .unwrap();
    let named = prompt::model_name(&c, "test/qwen-ft#none");
    assert_eq!(named, "Qwen Fine-tune");
    let p = prompt::base_named("qwen-ft", &named, &TOOLS);
    assert!(
        p.lines()
            .next()
            .unwrap()
            .ends_with("You are powered by Qwen Fine-tune."),
        "{p}"
    );
    assert_eq!(prompt::model_name(&c, "test/other"), "other");
    assert!(prompt::base_named("other", "other", &TOOLS).contains("You are powered by other."));
    for id in [
        "gpt-5",
        "gpt-6-astra",
        "kimi-k2",
        "trinity",
        "muse-spark",
        "claude-x",
        "qwen",
        "",
    ] {
        let p = prompt::base_named(id, "Some Name", &TOOLS);
        assert!(!p.contains("{{"), "{id}: {p}");
        assert!(p.matches("You are powered by").count() <= 1, "{id}");
    }
    // The same name gives the same prompt: the prefix stays put.
    assert_eq!(
        prompt::base_named("qwen", "Qwen", &TOOLS),
        prompt::base_named("qwen", "Qwen", &TOOLS)
    );
}

/// "uses catalog names in Meta prompts for Muse model IDs": the model's
/// name (from config here, as from the catalog) fills `{{MODEL_NAME}}`.
#[test]
fn oc_prompt_uses_model_names_in_meta_prompts_for_muse_models() {
    let cases = [
        ("meta/muse-spark-preview", "Muse Spark Preview"),
        ("muse-spark-1.2", "Muse Spark 1.2"),
        ("meta/muse-glimmer-30b", "Muse Glimmer 30B"),
        ("muse-glimmer-30b", "Muse Glimmer"),
    ];
    let models: serde_json::Map<String, serde_json::Value> = cases
        .iter()
        .map(|(id, name)| (id.to_string(), json!({ "name": name })))
        .collect();
    let c: Config = serde_json::from_value(json!({
        "providers": {"test": {"protocol": "openai-chat", "settings": {"baseURL": "http://127.0.0.1:9/v1"}, "models": models}}
    }))
    .unwrap();
    for (id, name) in cases {
        let named = prompt::model_name(&c, &format!("test/{id}"));
        assert_eq!(named, name);
        let p = prompt::base_named(id, &named, &TOOLS);
        assert_eq!(p, render(&META.replace("{{MODEL_NAME}}", name)), "{id}");
        assert!(!p.contains("{{MODEL_NAME}}"));
    }
    assert_eq!(
        prompt::model_name(&c, "test/unknown-muse"),
        "unknown-muse",
        "a model without a name is named by its id"
    );
}

fn session(config: serde_json::Value, agent: Option<&str>) -> Session {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut v = json!({
        "snapshots": false,
        "providers": {"test": {"protocol": "openai-chat", "settings": {"baseURL": "http://127.0.0.1:9/v1", "apiKey": "x"}}},
    });
    for (k, val) in config.as_object().unwrap() {
        v[k] = val.clone();
    }
    let loaded = Loaded {
        config: serde_json::from_value(v).unwrap(),
        files: vec![],
        root: root.clone(),
        ..Default::default()
    };
    let opts = Options {
        agent: agent.map(String::from),
        model: None,
        resume: None,
        title: Some("t".into()),
        parent: None,
        id: None,
        questioner: None,
        mcp: None,
    };
    Session::new(
        &loaded,
        root,
        opts,
        Arc::new(Fixed(Reply::Once(None))),
        None,
    )
    .unwrap()
}

/// "preserves tools and an explicit agent system prompt by default": an
/// agent's own prompt is used whatever the model.
#[test]
fn oc_prompt_preserves_an_explicit_agent_system_prompt() {
    let s = session(
        json!({"model": "test/gpt-5", "agents": {"build": {"system": "Custom agent prompt"}}}),
        None,
    );
    assert!(s.system.starts_with("Custom agent prompt"), "{}", s.system);
    assert!(!s
        .system
        .contains("running in Telchar, a coding agent harness"));
    let names: Vec<&str> = s.tools.iter().map(|t| t.name()).collect();
    assert!(names.contains(&"shell") && names.contains(&"read"));
    // Every agent with the shell is told where separate checkouts go.
    assert!(
        s.system
            .contains("git worktree add <repo>/.worktrees/<name> <ref>"),
        "{}",
        s.system
    );
}

/// A custom agent of its own (not `build` given a prompt) gets the
/// checkout guidance after its prompt; one without the shell does not.
#[test]
fn a_custom_agent_with_its_own_prompt_gets_the_checkout_guidance() {
    let s = session(
        json!({"model": "test/m", "agents": {"stacker": {"system": "You stack branches.", "mode": "primary"}}}),
        Some("stacker"),
    );
    assert!(
        s.system
            .starts_with("You stack branches.\n\n# Separate checkouts"),
        "{}",
        s.system
    );
    assert!(s
        .system
        .contains("Never `cd` or `git -C` into folders outside the project."));
    let s = session(
        json!({"model": "test/m", "agents": {"reader": {"system": "You only read.", "mode": "primary", "permissions": [{"action": "shell", "resource": "*", "effect": "deny"}]}}}),
        Some("reader"),
    );
    assert!(!s.system.contains("# Separate checkouts"), "{}", s.system);
}

/// "preserves tools for model aliases and catalog-ID prompt selection by
/// default": the prompt follows the model's id in config, not the API
/// model it stands for.
#[test]
fn oc_prompt_selects_by_the_configured_model_id_not_the_api_model() {
    // The prompt each id gets, rendered for the session's own tools.
    // The general prompt names the model: here by its id (no name set).
    let gpt = |t: &[&str], _: &str| guided(prompt::render(GPT, t), t);
    let astra = |t: &[&str], _: &str| guided(prompt::render(ASTRA, t), t);
    let default = |t: &[&str], id: &str| guided(prompt::render(&system(id), t), t);
    let claude = |t: &[&str], id: &str| {
        guided(
            format!(
                "{}\n\n{}",
                prompt::render(&system(id), t),
                prompt::render(ANTHROPIC, t).trim_end()
            ),
            t,
        )
    };
    type Pick<'a> = &'a dyn Fn(&[&str], &str) -> String;
    // OpenCode's family cases set a catalog family Telchar does not read;
    // the id alone picks the default prompt, as there.
    let cases: [(&str, &str, Pick); 10] = [
        ("gpt-5-alias", "custom-model", &gpt),
        ("gpt-6-alias", "custom-model", &gpt),
        ("gpt-5-astra-alias", "custom-model", &astra),
        ("openai-alias", "GPT-5", &default),
        ("codex-family-alias", "custom-deployment", &default),
        ("astra-api-alias", "gpt-6-astra", &default),
        ("astra-family-alias", "custom-deployment", &default),
        ("claude-catalog-alias", "custom-model", &claude),
        ("anthropic-api-alias", "Claude-Opus-4-8", &default),
        ("anthropic-family-alias", "custom-deployment", &default),
    ];
    for (id, api, want) in cases {
        let s = session(
            json!({
                "model": format!("test/{id}"),
                "providers": {"test": {"protocol": "openai-chat", "settings": {"baseURL": "http://127.0.0.1:9/v1", "apiKey": "x"}, "models": {id: {"id": api}}}}
            }),
            None,
        );
        let names: Vec<&str> = s.tools.iter().map(|t| t.name()).collect();
        assert!(s.system.starts_with(&want(&names, id)), "{id}");
        assert_eq!(
            s.model.model_id, api,
            "{id}: requests still name the API model"
        );
    }
}
