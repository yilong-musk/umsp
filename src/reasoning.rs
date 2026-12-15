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

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::config::Provider;
use crate::util::hex_encode;

/// How long a provider's refusal of a conversation's seals is remembered.
const REFUSAL_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// How many conversation+provider refusal entries are kept.
const REFUSAL_MAX: usize = 1024;
/// How many seal hashes one conversation+provider entry keeps.
const REFUSAL_SEALS_MAX: usize = 1024;
/// How long reasoning carried by a tool call id is remembered.
const CARRY_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// How many conversation+provider+call-id carry entries are kept.
const CARRY_MAX: usize = 4096;

struct Refusal {
    at: Instant,
    seals: HashSet<[u8; 32]>,
}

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

static REFUSED: OnceLock<Mutex<HashMap<String, Refusal>>> = OnceLock::new();
static CARRY: OnceLock<Mutex<HashMap<String, Carry>>> = OnceLock::new();

fn refused() -> &'static Mutex<HashMap<String, Refusal>> {
    REFUSED.get_or_init(|| Mutex::new(HashMap::new()))
}

fn carried() -> &'static Mutex<HashMap<String, Carry>> {
    CARRY.get_or_init(|| Mutex::new(HashMap::new()))
}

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

/// Does an upstream 400 body look like it rejected an opaque reasoning seal?
///
/// The match is deliberately narrow: these are the errors a foreign
/// `encrypted_content` / thinking signature produces, not every 400.
pub fn is_foreign_seal_error(body: &[u8]) -> bool {
    let text = String::from_utf8_lossy(body).to_ascii_lowercase();
    let has = |needle: &str| text.contains(needle);
    if has("invalid_encrypted_content") || has("invalid encrypted content") {
        return true;
    }
    let encrypted = has("encrypted_content") || has("encrypted content");
    encrypted
        && (has("could not be verified")
            || has("could not be decrypted")
            || has("could not decrypt")
            || has("could not verify")
            || has("cannot decrypt")
            || has("unable to decrypt")
            || has("not supported"))
}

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

fn seal_hash(seal: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(seal.as_bytes());
    let digest = hasher.finalize();
    let mut hash = [0u8; 32];
    hash.copy_from_slice(&digest);
    hash
}

/// Hash every opaque reasoning seal in a request body.
pub fn collect_seals(body: &Value) -> HashSet<[u8; 32]> {
    let mut seals = HashSet::new();
    if let Some(input) = body.get("input").and_then(Value::as_array) {
        for item in input {
            if item.get("type").and_then(Value::as_str) != Some("reasoning") {
                continue;
            }
            if let Some(seal) = item.get("encrypted_content").and_then(Value::as_str) {
                seals.insert(seal_hash(seal));
            }
            if let Some(parts) = item.get("content").and_then(Value::as_array) {
                for part in parts {
                    if let Some(seal) = part.get("signature").and_then(Value::as_str) {
                        seals.insert(seal_hash(seal));
                    }
                }
            }
        }
    }
    if let Some(messages) = body.get("messages").and_then(Value::as_array) {
        for message in messages {
            if let Some(parts) = message.get("content").and_then(Value::as_array) {
                for part in parts {
                    if !matches!(
                        part.get("type").and_then(Value::as_str),
                        Some("thinking" | "redacted_thinking")
                    ) {
                        continue;
                    }
                    for key in ["signature", "data"] {
                        if let Some(seal) = part.get(key).and_then(Value::as_str) {
                            seals.insert(seal_hash(seal));
                        }
                    }
                }
            }
            if let Some(details) = message.get("reasoning_details").and_then(Value::as_array) {
                for detail in details {
                    for key in ["data", "signature", "encrypted_content"] {
                        if let Some(seal) = detail.get(key).and_then(Value::as_str) {
                            seals.insert(seal_hash(seal));
                        }
                    }
                }
            }
        }
    }
    seals
}

/// Remove the requested seals, keeping readable reasoning text and summaries.
pub fn strip_seals(body: &mut Value, seals: &HashSet<[u8; 32]>) -> bool {
    if seals.is_empty() {
        return false;
    }
    let mut changed = false;
    if let Some(input) = body.get_mut("input").and_then(Value::as_array_mut) {
        let mut kept = Vec::with_capacity(input.len());
        for mut item in input.drain(..) {
            if item.get("type").and_then(Value::as_str) == Some("reasoning") {
                let mut removed = false;
                if let Some(seal) = item.get("encrypted_content").and_then(Value::as_str) {
                    if seals.contains(&seal_hash(seal)) {
                        if let Some(obj) = item.as_object_mut() {
                            obj.remove("encrypted_content");
                        }
                        removed = true;
                    }
                }
                if let Some(parts) = item.get_mut("content").and_then(Value::as_array_mut) {
                    for part in parts {
                        if let Some(seal) = part.get("signature").and_then(Value::as_str) {
                            if seals.contains(&seal_hash(seal)) {
                                if let Some(obj) = part.as_object_mut() {
                                    obj.remove("signature");
                                }
                                removed = true;
                            }
                        }
                    }
                }
                if removed && reasoning_is_empty(&item) {
                    changed = true;
                    continue;
                }
                if removed {
                    changed = true;
                }
            }
            kept.push(item);
        }
        *input = kept;
    }
    if let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) {
        for message in messages {
            if let Some(parts) = message.get_mut("content").and_then(Value::as_array_mut) {
                let before = parts.len();
                parts.retain(|part| {
                    if !matches!(
                        part.get("type").and_then(Value::as_str),
                        Some("thinking" | "redacted_thinking")
                    ) {
                        return true;
                    }
                    part.get("signature")
                        .and_then(Value::as_str)
                        .is_none_or(|seal| !seals.contains(&seal_hash(seal)))
                        && part
                            .get("data")
                            .and_then(Value::as_str)
                            .is_none_or(|seal| !seals.contains(&seal_hash(seal)))
                });
                changed |= parts.len() != before;
            }
            if let Some(details) = message
                .get_mut("reasoning_details")
                .and_then(Value::as_array_mut)
            {
                let before = details.len();
                details.retain(|detail| {
                    ["data", "signature", "encrypted_content"]
                        .iter()
                        .all(|key| {
                            detail
                                .get(*key)
                                .and_then(Value::as_str)
                                .is_none_or(|seal| !seals.contains(&seal_hash(seal)))
                        })
                });
                changed |= details.len() != before;
            }
        }
    }
    changed
}

fn reasoning_is_empty(item: &Value) -> bool {
    let empty = |value: Option<&Value>| {
        value.and_then(Value::as_array).is_none_or(|parts| {
            parts.is_empty()
                || parts.iter().all(|part| {
                    part.get("text")
                        .and_then(Value::as_str)
                        .is_none_or(str::is_empty)
                })
        })
    };
    empty(item.get("content")) && empty(item.get("summary"))
}

fn refusal_key(conversation: &str, provider: &str) -> String {
    format!("{conversation}|{provider}")
}

/// Remember which seals this conversation's provider refused. Entries expire
/// after 24h and the table is capped, so a one-off rejection cannot grow
/// without bound.
pub fn remember_refused(conversation: &str, provider: &str, seals: &HashSet<[u8; 32]>) {
    if seals.is_empty() {
        return;
    }
    let now = Instant::now();
    let key = refusal_key(conversation, provider);
    let mut table = refused()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    table.retain(|_, entry| now.duration_since(entry.at) < REFUSAL_TTL);
    if table.len() >= REFUSAL_MAX && !table.contains_key(&key) {
        if let Some(oldest) = table
            .iter()
            .min_by_key(|(_, entry)| entry.at)
            .map(|(key, _)| key.clone())
        {
            table.remove(&oldest);
        }
    }
    let entry = table.entry(key).or_insert_with(|| Refusal {
        at: now,
        seals: HashSet::new(),
    });
    entry.at = now;
    let room = REFUSAL_SEALS_MAX.saturating_sub(entry.seals.len());
    entry.seals.extend(seals.iter().take(room).copied());
}

/// Strip seals this conversation's provider refused earlier.
pub fn strip_refused(body: &mut Value, conversation: &str, provider: &str) -> Vec<String> {
    let now = Instant::now();
    let key = refusal_key(conversation, provider);
    let seals = {
        let mut table = refused()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        table.retain(|_, entry| now.duration_since(entry.at) < REFUSAL_TTL);
        table
            .get(&key)
            .map(|entry| entry.seals.clone())
            .unwrap_or_default()
    };
    if strip_seals(body, &seals) {
        vec!["reasoning_stripped:refused".to_string()]
    } else {
        Vec::new()
    }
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
    if table.len() >= CARRY_MAX && !table.contains_key(&key) {
        if let Some(oldest) = table
            .iter()
            .min_by_key(|(_, entry)| entry.at)
            .map(|(key, _)| key.clone())
        {
            table.remove(&oldest);
        }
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
}
