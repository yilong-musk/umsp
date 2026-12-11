//! Pi-native `pi-messages` upstream codec.
//!
//! Radius (and any other Pi-native gateway) accepts a single `POST /messages`
//! with `{ model, context, options }` and answers with an SSE stream of Pi
//! assistant-message events. There is no JSON response envelope and no
//! `stream` flag, so buffered client requests collect the stream and aggregate
//! it into [`CanonResponse`].
//!
//! Only the upstream direction is implemented: clients never speak `pi`.

use std::collections::HashMap;

use serde_json::{Map, Value, json};

use super::canon::{CanonRequest, CanonResponse, Part, ToolCall, ToolChoice, Turn};
use crate::usage::Usage;

/// Build the Pi request body. `model` is a placeholder: the attempt layer
/// overwrites it with the backend's upstream id.
pub(super) fn emit_request(
    canon: &CanonRequest,
    obj: &mut Map<String, Value>,
    notes: &mut Vec<String>,
    model_max_output: Option<u64>,
) {
    obj.insert("model".into(), json!(""));

    let mut messages: Vec<Value> = Vec::new();
    if !canon.system.is_empty() || !canon.tools.is_empty() {
        let mut system = Map::new();
        system.insert("role".into(), json!("system"));
        system.insert("content".into(), json!(canon.system.join("\n\n")));
        system.insert("timestamp".into(), json!(0));
        if !canon.tools.is_empty() {
            system.insert(
                "toolsAdded".into(),
                Value::Array(canon.tools.iter().map(pi_tool).collect()),
            );
        }
        messages.push(Value::Object(system));
    }

    // Pi tool results carry the tool *name* as well as the call id. The
    // canonical turn only keeps the id, so recover the name from the
    // assistant calls that preceded it.
    let mut tool_names: HashMap<&str, &str> = HashMap::new();
    for turn in &canon.turns {
        if let Turn::Assistant { calls, .. } = turn {
            for call in calls {
                tool_names.insert(call.id.as_str(), call.name.as_str());
            }
        }
    }

    for turn in &canon.turns {
        match turn {
            Turn::User { parts } => messages.push(json!({
                "role": "user",
                "content": pi_user_content(parts, notes),
                "timestamp": 0,
            })),
            Turn::Assistant { parts, calls } => {
                if parts.iter().any(|part| matches!(part, Part::ImageUrl(_))) {
                    notes.push("dropped_assistant_image".into());
                }
                let mut content: Vec<Value> = parts
                    .iter()
                    .filter_map(|part| match part {
                        Part::Text(text) if !text.is_empty() => {
                            Some(json!({"type": "text", "text": text}))
                        }
                        _ => None,
                    })
                    .collect();
                for call in calls {
                    content.push(json!({
                        "type": "toolCall",
                        "id": call.id,
                        "name": call.name,
                        "arguments": parse_arguments(&call.arguments),
                    }));
                }
                messages.push(json!({
                    "role": "assistant",
                    "content": content,
                    "api": "pi-messages",
                    "provider": "radius",
                    "model": "",
                    "usage": {
                        "input": 0,
                        "output": 0,
                        "cacheRead": 0,
                        "cacheWrite": 0,
                        "totalTokens": 0,
                        "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0},
                    },
                    "stopReason": if calls.is_empty() { "stop" } else { "toolUse" },
                    "timestamp": 0,
                }));
            }
            Turn::Tool { id, output } => messages.push(json!({
                "role": "toolResult",
                "toolCallId": id,
                "toolName": tool_names.get(id.as_str()).copied().unwrap_or("tool"),
                "content": [{"type": "text", "text": output}],
                "isError": false,
                "timestamp": 0,
            })),
        }
    }

    let mut options = Map::new();
    if let Some(temperature) = &canon.temperature {
        options.insert("temperature".into(), temperature.clone());
    }
    if canon.top_p.is_some() {
        notes.push("dropped_top_p".into());
    }
    if let Some(max) = canon.max_tokens.or(model_max_output.filter(|max| *max > 0)) {
        options.insert("maxTokens".into(), json!(max));
    }
    if let Some(reasoning) = &canon.reasoning {
        options.insert("reasoning".into(), json!(pi_reasoning(reasoning)));
    }
    if let Some(choice) = &canon.tool_choice {
        options.insert("toolChoice".into(), pi_tool_choice(choice));
    }
    if !canon.stop.is_empty() {
        notes.push("dropped_stop".into());
    }
    if canon.n.is_some_and(|n| n > 1) {
        notes.push("dropped_n".into());
    }
    if canon.parallel_tool_calls.is_some() {
        notes.push("dropped_parallel_tool_calls".into());
    }
    if canon.response_format.is_some() {
        notes.push("dropped_response_format".into());
    }

    obj.insert("context".into(), json!({"messages": messages}));
    obj.insert("options".into(), Value::Object(options));
}

fn pi_tool(tool: &super::canon::ToolDef) -> Value {
    json!({
        "name": tool.name,
        "description": tool.description.clone().unwrap_or_default(),
        "parameters": tool.parameters,
    })
}

fn pi_reasoning(level: &str) -> &str {
    // OpenAI uses `none`; Pi names the disabled state `off`.
    match level {
        "none" | "disabled" => "off",
        other => other,
    }
}

fn pi_tool_choice(choice: &ToolChoice) -> Value {
    match choice {
        ToolChoice::Auto => json!("auto"),
        ToolChoice::None => json!("none"),
        ToolChoice::Required => json!("required"),
        ToolChoice::Named(name) => json!({
            "type": "function",
            "function": {"name": name},
        }),
    }
}

fn parse_arguments(arguments: &str) -> Value {
    if arguments.trim().is_empty() {
        return json!({});
    }
    match serde_json::from_str::<Value>(arguments) {
        Ok(value @ Value::Object(_)) => value,
        _ => json!({}),
    }
}

/// Pi user content accepts a plain string, or text/image blocks. URL images
/// cannot be fetched by the upstream, so only `data:` URLs are kept.
fn pi_user_content(parts: &[Part], notes: &mut Vec<String>) -> Value {
    if parts.len() == 1 {
        if let Part::Text(text) = &parts[0] {
            return json!(text);
        }
    }
    let mut blocks = Vec::new();
    for part in parts {
        match part {
            Part::Text(text) => blocks.push(json!({"type": "text", "text": text})),
            Part::ImageUrl(url) => match data_url(url) {
                Some((mime_type, data)) => blocks.push(json!({
                    "type": "image",
                    "data": data,
                    "mimeType": mime_type,
                })),
                None => notes.push("dropped_image_url".into()),
            },
        }
    }
    Value::Array(blocks)
}

fn data_url(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    if !meta.ends_with(";base64") {
        return None;
    }
    let mime_type = meta.trim_end_matches(";base64");
    if mime_type.is_empty() || data.is_empty() {
        return None;
    }
    Some((mime_type.to_string(), data.to_string()))
}

/// Parse a complete `pi-messages` SSE body into the canonical response used
/// by buffered client calls.
pub(super) fn parse_sse_response(bytes: &[u8]) -> Result<CanonResponse, String> {
    let mut text = String::new();
    let mut text_seen: HashMap<u64, bool> = HashMap::new();
    let mut calls: Vec<ToolCall> = Vec::new();
    let mut finish = "stop";
    let mut usage: Option<Usage> = None;
    let mut response_id = "umsp".to_string();
    let mut terminal = false;
    let mut error: Option<String> = None;

    for event in parse_events(bytes) {
        let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
        let content_index = event
            .get("contentIndex")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        match kind {
            "text_start" => {
                text_seen.insert(content_index, false);
            }
            "text_end" => {
                if !text_seen.get(&content_index).copied().unwrap_or(false) {
                    if let Some(content) = event.get("content").and_then(Value::as_str) {
                        text.push_str(content);
                    }
                }
                text_seen.remove(&content_index);
            }
            "text_delta" => {
                if let Some(delta) = event.get("delta").and_then(Value::as_str) {
                    text.push_str(delta);
                    text_seen.insert(content_index, true);
                }
            }
            "toolcall_end" => {
                if let Some(call) = event.get("toolCall") {
                    let id = call
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("call_unknown")
                        .to_string();
                    let name = call
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("tool")
                        .to_string();
                    let arguments = call
                        .get("arguments")
                        .map(|value| serde_json::to_string(value).unwrap_or_else(|_| "{}".into()))
                        .unwrap_or_else(|| "{}".into());
                    calls.push(ToolCall {
                        id,
                        name,
                        arguments,
                    });
                }
            }
            "done" => {
                terminal = true;
                finish = pi_finish(event.get("reason").and_then(Value::as_str));
                usage = event.get("usage").and_then(usage_of);
                if let Some(id) = event.get("responseId").and_then(Value::as_str) {
                    response_id = id.to_string();
                }
            }
            "error" => {
                terminal = true;
                usage = event.get("usage").and_then(usage_of);
                error = Some(
                    event
                        .get("errorMessage")
                        .and_then(Value::as_str)
                        .unwrap_or("upstream pi stream error")
                        .to_string(),
                );
            }
            _ => {}
        }
    }

    if let Some(message) = error {
        return Err(message);
    }
    if !terminal {
        return Err("upstream pi stream ended without done/error".into());
    }
    Ok(CanonResponse {
        id: response_id,
        text,
        calls,
        finish,
        usage,
    })
}

/// Usage from the terminal event, used by the buffered (`up.pi`) path before
/// translation.
pub(super) fn usage_from_sse(bytes: &[u8]) -> Option<Usage> {
    for event in parse_events(bytes) {
        if matches!(
            event.get("type").and_then(Value::as_str),
            Some("done" | "error")
        ) {
            return event.get("usage").and_then(usage_of);
        }
    }
    None
}

fn pi_finish(reason: Option<&str>) -> &'static str {
    match reason {
        Some("length") => "length",
        Some("toolUse") | Some("tool_use") => "tool_calls",
        _ => "stop",
    }
}

/// Map Pi usage to the gateway's normalized accounting. Pi reports uncached
/// input separately from cache reads/writes; the gateway folds all of them
/// into `prompt_tokens` and keeps the cache split as details.
pub(super) fn usage_of(value: &Value) -> Option<Usage> {
    let input = value.get("input").and_then(Value::as_u64).unwrap_or(0);
    let output = value.get("output").and_then(Value::as_u64).unwrap_or(0);
    let cache_read = value.get("cacheRead").and_then(Value::as_u64).unwrap_or(0);
    let cache_write = value.get("cacheWrite").and_then(Value::as_u64).unwrap_or(0);
    let reasoning = value.get("reasoning").and_then(Value::as_u64).unwrap_or(0);
    let prompt = input + cache_read + cache_write;
    if prompt == 0 && output == 0 {
        return None;
    }
    Some(Usage {
        input_tokens: prompt,
        output_tokens: output,
        cached_tokens: cache_read,
        reasoning_tokens: reasoning,
        cache_creation_tokens: cache_write,
        total_tokens: prompt + output,
    })
}

/// Minimal SSE reader: Pi emits unnamed `data:` events separated by blank
/// lines. Comments and `[DONE]` are ignored; a final event without a trailing
/// blank line is still parsed.
fn parse_events(bytes: &[u8]) -> Vec<Value> {
    let text = String::from_utf8_lossy(bytes);
    let mut events = Vec::new();
    let mut data: Vec<String> = Vec::new();
    let mut flush = |data: &mut Vec<String>| {
        if data.is_empty() {
            return;
        }
        let raw = data.join("\n");
        data.clear();
        if raw.trim() == "[DONE]" {
            return;
        }
        if let Ok(value) = serde_json::from_str::<Value>(&raw) {
            events.push(value);
        }
    };
    for line in text.lines() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() {
            flush(&mut data);
        } else if let Some(rest) = line.strip_prefix("data:") {
            data.push(rest.strip_prefix(' ').unwrap_or(rest).to_string());
        }
    }
    flush(&mut data);
    events
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_complete_stream() {
        let body = b"data: {\"type\":\"start\"}\n\n\
                     data: {\"type\":\"text_start\",\"contentIndex\":0}\n\n\
                     data: {\"type\":\"text_delta\",\"contentIndex\":0,\"delta\":\"hello\"}\n\n\
                     data: {\"type\":\"text_end\",\"contentIndex\":0,\"content\":\"hello\"}\n\n\
                     data: {\"type\":\"done\",\"reason\":\"stop\",\"usage\":{\"input\":3,\"output\":2,\"cacheRead\":1,\"cacheWrite\":0,\"totalTokens\":6},\"responseId\":\"resp_1\"}\n\n";
        let parsed = parse_sse_response(body).unwrap();
        assert_eq!(parsed.text, "hello");
        assert_eq!(parsed.finish, "stop");
        assert_eq!(parsed.id, "resp_1");
        let usage = parsed.usage.unwrap();
        assert_eq!(usage.input_tokens, 4);
        assert_eq!(usage.output_tokens, 2);
        assert_eq!(usage.cached_tokens, 1);
        assert_eq!(usage.total_tokens, 6);
    }

    #[test]
    fn missing_terminal_is_an_error() {
        let body = b"data: {\"type\":\"text_delta\",\"delta\":\"hi\"}\n\n";
        assert!(parse_sse_response(body).is_err());
    }

    #[test]
    fn dropped_fields_are_noted() {
        let canon = CanonRequest {
            system: vec!["sys".into()],
            turns: vec![Turn::User {
                parts: vec![Part::Text("hi".into())],
            }],
            tools: Vec::new(),
            tool_choice: None,
            max_tokens: Some(16),
            temperature: None,
            top_p: Some(json!(0.9)),
            reasoning: Some("high".into()),
            stream: Some(true),
            stop: vec!["STOP".into()],
            n: Some(2),
            parallel_tool_calls: Some(true),
            response_format: Some(json!({"type": "json_object"})),
            notes: Vec::new(),
        };
        let mut notes = Vec::new();
        let mut obj = Map::new();
        emit_request(&canon, &mut obj, &mut notes, None);
        assert_eq!(obj["model"], "");
        assert_eq!(obj["context"]["messages"][0]["role"], "system");
        assert_eq!(obj["options"]["reasoning"], "high");
        assert_eq!(obj["options"]["maxTokens"], 16);
        assert!(notes.contains(&"dropped_stop".to_string()));
        assert!(notes.contains(&"dropped_n".to_string()));
        assert!(notes.contains(&"dropped_parallel_tool_calls".to_string()));
        assert!(notes.contains(&"dropped_response_format".to_string()));
        assert!(notes.contains(&"dropped_top_p".to_string()));
    }

    #[test]
    fn data_url_images_are_converted() {
        let mut notes = Vec::new();
        let content = pi_user_content(
            &[Part::ImageUrl("data:image/png;base64,AAAA".into())],
            &mut notes,
        );
        assert_eq!(content[0]["type"], "image");
        assert_eq!(content[0]["mimeType"], "image/png");
        assert!(notes.is_empty());

        let content = pi_user_content(&[Part::ImageUrl("https://x.test/a.png".into())], &mut notes);
        assert_eq!(content.as_array().unwrap().len(), 0);
        assert_eq!(notes, vec!["dropped_image_url"]);
    }

    #[test]
    fn tool_history_keeps_names_and_arguments() {
        let canon = CanonRequest {
            system: Vec::new(),
            turns: vec![
                Turn::User {
                    parts: vec![Part::Text("go".into())],
                },
                Turn::Assistant {
                    parts: Vec::new(),
                    calls: vec![ToolCall {
                        id: "call_1".into(),
                        name: "lookup".into(),
                        arguments: "{\"q\":\"x\"}".into(),
                    }],
                },
                Turn::Tool {
                    id: "call_1".into(),
                    output: "ok".into(),
                },
            ],
            tools: Vec::new(),
            tool_choice: None,
            max_tokens: None,
            temperature: None,
            top_p: None,
            reasoning: None,
            stream: None,
            stop: Vec::new(),
            n: None,
            parallel_tool_calls: None,
            response_format: None,
            notes: Vec::new(),
        };
        let mut notes = Vec::new();
        let mut obj = Map::new();
        emit_request(&canon, &mut obj, &mut notes, None);
        let messages = obj["context"]["messages"].as_array().unwrap();
        assert_eq!(messages[1]["content"][0]["type"], "toolCall");
        assert_eq!(messages[1]["content"][0]["arguments"]["q"], "x");
        assert_eq!(messages[2]["role"], "toolResult");
        assert_eq!(messages[2]["toolName"], "lookup");
    }
}
