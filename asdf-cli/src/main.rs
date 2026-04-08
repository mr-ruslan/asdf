//! ASDF CLI entry point.
//!
//! Loads one or more `.asdf` source files, starts the runtime interpreter,
//! launches an embedded HTTP/WebSocket API server (for the browser UI), and
//! drops into an interactive REPL (unless `--no-repl` is set).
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
use tracing_subscriber::EnvFilter;

use asdf_api::{ApiConfig, ApiServer};
use asdf_core::runtime::Interpreter;
use asdf_parser::{loader, parser, preprocessor};
use asdf_planner::planner::SimplePlanner;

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

    // 2. Init tracing
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(&cfg.log.level));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .compact()
        .init();

    // 3. Parse .asdf files → model definitions
    let mut all_defs = HashMap::new();
    for path in &cli.files {
        let src =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let pre = preprocessor::preprocess(&src)
            .map_err(|e| anyhow::anyhow!("preprocess error in {}: {e}", path.display()))?;
        let ast = parser::parse(&pre.source)
            .map_err(|e| anyhow::anyhow!("parse error in {}: {e}", path.display()))?;
        let defs = loader::load_program(&ast, &pre.inline_blocks)
            .map_err(|e| anyhow::anyhow!("load error in {}: {e}", path.display()))?;
        info!(file = %path.display(), models = defs.len(), "loaded");
        all_defs.extend(defs);
    }

    if all_defs.is_empty() && !cli.files.is_empty() {
        bail!("no models found in the provided files");
    }

    // 4. Create interpreter
    let interpreter = Interpreter::new(all_defs, Arc::new(SimplePlanner))
        .context("failed to create interpreter")?;

    // 5. Wrap in shared state and build API server
    let api_config: ApiConfig = cfg.to_api_config();
    let server = ApiServer::new(interpreter, api_config.clone());
    let state = server.app_state();

    // 6. Activate startup task (if requested)
    if let Some(task) = &cli.task {
        let model_name = cli.model.clone().or_else(|| {
            state
                .try_read()
                .ok()
                .and_then(|g| g.definitions().next().map(|(n, _)| n.to_owned()))
        });
        if let Some(model) = model_name {
            info!(model = %model, task = %task, "activating startup task");
            state
                .write()
                .await
                .start(&model, task)
                .await
                .with_context(|| format!("starting {model}/{task}"))?;
        } else {
            warn!("--task given but no models loaded — skipping");
        }
    }

    // 7. Print banner
    eprintln!(
        "\n  ┌────────────────────────────────────────┐\n  │  ASDF  —  web UI at http://{}  │\n  └────────────────────────────────────────┘\n",
        api_config.socket_addr()
    );

    // 8. Run API server in background
    tokio::spawn(async move {
        if let Err(e) = server.serve().await {
            tracing::error!("API server error: {e:#}");
        }
    });

    // 9. REPL or wait
    if cli.no_repl {
        // Block until Ctrl-C
        tokio::signal::ctrl_c().await.context("ctrl-c signal")?;
        println!("\nShutting down.");
    } else {
        // Run REPL in a blocking thread (rustyline uses blocking stdin)
        let state_clone = state.clone();
        tokio::task::spawn_blocking(move || {
            tokio::runtime::Handle::current().block_on(repl::run_repl(state_clone))
        })
        .await
        .context("REPL thread panicked")??;
    }

    Ok(())
}
