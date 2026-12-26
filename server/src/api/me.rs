//! The signed-in user's own settings.

use axum::{Json, extract::State, http::StatusCode};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, types::Uuid};
use ts_rs::TS;

use crate::{
    auth::{self, AuthSession, AuthUser, password, totp},
    error::{ApiJson, AppError},
    i18n::Locale,
    state::AppState,
};

const MAX_NAME_CHARS: usize = 100;

/// Whether a trimmed `name` can be someone's.
pub(crate) fn is_valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= MAX_NAME_CHARS
        && !name.chars().any(char::is_control)
}

#[derive(Serialize, sqlx::FromRow, TS)]
#[ts(export)]
pub struct Me {
    /// To tell one's own items and comments.
    id: Uuid,
    name: String,
    locale: String,
    #[ts(type = "\"mp3\" | \"original\"")]
    stream_format: String,
    totp_on_google: bool,
    google_linked: bool,
    has_password: bool,
    is_admin: bool,
}

async fn load(db: &PgPool, user: Uuid) -> Result<Me, sqlx::Error> {
    sqlx::query_as(
        "SELECT id, name, locale, stream_format, totp_on_google, is_admin,
                password_hash IS NOT NULL AS has_password,
                EXISTS (SELECT 1 FROM oauth_identities
                        WHERE user_id = users.id AND provider = 'google') AS google_linked
         FROM users WHERE id = $1",
    )
    .bind(user)
    .fetch_one(db)
    .await
}

/// Only the settings that are present change.
#[derive(Deserialize)]
pub struct Changes {
    name: Option<String>,
    locale: Option<String>,
    stream_format: Option<String>,
    /// Ask for a code after signing in with Google too.
    totp_on_google: Option<bool>,
    /// A 2FA or recovery code, needed to turn that off.
    code: Option<String>,
}

pub async fn get(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
) -> Result<Json<Me>, AppError> {
    Ok(Json(load(&state.db, user.id).await?))
}

pub async fn patch(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiJson(mut changes): ApiJson<Changes>,
) -> Result<Json<Me>, AppError> {
    let invalid = |code| Err(AppError(StatusCode::BAD_REQUEST, code));
    let name = changes.name.as_deref().map(str::trim);
    if name.is_some_and(|name| !is_valid_name(name)) {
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

    // Asking for a code that cannot be given would lock the user out.
    if changes.totp_on_google == Some(true) && !totp::is_enrolled(&state.db, user.id).await? {
        return invalid("totp_not_enrolled");
    }

    // A stolen session must not be able to drop the code. Last of the checks,
    // so that a refused request uses no code up.
    if changes.totp_on_google == Some(false) {
        if user.totp_on_google {
            let code = changes
                .code
                .as_deref()
                .ok_or(AppError(StatusCode::UNPROCESSABLE_ENTITY, "bad_request"))?;
            totp::check_second_factor(&state, &user, code).await?;
        } else {
            // Not written: it may have been turned on since it was read.
            changes.totp_on_google = None;
        }
    }

    sqlx::query(
        "UPDATE users SET name = coalesce($2, name), locale = coalesce($3, locale),
                stream_format = coalesce($4, stream_format),
                totp_on_google = coalesce($5, totp_on_google)
         WHERE id = $1",
    )
    .bind(user.id)
    .bind(name)
    .bind(changes.locale)
    .bind(changes.stream_format)
    .bind(changes.totp_on_google)
    .execute(&state.db)
    .await?;
    Ok(Json(load(&state.db, user.id).await?))
}

#[derive(Deserialize)]
pub struct PasswordChange {
    current_password: String,
    new_password: String,
}

/// Keeps this session and ends the account's others.
pub async fn password(
    State(state): State<AppState>,
    mut auth: AuthSession,
    AuthUser(user): AuthUser,
    ApiJson(body): ApiJson<PasswordChange>,
) -> Result<StatusCode, AppError> {
    let refused = |code| AppError(StatusCode::BAD_REQUEST, code);
    // Without one, only the reset flow sets a password.
    let Some(old_hash) = user.password_hash.clone() else {
        return Err(refused("no_password"));
    };
    if !password::long_enough(&body.new_password) {
        return Err(refused("password_too_short"));
    }
    let account = user.id.to_string();
    // Counted before checking, so simultaneous guesses are limited too.
    if !state.limits.password_account.attempt(&account) {
        return Err(AppError(StatusCode::TOO_MANY_REQUESTS, "too_many_attempts"));
    }
    if !password::verify(body.current_password, Some(old_hash)).await {
        return Err(refused("wrong_password"));
    }
    state.limits.password_account.forget(&account);

    let new_hash = password::hash(body.new_password).await;
    let mut tx = state.db.begin().await?;
    // Matching the key: a reset in the meantime must not be overwritten.
    let changed = sqlx::query(
        "UPDATE users SET password_hash = $2, session_key = uuid_send(gen_random_uuid())
         WHERE id = $1 AND session_key = $3",
    )
    .bind(user.id)
    .bind(new_hash)
    .bind(&user.session_key)
    .execute(&mut *tx)
    .await?;
    let not_signed_in = AppError(StatusCode::UNAUTHORIZED, "not_signed_in");
    if changed.rows_affected() == 0 {
        return Err(not_signed_in);
    }
    // A reset link already mailed must not undo this.
    sqlx::query("UPDATE email_tokens SET used_at = now() WHERE user_id = $1 AND used_at IS NULL")
        .bind(user.id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    let user = auth::find_user(&state.db, user.id)
        .await?
        .ok_or(not_signed_in)?;
    auth::complete_login(&mut auth, &user).await?;
    Ok(StatusCode::NO_CONTENT)
}
