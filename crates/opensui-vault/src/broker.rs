use std::collections::HashMap;
use std::fmt;
use std::io::Write;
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
    #[error("vault store outcome is uncertain and requires broker reconciliation")]
    PersistenceRecoveryRequired(VaultRecoveryHandle),
    #[error("vault recovery handle is invalid or belongs to a different vault")]
    InvalidRecoveryHandle,
    #[error("vault database error: {0}")]
    Database(#[from] sqlx::Error),
}

/// Opaque, persistable recovery token for a store whose publication outcome is uncertain.
/// It contains neither plaintext nor a bearer MAC and cannot itself redeem the secret.
#[derive(Clone)]
pub struct VaultRecoveryHandle {
    token: String,
}

impl VaultRecoveryHandle {
    pub fn from_token(token: impl Into<String>) -> Self {
        Self {
            token: token.into(),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.token
    }
}

impl fmt::Debug for VaultRecoveryHandle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("VaultRecoveryHandle(<opaque>)")
    }
}

/// Pre-minted, deletion-only cleanup capability for one prospective secret-store ID.
/// Control-plane callers may durably retain its opaque recovery handle before opening
/// the risky vault write. The ticket never contains plaintext, a bearer MAC, scope, or
/// a usable `SecretRef`, and it cannot redeem the secret.
pub struct VaultStoreRecoveryTicket {
    recovery_handle: VaultRecoveryHandle,
}

impl VaultStoreRecoveryTicket {
    pub fn recovery_handle(&self) -> &VaultRecoveryHandle {
        &self.recovery_handle
    }
}

impl fmt::Debug for VaultStoreRecoveryTicket {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("VaultStoreRecoveryTicket(<opaque>)")
    }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum MutationKind {
    Store,
    Remove,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum MutationJournalState {
    Pending,
    Settled,
}

/// Broker-owned recovery record for one snapshot mutation. It contains only an
/// opaque secret ID and mutation metadata: never a MAC, plaintext value, or key.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct MutationJournal {
    version: u8,
    state: MutationJournalState,
    kind: MutationKind,
    secret_id: String,
}

impl MutationJournal {
    fn pending(kind: MutationKind, secret_id: &str) -> Self {
        Self {
            version: 1,
            state: MutationJournalState::Pending,
            kind,
            secret_id: secret_id.to_owned(),
        }
    }

    fn settled(kind: MutationKind, secret_id: &str) -> Self {
        Self {
            state: MutationJournalState::Settled,
            ..Self::pending(kind, secret_id)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DirectorySyncFault {
    Entries,
    Journal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AtomicWriteError {
    PrePublication,
    PostPublicationDirectorySync,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MutationPersistError {
    PrePublication,
    CancelledBeforeSnapshot,
    UnresolvedBeforeSnapshot,
    SnapshotPublicationUncertain,
    CommitSettlementUncertain { settlement_published: bool },
}

impl MutationPersistError {
    fn into_vault_error(self) -> VaultError {
        match self {
            Self::PrePublication | Self::CancelledBeforeSnapshot => VaultError::Persistence,
            Self::UnresolvedBeforeSnapshot
            | Self::SnapshotPublicationUncertain
            | Self::CommitSettlementUncertain { .. } => VaultError::PersistenceUncertain,
        }
    }

    fn rollback_intent_is_durable(self) -> bool {
        match self {
            Self::SnapshotPublicationUncertain => true,
            Self::CommitSettlementUncertain {
                settlement_published,
            } => !settlement_published,
            Self::PrePublication
            | Self::CancelledBeforeSnapshot
            | Self::UnresolvedBeforeSnapshot => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StoreRollbackOutcome {
    RolledBack,
    ReconciliationDurable,
    Uncertain,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct UncertainMutation {
    secret_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SnapshotPersistError {
    PreRename,
    PostRenameDirectorySync,
    SettleJournal,
}

impl SnapshotPersistError {
    fn into_vault_error(self) -> VaultError {
        match self {
            Self::PreRename | Self::PostRenameDirectorySync | Self::SettleJournal => {
                VaultError::PersistenceUncertain
            }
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
    uncertain_mutation: Arc<RwLock<Option<UncertainMutation>>>,
    redaction: RedactionRegistry,
    persistence_path: Option<std::path::PathBuf>,
    #[cfg(any(test, feature = "fault-injection"))]
    fail_directory_sync: Arc<std::sync::atomic::AtomicBool>,
    #[cfg(any(test, feature = "fault-injection"))]
    entries_write_calls: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(any(test, feature = "fault-injection"))]
    fail_entries_pre_publication_on_call: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(any(test, feature = "fault-injection"))]
    fail_entries_pre_publication_count: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(any(test, feature = "fault-injection"))]
    fail_entries_pre_publication_start_call: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(any(test, feature = "fault-injection"))]
    journal_write_calls: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(any(test, feature = "fault-injection"))]
    fail_journal_pre_publication_on_call: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(any(test, feature = "fault-injection"))]
    fail_journal_directory_sync: Arc<std::sync::atomic::AtomicBool>,
    #[cfg(any(test, feature = "fault-injection"))]
    journal_directory_sync_calls: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(any(test, feature = "fault-injection"))]
    fail_journal_directory_sync_on_call: Arc<std::sync::atomic::AtomicUsize>,
}

impl SecretBroker {
    pub fn new(redaction: RedactionRegistry) -> Self {
        let mut master_key = ZeroizedKey::new([0u8; 32]);
        rand::thread_rng().fill_bytes(master_key.as_mut_bytes());
        Self {
            master_key,
            entries: Arc::new(RwLock::new(HashMap::new())),
            uncertain_mutation: Arc::new(RwLock::new(None)),
            redaction,
            persistence_path: None,
            #[cfg(any(test, feature = "fault-injection"))]
            fail_directory_sync: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            #[cfg(any(test, feature = "fault-injection"))]
            entries_write_calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            #[cfg(any(test, feature = "fault-injection"))]
            fail_entries_pre_publication_on_call: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            #[cfg(any(test, feature = "fault-injection"))]
            fail_entries_pre_publication_count: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            #[cfg(any(test, feature = "fault-injection"))]
            fail_entries_pre_publication_start_call: Arc::new(std::sync::atomic::AtomicUsize::new(
                0,
            )),
            #[cfg(any(test, feature = "fault-injection"))]
            journal_write_calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            #[cfg(any(test, feature = "fault-injection"))]
            fail_journal_pre_publication_on_call: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            #[cfg(any(test, feature = "fault-injection"))]
            fail_journal_directory_sync: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            #[cfg(any(test, feature = "fault-injection"))]
            journal_directory_sync_calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            #[cfg(any(test, feature = "fault-injection"))]
            fail_journal_directory_sync_on_call: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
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
        let key_directory = parent_directory(master_key_path);
        prepare_vault_directory(key_directory)?;
        #[cfg(unix)]
        if key_directory != std::path::Path::new(".") && key_directory.parent().is_some() {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(key_directory, std::fs::Permissions::from_mode(0o700));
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
        prepare_vault_directory(parent_directory(&entries_path))?;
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
            uncertain_mutation: Arc::new(RwLock::new(None)),
            redaction,
            persistence_path: Some(entries_path),
            #[cfg(any(test, feature = "fault-injection"))]
            fail_directory_sync: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            #[cfg(any(test, feature = "fault-injection"))]
            entries_write_calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            #[cfg(any(test, feature = "fault-injection"))]
            fail_entries_pre_publication_on_call: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            #[cfg(any(test, feature = "fault-injection"))]
            fail_entries_pre_publication_count: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            #[cfg(any(test, feature = "fault-injection"))]
            fail_entries_pre_publication_start_call: Arc::new(std::sync::atomic::AtomicUsize::new(
                0,
            )),
            #[cfg(any(test, feature = "fault-injection"))]
            journal_write_calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            #[cfg(any(test, feature = "fault-injection"))]
            fail_journal_pre_publication_on_call: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            #[cfg(any(test, feature = "fault-injection"))]
            fail_journal_directory_sync: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            #[cfg(any(test, feature = "fault-injection"))]
            journal_directory_sync_calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            #[cfg(any(test, feature = "fault-injection"))]
            fail_journal_directory_sync_on_call: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        };
        {
            let mut guard = broker.entries.write().expect("vault lock");
            broker
                .reconcile_outstanding_mutation(&mut guard)
                .map_err(|_| {
                    std::io::Error::other(
                        "vault mutation recovery could not be completed; retry after repairing the vault directory",
                    )
                })?;
        }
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

    fn recovery_handle_key(&self) -> ZeroizedKey {
        let mut key = ZeroizedKey::new([0u8; 32]);
        let mut hasher = blake3::Hasher::new_keyed(self.master_key.as_bytes());
        hasher.update(b"opensui-vault-recovery-handle-v1");
        key.as_mut_bytes()
            .copy_from_slice(hasher.finalize().as_bytes());
        key
    }

    /// Seal a deletion-only capability for an existing binding, including expired
    /// references. Authenticating its original scope does not read the secret.
    pub fn recovery_handle_for_reference(
        &self,
        reference: &SecretRef,
        scope: &SecretScope,
    ) -> Result<VaultRecoveryHandle, VaultError> {
        let expected = self.compute_mac(&reference.id, scope, reference.expires_at);
        if !constant_time_hex_eq(&expected, &reference.mac) {
            return Err(VaultError::ScopeMismatch);
        }
        Ok(self.recovery_handle_for(&reference.id))
    }

    fn recovery_handle_for(&self, secret_id: &str) -> VaultRecoveryHandle {
        let key = self.recovery_handle_key();
        let cipher = ChaCha20Poly1305::new(Key::from_slice(key.as_bytes()));
        let mut nonce = [0u8; 12];
        rand::thread_rng().fill_bytes(&mut nonce);
        let ciphertext = cipher
            .encrypt(Nonce::from_slice(&nonce), secret_id.as_bytes())
            .expect("short opaque vault secret IDs always fit AEAD payload limits");
        VaultRecoveryHandle::from_token(format!(
            "osv1.{}.{}",
            encode_hex(&nonce),
            encode_hex(&ciphertext)
        ))
    }

    fn decode_recovery_handle(&self, handle: &VaultRecoveryHandle) -> Result<String, VaultError> {
        let mut parts = handle.as_str().split('.');
        if parts.next() != Some("osv1") {
            return Err(VaultError::InvalidRecoveryHandle);
        }
        let Some(nonce_hex) = parts.next() else {
            return Err(VaultError::InvalidRecoveryHandle);
        };
        let Some(ciphertext_hex) = parts.next() else {
            return Err(VaultError::InvalidRecoveryHandle);
        };
        if parts.next().is_some() {
            return Err(VaultError::InvalidRecoveryHandle);
        }
        let nonce = decode_hex_exact::<12>(nonce_hex).ok_or(VaultError::InvalidRecoveryHandle)?;
        let ciphertext = decode_hex(ciphertext_hex).ok_or(VaultError::InvalidRecoveryHandle)?;
        let key = self.recovery_handle_key();
        let cipher = ChaCha20Poly1305::new(Key::from_slice(key.as_bytes()));
        let plaintext = cipher
            .decrypt(Nonce::from_slice(&nonce), ciphertext.as_ref())
            .map_err(|_| VaultError::InvalidRecoveryHandle)?;
        let secret_id =
            String::from_utf8(plaintext).map_err(|_| VaultError::InvalidRecoveryHandle)?;
        if !secret_id.starts_with("sec_") {
            return Err(VaultError::InvalidRecoveryHandle);
        }
        Ok(secret_id)
    }

    fn mutation_journal_path(&self) -> Option<std::path::PathBuf> {
        self.persistence_path
            .as_ref()
            .map(|path| mutation_journal_path(path))
    }

    fn read_mutation_journal(&self) -> std::io::Result<Option<MutationJournal>> {
        let Some(path) = self.mutation_journal_path() else {
            return Ok(None);
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err),
        };
        let journal: MutationJournal = serde_json::from_str(&text).map_err(|err| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("vault mutation journal is malformed: {err}"),
            )
        })?;
        if journal.version != 1 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "vault mutation journal version is unsupported",
            ));
        }
        Ok(Some(journal))
    }

    fn write_mutation_journal(&self, journal: &MutationJournal) -> Result<(), AtomicWriteError> {
        let Some(path) = self.mutation_journal_path() else {
            return Ok(());
        };
        let encoded = serde_json::to_vec(journal).map_err(|_| AtomicWriteError::PrePublication)?;
        self.write_file_atomically(&path, &encoded, DirectorySyncFault::Journal)
    }

    fn reconcile_pending_journal(
        &self,
        entries: &mut HashMap<String, SealedEntry>,
        journal: &MutationJournal,
    ) -> Result<(), SnapshotPersistError> {
        let mut repaired = entries.clone();
        if repaired.remove(&journal.secret_id).is_some() {
            match self.persist_entries_snapshot(&repaired) {
                Ok(()) => {
                    *entries = repaired;
                }
                Err(error) => {
                    if matches!(error, AtomicWriteError::PostPublicationDirectorySync) {
                        *entries = repaired;
                    }
                    return Err(match error {
                        AtomicWriteError::PrePublication => SnapshotPersistError::PreRename,
                        AtomicWriteError::PostPublicationDirectorySync => {
                            SnapshotPersistError::PostRenameDirectorySync
                        }
                    });
                }
            }
        } else if let Some(path) = &self.persistence_path {
            // The visible snapshot may already be repaired by an earlier uncertain
            // cleanup. Do not settle the intent until that visible absence itself
            // is known durable; otherwise a crash could still resurrect the hidden
            // store or revoked credential from the pre-cleanup replacement.
            self.sync_target_parent_directory(path, DirectorySyncFault::Entries)
                .map_err(|_| SnapshotPersistError::PostRenameDirectorySync)?;
        }
        self.write_mutation_journal(&MutationJournal::settled(journal.kind, &journal.secret_id))
            .map_err(|_| SnapshotPersistError::SettleJournal)
    }

    /// Reconcile the single outstanding mutation before another mutation may
    /// overwrite its fixed journal slot. Pending always means the identified
    /// secret must be absent: uncommitted stores were never exposed, while
    /// removals and one-use consumption fail closed toward destruction.
    fn reconcile_pending_mutation(
        &self,
        entries: &mut HashMap<String, SealedEntry>,
    ) -> Result<(), SnapshotPersistError> {
        let journal = self
            .read_mutation_journal()
            .map_err(|_| SnapshotPersistError::SettleJournal)?;
        let Some(journal) = journal else {
            return Ok(());
        };
        if journal.state != MutationJournalState::Pending {
            return Ok(());
        }
        self.reconcile_pending_journal(entries, &journal)
    }

    fn mark_uncertain_mutation(&self, secret_id: &str) {
        let mut guard = self.uncertain_mutation.write().expect("vault lock");
        if guard.is_none() {
            *guard = Some(UncertainMutation {
                secret_id: secret_id.to_owned(),
            });
        }
    }

    fn clear_uncertain_mutation(&self, secret_id: &str) {
        let mut guard = self.uncertain_mutation.write().expect("vault lock");
        if guard
            .as_ref()
            .is_some_and(|mutation| mutation.secret_id == secret_id)
        {
            *guard = None;
        }
    }

    fn reconcile_tracked_uncertain_mutation(
        &self,
        entries: &mut HashMap<String, SealedEntry>,
        tracked: &UncertainMutation,
    ) -> Result<(), SnapshotPersistError> {
        let journal = self
            .read_mutation_journal()
            .map_err(|_| SnapshotPersistError::SettleJournal)?;
        match journal {
            Some(journal) if journal.secret_id != tracked.secret_id => {
                Err(SnapshotPersistError::SettleJournal)
            }
            Some(journal) if journal.state == MutationJournalState::Pending => {
                self.reconcile_pending_journal(entries, &journal)?;
                self.clear_uncertain_mutation(&tracked.secret_id);
                Ok(())
            }
            Some(_) | None => {
                if let Some(path) = self.mutation_journal_path() {
                    self.sync_target_parent_directory(&path, DirectorySyncFault::Journal)
                        .map_err(|_| SnapshotPersistError::PostRenameDirectorySync)?;
                }
                self.clear_uncertain_mutation(&tracked.secret_id);
                Ok(())
            }
        }
    }

    fn reconcile_outstanding_mutation(
        &self,
        entries: &mut HashMap<String, SealedEntry>,
    ) -> Result<(), SnapshotPersistError> {
        let tracked = self.uncertain_mutation.read().expect("vault lock").clone();
        if let Some(tracked) = tracked {
            self.reconcile_tracked_uncertain_mutation(entries, &tracked)
        } else {
            self.reconcile_pending_mutation(entries)
        }
    }

    fn write_file_atomically(
        &self,
        path: &std::path::Path,
        encoded: &[u8],
        fault: DirectorySyncFault,
    ) -> Result<(), AtomicWriteError> {
        #[cfg(any(test, feature = "fault-injection"))]
        let write_call = self.note_write_attempt(fault);
        let tmp = path.with_extension(format!("{}.tmp", Uuid::new_v4().simple()));
        let write = (|| -> std::io::Result<()> {
            let mut file = create_new_secret_file_options().open(&tmp)?;
            file.write_all(encoded)?;
            file.sync_all()
        })();
        if write.is_err() {
            let _ = std::fs::remove_file(tmp);
            return Err(AtomicWriteError::PrePublication);
        }
        #[cfg(any(test, feature = "fault-injection"))]
        if self.should_fail_pre_publication(fault, write_call) {
            let _ = std::fs::remove_file(tmp);
            return Err(AtomicWriteError::PrePublication);
        }
        if replace_file_write_through(&tmp, path).is_err() {
            let _ = std::fs::remove_file(tmp);
            return Err(AtomicWriteError::PrePublication);
        }
        self.sync_target_parent_directory(path, fault)
            .map_err(|_| AtomicWriteError::PostPublicationDirectorySync)
    }

    #[cfg(any(test, feature = "fault-injection"))]
    fn note_write_attempt(&self, fault: DirectorySyncFault) -> usize {
        match fault {
            DirectorySyncFault::Entries => {
                self.entries_write_calls
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                    + 1
            }
            DirectorySyncFault::Journal => {
                self.journal_write_calls
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                    + 1
            }
        }
    }

    #[cfg(any(test, feature = "fault-injection"))]
    fn should_fail_pre_publication(&self, fault: DirectorySyncFault, write_call: usize) -> bool {
        let entries_start = self
            .fail_entries_pre_publication_start_call
            .load(std::sync::atomic::Ordering::SeqCst);
        if fault == DirectorySyncFault::Entries && entries_start != 0 && write_call >= entries_start
        {
            let mut remaining = self
                .fail_entries_pre_publication_count
                .load(std::sync::atomic::Ordering::SeqCst);
            while remaining != 0 {
                match self.fail_entries_pre_publication_count.compare_exchange(
                    remaining,
                    remaining - 1,
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::SeqCst,
                ) {
                    Ok(_) => return true,
                    Err(actual) => remaining = actual,
                }
            }
        }
        let configured = match fault {
            DirectorySyncFault::Entries => &self.fail_entries_pre_publication_on_call,
            DirectorySyncFault::Journal => &self.fail_journal_pre_publication_on_call,
        };
        configured.load(std::sync::atomic::Ordering::SeqCst) == write_call
    }

    fn persist_entries_snapshot(
        &self,
        entries: &HashMap<String, SealedEntry>,
    ) -> Result<(), AtomicWriteError> {
        let Some(path) = &self.persistence_path else {
            return Ok(());
        };
        let encoded = serde_json::to_vec(entries).map_err(|_| AtomicWriteError::PrePublication)?;
        self.write_file_atomically(path, &encoded, DirectorySyncFault::Entries)
    }

    /// Persist one mutation using a fixed, broker-owned before-image intent.
    /// The pending record is durable before the snapshot is replaced; the
    /// settled record is durable before a store handle or removal success is
    /// returned. Recovery therefore never depends on a caller retaining the
    /// secret handle after an uncertain replacement.
    fn persist_entries(
        &self,
        entries: &HashMap<String, SealedEntry>,
        kind: MutationKind,
        secret_id: &str,
    ) -> Result<(), MutationPersistError> {
        if self.persistence_path.is_none() {
            return Ok(());
        }
        let pending = MutationJournal::pending(kind, secret_id);
        if let Err(error) = self.write_mutation_journal(&pending) {
            return Err(match error {
                AtomicWriteError::PrePublication => MutationPersistError::PrePublication,
                AtomicWriteError::PostPublicationDirectorySync => {
                    if self
                        .write_mutation_journal(&MutationJournal::settled(kind, secret_id))
                        .is_ok()
                    {
                        MutationPersistError::CancelledBeforeSnapshot
                    } else {
                        self.mark_uncertain_mutation(secret_id);
                        MutationPersistError::UnresolvedBeforeSnapshot
                    }
                }
            });
        }

        match self.persist_entries_snapshot(entries) {
            Ok(()) => match self.write_mutation_journal(&MutationJournal::settled(kind, secret_id))
            {
                Ok(()) => Ok(()),
                Err(AtomicWriteError::PrePublication) => {
                    Err(MutationPersistError::CommitSettlementUncertain {
                        settlement_published: false,
                    })
                }
                Err(AtomicWriteError::PostPublicationDirectorySync) => {
                    Err(MutationPersistError::CommitSettlementUncertain {
                        settlement_published: true,
                    })
                }
            },
            Err(AtomicWriteError::PrePublication) => {
                if self
                    .write_mutation_journal(&MutationJournal::settled(kind, secret_id))
                    .is_ok()
                {
                    Err(MutationPersistError::CancelledBeforeSnapshot)
                } else {
                    self.mark_uncertain_mutation(secret_id);
                    Err(MutationPersistError::UnresolvedBeforeSnapshot)
                }
            }
            Err(AtomicWriteError::PostPublicationDirectorySync) => {
                Err(MutationPersistError::SnapshotPublicationUncertain)
            }
        }
    }

    /// Best-effort immediate undo for an uncertain store. A durable pending
    /// marker is itself a rollback decision; without either that decision or a
    /// durable undo, the caller must receive a recovery handle instead of a
    /// false definite failure.
    fn rollback_uncertain_store(
        &self,
        entries: &mut HashMap<String, SealedEntry>,
        id: &str,
        rollback_intent_is_durable: bool,
    ) -> StoreRollbackOutcome {
        let pending_restored = rollback_intent_is_durable
            || self
                .write_mutation_journal(&MutationJournal::pending(MutationKind::Store, id))
                .is_ok();
        let mut repaired = entries.clone();
        repaired.remove(id);
        match self.persist_entries_snapshot(&repaired) {
            Ok(()) => {
                *entries = repaired;
                let _ =
                    self.write_mutation_journal(&MutationJournal::settled(MutationKind::Store, id));
                StoreRollbackOutcome::RolledBack
            }
            Err(error) => {
                // Live reconciliation uses this map as the visible snapshot. A durable
                // intent still needs to remove the ciphertext if rollback never renamed.
                if matches!(error, AtomicWriteError::PostPublicationDirectorySync) {
                    entries.remove(id);
                }
                if pending_restored {
                    StoreRollbackOutcome::ReconciliationDurable
                } else {
                    self.mark_uncertain_mutation(id);
                    StoreRollbackOutcome::Uncertain
                }
            }
        }
    }

    #[cfg(any(test, feature = "fault-injection"))]
    fn sync_target_parent_directory(
        &self,
        path: &std::path::Path,
        fault: DirectorySyncFault,
    ) -> std::io::Result<()> {
        let injected = match fault {
            DirectorySyncFault::Entries => self
                .fail_directory_sync
                .load(std::sync::atomic::Ordering::SeqCst),
            DirectorySyncFault::Journal => {
                let call = self
                    .journal_directory_sync_calls
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                    + 1;
                self.fail_journal_directory_sync
                    .load(std::sync::atomic::Ordering::SeqCst)
                    || self
                        .fail_journal_directory_sync_on_call
                        .load(std::sync::atomic::Ordering::SeqCst)
                        == call
            }
        };
        if injected {
            return Err(std::io::Error::other(
                "injected vault directory synchronization failure",
            ));
        }
        sync_parent_directory(path)
    }

    #[cfg(not(any(test, feature = "fault-injection")))]
    fn sync_target_parent_directory(
        &self,
        path: &std::path::Path,
        _fault: DirectorySyncFault,
    ) -> std::io::Result<()> {
        sync_parent_directory(path)
    }

    fn sync_entries_parent_directory(&self, path: &std::path::Path) -> std::io::Result<()> {
        self.sync_target_parent_directory(path, DirectorySyncFault::Entries)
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
        // A fixed journal slot can describe only one mutation. Finish any prior
        // recovery before overwriting it, including revocations whose caller-visible
        // metadata may already have been removed.
        if let Err(error) = self.reconcile_outstanding_mutation(entries) {
            return Err(error.into_vault_error());
        }
        let Some(entry) = entries.remove(id) else {
            // A previous revoke may have renamed the snapshot and then failed its
            // directory sync. A retry must confirm durability before reporting absence.
            if let Some(path) = &self.persistence_path {
                self.sync_entries_parent_directory(path)
                    .map_err(|_| VaultError::PersistenceUncertain)?;
            }
            return Ok(false);
        };
        if let Err(error) = self.persist_entries(entries, MutationKind::Remove, id) {
            if matches!(
                error,
                MutationPersistError::PrePublication
                    | MutationPersistError::CancelledBeforeSnapshot
                    | MutationPersistError::UnresolvedBeforeSnapshot
            ) {
                entries.insert(id.to_owned(), entry);
            }
            return Err(error.into_vault_error());
        }
        Ok(true)
    }

    pub fn redaction(&self) -> &RedactionRegistry {
        &self.redaction
    }

    /// Test-only deterministic fault script used by cross-crate recovery integration
    /// tests. It makes the next file-backed store reach the recovery-required path and
    /// makes the first immediate cleanup write fail too; a restarted broker has no fault
    /// state and can reconcile normally. Never enable this feature for production builds.
    #[cfg(feature = "fault-injection")]
    pub fn inject_uncertain_store_recovery_required_with_cleanup_failure(&self) {
        use std::sync::atomic::Ordering;
        self.fail_directory_sync.store(false, Ordering::SeqCst);
        self.entries_write_calls.store(0, Ordering::SeqCst);
        self.fail_entries_pre_publication_on_call
            .store(0, Ordering::SeqCst);
        self.fail_entries_pre_publication_count
            .store(2, Ordering::SeqCst);
        self.fail_entries_pre_publication_start_call
            .store(2, Ordering::SeqCst);
        self.journal_write_calls.store(0, Ordering::SeqCst);
        self.fail_journal_pre_publication_on_call
            .store(3, Ordering::SeqCst);
        self.fail_journal_directory_sync
            .store(false, Ordering::SeqCst);
        self.journal_directory_sync_calls.store(0, Ordering::SeqCst);
        self.fail_journal_directory_sync_on_call
            .store(2, Ordering::SeqCst);
    }

    /// Mint a deletion-only recovery ticket for one prospective store. The engine can
    /// durably reserve `ticket.recovery_handle()` in private control-plane storage before
    /// opening the risky vault mutation; the ticket itself never grants secret access.
    pub fn prepare_store_recovery_ticket(&self) -> VaultStoreRecoveryTicket {
        let secret_id = format!("sec_{}", Uuid::new_v4().simple());
        let recovery_handle = self.recovery_handle_for(&secret_id);
        VaultStoreRecoveryTicket { recovery_handle }
    }

    /// Store a secret encrypted at rest, register it with the redaction registry,
    /// and return a scoped, time-limited, one-use `SecretRef`. If ciphertext publication
    /// can neither be proven absent nor durably scheduled for rollback, the error carries
    /// an opaque `VaultRecoveryHandle` instead of falsely reporting a definite no-op.
    pub fn store_secret(
        &self,
        scope: SecretScope,
        plaintext: &str,
        ttl: Duration,
        one_use: bool,
    ) -> Result<SecretRef, VaultError> {
        let ticket = self.prepare_store_recovery_ticket();
        self.store_secret_with_recovery_ticket(ticket, scope, plaintext, ttl, one_use)
    }

    /// Store using a pre-minted deletion-only recovery ticket. This is the same mutation
    /// contract as `store_secret`; the only difference is that the caller could durably
    /// reserve the opaque cleanup handle before the risky publication began.
    pub fn store_secret_with_recovery_ticket(
        &self,
        ticket: VaultStoreRecoveryTicket,
        scope: SecretScope,
        plaintext: &str,
        ttl: Duration,
        one_use: bool,
    ) -> Result<SecretRef, VaultError> {
        let recovery_handle = ticket.recovery_handle;
        let id = self.decode_recovery_handle(&recovery_handle)?;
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

        let expires_at = Utc::now() + ttl;
        let mac = self.compute_mac(&id, &scope, expires_at);

        let mut guard = self.entries.write().expect("vault lock");
        if let Err(error) = self.reconcile_outstanding_mutation(&mut guard) {
            return Err(error.into_vault_error());
        }
        if guard.contains_key(&id) {
            return Err(VaultError::Crypto);
        }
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

        if let Err(error) = self.persist_entries(&guard, MutationKind::Store, &id) {
            let vault_error = match error {
                MutationPersistError::PrePublication
                | MutationPersistError::CancelledBeforeSnapshot
                | MutationPersistError::UnresolvedBeforeSnapshot => {
                    guard.remove(&id);
                    error.into_vault_error()
                }
                MutationPersistError::SnapshotPublicationUncertain
                | MutationPersistError::CommitSettlementUncertain { .. } => {
                    match self.rollback_uncertain_store(
                        &mut guard,
                        &id,
                        error.rollback_intent_is_durable(),
                    ) {
                        StoreRollbackOutcome::Uncertain => {
                            VaultError::PersistenceRecoveryRequired(recovery_handle)
                        }
                        StoreRollbackOutcome::RolledBack
                        | StoreRollbackOutcome::ReconciliationDurable => error.into_vault_error(),
                    }
                }
            };
            return Err(vault_error);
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

    /// Durably revoke a credential. Only a pre-publication failure or a pre-snapshot
    /// intent whose cancellation was durably written leaves its previous binding intact.
    /// Unproven cancellation or replacement durability returns `PersistenceUncertain`;
    /// the broker fails closed until its mutation journal is reconciled.
    pub fn try_drop_secret(&self, secret_id: &str) -> Result<bool, VaultError> {
        self.remove_entry(&mut self.entries.write().expect("vault lock"), secret_id)
    }

    /// Reconcile an uncertain failed store by removing any ciphertext that may have been
    /// published for it. The opaque handle never grants redemption of the secret.
    /// Both success values confirm durable absence. A pending journal can complete
    /// removal before the explicit lookup and therefore yield `false`.
    pub fn reconcile_uncertain_store(
        &self,
        handle: &VaultRecoveryHandle,
    ) -> Result<bool, VaultError> {
        let secret_id = self.decode_recovery_handle(handle)?;
        self.try_drop_secret(&secret_id)
    }

    /// Resolve a secret strictly for the matching scope. Consumes one-use references atomically.
    pub fn resolve_secret(
        &self,
        secret_ref: &SecretRef,
        caller_scope: &SecretScope,
    ) -> Result<String, VaultError> {
        let mut guard = self.entries.write().expect("vault lock");
        if let Err(error) = self.reconcile_outstanding_mutation(&mut guard) {
            return Err(error.into_vault_error());
        }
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
        if let Err(error) = self.reconcile_outstanding_mutation(&mut guard) {
            return Err(error.into_vault_error());
        }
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

fn parent_directory(path: &std::path::Path) -> &std::path::Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."))
}

fn mutation_journal_path(entries_path: &std::path::Path) -> std::path::PathBuf {
    let file_name = entries_path
        .file_name()
        .unwrap_or_else(|| std::ffi::OsStr::new("vault-entries"));
    let mut journal_name = file_name.to_os_string();
    journal_name.push(".journal");
    parent_directory(entries_path).join(journal_name)
}

fn prepare_vault_directory(path: &std::path::Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)?;
    ensure_supported_vault_directory(path)
}

#[cfg(not(windows))]
fn ensure_supported_vault_directory(_path: &std::path::Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(not(windows))]
fn replace_file_write_through(
    source: &std::path::Path,
    target: &std::path::Path,
) -> std::io::Result<()> {
    std::fs::rename(source, target)
}

#[cfg(windows)]
fn replace_file_write_through(
    source: &std::path::Path,
    target: &std::path::Path,
) -> std::io::Result<()> {
    windows_move_file(source, target, true)
}

#[cfg(not(windows))]
fn persist_candidate_noclobber(
    candidate: tempfile::NamedTempFile,
    target: &std::path::Path,
) -> std::io::Result<()> {
    candidate
        .persist_noclobber(target)
        .map(|_| ())
        .map_err(|err| err.error)
}

#[cfg(windows)]
fn persist_candidate_noclobber(
    candidate: tempfile::NamedTempFile,
    target: &std::path::Path,
) -> std::io::Result<()> {
    let mut source = candidate.into_temp_path();
    match windows_move_file(&source, target, false) {
        Ok(()) => {
            // The move consumed the source name. Do not let TempPath cleanup race
            // another file that could later reuse that name.
            source.disable_cleanup(true);
            Ok(())
        }
        Err(error) => Err(error),
    }
}

#[cfg(windows)]
const WINDOWS_MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
#[cfg(windows)]
const WINDOWS_MOVEFILE_WRITE_THROUGH: u32 = 0x8;
#[cfg(windows)]
const WINDOWS_DRIVE_FIXED: u32 = 3;
#[cfg(windows)]
const WINDOWS_ERROR_FILE_EXISTS: i32 = 80;
#[cfg(windows)]
const WINDOWS_ERROR_ALREADY_EXISTS: i32 = 183;

#[cfg(windows)]
type WindowsHandle = *mut std::ffi::c_void;

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn MoveFileExW(existing_file_name: *const u16, new_file_name: *const u16, flags: u32) -> i32;
    fn GetVolumePathNameW(
        file_name: *const u16,
        volume_path_name: *mut u16,
        buffer_length: u32,
    ) -> i32;
    fn GetDriveTypeW(root_path_name: *const u16) -> u32;
    fn GetVolumeInformationByHandleW(
        file: WindowsHandle,
        volume_name_buffer: *mut u16,
        volume_name_size: u32,
        volume_serial_number: *mut u32,
        maximum_component_length: *mut u32,
        file_system_flags: *mut u32,
        file_system_name_buffer: *mut u16,
        file_system_name_size: u32,
    ) -> i32;
}

#[cfg(windows)]
fn wide_nullterminated(path: &std::path::Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(windows)]
fn windows_move_file(
    source: &std::path::Path,
    target: &std::path::Path,
    replace_existing: bool,
) -> std::io::Result<()> {
    let source_wide = wide_nullterminated(source);
    let target_wide = wide_nullterminated(target);
    let mut flags = WINDOWS_MOVEFILE_WRITE_THROUGH;
    if replace_existing {
        flags |= WINDOWS_MOVEFILE_REPLACE_EXISTING;
    }
    if unsafe { MoveFileExW(source_wide.as_ptr(), target_wide.as_ptr(), flags) } == 0 {
        let error = std::io::Error::last_os_error();
        if !replace_existing
            && matches!(
                error.raw_os_error(),
                Some(WINDOWS_ERROR_FILE_EXISTS | WINDOWS_ERROR_ALREADY_EXISTS)
            )
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "vault destination already exists",
            ));
        }
        return Err(error);
    }
    Ok(())
}

#[cfg(windows)]
fn unsupported_windows_vault_directory() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "vault directory must be on a fixed local NTFS volume; move the OpenSUI data directory to local NTFS storage",
    )
}

#[cfg(windows)]
fn ensure_supported_vault_directory(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;

    let canonical = std::fs::canonicalize(path)?;
    let input = wide_nullterminated(&canonical);
    let mut volume_root = vec![0u16; 1024];
    if unsafe {
        GetVolumePathNameW(
            input.as_ptr(),
            volume_root.as_mut_ptr(),
            volume_root.len() as u32,
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error());
    }
    if unsafe { GetDriveTypeW(volume_root.as_ptr()) } != WINDOWS_DRIVE_FIXED {
        return Err(unsupported_windows_vault_directory());
    }

    let directory = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(WINDOWS_FILE_FLAG_BACKUP_SEMANTICS)
        .open(&canonical)?;
    let mut file_system_name = vec![0u16; 261];
    if unsafe {
        GetVolumeInformationByHandleW(
            directory.as_raw_handle() as WindowsHandle,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            file_system_name.as_mut_ptr(),
            file_system_name.len() as u32,
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error());
    }
    let len = file_system_name
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(file_system_name.len());
    let file_system_name = String::from_utf16_lossy(&file_system_name[..len]);
    if !file_system_name.eq_ignore_ascii_case("NTFS") {
        return Err(unsupported_windows_vault_directory());
    }
    Ok(())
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
            match persist_candidate_noclobber(candidate, master_key_path) {
                Ok(()) => {
                    sync_parent_directory(master_key_path)?;
                    Ok(encoded)
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    let existing = std::fs::read_to_string(master_key_path)?;
                    validate_and_sync_master_key(ZeroizedString::new(existing), master_key_path)
                }
                Err(err) => Err(err),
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

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        encoded.push(HEX[(byte >> 4) as usize] as char);
        encoded.push(HEX[(byte & 0x0f) as usize] as char);
    }
    encoded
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
    fn post_rename_uncertain_store_is_rolled_back_and_reconciled() {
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
        let plaintext = "post-rename-hidden-canary-123456";
        let keys_before_store = memory_entry_keys(&broker);

        broker
            .fail_directory_sync
            .store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(matches!(
            broker.store_secret(scope, plaintext, Duration::hours(1), false),
            Err(VaultError::PersistenceUncertain)
        ));

        assert_eq!(memory_entry_keys(&broker), keys_before_store);
        assert_memory_matches_snapshot(&broker, &entries);
        let journal = broker.read_mutation_journal().unwrap().unwrap();
        assert_eq!(journal.state, MutationJournalState::Pending);
        assert_eq!(journal.kind, MutationKind::Store);
        let journal_text = std::fs::read_to_string(mutation_journal_path(&entries)).unwrap();
        assert!(journal_text.contains(&journal.secret_id));
        assert!(!journal_text.contains(plaintext));
        assert!(!journal_text.contains("mac"));

        let reopened =
            SecretBroker::new_file_backed(&key, &entries, RedactionRegistry::new()).unwrap();
        assert_eq!(memory_entry_keys(&reopened), keys_before_store);
        assert_memory_matches_snapshot(&reopened, &entries);
        assert_eq!(
            reopened.read_mutation_journal().unwrap().unwrap().state,
            MutationJournalState::Settled
        );
    }

    #[test]
    fn pending_store_journal_removes_unreturned_ciphertext_after_restart() {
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
        let plaintext = "restart-hidden-canary-123456";
        let hidden = broker
            .store_secret(scope.clone(), plaintext, Duration::hours(1), false)
            .unwrap();

        // Simulate a crash after an uncertain store left ciphertext visible but
        // before broker-owned cleanup could complete. The journal carries only the
        // opaque ID needed for reconciliation, never the bearer MAC or plaintext.
        broker
            .write_mutation_journal(&MutationJournal::pending(MutationKind::Store, &hidden.id))
            .unwrap();
        let journal_text = std::fs::read_to_string(mutation_journal_path(&entries)).unwrap();
        assert!(journal_text.contains(&hidden.id));
        assert!(!journal_text.contains(&hidden.mac));
        assert!(!journal_text.contains(plaintext));

        let reopened =
            SecretBroker::new_file_backed(&key, &entries, RedactionRegistry::new()).unwrap();
        assert!(!memory_entry_keys(&reopened).contains(&hidden.id));
        assert!(matches!(
            reopened.resolve_secret(&hidden, &scope),
            Err(VaultError::NotFoundOrConsumed)
        ));
        assert_eq!(
            reopened.read_mutation_journal().unwrap().unwrap().state,
            MutationJournalState::Settled
        );
    }

    #[test]
    fn uncertain_revoke_is_not_durable_until_retry_and_recovers_without_metadata() {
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
                scope,
                "post-rename-revocable-canary-123456",
                Duration::hours(1),
                false,
            )
            .unwrap();

        broker
            .fail_directory_sync
            .store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(matches!(
            broker.try_drop_secret(&revocable.id),
            Err(VaultError::PersistenceUncertain)
        ));
        assert!(!memory_entry_keys(&broker).contains(&revocable.id));
        assert_memory_matches_snapshot(&broker, &entries);
        let journal = broker.read_mutation_journal().unwrap().unwrap();
        assert_eq!(journal.state, MutationJournalState::Pending);
        assert_eq!(journal.kind, MutationKind::Remove);

        // Absence in memory or the visible replacement is not yet durable evidence.
        assert!(matches!(
            broker.try_drop_secret(&revocable.id),
            Err(VaultError::PersistenceUncertain)
        ));
        broker
            .fail_directory_sync
            .store(false, std::sync::atomic::Ordering::SeqCst);
        assert!(matches!(broker.try_drop_secret(&revocable.id), Ok(false)));
        assert_eq!(
            broker.read_mutation_journal().unwrap().unwrap().state,
            MutationJournalState::Settled
        );

        // Even if caller metadata was removed before this retry, opening the vault
        // completes the broker-owned reconciliation without needing that metadata.
        broker
            .write_mutation_journal(&MutationJournal::pending(
                MutationKind::Remove,
                &revocable.id,
            ))
            .unwrap();
        let reopened =
            SecretBroker::new_file_backed(&key, &entries, RedactionRegistry::new()).unwrap();
        assert!(!memory_entry_keys(&reopened).contains(&revocable.id));
        assert_eq!(
            reopened.read_mutation_journal().unwrap().unwrap().state,
            MutationJournalState::Settled
        );
    }

    #[test]
    fn uncertain_one_use_consumption_cannot_be_reused_after_reconciliation() {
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
        let one_time = broker
            .store_secret(
                scope.clone(),
                "post-rename-one-time-canary-123456",
                Duration::hours(1),
                true,
            )
            .unwrap();

        broker
            .fail_directory_sync
            .store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(matches!(
            broker.resolve_secret(&one_time, &scope),
            Err(VaultError::PersistenceUncertain)
        ));
        assert!(!memory_entry_keys(&broker).contains(&one_time.id));
        assert_memory_matches_snapshot(&broker, &entries);
        assert!(matches!(
            broker.resolve_secret(&one_time, &scope),
            Err(VaultError::PersistenceUncertain)
        ));

        broker
            .fail_directory_sync
            .store(false, std::sync::atomic::Ordering::SeqCst);
        assert!(matches!(
            broker.resolve_secret(&one_time, &scope),
            Err(VaultError::NotFoundOrConsumed)
        ));
        let reopened =
            SecretBroker::new_file_backed(&key, &entries, RedactionRegistry::new()).unwrap();
        assert!(matches!(
            reopened.resolve_secret(&one_time, &scope),
            Err(VaultError::NotFoundOrConsumed)
        ));
    }

    #[test]
    fn journal_preflight_failure_is_pre_mutation_and_preserves_one_use() {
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
        let reference = broker
            .store_secret(scope.clone(), "fixture-once-key", Duration::hours(1), true)
            .unwrap();
        let keys_before = memory_entry_keys(&broker);

        broker
            .journal_directory_sync_calls
            .store(0, std::sync::atomic::Ordering::SeqCst);
        broker
            .fail_journal_directory_sync_on_call
            .store(1, std::sync::atomic::Ordering::SeqCst);
        assert!(matches!(
            broker.store_secret(
                scope.clone(),
                "preflight-hidden-canary-123456",
                Duration::hours(1),
                false,
            ),
            Err(VaultError::Persistence)
        ));
        assert_eq!(memory_entry_keys(&broker), keys_before);
        assert_memory_matches_snapshot(&broker, &entries);
        assert_eq!(
            broker.read_mutation_journal().unwrap().unwrap().state,
            MutationJournalState::Settled
        );

        broker
            .journal_directory_sync_calls
            .store(0, std::sync::atomic::Ordering::SeqCst);
        assert!(matches!(
            broker.resolve_secret(&reference, &scope),
            Err(VaultError::Persistence)
        ));
        assert!(memory_entry_keys(&broker).contains(&reference.id));
        broker
            .fail_journal_directory_sync_on_call
            .store(0, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(
            broker.resolve_secret(&reference, &scope).unwrap(),
            "fixture-once-key"
        );
        assert!(matches!(
            broker.resolve_secret(&reference, &scope),
            Err(VaultError::NotFoundOrConsumed)
        ));
    }

    #[test]
    fn visible_pending_journal_with_failed_cancellation_fails_closed_across_restart() {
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
        let reference = broker
            .store_secret(scope.clone(), "fixture-once-key", Duration::hours(1), true)
            .unwrap();

        broker
            .journal_write_calls
            .store(0, std::sync::atomic::Ordering::SeqCst);
        broker
            .journal_directory_sync_calls
            .store(0, std::sync::atomic::Ordering::SeqCst);
        broker
            .fail_journal_directory_sync_on_call
            .store(1, std::sync::atomic::Ordering::SeqCst);
        broker
            .fail_journal_pre_publication_on_call
            .store(2, std::sync::atomic::Ordering::SeqCst);
        assert!(matches!(
            broker.resolve_secret(&reference, &scope),
            Err(VaultError::PersistenceUncertain)
        ));
        assert!(memory_entry_keys(&broker).contains(&reference.id));
        let journal = broker.read_mutation_journal().unwrap().unwrap();
        assert_eq!(journal.state, MutationJournalState::Pending);
        assert_eq!(journal.kind, MutationKind::Remove);
        assert_eq!(journal.secret_id, reference.id);

        let reopened =
            SecretBroker::new_file_backed(&key, &entries, RedactionRegistry::new()).unwrap();
        assert!(matches!(
            reopened.resolve_secret(&reference, &scope),
            Err(VaultError::NotFoundOrConsumed)
        ));
        assert_eq!(
            reopened.read_mutation_journal().unwrap().unwrap().state,
            MutationJournalState::Settled
        );
    }

    #[test]
    fn uncertain_cancelled_consumption_can_be_confirmed_and_redeemed_once() {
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
        let reference = broker
            .store_secret(scope.clone(), "fixture-once-key", Duration::hours(1), true)
            .unwrap();

        broker
            .fail_journal_directory_sync
            .store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(matches!(
            broker.resolve_secret(&reference, &scope),
            Err(VaultError::PersistenceUncertain)
        ));
        assert!(memory_entry_keys(&broker).contains(&reference.id));
        broker
            .fail_journal_directory_sync
            .store(false, std::sync::atomic::Ordering::SeqCst);

        assert_eq!(
            broker.resolve_secret(&reference, &scope).unwrap(),
            "fixture-once-key"
        );
        assert!(matches!(
            broker.resolve_secret(&reference, &scope),
            Err(VaultError::NotFoundOrConsumed)
        ));
    }

    #[test]
    fn pre_rename_snapshot_failure_with_failed_cancellation_fails_closed_across_restart() {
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
        let reference = broker
            .store_secret(
                scope.clone(),
                "fixture-revocable-key",
                Duration::hours(1),
                false,
            )
            .unwrap();

        broker
            .entries_write_calls
            .store(0, std::sync::atomic::Ordering::SeqCst);
        broker
            .journal_write_calls
            .store(0, std::sync::atomic::Ordering::SeqCst);
        broker
            .journal_directory_sync_calls
            .store(0, std::sync::atomic::Ordering::SeqCst);
        broker
            .fail_entries_pre_publication_on_call
            .store(1, std::sync::atomic::Ordering::SeqCst);
        broker
            .fail_journal_pre_publication_on_call
            .store(2, std::sync::atomic::Ordering::SeqCst);
        assert!(matches!(
            broker.try_drop_secret(&reference.id),
            Err(VaultError::PersistenceUncertain)
        ));
        assert!(memory_entry_keys(&broker).contains(&reference.id));
        let journal = broker.read_mutation_journal().unwrap().unwrap();
        assert_eq!(journal.state, MutationJournalState::Pending);
        assert_eq!(journal.kind, MutationKind::Remove);
        assert_eq!(journal.secret_id, reference.id);

        let reopened =
            SecretBroker::new_file_backed(&key, &entries, RedactionRegistry::new()).unwrap();
        assert!(matches!(
            reopened.resolve_secret(&reference, &scope),
            Err(VaultError::NotFoundOrConsumed)
        ));
        assert_eq!(
            reopened.read_mutation_journal().unwrap().unwrap().state,
            MutationJournalState::Settled
        );
    }

    #[test]
    fn uncertain_store_commit_returns_opaque_reconcilable_handle_across_restart() {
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
        let plaintext = "settled-visible-unreturned-canary-123456";
        broker
            .entries_write_calls
            .store(0, std::sync::atomic::Ordering::SeqCst);
        broker
            .journal_write_calls
            .store(0, std::sync::atomic::Ordering::SeqCst);
        broker
            .journal_directory_sync_calls
            .store(0, std::sync::atomic::Ordering::SeqCst);
        broker
            .fail_journal_directory_sync_on_call
            .store(2, std::sync::atomic::Ordering::SeqCst);
        broker
            .fail_journal_pre_publication_on_call
            .store(3, std::sync::atomic::Ordering::SeqCst);
        broker
            .fail_entries_pre_publication_on_call
            .store(2, std::sync::atomic::Ordering::SeqCst);

        let error = match broker.store_secret(scope, plaintext, Duration::hours(1), false) {
            Ok(_) => panic!("uncertain committed store must not return a secret reference"),
            Err(error) => error,
        };
        let rendered = format!("{error} {error:?}");
        let handle = match error {
            VaultError::PersistenceRecoveryRequired(handle) => handle,
            other => panic!("expected recovery-required store error, got {other:?}"),
        };
        let disk: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&entries).expect("read vault snapshot"))
                .expect("parse vault snapshot");
        let secret_id = disk
            .as_object()
            .and_then(|object| object.keys().next().cloned())
            .expect("uncertain committed store ciphertext is visible");
        assert!(secret_id.starts_with("sec_"));
        assert!(memory_entry_keys(&broker).contains(&secret_id));
        assert!(!rendered.contains(&secret_id));
        assert!(!rendered.contains(plaintext));
        assert!(!handle.as_str().contains(&secret_id));
        assert!(handle.as_str().starts_with("osv1."));
        assert_eq!(
            broker.read_mutation_journal().unwrap().unwrap().state,
            MutationJournalState::Settled
        );

        let reopened =
            SecretBroker::new_file_backed(&key, &entries, RedactionRegistry::new()).unwrap();
        assert!(memory_entry_keys(&reopened).contains(&secret_id));
        let persisted_handle = VaultRecoveryHandle::from_token(handle.as_str().to_owned());
        assert!(matches!(
            SecretBroker::new(RedactionRegistry::new())
                .reconcile_uncertain_store(&persisted_handle),
            Err(VaultError::InvalidRecoveryHandle)
        ));
        assert!(reopened
            .reconcile_uncertain_store(&persisted_handle)
            .unwrap());
        assert!(!memory_entry_keys(&reopened).contains(&secret_id));
        assert!(!reopened
            .reconcile_uncertain_store(&persisted_handle)
            .unwrap());
        assert!(matches!(
            reopened.reconcile_uncertain_store(&VaultRecoveryHandle::from_token("not-a-handle")),
            Err(VaultError::InvalidRecoveryHandle)
        ));
    }

    #[test]
    fn retiring_a_reference_authenticates_its_scope_even_after_expiry() {
        let vault = SecretBroker::new(RedactionRegistry::new());
        let scope = SecretScope {
            thread_id: "system".into(),
            agent_id: "system".into(),
            label: "original".into(),
        };
        let reference = vault
            .store_secret(scope.clone(), "fixture value", Duration::zero(), false)
            .unwrap();
        let wrong_scope = SecretScope {
            label: "other".into(),
            ..scope.clone()
        };
        assert!(matches!(
            vault.recovery_handle_for_reference(&reference, &wrong_scope),
            Err(VaultError::ScopeMismatch)
        ));
        let foreign = SecretBroker::new(RedactionRegistry::new());
        assert!(matches!(
            foreign.recovery_handle_for_reference(&reference, &scope),
            Err(VaultError::ScopeMismatch)
        ));
        let mut altered = reference.clone();
        altered.id.push('x');
        assert!(matches!(
            vault.recovery_handle_for_reference(&altered, &scope),
            Err(VaultError::ScopeMismatch)
        ));
        let retired = vault
            .recovery_handle_for_reference(&reference, &scope)
            .unwrap();
        assert!(vault.reconcile_uncertain_store(&retired).unwrap());
        assert!(!vault.reconcile_uncertain_store(&retired).unwrap());
    }

    #[test]
    fn a_store_ticket_only_opens_a_mutation_in_its_originating_vault() {
        let origin = SecretBroker::new(RedactionRegistry::new());
        let other = SecretBroker::new(RedactionRegistry::new());
        let scope = SecretScope {
            thread_id: "thread".into(),
            agent_id: "agent".into(),
            label: "fixture".into(),
        };
        let ticket = origin.prepare_store_recovery_ticket();
        assert!(matches!(
            other.store_secret_with_recovery_ticket(
                ticket,
                scope.clone(),
                "fixture material",
                Duration::minutes(1),
                false
            ),
            Err(VaultError::InvalidRecoveryHandle)
        ));
        assert!(memory_entry_keys(&other).is_empty());

        let ticket = origin.prepare_store_recovery_ticket();
        let cleanup = ticket.recovery_handle().clone();
        let stored = origin
            .clone()
            .store_secret_with_recovery_ticket(
                ticket,
                scope,
                "fixture material",
                Duration::minutes(1),
                false,
            )
            .unwrap();
        assert!(memory_entry_keys(&origin).contains(&stored.id));
        assert!(origin.reconcile_uncertain_store(&cleanup).unwrap());
        assert!(memory_entry_keys(&origin).is_empty());
    }

    #[test]
    fn pending_store_rewrites_visible_ciphertext_after_an_unpublished_rollback() {
        use std::sync::atomic::Ordering::SeqCst;
        for restart_first in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let key = temp.path().join("master.key");
            let path = temp.path().join("entries.json");
            let open =
                || SecretBroker::new_file_backed(&key, &path, RedactionRegistry::new()).unwrap();
            let mut broker = open();
            let scope = SecretScope {
                thread_id: "fixture".into(),
                agent_id: "app".into(),
                label: "key".into(),
            };
            let neighbor = broker
                .store_secret(scope.clone(), "fixture-neighbor", Duration::hours(1), false)
                .unwrap();
            broker.entries_write_calls.store(0, SeqCst);
            broker.fail_directory_sync.store(true, SeqCst);
            broker.fail_entries_pre_publication_on_call.store(2, SeqCst);
            assert!(matches!(
                broker.store_secret(
                    scope.clone(),
                    "fixture-unreturned",
                    Duration::hours(1),
                    false
                ),
                Err(VaultError::PersistenceUncertain)
            ));
            let journal = broker.read_mutation_journal().unwrap().unwrap();
            assert_eq!(journal.state, MutationJournalState::Pending);
            assert!(memory_entry_keys(&broker).contains(&journal.secret_id));
            assert_memory_matches_snapshot(&broker, &path);
            if restart_first {
                drop(broker);
                broker = open();
            } else {
                broker.fail_directory_sync.store(false, SeqCst);
            }
            assert_eq!(
                broker.resolve_secret(&neighbor, &scope).unwrap(),
                "fixture-neighbor"
            );
            assert_eq!(
                memory_entry_keys(&broker),
                std::slice::from_ref(&neighbor.id)
            );
            assert_memory_matches_snapshot(&broker, &path);
            assert_eq!(
                broker.read_mutation_journal().unwrap().unwrap().state,
                MutationJournalState::Settled
            );
            drop(broker);
            assert_eq!(memory_entry_keys(&open()), [neighbor.id]);
        }
    }

    #[test]
    fn commit_journal_uncertainty_rolls_back_unreturned_store() {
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
        let keys_before = memory_entry_keys(&broker);

        broker
            .journal_directory_sync_calls
            .store(0, std::sync::atomic::Ordering::SeqCst);
        broker
            .fail_journal_directory_sync_on_call
            .store(2, std::sync::atomic::Ordering::SeqCst);
        assert!(matches!(
            broker.store_secret(
                scope,
                "commit-uncertain-hidden-canary-123456",
                Duration::hours(1),
                false,
            ),
            Err(VaultError::PersistenceUncertain)
        ));
        assert_eq!(memory_entry_keys(&broker), keys_before);
        assert_memory_matches_snapshot(&broker, &entries);
        assert_eq!(
            broker.read_mutation_journal().unwrap().unwrap().state,
            MutationJournalState::Settled
        );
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
    #[cfg(unix)]
    #[test]
    fn opening_separate_snapshot_directory_preserves_its_existing_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let key_dir = tmp.path().join("private");
        let snapshots = tmp.path().join("snapshots");
        std::fs::create_dir(&snapshots).unwrap();
        std::fs::set_permissions(&snapshots, std::fs::Permissions::from_mode(0o750)).unwrap();
        let _broker = SecretBroker::new_file_backed(
            key_dir.join("vault.key"),
            snapshots.join("entries.json"),
            RedactionRegistry::new(),
        )
        .unwrap();
        assert_eq!(
            std::fs::metadata(&key_dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(&snapshots).unwrap().permissions().mode() & 0o777,
            0o750
        );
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
