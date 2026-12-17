//! Usage extraction and the per-request JSONL ledger.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use jiff::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::util;

/// Normalized usage across protocols.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub reasoning_tokens: u64,
    pub cache_creation_tokens: u64,
    pub total_tokens: u64,
}

impl Usage {
    /// Extract from an OpenAI Chat Completions `usage` object.
    pub fn from_chat(json: &Value) -> Option<Self> {
        let usage = json.get("usage")?;
        if usage.is_null() {
            return None;
        }
        Self::from_chat_usage(usage)
    }

    fn from_chat_usage(usage: &Value) -> Option<Self> {
        let input = usage
            .get("prompt_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let output = usage
            .get("completion_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let cached = usage
            .pointer("/prompt_tokens_details/cached_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let reasoning = usage
            .pointer("/completion_tokens_details/reasoning_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let total = input + output;
        if input == 0 && output == 0 {
            return None;
        }
        Some(Self {
            input_tokens: input,
            output_tokens: output,
            cached_tokens: cached,
            reasoning_tokens: reasoning,
            cache_creation_tokens: 0,
            total_tokens: total,
        })
    }

    /// Extract from an OpenAI Responses payload.
    ///
    /// Accepts both shapes because the same fields appear in two places:
    /// - non-streaming: top-level `usage`;
    /// - streaming: `response.completed` → `response.usage`.
    pub fn from_responses(json: &Value) -> Option<Self> {
        let usage = json
            .get("response")
            .and_then(|response| response.get("usage"))
            .or_else(|| json.get("usage"))?;
        if usage.is_null() {
            return None;
        }
        let input = usage
            .get("input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let output = usage
            .get("output_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let cached = usage
            .pointer("/input_tokens_details/cached_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let reasoning = usage
            .pointer("/output_tokens_details/reasoning_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let total = input + output;
        if input == 0 && output == 0 {
            return None;
        }
        Some(Self {
            input_tokens: input,
            output_tokens: output,
            cached_tokens: cached,
            reasoning_tokens: reasoning,
            cache_creation_tokens: usage
                .pointer("/input_tokens_details/cache_write_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            total_tokens: total,
        })
    }
    /// Extract from an Anthropic Messages payload: the top-level `usage`
    /// object of a non-streaming message.
    pub fn from_messages(json: &Value) -> Option<Self> {
        MessagesUsageFields::parse(json.get("usage")?).to_usage()
    }

    /// Anthropic `count_tokens` answers `{"input_tokens": N}` — a real count,
    /// so it is recorded as prompt usage instead of `usage_missing`.
    pub fn from_count_tokens(json: &Value) -> Option<Self> {
        let input = json.get("input_tokens").and_then(Value::as_u64)?;
        Some(Self {
            input_tokens: input,
            total_tokens: input,
            ..Self::default()
        })
    }
}

/// Anthropic Messages `usage` fields, kept optional so a streaming
/// `message_start` (input/cache) and `message_delta` (output) can be merged
/// without a missing field clobbering an observed one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MessagesUsageFields {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cached_tokens: Option<u64>,
    pub cache_creation_tokens: Option<u64>,
}

impl MessagesUsageFields {
    pub fn parse(usage: &Value) -> Self {
        if !usage.is_object() {
            return Self::default();
        }
        let num = |key: &str| usage.get(key).and_then(Value::as_u64);
        // Cache creation has two shapes: DS flattens it, OD nests it under
        // `cache_creation` with a 5m/1h split.
        let cache_creation_tokens = num("cache_creation_input_tokens").or_else(|| {
            usage
                .get("cache_creation")
                .filter(|v| v.is_object())
                .and_then(|cc| {
                    let five = cc.get("ephemeral_5m_input_tokens").and_then(Value::as_u64);
                    let hour = cc.get("ephemeral_1h_input_tokens").and_then(Value::as_u64);
                    (five.is_some() || hour.is_some())
                        .then(|| five.unwrap_or(0) + hour.unwrap_or(0))
                })
        });
        Self {
            input_tokens: num("input_tokens"),
            output_tokens: num("output_tokens"),
            cached_tokens: num("cache_read_input_tokens"),
            cache_creation_tokens,
        }
    }

    pub fn merge(&mut self, other: Self) {
        if other.input_tokens.is_some() {
            self.input_tokens = other.input_tokens;
        }
        if other.output_tokens.is_some() {
            self.output_tokens = other.output_tokens;
        }
        if other.cached_tokens.is_some() {
            self.cached_tokens = other.cached_tokens;
        }
        if other.cache_creation_tokens.is_some() {
            self.cache_creation_tokens = other.cache_creation_tokens;
        }
    }

    pub fn to_usage(self) -> Option<Usage> {
        let input = self.input_tokens.unwrap_or(0);
        let output = self.output_tokens.unwrap_or(0);
        let cached = self.cached_tokens.unwrap_or(0);
        let cache_creation = self.cache_creation_tokens.unwrap_or(0);
        if input == 0 && output == 0 && cached == 0 && cache_creation == 0 {
            return None;
        }
        // Anthropic reports `input_tokens` without the cached parts. Fold both
        // cache counters into the prompt total so `prompt_tokens` means the
        // same thing on every protocol (input includes cache reads/writes);
        // the two breakdowns stay available on their own fields.
        let prompt = input + cached + cache_creation;
        Some(Usage {
            input_tokens: prompt,
            output_tokens: output,
            cached_tokens: cached,
            reasoning_tokens: 0,
            cache_creation_tokens: cache_creation,
            total_tokens: prompt + output,
        })
    }
}

/// One line per request in `state_dir/logs/YYYY-MM-DD.jsonl`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RequestRecord {
    pub ts: String,
    pub request_id: String,
    pub client: String,
    /// Effective source IP of the client (proxy-resolved, ledger attribution
    /// only). Absent on pre-routing error rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_ip: Option<String>,
    pub protocol: String,
    pub requested_model: String,
    pub provider: String,
    pub upstream_model: String,
    pub stream: bool,
    pub status: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_status: Option<u16>,
    #[serde(default)]
    pub prompt_tokens: u64,
    #[serde(default)]
    pub completion_tokens: u64,
    #[serde(default)]
    pub cached_tokens: u64,
    #[serde(default)]
    pub cache_creation_tokens: u64,
    #[serde(default)]
    pub reasoning_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttft_ms: Option<u64>,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub bytes_in: u64,
    #[serde(default)]
    pub bytes_out: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_request_id: Option<String>,
    /// Ignore diagnostics from legacy ledgers, including during export.
    #[serde(skip)]
    pub upstream_body: Option<String>,
    #[serde(default)]
    pub client_disconnected: bool,
    /// Backend switches performed by this request (0 = first backend served).
    /// The row's `provider`/`upstream_model` are the ones that actually served it.
    #[serde(default)]
    pub fallbacks: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quirks: Vec<String>,
}

impl RequestRecord {
    pub fn failed(&self) -> bool {
        self.status >= 400 || self.error_code.is_some()
    }

    pub fn total_tokens(&self) -> u64 {
        self.prompt_tokens + self.completion_tokens
    }
}

#[derive(Debug, Clone)]
pub struct LogStore {
    dir: PathBuf,
    /// Serializes appends across clones of one store. `writeln!` on a `File`
    /// issues several `write` syscalls (body, then `\n`), so concurrent
    /// requests used to merge two records into one line and leave an empty
    /// line behind — load testing at 50 concurrent requests lost ~2% of rows.
    write_lock: Arc<Mutex<()>>,
}

impl LogStore {
    pub fn new(state_dir: &Path) -> Self {
        Self {
            dir: state_dir.join("logs"),
            write_lock: Arc::new(Mutex::new(())),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn file_for(&self, when: Timestamp) -> PathBuf {
        self.dir.join(format!("{}.jsonl", util::local_date(when)))
    }

    pub fn append(&self, record: &RequestRecord) -> std::io::Result<()> {
        let line = serde_json::to_string(record).map_err(std::io::Error::other)?;
        let mut buf = Vec::with_capacity(line.len() + 1);
        buf.extend_from_slice(line.as_bytes());
        buf.push(b'\n');
        // One write per record, under the shared lock: a whole line or nothing.
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        std::fs::create_dir_all(&self.dir)?;
        let path = self.file_for(util::now_utc());
        let mut file = open_ledger(&path)?;
        file.write_all(&buf)?;
        Ok(())
    }

    /// All JSONL files, oldest first.
    pub fn files(&self) -> Vec<PathBuf> {
        let Ok(read) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut files: Vec<PathBuf> = read
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|ext| ext == "jsonl"))
            .collect();
        files.sort();
        files
    }

    /// Files that could contain records since `since` (one day of slack for timezones).
    pub fn files_since(&self, since: Timestamp) -> Vec<PathBuf> {
        let cutoff =
            util::local_date(since.checked_sub(24.hours()).unwrap_or(Timestamp::MIN)).to_string();
        self.files()
            .into_iter()
            .filter(|p| {
                p.file_stem()
                    .is_some_and(|stem| stem.to_string_lossy().as_ref() >= cutoff.as_str())
            })
            .collect()
    }

    /// Visit matching records in file order, skipping unreadable files and malformed rows.
    pub(crate) fn visit_since(&self, since: Timestamp, mut visit: impl FnMut(RequestRecord)) {
        let mut line = Vec::new();
        for path in self.files_since(since) {
            let Ok(file) = std::fs::File::open(path) else {
                continue;
            };
            let mut reader = BufReader::new(file);
            loop {
                line.clear();
                match reader.read_until(b'\n', &mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let Ok(text) = std::str::from_utf8(&line) else {
                    continue;
                };
                let Ok(record) = serde_json::from_str::<RequestRecord>(text) else {
                    continue;
                };
                let Some(ts) = util::parse_rfc3339(&record.ts) else {
                    continue;
                };
                if ts >= since {
                    visit(record);
                }
            }
        }
    }

    pub fn read_since(&self, since: Timestamp) -> Vec<RequestRecord> {
        let mut out = Vec::new();
        self.visit_since(since, |record| out.push(record));
        out.sort_by(|a, b| a.ts.cmp(&b.ts));
        out
    }

    pub fn prune_before(&self, cutoff: Timestamp) -> std::io::Result<Vec<PathBuf>> {
        crate::usage_archive::prune(
            self.dir.parent().expect("logs have a state directory"),
            cutoff,
        )
    }
}

/// Bounded queue depth for [`LogWriter`]. Large enough to absorb bursts while
/// bounding memory if the disk stalls.
const LOG_WRITER_QUEUE: usize = 4096;

enum WriterCmd {
    Record(Box<RequestRecord>),
    Flush(mpsc::SyncSender<()>),
}

/// Non-blocking JSONL ledger writer backed by one dedicated OS thread.
///
/// Keeps the current day's file handle open across requests instead of calling
/// `create_dir_all` + `open` + `close` on an async worker thread per request.
/// Rolls over automatically when the local date changes, and drains every
/// queued row when the last clone is dropped.
#[derive(Debug, Clone)]
pub struct LogWriter {
    inner: Arc<LogWriterInner>,
}

#[derive(Debug)]
struct LogWriterInner {
    store: LogStore,
    tx: Option<mpsc::SyncSender<WriterCmd>>,
    handle: Option<std::thread::JoinHandle<()>>,
    dropped: AtomicU64,
}

impl LogWriter {
    pub fn new(state_dir: &Path) -> Self {
        let store = LogStore::new(state_dir);
        let dir = store.dir().to_path_buf();
        let (tx, rx) = mpsc::sync_channel(LOG_WRITER_QUEUE);
        let spawned = std::thread::Builder::new()
            .name("umsp-log-writer".into())
            .spawn(move || writer_loop(dir, rx));
        let (tx, handle) = match spawned {
            Ok(handle) => (Some(tx), Some(handle)),
            Err(_) => (None, None),
        };
        Self {
            inner: Arc::new(LogWriterInner {
                store,
                tx,
                handle,
                dropped: AtomicU64::new(0),
            }),
        }
    }

    pub fn store(&self) -> &LogStore {
        &self.inner.store
    }

    /// Queue one ledger record without blocking. Returns `false` if the queue
    /// was full and the record had to be dropped.
    pub fn enqueue(&self, record: RequestRecord) -> bool {
        let Some(tx) = &self.inner.tx else {
            return self.inner.store.append(&record).is_ok();
        };
        match tx.try_send(WriterCmd::Record(Box::new(record))) {
            Ok(()) => true,
            Err(mpsc::TrySendError::Full(_)) | Err(mpsc::TrySendError::Disconnected(_)) => {
                self.inner.dropped.fetch_add(1, Ordering::Relaxed);
                false
            }
        }
    }

    /// Block until every previously enqueued record has been written to disk.
    pub fn flush(&self) {
        let Some(tx) = &self.inner.tx else {
            return;
        };
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        if tx.send(WriterCmd::Flush(ack_tx)).is_ok() {
            let _ = ack_rx.recv();
        }
    }

    /// Records dropped because the bounded writer queue was full.
    pub fn dropped(&self) -> u64 {
        self.inner.dropped.load(Ordering::Relaxed)
    }
}

impl Drop for LogWriterInner {
    fn drop(&mut self) {
        // Close the channel first so the writer thread drains all pending
        // records and exits cleanly, then join it.
        self.tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn writer_loop(dir: PathBuf, rx: mpsc::Receiver<WriterCmd>) {
    let mut open: Option<(String, std::fs::File)> = None;
    let mut buf = Vec::with_capacity(512);
    while let Ok(cmd) = rx.recv() {
        match cmd {
            WriterCmd::Record(record) => {
                buf.clear();
                if serde_json::to_writer(&mut buf, &*record).is_err() {
                    continue;
                }
                buf.push(b'\n');
                let stem = util::local_date(util::now_utc()).to_string();
                write_line(&dir, &mut open, &stem, &buf);
            }
            WriterCmd::Flush(ack) => {
                if let Some((_, file)) = &mut open {
                    let _ = file.flush();
                }
                let _ = ack.send(());
            }
        }
    }
    if let Some((_, file)) = &mut open {
        let _ = file.flush();
    }
}

fn open_ledger(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    if file.metadata()?.permissions().mode() & 0o077 != 0 {
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

fn write_line(dir: &Path, open: &mut Option<(String, std::fs::File)>, stem: &str, line: &[u8]) {
    if open.as_ref().is_some_and(|(cur, _)| cur != stem) {
        *open = None;
    }
    for attempt in 0..2 {
        if open.is_none() {
            if std::fs::create_dir_all(dir).is_err() {
                return;
            }
            let path = dir.join(format!("{stem}.jsonl"));
            match open_ledger(&path) {
                Ok(file) => *open = Some((stem.to_string(), file)),
                Err(_) => return,
            }
        }
        if let Some((_, file)) = open.as_mut() {
            if file.write_all(line).is_ok() {
                return;
            }
            // Reopen once on write error (e.g. stale handle).
            *open = None;
            if attempt == 1 {
                return;
            }
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Aggregate {
    pub requests: u64,
    pub ok: u64,
    pub errors: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub cached_tokens: u64,
    pub cache_creation_tokens: u64,
    pub reasoning_tokens: u64,
    pub total_tokens: u64,
    pub bytes_in: u64,
    pub bytes_out: u64,
    pub duration_ms_total: u64,
    pub by_status: BTreeMap<String, u64>,
    pub by_protocol: BTreeMap<String, u64>,
    pub by_client: BTreeMap<String, u64>,
    pub by_model: BTreeMap<String, u64>,
    pub by_provider: BTreeMap<String, u64>,
}

impl Aggregate {
    pub(crate) fn record_totals(&mut self, r: &RequestRecord) {
        self.requests += 1;
        if r.failed() {
            self.errors += 1;
        } else {
            self.ok += 1;
        }
        self.prompt_tokens += r.prompt_tokens;
        self.completion_tokens += r.completion_tokens;
        self.cached_tokens += r.cached_tokens;
        self.cache_creation_tokens += r.cache_creation_tokens;
        self.reasoning_tokens += r.reasoning_tokens;
        self.total_tokens += r.total_tokens();
        self.bytes_in += r.bytes_in;
        self.bytes_out += r.bytes_out;
        self.duration_ms_total += r.duration_ms;
    }

    pub(crate) fn record(&mut self, r: &RequestRecord) {
        self.record_totals(r);
        if let Ok(status) = axum::http::StatusCode::from_u16(r.status) {
            increment(&mut self.by_status, status.as_str());
        } else {
            *self.by_status.entry(r.status.to_string()).or_default() += 1;
        }
        increment(&mut self.by_protocol, &r.protocol);
        increment(&mut self.by_client, &r.client);
        increment(&mut self.by_model, &r.requested_model);
        increment(&mut self.by_provider, &r.provider);
    }

    pub fn avg_duration_ms(&self) -> f64 {
        if self.requests == 0 {
            0.0
        } else {
            self.duration_ms_total as f64 / self.requests as f64
        }
    }
}

fn increment(counts: &mut BTreeMap<String, u64>, key: &str) {
    if let Some(count) = counts.get_mut(key) {
        *count += 1;
    } else {
        counts.insert(key.to_owned(), 1);
    }
}

pub fn aggregate(records: &[RequestRecord]) -> Aggregate {
    let mut agg = Aggregate::default();
    for r in records {
        agg.record(r);
    }
    agg
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extracts_chat_usage() {
        let value = json!({
            "usage": {
                "prompt_tokens": 12,
                "completion_tokens": 34,
                "total_tokens": 46,
                "prompt_tokens_details": {"cached_tokens": 5},
                "completion_tokens_details": {"reasoning_tokens": 7}
            }
        });
        let usage = Usage::from_chat(&value).unwrap();
        assert_eq!(usage.input_tokens, 12);
        assert_eq!(usage.output_tokens, 34);
        assert_eq!(usage.cached_tokens, 5);
        assert_eq!(usage.reasoning_tokens, 7);
        assert_eq!(usage.total_tokens, 46);
    }

    #[test]
    fn missing_usage_returns_none() {
        assert!(Usage::from_chat(&json!({"choices": []})).is_none());
        assert!(Usage::from_chat(&json!({"usage": null})).is_none());
        assert!(Usage::from_chat(&json!({"usage": {}})).is_none());
    }

    #[test]
    fn extracts_responses_usage_from_body_and_event() {
        let usage = json!({
            "input_tokens": 12,
            "output_tokens": 34,
            "total_tokens": 46,
            "input_tokens_details": {"cached_tokens": 5},
            "output_tokens_details": {"reasoning_tokens": 7}
        });
        let body = json!({"id": "resp_1", "object": "response", "usage": usage.clone()});
        let from_body = Usage::from_responses(&body).unwrap();
        assert_eq!(from_body.input_tokens, 12);
        assert_eq!(from_body.output_tokens, 34);
        assert_eq!(from_body.cached_tokens, 5);
        assert_eq!(from_body.reasoning_tokens, 7);
        assert_eq!(from_body.total_tokens, 46);

        let event =
            json!({"type": "response.completed", "response": {"id": "resp_1", "usage": usage}});
        assert_eq!(Usage::from_responses(&event), Some(from_body));
    }

    #[test]
    fn responses_cache_writes_are_part_of_input() {
        let usage = json!({
            "input_tokens": 100, "output_tokens": 7,
            "input_tokens_details": {"cached_tokens": 30, "cache_write_tokens": 50}
        });
        let parsed = Usage::from_responses(&json!({"usage": usage})).unwrap();
        assert_eq!(parsed.cache_creation_tokens, 50);
        assert_eq!(parsed.cached_tokens, 30);
        assert_eq!(parsed.input_tokens, 100);
        assert_eq!(parsed.total_tokens, 107);
        let event = json!({"type":"response.completed", "response":{"usage":usage}});
        assert_eq!(Usage::from_responses(&event), Some(parsed));
    }

    #[test]
    fn responses_usage_missing_is_none_not_zero() {
        assert!(Usage::from_responses(&json!({"id": "resp_1"})).is_none());
        assert!(
            Usage::from_responses(&json!({"type": "response.completed", "response": {}})).is_none()
        );
        assert!(Usage::from_responses(&json!({"usage": null})).is_none());
        assert!(Usage::from_responses(&json!({"usage": {}})).is_none());
    }

    #[test]
    fn total_defaults_to_sum() {
        let usage =
            Usage::from_chat(&json!({"usage": {"prompt_tokens": 3, "completion_tokens": 4}}))
                .unwrap();
        assert_eq!(usage.total_tokens, 7);
    }

    #[test]
    fn extracts_messages_usage_with_nested_cache_creation() {
        let value = json!({
            "id": "msg_1",
            "type": "message",
            "usage": {
                "input_tokens": 12,
                "output_tokens": 34,
                "cache_read_input_tokens": 5,
                "cache_creation": {
                    "ephemeral_5m_input_tokens": 7,
                    "ephemeral_1h_input_tokens": 9
                }
            }
        });
        let usage = Usage::from_messages(&value).unwrap();
        assert_eq!(usage.input_tokens, 33);
        assert_eq!(usage.output_tokens, 34);
        assert_eq!(usage.cached_tokens, 5);
        assert_eq!(usage.cache_creation_tokens, 16);
        assert_eq!(usage.total_tokens, 67);
    }

    #[test]
    fn extracts_messages_usage_with_flat_cache_creation() {
        let usage = Usage::from_messages(&json!({
            "usage": {
                "input_tokens": 3,
                "output_tokens": 4,
                "cache_creation_input_tokens": 11,
                "cache_read_input_tokens": 2
            }
        }))
        .unwrap();
        assert_eq!(usage.cache_creation_tokens, 11);
        assert_eq!(usage.cached_tokens, 2);
    }

    #[test]
    fn messages_usage_missing_is_none_not_zero() {
        assert!(Usage::from_messages(&json!({"id": "msg_1"})).is_none());
        assert!(Usage::from_messages(&json!({"usage": null})).is_none());
        assert!(Usage::from_messages(&json!({"usage": {}})).is_none());
    }

    #[test]
    fn messages_usage_fields_merge_start_and_delta() {
        let start = MessagesUsageFields::parse(&json!({
            "input_tokens": 21,
            "cache_read_input_tokens": 4,
            "cache_creation": {"ephemeral_5m_input_tokens": 3}
        }));
        let delta = MessagesUsageFields::parse(&json!({"output_tokens": 17}));
        let mut merged = start;
        merged.merge(delta);
        let usage = merged.to_usage().unwrap();
        assert_eq!(usage.input_tokens, 28);
        assert_eq!(usage.output_tokens, 17);
        assert_eq!(usage.cached_tokens, 4);
        assert_eq!(usage.cache_creation_tokens, 3);
    }

    #[test]
    fn messages_usage_fields_merge_flat_cache_creation() {
        // DeepSeek's Anthropic-compatible stream uses the flat field.
        let start = MessagesUsageFields::parse(&json!({
            "input_tokens": 21,
            "cache_read_input_tokens": 4,
            "cache_creation_input_tokens": 7
        }));
        let delta = MessagesUsageFields::parse(&json!({"output_tokens": 17}));
        let mut merged = start;
        merged.merge(delta);
        let usage = merged.to_usage().unwrap();
        assert_eq!(usage.input_tokens, 32);
        assert_eq!(usage.output_tokens, 17);
        assert_eq!(usage.cached_tokens, 4);
        assert_eq!(usage.cache_creation_tokens, 7);
    }

    #[test]
    fn extracts_count_tokens_input() {
        let usage = Usage::from_count_tokens(&json!({"input_tokens": 31})).unwrap();
        assert_eq!(usage.input_tokens, 31);
        assert_eq!(usage.output_tokens, 0);
        assert_eq!(usage.total_tokens, 31);
        assert!(Usage::from_count_tokens(&json!({"error": "nope"})).is_none());
        assert!(Usage::from_count_tokens(&json!({})).is_none());
    }

    fn record(status: u16, tokens: (u64, u64)) -> RequestRecord {
        RequestRecord {
            ts: util::utc_millis(util::now_utc() - 5.minutes()),
            request_id: "x".into(),
            client: "c".into(),
            client_ip: None,
            protocol: "chat".into(),
            requested_model: "od/m".into(),
            provider: "od".into(),
            upstream_model: "m".into(),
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

    #[test]
    fn aggregates_tokens_and_counts() {
        let mut ok = record(200, (10, 5));
        ok.cache_creation_tokens = 3;
        let agg = aggregate(&[ok, record(500, (1, 0))]);
        assert_eq!(agg.requests, 2);
        assert_eq!(agg.ok, 1);
        assert_eq!(agg.errors, 1);
        assert_eq!(agg.prompt_tokens, 11);
        assert_eq!(agg.cache_creation_tokens, 3);
        assert_eq!(agg.total_tokens, 16);
        assert_eq!(agg.by_status.get("200"), Some(&1));
        assert_eq!(agg.avg_duration_ms(), 100.0);
    }

    #[test]
    fn log_store_roundtrip() {
        let dir = std::env::temp_dir().join(format!("umsp-log-{}", std::process::id()));
        let store = LogStore::new(&dir);
        let rec = record(200, (1, 2));
        store.append(&rec).unwrap();
        // Force the file name to today's local date.
        let since = util::now_utc() - 1.hour();
        let back = store.read_since(since);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].request_id, "x");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn ledger_scan_skips_bad_lines_and_only_sorts_for_export() {
        let dir = std::env::temp_dir().join(format!("umsp-scan-{}", util::new_request_id()));
        let store = LogStore::new(&dir);
        std::fs::create_dir_all(store.dir()).unwrap();
        let since = "2026-01-01T12:00:00Z".parse::<Timestamp>().unwrap();
        let mut row = record(200, (1, 2));
        row.ts = util::utc_seconds(since + 1.hour());
        row.upstream_model = "m".repeat(65536);
        let mut file = std::fs::File::create(store.dir().join("2026-01-01.jsonl")).unwrap();
        serde_json::to_writer(&mut file, &row).unwrap();
        file.write_all(b"\r\n\xff\n\n").unwrap();
        row.upstream_model.clear();
        for ts in ["invalid".to_string(), util::utc_seconds(since - 1.second())] {
            row.ts = ts;
            serde_json::to_writer(&mut file, &row).unwrap();
            file.write_all(b"\n").unwrap();
        }
        file.write_all(b"{").unwrap();
        row.ts = util::utc_seconds(since);
        std::fs::write(
            store.dir().join("2026-01-02.jsonl"),
            serde_json::to_vec(&row).unwrap(),
        )
        .unwrap();

        let mut visited = Vec::new();
        store.visit_since(since, |r| visited.push(r.ts));
        assert_eq!(visited, [util::utc_seconds(since + 1.hour()), row.ts]);
        let exported = store.read_since(since);
        assert_eq!(exported.len(), 2);
        assert_eq!(exported[0].ts, visited[1]);
        assert_eq!(exported[1].ts, visited[0]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn concurrent_appends_never_merge_or_drop_lines() {
        // 50 threads × 40 rows reproduced the original bug: `writeln!` issued
        // separate body and newline writes, so two records could land on one
        // line (unparsable) plus an empty line, losing a row.
        let dir = std::env::temp_dir().join(format!(
            "umsp-log-race-{}-{}",
            std::process::id(),
            util::now_utc().as_nanosecond()
        ));
        let store = LogStore::new(&dir);
        let threads = 50;
        let per_thread = 40;
        let mut handles = Vec::new();
        for _ in 0..threads {
            let store = store.clone();
            handles.push(std::thread::spawn(move || {
                for _ in 0..per_thread {
                    store.append(&record(200, (1, 2))).unwrap();
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        let since = util::now_utc() - 1.hour();
        assert_eq!(store.read_since(since).len(), threads * per_thread);
        let files = store.files();
        assert_eq!(files.len(), 1);
        let raw = std::fs::read_to_string(&files[0]).unwrap();
        assert_eq!(raw.lines().count(), threads * per_thread);
        assert!(
            raw.lines().all(|line| !line.is_empty()),
            "empty line from a split newline"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn log_writer_handles_concurrent_enqueues_without_loss() {
        let dir = std::env::temp_dir().join(format!(
            "umsp-log-writer-{}-{}",
            std::process::id(),
            util::now_utc().as_nanosecond()
        ));
        let writer = LogWriter::new(&dir);
        let threads = 32;
        let per_thread = 50;
        std::thread::scope(|scope| {
            for _ in 0..threads {
                let writer = writer.clone();
                scope.spawn(move || {
                    for _ in 0..per_thread {
                        assert!(writer.enqueue(record(200, (1, 2))));
                    }
                });
            }
        });
        writer.flush();
        assert_eq!(writer.dropped(), 0);
        let since = util::now_utc() - 1.hour();
        assert_eq!(writer.store().read_since(since).len(), threads * per_thread);
        let files = writer.store().files();
        assert_eq!(files.len(), 1);
        let raw = std::fs::read_to_string(&files[0]).unwrap();
        assert_eq!(raw.lines().count(), threads * per_thread);
        assert!(raw.lines().all(|line| !line.is_empty()));
        drop(writer);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn log_writer_drains_queued_records_on_drop() {
        let dir = std::env::temp_dir().join(format!(
            "umsp-log-writer-drop-{}-{}",
            std::process::id(),
            util::now_utc().as_nanosecond()
        ));
        {
            let writer = LogWriter::new(&dir);
            for _ in 0..25 {
                assert!(writer.enqueue(record(200, (3, 4))));
            }
        }
        let store = LogStore::new(&dir);
        let since = util::now_utc() - 1.hour();
        assert_eq!(store.read_since(since).len(), 25);
        std::fs::remove_dir_all(&dir).ok();
    }
}
