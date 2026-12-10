//! The permission modes in the interactive UI (D113, stage 1), through the
//! real binary in a pseudo-terminal: the header's label, Shift+Tab's
//! cycle on Telchar's own providers (Build and Plan, Auto skipped while
//! only Claude Code's own tools have it), `--permission-mode` and
//! `"permissionMode"`. Claude Code's route is covered with a scripted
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
    // No auto on Telchar's own providers yet: back to Build's agent.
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
    ui.wait_for("Back to build mode: auto mode is available only with Claude Code's own tools")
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
