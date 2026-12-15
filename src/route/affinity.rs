use std::time::Instant;

use super::{CONVERSATION_MAX, CONVERSATION_TTL, ConversationAffinity, Pin, RouteTable, pin_ttl};

impl RouteTable {
    /// Record `provider` for `model` when no live pin exists. A live pin is
    /// kept, including its original timestamp. An expired record for the same
    /// provider steps the stickiness ladder; anything else starts at rung one.
    pub fn remember(&mut self, model: &str, provider: &str, now: Instant) -> bool {
        let mut streak = 0u8;
        if let Some(pin) = self.pins.get(model) {
            if now.saturating_duration_since(pin.recorded_at) <= pin.ttl {
                return false;
            }
            if pin.provider_id == provider {
                streak = pin.streak;
            }
        }
        let streak = streak.saturating_add(1);
        self.pins.insert(
            model.to_string(),
            Pin {
                provider_id: provider.to_string(),
                recorded_at: now,
                ttl: pin_ttl(streak),
                streak,
            },
        );
        true
    }

    /// Drop the pin only when it still names `provider`.
    pub fn forget_if(&mut self, model: &str, provider: &str) -> bool {
        let matches = self
            .pins
            .get(model)
            .is_some_and(|pin| pin.provider_id == provider);
        if matches {
            self.pins.remove(model);
        }
        matches
    }

    /// Record the provider that served a conversation. This is deliberately
    /// separate from the model pin: it is scoped to one conversation and only
    /// a hint, so health, exclusions and capacity still win.
    pub fn note_conversation(&mut self, key: &str, provider: &str, now: Instant) {
        self.conversations
            .retain(|_, entry| now.saturating_duration_since(entry.recorded_at) < CONVERSATION_TTL);
        if self.conversations.len() >= CONVERSATION_MAX
            && !self.conversations.contains_key(key)
            && let Some(oldest) = self
                .conversations
                .iter()
                .min_by_key(|(_, entry)| entry.recorded_at)
                .map(|(key, _)| key.clone())
        {
            self.conversations.remove(&oldest);
        }
        self.conversations.insert(
            key.to_string(),
            ConversationAffinity {
                provider_id: provider.to_string(),
                recorded_at: now,
            },
        );
    }

    /// The provider that last served this conversation, if the record is fresh.
    pub fn conversation_provider(&self, key: &str, now: Instant) -> Option<&str> {
        self.conversations.get(key).and_then(|entry| {
            (now.saturating_duration_since(entry.recorded_at) < CONVERSATION_TTL)
                .then_some(entry.provider_id.as_str())
        })
    }

    /// Drop a conversation preference only when it still names `provider`.
    pub fn forget_conversation(&mut self, key: &str, provider: &str) -> bool {
        let matches = self
            .conversations
            .get(key)
            .is_some_and(|entry| entry.provider_id == provider);
        if matches {
            self.conversations.remove(key);
        }
        matches
    }

    pub fn pin(&self, model: &str) -> Option<&Pin> {
        self.pins.get(model)
    }
}
