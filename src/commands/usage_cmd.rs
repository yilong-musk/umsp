//! `umsp usage` — aggregate the JSONL ledger.

use std::collections::BTreeMap;
use std::path::Path;

use jiff::{Timestamp, ToSpan};
use serde_json::{Value, json};

use crate::cli::{PruneArgs, UsageCmd, UsageFilterArgs, UsageGranularity, UsageHistoryArgs};
use crate::config::Config;
use crate::error::Result;
use crate::usage::{Aggregate, LogStore, RequestRecord};
use crate::usage_archive::{self, HourRow, ProviderTotal};
use crate::util;

pub fn run(path: &Path, cmd: UsageCmd, json: bool) -> Result<i32> {
    let cfg = crate::commands::load_config(path)?;
    let store = LogStore::new(&cfg.server.state_path());
    match cmd {
        UsageCmd::Summary(args) => summary(&store, args, json),
        UsageCmd::ByClient(args) => grouped(&store, args, GroupBy::Client, json, []),
        UsageCmd::ByModel(args) => grouped(&store, args, GroupBy::Model, json, []),
        UsageCmd::ByProtocol(args) => grouped(&store, args, GroupBy::Protocol, json, []),
        UsageCmd::ByProvider(args) => grouped(
            &store,
            args,
            GroupBy::Provider,
            json,
            cfg.providers.into_iter().map(|provider| provider.id),
        ),
        UsageCmd::History(args) => history(&cfg, args, json),
        UsageCmd::Prune(args) => prune(&store, args, cfg.server.log_retention_days, json),
    }
}

fn matches_filters(r: &RequestRecord, args: &UsageFilterArgs) -> bool {
    args.client.as_ref().is_none_or(|c| &r.client == c)
        && args.model.as_ref().is_none_or(|m| &r.requested_model == m)
        && args.provider.as_ref().is_none_or(|p| &r.provider == p)
        && args.protocol.as_ref().is_none_or(|p| &r.protocol == p)
}

fn visit_filtered(
    store: &LogStore,
    args: &UsageFilterArgs,
    mut visit: impl FnMut(RequestRecord),
) -> Result<Timestamp> {
    let since = util::parse_since(&args.since)?;
    store.visit_since(since, |record| {
        if matches_filters(&record, args) {
            visit(record);
        }
    });
    Ok(since)
}

fn summary(store: &LogStore, args: UsageFilterArgs, json: bool) -> Result<i32> {
    let mut agg = Aggregate::default();
    let since = visit_filtered(store, &args, |record| {
        if json {
            agg.record(&record);
        } else {
            agg.record_totals(&record);
        }
    })?;
    if !json {
        println!(
            "{} requests ({} ok, {} errors), tokens in/out {}/{} (cached {}, cache write {}, reasoning {}), avg {} ms",
            agg.requests,
            agg.ok,
            agg.errors,
            agg.prompt_tokens,
            agg.completion_tokens,
            agg.cached_tokens,
            agg.cache_creation_tokens,
            agg.reasoning_tokens,
            agg.avg_duration_ms().round()
        );
        return Ok(0);
    }
    let value = json!({
        // `ok` is the command-status boolean, same as every other --json command;
        // the successful-request count is `ok_requests` so the two never collide.
        "ok": true,
        "since": util::utc_seconds(since),
        "until": util::now_rfc3339(),
        "filters": {
            "client": args.client,
            "model": args.model,
            "provider": args.provider,
            "protocol": args.protocol,
        },
        "requests": agg.requests,
        "ok_requests": agg.ok,
        "errors": agg.errors,
        "prompt_tokens": agg.prompt_tokens,
        "completion_tokens": agg.completion_tokens,
        "cached_tokens": agg.cached_tokens,
        "cache_creation_tokens": agg.cache_creation_tokens,
        "reasoning_tokens": agg.reasoning_tokens,
        "total_tokens": agg.total_tokens,
        "bytes_in": agg.bytes_in,
        "bytes_out": agg.bytes_out,
        "avg_duration_ms": agg.avg_duration_ms(),
        "by_status": agg.by_status,
        "by_protocol": agg.by_protocol,
        "by_client": agg.by_client,
        "by_model": agg.by_model,
        "by_provider": agg.by_provider,
    });
    crate::commands::emit_json(value);
    Ok(0)
}

fn add_hour(agg: &mut HourRow, row: &HourRow) {
    agg.requests += row.requests;
    agg.errors += row.errors;
    agg.prompt_tokens += row.prompt_tokens;
    agg.completion_tokens += row.completion_tokens;
    agg.cached_tokens += row.cached_tokens;
    agg.cache_creation_tokens += row.cache_creation_tokens;
    agg.reasoning_tokens += row.reasoning_tokens;
    agg.bytes_in += row.bytes_in;
    agg.bytes_out += row.bytes_out;
    agg.duration_ms_total += row.duration_ms_total;
}

struct Counters {
    requests: u64,
    errors: u64,
    prompt_tokens: u64,
    completion_tokens: u64,
    cached_tokens: u64,
    cache_creation_tokens: u64,
    reasoning_tokens: u64,
    duration_ms_total: u64,
}

impl Counters {
    fn from_hour(row: &HourRow) -> Self {
        Self {
            requests: row.requests,
            errors: row.errors,
            prompt_tokens: row.prompt_tokens,
            completion_tokens: row.completion_tokens,
            cached_tokens: row.cached_tokens,
            cache_creation_tokens: row.cache_creation_tokens,
            reasoning_tokens: row.reasoning_tokens,
            duration_ms_total: row.duration_ms_total,
        }
    }

    fn from_total(total: &ProviderTotal) -> Self {
        Self {
            requests: total.requests,
            errors: total.errors,
            prompt_tokens: total.prompt_tokens,
            completion_tokens: total.completion_tokens,
            cached_tokens: total.cached_tokens,
            cache_creation_tokens: total.cache_creation_tokens,
            reasoning_tokens: total.reasoning_tokens,
            duration_ms_total: total.duration_ms_total,
        }
    }

    fn to_value(&self, provider: &str) -> Value {
        json!({
            "provider": provider,
            "requests": self.requests,
            "errors": self.errors,
            "prompt_tokens": self.prompt_tokens,
            "completion_tokens": self.completion_tokens,
            "cached_tokens": self.cached_tokens,
            "cache_creation_tokens": self.cache_creation_tokens,
            "reasoning_tokens": self.reasoning_tokens,
            "total_tokens": self.prompt_tokens + self.completion_tokens,
            "avg_duration_ms": if self.requests == 0 {
                0.0
            } else {
                self.duration_ms_total as f64 / self.requests as f64
            },
        })
    }
}

fn history(cfg: &Config, args: UsageHistoryArgs, json: bool) -> Result<i32> {
    let state_dir = cfg.server.state_path();
    let archive_error =
        |e: std::io::Error| crate::error::UmspError::other("ARCHIVE", e.to_string());
    usage_archive::refresh(&state_dir).map_err(archive_error)?;

    let now = util::now_utc();
    let from = if args.since.trim().eq_ignore_ascii_case("all") {
        usage_archive::try_earliest(&state_dir)
            .map_err(archive_error)?
            .unwrap_or_else(|| now - 1.hour())
    } else {
        util::parse_since(&args.since)?
    };
    let until = match args.until.as_deref() {
        Some(raw) => util::parse_since(raw)?,
        None => now,
    };
    if from >= until {
        return Err(crate::error::UmspError::usage(
            "--since must be earlier than --until",
        ));
    }

    let mut rows = usage_archive::try_read_range(&state_dir, from, until).map_err(archive_error)?;
    if let Some(provider) = &args.provider {
        rows.retain(|row| &row.provider == provider);
    }

    let mut table: Vec<Value> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    match args.granularity {
        UsageGranularity::Hour => {
            for row in &rows {
                table.push({
                    let mut value = Counters::from_hour(row).to_value(&row.provider);
                    value["hour"] = json!(row.hour);
                    value
                });
                lines.push(format!(
                    "{}  {:<16} {:>6} req  {:>12} in  {:>9} out  {:>12} total",
                    usage_archive::local_hour_label(&row.hour),
                    row.provider,
                    row.requests,
                    row.prompt_tokens,
                    row.completion_tokens,
                    row.total_tokens()
                ));
            }
        }
        UsageGranularity::Day => {
            let mut buckets: std::collections::BTreeMap<(String, String), HourRow> =
                std::collections::BTreeMap::new();
            for row in &rows {
                let day = usage_archive::local_date(&row.hour).unwrap_or_default();
                let agg = buckets
                    .entry((day.clone(), row.provider.clone()))
                    .or_insert_with(|| HourRow {
                        hour: day,
                        provider: row.provider.clone(),
                        ..HourRow::default()
                    });
                add_hour(agg, row);
            }
            for ((day, provider), agg) in buckets {
                table.push({
                    let mut value = Counters::from_hour(&agg).to_value(&provider);
                    value["day"] = json!(day);
                    value
                });
                lines.push(format!(
                    "{}  {:<16} {:>6} req  {:>12} in  {:>9} out  {:>12} total",
                    day,
                    provider,
                    agg.requests,
                    agg.prompt_tokens,
                    agg.completion_tokens,
                    agg.total_tokens()
                ));
            }
        }
        UsageGranularity::Total => {
            let mut totals = usage_archive::totals(&rows);
            if args.provider.is_none() {
                for provider in &cfg.providers {
                    totals
                        .entry(provider.id.clone())
                        .or_insert_with(|| ProviderTotal {
                            provider: provider.id.clone(),
                            ..ProviderTotal::default()
                        });
                }
            }
            for (_, total) in totals {
                table.push({
                    let mut value = Counters::from_total(&total).to_value(&total.provider);
                    value["first_hour"] = json!(total.first_hour);
                    value["last_hour"] = json!(total.last_hour);
                    value
                });
                lines.push(format!(
                    "{:<16} {:>7} req  {:>14} in  {:>10} out  {:>14} total  {:<17} .. {}",
                    total.provider,
                    total.requests,
                    total.prompt_tokens,
                    total.completion_tokens,
                    total.total_tokens(),
                    if total.first_hour.is_empty() {
                        "-".to_string()
                    } else {
                        usage_archive::local_hour_label(&total.first_hour)
                    },
                    if total.last_hour.is_empty() {
                        "-".to_string()
                    } else {
                        usage_archive::local_hour_label(&total.last_hour)
                    }
                ));
            }
        }
    }

    let granularity = match args.granularity {
        UsageGranularity::Hour => "hour",
        UsageGranularity::Day => "day",
        UsageGranularity::Total => "total",
    };
    let value = json!({
        "ok": true,
        "since": util::utc_seconds(from),
        "until": util::utc_seconds(until),
        "granularity": granularity,
        "rows": table,
    });
    crate::commands::emit(json, value, || lines.join("\n"))?;
    Ok(0)
}

#[derive(Clone, Copy)]
enum GroupBy {
    Client,
    Model,
    Protocol,
    Provider,
}

fn group_rows(
    store: &LogStore,
    args: &UsageFilterArgs,
    by: GroupBy,
    extra_providers: impl IntoIterator<Item = String>,
) -> Result<(Timestamp, BTreeMap<String, Aggregate>)> {
    let mut rows = BTreeMap::<String, Aggregate>::new();
    if args.provider.is_none() {
        for provider in extra_providers {
            rows.entry(provider).or_default();
        }
    }
    let since = visit_filtered(store, args, |mut record| {
        let key = match by {
            GroupBy::Client => &mut record.client,
            GroupBy::Model => &mut record.requested_model,
            GroupBy::Protocol => &mut record.protocol,
            GroupBy::Provider => &mut record.provider,
        };
        rows.entry(std::mem::take(key))
            .or_default()
            .record_totals(&record);
    })?;
    Ok((since, rows))
}

fn grouped(
    store: &LogStore,
    args: UsageFilterArgs,
    by: GroupBy,
    json: bool,
    extra_providers: impl IntoIterator<Item = String>,
) -> Result<i32> {
    let (since, rows) = group_rows(store, &args, by, extra_providers)?;
    if !json {
        let text = rows
            .iter()
            .map(|(key, agg)| {
                format!(
                    "{:<32} {:>6} req  {:>10} in  {:>10} out  {:>10} total  avg {:.0} ms",
                    key,
                    agg.requests,
                    agg.prompt_tokens,
                    agg.completion_tokens,
                    agg.total_tokens,
                    agg.avg_duration_ms()
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        println!("{text}");
        return Ok(0);
    }
    let until = util::now_rfc3339();
    let dim = match by {
        GroupBy::Client => "client",
        GroupBy::Model => "model",
        GroupBy::Protocol => "protocol",
        GroupBy::Provider => "provider",
    };
    let table: Vec<Value> = rows
        .iter()
        .map(|(key, agg)| {
            json!({
                dim: key,
                "requests": agg.requests,
                "errors": agg.errors,
                "prompt_tokens": agg.prompt_tokens,
                "completion_tokens": agg.completion_tokens,
                "cached_tokens": agg.cached_tokens,
                "cache_creation_tokens": agg.cache_creation_tokens,
                "reasoning_tokens": agg.reasoning_tokens,
                "total_tokens": agg.total_tokens,
                "avg_duration_ms": agg.avg_duration_ms(),
            })
        })
        .collect();

    let mut value = json!({
        "ok": true,
        "since": util::utc_seconds(since),
        "until": until,
        "group_by": dim,
    });
    value["rows"] = Value::Array(table);
    crate::commands::emit_json(value);
    Ok(0)
}

fn prune_cutoff(args: &PruneArgs, default_days: u32) -> Result<Timestamp> {
    // `--days N` is the same cutoff as `--before Nd`. When neither is passed,
    // `server.log_retention_days` provides the default. Only whole files with a
    // date stem strictly older than the cutoff date are removed, so today's
    // ledger is never touched.
    match (args.days, args.before.as_deref()) {
        (None, Some(before)) => util::parse_since(before),
        (days, _) => util::parse_since(&format!("{}d", days.unwrap_or(default_days))),
    }
}

fn prune(store: &LogStore, args: PruneArgs, default_days: u32, json: bool) -> Result<i32> {
    let cutoff = prune_cutoff(&args, default_days)?;
    let removed = store
        .prune_before(cutoff)
        .map_err(|e| crate::error::UmspError::other("PRUNE", format!("prune failed: {e}")))?;
    let empty: Vec<String> = Vec::new();
    let paths: Vec<String> = if removed.is_empty() {
        empty
    } else {
        removed.iter().map(|p| p.display().to_string()).collect()
    };
    let keep_days = args
        .days
        .or_else(|| args.before.is_none().then_some(default_days));
    let value = json!({
        "ok": true,
        "before": util::utc_seconds(cutoff),
        "keep_days": keep_days,
        "removed": paths,
        "removed_count": paths.len(),
    });
    crate::commands::emit(json, value, || {
        format!("removed {} ledger file(s)", paths.len())
    })?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(
        client: &str,
        provider: &str,
        protocol: &str,
        model: &str,
        status: u16,
        tokens: (u64, u64),
    ) -> RequestRecord {
        RequestRecord {
            ts: util::utc_millis(util::now_utc()),
            request_id: "req".into(),
            client: client.into(),
            client_ip: None,
            protocol: protocol.into(),
            requested_model: model.into(),
            provider: provider.into(),
            upstream_model: "upstream".into(),
            stream: false,
            status,
            upstream_status: Some(status),
            upstream_body: None,
            prompt_tokens: tokens.0,
            completion_tokens: tokens.1,
            cached_tokens: 0,
            cache_creation_tokens: 0,
            reasoning_tokens: 0,
            ttft_ms: None,
            duration_ms: 10,
            bytes_in: 1,
            bytes_out: 1,
            error_code: None,
            upstream_request_id: None,
            client_disconnected: false,
            fallbacks: 0,
            quirks: vec![],
        }
    }

    fn args() -> UsageFilterArgs {
        UsageFilterArgs {
            since: "24h".into(),
            client: None,
            model: None,
            provider: None,
            protocol: None,
        }
    }

    fn fixture() -> Vec<RequestRecord> {
        vec![
            record("planner", "od", "chat", "od/m", 200, (10, 5)),
            record("planner", "deepseek", "chat", "deepseek/m", 502, (1, 0)),
            record("wallpaper", "od", "responses", "od/m", 200, (7, 3)),
        ]
    }

    fn with_ledger(test: impl FnOnce(&LogStore)) {
        let dir = std::env::temp_dir().join(format!("umsp-usage-{}", util::new_request_id()));
        let store = LogStore::new(&dir);
        for record in fixture() {
            store.append(&record).unwrap();
        }
        test(&store);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn filtered_summaries_match_counts_and_tokens() {
        with_ledger(|store| {
            let cases = [
                (args(), 3, 26),
                (
                    UsageFilterArgs {
                        provider: Some("od".into()),
                        ..args()
                    },
                    2,
                    25,
                ),
                (
                    UsageFilterArgs {
                        model: Some("deepseek/m".into()),
                        ..args()
                    },
                    1,
                    1,
                ),
                (
                    UsageFilterArgs {
                        client: Some("planner".into()),
                        ..args()
                    },
                    2,
                    16,
                ),
                (
                    UsageFilterArgs {
                        protocol: Some("chat".into()),
                        ..args()
                    },
                    2,
                    16,
                ),
                (
                    UsageFilterArgs {
                        client: Some("wallpaper".into()),
                        protocol: Some("responses".into()),
                        ..args()
                    },
                    1,
                    10,
                ),
                (
                    UsageFilterArgs {
                        provider: Some("od".into()),
                        client: Some("planner".into()),
                        model: Some("deepseek/m".into()),
                        ..args()
                    },
                    0,
                    0,
                ),
            ];
            for (filters, requests, tokens) in cases {
                let mut agg = Aggregate::default();
                visit_filtered(store, &filters, |record| agg.record(&record)).unwrap();
                assert_eq!(agg.requests, requests);
                assert_eq!(agg.total_tokens, tokens);
                for counts in [
                    &agg.by_status,
                    &agg.by_protocol,
                    &agg.by_model,
                    &agg.by_client,
                    &agg.by_provider,
                ] {
                    assert_eq!(counts.values().sum::<u64>(), requests);
                }
            }
        });
    }

    #[test]
    fn groups_tokens_by_sorted_dimension() {
        with_ledger(|store| {
            for (by, expected) in [
                (GroupBy::Client, [("planner", 16), ("wallpaper", 10)]),
                (GroupBy::Model, [("deepseek/m", 1), ("od/m", 25)]),
                (GroupBy::Protocol, [("chat", 16), ("responses", 10)]),
                (GroupBy::Provider, [("deepseek", 1), ("od", 25)]),
            ] {
                let (_, rows) = group_rows(store, &args(), by, []).unwrap();
                let totals: Vec<_> = rows
                    .iter()
                    .map(|(key, agg)| (key.as_str(), agg.total_tokens))
                    .collect();
                assert_eq!(totals, expected);
                assert_eq!(rows.values().map(|agg| agg.errors).sum::<u64>(), 1);
            }
        });
    }

    #[test]
    fn by_provider_only_includes_idle_instances_without_a_provider_filter() {
        with_ledger(|store| {
            let providers = || ["od".to_string(), "grok".to_string()];
            let (_, rows) = group_rows(store, &args(), GroupBy::Provider, providers()).unwrap();
            assert_eq!(rows.len(), 3);
            assert_eq!(rows["grok"].requests, 0);
            assert_eq!(rows["grok"].total_tokens, 0);
            assert_eq!(rows["od"].requests, 2);
            assert_eq!(rows["od"].prompt_tokens, 17);
            assert_eq!(rows["od"].completion_tokens, 8);

            let mut filtered = args();
            filtered.provider = Some("od".into());
            let (_, rows) = group_rows(store, &filtered, GroupBy::Provider, providers()).unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows["od"].total_tokens, 25);

            filtered.provider = Some("grok".into());
            let (_, rows) = group_rows(store, &filtered, GroupBy::Provider, providers()).unwrap();
            assert!(rows.is_empty());
        });
    }

    #[test]
    fn prune_days_never_removes_the_current_file() {
        let dir = std::env::temp_dir().join(format!(
            "umsp-prune-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = LogStore::new(&dir);
        std::fs::create_dir_all(store.dir()).unwrap();
        let today = util::local_date(util::now_utc());
        let ancient = today - 40.days();
        std::fs::write(store.dir().join(format!("{today}.jsonl")), "{}\n").unwrap();
        std::fs::write(store.dir().join(format!("{ancient}.jsonl")), "{}\n").unwrap();

        let cutoff = prune_cutoff(
            &PruneArgs {
                before: None,
                days: Some(30),
            },
            30,
        )
        .unwrap();
        let old = store.dir().join(format!("{ancient}.jsonl"));
        assert!(store.prune_before(cutoff).is_err());
        assert!(old.exists());
        std::fs::write(&old, serde_json::to_vec(&fixture()[0]).unwrap()).unwrap();
        assert!(store.prune_before(util::now_utc() + 24.hours()).is_err());
        assert!(old.exists());
        let removed = store.prune_before(cutoff).unwrap();
        assert!(
            usage_archive::archive_dir(&dir)
                .join(format!("{ancient}.jsonl"))
                .exists()
        );
        assert_eq!(removed.len(), 1, "only the 40-day-old file goes");
        assert!(
            store.dir().join(format!("{today}.jsonl")).exists(),
            "today's ledger must survive prune"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn prune_cutoff_accepts_before_and_days() {
        let by_days = prune_cutoff(
            &PruneArgs {
                before: None,
                days: Some(7),
            },
            30,
        )
        .unwrap();
        let by_before = prune_cutoff(
            &PruneArgs {
                before: Some("7d".into()),
                days: None,
            },
            30,
        )
        .unwrap();
        let delta = by_days.duration_since(by_before).as_secs().abs();
        assert!(delta < 5, "7 days either way, got {delta}s apart");
    }

    #[test]
    fn prune_cutoff_falls_back_to_configured_log_retention_days() {
        let from_config = prune_cutoff(
            &PruneArgs {
                before: None,
                days: None,
            },
            14,
        )
        .unwrap();
        let explicit = prune_cutoff(
            &PruneArgs {
                before: None,
                days: Some(14),
            },
            30,
        )
        .unwrap();
        let delta = from_config.duration_since(explicit).as_secs().abs();
        assert!(
            delta < 5,
            "default must honor config retention, got {delta}s"
        );
    }
}
