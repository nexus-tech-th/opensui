use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use chrono::{DateTime, Duration, Utc};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::redaction::{has_minimum_secret_entropy, RedactionRegistry};

#[derive(Debug, Error)]
pub enum VaultError {
    #[error("encryption error")]
    Crypto,
    #[error("secret reference not found or already consumed")]
    NotFoundOrConsumed,
    #[error("secret reference expired")]
    Expired,
    #[error("secret reference scope mismatch")]
    ScopeMismatch,
    #[error("invalid secret: {0}")]
    InvalidSecret(String),
    #[error("could not persist encrypted vault entries")]
    Persistence,
    #[error("encrypted vault entries were replaced but could not be durably synchronized")]
    PersistenceUncertain,
    #[error("vault database error: {0}")]
    Database(#[from] sqlx::Error),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretScope {
    pub thread_id: String,
    pub agent_id: String,
    pub label: String,
}

/// Opaque one-use reference handed to tools/agents; NEVER contains the plaintext secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretRef {
    pub id: String,
    pub mac: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SealedEntry {
    scope: SecretScope,
    nonce: [u8; 12],
    ciphertext: Vec<u8>,
    expires_at: DateTime<Utc>,
    one_use: bool,
    consumed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SnapshotPersistError {
    PreRename,
    PostRenameDirectorySync,
}

impl SnapshotPersistError {
    fn allows_memory_rollback(self) -> bool {
        matches!(self, Self::PreRename)
    }

    fn into_vault_error(self) -> VaultError {
        match self {
            Self::PreRename => VaultError::Persistence,
            Self::PostRenameDirectorySync => VaultError::PersistenceUncertain,
        }
    }
}

/// Master-key bytes whose backing memory is explicitly overwritten on drop without
/// relying on external crate dependencies.
#[derive(Clone)]
struct ZeroizedKey([u8; 32]);

impl ZeroizedKey {
    fn new(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    fn as_mut_bytes(&mut self) -> &mut [u8; 32] {
        &mut self.0
    }
}

impl Drop for ZeroizedKey {
    fn drop(&mut self) {
        secure_zero_bytes(&mut self.0);
    }
}

/// Hex-encoded key material whose string backing memory is overwritten on drop.
struct ZeroizedString(String);

impl ZeroizedString {
    fn new(value: String) -> Self {
        Self(value)
    }

    fn as_str(&self) -> &str {
        &self.0
    }
}

impl Drop for ZeroizedString {
    fn drop(&mut self) {
        unsafe {
            for byte in self.0.as_mut_vec().iter_mut() {
                std::ptr::write_volatile(byte, 0);
            }
        }
        std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    }
}

/// Isolated ChaCha20-Poly1305 local secret broker (v0).
/// Keeps raw secrets encrypted in memory, issues HMAC-bound one-use references,
/// and automatically registers every secret with `RedactionRegistry`.
#[derive(Clone)]
pub struct SecretBroker {
    master_key: ZeroizedKey,
    entries: Arc<RwLock<HashMap<String, SealedEntry>>>,
    redaction: RedactionRegistry,
    persistence_path: Option<std::path::PathBuf>,
    #[cfg(test)]
    fail_directory_sync: Arc<std::sync::atomic::AtomicBool>,
}

impl SecretBroker {
    pub fn new(redaction: RedactionRegistry) -> Self {
        let mut master_key = ZeroizedKey::new([0u8; 32]);
        rand::thread_rng().fill_bytes(master_key.as_mut_bytes());
        Self {
            master_key,
            entries: Arc::new(RwLock::new(HashMap::new())),
            redaction,
            persistence_path: None,
            #[cfg(test)]
            fail_directory_sync: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    /// File-backed vault for the real daemon. The master key is random hex in
    /// `master_key_path` (`0600`); entries on disk are already AEAD ciphertext, never plaintext.
    pub fn new_file_backed(
        master_key_path: impl AsRef<std::path::Path>,
        entries_path: impl AsRef<std::path::Path>,
        redaction: RedactionRegistry,
    ) -> std::io::Result<Self> {
        let master_key_path = master_key_path.as_ref();
        if let Some(parent) = master_key_path.parent() {
            std::fs::create_dir_all(parent)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }
        let key_hex = read_or_create_master_key(master_key_path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ =
                std::fs::set_permissions(master_key_path, std::fs::Permissions::from_mode(0o600));
        }
        let mut master_key = ZeroizedKey::new([0u8; 32]);
        for (ix, chunk) in key_hex.as_str().as_bytes().chunks(2).take(32).enumerate() {
            let hex = std::str::from_utf8(chunk).map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "vault master key is not valid hex",
                )
            })?;
            master_key.as_mut_bytes()[ix] = u8::from_str_radix(hex, 16).map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "vault master key is not valid hex",
                )
            })?;
        }
        let entries_path = entries_path.as_ref().to_path_buf();
        let entries: HashMap<String, SealedEntry> = match std::fs::read_to_string(&entries_path) {
            Ok(text) => serde_json::from_str(&text).map_err(|err| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("vault entries file is malformed: {err}"),
                )
            })?,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
            Err(err) => return Err(err),
        };
        let broker = Self {
            master_key,
            entries: Arc::new(RwLock::new(entries)),
            redaction,
            persistence_path: Some(entries_path),
            #[cfg(test)]
            fail_directory_sync: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        broker.rehydrate_file_backed_redactions()?;
        Ok(broker)
    }

    fn rehydrate_file_backed_redactions(&self) -> std::io::Result<()> {
        let cipher = ChaCha20Poly1305::new(Key::from_slice(self.master_key.as_bytes()));
        let guard = self.entries.read().expect("vault lock");
        for entry in guard.values() {
            if entry.consumed || entry.ciphertext.is_empty() || Utc::now() >= entry.expires_at {
                continue;
            }
            let plaintext = cipher
                .decrypt(Nonce::from_slice(&entry.nonce), entry.ciphertext.as_ref())
                .map_err(|_| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "vault entries file contains an undecryptable secret",
                    )
                })?;
            self.register_decrypted_bytes(plaintext).map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "vault entries file contains invalid UTF-8 plaintext",
                )
            })?;
        }
        Ok(())
    }

    fn register_decrypted_bytes(&self, mut plaintext: Vec<u8>) -> Result<(), VaultError> {
        {
            let plaintext_str = std::str::from_utf8(&plaintext).map_err(|_| VaultError::Crypto)?;
            self.redaction.register_secret(plaintext_str);
        }
        secure_zero_bytes(&mut plaintext);
        Ok(())
    }

    fn persist_entries(
        &self,
        entries: &HashMap<String, SealedEntry>,
    ) -> Result<(), SnapshotPersistError> {
        let Some(path) = &self.persistence_path else {
            return Ok(());
        };
        let tmp = path.with_extension(format!("{}.tmp", Uuid::new_v4().simple()));
        let write = (|| -> std::io::Result<()> {
            {
                let mut file = create_new_secret_file_options().open(&tmp)?;
                serde_json::to_writer(&mut file, entries)?;
                file.sync_all()?;
            }
            std::fs::rename(&tmp, path)
        })();
        if write.is_err() {
            let _ = std::fs::remove_file(tmp);
            return Err(SnapshotPersistError::PreRename);
        }
        self.sync_entries_parent_directory(path)
            .map_err(|_| SnapshotPersistError::PostRenameDirectorySync)
    }

    #[cfg(test)]
    fn sync_entries_parent_directory(&self, path: &std::path::Path) -> std::io::Result<()> {
        if self
            .fail_directory_sync
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(std::io::Error::other(
                "injected vault directory synchronization failure",
            ));
        }
        sync_parent_directory(path)
    }

    #[cfg(not(test))]
    fn sync_entries_parent_directory(&self, path: &std::path::Path) -> std::io::Result<()> {
        sync_parent_directory(path)
    }

    // Keep the in-memory and encrypted snapshots consistent while sibling
    // operations are updating the broker. Roll back only while the failed
    // replacement is still invisible; after rename, memory must not resurrect
    // a record that the visible snapshot no longer contains.
    fn remove_entry(
        &self,
        entries: &mut HashMap<String, SealedEntry>,
        id: &str,
    ) -> Result<bool, VaultError> {
        let Some(entry) = entries.remove(id) else {
            // A previous revoke may have renamed the snapshot and then failed its
            // directory sync. A retry must confirm durability before reporting absence.
            if let Some(path) = &self.persistence_path {
                self.sync_entries_parent_directory(path)
                    .map_err(|_| VaultError::PersistenceUncertain)?;
            }
            return Ok(false);
        };
        if let Err(error) = self.persist_entries(entries) {
            if error.allows_memory_rollback() {
                entries.insert(id.to_owned(), entry);
            }
            return Err(error.into_vault_error());
        }
        Ok(true)
    }

    pub fn redaction(&self) -> &RedactionRegistry {
        &self.redaction
    }

    /// Store a secret encrypted at rest, register it with the redaction registry,
    /// and return a scoped, time-limited, one-use `SecretRef`.
    pub fn store_secret(
        &self,
        scope: SecretScope,
        plaintext: &str,
        ttl: Duration,
        one_use: bool,
    ) -> Result<SecretRef, VaultError> {
        // Fail closed on secrets below RedactionRegistry's strict 6 non-whitespace
        // character minimum so the vault can never broker an unredacted secret.
        if !has_minimum_secret_entropy(plaintext) {
            return Err(VaultError::InvalidSecret(
                "secret value must have at least 6 non-whitespace characters and at most 16 KiB so redaction protection is guaranteed"
                    .into(),
            ));
        }
        self.redaction.register_secret(plaintext);

        let cipher = ChaCha20Poly1305::new(Key::from_slice(self.master_key.as_bytes()));
        let mut nonce_bytes = [0u8; 12];
        rand::thread_rng().fill_bytes(&mut nonce_bytes);
        let ciphertext = cipher
            .encrypt(Nonce::from_slice(&nonce_bytes), plaintext.as_bytes())
            .map_err(|_| VaultError::Crypto)?;

        let id = format!("sec_{}", Uuid::new_v4().simple());
        let expires_at = Utc::now() + ttl;
        let mac = self.compute_mac(&id, &scope, expires_at);

        let mut guard = self.entries.write().expect("vault lock");
        guard.insert(
            id.clone(),
            SealedEntry {
                scope,
                nonce: nonce_bytes,
                ciphertext,
                expires_at,
                one_use,
                consumed: false,
            },
        );

        if let Err(error) = self.persist_entries(&guard) {
            if error.allows_memory_rollback() {
                guard.remove(&id);
            }
            return Err(error.into_vault_error());
        }
        Ok(SecretRef {
            id,
            mac,
            expires_at,
        })
    }

    /// Best-effort removal of a freshly stored secret when the durable control-plane
    /// write that was meant to reference it failed (for example an expired or already
    /// fulfilled secret request). This prevents orphan ciphertext entries whose handle
    /// was never recorded anywhere. Redaction registration is intentionally retained:
    /// the plaintext was genuinely sensitive and must stay scrubbed.
    pub fn drop_secret(&self, secret_id: &str) -> bool {
        match self.try_drop_secret(secret_id) {
            Ok(removed) => removed,
            Err(_) => !self
                .entries
                .read()
                .expect("vault lock")
                .contains_key(secret_id),
        }
    }

    /// Durably revoke a credential. A pre-replacement failure leaves its previous binding
    /// intact; a post-replacement directory synchronization failure removes the visible and
    /// in-memory record but returns `PersistenceUncertain` because crash durability is unknown.
    pub fn try_drop_secret(&self, secret_id: &str) -> Result<bool, VaultError> {
        self.remove_entry(&mut self.entries.write().expect("vault lock"), secret_id)
    }

    /// Resolve a secret strictly for the matching scope. Consumes one-use references atomically.
    pub fn resolve_secret(
        &self,
        secret_ref: &SecretRef,
        caller_scope: &SecretScope,
    ) -> Result<String, VaultError> {
        let mut guard = self.entries.write().expect("vault lock");
        let entry = guard
            .get_mut(&secret_ref.id)
            .ok_or(VaultError::NotFoundOrConsumed)?;

        if entry.consumed {
            return Err(VaultError::NotFoundOrConsumed);
        }
        if Utc::now() >= entry.expires_at {
            return Err(VaultError::Expired);
        }
        if &entry.scope != caller_scope {
            return Err(VaultError::ScopeMismatch);
        }
        let expected_mac = self.compute_mac(&secret_ref.id, &entry.scope, entry.expires_at);
        if !constant_time_hex_eq(&expected_mac, &secret_ref.mac) {
            return Err(VaultError::ScopeMismatch);
        }

        let cipher = ChaCha20Poly1305::new(Key::from_slice(self.master_key.as_bytes()));
        let mut plain_bytes = cipher
            .decrypt(Nonce::from_slice(&entry.nonce), entry.ciphertext.as_ref())
            .map_err(|_| VaultError::Crypto)?;

        if entry.one_use {
            if let Err(error) = self.remove_entry(&mut guard, &secret_ref.id) {
                secure_zero_bytes(&mut plain_bytes);
                return Err(error);
            }
        }

        String::from_utf8(plain_bytes).map_err(|_| VaultError::Crypto)
    }

    /// Resolve a secret by opaque `sec_...` ID when a caller supplies a URI reference
    /// (`opensui-secret://sec_...`), enforcing strict scope authorization: the secret must
    /// belong either to the caller's exact `(thread_id, agent_id)` scope or to the
    /// operator-global `("system", "system")` scope (created via `POST /api/secrets` without
    /// a thread binding), and must not be consumed or expired.
    pub fn resolve_secret_by_id_for_scope(
        &self,
        secret_id: &str,
        thread_id: &str,
        agent_id: &str,
    ) -> Result<String, VaultError> {
        // Internal daemon secrets live under ("system", "system") and may NEVER be
        // redeemed by URI reference.
        if thread_id == "system" {
            return Err(VaultError::ScopeMismatch);
        }
        let mut guard = self.entries.write().expect("vault lock");
        let entry = guard
            .get_mut(secret_id)
            .ok_or(VaultError::NotFoundOrConsumed)?;

        if entry.consumed {
            return Err(VaultError::NotFoundOrConsumed);
        }
        if Utc::now() >= entry.expires_at {
            return Err(VaultError::Expired);
        }
        let matches_thread_scope =
            entry.scope.thread_id == thread_id && entry.scope.agent_id == agent_id;
        let matches_global_operator_scope =
            entry.scope.thread_id == "operator-global" && entry.scope.agent_id == "system";
        if !matches_thread_scope && !matches_global_operator_scope {
            return Err(VaultError::ScopeMismatch);
        }

        let cipher = ChaCha20Poly1305::new(Key::from_slice(self.master_key.as_bytes()));
        let mut plain_bytes = cipher
            .decrypt(Nonce::from_slice(&entry.nonce), entry.ciphertext.as_ref())
            .map_err(|_| VaultError::Crypto)?;

        if entry.one_use {
            if let Err(error) = self.remove_entry(&mut guard, secret_id) {
                secure_zero_bytes(&mut plain_bytes);
                return Err(error);
            }
        }

        String::from_utf8(plain_bytes).map_err(|_| VaultError::Crypto)
    }

    /// Re-register plaintexts recovered from encrypted `vault_secrets` rows into the
    /// redaction registry after a daemon restart. SQLite only ever contains AEAD
    /// ciphertext; plaintext exists transiently in memory just long enough to seed
    /// the redaction matcher. Malformed or undecryptable rows fail closed.
    pub async fn rehydrate_redaction_from_db(
        &self,
        pool: &sqlx::SqlitePool,
    ) -> Result<usize, VaultError> {
        let rows: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT nonce_hex, ciphertext_hex, expires_at FROM vault_secrets WHERE consumed = 0",
        )
        .fetch_all(pool)
        .await?;
        let cipher = ChaCha20Poly1305::new(Key::from_slice(self.master_key.as_bytes()));
        let mut registered = 0usize;
        for (nonce_hex, ciphertext_hex, expires_at) in rows {
            if vault_expiry_is_expired(&expires_at) {
                continue;
            }
            let nonce = decode_hex_exact::<12>(&nonce_hex).ok_or(VaultError::Crypto)?;
            let ciphertext = decode_hex(&ciphertext_hex).ok_or(VaultError::Crypto)?;
            let plaintext = cipher
                .decrypt(Nonce::from_slice(&nonce), ciphertext.as_ref())
                .map_err(|_| VaultError::Crypto)?;
            self.register_decrypted_bytes(plaintext)?;
            registered += 1;
        }
        Ok(registered)
    }

    fn compute_mac(&self, id: &str, scope: &SecretScope, expires_at: DateTime<Utc>) -> String {
        let mut hasher = blake3::Hasher::new_keyed(self.master_key.as_bytes());
        hasher.update(id.as_bytes());
        hasher.update(b"|");
        hasher.update(scope.thread_id.as_bytes());
        hasher.update(b"|");
        hasher.update(scope.agent_id.as_bytes());
        hasher.update(b"|");
        hasher.update(scope.label.as_bytes());
        hasher.update(b"|");
        hasher.update(expires_at.to_rfc3339().as_bytes());
        hasher.finalize().to_hex().to_string()
    }
}

fn create_new_secret_file_options() -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(WINDOWS_FILE_FLAG_WRITE_THROUGH);
    }
    options
}

fn sync_parent_directory(path: &std::path::Path) -> std::io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    sync_directory(parent)
}

#[cfg(unix)]
fn sync_directory(path: &std::path::Path) -> std::io::Result<()> {
    std::fs::File::open(path)?.sync_all()
}

#[cfg(windows)]
const WINDOWS_FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
#[cfg(windows)]
const WINDOWS_FILE_FLAG_WRITE_THROUGH: u32 = 0x8000_0000;

#[cfg(windows)]
fn sync_directory(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(WINDOWS_FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?
        .sync_all()
}

#[cfg(not(any(unix, windows)))]
fn sync_directory(_path: &std::path::Path) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "vault directory synchronization is unsupported on this platform",
    ))
}

fn validate_and_sync_master_key(
    existing: ZeroizedString,
    master_key_path: &std::path::Path,
) -> std::io::Result<ZeroizedString> {
    let valid = validate_master_key_hex(existing)?;
    sync_parent_directory(master_key_path)?;
    Ok(valid)
}

fn read_or_create_master_key(master_key_path: &std::path::Path) -> std::io::Result<ZeroizedString> {
    match std::fs::read_to_string(master_key_path) {
        Ok(existing) => {
            validate_and_sync_master_key(ZeroizedString::new(existing), master_key_path)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            const HEX: &[u8; 16] = b"0123456789abcdef";
            let mut key = ZeroizedKey::new([0u8; 32]);
            rand::thread_rng().fill_bytes(key.as_mut_bytes());
            let mut hex = String::with_capacity(64);
            for byte in key.as_bytes() {
                hex.push(HEX[(byte >> 4) as usize] as char);
                hex.push(HEX[(byte & 0x0f) as usize] as char);
            }
            let encoded = ZeroizedString::new(hex);
            // Publish only a complete, file-synced key. Concurrent openers can
            // only see the winning key, including when this writer is interrupted.
            use std::io::Write;
            let parent = master_key_path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or_else(|| std::path::Path::new("."));
            let mut candidate = tempfile::NamedTempFile::new_in(parent)?;
            candidate.write_all(encoded.as_str().as_bytes())?;
            candidate.as_file().sync_all()?;
            match candidate.persist_noclobber(master_key_path) {
                Ok(_) => {
                    sync_parent_directory(master_key_path)?;
                    Ok(encoded)
                }
                Err(err) if err.error.kind() == std::io::ErrorKind::AlreadyExists => {
                    let existing = std::fs::read_to_string(master_key_path)?;
                    validate_and_sync_master_key(ZeroizedString::new(existing), master_key_path)
                }
                Err(err) => Err(err.error),
            }
        }
        Err(err) => Err(err),
    }
}

fn validate_master_key_hex(existing: ZeroizedString) -> std::io::Result<ZeroizedString> {
    let trimmed = existing.as_str().trim();
    if trimmed.len() == 64 && trimmed.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(ZeroizedString::new(trimmed.to_string()))
    } else {
        Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "vault master key is corrupt; refusing to overwrite or replace it",
        ))
    }
}

fn secure_zero_bytes(bytes: &mut [u8]) {
    for byte in bytes.iter_mut() {
        unsafe {
            std::ptr::write_volatile(byte, 0);
        }
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

fn vault_expiry_is_expired(expires_at: &str) -> bool {
    let expires_at = DateTime::parse_from_rfc3339(expires_at)
        .map(|value| value.with_timezone(&Utc))
        .or_else(|_| {
            chrono::NaiveDateTime::parse_from_str(expires_at, "%Y-%m-%d %H:%M:%S%.f")
                .map(|value| value.and_utc())
        })
        .unwrap_or_else(|_| Utc::now() - Duration::seconds(1));
    expires_at <= Utc::now()
}

fn decode_hex(input: &str) -> Option<Vec<u8>> {
    if !input.len().is_multiple_of(2) {
        return None;
    }
    input
        .as_bytes()
        .chunks(2)
        .map(|chunk| {
            std::str::from_utf8(chunk)
                .ok()
                .and_then(|v| u8::from_str_radix(v, 16).ok())
        })
        .collect()
}

fn decode_hex_exact<const N: usize>(input: &str) -> Option<[u8; N]> {
    let bytes = decode_hex(input)?;
    <[u8; N]>::try_from(bytes.as_slice()).ok()
}

fn constant_time_hex_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory_entry_keys(broker: &SecretBroker) -> Vec<String> {
        let mut keys = broker
            .entries
            .read()
            .expect("vault lock")
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        keys.sort();
        keys
    }

    fn assert_memory_matches_snapshot(broker: &SecretBroker, path: &std::path::Path) {
        let memory = {
            let guard = broker.entries.read().expect("vault lock");
            serde_json::to_value(&*guard).expect("serialize in-memory vault entries")
        };
        let disk: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).expect("read vault snapshot"))
                .expect("parse vault snapshot");
        assert!(
            memory == disk,
            "in-memory vault entries differ from the visible encrypted snapshot"
        );
    }

    #[test]
    fn one_use_scoped_secret_ref_enforces_scope_and_single_consumption() {
        let reg = RedactionRegistry::new();
        let broker = SecretBroker::new(reg.clone());
        let scope = SecretScope {
            thread_id: "thr_1".into(),
            agent_id: "agt_1".into(),
            label: "GITHUB_TOKEN".into(),
        };
        let sref = broker
            .store_secret(
                scope.clone(),
                "ghp_super_secret_token_12345",
                Duration::minutes(10),
                true,
            )
            .unwrap();

        // Wrong thread is rejected.
        let wrong = SecretScope {
            thread_id: "thr_other".into(),
            ..scope.clone()
        };
        assert!(matches!(
            broker.resolve_secret(&sref, &wrong),
            Err(VaultError::ScopeMismatch)
        ));

        // Correct scope succeeds once.
        let val = broker.resolve_secret(&sref, &scope).unwrap();
        assert_eq!(val, "ghp_super_secret_token_12345");

        // Second use fails because one-use.
        assert!(matches!(
            broker.resolve_secret(&sref, &scope),
            Err(VaultError::NotFoundOrConsumed)
        ));

        // Redaction registry automatically scrubs it.
        assert!(!reg.redact_text(&format!("leak: {val}")).contains(&val));
    }

    #[tokio::test]
    async fn rehydrates_redaction_from_encrypted_vault_rows() {
        let db = opensui_db::Database::connect_in_memory().await.unwrap();
        let reg = RedactionRegistry::new();
        let broker = SecretBroker::new(reg.clone());
        let plaintext = "restart-secret-canary-123456";
        let cipher = ChaCha20Poly1305::new(Key::from_slice(broker.master_key.as_bytes()));
        let nonce = [7u8; 12];
        let ciphertext = cipher
            .encrypt(Nonce::from_slice(&nonce), plaintext.as_bytes())
            .unwrap();
        let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        sqlx::query(
            "INSERT INTO vault_secrets (id, scope_thread_id, scope_agent_id, scope_label, nonce_hex, ciphertext_hex, expires_at, one_use, consumed, created_at, updated_at) VALUES ('sec_test','thr','agt','LABEL',?,?,datetime('now','+1 day'),0,0,datetime('now'),datetime('now'))",
        )
        .bind(hex(&nonce))
        .bind(hex(&ciphertext))
        .execute(db.pool())
        .await
        .unwrap();

        let count = broker.rehydrate_redaction_from_db(db.pool()).await.unwrap();
        assert_eq!(count, 1);
        assert!(reg.redact_text(plaintext).contains("[REDACTED_SECRET]"));
    }

    #[test]
    fn file_backed_store_revoke_and_one_use_remain_consistent_across_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let key = tmp.path().join("master.key");
        let entries = tmp.path().join("entries.json");
        let broker =
            SecretBroker::new_file_backed(&key, &entries, RedactionRegistry::new()).unwrap();
        let scope = SecretScope {
            thread_id: "fixture".into(),
            agent_id: "app".into(),
            label: "token".into(),
        };
        let persistent_plaintext = "normal-persistent-canary-123456";
        let one_time_plaintext = "normal-one-time-canary-123456";
        let persistent = broker
            .store_secret(
                scope.clone(),
                persistent_plaintext,
                Duration::hours(1),
                false,
            )
            .unwrap();
        let one_time = broker
            .store_secret(scope.clone(), one_time_plaintext, Duration::hours(1), true)
            .unwrap();

        let resolved = broker.resolve_secret(&one_time, &scope).unwrap();
        assert!(resolved == one_time_plaintext);
        assert!(matches!(
            broker.resolve_secret(&one_time, &scope),
            Err(VaultError::NotFoundOrConsumed)
        ));

        let reopened =
            SecretBroker::new_file_backed(&key, &entries, RedactionRegistry::new()).unwrap();
        let resolved = reopened.resolve_secret(&persistent, &scope).unwrap();
        assert!(resolved == persistent_plaintext);
        assert!(matches!(
            reopened.resolve_secret(&one_time, &scope),
            Err(VaultError::NotFoundOrConsumed)
        ));
        assert!(reopened.try_drop_secret(&persistent.id).unwrap());

        let reopened_again =
            SecretBroker::new_file_backed(&key, &entries, RedactionRegistry::new()).unwrap();
        assert!(matches!(
            reopened_again.resolve_secret(&persistent, &scope),
            Err(VaultError::NotFoundOrConsumed)
        ));
    }

    #[test]
    fn post_rename_directory_sync_failure_keeps_visible_state_consistent() {
        let tmp = tempfile::tempdir().unwrap();
        let key = tmp.path().join("master.key");
        let entries = tmp.path().join("entries.json");
        let broker =
            SecretBroker::new_file_backed(&key, &entries, RedactionRegistry::new()).unwrap();
        let scope = SecretScope {
            thread_id: "fixture".into(),
            agent_id: "app".into(),
            label: "token".into(),
        };
        let revocable = broker
            .store_secret(
                scope.clone(),
                "post-rename-revocable-canary-123456",
                Duration::hours(1),
                false,
            )
            .unwrap();
        let one_time = broker
            .store_secret(
                scope.clone(),
                "post-rename-one-time-canary-123456",
                Duration::hours(1),
                true,
            )
            .unwrap();
        let one_time_by_id = broker
            .store_secret(
                scope.clone(),
                "post-rename-id-one-time-canary-123456",
                Duration::hours(1),
                true,
            )
            .unwrap();
        let best_effort = broker
            .store_secret(
                scope.clone(),
                "post-rename-best-effort-canary-123456",
                Duration::hours(1),
                false,
            )
            .unwrap();
        assert_memory_matches_snapshot(&broker, &entries);

        broker
            .fail_directory_sync
            .store(true, std::sync::atomic::Ordering::SeqCst);

        let keys_before_store = memory_entry_keys(&broker);
        assert!(matches!(
            broker.store_secret(
                scope.clone(),
                "post-rename-added-canary-123456",
                Duration::hours(1),
                false,
            ),
            Err(VaultError::PersistenceUncertain)
        ));
        assert_eq!(
            memory_entry_keys(&broker).len(),
            keys_before_store.len() + 1
        );
        assert_memory_matches_snapshot(&broker, &entries);

        assert!(matches!(
            broker.try_drop_secret(&revocable.id),
            Err(VaultError::PersistenceUncertain)
        ));
        assert!(!memory_entry_keys(&broker).contains(&revocable.id));
        assert_memory_matches_snapshot(&broker, &entries);
        assert!(matches!(
            broker.try_drop_secret(&revocable.id),
            Err(VaultError::PersistenceUncertain)
        ));

        assert!(broker.drop_secret(&best_effort.id));
        assert!(!memory_entry_keys(&broker).contains(&best_effort.id));
        assert_memory_matches_snapshot(&broker, &entries);

        assert!(matches!(
            broker.resolve_secret(&one_time, &scope),
            Err(VaultError::PersistenceUncertain)
        ));
        assert!(!memory_entry_keys(&broker).contains(&one_time.id));
        assert_memory_matches_snapshot(&broker, &entries);
        assert!(matches!(
            broker.resolve_secret(&one_time, &scope),
            Err(VaultError::NotFoundOrConsumed)
        ));

        assert!(matches!(
            broker.resolve_secret_by_id_for_scope(&one_time_by_id.id, "fixture", "app"),
            Err(VaultError::PersistenceUncertain)
        ));
        assert!(!memory_entry_keys(&broker).contains(&one_time_by_id.id));
        assert_memory_matches_snapshot(&broker, &entries);
        assert!(matches!(
            broker.resolve_secret_by_id_for_scope(&one_time_by_id.id, "fixture", "app"),
            Err(VaultError::NotFoundOrConsumed)
        ));

        broker
            .fail_directory_sync
            .store(false, std::sync::atomic::Ordering::SeqCst);
        assert!(matches!(broker.try_drop_secret(&revocable.id), Ok(false)));
        let visible_keys = memory_entry_keys(&broker);
        let reopened =
            SecretBroker::new_file_backed(&key, &entries, RedactionRegistry::new()).unwrap();
        assert_eq!(memory_entry_keys(&reopened), visible_keys);
        assert!(!visible_keys.contains(&revocable.id));
        assert!(!visible_keys.contains(&best_effort.id));
        assert!(!visible_keys.contains(&one_time.id));
        assert!(!visible_keys.contains(&one_time_by_id.id));
    }

    #[test]
    fn failed_snapshot_preserves_existing_keys_and_single_use_state() {
        let tmp = tempfile::tempdir().unwrap();
        let key = tmp.path().join("master.key");
        let entries = tmp.path().join("entries.json");
        let saved = tmp.path().join("original.json");
        let broker =
            SecretBroker::new_file_backed(&key, &entries, RedactionRegistry::new()).unwrap();
        let scope = SecretScope {
            thread_id: "fixture".into(),
            agent_id: "app".into(),
            label: "token".into(),
        };
        let reference = broker
            .store_secret(scope.clone(), "fixture-once-key", Duration::hours(1), true)
            .unwrap();
        std::fs::rename(&entries, &saved).unwrap();
        std::fs::create_dir(&entries).unwrap();

        assert!(matches!(
            broker.store_secret(scope.clone(), "another-fixture", Duration::hours(1), false),
            Err(VaultError::Persistence)
        ));
        assert!(matches!(
            broker.try_drop_secret(&reference.id),
            Err(VaultError::Persistence)
        ));
        assert!(!broker.drop_secret(&reference.id));
        assert!(matches!(
            broker.resolve_secret(&reference, &scope),
            Err(VaultError::Persistence)
        ));
        assert!(matches!(
            broker.resolve_secret_by_id_for_scope(&reference.id, "fixture", "app"),
            Err(VaultError::Persistence)
        ));
        assert_eq!(broker.entries.read().unwrap().len(), 1);

        std::fs::remove_dir(&entries).unwrap();
        std::fs::rename(saved, &entries).unwrap();
        assert_eq!(
            broker.resolve_secret(&reference, &scope).unwrap(),
            "fixture-once-key"
        );
        let restarted =
            SecretBroker::new_file_backed(&key, &entries, RedactionRegistry::new()).unwrap();
        assert!(matches!(
            restarted.resolve_secret(&reference, &scope),
            Err(VaultError::NotFoundOrConsumed)
        ));
    }

    #[test]
    fn concurrent_file_backed_writes_survive_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let key = tmp.path().join("master.key");
        let entries = tmp.path().join("entries.json");
        let broker =
            SecretBroker::new_file_backed(&key, &entries, RedactionRegistry::new()).unwrap();
        let scope = SecretScope {
            thread_id: "fixture".into(),
            agent_id: "app".into(),
            label: "token".into(),
        };
        let refs: Vec<_> = (0..12)
            .map(|index| {
                let broker = broker.clone();
                let scope = scope.clone();
                std::thread::spawn(move || {
                    let value = format!("fixture-value-{index}");
                    let reference = broker
                        .store_secret(scope, &value, Duration::hours(1), false)
                        .unwrap();
                    (reference, value)
                })
            })
            .collect();
        let restarted = refs
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect::<Vec<_>>();
        let broker =
            SecretBroker::new_file_backed(&key, &entries, RedactionRegistry::new()).unwrap();
        for (reference, expected) in restarted {
            assert_eq!(broker.resolve_secret(&reference, &scope).unwrap(), expected);
            assert!(broker.try_drop_secret(&reference.id).unwrap());
        }
        assert!(
            serde_json::from_slice::<serde_json::Value>(&std::fs::read(entries).unwrap())
                .unwrap()
                .as_object()
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn file_backed_restart_rehydrates_redaction_canary() {
        let temp = tempfile::tempdir().unwrap();
        let key_path = temp.path().join("vault/master.key");
        let entries_path = temp.path().join("vault/entries.json");
        let scope = SecretScope {
            thread_id: "thr_restart".into(),
            agent_id: "agt_restart".into(),
            label: "RESTART_CANARY".into(),
        };
        {
            let registry = RedactionRegistry::new();
            let broker = SecretBroker::new_file_backed(&key_path, &entries_path, registry).unwrap();
            broker
                .store_secret(
                    scope,
                    "sk-restart-canary-9999",
                    Duration::minutes(10),
                    false,
                )
                .unwrap();
        }

        let fresh_registry = RedactionRegistry::new();
        let _reopened =
            SecretBroker::new_file_backed(&key_path, &entries_path, fresh_registry.clone())
                .unwrap();
        let redacted = fresh_registry.redact_text("leaked sk-restart-canary-9999");
        assert!(!redacted.contains("sk-restart-canary-9999"));
        assert!(redacted.contains("[REDACTED_SECRET]"));
    }
    #[test]
    fn concurrent_first_openers_read_one_complete_master_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault.key");
        let barrier = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        read_or_create_master_key(&path).unwrap()
                    })
                })
                .collect();
            let keys: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
            assert!(keys.iter().all(|key| key.as_str() == keys[0].as_str()));
        });
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn corrupt_master_key_fails_closed_without_overwriting() {
        let temp = tempfile::tempdir().unwrap();
        let key_path = temp.path().join("vault/master.key");
        let entries_path = temp.path().join("vault/entries.json");
        std::fs::create_dir_all(key_path.parent().unwrap()).unwrap();
        std::fs::write(&key_path, "corrupted-not-64-hex").unwrap();
        let before = std::fs::read_to_string(&key_path).unwrap();
        let err =
            match SecretBroker::new_file_backed(&key_path, &entries_path, RedactionRegistry::new())
            {
                Ok(_) => panic!("corrupt master key must fail closed"),
                Err(err) => err,
            };
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(std::fs::read_to_string(&key_path).unwrap(), before);
    }

    #[tokio::test]
    async fn expired_file_and_db_entries_are_not_rehydrated() {
        let temp = tempfile::tempdir().unwrap();
        let key_path = temp.path().join("vault/master.key");
        let entries_path = temp.path().join("vault/entries.json");
        let scope = SecretScope {
            thread_id: "thr_expired".into(),
            agent_id: "agt_expired".into(),
            label: "EXPIRED".into(),
        };
        let plaintext = "restart-only-secret-canary";
        {
            let registry = RedactionRegistry::new();
            let broker = SecretBroker::new_file_backed(&key_path, &entries_path, registry).unwrap();
            broker
                .store_secret(scope, plaintext, Duration::minutes(-1), false)
                .unwrap();
        }
        let fresh = RedactionRegistry::new();
        let _ = SecretBroker::new_file_backed(&key_path, &entries_path, fresh.clone()).unwrap();
        assert_eq!(fresh.redact_text(plaintext), plaintext);

        let db = opensui_db::Database::connect_in_memory().await.unwrap();
        let broker = SecretBroker::new(fresh.clone());
        let cipher = ChaCha20Poly1305::new(Key::from_slice(broker.master_key.as_bytes()));
        let nonce = [8u8; 12];
        let ciphertext = cipher
            .encrypt(Nonce::from_slice(&nonce), plaintext.as_bytes())
            .unwrap();
        let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        sqlx::query(
            "INSERT INTO vault_secrets (id, scope_thread_id, scope_agent_id, scope_label, nonce_hex, ciphertext_hex, expires_at, one_use, consumed, created_at, updated_at) VALUES ('sec_expired','thr','agt','LABEL',?,?,datetime('now','-1 minute'),0,0,datetime('now'),datetime('now'))",
        )
        .bind(hex(&nonce))
        .bind(hex(&ciphertext))
        .execute(db.pool())
        .await
        .unwrap();
        assert_eq!(
            broker.rehydrate_redaction_from_db(db.pool()).await.unwrap(),
            0
        );
        assert_eq!(fresh.redact_text(plaintext), plaintext);
    }

    #[test]
    fn short_secrets_are_rejected_and_system_uri_redemption_is_denied() {
        let registry = RedactionRegistry::new();
        let broker = SecretBroker::new(registry.clone());
        let scope = SecretScope {
            thread_id: "thr_short".into(),
            agent_id: "agt_short".into(),
            label: "SHORT".into(),
        };
        assert!(
            broker
                .store_secret(scope.clone(), "12345", Duration::minutes(5), false)
                .is_err(),
            "vault must refuse secrets shorter than 6 bytes that redaction skips"
        );
        assert!(broker
            .store_secret(scope.clone(), "   ab   ", Duration::minutes(5), false)
            .is_err());
        assert!(
            broker
                .store_secret(scope.clone(), "ab    cd", Duration::minutes(5), false)
                .is_err(),
            "interior whitespace must not satisfy the 6 non-whitespace character minimum"
        );
        assert!(
            !crate::has_minimum_secret_entropy("a b c d e"),
            "5 non-whitespace chars padded with spaces must fail closed"
        );
        assert!(
            crate::has_minimum_secret_entropy("a b c d e f"),
            "6 non-whitespace chars must satisfy minimum entropy"
        );
        registry.register_secret("ab    cd");
        assert_eq!(
            registry.redact_text("ab    cd"),
            "ab    cd",
            "redaction registry must skip sub-threshold interior-whitespace strings consistently"
        );
        let accepted = broker
            .store_secret(scope, "a b c d e f", Duration::minutes(5), false)
            .unwrap();
        assert!(!accepted.id.is_empty());
        assert!(registry
            .redact_text("a b c d e f")
            .contains("[REDACTED_SECRET]"));

        let sys_ref = broker
            .store_secret(
                SecretScope {
                    thread_id: "system".into(),
                    agent_id: "system".into(),
                    label: "notification-webhook:ops".into(),
                },
                "https://hooks.example.com/secret-url-12345",
                Duration::minutes(5),
                false,
            )
            .unwrap();
        assert!(
            broker
                .resolve_secret_by_id_for_scope(&sys_ref.id, "system", "system")
                .is_err(),
            "internal system secrets must never be redeemable via URI scope lookup"
        );

        // Redaction also scrubs JSON keys, built-in mcp_tok_ tokens, and isolates ephemeral forks.
        let tok = "mcp_tok_0123456789abcdef0123456789abcdef";
        let redacted_json = registry.redact_json(&serde_json::json!({
            tok: "ghp_1234567890abcdefghijklmnopqrstuv"
        }));
        assert!(!redacted_json.to_string().contains(tok));
        assert!(!redacted_json.to_string().contains("ghp_1234567890"));
        let forked = registry.fork_ephemeral();
        forked.register_secret("ephemeral-only-secret-canary-999");
        assert!(forked
            .redact_text("ephemeral-only-secret-canary-999")
            .contains("[REDACTED_SECRET]"));
        assert_eq!(
            registry.redact_text("ephemeral-only-secret-canary-999"),
            "ephemeral-only-secret-canary-999"
        );
    }
    #[test]
    fn zeroized_key_drop_overwrites_master_key_bytes() {
        let layout = std::alloc::Layout::new::<ZeroizedKey>();
        assert_eq!(layout.size(), 32);
        unsafe {
            let raw = std::alloc::alloc(layout) as *mut ZeroizedKey;
            assert!(!raw.is_null());
            raw.write(ZeroizedKey::new([0xA5; 32]));
            std::ptr::drop_in_place(raw);
            let bytes = std::slice::from_raw_parts(raw as *const u8, 32);
            assert!(bytes.iter().all(|byte| *byte == 0));
            std::alloc::dealloc(raw as *mut u8, layout);
        }
    }
}
