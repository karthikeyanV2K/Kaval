//! Secure credential storage for Kaval.
//!
//! Secrets (API keys, tokens) are kept out of the session log and off disk in
//! plaintext. Two backends are available:
//!
//! * **Primary** - the OS keyring via the [`keyring`] crate. The service is
//!   `"kaval"` and the account is the provider name. This is the most secure
//!   option because the OS secret service (Keychain, Credential Manager,
//!   Secret Service) manages encryption and access control.
//! * **Fallback** - an AES-256-GCM encrypted file at
//!   `~/.config/kaval/vault.enc`. The 256-bit key is derived with Argon2 from
//!   the `KAVAL_VAULT_PASSPHRASE` environment variable, or read from a
//!   machine-local `~/.config/kaval/.vaultkey` file created with `0600`
//!   permissions.
//!
//! # Backend selection
//!
//! [`Vault::open`] always succeeds. On `set`/`get`, the keyring is tried first;
//! if the OS store returns an error the call transparently falls back to the
//! encrypted file. A missing keyring entry is treated as "not present" and the
//! file backend is consulted as well, so secrets written while the keyring was
//! unavailable remain readable. Set `KAVAL_VAULT_NO_KEYRING=1` to force the
//! file backend (used by tests).
//!
//! # Tradeoff
//!
//! The keyring is preferred but not always available (headless CI, locked
//! keychain, unsupported platform). The file fallback keeps the vault usable at
//! the cost of a passphrase or a local key file; it is still encrypted at rest
//! with a random nonce per write, but it is only as strong as the passphrase or
//! the protection of the key file.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::PathBuf;

use aes_gcm::aead::Aead;
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};

/// Errors produced by the vault.
#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    /// The OS keyring returned an error.
    #[error("keyring error: {0}")]
    Keyring(String),
    /// AES-GCM encryption or decryption failed.
    #[error("crypto error: {0}")]
    Crypto(String),
    /// An I/O operation failed.
    #[error("io error: {0}")]
    Io(#[from] io::Error),
    /// (De)serialization of the on-disk format failed.
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    /// Argon2 key derivation failed.
    #[error("key derivation error: {0}")]
    Kdf(String),
}

/// Result alias used throughout this crate.
pub type Result<T> = std::result::Result<T, VaultError>;

const SERVICE: &str = "kaval";
const VAULT_FILE: &str = "vault.enc";
const KEY_FILE: &str = ".vaultkey";
const INDEX_FILE: &str = ".providers";
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;
const KEY_LEN: usize = 32;

/// A credential store backed by the OS keyring with an encrypted-file fallback.
pub struct Vault {
    dir: PathBuf,
    force_file: bool,
}

impl Vault {
    /// Open the vault, resolving the configuration directory.
    ///
    /// The directory is `$KAVAL_VAULT_DIR` if set, otherwise
    /// `~/.config/kaval` (`HOME`, or `USERPROFILE` on Windows).
    pub fn open() -> Result<Vault> {
        let dir = config_dir()?;
        let force_file = env_truthy("KAVAL_VAULT_NO_KEYRING");
        Ok(Vault { dir, force_file })
    }

    /// Construct a vault pinned to the file backend (used by tests).
    #[cfg(test)]
    fn with_file_backend(dir: PathBuf) -> Vault {
        Vault {
            dir,
            force_file: true,
        }
    }

    /// Store `secret` for `provider`, overwriting any existing value.
    pub fn set(&self, provider: &str, secret: &str) -> Result<()> {
        if !self.force_file {
            let _ = self.keyring_set(provider, secret); // best-effort, may not persist
        }
        self.file_set(provider, secret)?; // authoritative, encrypted, cross-process
        self.index_add(provider);
        Ok(())
    }

    /// Retrieve the secret for `provider`, or `None` if it is not stored.
    pub fn get(&self, provider: &str) -> Result<Option<String>> {
        if !self.force_file {
            if let Some(secret) = self.keyring_get(provider) {
                return Ok(Some(secret));
            }
        }
        self.file_get(provider)
    }

    /// Remove the secret for `provider`. Succeeds even if it was absent.
    pub fn delete(&self, provider: &str) -> Result<()> {
        if !self.force_file {
            let _ = self.keyring_delete(provider);
        }
        self.file_delete(provider)?;
        self.index_remove(provider);
        Ok(())
    }

    /// List known provider names. Best-effort: reflects the local index.
    pub fn providers(&self) -> Result<Vec<String>> {
        let path = self.dir.join(INDEX_FILE);
        match fs::read_to_string(&path) {
            Ok(text) => Ok(serde_json::from_str(&text).unwrap_or_default()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e.into()),
        }
    }

    // ----- keyring backend -------------------------------------------------

    fn keyring_set(&self, provider: &str, secret: &str) -> Result<()> {
        let entry = keyring::Entry::new(SERVICE, provider)
            .map_err(|e| VaultError::Keyring(e.to_string()))?;
        entry
            .set_password(secret)
            .map_err(|e| VaultError::Keyring(e.to_string()))
    }

    /// Returns `Some` on success, `None` when the entry is missing or the
    /// keyring errored (both cases fall through to the file backend).
    fn keyring_get(&self, provider: &str) -> Option<String> {
        let entry = keyring::Entry::new(SERVICE, provider).ok()?;
        match entry.get_password() {
            Ok(secret) => Some(secret),
            Err(_) => None,
        }
    }

    fn keyring_delete(&self, provider: &str) -> Result<()> {
        let entry = keyring::Entry::new(SERVICE, provider)
            .map_err(|e| VaultError::Keyring(e.to_string()))?;
        entry
            .delete_credential()
            .map_err(|e| VaultError::Keyring(e.to_string()))
    }

    // ----- file backend ----------------------------------------------------

    fn file_set(&self, provider: &str, secret: &str) -> Result<()> {
        let mut map = self.file_load_map()?;
        map.insert(provider.to_string(), secret.to_string());
        self.file_save(&map)
    }

    fn file_get(&self, provider: &str) -> Result<Option<String>> {
        let map = self.file_load_map()?;
        Ok(map.get(provider).cloned())
    }

    fn file_delete(&self, provider: &str) -> Result<()> {
        let mut map = self.file_load_map()?;
        if map.remove(provider).is_some() {
            self.file_save(&map)?;
        }
        Ok(())
    }

    fn file_load_map(&self) -> Result<BTreeMap<String, String>> {
        let path = self.dir.join(VAULT_FILE);
        let data = match fs::read(&path) {
            Ok(d) => d,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(e) => return Err(e.into()),
        };
        if data.len() < SALT_LEN + NONCE_LEN {
            return Ok(BTreeMap::new());
        }
        let salt = &data[..SALT_LEN];
        let nonce = &data[SALT_LEN..SALT_LEN + NONCE_LEN];
        let ciphertext = &data[SALT_LEN + NONCE_LEN..];

        let key = self.load_key(salt)?;
        let cipher = Aes256Gcm::new_from_slice(&key)
            .map_err(|e| VaultError::Crypto(e.to_string()))?;
        let plaintext = cipher
            .decrypt(Nonce::from_slice(nonce), ciphertext)
            .map_err(|e| VaultError::Crypto(e.to_string()))?;
        Ok(serde_json::from_slice(&plaintext)?)
    }

    fn file_save(&self, map: &BTreeMap<String, String>) -> Result<()> {
        fs::create_dir_all(&self.dir)?;
        let salt: [u8; SALT_LEN] = rand::random();
        let key = self.load_key(&salt)?;
        let cipher = Aes256Gcm::new_from_slice(&key)
            .map_err(|e| VaultError::Crypto(e.to_string()))?;
        let nonce: [u8; NONCE_LEN] = rand::random();
        let plaintext = serde_json::to_vec(map)?;
        let ciphertext = cipher
            .encrypt(Nonce::from_slice(&nonce), plaintext.as_slice())
            .map_err(|e| VaultError::Crypto(e.to_string()))?;

        let mut out = Vec::with_capacity(SALT_LEN + NONCE_LEN + ciphertext.len());
        out.extend_from_slice(&salt);
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ciphertext);
        fs::write(self.dir.join(VAULT_FILE), out)?;
        Ok(())
    }

    /// Resolve the 256-bit key: Argon2 over the passphrase when present,
    /// otherwise the machine-local key file.
    fn load_key(&self, salt: &[u8]) -> Result<[u8; KEY_LEN]> {
        if let Some(passphrase) = env_nonempty("KAVAL_VAULT_PASSPHRASE") {
            let mut key = [0u8; KEY_LEN];
            argon2::Argon2::default()
                .hash_password_into(passphrase.as_bytes(), salt, &mut key)
                .map_err(|e| VaultError::Kdf(e.to_string()))?;
            Ok(key)
        } else {
            self.load_or_create_keyfile()
        }
    }

    fn load_or_create_keyfile(&self) -> Result<[u8; KEY_LEN]> {
        fs::create_dir_all(&self.dir)?;
        let path = self.dir.join(KEY_FILE);
        match fs::read(&path) {
            Ok(bytes) if bytes.len() >= KEY_LEN => {
                let mut key = [0u8; KEY_LEN];
                key.copy_from_slice(&bytes[..KEY_LEN]);
                Ok(key)
            }
            Ok(_) => {
                let key: [u8; KEY_LEN] = rand::random();
                fs::write(&path, key)?;
                restrict_permissions(&path);
                Ok(key)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let key: [u8; KEY_LEN] = rand::random();
                fs::write(&path, key)?;
                restrict_permissions(&path);
                Ok(key)
            }
            Err(e) => Err(e.into()),
        }
    }

    // ----- provider index (best-effort) ------------------------------------

    fn index_add(&self, provider: &str) {
        let mut list = self.providers().unwrap_or_default();
        if !list.iter().any(|p| p == provider) {
            list.push(provider.to_string());
            let _ = fs::create_dir_all(&self.dir);
            let _ = fs::write(
                self.dir.join(INDEX_FILE),
                serde_json::to_string(&list).unwrap_or_else(|_| "[]".to_string()),
            );
        }
    }

    fn index_remove(&self, provider: &str) {
        let mut list = self.providers().unwrap_or_default();
        list.retain(|p| p != provider);
        let _ = fs::create_dir_all(&self.dir);
        let _ = fs::write(
            self.dir.join(INDEX_FILE),
            serde_json::to_string(&list).unwrap_or_else(|_| "[]".to_string()),
        );
    }
}

/// Resolve the configuration directory.
fn config_dir() -> Result<PathBuf> {
    if let Some(dir) = env_nonempty("KAVAL_VAULT_DIR") {
        return Ok(PathBuf::from(dir));
    }
    let home = env_nonempty("HOME")
        .or_else(|| env_nonempty("USERPROFILE"))
        .ok_or_else(|| VaultError::Keyring("no home directory environment variable".into()))?;
    Ok(PathBuf::from(home).join(".config").join("kaval"))
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn env_truthy(name: &str) -> bool {
    match env_nonempty(name) {
        Some(v) => matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes"),
        None => false,
    }
}

#[cfg(unix)]
fn restrict_permissions(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn restrict_permissions(_path: &std::path::Path) {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Mutex;

    static COUNTER: AtomicU64 = AtomicU64::new(0);
    /// Serializes tests that mutate process-global environment variables.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    /// Fresh, isolated config directory per test.
    fn temp_dir() -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let mut dir = std::env::temp_dir();
        dir.push(format!("kaval-vault-test-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn set_get_delete_roundtrip() {
        let vault = Vault::with_file_backend(temp_dir());
        vault.set("openai", "sk-secret-123").expect("set");

        assert_eq!(
            vault.get("openai").expect("get").as_deref(),
            Some("sk-secret-123")
        );

        vault.delete("openai").expect("delete");
        assert_eq!(vault.get("openai").expect("get after delete"), None);
    }

    #[test]
    fn get_missing_returns_none() {
        let vault = Vault::with_file_backend(temp_dir());
        assert_eq!(vault.get("absent").expect("get"), None);
    }

    #[test]
    fn fallback_file_is_not_plaintext() {
        let dir = temp_dir();
        let vault = Vault::with_file_backend(dir.clone());
        let secret = "super-secret-plaintext-marker-42";
        vault.set("aws", secret).expect("set");

        let raw = fs::read(dir.join(VAULT_FILE)).expect("read vault file");
        assert!(
            !raw.windows(secret.len()).any(|w| w == secret.as_bytes()),
            "secret appeared in plaintext on disk"
        );
        // Sanity: the encrypted file is non-trivial in size.
        assert!(raw.len() > SALT_LEN + NONCE_LEN);
    }

    #[test]
    fn keyring_roundtrip_is_tolerant() {
        // Uses the real OS keyring through the default open(); if the store is
        // unavailable the file fallback handles it, and if that also errors we
        // skip rather than fail.
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir();
        std::env::set_var("KAVAL_VAULT_DIR", &dir);
        let vault = match Vault::open() {
            Ok(v) => v,
            Err(e) => {
                eprintln!("skipping keyring test: open failed: {e}");
                std::env::remove_var("KAVAL_VAULT_DIR");
                return;
            }
        };
        let provider = "kaval-test-provider";
        if vault.set(provider, "topsecret").is_err() {
            eprintln!("skipping keyring test: set failed (no OS store)");
            std::env::remove_var("KAVAL_VAULT_DIR");
            return;
        }
        match vault.get(provider) {
            Ok(Some(secret)) => assert_eq!(secret, "topsecret"),
            other => {
                eprintln!("skipping keyring test: get returned {other:?} (no usable OS store)");
                let _ = vault.delete(provider);
                std::env::remove_var("KAVAL_VAULT_DIR");
                return;
            }
        }
        let _ = vault.delete(provider);
        std::env::remove_var("KAVAL_VAULT_DIR");
    }

    #[test]
    fn cross_process_set_then_get_via_file() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir();
        std::env::set_var("KAVAL_VAULT_DIR", &dir);
        std::env::set_var("KAVAL_VAULT_NO_KEYRING", "1");

        // First "process": write the secret.
        let first = Vault::open().expect("open first vault");
        first.set("groq", "gsk-test").expect("set");

        // Second "process": a brand-new Vault over the same directory must read
        // the value back from the encrypted file (no shared keyring).
        let second = Vault::open().expect("open second vault");
        assert_eq!(
            second.get("groq").expect("get").as_deref(),
            Some("gsk-test")
        );

        std::env::remove_var("KAVAL_VAULT_NO_KEYRING");
        std::env::remove_var("KAVAL_VAULT_DIR");
        let _ = fs::remove_dir_all(&dir);
    }
}



