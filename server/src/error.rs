use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};

/// An API error: a status and a snake_case code the client translates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppError(pub StatusCode, pub &'static str);

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        (self.0, Json(serde_json::json!({ "code": self.1 }))).into_response()
    }
}
