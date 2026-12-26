//! The links sent by mail: invitations, which are the only way to sign up, and
//! password resets. A token works once; only its hash is stored.

use async_trait::async_trait;
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use lettre::Address;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool, types::Uuid};

use super::{Admin, MAX_EMAIL_BYTES, Next, begin_pending, email_key, find_user, password};
use crate::{
    api::{client_ip::ClientIp, me::is_valid_name},
    error::{ApiJson, AppError},
    i18n::Locale,
    jobs::{Failure, Handler, Jobs},
    mail::{self, Mail},
    new_token,
    state::AppState,
    token_hash,
};

/// The job kind that looks an address up and mails it a reset link.
pub(crate) const RESET_JOB: &str = "reset_request";

pub(crate) const INVITE_INVALID: AppError = AppError(StatusCode::BAD_REQUEST, "invite_invalid");
const RESET_INVALID: AppError = AppError(StatusCode::BAD_REQUEST, "reset_invalid");
const ALREADY_REGISTERED: AppError = AppError(StatusCode::CONFLICT, "already_registered");
const TOO_SHORT: AppError = AppError(StatusCode::BAD_REQUEST, "password_too_short");

#[derive(Deserialize)]
pub struct NewInvite {
    email: String,
    locale: String,
}

pub async fn create(
    State(state): State<AppState>,
    Admin(_): Admin,
    ApiJson(body): ApiJson<NewInvite>,
) -> Result<StatusCode, AppError> {
    let email = body.email.trim();
    if email.len() > MAX_EMAIL_BYTES || email.parse::<Address>().is_err() {
        return Err(AppError(StatusCode::BAD_REQUEST, "invalid_email"));
    }
    let locale = Locale::ALL
        .into_iter()
        .find(|locale| locale.code() == body.locale)
        .ok_or(AppError(StatusCode::BAD_REQUEST, "invalid_locale"))?;
    let registered: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM users WHERE email = $1::citext)")
            .bind(email)
            .fetch_one(&state.db)
            .await?;
    if registered {
        return Err(ALREADY_REGISTERED);
    }

    let token = new_token();
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "INSERT INTO invites (email, hash, locale, expires_at)
         VALUES ($1::citext, $2, $3, now() + $4 * interval '1 hour')",
    )
    .bind(email)
    .bind(token_hash(&token))
    .bind(locale.code())
    .bind(f64::from(state.invite_expiry_hours))
    .execute(&mut *tx)
    .await?;
    let url = format!("{}/invite/{token}", state.public_url);
    let mail = Mail::Invite { url };
    mail::enqueue(&mut *tx, &state.sealer, email, locale, mail).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The address an unused, unexpired invitation is for.
pub async fn invited_email(db: &PgPool, token: &str) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT email::text FROM invites
         WHERE hash = $1 AND used_at IS NULL AND expires_at > now()",
    )
    .bind(token_hash(token))
    .fetch_optional(db)
    .await
}

/// Uses up the invitation and creates its account, in the caller's transaction.
/// This ends every other invitation of the address.
pub async fn redeem(
    tx: &mut PgConnection,
    token: &str,
    name: &str,
    password_hash: Option<String>,
) -> Result<Uuid, AppError> {
    let hash = token_hash(token);
    // One acceptance per address at a time, or two could deadlock below.
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended(lower(email::text), 0))
         FROM invites WHERE hash = $1",
    )
    .bind(&hash)
    .execute(&mut *tx)
    .await?;
    let invite: Option<(String, String)> = sqlx::query_as(
        "UPDATE invites SET used_at = now()
         WHERE hash = $1 AND used_at IS NULL AND expires_at > now()
         RETURNING email::text, locale",
    )
    .bind(&hash)
    .fetch_optional(&mut *tx)
    .await?;
    let (email, locale) = invite.ok_or(INVITE_INVALID)?;
    let user: Uuid = sqlx::query_scalar(
        "INSERT INTO users (email, name, password_hash, locale)
         VALUES ($1::citext, $2, $3, $4)
         ON CONFLICT (email) DO NOTHING RETURNING id",
    )
    .bind(&email)
    .bind(name)
    .bind(password_hash)
    .bind(locale)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ALREADY_REGISTERED)?;
    sqlx::query("UPDATE invites SET used_at = now() WHERE email = $1::citext AND used_at IS NULL")
        .bind(&email)
        .execute(&mut *tx)
        .await?;
    Ok(user)
}

#[derive(Deserialize)]
pub struct Acceptance {
    name: String,
    password: String,
}

/// Creates the account and leaves it to set up 2FA before it is signed in.
pub async fn accept(
    State(state): State<AppState>,
    Path(token): Path<String>,
    auth: super::AuthSession,
    ApiJson(body): ApiJson<Acceptance>,
) -> Result<Json<Next>, AppError> {
    let name = body.name.trim();
    if !is_valid_name(name) {
        return Err(AppError(StatusCode::BAD_REQUEST, "invalid_name"));
    }
    if !password::long_enough(&body.password) {
        return Err(TOO_SHORT);
    }
    // Asked first, so that a made-up token does not cost a password hash.
    if invited_email(&state.db, &token).await?.is_none() {
        return Err(INVITE_INVALID);
    }
    let hash = password::hash(body.password).await;
    let mut tx = state.db.begin().await?;
    let user = redeem(&mut tx, &token, name, Some(hash)).await?;
    tx.commit().await?;

    let user = find_user(&state.db, user)
        .await?
        .ok_or_else(|| AppError::internal("the new account is gone"))?;
    begin_pending(&auth.session, &user).await?;
    Ok(Json(Next { next: "enroll" }))
}

#[derive(Deserialize)]
pub struct ResetRequest {
    email: String,
}

/// Answers the same for every address. The account is looked up later, by the
/// job, so that the time taken does not tell either.
pub async fn request_reset(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    ApiJson(body): ApiJson<ResetRequest>,
) -> Result<StatusCode, AppError> {
    if !state.limits.reset_ip.attempt(&ip.to_string()) {
        return Err(AppError(StatusCode::TOO_MANY_REQUESTS, "too_many_attempts"));
    }
    let email = body.email.trim();
    if let Some(key) = email_key(&state.db, email).await?
        && state.limits.reset_email.attempt(&key)
    {
        Jobs::enqueue(&state.db, RESET_JOB, json!({ "email": key })).await?;
    }
    Ok(StatusCode::OK)
}

/// Runs [`RESET_JOB`].
pub(crate) struct ResetMail(pub AppState);

#[async_trait]
impl Handler for ResetMail {
    async fn run(&self, payload: Value) -> Result<(), Failure> {
        let email = payload["email"].as_str().ok_or("no address in the job")?;
        send_reset(&self.0, email).await.map_err(|e| match e {
            sqlx::Error::Database(e) => e.message().into(),
            _ => "database unavailable".into(),
        })
    }
}

/// Queues a reset link for the account with `email`, if there is one.
async fn send_reset(state: &AppState, email: &str) -> Result<(), sqlx::Error> {
    let user: Option<(Uuid, String, String)> =
        sqlx::query_as("SELECT id, email::text, locale FROM users WHERE email = $1::citext")
            .bind(email)
            .fetch_optional(&state.db)
            .await?;
    let Some((user, email, locale)) = user else {
        return Ok(());
    };
    let token = new_token();
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "INSERT INTO email_tokens (user_id, hash, expires_at)
         VALUES ($1, $2, now() + $3 * interval '1 minute')",
    )
    .bind(user)
    .bind(token_hash(&token))
    .bind(f64::from(state.reset_expiry_minutes))
    .execute(&mut *tx)
    .await?;
    let url = format!("{}/reset/{token}", state.public_url);
    let locale = Locale::negotiate(Some(&locale), None);
    let mail = Mail::Reset { url };
    mail::enqueue(&mut *tx, &state.sealer, &email, locale, mail).await?;
    tx.commit().await
}

#[derive(Deserialize)]
pub struct NewPassword {
    password: String,
}

/// Sets the password and ends every session. 2FA stays as it is.
pub async fn reset(
    State(state): State<AppState>,
    Path(token): Path<String>,
    ApiJson(body): ApiJson<NewPassword>,
) -> Result<StatusCode, AppError> {
    if !password::long_enough(&body.password) {
        return Err(TOO_SHORT);
    }
    let hash = token_hash(&token);
    let user: Uuid = sqlx::query_scalar(
        "SELECT user_id FROM email_tokens
         WHERE hash = $1 AND used_at IS NULL AND expires_at > now()",
    )
    .bind(&hash)
    .fetch_optional(&state.db)
    .await?
    .ok_or(RESET_INVALID)?;
    let password_hash = password::hash(body.password).await;

    let mut tx = state.db.begin().await?;
    // The account first: every change of its tokens waits here in turn.
    sqlx::query(
        "UPDATE users SET password_hash = $2, session_key = uuid_send(gen_random_uuid())
         WHERE id = $1",
    )
    .bind(user)
    .bind(password_hash)
    .execute(&mut *tx)
    .await?;
    let used = sqlx::query(
        "UPDATE email_tokens SET used_at = now()
         WHERE hash = $1 AND used_at IS NULL AND expires_at > now()",
    )
    .bind(&hash)
    .execute(&mut *tx)
    .await?;
    if used.rows_affected() == 0 {
        // Dropping the transaction undoes the new password.
        return Err(RESET_INVALID);
    }
    sqlx::query("UPDATE email_tokens SET used_at = now() WHERE user_id = $1 AND used_at IS NULL")
        .bind(user)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(StatusCode::OK)
}
