use std::collections::{HashMap, VecDeque};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use blake2::{Blake2s256, Digest};
use chacha20poly1305::aead::{Aead, AeadCore, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use chrono::{DateTime, Duration, Utc};
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use crate::error::{ConnectError, ConnectResult};
use crate::identity::{DeviceId, EnvironmentId};
use crate::presence::{ExplicitPresenceTracker, PresenceSignal};
use crate::repo::ConnectRepository;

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
) -> ConnectResult<Zeroizing<[u8; 32]>> {
    let mut salt = Vec::new();
    for part in [environment_id, device_id] {
        salt.extend_from_slice(&(part.len() as u32).to_be_bytes());
        salt.extend_from_slice(part.as_bytes());
    }
    let salt = Zeroizing::new(salt);
    let prk = Zeroizing::new(hmac_blake2s256(&salt, ikm));
    let info = b"opensui-notification-v1";
    let mut t1_input = Zeroizing::new(Vec::with_capacity(info.len() + 1));
    t1_input.extend_from_slice(info);
    t1_input.push(1);
    Ok(Zeroizing::new(hmac_blake2s256(&prk[..], &t1_input)))
}

fn hmac_blake2s256(key: &[u8], data: &[u8]) -> [u8; 32] {
    const BLOCK_SIZE: usize = 64;
    let mut key_block = Zeroizing::new([0u8; BLOCK_SIZE]);
    if key.len() > BLOCK_SIZE {
        let hashed_array: [u8; 32] = Blake2s256::digest(key).into();
        let hashed = Zeroizing::new(hashed_array);
        key_block[..hashed.len()].copy_from_slice(&hashed[..]);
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
    let plaintext = Zeroizing::new(serde_json::to_vec(payload)?);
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
    let plaintext = Zeroizing::new(
        cipher
            .decrypt(
                Nonce::from_slice(&envelope.nonce),
                Payload {
                    msg: &envelope.ciphertext,
                    aad: &ad,
                },
            )
            .map_err(|_| ConnectError::PushDecryptionFailed)?,
    );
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

/// Push target whose secret notification key has already been resolved from secure
/// storage by the caller. The coordinator never persists or logs this key; only sealed
/// ciphertext and nonce enter `push_outbox`.
#[derive(Clone)]
pub struct PushNotificationTarget {
    pub push_device_id: String,
    pub connect_device_id: String,
    pub notification_key: [u8; 32],
}

impl std::fmt::Debug for PushNotificationTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PushNotificationTarget")
            .field("push_device_id", &self.push_device_id)
            .field("connect_device_id", &self.connect_device_id)
            .field("notification_key", &"[REDACTED]")
            .finish()
    }
}

impl Drop for PushNotificationTarget {
    fn drop(&mut self) {
        self.notification_key.zeroize();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushEnqueueStatus {
    Enqueued,
    SuppressedByPresence,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PushEnqueueOutcome {
    pub status: PushEnqueueStatus,
    pub push_outbox_id: Option<String>,
    pub effective_priority: u8,
}

/// Host-side privacy-preserving push coordinator. It combines explicit presence,
/// priority-10 budgeting, payload sealing, durable outbox enqueueing, and cross-device
/// cancellation for attention items answered elsewhere.
pub struct PushNotificationCoordinator {
    presence: ExplicitPresenceTracker,
    budgeter: LiveActivityBudgeter,
    repository: ConnectRepository,
    attention_outbox_ids: HashMap<String, Vec<String>>,
}

impl PushNotificationCoordinator {
    pub fn new(repository: ConnectRepository) -> Self {
        Self {
            presence: ExplicitPresenceTracker::new(),
            budgeter: LiveActivityBudgeter::default(),
            repository,
            attention_outbox_ids: HashMap::new(),
        }
    }

    pub fn with_budgeter(repository: ConnectRepository, budgeter: LiveActivityBudgeter) -> Self {
        Self {
            presence: ExplicitPresenceTracker::new(),
            budgeter,
            repository,
            attention_outbox_ids: HashMap::new(),
        }
    }

    pub fn record_presence(&mut self, signal: PresenceSignal) {
        self.presence.record(signal);
    }

    pub fn presence(&self) -> &ExplicitPresenceTracker {
        &self.presence
    }

    /// Seal and enqueue one notification unless explicit cross-device presence proves it
    /// is already being handled. Plaintext fields never touch SQLite; the repository row
    /// contains only ciphertext, nonce, kind, priority, and delivery metadata.
    pub async fn enqueue_notification(
        &mut self,
        target: &PushNotificationTarget,
        payload: SealedNotificationPayload,
        state_changed: bool,
        ttl_seconds: u32,
    ) -> ConnectResult<PushEnqueueOutcome> {
        if payload.device_id != target.connect_device_id {
            return Err(ConnectError::InvalidInput(
                "push target device does not match notification payload".to_string(),
            ));
        }
        let now = Utc::now();
        if self
            .presence
            .should_suppress_push(payload.attention_id.as_deref(), now)
        {
            return Ok(PushEnqueueOutcome {
                status: PushEnqueueStatus::SuppressedByPresence,
                push_outbox_id: None,
                effective_priority: 0,
            });
        }
        let budget = self.budgeter.authorize(payload.kind, state_changed, now);
        // The durable outbox row id doubles as the AEAD associated-data message id. This
        // lets the delivery worker reconstruct a verifiable envelope from `due_push_outbox`
        // plus public device metadata without storing plaintext or secret key material.
        let push_message_id = format!("push_{}", uuid::Uuid::new_v4().simple());
        let sealed = seal_notification(&payload, &target.notification_key, &push_message_id)?;
        let outbox_id = self
            .repository
            .enqueue_push_outbox_with_id(
                &push_message_id,
                &target.push_device_id,
                payload.kind,
                &sealed.ciphertext,
                &sealed.nonce,
                budget.effective_priority,
                ttl_seconds,
            )
            .await?;
        if let Some(attention_id) = &payload.attention_id {
            self.attention_outbox_ids
                .entry(attention_id.clone())
                .or_default()
                .push(outbox_id.clone());
        }
        Ok(PushEnqueueOutcome {
            status: PushEnqueueStatus::Enqueued,
            push_outbox_id: Some(outbox_id),
            effective_priority: budget.effective_priority,
        })
    }

    /// Record that an attention item was answered on another surface and cancel every
    /// still-unsent push row this coordinator created for it. Already-sent rows remain
    /// immutable delivery evidence.
    pub async fn answer_attention_elsewhere(
        &mut self,
        attention_id: &str,
        at: DateTime<Utc>,
    ) -> ConnectResult<usize> {
        self.presence.record(PresenceSignal::UserAnswered {
            attention_id: attention_id.to_string(),
            at,
        });
        self.cancel_attention_notifications(attention_id).await
    }

    /// Cancel unsent pushes associated with an attention id without otherwise recording
    /// user input presence. Returns the number of rows transitioned to `cancelled`.
    pub async fn cancel_attention_notifications(
        &mut self,
        attention_id: &str,
    ) -> ConnectResult<usize> {
        let ids = self
            .attention_outbox_ids
            .get(attention_id)
            .cloned()
            .unwrap_or_default();
        let mut cancelled = 0usize;
        for id in &ids {
            if self.repository.cancel_pending_push_outbox(id).await? {
                cancelled += 1;
            }
        }
        // Keep the index intact if any database cancellation fails so a caller can retry;
        // already-cancelled rows are harmless no-ops on that retry.
        self.attention_outbox_ids.remove(attention_id);
        Ok(cancelled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presence::PresenceSignal;
    use crate::repo::ConnectRepository;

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
            "gbToFZV-aK-0xlK7d4Am-S4f-1f4uZKmwHSe58DnCi4"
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

    async fn coordinator_fixture() -> (ConnectRepository, PushNotificationTarget) {
        let db = opensui_db::Database::connect_in_memory().await.unwrap();
        let repo = ConnectRepository::new(db);
        repo.insert_device_with_id(
            "dev-1",
            crate::repo::NewConnectDevice {
                environment_id: "env-1".to_string(),
                label: "Test phone".to_string(),
                platform: "ios".to_string(),
                app_version: Some("0.1".to_string()),
                noise_public_key: crate::identity::encode_b64u(&[1u8; 32]),
                signing_public_key: crate::identity::encode_b64u(&[2u8; 32]),
                key_fingerprint: "dev:test".to_string(),
                signing_key_fingerprint: "sig:test".to_string(),
                scopes: vec!["attention:respond".to_string()],
                paired_via: "test".to_string(),
                pairing_session_id: None,
                expires_at: None,
            },
        )
        .await
        .unwrap();
        let push_device_id = repo
            .insert_push_device(crate::repo::NewPushDevice {
                connect_device_id: "dev-1".to_string(),
                platform: "ios".to_string(),
                provider: "apns".to_string(),
                push_token_secret_ref: Some("vault://push-token".to_string()),
                webpush_endpoint: None,
                webpush_p256dh: None,
                webpush_auth_secret_ref: None,
                notification_key_ref: "vault://notification-key".to_string(),
                language: Some("en".to_string()),
                level: "active".to_string(),
                preview_mode: "when-unlocked".to_string(),
                sound: Some("default".to_string()),
            })
            .await
            .unwrap();
        (
            repo,
            PushNotificationTarget {
                push_device_id,
                connect_device_id: "dev-1".to_string(),
                notification_key: [7u8; 32],
            },
        )
    }

    #[tokio::test]
    async fn coordinator_seals_enqueues_and_cancels_pending_attention_push() {
        let (repo, target) = coordinator_fixture().await;
        let mut coordinator = PushNotificationCoordinator::new(repo.clone());
        let plaintext_payload = payload();
        let outcome = coordinator
            .enqueue_notification(&target, plaintext_payload.clone(), false, 300)
            .await
            .unwrap();
        assert_eq!(outcome.status, PushEnqueueStatus::Enqueued);
        assert_eq!(outcome.effective_priority, 5);
        let outbox_id = outcome.push_outbox_id.unwrap();
        let due = repo.due_push_outbox(10).await.unwrap();
        assert_eq!(due.len(), 1);
        assert!(!due[0].sealed_payload.is_empty());
        assert!(!due[0]
            .sealed_payload
            .windows(b"Sui needs your approval".len())
            .any(|window| window == b"Sui needs your approval"));
        let push_device = repo
            .push_device_by_id(&due[0].push_device_id)
            .await
            .unwrap()
            .unwrap();
        let connect_device = repo
            .device_by_id(&push_device.connect_device_id)
            .await
            .unwrap();
        let reconstructed = SealedPushEnvelope {
            v: PUSH_ENVELOPE_VERSION,
            environment_id: connect_device.environment_id.clone(),
            device_id: connect_device.id.clone(),
            push_message_id: due[0].id.clone(),
            nonce: due[0].payload_nonce.clone(),
            ciphertext: due[0].sealed_payload.clone(),
        };
        assert_eq!(
            open_notification(&reconstructed, &target.notification_key).unwrap(),
            plaintext_payload
        );
        let cancelled = coordinator
            .answer_attention_elsewhere("att-1", Utc::now())
            .await
            .unwrap();
        assert_eq!(cancelled, 1);
        let status: String = sqlx::query_scalar("SELECT status FROM push_outbox WHERE id = ?")
            .bind(outbox_id)
            .fetch_one(repo.database().pool())
            .await
            .unwrap();
        assert_eq!(status, "cancelled");
    }

    #[tokio::test]
    async fn coordinator_suppresses_only_explicit_recent_visible_presence() {
        let (repo, target) = coordinator_fixture().await;
        let mut coordinator = PushNotificationCoordinator::new(repo);
        let now = Utc::now();
        coordinator.record_presence(PresenceSignal::ClientVisible {
            surface: crate::presence::ClientSurface::Desktop,
            at: now,
        });
        let visible_only = coordinator
            .enqueue_notification(&target, payload(), false, 300)
            .await
            .unwrap();
        assert_eq!(visible_only.status, PushEnqueueStatus::Enqueued);

        coordinator.record_presence(PresenceSignal::UserTyped { at: now });
        let suppressed = coordinator
            .enqueue_notification(&target, payload(), false, 300)
            .await
            .unwrap();
        assert_eq!(suppressed.status, PushEnqueueStatus::SuppressedByPresence);
        assert!(suppressed.push_outbox_id.is_none());
    }
    #[test]
    fn length_prefixed_salt_provides_unambiguous_domain_separation() {
        let concatenation_collision_left = derive_notification_key(b"ikm", "ab", "c").unwrap();
        let concatenation_collision_right = derive_notification_key(b"ikm", "a", "bc").unwrap();
        assert_ne!(
            &concatenation_collision_left[..],
            &concatenation_collision_right[..]
        );
    }
}
