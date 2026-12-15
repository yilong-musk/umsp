use std::path::Path;

use serde_json::{Value, json};
use toml_edit::Table;

use crate::cli::{ModelAddArgs, ModelBackendCmd, ModelCmd};
use crate::commands::config_edit::{self, ConfigDoc};
use crate::config::Config;
use crate::error::{EXIT_USAGE, Result, UmspError};
use crate::registry;

use super::after_edit;

pub fn run_model(path: &Path, cmd: ModelCmd, json: bool, no_reload: bool) -> Result<i32> {
    match cmd {
        ModelCmd::List { aliases } => {
            let cfg = crate::commands::load_config(path)?;
            let rows: Vec<Value> = cfg
                .models
                .iter()
                .map(|model| {
                    let mut row = registry::model_payload(model);
                    row["backends"] = json!(
                        model
                            .backends
                            .iter()
                            .map(|b| json!({"provider": b.provider, "upstream": b.upstream}))
                            .collect::<Vec<_>>()
                    );
                    row["aliases"] = json!(model.aliases);
                    row
                })
                .collect();
            let alias_rows: Vec<Value> = if aliases {
                registry::alias_table(&cfg)
                    .into_iter()
                    .map(|(alias, canonical)| json!({"alias": alias, "model": canonical}))
                    .collect()
            } else {
                Vec::new()
            };
            if json {
                let mut payload = json!({"ok": true, "models": rows});
                if aliases {
                    payload["aliases"] = json!(alias_rows);
                }
                crate::commands::emit_json(payload);
            } else if rows.is_empty() {
                println!("no models configured");
            } else {
                for model in &cfg.models {
                    let backends: Vec<String> = model
                        .backends
                        .iter()
                        .map(|b| format!("{}:{}", b.provider, b.upstream))
                        .collect();
                    println!(
                        "{:<32} ctx:{:<9} max:{:<8} {:<24} backends: {}",
                        model.id,
                        model.context_length,
                        model.max_completion_tokens,
                        model.display_name.as_deref().unwrap_or("-"),
                        backends.join(", ")
                    );
                }
                for row in &alias_rows {
                    println!(
                        "alias {:<28} -> {}",
                        row["alias"].as_str().unwrap_or("-"),
                        row["model"].as_str().unwrap_or("-")
                    );
                }
            }
            Ok(0)
        }
        ModelCmd::Add(args) => add_model(path, *args, json, no_reload),
        ModelCmd::Backend { cmd } => run_model_backend(path, cmd, json, no_reload),
        ModelCmd::Remove { id } => {
            let mut doc = ConfigDoc::load(path)?;
            if !config_edit::remove_from_table_array(&mut doc.doc, "models", "id", &id) {
                return Err(UmspError::not_found(format!("model '{id}' not found")));
            }
            doc.save()?;
            after_edit(path, no_reload)?;
            crate::commands::emit(json, json!({"removed": id}), || {
                format!("removed model {id}")
            })
        }
    }
}

fn run_model_backend(
    path: &Path,
    cmd: ModelBackendCmd,
    json: bool,
    no_reload: bool,
) -> Result<i32> {
    match cmd {
        ModelBackendCmd::Add {
            model,
            backend,
            first,
        } => add_backend(path, &model, &backend, first, json, no_reload),
        ModelBackendCmd::Remove { model, provider } => {
            remove_backend(path, &model, &provider, json, no_reload)
        }
    }
}

fn parse_backend(spec: &str) -> Result<(String, String)> {
    let Some((provider, upstream)) = spec.split_once(':') else {
        return Err(UmspError::usage(format!(
            "backend '{spec}' must be provider:upstream"
        )));
    };
    let (provider, upstream) = (provider.trim(), upstream.trim());
    if provider.is_empty() || upstream.is_empty() {
        return Err(UmspError::usage(format!(
            "backend '{spec}' must be provider:upstream"
        )));
    }
    Ok((provider.to_string(), upstream.to_string()))
}

fn model_table<'a>(doc: &'a mut toml_edit::DocumentMut, id: &str) -> Option<&'a mut Table> {
    let models = doc.get_mut("models")?.as_array_of_tables_mut()?;
    models
        .iter_mut()
        .find(|table| table.get("id").and_then(toml_edit::Item::as_str) == Some(id))
}

fn backends_json(cfg: &Config, model_id: &str) -> Vec<Value> {
    cfg.model(model_id)
        .map(|model| {
            model
                .backends
                .iter()
                .map(|b| json!({"provider": b.provider, "upstream": b.upstream}))
                .collect()
        })
        .unwrap_or_default()
}

fn add_backend(
    path: &Path,
    model_id: &str,
    spec: &str,
    first: bool,
    json: bool,
    no_reload: bool,
) -> Result<i32> {
    let (provider, upstream) = parse_backend(spec)?;
    let cfg = crate::commands::load_config(path)?;
    let Some(model) = cfg.model(model_id) else {
        return Err(UmspError::not_found(format!(
            "model '{model_id}' not found"
        )));
    };
    if cfg.provider(&provider).is_none() {
        return Err(UmspError::not_found(format!(
            "provider '{provider}' not found; run `umsp provider add` first"
        )));
    }
    if model
        .backends
        .iter()
        .any(|b| b.provider == provider && b.upstream == upstream)
    {
        return Err(UmspError::new(
            "BACKEND_EXISTS",
            format!("model '{model_id}' already has backend {provider}:{upstream}"),
            EXIT_USAGE,
        ));
    }

    let mut doc = ConfigDoc::load(path)?;
    {
        let table = model_table(&mut doc.doc, model_id).ok_or_else(|| {
            UmspError::config(format!(
                "model '{model_id}' is missing from the config file"
            ))
        })?;
        match table.get_mut("backends") {
            Some(toml_edit::Item::Value(toml_edit::Value::Array(array))) => {
                let mut inline = toml_edit::InlineTable::new();
                inline.insert("provider", toml_edit::Value::from(provider.as_str()));
                inline.insert("upstream", toml_edit::Value::from(upstream.as_str()));
                let value = toml_edit::Value::InlineTable(inline);
                if first {
                    array.insert(0, value);
                } else {
                    array.push(value);
                }
            }
            Some(toml_edit::Item::ArrayOfTables(tables)) => {
                let mut entry = Table::new();
                entry.insert("provider", config_edit::str_item(&provider));
                entry.insert("upstream", config_edit::str_item(&upstream));
                if first {
                    tables.insert(0, entry);
                } else {
                    tables.push(entry);
                }
            }
            _ => {
                return Err(UmspError::config(format!(
                    "model '{model_id}' has no `backends` list to edit"
                )));
            }
        }
    }
    doc.save()?;
    let cfg = after_edit(path, no_reload)?;
    let rows = backends_json(&cfg, model_id);
    crate::commands::emit(json, json!({"model": model_id, "backends": rows}), || {
        format!("added backend {provider}:{upstream} to {model_id}")
    })
}

fn remove_backend(
    path: &Path,
    model_id: &str,
    provider: &str,
    json: bool,
    no_reload: bool,
) -> Result<i32> {
    let cfg = crate::commands::load_config(path)?;
    let Some(model) = cfg.model(model_id) else {
        return Err(UmspError::not_found(format!(
            "model '{model_id}' not found"
        )));
    };
    let hits = model
        .backends
        .iter()
        .filter(|b| b.provider == provider)
        .count();
    if hits == 0 {
        return Err(UmspError::not_found(format!(
            "model '{model_id}' has no backend from provider '{provider}'"
        )));
    }
    if hits == model.backends.len() {
        return Err(UmspError::usage(format!(
            "refusing to remove the last backend of '{model_id}'; add another one first"
        )));
    }

    let mut doc = ConfigDoc::load(path)?;
    {
        let table = model_table(&mut doc.doc, model_id).ok_or_else(|| {
            UmspError::config(format!(
                "model '{model_id}' is missing from the config file"
            ))
        })?;
        match table.get_mut("backends") {
            Some(toml_edit::Item::Value(toml_edit::Value::Array(array))) => {
                let mut keep = toml_edit::Array::new();
                for value in array.iter() {
                    let entry_provider = value
                        .as_inline_table()
                        .and_then(|t| t.get("provider"))
                        .and_then(|v| v.as_str());
                    if entry_provider != Some(provider) {
                        keep.push(value.clone());
                    }
                }
                *array = keep;
            }
            Some(toml_edit::Item::ArrayOfTables(tables)) => {
                let mut index = 0;
                while index < tables.len() {
                    let entry_provider = tables
                        .get(index)
                        .and_then(|t| t.get("provider"))
                        .and_then(toml_edit::Item::as_str);
                    if entry_provider == Some(provider) {
                        tables.remove(index);
                    } else {
                        index += 1;
                    }
                }
            }
            _ => {
                return Err(UmspError::config(format!(
                    "model '{model_id}' has no `backends` list to edit"
                )));
            }
        }
    }
    doc.save()?;
    let cfg = after_edit(path, no_reload)?;
    let rows = backends_json(&cfg, model_id);
    crate::commands::emit(json, json!({"model": model_id, "backends": rows}), || {
        format!("removed provider '{provider}' from {model_id}")
    })
}

fn add_model(path: &Path, args: ModelAddArgs, json: bool, no_reload: bool) -> Result<i32> {
    if !path.exists() {
        return Err(UmspError::config(format!(
            "{} does not exist; run `umsp init` first",
            path.display()
        )));
    }
    let existing = Config::load(path)?;
    if existing.model(&args.id).is_some() {
        return Err(UmspError::new(
            "MODEL_EXISTS",
            format!("model '{}' already exists", args.id),
            EXIT_USAGE,
        ));
    }

    // `provider:upstream`; the order in which they are given is the priority.
    let mut parsed: Vec<(String, String)> = Vec::new();
    for raw in &args.backends {
        let Some((provider, upstream)) = raw.split_once(':') else {
            return Err(UmspError::usage(format!(
                "backend '{raw}' must be provider:upstream"
            )));
        };
        let (provider, upstream) = (provider.trim(), upstream.trim());
        if provider.is_empty() || upstream.is_empty() {
            return Err(UmspError::usage(format!(
                "backend '{raw}' must be provider:upstream"
            )));
        }
        if existing.provider(provider).is_none() {
            return Err(UmspError::not_found(format!(
                "provider '{provider}' not found; add it first"
            )));
        }
        parsed.push((provider.to_string(), upstream.to_string()));
    }

    let mut doc = ConfigDoc::load(path)?;
    let mut table = Table::new();
    table.insert("id", config_edit::str_item(&args.id));

    let mut backends = toml_edit::Array::new();
    for (provider, upstream) in &parsed {
        let mut inline = toml_edit::InlineTable::new();
        inline.insert("provider", toml_edit::Value::from(provider.as_str()));
        inline.insert("upstream", toml_edit::Value::from(upstream.as_str()));
        backends.push(toml_edit::Value::InlineTable(inline));
    }
    table.insert("backends", toml_edit::value(backends));
    if !args.aliases.is_empty() {
        table.insert("aliases", config_edit::str_array_item(&args.aliases));
    }
    if let Some(ctx) = args.context_length {
        table.insert("context_length", config_edit::int_item(ctx as i64));
    }
    if let Some(max) = args.max_completion_tokens {
        table.insert("max_completion_tokens", config_edit::int_item(max as i64));
    }
    if !args.capabilities.is_empty() {
        table.insert(
            "capabilities",
            config_edit::str_array_item(&args.capabilities),
        );
    }
    if let Some(display) = &args.display_name {
        table.insert("display_name", config_edit::str_item(display));
    }
    if let Some(description) = &args.description {
        table.insert("description", config_edit::str_item(description));
    }
    table.insert("created", config_edit::int_item(args.created));
    doc.ensure_table("models").push(table);
    doc.save()?;
    after_edit(path, no_reload)?;

    let backends_json: Vec<Value> = parsed
        .iter()
        .map(|(provider, upstream)| json!({"provider": provider, "upstream": upstream}))
        .collect();
    let value = json!({"model": {"id": args.id, "backends": backends_json}});
    crate::commands::emit(json, value, || format!("added model {}", args.id))
}

#[cfg(test)]
mod tests {
    use super::super::temp_config;
    use super::*;

    fn backends(path: &Path, model: &str) -> Vec<String> {
        Config::load(path)
            .unwrap()
            .model(model)
            .unwrap()
            .backends
            .iter()
            .map(|b| format!("{}:{}", b.provider, b.upstream))
            .collect()
    }

    #[test]
    fn backend_add_appends_and_first_prepends() {
        let path = temp_config("backend-order");
        add_backend(
            &path,
            "claude-haiku-5.5",
            "deepseek:deepseek-flash",
            false,
            true,
            true,
        )
        .unwrap();
        assert_eq!(
            backends(&path, "claude-haiku-5.5"),
            vec!["open-design:claude-haiku-5.5", "deepseek:deepseek-flash"]
        );
        add_backend(
            &path,
            "claude-haiku-5.5",
            "deepseek:deepseek-chat",
            true,
            true,
            true,
        )
        .unwrap();
        assert_eq!(
            backends(&path, "claude-haiku-5.5")[0],
            "deepseek:deepseek-chat"
        );
    }

    #[test]
    fn backend_add_rejects_duplicates_and_unknown_providers() {
        let path = temp_config("backend-dup");
        let err = add_backend(
            &path,
            "claude-haiku-5.5",
            "open-design:claude-haiku-5.5",
            false,
            true,
            true,
        )
        .unwrap_err();
        assert_eq!(err.code, "BACKEND_EXISTS");

        let err = add_backend(&path, "claude-haiku-5.5", "nope:x", false, true, true).unwrap_err();
        assert_eq!(err.code, "NOT_FOUND");

        let err = add_backend(
            &path,
            "claude-haiku-5.5",
            "not-a-backend",
            false,
            true,
            true,
        )
        .unwrap_err();
        assert_eq!(err.code, "USAGE");
    }

    #[test]
    fn backend_remove_never_leaves_a_model_without_backends() {
        let path = temp_config("backend-remove");
        let err = remove_backend(&path, "claude-haiku-5.5", "open-design", true, true).unwrap_err();
        assert!(err.message.contains("last backend"));

        add_backend(
            &path,
            "claude-haiku-5.5",
            "deepseek:deepseek-flash",
            false,
            true,
            true,
        )
        .unwrap();
        remove_backend(&path, "claude-haiku-5.5", "open-design", true, true).unwrap();
        assert_eq!(
            backends(&path, "claude-haiku-5.5"),
            vec!["deepseek:deepseek-flash"]
        );
    }
}
