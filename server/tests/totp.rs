mod common;

use common::{PASSWORD, TestApp, cli, now, totp_code};
use music_library::auth::totp::check_code;
use reqwest::{Client, Response};
use serde_json::{Value, json};
use sqlx::PgPool;

/// The secret of the RFC 6238 test vectors, and its base32 form.
const SECRET: &[u8] = b"12345678901234567890";
const BASE32: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";

#[test]
fn a_code_is_good_for_one_step_either_side() {
    const T: u64 = 1_111_111_111;
    let code_at = |time| totp_code(BASE32, time);
    // RFC 6238, appendix B, cut to six digits.
    assert_eq!(check_code(SECRET, "287082", 59, None), Some(1));

    for time in [T - 30, T, T + 30] {
        assert!(check_code(SECRET, &code_at(time), T, None).is_some());
    }
    for time in [T - 90, T + 90] {
        assert!(check_code(SECRET, &code_at(time), T, None).is_none());
    }
    for code in ["", "000000", "abcdef", "12345"] {
        assert!(check_code(SECRET, code, T, None).is_none(), "{code}");
    }
}

#[test]
fn an_accepted_step_and_those_before_it_are_spent() {
    const T: u64 = 1_111_111_111;
    let code_at = |time| totp_code(BASE32, time);
    let step = check_code(SECRET, &code_at(T), T, None).unwrap();

    assert!(check_code(SECRET, &code_at(T), T, Some(step)).is_none());
    assert!(check_code(SECRET, &code_at(T - 30), T, Some(step)).is_none());
    assert_eq!(
        check_code(SECRET, &code_at(T + 30), T, Some(step)),
        Some(step + 1)
    );
}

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

async fn verify(app: &TestApp, client: &Client, code: &str) -> Response {
    app.post(client, "/api/auth/totp/verify", json!({ "code": code }))
        .await
}

async fn confirm(app: &TestApp, client: &Client, code: &str) -> Response {
    app.post(client, "/api/auth/totp/confirm", json!({ "code": code }))
        .await
}

async fn enroll(app: &TestApp, client: &Client) -> Response {
    app.post(client, "/api/auth/totp/enroll", json!({})).await
}

/// A client that has given the password and owes a code.
async fn pending(app: &TestApp, email: &str) -> Client {
    let client = app.client();
    assert_eq!(app.login(&client, email).await, "totp");
    client
}

/// An enrolled account: its secret and recovery codes.
async fn enrolled(app: &TestApp, email: &str) -> (String, Vec<String>) {
    app.user(email).await;
    let client = app.client();
    assert_eq!(app.login(&client, email).await, "enroll");
    app.enrol(&client).await
}

/// A code that is good now and was not spent by enrolling.
fn fresh(secret: &str) -> String {
    totp_code(secret, now() + 30)
}

/// Six digits that are no code of `secret` around now.
fn wrong(secret: &str) -> String {
    let near: Vec<String> = (0..5)
        .map(|step| totp_code(secret, now() + step * 30 - 60))
        .collect();
    (0..)
        .map(|n| format!("{n:06}"))
        .find(|code| !near.contains(code))
        .unwrap()
}

#[sqlx::test]
async fn enrolling_signs_in_and_later_sign_ins_ask_for_a_code(db: PgPool) {
    let app = TestApp::spawn(db).await;
    app.user("ann@x.com").await;
    let client = app.client();
    assert_eq!(app.login(&client, "ann@x.com").await, "enroll");

    let response = enroll(&app, &client).await;
    assert_eq!(response.status(), 200);
    let body: Value = response.json().await.unwrap();
    let secret = body["secret"].as_str().unwrap();
    assert_eq!(secret.len(), 32, "160 bits");
    let url = body["otpauth_url"].as_str().unwrap();
    assert!(url.starts_with("otpauth://totp/"), "{url}");
    for part in ["ann%40x.com", "issuer=Music%20Library", secret] {
        assert!(url.contains(part), "{part} missing: {url}");
    }
    // Nothing is enrolled, or signed in, until a code is given.
    assert_eq!(me(&app, &client).await, 401);
    expect(
        verify(&app, &client, &totp_code(secret, now())).await,
        400,
        "totp_not_enrolled",
    )
    .await;
    expect(
        confirm(&app, &client, &wrong(secret)).await,
        401,
        "bad_code",
    )
    .await;
    assert_eq!(me(&app, &client).await, 401);

    let response = confirm(&app, &client, &totp_code(secret, now())).await;
    assert_eq!(response.status(), 200);
    let body: Value = response.json().await.unwrap();
    let mut codes: Vec<String> = serde_json::from_value(body["recovery_codes"].clone()).unwrap();
    codes.sort();
    codes.dedup();
    assert_eq!(codes.len(), 10);
    assert_eq!(me(&app, &client).await, 200);

    // Neither the secret nor a recovery code is stored as it is.
    let sealed: Vec<u8> = sqlx::query_scalar("SELECT secret_enc FROM totp")
        .fetch_one(&app.db)
        .await
        .unwrap();
    let raw = data_encoding::BASE32_NOPAD
        .decode(secret.as_bytes())
        .unwrap();
    assert!(!sealed.windows(raw.len()).any(|window| window == raw));
    let hashes: Vec<Vec<u8>> = sqlx::query_scalar("SELECT hash FROM recovery_codes")
        .fetch_all(&app.db)
        .await
        .unwrap();
    assert_eq!(hashes.len(), 10);
    for code in &codes {
        let plain = code.replace('-', "");
        assert!(!hashes.iter().any(|hash| hash.starts_with(plain.as_bytes())));
    }

    let client = pending(&app, "ann@x.com").await;
    assert_eq!(me(&app, &client).await, 401);
    let response = verify(&app, &client, &fresh(secret)).await;
    assert_eq!(response.status(), 204);
    assert_eq!(me(&app, &client).await, 200);
    // The pending login is used up.
    expect(verify(&app, &client, &codes[0]).await, 401, "not_signed_in").await;
}

#[sqlx::test]
async fn a_second_factor_needs_a_password_first(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let client = app.client();

    expect(enroll(&app, &client).await, 401, "not_signed_in").await;
    expect(confirm(&app, &client, "123456").await, 401, "not_signed_in").await;
    expect(verify(&app, &client, "123456").await, 401, "not_signed_in").await;
}

#[sqlx::test]
async fn a_password_alone_cannot_replace_an_authenticator(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let (secret, _) = enrolled(&app, "ann@x.com").await;
    let stored = "SELECT secret_enc FROM totp";
    let before: Vec<u8> = sqlx::query_scalar(stored).fetch_one(&app.db).await.unwrap();
    let client = pending(&app, "ann@x.com").await;

    expect(enroll(&app, &client).await, 409, "totp_already_enrolled").await;
    expect(
        confirm(&app, &client, &fresh(&secret)).await,
        409,
        "totp_already_enrolled",
    )
    .await;

    let after: Vec<u8> = sqlx::query_scalar(stored).fetch_one(&app.db).await.unwrap();
    assert_eq!(before, after);
    assert_eq!(me(&app, &client).await, 401);
}

#[sqlx::test]
async fn a_code_works_once_even_across_sign_ins(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let (secret, _) = enrolled(&app, "ann@x.com").await;
    let code = fresh(&secret);

    let first = pending(&app, "ann@x.com").await;
    assert_eq!(verify(&app, &first, &code).await.status(), 204);

    let second = pending(&app, "ann@x.com").await;
    expect(verify(&app, &second, &code).await, 401, "bad_code").await;
}

#[sqlx::test]
async fn the_code_that_confirmed_an_enrolment_is_spent(db: PgPool) {
    let app = TestApp::spawn(db).await;
    app.user("ann@x.com").await;
    let client = app.client();
    app.login(&client, "ann@x.com").await;
    let body: Value = enroll(&app, &client).await.json().await.unwrap();
    let code = totp_code(body["secret"].as_str().unwrap(), now());
    assert_eq!(confirm(&app, &client, &code).await.status(), 200);

    let later = pending(&app, "ann@x.com").await;
    expect(verify(&app, &later, &code).await, 401, "bad_code").await;
}

#[sqlx::test]
async fn a_recovery_code_works_once(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let (_, codes) = enrolled(&app, "ann@x.com").await;

    let client = pending(&app, "ann@x.com").await;
    assert_eq!(verify(&app, &client, &codes[0]).await.status(), 204);
    assert_eq!(me(&app, &client).await, 200);

    let client = pending(&app, "ann@x.com").await;
    expect(verify(&app, &client, &codes[0]).await, 401, "bad_code").await;
    // However it is typed.
    let typed = format!(" {} ", codes[1].to_uppercase().replace('-', " "));
    assert_eq!(verify(&app, &client, &typed).await.status(), 204);

    // Another account's code is no use.
    enrolled(&app, "bo@x.com").await;
    let client = pending(&app, "bo@x.com").await;
    expect(verify(&app, &client, &codes[2]).await, 401, "bad_code").await;
}

#[sqlx::test]
async fn simultaneous_requests_cannot_both_use_a_code(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let (secret, codes) = enrolled(&app, "ann@x.com").await;

    for code in [codes[0].clone(), fresh(&secret)] {
        let mut clients = Vec::new();
        for _ in 0..4 {
            clients.push(pending(&app, "ann@x.com").await);
        }
        let responses = tokio::join!(
            verify(&app, &clients[0], &code),
            verify(&app, &clients[1], &code),
            verify(&app, &clients[2], &code),
            verify(&app, &clients[3], &code),
        );
        let mut statuses = [responses.0, responses.1, responses.2, responses.3]
            .map(|response| response.status().as_u16());
        statuses.sort();
        assert_eq!(statuses, [204, 401, 401, 401]);
    }
}

#[sqlx::test]
async fn five_wrong_codes_discard_the_pending_login(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let (secret, _) = enrolled(&app, "ann@x.com").await;
    let client = pending(&app, "ann@x.com").await;
    // The stored pending login, as a request running alongside would hold it.
    let saved: (String, Vec<u8>) = sqlx::query_as(
        "SELECT id, data FROM tower_sessions.session
         WHERE expiry_date < now() + interval '1 hour'",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();

    for _ in 0..5 {
        expect(
            verify(&app, &client, &wrong(&secret)).await,
            401,
            "bad_code",
        )
        .await;
    }
    expect(
        verify(&app, &client, &fresh(&secret)).await,
        401,
        "not_signed_in",
    )
    .await;

    // Saving it again does not bring it back.
    sqlx::query(
        "INSERT INTO tower_sessions.session (id, data, expiry_date)
         VALUES ($1, $2, now() + interval '5 minutes')
         ON CONFLICT (id) DO UPDATE SET data = $2, expiry_date = now() + interval '5 minutes'",
    )
    .bind(&saved.0)
    .bind(&saved.1)
    .execute(&app.db)
    .await
    .unwrap();
    let response = app
        .client()
        .post(app.url("/api/auth/totp/verify"))
        .header("cookie", format!("id={}", saved.0))
        .json(&json!({ "code": fresh(&secret) }))
        .send()
        .await
        .unwrap();
    expect(response, 401, "not_signed_in").await;
}

#[sqlx::test]
async fn signing_in_again_does_not_reset_the_accounts_limit(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let (secret, codes) = enrolled(&app, "ann@x.com").await;
    let (other, _) = enrolled(&app, "bo@x.com").await;

    // A success along the way does not count, and does not wipe the count.
    for round in 0..2 {
        let client = pending(&app, "ann@x.com").await;
        for _ in 0..5 {
            expect(
                verify(&app, &client, &wrong(&secret)).await,
                401,
                "bad_code",
            )
            .await;
        }
        let client = pending(&app, "ann@x.com").await;
        if round == 0 {
            assert_eq!(verify(&app, &client, &codes[0]).await.status(), 204);
        }
    }
    let client = pending(&app, "ann@x.com").await;
    for code in [wrong(&secret), fresh(&secret), codes[1].clone()] {
        expect(verify(&app, &client, &code).await, 429, "too_many_attempts").await;
    }

    let client = pending(&app, "bo@x.com").await;
    assert_eq!(verify(&app, &client, &fresh(&other)).await.status(), 204);
}

#[sqlx::test]
async fn wrong_codes_while_enrolling_are_limited_too(db: PgPool) {
    let app = TestApp::spawn(db).await;
    app.user("ann@x.com").await;
    let mut secret = String::new();

    for _ in 0..2 {
        let client = app.client();
        app.login(&client, "ann@x.com").await;
        let body: Value = enroll(&app, &client).await.json().await.unwrap();
        secret = body["secret"].as_str().unwrap().to_owned();
        for _ in 0..5 {
            expect(
                confirm(&app, &client, &wrong(&secret)).await,
                401,
                "bad_code",
            )
            .await;
        }
        expect(enroll(&app, &client).await, 401, "not_signed_in").await;
    }
    let client = app.client();
    app.login(&client, "ann@x.com").await;
    expect(
        confirm(&app, &client, &totp_code(&secret, now())).await,
        429,
        "too_many_attempts",
    )
    .await;
}

#[sqlx::test]
async fn admin_and_member_are_signed_in_with_two_factors(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let admin = app.admin().await;
    let member = app.member("bo@x.com").await;

    assert_eq!(me(&app, &admin).await, 200);
    assert_eq!(me(&app, &member).await, 200);
    let accounts: Vec<(String, bool, bool)> = sqlx::query_as(
        "SELECT email::text, is_admin, confirmed_at IS NOT NULL
         FROM users JOIN totp ON user_id = id ORDER BY email",
    )
    .fetch_all(&app.db)
    .await
    .unwrap();
    assert_eq!(
        accounts,
        [
            ("admin@x.com".to_owned(), true, true),
            ("bo@x.com".to_owned(), false, true)
        ]
    );
}

#[sqlx::test(migrations = false)]
async fn reset_2fa_removes_the_authenticator_and_ends_sessions(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let ann = app.member("ann@x.com").await;
    let bo = app.member("bo@x.com").await;
    let waiting = pending(&app, "ann@x.com").await;
    sqlx::query("UPDATE users SET totp_on_google = true")
        .execute(&app.db)
        .await
        .unwrap();

    let out = cli(&app.db, &["reset-2fa", "nobody@x.com"], "");
    assert!(!out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("no user"));

    let out = cli(&app.db, &["reset-2fa", " Ann@X.com"], "");
    assert!(out.status.success(), "{out:?}");

    assert_eq!(me(&app, &ann).await, 401);
    assert_eq!(me(&app, &bo).await, 200);
    expect(verify(&app, &waiting, "123456").await, 401, "not_signed_in").await;
    // Only Ann lost the authenticator, the codes and the Google switch, which
    // cannot stay on without one.
    let left: Vec<(String, bool, bool, i64)> = sqlx::query_as(
        "SELECT email::text, totp_on_google,
                EXISTS (SELECT 1 FROM totp WHERE user_id = id),
                (SELECT count(*) FROM recovery_codes WHERE user_id = id)
         FROM users ORDER BY email",
    )
    .fetch_all(&app.db)
    .await
    .unwrap();
    assert_eq!(
        left,
        [
            ("ann@x.com".to_owned(), false, false, 0),
            ("bo@x.com".to_owned(), true, true, 10)
        ]
    );

    // The password still works, and a new authenticator is enrolled.
    let body = json!({ "email": "ann@x.com", "password": PASSWORD });
    let response = app.post(&app.client(), "/api/auth/login", body).await;
    let next: Value = response.json().await.unwrap();
    assert_eq!(next, json!({ "next": "enroll" }));
}
