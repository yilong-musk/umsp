use std::path::Path;

use serde_json::Value;

use crate::cli::CatalogCmd;
use crate::config::Config;
use crate::error::{Result, UmspError};

/// `/healthz` lives on the loopback listener; turn the configured bind address
/// into a URL the CLI can reach even when the server binds 0.0.0.0.
pub(super) fn health_url(listen: &str) -> Option<String> {
    let (host, port) = listen.rsplit_once(':')?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let host = match host {
        "" | "0.0.0.0" | "::" => "127.0.0.1",
        other => other,
    };
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    Some(format!("http://{host}:{port}/healthz"))
}

pub fn run_catalog(path: &Path, cmd: CatalogCmd, json_output: bool) -> Result<i32> {
    match cmd {
        CatalogCmd::Refresh => refresh_running_catalog(path, json_output),
    }
}

fn refresh_running_catalog(path: &Path, json_output: bool) -> Result<i32> {
    let cfg = Config::load(path)?;
    let url = gateway_url(&cfg.server.listen, "/catalog/refresh").ok_or_else(|| {
        UmspError::config(format!("cannot parse listen address {}", cfg.server.listen))
    })?;
    let _ = rustls::crypto::ring::default_provider().install_default();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| UmspError::other("RUNTIME", format!("tokio: {err}")))?;
    let value = rt.block_on(async move {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(90))
            .build()
            .map_err(|err| UmspError::network(format!("http client: {err}")))?;
        let response = client.post(&url).send().await.map_err(|_| {
            UmspError::network("gateway is not running; start it with `umsp serve`")
        })?;
        let status = response.status();
        let body = response.json::<Value>().await.map_err(|err| {
            UmspError::network(format!("catalog refresh returned invalid JSON: {err}"))
        })?;
        if !status.is_success() {
            return Err(UmspError::network(format!(
                "catalog refresh failed with HTTP {status}"
            )));
        }
        Ok::<Value, UmspError>(body)
    })?;
    if json_output {
        println!(
            "{}",
            serde_json::to_string(&value).unwrap_or_else(|_| "{}".into())
        );
    } else {
        println!(
            "{}",
            serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string())
        );
    }
    Ok(0)
}

fn gateway_url(listen: &str, path: &str) -> Option<String> {
    let health = health_url(listen)?;
    Some(format!("{}{path}", health.trim_end_matches("/healthz")))
}

/// Circuit state only lives in the gateway process; ask it, and treat a dead
/// gateway as "status unknown" instead of failing `provider list`.
pub(super) fn fetch_health(cfg: &Config) -> Option<Value> {
    let url = health_url(&cfg.server.listen)?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    // reqwest builds its TLS config eagerly; install ring once (idempotent).
    let _ = rustls::crypto::ring::default_provider().install_default();
    rt.block_on(async move {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_millis(400))
            .build()
            .ok()?;
        client
            .get(url)
            .send()
            .await
            .ok()?
            .json::<Value>()
            .await
            .ok()
    })
}

#[cfg(test)]
mod tests {
    use super::super::temp_config;
    use super::*;

    #[test]
    fn health_url_targets_loopback() {
        assert_eq!(
            health_url("127.0.0.1:3460").as_deref(),
            Some("http://127.0.0.1:3460/healthz")
        );
        assert_eq!(
            health_url("0.0.0.0:9000").as_deref(),
            Some("http://127.0.0.1:9000/healthz")
        );
        assert_eq!(
            health_url("[::1]:3460").as_deref(),
            Some("http://[::1]:3460/healthz")
        );
        assert_eq!(health_url("nonsense"), None);
    }

    #[test]
    fn dead_gateway_is_reported_as_unknown() {
        let mut cfg = Config::load(&temp_config("health-dead")).unwrap();
        cfg.server.listen = "127.0.0.1:1".into();
        assert!(fetch_health(&cfg).is_none());
    }
}
