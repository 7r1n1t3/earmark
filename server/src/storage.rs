//! Where the audio lives: the Storage Box over SFTP, or a local folder, such as
//! the box mounted on this machine.
//!
//! Paths are relative and `/`-separated, and are made by the server, never from
//! a user's file name. No more than `max_connections` operations run at once,
//! which is what bounds the SFTP connections: opendal's own pool allows 64.

use std::{future::Future, io, ops::Range, path::Path, sync::Arc};

use axum::http::StatusCode;
use bytes::Bytes;
use futures_util::{StreamExt, TryStreamExt, stream, stream::BoxStream};
use opendal::{
    Operator,
    layers::TimeoutLayer,
    services::{Fs, Sftp},
};
use tokio::{fs::File, io::AsyncReadExt, sync::Semaphore};

use crate::{config, error::AppError};

/// How much one operation on the storage reads or writes at a time.
const CHUNK: u64 = 1024 * 1024;

/// The bytes of a file, in order.
pub type ByteStream = BoxStream<'static, Result<Bytes, io::Error>>;

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("storage: {0}")]
    Storage(#[from] opendal::Error),
    #[error("local file: {0}")]
    Local(#[from] io::Error),
}

impl StorageError {
    /// Whether trying again later may work: the storage failed, rather than
    /// the file being missing or something being wrong on this machine.
    pub fn unavailable(&self) -> bool {
        matches!(self, StorageError::Storage(e) if e.kind() != opendal::ErrorKind::NotFound)
    }
}

impl From<StorageError> for AppError {
    fn from(error: StorageError) -> AppError {
        let cause = error.to_string();
        match error {
            StorageError::Storage(_) => {
                eprintln!("{cause}");
                AppError(StatusCode::SERVICE_UNAVAILABLE, "storage_unavailable")
            }
            StorageError::Local(_) => AppError::internal(&cause),
        }
    }
}

#[derive(Clone)]
pub struct Storage {
    op: Operator,
    slots: Arc<Semaphore>,
}

impl Storage {
    /// The local folder or the Storage Box, as `config` says. The folder must
    /// exist already.
    pub fn open(config: &config::Storage) -> Result<Storage, StorageError> {
        let Some(root) = &config.path else {
            return Storage::sftp(config);
        };
        if !root.is_dir() {
            let message = format!("storage.path is not a folder: {}", root.display());
            return Err(io::Error::other(message).into());
        }
        let mut storage = Storage::fs(root)?;
        storage.slots = Arc::new(Semaphore::new(config.max_connections as usize));
        Ok(storage)
    }

    /// Files under the local folder `root`.
    pub fn fs(root: &Path) -> Result<Storage, StorageError> {
        let root = root
            .to_str()
            .ok_or_else(|| io::Error::other("the storage folder's name is not UTF-8"))?;
        let op = Operator::new(Fs::default().root(root))?;
        Ok(Storage::new(op, 6))
    }

    /// The Storage Box. `host` may end in `:port`; the port is 22 otherwise.
    /// The server's host key must be in `known_hosts`. Nothing is connected
    /// until the first operation.
    pub fn sftp(config: &config::Storage) -> Result<Storage, StorageError> {
        let key = config
            .ssh_key_path
            .to_str()
            .ok_or_else(|| io::Error::other("storage.ssh_key_path is not UTF-8"))?;
        let builder = Sftp::default()
            .endpoint(&config.host)
            .user(&config.user)
            .key(key)
            .known_hosts_strategy("strict");
        let op = Operator::new(builder)?;
        Ok(Storage::new(op, config.max_connections as usize))
    }

    fn new(op: Operator, connections: usize) -> Storage {
        Storage {
            // So that a connection that hangs does not hold its slot for good.
            op: op.layer(TimeoutLayer::new()),
            slots: Arc::new(Semaphore::new(connections)),
        }
    }

    /// Stores the local file at `path`, replacing what is there. On failure
    /// nothing is left behind, as far as the storage can still be reached.
    pub async fn put(&self, path: &str, local: &Path) -> Result<(), StorageError> {
        let mut file = File::open(local).await?;
        let op = self.op.clone();
        let path = path.to_owned();
        self.run(async move {
            let written = write(&op, &path, &mut file).await;
            if written.is_err() {
                // The first error is the one worth reporting.
                let _ = op.delete(&path).await;
            }
            written
        })
        .await
    }

    /// The bytes of `range`, which must lie within the file: a shorter file is
    /// an error. A file that cannot be read fails here, before anything is
    /// streamed.
    pub async fn read(&self, path: &str, range: Range<u64>) -> Result<ByteStream, StorageError> {
        let first = self.chunk(path, range.clone()).await?;
        let next = next_start(&range, first.len());
        let storage = self.clone();
        let path = path.to_owned();
        let rest = stream::try_unfold(next, move |start| {
            let storage = storage.clone();
            let path = path.clone();
            let end = range.end;
            async move {
                let Some(start) = start else {
                    return Ok(None);
                };
                let range = start..end;
                let bytes = storage.chunk(&path, range.clone()).await;
                let bytes = bytes.map_err(io::Error::other)?;
                let next = next_start(&range, bytes.len());
                Ok(Some((bytes, next)))
            }
        });
        Ok(stream::iter([Ok(first)]).chain(rest).into_stream().boxed())
    }

    /// Removes the file. One that is not there counts as removed.
    pub async fn delete(&self, path: &str) -> Result<(), StorageError> {
        let op = self.op.clone();
        let path = path.to_owned();
        self.run(async move { Ok(op.delete(&path).await?) }).await
    }

    /// The first [`CHUNK`] of `range`, read whole so that no connection is held
    /// while a slow client takes it.
    async fn chunk(&self, path: &str, range: Range<u64>) -> Result<Bytes, StorageError> {
        let op = self.op.clone();
        let path = path.to_owned();
        let range = range.start..range.end.min(range.start.saturating_add(CHUNK));
        self.run(async move {
            let buffer = op.read_with(&path).range(range).await?;
            Ok(buffer.to_bytes())
        })
        .await
    }

    /// Runs `work` in one of the slots. It is a task of its own so that a caller
    /// who gives up does not abandon a connection that is still busy.
    async fn run<T: Send + 'static>(
        &self,
        work: impl Future<Output = Result<T, StorageError>> + Send + 'static,
    ) -> Result<T, StorageError> {
        let slot = self.slots.clone().acquire_owned().await;
        let slot = slot.expect("the semaphore is never closed");
        let task = tokio::spawn(async move {
            let _slot = slot;
            work.await
        });
        task.await
            .map_err(|_| StorageError::Local(io::Error::other("storage task failed")))?
    }
}

/// Where the chunk after one of `read` bytes starts, if the range goes on.
fn next_start(range: &Range<u64>, read: usize) -> Option<u64> {
    let next = range.start + read as u64;
    // A chunk of nothing would otherwise be asked for again and again.
    (read > 0 && next < range.end).then_some(next)
}

async fn write(op: &Operator, path: &str, file: &mut File) -> Result<(), StorageError> {
    let mut writer = op.writer(path).await?;
    let mut buffer = vec![0; CHUNK as usize];
    loop {
        let read = file.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        writer
            .write(Bytes::copy_from_slice(&buffer[..read]))
            .await?;
    }
    writer.close().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{
        sync::atomic::{AtomicUsize, Ordering},
        time::Duration,
    };

    use super::*;

    #[tokio::test]
    async fn no_more_operations_run_at_once_than_there_are_connections() {
        let storage = Storage::new(Operator::new(Fs::default().root(".")).unwrap(), 2);
        let running = Arc::new(AtomicUsize::new(0));
        let most = Arc::new(AtomicUsize::new(0));
        let calls = (0..8).map(|call| {
            let (running, most) = (running.clone(), most.clone());
            let work = storage.run(async move {
                most.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(20)).await;
                running.fetch_sub(1, Ordering::SeqCst);
                Ok(())
            });
            async move {
                // Half the callers give up, which must not free their slot early.
                let patience = if call % 2 == 0 { 1 } else { 1000 };
                let _ = tokio::time::timeout(Duration::from_millis(patience), work).await;
            }
        });
        futures_util::future::join_all(calls).await;
        assert_eq!(most.load(Ordering::SeqCst), 2);
    }

    fn settings(path: &Path) -> config::Storage {
        config::Storage {
            path: Some(path.to_owned()),
            host: String::new(),
            user: String::new(),
            ssh_key_path: Default::default(),
            max_connections: 3,
            cache_dir: Default::default(),
            max_upload_mb: 1,
            cache_max_gb: 1,
        }
    }

    #[tokio::test]
    async fn a_configured_folder_is_where_the_files_go() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/storage-test");
        std::fs::create_dir_all(&root).unwrap();
        let source = root.join("source");
        std::fs::write(&source, b"tune").unwrap();

        let storage = Storage::open(&settings(&root)).unwrap();
        storage.put("audio/x/original", &source).await.unwrap();

        assert_eq!(
            std::fs::read(root.join("audio/x/original")).unwrap(),
            b"tune"
        );
        assert_eq!(storage.slots.available_permits(), 3);
    }

    #[test]
    fn a_folder_that_is_not_there_is_not_created() {
        // A share that is not mounted must not be replaced by the local disk.
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/no-such-mount");
        let error = Storage::open(&settings(&root)).err().expect("an error");
        assert!(error.to_string().contains("no-such-mount"), "{error}");
        assert!(!root.exists());
    }
}
