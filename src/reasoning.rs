//! Provider-aware reasoning normalisation for request bodies.
//!
//! Reasoning is not portable: a DeepSeek Responses model wants a
//! `reasoning_text` at the start of every assistant step that calls a tool,
//! while OpenAI-compatible relays only accept their own sealed reasoning.
//! This module owns the target-side policy and the request rewrite; it does
//! not try to translate one vendor's opaque state into another's.
//!
//! Phase 1 covers the case verified against DeepSeek: an incoming Responses
//! history may carry a reasoning item with only a summary, or no item before a
//! tool call at all. DeepSeek rejects both with
//! `The reasoning_text in the thinking mode must be passed back to the API`.
//! We fill the text (summary, else a single space) and put a reasoning item at
//! the front of each step that makes a call or follows a tool result. Chat
//! targets keep their existing `reasoning_content` quirk in `quirks.rs`.

use serde_json::{Value, json};

use crate::config::Provider;

/// What the target protocol expects from a replayed reasoning history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Policy {
    /// Every assistant step that calls a tool, or follows a tool result, must
    /// lead with a reasoning item carrying a non-empty `reasoning_text`.
    RequiredText,
    /// The target takes plain `reasoning_content`; the provider quirk fills it.
    TextOnly,
    /// Leave the body alone.
    None,
}

/// Apply the target's reasoning policy to a request body.
///
/// Returns ledger notes for any rewrite, so a fallback that had to normalise
/// the history is visible in `request.quirks`.
pub fn normalize(body: &mut Value, provider: &Provider, protocol: &str) -> Vec<String> {
    match policy(provider, protocol) {
        Policy::RequiredText => normalize_required_text(body),
        Policy::TextOnly | Policy::None => Vec::new(),
    }
}

fn policy(provider: &Provider, protocol: &str) -> Policy {
    let deepseek = provider.vendor.as_deref() == Some("deepseek")
        || provider.quirks.as_deref() == Some("deepseek");
    if !deepseek {
        return Policy::None;
    }
    match protocol {
        "responses" => Policy::RequiredText,
        "chat" => Policy::TextOnly,
        _ => Policy::None,
    }
}

fn normalize_required_text(body: &mut Value) -> Vec<String> {
    let Some(input) = body.get_mut("input").and_then(Value::as_array_mut) else {
        return Vec::new();
    };
    let original = std::mem::take(input);
    let mut items = original;
    let mut filled = false;
    for item in &mut items {
        filled |= fill_reasoning_text(item);
    }
    let (normalized, reordered) = reason_first(items);
    if !filled && !reordered {
        *input = normalized;
        return Vec::new();
    }
    *input = normalized;
    vec!["reasoning_normalized:deepseek".to_string()]
}

/// DeepSeek requires a non-empty `reasoning_text` in every reasoning item.
/// Use the item's summary when it has one, else a single space. Unknown
/// fields (id, encrypted_content, summary) stay as they were.
fn fill_reasoning_text(item: &mut Value) -> bool {
    if item.get("type").and_then(Value::as_str) != Some("reasoning") {
        return false;
    }
    if has_reasoning_text(item) {
        return false;
    }
    let text = summary_text(item)
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| " ".to_string());
    let Some(obj) = item.as_object_mut() else {
        return false;
    };
    obj.insert(
        "content".to_string(),
        json!([{"type": "reasoning_text", "text": text}]),
    );
    true
}

fn has_reasoning_text(item: &Value) -> bool {
    item.get("content")
        .and_then(Value::as_array)
        .is_some_and(|parts| {
            parts.iter().any(|part| {
                part.get("type").and_then(Value::as_str) == Some("reasoning_text")
                    && part
                        .get("text")
                        .and_then(Value::as_str)
                        .is_some_and(|text| !text.is_empty())
            })
        })
}

fn summary_text(item: &Value) -> Option<String> {
    let mut text = String::new();
    for part in item.get("summary").and_then(Value::as_array)? {
        if let Some(piece) = part.get("text").and_then(Value::as_str) {
            text.push_str(piece);
        }
    }
    Some(text)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Reasoning,
    Said,
    Call,
    Output,
    Turn,
    Other,
}

fn step_of(item: &Value) -> Step {
    let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
    let role = item.get("role").and_then(Value::as_str).unwrap_or("");
    match kind {
        "reasoning" => Step::Reasoning,
        "message" if role == "assistant" => Step::Said,
        "message" if !role.is_empty() => Step::Turn,
        _ if kind.ends_with("_output") => Step::Output,
        _ if kind.ends_with("_call") => Step::Call,
        _ if kind.is_empty() && role == "assistant" => Step::Said,
        _ if kind.is_empty() && !role.is_empty() => Step::Turn,
        _ => Step::Other,
    }
}

/// Put a reasoning item at the front of every step that makes a call or
/// follows a tool result. If the step has none, insert one carrying a space,
/// which DeepSeek accepts; if it has one later in the step, move the first
/// one forward. Other items keep their order.
fn reason_first(items: Vec<Value>) -> (Vec<Value>, bool) {
    let mut out = Vec::with_capacity(items.len() + 1);
    let mut after_output = false;
    let mut changed = false;
    let mut index = 0;
    while index < items.len() {
        let step = step_of(&items[index]);
        match step {
            Step::Output => {
                out.push(items[index].clone());
                after_output = true;
                index += 1;
            }
            Step::Turn => {
                out.push(items[index].clone());
                after_output = false;
                index += 1;
            }
            Step::Reasoning | Step::Said | Step::Call => {
                let start = index;
                let mut calls = false;
                let mut first_reasoning = None;
                while index < items.len()
                    && matches!(
                        step_of(&items[index]),
                        Step::Reasoning | Step::Said | Step::Call
                    )
                {
                    match step_of(&items[index]) {
                        Step::Call => calls = true,
                        Step::Reasoning if first_reasoning.is_none() => {
                            first_reasoning = Some(index);
                        }
                        _ => {}
                    }
                    index += 1;
                }
                if (calls || after_output) && first_reasoning != Some(start) {
                    changed = true;
                    if let Some(first) = first_reasoning {
                        out.push(items[first].clone());
                        for (x, item) in items.iter().enumerate().take(index).skip(start) {
                            if x != first {
                                out.push(item.clone());
                            }
                        }
                    } else {
                        out.push(no_reasoning_item());
                        out.extend(items[start..index].iter().cloned());
                    }
                } else {
                    out.extend(items[start..index].iter().cloned());
                }
            }
            Step::Other => {
                out.push(items[index].clone());
                index += 1;
            }
        }
    }
    (out, changed)
}

fn no_reasoning_item() -> Value {
    json!({
        "type": "reasoning",
        "summary": [],
        "content": [{"type": "reasoning_text", "text": " "}]
    })
}

#[cfg(test)]
mod tests {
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
}
