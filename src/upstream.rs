//! Upstream HTTP plumbing: TLS client, header forwarding, URL joining.

use std::sync::Arc;

use axum::http::{HeaderMap, HeaderName, HeaderValue};
use reqwest::redirect::Policy;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::config::{Config, Provider};
use crate::error::{Result, UmspError};

/// Headers that must never be forwarded upstream.
pub const SKIP_REQUEST_HEADERS: &[&str] = &[
    "authorization",
    "x-api-key",
    "host",
    "content-length",
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "cookie",
    "accept",
    "accept-encoding",
    // The gateway sets its own `content-type: application/json` upstream; copying
    // the client's would emit the header twice.
    "content-type",
];

/// Response headers that must not be relayed to the client.
pub const SKIP_RESPONSE_HEADERS: &[&str] = &[
    "content-length",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "te",
    "trailer",
    "upgrade",
    "proxy-authenticate",
    "proxy-authorization",
    "proxy-connection",
];

/// Short-lived client for the OAuth token endpoint (device login and refresh).
pub fn build_login_client() -> Result<reqwest::Client> {
    let tls = tls_config()?;
    finish_client(
        reqwest::Client::builder()
            .use_preconfigured_tls(tls)
            .connect_timeout(std::time::Duration::from_secs(10))
            .timeout(std::time::Duration::from_secs(60))
            .redirect(Policy::none()),
    )
}

pub fn build_http_client(cfg: &Config) -> Result<reqwest::Client> {
    let tls = tls_config()?;
    finish_client(
        reqwest::Client::builder()
            .use_preconfigured_tls(tls)
            .connect_timeout(std::time::Duration::from_secs(10))
            .timeout(std::time::Duration::from_secs(cfg.server.request_timeout_s))
            .redirect(Policy::none())
            .pool_idle_timeout(std::time::Duration::from_secs(90)),
    )
}

/// Client for SSE requests. Deliberately has **no total timeout** — the
/// non-streaming client caps a request at `request_timeout_s` (600s), which
/// would guillotine a long stream. Per-phase limits live in the handler:
/// 10s connect (here), response headers and idle gaps are wrapped with
/// `tokio::time::timeout` around `send()` / the body stream only.
pub fn build_stream_client() -> Result<reqwest::Client> {
    let tls = tls_config()?;
    finish_client(
        reqwest::Client::builder()
            .use_preconfigured_tls(tls)
            .connect_timeout(std::time::Duration::from_secs(10))
            .redirect(Policy::none())
            .pool_idle_timeout(std::time::Duration::from_secs(90)),
    )
}

fn finish_client(builder: reqwest::ClientBuilder) -> Result<reqwest::Client> {
    with_env_proxy(builder)
        .build()
        .map_err(|e| UmspError::other("HTTP_CLIENT", format!("cannot build HTTP client: {e}")))
}

/// Honour `HTTP(S)_PROXY`, but never send loopback upstreams through it.
/// Tests and `base_url = "http://127.0.0.1:..."` depend on that.
fn with_env_proxy(mut builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    let https = env_proxy(&["HTTPS_PROXY", "https_proxy"]);
    let http = env_proxy(&["HTTP_PROXY", "http_proxy"]);
    let all = env_proxy(&["ALL_PROXY", "all_proxy"]);
    let mut installed = false;
    if let Some(url) = https
        && let Ok(proxy) = reqwest::Proxy::https(url)
    {
        builder = builder.proxy(proxy.no_proxy(loopback_no_proxy()));
        installed = true;
    }
    if let Some(url) = http
        && let Ok(proxy) = reqwest::Proxy::http(url)
    {
        builder = builder.proxy(proxy.no_proxy(loopback_no_proxy()));
        installed = true;
    }
    if !installed
        && let Some(url) = all
        && let Ok(proxy) = reqwest::Proxy::all(url)
    {
        builder = builder.proxy(proxy.no_proxy(loopback_no_proxy()));
    }
    builder
}

fn env_proxy(names: &[&str]) -> Option<String> {
    names
        .iter()
        .find_map(|name| std::env::var(name).ok())
        .filter(|value| !value.trim().is_empty())
}

fn loopback_no_proxy() -> Option<reqwest::NoProxy> {
    let mut list = std::env::var("NO_PROXY")
        .or_else(|_| std::env::var("no_proxy"))
        .unwrap_or_default();
    if !list.is_empty() && !list.trim_end().ends_with(',') {
        list.push(',');
    }
    list.push_str("localhost,127.0.0.1,::1");
    reqwest::NoProxy::from_string(&list)
}

fn tls_config() -> Result<rustls::ClientConfig> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    Ok(rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| UmspError::other("TLS", format!("cannot configure TLS versions: {e}")))?
        .with_root_certificates(roots)
        .with_no_client_auth())
}

/// Copy client headers upstream, minus the deny list. Returned as a list so
/// callers can add them to a request builder (HeaderMap iteration yields
/// `Option<HeaderName>` for multi-valued headers).
pub fn forward_request_headers(
    src: &HeaderMap,
) -> Vec<(reqwest::header::HeaderName, reqwest::header::HeaderValue)> {
    let mut out = Vec::new();
    for (name, value) in src.iter() {
        let lower = name.as_str().to_ascii_lowercase();
        if SKIP_REQUEST_HEADERS.contains(&lower.as_str()) {
            continue;
        }
        let Ok(name) = reqwest::header::HeaderName::from_bytes(name.as_str().as_bytes()) else {
            continue;
        };
        let Ok(value) = reqwest::header::HeaderValue::from_bytes(value.as_bytes()) else {
            continue;
        };
        out.push((name, value));
    }
    out.push((
        reqwest::header::ACCEPT_ENCODING,
        reqwest::header::HeaderValue::from_static("identity"),
    ));
    out
}

/// Relay upstream response headers, minus hop-by-hop headers.
pub fn relay_response_headers(src: &HeaderMap) -> Vec<(HeaderName, HeaderValue)> {
    let mut out = Vec::new();
    for (name, value) in src.iter() {
        let lower = name.as_str().to_ascii_lowercase();
        if SKIP_RESPONSE_HEADERS.contains(&lower.as_str()) {
            continue;
        }
        out.push((name.clone(), value.clone()));
    }
    out
}

pub fn join_url(base: &str, path: &str) -> String {
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        path.trim_start_matches('/')
    )
}

/// User-Agent OpenCode Go asks other clients to send. A generic HTTP library
/// name is treated as unidentified traffic.
pub const OPENCODE_USER_AGENT: &str = concat!("umsp/", env!("CARGO_PKG_VERSION"));

/// Session id for one OpenCode Go conversation. A client-supplied
/// `x-opencode-session` wins. Otherwise the id is a hash of the model and the
/// first message, so the same opening turn keeps one session across requests.
pub fn opencode_session(headers: &HeaderMap, body: &Value) -> String {
    if let Some(given) = headers
        .get("x-opencode-session")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| acceptable_session(value))
    {
        return given.to_string();
    }
    let mut hasher = Sha256::new();
    hasher.update(b"umsp-opencode-go\0");
    if let Some(model) = body.get("model").and_then(Value::as_str) {
        hasher.update(model.as_bytes());
    }
    hasher.update(b"\0");
    if let Some(text) = first_turn_text(body) {
        let bytes = text.as_bytes();
        hasher.update(&bytes[..bytes.len().min(4096)]);
    }
    format!("umsp-{}", crate::util::hex_encode(&hasher.finalize()[..16]))
}

fn acceptable_session(value: &str) -> bool {
    (8..=128).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'))
}

fn first_turn_text(body: &Value) -> Option<String> {
    if let Some(messages) = body.get("messages").and_then(Value::as_array) {
        for message in messages {
            if let Some(text) = content_text(message.get("content")) {
                return Some(text);
            }
        }
    }
    content_text(body.get("input")).or_else(|| {
        body.get("input")
            .and_then(Value::as_array)
            .and_then(|items| {
                items.iter().find_map(|item| {
                    content_text(item.get("content")).or_else(|| content_text(Some(item)))
                })
            })
    })
}

fn content_text(value: Option<&Value>) -> Option<String> {
    let value = value?;
    if let Some(text) = value.as_str() {
        let text = text.trim();
        if !text.is_empty() {
            return Some(text.to_string());
        }
    }
    let parts = value.as_array()?;
    for part in parts {
        if let Some(text) = part.get("text").and_then(Value::as_str).map(str::trim)
            && !text.is_empty()
        {
            return Some(text.to_string());
        }
        if let Some(text) = part.as_str().map(str::trim)
            && !text.is_empty()
        {
            return Some(text.to_string());
        }
    }
    None
}

/// Append the client's raw query string to an upstream URL (Claude Code sends
/// `/v1/messages?beta=true`; query parameters are relayed as-is).
pub fn append_query(url: String, query: Option<&str>) -> String {
    match query {
        Some(query) if !query.is_empty() => format!("{url}?{query}"),
        _ => url,
    }
}

/// Rewrite `retry-after` HTTP-date values to integer seconds: Anthropic
/// clients require a number of seconds.
pub fn normalize_retry_after(headers: &mut [(HeaderName, HeaderValue)]) {
    for (name, value) in headers.iter_mut() {
        if !name.as_str().eq_ignore_ascii_case("retry-after") {
            continue;
        }
        let Ok(text) = value.to_str() else {
            continue;
        };
        if text.trim().parse::<u64>().is_ok() {
            continue;
        }
        if let Some(seconds) = http_date_seconds_from_now(text)
            && let Ok(new_value) = HeaderValue::from_str(&seconds.to_string())
        {
            *value = new_value;
        }
    }
}

/// Seconds from now until an IMF-fixdate / RFC 2822 timestamp. Negative
/// (already past) values clamp to 0.
fn http_date_seconds_from_now(text: &str) -> Option<i64> {
    let text = text.trim();
    let at = jiff::fmt::rfc2822::DateTimeParser::new()
        .parse_timestamp(text)
        .ok()
        .or_else(|| {
            let civil = jiff::civil::DateTime::strptime("%a, %d %b %Y %H:%M:%S", text).ok()?;
            jiff::tz::Offset::UTC.to_timestamp(civil).ok()
        })?;
    Some(at.duration_since(crate::util::now_utc()).as_secs().max(0))
}

/// Upstream URL for a protocol entry point.
pub fn protocol_url(provider: &Provider, protocol: &str) -> Option<String> {
    match protocol {
        "chat" => Some(join_url(&provider.base_url, "chat/completions")),
        "responses" => {
            let base = provider
                .responses_base_url
                .as_deref()
                .unwrap_or(&provider.base_url);
            Some(join_url(base, "responses"))
        }
        "messages" => {
            if let Some(base) = &provider.anthropic_base_url {
                Some(join_url(base, "v1/messages"))
            } else if provider.base_url.ends_with("/v1") {
                Some(join_url(&provider.base_url, "messages"))
            } else {
                Some(join_url(&provider.base_url, "v1/messages"))
            }
        }
        // Pi-native gateways (Radius) expose the `pi-messages` protocol at
        // `{base_url}/messages`; the base URL already carries `/v1`.
        "pi" => Some(join_url(&provider.base_url, "messages")),
        _ => None,
    }
}

/// First error-ish status we consider retryable (used by later milestones).
pub fn status_is_retryable(status: u16) -> bool {
    status == 426 || status == 429 || status == 402 || (500..=599).contains(&status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_without_double_slashes() {
        assert_eq!(
            join_url("https://x.test/v1/", "/chat/completions"),
            "https://x.test/v1/chat/completions"
        );
        assert_eq!(
            join_url("https://x.test/v1", "chat/completions"),
            "https://x.test/v1/chat/completions"
        );
    }

    #[test]
    fn client_version_errors_are_retryable() {
        assert!(status_is_retryable(426));
        assert!(!status_is_retryable(400));
    }

    #[test]
    fn opencode_session_keeps_a_client_id_and_hashes_the_opening_turn() {
        let body = serde_json::json!({
            "model": "glm-5.3",
            "messages": [{"role": "user", "content": "hello"}]
        });
        let mut headers = HeaderMap::new();
        let derived = opencode_session(&headers, &body);
        assert!(derived.starts_with("umsp-"));
        assert_eq!(derived, opencode_session(&headers, &body));
        let other = serde_json::json!({
            "model": "glm-5.3",
            "messages": [{"role": "user", "content": "other chat"}]
        });
        assert_ne!(derived, opencode_session(&headers, &other));
        headers.insert(
            "x-opencode-session",
            HeaderValue::from_static("ses_client_chat"),
        );
        assert_eq!(opencode_session(&headers, &body), "ses_client_chat");
    }

    #[test]
    fn responses_can_use_a_separate_base() {
        let provider = Provider {
            id: "zhipu".into(),
            vendor: Some("zhipu".into()),
            base_url: "https://open.bigmodel.cn/api/coding/paas/v4".into(),
            anthropic_base_url: Some("https://open.bigmodel.cn/api/anthropic".into()),
            responses_base_url: Some("https://open.bigmodel.cn/api/v1".into()),
            api_key_env: "K".into(),
            auth: "api_key".into(),
            billing: None,
            protocols: vec!["chat".into(), "responses".into(), "messages".into()],
            quirks: None,
        };
        assert_eq!(
            protocol_url(&provider, "responses").unwrap(),
            "https://open.bigmodel.cn/api/v1/responses"
        );
        assert_eq!(
            protocol_url(&provider, "chat").unwrap(),
            "https://open.bigmodel.cn/api/coding/paas/v4/chat/completions"
        );
        assert_eq!(
            protocol_url(&provider, "messages").unwrap(),
            "https://open.bigmodel.cn/api/anthropic/v1/messages"
        );
    }

    #[test]
    fn protocol_urls() {
        let provider = Provider {
            id: "od".into(),
            vendor: Some("open-design".into()),
            base_url: "https://od.test/v1".into(),
            anthropic_base_url: None,
            responses_base_url: None,
            api_key_env: "K".into(),
            auth: "api_key".into(),
            billing: None,
            protocols: vec!["chat".into(), "messages".into()],
            quirks: None,
        };
        assert_eq!(
            protocol_url(&provider, "chat").unwrap(),
            "https://od.test/v1/chat/completions"
        );
        assert_eq!(
            protocol_url(&provider, "messages").unwrap(),
            "https://od.test/v1/messages"
        );
        assert!(protocol_url(&provider, "nope").is_none());
    }

    #[test]
    fn strips_sensitive_headers_but_keeps_anthropic_beta() {
        let mut headers = HeaderMap::new();
        headers.insert("authorization", "Bearer secret".parse().unwrap());
        headers.insert("x-api-key", "secret".parse().unwrap());
        headers.insert(
            "anthropic-beta",
            "prompt-caching-2024-07-31".parse().unwrap(),
        );
        headers.insert("x-stainless-lang", "python".parse().unwrap());
        headers.insert("cookie", "a=b".parse().unwrap());
        headers.insert("content-type", "application/json".parse().unwrap());
        headers.insert("accept", "application/json".parse().unwrap());

        let out = forward_request_headers(&headers);
        let find = |name: &str| {
            out.iter()
                .find(|(n, _)| n.as_str() == name)
                .map(|(_, v)| v.to_str().unwrap().to_string())
        };
        assert!(find("authorization").is_none());
        assert!(find("x-api-key").is_none());
        assert!(find("cookie").is_none());
        // The caller sets these explicitly; forwarding them again duplicates the header.
        assert!(find("content-type").is_none());
        assert!(find("accept").is_none());
        assert_eq!(find("anthropic-beta").unwrap(), "prompt-caching-2024-07-31");
        assert_eq!(find("x-stainless-lang").unwrap(), "python");
        assert_eq!(find("accept-encoding").unwrap(), "identity");
        assert_eq!(
            out.iter()
                .filter(|(n, _)| n.as_str() == "content-type")
                .count(),
            0,
            "content-type must appear zero times, not once"
        );
        assert_eq!(
            out.iter().filter(|(n, _)| n.as_str() == "accept").count(),
            0,
            "accept must appear zero times, not once"
        );
    }

    #[test]
    fn append_query_keeps_beta_and_ignores_empty() {
        assert_eq!(
            append_query("http://x.test/v1/messages".into(), Some("beta=true")),
            "http://x.test/v1/messages?beta=true"
        );
        assert_eq!(
            append_query("http://x.test/v1/messages".into(), None),
            "http://x.test/v1/messages"
        );
        assert_eq!(
            append_query("http://x.test/v1/messages".into(), Some("")),
            "http://x.test/v1/messages"
        );
    }

    #[test]
    fn retry_after_http_date_becomes_integer_seconds() {
        let mut headers = vec![
            (
                HeaderName::from_static("retry-after"),
                HeaderValue::from_static("Wed, 21 Oct 2099 07:28:00 GMT"),
            ),
            (
                HeaderName::from_static("x-should-retry"),
                HeaderValue::from_static("true"),
            ),
        ];
        normalize_retry_after(&mut headers);
        let value = headers[0].1.to_str().unwrap();
        let seconds: u64 = value
            .parse()
            .unwrap_or_else(|_| panic!("retry-after must be integer seconds, got {value}"));
        assert!(seconds > 0);
        assert_eq!(headers[0].0.as_str(), "retry-after");
        assert_eq!(headers[1].1, "true");
        assert_eq!(
            http_date_seconds_from_now("Wed, 21 Oct 2015 07:28:00"),
            Some(0)
        );
        assert_eq!(
            http_date_seconds_from_now("Wed, 21 Oct 2015 07:28:00 +0000"),
            Some(0)
        );
    }

    #[test]
    fn retry_after_integer_and_unknown_formats_are_left_alone() {
        let mut headers = vec![
            (
                HeaderName::from_static("retry-after"),
                HeaderValue::from_static("12"),
            ),
            (
                HeaderName::from_static("retry-after"),
                HeaderValue::from_static("not-a-date"),
            ),
        ];
        normalize_retry_after(&mut headers);
        assert_eq!(headers[0].1, "12");
        assert_eq!(headers[1].1, "not-a-date");
    }
}
