//! The second factor: an authenticator app (RFC 6238), and one-time recovery
//! codes for when it is lost.

use axum::{Json, extract::State, http::StatusCode};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use data_encoding::BASE32_NOPAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, types::Uuid};
use totp_rs::{Builder, Totp};

use super::{AuthSession, User, complete_login, discard_pending, pending_id, pending_user};
use crate::{
    error::{ApiJson, AppError},
    state::AppState,
};

/// The name an authenticator app lists the account under.
const ISSUER: &str = "Music Library";

/// Seconds a code is shown for.
const STEP: u64 = 30;

/// The length of a secret, as RFC 4226 recommends.
const SECRET_BYTES: usize = 20;

/// How many recovery codes an account gets.
const RECOVERY_CODES: usize = 10;

/// Of randomness in each recovery code: 16 base32 characters.
const RECOVERY_BYTES: usize = 10;

/// XChaCha20's nonce, long enough to be picked at random.
const NONCE_BYTES: usize = 24;

const BAD_CODE: AppError = AppError(StatusCode::UNAUTHORIZED, "bad_code");
const TOO_MANY: AppError = AppError(StatusCode::TOO_MANY_REQUESTS, "too_many_attempts");
const NOT_SIGNED_IN: AppError = AppError(StatusCode::UNAUTHORIZED, "not_signed_in");
const NOT_ENROLLED: AppError = AppError(StatusCode::BAD_REQUEST, "totp_not_enrolled");
const ALREADY_ENROLLED: AppError = AppError(StatusCode::CONFLICT, "totp_already_enrolled");

/// Encrypts authenticator secrets for the database, each bound to its user.
pub struct Sealer(XChaCha20Poly1305);

impl Sealer {
    /// `secret_key` is `auth.secret_key`, which should be long and random.
    pub fn new(secret_key: &str) -> Sealer {
        let key: [u8; 32] = Sha256::digest(secret_key).into();
        Sealer(XChaCha20Poly1305::new(&key.into()))
    }

    /// A random nonce followed by the ciphertext.
    fn seal(&self, user: Uuid, secret: &[u8]) -> Vec<u8> {
        let nonce: [u8; NONCE_BYTES] = random();
        let payload = Payload {
            msg: secret,
            aad: user.as_bytes(),
        };
        let sealed = self
            .0
            .encrypt(&XNonce::from(nonce), payload)
            .expect("a short secret");
        [nonce.as_slice(), &sealed].concat()
    }

    fn open(&self, user: Uuid, sealed: &[u8]) -> Result<Vec<u8>, AppError> {
        let opened = sealed
            .split_first_chunk::<NONCE_BYTES>()
            .and_then(|(nonce, msg)| {
                let payload = Payload {
                    msg,
                    aad: user.as_bytes(),
                };
                self.0.decrypt(&XNonce::from(*nonce), payload).ok()
            });
        opened.ok_or_else(|| {
            AppError::internal("cannot decrypt a 2FA secret: has auth.secret_key changed?")
        })
    }
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).expect("the system's random number generator");
    bytes
}

fn totp(secret: &[u8]) -> Totp {
    // Only the length is checked here; 6 digits and SHA-1 are the defaults.
    Builder::new()
        .with_secret(secret)
        .with_step_duration(STEP)
        .build()
        .expect("a secret of 16 bytes or more")
}

/// The time step whose code `code` is, looking one step either side of `now`
/// (seconds since the Unix epoch) and only past `last_step`, the latest one
/// already used. `secret` must be at least 16 bytes.
pub fn check_code(secret: &[u8], code: &str, now: u64, last_step: Option<u64>) -> Option<u64> {
    let totp = totp(secret);
    let current = now / STEP;
    (current.saturating_sub(1)..=current + 1)
        .filter(|step| last_step.is_none_or(|last| *step > last))
        .find(|step| totp.generate(step * STEP).to_string() == code)
}

fn unix_now() -> u64 {
    u64::try_from(tower_sessions::cookie::time::OffsetDateTime::now_utc().unix_timestamp())
        .expect("a clock after 1970")
}

/// Whether `user` has a confirmed authenticator.
pub async fn is_enrolled(db: &PgPool, user: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM totp WHERE user_id = $1 AND confirmed_at IS NOT NULL)",
    )
    .bind(user)
    .fetch_one(db)
    .await
}

/// What an authenticator app needs: a link for a QR code, or the secret to type.
#[derive(Serialize)]
pub struct Enrolment {
    otpauth_url: String,
    secret: String,
}

/// Gives `user` a new secret, to be confirmed with a code. A confirmed
/// authenticator is never replaced.
pub async fn start_enrolment(state: &AppState, user: &User) -> Result<Enrolment, AppError> {
    let secret: [u8; SECRET_BYTES] = random();
    let stored = sqlx::query(
        "INSERT INTO totp (user_id, secret_enc) VALUES ($1, $2)
         ON CONFLICT (user_id) DO UPDATE SET secret_enc = excluded.secret_enc
         WHERE totp.confirmed_at IS NULL",
    )
    .bind(user.id)
    .bind(state.sealer.seal(user.id, &secret))
    .execute(&state.db)
    .await?;
    if stored.rows_affected() == 0 {
        return Err(ALREADY_ENROLLED);
    }
    let otpauth_url = Builder::new()
        .with_secret(secret)
        .with_issuer(Some(ISSUER))
        // A colon would end the issuer's part of the label.
        .with_account_name(user.email.replace(':', " "))
        .build()
        .ok()
        .and_then(|totp| totp.to_url().ok())
        .ok_or_else(|| AppError::internal("cannot build an otpauth URL"))?;
    Ok(Enrolment {
        otpauth_url,
        secret: BASE32_NOPAD.encode(&secret),
    })
}

/// Confirms the secret from [`start_enrolment`] with a code made from it, and
/// returns the recovery codes: the only time they can be read.
pub async fn confirm_enrolment(
    state: &AppState,
    user: &User,
    code: &str,
) -> Result<Vec<String>, AppError> {
    let stored: Option<(Vec<u8>, bool)> =
        sqlx::query_as("SELECT secret_enc, confirmed_at IS NOT NULL FROM totp WHERE user_id = $1")
            .bind(user.id)
            .fetch_optional(&state.db)
            .await?;
    let sealed = match stored {
        Some((sealed, false)) => sealed,
        Some(_) => return Err(ALREADY_ENROLLED),
        None => return Err(NOT_ENROLLED),
    };
    let secret = state.sealer.open(user.id, &sealed)?;
    limited(state, user, async {
        let Some(step) = check_code(&secret, &compact(code), unix_now(), None) else {
            return Ok(None);
        };
        let codes: Vec<String> = (0..RECOVERY_CODES).map(|_| recovery_code()).collect();
        let hashes: Vec<Vec<u8>> = codes.iter().map(|code| hash(&compact(code))).collect();
        let mut tx = state.db.begin().await?;
        // Matching the secret too: another request may have replaced it.
        let confirmed = sqlx::query(
            "UPDATE totp SET confirmed_at = now(), last_step = $2
             WHERE user_id = $1 AND confirmed_at IS NULL AND secret_enc = $3",
        )
        .bind(user.id)
        .bind(step.cast_signed())
        .bind(&sealed)
        .execute(&mut *tx)
        .await?;
        if confirmed.rows_affected() == 0 {
            return Ok(None);
        }
        sqlx::query("DELETE FROM recovery_codes WHERE user_id = $1")
            .bind(user.id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO recovery_codes (user_id, hash) SELECT $1, unnest($2::bytea[])")
            .bind(user.id)
            .bind(hashes)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Some(codes))
    })
    .await
}

/// Accepts a 6-digit code or a recovery code from an enrolled `user`, and uses
/// it up.
pub async fn check_second_factor(
    state: &AppState,
    user: &User,
    code: &str,
) -> Result<(), AppError> {
    let stored: Option<(Vec<u8>, Option<i64>)> = sqlx::query_as(
        "SELECT secret_enc, last_step FROM totp
         WHERE user_id = $1 AND confirmed_at IS NOT NULL",
    )
    .bind(user.id)
    .fetch_optional(&state.db)
    .await?;
    let Some((sealed, last_step)) = stored else {
        return Err(NOT_ENROLLED);
    };
    let code = compact(code);
    limited(state, user, async {
        let used = if code.len() == 6 && code.bytes().all(|byte| byte.is_ascii_digit()) {
            let secret = state.sealer.open(user.id, &sealed)?;
            let last_step = last_step.map(i64::cast_unsigned);
            let Some(step) = check_code(&secret, &code, unix_now(), last_step) else {
                return Ok(None);
            };
            // The condition is what stops two requests using the same code.
            sqlx::query(
                "UPDATE totp SET last_step = $2
                 WHERE user_id = $1 AND (last_step IS NULL OR last_step < $2)",
            )
            .bind(user.id)
            .bind(step.cast_signed())
        } else {
            sqlx::query(
                "UPDATE recovery_codes SET used_at = now()
                 WHERE user_id = $1 AND hash = $2 AND used_at IS NULL",
            )
            .bind(user.id)
            .bind(hash(&code))
        };
        let used = used.execute(&state.db).await?;
        Ok((used.rows_affected() == 1).then_some(()))
    })
    .await
}

/// Runs a code check within the account's limit on wrong codes. `None` from
/// `check` is a wrong code.
async fn limited<T>(
    state: &AppState,
    user: &User,
    check: impl Future<Output = Result<Option<T>, AppError>>,
) -> Result<T, AppError> {
    let account = user.id.to_string();
    // Counted before checking, so simultaneous guesses are limited too.
    if !state.limits.totp_account.attempt(&account) {
        return Err(TOO_MANY);
    }
    let accepted = check.await?.ok_or(BAD_CODE)?;
    state.limits.totp_account.forget(&account);
    Ok(accepted)
}

/// A code as typed, without the spaces, dashes and capitals.
fn compact(code: &str) -> String {
    code.chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .flat_map(char::to_lowercase)
        .collect()
}

/// Four groups of four, such as `abcd-efgh-ijkl-mnop`.
fn recovery_code() -> String {
    let code = BASE32_NOPAD
        .encode(&random::<RECOVERY_BYTES>())
        .to_ascii_lowercase();
    let groups: Vec<&str> = (0..code.len())
        .step_by(4)
        .map(|i| &code[i..i + 4])
        .collect();
    groups.join("-")
}

/// Enough for a recovery code, which is too random to be guessed from its hash.
fn hash(code: &str) -> Vec<u8> {
    Sha256::digest(code).to_vec()
}

/// Removes the authenticator and recovery codes of the account with `email`,
/// and ends its sessions. `false` if there is no such account.
pub async fn reset(db: &PgPool, email: &str) -> Result<bool, sqlx::Error> {
    let mut tx = db.begin().await?;
    // Asking Google users for a code they cannot give would lock them out.
    let user: Option<Uuid> = sqlx::query_scalar(
        "UPDATE users SET session_key = uuid_send(gen_random_uuid()), totp_on_google = false
         WHERE email = $1::citext RETURNING id",
    )
    .bind(email)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(user) = user else {
        return Ok(false);
    };
    for delete in [
        "DELETE FROM totp WHERE user_id = $1",
        "DELETE FROM recovery_codes WHERE user_id = $1",
    ] {
        sqlx::query(delete).bind(user).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(true)
}

/// A request that offers a code to finish a pending login, which takes five
/// wrong ones at most. They are counted outside the session, which a request
/// running alongside could save again after it was discarded.
struct PendingAttempt {
    user: User,
    login: String,
}

impl PendingAttempt {
    async fn start(state: &AppState, auth: &AuthSession) -> Result<PendingAttempt, AppError> {
        let user = pending_user(&auth.session, &state.db).await?;
        let login = pending_id(&auth.session).await?;
        let (Some(user), Some(login)) = (user, login) else {
            return Err(NOT_SIGNED_IN);
        };
        let login = login.to_string();
        // Counted before checking, so simultaneous requests are limited too.
        if !state.limits.totp_pending.attempt(&login) {
            discard_pending(&auth.session).await?;
            return Err(NOT_SIGNED_IN);
        }
        Ok(PendingAttempt { user, login })
    }

    /// Passes `result` on. Only a wrong code stays counted, and the fifth
    /// discards the pending login.
    async fn finish<T>(
        &self,
        state: &AppState,
        auth: &AuthSession,
        result: Result<T, AppError>,
    ) -> Result<T, AppError> {
        if !matches!(result, Err(BAD_CODE)) {
            state.limits.totp_pending.forget(&self.login);
        } else if state.limits.totp_pending.is_full(&self.login) {
            discard_pending(&auth.session).await?;
        }
        result
    }
}

#[derive(Deserialize)]
pub struct Code {
    code: String,
}

#[derive(Serialize)]
pub struct RecoveryCodes {
    recovery_codes: Vec<String>,
}

pub async fn enroll(
    State(state): State<AppState>,
    auth: AuthSession,
) -> Result<Json<Enrolment>, AppError> {
    let user = pending_user(&auth.session, &state.db)
        .await?
        .ok_or(NOT_SIGNED_IN)?;
    Ok(Json(start_enrolment(&state, &user).await?))
}

pub async fn confirm(
    State(state): State<AppState>,
    mut auth: AuthSession,
    ApiJson(body): ApiJson<Code>,
) -> Result<Json<RecoveryCodes>, AppError> {
    let attempt = PendingAttempt::start(&state, &auth).await?;
    let result = confirm_enrolment(&state, &attempt.user, &body.code).await;
    let recovery_codes = attempt.finish(&state, &auth, result).await?;
    complete_login(&mut auth, &attempt.user).await?;
    Ok(Json(RecoveryCodes { recovery_codes }))
}

pub async fn verify(
    State(state): State<AppState>,
    mut auth: AuthSession,
    ApiJson(body): ApiJson<Code>,
) -> Result<StatusCode, AppError> {
    let attempt = PendingAttempt::start(&state, &auth).await?;
    let result = check_second_factor(&state, &attempt.user, &body.code).await;
    attempt.finish(&state, &auth, result).await?;
    complete_login(&mut auth, &attempt.user).await?;
    Ok(StatusCode::NO_CONTENT)
}
