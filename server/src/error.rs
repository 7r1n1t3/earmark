use axum::{
    Json,
    extract::{FromRequest, Request},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::de::DeserializeOwned;

use crate::auth::Backend;

/// An API error: a status and a snake_case code the client translates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppError(pub StatusCode, pub &'static str);

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        (self.0, Json(serde_json::json!({ "code": self.1 }))).into_response()
    }
}

impl AppError {
    /// A failure that is not the client's doing: logged, and reported as such.
    pub(crate) fn internal(cause: &str) -> AppError {
        eprintln!("internal error: {cause}");
        AppError(StatusCode::INTERNAL_SERVER_ERROR, "internal")
    }
}

impl From<sqlx::Error> for AppError {
    fn from(error: sqlx::Error) -> AppError {
        // A database's own message holds no values; other messages might.
        AppError::internal(match &error {
            sqlx::Error::Database(e) => e.message(),
            _ => "database unavailable",
        })
    }
}

impl From<tower_sessions::session::Error> for AppError {
    fn from(_: tower_sessions::session::Error) -> AppError {
        AppError::internal("session store")
    }
}

impl From<axum_login::Error<Backend>> for AppError {
    fn from(error: axum_login::Error<Backend>) -> AppError {
        match error {
            axum_login::Error::Session(e) => e.into(),
            axum_login::Error::Backend(e) => e.into(),
        }
    }
}

/// `axum::Json` as a request body, rejected with a code like other errors.
pub struct ApiJson<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for ApiJson<T> {
    type Rejection = AppError;

    async fn from_request(request: Request, state: &S) -> Result<Self, AppError> {
        match Json::<T>::from_request(request, state).await {
            Ok(Json(value)) => Ok(ApiJson(value)),
            Err(rejection) => Err(AppError(rejection.status(), "bad_request")),
        }
    }
}
