//! Google sign-in against a stand-in for Google on a loopback port.

mod common;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use axum::{
    Form, Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    routing::{get, post},
};
use common::{PASSWORD, TestApp, now, totp_code};
use data_encoding::{BASE64, BASE64URL_NOPAD};
use music_library::{
    auth::google::{Endpoints, Google},
    config,
};
use reqwest::{Client, Response, Url};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::net::TcpListener;

const CLIENT_ID: &str = "test-client-id";
const CLIENT_SECRET: &str = "test-client-secret";

/// What the stand-in expects for one code, and what it says about the person.
struct Grant {
    challenge: String,
    redirect_uri: String,
    profile: Value,
}

#[derive(Default)]
struct Grants {
    codes: HashMap<String, Grant>,
    tokens: HashMap<String, Value>,
    issued: u32,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Grants>>);

impl Fake {
    /// The person behind `profile` consents at `url`, the address the app sent
    /// them to. Returns the code the provider would redirect back with.
    fn consent(&self, url: &Url, profile: Value) -> String {
        let query: HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(query["response_type"], "code");
        assert_eq!(query["client_id"], CLIENT_ID);
        assert_eq!(query["code_challenge_method"], "S256");
        let scopes: Vec<&str> = query["scope"].split(' ').collect();
        assert_eq!(scopes, ["openid", "email", "profile"]);
        assert!(!url.as_str().contains(CLIENT_SECRET));
        let mut grants = self.0.lock().unwrap();
        grants.issued += 1;
        let code = format!("code-{}", grants.issued);
        let grant = Grant {
            challenge: query["code_challenge"].clone(),
            redirect_uri: query["redirect_uri"].clone(),
            profile,
        };
        grants.codes.insert(code.clone(), grant);
        code
    }

    async fn serve(&self) -> Endpoints {
        let router = Router::new()
            .route("/token", post(token))
            .route("/userinfo", get(userinfo))
            .with_state(self.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Endpoints {
            auth_url: format!("{base}/auth"),
            token_url: format!("{base}/token"),
            userinfo_url: format!("{base}/userinfo"),
        }
    }
}

async fn token(
    State(fake): State<Fake>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Result<Json<Value>, StatusCode> {
    let basic = BASE64.encode(format!("{CLIENT_ID}:{CLIENT_SECRET}").as_bytes());
    if headers[AUTHORIZATION] != format!("Basic {basic}") {
        return Err(StatusCode::UNAUTHORIZED);
    }
    assert_eq!(form["grant_type"], "authorization_code");
    let mut grants = fake.0.lock().unwrap();
    let grant = grants
        .codes
        .remove(&form["code"])
        .ok_or(StatusCode::BAD_REQUEST)?;
    let challenge = BASE64URL_NOPAD.encode(&Sha256::digest(&form["code_verifier"]));
    if challenge != grant.challenge || form["redirect_uri"] != grant.redirect_uri {
        return Err(StatusCode::BAD_REQUEST);
    }
    let token = format!("token-for-{}", form["code"]);
    grants.tokens.insert(token.clone(), grant.profile);
    Ok(Json(
        json!({ "access_token": token, "token_type": "Bearer" }),
    ))
}

async fn userinfo(State(fake): State<Fake>, headers: HeaderMap) -> Result<Json<Value>, StatusCode> {
    let token = headers[AUTHORIZATION].to_str().unwrap();
    let token = token.strip_prefix("Bearer ").unwrap();
    let profile = fake.0.lock().unwrap().tokens.get(token).cloned();
    profile.map(Json).ok_or(StatusCode::UNAUTHORIZED)
}

fn profile(sub: &str, email: &str) -> Value {
    json!({ "sub": sub, "email": email, "email_verified": true, "name": "Ann Example" })
}

async fn spawn(db: PgPool) -> (TestApp, Fake) {
    let fake = Fake::default();
    let endpoints = fake.serve().await;
    let app = TestApp::spawn_with(db, |state| {
        let client = config::Google {
            client_id: CLIENT_ID.to_owned(),
            client_secret: CLIENT_SECRET.to_owned(),
        };
        let google = Google::new(&client, &state.public_url, endpoints);
        state.google = Some(Arc::new(google));
    })
    .await;
    (app, fake)
}

async fn invite(app: &TestApp, email: &str, token: &str) {
    sqlx::query(
        "INSERT INTO invites (email, hash, locale, expires_at)
         VALUES ($1::citext, $2, 'de', now() + interval '1 hour')",
    )
    .bind(email)
    .bind(Sha256::digest(token).to_vec())
    .execute(&app.db)
    .await
    .unwrap();
}

fn location(response: &Response) -> String {
    assert_eq!(response.status(), 303);
    response.headers()["location"].to_str().unwrap().to_owned()
}

async fn get_path(app: &TestApp, client: &Client, path: &str) -> Response {
    client.get(app.url(path)).send().await.unwrap()
}

/// Where the app sends a browser that starts signing in.
async fn start(app: &TestApp, client: &Client, invite: Option<&str>) -> Url {
    let query = invite.map_or(String::new(), |token| format!("?invite={token}"));
    let path = format!("/api/auth/google/start{query}");
    let response = get_path(app, client, &path).await;
    Url::parse(&location(&response)).unwrap()
}

fn state_of(url: &Url) -> String {
    let state = url.query_pairs().find(|(key, _)| key == "state");
    state.unwrap().1.into_owned()
}

/// Comes back from the provider, and returns where the app leads.
async fn callback(app: &TestApp, client: &Client, code: &str, state: &str) -> String {
    let path = format!("/api/auth/google/callback?code={code}&state={state}");
    location(&get_path(app, client, &path).await)
}

/// The whole way there and back.
async fn sign_in(
    app: &TestApp,
    fake: &Fake,
    client: &Client,
    invite: Option<&str>,
    profile: Value,
) -> String {
    let url = start(app, client, invite).await;
    let code = fake.consent(&url, profile);
    callback(app, client, &code, &state_of(&url)).await
}

/// A browser signed in to a new account that only Google can sign in to.
async fn google_user(app: &TestApp, fake: &Fake, email: &str, sub: &str) -> Client {
    let token = format!("invite-{sub}");
    invite(app, email, &token).await;
    let client = app.client();
    let to = sign_in(app, fake, &client, Some(&token), profile(sub, email)).await;
    assert_eq!(to, "/");
    client
}

/// A password account with an authenticator, signed in, and its secret and
/// recovery codes.
async fn enrolled_member(app: &TestApp, email: &str) -> (Client, String, Vec<String>) {
    app.user(email).await;
    let client = app.client();
    app.login(&client, email).await;
    let (secret, recovery) = app.enrol(&client).await;
    (client, secret, recovery)
}

async fn start_link(app: &TestApp, client: &Client, code: &str) -> Response {
    app.post(client, "/api/me/google/link", json!({ "code": code }))
        .await
}

async fn link_url(app: &TestApp, client: &Client, second_factor: &str) -> Url {
    let response = start_link(app, client, second_factor).await;
    assert_eq!(response.status(), 200);
    let body: Value = response.json().await.unwrap();
    Url::parse(body["url"].as_str().unwrap()).unwrap()
}

async fn link(
    app: &TestApp,
    fake: &Fake,
    client: &Client,
    second_factor: &str,
    profile: Value,
) -> String {
    let url = link_url(app, client, second_factor).await;
    let code = fake.consent(&url, profile);
    callback(app, client, &code, &state_of(&url)).await
}

async fn unlink(app: &TestApp, client: &Client, code: &str) -> Response {
    let url = app.url("/api/me/google");
    let body = json!({ "code": code });
    client.delete(url).json(&body).send().await.unwrap()
}

async fn patch_me(app: &TestApp, client: &Client, body: Value) -> Response {
    client
        .patch(app.url("/api/me"))
        .json(&body)
        .send()
        .await
        .unwrap()
}

async fn turn_off(app: &TestApp, client: &Client, code: &str) -> Response {
    let body = json!({ "totp_on_google": false, "code": code });
    patch_me(app, client, body).await
}

async fn turn_on(app: &TestApp, client: &Client) -> Response {
    patch_me(app, client, json!({ "totp_on_google": true })).await
}

async fn me(app: &TestApp, client: &Client) -> Value {
    let response = get_path(app, client, "/api/me").await;
    assert_eq!(response.status(), 200);
    response.json().await.unwrap()
}

/// Where the app sends a signed-in browser that signs in with Google again.
async fn start_reauth(app: &TestApp, client: &Client) -> Url {
    let response = get_path(app, client, "/api/auth/google/start?reauth=1").await;
    let url = Url::parse(&location(&response)).unwrap();
    let prompt = url.query_pairs().find(|(key, _)| key == "prompt");
    assert_eq!(prompt.unwrap().1, "select_account");
    url
}

async fn reauth(app: &TestApp, fake: &Fake, client: &Client, profile: Value) -> String {
    let url = start_reauth(app, client).await;
    let code = fake.consent(&url, profile);
    callback(app, client, &code, &state_of(&url)).await
}

async fn enroll(app: &TestApp, client: &Client) -> Response {
    app.post(client, "/api/auth/totp/enroll", json!({})).await
}

async fn confirm(app: &TestApp, client: &Client, code: &str) -> Response {
    app.post(client, "/api/auth/totp/confirm", json!({ "code": code }))
        .await
}

async fn signed_in(app: &TestApp, client: &Client) -> bool {
    get_path(app, client, "/api/me").await.status() == 200
}

async fn expect(response: Response, status: u16, code: &str) {
    assert_eq!(response.status(), status);
    assert_eq!(
        response.json::<Value>().await.unwrap(),
        json!({ "code": code })
    );
}

async fn count(app: &TestApp, table: &str) -> i64 {
    sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
        .fetch_one(&app.db)
        .await
        .unwrap()
}

#[sqlx::test]
async fn an_uninvited_google_user_is_refused(db: PgPool) {
    let (app, fake) = spawn(db).await;
    let client = app.client();
    let to = sign_in(&app, &fake, &client, None, profile("1", "ann@x.com")).await;
    assert_eq!(to, "/login?error=invite_required");
    let to = sign_in(
        &app,
        &fake,
        &client,
        Some("made-up"),
        profile("1", "a@x.com"),
    )
    .await;
    assert_eq!(to, "/login?error=invite_invalid");
    assert!(!signed_in(&app, &client).await);
    assert_eq!(count(&app, "users").await, 0);
}

#[sqlx::test]
async fn sign_up_needs_a_verified_address_that_matches_the_invite(db: PgPool) {
    let (app, fake) = spawn(db).await;
    invite(&app, "Ann@x.com", "tok").await;
    let client = app.client();
    let mut unsaid = profile("1", "ann@x.com");
    unsaid.as_object_mut().unwrap().remove("email_verified");
    let mut unverified = profile("1", "ann@x.com");
    unverified["email_verified"] = json!(false);
    for person in [unsaid, unverified] {
        let to = sign_in(&app, &fake, &client, Some("tok"), person).await;
        assert_eq!(to, "/login?error=email_not_verified");
    }
    let other = profile("1", "eve@x.com");
    let to = sign_in(&app, &fake, &client, Some("tok"), other).await;
    assert_eq!(to, "/login?error=email_mismatch");
    assert_eq!(count(&app, "users").await, 0);

    // None of that used the invitation up.
    let ann = profile("1", "ann@x.com");
    let to = sign_in(&app, &fake, &client, Some("tok"), ann).await;
    assert_eq!(to, "/");
    let id: sqlx::types::Uuid = sqlx::query_scalar("SELECT id FROM users")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(
        me(&app, &client).await,
        json!({
            "id": id, "name": "Ann Example", "locale": "de", "stream_format": "mp3",
            "totp_on_google": false, "google_linked": true,
            "has_password": false, "is_admin": false,
        })
    );
    let email: String = sqlx::query_scalar("SELECT email::text FROM users")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(email, "Ann@x.com", "the invitation's spelling");

    // It works once.
    let second = app.client();
    let to = sign_in(&app, &fake, &second, Some("tok"), profile("2", "ann@x.com")).await;
    assert_eq!(to, "/login?error=invite_invalid");
    assert_eq!(count(&app, "users").await, 1);
}

#[sqlx::test]
async fn the_session_does_not_hold_the_invitation_token(db: PgPool) {
    let (app, _) = spawn(db).await;
    let token = "an-invitation-token";
    start(&app, &app.client(), Some(token)).await;
    let stored: Vec<u8> = sqlx::query_scalar("SELECT data FROM tower_sessions.session")
        .fetch_one(&app.db)
        .await
        .unwrap();
    let readable = |text: &str| stored.windows(text.len()).any(|w| w == text.as_bytes());
    assert!(readable("google_flow"));
    assert!(!readable(token));
}

#[sqlx::test]
async fn an_unusable_google_name_gives_way_to_the_address(db: PgPool) {
    let (app, fake) = spawn(db).await;
    invite(&app, "bo@x.com", "tok").await;
    let client = app.client();
    let nameless = json!({ "sub": "1", "email": "bo@x.com", "email_verified": true });
    let to = sign_in(&app, &fake, &client, Some("tok"), nameless).await;
    assert_eq!(to, "/");
    assert_eq!(me(&app, &client).await["name"], "bo");
}

#[sqlx::test]
async fn an_account_with_the_same_address_is_not_linked_by_itself(db: PgPool) {
    let (app, fake) = spawn(db).await;
    app.user("ann@x.com").await;
    let client = app.client();
    let to = sign_in(&app, &fake, &client, None, profile("1", "ann@x.com")).await;
    assert_eq!(to, "/login?error=invite_required");

    // Nor through an invitation that outlived the registration.
    invite(&app, "ann@x.com", "tok").await;
    let ann = profile("1", "ann@x.com");
    let to = sign_in(&app, &fake, &client, Some("tok"), ann).await;
    assert_eq!(to, "/login?error=already_registered");
    assert!(!signed_in(&app, &client).await);
    assert_eq!(count(&app, "oauth_identities").await, 0);
}

#[sqlx::test]
async fn state_is_checked_and_good_once(db: PgPool) {
    let (app, fake) = spawn(db).await;
    google_user(&app, &fake, "ann@x.com", "1").await;
    let ann = || profile("1", "ann@x.com");
    let refused = "/login?error=oauth_state";
    let client = app.client();

    // Without having started.
    assert_eq!(callback(&app, &client, "code", "state").await, refused);

    let url = start(&app, &client, None).await;
    let code = fake.consent(&url, ann());
    assert_eq!(callback(&app, &client, &code, "wrong").await, refused);
    assert!(!signed_in(&app, &client).await);
    // The attempt used the state up.
    let state = state_of(&url);
    assert_eq!(callback(&app, &client, &code, &state).await, refused);

    // Another browser's state is no good here.
    let url = start(&app, &app.client(), None).await;
    let code = fake.consent(&url, ann());
    start(&app, &client, None).await;
    let state = state_of(&url);
    assert_eq!(callback(&app, &client, &code, &state).await, refused);

    let url = start(&app, &client, None).await;
    let code = fake.consent(&url, ann());
    let state = state_of(&url);
    assert_eq!(callback(&app, &client, &code, &state).await, "/");
    let code = fake.consent(&url, ann());
    assert_eq!(callback(&app, &client, &code, &state).await, refused);
}

#[sqlx::test]
async fn a_refusal_or_failure_at_the_provider_signs_nobody_in(db: PgPool) {
    let (app, fake) = spawn(db).await;
    google_user(&app, &fake, "ann@x.com", "1").await;
    let client = app.client();

    let state = state_of(&start(&app, &client, None).await);
    let path = format!("/api/auth/google/callback?error=access_denied&state={state}");
    let response = get_path(&app, &client, &path).await;
    assert_eq!(location(&response), "/login?error=google_denied");

    let state = state_of(&start(&app, &client, None).await);
    let to = callback(&app, &client, "no-such-code", &state).await;
    assert_eq!(to, "/login?error=google_failed");
    assert!(!signed_in(&app, &client).await);
}

#[sqlx::test]
async fn a_google_user_is_asked_for_a_code_only_after_turning_it_on(db: PgPool) {
    let (app, fake) = spawn(db).await;
    let client = google_user(&app, &fake, "ann@x.com", "1").await;
    let again = app.client();
    let to = sign_in(&app, &fake, &again, None, profile("1", "ann@x.com")).await;
    assert_eq!(to, "/");
    assert!(signed_in(&app, &again).await);

    // Not without an authenticator.
    let response = turn_on(&app, &client).await;
    expect(response, 400, "totp_not_enrolled").await;
    assert_eq!(me(&app, &client).await["totp_on_google"], false);

    // A signed-in user enrols one, after signing in with Google again.
    let to = reauth(&app, &fake, &client, profile("1", "ann@x.com")).await;
    assert_eq!(to, "/settings");
    let (secret, recovery) = app.enrol(&client).await;
    assert_eq!(recovery.len(), 10);
    assert!(signed_in(&app, &client).await);
    // That used the permission up.
    expect(enroll(&app, &client).await, 403, "reauth_required").await;
    reauth(&app, &fake, &client, profile("1", "ann@x.com")).await;
    let response = app.post(&client, "/api/auth/totp/enroll", json!({})).await;
    expect(response, 409, "totp_already_enrolled").await;
    // Having one changes nothing until it is turned on.
    let to = sign_in(&app, &fake, &again, None, profile("1", "ann@x.com")).await;
    assert_eq!(to, "/");

    let response = turn_on(&app, &client).await;
    assert_eq!(response.status(), 200);
    assert_eq!(me(&app, &client).await["totp_on_google"], true);

    let asked = app.client();
    let to = sign_in(&app, &fake, &asked, None, profile("1", "ann@x.com")).await;
    assert_eq!(to, "/totp");
    assert!(!signed_in(&app, &asked).await);
    // The pending login cannot replace the authenticator.
    let response = app.post(&asked, "/api/auth/totp/enroll", json!({})).await;
    expect(response, 409, "totp_already_enrolled").await;
    let body = json!({ "code": totp_code(&secret, now() + 30) });
    let response = app.post(&asked, "/api/auth/totp/verify", body).await;
    assert_eq!(response.status(), 204);
    assert!(signed_in(&app, &asked).await);

    let response = turn_off(&app, &client, &recovery[0]).await;
    assert_eq!(response.status(), 200);
    let to = sign_in(&app, &fake, &again, None, profile("1", "ann@x.com")).await;
    assert_eq!(to, "/");
}

#[sqlx::test]
async fn enrolment_needs_someone(db: PgPool) {
    let (app, _) = spawn(db).await;
    let client = app.client();
    start(&app, &client, None).await;
    let response = app.post(&client, "/api/auth/totp/enroll", json!({})).await;
    expect(response, 401, "not_signed_in").await;
    let body = json!({ "code": "000000" });
    let response = app.post(&client, "/api/auth/totp/confirm", body).await;
    expect(response, 401, "not_signed_in").await;
}

#[sqlx::test]
async fn an_account_links_google_from_its_settings(db: PgPool) {
    let (app, fake) = spawn(db).await;
    let (client, _, codes) = enrolled_member(&app, "ann@x.com").await;
    let body = me(&app, &client).await;
    assert_eq!(body["google_linked"], false);
    assert_eq!(body["has_password"], true);

    // The address need not be the account's.
    let other = profile("7", "ann@gmail.example");
    let to = link(&app, &fake, &client, &codes[0], other.clone()).await;
    assert_eq!(to, "/settings");
    assert_eq!(me(&app, &client).await["google_linked"], true);
    // Again is no error.
    let to = link(&app, &fake, &client, &codes[1], other.clone()).await;
    assert_eq!(to, "/settings");
    // One Google account at a time.
    let to = link(&app, &fake, &client, &codes[2], profile("8", "a@x.com")).await;
    assert_eq!(to, "/settings?error=google_already_linked");
    assert_eq!(count(&app, "oauth_identities").await, 1);

    let google = app.client();
    let to = sign_in(&app, &fake, &google, None, other.clone()).await;
    assert_eq!(to, "/");
    assert_eq!(me(&app, &google).await["name"], "ann");

    assert_eq!(unlink(&app, &client, &codes[3]).await.status(), 204);
    assert_eq!(me(&app, &client).await["google_linked"], false);
    let to = sign_in(&app, &fake, &app.client(), None, other).await;
    assert_eq!(to, "/login?error=invite_required");
}

#[sqlx::test]
async fn a_google_account_belongs_to_one_user(db: PgPool) {
    let (app, fake) = spawn(db).await;
    google_user(&app, &fake, "ann@x.com", "1").await;
    let (bob, _, codes) = enrolled_member(&app, "bob@x.com").await;
    let to = link(&app, &fake, &bob, &codes[0], profile("1", "ann@x.com")).await;
    assert_eq!(to, "/settings?error=google_in_use");
    assert_eq!(me(&app, &bob).await["google_linked"], false);

    // Nor can it sign up a second account: the invitation is not used.
    invite(&app, "cat@x.com", "tok").await;
    let client = app.client();
    let taken = profile("1", "cat@x.com");
    let to = sign_in(&app, &fake, &client, Some("tok"), taken).await;
    // It signs in the account it already has.
    assert_eq!(to, "/");
    assert_eq!(me(&app, &client).await["name"], "Ann Example");
    assert_eq!(count(&app, "users").await, 2);
    let unused: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM invites WHERE email = 'cat@x.com' AND used_at IS NULL",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(unused, 1);
}

#[sqlx::test]
async fn linking_is_bound_to_the_session_that_started_it(db: PgPool) {
    let (app, fake) = spawn(db).await;
    let (client, _, codes) = enrolled_member(&app, "ann@x.com").await;

    // Signed out in between.
    let url = link_url(&app, &client, &codes[0]).await;
    let code = fake.consent(&url, profile("7", "a@x.com"));
    app.post(&client, "/api/auth/logout", json!({})).await;
    let to = callback(&app, &client, &code, &state_of(&url)).await;
    assert_eq!(to, "/login?error=oauth_state");

    // The account's sessions were ended in between.
    let (client, _, codes) = enrolled_member(&app, "bob@x.com").await;
    let url = link_url(&app, &client, &codes[0]).await;
    let code = fake.consent(&url, profile("8", "b@x.com"));
    sqlx::query("UPDATE users SET session_key = uuid_send(gen_random_uuid())")
        .execute(&app.db)
        .await
        .unwrap();
    let to = callback(&app, &client, &code, &state_of(&url)).await;
    assert!(to.ends_with("?error=oauth_state"), "{to}");
    assert_eq!(count(&app, "oauth_identities").await, 0);

    // Only a signed-in user can begin, and only from the app's own pages.
    let anonymous = app.client();
    let response = app.post(&anonymous, "/api/me/google/link", json!({})).await;
    expect(response, 401, "not_signed_in").await;
    let response = unlink(&app, &anonymous, "000000").await;
    expect(response, 401, "not_signed_in").await;
    let client = app.member("cat@x.com").await;
    let response = client
        .post(app.url("/api/me/google/link"))
        .header("origin", "https://evil.example")
        .send()
        .await
        .unwrap();
    expect(response, 403, "bad_origin").await;
}

#[sqlx::test]
async fn linking_needs_a_code_that_has_not_been_used(db: PgPool) {
    let (app, _) = spawn(db).await;
    let (client, secret, codes) = enrolled_member(&app, "ann@x.com").await;

    let response = app.post(&client, "/api/me/google/link", json!({})).await;
    expect(response, 422, "bad_request").await;
    for wrong in ["", "000000x", "aaaa-aaaa-aaaa-aaaa"] {
        expect(start_link(&app, &client, wrong).await, 401, "bad_code").await;
    }
    // Nothing is waiting for Google after a refusal.
    let waiting: bool = sqlx::query_scalar(
        "SELECT bool_or(position('google_flow'::bytea in data) > 0)
         FROM tower_sessions.session",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert!(!waiting);

    let code = totp_code(&secret, now() + 30);
    link_url(&app, &client, &code).await;
    expect(start_link(&app, &client, &code).await, 401, "bad_code").await;
    link_url(&app, &client, &codes[0]).await;
    let response = start_link(&app, &client, &codes[0]).await;
    expect(response, 401, "bad_code").await;
}

#[sqlx::test]
async fn wrong_codes_for_linking_count_against_the_account(db: PgPool) {
    let (app, _) = spawn(db).await;
    let (client, _, codes) = enrolled_member(&app, "ann@x.com").await;
    for _ in 0..10 {
        let response = start_link(&app, &client, "aaaa-aaaa-aaaa-aaaa").await;
        expect(response, 401, "bad_code").await;
    }
    let response = start_link(&app, &client, "aaaa-aaaa-aaaa-aaaa").await;
    expect(response, 429, "too_many_attempts").await;
    let response = start_link(&app, &client, &codes[0]).await;
    expect(response, 429, "too_many_attempts").await;
}

#[sqlx::test]
async fn an_account_without_an_authenticator_cannot_link(db: PgPool) {
    let (app, fake) = spawn(db).await;
    let client = google_user(&app, &fake, "ann@x.com", "1").await;
    let response = start_link(&app, &client, "000000").await;
    expect(response, 400, "totp_not_enrolled").await;
}

/// A password account with an authenticator, Google linked and asked for a
/// code, with its secret and the recovery codes but the one linking used.
async fn guarded_member(app: &TestApp, fake: &Fake) -> (Client, String, Vec<String>) {
    let (client, secret, mut codes) = enrolled_member(app, "ann@x.com").await;
    let used = codes.remove(0);
    let to = link(app, fake, &client, &used, profile("7", "a@x.com")).await;
    assert_eq!(to, "/settings");
    assert_eq!(turn_on(app, &client).await.status(), 200);
    (client, secret, codes)
}

async fn guards(app: &TestApp, client: &Client) -> (bool, bool) {
    let body = me(app, client).await;
    let flag = |key: &str| body[key].as_bool().unwrap();
    (flag("google_linked"), flag("totp_on_google"))
}

#[sqlx::test]
async fn unlinking_and_turning_the_code_off_need_an_unused_code(db: PgPool) {
    let (app, fake) = spawn(db).await;
    let (client, secret, codes) = guarded_member(&app, &fake).await;

    // Without a code.
    let response = client.delete(app.url("/api/me/google")).send().await;
    expect(response.unwrap(), 415, "bad_request").await;
    let body = json!({ "totp_on_google": false, "name": "Eve" });
    expect(patch_me(&app, &client, body).await, 422, "bad_request").await;
    // With a wrong one. Every refusal here counts towards the ten.
    for wrong in ["000000x", "aaaa-aaaa-aaaa-aaaa"] {
        expect(unlink(&app, &client, wrong).await, 401, "bad_code").await;
        let body = json!({ "totp_on_google": false, "name": "Eve", "code": wrong });
        expect(patch_me(&app, &client, body).await, 401, "bad_code").await;
    }
    // With ones that linking and signing in have used.
    let code = totp_code(&secret, now() + 30);
    link_url(&app, &client, &code).await;
    link_url(&app, &client, &codes[0]).await;
    for used in [&code, &codes[0]] {
        expect(unlink(&app, &client, used).await, 401, "bad_code").await;
        expect(turn_off(&app, &client, used).await, 401, "bad_code").await;
    }
    assert_eq!(guards(&app, &client).await, (true, true));
    assert_eq!(me(&app, &client).await["name"], "ann");

    // A good one, once.
    let body = json!({ "totp_on_google": false, "name": "Ann", "code": codes[1] });
    assert_eq!(patch_me(&app, &client, body).await.status(), 200);
    assert_eq!(me(&app, &client).await["name"], "Ann");
    assert_eq!(guards(&app, &client).await, (true, false));
    expect(unlink(&app, &client, &codes[1]).await, 401, "bad_code").await;
    assert_eq!(unlink(&app, &client, &codes[2]).await.status(), 204);
    assert_eq!(guards(&app, &client).await, (false, false));
}

#[sqlx::test]
async fn other_settings_change_without_a_code(db: PgPool) {
    let (app, fake) = spawn(db).await;
    let (client, _, codes) = guarded_member(&app, &fake).await;
    let body = json!({ "name": "Ann", "locale": "fr", "totp_on_google": true });
    assert_eq!(patch_me(&app, &client, body).await.status(), 200);
    assert_eq!(turn_off(&app, &client, &codes[0]).await.status(), 200);
    // Off already, there is nothing to guard.
    let body = json!({ "totp_on_google": false, "name": "Bea" });
    assert_eq!(patch_me(&app, &client, body).await.status(), 200);
    assert_eq!(me(&app, &client).await["name"], "Bea");
    assert_eq!(turn_on(&app, &client).await.status(), 200);
    assert_eq!(guards(&app, &client).await, (true, true));
}

#[sqlx::test]
async fn wrong_codes_for_removing_google_count_against_the_account(db: PgPool) {
    let (app, fake) = spawn(db).await;
    let (client, _, codes) = guarded_member(&app, &fake).await;
    let wrong = "aaaa-aaaa-aaaa-aaaa";
    for _ in 0..5 {
        expect(unlink(&app, &client, wrong).await, 401, "bad_code").await;
        expect(turn_off(&app, &client, wrong).await, 401, "bad_code").await;
    }
    for code in [wrong, &codes[0]] {
        let response = unlink(&app, &client, code).await;
        expect(response, 429, "too_many_attempts").await;
        let response = turn_off(&app, &client, code).await;
        expect(response, 429, "too_many_attempts").await;
    }
    assert_eq!(guards(&app, &client).await, (true, true));
}

#[sqlx::test]
async fn unlinking_needs_an_authenticator(db: PgPool) {
    let (app, fake) = spawn(db).await;
    let client = google_user(&app, &fake, "ann@x.com", "1").await;
    // With a password too, as after a reset link.
    sqlx::query("UPDATE users SET password_hash = 'x'")
        .execute(&app.db)
        .await
        .unwrap();
    let response = unlink(&app, &client, "000000").await;
    expect(response, 400, "totp_not_enrolled").await;
    assert_eq!(me(&app, &client).await["google_linked"], true);
}

#[sqlx::test]
async fn enrolling_from_a_session_needs_google_again(db: PgPool) {
    let (app, fake) = spawn(db).await;
    let client = google_user(&app, &fake, "ann@x.com", "1").await;
    expect(enroll(&app, &client).await, 403, "reauth_required").await;
    let response = confirm(&app, &client, "000000").await;
    expect(response, 403, "reauth_required").await;

    // Signing in once more is not signing in again for this.
    let to = sign_in(&app, &fake, &client, None, profile("1", "ann@x.com")).await;
    assert_eq!(to, "/");
    expect(enroll(&app, &client).await, 403, "reauth_required").await;
    assert_eq!(count(&app, "totp").await, 0);

    let to = reauth(&app, &fake, &client, profile("1", "ann@x.com")).await;
    assert_eq!(to, "/settings");
    app.enrol(&client).await;
}

#[sqlx::test]
async fn signing_in_again_takes_the_accounts_own_google(db: PgPool) {
    let (app, fake) = spawn(db).await;
    google_user(&app, &fake, "bob@x.com", "2").await;
    let client = google_user(&app, &fake, "ann@x.com", "1").await;

    // Another user's account, and one nobody here has.
    for other in [profile("2", "bob@x.com"), profile("9", "ann@x.com")] {
        let to = reauth(&app, &fake, &client, other).await;
        assert_eq!(to, "/settings?error=google_other_account");
        expect(enroll(&app, &client).await, 403, "reauth_required").await;
    }
    // Still signed in as before.
    assert_eq!(me(&app, &client).await["google_linked"], true);
    assert_eq!(count(&app, "oauth_identities").await, 2);

    // Only a signed-in user can do it.
    let response = get_path(&app, &app.client(), "/api/auth/google/start?reauth=1").await;
    expect(response, 401, "not_signed_in").await;
}

#[sqlx::test]
async fn the_permission_to_enrol_is_the_users_who_signed_in_again(db: PgPool) {
    let (app, fake) = spawn(db).await;
    google_user(&app, &fake, "bob@x.com", "2").await;
    let client = google_user(&app, &fake, "ann@x.com", "1").await;
    let to = reauth(&app, &fake, &client, profile("1", "ann@x.com")).await;
    assert_eq!(to, "/settings");

    let to = sign_in(&app, &fake, &client, None, profile("2", "bob@x.com")).await;
    assert_eq!(to, "/");
    expect(enroll(&app, &client).await, 403, "reauth_required").await;
}

/// A browser signed in with Google, and someone holding a copy of its cookie.
async fn robbed_google_user(app: &TestApp, fake: &Fake) -> (Client, Client) {
    let jar = Arc::default();
    let client = app.client_with_jar(Arc::clone(&jar));
    invite(app, "ann@x.com", "tok").await;
    let ann = profile("1", "ann@x.com");
    assert_eq!(sign_in(app, fake, &client, Some("tok"), ann).await, "/");
    let thief = app.thief(&jar);
    assert!(signed_in(app, &thief).await);
    (client, thief)
}

#[sqlx::test]
async fn a_copied_cookie_gets_nothing_from_its_owner_signing_in_again(db: PgPool) {
    let (app, fake) = spawn(db).await;
    let (client, thief) = robbed_google_user(&app, &fake).await;

    let to = reauth(&app, &fake, &client, profile("1", "ann@x.com")).await;
    assert_eq!(to, "/settings");
    expect(enroll(&app, &thief).await, 401, "not_signed_in").await;
    let response = confirm(&app, &thief, "000000").await;
    expect(response, 401, "not_signed_in").await;
    assert!(!signed_in(&app, &thief).await);
    app.enrol(&client).await;
}

#[sqlx::test]
async fn a_copied_cookie_gets_nothing_from_sending_its_owner_to_google(db: PgPool) {
    let (app, fake) = spawn(db).await;
    let (client, thief) = robbed_google_user(&app, &fake).await;

    // The thief starts, and the owner is brought to open the address.
    let url = start_reauth(&app, &thief).await;
    let code = fake.consent(&url, profile("1", "ann@x.com"));
    let to = callback(&app, &client, &code, &state_of(&url)).await;
    assert_eq!(to, "/settings");
    expect(enroll(&app, &thief).await, 401, "not_signed_in").await;
    assert!(!signed_in(&app, &thief).await);
    assert!(signed_in(&app, &client).await);
}

#[sqlx::test]
async fn google_cannot_be_unlinked_without_a_password(db: PgPool) {
    let (app, fake) = spawn(db).await;
    let client = google_user(&app, &fake, "ann@x.com", "1").await;
    expect(unlink(&app, &client, "000000").await, 400, "no_password").await;
    assert_eq!(me(&app, &client).await["google_linked"], true);
    // Nor can the password be tried for this account.
    let body = json!({ "email": "ann@x.com", "password": PASSWORD });
    let response = app.post(&app.client(), "/api/auth/login", body).await;
    expect(response, 401, "bad_credentials").await;
}

#[sqlx::test]
async fn the_providers_are_listed(db: PgPool) {
    let (app, _) = spawn(db).await;
    let response = get_path(&app, &app.client(), "/api/auth/providers").await;
    let body: Value = response.json().await.unwrap();
    assert_eq!(body, json!({ "google": true }));
}

#[sqlx::test]
async fn without_google_configured_the_routes_do_not_exist(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let client = app.member("ann@x.com").await;
    let response = get_path(&app, &client, "/api/auth/providers").await;
    let body: Value = response.json().await.unwrap();
    assert_eq!(body, json!({ "google": false }));

    for path in ["/api/auth/google/start", "/api/auth/google/callback"] {
        expect(get_path(&app, &client, path).await, 404, "not_found").await;
    }
    let response = app.post(&client, "/api/me/google/link", json!({})).await;
    expect(response, 404, "not_found").await;
    let response = unlink(&app, &client, "000000").await;
    expect(response, 404, "not_found").await;
}

#[test]
fn the_default_endpoints_are_googles() {
    let endpoints = Endpoints::default();
    assert_eq!(
        endpoints.auth_url,
        "https://accounts.google.com/o/oauth2/v2/auth"
    );
    assert_eq!(endpoints.token_url, "https://oauth2.googleapis.com/token");
    assert_eq!(
        endpoints.userinfo_url,
        "https://openidconnect.googleapis.com/v1/userinfo"
    );
}
