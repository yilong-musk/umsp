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
//! the UTC top of the hour. Each checkpoint binds a complete ledger prefix
//! to the exact archive file published by atomic rename.
//!
//! A request that starts before midnight and finishes after it is written to
//! the next day's ledger file; its `hour` therefore predates the file stem.
//! Queries read one day of slack on both sides, so those rows are found.

use crate::util::{UsageFileLock, atomic_write};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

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
    device: u64,
    inode: u64,
    ctime_s: i64,
    ctime_ns: i64,
    mtime_s: i64,
    mtime_ns: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Checkpoint {
    source: SourceMeta,
    archive: SourceMeta,
    offset: u64,
    terminated: bool,
    boundary: String,
}

#[derive(Default, Serialize, Deserialize)]
struct SourceState {
    files: BTreeMap<String, Checkpoint>,
}

pub fn archive_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("usage").join("hourly")
}

fn sources_path(state_dir: &Path) -> PathBuf {
    archive_dir(state_dir).join(".sources.json")
}

fn source_meta(meta: &fs::Metadata) -> SourceMeta {
    SourceMeta {
        len: meta.len(),
        device: meta.dev(),
        inode: meta.ino(),
        ctime_s: meta.ctime(),
        ctime_ns: meta.ctime_nsec(),
        mtime_s: meta.mtime(),
        mtime_ns: meta.mtime_nsec(),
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
    atomic_write(&path, raw.as_bytes(), 0o600)
}

fn hour_of(ts: &str) -> Option<DateTime<Utc>> {
    let ts = DateTime::parse_from_rfc3339(ts).ok()?.with_timezone(&Utc);
    ts.with_minute(0)
        .and_then(|t| t.with_second(0))
        .and_then(|t| t.with_nanosecond(0))
}

fn boundary(file: &mut fs::File, offset: u64) -> io::Result<String> {
    let mut buf = [0u8; 4096];
    let len = offset.min(buf.len() as u64) as usize;
    let mut digest = Sha256::new();
    for start in [0, offset - len as u64] {
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(&mut buf[..len])?;
        digest.update(&buf[..len]);
    }
    Ok(crate::util::hex_encode(&digest.finalize()))
}

fn update_day(
    log_path: &Path,
    archive: &Path,
    source: SourceMeta,
    prior: Option<&Checkpoint>,
    pruning: bool,
) -> io::Result<Checkpoint> {
    let mut file = fs::File::open(log_path)?;
    let mut buckets = BTreeMap::new();
    let mut offset = 0;
    let prior = prior.filter(|p| {
        p.terminated
            && p.source.device == source.device
            && p.source.inode == source.inode
            && source.len > p.source.len
            && p.offset <= p.source.len
    });
    if let Some(previous) = prior {
        if boundary(&mut file, previous.offset)? == previous.boundary {
            for line in io::BufReader::new(fs::File::open(archive)?).lines() {
                let row: HourRow = serde_json::from_str(&line?).map_err(io::Error::other)?;
                buckets.insert((row.hour.clone(), row.provider.clone()), row);
            }
            offset = previous.offset;
        }
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut reader = io::BufReader::new((&mut file).take(source.len - offset));
    let mut line = Vec::new();
    let mut terminated = true;
    loop {
        line.clear();
        let count = reader.read_until(b'\n', &mut line)?;
        if count == 0 {
            break;
        }
        let invalid = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "invalid ledger record at {} byte {}",
                    log_path.display(),
                    offset
                ),
            )
        };
        if line.iter().all(u8::is_ascii_whitespace) {
            offset += count as u64;
            continue;
        }
        let record: RequestRecord = match serde_json::from_slice(&line) {
            Ok(record) => record,
            Err(err) if !pruning && !line.ends_with(b"\n") && err.is_eof() => break,
            Err(_) => return Err(invalid()),
        };
        terminated = line.ends_with(b"\n");
        let hour = if record.provider.is_empty() {
            None
        } else {
            Some(hour_of(&record.ts).ok_or_else(invalid)?)
        };
        offset += count as u64;
        // Pre-routing failures have no provider: they never reached an
        // upstream, so they are not part of any provider's lifetime.
        let Some(hour) = hour else {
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
        if record.failed() {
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
    let end = source_meta(&fs::symlink_metadata(log_path)?);
    if end != source
        && (pruning
            || end.len <= source.len
            || end.device != source.device
            || end.inode != source.inode)
    {
        return Err(io::Error::other(format!(
            "ledger changed during archive: {}",
            log_path.display()
        )));
    }
    let boundary = boundary(&mut file, offset)?;
    write_day(archive, buckets.into_values())?;
    Ok(Checkpoint {
        source,
        offset,
        terminated,
        boundary,
        archive: source_meta(&fs::metadata(archive)?),
    })
}

fn write_day(path: &Path, rows: impl Iterator<Item = HourRow>) -> io::Result<()> {
    let mut out = String::new();
    for row in rows {
        out.push_str(&serde_json::to_string(&row).map_err(io::Error::other)?);
        out.push('\n');
    }
    atomic_write(path, out.as_bytes(), 0o600)
}

/// Resume append-only days and rebuild changed or replaced ledgers.
pub fn refresh(state_dir: &Path) -> io::Result<usize> {
    let _lock = UsageFileLock::acquire(&sources_path(state_dir))?;
    refresh_locked(state_dir, None).map(|(count, _)| count)
}

pub(crate) fn prune(state_dir: &Path, cutoff: DateTime<Utc>) -> io::Result<Vec<PathBuf>> {
    if cutoff > Utc::now() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "prune cutoff cannot be in the future",
        ));
    }
    let _lock = UsageFileLock::acquire(&sources_path(state_dir))?;
    let cutoff = cutoff.with_timezone(&Local).date_naive();
    let (_, candidates) = refresh_locked(state_dir, Some(cutoff))?;
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    for dir in [
        archive_dir(state_dir),
        state_dir.join("usage"),
        state_dir.to_path_buf(),
    ] {
        fs::File::open(dir)?.sync_all()?;
    }
    let mut removed = Vec::new();
    for (path, expected) in candidates {
        if source_meta(&fs::symlink_metadata(&path)?) != expected {
            return Err(io::Error::other(format!(
                "ledger changed during prune: {}",
                path.display()
            )));
        }
        fs::remove_file(&path)?;
        removed.push(path);
    }
    Ok(removed)
}

type PruneCandidates = Vec<(PathBuf, SourceMeta)>;

fn refresh_locked(
    state_dir: &Path,
    cutoff: Option<chrono::NaiveDate>,
) -> io::Result<(usize, PruneCandidates)> {
    let mut candidates = Vec::new();
    let logs = state_dir.join("logs");
    let dir = archive_dir(state_dir);
    fs::create_dir_all(&dir)?;
    let mut state = read_state(state_dir);
    let mut rebuilt = 0;

    let entries = match fs::read_dir(&logs) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((0, candidates)),
        Err(e) => return Err(e),
    };

    for entry in entries {
        let entry = entry?;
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
        let Ok(date) = chrono::NaiveDate::parse_from_str(&stem, "%Y-%m-%d") else {
            continue;
        };
        if date.format("%Y-%m-%d").to_string() != stem
            || !entry.file_type()?.is_file()
            || cutoff.is_some_and(|cut| date >= cut || date >= Local::now().date_naive())
        {
            continue;
        }
        let meta = entry.metadata()?;
        let current = source_meta(&meta);
        let archived = dir.join(format!("{stem}.jsonl"));
        // After a crash between the two renames the archive identity differs.
        // Never apply an older offset to newer counters.
        let prior = state.files.get(&stem).filter(|checkpoint| {
            cutoff.is_none()
                && fs::symlink_metadata(&archived)
                    .is_ok_and(|meta| source_meta(&meta) == checkpoint.archive)
        });
        if prior.is_some_and(|p| p.source == current) {
            continue;
        }
        let checkpoint = update_day(&path, &archived, current, prior, cutoff.is_some())?;
        if cutoff.is_some() {
            candidates.push((path, checkpoint.source.clone()));
        }
        state.files.insert(stem, checkpoint);
        rebuilt += 1;
    }

    // Forget sources that no longer exist (pruned ledgers); their archive
    // files stay in place.
    let previous_count = state.files.len();
    state
        .files
        .retain(|stem, _| logs.join(format!("{stem}.jsonl")).exists());
    if rebuilt != 0 || previous_count != state.files.len() {
        write_state(state_dir, &state)?;
    }
    Ok((rebuilt, candidates))
}

/// Read archive rows whose hour falls in `[from, to)`.
pub fn read_range(state_dir: &Path, from: DateTime<Utc>, to: DateTime<Utc>) -> Vec<HourRow> {
    try_read_range(state_dir, from, to).unwrap_or_default()
}

pub(crate) fn try_read_range(
    state_dir: &Path,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> io::Result<Vec<HourRow>> {
    let start = (from.with_timezone(&Local).date_naive() - Duration::days(1))
        .format("%Y-%m-%d")
        .to_string();
    let end = (to.with_timezone(&Local).date_naive() + Duration::days(1))
        .format("%Y-%m-%d")
        .to_string();
    let mut rows = Vec::new();
    visit_archive(
        state_dir,
        |stem| stem >= start.as_str() && stem <= end.as_str(),
        |hour, row| {
            if hour >= from && hour < to {
                rows.push(row);
            }
        },
    )?;
    rows.sort_by(|a, b| (&a.hour, &a.provider).cmp(&(&b.hour, &b.provider)));
    Ok(rows)
}

fn visit_archive(
    state_dir: &Path,
    include: impl Fn(&str) -> bool,
    mut visit: impl FnMut(DateTime<Utc>, HourRow),
) -> io::Result<()> {
    for entry in fs::read_dir(archive_dir(state_dir))? {
        let path = entry?.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl")
            || !path
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(&include)
        {
            continue;
        }
        let reader = io::BufReader::new(fs::File::open(&path)?);
        for (index, line) in reader.lines().enumerate() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let invalid = || {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid archive record at {}:{}", path.display(), index + 1),
                )
            };
            let row: HourRow = serde_json::from_str(&line).map_err(|_| invalid())?;
            let hour = DateTime::parse_from_rfc3339(&row.hour).map_err(|_| invalid())?;
            visit(hour.with_timezone(&Utc), row);
        }
    }
    Ok(())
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
    try_earliest(state_dir).unwrap_or_default()
}

pub(crate) fn try_earliest(state_dir: &Path) -> io::Result<Option<DateTime<Utc>>> {
    let mut earliest: Option<DateTime<Utc>> = None;
    visit_archive(
        state_dir,
        |_| true,
        |hour, _| {
            earliest = Some(earliest.map_or(hour, |current| current.min(hour)));
        },
    )?;
    Ok(earliest)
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
                RequestRecord {
                    error_code: Some("upstream_stream_error".to_string()),
                    stream: true,
                    ..record("2026-12-10T02:05:00Z", "deepseek", 200, (1, 1))
                },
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
        assert_eq!(totals["deepseek"].errors, 1);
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
    fn checkpoint_survives_partial_appends_and_an_interrupted_publication() {
        use std::io::Write;
        let dir = temp_state("checkpoint");
        let path = dir.join("logs/2026-12-10.jsonl");
        let row = record("2026-12-10T01:00:00Z", "od", 200, (10, 5));
        write_log(&dir, "2026-12-10", std::slice::from_ref(&row));
        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        let raw = fs::read(&path).unwrap();
        file.write_all(&raw[..10]).unwrap();
        refresh(&dir).unwrap();
        let checkpoint = fs::read(sources_path(&dir)).unwrap();
        let count = || {
            let bytes = fs::read(archive_dir(&dir).join("2026-12-10.jsonl")).unwrap();
            serde_json::from_slice::<HourRow>(&bytes).unwrap().requests
        };
        assert_eq!(count(), 1);
        file.write_all(&raw[10..]).unwrap();
        refresh(&dir).unwrap();
        assert_eq!(count(), 2);
        fs::write(sources_path(&dir), checkpoint).unwrap();
        file.write_all(&raw).unwrap();
        refresh(&dir).unwrap();
        assert_eq!(count(), 3);
        fs::write(&path, &raw).unwrap();
        refresh(&dir).unwrap();
        assert_eq!(count(), 1);
        let replacement = path.with_extension("tmp");
        fs::write(&replacement, raw.repeat(2)).unwrap();
        fs::rename(replacement, path).unwrap();
        refresh(&dir).unwrap();
        assert_eq!(count(), 2);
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
