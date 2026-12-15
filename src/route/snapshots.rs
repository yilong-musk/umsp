use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use super::{
    BALANCE_SNAPSHOT_TTL, BalanceSample, Capacity, RouteTable, USAGE_SNAPSHOT_TTL, UsageSnapshot,
    UsageWindow,
};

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

    pub(super) fn usage_exhausted(&self, provider: &str, now: Instant) -> bool {
        self.capacity
            .get(provider)
            .map(|capacity| {
                fresh_windows(capacity, now)
                    .iter()
                    .any(|window| window.remaining_fraction <= 0.0)
            })
            .unwrap_or(false)
    }

    pub(super) fn healthy(&self, provider: &str, circuit_closed: bool, now: Instant) -> bool {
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
        if let Some(balance) = fresh_balance(capacity, now)
            && (!balance.is_available || balance.total.is_some_and(|total| total <= 0.0))
        {
            return false;
        }
        true
    }
}

pub(super) fn fresh_windows(capacity: &Capacity, now: Instant) -> Vec<&UsageWindow> {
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
