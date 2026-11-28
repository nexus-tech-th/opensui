use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use chrono::{DateTime, Duration, Utc};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::redaction::RedactionRegistry;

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

struct SealedEntry {
    scope: SecretScope,
    nonce: [u8; 12],
    ciphertext: Vec<u8>,
    expires_at: DateTime<Utc>,
    one_use: bool,
    consumed: bool,
}

/// Isolated ChaCha20-Poly1305 local secret broker (v0).
/// Keeps raw secrets encrypted in memory, issues HMAC-bound one-use references,
/// and automatically registers every secret with `RedactionRegistry`.
#[derive(Clone)]
pub struct SecretBroker {
    master_key: [u8; 32],
    entries: Arc<RwLock<HashMap<String, SealedEntry>>>,
    redaction: RedactionRegistry,
}

impl SecretBroker {
    pub fn new(redaction: RedactionRegistry) -> Self {
        let mut master_key = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut master_key);
        Self {
            master_key,
            entries: Arc::new(RwLock::new(HashMap::new())),
            redaction,
        }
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
        self.redaction.register_secret(plaintext);

        let cipher = ChaCha20Poly1305::new(Key::from_slice(&self.master_key));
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

        Ok(SecretRef {
            id,
            mac,
            expires_at,
        })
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
        if Utc::now() > entry.expires_at {
            return Err(VaultError::Expired);
        }
        if &entry.scope != caller_scope {
            return Err(VaultError::ScopeMismatch);
        }
        let expected_mac = self.compute_mac(&secret_ref.id, &entry.scope, entry.expires_at);
        if expected_mac != secret_ref.mac {
            return Err(VaultError::ScopeMismatch);
        }

        let cipher = ChaCha20Poly1305::new(Key::from_slice(&self.master_key));
        let plain_bytes = cipher
            .decrypt(Nonce::from_slice(&entry.nonce), entry.ciphertext.as_ref())
            .map_err(|_| VaultError::Crypto)?;

        if entry.one_use {
            entry.consumed = true;
            entry.ciphertext.clear();
        }

        String::from_utf8(plain_bytes).map_err(|_| VaultError::Crypto)
    }

    fn compute_mac(&self, id: &str, scope: &SecretScope, expires_at: DateTime<Utc>) -> String {
        let mut hasher = blake3::Hasher::new_keyed(&self.master_key);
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

#[cfg(test)]
mod tests {
    use super::*;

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
            .store_secret(scope.clone(), "ghp_super_secret_token_12345", Duration::minutes(10), true)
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
}
