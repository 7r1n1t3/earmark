//! Argon2 password hashing, kept off the async runtime.

use std::sync::LazyLock;

use tokio::{sync::Semaphore, task};

/// The shortest password accepted when one is set.
pub const MIN_CHARS: usize = 10;

/// Each hash takes a core and some 19 MiB, so only a few run at once.
static SLOTS: Semaphore = Semaphore::const_new(4);

/// Verified against when there is no hash, so that an unknown address takes as
/// long as a wrong password.
static NO_HASH: LazyLock<String> =
    LazyLock::new(|| password_auth::generate_hash("nobody's password"));

/// Whether `password` is long enough to be set.
pub fn long_enough(password: &str) -> bool {
    password.chars().count() >= MIN_CHARS
}

/// The hash to store for `password`.
pub async fn hash(password: String) -> String {
    blocking(move || password_auth::generate_hash(password)).await
}

/// Whether `password` matches `hash`. Without a hash nothing matches.
pub async fn verify(password: String, hash: Option<String>) -> bool {
    blocking(move || {
        let stored = hash.as_deref().unwrap_or(&NO_HASH);
        let matches = password_auth::verify_password(password, stored).is_ok();
        matches && hash.is_some()
    })
    .await
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    let slot = SLOTS.acquire().await.expect("never closed");
    task::spawn_blocking(move || {
        // Held by the work itself, which runs on if the request is dropped.
        let _slot = slot;
        work()
    })
    .await
    .expect("hashing does not panic")
}
