//! Sign in with ChatGPT for open-source, self-hosted use of a ChatGPT plan.
//!
//! The grant is the documented PKCE loopback flow against `auth.openai.com`.
//! Inference stays on `https://api.openai.com/v1/responses` with the access
//! token. This module does not call ChatGPT's private `backend-api`.

mod keys;

use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::error::{Result, UmspError};
use crate::sessions::SessionStore;

pub const AUTHORIZE_URL: &str = "https://auth.openai.com/api/accounts/authorize";
pub const TOKEN_URL: &str = "https://auth.openai.com/api/accounts/oauth/token";
pub const ISSUER: &str = "https://auth.openai.com";
pub const RESOURCE: &str = "https://api.openai.com/v1";
pub const SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
pub const AGENT_NAME: &str = "UMSP";
pub const CALLBACK_PATH: &str = "/auth/callback";
pub const REGISTRATION_CLIENT: &str = "dynamic_agent_client";
pub const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";

const LOGIN_WAIT: Duration = Duration::from_secs(300);

pub fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

pub fn random_token() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("os randomness");
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn authorize_url(
    redirect_uri: &str,
    host_id: &str,
    state: &str,
    nonce: &str,
    challenge: &str,
    client_id: Option<&str>,
) -> String {
    let client_id = client_id.unwrap_or(REGISTRATION_CLIENT);
    let mut pairs = vec![
        ("client_id", client_id),
        ("response_type", "code"),
        ("redirect_uri", redirect_uri),
        ("scope", SCOPES),
        ("resource", RESOURCE),
        ("state", state),
        ("nonce", nonce),
        ("code_challenge_method", "S256"),
        ("code_challenge", challenge),
        ("ext_agent_host_id", host_id),
    ];
    if client_id == REGISTRATION_CLIENT {
        pairs.push(("agent_name_hint", AGENT_NAME));
    }
    let query = pairs
        .into_iter()
        .map(|(key, value)| format!("{key}={}", encode(value)))
        .collect::<Vec<_>>()
        .join("&");
    format!("{AUTHORIZE_URL}?{query}")
}

pub struct Callback {
    pub code: String,
    pub state: String,
    pub client_id: Option<String>,
    pub error: Option<String>,
}

pub fn parse_callback_target(request_line: &str) -> std::result::Result<Callback, String> {
    let path = request_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| "callback request has no path".to_string())?;
    let Some((pathname, query)) = path.split_once('?') else {
        return Err("callback is missing a query".into());
    };
    if pathname != CALLBACK_PATH {
        return Err(format!("callback path {pathname} is not {CALLBACK_PATH}"));
    }
    let mut code = None;
    let mut state = None;
    let mut client_id = None;
    let mut error = None;
    let mut url = reqwest::Url::parse("http://127.0.0.1/").expect("static loopback URL");
    url.set_query(Some(query));
    for (key, value) in url.query_pairs() {
        let slot = match key.as_ref() {
            "code" => &mut code,
            "state" => &mut state,
            "client_id" => &mut client_id,
            "error" => &mut error,
            _ => continue,
        };
        if slot.replace(value.into_owned()).is_some() {
            return Err("duplicate callback parameter".into());
        }
    }
    let state = state.ok_or_else(|| "callback is missing state".to_string())?;
    Ok(Callback {
        code: code.unwrap_or_default(),
        state,
        client_id,
        error,
    })
}

fn plan_claims_ok(
    claims: &Value,
    nonce: &str,
    audience: &str,
) -> std::result::Result<String, String> {
    if claims.get("iss").and_then(Value::as_str) != Some(ISSUER) {
        return Err("id token issuer is not auth.openai.com".into());
    }
    // RFC 7519 allows aud to be a string or an array of strings.
    let aud_matches = match claims.get("aud") {
        Some(Value::String(aud)) => aud.as_str() == audience,
        // The issued client is the only trusted audience for this registration.
        Some(Value::Array(items)) => {
            !items.is_empty() && items.iter().all(|item| item.as_str() == Some(audience))
        }
        _ => false,
    };
    if !aud_matches {
        return Err(format!(
            "id token audience does not match the issued client ({})",
            aud_shape(claims.get("aud"))
        ));
    }
    if claims
        .get("azp")
        .is_some_and(|party| party.as_str() != Some(audience))
    {
        return Err("id token authorized party does not match the issued client".into());
    }
    if claims.get("nonce").and_then(Value::as_str) != Some(nonce) {
        return Err("id token nonce does not match this login".into());
    }
    let exp = claims.get("exp").and_then(Value::as_i64).unwrap_or(0);
    let now = crate::util::now_utc().as_second();
    if exp <= now {
        return Err("id token is expired".into());
    }
    json_str(claims, "sub")
        .filter(|sub| !sub.trim().is_empty())
        .ok_or_else(|| "id token has no subject".into())
}

/// Shape-only diagnosis for rejection messages; never include claim values.
fn aud_shape(aud: Option<&Value>) -> String {
    match aud {
        None => "aud is missing".to_string(),
        Some(Value::String(_)) => "aud is string".to_string(),
        Some(Value::Array(items)) => format!("aud is array(len={})", items.len()),
        Some(Value::Null) => "aud is null".to_string(),
        Some(Value::Bool(_)) => "aud is bool".to_string(),
        Some(Value::Number(_)) => "aud is number".to_string(),
        Some(Value::Object(_)) => "aud is object".to_string(),
    }
}

pub fn scope_allows_plan(scope: &str) -> bool {
    scope.split_whitespace().any(|item| item == PLAN_SCOPE)
}

/// Collapse a Responses SSE body into the final response object. `None` when
/// the stream never completed.
pub fn collapse_responses_stream(bytes: &[u8]) -> Option<Value> {
    let text = std::str::from_utf8(bytes).ok()?;
    let mut completed = None;
    for line in text.lines() {
        let line = line.trim();
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(event) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        if event.get("type").and_then(Value::as_str) == Some("response.completed") {
            completed = event.get("response").cloned();
        }
    }
    completed
}

pub async fn login(store: &SessionStore, provider_id: &str, open_browser: bool) -> Result<()> {
    login_with_binding(store, provider_id, open_browser, false).await
}

fn issued_client<'a>(saved: Option<&'a str>, returned: Option<&'a str>) -> Result<&'a str> {
    match (saved, returned) {
        (Some(old), Some(new)) if old != new => Err(UmspError::upstream(
            "oauth_client",
            "ChatGPT callback changed the registered client",
        )),
        (Some(id), _) | (None, Some(id)) if !id.trim().is_empty() && id != REGISTRATION_CLIENT => {
            Ok(id)
        }
        _ => Err(UmspError::upstream(
            "oauth_client",
            "ChatGPT registration returned no issued client id",
        )),
    }
}

pub(crate) async fn login_with_binding(
    store: &SessionStore,
    provider_id: &str,
    open_browser: bool,
    bind_legacy: bool,
) -> Result<()> {
    let registration = store.chatgpt_registration(provider_id, bind_legacy)?;
    let saved = registration.as_ref().map(|r| r.client_id.as_str());
    let host_id = load_or_create_host_id(store.dir(), saved.is_some()).await?;
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|err| UmspError::network(format!("chatgpt callback listen failed: {err}")))?;
    let port = listener
        .local_addr()
        .map_err(|err| UmspError::network(format!("chatgpt callback has no local address: {err}")))?
        .port();
    let redirect_uri = format!("http://127.0.0.1:{port}{CALLBACK_PATH}");
    let state = random_token();
    let nonce = random_token();
    let verifier = random_token();
    let url = authorize_url(
        &redirect_uri,
        &host_id,
        &state,
        &nonce,
        &pkce_challenge(&verifier),
        saved,
    );
    eprintln!("Sign in provider '{provider_id}' with the ChatGPT subscription.");
    eprintln!("Open: {url}");
    eprintln!("Waiting on {redirect_uri}");
    eprintln!("On a machine without a browser, forward that port and open the URL there.");
    if open_browser {
        crate::sessions::launch_browser(&url);
    }
    let callback = accept_callback(&listener, &state).await?;
    let issued = issued_client(saved, callback.client_id.as_deref())?;
    let form = token_exchange_form(issued, &callback.code, &verifier, &redirect_uri);
    let token = store
        .post_form_public(TOKEN_URL, &form)
        .await
        .map_err(|reason| {
            UmspError::network(format!(
                "chatgpt token exchange for provider '{provider_id}' failed: {reason}"
            ))
        })?;
    let id_token = json_str(&token, "id_token").ok_or_else(|| {
        UmspError::upstream(
            "oauth_id_token",
            format!("chatgpt token response for provider '{provider_id}' has no id_token"),
        )
    })?;
    let subject = keys::verify(store.dir(), &id_token, &nonce, issued)
        .await
        .map_err(|reason| {
            UmspError::upstream(
                "oauth_id_token",
                format!("chatgpt id token for provider '{provider_id}' was rejected: {reason}"),
            )
        })?;
    let scope = json_str(&token, "scope").unwrap_or_default();
    if !scope_allows_plan(&scope) {
        return Err(UmspError::upstream(
            "oauth_scope",
            format!("chatgpt login for provider '{provider_id}' did not grant {PLAN_SCOPE}"),
        ));
    }
    store
        .save_chatgpt(provider_id, &token, issued, &subject, registration.as_ref())
        .await
}

pub fn token_exchange_form(
    client_id: &str,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
) -> String {
    form_encode(&[
        ("grant_type", "authorization_code"),
        ("client_id", client_id),
        ("code", code),
        ("code_verifier", verifier),
        ("redirect_uri", redirect_uri),
        ("resource", RESOURCE),
    ])
}

async fn load_or_create_host_id(dir: &std::path::Path, returning: bool) -> Result<String> {
    let path = dir.join("chatgpt-host-id");
    let _guard = crate::sessions::acquire_file_lock("chatgpt", &path)
        .await
        .map_err(|_| UmspError::other("IO", "cannot lock ChatGPT host id"))?;
    match std::fs::read_to_string(&path) {
        Ok(existing) if existing.trim().starts_with("urn:uuid:") => Ok(existing.trim().to_owned()),
        Err(err)
            if err.kind() == std::io::ErrorKind::NotFound
                && !returning
                && !SessionStore::has_chatgpt_registration(dir)? =>
        {
            let id = format!("urn:uuid:{}", uuid_v4());
            crate::util::atomic_write(&path, id.as_bytes(), 0o600)
                .map_err(|err| UmspError::other("IO", format!("cannot write host id: {err}")))?;
            Ok(id)
        }
        _ => Err(UmspError::other(
            "IO",
            "cannot reuse ChatGPT host id; restore chatgpt-host-id before signing in",
        )),
    }
}

fn uuid_v4() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("os randomness");
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15]
    )
}

async fn accept_callback(listener: &TcpListener, expected_state: &str) -> Result<Callback> {
    let accept = tokio::time::timeout(LOGIN_WAIT, listener.accept())
        .await
        .map_err(|_| {
            UmspError::upstream(
                "oauth_expired",
                "chatgpt login timed out before the browser returned".to_string(),
            )
        })?
        .map_err(|err| UmspError::network(format!("chatgpt callback accept failed: {err}")))?;
    let mut socket = accept.0;
    use tokio::io::{AsyncBufReadExt, BufReader};
    let mut line = Vec::new();
    let mut reader = BufReader::new((&mut socket).take(8192));
    tokio::time::timeout(Duration::from_secs(10), reader.read_until(b'\n', &mut line))
        .await
        .map_err(|_| UmspError::network("chatgpt callback read timed out".to_string()))?
        .map_err(|err| UmspError::network(format!("chatgpt callback read failed: {err}")))?;
    let request_line = std::str::from_utf8(&line)
        .ok()
        .filter(|s| s.starts_with("GET ") && s.ends_with('\n'))
        .unwrap_or_default();
    let result = match parse_callback_target(request_line) {
        Err(_) => Err(UmspError::upstream(
            "oauth_callback",
            "Invalid ChatGPT callback.",
        )),
        Ok(cb) if cb.state != expected_state => Err(UmspError::upstream(
            "oauth_state",
            "Login failed: state did not match.",
        )),
        Ok(cb) if cb.error.is_some() => Err(UmspError::upstream(
            "oauth_denied",
            "Login was not approved.",
        )),
        Ok(cb) if cb.code.is_empty() => Err(UmspError::upstream(
            "oauth_callback",
            "Missing authorization code.",
        )),
        Ok(cb) => Ok(cb),
    };
    let (status, page) = match &result {
        Ok(_) => (
            "200 OK",
            "Callback received. Check the terminal for the sign-in result.",
        ),
        Err(err) => ("400 Bad Request", err.message.as_str()),
    };
    let body = format!("<html><body><p>{page}</p></body></html>");
    let response = format!(
        "HTTP/1.1 {status}\r\ncache-control: no-store\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = socket.write_all(response.as_bytes()).await;
    result
}

fn json_str(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_string)
}

fn encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn form_encode(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_challenge_is_unpadded_base64url() {
        let challenge = pkce_challenge("verifier");
        assert!(!challenge.contains('='));
        assert!(!challenge.contains('+'));
        assert!(!challenge.contains('/'));
        assert_eq!(challenge, pkce_challenge("verifier"));
    }

    #[test]
    fn authorize_url_registers_a_new_agent_on_the_loopback_callback() {
        let url = authorize_url(
            "http://127.0.0.1:1455/auth/callback",
            "urn:uuid:00000000-0000-4000-8000-000000000000",
            "state",
            "nonce",
            "challenge",
            None,
        );
        assert!(url.starts_with(AUTHORIZE_URL));
        assert!(url.contains("client_id=dynamic_agent_client"));
        assert!(url.contains("agent_name_hint=UMSP"));
        assert!(url.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A1455%2Fauth%2Fcallback"));
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains("chatgpt.tokens.use.direct"));
        assert!(!url.contains("localhost"));
    }

    #[test]
    fn callback_respects_the_selected_registration() {
        for invalid in [None, Some(""), Some(REGISTRATION_CLIENT)] {
            assert!(issued_client(None, invalid).is_err());
        }
        assert_eq!(issued_client(None, Some("issued")).unwrap(), "issued");
        assert_eq!(issued_client(Some("issued"), None).unwrap(), "issued");
        assert_eq!(
            issued_client(Some("issued"), Some("issued")).unwrap(),
            "issued"
        );
        assert!(issued_client(Some("issued"), Some("other")).is_err());
        let url = authorize_url(
            "redirect",
            "host",
            "state",
            "nonce",
            "challenge",
            Some("issued"),
        );
        assert!(url.contains("client_id=issued&"));
        assert!(!url.contains("agent_name_hint"));
    }

    #[tokio::test]
    async fn simultaneous_logins_reuse_a_single_host_id() {
        let dir = std::env::temp_dir().join(random_token());
        assert!(load_or_create_host_id(&dir, true).await.is_err());
        let (first, second) = tokio::join!(
            load_or_create_host_id(&dir, false),
            load_or_create_host_id(&dir, false)
        );
        let id = first.unwrap();
        assert_eq!(id, second.unwrap());
        assert_eq!(id, load_or_create_host_id(&dir, true).await.unwrap());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn new_provider_cannot_replace_a_missing_shared_host_id() {
        let dir = std::env::temp_dir().join(random_token());
        crate::sessions::write_session(&dir, "grok", "access", "refresh", "expired").unwrap();
        std::fs::write(dir.join("chatgpt-jwks.cache"), "{}").unwrap();
        std::fs::write(dir.join("work.json.lock"), "").unwrap();
        load_or_create_host_id(&dir, false).await.unwrap();
        let host = dir.join("chatgpt-host-id");
        std::fs::remove_file(&host).unwrap();

        let mut session = serde_json::json!({
            "access_token": "access", "refresh_token": "refresh", "expires_at": "expired",
            "client_id": "issued", "token_url": TOKEN_URL, "resource": RESOURCE
        });
        for legacy in [true, false] {
            if !legacy {
                session["subject"] = "account".into();
            }
            std::fs::write(dir.join("work.json"), session.to_string()).unwrap();
            let err = load_or_create_host_id(&dir, false).await.unwrap_err();
            assert!(err.to_string().contains("restore chatgpt-host-id"));
            assert!(!host.exists());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn callback_rejects_the_wrong_path_and_keeps_the_issued_client() {
        let callback = parse_callback_target(
            "GET /auth/callback?code=abc&state=state&client_id=oaiapp_1 HTTP/1.1",
        )
        .unwrap();
        assert_eq!(callback.code, "abc");
        assert_eq!(callback.client_id.as_deref(), Some("oaiapp_1"));
        assert!(parse_callback_target("GET /callback?code=abc&state=state HTTP/1.1").is_err());
    }

    #[test]
    fn plan_claims_reject_another_authorized_party() {
        let mut claims = plan_claims_with_aud(serde_json::json!("oaiapp_1"));
        claims["azp"] = "other".into();
        assert!(plan_claims_ok(&claims, "nonce", "oaiapp_1").is_err());
    }

    async fn browser_callback(query: &str) -> (Result<Callback>, String) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let browser = async {
            let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
            stream
                .write_all(format!("GET /auth/callback?{query} HTTP/1.1\r\n\r\n").as_bytes())
                .await
                .unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).await.unwrap();
            response
        };
        tokio::join!(accept_callback(&listener, "state"), browser)
    }

    #[test]
    fn callback_rejects_ambiguous_parameters() {
        for query in [
            "code=a&code=b&state=x",
            "code=a&%63ode=b&state=x",
            "state=x&state=y",
            "client_id=a&client_id=b&state=x",
        ] {
            assert!(
                parse_callback_target(&format!("GET /auth/callback?{query} HTTP/1.1")).is_err()
            );
        }
    }

    #[tokio::test]
    async fn callback_acknowledges_receipt_not_login_success() {
        for query in [
            "code=test&state=wrong",
            "state=state&error=access_denied",
            "state=state",
            "code=test",
        ] {
            let (outcome, page) = browser_callback(query).await;
            assert!(outcome.is_err());
            assert!(page.starts_with("HTTP/1.1 400"));
            assert!(!page.contains("Callback received"));
        }
        let (outcome, page) = browser_callback("code=test&state=state").await;
        assert_eq!(outcome.unwrap().code, "test");
        assert!(!page.contains("signed in"));
        assert!(page.contains("terminal"));
    }

    #[test]
    fn plan_claims_validate_identity_and_time() {
        let original = plan_claims_with_aud(serde_json::json!("oaiapp_1"));
        assert_eq!(
            plan_claims_ok(&original, "nonce", "oaiapp_1").unwrap(),
            "user"
        );
        for (field, invalid) in [
            ("iss", "wrong".into()),
            ("nonce", "other".into()),
            ("exp", 0.into()),
            ("sub", "".into()),
        ] {
            let mut claims = original.clone();
            claims[field] = invalid;
            assert!(plan_claims_ok(&claims, "nonce", "oaiapp_1").is_err());
        }
    }

    fn plan_claims_with_aud(aud: Value) -> Value {
        let exp = crate::util::now_utc().as_second() + 600;
        serde_json::json!({
            "iss": ISSUER,
            "aud": aud,
            "nonce": "nonce",
            "exp": exp,
            "sub": "user",
        })
    }

    #[test]
    fn plan_claims_accept_an_array_audience_containing_the_issued_client() {
        let claims = plan_claims_with_aud(serde_json::json!(["oaiapp_1"]));
        assert!(plan_claims_ok(&claims, "nonce", "oaiapp_1").is_ok());
        let claims = plan_claims_with_aud(serde_json::json!(["oaiapp_1", "oaiapp_1"]));
        assert!(plan_claims_ok(&claims, "nonce", "oaiapp_1").is_ok());
    }

    #[test]
    fn plan_claims_reject_an_array_audience_without_the_issued_client() {
        let claims = plan_claims_with_aud(serde_json::json!(["oaiapp_other"]));
        let err = plan_claims_ok(&claims, "nonce", "oaiapp_1").unwrap_err();
        assert!(err.contains("aud is array(len=1)"));
        assert!(!err.contains("oaiapp_other"));
        assert!(!err.contains("oaiapp_1"));
        let claims = plan_claims_with_aud(serde_json::json!([]));
        assert!(plan_claims_ok(&claims, "nonce", "oaiapp_1").is_err());
        let claims = plan_claims_with_aud(serde_json::json!([7, true]));
        assert!(plan_claims_ok(&claims, "nonce", "oaiapp_1").is_err());
        let claims = plan_claims_with_aud(serde_json::json!(["oaiapp_1"]));
        assert!(plan_claims_ok(&claims, "other", "oaiapp_1").is_err());
    }

    #[test]
    fn plan_claims_reject_mixed_or_untrusted_audiences() {
        for aud in [
            serde_json::json!(["oaiapp_1", 7]),
            serde_json::json!([null, "oaiapp_1"]),
            serde_json::json!(["unknown", "oaiapp_1"]),
        ] {
            let claims = plan_claims_with_aud(aud);
            assert!(plan_claims_ok(&claims, "nonce", "oaiapp_1").is_err());
        }
    }

    #[test]
    fn plan_claims_reject_a_mismatched_string_audience() {
        let claims = plan_claims_with_aud(serde_json::json!("oaiapp_other"));
        let err = plan_claims_ok(&claims, "nonce", "oaiapp_1").unwrap_err();
        assert!(err.contains("aud is string"));
        assert!(!err.contains("oaiapp_other"));
        assert!(!err.contains("oaiapp_1"));
    }

    #[test]
    fn plan_claims_reject_missing_or_malformed_audience() {
        let mut claims = plan_claims_with_aud(serde_json::json!("oaiapp_1"));
        claims.as_object_mut().unwrap().remove("aud");
        let err = plan_claims_ok(&claims, "nonce", "oaiapp_1").unwrap_err();
        assert!(err.contains("aud is missing"));
        for aud in [
            serde_json::json!(null),
            serde_json::json!(7),
            serde_json::json!(true),
            serde_json::json!({"client": "oaiapp_1"}),
        ] {
            let claims = plan_claims_with_aud(aud);
            assert!(plan_claims_ok(&claims, "nonce", "oaiapp_1").is_err());
        }
    }

    #[test]
    fn a_responses_stream_collapses_to_the_completed_response() {
        let body = b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"Hi\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"output_text\":\"Hi\"}}\n\n";
        let value = collapse_responses_stream(body).unwrap();
        assert_eq!(value["id"], "resp_1");
    }
}
