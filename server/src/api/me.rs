//! The signed-in user's own settings.

use axum::{Json, extract::State, http::StatusCode};
use serde::{Deserialize, Serialize};

use crate::{
    auth::{AuthUser, User},
    error::{ApiJson, AppError},
    i18n::Locale,
    state::AppState,
};

const MAX_NAME_CHARS: usize = 100;

#[derive(Serialize)]
pub struct Me {
    name: String,
    locale: String,
    stream_format: String,
}

impl From<User> for Me {
    fn from(user: User) -> Me {
        Me {
            name: user.name,
            locale: user.locale,
            stream_format: user.stream_format,
        }
    }
}

/// Only the settings that are present change.
#[derive(Deserialize)]
pub struct Changes {
    name: Option<String>,
    locale: Option<String>,
    stream_format: Option<String>,
}

pub async fn get(AuthUser(user): AuthUser) -> Json<Me> {
    Json(user.into())
}

pub async fn patch(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiJson(changes): ApiJson<Changes>,
) -> Result<Json<Me>, AppError> {
    let invalid = |code| Err(AppError(StatusCode::BAD_REQUEST, code));
    let name = changes.name.as_deref().map(str::trim);
    if name.is_some_and(|name| {
        name.is_empty()
            || name.chars().count() > MAX_NAME_CHARS
            || name.chars().any(char::is_control)
    }) {
        return invalid("invalid_name");
    }
    if let Some(locale) = &changes.locale
        && !Locale::ALL.iter().any(|known| known.code() == locale)
    {
        return invalid("invalid_locale");
    }
    if let Some(format) = &changes.stream_format
        && !["mp3", "original"].contains(&format.as_str())
    {
        return invalid("invalid_stream_format");
    }

    let me = sqlx::query_as::<_, (String, String, String)>(
        "UPDATE users SET name = coalesce($2, name), locale = coalesce($3, locale),
                stream_format = coalesce($4, stream_format)
         WHERE id = $1
         RETURNING name, locale, stream_format",
    )
    .bind(user.id)
    .bind(name)
    .bind(changes.locale)
    .bind(changes.stream_format)
    .fetch_one(&state.db)
    .await?;
    Ok(Json(Me {
        name: me.0,
        locale: me.1,
        stream_format: me.2,
    }))
}
