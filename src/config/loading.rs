use std::path::{Path, PathBuf};

use super::{Config, Issue, ServerConfig};
use crate::error::{Result, UmspError};
use crate::util::{expand_tilde, home_dir};

pub fn default_config_path() -> PathBuf {
    home_dir().join(".config/umsp/config.toml")
}

pub fn default_env_path() -> PathBuf {
    home_dir().join(".config/umsp/env")
}

/// Directory of per-provider OAuth sessions, next to the config file.
///
/// `{config_dir}/sessions/<provider-id>.json`. Each oauth provider has its own
/// file, so two Grok subscriptions never share a refresh token.
pub fn sessions_dir(config_path: &Path) -> PathBuf {
    config_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .join("sessions")
}

pub fn default_state_dir() -> PathBuf {
    home_dir().join(".local/share/umsp")
}

impl ServerConfig {
    pub fn state_path(&self) -> PathBuf {
        expand_tilde(&self.state_dir)
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.state_path().join("logs")
    }

    pub fn pid_file(&self) -> PathBuf {
        self.state_path().join("umsp.pid")
    }
}

impl Config {
    pub fn resolve_path(flag: Option<&Path>) -> PathBuf {
        if let Some(p) = flag {
            return p.to_path_buf();
        }
        if let Some(p) = std::env::var_os("UMSP_CONFIG") {
            return PathBuf::from(p);
        }
        default_config_path()
    }

    pub fn resolve_env_path() -> PathBuf {
        if let Some(p) = std::env::var_os("UMSP_ENV_FILE") {
            return PathBuf::from(p);
        }
        default_env_path()
    }

    /// Parse a config file. Does not run validation; callers decide how strict to be.
    pub fn load(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path).map_err(|e| {
            UmspError::config(format!("cannot read config {}: {e}", path.display()))
        })?;
        let cfg: Config = toml::from_str(&raw).map_err(|e| {
            UmspError::config(format!("cannot parse config {}: {e}", path.display()))
        })?;
        let mut cfg = cfg;
        cfg.apply_env_overrides();
        Ok(cfg)
    }

    /// Environment overrides below CLI flags: `UMSP_STATE_DIR`.
    fn apply_env_overrides(&mut self) {
        if let Ok(dir) = std::env::var("UMSP_STATE_DIR") {
            let dir = dir.trim();
            if !dir.is_empty() {
                self.server.state_dir = dir.to_string();
            }
        }
    }

    /// Parse + validate, failing on any error-level issue. Used by `serve`.
    pub fn load_checked(path: &Path) -> Result<Self> {
        let cfg = Self::load(path)?;
        let issues = cfg.validate();
        let errors: Vec<&Issue> = issues.iter().filter(|i| i.level == "error").collect();
        if !errors.is_empty() {
            let joined = errors
                .iter()
                .map(|i| format!("{}: {}", i.code, i.message))
                .collect::<Vec<_>>()
                .join("; ");
            return Err(UmspError::config(joined));
        }
        Ok(cfg)
    }

    /// Load a config for CLI commands: falls back to defaults when the file is absent.
    pub fn load_or_default(path: &Path) -> Result<Self> {
        if path.exists() {
            Self::load(path)
        } else {
            let mut cfg = Config {
                server: ServerConfig::default(),
                providers: Vec::new(),
                models: Vec::new(),
                clients: Vec::new(),
            };
            cfg.apply_env_overrides();
            Ok(cfg)
        }
    }
}
