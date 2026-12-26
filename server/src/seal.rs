//! Encryption with `auth.secret_key` of what the database must not show.

use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use sha2::{Digest, Sha256};

use crate::random;

/// XChaCha20's nonce, long enough to be picked at random.
const NONCE_BYTES: usize = 24;

pub struct Sealer(XChaCha20Poly1305);

impl Sealer {
    /// `secret_key` is `auth.secret_key`, which should be long and random.
    pub fn new(secret_key: &str) -> Sealer {
        let key: [u8; 32] = Sha256::digest(secret_key).into();
        Sealer(XChaCha20Poly1305::new(&key.into()))
    }

    /// A random nonce followed by the ciphertext. `context` says what the
    /// plaintext belongs to, and opening takes the same.
    pub fn seal(&self, context: &[u8], plaintext: &[u8]) -> Vec<u8> {
        let nonce: [u8; NONCE_BYTES] = random();
        let payload = Payload {
            msg: plaintext,
            aad: context,
        };
        let sealed = self
            .0
            .encrypt(&XNonce::from(nonce), payload)
            .expect("a short plaintext");
        [nonce.as_slice(), &sealed].concat()
    }

    /// `None` if the key or the context differ, or `sealed` was altered.
    pub fn open(&self, context: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
        let (nonce, msg) = sealed.split_first_chunk::<NONCE_BYTES>()?;
        let payload = Payload { msg, aad: context };
        self.0.decrypt(&XNonce::from(*nonce), payload).ok()
    }
}
