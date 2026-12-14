//! Provider selection and per-model stickiness.
//!
//! Selection reads in-memory capacity snapshots and never calls upstreams;
//! a missing or expired snapshot counts as "no data". Subscription plans are
//! always tried before metered accounts: subscriptions are ordered by their
//! tightest remaining fraction (no usage data counts as 0%), while metered
//! providers are shuffled among the healthy ones. The provider that serves a
//! model sticks for a duration that grows with each consecutive re-selection
//! (see [`PIN_TTLS`]). The operator-facing rules are in
//! `docs/model-routing.md` ("Provider selection").

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{BuildHasher, Hasher};
use std::time::{Duration, Instant};

pub use crate::capacity::{BalanceSample, Capacity, UsageWindow};
use crate::vendors::Billing;

/// Stickiness ladder. The first successful selection holds for five minutes,
/// and each later selection of the same provider (after the previous window
/// expired without a failure) steps one rung up, capped at one hour. A
/// provider failure clears the model's record and the next success starts at
/// the first rung again. Later successes inside a live window never extend it.
pub const PIN_TTLS: &[Duration] = &[
    Duration::from_secs(5 * 60),
    Duration::from_secs(30 * 60),
    Duration::from_secs(60 * 60),
];

/// Duration for the `streak`-th consecutive selection (1-based).
pub fn pin_ttl(streak: u8) -> Duration {
    let index = (usize::from(streak.max(1)) - 1).min(PIN_TTLS.len() - 1);
    PIN_TTLS[index]
}
/// A usage snapshot is refreshed every four minutes; five keeps one miss fresh.
pub const USAGE_SNAPSHOT_TTL: Duration = Duration::from_secs(5 * 60);
/// Balance is refreshed on a five-minute poll, so the snapshot outlives one miss.
pub const BALANCE_SNAPSHOT_TTL: Duration = Duration::from_secs(10 * 60);
/// How long a conversation keeps preferring the provider that last served it.
pub const CONVERSATION_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// How many conversation preferences are kept.
pub const CONVERSATION_MAX: usize = 1024;

/// Read-only snapshot for admin surfaces.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageSnapshot {
    pub remaining_fraction: f64,
    pub windows: usize,
    pub reset_in_s: Option<u64>,
}

/// The provider a model is sticking to.
#[derive(Debug, Clone)]
pub struct Pin {
    pub provider_id: String,
    pub recorded_at: Instant,
    /// How long this record stays in force.
    pub ttl: Duration,
    /// Consecutive selections that led to this record (1 = first rung).
    pub streak: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanKind {
    /// The live pin. Try this provider and nobody else until it fails.
    Pinned,
    /// Healthy providers in selection order.
    Ranked,
    /// Nobody is healthy. Walk config order and let the circuit breaker decide.
    Circuit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinDrop {
    Expired,
    Ineligible,
    Unhealthy,
    Unreachable,
}

impl PinDrop {
    pub fn as_str(self) -> &'static str {
        match self {
            PinDrop::Expired => "expired",
            PinDrop::Ineligible => "ineligible",
            PinDrop::Unhealthy => "unhealthy",
            PinDrop::Unreachable => "unreachable",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub provider_ids: Vec<String>,
    pub kind: PlanKind,
    /// Remove this pin before using `provider_ids`. The id is the one that was
    /// stored, so a newer pin written by another request is left alone. An
    /// `Expired` pin is not removed: it carries the streak that the next
    /// success of the same provider steps up, so the caller keeps it and lets
    /// selection replace it.
    pub drop: Option<(String, PinDrop)>,
}

#[derive(Debug, Default)]
pub struct RouteTable {
    capacity: HashMap<String, Capacity>,
    pins: HashMap<String, Pin>,
    conversations: HashMap<String, ConversationAffinity>,
}

#[derive(Debug, Clone)]
struct ConversationAffinity {
    provider_id: String,
    recorded_at: Instant,
}

impl RouteTable {
    pub fn note_usage(&mut self, provider: &str, windows: Vec<UsageWindow>) {
        let mut by_duration: BTreeMap<Duration, UsageWindow> = BTreeMap::new();
        for mut window in windows {
            if window.remaining_fraction.is_finite() {
                window.remaining_fraction = window.remaining_fraction.clamp(0.0, 1.0);
                by_duration.insert(window.duration, window);
            }
        }
        self.capacity
            .entry(provider.to_string())
            .or_default()
            .windows = by_duration.into_values().collect();
    }

    pub fn note_balance(
        &mut self,
        provider: &str,
        is_available: bool,
        total: Option<f64>,
        observed_at: Instant,
    ) {
        let total = total.filter(|value| value.is_finite());
        self.capacity
            .entry(provider.to_string())
            .or_default()
            .balance = Some(BalanceSample {
            is_available,
            total,
            observed_at,
        });
    }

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
        if self.conversations.len() >= CONVERSATION_MAX && !self.conversations.contains_key(key) {
            if let Some(oldest) = self
                .conversations
                .iter()
                .min_by_key(|(_, entry)| entry.recorded_at)
                .map(|(key, _)| key.clone())
            {
                self.conversations.remove(&oldest);
            }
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

    /// Tightest fresh usage window for `provider`, if one exists.
    pub fn usage_summary(&self, provider: &str, now: Instant) -> Option<UsageSnapshot> {
        let capacity = self.capacity.get(provider)?;
        let windows = fresh_windows(capacity, now);
        let tightest = windows
            .iter()
            .map(|window| window.remaining_fraction)
            .min_by(f64::total_cmp)?;
        let reset_in_s = windows
            .iter()
            .filter_map(|window| window.reset_at)
            .min()
            .and_then(|reset_at| reset_at.checked_duration_since(now))
            .map(|duration| duration.as_secs());
        Some(UsageSnapshot {
            remaining_fraction: tightest,
            windows: windows.len(),
            reset_in_s,
        })
    }

    /// `candidates` is config order, already limited to providers that can
    /// serve this request. `billing` maps every candidate to its billing
    /// class. `closed` is true when that provider's circuit is `closed`.
    /// `excluded` are providers this request has already failed.
    ///
    /// When `use_pin` is false the stored pin is neither consulted nor dropped.
    #[allow(clippy::too_many_arguments)]
    pub fn plan(
        &self,
        model: &str,
        candidates: &[String],
        billing: &HashMap<String, Billing>,
        excluded: &HashSet<String>,
        closed: &HashMap<String, bool>,
        now: Instant,
        use_pin: bool,
    ) -> Plan {
        self.plan_with_preference(
            model, candidates, billing, excluded, closed, now, use_pin, None,
        )
    }

    /// Like [`plan`](Self::plan), with an optional conversation preference.
    ///
    /// A healthy preferred provider leads the ranked list even when it is
    /// metered and a subscription is available: staying on one provider is
    /// what keeps prompt cache and reasoning state valid. The preference never
    /// overrides an exclusion, an open circuit, an exhausted quota, or a
    /// provider that cannot serve the model; the model pin and the normal
    /// billing order still apply when it is unusable.
    #[allow(clippy::too_many_arguments)]
    pub fn plan_with_preference(
        &self,
        model: &str,
        candidates: &[String],
        billing: &HashMap<String, Billing>,
        excluded: &HashSet<String>,
        closed: &HashMap<String, bool>,
        now: Instant,
        use_pin: bool,
        preferred: Option<&str>,
    ) -> Plan {
        let mut drop = None;
        let mut live_pin = None;
        if use_pin {
            if let Some(pin) = self.pins.get(model) {
                let reason = if now.saturating_duration_since(pin.recorded_at) > pin.ttl {
                    Some(PinDrop::Expired)
                } else if excluded.contains(&pin.provider_id) {
                    Some(PinDrop::Unreachable)
                } else if !candidates.iter().any(|id| id == &pin.provider_id) {
                    Some(PinDrop::Ineligible)
                } else if !self.healthy(
                    &pin.provider_id,
                    closed.get(&pin.provider_id).copied().unwrap_or(false),
                    now,
                ) {
                    Some(PinDrop::Unhealthy)
                } else {
                    None
                };
                if let Some(reason) = reason {
                    drop = Some((pin.provider_id.clone(), reason));
                } else {
                    live_pin = Some(pin.provider_id.clone());
                }
            }
        }

        if let Some(preferred) = preferred {
            if self.selectable(preferred, candidates, excluded, closed, now) {
                let mut plan = self.ranked(candidates, billing, excluded, closed, now, drop);
                if let Some(position) = plan.provider_ids.iter().position(|id| id == preferred) {
                    let id = plan.provider_ids.remove(position);
                    plan.provider_ids.insert(0, id);
                }
                return plan;
            }
        }

        if let Some(pin) = live_pin {
            return Plan {
                provider_ids: vec![pin],
                kind: PlanKind::Pinned,
                drop: None,
            };
        }
        self.ranked(candidates, billing, excluded, closed, now, drop)
    }

    fn selectable(
        &self,
        provider: &str,
        candidates: &[String],
        excluded: &HashSet<String>,
        closed: &HashMap<String, bool>,
        now: Instant,
    ) -> bool {
        !excluded.contains(provider)
            && candidates.iter().any(|id| id == provider)
            && !self.usage_exhausted(provider, now)
            && self.healthy(
                provider,
                closed.get(provider).copied().unwrap_or(false),
                now,
            )
    }

    fn ranked(
        &self,
        candidates: &[String],
        billing: &HashMap<String, Billing>,
        excluded: &HashSet<String>,
        closed: &HashMap<String, bool>,
        now: Instant,
        drop: Option<(String, PinDrop)>,
    ) -> Plan {
        let eligible: Vec<(usize, &str)> = candidates
            .iter()
            .enumerate()
            .filter(|(_, id)| !excluded.contains(id.as_str()) && !self.usage_exhausted(id, now))
            .map(|(index, id)| (index, id.as_str()))
            .collect();
        let healthy: Vec<(usize, &str)> = eligible
            .iter()
            .copied()
            .filter(|(_, id)| self.healthy(id, closed.get(*id).copied().unwrap_or(false), now))
            .collect();
        if healthy.is_empty() {
            return Plan {
                provider_ids: eligible.iter().map(|(_, id)| (*id).to_string()).collect(),
                kind: PlanKind::Circuit,
                drop,
            };
        }
        let mut subscriptions = Vec::new();
        let mut metered = Vec::new();
        for (index, id) in healthy {
            match billing.get(id).copied().unwrap_or(Billing::Metered) {
                Billing::Subscription => subscriptions.push((index, id)),
                Billing::Metered => metered.push((index, id)),
            }
        }
        subscriptions.sort_by(|left, right| {
            self.cmp_subscription(left.1, right.1, now)
                .then_with(|| left.0.cmp(&right.0))
        });
        shuffle(&mut metered);
        let provider_ids = subscriptions
            .into_iter()
            .chain(metered)
            .map(|(_, id)| id.to_string())
            .collect();
        Plan {
            provider_ids,
            kind: PlanKind::Ranked,
            drop,
        }
    }

    fn usage_exhausted(&self, provider: &str, now: Instant) -> bool {
        self.capacity
            .get(provider)
            .map(|capacity| {
                fresh_windows(capacity, now)
                    .iter()
                    .any(|window| window.remaining_fraction <= 0.0)
            })
            .unwrap_or(false)
    }

    fn healthy(&self, provider: &str, circuit_closed: bool, now: Instant) -> bool {
        if !circuit_closed {
            return false;
        }
        let Some(capacity) = self.capacity.get(provider) else {
            return true;
        };
        let windows = fresh_windows(capacity, now);
        if !windows.is_empty() {
            return windows.iter().all(|window| window.remaining_fraction > 0.0);
        }
        if let Some(balance) = fresh_balance(capacity, now) {
            if !balance.is_available || balance.total.is_some_and(|total| total <= 0.0) {
                return false;
            }
        }
        true
    }

    /// Subscription order: the tightest remaining fraction first. A provider
    /// with no fresh usage data has no measured quota and counts as 0%, so it
    /// sorts ahead of every measured subscription. A later window breaks a
    /// tie, then configuration order (added by the caller).
    fn cmp_subscription(&self, left: &str, right: &str, now: Instant) -> std::cmp::Ordering {
        let mut left_ratios = self.fresh_fractions(left, now);
        let mut right_ratios = self.fresh_fractions(right, now);
        if left_ratios.is_empty() {
            left_ratios.push(0.0);
        }
        if right_ratios.is_empty() {
            right_ratios.push(0.0);
        }
        left_ratios.sort_by(f64::total_cmp);
        right_ratios.sort_by(f64::total_cmp);
        for index in 0..left_ratios.len().max(right_ratios.len()) {
            let left_ratio = left_ratios.get(index).copied().unwrap_or(f64::INFINITY);
            let right_ratio = right_ratios.get(index).copied().unwrap_or(f64::INFINITY);
            let order = left_ratio.total_cmp(&right_ratio);
            if order != std::cmp::Ordering::Equal {
                return order;
            }
        }
        std::cmp::Ordering::Equal
    }

    fn fresh_fractions(&self, provider: &str, now: Instant) -> Vec<f64> {
        self.capacity
            .get(provider)
            .map(|capacity| {
                fresh_windows(capacity, now)
                    .into_iter()
                    .map(|window| window.remaining_fraction)
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// Fisher-Yates shuffle seeded from the standard library's random hasher.
/// Metered providers do not carry a pin, so every selection can spread load.
fn shuffle<T>(items: &mut [T]) {
    if items.len() < 2 {
        return;
    }
    let mut state = std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish()
        | 1;
    for index in (1..items.len()).rev() {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let swap = (state as usize) % (index + 1);
        items.swap(index, swap);
    }
}

fn fresh_windows(capacity: &Capacity, now: Instant) -> Vec<&UsageWindow> {
    let mut by_duration: BTreeMap<Duration, &UsageWindow> = BTreeMap::new();
    for window in &capacity.windows {
        if window_fresh(window, now) {
            by_duration.insert(window.duration, window);
        }
    }
    by_duration.into_values().collect()
}

fn window_fresh(window: &UsageWindow, now: Instant) -> bool {
    if !window.remaining_fraction.is_finite() {
        return false;
    }
    if now.saturating_duration_since(window.observed_at) > USAGE_SNAPSHOT_TTL {
        return false;
    }
    window.reset_at.is_none_or(|reset_at| reset_at > now)
}

fn fresh_balance(capacity: &Capacity, now: Instant) -> Option<&BalanceSample> {
    capacity.balance.as_ref().filter(|balance| {
        now.saturating_duration_since(balance.observed_at) <= BALANCE_SNAPSHOT_TTL
    })
}

/// Backends in `provider_order`. Every backend of a provider is kept, in the
/// order it appears in `backends`, except pairs listed in `skipped`.
pub fn expand_backends(
    provider_order: &[String],
    backends: &[(String, String)],
    skipped: &HashSet<(String, String)>,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for provider in provider_order {
        for (id, upstream) in backends {
            if id == provider && !skipped.contains(&(id.clone(), upstream.clone())) {
                out.push((id.clone(), upstream.clone()));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> Instant {
        Instant::now()
    }

    fn earlier(now: Instant, age: Duration) -> Instant {
        now.checked_sub(age)
            .expect("test instant is old enough to subtract")
    }

    fn window(now: Instant, duration_s: u64, remaining_fraction: f64) -> UsageWindow {
        UsageWindow {
            duration: Duration::from_secs(duration_s),
            remaining_fraction,
            reset_at: Some(now + Duration::from_secs(duration_s)),
            observed_at: now,
        }
    }

    fn ids(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_string()).collect()
    }

    fn all_closed(names: &[&str]) -> HashMap<String, bool> {
        names
            .iter()
            .map(|name| ((*name).to_string(), true))
            .collect()
    }

    fn subs(names: &[&str]) -> HashMap<String, Billing> {
        names
            .iter()
            .map(|name| ((*name).to_string(), Billing::Subscription))
            .collect()
    }

    fn billed(names: &[(&str, Billing)]) -> HashMap<String, Billing> {
        names
            .iter()
            .map(|(name, class)| ((*name).to_string(), *class))
            .collect()
    }

    #[test]
    fn subscription_precedes_metered_and_unknown_subscription_counts_as_zero() {
        let now = now();
        let mut table = RouteTable::default();
        table.note_usage("metered-a", vec![window(now, 7 * 86400, 0.9)]);
        table.note_usage("metered-b", vec![window(now, 7 * 86400, 0.1)]);
        table.note_usage("sub-known", vec![window(now, 7 * 86400, 0.5)]);
        let candidates = ids(&["metered-a", "sub-known", "metered-b", "sub-unknown"]);
        let plan = table.plan(
            "m",
            &candidates,
            &billed(&[
                ("metered-a", Billing::Metered),
                ("metered-b", Billing::Metered),
                ("sub-known", Billing::Subscription),
                ("sub-unknown", Billing::Subscription),
            ]),
            &HashSet::new(),
            &all_closed(&["metered-a", "sub-known", "metered-b", "sub-unknown"]),
            now,
            true,
        );
        assert_eq!(plan.kind, PlanKind::Ranked);
        assert_eq!(
            &plan.provider_ids[..2],
            &ids(&["sub-unknown", "sub-known"]),
            "unknown subscription (0%) sorts first, then the measured one"
        );
        let mut tail = plan.provider_ids[2..].to_vec();
        tail.sort();
        assert_eq!(
            tail,
            ids(&["metered-a", "metered-b"]),
            "metered providers keep their whole set in random order"
        );
    }

    #[test]
    fn unknown_subscription_sorts_before_measured_subscription() {
        let now = now();
        let mut table = RouteTable::default();
        table.note_usage("measured", vec![window(now, 7 * 86400, 0.4)]);
        table.note_balance("funded", true, Some(3.0), now);
        let plan = table.plan(
            "m",
            &ids(&["funded", "unknown", "measured"]),
            &billed(&[
                ("funded", Billing::Metered),
                ("unknown", Billing::Subscription),
                ("measured", Billing::Subscription),
            ]),
            &HashSet::new(),
            &all_closed(&["funded", "unknown", "measured"]),
            now,
            true,
        );
        assert_eq!(plan.kind, PlanKind::Ranked);
        assert_eq!(
            plan.provider_ids,
            ids(&["unknown", "measured", "funded"]),
            "unknown subscription counts as 0%; metered comes last"
        );
    }

    #[test]
    fn the_tightest_remaining_fraction_is_compared_first() {
        let now = now();
        let mut table = RouteTable::default();
        table.note_usage(
            "a",
            vec![window(now, 5 * 3600, 0.2), window(now, 7 * 86400, 0.01)],
        );
        table.note_usage(
            "b",
            vec![window(now, 5 * 3600, 0.1), window(now, 7 * 86400, 1.0)],
        );
        let plan = table.plan(
            "m",
            &ids(&["a", "b"]),
            &subs(&["a", "b"]),
            &HashSet::new(),
            &all_closed(&["a", "b"]),
            now,
            true,
        );
        assert_eq!(plan.provider_ids, ids(&["a", "b"]));
    }

    #[test]
    fn the_second_smallest_fraction_breaks_a_tie() {
        let now = now();
        let mut table = RouteTable::default();
        table.note_usage(
            "a",
            vec![window(now, 5 * 3600, 0.1), window(now, 7 * 86400, 0.9)],
        );
        table.note_usage(
            "b",
            vec![window(now, 5 * 3600, 0.1), window(now, 7 * 86400, 0.4)],
        );
        let plan = table.plan(
            "m",
            &ids(&["a", "b"]),
            &subs(&["a", "b"]),
            &HashSet::new(),
            &all_closed(&["a", "b"]),
            now,
            true,
        );
        assert_eq!(plan.provider_ids, ids(&["b", "a"]));
    }

    #[test]
    fn a_spent_window_is_not_healthy() {
        let now = now();
        let mut table = RouteTable::default();
        table.note_usage(
            "spent",
            vec![window(now, 5 * 3600, 0.0), window(now, 7 * 86400, 0.4)],
        );
        table.note_usage("left", vec![window(now, 5 * 3600, 0.3)]);
        let plan = table.plan(
            "m",
            &ids(&["spent", "left"]),
            &subs(&["spent", "left"]),
            &HashSet::new(),
            &all_closed(&["spent", "left"]),
            now,
            true,
        );
        assert_eq!(plan.kind, PlanKind::Ranked);
        assert_eq!(plan.provider_ids, ids(&["left"]));
    }

    #[test]
    fn a_spent_provider_is_skipped_even_when_nobody_else_is_healthy() {
        let now = now();
        let mut table = RouteTable::default();
        table.note_usage("spent", vec![window(now, 7 * 86400, 0.0)]);
        let plan = table.plan(
            "m",
            &ids(&["spent"]),
            &subs(&["spent"]),
            &HashSet::new(),
            &all_closed(&["spent"]),
            now,
            true,
        );
        assert_eq!(plan.kind, PlanKind::Circuit);
        assert!(plan.provider_ids.is_empty());
    }

    #[test]
    fn an_unavailable_balance_is_not_healthy() {
        let now = now();
        let mut table = RouteTable::default();
        table.note_balance("deepseek", false, Some(0.0), now);
        let mut closed = all_closed(&["deepseek"]);
        closed.insert("other".into(), true);
        let plan = table.plan(
            "m",
            &ids(&["deepseek", "other"]),
            &billed(&[
                ("deepseek", Billing::Metered),
                ("other", Billing::Subscription),
            ]),
            &HashSet::new(),
            &closed,
            now,
            true,
        );
        assert_eq!(plan.provider_ids, ids(&["other"]));
    }

    #[test]
    fn an_open_circuit_waits_until_nobody_healthy_remains() {
        let now = now();
        let table = RouteTable::default();
        let mut closed = all_closed(&["od", "deepseek"]);
        closed.insert("od".into(), false);
        let plan = table.plan(
            "m",
            &ids(&["od", "deepseek"]),
            &subs(&["od", "deepseek"]),
            &HashSet::new(),
            &closed,
            now,
            true,
        );
        assert_eq!(plan.kind, PlanKind::Ranked);
        assert_eq!(plan.provider_ids, ids(&["deepseek"]));

        closed.insert("deepseek".into(), false);
        let plan = table.plan(
            "m",
            &ids(&["od", "deepseek"]),
            &subs(&["od", "deepseek"]),
            &HashSet::new(),
            &closed,
            now,
            true,
        );
        assert_eq!(plan.kind, PlanKind::Circuit);
        assert_eq!(plan.provider_ids, ids(&["od", "deepseek"]));
    }

    #[test]
    fn a_window_without_a_reset_expires_after_the_snapshot_ttl() {
        let now = now();
        let mut table = RouteTable::default();
        table.note_usage(
            "od",
            vec![UsageWindow {
                duration: Duration::from_secs(5 * 3600),
                remaining_fraction: 1.0,
                reset_at: None,
                observed_at: earlier(now, USAGE_SNAPSHOT_TTL + Duration::from_secs(1)),
            }],
        );
        table.note_balance("deepseek", true, Some(5.0), now);
        let plan = table.plan(
            "m",
            &ids(&["od", "deepseek"]),
            &billed(&[
                ("od", Billing::Subscription),
                ("deepseek", Billing::Metered),
            ]),
            &HashSet::new(),
            &all_closed(&["od", "deepseek"]),
            now,
            true,
        );
        assert_eq!(plan.provider_ids, ids(&["od", "deepseek"]));
    }

    #[test]
    fn a_window_past_its_reset_is_ignored_even_if_just_observed() {
        let now = now();
        let mut table = RouteTable::default();
        table.note_usage(
            "od",
            vec![UsageWindow {
                duration: Duration::from_secs(5 * 3600),
                remaining_fraction: 1.0,
                reset_at: Some(earlier(now, Duration::from_secs(1))),
                observed_at: now,
            }],
        );
        let plan = table.plan(
            "m",
            &ids(&["od", "plain"]),
            &billed(&[("od", Billing::Subscription), ("plain", Billing::Metered)]),
            &HashSet::new(),
            &all_closed(&["od", "plain"]),
            now,
            true,
        );
        assert_eq!(plan.provider_ids, ids(&["od", "plain"]));
    }

    #[test]
    fn a_future_reset_does_not_rescue_a_stale_snapshot() {
        let now = now();
        let mut table = RouteTable::default();
        table.note_usage(
            "od",
            vec![UsageWindow {
                duration: Duration::from_secs(5 * 3600),
                remaining_fraction: 1.0,
                reset_at: Some(now + Duration::from_secs(3600)),
                observed_at: earlier(now, USAGE_SNAPSHOT_TTL + Duration::from_secs(1)),
            }],
        );
        let capacity = table.capacity.get("od").unwrap();
        assert!(fresh_windows(capacity, now).is_empty());
    }

    #[test]
    fn a_live_pin_is_the_only_candidate() {
        let now = now();
        let mut table = RouteTable::default();
        table.note_usage("od", vec![window(now, 5 * 3600, 1.0)]);
        table.note_usage("other", vec![window(now, 5 * 3600, 0.5)]);
        assert!(table.remember("m", "od", earlier(now, Duration::from_secs(60))));
        let plan = table.plan(
            "m",
            &ids(&["od", "other"]),
            &subs(&["od", "other"]),
            &HashSet::new(),
            &all_closed(&["od", "other"]),
            now,
            true,
        );
        assert_eq!(plan.kind, PlanKind::Pinned);
        assert_eq!(plan.provider_ids, ids(&["od"]));
        assert!(plan.drop.is_none());
    }

    #[test]
    fn a_pin_at_exactly_its_ttl_is_still_live() {
        let now = now();
        let mut table = RouteTable::default();
        table.remember("m", "od", earlier(now, pin_ttl(1)));
        let plan = table.plan(
            "m",
            &ids(&["od", "other"]),
            &subs(&["od", "other"]),
            &HashSet::new(),
            &all_closed(&["od", "other"]),
            now,
            true,
        );
        assert_eq!(plan.kind, PlanKind::Pinned);
        assert_eq!(plan.provider_ids, ids(&["od"]));
    }

    #[test]
    fn an_expired_pin_is_reported_and_selection_runs() {
        let now = now();
        let mut table = RouteTable::default();
        table.note_usage("stale", vec![window(now, 5 * 3600, 1.0)]);
        table.note_usage("fresh", vec![window(now, 5 * 3600, 0.5)]);
        table.remember(
            "m",
            "stale",
            earlier(now, pin_ttl(1) + Duration::from_secs(1)),
        );
        let plan = table.plan(
            "m",
            &ids(&["stale", "fresh"]),
            &billed(&[
                ("stale", Billing::Subscription),
                ("fresh", Billing::Subscription),
            ]),
            &HashSet::new(),
            &all_closed(&["stale", "fresh"]),
            now,
            true,
        );
        assert_eq!(plan.kind, PlanKind::Ranked);
        assert_eq!(plan.provider_ids, ids(&["fresh", "stale"]));
        assert_eq!(plan.drop, Some(("stale".to_string(), PinDrop::Expired)));
    }

    #[test]
    fn repeated_selections_step_the_stickiness_ladder_and_cap() {
        let start = now();
        let mut table = RouteTable::default();
        let steps = [5 * 60, 30 * 60, 60 * 60, 60 * 60, 60 * 60];
        let mut at = start;
        for (index, expected) in steps.iter().enumerate() {
            assert!(table.remember("m", "od", at), "selection {}", index + 1);
            let pin = table.pin("m").unwrap();
            assert_eq!(pin.streak as usize, index + 1);
            assert_eq!(pin.ttl, Duration::from_secs(*expected));
            assert_eq!(pin_ttl(pin.streak), pin.ttl);
            at += pin.ttl + Duration::from_secs(1);
        }
    }

    #[test]
    fn a_different_provider_restarts_the_ladder() {
        let start = now();
        let mut table = RouteTable::default();
        assert!(table.remember("m", "od", start));
        let later = start + pin_ttl(1) + Duration::from_secs(1);
        assert!(table.remember("m", "other", later));
        let pin = table.pin("m").unwrap();
        assert_eq!(pin.provider_id, "other");
        assert_eq!(pin.streak, 1);
        assert_eq!(pin.ttl, pin_ttl(1));
    }

    #[test]
    fn a_metered_pin_is_honored() {
        let now = now();
        let mut table = RouteTable::default();
        table.remember("m", "od", now);
        let plan = table.plan(
            "m",
            &ids(&["od", "other"]),
            &billed(&[("od", Billing::Metered), ("other", Billing::Metered)]),
            &HashSet::new(),
            &all_closed(&["od", "other"]),
            now,
            true,
        );
        assert_eq!(plan.kind, PlanKind::Pinned);
        assert_eq!(plan.provider_ids, ids(&["od"]));
        assert!(plan.drop.is_none());
    }

    #[test]
    fn forgetting_the_pin_restarts_the_ladder() {
        let start = now();
        let mut table = RouteTable::default();
        assert!(table.remember("m", "od", start));
        let later = start + pin_ttl(1) + Duration::from_secs(1);
        assert!(table.remember("m", "od", later));
        assert_eq!(table.pin("m").unwrap().streak, 2);
        assert!(table.forget_if("m", "od"));
        assert!(table.remember("m", "od", later + Duration::from_secs(1)));
        assert_eq!(table.pin("m").unwrap().streak, 1);
    }

    #[test]
    fn an_unhealthy_pin_is_dropped() {
        let now = now();
        let mut table = RouteTable::default();
        table.remember("m", "od", now);
        let mut closed = all_closed(&["od", "other"]);
        closed.insert("od".into(), false);
        let plan = table.plan(
            "m",
            &ids(&["od", "other"]),
            &subs(&["od", "other"]),
            &HashSet::new(),
            &closed,
            now,
            true,
        );
        assert_eq!(plan.provider_ids, ids(&["other"]));
        assert_eq!(plan.drop, Some(("od".into(), PinDrop::Unhealthy)));
    }

    #[test]
    fn a_pin_the_request_cannot_use_is_ineligible() {
        let now = now();
        let mut table = RouteTable::default();
        table.remember("m", "grok", now);
        let plan = table.plan(
            "m",
            &ids(&["od"]),
            &subs(&["od"]),
            &HashSet::new(),
            &all_closed(&["od"]),
            now,
            true,
        );
        assert_eq!(plan.provider_ids, ids(&["od"]));
        assert_eq!(plan.drop, Some(("grok".into(), PinDrop::Ineligible)));
    }

    #[test]
    fn remember_does_not_refresh_or_replace_a_live_pin() {
        let now = now();
        let mut table = RouteTable::default();
        let recorded = earlier(now, Duration::from_secs(30));
        assert!(table.remember("m", "od", recorded));
        assert!(!table.remember("m", "od", now));
        assert!(!table.remember("m", "other", now));
        let pin = table.pin("m").unwrap();
        assert_eq!(pin.provider_id, "od");
        assert_eq!(pin.recorded_at, recorded);
    }

    #[test]
    fn forget_if_leaves_a_different_provider_in_place() {
        let now = now();
        let mut table = RouteTable::default();
        table.remember("m", "od", now);
        assert!(!table.forget_if("m", "other"));
        assert!(table.pin("m").is_some());
        assert!(table.forget_if("m", "od"));
        assert!(table.pin("m").is_none());
    }

    #[test]
    fn config_order_breaks_ties_inside_subscriptions() {
        let now = now();
        let table = RouteTable::default();
        let plan = table.plan(
            "m",
            &ids(&["second", "first"]),
            &subs(&["second", "first"]),
            &HashSet::new(),
            &all_closed(&["second", "first"]),
            now,
            true,
        );
        assert_eq!(plan.provider_ids, ids(&["second", "first"]));
    }

    #[test]
    fn ignoring_the_pin_leaves_it_in_place() {
        let now = now();
        let mut table = RouteTable::default();
        table.remember("m", "od", now);
        let plan = table.plan(
            "m",
            &ids(&["deepseek"]),
            &subs(&["deepseek"]),
            &HashSet::new(),
            &all_closed(&["deepseek"]),
            now,
            false,
        );
        assert!(plan.drop.is_none());
        assert_eq!(plan.provider_ids, ids(&["deepseek"]));
        assert_eq!(table.pin("m").unwrap().provider_id, "od");
    }

    #[test]
    fn metered_order_is_shuffled_but_keeps_every_provider() {
        let now = now();
        let table = RouteTable::default();
        let candidates = ids(&["a", "b", "c"]);
        let classes = billed(&[
            ("a", Billing::Metered),
            ("b", Billing::Metered),
            ("c", Billing::Metered),
        ]);
        let mut observed = std::collections::HashSet::new();
        for _ in 0..64 {
            let plan = table.plan(
                "m",
                &candidates,
                &classes,
                &HashSet::new(),
                &all_closed(&["a", "b", "c"]),
                now,
                true,
            );
            assert_eq!(plan.kind, PlanKind::Ranked);
            let mut sorted = plan.provider_ids.clone();
            sorted.sort();
            assert_eq!(sorted, candidates, "a shuffle must keep the whole set");
            observed.insert(plan.provider_ids.join(","));
        }
        assert!(
            observed.len() > 1,
            "metered selection should vary between requests: {observed:?}"
        );
    }

    #[test]
    fn a_conversation_preference_leads_even_a_metered_provider() {
        let now = now();
        let table = RouteTable::default();
        let candidates = ids(&["sub", "metered"]);
        let classes = billed(&[
            ("sub", Billing::Subscription),
            ("metered", Billing::Metered),
        ]);
        let plan = table.plan_with_preference(
            "m",
            &candidates,
            &classes,
            &HashSet::new(),
            &all_closed(&["sub", "metered"]),
            now,
            true,
            Some("metered"),
        );
        assert_eq!(plan.kind, PlanKind::Ranked);
        assert_eq!(plan.provider_ids, ids(&["metered", "sub"]));
    }

    #[test]
    fn a_conversation_preference_yields_to_an_open_circuit() {
        let now = now();
        let table = RouteTable::default();
        let candidates = ids(&["sub", "metered"]);
        let classes = billed(&[
            ("sub", Billing::Subscription),
            ("metered", Billing::Metered),
        ]);
        let mut closed = all_closed(&["sub", "metered"]);
        closed.insert("metered".to_string(), false);
        let plan = table.plan_with_preference(
            "m",
            &candidates,
            &classes,
            &HashSet::new(),
            &closed,
            now,
            true,
            Some("metered"),
        );
        assert_eq!(plan.provider_ids, ids(&["sub"]));
        assert_eq!(plan.kind, PlanKind::Ranked);
    }

    #[test]
    fn a_conversation_preference_yields_to_an_exhausted_quota() {
        let now = now();
        let mut table = RouteTable::default();
        table.note_usage("metered", vec![window(now, 7 * 86400, 0.0)]);
        let candidates = ids(&["metered", "sub"]);
        let classes = billed(&[
            ("metered", Billing::Metered),
            ("sub", Billing::Subscription),
        ]);
        let plan = table.plan_with_preference(
            "m",
            &candidates,
            &classes,
            &HashSet::new(),
            &all_closed(&["metered", "sub"]),
            now,
            true,
            Some("metered"),
        );
        assert_eq!(plan.provider_ids, ids(&["sub"]));
    }

    #[test]
    fn a_live_model_pin_is_ignored_when_the_conversation_preference_differs() {
        let now = now();
        let mut table = RouteTable::default();
        assert!(table.remember("m", "sub", now));
        let candidates = ids(&["sub", "metered"]);
        let classes = billed(&[
            ("sub", Billing::Subscription),
            ("metered", Billing::Metered),
        ]);
        let plan = table.plan_with_preference(
            "m",
            &candidates,
            &classes,
            &HashSet::new(),
            &all_closed(&["sub", "metered"]),
            now,
            true,
            Some("metered"),
        );
        assert_eq!(plan.kind, PlanKind::Ranked);
        assert_eq!(plan.provider_ids, ids(&["metered", "sub"]));
        assert!(plan.drop.is_none());
        assert_eq!(table.pin("m").unwrap().provider_id, "sub");
    }

    #[test]
    fn conversation_memory_expires_after_a_day() {
        let now = now();
        let mut table = RouteTable::default();
        table.note_conversation("conversation", "od", now);
        assert_eq!(table.conversation_provider("conversation", now), Some("od"));
        assert_eq!(
            table.conversation_provider("conversation", now + CONVERSATION_TTL),
            None
        );
        table.note_conversation("conversation", "deepseek", now + CONVERSATION_TTL);
        assert_eq!(
            table.conversation_provider("conversation", now + CONVERSATION_TTL),
            Some("deepseek")
        );
    }

    #[test]
    fn expand_keeps_later_backends_of_the_same_provider() {
        let backends = vec![
            ("od".to_string(), "first".to_string()),
            ("od".to_string(), "second".to_string()),
            ("deepseek".to_string(), "flash".to_string()),
        ];
        let mut skipped = HashSet::new();
        skipped.insert(("od".to_string(), "first".to_string()));
        let order = ids(&["od", "deepseek"]);
        assert_eq!(
            expand_backends(&order, &backends, &skipped),
            vec![
                ("od".to_string(), "second".to_string()),
                ("deepseek".to_string(), "flash".to_string()),
            ]
        );
    }
}
