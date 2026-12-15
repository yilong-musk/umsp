use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::adapter::{self, HealthPoller};
use crate::circuit::CircuitState;
use crate::config::{Config, Provider};
use crate::grok_billing;
use crate::health::{self, Balance};
use crate::upstream;

use super::client::{ChatOutcome, ProxyError};
use super::failover::{AttemptTarget, note_circuit_error, note_circuit_result};
use super::log::plog_health;
use super::state::AppState;

pub(super) async fn probe_provider(state: &AppState, provider: &Provider) -> Value {
    probe_provider_with_timeout(state, provider, PROBE_TIMEOUT).await
}

pub(super) async fn probe_provider_with_timeout(
    state: &AppState,
    provider: &Provider,
    timeout: Duration,
) -> Value {
    if let Some(cached) = state.probe_cached(&provider.id, Duration::from_secs(30)) {
        return cached;
    }
    // Balance-backed providers: check the balance first — an empty account is a
    // definitive answer and must not burn a token.
    let mut balance_info: Option<Balance> = None;
    if adapter::for_provider(provider).health_poller() == HealthPoller::DeepSeekBalance {
        match deepseek_balance(state, provider).await {
            Ok(balance) => {
                state.note_provider_balance(&provider.id, &balance);
                if !balance.is_available {
                    let value = json!({
                        "status": "degraded",
                        "error": "insufficient_balance",
                        "balance": balance.to_json(),
                    });
                    state.probe_store(&provider.id, value.clone());
                    return value;
                }
                balance_info = Some(balance);
            }
            Err(err) => {
                let value = json!({"status": "error", "error": err});
                state.probe_store(&provider.id, value.clone());
                return value;
            }
        }
    }
    let Some(target) = probe_target(state, provider) else {
        return json!({"status": "unknown", "error": "no probeable model for provider"});
    };
    let started = Instant::now();
    let outcome = probe_inference(state, &target, timeout).await;
    let mut value = match outcome {
        Ok(outcome) => {
            state.note_health(&provider.id, outcome.status, outcome.duration_ms, None);
            if (200..300).contains(&outcome.status) {
                json!({"status": "ok", "latency_ms": outcome.duration_ms})
            } else {
                json!({"status": "degraded", "http_status": outcome.status, "latency_ms": outcome.duration_ms})
            }
        }
        Err(err @ (ProxyError::Capacity | ProxyError::ResponseTooLarge)) => {
            return json!({"status":"error","error":err.code()});
        }
        Err(err) => {
            let latency = started.elapsed().as_millis() as u64;
            state.note_health(&provider.id, None, latency, Some(err.code().to_string()));
            json!({"status": "error", "error": err.code(), "latency_ms": latency})
        }
    };
    if let Some(balance) = balance_info {
        value["balance"] = balance.to_json();
    }
    state.probe_store(&provider.id, value.clone());
    value
}

fn probe_target(state: &AppState, provider: &Provider) -> Option<AttemptTarget> {
    let rt = state.runtime();
    for model in rt.models.iter() {
        for backend in model.backends.iter().filter(|b| b.provider == provider.id) {
            let protocols = crate::catalog::protocols_for(
                &rt.catalog,
                &provider.id,
                &backend.upstream,
                &provider.protocols,
            );
            if let Some(protocol) = crate::config::UPSTREAM_PROTOCOLS
                .into_iter()
                .find(|p| protocols.iter().any(|item| item == p))
            {
                return Some(AttemptTarget {
                    model: model.clone(),
                    provider: provider.clone(),
                    upstream: backend.upstream.clone(),
                    upstream_protocol: protocol.into(),
                });
            }
        }
    }
    None
}

async fn probe_inference(
    state: &AppState,
    target: &AttemptTarget,
    timeout: Duration,
) -> std::result::Result<ChatOutcome, ProxyError> {
    let up = state.upstream();
    let call = up.probe(
        &target.provider,
        &target.upstream,
        &target.upstream_protocol,
    );
    tokio::time::timeout(timeout, call)
        .await
        .unwrap_or_else(|_| Err(ProxyError::Timeout("health probe timed out".into())))
}

pub(super) const BALANCE_INTERVAL: Duration = Duration::from_secs(300);
/// How often each provider's model list is re-read. A failed read keeps the
/// previous list. `umsp catalog refresh` reads immediately and resets this clock.
pub(super) const CATALOG_INTERVAL: Duration = Duration::from_secs(12 * 60 * 60);
/// Grok billing is free; poll it often enough to keep the 5-minute snapshot fresh.
pub(super) const GROK_USAGE_INTERVAL: Duration = Duration::from_secs(240);
/// Coding-plan quota endpoints are free; keep them inside the 5-minute TTL.
pub(super) const SUBSCRIPTION_USAGE_INTERVAL: Duration = Duration::from_secs(240);
/// How often the health task looks at the circuits at all.
pub(super) const HEALTH_TICK: Duration = Duration::from_secs(60);
/// Per-provider bound for inference health probes (`/healthz?probe=1` and
/// background circuit recovery), well below `request_timeout_s` (600s).
pub(super) const PROBE_TIMEOUT: Duration = Duration::from_secs(15);

pub(super) async fn deepseek_balance(
    state: &AppState,
    provider: &Provider,
) -> std::result::Result<Balance, String> {
    let rt = state.runtime();
    let key = rt
        .env
        .get(&provider.api_key_env)
        .ok_or_else(|| format!("missing {}", provider.api_key_env))?;
    health::fetch_balance(&rt.http, provider, &key).await
}

pub(super) fn balance_upstream(cfg: &Config, provider_id: &str) -> String {
    cfg.models
        .iter()
        .find_map(|model| {
            model
                .backends
                .iter()
                .find(|backend| backend.provider == provider_id)
                .map(|backend| backend.upstream.clone())
        })
        .unwrap_or_else(|| provider_id.to_string())
}

pub(super) async fn refresh_catalog(state: &AppState) -> Vec<Value> {
    let state = state.snapshot();
    state.mark_catalog_refreshed();
    let cfg = state.cfg();
    let futs = cfg.providers.iter().map(|provider| {
        let state = state.clone();
        let provider = provider.clone();
        async move {
            if !adapter::for_provider(&provider).has_catalog() {
                plog_health("catalog_skipped", &provider.id, "", "no_model_list");
                return (provider.id, None);
            }
            let result = fetch_model_ids(&state, &provider).await;
            (provider.id, Some(result))
        }
    });
    let mut updates = HashMap::new();
    let mut results = Vec::new();
    for (id, result) in futures_util::future::join_all(futs).await {
        let summary = result.map(|result| {
            result.map(|models| {
                let count = models.len();
                updates.insert(id.clone(), models);
                count
            })
        });
        results.push((id, summary));
    }
    let published = updates.is_empty()
        || tokio::task::spawn_blocking(move || state.publish_catalog(updates))
            .await
            .unwrap_or(false);
    results
        .into_iter()
        .map(|(id, result)| match result {
            None => json!({"id": id, "models": 0, "skipped": "no_model_list"}),
            Some(Ok(count)) if published => {
                plog_health("catalog", &id, "", &format!("models_{count}"));
                json!({"id": id, "models": count})
            }
            Some(Ok(_)) => json!({"id": id, "error": "catalog refresh superseded"}),
            Some(Err(err)) => {
                plog_health("catalog_failed", &id, "", &err);
                json!({"id": id, "error": err})
            }
        })
        .collect()
}

pub(super) async fn fetch_model_ids(
    state: &AppState,
    provider: &Provider,
) -> std::result::Result<Vec<crate::catalog::ListedModel>, String> {
    let rt = state.runtime();
    let token = if provider.uses_oauth() {
        state
            .sessions()
            .access_token(&provider.id)
            .await
            .map_err(|err| err.to_string())?
    } else {
        rt.env
            .get(&provider.api_key_env)
            .ok_or_else(|| format!("missing {}", provider.api_key_env))?
    };
    let url = upstream::join_url(
        &provider.base_url,
        adapter::for_provider(provider).catalog_path(),
    );
    let mut request = rt
        .http
        .get(&url)
        .timeout(Duration::from_secs(15))
        .header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"));
    for (name, value) in adapter::for_provider(provider).catalog_headers(&rt.env) {
        request = request.header(name, value);
    }
    let response = request
        .send()
        .await
        .map_err(|err| format!("unreachable: {err}"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("http_{}", status.as_u16()));
    }
    let (body, _lease) = super::buffer::upstream_body(response, &rt.cfg.server)
        .await
        .map_err(|err| err.code().to_string())?;
    let body: Value =
        serde_json::from_slice(&body).map_err(|err| format!("invalid json: {err}"))?;
    crate::catalog::parse_models(&body).ok_or_else(|| "unrecognized model list".to_string())
}

/// Which free upstream checks are due this tick.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct DuePolls {
    pub grok: bool,
    pub balance: bool,
    pub quota: bool,
}

/// Run one health-tick pass for a single provider (usage poll, balance check,
/// and circuit recovery probe). Executed concurrently across providers so one
/// slow or hung upstream cannot delay the rest.
pub(super) async fn health_tick_provider(
    state: AppState,
    cfg: Arc<Config>,
    provider: Provider,
    due: DuePolls,
    grok_user_id: Option<String>,
    probe_timeout: Duration,
) -> Option<(String, String)> {
    let circuits = state.circuits();
    let view = circuits.view(&provider.id);
    let mut updated_grok_user_id = None;

    if due.grok {
        let upstream = balance_upstream(&cfg, &provider.id);
        let rt = state.runtime();
        match grok_billing::fetch_usage(
            &rt.http,
            &state.sessions(),
            &provider,
            &adapter::grok_cli_version(&rt.env),
            grok_user_id.as_deref(),
        )
        .await
        {
            Ok((usage, user_id)) => {
                updated_grok_user_id = Some((provider.id.clone(), user_id));
                if let Some(window) = usage.into_window() {
                    let remaining = window.remaining_fraction;
                    state.note_provider_usage(&provider.id, window);
                    plog_health(
                        "grok_usage",
                        &provider.id,
                        &upstream,
                        &format!("remaining_{:.0}pct", remaining * 100.0),
                    );
                } else {
                    plog_health(
                        "grok_usage",
                        &provider.id,
                        &upstream,
                        "billing_period_ended",
                    );
                }
            }
            Err(err) => plog_health("grok_usage_failed", &provider.id, &upstream, &err),
        }
    }

    // Coding-plan quotas are free. A failed read keeps the provider in X
    // rather than dropping it; the next tick retries.
    if due.quota {
        let upstream = balance_upstream(&cfg, &provider.id);
        let rt = state.runtime();
        match rt.env.get(&provider.api_key_env) {
            Some(key) => match crate::quota::fetch_usage(&rt.http, &provider, &key).await {
                Ok(windows) => {
                    let tightest = windows
                        .iter()
                        .map(|window| window.remaining_fraction)
                        .fold(1.0_f64, f64::min);
                    let count = windows.len();
                    state.note_provider_usage_windows(&provider.id, windows);
                    plog_health(
                        "quota_usage",
                        &provider.id,
                        &upstream,
                        &format!("remaining_{:.0}pct_windows_{count}", tightest * 100.0),
                    );
                }
                Err(err) => plog_health("quota_usage_failed", &provider.id, &upstream, &err),
            },
            None => plog_health(
                "quota_usage_failed",
                &provider.id,
                &upstream,
                &format!("missing {}", provider.api_key_env),
            ),
        }
    }

    // DeepSeek balance is free. Refresh it for healthy providers too, so
    // selection can skip an exhausted account without waiting for a failure.
    if due.balance {
        match deepseek_balance(&state, &provider).await {
            Ok(balance) => {
                state.note_provider_balance(&provider.id, &balance);
                if view.state != CircuitState::Closed {
                    if balance.is_available {
                        let balance_reason = matches!(
                            view.reason.as_deref(),
                            Some("insufficient_balance") | Some("balance_check_failed") | None
                        );
                        if balance_reason && circuits.close(&provider.id) {
                            let upstream = balance_upstream(&cfg, &provider.id);
                            plog_health(
                                "circuit_close",
                                &provider.id,
                                &upstream,
                                "balance_restored",
                            );
                        }
                        if balance_reason {
                            return updated_grok_user_id;
                        }
                    } else {
                        circuits.force_open(
                            &provider.id,
                            "insufficient_balance",
                            circuits.config().ds_balance_cooldown,
                        );
                        return updated_grok_user_id;
                    }
                }
            }
            Err(err) => {
                let upstream = balance_upstream(&cfg, &provider.id);
                let reason = format!("balance_check_failed:{err}");
                if view.state == CircuitState::Closed {
                    plog_health("balance_check_failed", &provider.id, &upstream, &reason);
                } else {
                    plog_health("circuit_open", &provider.id, &upstream, &reason);
                    if view.state == CircuitState::HalfOpen {
                        circuits.force_open(&provider.id, "balance_check_failed", BALANCE_INTERVAL);
                    }
                    return updated_grok_user_id;
                }
            }
        }
    }

    if view.state == CircuitState::Closed {
        return updated_grok_user_id;
    }
    let Some(target) = probe_target(&state, &provider) else {
        return updated_grok_user_id;
    };

    let Some(probe_guard) = circuits.take_probe(&provider.id) else {
        return updated_grok_user_id;
    };
    let probe_gen = probe_guard.generation();
    let started = Instant::now();
    let outcome = probe_inference(&state, &target, probe_timeout).await;
    match outcome {
        Ok(outcome) => {
            state.note_health(
                &target.provider.id,
                outcome.status,
                outcome.duration_ms,
                (outcome.status >= 400).then(|| format!("http_{}", outcome.status)),
            );
            note_circuit_result(&state, &target, outcome.status, Some(probe_gen));
        }
        Err(ProxyError::Capacity | ProxyError::ResponseTooLarge) => {}
        Err(err) => {
            state.note_health(
                &target.provider.id,
                None,
                started.elapsed().as_millis() as u64,
                Some(err.code().to_string()),
            );
            note_circuit_error(&state, &target, &err);
        }
    }
    updated_grok_user_id
}

/// Background circuit recovery and provider health. DeepSeek gets a
/// balance check first; other open providers get a 1-token inference probe.
///
/// Spawned by `serve` and aborted when serving stops; `JoinSet`s abort any
/// in-flight provider probes or catalog refreshes on drop so nothing outlives
/// shutdown.
pub(super) async fn health_loop(state: AppState) {
    let mut ticker = tokio::time::interval(HEALTH_TICK);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_balance: HashMap<String, Instant> = HashMap::new();
    let mut last_grok_usage: HashMap<String, Instant> = HashMap::new();
    let mut last_quota_usage: HashMap<String, Instant> = HashMap::new();
    let mut generation = state.circuits();
    let mut grok_user_ids: HashMap<String, String> = HashMap::new();
    let mut catalog_tasks: tokio::task::JoinSet<()> = tokio::task::JoinSet::new();
    let mut archive_tasks: tokio::task::JoinSet<()> = tokio::task::JoinSet::new();

    loop {
        ticker.tick().await;
        while catalog_tasks.try_join_next().is_some() {}
        while archive_tasks.try_join_next().is_some() {}
        if archive_tasks.is_empty() {
            let archive_state = state.clone();
            archive_tasks.spawn_blocking(move || {
                let dir = archive_state.cfg().server.state_path();
                if let Err(err) = crate::usage_archive::refresh(&dir) {
                    plog_health("usage_archive_failed", "-", "-", &err.to_string());
                }
            });
        }
        if state.catalog_due() && catalog_tasks.is_empty() {
            let refresh = state.clone();
            catalog_tasks.spawn(async move {
                let _ = refresh_catalog(&refresh).await;
            });
        }
        let state = state.snapshot();
        let circuits = state.circuits();
        if !Arc::ptr_eq(&generation, &circuits) {
            generation = circuits;
            last_grok_usage.clear();
            last_quota_usage.clear();
            last_balance.clear();
            grok_user_ids.clear();
        }
        let cfg = state.cfg();
        let mut tick_tasks = tokio::task::JoinSet::new();
        for provider in &cfg.providers {
            let poller = adapter::for_provider(provider).health_poller();
            let due_grok = poller == HealthPoller::GrokBilling
                && provider.uses_oauth()
                && last_grok_usage
                    .get(&provider.id)
                    .map(|at| at.elapsed() >= GROK_USAGE_INTERVAL)
                    .unwrap_or(true);
            if due_grok {
                last_grok_usage.insert(provider.id.clone(), Instant::now());
            }
            let due_quota = poller == HealthPoller::SubscriptionQuota
                && last_quota_usage
                    .get(&provider.id)
                    .map(|at| at.elapsed() >= SUBSCRIPTION_USAGE_INTERVAL)
                    .unwrap_or(true);
            if due_quota {
                last_quota_usage.insert(provider.id.clone(), Instant::now());
            }
            let due_balance = poller == HealthPoller::DeepSeekBalance
                && last_balance
                    .get(&provider.id)
                    .map(|at| at.elapsed() >= BALANCE_INTERVAL)
                    .unwrap_or(true);
            if due_balance {
                last_balance.insert(provider.id.clone(), Instant::now());
            }
            let user_id = grok_user_ids.get(&provider.id).cloned();
            tick_tasks.spawn(health_tick_provider(
                state.clone(),
                Arc::clone(&cfg),
                provider.clone(),
                DuePolls {
                    grok: due_grok,
                    balance: due_balance,
                    quota: due_quota,
                },
                user_id,
                PROBE_TIMEOUT,
            ));
        }
        while let Some(res) = tick_tasks.join_next().await {
            if let Ok(Some((provider_id, user_id))) = res {
                grok_user_ids.insert(provider_id, user_id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::envfile::EnvFile;
    use axum::{
        Router,
        http::{HeaderMap, StatusCode},
        routing::post,
    };

    #[tokio::test]
    async fn messages_catalog_probe_reopens_auth_circuit_and_reload_discards_stale_results() {
        let server = Router::new().route(
            "/v1/messages",
            post(|headers: HeaderMap| async move {
                if headers
                    .get("anthropic-version")
                    .and_then(|v| v.to_str().ok())
                    == Some(super::super::DEFAULT_ANTHROPIC_VERSION)
                {
                    StatusCode::UNAUTHORIZED
                } else {
                    StatusCode::BAD_REQUEST
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
        let dir = std::env::temp_dir().join(crate::util::new_request_id());
        std::fs::create_dir_all(&dir).unwrap();
        let env = dir.join("env");
        std::fs::write(&env, "UMSP_PROBE_TEST=fake\n").unwrap();
        let mut cfg: Config = toml::from_str(&format!(
            r#"
            [[providers]]
            id = "messages"
            base_url = "http://{addr}/v1"
            api_key_env = "UMSP_PROBE_TEST"
            protocols = ["messages"]
        "#
        ))
        .unwrap();
        cfg.server.state_dir = dir.display().to_string();
        let state = AppState::new(cfg.clone(), EnvFile::load(&env)).unwrap();
        let models = crate::catalog::parse_models(&json!({"data":[{"id":"dynamic"}]})).unwrap();
        assert!(state.publish_catalog([("messages".into(), models.clone())].into()));
        state
            .circuits()
            .force_open("messages", "auth_failed", Duration::ZERO);
        let old = state.snapshot();
        health_tick_provider(
            old.clone(),
            old.cfg(),
            cfg.providers[0].clone(),
            DuePolls::default(),
            None,
            Duration::from_secs(3),
        )
        .await;
        assert_eq!(state.provider_health("messages").last_status, Some(401));
        assert_eq!(state.circuits().view("messages").state, CircuitState::Open);
        cfg.providers.clear();
        state.reload(cfg, EnvFile::load(&env)).unwrap();
        assert!(!old.publish_catalog([("messages".into(), models)].into()));
        assert!(state.catalog_snapshot().is_empty());
        assert!(state.provider_health("messages").last_error.is_none());
        assert_eq!(
            state.circuits().view("messages").state,
            CircuitState::Closed
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
