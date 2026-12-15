//! `umsp logs tail|export`.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::json;

use crate::cli::LogsCmd;
use crate::error::{Result, UmspError};
use crate::usage::LogStore;
use crate::util;

pub fn run(path: &Path, cmd: LogsCmd, json: bool) -> Result<i32> {
    let cfg = crate::commands::load_config(path)?;
    let store = LogStore::new(&cfg.server.state_path());
    match cmd {
        LogsCmd::Tail { lines, follow } => tail(&store, lines, follow, json),
        LogsCmd::Export { since, out } => export(&store, &since, &out, json),
    }
}

#[derive(Default)]
struct TailCursor {
    device: u64,
    inode: u64,
    offset: u64,
}

impl TailCursor {
    fn read(
        &mut self,
        path: &Path,
        batch: &mut VecDeque<String>,
        limit: Option<usize>,
    ) -> std::io::Result<()> {
        let file = std::fs::File::open(path)?;
        let meta = file.metadata()?;
        if self.device != meta.dev() || self.inode != meta.ino() || meta.len() < self.offset {
            *self = Self {
                device: meta.dev(),
                inode: meta.ino(),
                offset: 0,
            };
        }
        if self.offset == meta.len() || limit == Some(0) {
            self.offset = meta.len();
            return Ok(());
        }
        let mut reader = BufReader::new(file);
        reader.seek(SeekFrom::Start(self.offset))?;
        let mut line = Vec::new();
        loop {
            line.clear();
            let bytes = reader.read_until(b'\n', &mut line)?;
            if bytes == 0 {
                return Ok(());
            }
            match serde_json::from_slice::<crate::usage::RequestRecord>(&line) {
                Ok(record) => {
                    if limit == Some(batch.len()) {
                        batch.pop_front();
                    }
                    batch.push_back(serde_json::to_string(&record).map_err(std::io::Error::other)?);
                }
                Err(_) if !line.ends_with(b"\n") => return Ok(()),
                Err(_) => {}
            }
            self.offset += bytes as u64;
        }
    }
}

fn tail(store: &LogStore, lines: usize, follow: bool, json: bool) -> Result<i32> {
    let mut cursors: HashMap<PathBuf, TailCursor> = HashMap::new();
    let mut first_pass = true;
    loop {
        let mut batch = VecDeque::new();
        let files = store.files();
        cursors.retain(|path, _| files.binary_search(path).is_ok());
        for file in files {
            let cursor = cursors.entry(file.clone()).or_default();
            if let Err(err) = cursor.read(&file, &mut batch, first_pass.then_some(lines)) {
                if err.kind() != std::io::ErrorKind::NotFound {
                    return Err(UmspError::other(
                        "LOGS",
                        format!("cannot read {}: {err}", file.display()),
                    ));
                }
            }
        }

        if json {
            if !batch.is_empty() || (first_pass && !follow) {
                crate::commands::emit_json(json!({"ok": true, "lines": batch}));
            }
        } else {
            for line in &batch {
                println!("{line}");
            }
        }

        if !follow {
            break;
        }
        first_pass = false;
        std::thread::sleep(Duration::from_millis(500));
    }
    Ok(0)
}

fn export(store: &LogStore, since: &str, out: &Path, json: bool) -> Result<i32> {
    let since_dt = util::parse_since(since)?;
    let records = store.read_since(since_dt);
    let mut text = String::new();
    for record in &records {
        let line = serde_json::to_string(record)
            .map_err(|e| UmspError::other("EXPORT", format!("cannot serialize record: {e}")))?;
        text.push_str(&line);
        text.push('\n');
    }
    util::atomic_write(out, text.as_bytes(), 0o600)
        .map_err(|e| UmspError::other("EXPORT", format!("cannot write {}: {e}", out.display())))?;
    let value = json!({
        "out": out,
        "records": records.len(),
        "since": since_dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    });
    crate::commands::emit(json, value, || {
        format!("wrote {} record(s) to {}", records.len(), out.display())
    })?;
    Ok(0)
}
