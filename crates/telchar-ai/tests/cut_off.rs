//! A response stream that breaks part way (#525), per protocol, over a
//! real connection to a scripted server: only a tool call the provider's
//! stream marked complete is in what's kept, never one whose arguments were
//! still arriving (even when what came so far parses), and
//! [`Progress::kept`] says whether the request may be sent again.

use serde_json::{json, Value};
use telchar_ai::bedrock::{HeaderValue, Message as Frame};
use telchar_ai::wait;
use telchar_ai::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// A server that answers one request with `body`, announced longer than it
/// is, and then closes the connection: the stream breaks after `body`.
/// With `complete`, the body is announced at its length and ends cleanly.
async fn serve(content_type: &'static str, body: Vec<u8>, complete: bool) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        let Ok((mut s, _)) = l.accept().await else {
            return;
        };
        let mut buf = Vec::new();
        let mut chunk = vec![0u8; 65536];
        loop {
            let n = s.read(&mut chunk).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            let text = String::from_utf8_lossy(&buf);
            if let Some(i) = text.find("\r\n\r\n") {
                let len = text[..i]
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|v| v.trim().parse::<usize>().unwrap())
                    })
                    .unwrap_or(0);
                if buf.len() >= i + 4 + len {
                    break;
                }
            }
        }
        let announced = if complete {
            body.len()
        } else {
            body.len() + 4096
        };
        let head = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\ncontent-length: {announced}\r\nconnection: close\r\n\r\n"
        );
        let _ = s.write_all(head.as_bytes()).await;
        let _ = s.write_all(&body).await;
        let _ = s.flush().await;
        // Dropped here: the connection closes mid-body.
    });
    format!("http://{addr}")
}

fn sse(events: &[Value]) -> Vec<u8> {
    events
        .iter()
        .map(|e| format!("data: {e}\n\n"))
        .collect::<String>()
        .into_bytes()
}

fn request() -> Request {
    Request {
        model: "m".into(),
        messages: vec![Message::user("read a and b")],
        tools: vec![ToolSpec {
            name: "read".into(),
            description: "Read a file.".into(),
            parameters: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
            freeform: None,
        }],
        ..Default::default()
    }
}

async fn run(protocol: Protocol, content_type: &'static str, body: Vec<u8>) -> Failure {
    let base = serve(content_type, body, false).await;
    let p = Provider {
        protocol,
        base_url: base,
        api_key: Some("x".into()),
        ..Default::default()
    };
    let s = p
        .stream(&reqwest::Client::new(), &request())
        .await
        .expect("headers");
    let r = tokio::time::timeout(std::time::Duration::from_secs(10), assemble(s, |_| {}))
        .await
        .expect("the stream ends when the connection does");
    r.expect_err("the stream broke")
}

fn calls(f: &Failure) -> Vec<(String, Value)> {
    f.partial
        .as_ref()
        .map(|p| {
            p.tool_calls()
                .into_iter()
                .map(|(id, _, input)| (id.to_string(), input.clone()))
                .collect()
        })
        .unwrap_or_default()
}

// ---- Anthropic Messages ------------------------------------------------------

fn anth_start() -> Value {
    json!({"type": "message_start", "message": {"id": "msg", "usage": {"input_tokens": 3, "output_tokens": 0}}})
}

fn anth_tool(i: u64, id: &str, json: &str, stop: bool) -> Vec<Value> {
    let mut v = vec![
        json!({"type": "content_block_start", "index": i, "content_block": {"type": "tool_use", "id": id, "name": "read", "input": {}}}),
        json!({"type": "content_block_delta", "index": i, "delta": {"type": "input_json_delta", "partial_json": json}}),
    ];
    if stop {
        v.push(json!({"type": "content_block_stop", "index": i}));
    }
    v
}

#[tokio::test]
async fn anthropic_keeps_the_call_whose_block_stopped_and_never_the_one_still_streaming() {
    let mut events = vec![
        anth_start(),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Reading."}}),
        json!({"type": "content_block_stop", "index": 0}),
    ];
    events.extend(anth_tool(1, "t1", "{\"path\":\"a\"}", true));
    // Its arguments parse, but its block never stopped.
    events.extend(anth_tool(2, "t2", "{\"path\":\"b\"}", false));
    let f = run(
        Protocol::AnthropicMessages,
        "text/event-stream",
        sse(&events),
    )
    .await;
    assert!(f.error.breaks_stream(), "{:?}", f.error);
    assert_eq!(calls(&f), [("t1".to_string(), json!({"path": "a"}))]);
    assert!(f.progress.kept());
    assert!(f.progress.completed);
    let parts = cut_off(f.partial.unwrap().parts, &f.progress);
    assert_eq!(parts.len(), 2, "{parts:?}");
    assert!(matches!(&parts[0], Part::Text(t) if t.as_str() == "Reading."));
}

#[tokio::test]
async fn anthropic_a_call_still_streaming_alone_is_not_kept() {
    let mut events = vec![anth_start()];
    events.extend(anth_tool(0, "t1", "{\"path\":\"a\"}", false));
    let f = run(
        Protocol::AnthropicMessages,
        "text/event-stream",
        sse(&events),
    )
    .await;
    assert!(calls(&f).is_empty());
    // Nothing completed: the request may be sent again.
    assert!(!f.progress.kept());
}

#[tokio::test]
async fn anthropic_text_started_without_thinking_is_not_kept_but_after_thinking_it_is() {
    let text = |i: u64| {
        vec![
            json!({"type": "content_block_start", "index": i, "content_block": {"type": "text", "text": ""}}),
            json!({"type": "content_block_delta", "index": i, "delta": {"type": "text_delta", "text": "Half"}}),
        ]
    };
    let mut events = vec![anth_start()];
    events.extend(text(0));
    let f = run(
        Protocol::AnthropicMessages,
        "text/event-stream",
        sse(&events),
    )
    .await;
    assert!(!f.progress.kept(), "{:?}", f.progress);

    let mut events = vec![
        anth_start(),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": ""}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "plan"}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "sig1"}}),
        json!({"type": "content_block_stop", "index": 0}),
    ];
    // Thinking alone completed: sent again.
    let f = run(
        Protocol::AnthropicMessages,
        "text/event-stream",
        sse(&events),
    )
    .await;
    assert!(f.progress.thought && !f.progress.kept());
    events.extend(text(1));
    let f = run(
        Protocol::AnthropicMessages,
        "text/event-stream",
        sse(&events),
    )
    .await;
    assert!(f.progress.kept(), "text started after thinking completed");
    assert!(!f.progress.completed);
}

#[tokio::test]
async fn anthropic_thinking_cut_off_after_a_call_is_left_out_and_the_signed_one_kept() {
    let mut events = vec![
        anth_start(),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": ""}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "first"}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "sig1"}}),
        json!({"type": "content_block_stop", "index": 0}),
    ];
    events.extend(anth_tool(1, "t1", "{\"path\":\"a\"}", true));
    events.extend([
        json!({"type": "content_block_start", "index": 2, "content_block": {"type": "thinking", "thinking": ""}}),
        json!({"type": "content_block_delta", "index": 2, "delta": {"type": "thinking_delta", "thinking": "second, cut"}}),
    ]);
    let f = run(
        Protocol::AnthropicMessages,
        "text/event-stream",
        sse(&events),
    )
    .await;
    assert!(f.progress.kept() && f.progress.reasoning_cut);
    let partial = f.partial.unwrap().parts;
    assert_eq!(partial.len(), 3, "the cut thinking is in what was shown");
    let kept = cut_off(partial, &f.progress);
    assert_eq!(kept.len(), 2, "{kept:?}");
    match &kept[0] {
        Part::Reasoning(r) => {
            assert_eq!(r.text, "first");
            assert_eq!(
                r.meta.as_ref().and_then(|m| m.signature.as_deref()),
                Some("sig1")
            );
        }
        p => panic!("{p:?}"),
    }
    assert!(matches!(&kept[1], Part::ToolCall { id, .. } if id == "t1"));
}

#[tokio::test]
async fn anthropic_an_overloaded_error_mid_stream_breaks_it() {
    let mut events = vec![anth_start()];
    events.extend(anth_tool(0, "t1", "{\"path\":\"a\"}", true));
    events.push(
        json!({"type": "error", "error": {"type": "overloaded_error", "message": "Overloaded"}}),
    );
    let base = serve("text/event-stream", sse(&events), true).await;
    let p = Provider {
        protocol: Protocol::AnthropicMessages,
        base_url: base,
        api_key: Some("x".into()),
        ..Default::default()
    };
    let s = p.stream(&reqwest::Client::new(), &request()).await.unwrap();
    let f = assemble(s, |_| {}).await.unwrap_err();
    assert!(matches!(f.error, Error::Provider { .. }), "{:?}", f.error);
    assert!(f.error.breaks_stream());
    assert_eq!(calls(&f).len(), 1);
    assert!(f.progress.kept());
}

// ---- OpenAI Chat Completions -----------------------------------------------

fn chat_call(i: u64, id: &str, args: &str) -> Value {
    json!({"choices": [{"delta": {"tool_calls": [{"index": i, "id": id, "type": "function", "function": {"name": "read", "arguments": args}}]}}]})
}

#[tokio::test]
async fn chat_calls_are_never_complete_before_the_finish_reason() {
    // Both calls' arguments parse; neither was marked complete.
    let events = [
        json!({"choices": [{"delta": {"content": "Reading."}}]}),
        chat_call(0, "c1", "{\"path\":\"a\"}"),
        chat_call(1, "c2", "{\"path\":\"b\"}"),
    ];
    let f = run(Protocol::OpenaiChat, "text/event-stream", sse(&events)).await;
    assert!(f.error.breaks_stream());
    assert!(calls(&f).is_empty());
    assert!(!f.progress.kept());
}

#[tokio::test]
async fn chat_contradicting_arguments_after_the_finish_reason_fail_the_response() {
    // A function call whose arguments go on after the finish reason, and a
    // freeform one whose raw input does: settled at the finish with what
    // came, the closed fragment would look whole. The response can't be
    // trusted, and it isn't a broken connection.
    let cases = [
        (
            chat_call(0, "c1", "{\"path\":"),
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"arguments": "\"a\"}"}}]}}]}),
        ),
        (
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "c1", "type": "custom", "custom": {"name": "apply_patch", "input": "*** Begin Patch"}}]}}]}),
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "type": "custom", "custom": {"input": "\n*** Delete File: x"}}]}}]}),
        ),
    ];
    for (call, late) in cases {
        let events = [
            call,
            json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
            late,
        ];
        let base = serve("text/event-stream", sse(&events), true).await;
        let p = Provider {
            protocol: Protocol::OpenaiChat,
            base_url: base,
            api_key: Some("x".into()),
            ..Default::default()
        };
        let s = p.stream(&reqwest::Client::new(), &request()).await.unwrap();
        let f = assemble(s, |_| {}).await.unwrap_err();
        assert!(
            matches!(
                f.error,
                Error::Finished {
                    retryable: false,
                    ..
                }
            ),
            "{:?}",
            f.error
        );
        assert!(!f.error.breaks_stream());
    }
}

// ---- A break after the stop reason: the response finished -----------------

/// A stream that sends `body` and then breaks: dropped, or silent past a
/// 200ms limit (`stall`).
async fn after_stop(
    protocol: Protocol,
    content_type: &'static str,
    body: Vec<u8>,
    stall: bool,
) -> Response {
    let base = if stall {
        serve_open(content_type, body).await
    } else {
        serve(content_type, body, false).await
    };
    let mut p = Provider {
        protocol,
        base_url: base,
        api_key: Some("x".into()),
        ..Default::default()
    };
    if stall {
        p.limits = wait::Limits {
            silence: Some(std::time::Duration::from_millis(200)),
            ..Default::default()
        };
    }
    let s = p.stream(&reqwest::Client::new(), &request()).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), assemble(s, |_| {}))
        .await
        .expect("it ends")
        .expect("a finished response")
}

/// A server that sends `body` and then keeps the connection open.
async fn serve_open(content_type: &'static str, body: Vec<u8>) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        let Ok((mut s, _)) = l.accept().await else {
            return;
        };
        let mut chunk = vec![0u8; 65536];
        let _ = s.read(&mut chunk).await;
        let head = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\n\r\n",
            body.len() + 4096
        );
        let _ = s.write_all(head.as_bytes()).await;
        let _ = s.write_all(&body).await;
        let _ = s.flush().await;
        tokio::time::sleep(std::time::Duration::from_secs(20)).await;
    });
    format!("http://{addr}")
}

fn anth_stopped(reason: &str) -> Vec<u8> {
    let mut events = vec![
        anth_start(),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Said."}}),
        json!({"type": "content_block_stop", "index": 0}),
    ];
    events.extend(anth_tool(1, "t1", "{\"path\":\"a\"}", true));
    // The stop reason and final usage, then no `message_stop`.
    events.push(json!({"type": "message_delta", "delta": {"stop_reason": reason}, "usage": {"output_tokens": 9}}));
    sse(&events)
}

#[tokio::test]
async fn anthropic_a_break_after_the_stop_reason_is_a_finished_response() {
    for stall in [false, true] {
        for (raw, want) in [
            ("refusal", Reason::ContentFilter),
            ("max_tokens", Reason::Length),
            ("end_turn", Reason::Stop),
            ("tool_use", Reason::ToolCalls),
        ] {
            let r = after_stop(
                Protocol::AnthropicMessages,
                "text/event-stream",
                anth_stopped(raw),
                stall,
            )
            .await;
            assert_eq!(r.reason.normalized, want, "{raw} stall={stall}");
            assert_eq!(
                r.usage.output, 9,
                "the final usage came with the stop reason"
            );
            assert_eq!(r.usage.input, 3);
            assert_eq!(r.text(), "Said.");
            // The calls are there, as on a proper end: a refusal's are
            // dropped by the session, as always.
            assert_eq!(r.tool_calls().len(), 1);
        }
    }
}

#[tokio::test]
async fn chat_a_break_after_the_finish_reason_is_a_finished_response() {
    for stall in [false, true] {
        for (raw, want, calls) in [
            ("content_filter", Reason::ContentFilter, 0),
            ("length", Reason::Length, 0),
            ("stop", Reason::Stop, 1),
            ("tool_calls", Reason::ToolCalls, 1),
        ] {
            let events = [
                json!({"choices": [{"delta": {"content": "Said."}}]}),
                chat_call(0, "c1", "{\"path\":\"a\"}"),
                json!({"choices": [{"delta": {}, "finish_reason": raw}]}),
                // The usage chunk and [DONE] never come.
            ];
            let r = after_stop(
                Protocol::OpenaiChat,
                "text/event-stream",
                sse(&events),
                stall,
            )
            .await;
            assert_eq!(r.reason.normalized, want, "{raw} stall={stall}");
            assert_eq!(r.text(), "Said.");
            // Cut by the limit or a filter, calls are dropped as on a
            // proper end; usage that never came is missing.
            assert_eq!(r.tool_calls().len(), calls, "{raw}");
            assert_eq!(r.usage, Usage::default());
        }
        // A failing finish fails as on a proper end.
        let events = [json!({"choices": [{"delta": {"content": "x"}, "finish_reason": "error"}]})];
        let base = if stall {
            serve_open("text/event-stream", sse(&events)).await
        } else {
            serve("text/event-stream", sse(&events), false).await
        };
        let mut p = Provider {
            protocol: Protocol::OpenaiChat,
            base_url: base,
            api_key: Some("x".into()),
            ..Default::default()
        };
        p.limits.silence = Some(std::time::Duration::from_millis(200));
        let s = p.stream(&reqwest::Client::new(), &request()).await.unwrap();
        let f = tokio::time::timeout(std::time::Duration::from_secs(10), assemble(s, |_| {}))
            .await
            .unwrap()
            .unwrap_err();
        assert!(matches!(f.error, Error::Finished { .. }), "{:?}", f.error);
    }
}

#[tokio::test]
async fn gemini_a_break_after_the_finish_chunk_is_a_finished_response() {
    for stall in [false, true] {
        for (raw, want) in [
            ("SAFETY", Reason::ContentFilter),
            ("MAX_TOKENS", Reason::Length),
            ("STOP", Reason::Stop),
        ] {
            let events = [
                gem_part(json!({"text": "Said."})),
                json!({"candidates": [{"content": {"role": "model", "parts": []}, "finishReason": raw}], "usageMetadata": {"promptTokenCount": 4, "candidatesTokenCount": 2}}),
            ];
            let r = after_stop(
                Protocol::GoogleGemini,
                "text/event-stream",
                sse(&events),
                stall,
            )
            .await;
            assert_eq!(r.reason.normalized, want, "{raw} stall={stall}");
            assert_eq!(r.usage.output, 2);
        }
        let events = [
            gem_part(json!({"functionCall": {"name": "read", "args": {"path": "a"}}})),
            json!({"candidates": [{"content": {"role": "model", "parts": []}, "finishReason": "STOP"}]}),
        ];
        let r = after_stop(
            Protocol::GoogleGemini,
            "text/event-stream",
            sse(&events),
            stall,
        )
        .await;
        assert_eq!(r.reason.normalized, Reason::ToolCalls);
        assert_eq!(r.tool_calls().len(), 1);
    }
}

#[tokio::test]
async fn bedrock_a_break_after_message_stop_is_a_finished_response() {
    for stall in [false, true] {
        for (raw, want) in [
            ("guardrail_intervened", Reason::ContentFilter),
            ("max_tokens", Reason::Length),
            ("end_turn", Reason::ToolCalls),
            ("tool_use", Reason::ToolCalls),
        ] {
            let mut frames = vec![event("messageStart", json!({"role": "assistant"}))];
            frames.extend(bedrock_tool(0, "t1", "{\"path\":\"a\"}", true));
            frames.push(event("messageStop", json!({"stopReason": raw})));
            // The metadata with the usage never comes.
            let r = after_stop(
                Protocol::BedrockConverse,
                "application/vnd.amazon.eventstream",
                frames.concat(),
                stall,
            )
            .await;
            assert_eq!(r.reason.normalized, want, "{raw} stall={stall}");
            assert_eq!(r.usage, Usage::default());
        }
        // A stop that ends the text, no calls, is a plain stop.
        let frames = [
            event("messageStart", json!({"role": "assistant"})),
            event(
                "contentBlockDelta",
                json!({"contentBlockIndex": 0, "delta": {"text": "Said."}}),
            ),
            event("contentBlockStop", json!({"contentBlockIndex": 0})),
            event("messageStop", json!({"stopReason": "end_turn"})),
        ];
        let r = after_stop(
            Protocol::BedrockConverse,
            "application/vnd.amazon.eventstream",
            frames.concat(),
            stall,
        )
        .await;
        assert_eq!(r.reason.normalized, Reason::Stop);
        assert_eq!(r.text(), "Said.");
    }
}

#[tokio::test]
async fn anthropic_a_drop_keeps_the_usage_reported_so_far() {
    let mut events = vec![anth_start()];
    events.extend(anth_tool(0, "t1", "{\"path\":\"a\"}", true));
    let f = run(
        Protocol::AnthropicMessages,
        "text/event-stream",
        sse(&events),
    )
    .await;
    assert_eq!(
        f.partial.unwrap().usage.input,
        3,
        "message_start's input tokens"
    );
}

// ---- OpenAI Responses (SSE) ------------------------------------------------

fn resp_call(index: u64, item: &str, call: &str, args: &str, done: bool) -> Vec<Value> {
    let mut v = vec![
        json!({"type": "response.output_item.added", "output_index": index, "item": {"type": "function_call", "id": item, "call_id": call, "name": "read", "arguments": ""}}),
        json!({"type": "response.function_call_arguments.delta", "output_index": index, "item_id": item, "delta": args}),
        // The arguments are whole, but the item isn't done.
        json!({"type": "response.function_call_arguments.done", "output_index": index, "item_id": item, "arguments": args}),
    ];
    if done {
        v.push(json!({"type": "response.output_item.done", "output_index": index, "item": {"type": "function_call", "id": item, "call_id": call, "name": "read", "arguments": args}}));
    }
    v
}

#[tokio::test]
async fn responses_keeps_the_call_whose_item_is_done() {
    let mut events = vec![json!({"type": "response.created", "response": {"id": "resp_1"}})];
    events.extend(resp_call(0, "fc_1", "c1", "{\"path\":\"a\"}", true));
    events.extend(resp_call(1, "fc_2", "c2", "{\"path\":\"b\"}", false));
    let f = run(Protocol::OpenaiResponses, "text/event-stream", sse(&events)).await;
    assert!(f.error.breaks_stream());
    assert_eq!(calls(&f), [("c1".to_string(), json!({"path": "a"}))]);
    assert!(f.progress.kept());
    // The call keeps its item id, as a finished response's does.
    let parts = f.partial.unwrap().parts;
    assert!(
        matches!(&parts[0], Part::ToolCall { meta: Some(m), .. } if m.item_id.as_deref() == Some("fc_1"))
    );
}

#[tokio::test]
async fn responses_a_call_whose_arguments_are_done_but_not_its_item_is_not_kept() {
    let mut events = vec![json!({"type": "response.created", "response": {"id": "resp_1"}})];
    events.extend(resp_call(0, "fc_1", "c1", "{\"path\":\"a\"}", false));
    let f = run(Protocol::OpenaiResponses, "text/event-stream", sse(&events)).await;
    assert!(calls(&f).is_empty());
    assert!(!f.progress.kept());
}

#[tokio::test]
async fn responses_a_failed_response_after_a_done_call_is_a_server_error() {
    let mut events = vec![json!({"type": "response.created", "response": {"id": "resp_1"}})];
    events.extend(resp_call(0, "fc_1", "c1", "{\"path\":\"a\"}", true));
    events.push(json!({"type": "response.failed", "response": {"id": "resp_1", "error": {"code": "server_error", "message": "Unavailable"}}}));
    let base = serve("text/event-stream", sse(&events), true).await;
    let p = Provider {
        protocol: Protocol::OpenaiResponses,
        base_url: base,
        api_key: Some("x".into()),
        ..Default::default()
    };
    let s = p.stream(&reqwest::Client::new(), &request()).await.unwrap();
    let f = assemble(s, |_| {}).await.unwrap_err();
    assert!(f.error.breaks_stream(), "{:?}", f.error);
    assert_eq!(calls(&f).len(), 1);
}

// ---- Google Gemini -----------------------------------------------------------

fn gem_part(part: Value) -> Value {
    json!({"candidates": [{"content": {"role": "model", "parts": [part]}}]})
}

#[tokio::test]
async fn gemini_keeps_a_function_call_which_comes_whole() {
    let events = [
        gem_part(json!({"text": "Reading."})),
        gem_part(json!({"functionCall": {"name": "read", "args": {"path": "a"}}})),
    ];
    let f = run(Protocol::GoogleGemini, "text/event-stream", sse(&events)).await;
    assert!(f.error.breaks_stream());
    let c = calls(&f);
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].1, json!({"path": "a"}));
    assert!(f.progress.kept());
}

#[tokio::test]
async fn gemini_a_failing_finish_after_a_call_is_not_a_break() {
    for reason in [
        "MALFORMED_FUNCTION_CALL",
        "UNEXPECTED_TOOL_CALL",
        "TOO_MANY_TOOL_CALLS",
    ] {
        let events = [
            gem_part(json!({"functionCall": {"name": "read", "args": {"path": "a"}}})),
            json!({"candidates": [{"content": {"role": "model", "parts": []}, "finishReason": reason}]}),
        ];
        let base = serve("text/event-stream", sse(&events), true).await;
        let p = Provider {
            protocol: Protocol::GoogleGemini,
            base_url: base,
            api_key: Some("x".into()),
            ..Default::default()
        };
        let s = p.stream(&reqwest::Client::new(), &request()).await.unwrap();
        let f = assemble(s, |_| {}).await.unwrap_err();
        assert!(!f.error.breaks_stream(), "{reason}: {:?}", f.error);
    }
}

// ---- Amazon Bedrock Converse ------------------------------------------------

fn event(kind: &str, payload: Value) -> Vec<u8> {
    Frame {
        headers: vec![
            (":event-type".into(), HeaderValue::String(kind.into())),
            (
                ":content-type".into(),
                HeaderValue::String("application/json".into()),
            ),
            (":message-type".into(), HeaderValue::String("event".into())),
        ],
        payload: payload.to_string().into_bytes(),
    }
    .encode()
}

fn bedrock_tool(i: u64, id: &str, input: &str, stop: bool) -> Vec<Vec<u8>> {
    let mut v = vec![
        event(
            "contentBlockStart",
            json!({"contentBlockIndex": i, "start": {"toolUse": {"toolUseId": id, "name": "read"}}}),
        ),
        event(
            "contentBlockDelta",
            json!({"contentBlockIndex": i, "delta": {"toolUse": {"input": input}}}),
        ),
    ];
    if stop {
        v.push(event("contentBlockStop", json!({"contentBlockIndex": i})));
    }
    v
}

#[tokio::test]
async fn bedrock_keeps_the_call_whose_block_stopped() {
    let mut frames = vec![event("messageStart", json!({"role": "assistant"}))];
    frames.extend(bedrock_tool(0, "t1", "{\"path\":\"a\"}", true));
    frames.extend(bedrock_tool(1, "t2", "{\"path\":\"b\"}", false));
    let f = run(
        Protocol::BedrockConverse,
        "application/vnd.amazon.eventstream",
        frames.concat(),
    )
    .await;
    assert!(f.error.breaks_stream(), "{:?}", f.error);
    assert_eq!(calls(&f), [("t1".to_string(), json!({"path": "a"}))]);
    assert!(f.progress.kept());
}

#[tokio::test]
async fn bedrock_a_malformed_tool_use_stop_is_not_a_break() {
    let mut frames = vec![event("messageStart", json!({"role": "assistant"}))];
    frames.extend(bedrock_tool(0, "t1", "{\"path\":\"a\"}", true));
    frames.push(event(
        "messageStop",
        json!({"stopReason": "malformed_tool_use"}),
    ));
    let base = serve("application/vnd.amazon.eventstream", frames.concat(), true).await;
    let p = Provider {
        protocol: Protocol::BedrockConverse,
        base_url: base,
        api_key: Some("x".into()),
        ..Default::default()
    };
    let s = p.stream(&reqwest::Client::new(), &request()).await.unwrap();
    let f = assemble(s, |_| {}).await.unwrap_err();
    assert!(!f.error.breaks_stream(), "{:?}", f.error);
}

// ---- What counts as a break --------------------------------------------------

#[test]
fn what_breaks_a_stream() {
    use telchar_ai::wait::{Stage, Timeout};
    let timeout = |stage| {
        Error::Timeout(Timeout {
            stage,
            waited: std::time::Duration::from_secs(1),
            answered: true,
            retry: true,
        })
    };
    for e in [
        Error::Transport("connection reset".into()),
        Error::Decode("bad event".into()),
        timeout(Stage::Silence),
        Error::Provider {
            message: "Overloaded".into(),
            retryable: true,
        },
        // Only the typed variant says a finish failed, whatever the words.
        Error::Provider {
            message: "upstream stopped with an error".into(),
            retryable: true,
        },
    ] {
        assert!(e.breaks_stream(), "{e:?}");
    }
    for e in [
        timeout(Stage::Headers),
        Error::Provider {
            message: "invalid request".into(),
            retryable: false,
        },
        Error::Finished {
            message: "Gemini stopped with MALFORMED_FUNCTION_CALL".into(),
            retryable: true,
        },
        Error::Status {
            status: 500,
            body: String::new(),
            retry_after: None,
        },
        Error::Invalid("no".into()),
    ] {
        assert!(!e.breaks_stream(), "{e:?}");
    }
}

#[test]
fn progress_follows_the_blocks() {
    let mut p = Progress::default();
    // An empty text block completes nothing.
    p.push(&Event::TextStart("t".into()));
    p.push(&Event::TextEnd("t".into()));
    assert!(!p.kept());
    // Arguments streaming complete nothing either.
    p.push(&Event::ToolInputStart {
        id: "a".into(),
        name: "read".into(),
    });
    p.push(&Event::ToolInputDelta {
        id: "a".into(),
        text: "{}".into(),
    });
    assert!(!p.kept());
    p.push(&Event::ToolCall {
        id: "a".into(),
        name: "read".into(),
        input: json!({}),
    });
    assert!(p.kept() && p.completed);
    // Media and provider-run tools are blocks of the answer.
    for ev in [
        Event::Media(Media::base64("image/png", "AA==")),
        Event::HostedCall(Hosted {
            id: "h".into(),
            name: "web_search".into(),
            input: json!({}),
            protocol: Protocol::AnthropicMessages,
            result: None,
        }),
    ] {
        let mut p = Progress::default();
        p.push(&ev);
        assert!(p.kept(), "{ev:?}");
    }
    // A cut thinking block is left out only when it is the last part and
    // unsigned.
    let mut cut = Progress::default();
    cut.reasoning_cut = true;
    let signed = Part::Reasoning(Reasoning::new(
        "done",
        ReasoningMeta {
            signature: Some("s".into()),
            ..ReasoningMeta::of(Protocol::AnthropicMessages)
        },
    ));
    assert_eq!(cut_off(vec![signed.clone()], &cut), vec![signed.clone()]);
    assert_eq!(
        cut_off(vec![signed.clone(), Part::Reasoning("half".into())], &cut),
        vec![signed.clone()]
    );
    assert_eq!(
        cut_off(vec![Part::Reasoning("half".into())], &Progress::default()).len(),
        1
    );
}
