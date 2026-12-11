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
