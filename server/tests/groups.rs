mod common;

use common::TestApp;
use music_library::{
    error::AppError,
    perm::{self, Role},
};
use reqwest::{Client, Method, StatusCode};
use serde_json::{Value, json};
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

async fn create(app: &TestApp, client: &Client, body: Value) -> (u16, Value) {
    call(app, client, Method::POST, "/api/groups", Some(body)).await
}

/// Creates a group that must be accepted, and returns its id.
async fn group(app: &TestApp, client: &Client, name: &str, parent: Option<Uuid>) -> Uuid {
    let (status, body) = create(app, client, json!({ "name": name, "parent_id": parent })).await;
    assert_eq!(status, 201, "{body}");
    body["id"].as_str().unwrap().parse().unwrap()
}

async fn patch(app: &TestApp, client: &Client, id: Uuid, body: Value) -> (u16, Value) {
    let path = format!("/api/groups/{id}");
    call(app, client, Method::PATCH, &path, Some(body)).await
}

async fn delete(app: &TestApp, client: &Client, id: Uuid) -> (u16, Value) {
    let path = format!("/api/groups/{id}");
    call(app, client, Method::DELETE, &path, None).await
}

async fn restore(app: &TestApp, client: &Client, id: Uuid) -> (u16, Value) {
    let path = format!("/api/groups/{id}/restore");
    call(app, client, Method::POST, &path, None).await
}

async fn list(app: &TestApp, client: &Client) -> Vec<Value> {
    let (status, body) = call(app, client, Method::GET, "/api/groups", None).await;
    assert_eq!(status, 200, "{body}");
    body.as_array().unwrap().clone()
}

/// The names of the groups the client sees, sorted.
async fn names(app: &TestApp, client: &Client) -> Vec<String> {
    let groups = list(app, client).await;
    let mut names: Vec<String> = groups
        .iter()
        .map(|group| group["name"].as_str().unwrap().to_owned())
        .collect();
    names.sort();
    names
}

/// The group of that id as the client sees it.
async fn seen(app: &TestApp, client: &Client, id: Uuid) -> Value {
    let groups = list(app, client).await;
    let id = id.to_string();
    groups
        .into_iter()
        .find(|group| group["id"] == id)
        .expect("a visible group")
}

async fn user_id(db: &PgPool, email: &str) -> Uuid {
    sqlx::query_scalar("SELECT id FROM users WHERE email = $1::citext")
        .bind(email)
        .fetch_one(db)
        .await
        .unwrap()
}

/// What accepting a share link will do.
async fn join(db: &PgPool, group: Uuid, user: Uuid, role: &str) {
    sqlx::query("INSERT INTO memberships (group_id, user_id, role) VALUES ($1, $2, $3)")
        .bind(group)
        .bind(user)
        .bind(role)
        .execute(db)
        .await
        .unwrap();
}

fn error(code: &str) -> Value {
    json!({ "code": code })
}

#[sqlx::test]
async fn a_new_group_belongs_to_its_creator(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let (status, body) = create(
        &app,
        &ann,
        json!({ "name": "  Jazz ", "color": "#A1b2C3", "note": "Late nights" }),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let id = body["id"].as_str().unwrap();
    let expected = json!({
        "id": id,
        "parent_id": null,
        "name": "Jazz",
        "color": "#a1b2c3",
        "effective_color": "#a1b2c3",
        "note": "Late nights",
        "role": "owner",
    });
    assert_eq!(body, expected);
    assert_eq!(list(&app, &ann).await, vec![expected]);
}

#[sqlx::test]
async fn membership_on_a_parent_applies_to_the_branch(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let bob = app.member("bob@x.com").await;
    let top = group(&app, &ann, "top", None).await;
    let child = group(&app, &ann, "child", Some(top)).await;
    let grandchild = group(&app, &ann, "grandchild", Some(child)).await;
    group(&app, &ann, "private", None).await;
    patch(&app, &ann, top, json!({ "color": "#112233" })).await;
    let bob_id = user_id(&app.db, "bob@x.com").await;
    join(&app.db, child, bob_id, "reader").await;

    assert_eq!(names(&app, &bob).await, ["child", "grandchild"]);
    let inherited = seen(&app, &bob, grandchild).await;
    assert_eq!(inherited["role"], "reader");
    assert_eq!(inherited["parent_id"], child.to_string());
    assert_eq!(inherited["color"], Value::Null);
    assert_eq!(inherited["effective_color"], "#112233");
    // The parent of the shared group is not theirs to know.
    assert_eq!(seen(&app, &bob, child).await["parent_id"], Value::Null);

    for (id, role) in [
        (top, None),
        (child, Some(Role::Reader)),
        (grandchild, Some(Role::Reader)),
    ] {
        assert_eq!(perm::role_on(&app.db, bob_id, id).await.unwrap(), role);
    }
}

#[sqlx::test]
async fn the_higher_of_two_roles_wins(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let bob = app.member("bob@x.com").await;
    let ann_id = user_id(&app.db, "ann@x.com").await;
    let bob_id = user_id(&app.db, "bob@x.com").await;
    let top = group(&app, &ann, "top", None).await;
    let child = group(&app, &ann, "child", Some(top)).await;
    let other = group(&app, &ann, "other", None).await;
    let under = group(&app, &ann, "under", Some(other)).await;
    join(&app.db, top, bob_id, "editor").await;
    join(&app.db, child, bob_id, "reader").await;
    join(&app.db, other, bob_id, "reader").await;
    join(&app.db, under, bob_id, "editor").await;
    // A membership never lowers an owner.
    join(&app.db, child, ann_id, "reader").await;

    assert_eq!(seen(&app, &bob, child).await["role"], "editor");
    assert_eq!(seen(&app, &bob, under).await["role"], "editor");
    assert_eq!(seen(&app, &bob, other).await["role"], "reader");
    assert_eq!(seen(&app, &ann, child).await["role"], "owner");
    for (user, id, role) in [
        (bob_id, child, Role::Editor),
        (bob_id, under, Role::Editor),
        (bob_id, other, Role::Reader),
        (ann_id, child, Role::Owner),
    ] {
        assert_eq!(perm::role_on(&app.db, user, id).await.unwrap(), Some(role));
    }
}

#[sqlx::test]
async fn require_hides_groups_from_strangers(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let bob = app.user("bob@x.com").await;
    let eve = app.user("eve@x.com").await;
    let id = group(&app, &ann, "top", None).await;
    join(&app.db, id, bob, "reader").await;

    let not_found = AppError(StatusCode::NOT_FOUND, "not_found");
    let forbidden = AppError(StatusCode::FORBIDDEN, "forbidden");
    let require = |user, group, min| perm::require(&app.db, user, group, min);
    assert_eq!(require(bob, id, Role::Reader).await, Ok(Role::Reader));
    assert_eq!(require(bob, id, Role::Editor).await, Err(forbidden));
    assert_eq!(require(eve, id, Role::Reader).await, Err(not_found));
    assert_eq!(
        require(bob, Uuid::nil(), Role::Reader).await,
        Err(not_found)
    );
}

#[sqlx::test]
async fn only_an_owner_changes_groups(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let ed = app.member("ed@x.com").await;
    let eve = app.member("eve@x.com").await;
    let id = group(&app, &ann, "top", None).await;
    join(&app.db, id, user_id(&app.db, "ed@x.com").await, "editor").await;
    let eves = group(&app, &eve, "eve's", None).await;
    let eds = group(&app, &ed, "ed's", None).await;

    // A member is refused, and to a stranger there is nothing there.
    for (client, status, code) in [(&ed, 403, "forbidden"), (&eve, 404, "not_found")] {
        let refusal = (status, error(code));
        let rename = patch(&app, client, id, json!({ "name": "mine" })).await;
        assert_eq!(rename, refusal);
        let under = create(&app, client, json!({ "name": "sub", "parent_id": id })).await;
        assert_eq!(under, refusal);
        assert_eq!(delete(&app, client, id).await, refusal);
        assert_eq!(restore(&app, client, id).await, refusal);
    }
    // Nor can anyone move a group of their own into it.
    let into = json!({ "parent_id": id });
    assert_eq!(
        patch(&app, &ed, eds, into.clone()).await,
        (403, error("forbidden"))
    );
    assert_eq!(
        patch(&app, &eve, eves, into).await,
        (404, error("not_found"))
    );
    assert_eq!(seen(&app, &ann, id).await["name"], "top");
    assert_eq!(names(&app, &ann).await, ["top"]);
}

#[sqlx::test]
async fn a_subgroup_has_the_parents_owner(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let bob = app.member("bob@x.com").await;
    let top = group(&app, &ann, "top", None).await;
    let child = group(&app, &ann, "child", Some(top)).await;
    let loose = group(&app, &ann, "loose", None).await;
    let bobs = group(&app, &bob, "bob's", None).await;
    let (status, _) = patch(&app, &ann, loose, json!({ "parent_id": child })).await;
    assert_eq!(status, 200);

    // Ann owns nothing of Bob's, so hers cannot go there, even as his editor.
    let into = json!({ "parent_id": bobs });
    assert_eq!(
        patch(&app, &ann, loose, into.clone()).await,
        (404, error("not_found"))
    );
    join(&app.db, bobs, user_id(&app.db, "ann@x.com").await, "editor").await;
    assert_eq!(
        patch(&app, &ann, loose, into).await,
        (403, error("forbidden"))
    );

    let strays: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM groups c JOIN groups p ON p.id = c.parent_id
         WHERE c.owner_id <> p.owner_id",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(strays, 0);
    assert_eq!(
        seen(&app, &ann, loose).await["parent_id"],
        child.to_string()
    );
}

#[sqlx::test]
async fn a_group_cannot_move_under_itself(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let top = group(&app, &ann, "top", None).await;
    let child = group(&app, &ann, "child", Some(top)).await;
    let grandchild = group(&app, &ann, "grandchild", Some(child)).await;

    for parent in [top, child, grandchild] {
        let body = json!({ "parent_id": parent, "name": "moved" });
        assert_eq!(
            patch(&app, &ann, top, body).await,
            (409, error("group_cycle"))
        );
    }
    // A refused move changes nothing else either.
    assert_eq!(seen(&app, &ann, top).await["name"], "top");

    // To the top level and back under another group.
    let (status, body) = patch(&app, &ann, grandchild, json!({ "parent_id": null })).await;
    assert_eq!((status, &body["parent_id"]), (200, &Value::Null));
    let (status, body) = patch(&app, &ann, top, json!({ "parent_id": grandchild })).await;
    assert_eq!(status, 200);
    assert_eq!(body["parent_id"], grandchild.to_string());
}

#[sqlx::test]
async fn two_moves_at_once_cannot_make_a_cycle(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let one = group(&app, &ann, "one", None).await;
    let two = group(&app, &ann, "two", None).await;

    for round in 0..30 {
        let (first, second) = tokio::join!(
            patch(&app, &ann, one, json!({ "parent_id": two })),
            patch(&app, &ann, two, json!({ "parent_id": one })),
        );
        let mut statuses = [first.0, second.0];
        statuses.sort();
        assert_eq!(statuses, [200, 409], "round {round}");
        for id in [one, two] {
            let (status, _) = patch(&app, &ann, id, json!({ "parent_id": null })).await;
            assert_eq!(status, 200);
        }
    }
}

#[sqlx::test]
async fn a_patch_changes_only_what_it_names(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let top = group(&app, &ann, "top", None).await;
    let child = group(&app, &ann, "child", Some(top)).await;
    patch(&app, &ann, top, json!({ "color": "#111111" })).await;
    let set = json!({ "color": "#222222", "note": "n" });
    patch(&app, &ann, child, set).await;

    let (_, renamed) = patch(&app, &ann, child, json!({ "name": "new" })).await;
    assert_eq!(renamed["color"], "#222222");
    assert_eq!(renamed["note"], "n");
    assert_eq!(renamed["parent_id"], top.to_string());

    // Null takes the parent's colour again.
    let (_, cleared) = patch(&app, &ann, child, json!({ "color": null })).await;
    assert_eq!(cleared["color"], Value::Null);
    assert_eq!(cleared["effective_color"], "#111111");
    assert_eq!(cleared["name"], "new");
    let (_, plain) = patch(&app, &ann, top, json!({ "color": null })).await;
    assert_eq!(plain["effective_color"], Value::Null);
}

#[sqlx::test]
async fn bad_values_are_refused(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let id = group(&app, &ann, "top", None).await;

    let long_name = "x".repeat(101);
    let long_note = "x".repeat(2001);
    for (body, code) in [
        (json!({ "name": "  " }), "invalid_name"),
        (json!({ "name": long_name }), "invalid_name"),
        (json!({ "name": "a\u{0}b" }), "invalid_name"),
        (json!({ "name": "a", "color": "red" }), "invalid_color"),
        (json!({ "name": "a", "color": "#12345" }), "invalid_color"),
        (json!({ "name": "a", "color": "#12345g" }), "invalid_color"),
        (json!({ "name": "a", "color": "1234567" }), "invalid_color"),
        (json!({ "name": "a", "note": long_note }), "invalid_note"),
        (json!({ "name": "a", "note": "a\u{0}b" }), "invalid_note"),
    ] {
        let refusal = (400, error(code));
        assert_eq!(create(&app, &ann, body.clone()).await, refusal, "{body}");
        assert_eq!(patch(&app, &ann, id, body.clone()).await, refusal, "{body}");
    }
    assert_eq!(names(&app, &ann).await, ["top"]);
    let bad_id = call(&app, &ann, Method::DELETE, "/api/groups/nonsense", None).await;
    assert_eq!(bad_id, (404, error("not_found")));
}

#[sqlx::test]
async fn deleting_hides_the_branch_and_restoring_returns_it(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let ed = app.member("ed@x.com").await;
    let eve = app.member("eve@x.com").await;
    let ed_id = user_id(&app.db, "ed@x.com").await;
    let top = group(&app, &ann, "top", None).await;
    let child = group(&app, &ann, "child", Some(top)).await;
    let grandchild = group(&app, &ann, "grandchild", Some(child)).await;
    join(&app.db, top, ed_id, "editor").await;
    join(&app.db, grandchild, ed_id, "editor").await;

    assert_eq!(delete(&app, &ann, child).await.0, 204);
    assert_eq!(names(&app, &ann).await, ["top"]);
    assert_eq!(names(&app, &ed).await, ["top"]);
    let marked: Vec<bool> =
        sqlx::query_scalar("SELECT deleted_at IS NOT NULL FROM groups ORDER BY name")
            .fetch_all(&app.db)
            .await
            .unwrap();
    // child, grandchild, top.
    assert_eq!(marked, [true, false, false]);

    let gone = (404, error("not_found"));
    for id in [child, grandchild] {
        assert_eq!(perm::role_on(&app.db, ed_id, id).await.unwrap(), None);
        for client in [&ann, &ed, &eve] {
            let rename = patch(&app, client, id, json!({ "name": "x" })).await;
            assert_eq!(rename, gone);
            assert_eq!(delete(&app, client, id).await, gone);
            let under = create(&app, client, json!({ "name": "s", "parent_id": id })).await;
            assert_eq!(under, gone);
        }
        assert_eq!(restore(&app, &ed, id).await, gone);
        assert_eq!(restore(&app, &eve, id).await, gone);
    }
    assert_eq!(
        patch(&app, &ann, top, json!({ "parent_id": grandchild })).await,
        gone
    );

    let (status, restored) = restore(&app, &ann, child).await;
    assert_eq!(status, 200, "{restored}");
    assert_eq!(restored["name"], "child");
    assert_eq!(names(&app, &ann).await, ["child", "grandchild", "top"]);
    assert_eq!(names(&app, &ed).await, ["child", "grandchild", "top"]);
}

#[sqlx::test]
async fn a_group_under_a_trashed_one_cannot_be_restored(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let top = group(&app, &ann, "top", None).await;
    let child = group(&app, &ann, "child", Some(top)).await;
    let grandchild = group(&app, &ann, "grandchild", Some(child)).await;
    assert_eq!(delete(&app, &ann, grandchild).await.0, 204);
    assert_eq!(delete(&app, &ann, top).await.0, 204);

    for id in [child, grandchild] {
        assert_eq!(
            restore(&app, &ann, id).await,
            (409, error("parent_deleted"))
        );
    }
    assert_eq!(restore(&app, &ann, top).await.0, 200);
    assert_eq!(names(&app, &ann).await, ["child", "top"]);
    assert_eq!(restore(&app, &ann, grandchild).await.0, 200);
    assert_eq!(names(&app, &ann).await, ["child", "grandchild", "top"]);
}

#[sqlx::test]
async fn groups_need_a_sign_in_and_our_origin(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let id = group(&app, &ann, "top", None).await;

    let anonymous = app.client();
    let refusal = (401, error("not_signed_in"));
    let got = call(&app, &anonymous, Method::GET, "/api/groups", None).await;
    assert_eq!(got, refusal);
    assert_eq!(delete(&app, &anonymous, id).await, refusal);

    for (method, path) in [
        (Method::POST, "/api/groups".to_owned()),
        (Method::PATCH, format!("/api/groups/{id}")),
        (Method::DELETE, format!("/api/groups/{id}")),
        (Method::POST, format!("/api/groups/{id}/restore")),
    ] {
        let response = ann
            .request(method, app.url(&path))
            .header("Origin", "https://evil.example")
            .json(&json!({ "name": "x" }))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 403);
        assert_eq!(response.json::<Value>().await.unwrap(), error("bad_origin"));
    }
}
