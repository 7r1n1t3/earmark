mod common;

use std::{
    io::Write,
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::Arc,
};

use axum::{
    Router,
    body::Body,
    extract::State,
    http::{Request, header},
    routing::get,
};
use axum_login::AuthManagerLayerBuilder;
use common::TestApp;
use music_library::{
    auth::{self, AuthSession, AuthUser, Backend, password},
    state,
};
use reqwest::{Client, Response};
use serde_json::{Value, json};
use sqlx::{PgPool, types::Uuid};
use tower::ServiceExt;
use tower_sessions::{
    MemoryStore, Session, SessionManagerLayer, SessionStore,
    cookie::time::{Duration, OffsetDateTime},
    session::{Id, Record},
};
use tower_sessions_sqlx_store::PostgresStore;

const PASSWORD: &str = "correct horse battery";

async fn user(db: &PgPool, email: &str) -> Uuid {
    let hash = password::hash(PASSWORD.to_owned()).await;
    sqlx::query_scalar(
        "INSERT INTO users (email, name, password_hash) VALUES ($1::citext, 'Ann', $2) RETURNING id",
    )
    .bind(email)
    .bind(hash)
    .fetch_one(db)
    .await
    .unwrap()
}

async fn login(app: &TestApp, client: &Client, email: &str, password: &str) -> Response {
    client
        .post(app.url("/api/auth/login"))
        .json(&json!({ "email": email, "password": password }))
        .send()
        .await
        .unwrap()
}

async fn expect(response: Response, status: u16, body: Value) {
    assert_eq!(response.status(), status);
    assert_eq!(response.json::<Value>().await.unwrap(), body);
}

/// The `Cookie` header of a signed-in session, written straight to the store:
/// signing in through the API also takes a second factor.
async fn session_cookie(db: &PgPool, user: Uuid) -> String {
    let key: Vec<u8> = sqlx::query_scalar("SELECT session_key FROM users WHERE id = $1")
        .bind(user)
        .fetch_one(db)
        .await
        .unwrap();
    let data = json!({ "user_id": user, "auth_hash": key });
    let mut record = Record {
        id: Id::default(),
        data: [("axum-login.data".to_owned(), data)].into(),
        expiry_date: OffsetDateTime::now_utc() + Duration::hours(1),
    };
    PostgresStore::new(db.clone())
        .create(&mut record)
        .await
        .unwrap();
    format!("id={}", record.id)
}

async fn me(app: &TestApp, cookie: &str) -> Response {
    app.client()
        .get(app.url("/api/me"))
        .header("cookie", cookie)
        .send()
        .await
        .unwrap()
}

async fn patch_me(app: &TestApp, cookie: &str, body: Value) -> Response {
    app.client()
        .patch(app.url("/api/me"))
        .header("cookie", cookie)
        .json(&body)
        .send()
        .await
        .unwrap()
}

#[sqlx::test]
async fn wrong_password_and_unknown_email_look_alike(db: PgPool) {
    let app = TestApp::spawn(db).await;
    user(&app.db, "ann@x.com").await;
    sqlx::query("INSERT INTO users (email, name) VALUES ('google@x.com', 'G')")
        .execute(&app.db)
        .await
        .unwrap();

    for email in ["ann@x.com", "nobody@x.com", "google@x.com", ""] {
        let response = login(&app, &app.client(), email, "wrong password").await;
        expect(response, 401, json!({ "code": "bad_credentials" })).await;
    }
}

#[sqlx::test]
async fn correct_password_still_needs_a_second_factor(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let ann = user(&app.db, "ann@x.com").await;
    let client = app.client();

    let response = login(&app, &client, " Ann@X.com ", PASSWORD).await;

    let cookie = response.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .to_owned();
    for flag in ["HttpOnly", "Secure", "SameSite=Lax", "Path=/"] {
        assert!(cookie.contains(flag), "{flag} missing: {cookie}");
    }
    expect(response, 200, json!({ "next": "enroll" })).await;
    // The pending login is kept, for five minutes at most.
    let lasting: (i64, bool) = sqlx::query_as(
        "SELECT count(*), bool_and(expiry_date <= now() + interval '5 minutes')
         FROM tower_sessions.session",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(lasting, (1, true));
    let response = client.get(app.url("/api/me")).send().await.unwrap();
    expect(response, 401, json!({ "code": "not_signed_in" })).await;

    sqlx::query("INSERT INTO totp (user_id, secret_enc) VALUES ($1, '')")
        .bind(ann)
        .execute(&app.db)
        .await
        .unwrap();
    let response = login(&app, &client, "ann@x.com", PASSWORD).await;
    expect(response, 200, json!({ "next": "enroll" })).await;

    sqlx::query("UPDATE totp SET confirmed_at = now()")
        .execute(&app.db)
        .await
        .unwrap();
    let response = login(&app, &client, "ann@x.com", PASSWORD).await;
    expect(response, 200, json!({ "next": "totp" })).await;
}

#[sqlx::test]
async fn signing_in_again_ends_the_session_that_was_there(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let ann = user(&app.db, "ann@x.com").await;
    user(&app.db, "bo@x.com").await;
    let cookie = session_cookie(&app.db, ann).await;

    let response = app
        .client()
        .post(app.url("/api/auth/login"))
        .header("cookie", &cookie)
        .json(&json!({ "email": "bo@x.com", "password": PASSWORD }))
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), 200);
    let new = response.headers()["set-cookie"].to_str().unwrap();
    assert!(!new.starts_with(&cookie), "{new}");
    assert_eq!(me(&app, &cookie).await.status(), 401);
}

#[sqlx::test]
async fn changes_need_the_apps_origin(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let ann = user(&app.db, "ann@x.com").await;
    let cookie = session_cookie(&app.db, ann).await;
    let refused = json!({ "code": "bad_origin" });

    for origin in ["https://evil.example", "null"] {
        let response = app
            .client()
            .post(app.url("/api/auth/login"))
            .header("origin", origin)
            .json(&json!({ "email": "ann@x.com", "password": PASSWORD }))
            .send()
            .await
            .unwrap();
        expect(response, 403, refused.clone()).await;
    }
    // No `Origin` at all, on each kind of change.
    let bare = Client::new();
    for request in [
        bare.post(app.url("/api/auth/logout")),
        bare.patch(app.url("/api/me")).json(&json!({ "name": "X" })),
    ] {
        let response = request.header("cookie", &cookie).send().await.unwrap();
        expect(response, 403, refused.clone()).await;
    }
    // Reading needs none.
    let response = bare.get(app.url("/api/me")).header("cookie", &cookie);
    assert_eq!(response.send().await.unwrap().status(), 200);
}

#[sqlx::test]
async fn eleventh_failed_login_for_an_email_is_refused(db: PgPool) {
    let app = TestApp::spawn(db).await;
    user(&app.db, "ann@x.com").await;
    user(&app.db, "bo@x.com").await;
    let client = app.client();
    let limited = json!({ "code": "too_many_attempts" });

    // Successes do not count.
    for _ in 0..11 {
        let response = login(&app, &client, "ann@x.com", PASSWORD).await;
        assert_eq!(response.status(), 200);
    }
    for _ in 0..10 {
        let response = login(&app, &client, "ann@x.com", "wrong password").await;
        assert_eq!(response.status(), 401);
    }
    let response = login(&app, &client, "ann@x.com", "wrong password").await;
    expect(response, 429, limited.clone()).await;
    let response = login(&app, &client, "ANN@x.com", PASSWORD).await;
    expect(response, 429, limited).await;

    let response = login(&app, &client, "bo@x.com", PASSWORD).await;
    assert_eq!(response.status(), 200);
}

#[sqlx::test]
async fn fifty_first_failed_login_from_an_address_is_refused(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let client = app.client();
    let attempt = async |n: usize, address: &str| {
        client
            .post(app.url("/api/auth/login"))
            .header("x-forwarded-for", address)
            .json(&json!({ "email": format!("{n}@x.com"), "password": "wrong password" }))
            .send()
            .await
            .unwrap()
            .status()
    };

    // The peer is loopback, so the proxy's header names the client. Only its
    // last entry is the proxy's own; the rest is whatever the client sent.
    for n in 0..50 {
        assert_eq!(attempt(n, &format!("10.0.0.{n}, 203.0.113.9")).await, 401);
    }
    assert_eq!(attempt(50, "203.0.113.9").await, 429);
    assert_eq!(attempt(51, "203.0.113.10").await, 401);
}

#[sqlx::test]
async fn me_is_read_and_changed(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let ann = user(&app.db, "ann@x.com").await;
    let cookie = session_cookie(&app.db, ann).await;
    let before = json!({ "name": "Ann", "locale": "en", "stream_format": "mp3" });
    expect(me(&app, &cookie).await, 200, before).await;

    let change = json!({ "name": " Änn ", "locale": "de", "stream_format": "original" });
    let after = json!({ "name": "Änn", "locale": "de", "stream_format": "original" });
    expect(patch_me(&app, &cookie, change).await, 200, after.clone()).await;
    expect(patch_me(&app, &cookie, json!({})).await, 200, after.clone()).await;

    for (change, code) in [
        (json!({ "name": "  " }), "invalid_name"),
        (json!({ "name": "a".repeat(101) }), "invalid_name"),
        (json!({ "name": "a\u{0}" }), "invalid_name"),
        (json!({ "locale": "ja" }), "invalid_locale"),
        (json!({ "stream_format": "ogg" }), "invalid_stream_format"),
        (json!({ "name": "Bo", "locale": "ja" }), "invalid_locale"),
        (json!({ "name": 1 }), "bad_request"),
    ] {
        let response = patch_me(&app, &cookie, change).await;
        assert!(response.status().is_client_error());
        assert_eq!(
            response.json::<Value>().await.unwrap(),
            json!({ "code": code })
        );
    }
    expect(me(&app, &cookie).await, 200, after).await;
}

#[sqlx::test]
async fn logout_and_a_new_session_key_end_sessions(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let ann = user(&app.db, "ann@x.com").await;
    let first = session_cookie(&app.db, ann).await;
    let second = session_cookie(&app.db, ann).await;

    let response = app
        .client()
        .post(app.url("/api/auth/logout"))
        .header("cookie", &first)
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), 204);
    assert_eq!(me(&app, &first).await.status(), 401);
    assert_eq!(me(&app, &second).await.status(), 200);

    sqlx::query("UPDATE users SET session_key = uuid_send(gen_random_uuid())")
        .execute(&app.db)
        .await
        .unwrap();
    assert_eq!(me(&app, &second).await.status(), 401);
}

#[sqlx::test]
async fn a_pending_login_ends_with_the_session_key(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let ann = user(&app.db, "ann@x.com").await;
    let session = Session::new(None, Arc::new(MemoryStore::default()), None);
    assert!(
        auth::pending_user(&session, &app.db)
            .await
            .unwrap()
            .is_none()
    );

    let found = auth::find_user(&app.db, ann).await.unwrap().unwrap();
    auth::begin_pending(&session, &found).await.unwrap();
    let pending = auth::pending_user(&session, &app.db).await.unwrap();
    assert_eq!(pending.map(|user| user.id), Some(ann));

    sqlx::query("UPDATE users SET session_key = uuid_send(gen_random_uuid())")
        .execute(&app.db)
        .await
        .unwrap();
    assert!(
        auth::pending_user(&session, &app.db)
            .await
            .unwrap()
            .is_none()
    );
}

/// The calls a second factor makes, which has no route of its own yet.
#[sqlx::test]
async fn completing_a_pending_login_signs_in_under_a_new_id(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let db = app.db.clone();
    let ann = user(&db, "ann@x.com").await;
    let sessions = SessionManagerLayer::new(PostgresStore::new(db.clone()));
    let router = Router::new()
        .route(
            "/begin",
            get(async move |State(db): State<PgPool>, auth: AuthSession| {
                let user = auth::find_user(&db, ann).await.unwrap().unwrap();
                auth::begin_pending(&auth.session, &user).await.unwrap();
            }),
        )
        .route(
            "/complete",
            get(async |State(db): State<PgPool>, mut auth: AuthSession| {
                let user = auth::pending_user(&auth.session, &db).await.unwrap();
                auth::complete_login(&mut auth, &user.unwrap())
                    .await
                    .unwrap();
            }),
        )
        .route(
            "/who",
            get(async |AuthUser(user): AuthUser| user.id.to_string()),
        )
        .layer(AuthManagerLayerBuilder::new(Backend { db: db.clone() }, sessions).build())
        .with_state(db.clone());
    let call = async |path: &str, cookie: &str| {
        let request = Request::get(path).header(header::COOKIE, cookie);
        let response = router.clone().oneshot(request.body(Body::empty()).unwrap());
        response.await.unwrap()
    };
    let cookie = |response: &axum::response::Response| {
        let header = response.headers()[header::SET_COOKIE].to_str().unwrap();
        header.split(';').next().unwrap().to_owned()
    };

    let pending = cookie(&call("/begin", "").await);
    assert_eq!(call("/who", &pending).await.status(), 401);

    let signed_in = cookie(&call("/complete", &pending).await);
    assert_ne!(signed_in, pending);
    assert_eq!(call("/who", &signed_in).await.status(), 200);
    assert_eq!(call("/who", &pending).await.status(), 401);
    // One session is left, with the lifetime of a sign-in.
    let lasting: (i64, bool) = sqlx::query_as(
        "SELECT count(*), bool_and(expiry_date > now() + interval '29 days')
         FROM tower_sessions.session",
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(lasting, (1, true));
}

#[sqlx::test]
async fn expired_sessions_are_purged(db: PgPool) {
    let app = TestApp::spawn(db).await;
    sqlx::query(
        "INSERT INTO tower_sessions.session (id, data, expiry_date)
         VALUES ('old', '', now() - interval '1 second'),
                ('live', '', now() + interval '1 minute')",
    )
    .execute(&app.db)
    .await
    .unwrap();

    state::purge_sessions(&app.db).await.unwrap();

    let left: Vec<String> = sqlx::query_scalar("SELECT id FROM tower_sessions.session")
        .fetch_all(&app.db)
        .await
        .unwrap();
    assert_eq!(left, ["live"]);
}

/// `create-admin email`, with `password` on a stdin that is not a terminal.
async fn create_admin(db: &PgPool, email: &str, password: &str) -> Output {
    let base = std::env::var("DATABASE_URL").unwrap();
    let (server_url, _) = base.rsplit_once('/').unwrap();
    let name = db.connect_options().get_database().unwrap().to_owned();
    let example = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../config.example.toml");
    let mut child = Command::new(env!("CARGO_BIN_EXE_music-library"))
        .args(["create-admin", email])
        .env("APP_CONFIG", example)
        .env("APP__DATABASE__URL", format!("{server_url}/{name}"))
        // The example file leaves these blank.
        .env("APP__EMAIL__PASSWORD", "x")
        .env("APP__AUTH__SECRET_KEY", "x")
        .env("APP__AUTH__GOOGLE__CLIENT_ID", "x")
        .env("APP__AUTH__GOOGLE__CLIENT_SECRET", "x")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // A refused address ends the command before it reads.
    let _ = writeln!(child.stdin.take().unwrap(), "{password}");
    child.wait_with_output().unwrap()
}

#[sqlx::test(migrations = false)]
async fn create_admin_makes_an_account_that_can_sign_in(db: PgPool) {
    let out = create_admin(&db, "Ann.Lee@x.com", PASSWORD).await;
    assert!(out.status.success(), "{out:?}");
    let output = format!("{out:?}");
    assert!(!output.contains(PASSWORD), "{output}");

    let app = TestApp::spawn(db).await;
    let admin: (String, bool, String) =
        sqlx::query_as("SELECT name, is_admin, password_hash FROM users")
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!((admin.0.as_str(), admin.1), ("Ann.Lee", true));
    assert!(admin.2.starts_with("$argon2"));
    let response = login(&app, &app.client(), "ann.lee@x.com", PASSWORD).await;
    assert_eq!(response.status(), 200);

    for (email, password, message) in [
        ("ANN.LEE@x.com", PASSWORD, "already"),
        ("bo@x.com", "ninechars", "at least 10"),
        ("not-an-address", PASSWORD, "email"),
        ("@x.com", PASSWORD, "email"),
    ] {
        let out = create_admin(&app.db, email, password).await;
        assert!(!out.status.success(), "{email}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(message), "{email}: {stderr}");
        assert!(!stderr.contains(password), "{email}: {stderr}");
    }
    let users: i64 = sqlx::query_scalar("SELECT count(*) FROM users")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(users, 1);
}
