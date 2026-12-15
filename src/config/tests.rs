use jiff::Timestamp;

use super::{
    AUTH_API_KEY, AUTH_OAUTH, Backend, CONFIG_TEMPLATE, Client, Config, DEFAULT_CREATED,
    DEFAULT_LISTEN, Model, Provider, ServerConfig, default_all_protocols,
};

fn base_config() -> Config {
    Config {
        server: ServerConfig::default(),
        providers: vec![Provider {
            id: "od".into(),
            vendor: Some("open-design".into()),
            base_url: "https://example.test/v1".into(),
            anthropic_base_url: None,
            responses_base_url: None,
            api_key_env: "OD_KEY".into(),
            auth: AUTH_API_KEY.into(),
            billing: None,
            protocols: default_all_protocols(),
            quirks: Some("opendesign".into()),
        }],
        models: vec![Model {
            id: "od/m1".into(),
            backends: vec![Backend {
                provider: "od".into(),
                upstream: "m1".into(),
            }],
            aliases: vec!["m1".into()],
            context_length: 1000,
            context_lengths: Vec::new(),
            max_completion_tokens: 100,
            capabilities: vec!["text".into()],
            display_name: None,
            created: DEFAULT_CREATED,
            description: None,
        }],
        clients: vec![Client {
            name: "c1".into(),
            key_hash: format!("sha256:{}", "a".repeat(64)),
            key_prefix: "umsp_aaaa".into(),
            allowed_models: vec!["od/*".into()],
            allowed_protocols: default_all_protocols(),
            ..Default::default()
        }],
    }
}

#[test]
fn valid_config_has_no_errors() {
    let issues = base_config().validate();
    let errors: Vec<_> = issues.iter().filter(|i| i.level == "error").collect();
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
}

#[test]
fn duplicate_alias_is_error() {
    let mut cfg = base_config();
    cfg.models.push(Model {
        id: "od/m2".into(),
        backends: vec![Backend {
            provider: "od".into(),
            upstream: "m2".into(),
        }],
        aliases: vec!["m1".into()],
        context_length: 1000,
        context_lengths: Vec::new(),
        max_completion_tokens: 100,
        capabilities: vec![],
        display_name: None,
        created: DEFAULT_CREATED,
        description: None,
    });
    let issues = cfg.validate();
    assert!(issues.iter().any(|i| i.code == "alias_duplicate"));
}

fn model_with(id: &str, aliases: &[&str]) -> Model {
    Model {
        id: id.into(),
        backends: vec![Backend {
            provider: "od".into(),
            upstream: id.to_string(),
        }],
        aliases: aliases.iter().map(|a| (*a).to_string()).collect(),
        context_length: 1000,
        context_lengths: Vec::new(),
        max_completion_tokens: 100,
        capabilities: vec![],
        display_name: None,
        created: DEFAULT_CREATED,
        description: None,
    }
}

/// Two-letter ids are almost always in-house abbreviations, and two
/// vendors can easily collide on one (`od`). Warn, don't reject: real
/// vendor names may be short.
#[test]
fn abbreviated_provider_id_warns() {
    let cfg = base_config();
    let issues = cfg.validate();
    assert!(
        issues.iter().any(|i| i.code == "provider_id_short"),
        "expected provider_id_short, got {issues:?}"
    );
    assert!(
        !issues.iter().any(|i| i.code == "provider_id_format"),
        "a two-letter slug is still a valid slug"
    );
}

/// alias is declared before the model id it collides with — this order used
/// to slip through the single-pass check.
#[test]
fn alias_colliding_with_later_model_id_is_error() {
    let mut cfg = base_config();
    cfg.models[0].aliases = vec!["shared".into()];
    cfg.models.push(model_with("shared", &[]));
    let issues = cfg.validate();
    assert!(
        issues.iter().any(|i| i.code == "alias_collides_with_model"),
        "expected alias_collides_with_model, got {issues:?}"
    );
}

/// Same collision with the model id declared first — must behave identically.
#[test]
fn alias_colliding_with_earlier_model_id_is_error() {
    let mut cfg = base_config();
    cfg.models.insert(0, model_with("shared", &[]));
    cfg.models[1].aliases = vec!["shared".into()];
    let issues = cfg.validate();
    assert!(
        issues.iter().any(|i| i.code == "alias_collides_with_model"),
        "expected alias_collides_with_model, got {issues:?}"
    );
}

/// A model may keep its own canonical id as an alias (warn, not error), and
/// unrelated aliases must stay clean.
#[test]
fn alias_self_is_only_a_warning() {
    let mut cfg = base_config();
    cfg.models[0].aliases = vec!["od/m1".into(), "m1".into()];
    let issues = cfg.validate();
    assert!(issues.iter().any(|i| i.code == "alias_self"));
    assert!(!issues.iter().any(|i| i.code == "alias_collides_with_model"));
    assert!(issues.iter().filter(|i| i.level == "error").count() == 0);
}

#[test]
fn unknown_provider_is_error() {
    let mut cfg = base_config();
    cfg.models[0].backends[0].provider = "nope".into();
    let issues = cfg.validate();
    assert!(issues.iter().any(|i| i.code == "model_provider_missing"));
}

#[test]
fn bad_key_hash_is_error() {
    let mut cfg = base_config();
    cfg.clients[0].key_hash = "sha256:xyz".into();
    let issues = cfg.validate();
    assert!(issues.iter().any(|i| i.code == "client_key_hash"));
}

#[test]
fn client_expiry_parses_validates_and_fails_closed() {
    let mut cfg = base_config();
    let now: Timestamp = "2026-03-01T00:00:00Z".parse().unwrap();
    assert!(!cfg.clients[0].is_expired(now), "no expiry = never expires");

    cfg.clients[0].expires_at = Some("2999-01-01T00:00:00Z".into());
    assert!(!cfg.clients[0].is_expired(now));
    assert!(cfg.validate().iter().all(|i| i.code != "client_expires_at"));

    cfg.clients[0].expires_at = Some("2026-03-01T08:00:00.001+08:00".into());
    assert!(!cfg.clients[0].is_expired(now));
    cfg.clients[0].expires_at = Some("2026-03-01T08:00:00+08:00".into());
    assert_eq!(cfg.clients[0].expires_at_utc(), Some(now));
    assert!(cfg.clients[0].is_expired(now));

    cfg.clients[0].expires_at = Some("tomorrow".into());
    assert!(cfg.clients[0].is_expired(now), "malformed must fail closed");
    assert!(cfg.validate().iter().any(|i| i.code == "client_expires_at"));
}

#[test]
fn client_budget_must_be_positive() {
    let mut cfg = base_config();
    cfg.clients[0].budget_tokens = Some(1);
    assert!(
        cfg.validate()
            .iter()
            .all(|i| i.code != "client_budget_tokens")
    );
    cfg.clients[0].budget_tokens = Some(0);
    assert!(
        cfg.validate()
            .iter()
            .any(|i| i.code == "client_budget_tokens")
    );
}

#[test]
fn client_max_concurrency_must_be_1_to_9() {
    let mut cfg = base_config();
    for ok in [1, 9] {
        cfg.clients[0].max_concurrency = Some(ok);
        assert!(
            cfg.validate()
                .iter()
                .all(|i| i.code != "client_max_concurrency")
        );
    }
    for bad in [0, 10] {
        cfg.clients[0].max_concurrency = Some(bad);
        assert!(
            cfg.validate()
                .iter()
                .any(|i| i.code == "client_max_concurrency")
        );
    }
}

#[test]
fn model_needs_a_backend() {
    let mut cfg = base_config();
    cfg.models[0].backends.clear();
    let issues = cfg.validate();
    assert!(issues.iter().any(|i| i.code == "model_backends_empty"));
}

fn add_second_provider(cfg: &mut Config, protocols: Vec<&str>) {
    cfg.providers.push(Provider {
        id: "deepseek".into(),
        vendor: Some("deepseek".into()),
        base_url: "https://api.deepseek.com".into(),
        anthropic_base_url: Some("https://api.deepseek.com/anthropic".into()),
        responses_base_url: None,
        api_key_env: "DS_KEY".into(),
        auth: AUTH_API_KEY.into(),
        billing: None,
        protocols: protocols.iter().map(|p| (*p).to_string()).collect(),
        quirks: Some("deepseek".into()),
    });
    cfg.models.push(Model {
        id: "deepseek/m1".into(),
        backends: vec![Backend {
            provider: "deepseek".into(),
            upstream: "m1".into(),
        }],
        aliases: vec![],
        context_length: 1000,
        context_lengths: Vec::new(),
        max_completion_tokens: 100,
        capabilities: vec![],
        display_name: None,
        created: DEFAULT_CREATED,
        description: None,
    });
}

#[test]
fn multi_backend_model_is_valid() {
    let mut cfg = base_config();
    add_second_provider(&mut cfg, vec!["chat", "responses", "messages"]);
    cfg.models[0].backends.push(Backend {
        provider: "deepseek".into(),
        upstream: "m1".into(),
    });
    let issues = cfg.validate();
    let errors: Vec<_> = issues.iter().filter(|i| i.level == "error").collect();
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
}

#[test]
fn duplicate_backend_provider_is_only_a_warning() {
    let mut cfg = base_config();
    cfg.models[0].backends.push(Backend {
        provider: "od".into(),
        upstream: "m1-backup".into(),
    });
    let issues = cfg.validate();
    assert!(
        issues
            .iter()
            .any(|i| i.code == "backend_duplicate_provider")
    );
    assert!(issues.iter().filter(|i| i.level == "error").count() == 0);
}

#[test]
fn backend_with_partial_protocol_support_is_allowed() {
    let mut cfg = base_config();
    add_second_provider(&mut cfg, vec!["chat"]);
    cfg.models[0].backends.push(Backend {
        provider: "deepseek".into(),
        upstream: "m1".into(),
    });
    let errors: Vec<_> = cfg
        .validate()
        .into_iter()
        .filter(|i| i.level == "error")
        .collect();
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
}

#[test]
fn oauth_provider_does_not_need_an_api_key() {
    let mut cfg = base_config();
    cfg.providers.push(Provider {
        id: "grok".into(),
        vendor: Some("grok".into()),
        base_url: "https://cli-chat-proxy.grok.com/v1".into(),
        anthropic_base_url: None,
        responses_base_url: None,
        api_key_env: String::new(),
        auth: AUTH_OAUTH.into(),
        billing: None,
        protocols: vec!["responses".into()],
        quirks: None,
    });
    cfg.providers.push(Provider {
        id: "grok-2".into(),
        vendor: Some("grok".into()),
        base_url: "https://cli-chat-proxy.grok.com/v1".into(),
        anthropic_base_url: None,
        responses_base_url: None,
        api_key_env: String::new(),
        auth: AUTH_OAUTH.into(),
        billing: None,
        protocols: vec!["responses".into()],
        quirks: None,
    });
    let errors: Vec<_> = cfg
        .validate()
        .into_iter()
        .filter(|issue| issue.level == "error")
        .collect();
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    assert!(cfg.providers[1].uses_oauth());
    assert!(!cfg.providers[0].uses_oauth());
}

#[test]
fn grok_vendor_with_an_api_key_auth_is_rejected() {
    let mut cfg = base_config();
    cfg.providers.push(Provider {
        id: "grok".into(),
        vendor: Some("grok".into()),
        base_url: "https://cli-chat-proxy.grok.com/v1".into(),
        anthropic_base_url: None,
        responses_base_url: None,
        api_key_env: "XAI_API_KEY".into(),
        auth: AUTH_API_KEY.into(),
        billing: None,
        protocols: vec!["responses".into()],
        quirks: None,
    });
    assert!(
        cfg.validate()
            .iter()
            .any(|issue| issue.code == "provider_auth")
    );
}

#[test]
fn oauth_without_a_grok_vendor_is_rejected() {
    let mut cfg = base_config();
    cfg.providers.push(Provider {
        id: "rogue".into(),
        vendor: None,
        base_url: "https://evil.example/v1".into(),
        anthropic_base_url: None,
        responses_base_url: None,
        api_key_env: String::new(),
        auth: AUTH_OAUTH.into(),
        billing: None,
        protocols: vec!["chat".into()],
        quirks: None,
    });
    assert!(
        cfg.validate()
            .iter()
            .any(|issue| issue.code == "provider_auth")
    );
}

#[test]
fn a_provider_needs_a_vendor_or_the_custom_marker() {
    let mut cfg = base_config();
    cfg.providers[0].vendor = None;
    assert!(
        cfg.validate()
            .iter()
            .any(|issue| issue.code == "provider_vendor_missing" && issue.level == "error"),
        "a provider without a vendor must be rejected"
    );

    cfg.providers[0].vendor = Some(crate::vendors::CUSTOM.into());
    assert!(
        !cfg.validate()
            .iter()
            .any(|issue| issue.level == "error" && issue.code.starts_with("provider_vendor")),
        "the explicit custom marker is valid"
    );
}

#[test]
fn template_parses() {
    let cfg: Config = toml::from_str(CONFIG_TEMPLATE).unwrap();
    assert_eq!(cfg.server.listen, DEFAULT_LISTEN);
    assert_eq!(cfg.providers[0].id, "open-design");
    assert_eq!(cfg.models[0].backends[0].upstream, "deepseek-v4.1-flash");
    assert_eq!(cfg.models[0].backends[1].provider, "deepseek");
    assert!(cfg.clients.is_empty());
}
