//! Configuration loading for the ASDF CLI.
//!
//! Search order (first match wins):
//!   1. Path supplied via `--config`
//!   2. `./asdf.toml` in the current directory
//!   3. `~/.config/asdf/config.toml`
//!   4. Built-in defaults

use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};

use asdf_api::ApiConfig;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AsdfConfig {
    #[serde(default)]
    pub server: ServerConfig,
    #[serde(default)]
    pub log: LogConfig,
    /// Language backend gRPC endpoints to connect on startup.
    #[serde(default)]
    pub backends: Vec<BackendEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackendEntry {
    /// gRPC URL, e.g. `"http://localhost:50051"`.
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    /// Set to `false` to disable the HTTP/WebSocket server (CLI-only mode).
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".to_owned(),
            port: 7070,
            enabled: true,
        }
    }
}

/// Per-channel log settings (level + optional output file).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogChannelConfig {
    /// Minimum log level: `"error"`, `"warn"`, `"info"`, `"debug"`, `"trace"`.
    pub level: String,
    /// If set, events for this channel are also written to this file path.
    #[serde(default)]
    pub file: Option<String>,
}

impl Default for LogChannelConfig {
    fn default() -> Self {
        Self {
            level: "info".to_owned(),
            file: None,
        }
    }
}

/// Three-channel log configuration: server, executor, runtime.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LogConfig {
    /// HTTP/WebSocket server logs (`asdf_api`).
    #[serde(default)]
    pub server: LogChannelConfig,
    /// Executor logs (`asdf_executor`): sessions, registrations, TTL, gRPC frames.
    #[serde(default)]
    pub executor: LogChannelConfig,
    /// Runtime logs (`asdf_core`, `asdf_planner`): operations, planning.
    #[serde(default)]
    pub runtime: LogChannelConfig,
}

impl AsdfConfig {
    /// Load config from the given explicit path, or fall back to defaults.
    pub fn load(explicit: Option<&Path>) -> anyhow::Result<Self> {
        if let Some(path) = explicit {
            return load_file(path).with_context(|| format!("reading config {}", path.display()));
        }
        let local = Path::new("asdf.toml");
        if local.exists() {
            return load_file(local).context("reading ./asdf.toml");
        }
        if let Some(home) = dirs_next(|| std::env::var("HOME").ok()) {
            let user = PathBuf::from(home).join(".config/asdf/config.toml");
            if user.exists() {
                return load_file(&user).with_context(|| format!("reading {}", user.display()));
            }
        }
        Ok(Self::default())
    }

    pub fn to_api_config(&self) -> ApiConfig {
        ApiConfig {
            host: self.server.host.clone(),
            port: self.server.port,
        }
    }
}

fn load_file(path: &Path) -> anyhow::Result<AsdfConfig> {
    let src = std::fs::read_to_string(path)?;
    toml::from_str(&src).context("invalid TOML")
}

fn dirs_next(get_home: impl Fn() -> Option<String>) -> Option<String> {
    get_home()
}
