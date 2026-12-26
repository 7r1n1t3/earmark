//! What every request handler shares, and how the database is brought up.

use std::{sync::Arc, time::Duration};

use sqlx::PgPool;
use tower_sessions_sqlx_store::PostgresStore;

use crate::{
    api::{catalogue::Catalogue, uploads::Uploads},
    auth::google::{Endpoints, Google},
    cache::Cache,
    config,
    limit::RateLimiter,
    seal::Sealer,
    storage::Storage,
};

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    /// The only `Origin` that may change anything.
    pub origin: Arc<str>,
    /// Where links in mails lead, without a trailing slash.
    pub public_url: Arc<str>,
    pub invite_expiry_hours: u32,
    pub reset_expiry_minutes: u32,
    pub limits: Arc<Limits>,
    pub sealer: Arc<Sealer>,
    pub storage: Arc<Storage>,
    pub uploads: Arc<Uploads>,
    pub cache: Arc<Cache>,
    /// Replace it to use a stand-in for MusicBrainz.
    pub catalogue: Arc<Catalogue>,
    /// Absent without `[auth.google]`. Replace it to use another provider.
    pub google: Option<Arc<Google>>,
}

impl AppState {
    /// Panics if `public_url` has no origin, which `Config::load` rules out.
    pub fn new(
        db: PgPool,
        public_url: String,
        auth: &config::Auth,
        storage: Storage,
        catalogue: Catalogue,
        uploads: Uploads,
        cache: Cache,
    ) -> AppState {
        let origin = config::origin(&public_url).expect("an http or https public URL");
        let public_url = public_url.trim_end_matches('/');
        let google = auth.google.as_ref().map(|client| {
            let google = Google::new(client, public_url, Endpoints::default());
            Arc::new(google)
        });
        AppState {
            db,
            google,
            origin: origin.into(),
            public_url: public_url.into(),
            invite_expiry_hours: auth.invite_expiry_hours,
            reset_expiry_minutes: auth.reset_expiry_minutes,
            limits: Arc::default(),
            sealer: Arc::new(Sealer::new(&auth.secret_key)),
            storage: Arc::new(storage),
            catalogue: Arc::new(catalogue),
            uploads: Arc::new(uploads),
            cache: Arc::new(cache),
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
    /// Reset mails per email address.
    pub reset_email: RateLimiter,
    /// Reset requests per client address.
    pub reset_ip: RateLimiter,
    /// Wrong current passwords per account, when changing it.
    pub password_account: RateLimiter,
}

impl Default for Limits {
    fn default() -> Limits {
        let window = Duration::from_secs(15 * 60);
        let hour = Duration::from_secs(60 * 60);
        Limits {
            login_email: RateLimiter::new(10, window),
            login_ip: RateLimiter::new(50, window),
            totp_account: RateLimiter::new(10, window),
            totp_pending: RateLimiter::new(5, window),
            reset_email: RateLimiter::new(5, hour),
            reset_ip: RateLimiter::new(50, hour),
            password_account: RateLimiter::new(10, window),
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
