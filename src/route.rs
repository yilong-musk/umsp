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

mod affinity;
mod selection;
mod snapshots;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::time::{Duration, Instant};

pub use crate::capacity::{BalanceSample, Capacity, UsageWindow};
pub use selection::expand_backends;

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
