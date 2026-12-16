//! Per-provider Grok subscription sessions.
//!
//! Each oauth provider owns one file under `{config_dir}/sessions/<id>.json`
//! (mode 0600). Two `grok` providers never share a refresh token, so a refresh
//! on one account cannot sign the other out. The grant is the public Grok CLI
//! client against `auth.x.ai` (device code, then refresh). Inference uses the
//! access token plus the CLI proxy headers.

mod chatgpt;
mod oauth;
mod refresh;
mod storage;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use jiff::SignedDuration;
use serde::{Deserialize, Serialize};

pub(crate) use oauth::launch_browser;
use refresh::CachedSession;
pub(crate) use storage::{SessionFileLock, acquire_file_lock};
pub use storage::{remove_session, session_path, session_ready, write_session};

/// Public client id shipped with the Grok CLI. xAI rejects unregistered clients.
pub const GROK_CLIENT_ID: &str = "b1a00492-073a-47ea-816f-4c329264a828";
pub const GROK_ISSUER: &str = "https://auth.x.ai";
/// Scopes on a working Grok CLI session that can call the CLI chat proxy.
pub const GROK_SCOPES: &str = "openid profile email offline_access grok-cli:access api:access";
/// Tells `cli-chat-proxy` to validate the bearer as a CLI session token.
pub const CLI_TOKEN_AUTH: &str = "xai-grok-cli";
/// Grok CLI version sent to `cli-chat-proxy`. xAI rejects requests below its
/// current minimum (1.0.13 as of 2026-11-21) with HTTP 426.
pub const GROK_CLI_VERSION: &str = "1.0.46";

const DEVICE_PATH: &str = "/oauth2/device/code";
const TOKEN_PATH: &str = "/oauth2/token";
/// Refresh this long before the access token's expiry, matching the CLI.
const REFRESH_SKEW: SignedDuration = SignedDuration::from_mins(5);

#[derive(Debug)]
pub enum SessionError {
    Missing { provider: String },
    Refresh { provider: String, reason: String },
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SessionError::Missing { provider } => {
                write!(
                    f,
                    "provider '{provider}' has no oauth session; run `umsp login {provider}`"
                )
            }
            SessionError::Refresh { provider, reason } => {
                write!(
                    f,
                    "oauth refresh failed for provider '{provider}': {reason}"
                )
            }
        }
    }
}

#[derive(Debug, Clone)]
struct Endpoints {
    device_url: String,
    token_url: String,
    client_id: String,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Session {
    access_token: String,
    refresh_token: String,
    /// RFC3339 timestamp. A missing or unparseable value is treated as expired.
    expires_at: String,
    #[serde(default)]
    token_type: String,
    #[serde(default)]
    scope: String,
    /// Issued ChatGPT client id. Empty for a Grok device-code session, which
    /// keeps using the store's Grok client id.
    #[serde(default)]
    client_id: String,
    /// Token endpoint for this grant. Empty means the store default (Grok).
    #[serde(default)]
    token_url: String,
    /// OAuth resource indicator. Set for ChatGPT plan tokens.
    #[serde(default)]
    resource: String,
    /// Verified ChatGPT identity. Absent on legacy and Grok sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    subject: Option<String>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("access_token", &"<redacted>")
            .field("refresh_token", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .field("token_type", &self.token_type)
            .field("scope", &self.scope)
            .field("client_id", &"<redacted>")
            .finish()
    }
}

impl Session {
    fn expires_soon(&self) -> bool {
        crate::util::parse_rfc3339(&self.expires_at)
            .is_none_or(|when| when.duration_since(crate::util::now_utc()) <= REFRESH_SKEW)
    }
}

#[derive(Clone)]
pub struct SessionStore {
    inner: Arc<StoreInner>,
}

struct StoreInner {
    dir: PathBuf,
    http: reqwest::Client,
    endpoints: Endpoints,
    locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    cache: Mutex<HashMap<String, CachedSession>>,
}

impl SessionStore {
    pub fn new(dir: PathBuf, http: reqwest::Client) -> Self {
        Self::with_endpoints(
            dir,
            http,
            &format!("{GROK_ISSUER}{DEVICE_PATH}"),
            &format!("{GROK_ISSUER}{TOKEN_PATH}"),
            GROK_CLIENT_ID,
        )
    }

    pub fn with_endpoints(
        dir: PathBuf,
        http: reqwest::Client,
        device_url: &str,
        token_url: &str,
        client_id: &str,
    ) -> Self {
        Self {
            inner: Arc::new(StoreInner {
                dir,
                http,
                endpoints: Endpoints {
                    device_url: device_url.to_string(),
                    token_url: token_url.to_string(),
                    client_id: client_id.to_string(),
                },
                locks: Mutex::new(HashMap::new()),
                cache: Mutex::new(HashMap::new()),
            }),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.inner.dir
    }
}

pub fn is_cli_session_header(name: &str) -> bool {
    matches!(
        name,
        "x-xai-token-auth" | "x-grok-model-override" | "x-grok-client-version"
    )
}
