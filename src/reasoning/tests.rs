use super::*;
use crate::config::{AUTH_API_KEY, PROTOCOLS};

fn provider(vendor: &str, quirks: Option<&str>) -> Provider {
    Provider {
        id: "test".into(),
        vendor: Some(vendor.into()),
        base_url: "https://example.test/v1".into(),
        anthropic_base_url: None,
        responses_base_url: None,
        api_key_env: "KEY".into(),
        auth: AUTH_API_KEY.into(),
        billing: None,
        protocols: PROTOCOLS.iter().map(|p| (*p).to_string()).collect(),
        quirks: quirks.map(str::to_string),
    }
}

fn body(input: Value) -> Value {
    json!({"model": "deepseek-flash", "input": input, "stream": false})
}

fn reasoning(summary: &str, encrypted: Option<&str>) -> Value {
    let mut item = json!({
        "type": "reasoning",
        "id": "rs_1",
        "summary": [{"type": "summary_text", "text": summary}]
    });
    if let Some(encrypted) = encrypted {
        item["encrypted_content"] = json!(encrypted);
    }
    item
}

#[test]
fn deepseek_policy_is_protocol_specific() {
    let ds = provider("deepseek", Some("deepseek"));
    assert_eq!(policy(&ds, "responses"), Policy::RequiredText);
    assert_eq!(policy(&ds, "chat"), Policy::TextOnly);
    assert_eq!(policy(&ds, "messages"), Policy::None);
    assert_eq!(
        policy(&provider("open-design", None), "responses"),
        Policy::None
    );
}

#[test]
fn a_summary_becomes_reasoning_text() {
    let mut request = body(json!([
        {"type": "message", "role": "user", "content": "hi"},
        reasoning("Looking at the file", Some("abc")),
        {"type": "function_call", "call_id": "c1", "name": "sh", "arguments": "{}"},
        {"type": "function_call_output", "call_id": "c1", "output": "ok"}
    ]));
    let notes = normalize(
        &mut request,
        &provider("deepseek", Some("deepseek")),
        "responses",
    );
    assert_eq!(notes, vec!["reasoning_normalized:deepseek"]);
    let item = &request["input"][1];
    assert_eq!(item["content"][0]["type"], "reasoning_text");
    assert_eq!(item["content"][0]["text"], "Looking at the file");
    assert_eq!(item["encrypted_content"], "abc");
}

#[test]
fn an_empty_reasoning_item_gets_a_space() {
    let mut request = body(json!([
        {"type": "message", "role": "user", "content": "hi"},
        {"type": "reasoning", "id": "rs_1", "summary": [], "content": null},
        {"type": "function_call", "call_id": "c1", "name": "sh", "arguments": "{}"},
        {"type": "function_call_output", "call_id": "c1", "output": "ok"}
    ]));
    normalize(
        &mut request,
        &provider("deepseek", Some("deepseek")),
        "responses",
    );
    assert_eq!(request["input"][1]["content"][0]["text"], " ");
}

#[test]
fn a_reasoning_item_after_text_is_moved_before_the_call() {
    let mut request = body(json!([
        {"type": "message", "role": "user", "content": "hi"},
        {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "let me check"}]},
        reasoning("I should list files", None),
        {"type": "function_call", "call_id": "c1", "name": "sh", "arguments": "{}"},
        {"type": "function_call_output", "call_id": "c1", "output": "ok"}
    ]));
    normalize(
        &mut request,
        &provider("deepseek", Some("deepseek")),
        "responses",
    );
    let input = request["input"].as_array().unwrap();
    assert_eq!(input[1]["type"], "reasoning");
    assert_eq!(input[2]["role"], "assistant");
    assert_eq!(input[3]["type"], "function_call");
}

#[test]
fn a_call_step_without_reasoning_gets_one() {
    let mut request = body(json!([
        {"type": "message", "role": "user", "content": "hi"},
        {"type": "function_call", "call_id": "c1", "name": "sh", "arguments": "{}"},
        {"type": "function_call_output", "call_id": "c1", "output": "ok"}
    ]));
    normalize(
        &mut request,
        &provider("deepseek", Some("deepseek")),
        "responses",
    );
    let input = request["input"].as_array().unwrap();
    assert_eq!(input[1]["type"], "reasoning");
    assert_eq!(input[1]["content"][0]["text"], " ");
    assert_eq!(input[2]["type"], "function_call");
}

#[test]
fn a_step_after_a_tool_result_gets_reasoning() {
    let mut request = body(json!([
        {"type": "message", "role": "user", "content": "hi"},
        {"type": "function_call", "call_id": "c1", "name": "sh", "arguments": "{}"},
        {"type": "function_call_output", "call_id": "c1", "output": "ok"},
        {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "done"}]}
    ]));
    normalize(
        &mut request,
        &provider("deepseek", Some("deepseek")),
        "responses",
    );
    let input = request["input"].as_array().unwrap();
    assert_eq!(input[3]["type"], "function_call_output");
    assert_eq!(input[4]["type"], "reasoning");
    assert_eq!(input[5]["role"], "assistant");
}

#[test]
fn non_deepseek_targets_are_untouched() {
    let mut request = body(json!([
        {"type": "message", "role": "user", "content": "hi"},
        {"type": "function_call", "call_id": "c1", "name": "sh", "arguments": "{}"}
    ]));
    let before = request.clone();
    let notes = normalize(&mut request, &provider("open-design", None), "responses");
    assert!(notes.is_empty());
    assert_eq!(request, before);
}

#[test]
fn messages_thinking_signatures_are_collected_and_stripped() {
    let mut request = json!({
        "messages": [{
            "role": "assistant",
            "content": [
                {"type": "thinking", "thinking": "plan", "signature": "sig-1"},
                {"type": "text", "text": "hello"}
            ]
        }]
    });
    let seals = collect_seals(&request);
    assert_eq!(seals.len(), 1);
    assert!(strip_seals(&mut request, &seals));
    let parts = request["messages"][0]["content"].as_array().unwrap();
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0]["text"], "hello");
}

#[test]
fn a_reasoning_content_signature_is_stripped_but_the_text_is_kept() {
    let mut request = body(json!([
        {"type": "message", "role": "user", "content": "hi"},
        {"type": "reasoning", "id": "rs_1",
         "summary": [],
         "content": [{"type": "reasoning_text", "text": "keep", "signature": "sig-2"}]}
    ]));
    let seals = collect_seals(&request);
    assert_eq!(seals.len(), 1);
    assert!(strip_seals(&mut request, &seals));
    assert_eq!(request["input"][1]["content"][0]["text"], "keep");
    assert!(request["input"][1]["content"][0].get("signature").is_none());
}

#[test]
fn image_data_is_not_treated_as_a_seal() {
    let request = json!({
        "messages": [{
            "role": "user",
            "content": [{"type": "image", "data": "not-a-seal"}]
        }]
    });
    assert!(collect_seals(&request).is_empty());
}

#[test]
fn foreign_seal_errors_are_recognised() {
    assert!(is_foreign_seal_error(
        br#"{"error":{"message":"invalid_encrypted_content"}}"#
    ));
    assert!(is_foreign_seal_error(
        b"The encrypted content could not be verified."
    ));
    assert!(!is_foreign_seal_error(
        br#"{"error":{"message":"missing model"}}"#
    ));
}

#[test]
fn conversation_key_is_stable_across_turns() {
    let first = json!({
        "instructions": "be brief",
        "input": [
            {"type": "message", "role": "user", "content": "hello"},
            {"type": "message", "role": "assistant", "content": "hi"}
        ]
    });
    let later = json!({
        "instructions": "be brief",
        "input": [
            {"type": "message", "role": "user", "content": "hello"},
            {"type": "message", "role": "assistant", "content": "hi"},
            {"type": "message", "role": "user", "content": "again"}
        ]
    });
    let other = json!({
        "instructions": "be brief",
        "input": [
            {"type": "message", "role": "user", "content": "different"}
        ]
    });
    let one = conversation_key("client", "model", &first);
    let key = |payload: Value| conversation_key("client", "model", &payload);
    assert!(one.is_some());
    assert_eq!(
        one,
        key(json!({"instructions": "be brief", "input": "hello"}))
    );
    assert_ne!(
        one,
        key(json!({"instructions": "be brief", "input": "other"}))
    );
    assert_eq!(
        one,
        key(
            json!({"system": [{"type":"text", "text":"be brief"}], "messages": [{"role":"user","content":"hello"}]})
        )
    );
    assert_eq!(
        one,
        key(
            json!({"context":{"systemPrompt":"be brief","messages":[{"role":"user","content":[{"type":"text","text":"hello"}]}]}})
        )
    );
    assert!(key(json!({"input":" "})).is_none());
    assert!(key(json!({"messages":[{"role":"user","content":[{"type":"image"}]}]})).is_none());
    assert_eq!(one, conversation_key("client", "model", &later));
    assert_ne!(one, conversation_key("client", "model", &other));
}

#[test]
fn a_refused_seal_is_stripped_from_the_conversation() {
    let conversation = "test-refused-seal";
    let mut request = body(json!([
        {"type": "message", "role": "user", "content": "hi"},
        {"type": "reasoning", "id": "rs_1",
         "summary": [{"type": "summary_text", "text": "keep me"}],
         "encrypted_content": "foreign-seal-1"}
    ]));
    let seals = collect_seals(&request);
    assert_eq!(seals.len(), 1);
    remember_refused(conversation, "open-design", &seals);

    let notes = strip_refused(&mut request, conversation, "open-design");
    assert_eq!(notes, vec!["reasoning_stripped:refused"]);
    assert!(request["input"][1].get("encrypted_content").is_none());
    assert_eq!(request["input"][1]["summary"][0]["text"], "keep me");
}

#[test]
fn an_empty_refused_reasoning_item_is_removed() {
    let conversation = "test-refused-empty";
    let mut request = body(json!([
        {"type": "message", "role": "user", "content": "hi"},
        {"type": "reasoning", "id": "rs_1", "summary": [], "content": null,
         "encrypted_content": "foreign-seal-2"}
    ]));
    let seals = collect_seals(&request);
    remember_refused(conversation, "open-design", &seals);
    strip_refused(&mut request, conversation, "open-design");
    assert_eq!(request["input"].as_array().unwrap().len(), 1);
}

#[test]
fn only_the_refused_seal_is_stripped() {
    let conversation = "test-refused-one-of-two";
    let request = json!({
        "input": [
            {"type": "message", "role": "user", "content": "hi"},
            {"type": "reasoning", "id": "rs_1", "summary": [{"type": "summary_text", "text": "a"}],
             "encrypted_content": "keep-seal"},
            {"type": "reasoning", "id": "rs_2", "summary": [{"type": "summary_text", "text": "b"}],
             "encrypted_content": "drop-seal"}
        ]
    });
    let drop = collect_seals(&json!({"input": [request["input"][2].clone()]}));
    remember_refused(conversation, "open-design", &drop);
    let mut next = request;
    strip_refused(&mut next, conversation, "open-design");
    assert_eq!(next["input"][1]["encrypted_content"], "keep-seal");
    assert!(next["input"][2].get("encrypted_content").is_none());
}

#[test]
fn chat_reasoning_is_carried_by_tool_call_id() {
    let conversation = "test-carry-chat";
    let provider = "open-design";
    let response = json!({
        "choices": [{
            "message": {
                "role": "assistant",
                "content": null,
                "reasoning_content": "plan the call",
                "tool_calls": [{"id": "call_carry", "type": "function",
                                "function": {"name": "f", "arguments": "{}"}}]
            }
        }]
    });
    remember_carry_from_response(
        "chat",
        &serde_json::to_vec(&response).unwrap(),
        conversation,
        provider,
    );
    assert!(has_carry(conversation, provider));

    let mut request = json!({
        "messages": [
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": null,
             "tool_calls": [{"id": "call_carry", "type": "function",
                             "function": {"name": "f", "arguments": "{}"}}]},
            {"role": "tool", "tool_call_id": "call_carry", "content": "ok"}
        ]
    });
    assert!(hydrate_request(
        &mut request,
        "chat",
        conversation,
        provider
    ));
    assert_eq!(request["messages"][1]["reasoning_content"], "plan the call");
}

#[test]
fn signed_messages_thinking_is_carried_by_tool_call_id() {
    let conversation = "test-carry-messages";
    let provider = "open-design";
    let response = json!({
        "content": [
            {"type": "thinking", "thinking": "plan", "signature": "sig-carry"},
            {"type": "tool_use", "id": "toolu_carry", "name": "f", "input": {}}
        ]
    });
    remember_carry_from_response(
        "messages",
        &serde_json::to_vec(&response).unwrap(),
        conversation,
        provider,
    );

    let mut request = json!({
        "messages": [
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": [
                {"type": "tool_use", "id": "toolu_carry", "name": "f", "input": {}}
            ]},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_carry", "content": "ok"}
            ]}
        ]
    });
    assert!(hydrate_request(
        &mut request,
        "messages",
        conversation,
        provider
    ));
    let blocks = request["messages"][1]["content"].as_array().unwrap();
    assert_eq!(blocks[0]["type"], "thinking");
    assert_eq!(blocks[0]["signature"], "sig-carry");
    assert_eq!(blocks[1]["type"], "tool_use");
}
