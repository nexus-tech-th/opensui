use std::collections::VecDeque;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use blake2::{Blake2s256, Digest};
use chacha20poly1305::aead::{Aead, AeadCore, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use chrono::{DateTime, Duration, Utc};
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};

use crate::error::{ConnectError, ConnectResult};
use crate::identity::{DeviceId, EnvironmentId};

pub const PUSH_ENVELOPE_VERSION: u8 = 1;
pub const LIVE_ACTIVITY_PRIORITY_ALERT: u8 = 10;
pub const LIVE_ACTIVITY_PRIORITY_ROUTINE: u8 = 5;
pub const DEFAULT_PRIORITY10_HOURLY_BUDGET: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NotificationKind {
    NeedsYou,
    ApprovalRequired,
    BrowserTakeoverRequired,
    Failure,
    Completion,
    PullRequestReady,
    DelegatedAttention,
    RoutineProgress,
}

impl NotificationKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NeedsYou => "needs-you",
            Self::ApprovalRequired => "approval-required",
            Self::BrowserTakeoverRequired => "browser-takeover-required",
            Self::Failure => "failure",
            Self::Completion => "completion",
            Self::PullRequestReady => "pull-request-ready",
            Self::DelegatedAttention => "delegated-attention",
            Self::RoutineProgress => "routine-progress",
        }
    }

    pub fn reserves_priority10(self) -> bool {
        matches!(
            self,
            Self::NeedsYou
                | Self::ApprovalRequired
                | Self::BrowserTakeoverRequired
                | Self::Failure
                | Self::Completion
                | Self::PullRequestReady
                | Self::DelegatedAttention
        )
    }
}

/// Plaintext payload that exists only on the host and on the destination device after
/// local decryption. It must never be visible to opensui-relay, APNs, FCM, or WebPush.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SealedNotificationPayload {
    pub v: u8,
    pub environment_id: EnvironmentId,
    pub device_id: DeviceId,
    pub thread_id: Option<String>,
    pub attention_id: Option<String>,
    pub kind: NotificationKind,
    pub title: String,
    pub body: String,
    pub deep_link: String,
    pub created_at: DateTime<Utc>,
}

/// Opaque encrypted notification envelope. This is the only application-level
/// notification content relay/push providers are permitted to see.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SealedPushEnvelope {
    pub v: u8,
    pub environment_id: EnvironmentId,
    pub device_id: DeviceId,
    pub push_message_id: String,
    pub nonce: Vec<u8>,
    pub ciphertext: Vec<u8>,
}

impl SealedPushEnvelope {
    pub fn ciphertext_b64(&self) -> String {
        URL_SAFE_NO_PAD.encode(&self.ciphertext)
    }

    pub fn nonce_b64(&self) -> String {
        URL_SAFE_NO_PAD.encode(&self.nonce)
    }

    /// Minimal generic outer APNs shape. The visible title/body intentionally reveal
    /// no event, prompt, repository, thread, or user content.
    pub fn apns_outer_payload(&self) -> serde_json::Value {
        serde_json::json!({
            "aps": {
                "alert": {"title": "OpenSUI", "body": "Notification"},
                "mutable-content": 1,
                "sound": "default"
            },
            "opensui": {
                "v": self.v,
                "env": self.environment_id,
                "sealed": self.ciphertext_b64(),
                "nonce": self.nonce_b64(),
                "message": self.push_message_id,
            }
        })
    }
}

/// HKDF-BLAKE2s notification key derivation from pairing/session key material.
///
/// RustCrypto's generic `hkdf` crate cannot instantiate HMAC around the variable-core
/// BLAKE2s type directly, so this implements RFC 5869 extract/expand over the fixed
/// 64-byte BLAKE2s HMAC block size explicitly. The construction remains standard
/// HKDF-BLAKE2s and is domain-separated by `opensui-notification-v1`.
pub fn derive_notification_key(
    ikm: &[u8],
    environment_id: &str,
    device_id: &str,
) -> ConnectResult<[u8; 32]> {
    let salt = format!("{environment_id}{device_id}");
    let prk = hmac_blake2s256(salt.as_bytes(), ikm);
    let info = b"opensui-notification-v1";
    let mut t1_input = Vec::with_capacity(info.len() + 1);
    t1_input.extend_from_slice(info);
    t1_input.push(1);
    Ok(hmac_blake2s256(&prk, &t1_input))
}

fn hmac_blake2s256(key: &[u8], data: &[u8]) -> [u8; 32] {
    const BLOCK_SIZE: usize = 64;
    let mut key_block = [0u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        let hashed = Blake2s256::digest(key);
        key_block[..hashed.len()].copy_from_slice(&hashed);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }

    let mut inner = Blake2s256::new();
    for byte in key_block.iter().map(|b| b ^ 0x36) {
        inner.update([byte]);
    }
    inner.update(data);
    let inner_hash = inner.finalize();

    let mut outer = Blake2s256::new();
    for byte in key_block.iter().map(|b| b ^ 0x5c) {
        outer.update([byte]);
    }
    outer.update(inner_hash);
    outer.finalize().into()
}

fn associated_data(environment_id: &str, device_id: &str, push_message_id: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for part in [environment_id, device_id, push_message_id] {
        out.extend_from_slice(&(part.len() as u32).to_be_bytes());
        out.extend_from_slice(part.as_bytes());
    }
    out
}

pub fn seal_notification(
    payload: &SealedNotificationPayload,
    key: &[u8; 32],
    push_message_id: &str,
) -> ConnectResult<SealedPushEnvelope> {
    if payload.v != PUSH_ENVELOPE_VERSION {
        return Err(ConnectError::InvalidInput(
            "unsupported notification payload version".to_string(),
        ));
    }
    let plaintext = serde_json::to_vec(payload)?;
    let cipher = ChaCha20Poly1305::new(Key::from_slice(key));
    let nonce = ChaCha20Poly1305::generate_nonce(&mut OsRng);
    let ad = associated_data(&payload.environment_id, &payload.device_id, push_message_id);
    let ciphertext = cipher
        .encrypt(
            &nonce,
            Payload {
                msg: &plaintext,
                aad: &ad,
            },
        )
        .map_err(|_| ConnectError::PushEncryptionFailed)?;
    Ok(SealedPushEnvelope {
        v: PUSH_ENVELOPE_VERSION,
        environment_id: payload.environment_id.clone(),
        device_id: payload.device_id.clone(),
        push_message_id: push_message_id.to_string(),
        nonce: nonce.to_vec(),
        ciphertext,
    })
}

pub fn open_notification(
    envelope: &SealedPushEnvelope,
    key: &[u8; 32],
) -> ConnectResult<SealedNotificationPayload> {
    if envelope.v != PUSH_ENVELOPE_VERSION || envelope.nonce.len() != 12 {
        return Err(ConnectError::PushDecryptionFailed);
    }
    let cipher = ChaCha20Poly1305::new(Key::from_slice(key));
    let ad = associated_data(
        &envelope.environment_id,
        &envelope.device_id,
        &envelope.push_message_id,
    );
    let plaintext = cipher
        .decrypt(
            Nonce::from_slice(&envelope.nonce),
            Payload {
                msg: &envelope.ciphertext,
                aad: &ad,
            },
        )
        .map_err(|_| ConnectError::PushDecryptionFailed)?;
    let payload: SealedNotificationPayload = serde_json::from_slice(&plaintext)?;
    if payload.environment_id != envelope.environment_id || payload.device_id != envelope.device_id
    {
        return Err(ConnectError::PushDecryptionFailed);
    }
    Ok(payload)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveActivityBudgetDecision {
    pub requested_priority: u8,
    pub effective_priority: u8,
    pub allowed: bool,
    pub reason: Option<String>,
}

/// Privacy-preserving in-memory Live Activity priority budgeter. Priority 10 is
/// reserved for alert/Needs-You/failure/completion-shaped transitions; routine
/// progress never consumes the scarce high-priority budget.
#[derive(Debug)]
pub struct LiveActivityBudgeter {
    max_priority10_per_hour: usize,
    priority10_timestamps: VecDeque<DateTime<Utc>>,
}

impl LiveActivityBudgeter {
    pub fn new(max_priority10_per_hour: usize) -> Self {
        Self {
            max_priority10_per_hour,
            priority10_timestamps: VecDeque::new(),
        }
    }

    pub fn authorize(
        &mut self,
        kind: NotificationKind,
        state_changed: bool,
        now: DateTime<Utc>,
    ) -> LiveActivityBudgetDecision {
        let requested = if kind.reserves_priority10() && state_changed {
            LIVE_ACTIVITY_PRIORITY_ALERT
        } else {
            LIVE_ACTIVITY_PRIORITY_ROUTINE
        };
        if requested != LIVE_ACTIVITY_PRIORITY_ALERT {
            return LiveActivityBudgetDecision {
                requested_priority: requested,
                effective_priority: requested,
                allowed: true,
                reason: None,
            };
        }
        while self
            .priority10_timestamps
            .front()
            .map(|ts| now - *ts > Duration::hours(1))
            .unwrap_or(false)
        {
            self.priority10_timestamps.pop_front();
        }
        if self.priority10_timestamps.len() >= self.max_priority10_per_hour {
            return LiveActivityBudgetDecision {
                requested_priority: requested,
                effective_priority: LIVE_ACTIVITY_PRIORITY_ROUTINE,
                allowed: false,
                reason: Some("priority-10 hourly budget exhausted".to_string()),
            };
        }
        self.priority10_timestamps.push_back(now);
        LiveActivityBudgetDecision {
            requested_priority: requested,
            effective_priority: requested,
            allowed: true,
            reason: None,
        }
    }
}

impl Default for LiveActivityBudgeter {
    fn default() -> Self {
        Self::new(DEFAULT_PRIORITY10_HOURLY_BUDGET)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload() -> SealedNotificationPayload {
        SealedNotificationPayload {
            v: 1,
            environment_id: "env-1".to_string(),
            device_id: "dev-1".to_string(),
            thread_id: Some("thr-1".to_string()),
            attention_id: Some("att-1".to_string()),
            kind: NotificationKind::NeedsYou,
            title: "Sui needs your approval".to_string(),
            body: "Review the secret-free diff".to_string(),
            deep_link: "opensui://needs-you/att-1".to_string(),
            created_at: Utc::now(),
        }
    }

    #[test]
    fn notification_key_matches_independent_hkdf_blake2s_vector() {
        let key =
            derive_notification_key(b"test pairing secret material", "env-1", "device-1").unwrap();
        assert_eq!(
            URL_SAFE_NO_PAD.encode(key),
            "GyIMwbCIrqYjaCvlCbd85wZOImAOfJ6MrBZ4VJaAQGA"
        );
    }

    #[test]
    fn sealed_push_round_trip_and_outer_payload_is_opaque() {
        let key = derive_notification_key(b"pairing secret material", "env-1", "dev-1").unwrap();
        let payload = payload();
        let sealed = seal_notification(&payload, &key, "push-1").unwrap();
        assert_eq!(sealed.nonce.len(), 12);
        assert!(!sealed.ciphertext.is_empty());
        let outer = serde_json::to_string(&sealed.apns_outer_payload()).unwrap();
        assert!(!outer.contains("Sui needs your approval"));
        assert!(!outer.contains("secret-free diff"));
        assert!(!outer.contains("thr-1"));
        assert!(!outer.contains("att-1"));
        let opened = open_notification(&sealed, &key).unwrap();
        assert_eq!(opened, payload);
    }

    #[test]
    fn sealed_push_rejects_wrong_device_associated_data() {
        let key = derive_notification_key(b"pairing secret material", "env-1", "dev-1").unwrap();
        let payload = payload();
        let mut sealed = seal_notification(&payload, &key, "push-1").unwrap();
        sealed.device_id = "dev-other".to_string();
        assert!(open_notification(&sealed, &key).is_err());
    }

    #[test]
    fn priority10_is_reserved_and_budgeted() {
        let now = Utc::now();
        let mut budgeter = LiveActivityBudgeter::new(1);
        let first = budgeter.authorize(NotificationKind::NeedsYou, true, now);
        assert!(first.allowed);
        assert_eq!(first.effective_priority, 10);
        let second = budgeter.authorize(NotificationKind::Failure, true, now);
        assert!(!second.allowed);
        assert_eq!(second.effective_priority, 5);
        let routine = budgeter.authorize(NotificationKind::RoutineProgress, true, now);
        assert_eq!(routine.effective_priority, 5);
        assert!(routine.allowed);
    }
}
