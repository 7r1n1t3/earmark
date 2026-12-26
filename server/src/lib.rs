pub mod api;
pub mod auth;
pub mod cache;
pub mod config;
pub mod error;
pub mod i18n;
pub mod jobs;
pub mod limit;
pub mod mail;
pub mod perm;
pub mod seal;
pub mod state;
pub mod storage;

use std::{path::Path, sync::Arc};

use axum::{
    Router,
    extract::{Request, State},
    http::{
        HeaderValue, Method, StatusCode,
        header::{CACHE_CONTROL, ORIGIN},
    },
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{any, delete, get, patch, post, put},
};
use axum_login::AuthManagerLayerBuilder;
use sha2::{Digest, Sha256};
use tower_http::services::{ServeDir, ServeFile};
use tower_sessions::{Expiry, SessionManagerLayer, cookie::SameSite};
use tower_sessions_sqlx_store::PostgresStore;

use crate::{
    auth::{Backend, google, invite},
    error::AppError,
    jobs::{Jobs, process_audio::ProcessAudio, purge},
    mail::Mailer,
    state::AppState,
};

// `t!` looks these up from the crate root.
rust_i18n::i18n!("locales", fallback = "en");

/// The API under `/api`, and the built web app from `web_dir` everywhere else.
///
/// Sign-in needs the client's address, so serve it with
/// `into_make_service_with_connect_info::<SocketAddr>()`.
pub fn app(state: AppState, web_dir: &Path) -> Router {
    let sessions = SessionManagerLayer::new(PostgresStore::new(state.db.clone()))
        .with_secure(true)
        .with_http_only(true)
        .with_same_site(SameSite::Lax)
        .with_expiry(Expiry::OnInactivity(auth::SESSION_LIFETIME));
    let backend = Backend {
        db: state.db.clone(),
    };
    let api = Router::new()
        .route("/health", get(health))
        .route("/auth/login", post(auth::login))
        .route("/auth/logout", post(auth::logout))
        .route("/auth/totp/enroll", post(auth::totp::enroll))
        .route("/auth/totp/confirm", post(auth::totp::confirm))
        .route("/auth/totp/verify", post(auth::totp::verify))
        .route("/auth/providers", get(google::providers))
        .route("/auth/google/start", get(google::start))
        .route("/auth/google/callback", get(google::callback))
        .route("/auth/invite/{token}", post(invite::accept))
        .route("/auth/reset", post(invite::request_reset))
        .route("/auth/reset/{token}", post(invite::reset))
        .route("/admin/invites", post(invite::create))
        .route("/groups", get(api::groups::list).post(api::groups::create))
        .route(
            "/groups/{id}",
            patch(api::groups::patch).delete(api::groups::delete),
        )
        .route("/groups/{id}/restore", post(api::groups::restore))
        .route(
            "/groups/{id}/items",
            get(api::items::list).post(api::items::create),
        )
        .route("/groups/{id}/uploads", post(api::uploads::create))
        .route(
            "/uploads/{id}",
            get(api::uploads::get).patch(api::uploads::patch),
        )
        .route(
            "/items/{id}",
            patch(api::items::patch).delete(api::items::delete),
        )
        .route("/items/{id}/restore", post(api::items::restore))
        .route("/items/{id}/stream", get(api::stream::get))
        .route("/items/{id}/comment", put(api::comments::put))
        .route(
            "/groups/{id}/shares",
            get(api::share::list).post(api::share::create),
        )
        .route("/shares/{id}", delete(api::share::revoke))
        .route("/share/{token}/accept", post(api::share::accept))
        .route("/groups/{id}/members", get(api::share::members))
        .route(
            "/groups/{id}/members/{user}",
            delete(api::share::remove_member),
        )
        .route("/catalogue/search", get(api::catalogue::search))
        .route(
            "/groups/{id}/items/from-catalogue",
            post(api::catalogue::add),
        )
        .route(
            "/items/{id}/refresh-links",
            post(api::catalogue::refresh_links),
        )
        .route(
            "/trash",
            get(api::items::trash).delete(api::items::empty_trash),
        )
        .route("/me", get(api::me::get).patch(api::me::patch))
        .route("/me/password", post(api::me::password))
        .route("/me/google/link", post(google::link))
        .route("/me/google", delete(google::unlink))
        .fallback(not_found)
        .route_layer(middleware::from_fn_with_state(state.clone(), same_origin))
        // Set after the check, so a wrong method is still 405 and not 403.
        .method_not_allowed_fallback(method_not_allowed)
        .layer(AuthManagerLayerBuilder::new(backend, sessions).build());

    // Unknown paths are client-side routes and get the SPA shell. Hashed
    // assets are the exception: a missing one must be a 404, not HTML.
    let assets = ServeDir::new(web_dir.join("_app"));
    let spa = ServeDir::new(web_dir).fallback(ServeFile::new(web_dir.join("index.html")));

    let files = Router::new()
        .nest_service("/_app", assets)
        .fallback_service(spa)
        .layer(middleware::from_fn(cache_files));

    Router::new()
        .nest("/api", api)
        // `nest` does not route "/api/" to the nested fallback.
        .route("/api/", any(not_found))
        .fallback_service(files)
        .with_state(state)
}

/// A hashed asset never changes. Everything else of the web app is asked about
/// each time, so that no browser keeps the old app after an upgrade.
async fn cache_files(request: Request, next: Next) -> Response {
    let hashed = request.uri().path().starts_with("/_app/immutable/");
    let mut response = next.run(request).await;
    let status = response.status();
    let found = status.is_success() || status == StatusCode::NOT_MODIFIED;
    let value = if hashed && found {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static(value));
    response
}

/// The queue with every kind of job but those of [`delete_jobs`] and
/// [`audio_jobs`]. Mail goes through `mailer`.
pub fn jobs(state: &AppState, mailer: Arc<dyn Mailer>) -> Jobs {
    let deliver = mail::Deliver {
        mailer,
        sealer: state.sealer.clone(),
    };
    Jobs::new(state.db.clone())
        .handle(mail::JOB, deliver)
        .handle(invite::RESET_JOB, invite::ResetMail(state.clone()))
}

/// The queue of stored files to remove. It has a worker of its own, so that
/// mail does not wait for a storage that hangs.
pub fn delete_jobs(state: &AppState) -> Jobs {
    Jobs::new(state.db.clone()).handle(purge::JOB, purge::DeleteFile(state.storage.clone()))
}

/// The queue of conversions. It has a worker of its own, so that one file is
/// converted at a time and nothing else waits for it.
pub fn audio_jobs(state: &AppState) -> Jobs {
    Jobs::new(state.db.clone()).handle(api::uploads::PROCESS_JOB, ProcessAudio::new(state))
}

/// A new secret for a link: 256 random bits in base64url.
pub(crate) fn new_token() -> String {
    data_encoding::BASE64URL_NOPAD.encode(&random::<32>())
}

/// What the database keeps of a token.
pub(crate) fn token_hash(token: &str) -> Vec<u8> {
    Sha256::digest(token).to_vec()
}

pub(crate) fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).expect("the system's random number generator");
    bytes
}

/// Refuses a change that a page of another origin asked the browser to make.
async fn same_origin(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let reads = matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    );
    let origin = request.headers().get(ORIGIN);
    if reads || origin.is_some_and(|origin| origin.as_bytes() == state.origin.as_bytes()) {
        next.run(request).await
    } else {
        AppError(StatusCode::FORBIDDEN, "bad_origin").into_response()
    }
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
