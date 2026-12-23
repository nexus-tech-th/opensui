use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{DateTime, Utc};
use opensui_protocol::SignInLinkKind;
use rand::RngCore;

pub const SIGN_IN_CODE_TTL: Duration = Duration::from_secs(15 * 60);
pub const MAX_SIGN_IN_CODES: usize = 64;

type Clock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

#[derive(Clone)]
pub struct MintedSignInCode {
    pub code: String,
    pub expires_at: DateTime<Utc>,
    pub kind: SignInLinkKind,
}

impl std::fmt::Debug for MintedSignInCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MintedSignInCode")
            .field("code", &"[redacted]")
            .field("expires_at", &self.expires_at)
            .field("kind", &self.kind)
            .finish()
    }
}

#[derive(Debug)]
struct SignInCodeEntry {
    expires_at: DateTime<Utc>,
    #[allow(dead_code)]
    kind: SignInLinkKind,
    sequence: u64,
}

#[derive(Clone)]
pub struct SignInCodeStore {
    inner: Arc<Mutex<SignInCodeStoreInner>>,
    ttl: Duration,
    clock: Clock,
}

#[derive(Debug, Default)]
struct SignInCodeStoreInner {
    entries: HashMap<[u8; 32], SignInCodeEntry>,
    next_sequence: u64,
}

impl SignInCodeStore {
    pub fn new() -> Self {
        Self::with_clock_and_ttl(Arc::new(Utc::now), SIGN_IN_CODE_TTL)
    }

    pub fn with_clock_and_ttl(clock: Clock, ttl: Duration) -> Self {
        Self {
            inner: Arc::new(Mutex::new(SignInCodeStoreInner::default())),
            ttl,
            clock,
        }
    }

    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    pub fn mint(&self, kind: SignInLinkKind) -> MintedSignInCode {
        self.mint_batch(&[kind]).remove(0)
    }

    /// Mint a group of links at the same instant so one API response can honestly carry
    /// one expiry while every link still receives an independent single-use code.
    pub fn mint_batch(&self, kinds: &[SignInLinkKind]) -> Vec<MintedSignInCode> {
        let now = (self.clock)();
        let expires_at = now
            + chrono::Duration::from_std(self.ttl).unwrap_or_else(|_| chrono::Duration::seconds(0));
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        prune_expired(&mut guard.entries, now);

        let mut minted = Vec::with_capacity(kinds.len());
        for kind in kinds {
            let mut bytes = [0u8; 32];
            rand::rngs::OsRng.fill_bytes(&mut bytes);
            let code = URL_SAFE_NO_PAD.encode(bytes);
            let hash = *blake3::hash(code.as_bytes()).as_bytes();
            guard.next_sequence = guard.next_sequence.saturating_add(1);
            let sequence = guard.next_sequence;
            guard.entries.insert(
                hash,
                SignInCodeEntry {
                    expires_at,
                    kind: *kind,
                    sequence,
                },
            );
            minted.push(MintedSignInCode {
                code,
                expires_at,
                kind: *kind,
            });
        }

        while guard.entries.len() > MAX_SIGN_IN_CODES {
            let Some(oldest_hash) = guard
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.sequence)
                .map(|(hash, _)| *hash)
            else {
                break;
            };
            guard.entries.remove(&oldest_hash);
        }
        minted
    }

    #[doc(hidden)]
    pub fn expire_all_for_test(&self) {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entries
            .values_mut()
            .for_each(|entry| entry.expires_at = chrono::DateTime::UNIX_EPOCH);
    }

    /// Atomically consume a code. The raw code is never stored; malformed and unknown
    /// inputs deliberately share the same false result with expired and reused codes.
    pub fn redeem(&self, code: &str) -> bool {
        if !valid_code_shape(code) {
            return false;
        }
        let now = (self.clock)();
        let hash = *blake3::hash(code.as_bytes()).as_bytes();
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        prune_expired(&mut guard.entries, now);
        guard.entries.remove(&hash).is_some()
    }

    /// Invalidate every outstanding code. "Sign out of all browsers" must also kill links
    /// that were minted but not yet used, or a browser still holding one could sign back in.
    pub fn revoke_all(&self) -> usize {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let revoked = guard.entries.len();
        guard.entries.clear();
        revoked
    }

    #[cfg(test)]
    fn outstanding_len(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entries
            .len()
    }
}

impl Default for SignInCodeStore {
    fn default() -> Self {
        Self::new()
    }
}

fn prune_expired(entries: &mut HashMap<[u8; 32], SignInCodeEntry>, now: DateTime<Utc>) {
    entries.retain(|_, entry| entry.expires_at > now);
}

fn valid_code_shape(code: &str) -> bool {
    code.len() == 43
        && code
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI64, Ordering};

    fn manual_clock(seconds: Arc<AtomicI64>) -> Clock {
        Arc::new(move || DateTime::from_timestamp_secs(seconds.load(Ordering::SeqCst)).unwrap())
    }

    #[test]
    fn code_shape_is_base64url_43_characters() {
        let store = SignInCodeStore::new();
        let minted = store.mint(SignInLinkKind::Local);
        assert_eq!(minted.code.len(), 43);
        assert!(valid_code_shape(&minted.code));
        assert!(!minted.code.contains('='));
    }

    #[test]
    fn revoke_all_invalidates_every_outstanding_code() {
        let store = SignInCodeStore::new();
        let first = store.mint(SignInLinkKind::Tailscale);
        let second = store.mint(SignInLinkKind::Local);
        assert_eq!(store.revoke_all(), 2);
        assert_eq!(store.outstanding_len(), 0);
        assert!(!store.redeem(&first.code));
        assert!(!store.redeem(&second.code));
        let fresh = store.mint(SignInLinkKind::Local);
        assert!(
            store.redeem(&fresh.code),
            "codes minted after revoke-all still work"
        );
    }

    #[test]
    fn redeem_once_second_reuse_and_malformed_input_fail() {
        let store = SignInCodeStore::new();
        let minted = store.mint(SignInLinkKind::Local);
        assert!(store.redeem(&minted.code));
        assert!(!store.redeem(&minted.code));
        assert!(!store.redeem("not-a-code"));
        assert!(!store.redeem(&"a".repeat(43)));
    }

    #[test]
    fn expired_entries_are_pruned_and_cannot_redeem() {
        let seconds = Arc::new(AtomicI64::new(1_700_000_000));
        let clock = manual_clock(Arc::clone(&seconds));
        let store = SignInCodeStore::with_clock_and_ttl(clock, Duration::from_secs(10));
        let minted = store.mint(SignInLinkKind::Local);
        seconds.fetch_add(11, Ordering::SeqCst);
        assert!(!store.redeem(&minted.code));
        assert_eq!(store.outstanding_len(), 0);
    }

    #[test]
    fn minting_beyond_capacity_evicts_the_oldest_outstanding_code() {
        let seconds = Arc::new(AtomicI64::new(1_700_000_000));
        let store = SignInCodeStore::with_clock_and_ttl(
            manual_clock(seconds),
            Duration::from_secs(15 * 60),
        );
        let first = store.mint(SignInLinkKind::Local);
        for _ in 0..MAX_SIGN_IN_CODES {
            store.mint(SignInLinkKind::Tailscale);
        }
        assert_eq!(store.outstanding_len(), MAX_SIGN_IN_CODES);
        assert!(!store.redeem(&first.code));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_redeem_has_exactly_one_winner() {
        let store = SignInCodeStore::new();
        let minted = store.mint(SignInLinkKind::Local);
        let mut tasks = Vec::new();
        for _ in 0..64 {
            let store = store.clone();
            let code = minted.code.clone();
            tasks.push(tokio::spawn(async move { store.redeem(&code) }));
        }
        let mut winners = 0;
        for task in tasks {
            if task.await.unwrap() {
                winners += 1;
            }
        }
        assert_eq!(winners, 1);
    }

    #[test]
    fn minted_debug_redacts_the_live_code() {
        let store = SignInCodeStore::new();
        let minted = store.mint(SignInLinkKind::Local);
        let debug = format!("{minted:?}");
        assert!(debug.contains("[redacted]"));
        assert!(!debug.contains(&minted.code));
        assert!(debug.contains("expires_at"));
    }
}
