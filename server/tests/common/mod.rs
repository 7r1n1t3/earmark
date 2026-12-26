//! A running app on a loopback port, backed by the test's own database.

// Each test binary uses only part of the harness.
#![allow(dead_code)]

use std::{net::SocketAddr, path::Path};

use music_library::{
    app,
    state::{self, AppState},
};
use reqwest::{
    Client,
    header::{HeaderMap, HeaderValue, ORIGIN},
};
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
        // The server's public URL is the loopback address it listens on.
        let state = AppState::new(pool.clone(), base_url.clone());
        let router = app(state, &web_dir).into_make_service_with_connect_info::<SocketAddr>();
        // Dies with the test's runtime.
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        TestApp { db: pool, base_url }
    }

    /// A new browser: its own cookie jar, and the app's `Origin` on each request
    /// that does not set another. `Secure` cookies come back over plain HTTP
    /// because the address is loopback, which the jar treats as secure.
    pub fn client(&self) -> Client {
        let mut headers = HeaderMap::new();
        headers.insert(ORIGIN, HeaderValue::from_str(&self.base_url).unwrap());
        Client::builder()
            .cookie_store(true)
            .default_headers(headers)
            .build()
            .unwrap()
    }

    /// The absolute URL of `path`, which starts with `/`.
    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }
}
