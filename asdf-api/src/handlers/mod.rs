//! Route registration and shared handler utilities.

pub mod models;
pub mod ws;

use std::net::SocketAddr;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::Request;
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{get, post, put};
use tower_http::cors::CorsLayer;
use tower_http::trace::TraceLayer;

use crate::state::AppState;

/// Middleware: log each HTTP request at INFO level with client address.
async fn log_requests(req: Request<Body>, next: Next) -> Response {
    let client = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ci| ci.0.to_string())
        .unwrap_or_else(|| "-".to_owned());
    tracing::info!(
        target: "asdf_api",
        method = %req.method(),
        path = req.uri().path(),
        client = %client,
        "request",
    );
    next.run(req).await
}

/// Build the full axum router.
pub fn build_router(state: AppState, index_html: &'static str) -> Router {
    let api = Router::new()
        // ── Runtime read/write ───────────────────────────────────────────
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
        // ── Model definition CRUD ────────────────────────────────────────
        .route(
            "/api/models/{name}/def/streams",
            post(models::def_add_stream),
        )
        .route(
            "/api/models/{name}/def/streams/{key}",
            put(models::def_update_stream).delete(models::def_delete_stream),
        )
        .route(
            "/api/models/{name}/def/streams/{key}/rename",
            post(models::def_rename_stream),
        )
        .route(
            "/api/models/{name}/def/statuses",
            post(models::def_add_status),
        )
        .route(
            "/api/models/{name}/def/statuses/{key}",
            put(models::def_update_status).delete(models::def_delete_status),
        )
        .route(
            "/api/models/{name}/def/operations",
            post(models::def_add_operation),
        )
        .route(
            "/api/models/{name}/def/operations/{key}",
            put(models::def_update_operation).delete(models::def_delete_operation),
        )
        .route("/api/models/{name}/def/goals", post(models::def_add_goal))
        .route(
            "/api/models/{name}/def/goals/{key}",
            put(models::def_update_goal).delete(models::def_delete_goal),
        )
        .route("/api/models/{name}/def/tasks", post(models::def_add_task))
        .route(
            "/api/models/{name}/def/tasks/{key}",
            put(models::def_update_task).delete(models::def_delete_task),
        )
        // ── Source generation + save ─────────────────────────────────────
        .route("/api/models/{name}/source", get(models::get_source))
        .route("/api/models/{name}/source/save", post(models::save_source))
        // ── WebSocket ────────────────────────────────────────────────────
        .route("/ws/{name}", get(ws::ws_handler))
        .with_state(state);

    Router::new()
        .route(
            "/",
            get(move || async move { axum::response::Html(index_html) }),
        )
        .merge(api)
        .layer(TraceLayer::new_for_http())
        .layer(middleware::from_fn(log_requests))
        .layer(CorsLayer::permissive())
}
