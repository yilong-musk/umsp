use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// How long reasoning carried by a tool call id is remembered.
const CARRY_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// How many conversation+provider+call-id carry entries are kept.
const CARRY_MAX: usize = 4096;

#[derive(Clone)]
struct CarryBlock {
    text: String,
    signature: Option<String>,
    redacted: bool,
}

struct Carry {
    blocks: Vec<CarryBlock>,
    at: Instant,
}

static CARRY: OnceLock<Mutex<HashMap<String, Carry>>> = OnceLock::new();

fn carried() -> &'static Mutex<HashMap<String, Carry>> {
    CARRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn carry_key(conversation: &str, provider: &str, call_id: &str) -> String {
    format!("{conversation}\0{provider}\0{call_id}")
}

fn carry_prefix(conversation: &str, provider: &str) -> String {
    format!("{conversation}\0{provider}\0")
}

fn carry_for(conversation: &str, provider: &str, call_id: &str) -> Option<Vec<CarryBlock>> {
    let now = Instant::now();
    let key = carry_key(conversation, provider, call_id);
    let table = carried()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    table
        .get(&key)
        .filter(|entry| now.duration_since(entry.at) < CARRY_TTL)
        .map(|entry| entry.blocks.clone())
}

fn remember_carry(conversation: &str, provider: &str, call_id: &str, blocks: Vec<CarryBlock>) {
    if call_id.is_empty() {
        return;
    }
    let now = Instant::now();
    let key = carry_key(conversation, provider, call_id);
    let mut table = carried()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    table.retain(|_, entry| now.duration_since(entry.at) < CARRY_TTL);
    if table.len() >= CARRY_MAX
        && !table.contains_key(&key)
        && let Some(oldest) = table
            .iter()
            .min_by_key(|(_, entry)| entry.at)
            .map(|(key, _)| key.clone())
    {
        table.remove(&oldest);
    }
    if blocks.is_empty() {
        table.remove(&key);
    } else {
        table.insert(key, Carry { blocks, at: now });
    }
}

/// Is there any reasoning carried for this conversation and provider?
pub fn has_carry(conversation: &str, provider: &str) -> bool {
    let now = Instant::now();
    let prefix = carry_prefix(conversation, provider);
    let table = carried()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    table
        .iter()
        .any(|(key, entry)| key.starts_with(&prefix) && now.duration_since(entry.at) < CARRY_TTL)
}

/// Store the assistant reasoning from a client-protocol response, keyed by each
/// tool call id. A Chat client that drops `reasoning_content` will still send
/// the tool call back, which is enough to recover the reasoning next turn.
pub fn remember_carry_from_response(
    protocol: &str,
    body: &[u8],
    conversation: &str,
    provider: &str,
) {
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return;
    };
    match protocol {
        "chat" => {
            let Some(message) = value
                .get("choices")
                .and_then(Value::as_array)
                .and_then(|choices| choices.first())
                .and_then(|choice| choice.get("message"))
                .and_then(Value::as_object)
            else {
                return;
            };
            let text = message
                .get("reasoning_content")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(|text| {
                    vec![CarryBlock {
                        text: text.to_string(),
                        signature: None,
                        redacted: false,
                    }]
                })
                .unwrap_or_default();
            for call in message
                .get("tool_calls")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(id) = call.get("id").and_then(Value::as_str) {
                    remember_carry(conversation, provider, id, text.clone());
                }
            }
        }
        "messages" => {
            let Some(content) = value.get("content").and_then(Value::as_array) else {
                return;
            };
            let mut blocks = Vec::new();
            let mut call_ids = Vec::new();
            for block in content {
                match block.get("type").and_then(Value::as_str) {
                    Some("thinking") => {
                        blocks.push(CarryBlock {
                            text: block
                                .get("thinking")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                            signature: block
                                .get("signature")
                                .and_then(Value::as_str)
                                .filter(|signature| !signature.is_empty())
                                .map(str::to_string),
                            redacted: false,
                        });
                    }
                    Some("redacted_thinking") => {
                        blocks.push(CarryBlock {
                            text: String::new(),
                            signature: block
                                .get("data")
                                .and_then(Value::as_str)
                                .filter(|data| !data.is_empty())
                                .map(str::to_string),
                            redacted: true,
                        });
                    }
                    Some("tool_use") => {
                        if let Some(id) = block.get("id").and_then(Value::as_str) {
                            call_ids.push(id.to_string());
                        }
                    }
                    _ => {}
                }
            }
            for id in call_ids {
                remember_carry(conversation, provider, &id, blocks.clone());
            }
        }
        _ => {}
    }
}

/// Store reasoning text for a set of tool calls. Used by the streaming path,
/// which has deltas rather than a complete response body.
pub fn remember_carry_text(conversation: &str, provider: &str, call_ids: &[String], text: &str) {
    if text.is_empty() {
        return;
    }
    let blocks = vec![CarryBlock {
        text: text.to_string(),
        signature: None,
        redacted: false,
    }];
    for call_id in call_ids {
        remember_carry(conversation, provider, call_id, blocks.clone());
    }
}

/// Add carried reasoning to a client request before translation. Chat gets
/// `reasoning_content`; Messages gets the signed thinking blocks back. Other
/// protocols are left alone.
pub fn hydrate_request(
    body: &mut Value,
    protocol: &str,
    conversation: &str,
    provider: &str,
) -> bool {
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return false;
    };
    let mut changed = false;
    match protocol {
        "chat" => {
            for message in messages {
                if message.get("role").and_then(Value::as_str) != Some("assistant") {
                    continue;
                }
                if message
                    .get("reasoning_content")
                    .and_then(Value::as_str)
                    .is_some_and(|text| !text.is_empty())
                {
                    continue;
                }
                let mut pieces = Vec::new();
                for call in message
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let Some(id) = call.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    if let Some(blocks) = carry_for(conversation, provider, id) {
                        for block in blocks {
                            if !block.redacted && !block.text.is_empty() {
                                pieces.push(block.text);
                            }
                        }
                    }
                }
                if !pieces.is_empty() {
                    message["reasoning_content"] = json!(pieces.join("\n"));
                    changed = true;
                }
            }
        }
        "messages" => {
            for message in messages {
                if message.get("role").and_then(Value::as_str) != Some("assistant") {
                    continue;
                }
                let Some(content) = message.get_mut("content").and_then(Value::as_array_mut) else {
                    continue;
                };
                if content.iter().any(|block| {
                    matches!(
                        block.get("type").and_then(Value::as_str),
                        Some("thinking" | "redacted_thinking")
                    )
                }) {
                    continue;
                }
                let mut blocks = Vec::new();
                for block in content.iter() {
                    if block.get("type").and_then(Value::as_str) != Some("tool_use") {
                        continue;
                    }
                    let Some(id) = block.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    for carried in carry_for(conversation, provider, id).unwrap_or_default() {
                        let Some(signature) = carried.signature else {
                            continue;
                        };
                        let block = if carried.redacted {
                            json!({"type": "redacted_thinking", "data": signature})
                        } else {
                            json!({
                                "type": "thinking",
                                "thinking": carried.text,
                                "signature": signature,
                            })
                        };
                        if !blocks.contains(&block) {
                            blocks.push(block);
                        }
                    }
                }
                if !blocks.is_empty() {
                    content.splice(0..0, blocks);
                    changed = true;
                }
            }
        }
        _ => {}
    }
    changed
}
