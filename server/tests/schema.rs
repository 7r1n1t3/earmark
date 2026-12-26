mod common;

use common::TestApp;
use sqlx::{PgPool, types::Uuid};

/// Stands in for a SHA-256 hash.
const HASH: [u8; 32] = [7; 32];

async fn user(db: &PgPool, email: &str) -> sqlx::Result<Uuid> {
    sqlx::query_scalar("INSERT INTO users (email, name) VALUES ($1, 'Ann') RETURNING id")
        .bind(email)
        .fetch_one(db)
        .await
}

async fn group(db: &PgPool, owner: Uuid, parent: Option<Uuid>) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO groups (owner_id, parent_id, name) VALUES ($1, $2, 'g') RETURNING id",
    )
    .bind(owner)
    .bind(parent)
    .fetch_one(db)
    .await
    .unwrap()
}

/// An item with a link, a comment and a file.
async fn item(db: &PgPool, group: Uuid, user: Uuid) -> Uuid {
    let item: Uuid = sqlx::query_scalar(
        "INSERT INTO items (group_id, added_by, kind, type, title)
         VALUES ($1, $2, 'file', 'FLAC', 't') RETURNING id",
    )
    .bind(group)
    .bind(user)
    .fetch_one(db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO item_links (item_id, label, url, direct)
         VALUES ($1, 'RYM', 'https://example.com', false)",
    )
    .bind(item)
    .execute(db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO comments (item_id, user_id, body) VALUES ($1, $2, 'c')")
        .bind(item)
        .bind(user)
        .execute(db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO files (item_id, variant, path, bytes, sha256, mime)
         VALUES ($1, 'original', 'audio/x/original', 1, $2, 'audio/flac')",
    )
    .bind(item)
    .bind(HASH)
    .execute(db)
    .await
    .unwrap();
    item
}

async fn count(db: &PgPool, table: &str) -> i64 {
    sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
        .fetch_one(db)
        .await
        .unwrap()
}

#[sqlx::test]
async fn email_is_unique_whatever_its_case(db: PgPool) {
    let app = TestApp::spawn(db).await;
    user(&app.db, "user@x.com").await.unwrap();

    let error = user(&app.db, "User@X.com").await.unwrap_err();

    let error = error.as_database_error().expect("a database error");
    assert!(error.is_unique_violation(), "{error}");
}

#[sqlx::test]
async fn deleting_a_group_deletes_everything_in_it(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let db = &app.db;
    let owner = user(db, "user@x.com").await.unwrap();
    let doomed = group(db, owner, None).await;
    let child = group(db, owner, Some(doomed)).await;
    let grandchild = group(db, owner, Some(child)).await;
    let kept = group(db, owner, None).await;
    item(db, doomed, owner).await;
    item(db, grandchild, owner).await;
    let kept_item = item(db, kept, owner).await;

    sqlx::query("DELETE FROM groups WHERE id = $1")
        .bind(doomed)
        .execute(db)
        .await
        .unwrap();

    for table in ["groups", "items", "item_links", "comments", "files"] {
        assert_eq!(count(db, table).await, 1, "{table}");
    }
    let left: Uuid = sqlx::query_scalar("SELECT item_id FROM files")
        .fetch_one(db)
        .await
        .unwrap();
    assert_eq!(left, kept_item);
    assert_eq!(count(db, "users").await, 1);
}

#[sqlx::test]
async fn enumerated_columns_and_hashes_are_checked(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let db = &app.db;
    let owner = user(db, "user@x.com").await.unwrap();
    let group = group(db, owner, None).await;
    item(db, group, owner).await;
    sqlx::query("INSERT INTO memberships (group_id, user_id, role) VALUES ($1, $2, 'reader')")
        .bind(group)
        .bind(owner)
        .execute(db)
        .await
        .unwrap();

    for statement in [
        "UPDATE users SET locale = 'ja'",
        "UPDATE users SET stream_format = 'ogg'",
        "UPDATE memberships SET role = 'owner'",
        "UPDATE items SET kind = 'link'",
        "UPDATE items SET entity = 'artist'",
        "UPDATE files SET variant = 'ogg'",
        "UPDATE files SET status = 'done'",
        "UPDATE files SET sha256 = '\\x00'",
        "UPDATE groups SET parent_id = id",
    ] {
        let error = sqlx::query(statement).execute(db).await.unwrap_err();
        let error = error.as_database_error().expect("a database error");
        assert!(error.is_check_violation(), "{statement}: {error}");
    }
}

#[sqlx::test(migrations = false)]
async fn harness_serves_a_migrated_app(db: PgPool) {
    let app = TestApp::spawn(db).await;

    let response = app.client().get(app.url("/api/health")).send().await;

    assert_eq!(response.unwrap().status(), 200);
    assert_eq!(count(&app.db, "tower_sessions.session").await, 0);
}
