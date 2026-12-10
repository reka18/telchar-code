//! Accept edits on Telchar's own tools (D113, decided 2026-12-10), end to
//! end through a scripted model with `edit: ask` configured: the session's
//! own write runs without asking, a subagent's too (it inherits the
//! session's mode), and with the mode off the same write is asked about
//! (refused here, so nothing is written).

mod scripted;

use scripted::*;
use serde_json::json;
use telchar_core::permission::Reply;
use telchar_core::permission_mode::Mode;

async fn world() -> T {
    start(Setup {
        extra: json!({"permissions": [{"action": "edit", "resource": "*", "effect": "ask"}]}),
        reply: Reply::Reject(None),
        ..Default::default()
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn accept_edits_lifts_the_blanket_edit_ask_for_the_session() {
    for on in [true, false] {
        let mut t = world().await;
        if on {
            t.s.set_permission_mode(Some(Mode::AcceptEdits)).unwrap();
        }
        t.push([
            call(
                "w1",
                "write",
                json!({"path": "notes.txt", "content": "hello"}),
            ),
            text("written"),
        ]);
        t.prompt("write it").await.unwrap();
        assert_eq!(t.path("notes.txt").exists(), on, "accept edits {on}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_inherits_accept_edits() {
    for on in [true, false] {
        let mut t = world().await;
        if on {
            t.s.set_permission_mode(Some(Mode::AcceptEdits)).unwrap();
        }
        t.push([
            call(
                "s1",
                "subagent",
                json!({"agent": "general", "description": "Write notes", "prompt": "Write notes.txt"}),
            ),
            call("w1", "write", json!({"path": "child.txt", "content": "hi"})),
            text("child done"),
            text("parent done"),
        ]);
        t.prompt("delegate").await.unwrap();
        assert_eq!(t.path("child.txt").exists(), on, "accept edits {on}");
    }
}
