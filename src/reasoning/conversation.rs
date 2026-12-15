use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::util::hex_encode;

/// Later turns keep the same prefix. Ambiguous prefixes must never share cached reasoning.
pub fn conversation_key(client: &str, model: &str, payload: &Value) -> Option<String> {
    let context = &payload["context"];
    let messages = payload["messages"]
        .as_array()
        .or_else(|| payload["input"].as_array())
        .or_else(|| context["messages"].as_array())
        .map(Vec::as_slice)
        .unwrap_or_default();
    let user = match payload["input"].as_str() {
        Some(input) => input.to_owned(),
        None => {
            let first = messages.iter().find(|item| item["role"] == "user")?;
            text_of_content(&first["content"])
        }
    };
    if user.trim().is_empty() {
        return None;
    }
    let mut hasher = Sha256::new();
    let mut add = |part: &str| {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part.as_bytes());
    };
    add(client);
    add(model);
    for field in [
        &payload["instructions"],
        &payload["system"],
        &context["systemPrompt"],
    ] {
        let text = text_of_content(field);
        if !text.is_empty() {
            add(&text);
        }
    }
    for item in messages.iter().take_while(|item| item["role"] != "user") {
        if matches!(item["role"].as_str(), Some("system" | "developer")) {
            add(&text_of_content(&item["content"]));
        }
    }
    add(&user);
    Some(hex_encode(&hasher.finalize()))
}

fn text_of_content(content: &Value) -> String {
    if let Some(text) = content.as_str() {
        return text.to_string();
    }
    content
        .as_array()
        .map(|parts| {
            parts
                .iter()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("")
        })
        .unwrap_or_default()
}
