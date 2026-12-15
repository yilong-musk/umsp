use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::Value;
use sha2::{Digest, Sha256};

/// How long a provider's refusal of a conversation's seals is remembered.
const REFUSAL_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// How many conversation+provider refusal entries are kept.
const REFUSAL_MAX: usize = 1024;
/// How many seal hashes one conversation+provider entry keeps.
const REFUSAL_SEALS_MAX: usize = 1024;

struct Refusal {
    at: Instant,
    seals: HashSet<[u8; 32]>,
}

static REFUSED: OnceLock<Mutex<HashMap<String, Refusal>>> = OnceLock::new();

fn refused() -> &'static Mutex<HashMap<String, Refusal>> {
    REFUSED.get_or_init(|| Mutex::new(HashMap::new()))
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
                if let Some(seal) = item.get("encrypted_content").and_then(Value::as_str)
                    && seals.contains(&seal_hash(seal))
                {
                    if let Some(obj) = item.as_object_mut() {
                        obj.remove("encrypted_content");
                    }
                    removed = true;
                }
                if let Some(parts) = item.get_mut("content").and_then(Value::as_array_mut) {
                    for part in parts {
                        if let Some(seal) = part.get("signature").and_then(Value::as_str)
                            && seals.contains(&seal_hash(seal))
                        {
                            if let Some(obj) = part.as_object_mut() {
                                obj.remove("signature");
                            }
                            removed = true;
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
    if table.len() >= REFUSAL_MAX
        && !table.contains_key(&key)
        && let Some(oldest) = table
            .iter()
            .min_by_key(|(_, entry)| entry.at)
            .map(|(key, _)| key.clone())
    {
        table.remove(&oldest);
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
