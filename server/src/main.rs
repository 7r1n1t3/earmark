use std::{error::Error, path::PathBuf, process::ExitCode, time::Duration};

use music_library::{
    app,
    config::Config,
    state::{self, AppState},
};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Box<dyn Error>> {
    // Relative defaults assume the working directory is `server/`.
    let config_path = std::env::var_os("APP_CONFIG")
        .map_or_else(|| PathBuf::from("../config.toml"), PathBuf::from);
    let listen = std::env::var("APP_LISTEN").unwrap_or_else(|_| "127.0.0.1:8080".into());

    let config = Config::load(&config_path)?;
    let db = database(&config.database.url)
        .await
        .map_err(|e| format!("cannot set up the database: {}", describe(&e)))?;

    let listener = TcpListener::bind(&listen)
        .await
        .map_err(|e| format!("cannot listen on {listen}: {e}"))?;
    eprintln!("listening on http://{}", listener.local_addr()?);
    axum::serve(listener, app(AppState { db }, "../web/build".as_ref()))
        .with_graceful_shutdown(shutdown())
        .await?;
    Ok(())
}

async fn database(url: &str) -> Result<PgPool, sqlx::Error> {
    let db = PgPoolOptions::new()
        .acquire_timeout(Duration::from_secs(10))
        .connect(url)
        .await?;
    state::migrate(&db).await?;
    Ok(db)
}

/// A database error for the log. The URL can hold a password, and some of
/// sqlx's messages quote parts of it, so only known-safe ones are passed on.
fn describe(error: &sqlx::Error) -> String {
    match error {
        sqlx::Error::Database(e) => e.message().to_owned(),
        sqlx::Error::Migrate(e) => format!("migration failed: {e}"),
        sqlx::Error::Io(e) => e.kind().to_string(),
        sqlx::Error::PoolTimedOut => "no connection within 10 seconds".to_owned(),
        _ => "check database.url and the server".to_owned(),
    }
}

/// Resolves on Ctrl-C, or SIGTERM as sent by `docker stop`.
async fn shutdown() {
    use tokio::signal::unix::{SignalKind, signal};

    let mut terminate = signal(SignalKind::terminate()).expect("SIGTERM handler");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = terminate.recv() => {}
    }
}
