//! ASDF CLI entry point.
//!
//! Loads one or more `.asdf` source files, starts the runtime interpreter,
//! optionally launches an embedded HTTP/WebSocket API server, and drops into
//! an interactive REPL (unless `--no-repl` is set).
//!
//! # Usage
//!
//! ```text
//! asdf [OPTIONS] [FILES...]
//! ```

mod config;
mod repl;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, bail};
use clap::Parser;
use tracing::{info, warn};
use tracing_subscriber::{
    EnvFilter, Layer, filter::Targets, layer::SubscriberExt, util::SubscriberInitExt,
};

// ── Log file writer ───────────────────────────────────────────────────────────

/// Cloneable file writer for use as a `tracing_subscriber` MakeWriter.
#[derive(Clone)]
struct FileWriter(std::sync::Arc<std::sync::Mutex<std::io::BufWriter<std::fs::File>>>);

impl std::io::Write for FileWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let clean = strip_ansi(buf);
        let mut guard = self.0.lock().unwrap();
        guard.write_all(&clean)?;
        guard.flush()?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.lock().unwrap().flush()
    }
}

fn strip_ansi(buf: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(buf.len());
    let mut i = 0;
    while i < buf.len() {
        if buf[i] == 0x1b && i + 1 < buf.len() && buf[i + 1] == b'[' {
            i += 2;
            while i < buf.len() && !buf[i].is_ascii_alphabetic() {
                i += 1;
            }
            if i < buf.len() {
                i += 1;
            }
        } else {
            out.push(buf[i]);
            i += 1;
        }
    }
    out
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for FileWriter {
    type Writer = Self;
    fn make_writer(&'a self) -> Self {
        self.clone()
    }
}

impl FileWriter {
    fn open(path: &str) -> anyhow::Result<Self> {
        if let Some(parent) = std::path::Path::new(path).parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|e| anyhow::anyhow!("cannot create log dir {}: {e}", parent.display()))?;
        }
        let f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(|e| anyhow::anyhow!("cannot open log file {path}: {e}"))?;
        Ok(Self(std::sync::Arc::new(std::sync::Mutex::new(
            std::io::BufWriter::new(f),
        ))))
    }
}

fn level_from_str(s: &str) -> tracing::Level {
    match s.to_ascii_lowercase().as_str() {
        "error" => tracing::Level::ERROR,
        "warn" => tracing::Level::WARN,
        "debug" => tracing::Level::DEBUG,
        "trace" => tracing::Level::TRACE,
        _ => tracing::Level::INFO,
    }
}

use asdf_api::{ApiConfig, ApiServer};
use asdf_core::runtime::Interpreter;
use asdf_executor::{core_impl::SharedExecutor, executor::BackendExecutor};
use asdf_parser::{loader, parser, preprocessor};
use asdf_planner::SmartPlanner;

use config::AsdfConfig;

// ── CLI args ─────────────────────────────────────────────────────────────────

#[derive(Debug, Parser)]
#[command(
    name = "asdf",
    about = "Active-knowledge Status-driven Data Flow runtime",
    version
)]
struct Cli {
    /// One or more `.asdf` source files to load.
    #[arg(value_name = "FILE")]
    files: Vec<PathBuf>,

    /// Do not open the interactive REPL (run server only, exit on Ctrl-C).
    #[arg(long)]
    no_repl: bool,

    /// Task to activate on startup (requires at least one model file).
    #[arg(long, value_name = "TASK")]
    task: Option<String>,

    /// Model to activate (defaults to the first model found in the files).
    #[arg(long, value_name = "MODEL")]
    model: Option<String>,

    /// Path to a TOML config file (overrides ./asdf.toml and ~/.config/asdf/config.toml).
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,

    /// Override the server bind host.
    #[arg(long, value_name = "HOST")]
    host: Option<String>,

    /// Override the server port.
    #[arg(long, value_name = "PORT")]
    port: Option<u16>,
}

// ── Main ─────────────────────────────────────────────────────────────────────

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    // 1. Load configuration
    let mut cfg = AsdfConfig::load(cli.config.as_deref())?;
    if let Some(h) = cli.host {
        cfg.server.host = h;
    }
    if let Some(p) = cli.port {
        cfg.server.port = p;
    }

    // 2. Init tracing — console (CLI events only) + optional per-channel log files.

    // Console: show only asdf_cli-target events so the terminal is not spammed
    // by repeated runtime/server/executor messages.
    let console = tracing_subscriber::fmt::layer()
        .with_target(false)
        .compact()
        .with_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("asdf_cli=info")),
        );

    // Server log: HTTP/WebSocket events from asdf_api.
    let server_layer = cfg
        .log
        .server
        .file
        .as_deref()
        .and_then(|p| match FileWriter::open(p) {
            Ok(w) => {
                let level = level_from_str(&cfg.log.server.level);
                Some(
                    tracing_subscriber::fmt::layer()
                        .with_target(true)
                        .with_ansi(false)
                        .with_writer(w)
                        .with_filter(
                            Targets::new()
                                .with_target("asdf_api", level)
                                .with_target("tower_http", level),
                        ),
                )
            }
            Err(e) => {
                eprintln!("WARN: cannot open server log: {e}");
                None
            }
        });

    // Executor log: session, registration, gRPC frames from asdf_executor.
    let executor_layer = cfg
        .log
        .executor
        .file
        .as_deref()
        .and_then(|p| match FileWriter::open(p) {
            Ok(w) => {
                let level = level_from_str(&cfg.log.executor.level);
                Some(
                    tracing_subscriber::fmt::layer()
                        .with_target(true)
                        .with_ansi(false)
                        .with_writer(w)
                        .with_filter(Targets::new().with_target("asdf_executor", level)),
                )
            }
            Err(e) => {
                eprintln!("WARN: cannot open executor log: {e}");
                None
            }
        });

    // Runtime log: operation execution, planning from asdf_core + asdf_planner.
    let runtime_layer = cfg
        .log
        .runtime
        .file
        .as_deref()
        .and_then(|p| match FileWriter::open(p) {
            Ok(w) => {
                let level = level_from_str(&cfg.log.runtime.level);
                Some(
                    tracing_subscriber::fmt::layer()
                        .with_target(true)
                        .with_ansi(false)
                        .with_writer(w)
                        .with_filter(
                            Targets::new()
                                .with_target("asdf_core", level)
                                .with_target("asdf_planner", level),
                        ),
                )
            }
            Err(e) => {
                eprintln!("WARN: cannot open runtime log: {e}");
                None
            }
        });

    tracing_subscriber::registry()
        .with(console)
        .with(server_layer)
        .with(executor_layer)
        .with(runtime_layer)
        .init();

    // 3. Parse .asdf files → model definitions
    let mut all_defs = HashMap::new();
    let mut model_source_files: Vec<(String, PathBuf)> = Vec::new();
    for path in &cli.files {
        let src =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let pre = preprocessor::preprocess(&src)
            .map_err(|e| anyhow::anyhow!("preprocess error in {}: {e}", path.display()))?;
        let ast = parser::parse(&pre.source)
            .map_err(|e| anyhow::anyhow!("parse error in {}: {e}", path.display()))?;
        let defs = loader::load_program(&ast, &pre.inline_blocks)
            .map_err(|e| anyhow::anyhow!("load error in {}: {e}", path.display()))?;
        info!(target: "asdf_cli", file = %path.display(), models = defs.len(), "loaded");
        let abs_path = path.canonicalize().unwrap_or_else(|_| path.clone());
        for name in defs.keys() {
            model_source_files.push((name.clone(), abs_path.clone()));
        }
        all_defs.extend(defs);
    }

    if all_defs.is_empty() && !cli.files.is_empty() {
        bail!("no models found in the provided files");
    }

    // 4. Connect language backends (if configured)
    let mut backend_executor = BackendExecutor::new();
    for entry in &cfg.backends {
        info!(target: "asdf_cli", url = %entry.url, "connecting to backend");
        if let Err(e) = backend_executor.register_backend(&entry.url).await {
            warn!(target: "asdf_cli", url = %entry.url, error = %e, "backend connection failed");
        }
    }
    let executor = Arc::new(SharedExecutor::new(backend_executor));

    // 5. Create interpreter
    let mut interpreter =
        Interpreter::with_executor(all_defs, Arc::new(SmartPlanner::new()), executor)
            .context("failed to create interpreter")?;
    for (model_name, path) in model_source_files {
        interpreter.set_source_file(&model_name, path);
    }

    // 6. Wrap in shared state and build API server
    let api_config: ApiConfig = cfg.to_api_config();
    let server = ApiServer::new(interpreter, api_config.clone());
    let state = server.app_state();

    // 7. Activate startup task (if requested)
    if let Some(task) = &cli.task {
        let model_name = cli.model.clone().or_else(|| {
            state
                .interpreter
                .try_read()
                .ok()
                .and_then(|g| g.definitions().next().map(|(n, _)| n.to_owned()))
        });
        if let Some(model) = model_name {
            info!(target: "asdf_cli", model = %model, task = %task, "activating task");
            state
                .interpreter
                .write()
                .await
                .start(&model, task)
                .await
                .with_context(|| format!("starting {model}/{task}"))?;
            state.notify_instance_changed();
        } else {
            warn!(target: "asdf_cli", "--task given but no models loaded — skipping");
        }
    }

    // 8. Run API server or skip
    if cfg.server.enabled {
        eprintln!(
            "\n  ┌────────────────────────────────────────┐\n  │  ASDF  —  web UI at http://{}  │\n  └────────────────────────────────────────┘\n",
            api_config.socket_addr()
        );
        tokio::spawn(async move {
            if let Err(e) = server.serve().await {
                tracing::error!(target: "asdf_cli", "API server error: {e:#}");
            }
        });
    } else {
        info!(target: "asdf_cli", "server disabled — running in CLI-only mode");
        drop(server);
    }

    // 9. REPL or wait
    if cli.no_repl {
        tokio::signal::ctrl_c().await.context("ctrl-c signal")?;
        println!("\nShutting down.");
    } else {
        let state_clone = state.clone();
        tokio::task::spawn_blocking(move || {
            tokio::runtime::Handle::current().block_on(repl::run_repl(state_clone))
        })
        .await
        .context("REPL thread panicked")??;
    }

    // 10. Shutdown
    state.interpreter.read().await.shutdown().await;

    Ok(())
}
