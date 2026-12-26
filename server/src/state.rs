//! What every request handler shares, and how the database is brought up.

use sqlx::PgPool;
use tower_sessions_sqlx_store::PostgresStore;

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
}

/// Brings the schema up to date: ours, then the session store's own table.
pub async fn migrate(db: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::migrate!().run(db).await?;
    PostgresStore::new(db.clone()).migrate().await
}
