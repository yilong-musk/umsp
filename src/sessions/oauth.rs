use std::time::Duration;

use serde_json::Value;

use crate::error::{Result, UmspError};

use super::{GROK_SCOPES, Session, SessionError, SessionStore, session_path};

const DEFAULT_EXPIRES_IN: u64 = 6 * 60 * 60;

impl SessionStore {
    /// Device-code login. Progress (URL and user code) goes to stderr so
    /// `--json` keeps stdout to a single result line. The browser is opened
    /// only when `open_browser` is set.
    pub async fn login(&self, provider_id: &str, open_browser: bool) -> Result<()> {
        let path = session_path(&self.inner.dir, provider_id)?;
        let endpoints = &self.inner.endpoints;
        let form = form_encode(&[
            ("client_id", endpoints.client_id.as_str()),
            ("scope", GROK_SCOPES),
        ]);
        let started = self
            .post_form(&endpoints.device_url, &form)
            .await
            .map_err(|reason| {
                UmspError::network(format!(
                    "device authorization for provider '{provider_id}' failed: {reason}"
                ))
            })?;
        let device_code = json_str(&started, "device_code").ok_or_else(|| {
            UmspError::upstream(
                "oauth_device_code",
                format!("provider '{provider_id}' device authorization returned no device_code"),
            )
        })?;
        let user_code = json_str(&started, "user_code").unwrap_or_default();
        let verification_uri = json_str(&started, "verification_uri").unwrap_or_default();
        let complete = json_str(&started, "verification_uri_complete");
        let open_url = complete
            .clone()
            .filter(|url| !url.is_empty())
            .unwrap_or_else(|| verification_uri.clone());
        let interval = json_u64(&started, "interval").unwrap_or(5).clamp(1, 30);
        let expires_in = json_u64(&started, "expires_in").unwrap_or(600);
        let deadline = std::time::Instant::now()
            .checked_add(Duration::from_secs(expires_in))
            .ok_or_else(|| {
                UmspError::upstream("oauth_device_code", "invalid device authorization lifetime")
            })?;
        eprintln!("Sign in provider '{provider_id}' with the Grok subscription.");
        if !open_url.is_empty() {
            eprintln!("Open: {open_url}");
        } else if !verification_uri.is_empty() {
            eprintln!("Open: {verification_uri}");
        }
        if !user_code.is_empty() {
            eprintln!("Code: {user_code}");
        }
        if open_browser && !open_url.is_empty() {
            launch_browser(&open_url);
        }
        eprintln!("Waiting for approval...");

        let mut wait = interval;
        loop {
            if std::time::Instant::now() >= deadline {
                return Err(UmspError::upstream(
                    "oauth_expired",
                    format!(
                        "device code for provider '{provider_id}' expired; run `umsp login {provider_id}` again"
                    ),
                ));
            }
            tokio::time::sleep(Duration::from_secs(wait)).await;
            let form = form_encode(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("device_code", device_code.as_str()),
                ("client_id", endpoints.client_id.as_str()),
            ]);
            let token = match self.post_form(&endpoints.token_url, &form).await {
                Ok(value) => value,
                Err(reason) => {
                    return Err(UmspError::network(format!(
                        "device token poll for provider '{provider_id}' failed: {reason}"
                    )));
                }
            };
            if let Some(session) = session_from_token(&token, None) {
                self.write(&path, &session)?;
                return Ok(());
            }
            let error = json_str(&token, "error").unwrap_or_else(|| "unknown_error".into());
            match error.as_str() {
                "authorization_pending" => {}
                "slow_down" => wait = (wait + 5).min(30),
                "access_denied" => {
                    return Err(UmspError::upstream(
                        "oauth_denied",
                        format!("authorization denied for provider '{provider_id}'"),
                    ));
                }
                "expired_token" => {
                    return Err(UmspError::upstream(
                        "oauth_expired",
                        format!(
                            "device code for provider '{provider_id}' expired; run `umsp login {provider_id}` again"
                        ),
                    ));
                }
                other => {
                    return Err(UmspError::upstream(
                        "oauth_token",
                        format!("oauth token endpoint rejected provider '{provider_id}': {other}"),
                    ));
                }
            }
        }
    }

    pub(super) async fn exchange_refresh(
        &self,
        provider_id: &str,
        session: &Session,
    ) -> std::result::Result<Session, SessionError> {
        let client_id = if session.client_id.is_empty() {
            self.inner.endpoints.client_id.clone()
        } else {
            session.client_id.clone()
        };
        let token_url = if session.token_url.is_empty() {
            self.inner.endpoints.token_url.clone()
        } else {
            session.token_url.clone()
        };
        let mut pairs = vec![
            ("grant_type".to_string(), "refresh_token".to_string()),
            ("refresh_token".to_string(), session.refresh_token.clone()),
            ("client_id".to_string(), client_id),
        ];
        if !session.resource.is_empty() {
            pairs.push(("resource".to_string(), session.resource.clone()));
        }
        let form = pairs
            .iter()
            .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
            .collect::<Vec<_>>()
            .join("&");
        let value =
            self.post_form(&token_url, &form)
                .await
                .map_err(|reason| SessionError::Refresh {
                    provider: provider_id.to_string(),
                    reason,
                })?;
        if let Some(mut fresh) = session_from_token(&value, Some(session)) {
            if fresh.refresh_token.is_empty() {
                fresh.refresh_token = session.refresh_token.clone();
            }
            return Ok(fresh);
        }
        let reason = json_str(&value, "error").unwrap_or_else(|| "invalid_grant".into());
        Err(SessionError::Refresh {
            provider: provider_id.to_string(),
            reason,
        })
    }

    async fn post_form(&self, url: &str, form: &str) -> std::result::Result<Value, String> {
        let response = self
            .inner
            .http
            .post(url)
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .header(reqwest::header::ACCEPT, "application/json")
            .body(form.to_string())
            .send()
            .await
            .map_err(|err| format!("request failed: {err}"))?;
        let status = response.status();
        let bytes = response
            .bytes()
            .await
            .map_err(|err| format!("cannot read response: {err}"))?;
        serde_json::from_slice::<Value>(&bytes).map_err(|_| {
            format!(
                "token endpoint returned http {} with a non-json body",
                status.as_u16()
            )
        })
    }

    pub(crate) async fn post_form_public(
        &self,
        url: &str,
        form: &str,
    ) -> std::result::Result<Value, String> {
        self.post_form(url, form).await
    }

    pub(crate) fn save_chatgpt(
        &self,
        provider_id: &str,
        token: &Value,
        client_id: &str,
    ) -> Result<()> {
        let mut session = session_from_token(token, None).ok_or_else(|| {
            UmspError::upstream(
                "oauth_token",
                format!("chatgpt token response for provider '{provider_id}' had no tokens"),
            )
        })?;
        session.client_id = client_id.to_string();
        session.token_url = crate::chatgpt_oauth::TOKEN_URL.to_string();
        session.resource = crate::chatgpt_oauth::RESOURCE.to_string();
        let path = session_path(&self.inner.dir, provider_id)?;
        self.write(&path, &session)
    }

    pub async fn login_chatgpt(&self, provider_id: &str, open_browser: bool) -> Result<()> {
        crate::chatgpt_oauth::login(self, provider_id, open_browser).await
    }
}

fn session_from_token(value: &Value, previous: Option<&Session>) -> Option<Session> {
    let access_token = json_str(value, "access_token")?;
    if access_token.is_empty() {
        return None;
    }
    let refresh_token = json_str(value, "refresh_token")
        .filter(|token| !token.is_empty())
        .or_else(|| previous.map(|session| session.refresh_token.clone()))
        .unwrap_or_default();
    if refresh_token.is_empty() {
        return None;
    }
    let expires_in = json_u64(value, "expires_in").unwrap_or(DEFAULT_EXPIRES_IN);
    let expires_at = crate::util::now_utc()
        .checked_add(Duration::from_secs(expires_in))
        .ok()?;
    Some(Session {
        access_token,
        refresh_token,
        expires_at: crate::util::utc_seconds(expires_at),
        token_type: json_str(value, "token_type").unwrap_or_else(|| "Bearer".into()),
        scope: json_str(value, "scope")
            .or_else(|| previous.map(|session| session.scope.clone()))
            .unwrap_or_default(),
        client_id: previous
            .map(|session| session.client_id.clone())
            .unwrap_or_default(),
        token_url: previous
            .map(|session| session.token_url.clone())
            .unwrap_or_default(),
        resource: previous
            .map(|session| session.resource.clone())
            .unwrap_or_default(),
    })
}

fn json_str(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_string)
}

fn json_u64(value: &Value, key: &str) -> Option<u64> {
    value.get(key).and_then(Value::as_u64)
}

fn form_encode(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
        .collect::<Vec<_>>()
        .join("&")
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

pub(crate) fn launch_browser(url: &str) {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return;
    }
    let _ = std::process::Command::new("xdg-open")
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

#[cfg(test)]
mod tests {
    use super::{form_encode, session_from_token};
    use crate::sessions::GROK_CLIENT_ID;

    #[test]
    fn token_lifetime_must_fit_a_timestamp() {
        let mut token = serde_json::json!({
            "access_token": "access",
            "refresh_token": "refresh",
            "expires_in": u64::MAX
        });
        assert!(session_from_token(&token, None).is_none());
        token["expires_in"] = 3600.into();
        assert!(!session_from_token(&token, None).unwrap().expires_soon());
    }

    #[test]
    fn form_encoding_escapes_refresh_tokens() {
        let body = form_encode(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", "a b+c/d"),
            ("client_id", GROK_CLIENT_ID),
        ]);
        assert!(body.contains("grant_type=refresh_token"));
        assert!(body.contains("refresh_token=a%20b%2Bc%2Fd"));
        assert!(!body.contains("a b+c/d"));
    }
}
