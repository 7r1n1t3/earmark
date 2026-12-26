mod common;

use std::{
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use common::TestApp;
use futures_util::{StreamExt, stream};
use music_library::{jobs::purge, storage::Storage};
use reqwest::{Body, Client, Method, header::ORIGIN};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, types::Uuid};
use tokio::sync::oneshot;

const MAX: u64 = 500 * 1024 * 1024;

/// The status and the body, `Null` when there is none.
async fn answer(response: reqwest::Response) -> (u16, Value) {
    let status = response.status().as_u16();
    let text = response.text().await.unwrap();
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

async fn post(app: &TestApp, client: &Client, path: &str, body: Value) -> (u16, Value) {
    answer(app.post(client, path, body).await).await
}

fn id_of(body: &Value) -> Uuid {
    body["id"].as_str().unwrap().parse().unwrap()
}

async fn group(app: &TestApp, client: &Client) -> Uuid {
    let (status, body) = post(app, client, "/api/groups", json!({ "name": "g" })).await;
    assert_eq!(status, 201, "{body}");
    id_of(&body)
}

async fn share(app: &TestApp, group: Uuid, user: &str, role: &str) {
    sqlx::query(
        "INSERT INTO memberships (group_id, user_id, role)
         SELECT $1, id, $3 FROM users WHERE email = $2::citext
         ON CONFLICT (group_id, user_id) DO UPDATE SET role = $3",
    )
    .bind(group)
    .bind(user)
    .bind(role)
    .execute(&app.db)
    .await
    .unwrap();
}

async fn start(app: &TestApp, client: &Client, group: Uuid, name: &str, size: u64) -> (u16, Value) {
    let body = json!({ "filename": name, "size": size });
    post(app, client, &format!("/api/groups/{group}/uploads"), body).await
}

async fn started(app: &TestApp, client: &Client, group: Uuid, name: &str, size: usize) -> Uuid {
    let (status, body) = start(app, client, group, name, size as u64).await;
    assert_eq!(status, 201, "{body}");
    id_of(&body)
}

async fn send(
    app: &TestApp,
    client: &Client,
    upload: Uuid,
    offset: usize,
    body: impl Into<Body>,
) -> (u16, Value) {
    let request = client
        .patch(app.url(&format!("/api/uploads/{upload}")))
        .header("Upload-Offset", offset)
        .body(body);
    answer(request.send().await.unwrap()).await
}

async fn received(app: &TestApp, client: &Client, upload: Uuid) -> (u16, Value) {
    let url = app.url(&format!("/api/uploads/{upload}"));
    answer(client.get(url).send().await.unwrap()).await
}

/// Starts an upload and sends it in one piece.
async fn upload(
    app: &TestApp,
    client: &Client,
    group: Uuid,
    name: &str,
    bytes: &[u8],
) -> (u16, Value) {
    let id = started(app, client, group, name, bytes.len()).await;
    send(app, client, id, 0, bytes.to_vec()).await
}

/// Half a second of a tone, as ffmpeg writes it with these arguments.
fn audio(extension: &str, codec: &[&str]) -> Vec<u8> {
    let name = format!("{}.{extension}", Uuid::new_v4());
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let status = Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i", "sine=duration=0.5"])
        .args(codec)
        .arg(&path)
        .status()
        .expect("ffmpeg");
    assert!(status.success());
    let bytes = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    bytes
}

fn flac() -> Vec<u8> {
    audio("flac", &["-c:a", "flac"])
}

/// Every file below `dir`, relative to it.
fn files_in(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut folders = vec![dir.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                found.push(path.strip_prefix(dir).unwrap().to_owned());
            }
        }
    }
    found
}

async fn count(db: &PgPool, table: &str) -> i64 {
    let query = format!("SELECT count(*) FROM {table}");
    sqlx::query_scalar(&query).fetch_one(db).await.unwrap()
}

#[sqlx::test(migrations = false)]
async fn two_chunks_assemble_to_the_file_that_was_sent(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let group = group(&app, &ann).await;
    let bytes = flac();
    let half = bytes.len() / 2;

    let id = started(&app, &ann, group, "Miles Davis - So What.flac", bytes.len()).await;
    assert_eq!(
        received(&app, &ann, id).await,
        (200, json!({ "received": 0 }))
    );
    let first = send(&app, &ann, id, 0, bytes[..half].to_vec()).await;
    assert_eq!(first, (200, json!({ "received": half })));
    assert_eq!(
        received(&app, &ann, id).await,
        (200, json!({ "received": half }))
    );
    let (status, item) = send(&app, &ann, id, half, bytes[half..].to_vec()).await;
    assert_eq!(status, 201, "{item}");
    assert_eq!(item["kind"], "file");
    assert_eq!(item["type"], "FLAC");
    assert_eq!(item["artist"], "Miles Davis");
    assert_eq!(item["title"], "So What");
    assert_eq!(item["group_id"], group.to_string());

    let (file, variant, path, size, sha256, mime, state): (
        Uuid,
        String,
        String,
        i64,
        Vec<u8>,
        String,
        String,
    ) = sqlx::query_as(
        "SELECT id, variant, path, bytes, sha256, mime, status FROM files WHERE item_id = $1",
    )
    .bind(id_of(&item))
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(path, format!("audio/{file}/original"));
    assert_eq!(
        (variant.as_str(), state.as_str()),
        ("original", "preparing")
    );
    assert_eq!((size, mime.as_str()), (bytes.len() as i64, "audio/flac"));
    let stored = std::fs::read(app.storage_dir().join(&path)).unwrap();
    assert_eq!(Sha256::digest(&stored), Sha256::digest(&bytes));
    assert_eq!(sha256, Sha256::digest(&bytes).to_vec());

    let (kind, payload): (String, Value) = sqlx::query_as("SELECT kind, payload FROM jobs")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(kind, "process_audio");
    let defaults = json!({ "item_id": item["id"], "title": "So What", "artist": "Miles Davis" });
    assert_eq!(payload, defaults);
    assert_eq!(count(&app.db, "uploads").await, 0);
    assert_eq!(files_in(app.cache_dir()), Vec::<PathBuf>::new());
    assert_eq!(received(&app, &ann, id).await.0, 404);
}

#[sqlx::test(migrations = false)]
async fn the_type_comes_from_the_content(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let group = group(&app, &ann).await;
    let mp3 = audio("mp3", &["-c:a", "libmp3lame", "-metadata", "title=x"]);
    let wav = audio("wav", &["-c:a", "pcm_s16le"]);
    for (name, bytes, kind, mime) in [
        ("a.wav", &mp3, "MP3", "audio/mpeg"),
        ("b.mp3", &wav, "WAV", "audio/wav"),
        ("c", &flac(), "FLAC", "audio/flac"),
    ] {
        let (status, item) = upload(&app, &ann, group, name, bytes).await;
        assert_eq!(status, 201, "{name}: {item}");
        assert_eq!(item["type"], kind);
        let stored: String = sqlx::query_scalar("SELECT mime FROM files WHERE item_id = $1")
            .bind(id_of(&item))
            .fetch_one(&app.db)
            .await
            .unwrap();
        assert_eq!(stored, mime);
    }
}

#[sqlx::test(migrations = false)]
async fn what_is_not_audio_is_refused(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let group = group(&app, &ann).await;
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    png.extend([0; 200]);
    let mp2 = audio("mp2", &["-c:a", "mp2"]);
    for bytes in [png, b"fLaC and nothing else".to_vec(), mp2] {
        let id = started(&app, &ann, group, "cover.mp3", bytes.len()).await;
        let refused = send(&app, &ann, id, 0, bytes).await;
        assert_eq!(refused, (415, json!({ "code": "unsupported_audio" })));
        assert_eq!(received(&app, &ann, id).await.0, 404);
    }
    assert_eq!(count(&app.db, "items").await, 0);
    assert_eq!(files_in(app.cache_dir()), Vec::<PathBuf>::new());
    assert_eq!(files_in(app.storage_dir()), Vec::<PathBuf>::new());
}

#[sqlx::test(migrations = false)]
async fn a_dropped_or_repeated_chunk_never_corrupts_the_file(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let group = group(&app, &ann).await;
    let bytes = flac();
    let id = started(&app, &ann, group, "a.flac", bytes.len()).await;
    assert_eq!(send(&app, &ann, id, 0, bytes[..100].to_vec()).await.0, 200);

    for offset in [0, 50, 101] {
        let refused = send(&app, &ann, id, offset, bytes[offset..200].to_vec()).await;
        let expected = json!({ "code": "offset_mismatch", "received": 100 });
        assert_eq!(refused, (409, expected), "offset {offset}");
    }
    // Past the declared size, with and without the length announced.
    let too_much = vec![0; bytes.len()];
    let refused = send(&app, &ann, id, 100, too_much.clone()).await;
    assert_eq!(refused, (413, json!({ "code": "file_too_large" })));
    let pieces: Vec<Result<Vec<u8>, std::io::Error>> =
        vec![Ok(too_much[..10].to_vec()), Ok(too_much)];
    let refused = send(&app, &ann, id, 100, Body::wrap_stream(stream::iter(pieces))).await;
    assert_eq!(refused.0, 413);
    assert_eq!(received(&app, &ann, id).await.1["received"], 100);
    // Without an offset there is nothing to check against.
    let url = app.url(&format!("/api/uploads/{id}"));
    let refused = answer(ann.patch(url).body("x").send().await.unwrap()).await;
    assert_eq!(refused, (400, json!({ "code": "bad_request" })));

    let (status, item) = send(&app, &ann, id, 100, bytes[100..].to_vec()).await;
    assert_eq!(status, 201, "{item}");
    let stored = files_in(app.storage_dir());
    let stored = std::fs::read(app.storage_dir().join(&stored[0])).unwrap();
    assert!(stored == bytes);
}

/// Sends `first`, and then nothing until the sender says to fail.
fn stalling(first: Vec<u8>) -> (Body, oneshot::Sender<()>) {
    let (fail, failed) = oneshot::channel::<()>();
    let rest = stream::once(async move {
        let _ = failed.await;
        Err::<Vec<u8>, _>(std::io::Error::other("gone"))
    });
    let body = stream::iter([Ok(first)]).chain(rest);
    (Body::wrap_stream(body), fail)
}

async fn wait_for(app: &TestApp, client: &Client, upload: Uuid, bytes: usize) {
    for _ in 0..500 {
        if received(app, client, upload).await.1["received"] == bytes {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never received {bytes} bytes");
}

#[sqlx::test(migrations = false)]
async fn one_chunk_at_a_time_and_a_lost_connection_keeps_what_arrived(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let group = group(&app, &ann).await;
    let bytes = flac();
    let id = started(&app, &ann, group, "a.flac", bytes.len()).await;

    let (body, fail) = stalling(bytes[..100].to_vec());
    let request = ann
        .patch(app.url(&format!("/api/uploads/{id}")))
        .header("Upload-Offset", 0)
        .body(body);
    let first = tokio::spawn(request.send());
    wait_for(&app, &ann, id, 100).await;

    let refused = send(&app, &ann, id, 100, bytes[100..].to_vec()).await;
    assert_eq!(refused, (409, json!({ "code": "upload_busy" })));

    fail.send(()).unwrap();
    assert!(first.await.unwrap().is_err());
    // Busy until the server has noticed.
    for _ in 0..500 {
        let (status, body) = send(&app, &ann, id, 100, bytes[100..200].to_vec()).await;
        if status == 200 {
            assert_eq!(body, json!({ "received": 200 }));
            let (status, item) = send(&app, &ann, id, 200, bytes[200..].to_vec()).await;
            assert_eq!(status, 201, "{item}");
            let stored = files_in(app.storage_dir());
            let stored = std::fs::read(app.storage_dir().join(&stored[0])).unwrap();
            assert!(stored == bytes);
            return;
        }
        assert_eq!(body["code"], "upload_busy");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the upload stayed busy");
}

#[sqlx::test(migrations = false)]
async fn size_and_name_are_checked_before_anything_is_sent(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let group = group(&app, &ann).await;
    let refused = start(&app, &ann, group, "a.wav", MAX + 1).await;
    assert_eq!(refused, (413, json!({ "code": "file_too_large" })));
    assert_eq!(start(&app, &ann, group, "a.wav", MAX).await.0, 201);
    let refused = start(&app, &ann, group, "a.wav", 0).await;
    assert_eq!(refused, (400, json!({ "code": "invalid_size" })));
    for name in ["", "  ", "music/", &"a".repeat(1001)] {
        let refused = start(&app, &ann, group, name, 1).await;
        assert_eq!(
            refused,
            (400, json!({ "code": "invalid_filename" })),
            "{name}"
        );
    }
}

#[sqlx::test(migrations = false)]
async fn odd_file_names_keep_their_title_and_never_name_a_path(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let group = group(&app, &ann).await;
    let bytes = flac();
    let long = "ü".repeat(300);
    for (name, artist, title) in [
        ("../Ünï 曲.flac", "", "Ünï 曲"),
        (r"C:\music\坂本龍一 – 戦場.FLAC", "坂本龍一", "戦場"),
        (&format!("{long}.flac"), "", long.as_str()),
        (".flac", "", ".flac"),
    ] {
        let (status, item) = upload(&app, &ann, group, name, &bytes).await;
        assert_eq!(status, 201, "{name}: {item}");
        assert_eq!(item["artist"], artist);
        assert_eq!(item["title"], title);
    }
    let stored = files_in(app.storage_dir());
    assert_eq!(stored.len(), 4);
    for path in stored {
        let parts: Vec<&str> = path.iter().map(|part| part.to_str().unwrap()).collect();
        assert!(matches!(parts[..], ["audio", id, "original"] if id.parse::<Uuid>().is_ok()));
    }
}

#[sqlx::test(migrations = false)]
async fn unreachable_storage_leaves_no_file_and_can_be_retried(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let group = group(&app, &ann).await;
    let bytes = flac();
    // A file where the folder belongs: nothing can be written below it.
    let in_the_way = app.storage_dir().join("audio");
    std::fs::write(&in_the_way, "").unwrap();

    let id = started(&app, &ann, group, "a.flac", bytes.len()).await;
    let failed = send(&app, &ann, id, 0, bytes.clone()).await;
    assert_eq!(failed, (503, json!({ "code": "storage_unavailable" })));
    for table in ["items", "files"] {
        assert_eq!(count(&app.db, table).await, 0, "{table}");
    }
    let processing = "(SELECT 1 FROM jobs WHERE kind = 'process_audio') AS processing";
    assert_eq!(count(&app.db, processing).await, 0);
    let all = json!({ "received": bytes.len() });
    assert_eq!(received(&app, &ann, id).await, (200, all));

    std::fs::remove_file(&in_the_way).unwrap();
    let (status, item) = send(&app, &ann, id, bytes.len(), Vec::new()).await;
    assert_eq!(status, 201, "{item}");
    assert_eq!(count(&app.db, "files").await, 1);
}

#[sqlx::test(migrations = false)]
async fn an_sftp_server_that_does_not_answer_is_503(pool: PgPool) {
    let app = TestApp::spawn_with(pool, |state| {
        // The discard port: no real box is ever contacted.
        let config = music_library::config::Storage {
            path: None,
            host: "127.0.0.1:9".into(),
            user: "x".into(),
            ssh_key_path: "/nonexistent".into(),
            max_connections: 6,
            cache_dir: "/nonexistent".into(),
            cache_max_gb: 1,
            max_upload_mb: 1,
        };
        state.storage = std::sync::Arc::new(Storage::sftp(&config).unwrap());
    })
    .await;
    let ann = app.member("ann@x.com").await;
    let group = group(&app, &ann).await;
    let failed = upload(&app, &ann, group, "a.flac", &flac()).await;
    assert_eq!(failed, (503, json!({ "code": "storage_unavailable" })));
    assert_eq!(count(&app.db, "files").await, 0);
    assert_eq!(count(&app.db, "uploads").await, 1);
    // What was written could not be removed either, so a job will.
    let (kind, payload): (String, Value) = sqlx::query_as("SELECT kind, payload FROM jobs")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(kind, "delete_file");
    let path = payload["path"].as_str().unwrap();
    let parts: Vec<&str> = path.split('/').collect();
    assert!(matches!(parts[..], ["audio", id, "original"] if id.parse::<Uuid>().is_ok()));
}

#[sqlx::test(migrations = false)]
async fn only_an_editor_may_upload_and_only_their_own(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let bob = app.member("bob@x.com").await;
    let eve = app.member("eve@x.com").await;
    let group = group(&app, &ann).await;
    let not_found = (404, json!({ "code": "not_found" }));
    let forbidden = (403, json!({ "code": "forbidden" }));

    assert_eq!(start(&app, &eve, group, "a.flac", 1).await, not_found);
    share(&app, group, "bob@x.com", "reader").await;
    assert_eq!(start(&app, &bob, group, "a.flac", 1).await, forbidden);
    share(&app, group, "bob@x.com", "editor").await;

    let bytes = flac();
    let id = started(&app, &bob, group, "a.flac", bytes.len()).await;
    // Not even the group's owner may touch another's upload.
    assert_eq!(received(&app, &ann, id).await, not_found);
    assert_eq!(send(&app, &ann, id, 0, bytes.clone()).await, not_found);

    let url = app.url(&format!("/api/uploads/{id}"));
    let foreign = bob
        .request(Method::PATCH, url)
        .header(ORIGIN, "https://evil.example")
        .header("Upload-Offset", 0)
        .body(bytes.clone());
    let refused = answer(foreign.send().await.unwrap()).await;
    assert_eq!(refused, (403, json!({ "code": "bad_origin" })));

    assert_eq!(send(&app, &bob, id, 0, bytes[..100].to_vec()).await.0, 200);
    share(&app, group, "bob@x.com", "reader").await;
    assert_eq!(received(&app, &bob, id).await, forbidden);
    assert_eq!(
        send(&app, &bob, id, 100, bytes[100..].to_vec()).await,
        forbidden
    );
    share(&app, group, "bob@x.com", "editor").await;
    sqlx::query("UPDATE groups SET deleted_at = now()")
        .execute(&app.db)
        .await
        .unwrap();
    assert_eq!(
        send(&app, &bob, id, 100, bytes[100..].to_vec()).await,
        not_found
    );
    assert_eq!(count(&app.db, "items").await, 0);
    assert_eq!(files_in(app.storage_dir()), Vec::<PathBuf>::new());
}

#[sqlx::test(migrations = false)]
async fn a_role_lost_while_the_last_chunk_arrives_stops_the_item(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let bob = app.member("bob@x.com").await;
    let group = group(&app, &ann).await;
    share(&app, group, "bob@x.com", "editor").await;
    let bytes = flac();
    let id = started(&app, &bob, group, "a.flac", bytes.len()).await;

    let (go, gone) = oneshot::channel::<()>();
    let (first, last) = (bytes[..100].to_vec(), bytes[100..].to_vec());
    let rest = stream::once(async move {
        gone.await.unwrap();
        Ok::<_, std::io::Error>(last)
    });
    let body = stream::iter([Ok(first)]).chain(rest);
    let request = bob
        .patch(app.url(&format!("/api/uploads/{id}")))
        .header("Upload-Offset", 0)
        .body(Body::wrap_stream(body));
    let sending = tokio::spawn(request.send());
    wait_for(&app, &bob, id, 100).await;
    share(&app, group, "bob@x.com", "reader").await;
    go.send(()).unwrap();

    let refused = answer(sending.await.unwrap().unwrap()).await;
    assert_eq!(refused, (403, json!({ "code": "forbidden" })));
    assert_eq!(count(&app.db, "items").await, 0);
    assert_eq!(files_in(app.storage_dir()), Vec::<PathBuf>::new());
}

#[sqlx::test(migrations = false)]
async fn the_purge_removes_expired_and_orphaned_partial_uploads(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let kept_in = group(&app, &ann).await;
    let gone_in = group(&app, &ann).await;
    let kept = started(&app, &ann, kept_in, "a.flac", 10).await;
    let expired = started(&app, &ann, kept_in, "b.flac", 10).await;
    let cascaded = started(&app, &ann, gone_in, "c.flac", 10).await;
    for id in [kept, expired, cascaded] {
        assert_eq!(send(&app, &ann, id, 0, "12345").await.0, 200);
    }
    sqlx::query("UPDATE uploads SET expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(expired)
        .execute(&app.db)
        .await
        .unwrap();
    sqlx::query("DELETE FROM groups WHERE id = $1")
        .bind(gone_in)
        .execute(&app.db)
        .await
        .unwrap();
    assert_eq!(received(&app, &ann, expired).await.0, 404);

    purge::uploads(&app.db, app.cache_dir()).await.unwrap();

    assert_eq!(count(&app.db, "uploads").await, 1);
    let left = files_in(app.cache_dir());
    assert_eq!(left, [Path::new("uploads").join(kept.to_string())]);
    // Nothing there yet is not an error.
    purge::uploads(&app.db, Path::new("/nonexistent"))
        .await
        .unwrap();
}
