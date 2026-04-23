//! ASDF HTTP/WebSocket API server.
//!
//! Exposes the running interpreter over REST and WebSocket so the browser UI
//! (and external tools) can monitor and control active knowledge models in
//! real-time.

pub mod config;
pub mod generator;
pub mod handlers;
pub mod state;

pub use config::ApiConfig;
pub use state::{AppState, new_app_state};

use std::net::SocketAddr;

use anyhow::Context;
use tracing::info;

/// The embedded single-page frontend, compiled into the binary at build time.
static INDEX_HTML: &str = include_str!("../../frontend/index.html");

/// Manages the HTTP/WebSocket server lifecycle.
pub struct ApiServer {
    state: AppState,
    config: ApiConfig,
}

impl ApiServer {
    pub fn new(interpreter: asdf_core::runtime::Interpreter, config: ApiConfig) -> Self {
        Self {
            state: new_app_state(interpreter),
            config,
        }
    }

    /// Create from an existing shared state handle (CLI uses this after holding a reference).
    pub fn with_state(state: AppState, config: ApiConfig) -> Self {
        Self { state, config }
    }

    /// Returns a clone of the shared interpreter state handle.
    pub fn app_state(&self) -> AppState {
        self.state.clone()
    }

    /// Bind and serve until the process exits.
    pub async fn serve(self) -> anyhow::Result<()> {
        let addr = self.config.socket_addr();
        let router = handlers::build_router(self.state, INDEX_HTML);
        let listener = tokio::net::TcpListener::bind(&addr)
            .await
            .with_context(|| format!("failed to bind to {addr}"))?;

        info!(target: "asdf_api", %addr, "server listening");
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .context("server error")
    }
}
