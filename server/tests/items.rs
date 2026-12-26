mod common;

use common::TestApp;
use futures_util::TryStreamExt;
use music_library::{config, jobs::purge, storage::Storage};
use reqwest::{Client, Method};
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

fn id_of(body: &Value) -> Uuid {
    body["id"].as_str().unwrap().parse().unwrap()
}

fn error(code: &str) -> Value {
    json!({ "code": code })
}

async fn group(app: &TestApp, client: &Client, name: &str, parent: Option<Uuid>) -> Uuid {
    let body = json!({ "name": name, "parent_id": parent });
    let (status, body) = call(app, client, Method::POST, "/api/groups", Some(body)).await;
    assert_eq!(status, 201, "{body}");
    id_of(&body)
}

async fn add(app: &TestApp, client: &Client, group: Uuid, body: Value) -> (u16, Value) {
    let path = format!("/api/groups/{group}/items");
    call(app, client, Method::POST, &path, Some(body)).await
}

async fn item(app: &TestApp, client: &Client, group: Uuid, title: &str) -> Uuid {
    let body = json!({ "title": title, "type": "Album" });
    let (status, body) = add(app, client, group, body).await;
    assert_eq!(status, 201, "{body}");
    id_of(&body)
}

async fn items(app: &TestApp, client: &Client, group: Uuid) -> (u16, Value) {
    let path = format!("/api/groups/{group}/items");
    call(app, client, Method::GET, &path, None).await
}

async fn titles(app: &TestApp, client: &Client, group: Uuid) -> Vec<String> {
    let (status, body) = items(app, client, group).await;
    assert_eq!(status, 200, "{body}");
    names(&body, "title")
}

fn names(list: &Value, key: &str) -> Vec<String> {
    let list = list.as_array().unwrap();
    list.iter()
        .map(|entry| entry[key].as_str().unwrap().to_owned())
        .collect()
}

async fn patch(app: &TestApp, client: &Client, item: Uuid, body: Value) -> (u16, Value) {
    let path = format!("/api/items/{item}");
    call(app, client, Method::PATCH, &path, Some(body)).await
}

async fn remove(app: &TestApp, client: &Client, item: Uuid) -> (u16, Value) {
    let path = format!("/api/items/{item}");
    call(app, client, Method::DELETE, &path, None).await
}

async fn restore(app: &TestApp, client: &Client, item: Uuid) -> (u16, Value) {
    let path = format!("/api/items/{item}/restore");
    call(app, client, Method::POST, &path, None).await
}

async fn comment(app: &TestApp, client: &Client, item: Uuid, body: &str) -> (u16, Value) {
    let path = format!("/api/items/{item}/comment");
    call(
        app,
        client,
        Method::PUT,
        &path,
        Some(json!({ "body": body })),
    )
    .await
}

async fn trash(app: &TestApp, client: &Client) -> Value {
    let (status, body) = call(app, client, Method::GET, "/api/trash", None).await;
    assert_eq!(status, 200, "{body}");
    body
}

async fn empty_trash(app: &TestApp, client: &Client) -> u16 {
    call(app, client, Method::DELETE, "/api/trash", None)
        .await
        .0
}

async fn user_id(db: &PgPool, email: &str) -> Uuid {
    sqlx::query_scalar("SELECT id FROM users WHERE email = $1::citext")
        .bind(email)
        .fetch_one(db)
        .await
        .unwrap()
}

async fn join(db: &PgPool, group: Uuid, user: Uuid, role: &str) {
    sqlx::query("INSERT INTO memberships (group_id, user_id, role) VALUES ($1, $2, $3)")
        .bind(group)
        .bind(user)
        .bind(role)
        .execute(db)
        .await
        .unwrap();
}

async fn share_link(db: &PgPool, group: Uuid) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO share_links (group_id, role, hash)
         VALUES ($1, 'reader', sha256(gen_random_uuid()::text::bytea)) RETURNING id",
    )
    .bind(group)
    .fetch_one(db)
    .await
    .unwrap()
}

/// As an upload would leave it: an item added by `user`.
async fn row(db: &PgPool, group: Uuid, user: Uuid, title: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO items (group_id, added_by, kind, type, title)
         VALUES ($1, $2, 'entry', 'Album', $3) RETURNING id",
    )
    .bind(group)
    .bind(user)
    .bind(title)
    .fetch_one(db)
    .await
    .unwrap()
}

/// Gives the item a stored original, and returns its path.
async fn audio(app: &TestApp, item: Uuid) -> String {
    let file = Uuid::new_v4();
    let path = format!("audio/{file}/original");
    let local = app.storage_dir().join(format!("local-{file}"));
    std::fs::write(&local, b"sound").unwrap();
    app.storage.put(&path, &local).await.unwrap();
    sqlx::query(
        "INSERT INTO files (id, item_id, variant, path, bytes, sha256, mime)
         VALUES ($1, $2, 'original', $3, 5, $4, 'audio/flac')",
    )
    .bind(file)
    .bind(item)
    .bind(&path)
    .bind(vec![0u8; 32])
    .execute(&app.db)
    .await
    .unwrap();
    path
}

fn stored(app: &TestApp, path: &str) -> bool {
    app.storage_dir().join(path).exists()
}

/// Puts the trash date of a row of `table` that many days in the past.
async fn age(db: &PgPool, table: &str, id: Uuid, days: i32) {
    sqlx::query(&format!(
        "UPDATE {table} SET deleted_at = now() - $2 * interval '1 day' WHERE id = $1"
    ))
    .bind(id)
    .bind(days)
    .execute(db)
    .await
    .unwrap();
}

async fn exists(db: &PgPool, table: &str, id: Uuid) -> bool {
    sqlx::query_scalar(&format!(
        "SELECT EXISTS (SELECT 1 FROM {table} WHERE id = $1)"
    ))
    .bind(id)
    .fetch_one(db)
    .await
    .unwrap()
}

/// The owner's group with the editor and the reader in it, and one item added by
/// the person acting plus one added by the owner.
struct Scene {
    group: Uuid,
    /// Added by whoever acts, as if they had been an editor once.
    own: Uuid,
    other: Uuid,
}

/// Every cell of the design's permission table.
#[sqlx::test]
async fn the_permission_table(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let owner = app.member("owner@x.com").await;
    let mut people = vec![owner.clone()];
    let mut ids = vec![user_id(&app.db, "owner@x.com").await];
    for name in ["editor", "reader", "stranger"] {
        let email = format!("{name}@x.com");
        people.push(app.member(&email).await);
        ids.push(user_id(&app.db, &email).await);
    }
    // Whom sharing and member management is tried on.
    let member = app.user("member@x.com").await;

    // Statuses for owner, editor, reader, stranger.
    let table: &[(&str, [u16; 4])] = &[
        ("view", [200, 200, 200, 404]),
        ("comment", [200, 200, 200, 404]),
        ("add", [201, 201, 403, 404]),
        ("edit own", [200, 200, 403, 404]),
        ("edit other", [200, 200, 403, 404]),
        ("remove own", [204, 204, 403, 404]),
        ("remove other", [204, 403, 403, 404]),
        ("restore own", [200, 200, 403, 404]),
        ("restore other", [200, 403, 403, 404]),
        ("rename group", [200, 403, 403, 404]),
        ("add subgroup", [201, 403, 403, 404]),
        ("remove group", [204, 403, 403, 404]),
        // A trashed group is shown to nobody but its owner.
        ("restore group", [200, 404, 404, 404]),
        ("create link", [201, 403, 403, 404]),
        ("list links", [200, 403, 403, 404]),
        ("revoke link", [204, 403, 403, 404]),
        ("list members", [200, 403, 403, 404]),
        ("remove member", [204, 403, 403, 404]),
    ];

    let scene = async |who: usize| {
        let group = group(&app, &owner, "g", None).await;
        join(&app.db, group, ids[1], "editor").await;
        join(&app.db, group, ids[2], "reader").await;
        join(&app.db, group, member, "reader").await;
        Scene {
            group,
            own: row(&app.db, group, ids[who], "own").await,
            other: row(&app.db, group, ids[0], "other").await,
        }
    };

    for (action, expected) in table {
        for (who, client) in people.iter().enumerate() {
            let s = scene(who).await;
            let groups = format!("/api/groups/{}", s.group);
            let status = match *action {
                "view" => items(&app, client, s.group).await.0,
                "comment" => comment(&app, client, s.other, "nice").await.0,
                "add" => {
                    let body = json!({ "title": "t", "type": "EP" });
                    add(&app, client, s.group, body).await.0
                }
                "edit own" => patch(&app, client, s.own, json!({ "title": "t" })).await.0,
                "edit other" => {
                    patch(&app, client, s.other, json!({ "title": "t" }))
                        .await
                        .0
                }
                "remove own" => remove(&app, client, s.own).await.0,
                "remove other" => remove(&app, client, s.other).await.0,
                "restore own" => {
                    age(&app.db, "items", s.own, 1).await;
                    restore(&app, client, s.own).await.0
                }
                "restore other" => {
                    age(&app.db, "items", s.other, 1).await;
                    restore(&app, client, s.other).await.0
                }
                "rename group" => {
                    let body = Some(json!({ "name": "new" }));
                    call(&app, client, Method::PATCH, &groups, body).await.0
                }
                "add subgroup" => {
                    let body = Some(json!({ "name": "sub", "parent_id": s.group }));
                    call(&app, client, Method::POST, "/api/groups", body)
                        .await
                        .0
                }
                "remove group" => call(&app, client, Method::DELETE, &groups, None).await.0,
                "restore group" => {
                    age(&app.db, "groups", s.group, 1).await;
                    let path = format!("{groups}/restore");
                    call(&app, client, Method::POST, &path, None).await.0
                }
                "create link" => {
                    let body = Some(json!({ "role": "reader" }));
                    let path = format!("{groups}/shares");
                    call(&app, client, Method::POST, &path, body).await.0
                }
                "list links" => {
                    let path = format!("{groups}/shares");
                    call(&app, client, Method::GET, &path, None).await.0
                }
                "revoke link" => {
                    let link = share_link(&app.db, s.group).await;
                    let path = format!("/api/shares/{link}");
                    call(&app, client, Method::DELETE, &path, None).await.0
                }
                "list members" => {
                    let path = format!("{groups}/members");
                    call(&app, client, Method::GET, &path, None).await.0
                }
                "remove member" => {
                    let path = format!("{groups}/members/{member}");
                    call(&app, client, Method::DELETE, &path, None).await.0
                }
                _ => unreachable!(),
            };
            assert_eq!(status, expected[who], "{action}, person {who}");
        }
    }

    // Emptying the trash: only the owner's request purges anything.
    for (who, client) in people.iter().enumerate().rev() {
        let s = scene(who).await;
        age(&app.db, "items", s.own, 1).await;
        assert_eq!(empty_trash(&app, client).await, 204);
        assert_eq!(
            exists(&app.db, "items", s.own).await,
            who != 0,
            "person {who}"
        );
    }
}

#[sqlx::test]
async fn an_entry_keeps_its_fields_and_the_order_of_its_links(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let ann_id = user_id(&app.db, "ann@x.com").await;
    let top = group(&app, &ann, "top", None).await;
    let child = group(&app, &ann, "child", Some(top)).await;
    item(&app, &ann, child, "below").await;

    let (status, body) = add(
        &app,
        &ann,
        top,
        json!({
            "title": " Kind of Blue ", "artist": "Miles Davis", "year": 1959, "type": "Album",
            "links": [
                { "url": "https://open.spotify.com/album/1" },
                { "url": "http://www.example.org/x", "label": "Notes", "direct": false },
                { "url": "https://milesdavis.bandcamp.com/" },
            ],
        }),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(body["group_id"], top.to_string());
    assert_eq!(body["added_by"], ann_id.to_string());
    assert_eq!(body["kind"], "entry");
    assert_eq!(body["type"], "Album");
    assert_eq!(body["title"], "Kind of Blue");
    assert_eq!(body["artist"], "Miles Davis");
    assert_eq!(body["year"], 1959);
    assert_eq!(body["comments"], json!([]));
    assert!(body["created_at"].as_str().unwrap().ends_with('Z'));
    assert_eq!(
        body["links"],
        json!([
            { "label": "Spotify", "url": "https://open.spotify.com/album/1", "direct": true },
            { "label": "Notes", "url": "http://www.example.org/x", "direct": false },
            { "label": "Bandcamp", "url": "https://milesdavis.bandcamp.com/", "direct": true },
        ])
    );
    // Direct items only.
    let (_, listed) = items(&app, &ann, top).await;
    assert_eq!(listed, json!([body]));

    let changes = json!({
        "year": null, "artist": "",
        "links": [{ "url": "https://example.org/b" }, { "url": "https://example.org/a" }],
    });
    let (status, changed) = patch(&app, &ann, id_of(&body), changes).await;
    assert_eq!(status, 200, "{changed}");
    assert_eq!(changed["title"], "Kind of Blue");
    assert_eq!(changed["year"], Value::Null);
    assert_eq!(changed["artist"], "");
    assert_eq!(
        names(&changed["links"], "url"),
        ["https://example.org/b", "https://example.org/a"]
    );
    assert_eq!(changed["links"][0]["label"], "example.org");
}

#[sqlx::test]
async fn bad_values_are_refused(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let top = group(&app, &ann, "top", None).await;
    let id = item(&app, &ann, top, "kept").await;

    for url in [
        "javascript:alert(1)",
        " JavaScript:alert(1)",
        "data:text/html,x",
        "ftp://example.org/",
        "example.org",
        "",
    ] {
        let body = json!({ "title": "t", "type": "EP", "links": [{ "url": url }] });
        assert_eq!(
            add(&app, &ann, top, body).await,
            (400, error("bad_url")),
            "{url:?}"
        );
        let changes = json!({ "title": "changed", "links": [{ "url": url }] });
        assert_eq!(
            patch(&app, &ann, id, changes).await,
            (400, error("bad_url"))
        );
    }
    for (field, value, code) in [
        ("title", json!("  "), "invalid_title"),
        ("title", json!("a".repeat(501)), "invalid_title"),
        ("artist", json!("a\u{0}"), "invalid_artist"),
        ("type", json!(""), "invalid_type"),
        ("year", json!(10000), "invalid_year"),
        (
            "links",
            json!([{ "url": "https://x.org", "label": "a".repeat(101) }]),
            "invalid_link",
        ),
    ] {
        let mut body = json!({ "title": "t", "type": "EP" });
        body[field] = value;
        assert_eq!(add(&app, &ann, top, body).await, (400, error(code)));
    }
    assert_eq!(
        comment(&app, &ann, id, &"a".repeat(5001)).await,
        (400, error("invalid_comment"))
    );
    assert_eq!(titles(&app, &ann, top).await, ["kept"]);

    let anonymous = app.client();
    assert_eq!(items(&app, &anonymous, top).await.0, 401);
    let missing = Uuid::new_v4();
    assert_eq!(remove(&app, &ann, missing).await, (404, error("not_found")));
    assert_eq!(
        restore(&app, &ann, missing).await,
        (404, error("not_found"))
    );
}

#[sqlx::test]
async fn each_person_has_their_own_comment(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let bob = app.member("bob@x.com").await;
    let ann_id = user_id(&app.db, "ann@x.com").await;
    let bob_id = user_id(&app.db, "bob@x.com").await;
    let top = group(&app, &ann, "top", None).await;
    join(&app.db, top, bob_id, "reader").await;
    let id = item(&app, &ann, top, "t").await;

    comment(&app, &ann, id, "first").await;
    comment(&app, &bob, id, "Bob's").await;
    let (status, body) = comment(&app, &ann, id, "  Ann's ").await;
    assert_eq!(status, 200, "{body}");

    let (_, listed) = items(&app, &bob, top).await;
    let comments = &listed[0]["comments"];
    assert_eq!(names(comments, "name"), ["ann", "bob"]);
    assert_eq!(names(comments, "body"), ["Ann's", "Bob's"]);
    assert_eq!(comments[0]["user_id"], ann_id.to_string());
    assert_eq!(listed[0], body);

    // An empty comment takes one's own away.
    let (_, body) = comment(&app, &bob, id, " ").await;
    assert_eq!(names(&body["comments"], "name"), ["ann"]);

    remove(&app, &ann, id).await;
    assert_eq!(comment(&app, &ann, id, "late").await.0, 404);
    assert_eq!(patch(&app, &ann, id, json!({})).await.0, 404);
    assert_eq!(remove(&app, &ann, id).await.0, 404);
}

#[sqlx::test]
async fn moving_takes_the_item_and_both_groups(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let bob = app.member("bob@x.com").await;
    let bob_id = user_id(&app.db, "bob@x.com").await;
    let from = group(&app, &ann, "from", None).await;
    let to = group(&app, &ann, "to", None).await;
    let read = group(&app, &ann, "read", None).await;
    let hidden = group(&app, &ann, "hidden", None).await;
    let bobs = group(&app, &bob, "bobs", None).await;
    join(&app.db, from, bob_id, "editor").await;
    join(&app.db, to, bob_id, "editor").await;
    join(&app.db, read, bob_id, "reader").await;
    let anns = item(&app, &ann, from, "ann's").await;
    let own = item(&app, &bob, from, "bob's").await;

    let to_group = |id: Uuid| json!({ "group_id": id });
    assert_eq!(patch(&app, &bob, anns, to_group(to)).await.0, 403);
    assert_eq!(patch(&app, &bob, own, to_group(read)).await.0, 403);
    assert_eq!(patch(&app, &bob, own, to_group(hidden)).await.0, 404);
    // Naming the group it is in moves nothing.
    assert_eq!(patch(&app, &bob, anns, to_group(from)).await.0, 200);
    let (status, body) = patch(&app, &bob, own, to_group(to)).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["group_id"], to.to_string());

    // The owner of the source may move any item, into a group they can edit.
    let second = item(&app, &bob, from, "second").await;
    assert_eq!(patch(&app, &ann, second, to_group(bobs)).await.0, 404);
    assert_eq!(patch(&app, &ann, second, to_group(to)).await.0, 200);
    assert_eq!(titles(&app, &ann, from).await, ["ann's"]);
    assert_eq!(titles(&app, &ann, to).await, ["bob's", "second"]);
}

#[sqlx::test]
async fn the_trash_lists_what_one_may_restore(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let bob = app.member("bob@x.com").await;
    let cat = app.member("cat@x.com").await;
    let bob_id = user_id(&app.db, "bob@x.com").await;
    let cat_id = user_id(&app.db, "cat@x.com").await;
    let top = group(&app, &ann, "top", None).await;
    let gone = group(&app, &ann, "gone", Some(top)).await;
    join(&app.db, top, bob_id, "editor").await;
    join(&app.db, top, cat_id, "reader").await;
    let anns = item(&app, &ann, top, "ann's").await;
    let bobs = item(&app, &bob, top, "bob's").await;
    let inside = item(&app, &bob, gone, "inside").await;
    comment(&app, &ann, anns, "keep").await;
    remove(&app, &ann, anns).await;
    remove(&app, &bob, bobs).await;
    remove(&app, &bob, inside).await;
    let path = format!("/api/groups/{gone}");
    call(&app, &ann, Method::DELETE, &path, None).await;

    let seen = trash(&app, &ann).await;
    assert_eq!(names(&seen["groups"], "name"), ["gone"]);
    assert_eq!(seen["groups"][0]["id"], gone.to_string());
    assert!(seen["groups"][0]["deleted_at"].is_string());
    let mut titles_seen = names(&seen["items"], "title");
    titles_seen.sort();
    assert_eq!(titles_seen, ["ann's", "bob's", "inside"]);
    let mut listed = seen["items"].as_array().unwrap().iter();
    let first = listed.find(|item| item["id"] == anns.to_string()).unwrap();
    assert!(first["deleted_at"].is_string());
    assert_eq!(names(&first["comments"], "body"), ["keep"]);

    let seen = trash(&app, &bob).await;
    assert_eq!(seen["groups"], json!([]));
    assert_eq!(names(&seen["items"], "title"), ["bob's"]);
    let empty = json!({ "groups": [], "items": [] });
    assert_eq!(trash(&app, &cat).await, empty);

    // Not while its group is in the trash.
    assert_eq!(
        restore(&app, &ann, inside).await,
        (409, error("parent_deleted"))
    );
    assert_eq!(restore(&app, &bob, inside).await, (404, error("not_found")));
    let (status, body) = restore(&app, &bob, bobs).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body.get("deleted_at"), None);
    // Again changes nothing.
    assert_eq!(restore(&app, &bob, bobs).await.0, 200);
    assert_eq!(titles(&app, &ann, top).await, ["bob's"]);
}

#[sqlx::test]
async fn emptying_the_trash_purges_only_what_one_owns(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let bob = app.member("bob@x.com").await;
    let bob_id = user_id(&app.db, "bob@x.com").await;
    let top = group(&app, &ann, "top", None).await;
    let gone = group(&app, &ann, "gone", Some(top)).await;
    let under = group(&app, &ann, "under", Some(gone)).await;
    join(&app.db, top, bob_id, "editor").await;
    let kept = item(&app, &ann, top, "kept").await;
    let removed = item(&app, &ann, top, "removed").await;
    let deep = item(&app, &ann, under, "deep").await;
    let bobs_group = group(&app, &bob, "bobs", None).await;
    let bobs = item(&app, &bob, bobs_group, "bob's").await;
    let [kept_file, removed_file, deep_file, bobs_file] = [
        audio(&app, kept).await,
        audio(&app, removed).await,
        audio(&app, deep).await,
        audio(&app, bobs).await,
    ];
    remove(&app, &ann, removed).await;
    remove(&app, &bob, bobs).await;
    let path = format!("/api/groups/{gone}");
    call(&app, &ann, Method::DELETE, &path, None).await;

    assert_eq!(empty_trash(&app, &ann).await, 204);
    assert!(!exists(&app.db, "items", removed).await);
    assert!(!exists(&app.db, "groups", gone).await);
    assert!(!exists(&app.db, "groups", under).await);
    assert!(!exists(&app.db, "items", deep).await);
    assert!(exists(&app.db, "items", kept).await);
    assert!(exists(&app.db, "items", bobs).await);
    // The files go once the queue runs.
    assert!(stored(&app, &removed_file));
    app.deletions.run_due().await.unwrap();
    assert!(!stored(&app, &removed_file));
    assert!(!stored(&app, &deep_file));
    assert!(stored(&app, &kept_file));
    assert!(stored(&app, &bobs_file));
}

#[sqlx::test]
async fn the_purge_takes_what_is_older_than_30_days(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let top = group(&app, &ann, "top", None).await;
    let old_item = item(&app, &ann, top, "old").await;
    let new_item = item(&app, &ann, top, "new").await;
    let live = item(&app, &ann, top, "live").await;
    let old_group = group(&app, &ann, "old", Some(top)).await;
    // Trashed later than its parent, and purged with it all the same.
    let under = group(&app, &ann, "under", Some(old_group)).await;
    let new_group = group(&app, &ann, "new", Some(top)).await;
    let deep = item(&app, &ann, under, "deep").await;
    let waiting = item(&app, &ann, new_group, "waiting").await;
    let mut files = Vec::new();
    for id in [old_item, new_item, live, deep, waiting] {
        files.push(audio(&app, id).await);
    }
    age(&app.db, "items", old_item, 31).await;
    age(&app.db, "items", new_item, 29).await;
    age(&app.db, "groups", old_group, 31).await;
    age(&app.db, "groups", under, 1).await;
    age(&app.db, "groups", new_group, 29).await;

    purge::expired(&app.db).await.unwrap();
    app.deletions.run_due().await.unwrap();

    for (table, id, kept) in [
        ("items", old_item, false),
        ("items", new_item, true),
        ("items", live, true),
        ("items", deep, false),
        ("items", waiting, true),
        ("groups", top, true),
        ("groups", old_group, false),
        ("groups", under, false),
        ("groups", new_group, true),
    ] {
        assert_eq!(exists(&app.db, table, id).await, kept, "{table} {id}");
    }
    let left: Vec<bool> = files.iter().map(|path| stored(&app, path)).collect();
    assert_eq!(left, [false, true, true, false, true]);
}

#[sqlx::test]
async fn deletions_do_not_hold_up_the_queue_that_sends_mail(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    sqlx::query("INSERT INTO jobs (kind, payload) VALUES ('delete_file', $1)")
        .bind(json!({ "path": "audio/x/original" }))
        .execute(&app.db)
        .await
        .unwrap();
    assert_eq!(app.jobs.run_due().await.unwrap(), 0);
    assert_eq!(app.deletions.run_due().await.unwrap(), 1);
}

#[sqlx::test]
async fn an_unreachable_storage_leaves_the_deletion_queued(pool: PgPool) {
    let app = TestApp::spawn_with(pool, |state| {
        state.storage = std::sync::Arc::new(unreachable_sftp());
    })
    .await;
    sqlx::query("INSERT INTO jobs (kind, payload) VALUES ('delete_file', $1)")
        .bind(json!({ "path": "audio/x/original" }))
        .execute(&app.db)
        .await
        .unwrap();
    app.deletions.run_due().await.unwrap();
    let (attempts, failed): (i32, String) = sqlx::query_as("SELECT attempts, error FROM jobs")
        .fetch_one(&app.db)
        .await
        .unwrap();
    // An outage does not count towards giving up.
    assert_eq!(attempts, 0);
    assert!(failed.contains("audio/x/original"), "{failed}");
}

/// SFTP to a loopback port where nothing listens.
fn unreachable_sftp() -> Storage {
    Storage::sftp(&config::Storage {
        path: None,
        host: "127.0.0.1:1".into(),
        user: "nobody".into(),
        ssh_key_path: "/nonexistent".into(),
        max_connections: 6,
        cache_dir: "/nonexistent".into(),
        cache_max_gb: 1,
        max_upload_mb: 1,
    })
    .unwrap()
}

async fn collect(storage: &Storage, path: &str, range: std::ops::Range<u64>) -> Vec<u8> {
    let stream = storage.read(path, range).await.unwrap();
    let chunks: Vec<_> = stream.try_collect().await.unwrap();
    chunks.concat()
}

#[sqlx::test]
async fn storage_keeps_reads_and_deletes_files(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    // Longer than one read from storage.
    let data: Vec<u8> = (0..2_500_000u32).map(|i| (i % 251) as u8).collect();
    let local = app.storage_dir().join("local");
    std::fs::write(&local, &data).unwrap();
    app.storage.put("audio/a/original", &local).await.unwrap();

    let len = data.len() as u64;
    for range in [0..len, 100..200, 1_000_000..2_400_000, len - 10..len, 5..5] {
        let expected = &data[range.start as usize..range.end as usize];
        let got = collect(&app.storage, "audio/a/original", range.clone()).await;
        assert!(got == expected, "{range:?}: {} bytes", got.len());
    }
    assert!(app.storage.read("audio/none", 0..1).await.is_err());
    // A file shorter than it should be is not passed off as the whole.
    let past = app
        .storage
        .read("audio/a/original", len - 10..len + 1)
        .await;
    assert!(past.is_err());

    // Replacing leaves nothing of the longer file.
    std::fs::write(&local, b"short").unwrap();
    app.storage.put("audio/a/original", &local).await.unwrap();
    let stored = std::fs::read(app.storage_dir().join("audio/a/original")).unwrap();
    assert_eq!(stored, b"short");

    app.storage.delete("audio/a/original").await.unwrap();
    app.storage.delete("audio/a/original").await.unwrap();
    assert!(app.storage.read("audio/a/original", 0..1).await.is_err());
    assert!(unreachable_sftp().put("audio/b", &local).await.is_err());
}
