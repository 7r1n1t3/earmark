//! Playing a file: ranges, which variant, who may, and the disk cache.

mod common;

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use common::TestApp;
use music_library::cache::{Cache, Source};
use reqwest::{Client, Response};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, types::Uuid};

/// A folder of the test's own, not removed: `cargo clean` takes it.
fn dir() -> PathBuf {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("cache-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&path).unwrap();
    path
}

/// Bytes that differ from place to place and between seeds.
fn content(seed: u8, length: usize) -> Vec<u8> {
    (0..length)
        .map(|at| (at % 251) as u8 ^ seed ^ (at >> 8) as u8)
        .collect()
}

/// An app whose cache is in `cache` and holds at most `max` bytes.
async fn spawn(pool: PgPool, cache: &Path, max: u64) -> TestApp {
    let cache = Arc::new(Cache::new(cache, max));
    TestApp::spawn_with(pool, |state| state.cache = cache).await
}

async fn group(app: &TestApp, client: &Client) -> Uuid {
    let response = app
        .post(client, "/api/groups", json!({ "name": "g" }))
        .await;
    let group: Value = response.json().await.unwrap();
    group["id"].as_str().unwrap().parse().unwrap()
}

/// A file item of the group, without files yet.
async fn item(app: &TestApp, group: Uuid) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO items (group_id, added_by, kind, type, title)
         SELECT id, owner_id, 'file', 'FLAC', 't' FROM groups WHERE id = $1 RETURNING id",
    )
    .bind(group)
    .fetch_one(&app.db)
    .await
    .unwrap()
}

/// Stores `bytes` as a variant of the item, and returns the file's id.
async fn file(app: &TestApp, item: Uuid, variant: &str, mime: &str, bytes: &[u8]) -> Uuid {
    let id = Uuid::new_v4();
    let path = format!("audio/{id}/{variant}");
    let stored = app.storage_dir().join(&path);
    std::fs::create_dir_all(stored.parent().unwrap()).unwrap();
    std::fs::write(stored, bytes).unwrap();
    let status = if variant == "mp3" {
        "ready"
    } else {
        "preparing"
    };
    sqlx::query(
        "INSERT INTO files (id, item_id, variant, path, bytes, sha256, mime, status)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(id)
    .bind(item)
    .bind(variant)
    .bind(path)
    .bind(bytes.len() as i64)
    .bind(Sha256::digest(bytes).to_vec())
    .bind(mime)
    .bind(status)
    .execute(&app.db)
    .await
    .unwrap();
    id
}

async fn get(app: &TestApp, client: &Client, item: Uuid, query: &str) -> Response {
    let url = app.url(&format!("/api/items/{item}/stream{query}"));
    client.get(url).send().await.unwrap()
}

async fn range(app: &TestApp, client: &Client, item: Uuid, range: &str) -> Response {
    let url = app.url(&format!("/api/items/{item}/stream"));
    client.get(url).header("Range", range).send().await.unwrap()
}

fn header<'a>(response: &'a Response, name: &str) -> &'a str {
    let value = response.headers().get(name);
    value.map_or("", |value| value.to_str().unwrap())
}

async fn body(response: Response) -> Vec<u8> {
    response.bytes().await.unwrap().to_vec()
}

async fn assert_code(response: Response, status: u16, code: &str) {
    assert_eq!(response.status(), status);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["code"], code);
}

/// Waits for the download that a request started.
async fn cached(cache: &Path, file: Uuid) {
    let path = cache.join("audio").join(file.to_string());
    for _ in 0..500 {
        if path.is_file() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("not cached");
}

fn remove_stored(app: &TestApp) {
    std::fs::remove_dir_all(app.storage_dir().join("audio")).unwrap();
}

/// The names in the cache's own folder.
fn names(cache: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(cache.join("audio")).into_iter().flatten();
    let mut names: Vec<String> = entries
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn sorted(ids: &[Uuid]) -> Vec<String> {
    let mut names: Vec<String> = ids.iter().map(Uuid::to_string).collect();
    names.sort();
    names
}

/// Ranges behave the same whether the bytes come from storage or the cache.
async fn check_ranges(app: &TestApp, ann: &Client, item: Uuid, bytes: &[u8]) {
    let n = bytes.len();
    let response = range(app, ann, item, "bytes=100-199").await;
    assert_eq!(response.status(), 206);
    assert_eq!(
        header(&response, "content-range"),
        format!("bytes 100-199/{n}")
    );
    assert_eq!(header(&response, "content-length"), "100");
    assert_eq!(body(response).await, &bytes[100..200]);

    let cases = [
        // Open-ended, across more than one chunk of storage.
        ("bytes=1000-".to_owned(), 1000, n),
        ("bytes=-500".to_owned(), n - 500, n),
        (format!("bytes=-{}", n + 1), 0, n),
        (format!("bytes={}-{}", n - 10, n + 100), n - 10, n),
        ("bytes=0-99999999999999999999999".to_owned(), 0, n),
        ("Bytes=0-0".to_owned(), 0, 1),
    ];
    for (asked, start, end) in cases {
        let response = range(app, ann, item, &asked).await;
        assert_eq!(response.status(), 206, "{asked}");
        let expected = format!("bytes {start}-{}/{n}", end - 1);
        assert_eq!(header(&response, "content-range"), expected, "{asked}");
        assert!(body(response).await == bytes[start..end], "{asked}");
    }

    let unsatisfiable = [
        format!("bytes={n}-"),
        format!("bytes={n}-{n}"),
        "bytes=-0".to_owned(),
    ];
    for asked in unsatisfiable {
        let response = range(app, ann, item, &asked).await;
        assert_eq!(
            header(&response, "content-range"),
            format!("bytes */{n}"),
            "{asked}"
        );
        assert_code(response, 416, "range_not_satisfiable").await;
    }

    let ignored = [
        "bytes=5-4",
        "bytes=a-b",
        "bytes=-",
        "bytes=1",
        "bytes=+1-2",
        "bytes=0-1,5-6",
        "items=0-1",
    ];
    for asked in ignored {
        let response = range(app, ann, item, asked).await;
        assert_eq!(response.status(), 200, "{asked}");
        assert_eq!(header(&response, "content-range"), "", "{asked}");
        assert!(body(response).await == bytes, "{asked}");
    }
}

#[sqlx::test(migrations = false)]
async fn ranges_from_storage_and_from_the_cache(pool: PgPool) {
    let cache = dir();
    // Too small for the file, so every request goes to storage.
    let app = spawn(pool, &cache, 100).await;
    let ann = app.member("ann@x.com").await;
    let item = item(&app, group(&app, &ann).await).await;
    let bytes = content(1, 2 * 1024 * 1024 + 77);
    let id = file(&app, item, "original", "audio/flac", &bytes).await;

    let response = get(&app, &ann, item, "").await;
    assert_eq!(response.status(), 200);
    assert_eq!(header(&response, "content-type"), "audio/flac");
    assert_eq!(header(&response, "content-length"), bytes.len().to_string());
    assert_eq!(header(&response, "accept-ranges"), "bytes");
    assert_eq!(header(&response, "cache-control"), "private, no-store");
    assert_eq!(header(&response, "x-content-type-options"), "nosniff");
    assert_eq!(header(&response, "etag"), format!("\"{id}\""));
    assert!(body(response).await == bytes);
    check_ranges(&app, &ann, item, &bytes).await;
    assert!(names(&cache).is_empty());

    // A range is only good for the file it was asked of.
    let url = app.url(&format!("/api/items/{item}/stream"));
    for (tag, status) in [(format!("\"{id}\""), 206), ("\"other\"".to_owned(), 200)] {
        let request = ann.get(&url).header("Range", "bytes=0-9");
        let response = request.header("If-Range", tag).send().await.unwrap();
        assert_eq!(response.status(), status);
    }

    // HEAD describes the whole file.
    let response = ann
        .head(&url)
        .header("Range", "bytes=0-9")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(header(&response, "content-length"), bytes.len().to_string());

    // The same answers from a cache with room.
    let roomy = dir();
    let cache = Cache::new(&roomy, 1 << 30);
    cache.fill(&app.storage, &source(&app, id).await).await;
    assert_eq!(names(&roomy), sorted(&[id]));
}

#[sqlx::test(migrations = false)]
async fn a_second_read_hits_the_cache(pool: PgPool) {
    let cache = dir();
    let app = spawn(pool, &cache, 1 << 30).await;
    let ann = app.member("ann@x.com").await;
    let item = item(&app, group(&app, &ann).await).await;
    let bytes = content(2, 2 * 1024 * 1024 + 77);
    let id = file(&app, item, "original", "audio/flac", &bytes).await;

    let response = range(&app, &ann, item, "bytes=100-199").await;
    assert_eq!(body(response).await, &bytes[100..200]);
    cached(&cache, id).await;
    // Nothing is left to read but the cache.
    remove_stored(&app);
    assert!(body(get(&app, &ann, item, "").await).await == bytes);
    check_ranges(&app, &ann, item, &bytes).await;
}

#[sqlx::test(migrations = false)]
async fn storage_out_of_reach(pool: PgPool) {
    let cache = dir();
    let app = spawn(pool, &cache, 1 << 30).await;
    let ann = app.member("ann@x.com").await;
    let item = item(&app, group(&app, &ann).await).await;
    file(&app, item, "original", "audio/flac", &content(1, 1000)).await;
    remove_stored(&app);
    let response = get(&app, &ann, item, "").await;
    assert_code(response, 503, "storage_unavailable").await;
}

#[sqlx::test(migrations = false)]
async fn which_variant_is_played(pool: PgPool) {
    let app = spawn(pool, &dir(), 1 << 30).await;
    let ann = app.member("ann@x.com").await;
    let group = group(&app, &ann).await;
    let item = item(&app, group).await;
    let flac = content(1, 3000);
    file(&app, item, "original", "audio/flac", &flac).await;

    // Still preparing, so both formats are the original.
    for query in ["", "?format=mp3", "?format=original"] {
        assert_eq!(
            body(get(&app, &ann, item, query).await).await,
            flac,
            "{query}"
        );
    }

    let mp3 = content(2, 1000);
    file(&app, item, "mp3", "audio/mpeg", &mp3).await;
    let response = get(&app, &ann, item, "").await;
    assert_eq!(header(&response, "content-type"), "audio/mpeg");
    assert_eq!(body(response).await, mp3);
    assert_eq!(body(get(&app, &ann, item, "?format=mp3").await).await, mp3);
    assert_eq!(
        body(get(&app, &ann, item, "?format=original").await).await,
        flac
    );
    let response = get(&app, &ann, item, "?format=wav").await;
    assert_code(response, 400, "invalid_stream_format").await;

    // The user's setting is the default, and the query overrides it.
    sqlx::query("UPDATE users SET stream_format = 'original'")
        .execute(&app.db)
        .await
        .unwrap();
    assert_eq!(body(get(&app, &ann, item, "").await).await, flac);
    assert_eq!(body(get(&app, &ann, item, "?format=mp3").await).await, mp3);

    // An uploaded MP3 has only its original.
    let uploaded = self::item(&app, group).await;
    let bytes = content(3, 2000);
    file(&app, uploaded, "original", "audio/mpeg", &bytes).await;
    for query in ["?format=mp3", "?format=original"] {
        assert_eq!(
            body(get(&app, &ann, uploaded, query).await).await,
            bytes,
            "{query}"
        );
    }
}

#[sqlx::test(migrations = false)]
async fn who_may_listen(pool: PgPool) {
    let cache = dir();
    let app = spawn(pool, &cache, 1 << 30).await;
    let ann = app.member("ann@x.com").await;
    let bob = app.member("bob@x.com").await;
    let group = group(&app, &ann).await;
    let item = item(&app, group).await;
    let id = file(&app, item, "original", "audio/flac", &content(1, 1000)).await;

    assert_code(
        get(&app, &app.client(), item, "").await,
        401,
        "not_signed_in",
    )
    .await;
    assert_code(get(&app, &bob, item, "").await, 404, "not_found").await;
    assert_code(get(&app, &ann, Uuid::new_v4(), "").await, 404, "not_found").await;

    let entry = json!({ "type": "Album", "title": "t" });
    let response = app
        .post(&ann, &format!("/api/groups/{group}/items"), entry)
        .await;
    let entry: Value = response.json().await.unwrap();
    let entry: Uuid = entry["id"].as_str().unwrap().parse().unwrap();
    assert_code(get(&app, &ann, entry, "").await, 404, "not_playable").await;
    // A stranger learns nothing about it.
    assert_code(get(&app, &bob, entry, "").await, 404, "not_found").await;

    // Permission is checked again for every request, cached or not.
    let bobs = sqlx::query(
        "INSERT INTO memberships (group_id, user_id, role)
         SELECT $1, id, 'reader' FROM users WHERE email = 'bob@x.com'",
    )
    .bind(group)
    .execute(&app.db)
    .await
    .unwrap();
    assert_eq!(bobs.rows_affected(), 1);
    assert_eq!(get(&app, &bob, item, "").await.status(), 200);
    cached(&cache, id).await;
    sqlx::query("DELETE FROM memberships")
        .execute(&app.db)
        .await
        .unwrap();
    assert_code(range(&app, &bob, item, "bytes=0-9").await, 404, "not_found").await;

    for table in ["items", "groups"] {
        let trash = format!("UPDATE {table} SET deleted_at = now()");
        sqlx::query(&trash).execute(&app.db).await.unwrap();
        assert_code(get(&app, &ann, item, "").await, 404, "not_found").await;
        let restore = format!("UPDATE {table} SET deleted_at = NULL");
        sqlx::query(&restore).execute(&app.db).await.unwrap();
        assert_eq!(get(&app, &ann, item, "").await.status(), 200);
    }
}

#[sqlx::test(migrations = false)]
async fn clients_that_do_not_read_hold_no_storage_slot(pool: PgPool) {
    let app = spawn(pool, &dir(), 0).await;
    let ann = app.member("ann@x.com").await;
    let item = item(&app, group(&app, &ann).await).await;
    let bytes = content(1, 16 * 1024 * 1024);
    file(&app, item, "original", "audio/flac", &bytes).await;
    let mut stalled = Vec::new();
    for _ in 0..8 {
        stalled.push(get(&app, &ann, item, "").await);
    }
    let response = tokio::time::timeout(
        Duration::from_secs(10),
        range(&app, &ann, item, "bytes=-10"),
    )
    .await
    .expect("a free slot");
    assert_eq!(body(response).await, &bytes[bytes.len() - 10..]);
}

/// What the cache is asked to hold for a stored file.
async fn source(app: &TestApp, id: Uuid) -> Source {
    let (path, size, sha256): (String, i64, Vec<u8>) =
        sqlx::query_as("SELECT path, bytes, sha256 FROM files WHERE id = $1")
            .bind(id)
            .fetch_one(&app.db)
            .await
            .unwrap();
    Source {
        id,
        path,
        size: size as u64,
        sha256,
    }
}

/// An app and this many stored files of 1000 bytes.
async fn stored(pool: PgPool, count: u8) -> (TestApp, Vec<Source>) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let group = group(&app, &ann).await;
    let mut sources = Vec::new();
    for seed in 0..count {
        let item = item(&app, group).await;
        let id = file(&app, item, "original", "audio/flac", &content(seed, 1000)).await;
        sources.push(source(&app, id).await);
    }
    (app, sources)
}

#[sqlx::test(migrations = false)]
async fn the_least_recently_used_is_evicted(pool: PgPool) {
    let (app, files) = stored(pool, 3).await;
    let [a, b, c] = &files[..] else { panic!() };
    let folder = dir();
    let cache = Cache::new(&folder, 2500);
    cache.fill(&app.storage, a).await;
    cache.fill(&app.storage, b).await;
    assert!(cache.open(a.id, a.size).await.is_some());
    cache.fill(&app.storage, c).await;
    assert_eq!(names(&folder), sorted(&[a.id, c.id]));
    assert!(cache.open(b.id, b.size).await.is_none());

    // Larger than the whole cache: nothing makes way for it.
    let small = Cache::new(&dir(), 999);
    small.fill(&app.storage, a).await;
    assert!(small.open(a.id, a.size).await.is_none());
}

#[sqlx::test(migrations = false)]
async fn a_restart_keeps_the_cache_within_its_limit(pool: PgPool) {
    let (app, files) = stored(pool, 3).await;
    let [a, b, c] = &files[..] else { panic!() };
    let folder = dir();
    // What shares the folder is not the cache's to remove.
    for other in ["uploads", "process"] {
        std::fs::create_dir(folder.join(other)).unwrap();
        std::fs::write(folder.join(other).join("kept"), [0; 5000]).unwrap();
    }
    std::fs::write(folder.join("stray"), [0; 5000]).unwrap();
    let cache = Cache::new(&folder, 5000);
    for source in [a, b, c] {
        cache.fill(&app.storage, source).await;
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(cache.open(a.id, a.size).await.is_some());
    // A download that was cut off.
    let part = folder
        .join("audio")
        .join(format!("{}.part", Uuid::new_v4()));
    std::fs::write(&part, [0; 10]).unwrap();

    let cache = Cache::new(&folder, 2000);
    assert_eq!(names(&folder), sorted(&[a.id, c.id]));
    assert!(cache.open(c.id, c.size).await.is_some());
    for kept in ["uploads/kept", "process/kept", "stray"] {
        assert!(folder.join(kept).is_file(), "{kept}");
    }
}

#[sqlx::test(migrations = false)]
async fn a_wrong_or_partial_file_is_never_served(pool: PgPool) {
    let (app, files) = stored(pool, 1).await;
    let a = &files[0];
    let folder = dir();
    let cache = Cache::new(&folder, 5000);

    // The storage holds something else than was uploaded, or less.
    for wrong in [content(9, 1000), content(0, 999)] {
        std::fs::write(app.storage_dir().join(&a.path), wrong).unwrap();
        cache.fill(&app.storage, a).await;
        assert!(cache.open(a.id, a.size).await.is_none());
        assert!(names(&folder).is_empty());
    }

    // Cut short on disk after it was cached.
    std::fs::write(app.storage_dir().join(&a.path), content(0, 1000)).unwrap();
    cache.fill(&app.storage, a).await;
    std::fs::write(folder.join("audio").join(a.id.to_string()), [0; 10]).unwrap();
    assert!(cache.open(a.id, a.size).await.is_none());
    cache.fill(&app.storage, a).await;
    assert!(cache.open(a.id, a.size).await.is_some());
}

#[sqlx::test(migrations = false)]
async fn concurrent_requests_download_a_file_once(pool: PgPool) {
    let (app, files) = stored(pool, 1).await;
    let a = &files[0];
    let folder = dir();
    let cache = Cache::new(&folder, 5000);
    let fills = (0..8).map(|_| cache.fill(&app.storage, a));
    futures_util::future::join_all(fills).await;
    assert_eq!(names(&folder), sorted(&[a.id]));
    assert!(cache.open(a.id, a.size).await.is_some());
}
