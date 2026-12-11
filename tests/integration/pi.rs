//! End-to-end coverage for the Pi-native (`pi-messages`) upstream protocol
//! used by Radius: every client protocol is translated into Pi and back.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::common::*;

fn chat_body(stream: bool) -> Value {
    json!({
        "model": "pi-model",
        "messages": [
            {"role": "system", "content": "be brief"},
            {"role": "user", "content": "hello"}
        ],
        "max_tokens": 32,
        "reasoning_effort": "high",
        "stream": stream
    })
}

fn messages_body(stream: bool) -> Value {
    json!({
        "model": "pi-model",
        "max_tokens": 32,
        "thinking": {"type": "enabled", "budget_tokens": 12000},
        "messages": [{"role": "user", "content": "hello"}],
        "stream": stream
    })
}

async fn sse_text(response: axum::response::Response) -> String {
    String::from_utf8(body_bytes(response).await).unwrap()
}

fn pi_events(body: &str) -> Vec<Value> {
    body.lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect()
}

fn pi_request(body: Value, mode: &str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/v1/pi/messages")
        .header("authorization", format!("Bearer {TEST_KEY}"))
        .header("content-type", "application/json")
        .header("x-test-mode", mode)
        .body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap()
}

fn pi_body() -> Value {
    json!({
        "model": "pi-model",
        "context": {
            "messages": [
                {
                    "role": "system",
                    "content": "be brief",
                    "toolsAdded": [{
                        "name": "lookup",
                        "description": "lookup",
                        "parameters": {"type": "object"}
                    }]
                },
                {"role": "user", "content": "hello"}
            ]
        },
        "options": {"maxTokens": 32, "reasoning": "high"}
    })
}

#[tokio::test]
async fn buffered_chat_is_translated_to_pi_and_back() {
    let dir = temp_dir("pi-buffered-chat");
    let (app, rec) = pi_gateway(&dir).await;

    let response = app
        .clone()
        .oneshot(post_to("/v1/chat/completions", chat_body(false), "normal"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()["content-type"],
        "application/json",
        "buffered Pi responses are aggregated JSON, not SSE"
    );
    let value = body_json(response).await;
    assert_eq!(value["choices"][0]["message"]["content"], "Hello");
    assert_eq!(
        value["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
        "lookup"
    );
    assert_eq!(value["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(value["usage"]["prompt_tokens"], 13);
    assert_eq!(value["usage"]["completion_tokens"], 5);
    assert_eq!(value["usage"]["prompt_tokens_details"]["cached_tokens"], 2);

    // The upstream saw a Pi transcript, not a Chat body.
    let seen = rec.last();
    assert_eq!(seen["model"], "glm-5.3");
    assert_eq!(seen["context"]["messages"][0]["role"], "system");
    assert_eq!(seen["context"]["messages"][0]["content"], "be brief");
    assert_eq!(seen["context"]["messages"][1]["role"], "user");
    assert_eq!(seen["options"]["maxTokens"], 32);
    assert_eq!(seen["options"]["reasoning"], "high");
    assert!(seen.get("stream").is_none());
    assert_eq!(rec.last_uri(), "/pi/v1/messages");

    let records = wait_records(&dir, 1).await;
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].provider, "radius");
    assert_eq!(records[0].upstream_model, "glm-5.3");
    assert_eq!(records[0].prompt_tokens, 13);
    assert_eq!(records[0].completion_tokens, 5);
}

#[tokio::test]
async fn streaming_chat_translates_pi_events() {
    let dir = temp_dir("pi-stream-chat");
    let (app, _) = pi_gateway(&dir).await;

    let request = Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("authorization", format!("Bearer {TEST_KEY}"))
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&chat_body(true)).unwrap()))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = sse_text(response).await;
    assert!(body.contains("\"content\":\"Hel\""), "{body}");
    assert!(body.contains("\"content\":\"lo\""), "{body}");
    assert!(body.contains("\"name\":\"lookup\""), "{body}");
    assert!(body.contains("\"finish_reason\":\"tool_calls\""), "{body}");
    assert!(body.contains("[DONE]"), "{body}");
    let records = wait_records(&dir, 1).await;
    assert_eq!(records[0].status, 200);
    assert_eq!(records[0].prompt_tokens, 13);
    assert!(
        !records[0]
            .quirks
            .iter()
            .any(|quirk| quirk == "injected_include_usage"),
        "stream_options has no meaning on a Pi upstream: {:?}",
        records[0].quirks
    );
}

#[tokio::test]
async fn pi_thinking_reaches_a_chat_client() {
    let dir = temp_dir("pi-thinking-chat");
    let (app, _) = pi_gateway(&dir).await;

    let request = Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("authorization", format!("Bearer {TEST_KEY}"))
        .header("content-type", "application/json")
        .header("x-test-mode", "pi-thinking")
        .body(Body::from(serde_json::to_vec(&chat_body(true)).unwrap()))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = sse_text(response).await;
    assert!(body.contains("\"reasoning_content\":\"why\""), "{body}");
    assert!(body.contains("\"content\":\"hi\""), "{body}");
    assert!(body.contains("\"finish_reason\":\"stop\""), "{body}");
}

#[tokio::test]
async fn messages_client_gets_anthropic_events_from_pi() {
    let dir = temp_dir("pi-stream-messages");
    let (app, _) = pi_gateway(&dir).await;

    let request = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header("authorization", format!("Bearer {TEST_KEY}"))
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::to_vec(&messages_body(true)).unwrap(),
        ))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = sse_text(response).await;
    assert!(body.contains("event: message_start"), "{body}");
    assert!(body.contains("\"text\":\"Hel\""), "{body}");
    assert!(body.contains("\"type\":\"tool_use\""), "{body}");
    assert!(body.contains("event: message_stop"), "{body}");
}

#[tokio::test]
async fn pi_thinking_reaches_a_messages_client() {
    let dir = temp_dir("pi-thinking-messages");
    let (app, _) = pi_gateway(&dir).await;

    let request = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header("authorization", format!("Bearer {TEST_KEY}"))
        .header("content-type", "application/json")
        .header("x-test-mode", "pi-thinking")
        .body(Body::from(
            serde_json::to_vec(&messages_body(true)).unwrap(),
        ))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = sse_text(response).await;
    assert!(body.contains("\"type\":\"thinking\""), "{body}");
    assert!(body.contains("\"signature\":\"sig\""), "{body}");
    assert!(body.contains("\"thinking_delta\""), "{body}");
    assert!(body.contains("\"text\":\"hi\""), "{body}");
}

#[tokio::test]
async fn pi_thinking_reaches_a_responses_stream() {
    let dir = temp_dir("pi-thinking-responses");
    let (app, _) = pi_gateway(&dir).await;

    let request = Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .header("authorization", format!("Bearer {TEST_KEY}"))
        .header("content-type", "application/json")
        .header("x-test-mode", "pi-thinking")
        .body(Body::from(
            serde_json::to_vec(&json!({
                "model": "pi-model",
                "input": "hello",
                "stream": true
            }))
            .unwrap(),
        ))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = sse_text(response).await;
    assert!(
        body.contains("response.reasoning_summary_text.delta"),
        "{body}"
    );
    assert!(body.contains("\"type\":\"reasoning\""), "{body}");
    assert!(body.contains("\"delta\":\"why\""), "{body}");
    assert!(body.contains("response.output_text.delta"), "{body}");
}

#[tokio::test]
async fn responses_client_gets_a_responses_body_from_pi() {
    let dir = temp_dir("pi-buffered-responses");
    let (app, _) = pi_gateway(&dir).await;

    let request = Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .header("authorization", format!("Bearer {TEST_KEY}"))
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::to_vec(&json!({
                "model": "pi-model",
                "input": "hello",
                "max_output_tokens": 32,
                "stream": false
            }))
            .unwrap(),
        ))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let value = body_json(response).await;
    assert_eq!(value["object"], "response");
    assert!(value["output"].is_array(), "{value}");
    assert_eq!(value["usage"]["input_tokens"], 13);
    assert_eq!(value["usage"]["output_tokens"], 5);
}

#[tokio::test]
async fn radius_auth_failures_are_mapped_and_do_not_leak() {
    let dir = temp_dir("pi-auth-error");
    let (app, _) = pi_gateway(&dir).await;

    let response = app
        .oneshot(post_to(
            "/v1/chat/completions",
            chat_body(false),
            "pi-error",
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let value = body_json(response).await;
    assert_eq!(value["error"]["code"], "upstream_auth_failed");
    assert!(
        !value["error"]["message"]
            .as_str()
            .unwrap()
            .contains("radius")
    );
}

#[tokio::test]
async fn truncated_pi_stream_ends_with_an_error() {
    let dir = temp_dir("pi-truncated");
    let (app, _) = pi_gateway(&dir).await;

    let request = Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("authorization", format!("Bearer {TEST_KEY}"))
        .header("content-type", "application/json")
        .header("x-test-mode", "pi-nodone")
        .body(Body::from(serde_json::to_vec(&chat_body(true)).unwrap()))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = sse_text(response).await;
    assert!(
        body.contains("done/error") || body.contains("\"error\""),
        "{body}"
    );
}

#[tokio::test]
async fn pi_client_streams_from_a_chat_upstream() {
    let dir = temp_dir("pi-egress-chat");
    let (app, rec) = pi_client_gateway(&dir).await;

    let response = app.oneshot(pi_request(pi_body(), "sse")).await.unwrap();
    let status = response.status();
    let body = sse_text(response).await;
    if status != StatusCode::OK {
        panic!("unexpected {status}: {body}");
    }
    let events = pi_events(&body);
    let kinds = events
        .iter()
        .filter_map(|event| event.get("type").and_then(Value::as_str))
        .collect::<Vec<_>>();
    assert!(kinds.contains(&"thinking_start"), "{kinds:?}");
    assert!(kinds.contains(&"thinking_delta"), "{kinds:?}");
    assert!(kinds.contains(&"toolcall_start"), "{kinds:?}");
    assert_eq!(kinds.last(), Some(&"done"), "{body}");

    // The upstream saw a Chat request translated from the Pi transcript.
    let seen = rec.last();
    assert_eq!(seen["model"], "upstream-model");
    assert_eq!(seen["messages"][0]["role"], "system");
    assert_eq!(seen["messages"][0]["content"], "be brief");
    assert_eq!(seen["messages"][1]["role"], "user");
    assert_eq!(seen["max_tokens"], 32);
    assert_eq!(seen["reasoning_effort"], "high");
    assert_eq!(seen["tools"][0]["function"]["name"], "lookup");
}

#[tokio::test]
async fn pi_to_pi_passthrough_is_lossless() {
    let dir = temp_dir("pi-egress-passthrough");
    let (app, rec) = pi_gateway(&dir).await;

    let mut body = pi_body();
    body["context"]["messages"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "role": "assistant",
            "content": [
                {"type": "thinking", "thinking": "why", "thinkingSignature": "sig"},
                {"type": "toolCall", "id": "c1", "name": "lookup", "arguments": {"q": "x"}, "thoughtSignature": "ts"}
            ],
            "api": "pi-messages",
            "provider": "radius",
            "model": "glm-5.3",
            "usage": {"input": 1, "output": 1, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 2, "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0}},
            "stopReason": "toolUse",
            "timestamp": 0
        }));
    body["context"]["messages"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "role": "toolResult",
            "toolCallId": "c1",
            "toolName": "lookup",
            "content": [{"type": "text", "text": "ok"}],
            "isError": true,
            "timestamp": 0
        }));

    let response = app
        .oneshot(pi_request(body.clone(), "normal"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let raw = body_bytes(response).await;
    assert_eq!(
        String::from_utf8(raw).unwrap(),
        PI_SSE,
        "Pi to Pi must forward the upstream stream byte-for-byte"
    );

    let seen = rec.last();
    assert_eq!(seen["model"], "glm-5.3");
    assert_eq!(
        seen["context"]["messages"][2]["content"][0]["thinkingSignature"],
        "sig"
    );
    assert_eq!(
        seen["context"]["messages"][2]["content"][1]["thoughtSignature"],
        "ts"
    );
    assert_eq!(seen["context"]["messages"][3]["isError"], true);
    assert_eq!(seen["options"]["maxTokens"], 32);
}

#[tokio::test]
async fn pi_client_without_the_protocol_grant_is_403() {
    let dir = temp_dir("pi-egress-forbidden");
    let (app, _key, _rec) = gateway(&dir, 52_428_800).await;
    let mut body = pi_body();
    body["model"] = json!("upstream-model");

    let response = app.oneshot(pi_request(body, "normal")).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let value = body_json(response).await;
    assert_eq!(value["error"]["code"], "protocol_not_allowed");
}

#[tokio::test]
async fn pi_client_from_a_messages_upstream_keeps_thinking() {
    let dir = temp_dir("pi-egress-messages");
    let (app, rec) = pi_client_messages_gateway(&dir).await;
    let mut body = pi_body();
    body["options"]["maxTokens"] = json!(4_096);

    let response = app.oneshot(pi_request(body, "sse")).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = sse_text(response).await;
    let events = pi_events(&body);
    let kinds = events
        .iter()
        .filter_map(|event| event.get("type").and_then(Value::as_str))
        .collect::<Vec<_>>();
    assert!(kinds.contains(&"thinking_start"), "{kinds:?}");
    assert!(kinds.contains(&"thinking_end"), "{kinds:?}");
    let end = events
        .iter()
        .find(|event| event["type"] == "thinking_end")
        .unwrap();
    assert_eq!(end["content"], "why");
    assert_eq!(end["contentSignature"], "sig");
    assert!(kinds.contains(&"text_delta"));
    assert!(kinds.contains(&"toolcall_start"));
    assert_eq!(kinds.last(), Some(&"done"));

    assert_eq!(rec.last_uri(), "/anthropic/v1/messages");
    assert_eq!(rec.last()["thinking"]["type"], "enabled");
}
