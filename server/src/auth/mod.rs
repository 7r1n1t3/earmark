//! Who is signed in. A password is only the first factor: until the second one
//! is given the session holds a *pending* login, which signs nobody in.

pub mod google;
pub mod invite;
pub mod password;
pub mod totp;

use std::fmt;
use ts_rs::TS;

use axum::{
    Json,
    extract::{FromRequestParts, State},
    http::{StatusCode, request::Parts},
};
use axum_login::{AuthUser as SessionUser, AuthnBackend};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, types::Uuid};
use tower_sessions::{
    Expiry, Session,
    cookie::time::{Duration, OffsetDateTime},
};

use crate::{
    api::client_ip::ClientIp,
    error::{ApiJson, AppError},
    state::AppState,
};

/// How long a session lasts after signing in.
pub const SESSION_LIFETIME: Duration = Duration::days(30);

/// How long the second factor may take.
const PENDING_LIFETIME: Duration = Duration::minutes(5);

/// Where the session keeps a pending login.
const PENDING_KEY: &str = "pending_login";

/// How long signing in with Google again lets a session enrol an authenticator.
const REAUTH_LIFETIME: Duration = Duration::minutes(5);

/// Where the session keeps the proof of it.
const REAUTH_KEY: &str = "reauth";

/// No address is longer.
const MAX_EMAIL_BYTES: usize = 254;

pub type AuthSession = axum_login::AuthSession<Backend>;

#[derive(Clone, sqlx::FromRow)]
pub struct User {
    pub id: Uuid,
    pub email: String,
    pub name: String,
    pub password_hash: Option<String>,
    pub is_admin: bool,
    pub locale: String,
    pub stream_format: String,
    pub totp_on_google: bool,
    pub session_key: Vec<u8>,
}

/// The id alone: the hash and the session key must not reach a log.
impl fmt::Debug for User {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("User")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl SessionUser for User {
    type Id = Uuid;

    fn id(&self) -> Uuid {
        self.id
    }

    /// A session ends when this changes.
    fn session_auth_hash(&self) -> &[u8] {
        &self.session_key
    }
}

const SELECT_USER: &str = "SELECT id, email::text AS email, name, password_hash, is_admin,
    locale, stream_format, totp_on_google, session_key FROM users";

pub async fn find_user(db: &PgPool, id: Uuid) -> Result<Option<User>, sqlx::Error> {
    sqlx::query_as(&format!("{SELECT_USER} WHERE id = $1"))
        .bind(id)
        .fetch_optional(db)
        .await
}

/// An email address and a password.
pub struct Credentials {
    pub email: String,
    pub password: String,
}

#[derive(Clone)]
pub struct Backend {
    pub db: PgPool,
}

impl AuthnBackend for Backend {
    type User = User;
    type Credentials = Credentials;
    type Error = sqlx::Error;

    /// Checks the first factor only: it does not sign anyone in.
    async fn authenticate(&self, creds: Credentials) -> Result<Option<User>, sqlx::Error> {
        let user: Option<User> = sqlx::query_as(&format!("{SELECT_USER} WHERE email = $1::citext"))
            .bind(creds.email)
            .fetch_optional(&self.db)
            .await?;
        let hash = user.as_ref().and_then(|user| user.password_hash.clone());
        let matches = password::verify(creds.password, hash).await;
        Ok(user.filter(|_| matches))
    }

    async fn get_user(&self, id: &Uuid) -> Result<Option<User>, sqlx::Error> {
        find_user(&self.db, *id).await
    }
}

/// The signed-in user; anyone else gets 401 `not_signed_in`.
pub struct AuthUser(pub User);

impl<S: Send + Sync> FromRequestParts<S> for AuthUser {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, AppError> {
        let session = AuthSession::from_request_parts(parts, state)
            .await
            .map_err(|(status, _)| AppError(status, "internal"))?;
        session
            .user
            .map(AuthUser)
            .ok_or(AppError(StatusCode::UNAUTHORIZED, "not_signed_in"))
    }
}

/// The signed-in admin. To anyone else the route does not exist.
pub struct Admin(pub User);

impl<S: Send + Sync> FromRequestParts<S> for Admin {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, AppError> {
        let not_found = AppError(StatusCode::NOT_FOUND, "not_found");
        match AuthUser::from_request_parts(parts, state).await {
            Ok(AuthUser(user)) if user.is_admin => Ok(Admin(user)),
            Ok(_) => Err(not_found),
            Err(error) if error.0 == StatusCode::UNAUTHORIZED => Err(not_found),
            Err(error) => Err(error),
        }
    }
}

/// The key under which attempts on an address are counted: lower-cased the way
/// citext compares, so each account has one count. `None` if no account can
/// have this address.
async fn email_key(db: &PgPool, email: &str) -> Result<Option<String>, sqlx::Error> {
    // Postgres takes no NUL, and an over-long key would sit in memory.
    if email.len() > MAX_EMAIL_BYTES || email.contains('\0') {
        return Ok(None);
    }
    sqlx::query_scalar("SELECT lower($1)")
        .bind(email)
        .fetch_one(db)
        .await
        .map(Some)
}

#[derive(Serialize, Deserialize)]
struct Pending {
    /// Names this pending login, however often the session is saved.
    id: Uuid,
    user_id: Uuid,
    /// The user's session key then, so that changing it ends this too.
    session_key: Vec<u8>,
    /// Seconds since the Unix epoch.
    expires_at: i64,
}

/// Ends whatever the session held and records that `user` has passed the first
/// factor, under a new session id.
pub async fn begin_pending(
    session: &Session,
    user: &User,
) -> Result<(), tower_sessions::session::Error> {
    begin_pending_at(session, user, OffsetDateTime::now_utc()).await
}

async fn begin_pending_at(
    session: &Session,
    user: &User,
    now: OffsetDateTime,
) -> Result<(), tower_sessions::session::Error> {
    session.flush().await?;
    // Flushing alone would store the new contents under the old id.
    session.cycle_id().await?;
    let expires = now + PENDING_LIFETIME;
    session.set_expiry(Some(Expiry::AtDateTime(expires)));
    let pending = Pending {
        id: Uuid::new_v4(),
        user_id: user.id,
        session_key: user.session_key.clone(),
        expires_at: expires.unix_timestamp(),
    };
    session.insert(PENDING_KEY, pending).await
}

/// Whose second factor the session is waiting for, if it still is.
pub async fn pending_user(session: &Session, db: &PgPool) -> Result<Option<User>, AppError> {
    let Some(pending) = session.get::<Pending>(PENDING_KEY).await? else {
        return Ok(None);
    };
    let expires = OffsetDateTime::from_unix_timestamp(pending.expires_at)
        .ok()
        .filter(|expires| *expires > OffsetDateTime::now_utc());
    let user = match expires {
        Some(_) => find_user(db, pending.user_id)
            .await?
            .filter(|user| user.session_key == pending.session_key),
        None => None,
    };
    match (&user, expires) {
        // Saving the session again must not lengthen its life.
        (Some(_), Some(expires)) => session.set_expiry(Some(Expiry::AtDateTime(expires))),
        _ => discard_pending(session).await?,
    }
    Ok(user)
}

/// The id of the pending login the session holds, expired or not.
async fn pending_id(session: &Session) -> Result<Option<Uuid>, tower_sessions::session::Error> {
    let pending = session.get::<Pending>(PENDING_KEY).await?;
    Ok(pending.map(|pending| pending.id))
}

/// Forgets a pending login: the password has to be given again.
pub async fn discard_pending(session: &Session) -> Result<(), tower_sessions::session::Error> {
    session.remove_value(PENDING_KEY).await?;
    Ok(())
}

/// That a signed-in user has just shown once more who they are.
#[derive(Serialize, Deserialize)]
struct Reauth {
    user_id: Uuid,
    session_key: Vec<u8>,
    /// Seconds since the Unix epoch.
    expires_at: i64,
}

/// Records that `user`, signed in to `session`, has signed in with Google again.
pub async fn record_reauth(
    session: &Session,
    user: &User,
) -> Result<(), tower_sessions::session::Error> {
    record_reauth_at(session, user, OffsetDateTime::now_utc()).await
}

async fn record_reauth_at(
    session: &Session,
    user: &User,
    now: OffsetDateTime,
) -> Result<(), tower_sessions::session::Error> {
    let reauth = Reauth {
        user_id: user.id,
        session_key: user.session_key.clone(),
        expires_at: (now + REAUTH_LIFETIME).unix_timestamp(),
    };
    session.insert(REAUTH_KEY, reauth).await
}

/// Whether `session` still holds that proof for `user`.
pub async fn reauthenticated(
    session: &Session,
    user: &User,
) -> Result<bool, tower_sessions::session::Error> {
    let now = OffsetDateTime::now_utc().unix_timestamp();
    let reauth = session.get::<Reauth>(REAUTH_KEY).await?;
    Ok(reauth.is_some_and(|reauth| {
        reauth.user_id == user.id
            && reauth.session_key == user.session_key
            && reauth.expires_at > now
    }))
}

/// Uses the proof up: it is good for one authenticator.
pub async fn forget_reauth(session: &Session) -> Result<(), tower_sessions::session::Error> {
    session.remove_value(REAUTH_KEY).await?;
    Ok(())
}

/// Signs `user` in. Call only once every factor they need has been checked.
pub async fn complete_login(auth: &mut AuthSession, user: &User) -> Result<(), AppError> {
    discard_pending(&auth.session).await?;
    auth.session.cycle_id().await?;
    auth.session
        .set_expiry(Some(Expiry::OnInactivity(SESSION_LIFETIME)));
    auth.login(user).await?;
    Ok(())
}

#[derive(Deserialize)]
pub struct Login {
    email: String,
    password: String,
}

/// What the client has to do next.
#[derive(Serialize, TS)]
#[ts(export)]
pub struct Next {
    #[ts(type = "\"totp\" | \"enroll\"")]
    next: &'static str,
}

pub async fn login(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    auth: AuthSession,
    ApiJson(body): ApiJson<Login>,
) -> Result<Json<Next>, AppError> {
    let bad_credentials = AppError(StatusCode::UNAUTHORIZED, "bad_credentials");
    let too_many = AppError(StatusCode::TOO_MANY_REQUESTS, "too_many_attempts");
    let email = body.email.trim();
    let email_key = email_key(&state.db, email).await?.ok_or(bad_credentials)?;
    let ip = ip.to_string();
    let limits = &state.limits;
    if !limits.login_ip.attempt(&ip) {
        return Err(too_many);
    }
    if !limits.login_email.attempt(&email_key) {
        limits.login_ip.forget(&ip);
        return Err(too_many);
    }

    let credentials = Credentials {
        email: email.to_owned(),
        password: body.password,
    };
    let user = auth
        .authenticate(credentials)
        .await?
        .ok_or(bad_credentials)?;
    // Only failures count.
    limits.login_ip.forget(&ip);
    limits.login_email.forget(&email_key);

    begin_pending(&auth.session, &user).await?;
    let enrolled = totp::is_enrolled(&state.db, user.id).await?;
    let next = if enrolled { "totp" } else { "enroll" };
    Ok(Json(Next { next }))
}

pub async fn logout(mut auth: AuthSession) -> Result<StatusCode, AppError> {
    // Also drops a pending login.
    auth.logout().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use sqlx::PgPool;
    use tower_sessions::{MemoryStore, Session};

    use super::*;

    #[sqlx::test]
    async fn a_pending_login_expires_after_five_minutes(db: PgPool) {
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO users (email, name) VALUES ('ann@x.com', 'Ann') RETURNING id",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        let user = find_user(&db, id).await.unwrap().unwrap();
        let session = Session::new(None, Arc::new(MemoryStore::default()), None);

        for (age, lives) in [(299, true), (300, false)] {
            let at = OffsetDateTime::now_utc() - Duration::seconds(age);
            begin_pending_at(&session, &user, at).await.unwrap();
            let found = pending_user(&session, &db).await.unwrap();
            assert_eq!(found.is_some(), lives, "{age} s old");
        }
    }

    #[sqlx::test]
    async fn signing_in_again_lasts_five_minutes_for_one_user(db: PgPool) {
        let mut users = Vec::new();
        for email in ["ann@x.com", "bob@x.com"] {
            let id: Uuid = sqlx::query_scalar(
                "INSERT INTO users (email, name) VALUES ($1::citext, 'A') RETURNING id",
            )
            .bind(email)
            .fetch_one(&db)
            .await
            .unwrap();
            users.push(find_user(&db, id).await.unwrap().unwrap());
        }
        let (ann, bob) = (&users[0], &users[1]);
        let session = Session::new(None, Arc::new(MemoryStore::default()), None);
        assert!(!reauthenticated(&session, ann).await.unwrap());

        for (age, lives) in [(299, true), (300, false)] {
            let at = OffsetDateTime::now_utc() - Duration::seconds(age);
            record_reauth_at(&session, ann, at).await.unwrap();
            let found = reauthenticated(&session, ann).await.unwrap();
            assert_eq!(found, lives, "{age} s old");
        }

        record_reauth(&session, ann).await.unwrap();
        assert!(!reauthenticated(&session, bob).await.unwrap());
        // Ann's sessions were ended since.
        let mut ann = ann.clone();
        ann.session_key = vec![0; 16];
        assert!(!reauthenticated(&session, &ann).await.unwrap());
    }
}
