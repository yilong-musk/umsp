use std::path::Path;

use serde_json::{Value, json};
use toml_edit::Table;

use crate::cli::{ClientAddArgs, ClientCmd, ClientUpdateArgs, KeyCmd};
use crate::commands::config_edit::{self, ConfigDoc};
use crate::config::{CLIENT_PROTOCOLS, Config};
use crate::error::{EXIT_USAGE, Result, UmspError};
use crate::keys;
use crate::util;

use super::after_edit;

pub fn run_client(path: &Path, cmd: ClientCmd, json: bool, no_reload: bool) -> Result<i32> {
    match cmd {
        ClientCmd::List => client_list(path, json),
        ClientCmd::Add(args) => client_add(path, args, json, no_reload),
        ClientCmd::Remove { name } => client_remove(path, &name, json, no_reload),
        ClientCmd::Rotate { name } => client_rotate(path, &name, json, no_reload),
        ClientCmd::Update(args) => client_update(path, args, json, no_reload),
    }
}

pub fn run_key(path: &Path, cmd: KeyCmd, json: bool, no_reload: bool) -> Result<i32> {
    match cmd {
        KeyCmd::List => client_list(path, json),
        KeyCmd::Add(args) => client_add(path, args, json, no_reload),
        KeyCmd::Revoke { name } => client_remove(path, &name, json, no_reload),
    }
}

fn client_list(path: &Path, json: bool) -> Result<i32> {
    let cfg = crate::commands::load_config(path)?;
    let budgets = crate::limits::BudgetStore::load(&cfg.server.state_path());
    if !budgets.available() && cfg.clients.iter().any(|c| c.budget_tokens.is_some()) {
        return Err(UmspError::other(
            "BUDGET_UNAVAILABLE",
            "cannot read client usage",
        ));
    }
    let now = util::now_utc();
    let rows: Vec<Value> = cfg
        .clients
        .iter()
        .map(|c| {
            json!({
                "name": c.name,
                "key_prefix": c.key_prefix,
                "allowed_models": if c.allowed_models.is_empty() { vec!["*".to_string()] } else { c.allowed_models.clone() },
                "allowed_protocols": c.allowed_protocols,
                "limits": client_limits_json(c),
                "expired": c.is_expired(now),
                "budget_used": c.budget_tokens.map(|_| budgets.used(&c.name)),
            })
        })
        .collect();
    if json {
        crate::commands::emit_json(json!({"ok": true, "clients": rows}));
    } else if rows.is_empty() {
        println!("no clients configured");
    } else {
        for row in &rows {
            let limits = &row["limits"];
            let expires = match limits["expires_at"].as_str() {
                None => "never".to_string(),
                Some(at) if row["expired"] == true => format!("{at}(expired)"),
                Some(at) => at.to_string(),
            };
            let concurrency = limits["max_concurrency"]
                .as_u64()
                .map(|n| n.to_string())
                .unwrap_or_else(|| "-".to_string());
            let budget = match limits["budget_tokens"].as_u64() {
                Some(cap) => format!("{}/{cap}", row["budget_used"].as_u64().unwrap_or(0)),
                None => "-".to_string(),
            };
            println!(
                "{:<16} {:<20} expires:{:<22} conc:{:<2} budget:{:<20} models:{:<24} protocols:{}",
                row["name"].as_str().unwrap_or("-"),
                row["key_prefix"].as_str().unwrap_or("-"),
                expires,
                concurrency,
                budget,
                row["allowed_models"]
                    .as_array()
                    .map(|a| a
                        .iter()
                        .filter_map(|v| v.as_str())
                        .collect::<Vec<_>>()
                        .join(","))
                    .unwrap_or_default(),
                row["allowed_protocols"]
                    .as_array()
                    .map(|a| a
                        .iter()
                        .filter_map(|v| v.as_str())
                        .collect::<Vec<_>>()
                        .join(","))
                    .unwrap_or_default(),
            );
        }
    }
    Ok(0)
}

fn client_add(path: &Path, args: ClientAddArgs, json: bool, no_reload: bool) -> Result<i32> {
    if !path.exists() {
        return Err(UmspError::config(format!(
            "{} does not exist; run `umsp init` first",
            path.display()
        )));
    }
    let existing = Config::load(path)?;
    if existing.client(&args.name).is_some() {
        return Err(UmspError::new(
            "CLIENT_EXISTS",
            format!(
                "client '{}' already exists (use `umsp client rotate`)",
                args.name
            ),
            EXIT_USAGE,
        ));
    }
    let models: Vec<String> = args
        .models
        .as_deref()
        .map(util::parse_list)
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| vec!["*".to_string()]);
    let protocols = util::parse_list(&args.protocols);
    for protocol in &protocols {
        if !CLIENT_PROTOCOLS.contains(&protocol.as_str()) {
            return Err(UmspError::usage(format!("unknown protocol '{protocol}'")));
        }
    }

    let expires_at = args
        .expires_in
        .as_deref()
        .map(util::expiry_from_now)
        .transpose()?;

    let plaintext = keys::generate_key();
    let hash = keys::hash_key(&plaintext);
    let prefix = keys::key_prefix(&plaintext);

    let mut doc = ConfigDoc::load(path)?;
    let mut table = Table::new();
    table.insert("name", config_edit::str_item(&args.name));
    table.insert("key_hash", config_edit::str_item(&hash));
    table.insert("key_prefix", config_edit::str_item(&prefix));
    table.insert("allowed_models", config_edit::str_array_item(&models));
    table.insert("allowed_protocols", config_edit::str_array_item(&protocols));
    if let Some(at) = &expires_at {
        table.insert("expires_at", config_edit::str_item(at));
    }
    if let Some(limit) = args.max_concurrency {
        table.insert("max_concurrency", config_edit::int_item(limit.into()));
    }
    if let Some(budget) = args.budget_tokens {
        table.insert("budget_tokens", config_edit::int_item(budget_item(budget)?));
    }
    doc.ensure_table("clients").push(table);
    doc.save()?;
    let cfg = after_edit(path, no_reload)?;
    let limits = cfg
        .client(&args.name)
        .map(client_limits_json)
        .unwrap_or(Value::Null);

    let value = json!({
        "client": {
            "name": args.name,
            "key": plaintext,
            "key_prefix": prefix,
            "allowed_models": models,
            "allowed_protocols": protocols,
            "limits": limits,
        }
    });
    if json {
        crate::commands::emit_json(crate::server::success_json(value));
    } else {
        println!("client {} created ({})", args.name, limits_summary(&limits));
        println!("key (shown once, store it now): {plaintext}");
    }
    Ok(0)
}

fn client_update(path: &Path, args: ClientUpdateArgs, json: bool, no_reload: bool) -> Result<i32> {
    let existing = Config::load(path)?;
    if existing.client(&args.name).is_none() {
        return Err(UmspError::not_found(format!(
            "client '{}' not found",
            args.name
        )));
    }

    // (field, new value); `None` removes the field, i.e. lifts the limit.
    let mut changes: Vec<(&str, Option<toml_edit::Item>)> = Vec::new();
    if let Some(raw) = args.expires_in.as_deref() {
        let at = util::expiry_from_now(raw)?;
        changes.push(("expires_at", Some(config_edit::str_item(&at))));
    } else if args.no_expiry {
        changes.push(("expires_at", None));
    }
    if let Some(limit) = args.max_concurrency {
        changes.push(("max_concurrency", Some(config_edit::int_item(limit.into()))));
    } else if args.no_concurrency_limit {
        changes.push(("max_concurrency", None));
    }
    if let Some(budget) = args.budget_tokens {
        changes.push((
            "budget_tokens",
            Some(config_edit::int_item(budget_item(budget)?)),
        ));
    } else if args.no_budget {
        changes.push(("budget_tokens", None));
    }
    // Lifting the budget forgets what it tracked, so a later budget starts
    // from zero instead of inheriting old consumption.
    let reset_usage = args.reset_usage || args.no_budget;
    if changes.is_empty() && !reset_usage {
        return Err(UmspError::usage(
            "nothing to update; pass at least one limit flag (see `umsp client update --help`)",
        ));
    }

    let mut doc = ConfigDoc::load(path)?;
    for (field, value) in changes {
        let updated = match value {
            Some(item) => config_edit::set_field_in_table_array(
                &mut doc.doc,
                "clients",
                "name",
                &args.name,
                field,
                item,
            ),
            None => config_edit::remove_field_in_table_array(
                &mut doc.doc,
                "clients",
                "name",
                &args.name,
                field,
            ),
        };
        if !updated {
            return Err(UmspError::other(
                "UPDATE",
                "client entry could not be updated",
            ));
        }
    }
    doc.save()?;
    if reset_usage {
        // Written before the reload signal, so the server re-reads it.
        crate::limits::BudgetStore::load(&existing.server.state_path())
            .reset(&args.name)
            .map_err(|e| UmspError::other("BUDGET", format!("could not reset usage: {e}")))?;
    }
    let cfg = after_edit(path, no_reload)?;
    let client = cfg
        .client(&args.name)
        .ok_or_else(|| UmspError::other("UPDATE", "client entry vanished after update"))?;
    let limits = client_limits_json(client);
    crate::commands::emit(
        json,
        json!({"client": {"name": client.name, "limits": limits}}),
        || {
            format!(
                "updated client {}: {}",
                client.name,
                limits_summary(&limits)
            )
        },
    )
}

/// TOML integers are i64; reject budgets that would not round-trip.
fn budget_item(budget: u64) -> Result<i64> {
    i64::try_from(budget).map_err(|_| UmspError::usage("--budget-tokens is too large"))
}

/// The optional per-client limits, `null` where unlimited.
fn client_limits_json(client: &crate::config::Client) -> Value {
    json!({
        "expires_at": client.expires_at,
        "max_concurrency": client.max_concurrency,
        "budget_tokens": client.budget_tokens,
    })
}

fn limits_summary(limits: &Value) -> String {
    let expires = limits["expires_at"].as_str().unwrap_or("never");
    let concurrency = limits["max_concurrency"]
        .as_u64()
        .map(|n| n.to_string())
        .unwrap_or_else(|| "unlimited".to_string());
    let budget = limits["budget_tokens"]
        .as_u64()
        .map(|n| format!("{n} tokens"))
        .unwrap_or_else(|| "none".to_string());
    format!("expires {expires}, concurrency {concurrency}, budget {budget}")
}

fn client_remove(path: &Path, name: &str, json: bool, no_reload: bool) -> Result<i32> {
    let mut doc = ConfigDoc::load(path)?;
    if !config_edit::remove_from_table_array(&mut doc.doc, "clients", "name", name) {
        return Err(UmspError::not_found(format!("client '{name}' not found")));
    }
    doc.save()?;
    // A re-added client with the same name must not inherit the old token
    // consumption.
    let cfg = Config::load(path)?;
    crate::limits::BudgetStore::load(&cfg.server.state_path())
        .reset(name)
        .map_err(|e| UmspError::other("BUDGET", format!("could not clear token usage: {e}")))?;
    after_edit(path, no_reload)?;
    crate::commands::emit(json, json!({"removed": name}), || {
        format!("revoked client {name}")
    })
}

fn client_rotate(path: &Path, name: &str, json: bool, no_reload: bool) -> Result<i32> {
    let existing = Config::load(path)?;
    if existing.client(name).is_none() {
        return Err(UmspError::not_found(format!("client '{name}' not found")));
    }
    let plaintext = keys::generate_key();
    let hash = keys::hash_key(&plaintext);
    let prefix = keys::key_prefix(&plaintext);

    let mut doc = ConfigDoc::load(path)?;
    let updated_hash = config_edit::set_field_in_table_array(
        &mut doc.doc,
        "clients",
        "name",
        name,
        "key_hash",
        config_edit::str_item(&hash),
    );
    let updated_prefix = config_edit::set_field_in_table_array(
        &mut doc.doc,
        "clients",
        "name",
        name,
        "key_prefix",
        config_edit::str_item(&prefix),
    );
    if !updated_hash || !updated_prefix {
        return Err(UmspError::other(
            "ROTATE",
            "client entry could not be updated",
        ));
    }
    doc.save()?;
    after_edit(path, no_reload)?;

    let value = json!({"client": {"name": name, "key": plaintext, "key_prefix": prefix}});
    if json {
        crate::commands::emit_json(crate::server::success_json(value));
    } else {
        println!("client {name} rotated");
        println!("new key (shown once): {plaintext}");
    }
    Ok(0)
}
