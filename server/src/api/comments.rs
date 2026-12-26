//! One comment per person and item. Anyone who can see the item may write theirs.

use axum::{Json, extract::State, http::StatusCode};
use serde::{Deserialize, Serialize};
use sqlx::types::Uuid;
use ts_rs::TS;

use crate::{
    api::items::{self, Item},
    auth::AuthUser,
    error::{ApiJson, ApiPath, AppError},
    state::AppState,
};

const MAX_CHARS: usize = 5000;

#[derive(Serialize, sqlx::FromRow, TS)]
#[ts(export)]
pub struct Comment {
    user_id: Uuid,
    name: String,
    body: String,
    updated_at: String,
}

#[derive(Deserialize)]
pub struct Body {
    body: String,
}

/// Writes the caller's comment; an empty one removes it.
pub async fn put(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(item): ApiPath<Uuid>,
    ApiJson(Body { body }): ApiJson<Body>,
) -> Result<Json<Item>, AppError> {
    let mut tx = state.db.begin().await?;
    items::lock_live(&mut tx, user.id, item).await?;
    let body = body.trim();
    // Postgres takes no NUL.
    if body.chars().count() > MAX_CHARS || body.contains('\0') {
        return Err(AppError(StatusCode::BAD_REQUEST, "invalid_comment"));
    }
    let query = if body.is_empty() {
        sqlx::query("DELETE FROM comments WHERE item_id = $1 AND user_id = $2")
            .bind(item)
            .bind(user.id)
    } else {
        sqlx::query(
            "INSERT INTO comments (item_id, user_id, body) VALUES ($1, $2, $3)
             ON CONFLICT (item_id, user_id)
             DO UPDATE SET body = excluded.body, updated_at = now()",
        )
        .bind(item)
        .bind(user.id)
        .bind(body)
    };
    query.execute(&mut *tx).await?;
    tx.commit().await?;
    items::view(&state.db, item).await
}
