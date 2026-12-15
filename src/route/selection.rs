use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, Hasher};
use std::time::Instant;

use super::snapshots::fresh_windows;
use super::{PinDrop, Plan, PlanKind, RouteTable};
use crate::vendors::Billing;

impl RouteTable {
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
        if use_pin && let Some(pin) = self.pins.get(model) {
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

        if let Some(preferred) = preferred
            && self.selectable(preferred, candidates, excluded, closed, now)
        {
            let mut plan = self.ranked(candidates, billing, excluded, closed, now, drop);
            if let Some(position) = plan.provider_ids.iter().position(|id| id == preferred) {
                let id = plan.provider_ids.remove(position);
                plan.provider_ids.insert(0, id);
            }
            return plan;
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
