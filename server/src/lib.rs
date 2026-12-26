pub mod config;
pub mod error;
pub mod i18n;
pub mod state;

use std::path::Path;

use axum::{
    Router,
    http::StatusCode,
    routing::{any, get},
};
use tower_http::services::{ServeDir, ServeFile};

use crate::{error::AppError, state::AppState};

// `t!` looks these up from the crate root.
rust_i18n::i18n!("locales", fallback = "en");

/// The API under `/api`, and the built web app from `web_dir` everywhere else.
pub fn app(state: AppState, web_dir: &Path) -> Router {
    let api = Router::new()
        .route("/health", get(health))
        .fallback(not_found)
        .method_not_allowed_fallback(method_not_allowed);

    // Unknown paths are client-side routes and get the SPA shell. Hashed
    // assets are the exception: a missing one must be a 404, not HTML.
    let assets = ServeDir::new(web_dir.join("_app"));
    let spa = ServeDir::new(web_dir).fallback(ServeFile::new(web_dir.join("index.html")));

    Router::new()
        .nest("/api", api)
        // `nest` does not route "/api/" to the nested fallback.
        .route("/api/", any(not_found))
        .nest_service("/_app", assets)
        .fallback_service(spa)
        .with_state(state)
}

async fn health() -> StatusCode {
    StatusCode::OK
}

async fn not_found() -> AppError {
    AppError(StatusCode::NOT_FOUND, "not_found")
}

async fn method_not_allowed() -> AppError {
    AppError(StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed")
}
