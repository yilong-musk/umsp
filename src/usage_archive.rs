//! Durable hourly usage archive.
//!
//! The per-request JSONL ledger is pruned after `server.log_retention_days`,
//! which makes long-range usage questions impossible. This archive keeps one
//! line per provider per hour instead. It is derived from the ledger (the
//! ledger stays the source of truth) and is **never** pruned by
//! `umsp usage prune`, so provider totals survive ledger rotation.
//!
//! Layout: `state_dir/usage/hourly/YYYY-MM-DD.jsonl`, one file per ledger
//! day (local date, same stem as `logs/YYYY-MM-DD.jsonl`). Each line:
//! `{hour, provider, requests, errors, prompt_tokens, ...}` where `hour` is
//! the UTC top of the hour. A ledger day is rebuilt whenever its size or
//! mtime changes; unchanged days are skipped via `.sources.json`.
//!
//! A request that starts before midnight and finishes after it is written to
//! the next day's ledger file; its `hour` therefore predates the file stem.
//! Queries read one day of slack on both sides, so those rows are found.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, Duration, Local, SecondsFormat, Timelike, Utc};
use serde::{Deserialize, Serialize};

use crate::usage::RequestRecord;

/// One provider's counters for one UTC hour.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HourRow {
    /// UTC top of the hour, RFC3339.
    pub hour: String,
    pub provider: String,
    pub requests: u64,
    pub errors: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub cached_tokens: u64,
    pub cache_creation_tokens: u64,
    pub reasoning_tokens: u64,
    pub bytes_in: u64,
    pub bytes_out: u64,
    pub duration_ms_total: u64,
}

impl HourRow {
    pub fn total_tokens(&self) -> u64 {
        self.prompt_tokens + self.completion_tokens
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
struct SourceMeta {
    len: u64,
    mtime_s: u64,
    mtime_ns: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct SourceState {
    files: BTreeMap<String, SourceMeta>,
}

pub fn archive_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("usage").join("hourly")
}

fn sources_path(state_dir: &Path) -> PathBuf {
    archive_dir(state_dir).join(".sources.json")
}

fn source_meta(meta: &fs::Metadata) -> SourceMeta {
    let (mtime_s, mtime_ns) = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|d| (d.as_secs(), d.subsec_nanos()))
        .unwrap_or((0, 0));
    SourceMeta {
        len: meta.len(),
        mtime_s,
        mtime_ns,
    }
}

fn read_state(state_dir: &Path) -> SourceState {
    fs::read_to_string(sources_path(state_dir))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn write_state(state_dir: &Path, state: &SourceState) -> io::Result<()> {
    let raw = serde_json::to_string(state).map_err(io::Error::other)?;
    let path = sources_path(state_dir);
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, raw)?;
    fs::rename(tmp, path)
}

fn hour_of(ts: &str) -> Option<DateTime<Utc>> {
    let ts = DateTime::parse_from_rfc3339(ts).ok()?.with_timezone(&Utc);
    ts.with_minute(0)
        .and_then(|t| t.with_second(0))
        .and_then(|t| t.with_nanosecond(0))
}

fn build_day(log_path: &Path) -> io::Result<Vec<HourRow>> {
    let raw = fs::read_to_string(log_path)?;
    let mut buckets: BTreeMap<(String, String), HourRow> = BTreeMap::new();
    for line in raw.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(record) = serde_json::from_str::<RequestRecord>(line) else {
            continue;
        };
        // Pre-routing failures have no provider: they never reached an
        // upstream, so they are not part of any provider's lifetime.
        if record.provider.is_empty() {
            continue;
        }
        let Some(hour) = hour_of(&record.ts) else {
            continue;
        };
        let key = (
            hour.to_rfc3339_opts(SecondsFormat::Secs, true),
            record.provider.clone(),
        );
        let row = buckets.entry(key.clone()).or_insert_with(|| HourRow {
            hour: key.0,
            provider: key.1,
            ..HourRow::default()
        });
        row.requests += 1;
        if record.status >= 400 {
            row.errors += 1;
        }
        row.prompt_tokens += record.prompt_tokens;
        row.completion_tokens += record.completion_tokens;
        row.cached_tokens += record.cached_tokens;
        row.cache_creation_tokens += record.cache_creation_tokens;
        row.reasoning_tokens += record.reasoning_tokens;
        row.bytes_in += record.bytes_in;
        row.bytes_out += record.bytes_out;
        row.duration_ms_total += record.duration_ms;
    }
    Ok(buckets.into_values().collect())
}

fn write_day(path: &Path, rows: &[HourRow]) -> io::Result<()> {
    let mut out = String::new();
    for row in rows {
        out.push_str(&serde_json::to_string(row).map_err(io::Error::other)?);
        out.push('\n');
    }
    let tmp = path.with_extension("jsonl.tmp");
    fs::write(&tmp, out)?;
    fs::rename(tmp, path)
}

/// Rebuild every ledger day whose size or mtime changed since the last run.
///
/// Returns the number of rebuilt days. Safe to call from the server tick and
/// from `umsp usage`: concurrent writers produce the same rows and each file
/// replacement is atomic.
pub fn refresh(state_dir: &Path) -> io::Result<usize> {
    let logs = state_dir.join("logs");
    let dir = archive_dir(state_dir);
    fs::create_dir_all(&dir)?;
    let mut state = read_state(state_dir);
    let mut rebuilt = 0;

    let entries = match fs::read_dir(&logs) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
            continue;
        }
        let Some(stem) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(str::to_string)
        else {
            continue;
        };
        let meta = entry.metadata()?;
        let current = source_meta(&meta);
        let archived = dir.join(format!("{stem}.jsonl"));
        if state.files.get(&stem) == Some(&current) && archived.exists() {
            continue;
        }
        let rows = build_day(&path)?;
        write_day(&archived, &rows)?;
        state.files.insert(stem, current);
        rebuilt += 1;
    }

    // Forget sources that no longer exist (pruned ledgers); their archive
    // files stay in place.
    state
        .files
        .retain(|stem, _| logs.join(format!("{stem}.jsonl")).exists());
    write_state(state_dir, &state)?;
    Ok(rebuilt)
}

/// Read archive rows whose hour falls in `[from, to)`.
pub fn read_range(state_dir: &Path, from: DateTime<Utc>, to: DateTime<Utc>) -> Vec<HourRow> {
    let dir = archive_dir(state_dir);
    let Ok(_) = fs::create_dir_all(&dir) else {
        return Vec::new();
    };
    let start = (from.with_timezone(&Local).date_naive() - Duration::days(1))
        .format("%Y-%m-%d")
        .to_string();
    let end = (to.with_timezone(&Local).date_naive() + Duration::days(1))
        .format("%Y-%m-%d")
        .to_string();
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(_) => return Vec::new(),
    };
    let mut rows = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if stem < start.as_str() || stem > end.as_str() {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        for line in raw.lines() {
            let Ok(row) = serde_json::from_str::<HourRow>(line) else {
                continue;
            };
            let Ok(hour) = DateTime::parse_from_rfc3339(&row.hour) else {
                continue;
            };
            let hour = hour.with_timezone(&Utc);
            if hour >= from && hour < to {
                rows.push(row);
            }
        }
    }
    rows.sort_by(|a, b| (&a.hour, &a.provider).cmp(&(&b.hour, &b.provider)));
    rows
}

/// Lifetime totals for one provider (over the rows passed in).
#[derive(Debug, Clone, Default, Serialize)]
pub struct ProviderTotal {
    pub provider: String,
    pub requests: u64,
    pub errors: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub cached_tokens: u64,
    pub cache_creation_tokens: u64,
    pub reasoning_tokens: u64,
    pub bytes_in: u64,
    pub bytes_out: u64,
    pub duration_ms_total: u64,
    pub first_hour: String,
    pub last_hour: String,
}

impl ProviderTotal {
    pub fn total_tokens(&self) -> u64 {
        self.prompt_tokens + self.completion_tokens
    }

    pub fn avg_duration_ms(&self) -> f64 {
        if self.requests == 0 {
            0.0
        } else {
            self.duration_ms_total as f64 / self.requests as f64
        }
    }
}

/// Sum rows per provider; `first_hour` / `last_hour` follow the provider's
/// own traffic (the archive is the lifetime record).
pub fn totals(rows: &[HourRow]) -> BTreeMap<String, ProviderTotal> {
    let mut out: BTreeMap<String, ProviderTotal> = BTreeMap::new();
    for row in rows {
        let agg = out
            .entry(row.provider.clone())
            .or_insert_with(|| ProviderTotal {
                provider: row.provider.clone(),
                first_hour: row.hour.clone(),
                last_hour: row.hour.clone(),
                ..ProviderTotal::default()
            });
        if row.hour < agg.first_hour {
            agg.first_hour = row.hour.clone();
        }
        if row.hour > agg.last_hour {
            agg.last_hour = row.hour.clone();
        }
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
    out
}

/// Earliest archived hour, for `--since all` reporting.
pub fn earliest(state_dir: &Path) -> Option<DateTime<Utc>> {
    let dir = archive_dir(state_dir);
    let entries = fs::read_dir(dir).ok()?;
    let mut earliest: Option<DateTime<Utc>> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        for line in raw.lines() {
            let Ok(row) = serde_json::from_str::<HourRow>(line) else {
                continue;
            };
            if let Ok(hour) = DateTime::parse_from_rfc3339(&row.hour) {
                let hour = hour.with_timezone(&Utc);
                earliest = Some(earliest.map_or(hour, |current| current.min(hour)));
            }
        }
    }
    earliest
}

/// Local date key for a UTC hour, used by `--granularity day`.
pub fn local_date(hour: &str) -> Option<String> {
    let hour = DateTime::parse_from_rfc3339(hour).ok()?;
    Some(
        hour.with_timezone(&Local)
            .date_naive()
            .format("%Y-%m-%d")
            .to_string(),
    )
}

/// Local-hour label for humans; JSON keeps the UTC hour.
pub fn local_hour_label(hour: &str) -> String {
    DateTime::parse_from_rfc3339(hour)
        .map(|h| h.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|_| hour.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::RequestRecord;

    fn record(ts: &str, provider: &str, status: u16, tokens: (u64, u64)) -> RequestRecord {
        RequestRecord {
            ts: ts.to_string(),
            request_id: "req".into(),
            client: "c".into(),
            client_ip: None,
            protocol: "chat".into(),
            requested_model: "m".into(),
            provider: provider.into(),
            upstream_model: "u".into(),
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
            duration_ms: 100,
            bytes_in: 10,
            bytes_out: 20,
            error_code: None,
            upstream_request_id: None,
            client_disconnected: false,
            fallbacks: 0,
            quirks: vec![],
        }
    }

    fn temp_state(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("umsp-archive-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("logs")).unwrap();
        dir
    }

    fn write_log(dir: &Path, date: &str, records: &[RequestRecord]) {
        let mut raw = String::new();
        for record in records {
            raw.push_str(&serde_json::to_string(record).unwrap());
            raw.push('\n');
        }
        fs::write(dir.join("logs").join(format!("{date}.jsonl")), raw).unwrap();
    }

    #[test]
    fn builds_hourly_buckets_and_is_idempotent() {
        let dir = temp_state("build");
        write_log(
            &dir,
            "2026-12-10",
            &[
                record("2026-12-10T01:10:00Z", "od", 200, (10, 5)),
                record("2026-12-10T01:50:00Z", "od", 502, (7, 3)),
                record("2026-12-10T02:05:00Z", "deepseek", 200, (1, 1)),
            ],
        );
        assert_eq!(refresh(&dir).unwrap(), 1);
        let rows = read_range(
            &dir,
            "2026-12-10T00:00:00Z".parse::<DateTime<Utc>>().unwrap(),
            "2026-12-11T00:00:00Z".parse::<DateTime<Utc>>().unwrap(),
        );
        assert_eq!(rows.len(), 2);
        let od = rows.iter().find(|r| r.provider == "od").unwrap();
        assert_eq!(od.hour, "2026-12-10T01:00:00Z");
        assert_eq!(od.requests, 2);
        assert_eq!(od.errors, 1);
        assert_eq!(od.prompt_tokens, 17);
        assert_eq!(od.completion_tokens, 8);
        assert_eq!(od.total_tokens(), 25);
        assert_eq!(od.duration_ms_total, 200);
        // Unchanged ledger is not rebuilt.
        assert_eq!(refresh(&dir).unwrap(), 0);

        let totals = totals(&rows);
        assert_eq!(totals["od"].requests, 2);
        assert_eq!(totals["od"].first_hour, "2026-12-10T01:00:00Z");
        assert_eq!(totals["od"].last_hour, "2026-12-10T01:00:00Z");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rebuilds_when_the_ledger_changes_and_filters_by_hour() {
        let dir = temp_state("range");
        write_log(
            &dir,
            "2026-12-10",
            &[record("2026-12-10T01:10:00Z", "od", 200, (10, 5))],
        );
        assert_eq!(refresh(&dir).unwrap(), 1);
        let mut extra = record("2026-12-10T03:20:00Z", "od", 200, (2, 2));
        extra.request_id = "req2".into();
        let mut raw = fs::read_to_string(dir.join("logs/2026-12-10.jsonl")).unwrap();
        raw.push_str(&serde_json::to_string(&extra).unwrap());
        raw.push('\n');
        fs::write(dir.join("logs/2026-12-10.jsonl"), raw).unwrap();
        assert_eq!(refresh(&dir).unwrap(), 1);

        let rows = read_range(
            &dir,
            "2026-12-10T02:00:00Z".parse::<DateTime<Utc>>().unwrap(),
            "2026-12-10T04:00:00Z".parse::<DateTime<Utc>>().unwrap(),
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].hour, "2026-12-10T03:00:00Z");
        assert_eq!(rows[0].total_tokens(), 4);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn skips_pre_routing_rows_without_a_provider() {
        let dir = temp_state("noroute");
        let mut pre = record("2026-12-10T01:10:00Z", "", 404, (0, 0));
        pre.request_id = "pre".into();
        write_log(
            &dir,
            "2026-12-10",
            &[pre, record("2026-12-10T01:20:00Z", "od", 200, (2, 1))],
        );
        refresh(&dir).unwrap();
        let rows = read_range(
            &dir,
            "2026-12-10T00:00:00Z".parse::<DateTime<Utc>>().unwrap(),
            "2026-12-11T00:00:00Z".parse::<DateTime<Utc>>().unwrap(),
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].provider, "od");
        assert_eq!(rows[0].requests, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn archive_survives_ledger_removal() {
        let dir = temp_state("survive");
        write_log(
            &dir,
            "2026-12-10",
            &[record("2026-12-10T01:10:00Z", "od", 200, (10, 5))],
        );
        refresh(&dir).unwrap();
        // Simulate `usage prune`: the ledger file disappears, the archive stays.
        fs::remove_file(dir.join("logs/2026-12-10.jsonl")).unwrap();
        refresh(&dir).unwrap();
        let rows = read_range(
            &dir,
            "2026-12-10T00:00:00Z".parse::<DateTime<Utc>>().unwrap(),
            "2026-12-11T00:00:00Z".parse::<DateTime<Utc>>().unwrap(),
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].requests, 1);
        let _ = fs::remove_dir_all(&dir);
    }
}
