//! The permission modes in the interactive UI (D113), through the real
//! binary in a pseudo-terminal: the header's label, Shift+Tab's cycle on
//! Telchar's own providers (Build and Plan, and Auto once a classifier
//! model is set), `--permission-mode` and `"permissionMode"`, and
//! `telchar auto-mode`. Claude Code's route is covered with a scripted
//! `claude` in telchar-core's `claude_agent_permission_mode` tests.

use crate::harness::Env;
use crate::model::{Model, Script};
use crate::tui::Ui;
use serde_json::json;

const SHIFT_TAB: &[u8] = b"\x1b[Z";

async fn world(extra: serde_json::Value) -> (Env, Model) {
    let e = Env::new();
    let m = Model::start(Script::new()).await;
    e.config(&m.url, extra);
    (e, m)
}

#[tokio::test(flavor = "multi_thread")]
async fn shift_tab_cycles_build_and_plan_and_skips_auto_here() {
    let (e, _m) = world(json!({})).await;
    let Some(mut ui) = Ui::start(&e, "") else {
        return;
    };
    ui.wait_on_screen("⏸ build mode on (shift+tab to cycle)")
        .await;
    ui.send(SHIFT_TAB).await;
    // Plan is the plan agent.
    ui.wait_on_screen("Plan · fake/m · ⏸ plan mode on").await;
    ui.send(SHIFT_TAB).await;
    // No classifier model for this provider: Auto is skipped, back to
    // Build's agent.
    ui.wait_on_screen("Build · fake/m · ⏸ build mode on").await;
    assert!(!ui.term.screen().contents().contains("auto mode on"));
    // Tab onto plan is Plan mode too, and off it Build again.
    ui.send(b"\t").await;
    ui.wait_on_screen("⏸ plan mode on").await;
    ui.send(b"\t").await;
    ui.wait_on_screen("⏸ build mode on").await;
    ui.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn plan_goes_back_to_your_own_agent() {
    let (e, _m) = world(json!({
        "agents": {"reviewer": {"mode": "primary", "description": "Reviews", "system": "Review."}}
    }))
    .await;
    let Some(mut ui) = Ui::start(&e, "--agent reviewer") else {
        return;
    };
    ui.wait_on_screen("⏸ reviewer mode on").await;
    ui.send(SHIFT_TAB).await;
    ui.wait_on_screen("⏸ plan mode on").await;
    ui.send(SHIFT_TAB).await;
    ui.wait_on_screen("reviewer · fake/m · ⏸ reviewer mode on")
        .await;
    ui.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn accept_edits_starts_from_the_flag_and_shift_tab_goes_to_plan() {
    let (e, _m) = world(json!({})).await;
    let Some(mut ui) = Ui::start(&e, "--permission-mode acceptEdits") else {
        return;
    };
    ui.wait_on_screen("⏵⏵ accept edits on (shift+tab to cycle)")
        .await;
    ui.send(SHIFT_TAB).await;
    ui.wait_on_screen("⏸ plan mode on").await;
    ui.send(SHIFT_TAB).await;
    // Accept edits isn't in the cycle.
    ui.wait_on_screen("⏸ build mode on").await;
    ui.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_from_the_flag_starts_in_build_saying_why() {
    let (e, _m) = world(json!({})).await;
    let Some(mut ui) = Ui::start(&e, "--permission-mode auto") else {
        return;
    };
    ui.wait_for("Back to build mode: auto mode needs a classifier model")
        .await;
    ui.wait_on_screen("⏸ build mode on").await;
    ui.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_global_config_sets_the_starting_mode_and_the_flag_wins() {
    let (e, _m) = world(json!({"permissionMode": "plan"})).await;
    let Some(mut ui) = Ui::start(&e, "") else {
        return;
    };
    ui.wait_on_screen("Plan · fake/m · ⏸ plan mode on").await;
    ui.quit().await;
    let Some(mut ui) = Ui::start(&e, "--permission-mode default") else {
        return;
    };
    ui.wait_on_screen("Build · fake/m · ⏸ build mode on").await;
    ui.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mode_that_isnt_one_is_refused() {
    let (e, _m) = world(json!({"permissionMode": "yolo"})).await;
    let out = e.run(&["--permission-mode", "bypassPermissions"]).await;
    assert_ne!(out.code, Some(0));
    assert!(
        out.both().contains("unknown permission mode"),
        "{}",
        out.both()
    );
    // A config value that isn't a mode: said, and Build.
    let Some(mut ui) = Ui::start(&e, "") else {
        return;
    };
    ui.wait_for("permissionMode in telchar.json: unknown permission mode")
        .await;
    ui.wait_on_screen("⏸ build mode on").await;
    ui.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn with_a_classifier_model_shift_tab_reaches_auto() {
    let (e, _m) = world(json!({"autoMode": {"model": "fake/m"}})).await;
    let Some(mut ui) = Ui::start(&e, "") else {
        return;
    };
    ui.wait_on_screen("⏸ build mode on (shift+tab to cycle)")
        .await;
    ui.send(SHIFT_TAB).await;
    ui.wait_on_screen("⏸ plan mode on").await;
    ui.send(SHIFT_TAB).await;
    ui.wait_on_screen("Build · fake/m · ⏵⏵ auto mode on").await;
    ui.send(SHIFT_TAB).await;
    ui.wait_on_screen("⏸ build mode on").await;
    ui.quit().await;
    // And from the flag.
    let Some(mut ui) = Ui::start(&e, "--permission-mode auto") else {
        return;
    };
    ui.wait_on_screen("⏵⏵ auto mode on").await;
    ui.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_mode_disabled_in_the_global_config_is_skipped() {
    let (e, _m) = world(json!({"autoMode": {"model": "fake/m", "disable": true}})).await;
    let Some(mut ui) = Ui::start(&e, "--permission-mode auto") else {
        return;
    };
    ui.wait_for("Back to build mode: auto mode is turned off")
        .await;
    ui.wait_on_screen("⏸ build mode on").await;
    ui.quit().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_mode_prints_the_defaults_and_the_global_lists() {
    let (e, _m) =
        world(json!({"autoMode": {"soft_deny": ["Mine: no deploys", "$defaults"]}})).await;
    let out = e.run(&["auto-mode", "defaults"]).await;
    let v: serde_json::Value = serde_json::from_str(&out.stdout).unwrap();
    for k in ["environment", "allow", "soft_deny", "hard_deny"] {
        assert!(v[k].as_array().is_some_and(|a| !a.is_empty()), "{k}: {v}");
    }
    let defaults = v["soft_deny"].as_array().unwrap().len();
    // A per-repo file's autoMode is ignored, with a warning.
    let repo = e
        .config_dir
        .join(telchar_core::per_repo::DIR)
        .join("here.json");
    std::fs::create_dir_all(repo.parent().unwrap()).unwrap();
    std::fs::write(
        &repo,
        json!({"path": e.project, "autoMode": {"soft_deny": []}}).to_string(),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&repo, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    let out = e.run(&["auto-mode", "config"]).await;
    let v: serde_json::Value = serde_json::from_str(&out.stdout).unwrap();
    let soft = v["soft_deny"].as_array().unwrap();
    assert_eq!(soft[0], "Mine: no deploys");
    assert_eq!(soft.len(), 1 + defaults);
    assert!(
        out.stderr.contains("autoMode is read only from the global"),
        "{}",
        out.stderr
    );
}

// #370: Shift+Tab into Plan mid-turn waits for the turn's end (D43), and
// is the user's choice then: the session records the plan agent.
#[tokio::test(flavor = "multi_thread")]
async fn plan_chosen_mid_turn_is_recorded_at_its_end() {
    use crate::model::{Reply, M};
    let e = Env::new();
    let m = Model::start(
        Script::new()
            .titled("T")
            .then(
                "wait",
                M::tools().and(M::prompt("wait a bit")).and(M::step(0)),
                Reply::call(
                    "shell",
                    json!({"command": "sleep 2", "description": "wait"}),
                ),
            )
            .then(
                "done",
                M::tools().and(M::prompt("wait a bit")).and(M::step(1)),
                Reply::text("Waited fine."),
            ),
    )
    .await;
    e.config(
        &m.url,
        json!({"permissions": [{"action": "shell", "resource": "*", "effect": "allow"}]}),
    );
    let Some(mut ui) = Ui::start(&e, "--prompt 'wait a bit'") else {
        return;
    };
    ui.wait_for("Running a command").await;
    ui.send(SHIFT_TAB).await;
    ui.wait_on_screen("plan").await;
    ui.wait_for("Waited fine.").await;
    ui.wait_idle().await;
    // The plan agent is in the header once the turn is over.
    ui.wait_on_screen("Plan · fake/m · ⏸ plan mode on").await;
    ui.quit().await;
    let list = e.store().list(None, false).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].agent, "plan");
}
