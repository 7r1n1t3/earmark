//! A running app on a loopback port, backed by the test's own database.

// Each test binary uses only part of the harness.
#![allow(dead_code)]

use std::path::Path;

use music_library::{
    app,
    state::{self, AppState},
};
use reqwest::Client;
use sqlx::PgPool;
use tokio::net::TcpListener;

pub struct TestApp {
    pub db: PgPool,
    base_url: String,
}

impl TestApp {
    pub async fn spawn(pool: PgPool) -> TestApp {
        state::migrate(&pool).await.expect("migrations");
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        // No test of the harness reads the web app, so the directory may be empty.
        let web_dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("web");
        let router = app(AppState { db: pool.clone() }, &web_dir);
        // Dies with the test's runtime.
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        TestApp { db: pool, base_url }
    }

    /// A new browser: its own cookie jar.
    pub fn client(&self) -> Client {
        Client::builder().cookie_store(true).build().unwrap()
    }

    /// The absolute URL of `path`, which starts with `/`.
    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }
}
