use std::path::Path;

use serde_json::{Value, json};
use toml_edit::Table;

use crate::cli::{ProviderAddArgs, ProviderCmd, ProviderTestArgs, VendorCmd};
use crate::commands::config_edit::{self, ConfigDoc};
use crate::config::{Config, PROTOCOLS};
use crate::error::{Result, UmspError};
use crate::sessions::{SessionFileLock, session_path};
use crate::util;

use super::after_edit;
use super::gateway::{fetch_health, health_url};

pub fn run_provider(path: &Path, cmd: ProviderCmd, json: bool, no_reload: bool) -> Result<i32> {
    match cmd {
        ProviderCmd::List => {
            let cfg = crate::commands::load_config(path)?;
            let env = crate::envfile::EnvFile::load(&Config::resolve_env_path());
            let health = fetch_health(&cfg);
            let rows: Vec<Value> = cfg
                .providers
                .iter()
                .map(|p| {
                    let live = health
                        .as_ref()
                        .and_then(|h| h.get("providers"))
                        .and_then(|providers| providers.get(&p.id));
                    let sessions = crate::config::sessions_dir(path);
                    let key_present = if p.uses_oauth() {
                        crate::sessions::session_ready(&sessions, &p.id)
                    } else {
                        env.has(&p.api_key_env)
                    };
                    let mut row = json!({
                        "id": p.id,
                        "vendor": p.vendor,
                        "base_url": p.base_url,
                        "anthropic_base_url": p.anthropic_base_url,
                        "responses_base_url": p.responses_base_url,
                        "auth": p.auth,
                        "api_key_env": if p.uses_oauth() { Value::Null } else { json!(p.api_key_env) },
                        "key_present": key_present,
                        "protocols": p.protocols,
                        "quirks": p.quirks,
                        "models": cfg.models.iter().filter(|m| m.backends.iter().any(|b| b.provider == p.id)).count(),
                        "circuit": Value::Null,
                        "failures": Value::Null,
                        "opened_at": Value::Null,
                        "reason": Value::Null,
                        "last_status": Value::Null,
                        "last_error": Value::Null,
                        "last_latency_ms": Value::Null,
                    });
                    if let Some(live) = live {
                        for key in [
                            "circuit",
                            "failures",
                            "opened_at",
                            "reason",
                            "last_status",
                            "last_error",
                            "last_latency_ms",
                        ] {
                            if let Some(value) = live.get(key) {
                                row[key] = value.clone();
                            }
                        }
                    }
                    row
                })
                .collect();
            let gateway = json!({
                "running": health.is_some(),
                "status": health.as_ref().and_then(|h| h.get("status")).and_then(Value::as_str),
                "version": health.as_ref().and_then(|h| h.get("version")).and_then(Value::as_str),
                "uptime_s": health.as_ref().and_then(|h| h.get("uptime_s")).and_then(Value::as_u64),
            });
            if json {
                crate::commands::emit_json(json!({
                    "ok": true,
                    "gateway": gateway,
                    "providers": rows
                }));
            } else if rows.is_empty() {
                println!("no providers configured");
            } else {
                if health.is_none() {
                    println!(
                        "gateway: not running ({})",
                        health_url(&cfg.server.listen).unwrap_or_else(|| "-".into())
                    );
                }
                for row in &rows {
                    let circuit = row["circuit"].as_str().unwrap_or("-");
                    let failures = row["failures"]
                        .as_u64()
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| "-".into());
                    let last = row["last_status"]
                        .as_u64()
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| "-".into());
                    println!(
                        "{:<20} {:<13} {:<38} key:{:<7} env:{:<28} circuit:{:<9} fails:{:<3} last:{:<4} models:{:<3} quirks:{}",
                        row["id"].as_str().unwrap_or("-"),
                        row["vendor"].as_str().unwrap_or("-"),
                        row["base_url"].as_str().unwrap_or("-"),
                        if row["key_present"].as_bool().unwrap_or(false) {
                            "yes"
                        } else {
                            "MISSING"
                        },
                        if row["auth"] == "oauth" {
                            "session"
                        } else {
                            row["api_key_env"].as_str().unwrap_or("-")
                        },
                        circuit,
                        failures,
                        last,
                        row["models"],
                        row["quirks"].as_str().unwrap_or("-"),
                    );
                }
            }
            Ok(0)
        }
        ProviderCmd::Add(args) => add_provider(path, args, json, no_reload),
        ProviderCmd::Remove { id } => {
            // Config-only ids such as `work..account` cannot have a session.
            let file = session_path(&crate::config::sessions_dir(path), &id).ok();
            let _lifecycle = file
                .as_deref()
                .map(SessionFileLock::try_lifecycle)
                .transpose()?;
            let mut doc = ConfigDoc::load(path)?;
            let not_found = || UmspError::not_found(format!("provider '{id}' not found"));
            let providers = doc
                .doc
                .get_mut("providers")
                .and_then(|item| item.as_array_of_tables_mut())
                .ok_or_else(not_found)?;
            let (index, provider) = providers
                .iter()
                .enumerate()
                .find(|(_, p)| p.get("id").and_then(|v| v.as_str()) == Some(&id))
                .ok_or_else(not_found)?;
            let oauth =
                provider.get("auth").and_then(|v| v.as_str()) == Some(crate::config::AUTH_OAUTH);
            let session = match file {
                Some(file) if oauth => Some(SessionFileLock::try_acquire(file)?),
                Some(file) => SessionFileLock::try_existing(file)?,
                None => None,
            };
            providers.remove(index);
            doc.save()?;
            let cleanup = session.map(|lock| lock.remove()).transpose();
            after_edit(path, no_reload)?;
            cleanup?;
            crate::commands::emit(json, json!({"removed": id}), || {
                format!("removed provider {id}")
            })
        }
        ProviderCmd::Test(args) => provider_test(path, args, json),
    }
}

fn slugify(value: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

/// Providers are independent identities: an id is never reused, so adding the
/// same vendor twice yields `deepseek`, `deepseek-2`, …
fn unique_provider_id(cfg: &Config, base: &str) -> String {
    let base = {
        let slug = slugify(base);
        if slug.is_empty() {
            "provider".to_string()
        } else {
            slug
        }
    };
    if cfg.provider(&base).is_none() {
        return base;
    }
    for n in 2..10_000 {
        let candidate = format!("{base}-{n}");
        if cfg.provider(&candidate).is_none() {
            return candidate;
        }
    }
    let nanos = util::now_utc().as_nanosecond();
    format!("{base}-{nanos}")
}

fn env_name_for(id: &str) -> String {
    let mut out = String::new();
    for ch in id.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_uppercase());
        } else {
            out.push('_');
        }
    }
    format!("{out}_API_KEY")
}

/// Everything `provider add` needs, whether it came from the catalogue or from
/// an explicit endpoint.
struct NewProvider {
    vendor: &'static str,
    vendor_name: &'static str,
    base_url: String,
    anthropic_base_url: Option<String>,
    responses_base_url: Option<String>,
    protocols: Vec<String>,
    quirks: Option<String>,
    oauth: bool,
}

fn resolve_provider_spec(args: &ProviderAddArgs) -> Result<NewProvider> {
    match (args.vendor.as_deref(), args.base_url.as_deref()) {
        (None, None) => Err(UmspError::usage(
            "add a built-in vendor with `--vendor <id>` or a custom endpoint with `--base-url <url>`",
        )),
        (Some(_), Some(_)) => Err(UmspError::usage(
            "--vendor and --base-url are mutually exclusive; a custom endpoint needs no vendor",
        )),
        (Some(id), None) => {
            let vendor = crate::vendors::find(id).ok_or_else(|| {
                UmspError::usage(format!(
                    "unknown vendor '{}'; supported: {} (see `umsp vendor list`)",
                    id,
                    crate::vendors::ids().join(", ")
                ))
            })?;
            Ok(NewProvider {
                vendor: vendor.id,
                vendor_name: vendor.name,
                base_url: vendor.base_url.to_string(),
                anthropic_base_url: vendor.anthropic_base_url.map(str::to_string),
                responses_base_url: vendor.responses_base_url.map(str::to_string),
                protocols: vendor.protocols.iter().map(|p| (*p).to_string()).collect(),
                quirks: vendor.quirks.map(str::to_string),
                oauth: vendor.auth == crate::config::AUTH_OAUTH,
            })
        }
        (None, Some(url)) => {
            let base_url = url.trim().to_string();
            require_http_url("--base-url", &base_url)?;
            let anthropic_base_url = match args.anthropic_base_url.as_deref() {
                Some(value) => {
                    let value = value.trim().to_string();
                    require_http_url("--anthropic-base-url", &value)?;
                    Some(value)
                }
                None => None,
            };
            Ok(NewProvider {
                vendor: crate::vendors::CUSTOM,
                vendor_name: "Custom",
                base_url,
                anthropic_base_url,
                responses_base_url: None,
                protocols: parse_protocols(args.protocols.as_deref())?,
                quirks: parse_quirks(args.quirks.as_deref())?,
                oauth: false,
            })
        }
    }
}

fn require_http_url(flag: &str, value: &str) -> Result<()> {
    if value.starts_with("http://") || value.starts_with("https://") {
        Ok(())
    } else {
        Err(UmspError::usage(format!(
            "{flag} must start with http:// or https://"
        )))
    }
}

fn parse_protocols(raw: Option<&str>) -> Result<Vec<String>> {
    let mut protocols: Vec<String> = Vec::new();
    for item in raw.unwrap_or("chat").split(',') {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        if !PROTOCOLS.contains(&item) {
            return Err(UmspError::usage(format!(
                "unknown protocol '{item}'; supported: {}",
                PROTOCOLS.join(", ")
            )));
        }
        if !protocols.iter().any(|have| have == item) {
            protocols.push(item.to_string());
        }
    }
    if protocols.is_empty() {
        return Err(UmspError::usage(format!(
            "--protocols must name at least one of: {}",
            PROTOCOLS.join(", ")
        )));
    }
    Ok(protocols)
}

/// Payload quirks a custom endpoint may opt into. Transport adapters stay
/// vendor-bound (`grok`, `chatgpt`, `opencode-go`) and are not selectable here.
fn parse_quirks(raw: Option<&str>) -> Result<Option<String>> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    match raw.trim() {
        "" | "none" => Ok(None),
        name if ["opendesign", "deepseek"].contains(&name) => Ok(Some(name.to_string())),
        name => Err(UmspError::usage(format!(
            "unknown quirks '{name}'; supported: none, opendesign, deepseek"
        ))),
    }
}

/// Id hint from the endpoint: `api.example.com` → `example`, so the key
/// variable becomes `EXAMPLE_API_KEY` without asking the operator to name it.
fn id_hint_from_url(url: &str) -> String {
    let host = url.split("://").nth(1).unwrap_or(url);
    let host = host.split('/').next().unwrap_or(host);
    let host = host.rsplit('@').next().unwrap_or(host);
    let host = host.split(':').next().unwrap_or(host);
    let mut labels = host.split('.').filter(|label| !label.is_empty());
    let mut first = labels.next().unwrap_or("");
    if matches!(first, "api" | "www") {
        first = labels.next().unwrap_or(first);
    }
    let slug = slugify(first);
    if slug.is_empty() || slug.chars().all(|ch| ch.is_ascii_digit()) {
        "custom".to_string()
    } else {
        slug
    }
}

fn add_provider(path: &Path, args: ProviderAddArgs, json: bool, no_reload: bool) -> Result<i32> {
    if !path.exists() {
        return Err(UmspError::config(format!(
            "{} does not exist; run `umsp init` first",
            path.display()
        )));
    }
    let spec = resolve_provider_spec(&args)?;

    let existing = Config::load(path)?;
    let raw = args.id.clone().unwrap_or_else(|| {
        if spec.vendor == crate::vendors::CUSTOM {
            id_hint_from_url(&spec.base_url)
        } else {
            spec.vendor.to_string()
        }
    });
    let requested = {
        let slug = slugify(&raw);
        if slug.is_empty() {
            "provider".to_string()
        } else {
            slug
        }
    };
    let id = unique_provider_id(&existing, &requested);
    let file = session_path(&crate::config::sessions_dir(path), &id)?;
    let _lifecycle = SessionFileLock::try_lifecycle(&file)?;
    let renamed_from = (id != requested).then(|| requested.clone());
    let oauth = spec.oauth;
    if oauth && args.api_key_env.is_some() {
        return Err(UmspError::usage(
            "oauth providers do not take --api-key-env; each account signs in with `umsp login <id>`",
        ));
    }
    let api_key_env = if oauth {
        String::new()
    } else {
        args.api_key_env
            .clone()
            .unwrap_or_else(|| env_name_for(&id))
    };

    let new_key = if oauth || args.no_key {
        None
    } else {
        let secret =
            crate::commands::env_cmd::read_secret(&format!("API key for {api_key_env}: "))?
                .trim()
                .to_string();
        if secret.is_empty() {
            return Err(UmspError::usage(
                "the API key must not be empty (use --no-key to add without one)",
            ));
        }
        Some(secret)
    };

    let session = if oauth {
        let lock = SessionFileLock::try_acquire(file)?;
        lock.ensure_absent()?;
        Some(lock)
    } else {
        None
    };
    let protocols = spec.protocols.clone();
    let mut doc = ConfigDoc::load(path)?;
    let mut table = Table::new();
    table.insert("id", config_edit::str_item(&id));
    table.insert("vendor", config_edit::str_item(spec.vendor));
    table.insert("base_url", config_edit::str_item(&spec.base_url));
    if let Some(anthropic) = &spec.anthropic_base_url {
        table.insert("anthropic_base_url", config_edit::str_item(anthropic));
    }
    if let Some(responses) = &spec.responses_base_url {
        table.insert("responses_base_url", config_edit::str_item(responses));
    }
    if oauth {
        table.insert("auth", config_edit::str_item(crate::config::AUTH_OAUTH));
    } else {
        table.insert("api_key_env", config_edit::str_item(&api_key_env));
    }
    table.insert("protocols", config_edit::str_array_item(&protocols));
    if let Some(quirks) = &spec.quirks {
        table.insert("quirks", config_edit::str_item(quirks));
    }
    let previous = doc.doc.to_string();
    doc.ensure_table("providers").push(table);
    doc.save()?;
    drop(session);
    if let Some(key) = &new_key
        && let Err(err) =
            crate::envfile::EnvFile::set(&Config::resolve_env_path(), &api_key_env, key)
    {
        util::atomic_write(path, previous.as_bytes(), 0o600).map_err(|rollback| {
            UmspError::config(format!("{err}; cannot restore config: {rollback}"))
        })?;
        return Err(err);
    }
    after_edit(path, no_reload)?;

    let value = json!({
        "provider": {
            "id": id,
            "renamed_from": renamed_from,
            "vendor": spec.vendor,
            "vendor_name": spec.vendor_name,
            "base_url": spec.base_url,
            "anthropic_base_url": spec.anthropic_base_url,
            "responses_base_url": spec.responses_base_url,
            "auth": if oauth { crate::config::AUTH_OAUTH } else { crate::config::AUTH_API_KEY },
            "api_key_env": if oauth { Value::Null } else { json!(api_key_env) },
            "protocols": protocols,
            "quirks": spec.quirks,
            "key_stored": new_key.is_some(),
        }
    });
    crate::commands::emit(json, value, || {
        let renamed = match &renamed_from {
            Some(old) => format!(" (id '{old}' was taken; each provider is independent)"),
            None => String::new(),
        };
        let login = if oauth {
            format!(". Sign in this account with `umsp login {id}`")
        } else {
            String::new()
        };
        if spec.vendor == crate::vendors::CUSTOM {
            format!(
                "added provider {id} with a custom endpoint ({}){renamed}",
                spec.base_url
            )
        } else {
            format!(
                "added provider {id} from vendor {} ({}){renamed}{login}",
                spec.vendor, spec.base_url
            )
        }
    })
}

fn provider_test(path: &Path, args: ProviderTestArgs, json: bool) -> Result<i32> {
    let cfg = crate::commands::load_config(path)?;
    if cfg.provider(&args.id).is_none() {
        return Err(UmspError::not_found(format!(
            "provider '{}' not found",
            args.id
        )));
    }
    let report = crate::commands::run_cmds::probe_blocking(
        &cfg,
        &crate::config::sessions_dir(path),
        &args.id,
        &args.protocol,
        None,
    )?;
    let value = json!({
        "provider": report.provider,
        "model": report.model,
        "protocol": args.protocol,
        "status": report.status,
        "latency_ms": report.latency_ms,
        "error": report.error,
    });
    let code = if report.ok {
        0
    } else {
        match report.status {
            Some(401 | 402 | 403 | 429) => crate::error::EXIT_UPSTREAM,
            Some(_) => crate::error::EXIT_OTHER,
            None => crate::error::EXIT_NETWORK,
        }
    };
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
    Ok(code)
}

pub fn run_vendor(path: &Path, cmd: VendorCmd, json: bool) -> Result<i32> {
    match cmd {
        VendorCmd::List => {
            let cfg = Config::load(path).ok();
            let rows: Vec<Value> = crate::vendors::VENDORS
                .iter()
                .map(|vendor| {
                    let configured = cfg
                        .as_ref()
                        .map(|cfg| {
                            cfg.providers
                                .iter()
                                .filter(|p| p.vendor.as_deref() == Some(vendor.id))
                                .count()
                        })
                        .unwrap_or(0);
                    json!({
                        "id": vendor.id,
                        "name": vendor.name,
                        "billing": crate::vendors::billing(vendor.id).as_str(),
                        "base_url": vendor.base_url,
                        "anthropic_base_url": vendor.anthropic_base_url,
                        "responses_base_url": vendor.responses_base_url,
                        "protocols": vendor.protocols,
                        "quirks": vendor.quirks,
                        "auth": vendor.auth,
                        "docs_url": vendor.docs_url,
                        "configured": configured,
                    })
                })
                .collect();
            if json {
                crate::commands::emit_json(json!({"ok": true, "vendors": rows}));
            } else {
                for row in &rows {
                    println!(
                        "{:<14} {:<12} billing:{:<12} {:<38} protocols:{:<24} quirks:{:<12} configured:{}",
                        row["id"].as_str().unwrap_or("-"),
                        row["name"].as_str().unwrap_or("-"),
                        row["billing"].as_str().unwrap_or("-"),
                        row["base_url"].as_str().unwrap_or("-"),
                        row["protocols"]
                            .as_array()
                            .map(|p| p
                                .iter()
                                .filter_map(|v| v.as_str())
                                .collect::<Vec<_>>()
                                .join(","))
                            .unwrap_or_default(),
                        row["quirks"].as_str().unwrap_or("-"),
                        row["configured"],
                    );
                    if let Some(docs) = row["docs_url"].as_str() {
                        println!("               docs: {docs}");
                    }
                }
            }
            Ok(0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::temp_config;
    use super::*;

    #[test]
    fn env_names_follow_the_instance_id() {
        assert_eq!(env_name_for("deepseek"), "DEEPSEEK_API_KEY");
        assert_eq!(env_name_for("deepseek-2"), "DEEPSEEK_2_API_KEY");
        assert_eq!(env_name_for("open-design"), "OPEN_DESIGN_API_KEY");
    }

    #[test]
    fn every_add_gets_a_distinct_id() {
        let path = temp_config("provider-ids");
        let cfg = Config::load(&path).unwrap();
        assert_eq!(unique_provider_id(&cfg, "deepseek"), "deepseek-2");
        assert_eq!(unique_provider_id(&cfg, "open-design"), "open-design-2");
        assert_eq!(
            unique_provider_id(&cfg, "deepseek-personal"),
            "deepseek-personal"
        );
    }
}
