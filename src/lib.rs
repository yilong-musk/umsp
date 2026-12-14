//! umsp — lightweight local AI gateway: one binary, three protocols.
//!
//! Chat Completions, Responses and Messages share one registry, one key set
//! and one router. The library target exists so integration tests can drive
//! the real router; the binary lives in `main.rs`.

pub mod adapter;
pub mod capacity;
pub mod catalog;
pub mod chatgpt_oauth;
pub mod circuit;
pub mod cli;
pub mod commands;
pub mod config;
pub mod envfile;
pub mod error;
pub mod grok_billing;
pub mod health;
pub mod keys;
pub mod limits;
pub mod metrics;
pub mod model_defaults;
pub mod pidfile;
pub mod quirks;
pub mod quota;
pub mod reasoning;
pub mod registry;
pub mod route;
pub mod server;
pub mod sessions;
pub mod sse;
pub mod stream;
pub mod translate;
pub mod upstream;
pub mod usage;
pub mod usage_archive;
pub mod util;
pub mod vendors;
