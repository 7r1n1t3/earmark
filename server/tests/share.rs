//! Share links and the people who joined through them.

mod common;

use common::TestApp;
use reqwest::{Client, Method};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, types::Uuid};

/// The status and the body, `Null` when there is none.
async fn call(
    app: &TestApp,
    client: &Client,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (u16, Value) {
    let mut request = client.request(method, app.url(path));
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request.send().await.unwrap();
    let status = response.status().as_u16();
    let text = response.text().await.unwrap();
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

fn error(code: &str) -> Value {
    json!({ "code": code })
}

async fn group(app: &TestApp, client: &Client, name: &str, parent: Option<Uuid>) -> Uuid {
    let body = Some(json!({ "name": name, "parent_id": parent }));
    let (status, body) = call(app, client, Method::POST, "/api/groups", body).await;
    assert_eq!(status, 201, "{body}");
    body["id"].as_str().unwrap().parse().unwrap()
}

async fn create(app: &TestApp, client: &Client, group: Uuid, body: Value) -> (u16, Value) {
    let path = format!("/api/groups/{group}/shares");
    call(app, client, Method::POST, &path, Some(body)).await
}

/// A new link's token.
async fn link(app: &TestApp, client: &Client, group: Uuid, role: &str) -> String {
    let (status, body) = create(app, client, group, json!({ "role": role })).await;
    assert_eq!(status, 201, "{body}");
    let url = body["url"].as_str().unwrap();
    url.strip_prefix(&app.url("/share/")).unwrap().to_owned()
}

async fn accept(app: &TestApp, client: &Client, token: &str) -> (u16, Value) {
    let path = format!("/api/share/{token}/accept");
    call(app, client, Method::POST, &path, None).await
}

async fn shares(app: &TestApp, client: &Client, group: Uuid) -> (u16, Value) {
    let path = format!("/api/groups/{group}/shares");
    call(app, client, Method::GET, &path, None).await
}

async fn revoke(app: &TestApp, client: &Client, share: &Value) -> (u16, Value) {
    let path = format!("/api/shares/{}", share.as_str().unwrap());
    call(app, client, Method::DELETE, &path, None).await
}

async fn members(app: &TestApp, client: &Client, group: Uuid) -> (u16, Value) {
    let path = format!("/api/groups/{group}/members");
    call(app, client, Method::GET, &path, None).await
}

async fn remove(app: &TestApp, client: &Client, group: Uuid, user: Uuid) -> (u16, Value) {
    let path = format!("/api/groups/{group}/members/{user}");
    call(app, client, Method::DELETE, &path, None).await
}

/// The role the group list shows this person on the group.
async fn role(app: &TestApp, client: &Client, group: Uuid) -> Option<String> {
    let (status, body) = call(app, client, Method::GET, "/api/groups", None).await;
    assert_eq!(status, 200, "{body}");
    let found = body.as_array().unwrap().iter();
    found
        .into_iter()
        .find(|entry| entry["id"] == group.to_string())
        .map(|entry| entry["role"].as_str().unwrap().to_owned())
}

async fn user_id(db: &PgPool, email: &str) -> Uuid {
    sqlx::query_scalar("SELECT id FROM users WHERE email = $1::citext")
        .bind(email)
        .fetch_one(db)
        .await
        .unwrap()
}

#[sqlx::test]
async fn a_link_lets_any_number_of_people_join_the_whole_branch(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let bob = app.member("bob@x.com").await;
    let cat = app.member("cat@x.com").await;
    let top = group(&app, &ann, "top", None).await;
    let child = group(&app, &ann, "child", Some(top)).await;

    let token = link(&app, &ann, top, "reader").await;
    // 256 bits, of which only the hash is kept.
    assert_eq!(token.len(), 43);
    let hash: Vec<u8> = sqlx::query_scalar("SELECT hash FROM share_links")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(hash, Sha256::digest(&token).to_vec());

    for client in [&bob, &cat] {
        assert_eq!(role(&app, client, top).await, None);
        let joined = (200, json!({ "group_id": top }));
        assert_eq!(accept(&app, client, &token).await, joined);
        // Once more changes nothing.
        assert_eq!(accept(&app, client, &token).await, joined);
        assert_eq!(role(&app, client, top).await.unwrap(), "reader");
        assert_eq!(role(&app, client, child).await.unwrap(), "reader");
    }
}

#[sqlx::test]
async fn accepting_takes_a_session_and_an_own_origin(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let top = group(&app, &ann, "top", None).await;
    let token = link(&app, &ann, top, "editor").await;

    let anonymous = app.client();
    let refused = (401, error("not_signed_in"));
    assert_eq!(accept(&app, &anonymous, &token).await, refused);
    // A password alone is not a session.
    app.user("bob@x.com").await;
    let pending = app.client();
    app.login(&pending, "bob@x.com").await;
    assert_eq!(accept(&app, &pending, &token).await, refused);
    app.enrol(&pending).await;

    let url = app.url(&format!("/api/share/{token}/accept"));
    let request = pending.post(url).header("Origin", "http://evil.example");
    assert_eq!(request.send().await.unwrap().status(), 403);
    assert_eq!(role(&app, &pending, top).await, None);
    assert_eq!(accept(&app, &pending, &token).await.0, 200);
    assert_eq!(role(&app, &pending, top).await.unwrap(), "editor");
}

#[sqlx::test]
async fn a_revoked_or_expired_link_stops_new_joins_only(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let bob = app.member("bob@x.com").await;
    let cat = app.member("cat@x.com").await;
    let top = group(&app, &ann, "top", None).await;
    let refused = (400, error("share_invalid"));

    let revoked = link(&app, &ann, top, "reader").await;
    assert_eq!(accept(&app, &bob, &revoked).await.0, 200);
    let (_, listed) = shares(&app, &ann, top).await;
    let id = listed[0]["id"].clone();
    assert_eq!(revoke(&app, &ann, &id).await.0, 204);
    // Again changes nothing.
    assert_eq!(revoke(&app, &ann, &id).await.0, 204);
    assert_eq!(accept(&app, &cat, &revoked).await, refused);
    assert_eq!(accept(&app, &bob, &revoked).await, refused);

    let body = json!({ "role": "reader", "expires_at": "2999-01-02T03:04:05+02:00" });
    let (status, body) = create(&app, &ann, top, body).await;
    assert_eq!(status, 201, "{body}");
    let url = body["url"].as_str().unwrap().to_owned();
    let expired = url.rsplit('/').next().unwrap();
    let (_, listed) = shares(&app, &ann, top).await;
    assert_eq!(listed.as_array().unwrap().len(), 1, "{listed}");
    assert_eq!(listed[0]["role"], "reader");
    assert_eq!(listed[0]["expires_at"], "2999-01-02T01:04:05Z");
    sqlx::query("UPDATE share_links SET expires_at = now() - interval '1 second'")
        .execute(&app.db)
        .await
        .unwrap();
    assert_eq!(accept(&app, &cat, expired).await, refused);
    assert_eq!(shares(&app, &ann, top).await.1, json!([]));
    assert_eq!(accept(&app, &cat, "no-such-token").await, refused);

    assert_eq!(role(&app, &bob, top).await.unwrap(), "reader");
    assert_eq!(role(&app, &cat, top).await, None);
}

#[sqlx::test]
async fn a_link_to_a_trashed_group_is_invalid(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let bob = app.member("bob@x.com").await;
    let top = group(&app, &ann, "top", None).await;
    let child = group(&app, &ann, "child", Some(top)).await;
    let on_top = link(&app, &ann, top, "reader").await;
    let on_child = link(&app, &ann, child, "reader").await;

    let path = format!("/api/groups/{top}");
    call(&app, &ann, Method::DELETE, &path, None).await;
    for token in [&on_top, &on_child] {
        let refused = (400, error("share_invalid"));
        assert_eq!(accept(&app, &bob, token).await, refused);
        assert_eq!(accept(&app, &ann, token).await, refused);
    }
    let path = format!("/api/groups/{top}/restore");
    call(&app, &ann, Method::POST, &path, None).await;
    assert_eq!(accept(&app, &bob, &on_child).await.0, 200);
}

#[sqlx::test]
async fn accepting_never_lowers_a_role(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let bob = app.member("bob@x.com").await;
    let top = group(&app, &ann, "top", None).await;
    let child = group(&app, &ann, "child", Some(top)).await;
    let reader = link(&app, &ann, top, "reader").await;
    let editor = link(&app, &ann, top, "editor").await;
    let child_reader = link(&app, &ann, child, "reader").await;

    accept(&app, &bob, &reader).await;
    accept(&app, &bob, &editor).await;
    assert_eq!(role(&app, &bob, top).await.unwrap(), "editor");
    accept(&app, &bob, &reader).await;
    assert_eq!(role(&app, &bob, top).await.unwrap(), "editor");
    // The higher of two nested shares applies.
    accept(&app, &bob, &child_reader).await;
    assert_eq!(role(&app, &bob, child).await.unwrap(), "editor");

    // The owner stays the owner, and not a member of their own group.
    assert_eq!(accept(&app, &ann, &reader).await.0, 200);
    assert_eq!(role(&app, &ann, top).await.unwrap(), "owner");
    let ann_id = user_id(&app.db, "ann@x.com").await;
    let own: i64 = sqlx::query_scalar("SELECT count(*) FROM memberships WHERE user_id = $1")
        .bind(ann_id)
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(own, 0);
}

#[sqlx::test]
async fn bad_values_are_refused(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let top = group(&app, &ann, "top", None).await;
    for role in ["owner", "Reader", ""] {
        let refused = (400, error("invalid_role"));
        assert_eq!(
            create(&app, &ann, top, json!({ "role": role })).await,
            refused
        );
    }
    for at in [
        "2000-01-01T00:00:00Z",
        "tomorrow",
        "infinity",
        "2999-01-01",
        "2999-01-01T00:00:00",
        "",
    ] {
        let body = json!({ "role": "reader", "expires_at": at });
        let refused = (400, error("invalid_expiry"));
        assert_eq!(create(&app, &ann, top, body).await, refused, "{at}");
    }
    assert_eq!(shares(&app, &ann, top).await.1, json!([]));
}

#[sqlx::test]
async fn members_are_listed_with_where_their_access_comes_from(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let bob = app.member("bob@x.com").await;
    let cat = app.member("cat@x.com").await;
    let dan = app.member("dan@x.com").await;
    let bob_id = user_id(&app.db, "bob@x.com").await;
    let cat_id = user_id(&app.db, "cat@x.com").await;
    let top = group(&app, &ann, "top", None).await;
    let child = group(&app, &ann, "child", Some(top)).await;
    let under = group(&app, &ann, "under", Some(child)).await;
    for (client, group, role) in [
        (&bob, top, "editor"),
        (&bob, child, "reader"),
        (&cat, child, "reader"),
        // Below the group asked about, so no access to it.
        (&dan, under, "reader"),
    ] {
        let token = link(&app, &ann, group, role).await;
        assert_eq!(accept(&app, client, &token).await.0, 200);
    }

    let (status, listed) = members(&app, &ann, child).await;
    assert_eq!(status, 200, "{listed}");
    assert_eq!(
        listed,
        json!([
            { "user_id": bob_id, "name": "bob", "role": "editor", "via": [
                { "group_id": child, "name": "child", "role": "reader" },
                { "group_id": top, "name": "top", "role": "editor" },
            ]},
            { "user_id": cat_id, "name": "cat", "role": "reader", "via": [
                { "group_id": child, "name": "child", "role": "reader" },
            ]},
        ])
    );

    // Removal takes the membership on this group; the one above stays.
    assert_eq!(remove(&app, &ann, child, bob_id).await.0, 204);
    assert_eq!(role(&app, &bob, child).await.unwrap(), "editor");
    let gone = (404, error("not_found"));
    assert_eq!(remove(&app, &ann, child, bob_id).await, gone);
    assert_eq!(remove(&app, &ann, top, bob_id).await.0, 204);
    assert_eq!(role(&app, &bob, child).await, None);
    let ann_id = user_id(&app.db, "ann@x.com").await;
    assert_eq!(remove(&app, &ann, top, ann_id).await, gone);
    assert_eq!(role(&app, &cat, child).await.unwrap(), "reader");
}

#[sqlx::test]
async fn a_removed_member_loses_the_stream_at_the_next_request(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let bob = app.member("bob@x.com").await;
    let bob_id = user_id(&app.db, "bob@x.com").await;
    let top = group(&app, &ann, "top", None).await;
    let token = link(&app, &ann, top, "reader").await;
    accept(&app, &bob, &token).await;

    let item: Uuid = sqlx::query_scalar(
        "INSERT INTO items (group_id, added_by, kind, type, title)
         SELECT id, owner_id, 'file', 'FLAC', 't' FROM groups WHERE id = $1 RETURNING id",
    )
    .bind(top)
    .fetch_one(&app.db)
    .await
    .unwrap();
    let file = Uuid::new_v4();
    let path = format!("audio/{file}/original");
    let stored = app.storage_dir().join(&path);
    std::fs::create_dir_all(stored.parent().unwrap()).unwrap();
    std::fs::write(stored, b"sound").unwrap();
    sqlx::query(
        "INSERT INTO files (id, item_id, variant, path, bytes, sha256, mime)
         VALUES ($1, $2, 'original', $3, 5, $4, 'audio/flac')",
    )
    .bind(file)
    .bind(item)
    .bind(path)
    .bind(Sha256::digest(b"sound").to_vec())
    .execute(&app.db)
    .await
    .unwrap();

    let url = app.url(&format!("/api/items/{item}/stream"));
    let part = || bob.get(&url).header("Range", "bytes=0-1").send();
    assert_eq!(part().await.unwrap().status(), 206);
    assert_eq!(remove(&app, &ann, top, bob_id).await.0, 204);
    assert_eq!(part().await.unwrap().status(), 404);
}
