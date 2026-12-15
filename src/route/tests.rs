use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use super::snapshots::fresh_windows;
use super::{
    CONVERSATION_TTL, PinDrop, PlanKind, RouteTable, USAGE_SNAPSHOT_TTL, UsageWindow,
    expand_backends, pin_ttl,
};
use crate::vendors::Billing;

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
