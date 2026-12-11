//! 100% local ChaCha20-Poly1305 AEAD credential & session vault (zero cloud sync).
//!
//! Each secret is encrypted with a fresh random 96-bit nonce (`nonce || ciphertext`) using
//! a 256-bit local master key stored exclusively on this device.

use std::path::Path;

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use helios_core::CoreError;
use uuid::Uuid;

const NONCE_LEN: usize = 12;

/// Local-only AEAD vault backed by ChaCha20-Poly1305.
pub struct LocalVault {
    cipher: ChaCha20Poly1305,
}

impl LocalVault {
    /// Opens or creates a 256-bit local master key at `key_path` (zero cloud transmission).
    pub fn open_or_create(key_path: &Path) -> Result<Self, CoreError> {
        let key_bytes = if key_path.exists() {
            let raw = std::fs::read(key_path)
                .map_err(|err| CoreError::Storage(format!("failed to read vault key: {err}")))?;
            if raw.len() != 32 {
                return Err(CoreError::Storage(String::from(
                    "corrupted local vault key length",
                )));
            }
            let mut arr = [0u8; 32];
            arr.copy_from_slice(&raw);
            arr
        } else {
            if let Some(parent) = key_path.parent() {
                std::fs::create_dir_all(parent).map_err(|err| {
                    CoreError::Storage(format!("failed to create vault key dir: {err}"))
                })?;
            }
            let key = generate_random_32();
            std::fs::write(key_path, key)
                .map_err(|err| CoreError::Storage(format!("failed to write vault key: {err}")))?;
            key
        };

        Ok(Self::from_key_bytes(&key_bytes))
    }

    #[must_use]
    pub fn from_key_bytes(key_bytes: &[u8; 32]) -> Self {
        let key = Key::from_slice(key_bytes);
        Self {
            cipher: ChaCha20Poly1305::new(key),
        }
    }

    /// Encrypts `plaintext` with a fresh random 96-bit nonce (`nonce || ciphertext`).
    pub fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, CoreError> {
        let nonce_bytes = generate_random_12();
        let nonce = Nonce::from_slice(&nonce_bytes);
        let ct = self
            .cipher
            .encrypt(nonce, plaintext)
            .map_err(|_| CoreError::Storage(String::from("ChaCha20-Poly1305 encryption failed")))?;
        let mut out = Vec::with_capacity(NONCE_LEN + ct.len());
        out.extend_from_slice(&nonce_bytes);
        out.extend_from_slice(&ct);
        Ok(out)
    }

    /// Decrypts a `nonce || ciphertext` blob, rejecting any tampered payload.
    pub fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, CoreError> {
        if sealed.len() <= NONCE_LEN {
            return Err(CoreError::Storage(String::from("sealed secret too short")));
        }
        let nonce = Nonce::from_slice(&sealed[..NONCE_LEN]);
        self.cipher
            .decrypt(nonce, &sealed[NONCE_LEN..])
            .map_err(|_| CoreError::Storage(String::from("ChaCha20-Poly1305 decryption failed")))
    }
}

fn generate_random_32() -> [u8; 32] {
    let a = *Uuid::new_v4().as_bytes();
    let b = *Uuid::new_v4().as_bytes();
    let mut out = [0u8; 32];
    out[..16].copy_from_slice(&a);
    out[16..].copy_from_slice(&b);
    out
}

fn generate_random_12() -> [u8; 12] {
    let a = *Uuid::new_v4().as_bytes();
    let mut out = [0u8; 12];
    out.copy_from_slice(&a[..12]);
    out
}

#[cfg(test)]
mod tests {
    use super::LocalVault;

    #[test]
    fn vault_seals_opens_and_rejects_tampered_ciphertext() {
        let vault = LocalVault::from_key_bytes(&[0x42u8; 32]);
        let secret = b"session_cookie=super_secret_token";
        let sealed = vault.seal(secret).expect("seal");

        // Plaintext must never appear in ciphertext
        assert!(!sealed.windows(secret.len()).any(|w| w == secret));

        let opened = vault.open(&sealed).expect("open");
        assert_eq!(opened, secret);

        // Tampering with a single byte must fail Poly1305 authentication
        let mut tampered = sealed;
        if let Some(last) = tampered.last_mut() {
            *last ^= 0xFF;
        }
        assert!(vault.open(&tampered).is_err());
    }
}
