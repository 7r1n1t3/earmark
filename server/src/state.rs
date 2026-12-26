//! What every request handler shares, and how the database is brought up.

use std::{sync::Arc, time::Duration};

use sqlx::PgPool;
use tower_sessions_sqlx_store::PostgresStore;

use crate::{auth::totp::Sealer, config, limit::RateLimiter};

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    /// The only `Origin` that may change anything.
    pub origin: Arc<str>,
    pub limits: Arc<Limits>,
    pub sealer: Arc<Sealer>,
}

impl AppState {
    /// Panics if `public_url` has no origin, which `Config::load` rules out.
    pub fn new(db: PgPool, public_url: String, secret_key: &str) -> AppState {
        let origin = config::origin(&public_url).expect("an http or https public URL");
        AppState {
            db,
            origin: origin.into(),
            limits: Arc::default(),
            sealer: Arc::new(Sealer::new(secret_key)),
        }
    }
}

/// How often each guessable thing may be tried.
pub struct Limits {
    /// Failed sign-ins per email address.
    pub login_email: RateLimiter,
    /// Failed sign-ins per client address.
    pub login_ip: RateLimiter,
    /// Wrong 2FA codes per account, across sign-ins.
    pub totp_account: RateLimiter,
    /// Wrong 2FA codes per pending login.
    pub totp_pending: RateLimiter,
}

impl Default for Limits {
    fn default() -> Limits {
        let window = Duration::from_secs(15 * 60);
        Limits {
            login_email: RateLimiter::new(10, window),
            login_ip: RateLimiter::new(50, window),
            totp_account: RateLimiter::new(10, window),
            totp_pending: RateLimiter::new(5, window),
        }
    }
}

/// Brings the schema up to date: ours, then the session store's own table.
pub async fn migrate(db: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::migrate!().run(db).await?;
    PostgresStore::new(db.clone()).migrate().await
}

/// Deletes expired sessions. The store's own query compares against local time.
pub async fn purge_sessions(db: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM tower_sessions.session WHERE expiry_date < now()")
        .execute(db)
        .await?;
    Ok(())
}
