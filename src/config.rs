//! Configuration model: `~/.config/umsp/config.toml`.

mod loading;
mod templates;
mod validation;

#[cfg(test)]
mod tests;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

pub use loading::{default_config_path, default_env_path, default_state_dir, sessions_dir};
pub use templates::{CONFIG_TEMPLATE, ENV_TEMPLATE};
pub use validation::valid_key_hash;

pub const DEFAULT_LISTEN: &str = "127.0.0.1:3460";
pub const DEFAULT_MAX_BODY_BYTES: usize = 52_428_800; // 50 MiB
pub const DEFAULT_REQUEST_TIMEOUT_S: u64 = 600;
pub const DEFAULT_STREAM_IDLE_TIMEOUT_S: u64 = 300;
pub const DEFAULT_STREAM_HEADER_TIMEOUT_S: u64 = 300;
pub const DEFAULT_STREAM_KEEPALIVE_S: u64 = 15;
pub const DEFAULT_LOG_RETENTION_DAYS: u32 = 30;
pub const DEFAULT_CREATED: i64 = 1_789_026_056;
/// Default protocols a client may call. `pi` stays opt-in: new keys get these
/// three and must be granted `pi` explicitly.
pub const PROTOCOLS: [&str; 3] = ["chat", "responses", "messages"];
/// Every protocol a client key may be granted. New keys default to
/// [`PROTOCOLS`], so `pi` stays opt-in.
pub const CLIENT_PROTOCOLS: [&str; 4] = ["chat", "responses", "messages", "pi"];
/// Protocols a provider may be called with. Includes the upstream-only
/// `pi` format used by Pi-native gateways such as Radius.
pub const UPSTREAM_PROTOCOLS: [&str; 4] = ["chat", "responses", "messages", "pi"];

fn default_listen() -> String {
    DEFAULT_LISTEN.to_string()
}

fn default_max_body_bytes() -> usize {
    DEFAULT_MAX_BODY_BYTES
}

fn default_max_response_bytes() -> usize {
    16 * 1024 * 1024
}

fn default_max_buffered_bytes() -> usize {
    128 * 1024 * 1024
}

fn default_body_read_timeout_s() -> u64 {
    60
}

fn default_stream_write_timeout_s() -> u64 {
    30
}

fn default_request_timeout_s() -> u64 {
    DEFAULT_REQUEST_TIMEOUT_S
}

fn default_stream_idle_timeout_s() -> u64 {
    DEFAULT_STREAM_IDLE_TIMEOUT_S
}

fn default_stream_header_timeout_s() -> u64 {
    DEFAULT_STREAM_HEADER_TIMEOUT_S
}

fn default_stream_keepalive_s() -> u64 {
    DEFAULT_STREAM_KEEPALIVE_S
}

fn default_state_dir_str() -> String {
    default_state_dir().to_string_lossy().to_string()
}

fn default_true() -> bool {
    true
}

fn default_log_retention_days() -> u32 {
    DEFAULT_LOG_RETENTION_DAYS
}

fn default_created() -> i64 {
    DEFAULT_CREATED
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Config {
    #[serde(default)]
    pub server: ServerConfig,
    #[serde(default)]
    pub providers: Vec<Provider>,
    #[serde(default)]
    pub models: Vec<Model>,
    #[serde(default)]
    pub clients: Vec<Client>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ServerConfig {
    #[serde(default = "default_listen")]
    pub listen: String,
    #[serde(default = "default_max_body_bytes")]
    pub max_body_bytes: usize,
    #[serde(default = "default_max_response_bytes")]
    pub max_response_bytes: usize,
    #[serde(default = "default_max_buffered_bytes")]
    pub max_buffered_bytes: usize,
    #[serde(default = "default_body_read_timeout_s")]
    pub body_read_timeout_s: u64,
    #[serde(default = "default_stream_write_timeout_s")]
    pub stream_write_timeout_s: u64,
    #[serde(default = "default_request_timeout_s")]
    pub request_timeout_s: u64,
    #[serde(default = "default_stream_idle_timeout_s")]
    pub stream_idle_timeout_s: u64,
    #[serde(default = "default_stream_header_timeout_s")]
    pub stream_header_timeout_s: u64,
    #[serde(default = "default_stream_keepalive_s")]
    pub stream_keepalive_s: u64,
    #[serde(default = "default_state_dir_str")]
    pub state_dir: String,
    #[serde(default = "default_true")]
    pub responses_emit_event_lines: bool,
    #[serde(default = "default_log_retention_days")]
    pub log_retention_days: u32,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            listen: default_listen(),
            max_body_bytes: default_max_body_bytes(),
            max_response_bytes: default_max_response_bytes(),
            max_buffered_bytes: default_max_buffered_bytes(),
            body_read_timeout_s: default_body_read_timeout_s(),
            stream_write_timeout_s: default_stream_write_timeout_s(),
            request_timeout_s: default_request_timeout_s(),
            stream_idle_timeout_s: default_stream_idle_timeout_s(),
            stream_header_timeout_s: default_stream_header_timeout_s(),
            stream_keepalive_s: default_stream_keepalive_s(),
            state_dir: default_state_dir_str(),
            responses_emit_event_lines: true,
            log_retention_days: default_log_retention_days(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Provider {
    pub id: String,
    /// Built-in vendor this instance was created from (`umsp vendor list`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    pub base_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anthropic_base_url: Option<String>,
    /// Separate OpenAI Responses endpoint, when the vendor documents one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub responses_base_url: Option<String>,
    /// Env variable holding the upstream key. Empty when `auth` is `oauth`.
    #[serde(default)]
    pub api_key_env: String,
    /// `api_key` (env file) or `oauth` (one Grok subscription session per provider).
    #[serde(default = "default_auth")]
    pub auth: String,
    /// Optional billing-class override. `None` inherits the built-in vendor's
    /// class; custom endpoints default to metered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing: Option<crate::vendors::Billing>,
    #[serde(default = "default_all_protocols")]
    pub protocols: Vec<String>,
    #[serde(default)]
    pub quirks: Option<String>,
}

fn default_all_protocols() -> Vec<String> {
    PROTOCOLS.iter().map(|s| s.to_string()).collect()
}

fn default_auth() -> String {
    "api_key".to_string()
}

pub const AUTH_API_KEY: &str = "api_key";
pub const AUTH_OAUTH: &str = "oauth";

impl Provider {
    pub fn supports(&self, protocol: &str) -> bool {
        self.protocols.iter().any(|p| p == protocol)
    }

    /// Grok subscription session, stored per provider id. Not an env API key.
    pub fn uses_oauth(&self) -> bool {
        self.auth == AUTH_OAUTH
    }

    /// Billing class used by the routing policy. An explicit override wins;
    /// otherwise the built-in vendor decides. Custom and unknown vendors are
    /// metered.
    pub fn billing(&self) -> crate::vendors::Billing {
        self.billing.unwrap_or_else(|| {
            self.vendor
                .as_deref()
                .map(crate::vendors::billing)
                .unwrap_or(crate::vendors::Billing::Metered)
        })
    }

    /// Whether `POST /v1/messages/count_tokens` can be proxied to this provider.
    ///
    /// OpenDesign answers 404 on it (the gateway turns that into a
    /// protocol-native 501); DeepSeek's Anthropic-compatible endpoint
    /// implements it. The capability rides the quirks tag because it
    /// is a provider behaviour, not a per-request setting.
    pub fn supports_count_tokens(&self) -> bool {
        self.quirks.as_deref() == Some("deepseek") && self.anthropic_base_url.is_some()
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Model {
    pub id: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub context_length: u64,
    /// Every context tier an upstream published, ascending and without duplicates.
    /// `context_length` is the largest of these when more than one is present,
    /// so a caller that reads only one number can use the full window.
    #[serde(default)]
    pub context_lengths: Vec<u64>,
    #[serde(default)]
    pub max_completion_tokens: u64,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default = "default_created")]
    pub created: i64,
    /// Upstream backends that can serve this model. Configuration order is the
    /// tie-break after usage and balance. A model is one logical entry for
    /// clients; providers are an implementation detail.
    #[serde(default)]
    pub backends: Vec<Backend>,
    #[serde(default)]
    pub description: Option<String>,
}

/// One way to serve a model: a provider plus that provider's upstream id.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Backend {
    pub provider: String,
    pub upstream: String,
}

impl Model {
    pub fn display_name(&self) -> String {
        self.display_name.clone().unwrap_or_else(|| self.id.clone())
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Client {
    pub name: String,
    #[serde(default)]
    pub key_hash: String,
    #[serde(default)]
    pub key_prefix: String,
    #[serde(default)]
    pub allowed_models: Vec<String>,
    #[serde(default = "default_all_protocols")]
    pub allowed_protocols: Vec<String>,
    /// RFC3339 instant from which the key is rejected. Absent: never expires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    /// Model calls this client may have in flight at once. Absent: unlimited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrency: Option<u32>,
    /// Total tokens this client may consume (never resets). Absent: unlimited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_tokens: Option<u64>,
}

impl Client {
    /// Parsed `expires_at`. `None` when unset or malformed (`validate`
    /// reports the malformed case).
    pub fn expires_at_utc(&self) -> Option<Timestamp> {
        crate::util::parse_rfc3339(self.expires_at.as_deref()?.trim())
    }

    /// True once `now` reaches `expires_at`. A malformed value counts as
    /// expired: an unreadable limit must fail closed, not open.
    pub fn is_expired(&self, now: Timestamp) -> bool {
        self.expires_at.is_some() && self.expires_at_utc().is_none_or(|at| now >= at)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Issue {
    pub level: &'static str,
    pub code: String,
    pub message: String,
}

impl Config {
    pub fn provider(&self, id: &str) -> Option<&Provider> {
        self.providers.iter().find(|p| p.id == id)
    }

    pub fn model(&self, id: &str) -> Option<&Model> {
        self.models.iter().find(|m| m.id == id)
    }

    pub fn client(&self, name: &str) -> Option<&Client> {
        self.clients.iter().find(|c| c.name == name)
    }
}
