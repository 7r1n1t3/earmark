//! Reading and converting uploaded audio. The fixtures are made with ffmpeg,
//! which the job itself needs too.

mod common;

use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

use common::TestApp;
use music_library::{config, storage::Storage};
use reqwest::Client;
use serde_json::{Value, json};
use sqlx::{PgPool, types::Uuid};

/// What ffmpeg makes of these arguments, in a file with this extension.
fn audio(extension: &str, args: &[&str]) -> Vec<u8> {
    let name = format!("{}.{extension}", Uuid::new_v4());
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let status = Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i"])
        .args(args)
        .arg(&path)
        .status()
        .expect("ffmpeg");
    assert!(status.success());
    let bytes = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    bytes
}

/// A second of a tone.
const TONE: &str = "sine=duration=1";

/// Uploads the file as `name` to a new group of `ann@x.com`, and returns the
/// item's id.
async fn upload(app: &TestApp, name: &str, bytes: &[u8]) -> Uuid {
    let ann = app.member("ann@x.com").await;
    upload_as(app, &ann, name, bytes).await
}

async fn upload_as(app: &TestApp, ann: &Client, name: &str, bytes: &[u8]) -> Uuid {
    let response = app.post(ann, "/api/groups", json!({ "name": "g" })).await;
    let group: Value = response.json().await.unwrap();
    let path = format!("/api/groups/{}/uploads", group["id"].as_str().unwrap());
    let body = json!({ "filename": name, "size": bytes.len() });
    let response = app.post(ann, &path, body).await;
    let upload: Value = response.json().await.unwrap();
    let url = app.url(&format!("/api/uploads/{}", upload["id"].as_str().unwrap()));
    let response = ann
        .patch(url)
        .header("Upload-Offset", 0)
        .body(bytes.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 201);
    let item: Value = response.json().await.unwrap();
    item["id"].as_str().unwrap().parse().unwrap()
}

#[derive(sqlx::FromRow)]
struct FileRow {
    variant: String,
    path: String,
    bytes: i64,
    sha256: Vec<u8>,
    mime: String,
    duration: Option<f64>,
    peaks: Option<Vec<f32>>,
    status: String,
}

/// The item's files, the original last.
async fn files(db: &PgPool, item: Uuid) -> Vec<FileRow> {
    sqlx::query_as(
        "SELECT variant, path, bytes, sha256, mime, duration, peaks, status
         FROM files WHERE item_id = $1 ORDER BY variant",
    )
    .bind(item)
    .fetch_all(db)
    .await
    .unwrap()
}

async fn original(db: &PgPool, item: Uuid) -> FileRow {
    files(db, item).await.pop().expect("the original")
}

/// Kind, minutes until it is due, and attempts that count.
async fn jobs(db: &PgPool) -> Vec<(String, i64, i32)> {
    sqlx::query_as(
        "SELECT kind, round(extract(epoch FROM run_after - now()) / 60)::bigint, attempts
         FROM jobs ORDER BY kind",
    )
    .fetch_all(db)
    .await
    .unwrap()
}

async fn make_due(db: &PgPool) {
    sqlx::query("UPDATE jobs SET run_after = now()")
        .execute(db)
        .await
        .unwrap();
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
    found.sort();
    found
}

async fn title_and_artist(db: &PgPool, item: Uuid) -> (String, String, Option<i32>) {
    sqlx::query_as("SELECT title, artist, year FROM items WHERE id = $1")
        .bind(item)
        .fetch_one(db)
        .await
        .unwrap()
}

/// Temporary files of the job, and folders, are gone.
fn assert_no_scratch(app: &TestApp) {
    let left = std::fs::read_dir(app.cache_dir().join("process"))
        .map(|entries| entries.count())
        .unwrap_or(0);
    assert_eq!(left, 0);
}

#[sqlx::test(migrations = false)]
async fn a_wav_gets_an_mp3_and_600_peaks(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    // Quiet for 15 seconds, then four times as loud.
    let tone = "aevalsrc='if(lt(t,15),0.2,0.8)*sin(2*PI*440*t)':d=30";
    let bytes = audio("wav", &[tone]);
    let item = upload(&app, "Ann - Ramp.wav", &bytes).await;

    assert_eq!(app.audio.run_due().await.unwrap(), 1);

    let files = files(&app.db, item).await;
    let [mp3, original] = files.as_slice() else {
        panic!("{} files", files.len());
    };
    assert_eq!(
        (original.variant.as_str(), mp3.variant.as_str()),
        ("original", "mp3")
    );
    assert_eq!(
        (original.status.as_str(), mp3.status.as_str()),
        ("ready", "ready")
    );
    assert_eq!(mp3.mime, "audio/mpeg");
    assert!((original.duration.unwrap() - 30.0).abs() < 0.01);

    let peaks = original.peaks.as_ref().unwrap();
    assert_eq!(peaks.len(), 600);
    assert_eq!(peaks.iter().copied().fold(0.0, f32::max), 1.0);
    assert!(
        peaks[..298].iter().all(|p| (0.2..0.3).contains(p)),
        "{peaks:?}"
    );
    assert!(peaks[302..].iter().all(|p| *p > 0.95), "{peaks:?}");

    let stored = std::fs::read(app.storage_dir().join(&mp3.path)).unwrap();
    assert_eq!(stored.len() as i64, mp3.bytes);
    assert_eq!(mp3.sha256, sha256(&stored));
    assert_ne!(mp3.path, original.path);
    assert_eq!(files_in(app.storage_dir()).len(), 2);
    assert_eq!(jobs(&app.db).await, []);
    assert_no_scratch(&app);
}

fn sha256(bytes: &[u8]) -> Vec<u8> {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).to_vec()
}

#[sqlx::test(migrations = false)]
async fn a_flac_with_surround_sound_and_a_high_rate_gets_an_mp3(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let noise = "anoisesrc=duration=1:sample_rate=96000";
    let bytes = audio("flac", &[noise, "-ac", "6"]);
    let item = upload(&app, "surround.flac", &bytes).await;

    app.audio.run_due().await.unwrap();

    assert_eq!(files(&app.db, item).await.len(), 2);
    assert_eq!(original(&app.db, item).await.status, "ready");
}

/// An ID3v1 tag after the frames is common, and not damage.
#[sqlx::test(migrations = false)]
async fn a_flac_with_bytes_after_its_audio_is_ready(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let mut bytes = audio("flac", &[TONE]);
    bytes.extend_from_slice(b"TAG");
    bytes.extend_from_slice(&[0; 125]);
    let item = upload(&app, "old.flac", &bytes).await;

    app.audio.run_due().await.unwrap();

    assert_eq!(original(&app.db, item).await.status, "ready");
}

#[sqlx::test(migrations = false)]
async fn an_mp3_is_not_converted_again(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let bytes = audio("mp3", &[TONE, "-c:a", "libmp3lame"]);
    let item = upload(&app, "tone.mp3", &bytes).await;

    app.audio.run_due().await.unwrap();

    let files = files(&app.db, item).await;
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].variant, "original");
    assert_eq!(files[0].status, "ready");
    assert_eq!(files[0].peaks.as_ref().unwrap().len(), 600);
    assert!((files[0].duration.unwrap() - 1.0).abs() < 0.1);
    assert_eq!(files_in(app.storage_dir()).len(), 1);
}

#[sqlx::test(migrations = false)]
async fn silence_gives_peaks_of_zero(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let bytes = audio("wav", &["anullsrc=duration=1"]);
    let item = upload(&app, "silence.wav", &bytes).await;

    app.audio.run_due().await.unwrap();

    let file = original(&app.db, item).await;
    assert_eq!(file.status, "ready");
    assert_eq!(file.peaks.unwrap(), vec![0.0; 600]);
}

#[sqlx::test(migrations = false)]
async fn a_truncated_flac_ends_failed_and_keeps_its_original(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let bytes = audio("flac", &[TONE]);
    let half = &bytes[..bytes.len() / 2];
    let item = upload(&app, "half.flac", half).await;

    for (minutes, attempts) in [(1, 1), (5, 2), (30, 3)] {
        app.audio.run_due().await.unwrap();
        assert_eq!(original(&app.db, item).await.status, "preparing");
        let waiting = [("process_audio".to_owned(), minutes, attempts)];
        assert_eq!(jobs(&app.db).await, waiting);
        make_due(&app.db).await;
    }
    app.audio.run_due().await.unwrap();

    let file = original(&app.db, item).await;
    assert_eq!(file.status, "failed");
    assert_eq!(files(&app.db, item).await.len(), 1);
    assert_eq!(
        std::fs::read(app.storage_dir().join(&file.path)).unwrap(),
        half
    );
    assert_eq!(jobs(&app.db).await, []);
    assert_no_scratch(&app);
}

/// A queue whose processes died must not leave the file preparing for ever.
#[sqlx::test(migrations = false)]
async fn a_job_that_never_finishes_ends_failed(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let item = upload(&app, "tone.wav", &audio("wav", &[TONE])).await;
    sqlx::query("UPDATE jobs SET locked_at = now() - interval '6 minutes', attempts = 4")
        .execute(&app.db)
        .await
        .unwrap();

    app.audio.run_due().await.unwrap();

    assert_eq!(original(&app.db, item).await.status, "failed");
    assert_eq!(jobs(&app.db).await, []);
}

/// An item with a stored file, on a box that does not answer.
async fn on_a_dead_box(pool: PgPool) -> (TestApp, Uuid) {
    let key = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("key-{}", Uuid::new_v4()));
    std::fs::write(&key, "not a key").unwrap();
    let storage = Storage::sftp(&config::Storage {
        path: None,
        host: "127.0.0.1:9".to_owned(),
        user: "nobody".to_owned(),
        ssh_key_path: key,
        max_connections: 6,
        cache_dir: PathBuf::new(),
        max_upload_mb: 500,
        cache_max_gb: 1,
    })
    .unwrap();
    let app = TestApp::spawn_with(pool, |state| state.storage = Arc::new(storage)).await;

    let user = app.user("ann@x.com").await;
    let group: Uuid =
        sqlx::query_scalar("INSERT INTO groups (owner_id, name) VALUES ($1, 'g') RETURNING id")
            .bind(user)
            .fetch_one(&app.db)
            .await
            .unwrap();
    let item: Uuid = sqlx::query_scalar(
        "INSERT INTO items (group_id, added_by, kind, type, title)
         VALUES ($1, $2, 'file', 'MP3', 't') RETURNING id",
    )
    .bind(group)
    .bind(user)
    .fetch_one(&app.db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO files (item_id, variant, path, bytes, sha256, mime)
         VALUES ($1, 'original', 'audio/x/original', 10, sha256('x'), 'audio/mpeg')",
    )
    .bind(item)
    .execute(&app.db)
    .await
    .unwrap();
    (app, item)
}

async fn enqueue(db: &PgPool, kind: &str, payload: Value) {
    music_library::jobs::Jobs::enqueue(db, kind, payload)
        .await
        .unwrap();
}

#[sqlx::test(migrations = false)]
async fn an_outage_is_retried_every_30_minutes_for_48_hours(pool: PgPool) {
    let (app, item) = on_a_dead_box(pool).await;
    enqueue(&app.db, "process_audio", json!({ "item_id": item })).await;
    enqueue(
        &app.db,
        "delete_file",
        json!({ "path": "audio/y/original" }),
    )
    .await;
    let waiting = [
        ("delete_file".to_owned(), 30, 0),
        ("process_audio".to_owned(), 30, 0),
    ];

    // Far more often than other failures may happen.
    for _ in 0..6 {
        make_due(&app.db).await;
        app.audio.run_due().await.unwrap();
        app.deletions.run_due().await.unwrap();
        assert_eq!(jobs(&app.db).await, waiting);
    }
    sqlx::query("UPDATE jobs SET unavailable_since = now() - interval '47 hours'")
        .execute(&app.db)
        .await
        .unwrap();
    make_due(&app.db).await;
    app.audio.run_due().await.unwrap();
    app.deletions.run_due().await.unwrap();
    assert_eq!(jobs(&app.db).await, waiting);
    assert_eq!(original(&app.db, item).await.status, "preparing");

    sqlx::query("UPDATE jobs SET unavailable_since = now() - interval '49 hours'")
        .execute(&app.db)
        .await
        .unwrap();
    make_due(&app.db).await;
    app.audio.run_due().await.unwrap();
    app.deletions.run_due().await.unwrap();
    assert_eq!(jobs(&app.db).await, []);
    assert_eq!(original(&app.db, item).await.status, "failed");
}

#[sqlx::test(migrations = false)]
async fn an_mp3_that_cannot_be_stored_leaves_no_row_and_is_tried_again(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let item = upload(&app, "tone.wav", &audio("wav", &[TONE])).await;
    let folder = app.storage_dir().join("audio");
    let mode = |mode| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode));
    // The original can be read; no new folder can be made.
    mode(0o500).unwrap();

    app.audio.run_due().await.unwrap();
    mode(0o700).unwrap();

    assert_eq!(files(&app.db, item).await.len(), 1);
    assert_eq!(original(&app.db, item).await.status, "preparing");
    // The removal of what may have been written is queued, and due.
    assert_eq!(
        jobs(&app.db).await,
        [
            ("delete_file".to_owned(), 0, 0),
            ("process_audio".to_owned(), 30, 0),
        ]
    );
    make_due(&app.db).await;
    app.deletions.run_due().await.unwrap();
    app.audio.run_due().await.unwrap();
    assert_eq!(original(&app.db, item).await.status, "ready");
    assert_eq!(files_in(app.storage_dir()).len(), 2);
    assert_eq!(jobs(&app.db).await, []);
}

#[sqlx::test(migrations = false)]
async fn an_item_purged_while_it_is_converted_leaves_no_mp3(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let item = upload(&app, "tone.wav", &audio("wav", &[TONE])).await;
    // The job queues the removal of the MP3 just before storing it: a purge
    // at that moment is the latest it can happen.
    for statement in [
        "CREATE FUNCTION purge() RETURNS trigger LANGUAGE plpgsql AS
         'BEGIN DELETE FROM items; RETURN NEW; END'",
        "CREATE TRIGGER purge AFTER INSERT ON jobs
         FOR EACH ROW WHEN (NEW.kind = 'delete_file') EXECUTE FUNCTION purge()",
    ] {
        sqlx::query(statement).execute(&app.db).await.unwrap();
    }

    app.audio.run_due().await.unwrap();
    assert_eq!(files(&app.db, item).await.len(), 0);
    assert_eq!(jobs(&app.db).await, [("delete_file".to_owned(), 0, 0)]);
    app.deletions.run_due().await.unwrap();

    // Only the original, which the real purge queues itself.
    let left = files_in(app.storage_dir());
    assert_eq!(left.len(), 1, "{left:?}");
    assert!(left[0].ends_with("original"));
    assert_no_scratch(&app);
}

#[sqlx::test(migrations = false)]
async fn running_the_job_twice_changes_nothing(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let item = upload(&app, "tone.wav", &audio("wav", &[TONE])).await;
    app.audio.run_due().await.unwrap();
    let stored = files_in(app.storage_dir());

    enqueue(&app.db, "process_audio", json!({ "item_id": item })).await;
    assert_eq!(app.audio.run_due().await.unwrap(), 1);

    assert_eq!(files_in(app.storage_dir()), stored);
    assert_eq!(files(&app.db, item).await.len(), 2);
    assert_eq!(jobs(&app.db).await, []);
}

fn tagged(extension: &str) -> Vec<u8> {
    let tags = [
        "-metadata",
        "title=Blue in Green",
        "-metadata",
        "artist=Miles Davis",
        "-metadata",
        "date=1959-08-17",
    ];
    audio(extension, &[&[TONE], tags.as_slice()].concat())
}

#[sqlx::test(migrations = false)]
async fn tags_replace_what_came_from_the_file_name(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let item = upload(&app, "md - big.flac", &tagged("flac")).await;

    app.audio.run_due().await.unwrap();

    assert_eq!(
        title_and_artist(&app.db, item).await,
        ("Blue in Green".into(), "Miles Davis".into(), Some(1959))
    );
}

#[sqlx::test(migrations = false)]
async fn tags_leave_what_the_user_changed(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let item = upload(&app, "md - big.mp3", &tagged("mp3")).await;
    sqlx::query("UPDATE items SET title = 'Mine', year = 2000 WHERE id = $1")
        .bind(item)
        .execute(&app.db)
        .await
        .unwrap();

    app.audio.run_due().await.unwrap();

    assert_eq!(
        title_and_artist(&app.db, item).await,
        ("Mine".into(), "Miles Davis".into(), Some(2000))
    );
}

/// What the screens need to draw the item: its state, length and waveform.
#[sqlx::test(migrations = false)]
async fn a_file_item_tells_its_state_length_and_waveform(pool: PgPool) {
    let app = TestApp::spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let item = upload_as(&app, &ann, "tone.wav", &audio("wav", &[TONE])).await;
    let group: Uuid = sqlx::query_scalar("SELECT group_id FROM items WHERE id = $1")
        .bind(item)
        .fetch_one(&app.db)
        .await
        .unwrap();
    let listed = async || -> Value {
        let url = app.url(&format!("/api/groups/{group}/items"));
        let items: Value = ann.get(url).send().await.unwrap().json().await.unwrap();
        items[0]["file"].clone()
    };

    let preparing = json!({ "status": "preparing", "duration": null, "peaks": null });
    assert_eq!(listed().await, preparing);

    app.audio.run_due().await.unwrap();

    let file = listed().await;
    assert_eq!(file["status"], "ready");
    assert!((file["duration"].as_f64().unwrap() - 1.0).abs() < 0.01);
    assert_eq!(file["peaks"].as_array().unwrap().len(), 600);
}
