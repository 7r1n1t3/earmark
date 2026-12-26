//! Playing a file item. Permission is checked on every request, ranges too.
//!
//! A cached file is served from disk. Any other comes straight from storage,
//! a chunk at a time, so that seeking does not wait for a download, while the
//! whole file is put in the cache on the side.

use std::{io, io::SeekFrom, ops::Range};

use axum::{
    body::Body,
    extract::{Query, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::{StreamExt, stream};
use serde::Deserialize;
use sqlx::types::Uuid;
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncSeekExt},
};

use crate::{
    auth::AuthUser,
    cache::Source,
    error::{ApiPath, AppError},
    perm,
    state::AppState,
    storage::ByteStream,
};

/// How much of a cached file is read at a time.
const CHUNK: usize = 64 * 1024;

const NOT_FOUND: AppError = AppError(StatusCode::NOT_FOUND, "not_found");
const NOT_PLAYABLE: AppError = AppError(StatusCode::NOT_FOUND, "not_playable");

#[derive(Deserialize)]
pub struct Wanted {
    /// `mp3` or `original`; the user's own setting if left out.
    format: Option<String>,
}

#[derive(sqlx::FromRow)]
struct Stored {
    id: Uuid,
    path: String,
    bytes: i64,
    sha256: Vec<u8>,
    mime: String,
}

/// The MP3 if it is wanted and made, else the original.
async fn find(state: &AppState, user: Uuid, item: Uuid, format: &str) -> Result<Stored, AppError> {
    let (group, kind, trashed): (Uuid, String, bool) =
        sqlx::query_as("SELECT group_id, kind, deleted_at IS NOT NULL FROM items WHERE id = $1")
            .bind(item)
            .fetch_optional(&state.db)
            .await?
            .ok_or(NOT_FOUND)?;
    if perm::role_on(&state.db, user, group).await?.is_none() || trashed {
        return Err(NOT_FOUND);
    }
    if kind != "file" {
        return Err(NOT_PLAYABLE);
    }
    sqlx::query_as(
        "SELECT id, path, bytes, sha256, mime FROM files
         WHERE item_id = $1
           AND (variant = 'original' OR variant = $2 AND status = 'ready')
         ORDER BY variant = $2 DESC
         LIMIT 1",
    )
    .bind(item)
    .bind(format)
    .fetch_optional(&state.db)
    .await?
    .ok_or(NOT_PLAYABLE)
}

#[derive(Debug, PartialEq)]
enum Asked {
    Whole,
    Part(Range<u64>),
    Unsatisfiable,
}

/// What a `Range` header asks of `size` bytes (RFC 9110 section 14). Only a
/// single range is served; anything else is ignored.
fn parse_range(value: &str, size: u64) -> Asked {
    fn number(text: &str) -> Option<u64> {
        let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
        // Too large a number is still a number.
        digits.then(|| text.parse().unwrap_or(u64::MAX))
    }
    let spec = value.split_once('=').and_then(|(unit, spec)| {
        let spec = unit.eq_ignore_ascii_case("bytes").then_some(spec)?;
        spec.trim().split_once('-')
    });
    let range = match spec {
        // The last so many bytes.
        Some(("", suffix)) => match number(suffix) {
            Some(suffix) => size - suffix.min(size)..size,
            None => return Asked::Whole,
        },
        Some((first, last)) => {
            let last = match last {
                "" => Some(u64::MAX),
                last => number(last),
            };
            match (number(first), last) {
                (Some(first), Some(last)) if first <= last => {
                    first..last.saturating_add(1).min(size)
                }
                _ => return Asked::Whole,
            }
        }
        None => return Asked::Whole,
    };
    if range.start < range.end {
        Asked::Part(range)
    } else {
        Asked::Unsatisfiable
    }
}

/// The bytes of `range` from a cached file.
async fn from_disk(mut file: File, range: Range<u64>) -> io::Result<ByteStream> {
    file.seek(SeekFrom::Start(range.start)).await?;
    let left = range.end - range.start;
    let chunks = stream::try_unfold((file.take(left), left), |(mut file, left)| async move {
        if left == 0 {
            return Ok(None);
        }
        let mut chunk = vec![0; CHUNK.min(left as usize)];
        let read = file.read(&mut chunk).await?;
        if read == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        chunk.truncate(read);
        Ok(Some((chunk.into(), (file, left - read as u64))))
    });
    Ok(chunks.boxed())
}

async fn bytes(state: &AppState, file: Stored, range: Range<u64>) -> Result<Body, AppError> {
    if range.is_empty() {
        return Ok(Body::empty());
    }
    let size = file.bytes as u64;
    if let Some(cached) = state.cache.open(file.id, size).await {
        let chunks = from_disk(cached, range).await;
        let chunks = chunks.map_err(|e| AppError::internal(&format!("cached file: {e}")))?;
        return Ok(Body::from_stream(chunks));
    }
    // Fails here if the storage cannot be reached.
    let chunks = state.storage.read(&file.path, range).await?;
    let (cache, storage) = (state.cache.clone(), state.storage.clone());
    let source = Source {
        id: file.id,
        path: file.path,
        size,
        sha256: file.sha256,
    };
    tokio::spawn(async move { cache.fill(&storage, &source).await });
    Ok(Body::from_stream(chunks))
}

pub async fn get(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(item): ApiPath<Uuid>,
    Query(wanted): Query<Wanted>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let format = wanted.format.unwrap_or(user.stream_format);
    if !["mp3", "original"].contains(&format.as_str()) {
        return Err(AppError(StatusCode::BAD_REQUEST, "invalid_stream_format"));
    }
    let file = find(&state, user.id, item, &format).await?;
    let size = file.bytes as u64;
    // Which of the variants this is, so that ranges of two are not mixed.
    let tag = format!("\"{}\"", file.id);

    let mut ranges = headers.get_all(header::RANGE).iter();
    let same = headers
        .get(header::IF_RANGE)
        .is_none_or(|value| value.as_bytes() == tag.as_bytes());
    let asked = match (ranges.next(), ranges.next()) {
        // Ranges are defined for GET only.
        (Some(value), None) if same && method == Method::GET => value
            .to_str()
            .map_or(Asked::Whole, |value| parse_range(value, size)),
        _ => Asked::Whole,
    };
    let (status, range) = match asked {
        Asked::Whole => (StatusCode::OK, 0..size),
        Asked::Part(range) => (StatusCode::PARTIAL_CONTENT, range),
        Asked::Unsatisfiable => {
            let error = AppError(StatusCode::RANGE_NOT_SATISFIABLE, "range_not_satisfiable");
            let total = [(header::CONTENT_RANGE, format!("bytes */{size}"))];
            return Ok((total, error).into_response());
        }
    };

    let mime = HeaderValue::from_str(&file.mime)
        .map_err(|_| AppError::internal("stored type of a file"))?;
    let mut answer = HeaderMap::new();
    answer.insert(header::CONTENT_TYPE, mime);
    answer.insert(header::CONTENT_LENGTH, (range.end - range.start).into());
    answer.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    // No copy that could be played without asking again.
    let private = HeaderValue::from_static("private, no-store");
    answer.insert(header::CACHE_CONTROL, private);
    let nosniff = HeaderValue::from_static("nosniff");
    answer.insert(header::X_CONTENT_TYPE_OPTIONS, nosniff);
    answer.insert(header::ETAG, tag.parse().expect("a quoted id"));
    if status == StatusCode::PARTIAL_CONTENT {
        let of = format!("bytes {}-{}/{size}", range.start, range.end - 1);
        answer.insert(header::CONTENT_RANGE, of.parse().expect("digits"));
    }

    let body = if method == Method::HEAD {
        Body::empty()
    } else {
        bytes(&state, file, range).await?
    };
    Ok((status, answer, body).into_response())
}

#[cfg(test)]
mod tests {
    use super::{Asked, parse_range};

    #[test]
    fn nothing_of_an_empty_file_can_be_asked_for() {
        for range in ["bytes=0-", "bytes=-1", "bytes=0-0"] {
            assert_eq!(parse_range(range, 0), Asked::Unsatisfiable, "{range}");
        }
    }
}
