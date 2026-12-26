//! Reads an uploaded file: its tags, length and waveform, and for FLAC and WAV
//! makes the MP3 that is streamed by default.
//!
//! The original's `files.status` goes from `preparing` to `ready` or `failed`;
//! an `mp3` row only ever exists as `ready`. The file is untrusted: ffmpeg is
//! told its format, may only open local files, and has bounded time.

use std::{
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use futures_util::StreamExt;
use lofty::{
    config::ParseOptions,
    file::{AudioFile, TaggedFileExt},
    probe::Probe,
    tag::Accessor,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, types::Uuid};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    task, time,
};

use crate::{
    api::items::MAX_TEXT_CHARS,
    jobs::{Failure, Handler, purge},
    state::AppState,
    storage::{Storage, StorageError},
};

/// The number of values in a waveform.
const PEAKS: usize = 600;

/// The rate the audio is decoded at to be measured.
const RATE: u32 = 44_100;

/// Longer audio is refused. Silence compresses so well that a file within the
/// upload limit could otherwise hold weeks of it.
const MAX_SECONDS: u64 = 24 * 60 * 60;

/// How long one run of ffmpeg may take.
const TIME_LIMIT: Duration = Duration::from_secs(60 * 60);

pub struct ProcessAudio {
    db: PgPool,
    storage: Arc<Storage>,
    /// Holds a folder for the file being worked on.
    work_dir: PathBuf,
}

/// The original of an item that is still to be processed.
#[derive(sqlx::FromRow)]
struct Original {
    id: Uuid,
    path: String,
    bytes: i64,
    mime: String,
}

#[derive(Default)]
struct Tags {
    title: Option<String>,
    artist: Option<String>,
    year: Option<i32>,
}

/// The converted file, on local disk.
struct Mp3 {
    local: PathBuf,
    bytes: i64,
    sha256: Vec<u8>,
}

/// Everything learned from the file.
struct Processed {
    duration: f64,
    peaks: Vec<f32>,
    tags: Tags,
    mp3: Option<Mp3>,
}

#[async_trait]
impl Handler for ProcessAudio {
    async fn run(&self, payload: Value) -> Result<(), Failure> {
        let item = item(&payload)?;
        // None: the item has been purged, or an earlier run finished.
        let original: Option<Original> = sqlx::query_as(
            "SELECT id, path, bytes, mime FROM files
             WHERE item_id = $1 AND variant = 'original' AND status <> 'ready'",
        )
        .bind(item)
        .fetch_optional(&self.db)
        .await
        .map_err(database)?;
        let Some(original) = original else {
            return Ok(());
        };
        let scratch = Scratch::new(self.work_dir.join(original.id.to_string())).await?;
        let processed = self.process(&original, &scratch.0).await?;
        self.save(item, &payload, processed).await
    }

    async fn give_up(&self, payload: Value) -> Result<(), String> {
        sqlx::query(
            "UPDATE files SET status = 'failed'
             WHERE item_id = $1 AND variant = 'original' AND status = 'preparing'",
        )
        .bind(item(&payload)?)
        .execute(&self.db)
        .await
        .map_err(|e| e.to_string())?;
        Ok(())
    }
}

impl ProcessAudio {
    pub fn new(state: &AppState) -> ProcessAudio {
        ProcessAudio {
            db: state.db.clone(),
            storage: state.storage.clone(),
            work_dir: state.uploads.work_dir(),
        }
    }

    async fn process(&self, original: &Original, dir: &Path) -> Result<Processed, Failure> {
        let input = dir.join("original");
        self.download(original, &input).await?;
        // Naming the format keeps ffmpeg from taking the file for a playlist
        // or anything else that would make it open other files.
        let format = match original.mime.as_str() {
            "audio/mpeg" => "mp3",
            "audio/flac" => "flac",
            "audio/wav" => "wav",
            _ => return Err("unknown kind of file".into()),
        };
        let (tags, declared) = read_header(input.clone()).await;

        let mut wave = Waveform::default();
        let mut command = ffmpeg(format, &input);
        command.args([
            "-ac",
            "1",
            "-ar",
            &RATE.to_string(),
            "-f",
            "f32le",
            "pipe:1",
        ]);
        run(command, |bytes| wave.read(bytes)).await?;
        if wave.samples == 0 {
            return Err("no audio in the file".into());
        }
        let duration = wave.samples as f64 / f64::from(RATE);
        // ffmpeg carries on past damage. FLAC says how long it should be,
        // which shows what is missing.
        if format == "flac" && declared.is_some_and(|declared| duration + 0.05 < declared) {
            return Err("the file is truncated or damaged".into());
        }

        let mp3 = match format {
            "mp3" => None,
            _ => Some(convert(format, &input, dir.join("mp3")).await?),
        };
        Ok(Processed {
            duration,
            peaks: wave.peaks(),
            tags,
            mp3,
        })
    }

    async fn download(&self, original: &Original, to: &Path) -> Result<(), Failure> {
        let size = original.bytes as u64;
        let mut chunks = self
            .storage
            .read(&original.path, 0..size)
            .await
            .map_err(storage)?;
        let mut file = fs::File::create(to).await.map_err(local)?;
        while let Some(chunk) = chunks.next().await {
            // Only reading the storage can fail here.
            let chunk = chunk.map_err(|e| Failure::Unavailable(e.to_string()))?;
            file.write_all(&chunk).await.map_err(local)?;
        }
        file.flush().await.map_err(local)?;
        Ok(())
    }

    /// Stores the MP3 and records the result.
    ///
    /// The MP3's removal is queued before it is stored, for a day later, and
    /// the transaction that records it takes that job back. So a file that no
    /// row ends up pointing at is removed, however this ends.
    async fn save(&self, item: Uuid, payload: &Value, done: Processed) -> Result<(), Failure> {
        let Some(mp3) = &done.mp3 else {
            self.record(item, payload, &done, None).await?;
            return Ok(());
        };
        let file = Uuid::new_v4();
        // Never an existing path: a failed write could lose what is there.
        let path = format!("audio/{file}/mp3");
        let removal: Uuid = sqlx::query_scalar(
            "INSERT INTO jobs (kind, payload, run_after)
             VALUES ($1, $2, now() + interval '1 day') RETURNING id",
        )
        .bind(purge::JOB)
        .bind(json!({ "path": path }))
        .fetch_one(&self.db)
        .await
        .map_err(database)?;

        let saved = async {
            self.storage.put(&path, &mp3.local).await.map_err(storage)?;
            let stored = Some((file, path.as_str(), removal));
            self.record(item, payload, &done, stored).await
        }
        .await;
        if !matches!(saved, Ok(true)) {
            // Now rather than in a day. If the commit did happen after all, the
            // job is gone and this does nothing.
            sqlx::query("UPDATE jobs SET run_after = now() WHERE id = $1 AND locked_at IS NULL")
                .bind(removal)
                .execute(&self.db)
                .await
                .map_err(database)?;
        }
        saved.map(|_| ())
    }

    /// Marks the original ready, in one transaction with the MP3's row and the
    /// tags. False if there is nothing left to record it for.
    async fn record(
        &self,
        item: Uuid,
        payload: &Value,
        done: &Processed,
        mp3: Option<(Uuid, &str, Uuid)>,
    ) -> Result<bool, Failure> {
        let mut tx = self.db.begin().await.map_err(database)?;
        // The item before its files, the order a purge locks them in.
        let live: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM items WHERE id = $1 FOR UPDATE")
                .bind(item)
                .fetch_optional(&mut *tx)
                .await
                .map_err(database)?;
        let ready = sqlx::query(
            "UPDATE files SET status = 'ready', duration = $2, peaks = $3
             WHERE item_id = $1 AND variant = 'original' AND status <> 'ready'",
        )
        .bind(item)
        .bind(done.duration)
        .bind(&done.peaks)
        .execute(&mut *tx)
        .await
        .map_err(database)?;
        if live.is_none() || ready.rows_affected() == 0 {
            return Ok(false);
        }

        if let (Some((file, path, removal)), Some(converted)) = (mp3, &done.mp3) {
            let kept = sqlx::query("DELETE FROM jobs WHERE id = $1 AND locked_at IS NULL")
                .bind(removal)
                .execute(&mut *tx)
                .await
                .map_err(database)?;
            if kept.rows_affected() == 0 {
                return Err("the MP3 was removed before it was recorded".into());
            }
            sqlx::query(
                "INSERT INTO files (id, item_id, variant, path, bytes, sha256, mime, status)
                 VALUES ($1, $2, 'mp3', $3, $4, $5, 'audio/mpeg', 'ready')",
            )
            .bind(file)
            .bind(item)
            .bind(path)
            .bind(converted.bytes)
            .bind(&converted.sha256)
            .execute(&mut *tx)
            .await
            .map_err(database)?;
        }

        // A tag replaces only what the upload took from the file name, which the
        // job carries: anything else is the user's own.
        sqlx::query(
            "UPDATE items SET
                 title = CASE WHEN title = $2 THEN coalesce($3, title) ELSE title END,
                 artist = CASE WHEN artist = $4 THEN coalesce($5, artist) ELSE artist END,
                 year = coalesce(year, $6)
             WHERE id = $1",
        )
        .bind(item)
        .bind(payload["title"].as_str())
        .bind(&done.tags.title)
        .bind(payload["artist"].as_str())
        .bind(&done.tags.artist)
        .bind(done.tags.year)
        .execute(&mut *tx)
        .await
        .map_err(database)?;
        tx.commit().await.map_err(database)?;
        Ok(true)
    }
}

fn item(payload: &Value) -> Result<Uuid, String> {
    let id = payload["item_id"].as_str().and_then(|id| id.parse().ok());
    id.ok_or_else(|| "no item".to_owned())
}

fn database(error: sqlx::Error) -> Failure {
    match error {
        sqlx::Error::Database(e) => e.message().into(),
        _ => "database unavailable".into(),
    }
}

fn local(error: io::Error) -> Failure {
    format!("working file: {error}").into()
}

fn storage(error: StorageError) -> Failure {
    if error.unavailable() {
        Failure::Unavailable(error.to_string())
    } else {
        Failure::Other(error.to_string())
    }
}

/// A folder that goes when the job ends, whichever way.
struct Scratch(PathBuf);

impl Scratch {
    async fn new(path: PathBuf) -> Result<Scratch, Failure> {
        // What a run that died left behind.
        match fs::remove_dir_all(&path).await {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(local(e)),
            _ => {}
        }
        fs::create_dir_all(&path).await.map_err(local)?;
        Ok(Scratch(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `path` as ffmpeg takes it for a local file, whatever it looks like.
fn file_url(path: &Path) -> OsString {
    let mut url = OsString::from("file:");
    url.push(path);
    url
}

/// ffmpeg reading the first audio stream of `input`. No shell is involved.
fn ffmpeg(format: &str, input: &Path) -> Command {
    let mut command = Command::new("ffmpeg");
    command
        .args([
            "-nostdin",
            "-v",
            "error",
            "-protocol_whitelist",
            "file,pipe",
        ])
        .args(["-f", format, "-i"])
        .arg(file_url(input))
        .args(["-map", "0:a:0"]);
    command
}

/// Runs ffmpeg, giving its output to `read`. It is killed if it takes too long,
/// if `read` refuses, or if the job is dropped.
async fn run(
    mut command: Command,
    mut read: impl FnMut(&[u8]) -> Result<(), Failure>,
) -> Result<(), Failure> {
    let failed = |e: io::Error| Failure::Other(format!("ffmpeg: {e}"));
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(failed)?;
    let mut stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");

    let output = async {
        let mut buffer = vec![0; 64 * 1024];
        loop {
            match stdout.read(&mut buffer).await.map_err(failed)? {
                0 => return Ok(()),
                length => read(&buffer[..length])?,
            }
        }
    };
    // The start of the complaints is kept for the log, the rest drained.
    let complaints = async {
        let mut start = Vec::new();
        let mut head = (&mut stderr).take(500);
        head.read_to_end(&mut start).await.map_err(failed)?;
        tokio::io::copy(&mut stderr, &mut tokio::io::sink())
            .await
            .map_err(failed)?;
        Ok::<_, Failure>(String::from_utf8_lossy(&start).into_owned())
    };
    let finished = async {
        let (_, complaints) = tokio::try_join!(output, complaints)?;
        let status = child.wait().await.map_err(failed)?;
        if status.success() {
            Ok(())
        } else {
            // Postgres takes no NUL in text.
            let complaints = complaints.replace('\0', "");
            Err(format!("ffmpeg {status}: {}", complaints.trim()).into())
        }
    };
    time::timeout(TIME_LIMIT, finished)
        .await
        .map_err(|_| Failure::from("ffmpeg took too long"))?
}

/// The variable-bitrate MP3 of about 245 kbps, with the original's tags.
async fn convert(format: &str, input: &Path, output: PathBuf) -> Result<Mp3, Failure> {
    let mut command = ffmpeg(format, input);
    command
        .args(["-c:a", "libmp3lame", "-q:a", "0", "-f", "mp3"])
        .arg(file_url(&output));
    run(command, |_| Ok(())).await?;
    let hashed = task::spawn_blocking(move || -> io::Result<Mp3> {
        let mut file = std::fs::File::open(&output)?;
        let mut hash = Sha256::new();
        let bytes = io::copy(&mut file, &mut hash)?;
        Ok(Mp3 {
            local: output,
            bytes: bytes as i64,
            sha256: hash.finalize().to_vec(),
        })
    });
    let hashed = hashed.await.map_err(|_| Failure::from("hashing failed"))?;
    hashed.map_err(local)
}

/// The tags, and the length in seconds the header gives. A file that cannot be
/// parsed has neither: whether it is audio is for ffmpeg to say.
async fn read_header(path: PathBuf) -> (Tags, Option<f64>) {
    let read = task::spawn_blocking(move || {
        let parse = |tags: bool| {
            let options = ParseOptions::new().read_tags(tags).read_cover_art(false);
            let probe = Probe::open(&path).ok()?.options(options);
            probe.guess_file_type().ok()?.read().ok()
        };
        // Broken tags must not hide the length.
        let file = parse(true).or_else(|| parse(false))?;
        let all = || file.primary_tag().into_iter().chain(file.tags());
        let tags = Tags {
            title: all().find_map(|tag| clean(&tag.title()?)),
            artist: all().find_map(|tag| clean(&tag.artist()?)),
            year: all()
                .find_map(|tag| tag.date())
                .map(|date| i32::from(date.year))
                .filter(|year| (1..=9999).contains(year)),
        };
        let seconds = file.properties().duration().as_secs_f64();
        Some((tags, (seconds > 0.0).then_some(seconds)))
    });
    // A parser that panics is one more file without a readable header.
    read.await.ok().flatten().unwrap_or_default()
}

/// A tag as a title or artist may be, if anything of it is left.
fn clean(text: &str) -> Option<String> {
    let text: String = text.chars().filter(|c| !c.is_control()).collect();
    let text: String = text.trim().chars().take(MAX_TEXT_CHARS).collect();
    let text = text.trim_end();
    (!text.is_empty()).then(|| text.to_owned())
}

/// The loudest sample of each stretch of the audio, in a bounded amount of
/// memory whatever its length: when the stretches get too many, neighbours are
/// merged and the next ones are twice as long.
struct Waveform {
    blocks: Vec<f32>,
    /// Samples in a block, and in the one being filled.
    size: u32,
    filled: u32,
    loudest: f32,
    samples: u64,
    /// The start of a sample that was split between two reads.
    split: Vec<u8>,
}

impl Default for Waveform {
    fn default() -> Waveform {
        Waveform {
            blocks: Vec::new(),
            size: 64,
            filled: 0,
            loudest: 0.0,
            samples: 0,
            split: Vec::new(),
        }
    }
}

impl Waveform {
    /// Takes the next bytes of 32-bit little-endian samples.
    fn read(&mut self, mut bytes: &[u8]) -> Result<(), Failure> {
        if !self.split.is_empty() {
            let missing = (4 - self.split.len()).min(bytes.len());
            self.split.extend_from_slice(&bytes[..missing]);
            bytes = &bytes[missing..];
            let Ok(sample) = <[u8; 4]>::try_from(self.split.as_slice()) else {
                return Ok(());
            };
            self.split.clear();
            self.push(f32::from_le_bytes(sample));
        }
        let (samples, rest) = bytes.as_chunks::<4>();
        self.split.extend_from_slice(rest);
        for sample in samples {
            self.push(f32::from_le_bytes(*sample));
        }
        if self.samples > MAX_SECONDS * u64::from(RATE) {
            return Err("the audio is longer than a day".into());
        }
        Ok(())
    }

    fn push(&mut self, sample: f32) {
        // A float WAV can hold anything.
        if sample.is_finite() {
            self.loudest = self.loudest.max(sample.abs());
        }
        self.samples += 1;
        self.filled += 1;
        if self.filled == self.size {
            self.end_block();
        }
    }

    fn end_block(&mut self) {
        self.blocks.push(self.loudest);
        (self.filled, self.loudest) = (0, 0.0);
        if self.blocks.len() == 8192 {
            self.blocks = self.blocks.chunks(2).map(max).collect();
            self.size *= 2;
        }
    }

    /// [`PEAKS`] values from 0 to 1, the loudest being 1 unless all are silent.
    fn peaks(mut self) -> Vec<f32> {
        if self.filled > 0 {
            self.end_block();
        }
        let blocks = self.blocks.len();
        let mut peaks: Vec<f32> = (0..PEAKS)
            .map(|i| {
                let start = i * blocks / PEAKS;
                let end = ((i + 1) * blocks / PEAKS).max(start + 1);
                self.blocks.get(start..end).map_or(0.0, max)
            })
            .collect();
        let loudest = max(&peaks);
        if loudest > 0.0 {
            peaks.iter_mut().for_each(|peak| *peak /= loudest);
        }
        peaks
    }
}

fn max(values: &[f32]) -> f32 {
    values.iter().copied().fold(0.0, f32::max)
}

#[cfg(test)]
mod tests {
    use super::Waveform;

    #[test]
    fn samples_split_between_reads_are_put_together() {
        let bytes: Vec<u8> = [0.5f32, -1.0, 0.25]
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect();
        let mut wave = Waveform::default();
        for piece in bytes.chunks(3) {
            assert!(wave.read(piece).is_ok());
        }
        assert_eq!(wave.samples, 3);
        // All three fall into one block, repeated over the whole width.
        assert_eq!(wave.peaks(), vec![1.0; 600]);
    }
}
