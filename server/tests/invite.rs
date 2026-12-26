mod common;

use common::{PASSWORD, TestApp, now, totp_code};
use music_library::i18n::Locale;
use reqwest::{Client, Response};
use serde_json::{Value, json};
use sqlx::PgPool;

const NEW_PASSWORD: &str = "a different password";

async fn expect(response: Response, status: u16, code: &str) {
    assert_eq!(response.status(), status);
    assert_eq!(
        response.json::<Value>().await.unwrap(),
        json!({ "code": code })
    );
}

async fn me(app: &TestApp, client: &Client) -> u16 {
    let response = client.get(app.url("/api/me")).send().await.unwrap();
    response.status().as_u16()
}

async fn invite(app: &TestApp, client: &Client, email: &str, locale: &str) -> Response {
    let body = json!({ "email": email, "locale": locale });
    app.post(client, "/api/admin/invites", body).await
}

/// Invites `email` and returns the token from the mail.
async fn invited(app: &TestApp, admin: &Client, email: &str) -> String {
    assert_eq!(invite(app, admin, email, "en").await.status(), 204);
    app.mail().await.last().unwrap().token(app, "invite")
}

async fn accept(app: &TestApp, client: &Client, token: &str, password: &str) -> Response {
    let body = json!({ "name": "Ann", "password": password });
    app.post(client, &format!("/api/auth/invite/{token}"), body)
        .await
}

async fn ask_reset(app: &TestApp, email: &str) -> Response {
    let body = json!({ "email": email });
    app.post(&app.client(), "/api/auth/reset", body).await
}

/// Asks for a reset and returns the token from the mail.
async fn reset_token(app: &TestApp, email: &str) -> String {
    assert_eq!(ask_reset(app, email).await.status(), 200);
    app.mail().await.last().unwrap().token(app, "reset")
}

async fn reset(app: &TestApp, token: &str, password: &str) -> Response {
    let body = json!({ "password": password });
    app.post(&app.client(), &format!("/api/auth/reset/{token}"), body)
        .await
}

async fn login(app: &TestApp, client: &Client, email: &str, password: &str) -> Response {
    let body = json!({ "email": email, "password": password });
    app.post(client, "/api/auth/login", body).await
}

async fn change(app: &TestApp, client: &Client, current: &str, new: &str) -> Response {
    let body = json!({ "current_password": current, "new_password": new });
    app.post(client, "/api/me/password", body).await
}

/// How long the latest row of `table` has left, in minutes.
async fn minutes_left(db: &PgPool, table: &str) -> i64 {
    sqlx::query_scalar(&format!(
        "SELECT round(extract(epoch FROM max(expires_at) - now()) / 60)::bigint FROM {table}"
    ))
    .fetch_one(db)
    .await
    .unwrap()
}

async fn age(db: &PgPool, table: &str, minutes: i32) {
    sqlx::query(&format!(
        "UPDATE {table} SET expires_at = expires_at - $1 * interval '1 minute'"
    ))
    .bind(minutes)
    .execute(db)
    .await
    .unwrap();
}

#[sqlx::test]
async fn only_the_admin_can_invite(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let member = app.member("ann@x.com").await;
    for client in [member, app.client()] {
        let response = invite(&app, &client, "bob@x.com", "en").await;
        expect(response, 404, "not_found").await;
    }
    assert!(app.mail().await.is_empty());
}

#[sqlx::test]
async fn an_invite_is_mailed_in_the_chosen_language(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let admin = app.admin().await;
    let response = invite(&app, &admin, " bob@x.com ", "de").await;
    assert_eq!(response.status(), 204);

    let mail = app.mail().await;
    assert_eq!(mail.len(), 1);
    assert_eq!(mail[0].to, "bob@x.com");
    assert_eq!(mail[0].locale, Locale::De);
    assert_eq!(mail[0].subject, "Deine Einladung zur Musikbibliothek");
    assert!(mail[0].token(&app, "invite").len() >= 40);
}

#[sqlx::test]
async fn an_invite_is_refused_for_bad_input_or_a_registered_address(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let admin = app.admin().await;
    app.user("ann@x.com").await;

    let response = invite(&app, &admin, "Ann@X.com", "en").await;
    expect(response, 409, "already_registered").await;
    for email in [
        "",
        "bob",
        "bob@",
        "@x.com",
        "a b@x.com",
        "b@x.com\r\nBcc: c@x.com",
    ] {
        let response = invite(&app, &admin, email, "en").await;
        expect(response, 400, "invalid_email").await;
    }
    let response = invite(&app, &admin, "bob@x.com", "ja").await;
    expect(response, 400, "invalid_locale").await;
    assert!(app.mail().await.is_empty());
}

#[sqlx::test]
async fn an_invite_token_works_once(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let admin = app.admin().await;
    assert_eq!(invite(&app, &admin, "bob@x.com", "fr").await.status(), 204);
    let token = app.mail().await[0].token(&app, "invite");
    // A second invite of the same address, which the first acceptance ends too.
    let other = invited(&app, &admin, "BOB@x.com").await;

    let client = app.client();
    let response = accept(&app, &client, &token, PASSWORD).await;
    assert_eq!(response.status(), 200);
    assert_eq!(
        response.json::<Value>().await.unwrap(),
        json!({ "next": "enroll" })
    );
    // Not signed in until 2FA is set up.
    assert_eq!(me(&app, &client).await, 401);
    app.enrol(&client).await;
    assert_eq!(me(&app, &client).await, 200);

    let (name, locale, is_admin): (String, String, bool) =
        sqlx::query_as("SELECT name, locale, is_admin FROM users WHERE email = 'bob@x.com'")
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(
        (name.as_str(), locale.as_str(), is_admin),
        ("Ann", "fr", false)
    );

    for token in [token.as_str(), other.as_str(), "made-up"] {
        let response = accept(&app, &app.client(), token, PASSWORD).await;
        expect(response, 400, "invite_invalid").await;
    }
}

#[sqlx::test]
async fn an_invite_expires_after_72_hours(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let admin = app.admin().await;
    let token = invited(&app, &admin, "bob@x.com").await;
    assert_eq!(minutes_left(&app.db, "invites").await, 72 * 60);

    age(&app.db, "invites", 72 * 60).await;
    let response = accept(&app, &app.client(), &token, PASSWORD).await;
    expect(response, 400, "invite_invalid").await;
}

#[sqlx::test]
async fn a_refused_invite_acceptance_leaves_the_token_usable(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let admin = app.admin().await;
    let token = invited(&app, &admin, "bob@x.com").await;
    let client = app.client();

    let response = accept(&app, &client, &token, "123456789").await;
    expect(response, 400, "password_too_short").await;
    let body = json!({ "name": "  ", "password": PASSWORD });
    let response = app
        .post(&client, &format!("/api/auth/invite/{token}"), body)
        .await;
    expect(response, 400, "invalid_name").await;

    assert_eq!(
        accept(&app, &client, &token, "1234567890").await.status(),
        200
    );
}

#[sqlx::test]
async fn simultaneous_acceptances_make_one_account(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let admin = app.admin().await;
    let token = invited(&app, &admin, "bob@x.com").await;
    let (a, b) = (app.client(), app.client());
    let (a, b) = tokio::join!(
        accept(&app, &a, &token, PASSWORD),
        accept(&app, &b, &token, PASSWORD)
    );
    let mut statuses = [a.status().as_u16(), b.status().as_u16()];
    statuses.sort();
    assert_eq!(statuses, [200, 400]);
}

#[sqlx::test]
async fn a_reset_request_answers_the_same_for_an_unknown_address(db: PgPool) {
    let app = TestApp::spawn(db).await;
    app.user("ann@x.com").await;
    let mut answers = Vec::new();
    for email in ["nobody@x.com", "ann@x.com", "not an address", ""] {
        let response = ask_reset(&app, email).await;
        assert_eq!(response.status(), 200, "{email}");
        answers.push(response.text().await.unwrap());
    }
    answers.dedup();
    assert_eq!(answers.len(), 1);
    let mail = app.mail().await;
    assert_eq!(mail.len(), 1);
    assert_eq!(mail[0].to, "ann@x.com");
}

#[sqlx::test]
async fn the_sixth_reset_request_in_an_hour_sends_nothing(db: PgPool) {
    let app = TestApp::spawn(db).await;
    app.user("ann@x.com").await;
    app.user("bob@x.com").await;
    for email in [
        "ann@x.com",
        "Ann@x.com",
        "ANN@x.com",
        " ann@x.com",
        "ann@X.COM",
    ] {
        assert_eq!(ask_reset(&app, email).await.status(), 200);
    }
    assert_eq!(app.mail().await.len(), 5);
    assert_eq!(ask_reset(&app, "ann@x.com").await.status(), 200);
    assert_eq!(app.mail().await.len(), 5);
    // The limit is per address.
    assert_eq!(ask_reset(&app, "bob@x.com").await.status(), 200);
    assert_eq!(app.mail().await.len(), 6);
}

#[sqlx::test]
async fn a_reset_ends_older_sessions_and_keeps_2fa(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let old = app.client();
    app.user("ann@x.com").await;
    app.login(&old, "ann@x.com").await;
    let (_, codes) = app.enrol(&old).await;
    let pending = app.client();
    app.login(&pending, "ann@x.com").await;
    sqlx::query("UPDATE users SET locale = 'nl'")
        .execute(&app.db)
        .await
        .unwrap();

    let first = reset_token(&app, "ann@x.com").await;
    assert_eq!(app.mail().await[0].locale, Locale::Nl);
    let second = reset_token(&app, "ann@x.com").await;
    assert_eq!(me(&app, &old).await, 200);
    assert_eq!(reset(&app, &second, NEW_PASSWORD).await.status(), 200);

    assert_eq!(me(&app, &old).await, 401);
    let body = json!({ "code": codes[0] });
    let response = app.post(&pending, "/api/auth/totp/verify", body).await;
    expect(response, 401, "not_signed_in").await;
    // The other link of this account is dead too.
    let response = reset(&app, &first, NEW_PASSWORD).await;
    expect(response, 400, "reset_invalid").await;

    let client = app.client();
    let response = login(&app, &client, "ann@x.com", PASSWORD).await;
    expect(response, 401, "bad_credentials").await;
    let response = login(&app, &client, "ann@x.com", NEW_PASSWORD).await;
    assert_eq!(
        response.json::<Value>().await.unwrap(),
        json!({ "next": "totp" })
    );
    assert_eq!(me(&app, &client).await, 401);
}

#[sqlx::test]
async fn a_reset_token_works_once_within_30_minutes(db: PgPool) {
    let app = TestApp::spawn(db).await;
    app.user("ann@x.com").await;
    let token = reset_token(&app, "ann@x.com").await;
    assert_eq!(minutes_left(&app.db, "email_tokens").await, 30);

    let response = reset(&app, &token, "123456789").await;
    expect(response, 400, "password_too_short").await;
    let (a, b) = tokio::join!(
        reset(&app, &token, NEW_PASSWORD),
        reset(&app, &token, NEW_PASSWORD)
    );
    let mut statuses = [a.status().as_u16(), b.status().as_u16()];
    statuses.sort();
    assert_eq!(statuses, [200, 400]);

    let token = reset_token(&app, "ann@x.com").await;
    age(&app.db, "email_tokens", 30).await;
    let response = reset(&app, &token, NEW_PASSWORD).await;
    expect(response, 400, "reset_invalid").await;
}

#[sqlx::test]
async fn a_reset_gives_an_account_without_a_password_one(db: PgPool) {
    let app = TestApp::spawn(db).await;
    sqlx::query("INSERT INTO users (email, name) VALUES ('g@x.com', 'G')")
        .execute(&app.db)
        .await
        .unwrap();
    let token = reset_token(&app, "g@x.com").await;
    assert_eq!(reset(&app, &token, NEW_PASSWORD).await.status(), 200);
    let response = login(&app, &app.client(), "g@x.com", NEW_PASSWORD).await;
    assert_eq!(response.status(), 200);
}

#[sqlx::test]
async fn changing_the_password_keeps_this_session_and_ends_the_others(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let this = app.client();
    app.user("ann@x.com").await;
    app.login(&this, "ann@x.com").await;
    let (secret, _) = app.enrol(&this).await;
    let other = app.client();
    app.login(&other, "ann@x.com").await;
    let body = json!({ "code": totp_code(&secret, now() + 30) });
    let response = app.post(&other, "/api/auth/totp/verify", body).await;
    assert_eq!(response.status(), 204);
    let link = reset_token(&app, "ann@x.com").await;

    let response = change(&app, &this, "wrong password", NEW_PASSWORD).await;
    expect(response, 400, "wrong_password").await;
    let response = change(&app, &this, PASSWORD, "123456789").await;
    expect(response, 400, "password_too_short").await;
    assert_eq!(me(&app, &other).await, 200);

    let response = change(&app, &this, PASSWORD, NEW_PASSWORD).await;
    assert_eq!(response.status(), 204);
    assert_eq!(me(&app, &this).await, 200);
    assert_eq!(me(&app, &other).await, 401);
    let response = login(&app, &app.client(), "ann@x.com", NEW_PASSWORD).await;
    assert_eq!(response.status(), 200);
    let response = reset(&app, &link, PASSWORD).await;
    expect(response, 400, "reset_invalid").await;

    let response = change(&app, &app.client(), NEW_PASSWORD, PASSWORD).await;
    expect(response, 401, "not_signed_in").await;
}

#[sqlx::test]
async fn guesses_at_the_current_password_are_limited(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let client = app.member("ann@x.com").await;
    for _ in 0..10 {
        let response = change(&app, &client, "wrong password", NEW_PASSWORD).await;
        expect(response, 400, "wrong_password").await;
    }
    let response = change(&app, &client, PASSWORD, NEW_PASSWORD).await;
    expect(response, 429, "too_many_attempts").await;
}

#[sqlx::test]
async fn an_account_without_a_password_cannot_set_one_here(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let client = app.member("ann@x.com").await;
    sqlx::query("UPDATE users SET password_hash = NULL")
        .execute(&app.db)
        .await
        .unwrap();
    let response = change(&app, &client, PASSWORD, NEW_PASSWORD).await;
    expect(response, 400, "no_password").await;
}

#[sqlx::test]
async fn queued_mail_holds_no_readable_token_or_address(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let admin = app.admin().await;
    assert_eq!(invite(&app, &admin, "bob@x.com", "en").await.status(), 204);

    let payloads: Vec<String> = sqlx::query_scalar("SELECT payload::text FROM jobs")
        .fetch_all(&app.db)
        .await
        .unwrap();
    assert_eq!(payloads.len(), 1);
    for readable in ["x.com", "bob@", "://", "invite/"] {
        assert!(!payloads[0].contains(readable), "{readable} in a payload");
    }
    assert_eq!(app.mail().await.len(), 1);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM jobs")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(left, 0);
}
