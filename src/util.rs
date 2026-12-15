//! Small utilities: time, ids, keys, hex, durations, globs.

use std::net::{IpAddr, Ipv4Addr};

use crate::error::{Result, UmspError};
use jiff::{
    SignedDuration, Timestamp,
    civil::Date,
    tz::{AmbiguousOffset, Offset, TimeZone},
};

pub fn now_rfc3339() -> String {
    let now = now_utc();
    let offset = TimeZone::system().to_offset(now);
    if offset == Offset::UTC {
        utc_millis(now)
    } else {
        format!("{:.3}", now.display_with_offset(offset))
    }
}

pub fn now_utc() -> Timestamp {
    Timestamp::now()
}

pub fn parse_rfc3339(raw: &str) -> Option<Timestamp> {
    // Jiff also accepts abbreviated times, compact offsets and zone annotations.
    if !matches!(
        raw.as_bytes().get(10..19),
        Some([b'T' | b't' | b' ', _, _, b':', _, _, b':', _, _])
    ) {
        return None;
    }
    let (datetime, tail) = raw.split_at_checked(19)?;
    let offset_len = match tail.as_bytes() {
        [.., b'Z' | b'z'] => 1,
        [.., b'+' | b'-', h1, h2, b':', _, _] if (*h1, *h2) <= (b'2', b'3') => 6,
        _ => return None,
    };
    let (fraction, offset) = tail.split_at_checked(tail.len() - offset_len)?;
    if !fraction.is_empty() {
        let digits = fraction.strip_prefix('.')?;
        if digits.is_empty() || !digits.as_bytes().iter().all(u8::is_ascii_digit) {
            return None;
        }
        if digits.len() > 9 {
            return format!("{datetime}.{}{offset}", &digits[..9]).parse().ok();
        }
    }
    raw.parse().ok()
}

pub fn utc_seconds(at: Timestamp) -> String {
    format!("{at:.0}")
}

pub fn utc_millis(at: Timestamp) -> String {
    format!("{at:.3}")
}

pub fn local_date(at: Timestamp) -> Date {
    TimeZone::system().to_datetime(at).date()
}

/// ULID-shaped request id: 26 chars, Crockford base32 (48-bit ms timestamp + 80 random bits).
pub fn new_request_id() -> String {
    let mut buf = [0u8; 16];
    let millis = now_utc().as_millisecond() as u64;
    buf[..6].copy_from_slice(&millis.to_be_bytes()[2..]);
    if getrandom::fill(&mut buf[6..]).is_err() {
        // Extremely unlikely; fall back to a counter-ish value rather than panicking.
        for (i, b) in buf[6..].iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(37).wrapping_add(11);
        }
    }
    encode_ulid(&buf)
}

fn encode_ulid(bytes: &[u8; 16]) -> String {
    const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let mut out = String::with_capacity(26);
    // 128 bits -> 26 base32 chars (first char carries 2 bits).
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    for &b in bytes.iter() {
        acc = (acc << 8) | b as u32;
        bits += 8;
        while bits >= 5 {
            let idx = ((acc >> (bits - 5)) & 0x1f) as usize;
            out.push(ALPHABET[idx] as char);
            bits -= 5;
        }
    }
    if bits > 0 {
        let idx = ((acc << (5 - bits)) & 0x1f) as usize;
        out.push(ALPHABET[idx] as char);
    }
    out
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(s.len() / 2);
    for pair in bytes.chunks(2) {
        let hi = hex_val(pair[0])?;
        let lo = hex_val(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

fn hex_val(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

fn midnight_in(date: Date, zone: &TimeZone) -> Option<Timestamp> {
    let midnight = zone.to_ambiguous_timestamp(date.at(0, 0, 0, 0));
    if let AmbiguousOffset::Gap { before, .. } = midnight.offset() {
        // Preserve the old cutoff only when the clock jumps exactly at midnight.
        let cutoff = midnight.later().ok()?;
        let prior = cutoff.checked_sub(SignedDuration::from_secs(1)).ok()?;
        return (zone.to_offset(prior) == before).then_some(cutoff);
    }
    midnight.unambiguous().ok()
}

/// Parse an elapsed duration, local date or RFC3339 timestamp.
pub fn parse_since(raw: &str) -> Result<Timestamp> {
    let s = raw.trim();
    let invalid = || UmspError::usage(format!("invalid --since value: {s}"));
    let date = if let Ok(date) = Date::strptime("%Y-%m-%d", s) {
        midnight_in(date, &TimeZone::system())
    } else if let Some(dt) = parse_rfc3339(s) {
        Some(dt)
    } else {
        let delta = relative_duration(s, true).map_err(|_| invalid())?;
        now_utc().checked_sub(delta).ok()
    };
    date.filter(|dt| (1..=9999).contains(&Offset::UTC.to_datetime(*dt).year()))
        .ok_or_else(invalid)
}

/// Parse a positive relative duration: `90m`, `24h`, `30d`, `2w` (also `s`).
pub fn parse_duration(raw: &str) -> Result<SignedDuration> {
    relative_duration(raw.trim(), false)
}

fn relative_duration(s: &str, allow_zero: bool) -> Result<SignedDuration> {
    let invalid = || {
        UmspError::usage(format!(
            "invalid duration '{s}' (use a positive number followed by s/m/h/d/w, e.g. 30d)"
        ))
    };
    let Some((split, _)) = s.char_indices().last() else {
        return Err(invalid());
    };
    let (num, unit) = s.split_at(split);
    let amount: i64 = num.parse().map_err(|_| invalid())?;
    if amount < 0 || (!allow_zero && amount == 0) {
        return Err(invalid());
    }
    let millis = match unit {
        "s" => 1_000,
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        "w" => 604_800_000,
        _ => return Err(invalid()),
    };
    amount
        .checked_mul(millis)
        .map(SignedDuration::from_millis)
        .ok_or_else(invalid)
}

/// Absolute expiry for a `--expires-in` value, as a whole-second UTC RFC3339
/// string (the form stored in `config.toml`).
pub fn expiry_from_now(raw: &str) -> Result<String> {
    let delta = parse_duration(raw)?;
    let at = now_utc()
        .checked_add(delta)
        .map_err(|_| UmspError::usage(format!("duration '{}' is too large", raw.trim())))?;
    Ok(utc_seconds(at))
}

/// Minimal glob: `*` matches any run of characters (including `/`), `?` matches one char.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut mark) = (None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// True when at least one allowed pattern matches (empty list means "allow all").
pub fn any_glob_match(patterns: &[String], text: &str) -> bool {
    if patterns.is_empty() {
        return true;
    }
    patterns.iter().any(|p| glob_match(p, text))
}

pub fn parse_list(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn home_dir() -> std::path::PathBuf {
    std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("/"))
}

/// Expand a leading `~` in a path string.
pub fn expand_tilde(value: &str) -> std::path::PathBuf {
    if value == "~" {
        return home_dir();
    }
    if let Some(rest) = value.strip_prefix("~/") {
        return home_dir().join(rest);
    }
    std::path::PathBuf::from(value)
}

pub(crate) struct UsageFileLock {
    _file: std::fs::File,
}

impl UsageFileLock {
    pub(crate) fn acquire(usage_path: &std::path::Path) -> std::io::Result<Self> {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::OpenOptionsExt;

        if let Some(dir) = usage_path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut lock_path = usage_path.as_os_str().to_owned();
        lock_path.push(".lock");
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(std::path::PathBuf::from(lock_path))?;
        loop {
            // SAFETY: `file` owns a valid descriptor for the duration of the call.
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 {
                return Ok(Self { _file: file });
            }
            let err = std::io::Error::last_os_error();
            if err.kind() != std::io::ErrorKind::Interrupted {
                return Err(err);
            }
        }
    }
}

/// Atomically replace `path` with `bytes`.
///
/// The temporary file is created next to `path` under a random name with
/// `create_new` and `mode` from the start, so secrets are never readable by
/// other users, concurrent writers never share a temp file, and a crash leaves
/// either the old or the new content. Data and directory are fsynced so the
/// rename survives power loss.
pub fn atomic_write(path: &std::path::Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind, Write};
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let dir = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = path
        .file_name()
        .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "path has no file name"))?
        .to_string_lossy();

    for _ in 0..16 {
        let mut suffix = [0u8; 8];
        if getrandom::fill(&mut suffix).is_err() {
            let nanos = now_utc().as_nanosecond() as u64;
            suffix = (nanos ^ u64::from(std::process::id())).to_le_bytes();
        }
        let tmp = dir.join(format!(".{name}.{}.tmp", hex_encode(&suffix)));
        let mut file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&tmp)
        {
            Ok(file) => file,
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        };
        let written = file
            .write_all(bytes)
            // `mode` passed to open() is filtered by the umask; make it exact.
            .and_then(|()| file.set_permissions(std::fs::Permissions::from_mode(mode)))
            .and_then(|()| file.sync_all())
            .and_then(|()| std::fs::rename(&tmp, path));
        if let Err(err) = written {
            let _ = std::fs::remove_file(&tmp);
            return Err(err);
        }
        if let Ok(dir) = std::fs::File::open(dir) {
            let _ = dir.sync_all();
        }
        return Ok(());
    }
    Err(Error::new(
        ErrorKind::AlreadyExists,
        "could not pick a unique temporary file name",
    ))
}

/// Source IP attributed to a request for the ledger.
///
/// `peer` is the socket peer address (`None` for the in-process test router,
/// treated as loopback). `xff` is the raw `X-Forwarded-For` header value, if
/// any. XFF is trusted only from loopback peers (the reverse proxy), and only
/// its rightmost entry — the one the proxy itself wrote. A rightmost entry
/// that does not parse falls back to the peer address; entries further left
/// are client-controlled and never consulted.
pub fn effective_client_ip(peer: Option<IpAddr>, xff: Option<&str>) -> IpAddr {
    let peer = peer.unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
    if peer.is_loopback()
        && let Some(ip) = xff
            .and_then(|value| value.rsplit(',').next())
            .map(str::trim)
            .and_then(|entry| entry.parse::<IpAddr>().ok())
    {
        return ip;
    }
    peer
}

#[cfg(test)]
mod tests {
    use super::*;

    fn atomic_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("umsp-atomic-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn mode_of(path: &std::path::Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn atomic_write_replaces_content_with_the_requested_mode() {
        let dir = atomic_dir("mode");
        let path = dir.join("env");
        std::fs::write(&path, "OLD=1\n").unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        atomic_write(&path, b"NEW=2\n", 0o600).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "NEW=2\n");
        assert_eq!(mode_of(&path), 0o600);
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| name != "env")
            .collect();
        assert!(leftovers.is_empty(), "temp files left: {leftovers:?}");
    }

    #[test]
    fn atomic_write_creates_missing_parents() {
        let dir = atomic_dir("parents");
        let path = dir.join("a/b/state.json");
        atomic_write(&path, b"{}", 0o600).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{}");
    }

    #[test]
    fn concurrent_atomic_writers_never_corrupt_the_file() {
        let dir = atomic_dir("concurrent");
        let path = dir.join("session.json");
        let payloads: Vec<String> = (0..8).map(|i| format!("{i}").repeat(4096)).collect();
        std::thread::scope(|scope| {
            for payload in &payloads {
                let path = &path;
                scope.spawn(move || {
                    for _ in 0..20 {
                        atomic_write(path, payload.as_bytes(), 0o600).unwrap();
                    }
                });
            }
        });
        let final_text = std::fs::read_to_string(&path).unwrap();
        assert!(payloads.contains(&final_text), "torn write");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    }

    #[test]
    fn glob_basics() {
        assert!(glob_match("od/*", "od/deepseek-v4.1-flash"));
        assert!(!glob_match("od/*", "deepseek/deepseek-flash"));
        assert!(glob_match("*", "anything/at/all"));
        assert!(glob_match("deepseek-*", "deepseek-flash"));
        assert!(glob_match("*-flash", "deepseek-v4.1-flash"));
        assert!(glob_match(
            "od/deepseek-v4.1-flash",
            "od/deepseek-v4.1-flash"
        ));
        assert!(!glob_match("od/?", "od/ab"));
        assert!(glob_match("od/?", "od/a"));
    }

    #[test]
    fn allowed_list_semantics() {
        let none: Vec<String> = Vec::new();
        assert!(any_glob_match(&none, "x"));
        let pats = vec!["od/*".to_string(), "!bad".to_string()];
        assert!(any_glob_match(&pats, "od/x"));
        assert!(!any_glob_match(&pats, "ds/x"));
    }

    #[test]
    fn rfc3339_parsing_and_precision() {
        let at = parse_rfc3339("2024-02-29T05:30:00.9876543210+05:30").unwrap();
        assert_eq!(at.subsec_nanosecond(), 987_654_321);
        assert_eq!(utc_millis(at), "2024-02-29T00:00:00.987Z");
        assert_eq!(utc_seconds(at), "2024-02-29T00:00:00Z");
        for invalid in [
            "2024-02-29",
            "2024-02-29T00:00Z",
            "2024-02-29T00:00:00+24:00",
            "2024-02-29T00:00:00+0530",
            "2024-02-29T00:00:00Z[UTC]",
        ] {
            assert!(parse_rfc3339(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn since_parsing() {
        assert!(parse_since("24h").is_ok());
        assert!(parse_since("7d").is_ok());
        assert!(parse_since("2026-11-01T00:00:00Z").is_ok());
        // A bare date means local midnight.
        let at = parse_since("2026-11-15").unwrap();
        assert_eq!(
            TimeZone::system().to_datetime(at),
            jiff::civil::date(2026, 11, 15).at(0, 0, 0, 0)
        );
        let zone = TimeZone::posix("CST5CDT,M3.2.0/0,M11.1.0/1").unwrap();
        assert_eq!(
            midnight_in(jiff::civil::date(2025, 3, 9), &zone),
            Some("2025-03-09T05:00:00Z".parse().unwrap())
        );
        assert!(midnight_in(jiff::civil::date(2025, 11, 2), &zone).is_none());
        assert!(parse_since("0000-12-31T23:59:59Z").is_err());
        assert!(parse_since("nope").is_err());
        assert!(parse_since("12x").is_err());
        assert!(parse_since("0d").is_ok());
        assert!(parse_since("1\u{e9}").is_err());
        assert!(parse_since("9223372036854775807w").is_err());
        assert!(parse_since("4294967295d").is_err());
    }

    #[test]
    fn duration_parsing() {
        assert_eq!(
            parse_duration("30d").unwrap(),
            SignedDuration::from_hours(30 * 24)
        );
        assert_eq!(
            parse_duration(" 12h ").unwrap(),
            SignedDuration::from_hours(12)
        );
        assert_eq!(
            parse_duration("2w").unwrap(),
            SignedDuration::from_hours(14 * 24)
        );
        assert_eq!(
            parse_duration("90m").unwrap(),
            SignedDuration::from_mins(90)
        );
        // A multi-byte trailing char must be rejected, not split mid-codepoint.
        for bad in ["", "d", "0d", "-1d", "12x", "1.5d", "30", "3\u{00e9}"] {
            assert!(parse_duration(bad).is_err(), "{bad:?} should be rejected");
        }
        assert!(parse_duration("999999999999w").is_err());
    }

    #[test]
    fn expiry_is_whole_seconds_utc_in_the_future() {
        let raw = expiry_from_now("1h").unwrap();
        assert!(raw.ends_with('Z'), "{raw}");
        assert!(!raw.contains('.'), "{raw}");
        let at = parse_rfc3339(&raw).unwrap();
        let ahead = at.duration_since(now_utc());
        assert!(ahead > SignedDuration::from_mins(59) && ahead <= SignedDuration::from_hours(1));
        assert!(expiry_from_now("4294967295d").is_err());
    }

    #[test]
    fn hex_roundtrip() {
        let raw = [0u8, 1, 15, 16, 255];
        let enc = hex_encode(&raw);
        assert_eq!(enc, "00010f10ff");
        assert_eq!(hex_decode(&enc).unwrap(), raw);
        assert!(hex_decode("abc").is_none());
    }

    #[test]
    fn effective_client_ip_uses_the_rightmost_xff_from_loopback_only() {
        use std::net::IpAddr;
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        assert_eq!(effective_client_ip(None, None), ip("127.0.0.1"));
        assert_eq!(effective_client_ip(None, Some("9.9.9.9")), ip("9.9.9.9"));
        assert_eq!(
            effective_client_ip(Some(ip("10.1.2.3")), Some("9.9.9.9")),
            ip("10.1.2.3"),
            "a non-loopback peer ignores XFF"
        );
        assert_eq!(
            effective_client_ip(Some(ip("127.0.0.1")), Some("1.2.3.4, 5.6.7.8, 9.9.9.9")),
            ip("9.9.9.9")
        );
        assert_eq!(
            effective_client_ip(Some(ip("127.0.0.1")), Some("9.9.9.9, unknown")),
            ip("127.0.0.1"),
            "an unparsable rightmost entry falls back to the peer"
        );
    }

    #[test]
    fn request_id_shape() {
        let id = new_request_id();
        assert_eq!(id.len(), 26);
        assert!(
            id.chars()
                .all(|c| "0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(c))
        );
    }
}
