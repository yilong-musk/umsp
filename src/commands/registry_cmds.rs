//! Comment-preserving registry edits and gateway queries.

mod client;
mod gateway;
mod model;
mod provider;

use std::path::Path;

use crate::config::Config;
use crate::error::Result;

pub(super) use client::{run_client, run_key};
pub(super) use gateway::run_catalog;
pub(super) use model::run_model;
pub(super) use provider::{run_provider, run_vendor};

fn after_edit(path: &Path, no_reload: bool) -> Result<Config> {
    let cfg = Config::load(path)?;
    if !no_reload {
        crate::server::reload_running_server(&cfg);
    }
    Ok(cfg)
}

#[cfg(test)]
fn temp_config(tag: &str) -> std::path::PathBuf {
    use crate::config::CONFIG_TEMPLATE;

    let dir = std::env::temp_dir().join(format!("umsp-reg-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{tag}.toml"));
    std::fs::write(&path, CONFIG_TEMPLATE).unwrap();
    path
}
