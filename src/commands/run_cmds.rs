//! `umsp probe` and `umsp call` — direct upstream calls for smoke testing.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use axum::http::HeaderMap;
use serde_json::{Value, json};

use crate::cli::{CallArgs, ProbeArgs};
use crate::config::Config;
use crate::envfile::EnvFile;
use crate::error::{Result, UmspError};
use crate::server::{ProxyError, Upstream, resolve_target};
use crate::usage::Usage;

#[derive(Debug, Clone)]
pub struct ProbeReport {
    pub provider: String,
    pub model: String,
    pub status: Option<u16>,
    pub latency_ms: u64,
    pub ok: bool,
    pub error: Option<String>,
    pub usage: Option<Usage>,
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| UmspError::other("RUNTIME", format!("tokio: {e}")))
}

pub fn probe_blocking(
    cfg: &Config,
    sessions_dir: &Path,
    provider_id: &str,
    protocol: &str,
    model_id: Option<&str>,
) -> Result<ProbeReport> {
    let rt = runtime()?;
    rt.block_on(probe_async(
        cfg,
        sessions_dir,
        provider_id,
        protocol,
        model_id,
    ))
}

pub async fn probe_async(
    cfg: &Config,
    sessions_dir: &Path,
    provider_id: &str,
    protocol: &str,
    model_id: Option<&str>,
) -> Result<ProbeReport> {
    if protocol != "chat" && protocol != "responses" {
        return Err(UmspError::usage(format!(
            "protocol '{protocol}' probes are not implemented (chat or responses)"
        )));
    }
    let provider = cfg
        .provider(provider_id)
        .ok_or_else(|| UmspError::not_found(format!("provider '{provider_id}' not found")))?;
    // A Pi-native provider has no chat endpoint; probe it by translating the
    // chat smoke test, the same way the data plane does.
    let probe_via_pi = protocol == "chat" && !provider.supports("chat") && provider.supports("pi");
    if !provider.supports(protocol) && !probe_via_pi {
        return Err(UmspError::usage(format!(
            "provider '{provider_id}' does not support the {protocol} protocol"
        )));
    }
    let model = match model_id {
        Some(id) => cfg
            .models
            .iter()
            .find(|m| m.id == id && m.backends.iter().any(|b| b.provider == provider_id))
            .ok_or_else(|| {
                UmspError::not_found(format!(
                    "model '{id}' has no backend on provider '{provider_id}'"
                ))
            })?,
        None => cfg
            .models
            .iter()
            .find(|m| m.backends.iter().any(|b| b.provider == provider_id))
            .ok_or_else(|| {
                UmspError::not_found(format!(
                    "provider '{provider_id}' has no models; add one with `umsp model add`"
                ))
            })?,
    };
    let upstream = model
        .backends
        .iter()
        .find(|b| b.provider == provider_id)
        .map(|b| b.upstream.clone())
        .ok_or_else(|| {
            UmspError::not_found(format!(
                "no upstream configured for provider '{provider_id}'"
            ))
        })?;

    let env = EnvFile::load(&Config::resolve_env_path());
    let up = Upstream::new(Arc::new(cfg.clone()), env, sessions_dir)?;
    let started = Instant::now();
    let outcome = if probe_via_pi {
        let chat_body = json!({
            "model": upstream,
            "messages": [{"role": "user", "content": "ping"}],
            "max_tokens": 1
        });
        let translated = crate::translate::translate_request_with_budget(
            &chat_body,
            "chat",
            "pi",
            Some(model.max_completion_tokens),
        )
        .map_err(|err| UmspError::other("TRANSLATION", err))?;
        let mut body = translated.body;
        body["model"] = json!(upstream);
        up.pi(provider, &body, &HeaderMap::new()).await
    } else if protocol == "responses" {
        let body = json!({
            "model": upstream,
            "input": "ping",
            "max_output_tokens": 16,
            "stream": false
        });
        up.responses(provider, &body, &HeaderMap::new()).await
    } else {
        let body = json!({
            "model": upstream,
            "messages": [{"role": "user", "content": "ping"}],
            "max_tokens": 1,
            "reasoning_effort": "none",
            "stream": false
        });
        up.chat(provider, &upstream, &body, &HeaderMap::new()).await
    };
    let latency_ms = started.elapsed().as_millis() as u64;

    match outcome {
        Ok(outcome) => Ok(ProbeReport {
            provider: provider.id.clone(),
            model: model.id.clone(),
            status: Some(outcome.status),
            latency_ms: outcome.duration_ms,
            ok: outcome.status < 400,
            error: (outcome.status >= 400).then(|| format!("http_{}", outcome.status)),
            usage: outcome.usage,
        }),
        Err(ProxyError::MissingKey { provider, env }) => Err(UmspError::config(format!(
            "provider '{provider}' is missing {env}; add it to ~/.config/umsp/env or run `umsp login {provider}`"
        ))),
        Err(ProxyError::Auth(msg)) => Err(UmspError::upstream("upstream_auth_failed", msg)),
        Err(err) => Ok(ProbeReport {
            provider: provider.id.clone(),
            model: model.id.clone(),
            status: None,
            latency_ms,
            ok: false,
            error: Some(err.code().to_string()),
            usage: None,
        }),
    }
}

pub fn run_probe(path: &Path, args: ProbeArgs, json: bool) -> Result<i32> {
    // Reject an unsupported protocol before reading config, so the error is a
    // usage error rather than a misleading config failure.
    if !matches!(args.protocol.as_str(), "chat" | "responses") {
        return Err(UmspError::usage(format!(
            "protocol '{}' probes are not implemented (chat or responses)",
            args.protocol
        )));
    }
    let cfg = crate::commands::load_config(path)?;
    let report = probe_blocking(
        &cfg,
        &crate::config::sessions_dir(path),
        &args.provider,
        &args.protocol,
        args.model.as_deref(),
    )?;
    let value = json!({
        "provider": report.provider,
        "model": report.model,
        "protocol": args.protocol,
        "status": report.status,
        "latency_ms": report.latency_ms,
        "error": report.error,
        "usage": report.usage,
    });
    crate::commands::emit(json, value, || {
        format!(
            "{} {} status={} in {} ms{}",
            report.provider,
            report.model,
            report
                .status
                .map(|s| s.to_string())
                .unwrap_or_else(|| "-".into()),
            report.latency_ms,
            report.error.map(|e| format!(" ({e})")).unwrap_or_default()
        )
    })?;
    Ok(if report.ok {
        0
    } else {
        match report.status {
            Some(401 | 402 | 403 | 429) => crate::error::EXIT_UPSTREAM,
            Some(_) => crate::error::EXIT_OTHER,
            None => crate::error::EXIT_NETWORK,
        }
    })
}

pub fn run_call(path: &Path, args: CallArgs, json: bool) -> Result<i32> {
    if args.stream {
        return Err(UmspError::usage(
            "--stream is not supported by `umsp call`; omit the flag and use the HTTP API for SSE",
        ));
    }
    if args.protocol != "chat" {
        return Err(UmspError::usage(format!(
            "protocol '{}' is not supported by `umsp call` (chat only)",
            args.protocol
        )));
    }
    let cfg = crate::commands::load_config(path)?;
    let (model, provider, upstream) = resolve_target(&cfg, &args.model)?;
    let env = EnvFile::load(&Config::resolve_env_path());
    let up = Upstream::new(
        Arc::new(cfg.clone()),
        env,
        &crate::config::sessions_dir(path),
    )?;
    let body = json!({
        "model": upstream,
        "messages": [{"role": "user", "content": args.prompt}],
        "stream": false
    });
    // Pi-native providers have no chat endpoint: translate the same request
    // the data plane would translate, then aggregate the SSE back to chat JSON.
    let via_pi = !provider.supports("chat") && provider.supports("pi");
    let body = if via_pi {
        let translated = crate::translate::translate_request_with_budget(
            &body,
            "chat",
            "pi",
            Some(model.max_completion_tokens),
        )
        .map_err(|err| UmspError::other("TRANSLATION", err))?;
        let mut translated = translated.body;
        translated["model"] = json!(upstream);
        translated
    } else {
        body
    };

    let rt = runtime()?;
    let outcome = rt.block_on(async {
        if via_pi {
            up.pi(&provider, &body, &HeaderMap::new()).await
        } else {
            up.chat(&provider, &upstream, &body, &HeaderMap::new())
                .await
        }
    });

    match outcome {
        Ok(outcome) => {
            if outcome.status >= 400 {
                let message = format!("upstream request failed (HTTP {})", outcome.status);
                if json {
                    crate::commands::emit_json(json!({
                        "ok": false,
                        "status": outcome.status,
                        "error": {"code": format!("upstream_{}", outcome.status), "message": message},
                    }));
                } else {
                    eprintln!("{}", message);
                }
                return Ok(match outcome.status {
                    401 | 402 | 403 | 429 => crate::error::EXIT_UPSTREAM,
                    400 | 404 | 422 => crate::error::EXIT_NOT_FOUND,
                    _ => crate::error::EXIT_OTHER,
                });
            }
            let bytes = if via_pi {
                crate::translate::translate_response(&outcome.body, "pi", "chat", &model.id)
                    .map_err(|err| UmspError::other("TRANSLATION", err))?
            } else {
                outcome.body.clone()
            };
            let parsed: Option<Value> = serde_json::from_slice(&bytes).ok();
            let content = parsed
                .as_ref()
                .and_then(|v| v.pointer("/choices/0/message/content"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let finish_reason = parsed
                .as_ref()
                .and_then(|v| v.pointer("/choices/0/finish_reason"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();

            let value = json!({
                "model": model.id,
                "provider": provider.id,
                "status": outcome.status,
                "content": content,
                "finish_reason": finish_reason,
                "usage": outcome.usage,
                "duration_ms": outcome.duration_ms,
                "quirks": outcome.quirks,
            });
            crate::commands::emit(json, value, || content)?;
            Ok(0)
        }
        Err(ProxyError::MissingKey { provider, env }) => Err(UmspError::config(format!(
            "provider '{provider}' is missing {env}; add it to ~/.config/umsp/env or run `umsp login {provider}`"
        ))),
        Err(ProxyError::Auth(msg)) => Err(UmspError::upstream("upstream_auth_failed", msg)),
        Err(ProxyError::Timeout(msg)) => Err(UmspError::network(msg)),
        Err(ProxyError::Network(msg)) => Err(UmspError::network(msg)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{CallArgs, ProbeArgs};

    fn probe_args(protocol: &str) -> ProbeArgs {
        ProbeArgs {
            provider: "od".into(),
            protocol: protocol.into(),
            model: None,
        }
    }

    /// An unsupported probe protocol must fail as a usage error *before* the
    /// config is read: no network, no misleading `protocol` label.
    #[test]
    fn probe_rejects_unsupported_protocol_before_touching_config() {
        let err = run_probe(
            Path::new("/nonexistent/umsp/config.toml"),
            probe_args("messages"),
            true,
        )
        .expect_err("messages probe should be rejected");
        assert_eq!(err.code, "USAGE");
        assert_eq!(err.exit, crate::error::EXIT_USAGE);
        assert!(err.message.contains("chat or responses"), "{}", err.message);
    }

    /// `responses` is a supported probe protocol: the usage gate lets it
    /// through, so the failure is the provider lookup instead (the default
    /// config has no `od`), not a protocol rejection.
    #[test]
    fn probe_allows_responses_past_the_usage_gate() {
        let err = run_probe(
            Path::new("/nonexistent/umsp/config.toml"),
            probe_args("responses"),
            true,
        )
        .expect_err("the unknown provider must fail");
        assert_eq!(err.code, "NOT_FOUND", "{}", err.message);
        assert!(err.message.contains("provider 'od'"), "{}", err.message);
    }

    #[test]
    fn call_rejects_non_chat_protocol_before_touching_config() {
        let args = CallArgs {
            model: "od/deepseek-v4.1-flash".into(),
            protocol: "messages".into(),
            prompt: "hi".into(),
            stream: false,
        };
        let err = run_call(Path::new("/nonexistent/umsp/config.toml"), args, true)
            .expect_err("non-chat call should be rejected");
        assert_eq!(err.code, "USAGE");
        assert!(err.message.contains("chat only"), "{}", err.message);
    }

    #[test]
    fn call_rejects_stream() {
        let args = CallArgs {
            model: "od/deepseek-v4.1-flash".into(),
            protocol: "chat".into(),
            prompt: "hi".into(),
            stream: true,
        };
        let err = run_call(Path::new("/nonexistent/umsp/config.toml"), args, true)
            .expect_err("--stream should be rejected");
        assert_eq!(err.code, "USAGE");
        assert!(err.message.contains("--stream"), "{}", err.message);
    }
}
