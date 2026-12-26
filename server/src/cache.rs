//! Recently played files, kept on local disk under `storage.cache_dir/audio`.
//!
//! A stored file never changes, so its id names it here. A file is downloaded
//! under `<id>.part` and renamed once its length and SHA-256 are those on
//! record. Files in the cache and downloads together stay within the limit; the
//! least recently used go first. Nothing outside the cache's own folder, and no
//! file there that it did not name, is ever touched.

use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::SystemTime,
};

use futures_util::TryStreamExt;
use sha2::{Digest, Sha256};
use sqlx::types::Uuid;
use tokio::{fs::File, io::AsyncWriteExt, sync::Semaphore, task};

use crate::storage::{Storage, StorageError};

/// How many files are downloaded at once. Fewer than the storage has slots, so
/// that listeners are not kept waiting by the cache.
const DOWNLOADS: usize = 2;

/// A stored file, as its row describes it.
pub struct Source {
    pub id: Uuid,
    pub path: String,
    pub size: u64,
    pub sha256: Vec<u8>,
}

pub struct Cache {
    dir: PathBuf,
    max_bytes: u64,
    index: Arc<Mutex<Index>>,
    downloads: Semaphore,
}

#[derive(Default)]
struct Index {
    /// Complete files: size and last use.
    files: HashMap<Uuid, (u64, SystemTime)>,
    /// Downloads under way, with the room each has taken.
    coming: HashMap<Uuid, u64>,
}

impl Index {
    fn used(&self) -> u64 {
        let files = self.files.values().map(|(size, _)| size);
        files.chain(self.coming.values()).sum()
    }

    /// Removes files, longest unused first, until `more` bytes fit under `max`.
    /// False, with nothing removed, if the downloads leave no such room.
    fn make_room(&mut self, dir: &Path, more: u64, max: u64) -> bool {
        let coming: u64 = self.coming.values().sum();
        if more > max.saturating_sub(coming) {
            return false;
        }
        while self.used() > max - more {
            let oldest = self.files.iter().min_by_key(|(_, (_, used))| *used);
            let Some((&id, _)) = oldest else {
                return false;
            };
            self.files.remove(&id);
            remove(&dir.join(id.to_string()));
        }
        true
    }
}

fn remove(path: &Path) {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            eprintln!("cannot remove {}: {e}", path.display());
        }
        _ => {}
    }
}

fn locked(index: &Mutex<Index>) -> MutexGuard<'_, Index> {
    index.lock().unwrap_or_else(|e| e.into_inner())
}

/// What an earlier run left: complete files are kept, cut-off downloads are not.
fn scan(dir: &Path) -> Index {
    let mut index = Index::default();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if let Some(id) = name.strip_suffix(".part") {
            if id.parse::<Uuid>().is_ok() {
                remove(&entry.path());
            }
        } else if let Ok(id) = name.parse()
            && let Ok(file) = entry.metadata()
            && file.is_file()
        {
            let used = file.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            index.files.insert(id, (file.len(), used));
        }
    }
    index
}

/// A download's room in the cache. Dropped before [`keep`](Self::keep), it
/// gives the room back and removes what has arrived.
struct Download<'a> {
    cache: &'a Cache,
    id: Uuid,
    kept: bool,
}

impl Download<'_> {
    fn part(&self) -> PathBuf {
        self.cache.dir.join(format!("{}.part", self.id))
    }

    fn keep(mut self) -> io::Result<()> {
        let mut index = locked(&self.cache.index);
        fs::rename(self.part(), self.cache.file(self.id))?;
        if let Some(size) = index.coming.remove(&self.id) {
            index.files.insert(self.id, (size, SystemTime::now()));
        }
        self.kept = true;
        Ok(())
    }
}

impl Drop for Download<'_> {
    fn drop(&mut self) {
        if !self.kept {
            remove(&self.part());
            locked(&self.cache.index).coming.remove(&self.id);
        }
    }
}

impl Cache {
    /// Takes over what is in the folder, within `max_bytes`.
    pub fn new(cache_dir: &Path, max_bytes: u64) -> Cache {
        let dir = cache_dir.join("audio");
        let mut index = scan(&dir);
        index.make_room(&dir, 0, max_bytes);
        Cache {
            dir,
            max_bytes,
            index: Arc::new(Mutex::new(index)),
            downloads: Semaphore::new(DOWNLOADS),
        }
    }

    fn file(&self, id: Uuid) -> PathBuf {
        self.dir.join(id.to_string())
    }

    /// The cached file of `size` bytes, if there is one. It stays readable
    /// even if it is evicted meanwhile.
    pub async fn open(&self, id: Uuid, size: u64) -> Option<File> {
        if !locked(&self.index).files.contains_key(&id) {
            return None;
        }
        let path = self.file(id);
        let index = self.index.clone();
        let open = task::spawn_blocking(move || {
            let now = SystemTime::now();
            let file = fs::File::open(&path).ok();
            let file = file.filter(|file| file.metadata().is_ok_and(|m| m.len() == size));
            let mut index = locked(&index);
            let Some(file) = file else {
                // Gone or damaged: forgotten, to be downloaded again.
                if index.files.remove(&id).is_some() {
                    remove(&path);
                }
                return None;
            };
            if let Some(entry) = index.files.get_mut(&id) {
                entry.1 = now;
            }
            // So that a restart knows the order too. It matters little.
            let _ = file.set_modified(now);
            Some(File::from_std(file))
        });
        open.await.ok().flatten()
    }

    /// Downloads the file, unless it is here or on its way, does not fit, or
    /// enough downloads are running: a later request will ask again.
    pub async fn fill(&self, storage: &Storage, source: &Source) {
        let Ok(_permit) = self.downloads.try_acquire() else {
            return;
        };
        let download = {
            let mut index = locked(&self.index);
            if index.files.contains_key(&source.id)
                || index.coming.contains_key(&source.id)
                || !index.make_room(&self.dir, source.size, self.max_bytes)
            {
                return;
            }
            index.coming.insert(source.id, source.size);
            Download {
                cache: self,
                id: source.id,
                kept: false,
            }
        };
        if let Err(e) = self.download(storage, source, download).await {
            eprintln!("cannot cache {}: {e}", source.path);
        }
    }

    async fn download(
        &self,
        storage: &Storage,
        source: &Source,
        download: Download<'_>,
    ) -> Result<(), StorageError> {
        tokio::fs::create_dir_all(&self.dir).await?;
        let mut file = File::create(download.part()).await?;
        let mut hash = Sha256::new();
        let mut length = 0;
        if source.size > 0 {
            let mut bytes = storage.read(&source.path, 0..source.size).await?;
            while let Some(chunk) = bytes.try_next().await? {
                length += chunk.len() as u64;
                hash.update(&chunk);
                file.write_all(&chunk).await?;
            }
        }
        if length != source.size || hash.finalize().as_slice() != source.sha256 {
            return Err(io::Error::other("not the file that was uploaded").into());
        }
        // A write that failed in the background shows here, not in `sync_all`.
        file.flush().await?;
        // On disk before it has its name, so that a crash leaves no such file
        // that is not whole.
        file.sync_all().await?;
        download.keep()?;
        Ok(())
    }
}
