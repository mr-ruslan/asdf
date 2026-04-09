//! Route registration and shared handler utilities.

pub mod models;
pub mod ws;

use axum::Router;
use axum::routing::{get, post};
use tower_http::cors::CorsLayer;
use tower_http::trace::TraceLayer;

use crate::state::AppState;

/// Build the full axum router.
pub fn build_router(state: AppState, index_html: &'static str) -> Router {
    let api = Router::new()
        .route("/api/models", get(models::list_models))
        .route("/api/models/{name}", get(models::get_model))
        .route("/api/models/{name}/state", get(models::get_state))
        .route(
            "/api/models/{name}/statuses/{key}",
            post(models::set_status),
        )
        .route("/api/models/{name}/streams/{key}", post(models::set_stream))
        .route("/api/models/{name}/start", post(models::start_model))
        .route("/api/models/{name}/stop", post(models::stop_model))
        .route("/ws/{name}", get(ws::ws_handler))
        .with_state(state);

    Router::new()
        .route(
            "/",
            get(move || async move { axum::response::Html(index_html) }),
        )
        .merge(api)
        .layer(TraceLayer::new_for_http())
        .layer(CorsLayer::permissive())
}
