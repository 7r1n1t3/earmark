//! Audio uploads, in as many chunks as the browser likes.
//!
//! A partial file lives on local disk under `storage.cache_dir/uploads`, named
//! by the upload's id. Its length is what has been received: the `received`
//! column only records it. When the file is complete it is checked, stored
//! under an id of the server's making and turned into an item.
//!
//! A chunk is streamed to disk as it arrives, so axum's body limit does not
//! apply; the declared size bounds it instead.

use std::{
    collections::HashSet,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json,
    body::Body,
    extract::State,
    http::{HeaderMap, StatusCode, header::CONTENT_LENGTH},
    response::{IntoResponse, Response},
};
use futures_util::StreamExt;
use lofty::{
    config::ParseOptions,
    file::{AudioFile, FileType},
    mpeg::{Layer, MpegFile},
    probe::Probe,
};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::types::Uuid;
use tokio::{io::AsyncWriteExt, task, time};

use crate::{
    api::items::{self, MAX_TEXT_CHARS},
    auth::AuthUser,
    error::{ApiJson, ApiPath, AppError},
    jobs::{Jobs, purge},
    perm::{self, Role},
    state::AppState,
};

/// The job that reads an uploaded file and converts it: `{"item_id": ...}`,
/// with the `title` and `artist` the file name gave, which tags may replace.
pub const PROCESS_JOB: &str = "process_audio";

/// The folder below the cache folder that holds partial files.
pub(crate) const DIR: &str = "uploads";

/// How long an upload is kept after its last chunk started.
const KEEP_HOURS: i32 = 24;

/// How long a chunk may send nothing before what has arrived is kept.
const IDLE: Duration = Duration::from_secs(60);

const MAX_FILENAME_CHARS: usize = 1000;

const NOT_FOUND: AppError = AppError(StatusCode::NOT_FOUND, "not_found");
const TOO_LARGE: AppError = AppError(StatusCode::PAYLOAD_TOO_LARGE, "file_too_large");

/// Where partial files go, how large they may be, and which are being written.
pub struct Uploads {
    dir: PathBuf,
    max_bytes: u64,
    busy: Mutex<HashSet<Uuid>>,
}

impl Uploads {
    pub fn new(cache_dir: &Path, max_upload_mb: u64) -> Uploads {
        Uploads {
            dir: cache_dir.join(DIR),
            max_bytes: max_upload_mb.saturating_mul(1024 * 1024),
            busy: Mutex::default(),
        }
    }

    /// Where the conversion of a file keeps its temporary files.
    pub fn work_dir(&self) -> PathBuf {
        self.dir.with_file_name("process")
    }

    fn partial(&self, id: Uuid) -> PathBuf {
        self.dir.join(id.to_string())
    }

    /// The only right to write to an upload's file, unless someone has it.
    fn lock(self: &Arc<Self>, id: Uuid) -> Option<Lock> {
        let free = self.busy().insert(id);
        free.then(|| Lock {
            uploads: self.clone(),
            id,
        })
    }

    fn busy(&self) -> std::sync::MutexGuard<'_, HashSet<Uuid>> {
        self.busy.lock().unwrap_or_else(|e| e.into_inner())
    }
}

struct Lock {
    uploads: Arc<Uploads>,
    id: Uuid,
}

impl Drop for Lock {
    fn drop(&mut self) {
        self.uploads.busy().remove(&self.id);
    }
}

fn local(error: io::Error) -> AppError {
    AppError::internal(&format!("upload file: {error}"))
}

#[derive(Deserialize)]
pub struct NewUpload {
    filename: String,
    size: u64,
}

/// Announces a file. Its bytes follow with [`patch`].
pub async fn create(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(group): ApiPath<Uuid>,
    ApiJson(body): ApiJson<NewUpload>,
) -> Result<Response, AppError> {
    perm::require(&state.db, user.id, group, Role::Editor).await?;
    let filename: String = body.filename.chars().filter(|c| !c.is_control()).collect();
    if filename.chars().count() > MAX_FILENAME_CHARS || base_name(&filename).is_empty() {
        return Err(AppError(StatusCode::BAD_REQUEST, "invalid_filename"));
    }
    if body.size > state.uploads.max_bytes {
        return Err(TOO_LARGE);
    }
    let size = i64::try_from(body.size).map_err(|_| TOO_LARGE)?;
    if size == 0 {
        return Err(AppError(StatusCode::BAD_REQUEST, "invalid_size"));
    }

    // The row comes first, so that the purge never takes the file for an orphan.
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO uploads (user_id, group_id, filename, size, expires_at)
         VALUES ($1, $2, $3, $4, now() + $5 * interval '1 hour') RETURNING id",
    )
    .bind(user.id)
    .bind(group)
    .bind(filename)
    .bind(size)
    .bind(KEEP_HOURS)
    .fetch_one(&state.db)
    .await?;
    tokio::fs::create_dir_all(&state.uploads.dir)
        .await
        .map_err(local)?;
    tokio::fs::File::create(state.uploads.partial(id))
        .await
        .map_err(local)?;
    Ok((StatusCode::CREATED, Json(json!({ "id": id }))).into_response())
}

#[derive(sqlx::FromRow)]
struct Upload {
    group_id: Uuid,
    filename: String,
    size: i64,
}

/// The upload, if it is the user's own and they may still add to its group.
async fn own(state: &AppState, user: Uuid, id: Uuid) -> Result<Upload, AppError> {
    let upload: Upload = sqlx::query_as(
        "SELECT group_id, filename, size FROM uploads
         WHERE id = $1 AND user_id = $2 AND expires_at > now()",
    )
    .bind(id)
    .bind(user)
    .fetch_optional(&state.db)
    .await?
    .ok_or(NOT_FOUND)?;
    perm::require(&state.db, user, upload.group_id, Role::Editor).await?;
    Ok(upload)
}

/// How much of the file has arrived.
async fn length(state: &AppState, id: Uuid) -> Result<u64, AppError> {
    match tokio::fs::metadata(state.uploads.partial(id)).await {
        Ok(file) => Ok(file.len()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(NOT_FOUND),
        Err(e) => Err(local(e)),
    }
}

/// Where to carry on.
pub async fn get(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Response, AppError> {
    own(&state, user.id, id).await?;
    let received = length(&state, id).await?;
    Ok(Json(json!({ "received": received })).into_response())
}

/// Appends the body at `Upload-Offset`. The chunk that completes the file, or
/// an empty one after storing it failed, answers with the new item.
pub async fn patch(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(id): ApiPath<Uuid>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, AppError> {
    let number = |name: &str| -> Option<u64> { headers.get(name)?.to_str().ok()?.parse().ok() };
    let offset = number("upload-offset").ok_or(AppError(StatusCode::BAD_REQUEST, "bad_request"))?;
    let announced = number(CONTENT_LENGTH.as_str());
    own(&state, user.id, id).await?;
    let Some(lock) = state.uploads.lock(id) else {
        return Err(AppError(StatusCode::CONFLICT, "upload_busy"));
    };
    // A task of its own: if the client goes, the file is still written to the
    // end of what arrived, and a finished one is still stored, under the lock.
    let work = task::spawn(async move {
        let _lock = lock;
        receive(&state, user.id, id, offset, announced, body).await
    });
    work.await
        .map_err(|_| AppError::internal("upload task failed"))?
}

async fn receive(
    state: &AppState,
    user: Uuid,
    id: Uuid,
    offset: u64,
    announced: Option<u64>,
    body: Body,
) -> Result<Response, AppError> {
    // Read again under the lock: it may just have been finished. The new
    // expiry keeps the purge away while the chunk arrives.
    let upload: Upload = sqlx::query_as(
        "UPDATE uploads SET expires_at = now() + $3 * interval '1 hour'
         WHERE id = $1 AND user_id = $2 RETURNING group_id, filename, size",
    )
    .bind(id)
    .bind(user)
    .bind(KEEP_HOURS)
    .fetch_optional(&state.db)
    .await?
    .ok_or(NOT_FOUND)?;
    let size = upload.size as u64;
    let start = length(state, id).await?;
    if offset != start {
        let body = json!({ "code": "offset_mismatch", "received": start });
        return Ok((StatusCode::CONFLICT, Json(body)).into_response());
    }
    if announced.is_some_and(|more| more > size.saturating_sub(start)) {
        return Err(TOO_LARGE);
    }

    let received = append(&state.uploads.partial(id), start, size, body).await?;
    sqlx::query("UPDATE uploads SET received = $2 WHERE id = $1")
        .bind(id)
        .bind(received as i64)
        .execute(&state.db)
        .await?;
    if received < size {
        return Ok(Json(json!({ "received": received })).into_response());
    }
    finish(state, user, id, upload).await
}

/// Writes the body after the `start` bytes already there, and returns the new
/// length. A connection that breaks off keeps what it sent; a body that goes
/// past `size` is dropped whole.
async fn append(path: &Path, start: u64, size: u64, body: Body) -> Result<u64, AppError> {
    let mut file = tokio::fs::OpenOptions::new()
        .append(true)
        .open(path)
        .await
        .map_err(local)?;
    let mut chunks = body.into_data_stream();
    let mut length = start;
    while let Ok(Some(Ok(chunk))) = time::timeout(IDLE, chunks.next()).await {
        if chunk.len() as u64 > size - length {
            file.flush().await.map_err(local)?;
            file.set_len(start).await.map_err(local)?;
            return Err(TOO_LARGE);
        }
        file.write_all(&chunk).await.map_err(local)?;
        length += chunk.len() as u64;
    }
    // Before the lock goes: tokio writes in the background.
    file.flush().await.map_err(local)?;
    Ok(length)
}

/// What the content of a file showed it to be.
struct Audio {
    kind: &'static str,
    mime: &'static str,
}

/// MP3, FLAC or WAV, if the start of the content parses as one of them.
fn parse(file: &mut (impl Read + io::Seek)) -> Option<Audio> {
    let probe = Probe::new(io::BufReader::new(&mut *file));
    let found = probe.guess_file_type().ok()?.file_type()?;
    io::Seek::rewind(file).ok()?;
    let options = ParseOptions::new().read_tags(false);
    let (kind, mime) = match found {
        FileType::Mpeg => {
            let mpeg = MpegFile::read_from(&mut io::BufReader::new(file), options).ok()?;
            if *mpeg.properties().layer() != Layer::Layer3 {
                return None;
            }
            ("MP3", "audio/mpeg")
        }
        FileType::Flac | FileType::Wav => {
            let reader = Probe::with_file_type(io::BufReader::new(file), found);
            reader.options(options).read().ok()?;
            match found {
                FileType::Flac => ("FLAC", "audio/flac"),
                _ => ("WAV", "audio/wav"),
            }
        }
        _ => return None,
    };
    Some(Audio { kind, mime })
}

/// Notes a failed read, which the parser does not tell from bad content.
struct Watched<R> {
    file: R,
    failed: Option<io::ErrorKind>,
}

impl<R: Read> Read for Watched<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.file.read(buffer);
        if let Err(e) = &read
            && e.kind() != io::ErrorKind::Interrupted
        {
            self.failed = Some(e.kind());
        }
        read
    }
}

impl<R: io::Seek> io::Seek for Watched<R> {
    fn seek(&mut self, to: io::SeekFrom) -> io::Result<u64> {
        self.file.seek(to)
    }
}

/// What [`parse`] finds, or the error that kept it from reading the file.
fn identify(file: impl Read + io::Seek) -> io::Result<Option<Audio>> {
    let mut file = Watched { file, failed: None };
    match (parse(&mut file), file.failed) {
        (None, Some(error)) => Err(error.into()),
        (found, _) => Ok(found),
    }
}

/// What the file is, and the SHA-256 of it.
async fn inspect(path: PathBuf) -> Result<Option<(Audio, Vec<u8>)>, AppError> {
    let read = task::spawn_blocking(move || -> io::Result<_> {
        let mut file = File::open(path)?;
        let Some(audio) = identify(&mut file)? else {
            return Ok(None);
        };
        io::Seek::rewind(&mut file)?;
        let mut hash = Sha256::new();
        io::copy(&mut file, &mut hash)?;
        Ok(Some((audio, hash.finalize().to_vec())))
    });
    match read.await {
        Ok(found) => found.map_err(local),
        // The parser gave up on the content.
        Err(e) if e.is_panic() => Ok(None),
        Err(_) => Err(AppError::internal("upload check cancelled")),
    }
}

/// Stores the complete file and makes its item. If this fails the upload stays
/// as it is, to be tried again, unless the content is not audio.
async fn finish(
    state: &AppState,
    user: Uuid,
    id: Uuid,
    upload: Upload,
) -> Result<Response, AppError> {
    // The chunk may have taken long.
    perm::require(&state.db, user, upload.group_id, Role::Editor).await?;
    let partial = state.uploads.partial(id);
    let Some((audio, sha256)) = inspect(partial.clone()).await? else {
        sqlx::query("DELETE FROM uploads WHERE id = $1")
            .bind(id)
            .execute(&state.db)
            .await?;
        tokio::fs::remove_file(&partial).await.map_err(local)?;
        return Err(AppError(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_audio",
        ));
    };

    let file = Uuid::new_v4();
    let path = format!("audio/{file}/original");
    if let Err(error) = state.storage.put(&path, &partial).await {
        // `put` tries only once to remove what it wrote, which fails too if
        // the connection is what broke.
        discard(state, &path).await;
        return Err(error.into());
    }
    let item = match record(state, user, id, &upload, file, &path, &audio, &sha256).await {
        Ok(item) => item,
        Err(Failed::Nothing(error)) => {
            discard(state, &path).await;
            return Err(error);
        }
        // The rows may exist, so the file has to stay.
        Err(Failed::Unknown(error)) => {
            eprintln!("upload not confirmed, check whether {path} is in use");
            return Err(error.into());
        }
    };
    // The purge removes it if this does not.
    let _ = tokio::fs::remove_file(&partial).await;
    Ok((StatusCode::CREATED, items::view(&state.db, item).await?).into_response())
}

/// Whether anything can have been saved when saving failed.
enum Failed {
    Nothing(AppError),
    /// The commit itself failed.
    Unknown(sqlx::Error),
}

impl<E: Into<AppError>> From<E> for Failed {
    fn from(error: E) -> Failed {
        Failed::Nothing(error.into())
    }
}

/// The item, its file and its job, all or none, in place of the upload.
#[allow(clippy::too_many_arguments)]
async fn record(
    state: &AppState,
    user: Uuid,
    id: Uuid,
    upload: &Upload,
    file: Uuid,
    path: &str,
    audio: &Audio,
    sha256: &[u8],
) -> Result<Uuid, Failed> {
    let mut tx = state.db.begin().await?;
    // Again: storing may have taken long.
    perm::require(&mut *tx, user, upload.group_id, Role::Editor).await?;
    let ours = sqlx::query("DELETE FROM uploads WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    if ours.rows_affected() == 0 {
        return Err(Failed::Nothing(NOT_FOUND));
    }
    let (artist, title) = artist_and_title(&upload.filename);
    let item: Uuid = sqlx::query_scalar(
        "INSERT INTO items (group_id, added_by, kind, type, title, artist)
         VALUES ($1, $2, 'file', $3, $4, $5) RETURNING id",
    )
    .bind(upload.group_id)
    .bind(user)
    .bind(audio.kind)
    .bind(&title)
    .bind(&artist)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO files (id, item_id, variant, path, bytes, sha256, mime)
         VALUES ($1, $2, 'original', $3, $4, $5, $6)",
    )
    .bind(file)
    .bind(item)
    .bind(path)
    .bind(upload.size)
    .bind(sha256)
    .bind(audio.mime)
    .execute(&mut *tx)
    .await?;
    let job = json!({ "item_id": item, "title": title, "artist": artist });
    Jobs::enqueue(&mut *tx, PROCESS_JOB, job).await?;
    tx.commit().await.map_err(Failed::Unknown)?;
    Ok(item)
}

/// Removes what may be stored for a file without a row, now or else by a job.
async fn discard(state: &AppState, path: &str) {
    if state.storage.delete(path).await.is_err() {
        let job = Jobs::enqueue(&state.db, purge::JOB, json!({ "path": path })).await;
        if job.is_err() {
            eprintln!("left behind in storage: {path}");
        }
    }
}

/// The file's name without any folders.
fn base_name(filename: &str) -> &str {
    filename
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .trim()
}

/// Artist and title from a name such as `Artist - Title.flac`, as the prototype
/// reads it. Without the dash the whole name is the title.
fn artist_and_title(filename: &str) -> (String, String) {
    let name = base_name(filename);
    let stem = [".mp3", ".flac", ".wav"]
        .iter()
        .find_map(|extension| {
            let end = name.len().checked_sub(extension.len())?;
            let found = name.get(end..)?.eq_ignore_ascii_case(extension);
            found.then(|| &name[..end])
        })
        .unwrap_or(name);
    let split = stem.match_indices(['-', '–']).find_map(|(at, dash)| {
        let (before, after) = (&stem[..at], &stem[at + dash.len()..]);
        let spaced =
            before.ends_with(char::is_whitespace) && after.starts_with(char::is_whitespace);
        let (before, after) = (before.trim(), after.trim());
        (spaced && !before.is_empty() && !after.is_empty()).then_some((before, after))
    });
    let (artist, title) = split.unwrap_or(("", stem.trim()));
    // A file called only `.flac` still needs a title.
    let title = if title.is_empty() { name } else { title };
    let cut = |text: &str| {
        let text: String = text.chars().take(MAX_TEXT_CHARS).collect();
        text.trim_end().to_owned()
    };
    (cut(artist), cut(title))
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Read, Seek, SeekFrom};

    use super::{artist_and_title, identify};

    #[test]
    fn artist_and_title_come_from_the_file_name() {
        let cases = [
            ("Artist - Title.mp3", "Artist", "Title"),
            ("Jay-Z - 99 Problems.MP3", "Jay-Z", "99 Problems"),
            ("A - B - C.wav", "A", "B - C"),
            ("Just-a-title.flac", "", "Just-a-title"),
            (" - Title.flac", "", "- Title"),
            ("notes.txt", "", "notes.txt"),
            ("曲", "", "曲"),
        ];
        for (name, artist, title) in cases {
            assert_eq!(
                artist_and_title(name),
                (artist.to_owned(), title.to_owned()),
                "{name}"
            );
        }
    }

    /// A file on a disk that has gone bad.
    struct Broken;

    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("disk"))
        }
    }

    impl Seek for Broken {
        fn seek(&mut self, _: SeekFrom) -> std::io::Result<u64> {
            Ok(0)
        }
    }

    #[test]
    fn a_read_error_is_not_mistaken_for_content_that_is_not_audio() {
        assert!(identify(Broken).is_err());
        for content in [&b"not audio"[..], b"", b"fLaC", b"RIFF\x24\0\0\0WAVEfmt "] {
            let found = identify(Cursor::new(content)).expect("nothing failed to be read");
            assert!(found.is_none(), "{content:?}");
        }
    }
}
