//! The app as the browser tests run it (`web/e2e/`): mail is kept instead of
//! sent, files go to a local folder, and Google and MusicBrainz are stand-ins.
//! It reads no `config.toml` and no `APP__` variable, so no real credential can
//! reach it, and it contacts nothing but the database on this machine.
//!
//! It has a database of its own, `music_e2e`, emptied at each start. The
//! stand-ins and what only the tests may do are served on a second port, so the
//! app's own routes are those of any other build.

#[cfg(not(debug_assertions))]
compile_error!("the e2e feature is for tests and must not be in a release build");

use std::{
    collections::HashMap,
    error::Error,
    net::SocketAddr,
    path::Path,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use axum::{
    Form, Json, Router,
    extract::{Query, State},
    http::{HeaderMap, StatusCode, Uri, header::AUTHORIZATION},
    response::Redirect,
    routing::{get, post},
};
use music_library::{
    api::{catalogue::Catalogue, uploads::Uploads},
    app,
    auth::{
        google::{Endpoints, Google},
        password,
    },
    cache::Cache,
    config,
    i18n::Locale,
    mail::{Mail, Mailer},
    state::{self, AppState},
    storage::Storage,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use tokio::net::TcpListener;
use url::Url;

/// The same in `web/playwright.config.ts` and `web/e2e/helpers.ts`.
const APP: &str = "127.0.0.1:8765";
const STAND_INS: &str = "127.0.0.1:8766";

const DATABASE: &str = "music_e2e";
const DEV_DATABASE_URL: &str = "postgres://music:music-dev@127.0.0.1:5432/music";

/// The admin every run starts with, without an authenticator.
const ADMIN: (&str, &str) = ("admin@e2e.test", "correct horse battery");

#[derive(Clone, Serialize)]
struct SentMail {
    to: String,
    locale: &'static str,
    subject: String,
    body: String,
}

#[derive(Clone, Default)]
struct Outbox(Arc<Mutex<Vec<SentMail>>>);

#[async_trait]
impl Mailer for Outbox {
    async fn send(&self, to: &str, locale: Locale, mail: Mail) -> Result<(), String> {
        let (subject, body) = mail.render(locale);
        self.0.lock().unwrap().push(SentMail {
            to: to.to_owned(),
            locale: locale.code(),
            subject,
            body,
        });
        Ok(())
    }
}

/// Who the fake Google says is signing in.
#[derive(Clone, Deserialize)]
struct Profile {
    sub: String,
    email: String,
    name: String,
}

#[derive(Default)]
struct Grants {
    next: Option<Profile>,
    /// By code, then by token: both are the profile's `sub`.
    profiles: HashMap<String, Profile>,
}

#[derive(Clone)]
struct StandIns {
    db: PgPool,
    outbox: Outbox,
    google: Arc<Mutex<Grants>>,
}

async fn mail(State(stand_ins): State<StandIns>) -> Json<Vec<SentMail>> {
    Json(stand_ins.outbox.0.lock().unwrap().clone())
}

#[derive(Deserialize)]
struct NewUser {
    email: String,
    name: String,
    password: String,
}

/// An account without the detour of an invitation.
async fn user(
    State(stand_ins): State<StandIns>,
    Json(user): Json<NewUser>,
) -> Result<StatusCode, StatusCode> {
    add_user(
        &stand_ins.db,
        &user.email,
        &user.name,
        &user.password,
        false,
    )
    .await
    .map_err(|_| StatusCode::CONFLICT)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn add_user(
    db: &PgPool,
    email: &str,
    name: &str,
    password: &str,
    is_admin: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO users (email, name, password_hash, is_admin)
         VALUES ($1::citext, $2, $3, $4)",
    )
    .bind(email)
    .bind(name)
    .bind(password::hash(password.to_owned()).await)
    .bind(is_admin)
    .execute(db)
    .await?;
    Ok(())
}

async fn next_profile(
    State(stand_ins): State<StandIns>,
    Json(profile): Json<Profile>,
) -> StatusCode {
    stand_ins.google.lock().unwrap().next = Some(profile);
    StatusCode::NO_CONTENT
}

/// Consents at once, and sends the browser back to the app.
async fn consent(
    State(stand_ins): State<StandIns>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Redirect, StatusCode> {
    let mut back = query
        .get("redirect_uri")
        .filter(|uri| uri.starts_with(&format!("http://{APP}/")))
        .and_then(|uri| Url::parse(uri).ok())
        .ok_or(StatusCode::BAD_REQUEST)?;
    let state = query.get("state").ok_or(StatusCode::BAD_REQUEST)?;
    back.query_pairs_mut().append_pair("state", state);
    let mut grants = stand_ins.google.lock().unwrap();
    match grants.next.take() {
        Some(profile) => {
            back.query_pairs_mut().append_pair("code", &profile.sub);
            grants.profiles.insert(profile.sub.clone(), profile);
        }
        None => {
            back.query_pairs_mut().append_pair("error", "access_denied");
        }
    }
    Ok(Redirect::to(back.as_str()))
}

/// The app's own tests check the client credentials and PKCE; this does not.
async fn token(Form(form): Form<HashMap<String, String>>) -> Result<Json<Value>, StatusCode> {
    let code = form.get("code").ok_or(StatusCode::BAD_REQUEST)?;
    Ok(Json(
        json!({ "access_token": code, "token_type": "Bearer" }),
    ))
}

async fn userinfo(
    State(stand_ins): State<StandIns>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    let grants = stand_ins.google.lock().unwrap();
    let profile = headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .and_then(|token| grants.profiles.get(token))
        .ok_or(StatusCode::UNAUTHORIZED)?;
    Ok(Json(json!({
        "sub": profile.sub,
        "email": profile.email,
        "email_verified": true,
        "name": profile.name,
    })))
}

/// The one album and the one song the fake MusicBrainz knows.
const ALBUM: &str = "11111111-1111-1111-1111-111111111111";
const SONG: &str = "22222222-2222-2222-2222-222222222222";

async fn musicbrainz(uri: Uri) -> Result<Json<Value>, StatusCode> {
    let credit = json!([{ "name": "Miles Davis" }]);
    let relation = |url: &str| json!({ "type": "streaming", "url": { "resource": url } });
    let album = json!({
        "id": ALBUM, "title": "Kind of Blue", "artist-credit": credit,
        "first-release-date": "1959-08-17", "primary-type": "Album",
    });
    let song = json!({
        "id": SONG, "title": "So What", "artist-credit": credit,
        "first-release-date": "1959", "length": 545_000,
    });
    let path = uri.path().trim_start_matches("/musicbrainz/");
    Ok(Json(match path {
        "release-group" => json!({ "release-groups": [album] }),
        "recording" => json!({ "recordings": [song] }),
        "release" => json!({ "releases": [{ "relations": [
            relation("https://open.spotify.com/album/kind-of-blue"),
        ] }] }),
        _ if path == format!("release-group/{ALBUM}") => album,
        _ if path == format!("recording/{SONG}") => song,
        _ => return Err(StatusCode::NOT_FOUND),
    }))
}

/// An empty `music_e2e` next to the database of `DATABASE_URL`, which must be
/// on this machine: nothing elsewhere is ever dropped.
async fn database() -> Result<PgPool, Box<dyn Error>> {
    let url = std::env::var("DATABASE_URL").unwrap_or_else(|_| DEV_DATABASE_URL.to_owned());
    let options: PgConnectOptions = url.parse()?;
    if !["127.0.0.1", "localhost", "::1"].contains(&options.get_host()) {
        return Err("the e2e server only uses a database on this machine".into());
    }
    let server = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(options.clone())
        .await?;
    for statement in [
        format!("DROP DATABASE IF EXISTS {DATABASE} WITH (FORCE)"),
        format!("CREATE DATABASE {DATABASE}"),
    ] {
        sqlx::query(&statement).execute(&server).await?;
    }
    server.close().await;
    let db = PgPoolOptions::new()
        .connect_with(options.database(DATABASE))
        .await?;
    state::migrate(&db).await?;
    Ok(db)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    // Bound first: a second server must not empty the database of a running one.
    let listener = TcpListener::bind(APP).await?;
    let stand_in_listener = TcpListener::bind(STAND_INS).await?;

    let db = database().await?;
    add_user(&db, ADMIN.0, "Admin", ADMIN.1, true).await?;

    let files = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/e2e");
    let _ = std::fs::remove_dir_all(&files);
    let storage_dir = files.join("storage");
    let cache_dir = files.join("cache");
    std::fs::create_dir_all(&storage_dir)?;
    std::fs::create_dir_all(&cache_dir)?;

    let stand_ins_url = format!("http://{STAND_INS}");
    let auth = config::Auth {
        invite_expiry_hours: 72,
        reset_expiry_minutes: 30,
        secret_key: "e2e tests only: not a real secret".to_owned(),
        google: None,
    };
    let mut state = AppState::new(
        db.clone(),
        format!("http://{APP}"),
        &auth,
        Storage::fs(&storage_dir)?,
        Catalogue::new("e2e@example.com", &format!("{stand_ins_url}/musicbrainz")),
        Uploads::new(&cache_dir, 500),
        Cache::new(&cache_dir, 1 << 30),
    );
    let client = config::Google {
        client_id: "e2e-client".to_owned(),
        client_secret: "e2e-secret".to_owned(),
    };
    let endpoints = Endpoints {
        auth_url: format!("{stand_ins_url}/google/auth"),
        token_url: format!("{stand_ins_url}/google/token"),
        userinfo_url: format!("{stand_ins_url}/google/userinfo"),
    };
    state.google = Some(Arc::new(Google::new(&client, &state.public_url, endpoints)));

    let outbox = Outbox::default();
    let jobs = music_library::jobs(&state, Arc::new(outbox.clone()));
    tokio::spawn(async move { jobs.work().await });
    let deletions = music_library::delete_jobs(&state);
    tokio::spawn(async move { deletions.work().await });
    let audio = music_library::audio_jobs(&state);
    tokio::spawn(async move { audio.work().await });

    let stand_ins = Router::new()
        .route("/mail", get(mail))
        .route("/users", post(user))
        .route("/google/next", post(next_profile))
        .route("/google/auth", get(consent))
        .route("/google/token", post(token))
        .route("/google/userinfo", get(userinfo))
        .route("/musicbrainz/{*path}", get(musicbrainz))
        .with_state(StandIns {
            db,
            outbox,
            google: Arc::default(),
        });
    tokio::spawn(async move { axum::serve(stand_in_listener, stand_ins).await });

    let web = Path::new(env!("CARGO_MANIFEST_DIR")).join("../web/build");
    let router = app(state, &web).into_make_service_with_connect_info::<SocketAddr>();
    eprintln!("e2e server on http://{APP}, stand-ins on {stand_ins_url}");
    axum::serve(listener, router).await?;
    Ok(())
}
