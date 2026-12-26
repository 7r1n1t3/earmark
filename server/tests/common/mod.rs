//! A running app on a loopback port, backed by the test's own database.

// Each test binary uses only part of the harness.
#![allow(dead_code)]

use std::{
    io::Write,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

use async_trait::async_trait;
use music_library::{
    api::{catalogue::Catalogue, uploads::Uploads},
    app,
    auth::password,
    cache::Cache,
    config::Auth,
    i18n::Locale,
    jobs::Jobs,
    mail::{Mail, Mailer},
    state::{self, AppState},
    storage::Storage,
};
use reqwest::{
    Client, ClientBuilder, Response,
    cookie::{CookieStore, Jar},
    header::{COOKIE, HeaderMap, HeaderValue, ORIGIN},
    redirect::Policy,
};
use serde_json::{Value, json};
use sqlx::{PgPool, types::Uuid};
use tokio::net::TcpListener;
use totp_rs::{Builder, Secret};

/// The password of every account the tests make.
pub const PASSWORD: &str = "correct horse battery";

/// An `auth.secret_key` long enough to be accepted.
pub const SECRET_KEY: &str = "tests only: not a real secret key";

/// A mail as the stand-in for the SMTP server received it.
#[derive(Clone)]
pub struct SentMail {
    pub to: String,
    pub locale: Locale,
    pub subject: String,
    pub body: String,
}

impl SentMail {
    /// The token at the end of the link to `page`.
    pub fn token(&self, app: &TestApp, page: &str) -> String {
        let prefix = app.url(&format!("/{page}/"));
        let start = self.body.find(&prefix).expect("a link in the mail") + prefix.len();
        let rest = &self.body[start..];
        rest.split_whitespace().next().unwrap().to_owned()
    }
}

/// Keeps mails instead of sending them.
#[derive(Default)]
pub struct Outbox(Mutex<Vec<SentMail>>);

#[async_trait]
impl Mailer for Outbox {
    async fn send(&self, to: &str, locale: Locale, mail: Mail) -> Result<(), String> {
        let (subject, body) = mail.render(locale);
        self.0.lock().unwrap().push(SentMail {
            to: to.to_owned(),
            locale,
            subject,
            body,
        });
        Ok(())
    }
}

pub struct TestApp {
    pub db: PgPool,
    base_url: String,
    /// The app's queue. Nothing runs it but [`TestApp::mail`] and the test.
    pub jobs: Jobs,
    /// The queue of stored files to remove, which only the test runs.
    pub deletions: Jobs,
    /// The queue of conversions, which only the test runs.
    pub audio: Jobs,
    /// Stands in for the Storage Box: a folder of the test's own.
    pub storage: Arc<Storage>,
    storage_dir: TempDir,
    /// Where partial uploads are kept.
    cache_dir: TempDir,
    outbox: Arc<Outbox>,
}

impl TestApp {
    pub async fn spawn(pool: PgPool) -> TestApp {
        TestApp::spawn_with(pool, |_| {}).await
    }

    /// As [`spawn`](Self::spawn), with the state changed before it is served.
    pub async fn spawn_with(pool: PgPool, change: impl FnOnce(&mut AppState)) -> TestApp {
        state::migrate(&pool).await.expect("migrations");
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        // No test of the harness reads the web app, so the directory may be empty.
        let web_dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("web");
        // The server's public URL is the loopback address it listens on.
        let storage_dir = TempDir::new();
        let storage = Storage::fs(&storage_dir.0).expect("temporary storage");
        let catalogue = no_catalogue();
        let cache_dir = TempDir::new();
        let uploads = Uploads::new(&cache_dir.0, 500);
        let mut state = AppState::new(
            pool.clone(),
            base_url.clone(),
            &auth_config(),
            storage,
            catalogue,
            uploads,
            Cache::new(&cache_dir.0, 1 << 30),
        );
        change(&mut state);
        let outbox = Arc::new(Outbox::default());
        let jobs = music_library::jobs(&state, outbox.clone());
        let deletions = music_library::delete_jobs(&state);
        let audio = music_library::audio_jobs(&state);
        let storage = state.storage.clone();
        let router = app(state, &web_dir).into_make_service_with_connect_info::<SocketAddr>();
        // Dies with the test's runtime.
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        TestApp {
            db: pool,
            base_url,
            jobs,
            deletions,
            audio,
            storage,
            storage_dir,
            cache_dir,
            outbox,
        }
    }

    /// Where [`storage`](Self::storage) keeps its files.
    pub fn storage_dir(&self) -> &Path {
        &self.storage_dir.0
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir.0
    }

    /// Runs the jobs that are due, then returns every mail sent so far.
    pub async fn mail(&self) -> Vec<SentMail> {
        self.jobs.run_due().await.expect("the job queue");
        self.outbox.0.lock().unwrap().clone()
    }

    /// A new browser: its own cookie jar, and the app's `Origin` on each request
    /// that does not set another. `Secure` cookies come back over plain HTTP
    /// because the address is loopback, which the jar treats as secure.
    /// Redirects are left to the test.
    pub fn client(&self) -> Client {
        self.client_with_jar(Arc::default())
    }

    /// As [`client`](Self::client), with a cookie jar the test can look into.
    pub fn client_with_jar(&self, jar: Arc<Jar>) -> Client {
        self.builder(HeaderMap::new())
            .cookie_provider(jar)
            .build()
            .unwrap()
    }

    /// Someone who holds a copy of the cookies `jar` has now, and keeps sending
    /// them whatever the server says, with a forged `Origin`.
    pub fn thief(&self, jar: &Jar) -> Client {
        let url = self.url("/").parse().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(COOKIE, jar.cookies(&url).expect("a cookie to copy"));
        self.builder(headers).build().unwrap()
    }

    fn builder(&self, mut headers: HeaderMap) -> ClientBuilder {
        headers.insert(ORIGIN, HeaderValue::from_str(&self.base_url).unwrap());
        Client::builder()
            .default_headers(headers)
            .redirect(Policy::none())
    }

    /// The absolute URL of `path`, which starts with `/`.
    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }

    /// A signed-in admin with an authenticator, `admin@x.com`. Once per test.
    pub async fn admin(&self) -> Client {
        self.signed_in("admin@x.com", true).await
    }

    /// A signed-in user with an authenticator. Once per address and test.
    pub async fn member(&self, email: &str) -> Client {
        self.signed_in(email, false).await
    }

    async fn signed_in(&self, email: &str, is_admin: bool) -> Client {
        let user = self.user(email).await;
        sqlx::query("UPDATE users SET is_admin = $2 WHERE id = $1")
            .bind(user)
            .bind(is_admin)
            .execute(&self.db)
            .await
            .unwrap();
        let client = self.client();
        self.login(&client, email).await;
        self.enrol(&client).await;
        client
    }

    /// A new account with [`PASSWORD`], named after the address.
    pub async fn user(&self, email: &str) -> Uuid {
        let hash = password::hash(PASSWORD.to_owned()).await;
        sqlx::query_scalar(
            "INSERT INTO users (email, name, password_hash)
             VALUES ($1::citext, split_part($1, '@', 1), $2) RETURNING id",
        )
        .bind(email)
        .bind(hash)
        .fetch_one(&self.db)
        .await
        .unwrap()
    }

    /// Gives the password, and returns what comes next.
    pub async fn login(&self, client: &Client, email: &str) -> String {
        let body = json!({ "email": email, "password": PASSWORD });
        let response = self.post(client, "/api/auth/login", body).await;
        assert_eq!(response.status(), 200);
        let body: Value = response.json().await.unwrap();
        body["next"].as_str().unwrap().to_owned()
    }

    /// Enrols the authenticator of a pending login, which signs it in. Returns
    /// the secret and the recovery codes.
    pub async fn enrol(&self, client: &Client) -> (String, Vec<String>) {
        let response = self.post(client, "/api/auth/totp/enroll", json!({})).await;
        assert_eq!(response.status(), 200);
        let body: Value = response.json().await.unwrap();
        let secret = body["secret"].as_str().unwrap().to_owned();
        let body = json!({ "code": totp_code(&secret, now()) });
        let response = self.post(client, "/api/auth/totp/confirm", body).await;
        assert_eq!(response.status(), 200);
        let body: Value = response.json().await.unwrap();
        let codes = serde_json::from_value(body["recovery_codes"].clone()).unwrap();
        (secret, codes)
    }

    pub async fn post(&self, client: &Client, path: &str, body: Value) -> Response {
        client
            .post(self.url(path))
            .json(&body)
            .send()
            .await
            .unwrap()
    }
}

/// A folder that goes when the test does.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> TempDir {
        let name = format!("dir-{}", Uuid::new_v4());
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        std::fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A catalogue on the discard port, so that no test reaches the real one. A
/// test that needs answers puts its own stand-in in the state.
pub fn no_catalogue() -> Catalogue {
    Catalogue::new("tests@example.com", "http://127.0.0.1:9")
}

fn auth_config() -> Auth {
    Auth {
        invite_expiry_hours: 72,
        reset_expiry_minutes: 30,
        secret_key: SECRET_KEY.to_owned(),
        google: None,
    }
}

/// Seconds since the Unix epoch.
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// What an authenticator holding the base32 `secret` shows at `time`.
pub fn totp_code(secret: &str, time: u64) -> String {
    let secret = Secret::try_from_base32(secret).unwrap();
    let totp = Builder::new().with_secret(secret).build().unwrap();
    totp.generate(time).to_string()
}

/// Runs the program with `args` on the test's database and `stdin` as input.
pub fn cli(db: &PgPool, args: &[&str], stdin: &str) -> Output {
    cli_with_env(db, args, stdin, &[])
}

/// As [`cli`], with more settings in the environment.
pub fn cli_with_env(db: &PgPool, args: &[&str], stdin: &str, env: &[(&str, &str)]) -> Output {
    let base = std::env::var("DATABASE_URL").unwrap();
    let (server_url, _) = base.rsplit_once('/').unwrap();
    let name = db.connect_options().get_database().unwrap().to_owned();
    let example = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../config.example.toml");
    let mut child = Command::new(env!("CARGO_BIN_EXE_music-library"))
        .args(args)
        .env("APP_CONFIG", example)
        .env("APP__DATABASE__URL", format!("{server_url}/{name}"))
        // The example file leaves these blank.
        .env("APP__EMAIL__PASSWORD", "x")
        .env("APP__AUTH__SECRET_KEY", SECRET_KEY)
        .env("APP__AUTH__GOOGLE__CLIENT_ID", "x")
        .env("APP__AUTH__GOOGLE__CLIENT_SECRET", "x")
        .envs(env.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // A refused command ends before it reads.
    let _ = writeln!(child.stdin.take().unwrap(), "{stdin}");
    child.wait_with_output().unwrap()
}
