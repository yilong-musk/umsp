use std::collections::{BTreeSet, HashMap, HashSet};

use super::{AUTH_API_KEY, AUTH_OAUTH, CLIENT_PROTOCOLS, Config, Issue, UPSTREAM_PROTOCOLS};

/// Provider ids double as config keys and metrics labels, so they stay a
/// lowercase slug. The guidance is the full product name: abbreviations such
/// as `od` become ambiguous as soon as a second upstream shares the prefix.
fn is_provider_slug(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-')
}

fn err(code: &str, message: impl Into<String>) -> Issue {
    Issue {
        level: "error",
        code: code.to_string(),
        message: message.into(),
    }
}

fn warn(code: &str, message: impl Into<String>) -> Issue {
    Issue {
        level: "warning",
        code: code.to_string(),
        message: message.into(),
    }
}

impl Config {
    pub fn validate(&self) -> Vec<Issue> {
        let mut issues = Vec::new();

        if self.server.listen.parse::<std::net::SocketAddr>().is_err() {
            issues.push(err(
                "listen_invalid",
                format!(
                    "server.listen '{}' is not a valid host:port",
                    self.server.listen
                ),
            ));
        }
        if self.server.max_body_bytes == 0 {
            issues.push(err("max_body_invalid", "server.max_body_bytes must be > 0"));
        }
        for (name, invalid) in [
            ("max_response_bytes", self.server.max_response_bytes == 0),
            ("max_buffered_bytes", self.server.max_buffered_bytes == 0),
            ("body_read_timeout_s", self.server.body_read_timeout_s == 0),
            (
                "stream_write_timeout_s",
                self.server.stream_write_timeout_s == 0,
            ),
        ] {
            if invalid {
                issues.push(err(
                    "server_limit_invalid",
                    format!("server.{name} must be > 0"),
                ));
            }
        }
        if self.server.request_timeout_s == 0 {
            issues.push(err(
                "timeout_invalid",
                "server.request_timeout_s must be > 0",
            ));
        }
        if self.server.stream_idle_timeout_s == 0 {
            issues.push(err(
                "stream_idle_timeout_invalid",
                "server.stream_idle_timeout_s must be > 0",
            ));
        }
        if self.server.stream_header_timeout_s == 0 {
            issues.push(err(
                "stream_header_timeout_invalid",
                "server.stream_header_timeout_s must be > 0",
            ));
        }
        if self.server.stream_keepalive_s == 0 {
            issues.push(err(
                "stream_keepalive_invalid",
                "server.stream_keepalive_s must be > 0",
            ));
        }

        let mut provider_ids = BTreeSet::new();
        for p in &self.providers {
            if p.id.trim().is_empty() {
                issues.push(err("provider_id_empty", "provider id must not be empty"));
            } else if !is_provider_slug(&p.id) {
                issues.push(err(
                    "provider_id_format",
                    format!(
                        "provider id '{}' must be lowercase letters, digits, '.' or '-', and should be the full product name (e.g. 'open-design', not 'od')",
                        p.id
                    ),
                ));
            } else if p.id.chars().count() <= 2 {
                issues.push(warn(
                    "provider_id_short",
                    format!(
                        "provider id '{}' looks like an abbreviation; use the full product name (e.g. 'open-design')",
                        p.id
                    ),
                ));
            }
            if !provider_ids.insert(p.id.clone()) {
                issues.push(err(
                    "provider_duplicate",
                    format!("duplicate provider id '{}'", p.id),
                ));
            }
            match p.vendor.as_deref() {
                Some(crate::vendors::CUSTOM) => {}
                Some(vendor) => {
                    if crate::vendors::find(vendor).is_none() {
                        issues.push(err(
                            "provider_vendor_unknown",
                            format!(
                                "provider '{}' uses unknown vendor '{}'; run `umsp vendor list`",
                                p.id, vendor
                            ),
                        ));
                    }
                }
                None => issues.push(err(
                    "provider_vendor_missing",
                    format!(
                        "provider '{}' has no vendor; add it with `umsp provider add --vendor <id>` or `--base-url <url>`",
                        p.id
                    ),
                )),
            }
            if !(p.base_url.starts_with("http://") || p.base_url.starts_with("https://")) {
                issues.push(err(
                    "provider_base_url",
                    format!(
                        "provider '{}' base_url must start with http:// or https://",
                        p.id
                    ),
                ));
            }
            if let Some(responses) = &p.responses_base_url
                && !(responses.starts_with("http://") || responses.starts_with("https://"))
            {
                issues.push(err(
                    "provider_responses_base_url",
                    format!(
                        "provider '{}' responses_base_url must start with http:// or https://",
                        p.id
                    ),
                ));
            }
            if p.auth != AUTH_API_KEY && p.auth != AUTH_OAUTH {
                issues.push(err(
                    "provider_auth",
                    format!(
                        "provider '{}' auth must be \"{}\" or \"{}\"",
                        p.id, AUTH_API_KEY, AUTH_OAUTH
                    ),
                ));
            }
            let vendor_spec = p.vendor.as_deref().and_then(crate::vendors::find);
            let vendor_requires_oauth = vendor_spec.is_some_and(|v| v.auth == AUTH_OAUTH);
            if vendor_requires_oauth && !p.uses_oauth() {
                issues.push(err(
                    "provider_auth",
                    format!(
                        "provider '{}' uses vendor {} and needs auth = \"oauth\"",
                        p.id,
                        p.vendor.as_deref().unwrap_or("oauth")
                    ),
                ));
            }
            if p.uses_oauth() && !vendor_requires_oauth {
                let oauth_vendors: Vec<&str> = crate::vendors::VENDORS
                    .iter()
                    .filter(|v| v.auth == AUTH_OAUTH)
                    .map(|v| v.id)
                    .collect();
                issues.push(err(
                    "provider_auth",
                    format!(
                        "provider '{}' auth = \"oauth\" is only valid for vendor {}",
                        p.id,
                        oauth_vendors.join(" or ")
                    ),
                ));
            }
            if p.uses_oauth() {
                if !p.api_key_env.trim().is_empty() {
                    issues.push(warn(
                        "provider_api_key_env",
                        format!(
                            "provider '{}' auth is oauth; api_key_env is ignored (run `umsp login {}`)",
                            p.id, p.id
                        ),
                    ));
                }
            } else if p.api_key_env.trim().is_empty() {
                issues.push(err(
                    "provider_api_key_env",
                    format!("provider '{}' needs api_key_env", p.id),
                ));
            }
            if p.protocols.is_empty() {
                issues.push(err(
                    "provider_protocols",
                    format!("provider '{}' supports no protocols", p.id),
                ));
            }
            for proto in &p.protocols {
                if !UPSTREAM_PROTOCOLS.contains(&proto.as_str()) {
                    issues.push(err(
                        "provider_protocol_unknown",
                        format!("provider '{}' has unknown protocol '{proto}'", p.id),
                    ));
                }
            }
            if let Some(q) = &p.quirks
                && !["opendesign", "deepseek", "none"].contains(&q.as_str())
            {
                issues.push(warn(
                    "provider_quirks_unknown",
                    format!("provider '{}' has unknown quirks '{q}'", p.id),
                ));
            }
        }

        let mut model_ids: HashSet<&str> = HashSet::new();
        for m in &self.models {
            if m.id.trim().is_empty() {
                issues.push(err("model_id_empty", "model id must not be empty"));
            }
            if !model_ids.insert(m.id.as_str()) {
                issues.push(err(
                    "model_duplicate",
                    format!("duplicate model id '{}'", m.id),
                ));
            }
            if m.backends.is_empty() {
                issues.push(err(
                    "model_backends_empty",
                    format!("model '{}' needs at least one backend", m.id),
                ));
            }
            let mut seen_providers = BTreeSet::new();
            let mut seen_routes = BTreeSet::new();
            for b in &m.backends {
                if !provider_ids.contains(&b.provider) {
                    issues.push(err(
                        "model_provider_missing",
                        format!(
                            "model '{}' references unknown provider '{}'",
                            m.id, b.provider
                        ),
                    ));
                }
                if b.upstream.trim().is_empty() {
                    issues.push(err(
                        "model_upstream_empty",
                        format!("model '{}' has a backend without upstream id", m.id),
                    ));
                }
                if !seen_providers.insert(b.provider.as_str()) {
                    issues.push(warn(
                        "backend_duplicate_provider",
                        format!(
                            "model '{}' lists provider '{}' twice; the later backend only runs after the first one fails",
                            m.id, b.provider
                        ),
                    ));
                }
                if !seen_routes.insert((b.provider.as_str(), b.upstream.as_str())) {
                    issues.push(warn(
                        "backend_duplicate",
                        format!(
                            "model '{}' repeats the backend '{}:{}'",
                            m.id, b.provider, b.upstream
                        ),
                    ));
                }
            }
            if m.context_length == 0 {
                issues.push(warn(
                    "model_context_length_missing",
                    format!("model '{}' has no context_length", m.id),
                ));
            }
            if m.max_completion_tokens == 0 {
                issues.push(warn(
                    "model_max_completion_missing",
                    format!("model '{}' has no max_completion_tokens", m.id),
                ));
            }
        }

        // Second pass: aliases are checked only once every model id is known,
        // so an alias declared before the model it collides with is still caught.
        let mut alias_owner: HashMap<&str, &str> = HashMap::new();
        for m in &self.models {
            for alias in &m.aliases {
                if alias == &m.id {
                    issues.push(warn(
                        "alias_self",
                        format!("model '{}' lists its own id as alias", m.id),
                    ));
                    continue;
                }
                if model_ids.contains(alias.as_str()) {
                    issues.push(err(
                        "alias_collides_with_model",
                        format!(
                            "alias '{alias}' of model '{}' collides with a model id",
                            m.id
                        ),
                    ));
                }
                if let Some(owner) = alias_owner.insert(alias.as_str(), m.id.as_str())
                    && owner != m.id
                {
                    issues.push(err(
                        "alias_duplicate",
                        format!("alias '{alias}' is used by both '{owner}' and '{}'", m.id),
                    ));
                }
            }
        }

        let mut client_names = BTreeSet::new();
        for c in &self.clients {
            if c.name.trim().is_empty() {
                issues.push(err("client_name_empty", "client name must not be empty"));
            }
            if !client_names.insert(c.name.clone()) {
                issues.push(err(
                    "client_duplicate",
                    format!("duplicate client name '{}'", c.name),
                ));
            }
            if !valid_key_hash(&c.key_hash) {
                issues.push(err(
                    "client_key_hash",
                    format!(
                        "client '{}' key_hash must look like 'sha256:<64 hex chars>'",
                        c.name
                    ),
                ));
            }
            for proto in &c.allowed_protocols {
                if !CLIENT_PROTOCOLS.contains(&proto.as_str()) {
                    issues.push(err(
                        "client_protocol_unknown",
                        format!("client '{}' has unknown protocol '{proto}'", c.name),
                    ));
                }
            }
            if let Some(raw) = &c.expires_at
                && c.expires_at_utc().is_none()
            {
                issues.push(err(
                    "client_expires_at",
                    format!(
                        "client '{}' expires_at must be an RFC3339 timestamp, got '{raw}'",
                        c.name
                    ),
                ));
            }
            if let Some(limit) = c.max_concurrency
                && !crate::limits::MAX_CONCURRENCY_RANGE.contains(&limit)
            {
                issues.push(err(
                    "client_max_concurrency",
                    format!(
                        "client '{}' max_concurrency must be between 1 and 9, got {limit}",
                        c.name
                    ),
                ));
            }
            if c.budget_tokens == Some(0) {
                issues.push(err(
                    "client_budget_tokens",
                    format!(
                        "client '{}' budget_tokens must be positive (omit it for no budget)",
                        c.name
                    ),
                ));
            }
        }

        if self.providers.is_empty() {
            issues.push(warn(
                "no_providers",
                "no providers configured; add one with `umsp provider add`",
            ));
        }
        if self.models.is_empty() {
            issues.push(warn(
                "no_models",
                "no models configured; add one with `umsp model add`",
            ));
        }
        if self.clients.is_empty() {
            issues.push(warn(
                "no_clients",
                "no clients configured; every request will be rejected with 401 until `umsp client add`",
            ));
        }

        issues
    }
}

pub fn valid_key_hash(hash: &str) -> bool {
    match hash.strip_prefix("sha256:") {
        Some(hex) => hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()),
        None => false,
    }
}
