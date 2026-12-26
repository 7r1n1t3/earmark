//! Sign-in with Google: the authorization code flow with PKCE, then the
//! userinfo endpoint. A Google account opens a user only if it was linked to
//! them, through an invitation or from their settings, never because the
//! addresses match.

use std::{collections::HashMap, sync::Arc, time::Duration};
use ts_rs::TS;

use axum::{
    Json,
    extract::{FromRequestParts, Query, State},
    http::{StatusCode, request::Parts},
    response::Redirect,
};
use oauth2::{
    AuthUrl, AuthorizationCode, ClientId, ClientSecret, CsrfToken, EndpointNotSet, EndpointSet,
    PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, RequestTokenError, Scope, TokenResponse,
    TokenUrl, basic::BasicClient,
};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, types::Uuid};
use tower_sessions::{Expiry, Session, cookie::time::OffsetDateTime};

use super::{
    AuthSession, AuthUser, begin_pending, complete_login, find_user,
    invite::{self, INVITE_INVALID},
    record_reauth,
    totp::{self, check_second_factor},
};
use crate::{
    api::me::is_valid_name,
    config,
    error::{ApiJson, AppError},
    state::AppState,
};

/// Where the session keeps a sign-in that is away at Google. Also what the
/// invitation's token is sealed with while it waits there.
const FLOW_KEY: &str = "google_flow";

/// How long someone may take at Google, in seconds.
const FLOW_SECONDS: i64 = 10 * 60;

const PROVIDER: &str = "google";

const OAUTH_STATE: AppError = AppError(StatusCode::BAD_REQUEST, "oauth_state");
const DENIED: AppError = AppError(StatusCode::BAD_REQUEST, "google_denied");
const FAILED: AppError = AppError(StatusCode::BAD_GATEWAY, "google_failed");
const INVITE_REQUIRED: AppError = AppError(StatusCode::FORBIDDEN, "invite_required");
const UNVERIFIED: AppError = AppError(StatusCode::FORBIDDEN, "email_not_verified");
const MISMATCH: AppError = AppError(StatusCode::FORBIDDEN, "email_mismatch");
const IN_USE: AppError = AppError(StatusCode::CONFLICT, "google_in_use");
const ALREADY_LINKED: AppError = AppError(StatusCode::CONFLICT, "google_already_linked");
const OTHER_ACCOUNT: AppError = AppError(StatusCode::FORBIDDEN, "google_other_account");
const NOT_SIGNED_IN: AppError = AppError(StatusCode::UNAUTHORIZED, "not_signed_in");
const NO_PASSWORD: AppError = AppError(StatusCode::BAD_REQUEST, "no_password");

/// The provider's addresses. The default is Google; tests use a stand-in.
pub struct Endpoints {
    pub auth_url: String,
    pub token_url: String,
    pub userinfo_url: String,
}

impl Default for Endpoints {
    fn default() -> Endpoints {
        Endpoints {
            auth_url: "https://accounts.google.com/o/oauth2/v2/auth".to_owned(),
            token_url: "https://oauth2.googleapis.com/token".to_owned(),
            userinfo_url: "https://openidconnect.googleapis.com/v1/userinfo".to_owned(),
        }
    }
}

type OauthClient =
    BasicClient<EndpointSet, EndpointNotSet, EndpointNotSet, EndpointNotSet, EndpointSet>;

/// This app as Google knows it.
pub struct Google {
    client: OauthClient,
    http: reqwest::Client,
    userinfo_url: String,
}

/// What Google says about the person who signed in.
#[derive(Deserialize)]
struct Profile {
    /// Names the Google account, whatever its address becomes.
    sub: String,
    email: String,
    #[serde(default)]
    email_verified: bool,
    name: Option<String>,
}

impl Google {
    /// Panics on an address that is no URL, which `Config::load` and the
    /// endpoints' fixed values rule out.
    pub fn new(client: &config::Google, public_url: &str, endpoints: Endpoints) -> Google {
        let redirect = format!("{public_url}/api/auth/google/callback");
        let oauth = BasicClient::new(ClientId::new(client.client_id.clone()))
            .set_client_secret(ClientSecret::new(client.client_secret.clone()))
            .set_auth_uri(AuthUrl::new(endpoints.auth_url).expect("the authorization URL"))
            .set_token_uri(TokenUrl::new(endpoints.token_url).expect("the token URL"))
            .set_redirect_uri(RedirectUrl::new(redirect).expect("the public URL"));
        let http = reqwest::Client::builder()
            // A redirect could carry the secret or a token elsewhere.
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()
            .expect("an HTTP client");
        Google {
            client: oauth,
            http,
            userinfo_url: endpoints.userinfo_url,
        }
    }

    /// Trades the code for a token, and the token for the profile. The log
    /// gets what went wrong, never what was sent or received.
    async fn profile(&self, code: String, verifier: String) -> Result<Profile, AppError> {
        let failed = |what: &str| {
            eprintln!("google sign-in: {what}");
            FAILED
        };
        let token = self
            .client
            .exchange_code(AuthorizationCode::new(code))
            .set_pkce_verifier(PkceCodeVerifier::new(verifier))
            .request_async(&self.http)
            .await
            .map_err(|error| match error {
                RequestTokenError::ServerResponse(response) => failed(&format!(
                    "the code was refused: {:?}",
                    response.error().as_ref()
                )),
                RequestTokenError::Request(_) => failed("no answer to the code exchange"),
                _ => failed("unreadable answer to the code exchange"),
            })?;
        let response = self
            .http
            .get(&self.userinfo_url)
            .bearer_auth(token.access_token().secret())
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|_| failed("the profile request failed"))?;
        response
            .json()
            .await
            .map_err(|_| failed("unreadable profile"))
    }
}

/// The configured provider. Without one, its routes do not exist.
pub struct Provider(Arc<Google>);

impl FromRequestParts<AppState> for Provider {
    type Rejection = AppError;

    async fn from_request_parts(_: &mut Parts, state: &AppState) -> Result<Self, AppError> {
        state
            .google
            .clone()
            .map(Provider)
            .ok_or(AppError(StatusCode::NOT_FOUND, "not_found"))
    }
}

#[derive(Serialize, TS)]
#[ts(export)]
pub struct Providers {
    google: bool,
}

pub async fn providers(State(state): State<AppState>) -> Json<Providers> {
    Json(Providers {
        google: state.google.is_some(),
    })
}

/// A sign-in that is away at Google.
#[derive(Serialize, Deserialize)]
struct Flow {
    state: String,
    verifier: String,
    /// Seconds since the Unix epoch.
    expires_at: i64,
    purpose: Purpose,
}

#[derive(Serialize, Deserialize)]
enum Purpose {
    /// The invitation's token is sealed: the session table must not hold one.
    SignIn { invite: Option<Vec<u8>> },
    /// Only the session that asked may finish it.
    Link { user_id: Uuid, session_key: Vec<u8> },
    /// A signed-in user showing their Google account once more. Bound as above.
    Reauth { user_id: Uuid, session_key: Vec<u8> },
}

/// Records a new flow in the session, in place of any other, and returns where
/// to send the browser.
async fn begin(google: &Google, session: &Session, purpose: Purpose) -> Result<String, AppError> {
    let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
    let mut request = google
        .client
        .authorize_url(CsrfToken::new_random)
        .add_scopes(["openid", "email", "profile"].map(|scope| Scope::new(scope.to_owned())))
        .set_pkce_challenge(challenge);
    if matches!(purpose, Purpose::Reauth { .. }) {
        // Has the person choose, rather than pass straight through.
        request = request.add_extra_param("prompt", "select_account");
    }
    let (url, state) = request.url();
    let flow = Flow {
        state: state.into_secret(),
        verifier: verifier.into_secret(),
        expires_at: OffsetDateTime::now_utc().unix_timestamp() + FLOW_SECONDS,
        purpose,
    };
    session.insert(FLOW_KEY, flow).await?;
    Ok(url.into())
}

#[derive(Deserialize)]
pub struct Start {
    invite: Option<String>,
    /// `1` for a signed-in user to sign in again, before enrolling.
    reauth: Option<String>,
}

pub async fn start(
    State(state): State<AppState>,
    Provider(google): Provider,
    auth: AuthSession,
    Query(query): Query<Start>,
) -> Result<Redirect, AppError> {
    if query.reauth.as_deref() == Some("1") {
        let user = auth.user.ok_or(NOT_SIGNED_IN)?;
        let purpose = Purpose::Reauth {
            user_id: user.id,
            session_key: user.session_key,
        };
        let url = begin(&google, &auth.session, purpose).await?;
        return Ok(Redirect::to(&url));
    }
    if auth.user.is_none() {
        // A session that only waits for Google need not be kept for long.
        let expires = OffsetDateTime::now_utc() + Duration::from_secs(FLOW_SECONDS as u64);
        auth.session.set_expiry(Some(Expiry::AtDateTime(expires)));
    }
    let invite = query
        .invite
        .map(|token| state.sealer.seal(FLOW_KEY.as_bytes(), token.as_bytes()));
    let url = begin(&google, &auth.session, Purpose::SignIn { invite }).await?;
    Ok(Redirect::to(&url))
}

/// Where Google sends the browser back. It always answers with a redirect to
/// one of the app's own pages, with the error code if it failed.
pub async fn callback(
    State(state): State<AppState>,
    Provider(google): Provider,
    mut auth: AuthSession,
    Query(query): Query<HashMap<String, String>>,
) -> Redirect {
    // Removed whatever comes of it: a state is good once.
    let flow = auth.session.remove::<Flow>(FLOW_KEY).await;
    let from_settings = matches!(
        &flow,
        Ok(Some(Flow {
            purpose: Purpose::Link { .. } | Purpose::Reauth { .. },
            ..
        }))
    );
    let result = match flow {
        Ok(flow) => finish(&state, &google, &mut auth, flow, query).await,
        Err(error) => Err(error.into()),
    };
    match result {
        Ok(page) => Redirect::to(page),
        Err(error) => {
            let page = if from_settings { "/settings" } else { "/login" };
            Redirect::to(&format!("{page}?error={}", error.1))
        }
    }
}

/// The page to go on to.
async fn finish(
    state: &AppState,
    google: &Google,
    auth: &mut AuthSession,
    flow: Option<Flow>,
    mut query: HashMap<String, String>,
) -> Result<&'static str, AppError> {
    let now = OffsetDateTime::now_utc().unix_timestamp();
    let flow = flow
        .filter(|flow| flow.expires_at > now && query.get("state") == Some(&flow.state))
        .ok_or(OAUTH_STATE)?;
    if let Some(error) = query.get("error") {
        return Err(if error == "access_denied" {
            DENIED
        } else {
            FAILED
        });
    }
    let code = query.remove("code").ok_or(FAILED)?;
    match flow.purpose {
        Purpose::Link {
            user_id,
            session_key,
        } => {
            auth.user
                .as_ref()
                .filter(|user| user.id == user_id && user.session_key == session_key)
                .ok_or(NOT_SIGNED_IN)?;
            let profile = google.profile(code, flow.verifier).await?;
            attach(&state.db, user_id, &session_key, &profile.sub).await?;
            Ok("/settings")
        }
        Purpose::Reauth {
            user_id,
            session_key,
        } => {
            let user = auth
                .user
                .as_ref()
                .filter(|user| user.id == user_id && user.session_key == session_key)
                .ok_or(NOT_SIGNED_IN)?;
            let profile = google.profile(code, flow.verifier).await?;
            if owner(&state.db, &profile.sub).await? != Some(user.id) {
                return Err(OTHER_ACCOUNT);
            }
            // A new id: whoever holds a copy of the cookie must not share in
            // the proof, or have started this flow to get it.
            auth.session.cycle_id().await?;
            record_reauth(&auth.session, user).await?;
            Ok("/settings")
        }
        Purpose::SignIn { invite } => {
            let profile = google.profile(code, flow.verifier).await?;
            let user = match owner(&state.db, &profile.sub).await? {
                Some(user) => user,
                None => sign_up(state, invite, profile).await?,
            };
            let user = find_user(&state.db, user)
                .await?
                .ok_or_else(|| AppError::internal("the Google user is gone"))?;
            if user.totp_on_google {
                begin_pending(&auth.session, &user).await?;
                Ok("/totp")
            } else {
                complete_login(auth, &user).await?;
                Ok("/")
            }
        }
    }
}

/// The user the Google account `subject` is linked to.
async fn owner(db: &PgPool, subject: &str) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar("SELECT user_id FROM oauth_identities WHERE provider = $1 AND subject = $2")
        .bind(PROVIDER)
        .bind(subject)
        .fetch_optional(db)
        .await
}

/// Creates the account an invitation is for, signed in to by Google alone.
async fn sign_up(
    state: &AppState,
    invite: Option<Vec<u8>>,
    profile: Profile,
) -> Result<Uuid, AppError> {
    let sealed = invite.ok_or(INVITE_REQUIRED)?;
    let token = state
        .sealer
        .open(FLOW_KEY.as_bytes(), &sealed)
        .and_then(|token| String::from_utf8(token).ok())
        .ok_or(INVITE_INVALID)?;
    let invited = invite::invited_email(&state.db, &token)
        .await?
        .ok_or(INVITE_INVALID)?;
    if !profile.email_verified {
        return Err(UNVERIFIED);
    }
    let same: bool = sqlx::query_scalar("SELECT $1::citext = $2::citext")
        .bind(&profile.email)
        .bind(&invited)
        .fetch_one(&state.db)
        .await?;
    if !same {
        return Err(MISMATCH);
    }

    let name = profile
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| is_valid_name(name))
        .map_or_else(|| local_part(&invited), str::to_owned);
    let mut tx = state.db.begin().await?;
    let user = invite::redeem(&mut tx, &token, &name, None).await?;
    let linked = sqlx::query(
        "INSERT INTO oauth_identities (user_id, provider, subject) VALUES ($1, $2, $3)
         ON CONFLICT (provider, subject) DO NOTHING",
    )
    .bind(user)
    .bind(PROVIDER)
    .bind(&profile.sub)
    .execute(&mut *tx)
    .await?;
    if linked.rows_affected() == 0 {
        // Dropping the transaction keeps the invitation.
        return Err(IN_USE);
    }
    tx.commit().await?;
    Ok(user)
}

/// The start of an address, as a name for someone who has given none.
fn local_part(email: &str) -> String {
    let local = email.split('@').next().unwrap_or(email);
    local
        .chars()
        .filter(|c| !c.is_control())
        .take(100)
        .collect()
}

/// Links the Google account `subject` to `user`, who has one at most.
async fn attach(
    db: &PgPool,
    user: Uuid,
    session_key: &[u8],
    subject: &str,
) -> Result<(), AppError> {
    let mut tx = db.begin().await?;
    // Locked, so that two links cannot both find the user without one.
    let key: Option<Vec<u8>> =
        sqlx::query_scalar("SELECT session_key FROM users WHERE id = $1 FOR UPDATE")
            .bind(user)
            .fetch_optional(&mut *tx)
            .await?;
    if key.as_deref() != Some(session_key) {
        return Err(NOT_SIGNED_IN);
    }
    let linked = sqlx::query(
        "INSERT INTO oauth_identities (user_id, provider, subject)
         SELECT $1, $2, $3 WHERE NOT EXISTS
             (SELECT 1 FROM oauth_identities WHERE user_id = $1 AND provider = $2)
         ON CONFLICT (provider, subject) DO NOTHING",
    )
    .bind(user)
    .bind(PROVIDER)
    .bind(subject)
    .execute(&mut *tx)
    .await?;
    if linked.rows_affected() == 0 {
        let owner: Option<Uuid> = sqlx::query_scalar(
            "SELECT user_id FROM oauth_identities WHERE provider = $1 AND subject = $2",
        )
        .bind(PROVIDER)
        .bind(subject)
        .fetch_optional(&mut *tx)
        .await?;
        return match owner {
            // Linking the same account again changes nothing.
            Some(owner) if owner == user => Ok(()),
            Some(_) => Err(IN_USE),
            None => Err(ALREADY_LINKED),
        };
    }
    tx.commit().await?;
    Ok(())
}

#[derive(Serialize, TS)]
#[ts(export)]
pub struct LinkUrl {
    url: String,
}

/// Asks for a 2FA or recovery code first: a stolen session must not be able to
/// add a way to sign in.
pub async fn link(
    State(state): State<AppState>,
    Provider(google): Provider,
    auth: AuthSession,
    AuthUser(user): AuthUser,
    ApiJson(body): ApiJson<totp::Code>,
) -> Result<Json<LinkUrl>, AppError> {
    check_second_factor(&state, &user, &body.code).await?;
    let purpose = Purpose::Link {
        user_id: user.id,
        session_key: user.session_key,
    };
    let url = begin(&google, &auth.session, purpose).await?;
    Ok(Json(LinkUrl { url }))
}

/// Refused without a password, which would leave no way to sign in. Asks for a
/// code like [`link`]: a stolen session must not be able to remove one either.
pub async fn unlink(
    State(state): State<AppState>,
    Provider(_): Provider,
    AuthUser(user): AuthUser,
    ApiJson(body): ApiJson<totp::Code>,
) -> Result<StatusCode, AppError> {
    if user.password_hash.is_none() {
        return Err(NO_PASSWORD);
    }
    check_second_factor(&state, &user, &body.code).await?;
    sqlx::query("DELETE FROM oauth_identities WHERE user_id = $1 AND provider = $2")
        .bind(user.id)
        .bind(PROVIDER)
        .execute(&state.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
