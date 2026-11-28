use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::{RelayError, RelayResult};

pub const MAX_PAIRING_OFFER_BYTES: usize = 8 * 1024;
pub const MAX_PAIRING_OFFER_TTL: Duration = Duration::from_secs(10 * 60);
pub const MAX_ACTIVE_PAIRING_OFFERS: usize = 1024;

#[derive(Clone, Debug, Serialize)]
pub struct PairingOfferMetadata {
    pub expires_at: DateTime<Utc>,
    pub size_bytes: usize,
}

#[derive(Debug)]
struct PairingOfferRecord {
    sealed_offer: Vec<u8>,
    expires_at: DateTime<Utc>,
    consumed: bool,
}

/// Short-lived opaque pairing rendezvous directory. Offers are ciphertext/opaque bytes;
/// the relay never sees the typed code, QR plaintext, device prompt, or pairing PSK.
#[derive(Debug, Default)]
pub struct PairingDirectory {
    offers: Mutex<HashMap<String, PairingOfferRecord>>,
}

impl PairingDirectory {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn put(
        &self,
        lookup_key_hash: &str,
        sealed_offer: Vec<u8>,
        ttl: Duration,
    ) -> RelayResult<PairingOfferMetadata> {
        validate_lookup_key(lookup_key_hash)?;
        if sealed_offer.is_empty() || sealed_offer.len() > MAX_PAIRING_OFFER_BYTES {
            return Err(RelayError::InvalidInput(
                "pairing offer size is outside allowed bounds".to_string(),
            ));
        }
        if ttl.is_zero() || ttl > MAX_PAIRING_OFFER_TTL {
            return Err(RelayError::InvalidInput(
                "pairing offer ttl exceeds 10 minutes".to_string(),
            ));
        }
        let expires_at = Utc::now()
            + chrono::Duration::from_std(ttl)
                .map_err(|_| RelayError::InvalidInput("invalid pairing ttl".to_string()))?;
        let size_bytes = sealed_offer.len();
        let now = Utc::now();
        let mut guard = self.offers.lock().expect("pairing directory lock");
        // Opportunistically evict expired/consumed rows so rendezvous memory stays bounded.
        guard.retain(|_, record| record.expires_at > now && !record.consumed);
        if guard.contains_key(lookup_key_hash) {
            return Err(RelayError::InvalidInput(
                "pairing offer lookup key already has an active offer".to_string(),
            ));
        }
        if guard.len() >= MAX_ACTIVE_PAIRING_OFFERS {
            return Err(RelayError::RateLimited);
        }
        guard.insert(
            lookup_key_hash.to_string(),
            PairingOfferRecord {
                sealed_offer,
                expires_at,
                consumed: false,
            },
        );
        drop(guard);
        Ok(PairingOfferMetadata {
            expires_at,
            size_bytes,
        })
    }

    /// One-time rendezvous lookup. Expired or consumed offers are removed and unavailable.
    pub fn take(&self, lookup_key_hash: &str) -> RelayResult<Vec<u8>> {
        validate_lookup_key(lookup_key_hash)?;
        let now = Utc::now();
        let mut guard = self.offers.lock().expect("pairing directory lock");
        let expired = guard
            .get(lookup_key_hash)
            .map(|record| record.expires_at <= now || record.consumed)
            .unwrap_or(false);
        if expired {
            guard.remove(lookup_key_hash);
            return Err(RelayError::PairingOfferUnavailable);
        }
        let Some(record) = guard.get_mut(lookup_key_hash) else {
            return Err(RelayError::PairingOfferNotFound);
        };
        record.consumed = true;
        let bytes = record.sealed_offer.clone();
        guard.remove(lookup_key_hash);
        Ok(bytes)
    }

    pub fn active_count(&self) -> usize {
        let now = Utc::now();
        self.offers
            .lock()
            .expect("pairing directory lock")
            .values()
            .filter(|record| record.expires_at > now && !record.consumed)
            .count()
    }
}

fn validate_lookup_key(lookup_key_hash: &str) -> RelayResult<()> {
    let decoded = URL_SAFE_NO_PAD
        .decode(lookup_key_hash.as_bytes())
        .map_err(|_| RelayError::InvalidInput("invalid pairing lookup key".to_string()))?;
    if decoded.len() != 32 {
        return Err(RelayError::InvalidInput(
            "pairing lookup key must decode to 32 bytes".to_string(),
        ));
    }
    Ok(())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PutPairingOfferRequest {
    pub lookup_key_hash: String,
    pub sealed_offer_b64: String,
    pub ttl_seconds: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct PutPairingOfferResponse {
    pub accepted: bool,
    pub expires_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GetPairingOfferResponse {
    pub sealed_offer_b64: String,
}

pub fn decode_offer_base64(value: &str) -> RelayResult<Vec<u8>> {
    URL_SAFE_NO_PAD
        .decode(value.as_bytes())
        .map_err(|_| RelayError::InvalidInput("invalid sealed offer encoding".to_string()))
}

pub fn encode_offer_base64(value: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opaque_pairing_offer_is_single_use_and_expiring() {
        let dir = PairingDirectory::new();
        let key = URL_SAFE_NO_PAD.encode([7u8; 32]);
        dir.put(
            &key,
            b"opaque encrypted offer".to_vec(),
            Duration::from_secs(30),
        )
        .unwrap();
        assert_eq!(dir.active_count(), 1);
        assert_eq!(dir.take(&key).unwrap(), b"opaque encrypted offer");
        assert!(dir.take(&key).is_err());
    }

    #[test]
    fn active_offer_cannot_be_overwritten_before_single_use_lookup() {
        let dir = PairingDirectory::new();
        let key = URL_SAFE_NO_PAD.encode([6u8; 32]);
        dir.put(&key, b"first".to_vec(), Duration::from_secs(30))
            .unwrap();
        assert!(dir
            .put(&key, b"replacement".to_vec(), Duration::from_secs(30))
            .is_err());
        assert_eq!(dir.take(&key).unwrap(), b"first");
    }
}
