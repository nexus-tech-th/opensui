use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Mutex;
use std::time::Duration;

use base64::Engine as _;
use chrono::{DateTime, Utc};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

use crate::error::{ConnectError, ConnectResult};
use crate::identity::{
    blake2s256_digest, canonical_key_fingerprint, decode_b64u, encode_b64u, verify_signed_message,
    DeviceGrantV1, DeviceIdentityV1, DevicePlatform, IdentityKeypair,
};
use crate::noise::{sas_from_transcript_hash, PairingPsk};
use crate::relay_url::validate_relay_url;
use crate::repo::NewConnectDevice;

pub const PAIRING_TTL: Duration = Duration::from_secs(10 * 60);
pub const MAX_PAIRING_ATTEMPTS: u32 = 5;
pub const DEVICE_PAIRING_ACK_DOMAIN: &[u8] = b"opensui-device-pairing-ack-v1";
const CODE_LEN: usize = 12;
const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Unicode format characters can reorder, hide, or visually splice remote-controlled display
/// text even when a client technically renders it as a plain string.
const VISUAL_FORMAT_CONTROL_RANGES: &[(char, char)] = &[
    ('\u{00ad}', '\u{00ad}'),
    ('\u{0600}', '\u{0605}'),
    ('\u{061c}', '\u{061c}'),
    ('\u{06dd}', '\u{06dd}'),
    ('\u{070f}', '\u{070f}'),
    ('\u{0890}', '\u{0891}'),
    ('\u{08e2}', '\u{08e2}'),
    ('\u{180e}', '\u{180e}'),
    ('\u{200b}', '\u{200b}'),
    ('\u{200e}', '\u{200f}'),
    ('\u{202a}', '\u{202e}'),
    ('\u{2060}', '\u{206f}'),
    ('\u{feff}', '\u{feff}'),
    ('\u{fff9}', '\u{fffb}'),
    ('\u{110bd}', '\u{110bd}'),
    ('\u{110cd}', '\u{110cd}'),
    ('\u{13430}', '\u{1343f}'),
    ('\u{1bca0}', '\u{1bca3}'),
    ('\u{1d173}', '\u{1d17a}'),
    ('\u{e0001}', '\u{e0001}'),
    ('\u{e0020}', '\u{e007f}'),
];

fn canonical_pairing_metadata(value: &str) -> String {
    value
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .collect()
}

fn contains_encoded_psk(fields: &[&str], encoded_psk: &str) -> bool {
    let canonical = canonical_pairing_metadata(&fields.concat());
    let mut variants = vec![encoded_psk.to_string()];
    if let Ok(raw) = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(encoded_psk) {
        variants.push(base64::engine::general_purpose::STANDARD.encode(raw));
    }
    variants
        .iter()
        .map(|secret| canonical_pairing_metadata(secret))
        .any(|secret| canonical.contains(&secret))
}

fn is_visual_format_control(ch: char) -> bool {
    VISUAL_FORMAT_CONTROL_RANGES
        .iter()
        .any(|(start, end)| ch >= *start && ch <= *end)
}

/// Human-readable device labels are remote-controlled input. Strip delimiters, Cc/Cf visual
/// controls, bidi controls, and zero-width characters before approval display or durable
/// enrollment; collapse whitespace and cap the result at `max_chars` Unicode scalar values. ZWJ/ZWNJ are preserved because they carry meaning in emoji and Thai/Indic text; callers enforce byte caps separately.
pub fn sanitize_pairing_display_label(label: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut pending_space = false;
    for ch in label.chars() {
        if ch == '`' || ch.is_control() || is_visual_format_control(ch) {
            pending_space = pending_space || ch.is_whitespace();
            continue;
        }
        if ch.is_whitespace() {
            pending_space = true;
            continue;
        }
        if pending_space && !out.is_empty() {
            out.push(' ');
        }
        pending_space = false;
        out.push(ch);
        if out.chars().count() >= max_chars {
            break;
        }
    }
    out.trim().to_string()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingRouteHint {
    pub kind: String,
    pub base_url: String,
    pub priority: u8,
}

#[derive(Clone, Debug)]
pub struct PairingSessionConfig {
    pub environment_id: String,
    pub environment_noise_fingerprint: String,
    /// Public X25519 Noise key used by remote clients to derive the relay mailbox.
    /// It is not secret; including it in the QR payload avoids weakening mailbox
    /// discovery to an unauthenticated directory lookup.
    pub environment_noise_public_key: Option<String>,
    pub routes: Vec<PairingRouteHint>,
    pub relay_url: Option<String>,
    pub lan_hint: Option<String>,
    pub scopes: Vec<String>,
    pub requires_approval: bool,
    pub ttl: Duration,
}

impl PairingSessionConfig {
    pub fn new(
        environment_id: impl Into<String>,
        environment_noise_fingerprint: impl Into<String>,
    ) -> Self {
        Self {
            environment_id: environment_id.into(),
            environment_noise_fingerprint: environment_noise_fingerprint.into(),
            environment_noise_public_key: None,
            routes: Vec::new(),
            relay_url: None,
            lan_hint: None,
            scopes: Vec::new(),
            requires_approval: true,
            ttl: PAIRING_TTL,
        }
    }

    pub fn with_environment_noise_public_key(mut self, public_key: impl Into<String>) -> Self {
        self.environment_noise_public_key = Some(public_key.into());
        self
    }
}

/// One-time pairing offer shown as QR or typed short code. The PSK is intentionally
/// in-memory/display-only; durable storage must persist only an opaque secret reference.
#[derive(Clone)]
pub struct PairingOffer {
    pub session_id: String,
    pub session_generation: u64,
    pub environment_id: String,
    pub environment_noise_fingerprint: String,
    pub psk: PairingPsk,
    pub short_code: String,
    pub lookup_key_hash: String,
    pub qr_uri: String,
    pub expires_at: DateTime<Utc>,
    pub requires_approval: bool,
}

impl fmt::Debug for PairingOffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingOffer")
            .field("session_id", &self.session_id)
            .field("session_generation", &self.session_generation)
            .field("environment_id", &self.environment_id)
            .field(
                "environment_noise_fingerprint",
                &self.environment_noise_fingerprint,
            )
            .field("psk", &self.psk)
            .field("short_code", &"[REDACTED_PAIRING_SECRET]")
            .field("lookup_key_hash", &"[REDACTED_LOOKUP_KEY]")
            .field("qr_uri", &"[REDACTED_PAIRING_QR_URI]")
            .field("expires_at", &self.expires_at)
            .field("requires_approval", &self.requires_approval)
            .finish()
    }
}

#[derive(Clone, Debug)]
pub struct ScannedPairingOffer {
    pub environment_id: String,
    pub environment_noise_fingerprint: String,
    pub environment_noise_public_key: Option<String>,
    pub session_id: String,
    pub psk: PairingPsk,
    pub relay_url: Option<String>,
    pub lan_hint: Option<String>,
    pub expires_at: DateTime<Utc>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairingSessionStatus {
    Pending,
    Approved,
    Consumed,
    Cancelled,
    Expired,
    Exhausted,
}

/// Durable post-commit progression after atomic device enrollment on the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PairingPostCommitStage {
    EnrollmentCommitted,
    DeviceAcknowledged,
    Ready,
}

impl PairingPostCommitStage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::EnrollmentCommitted => "enrollment_committed",
            Self::DeviceAcknowledged => "device_acknowledged",
            Self::Ready => "ready",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "enrollment_committed" => Some(Self::EnrollmentCommitted),
            "device_acknowledged" => Some(Self::DeviceAcknowledged),
            "ready" => Some(Self::Ready),
            _ => None,
        }
    }

    pub fn rank(self) -> u8 {
        match self {
            Self::EnrollmentCommitted => 1,
            Self::DeviceAcknowledged => 2,
            Self::Ready => 3,
        }
    }

    pub fn is_acknowledged_or_ready(self) -> bool {
        matches!(self, Self::DeviceAcknowledged | Self::Ready)
    }
}

/// Build the canonical length-prefixed acknowledgement payload signed by the newly enrolled device's
/// Ed25519 key. Length-prefixing eliminates delimiter-injection ambiguity across every field.
pub fn device_pairing_ack_message(
    device_id: &str,
    device_signing_public_key: &str,
    pairing_session_id: &str,
    enrollment_generation: u64,
    transcript_hash_b64: &str,
) -> Vec<u8> {
    fn push_field(buf: &mut Vec<u8>, bytes: &[u8]) {
        let len = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
        buf.extend_from_slice(&len.to_be_bytes());
        buf.extend_from_slice(bytes);
    }

    let mut msg = Vec::with_capacity(
        32 + device_id.len()
            + device_signing_public_key.len()
            + pairing_session_id.len()
            + transcript_hash_b64.len(),
    );
    push_field(&mut msg, device_id.as_bytes());
    push_field(&mut msg, device_signing_public_key.as_bytes());
    push_field(&mut msg, pairing_session_id.as_bytes());
    msg.extend_from_slice(&enrollment_generation.to_be_bytes());
    push_field(&mut msg, transcript_hash_b64.as_bytes());
    msg
}

/// Cryptographic proof signed by the newly enrolled device proving possession of its Ed25519
/// identity key bound to the enrollment session, epoch generation, and Noise transcript hash.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevicePairingAckV1 {
    pub device_id: String,
    pub device_signing_public_key: String,
    pub pairing_session_id: String,
    pub enrollment_generation: u64,
    #[serde(default)]
    pub transcript_hash_b64: String,
    pub signature: String,
}

impl DevicePairingAckV1 {
    pub fn sign(
        identity: &IdentityKeypair,
        device_id: &str,
        pairing_session_id: &str,
        enrollment_generation: u64,
        transcript_hash_b64: &str,
    ) -> Self {
        let device_signing_public_key = identity.signing_public_key_b64();
        let message = device_pairing_ack_message(
            device_id,
            &device_signing_public_key,
            pairing_session_id,
            enrollment_generation,
            transcript_hash_b64,
        );
        let signature = identity.sign_message(DEVICE_PAIRING_ACK_DOMAIN, &message);
        Self {
            device_id: device_id.to_string(),
            device_signing_public_key,
            pairing_session_id: pairing_session_id.to_string(),
            enrollment_generation,
            transcript_hash_b64: transcript_hash_b64.to_string(),
            signature,
        }
    }

    /// Strictly verify field bounds, session/device/generation/transcript bindings, and the
    /// Ed25519 signature. Fails closed on any mismatch or malformed key/signature material.
    pub fn verify_strict(
        &self,
        expected_device_id: &str,
        expected_signing_public_key: &str,
        expected_session_id: &str,
        expected_generation: u64,
        expected_transcript_hash_b64: Option<&str>,
    ) -> ConnectResult<()> {
        if self.device_id.trim().is_empty()
            || self.device_id.len() > 128
            || self.device_id.chars().any(char::is_control)
            || self.device_signing_public_key.trim().is_empty()
            || self.pairing_session_id.trim().is_empty()
            || self.pairing_session_id.len() > 128
            || self.signature.trim().is_empty()
            || self.enrollment_generation == 0
            || expected_generation == 0
        {
            return Err(ConnectError::DeviceAcknowledgementFailed(
                "acknowledgement payload contains empty or malformed fields".to_string(),
            ));
        }
        if self.device_id != expected_device_id {
            return Err(ConnectError::DeviceAcknowledgementFailed(
                "acknowledgement device_id mismatch".to_string(),
            ));
        }
        if self.device_signing_public_key != expected_signing_public_key {
            return Err(ConnectError::DeviceAcknowledgementFailed(
                "acknowledgement signing key does not match enrolled device".to_string(),
            ));
        }
        if self.pairing_session_id != expected_session_id {
            return Err(ConnectError::DeviceAcknowledgementFailed(
                "acknowledgement pairing_session_id mismatch".to_string(),
            ));
        }
        if self.enrollment_generation != expected_generation {
            return Err(ConnectError::DeviceAcknowledgementFailed(format!(
                "acknowledgement generation {} does not match committed generation {}",
                self.enrollment_generation, expected_generation
            )));
        }
        if let Some(expected_tx) = expected_transcript_hash_b64 {
            if self.transcript_hash_b64 != expected_tx {
                return Err(ConnectError::DeviceAcknowledgementFailed(
                    "acknowledgement transcript hash mismatch".to_string(),
                ));
            }
        }
        if !self.transcript_hash_b64.is_empty() {
            let decoded = decode_b64u(&self.transcript_hash_b64).map_err(|_| {
                ConnectError::DeviceAcknowledgementFailed(
                    "acknowledgement transcript hash is not valid base64url".to_string(),
                )
            })?;
            if decoded.len() != 32 {
                return Err(ConnectError::DeviceAcknowledgementFailed(
                    "acknowledgement transcript hash must decode to 32 bytes".to_string(),
                ));
            }
        }
        let message = device_pairing_ack_message(
            &self.device_id,
            &self.device_signing_public_key,
            &self.pairing_session_id,
            self.enrollment_generation,
            &self.transcript_hash_b64,
        );
        verify_signed_message(
            expected_signing_public_key,
            DEVICE_PAIRING_ACK_DOMAIN,
            &message,
            &self.signature,
        )
        .map_err(|_| {
            ConnectError::DeviceAcknowledgementFailed(
                "acknowledgement Ed25519 signature verification failed".to_string(),
            )
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GenerationCancelMemoryOutcome {
    Cancelled { generation: u64 },
    AlreadyTerminal { generation: u64 },
    StaleGeneration { current_generation: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingSessionSnapshot {
    pub session_id: String,
    pub environment_id: String,
    pub session_generation: u64,
    pub status: PairingSessionStatus,
    pub expires_at: DateTime<Utc>,
    pub requires_approval: bool,
    pub host_approved: bool,
    pub winning_attention_id: Option<String>,
    pub winning_claim_generation: Option<u64>,
    pub post_commit_stage: Option<PairingPostCommitStage>,
    pub committed_generation: Option<u64>,
    pub committed_device_id: Option<String>,
    pub committed_transcript_hash_b64: Option<String>,
}

/// Verified inputs produced by a completed remote Noise_XXpsk3 pairing handshake.
///
/// This type deliberately contains real remote public keys and the real transcript SAS.
/// The host enrollment path must never substitute deterministic placeholder keys for
/// these values: doing so would make later revocation and static-key authentication
/// meaningless.
#[derive(Clone, Debug)]
pub struct RemoteNoiseEnrollmentInput {
    pub pairing_session_id: String,
    pub environment_id: String,
    pub device: DeviceIdentityV1,
    pub requested_scopes: Vec<String>,
    pub parent_scopes: Vec<String>,
    pub transcript_hash: [u8; 32],
    pub handshake_sas: String,
    /// SAS explicitly approved by the local host operator after comparing both sides.
    pub host_approved_sas: String,
    pub device_expires_at: Option<DateTime<Utc>>,
}

/// Operator-verified local trust-on-first-use enrollment input. Deliberately carries NO
/// transcript hash or SAS material: there is no Noise session in this flow, and the type
/// makes that absence structural rather than conventional.
#[derive(Debug, Clone)]
pub struct LocalTofuEnrollmentInput {
    pub pairing_session_id: String,
    pub environment_id: String,
    pub device: DeviceIdentityV1,
    pub requested_scopes: Vec<String>,
    pub parent_scopes: Vec<String>,
    pub device_expires_at: Option<DateTime<Utc>>,
}

/// Real enrollment artifacts derived from the authenticated remote Noise identity.
#[derive(Clone, Debug)]
pub struct RemoteNoiseEnrollment {
    pub new_device: NewConnectDevice,
    pub grant: DeviceGrantV1,
    pub sas: String,
    pub transcript_hash_b64: String,
}

fn decode_device_public_key_32(value: &str) -> ConnectResult<[u8; 32]> {
    let bytes = decode_b64u(value)?;
    <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| ConnectError::InvalidKeyMaterial)
}

fn device_platform_label(platform: &DevicePlatform) -> String {
    match platform {
        DevicePlatform::Ios => "ios".to_string(),
        DevicePlatform::Android => "android".to_string(),
        DevicePlatform::Macos => "macos".to_string(),
        DevicePlatform::Linux => "linux".to_string(),
        DevicePlatform::Windows => "windows".to_string(),
        DevicePlatform::Web => "web".to_string(),
        DevicePlatform::Unknown(value) => value.trim().to_ascii_lowercase(),
    }
}

struct PairingSessionRecord {
    environment_id: String,
    psk: PairingPsk,
    lookup_key_hash: String,
    expires_at: DateTime<Utc>,
    requires_approval: bool,
    host_approved: bool,
    session_generation: u64,
    winning_attention_id: Option<String>,
    winning_claim_generation: Option<u64>,
    next_claim_generation: u64,
    remaining_uses: u32,
    attempt_count: u32,
    in_flight_pre_auth_ids: HashSet<String>,
    consumed_at: Option<DateTime<Utc>>,
    cancelled_at: Option<DateTime<Utc>>,
    post_commit_stage: Option<PairingPostCommitStage>,
    committed_generation: Option<u64>,
    committed_device_id: Option<String>,
    committed_transcript_hash_b64: Option<String>,
}

impl fmt::Debug for PairingSessionRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingSessionRecord")
            .field("environment_id", &self.environment_id)
            .field("psk", &self.psk)
            .field("lookup_key_hash", &"[REDACTED_LOOKUP_KEY]")
            .field("expires_at", &self.expires_at)
            .field("requires_approval", &self.requires_approval)
            .field("host_approved", &self.host_approved)
            .field("session_generation", &self.session_generation)
            .field("winning_attention_id", &self.winning_attention_id)
            .field("remaining_uses", &self.remaining_uses)
            .field("attempt_count", &self.attempt_count)
            .field("consumed_at", &self.consumed_at)
            .field("cancelled_at", &self.cancelled_at)
            .field("post_commit_stage", &self.post_commit_stage)
            .field("committed_generation", &self.committed_generation)
            .field("committed_device_id", &self.committed_device_id)
            .finish()
    }
}

impl PairingSessionRecord {
    fn expired(&self, now: DateTime<Utc>) -> bool {
        self.expires_at <= now
    }

    fn status(&self, now: DateTime<Utc>) -> PairingSessionStatus {
        if self.cancelled_at.is_some() {
            PairingSessionStatus::Cancelled
        } else if self.consumed_at.is_some() {
            PairingSessionStatus::Consumed
        } else if self.expired(now) {
            PairingSessionStatus::Expired
        } else if self.attempt_count >= MAX_PAIRING_ATTEMPTS {
            PairingSessionStatus::Exhausted
        } else if self.host_approved {
            PairingSessionStatus::Approved
        } else {
            PairingSessionStatus::Pending
        }
    }
}

/// In-memory one-time pairing session engine. The host UI/approval authority owns
/// explicit approval; scans and typed-code lookups never approve implicitly.
#[derive(Debug, Default)]
pub struct PairingEngine {
    sessions: Mutex<HashMap<String, PairingSessionRecord>>,
}

impl PairingEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn create_session(&self, config: PairingSessionConfig) -> ConnectResult<PairingOffer> {
        if config.environment_id.trim().is_empty()
            || config.environment_noise_fingerprint.trim().is_empty()
        {
            return Err(ConnectError::InvalidInput(
                "pairing requires environment id and fingerprint".to_string(),
            ));
        }
        if let Some(public_key) = &config.environment_noise_public_key {
            let decoded = decode_b64u(public_key)?;
            if decoded.len() != 32 {
                return Err(ConnectError::InvalidKeyMaterial);
            }
            if canonical_key_fingerprint("env", &decoded) != config.environment_noise_fingerprint {
                return Err(ConnectError::InvalidInput(
                    "environment Noise public key does not match pairing fingerprint".to_string(),
                ));
            }
        }
        if config.ttl.is_zero() || config.ttl > Duration::from_secs(15 * 60) {
            return Err(ConnectError::InvalidInput(
                "pairing ttl must be positive and no more than 15 minutes".to_string(),
            ));
        }
        validate_optional_hint_url(config.relay_url.as_deref(), true)?;
        validate_optional_hint_url(config.lan_hint.as_deref(), false)?;
        for route in &config.routes {
            Url::parse(&route.base_url).map_err(|_| {
                ConnectError::InvalidInput("pairing route hint is not a valid URL".to_string())
            })?;
        }

        let session_id = format!("pair_{}", Uuid::new_v4().simple());
        let mut psk_bytes = [0u8; 32];
        OsRng.fill_bytes(&mut psk_bytes);
        let psk = PairingPsk::from_bytes(psk_bytes);
        let short_code = generate_short_code();
        let normalized_code = normalize_short_code(&short_code)?;
        let lookup_key_hash = pairing_lookup_key_hash(&normalized_code);
        let expires_at = Utc::now()
            + chrono::Duration::from_std(config.ttl)
                .map_err(|_| ConnectError::InvalidInput("invalid pairing ttl".to_string()))?;
        let qr_uri = build_pairing_qr_uri(&config, &session_id, &psk, expires_at)?;

        let record = PairingSessionRecord {
            environment_id: config.environment_id.clone(),
            psk: psk.clone(),
            lookup_key_hash: lookup_key_hash.clone(),
            expires_at,
            requires_approval: config.requires_approval,
            host_approved: false,
            session_generation: 1,
            winning_attention_id: None,
            winning_claim_generation: None,
            next_claim_generation: 0,
            remaining_uses: 1,
            attempt_count: 0,
            in_flight_pre_auth_ids: HashSet::new(),
            consumed_at: None,
            cancelled_at: None,
            post_commit_stage: None,
            committed_generation: None,
            committed_device_id: None,
            committed_transcript_hash_b64: None,
        };
        self.sessions
            .lock()
            .expect("pairing sessions lock")
            .insert(session_id.clone(), record);

        Ok(PairingOffer {
            session_id,
            session_generation: 1,
            environment_id: config.environment_id,
            environment_noise_fingerprint: config.environment_noise_fingerprint,
            psk,
            short_code,
            lookup_key_hash,
            qr_uri,
            expires_at,
            requires_approval: config.requires_approval,
        })
    }

    pub fn session_exists(&self, session_id: &str) -> bool {
        self.sessions
            .lock()
            .expect("pairing sessions lock")
            .contains_key(session_id)
    }

    pub fn session_expires_at(&self, session_id: &str) -> ConnectResult<DateTime<Utc>> {
        let guard = self.sessions.lock().expect("pairing sessions lock");
        let session = guard.get(session_id).ok_or(ConnectError::PairingNotFound)?;
        Ok(session.expires_at)
    }

    pub fn session_generation(&self, session_id: &str) -> ConnectResult<u64> {
        let guard = self.sessions.lock().expect("pairing sessions lock");
        let session = guard.get(session_id).ok_or(ConnectError::PairingNotFound)?;
        Ok(session.session_generation)
    }

    pub fn snapshot(&self, session_id: &str) -> ConnectResult<PairingSessionSnapshot> {
        let guard = self.sessions.lock().expect("pairing sessions lock");
        let session = guard.get(session_id).ok_or(ConnectError::PairingNotFound)?;
        Ok(PairingSessionSnapshot {
            session_id: session_id.to_string(),
            environment_id: session.environment_id.clone(),
            session_generation: session.session_generation,
            status: session.status(Utc::now()),
            expires_at: session.expires_at,
            requires_approval: session.requires_approval,
            host_approved: session.host_approved,
            winning_attention_id: session.winning_attention_id.clone(),
            winning_claim_generation: session.winning_claim_generation,
            post_commit_stage: session.post_commit_stage,
            committed_generation: session.committed_generation,
            committed_device_id: session.committed_device_id.clone(),
            committed_transcript_hash_b64: session.committed_transcript_hash_b64.clone(),
        })
    }

    /// Advance the lifecycle generation epoch on retry/recovery when a live session has not yet
    /// committed, cancelled, or expired. Clears any un-committed host approval and claim winner
    /// from the prior epoch so stale callbacks cannot act on the new generation.
    pub fn advance_session_generation(&self, session_id: &str) -> ConnectResult<u64> {
        let mut guard = self.sessions.lock().expect("pairing sessions lock");
        let session = guard
            .get_mut(session_id)
            .ok_or(ConnectError::PairingNotFound)?;
        ensure_attempt_allowed(session, Utc::now())?;
        if session.committed_generation.is_some() || session.post_commit_stage.is_some() {
            return Err(ConnectError::PairingConsumed);
        }
        session.session_generation = session.session_generation.saturating_add(1);
        session.host_approved = false;
        session.winning_attention_id = None;
        session.winning_claim_generation = None;
        session.in_flight_pre_auth_ids.clear();
        Ok(session.session_generation)
    }

    /// Monotonically synchronize an in-memory session up to a higher durable SQLite epoch.
    pub fn sync_session_generation(&self, session_id: &str, generation: u64) -> bool {
        let mut guard = self.sessions.lock().expect("pairing sessions lock");
        let Some(session) = guard.get_mut(session_id) else {
            return false;
        };
        if generation > session.session_generation && session.committed_generation.is_none() {
            session.session_generation = generation;
            session.host_approved = false;
            session.winning_attention_id = None;
            session.winning_claim_generation = None;
            session.in_flight_pre_auth_ids.clear();
            return true;
        }
        false
    }

    /// Ensure the in-memory session reflects at least `target_generation`, clearing stale
    /// uncommitted approval claims from older epochs.
    pub fn sync_or_advance_session_generation(
        &self,
        session_id: &str,
        target_generation: u64,
    ) -> ConnectResult<u64> {
        let mut guard = self.sessions.lock().expect("pairing sessions lock");
        let session = guard
            .get_mut(session_id)
            .ok_or(ConnectError::PairingNotFound)?;
        ensure_attempt_allowed(session, Utc::now())?;
        if session.committed_generation.is_some() || session.post_commit_stage.is_some() {
            return Err(ConnectError::PairingConsumed);
        }
        if target_generation > session.session_generation {
            session.session_generation = target_generation;
            session.host_approved = false;
            session.winning_attention_id = None;
            session.winning_claim_generation = None;
            session.in_flight_pre_auth_ids.clear();
        }
        Ok(session.session_generation)
    }

    /// Record the exact attention item that won the atomic pairing approval claim. The winner
    /// is correlation metadata, not secret material, and is deliberately idempotent for the same
    /// item because the HTTP claim path and the waiter both observe the approval boundary.
    /// Record a pre-commit approval claim and return its unique generation. Unlike the
    /// post-commit waiter confirmation, even a same-item overlapping claim validates usability
    /// again and receives a new generation so stale rollback recovery cannot clear it.
    pub fn claim_pairing_winner(&self, session_id: &str, attention_id: &str) -> ConnectResult<u64> {
        self.claim_pairing_winner_for_generation(session_id, attention_id, None)
    }

    pub fn claim_pairing_winner_for_generation(
        &self,
        session_id: &str,
        attention_id: &str,
        expected_generation: Option<u64>,
    ) -> ConnectResult<u64> {
        if attention_id.trim().is_empty() {
            return Err(ConnectError::InvalidInput(
                "pairing winner attention id is empty".into(),
            ));
        }
        let mut guard = self.sessions.lock().expect("pairing sessions lock");
        let session = guard
            .get_mut(session_id)
            .ok_or(ConnectError::PairingNotFound)?;
        if let Some(expected) = expected_generation {
            if session.session_generation != expected {
                return Err(ConnectError::PairingStaleGeneration {
                    expected_generation: expected,
                    current_generation: session.session_generation,
                });
            }
        }
        if session
            .winning_attention_id
            .as_deref()
            .is_some_and(|existing| existing != attention_id)
        {
            return Err(ConnectError::PairingConsumed);
        }
        ensure_attempt_allowed(session, Utc::now())?;
        if session.host_approved || session.committed_generation.is_some() {
            return Err(ConnectError::PairingConsumed);
        }
        session.next_claim_generation += 1;
        let generation = session.next_claim_generation;
        session.winning_attention_id = Some(attention_id.to_string());
        session.winning_claim_generation = Some(generation);
        Ok(generation)
    }

    /// Confirm the durable winner observed by a post-commit waiter. Repetition is harmless here:
    /// the database commit is already the authority, and this path only synchronizes causality.
    pub fn record_pairing_winner(&self, session_id: &str, attention_id: &str) -> ConnectResult<()> {
        let mut guard = self.sessions.lock().expect("pairing sessions lock");
        let session = guard
            .get_mut(session_id)
            .ok_or(ConnectError::PairingNotFound)?;
        if let Some(existing) = session.winning_attention_id.as_deref() {
            if existing == attention_id {
                return Ok(());
            }
            return Err(ConnectError::PairingConsumed);
        }
        session.winning_attention_id = Some(attention_id.to_string());
        Ok(())
    }

    pub fn pairing_winner(&self, session_id: &str) -> Option<String> {
        self.sessions
            .lock()
            .expect("pairing sessions lock")
            .get(session_id)
            .and_then(|session| session.winning_attention_id.clone())
    }

    /// Read-only causality introspection retained for diagnostics. Writers must use
    /// `invalidate_session_for_waiter_drop`; using this check followed by a separate invalidation
    /// would reopen the race the atomic method exists to close.
    pub fn waiter_drop_invalidates_session(&self, session_id: &str, attention_id: &str) -> bool {
        let guard = self.sessions.lock().expect("pairing sessions lock");
        let Some(session) = guard.get(session_id) else {
            return false;
        };
        match session.winning_attention_id.as_deref() {
            Some(winner) => winner == attention_id,
            None => true,
        }
    }

    /// Atomically decide waiter-drop causality and invalidate while holding the session mutex.
    /// Recording a winner uses the same mutex, so a drop cannot observe "no winner" and then burn
    /// the session after the winning claim has already been recorded. Returns whether this drop
    /// was causal and therefore invalidated the session.
    pub fn invalidate_session_for_waiter_drop(&self, session_id: &str, attention_id: &str) -> bool {
        self.invalidate_session_for_waiter_drop_for_generation(session_id, attention_id, None)
    }

    pub fn invalidate_session_for_waiter_drop_for_generation(
        &self,
        session_id: &str,
        attention_id: &str,
        expected_generation: Option<u64>,
    ) -> bool {
        let mut guard = self.sessions.lock().expect("pairing sessions lock");
        let Some(session) = guard.get_mut(session_id) else {
            return false;
        };
        if let Some(expected) = expected_generation {
            if session.session_generation != expected {
                return false;
            }
        }
        if session.committed_generation.is_some() || session.post_commit_stage.is_some() {
            return false;
        }
        let causal = match session.winning_attention_id.as_deref() {
            Some(winner) => winner == attention_id,
            None => true,
        };
        if causal {
            session.consumed_at.get_or_insert_with(Utc::now);
            session.remaining_uses = 0;
        }
        causal
    }

    /// Clear only the exact winner recorded by an approval claim whose database commit is known
    /// not to have landed. Ambiguous commit outcomes must invalidate instead of calling this.
    pub fn clear_pairing_winner_if_exact(
        &self,
        session_id: &str,
        attention_id: &str,
        generation: u64,
    ) -> bool {
        let mut guard = self.sessions.lock().expect("pairing sessions lock");
        let Some(session) = guard.get_mut(session_id) else {
            return false;
        };
        if session.winning_attention_id.as_deref() != Some(attention_id)
            || session.winning_claim_generation != Some(generation)
        {
            return false;
        }
        session.winning_attention_id = None;
        session.winning_claim_generation = None;
        true
    }

    /// Invalidate a one-time pairing session when its approval is rejected, expires, or its
    /// handshake waiter disappears. A copied PSK is therefore worthless after the first outcome.
    pub fn invalidate_session(&self, session_id: &str) {
        self.invalidate_session_for_generation(session_id, None);
    }

    /// Generation-qualified in-memory invalidation. When `expected_generation` is provided,
    /// stale generations can never invalidate a newer active epoch or a committed enrollment.
    pub fn invalidate_session_for_generation(
        &self,
        session_id: &str,
        expected_generation: Option<u64>,
    ) -> bool {
        let mut guard = self.sessions.lock().expect("pairing sessions lock");
        let Some(session) = guard.get_mut(session_id) else {
            return false;
        };
        if let Some(expected) = expected_generation {
            if session.session_generation != expected {
                return false;
            }
        }
        if session.committed_generation.is_some() || session.post_commit_stage.is_some() {
            return false;
        }
        session.consumed_at.get_or_insert_with(Utc::now);
        session.remaining_uses = 0;
        true
    }

    /// Cancel a live session through the same mutex that serializes approval claims and
    /// consumption. The winner generation is deliberately left intact for commit compensation;
    /// cancellation only closes future use. Returns false when the session was already terminal.
    pub fn cancel_session(&self, session_id: &str) -> ConnectResult<bool> {
        match self.cancel_session_for_generation(session_id, None)? {
            GenerationCancelMemoryOutcome::Cancelled { .. } => Ok(true),
            GenerationCancelMemoryOutcome::AlreadyTerminal { .. }
            | GenerationCancelMemoryOutcome::StaleGeneration { .. } => Ok(false),
        }
    }

    /// Generation-aware cancellation in memory. A cancellation carrying an older epoch
    /// (`expected_generation < current_generation`) is a deterministic no-op and never closes
    /// the newer epoch or overwrites a committed session.
    pub fn cancel_session_for_generation(
        &self,
        session_id: &str,
        expected_generation: Option<u64>,
    ) -> ConnectResult<GenerationCancelMemoryOutcome> {
        let mut guard = self.sessions.lock().expect("pairing sessions lock");
        let session = guard
            .get_mut(session_id)
            .ok_or(ConnectError::PairingNotFound)?;
        if let Some(expected) = expected_generation {
            if expected < session.session_generation {
                return Ok(GenerationCancelMemoryOutcome::StaleGeneration {
                    current_generation: session.session_generation,
                });
            }
            if expected > session.session_generation {
                return Err(ConnectError::PairingStaleGeneration {
                    expected_generation: expected,
                    current_generation: session.session_generation,
                });
            }
        }
        if session.cancelled_at.is_some()
            || session.consumed_at.is_some()
            || session.committed_generation.is_some()
            || session.remaining_uses == 0
            || session.expired(Utc::now())
        {
            return Ok(GenerationCancelMemoryOutcome::AlreadyTerminal {
                generation: session.session_generation,
            });
        }
        session.cancelled_at = Some(Utc::now());
        session.remaining_uses = 0;
        Ok(GenerationCancelMemoryOutcome::Cancelled {
            generation: session.session_generation,
        })
    }

    /// Monotonically advance the in-memory post-commit stage when the session record is still cached.
    pub fn record_post_commit_stage(
        &self,
        session_id: &str,
        generation: u64,
        stage: PairingPostCommitStage,
    ) -> bool {
        let mut guard = self.sessions.lock().expect("pairing sessions lock");
        let Some(session) = guard.get_mut(session_id) else {
            return false;
        };
        if session.session_generation != generation {
            return false;
        }
        if session
            .post_commit_stage
            .is_some_and(|existing| existing.rank() >= stage.rank())
        {
            return true;
        }
        session.committed_generation.get_or_insert(generation);
        session.post_commit_stage = Some(stage);
        true
    }

    pub fn status(&self, session_id: &str) -> ConnectResult<PairingSessionStatus> {
        let guard = self.sessions.lock().expect("pairing sessions lock");
        let session = guard.get(session_id).ok_or(ConnectError::PairingNotFound)?;
        Ok(session.status(Utc::now()))
    }

    /// Resolve a typed human code to a session id without exposing the code to a relay.
    /// Each resolution attempt is counted and capped.
    pub fn begin_code_attempt(&self, code: &str) -> ConnectResult<String> {
        let normalized = normalize_short_code(code)?;
        let lookup = pairing_lookup_key_hash(&normalized);
        let mut guard = self.sessions.lock().expect("pairing sessions lock");
        let (session_id, session) = guard
            .iter_mut()
            .find(|(_, s)| s.lookup_key_hash == lookup)
            .map(|(id, s)| (id.clone(), s))
            .ok_or(ConnectError::PairingNotFound)?;
        ensure_attempt_allowed(session, Utc::now())?;
        session.attempt_count += 1;
        Ok(session_id)
    }

    pub fn validate_psk(&self, session_id: &str, psk: &PairingPsk) -> ConnectResult<()> {
        let guard = self.sessions.lock().expect("pairing sessions lock");
        let session = guard.get(session_id).ok_or(ConnectError::PairingNotFound)?;
        ensure_attempt_allowed(session, Utc::now())?;
        if !session.psk.constant_time_eq(psk) {
            return Err(ConnectError::InvalidInput(
                "pairing secret mismatch".to_string(),
            ));
        }
        Ok(())
    }

    /// Return the in-memory PSK for an active pairing session so the host-side Noise
    /// responder can use it. This never crosses the relay and is never persisted; the
    /// redacting wrapper remains the only exposed form of the secret material.
    pub fn noise_psk_for_session(&self, session_id: &str) -> ConnectResult<PairingPsk> {
        let guard = self.sessions.lock().expect("pairing sessions lock");
        let session = guard.get(session_id).ok_or(ConnectError::PairingNotFound)?;
        ensure_attempt_allowed(session, Utc::now())?;
        Ok(session.psk.clone())
    }

    /// Count one remote pairing handshake attempt. This cap applies even when the
    /// remote uses the QR/PSK path rather than typed-code lookup, preventing online
    /// guessing or session-burning abuse through the relay.
    pub fn record_remote_attempt(&self, session_id: &str) -> ConnectResult<u32> {
        self.record_remote_attempt_with_generation(session_id)
            .map(|(attempts, _)| attempts)
    }

    pub fn record_remote_attempt_with_generation(
        &self,
        session_id: &str,
    ) -> ConnectResult<(u32, u64)> {
        let mut guard = self.sessions.lock().expect("pairing sessions lock");
        let session = guard
            .get_mut(session_id)
            .ok_or(ConnectError::PairingNotFound)?;
        ensure_attempt_allowed(session, Utc::now())?;
        session.attempt_count += 1;
        Ok((session.attempt_count, session.session_generation))
    }

    /// Reserve an in-flight pre-authentication handshake slot keyed by `correlation_id` while
    /// verifying the session is live and under the bounded attempt cap, without burning an
    /// attempt or consuming the epoch until pre-auth fails, aborts, or completes authentication.
    pub fn begin_pre_auth_attempt(
        &self,
        session_id: &str,
        correlation_id: &str,
    ) -> ConnectResult<(PairingPsk, u64)> {
        let mut guard = self.sessions.lock().expect("pairing sessions lock");
        let session = guard
            .get_mut(session_id)
            .ok_or(ConnectError::PairingNotFound)?;
        ensure_attempt_allowed(session, Utc::now())?;
        if (session.attempt_count as usize).saturating_add(session.in_flight_pre_auth_ids.len())
            >= MAX_PAIRING_ATTEMPTS as usize
        {
            return Err(ConnectError::PairingAttemptLimitExceeded);
        }
        session
            .in_flight_pre_auth_ids
            .insert(correlation_id.to_string());
        Ok((session.psk.clone(), session.session_generation))
    }

    /// Release an in-flight pre-auth slot and record one failed scan attempt against the cap
    /// exactly once per `correlation_id`. Returns `(attempt_count, session_generation, newly_counted)`.
    pub fn finish_pre_auth_attempt_failed(
        &self,
        session_id: &str,
        correlation_id: &str,
    ) -> ConnectResult<(u32, u64, bool)> {
        let mut guard = self.sessions.lock().expect("pairing sessions lock");
        let session = guard
            .get_mut(session_id)
            .ok_or(ConnectError::PairingNotFound)?;
        let newly_counted = session.in_flight_pre_auth_ids.remove(correlation_id);
        if newly_counted && session.attempt_count < MAX_PAIRING_ATTEMPTS {
            session.attempt_count += 1;
        }
        Ok((
            session.attempt_count,
            session.session_generation,
            newly_counted,
        ))
    }

    /// Synchronously settle an aborted/cancelled pre-auth attempt in memory so dropping or
    /// aborting a stream task mid-handshake consumes one attempt exactly once and can never
    /// reset the bounded five-attempt cap across host websocket reconnects.
    pub fn abort_pre_auth_attempt(
        &self,
        session_id: &str,
        expected_generation: Option<u64>,
        correlation_id: &str,
    ) -> Option<(u32, u64)> {
        let mut guard = self.sessions.lock().expect("pairing sessions lock");
        let session = guard.get_mut(session_id)?;
        if let Some(expected) = expected_generation {
            if session.session_generation != expected {
                session.in_flight_pre_auth_ids.remove(correlation_id);
                return None;
            }
        }
        if !session.in_flight_pre_auth_ids.remove(correlation_id) {
            return None;
        }
        if session.attempt_count < MAX_PAIRING_ATTEMPTS {
            session.attempt_count += 1;
        }
        Some((session.attempt_count, session.session_generation))
    }

    /// Release an in-flight pre-auth slot once Noise PSK and client-hello identity authentication
    /// succeed, verifying the session is still active at `expected_generation`.
    pub fn complete_pre_auth_attempt_authenticated(
        &self,
        session_id: &str,
        expected_generation: Option<u64>,
        correlation_id: &str,
    ) -> ConnectResult<u64> {
        let mut guard = self.sessions.lock().expect("pairing sessions lock");
        let session = guard
            .get_mut(session_id)
            .ok_or(ConnectError::PairingNotFound)?;
        session.in_flight_pre_auth_ids.remove(correlation_id);
        if let Some(expected) = expected_generation {
            if session.session_generation != expected {
                return Err(ConnectError::PairingStaleGeneration {
                    expected_generation: expected,
                    current_generation: session.session_generation,
                });
            }
        }
        ensure_attempt_allowed(session, Utc::now())?;
        Ok(session.session_generation)
    }

    /// Internal slot release used only when a pre-auth reservation is rejected before use or
    /// invalidated by an already-terminal/stale epoch check.
    pub fn release_pre_auth_attempt(&self, session_id: &str, correlation_id: &str) {
        let mut guard = self.sessions.lock().expect("pairing sessions lock");
        if let Some(session) = guard.get_mut(session_id) {
            session.in_flight_pre_auth_ids.remove(correlation_id);
        }
    }

    /// Complete enrollment from a real, already-finished Noise_XXpsk3 handshake.
    ///
    /// The caller must pass the remote static X25519/Ed25519 keys exactly as verified
    /// from the handshake payload and transport identity. The method refuses enrollment
    /// unless the host-approved SAS matches the real transcript SAS, consumes the
    /// one-time pairing session, issues a non-widening signed device grant, and returns
    /// real key material suitable for persistence in `connect_devices`.
    /// Local operator trust-on-first-use enrollment. Unlike `complete_remote_noise_enrollment`
    /// there is NO Noise transcript: the operator physically compared the device fingerprint
    /// out-of-band and explicitly chose local pairing. Provenance is always persisted as
    /// `local-tofu` so a TOFU device can never masquerade as a Noise-verified one.
    pub fn complete_local_tofu_enrollment(
        &self,
        issuer: &IdentityKeypair,
        input: LocalTofuEnrollmentInput,
    ) -> ConnectResult<RemoteNoiseEnrollment> {
        self.complete_local_tofu_enrollment_for_generation(issuer, input, None)
    }

    pub fn complete_local_tofu_enrollment_for_generation(
        &self,
        issuer: &IdentityKeypair,
        input: LocalTofuEnrollmentInput,
        expected_generation: Option<u64>,
    ) -> ConnectResult<RemoteNoiseEnrollment> {
        if input.pairing_session_id.trim().is_empty()
            || input.device.device_id.trim().is_empty()
            || input.device.device_id.len() > 128
            || input.device.device_id.chars().any(char::is_control)
            || input.device.label.trim().is_empty()
            || input.device.label.len() > 480
            || input.device.label.chars().count() > 120
            || input.device.app_version.trim().is_empty()
            || input.device.app_version.len() > 64
        {
            return Err(ConnectError::InvalidInput(
                "local tofu enrollment session and device metadata are invalid".to_string(),
            ));
        }
        let session_environment = self.environment_id(&input.pairing_session_id)?;
        if session_environment != input.environment_id {
            return Err(ConnectError::InvalidInput(
                "pairing session environment mismatch".to_string(),
            ));
        }
        let noise_public_key = decode_device_public_key_32(&input.device.noise_public_key)?;
        let signing_public_key = decode_device_public_key_32(&input.device.signing_public_key)?;
        let platform = device_platform_label(&input.device.platform);
        if platform.is_empty() || platform.len() > 32 || platform.chars().any(char::is_control) {
            return Err(ConnectError::InvalidInput(
                "remote device platform is invalid".to_string(),
            ));
        }
        let noise_key_fingerprint = canonical_key_fingerprint("dev", &noise_public_key);
        let signing_key_fingerprint = canonical_key_fingerprint("sig", &signing_public_key);
        let grant = DeviceGrantV1::issue(
            issuer,
            input.environment_id.clone(),
            input.device.device_id.clone(),
            noise_key_fingerprint.clone(),
            signing_key_fingerprint.clone(),
            &input.parent_scopes,
            input.requested_scopes.clone(),
            input.device_expires_at,
        )?;
        grant.verify_strict(
            &issuer.signing_public_key_b64(),
            &input.parent_scopes,
            Utc::now(),
        )?;
        self.approve_and_consume_for_generation(
            &input.pairing_session_id,
            expected_generation,
            &input.device.device_id,
            "",
        )?;

        Ok(RemoteNoiseEnrollment {
            new_device: NewConnectDevice {
                environment_id: input.environment_id,
                label: input.device.label,
                platform,
                app_version: Some(input.device.app_version),
                noise_public_key: input.device.noise_public_key,
                signing_public_key: input.device.signing_public_key,
                key_fingerprint: noise_key_fingerprint,
                signing_key_fingerprint,
                scopes: grant.scopes.clone(),
                paired_via: "local-tofu".to_string(),
                pairing_session_id: Some(input.pairing_session_id.clone()),
                expires_at: input.device_expires_at,
            },
            grant,
            sas: String::new(),
            transcript_hash_b64: String::new(),
        })
    }

    pub fn complete_remote_noise_enrollment(
        &self,
        issuer: &IdentityKeypair,
        input: RemoteNoiseEnrollmentInput,
    ) -> ConnectResult<RemoteNoiseEnrollment> {
        self.complete_remote_noise_enrollment_for_generation(issuer, input, None)
    }

    pub fn complete_remote_noise_enrollment_for_generation(
        &self,
        issuer: &IdentityKeypair,
        input: RemoteNoiseEnrollmentInput,
        expected_generation: Option<u64>,
    ) -> ConnectResult<RemoteNoiseEnrollment> {
        let mut input = input;
        input.device.label = sanitize_pairing_display_label(&input.device.label, 120);
        if !input.pairing_session_id.trim().is_empty() {
            if let Ok(psk) = self.noise_psk_for_session(&input.pairing_session_id) {
                let encoded =
                    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(psk.as_bytes());
                let scope_refs: Vec<&str> =
                    input.requested_scopes.iter().map(String::as_str).collect();
                let mut fields = vec![
                    input.device.device_id.as_str(),
                    input.device.label.as_str(),
                    input.device.app_version.as_str(),
                ];
                fields.extend(scope_refs);
                if contains_encoded_psk(&fields, &encoded) {
                    return Err(ConnectError::InvalidInput(
                        "remote enrollment metadata contains live pairing material".to_string(),
                    ));
                }
            }
        }
        if input.pairing_session_id.trim().is_empty()
            || input.device.device_id.trim().is_empty()
            || input.device.device_id.len() > 128
            || input.device.device_id.chars().any(char::is_control)
            || input.device.label.trim().is_empty()
            || input.device.label.len() > 480
            || input.device.label.chars().count() > 120
            || input.device.app_version.trim().is_empty()
            || input.device.app_version.len() > 64
        {
            return Err(ConnectError::InvalidInput(
                "remote enrollment session and device metadata are invalid".to_string(),
            ));
        }
        let session_environment = self.environment_id(&input.pairing_session_id)?;
        if session_environment != input.environment_id {
            return Err(ConnectError::InvalidInput(
                "pairing session environment mismatch".to_string(),
            ));
        }
        let transcript_sas = sas_from_transcript_hash(&input.transcript_hash);
        if input.handshake_sas != transcript_sas
            || input.host_approved_sas != transcript_sas
            || input.host_approved_sas.trim().is_empty()
        {
            return Err(ConnectError::PairingSasMismatch);
        }
        let noise_public_key = decode_device_public_key_32(&input.device.noise_public_key)?;
        let signing_public_key = decode_device_public_key_32(&input.device.signing_public_key)?;
        let platform = device_platform_label(&input.device.platform);
        if platform.is_empty() || platform.len() > 32 || platform.chars().any(char::is_control) {
            return Err(ConnectError::InvalidInput(
                "remote device platform is invalid".to_string(),
            ));
        }
        let noise_key_fingerprint = canonical_key_fingerprint("dev", &noise_public_key);
        let signing_key_fingerprint = canonical_key_fingerprint("sig", &signing_public_key);
        let grant = DeviceGrantV1::issue(
            issuer,
            input.environment_id.clone(),
            input.device.device_id.clone(),
            noise_key_fingerprint.clone(),
            signing_key_fingerprint.clone(),
            &input.parent_scopes,
            input.requested_scopes.clone(),
            input.device_expires_at,
        )?;
        // Immediately re-verify the signed artifact against the host's real Ed25519 key
        // and the parent scope ceiling. Enrollment must never persist a grant that only
        // appeared valid because construction and verification were skipped separately.
        grant.verify_strict(
            &issuer.signing_public_key_b64(),
            &input.parent_scopes,
            Utc::now(),
        )?;

        let transcript_hash_b64 = encode_b64u(&input.transcript_hash);
        // `complete_remote_noise_enrollment` is itself the explicit host approval action:
        // it is called only after the local approval authority has matched the displayed
        // SAS. Approval, single-use consumption, and generation binding execute under the
        // session lock so stale generations can never race a retry or commit twice.
        self.approve_and_consume_for_generation(
            &input.pairing_session_id,
            expected_generation,
            &input.device.device_id,
            &transcript_hash_b64,
        )?;

        Ok(RemoteNoiseEnrollment {
            new_device: NewConnectDevice {
                environment_id: input.environment_id,
                label: input.device.label,
                platform,
                app_version: Some(input.device.app_version),
                noise_public_key: input.device.noise_public_key,
                signing_public_key: input.device.signing_public_key,
                key_fingerprint: noise_key_fingerprint,
                signing_key_fingerprint,
                scopes: grant.scopes.clone(),
                paired_via: "remote-noise-xxpsk3".to_string(),
                pairing_session_id: Some(input.pairing_session_id.clone()),
                expires_at: input.device_expires_at,
            },
            grant,
            sas: transcript_sas,
            transcript_hash_b64,
        })
    }

    fn approve_and_consume_for_generation(
        &self,
        session_id: &str,
        expected_generation: Option<u64>,
        device_id: &str,
        transcript_hash_b64: &str,
    ) -> ConnectResult<u64> {
        let mut guard = self.sessions.lock().expect("pairing sessions lock");
        let session = guard
            .get_mut(session_id)
            .ok_or(ConnectError::PairingNotFound)?;
        let now = Utc::now();
        if let Some(expected) = expected_generation {
            if session.session_generation != expected {
                return Err(ConnectError::PairingStaleGeneration {
                    expected_generation: expected,
                    current_generation: session.session_generation,
                });
            }
        }
        ensure_attempt_allowed(session, now)?;
        if session.remaining_uses == 0 {
            return Err(ConnectError::PairingConsumed);
        }
        session.host_approved = true;
        session.remaining_uses -= 1;
        session.consumed_at = Some(now);
        let committed_gen = session.session_generation;
        session.committed_generation = Some(committed_gen);
        session.committed_device_id = Some(device_id.to_string());
        session.committed_transcript_hash_b64 = Some(transcript_hash_b64.to_string());
        session.post_commit_stage = Some(PairingPostCommitStage::EnrollmentCommitted);
        Ok(committed_gen)
    }

    /// Record explicit host approval after the UI displays device label, scopes,
    /// fingerprint and SAS. This method is intentionally separate from scan/lookup.
    pub fn approve_on_host(&self, session_id: &str) -> ConnectResult<()> {
        let mut guard = self.sessions.lock().expect("pairing sessions lock");
        let session = guard
            .get_mut(session_id)
            .ok_or(ConnectError::PairingNotFound)?;
        ensure_attempt_allowed(session, Utc::now())?;
        session.host_approved = true;
        Ok(())
    }

    /// Consume exactly one pairing use after Noise authentication and host approval.
    pub fn consume(&self, session_id: &str) -> ConnectResult<()> {
        let mut guard = self.sessions.lock().expect("pairing sessions lock");
        let session = guard
            .get_mut(session_id)
            .ok_or(ConnectError::PairingNotFound)?;
        let now = Utc::now();
        ensure_attempt_allowed(session, now)?;
        if session.requires_approval && !session.host_approved {
            return Err(ConnectError::PairingApprovalRequired);
        }
        if session.remaining_uses == 0 {
            return Err(ConnectError::PairingConsumed);
        }
        session.remaining_uses -= 1;
        session.consumed_at = Some(now);
        Ok(())
    }

    pub fn purge_expired(&self) -> usize {
        let now = Utc::now();
        let mut guard = self.sessions.lock().expect("pairing sessions lock");
        let before = guard.len();
        guard.retain(|_, session| !session.expired(now) && session.consumed_at.is_none());
        before - guard.len()
    }

    pub fn environment_id(&self, session_id: &str) -> ConnectResult<String> {
        let guard = self.sessions.lock().expect("pairing sessions lock");
        guard
            .get(session_id)
            .map(|s| s.environment_id.clone())
            .ok_or(ConnectError::PairingNotFound)
    }
}

fn ensure_attempt_allowed(session: &PairingSessionRecord, now: DateTime<Utc>) -> ConnectResult<()> {
    if session.cancelled_at.is_some()
        || session.consumed_at.is_some()
        || session.remaining_uses == 0
    {
        return Err(ConnectError::PairingConsumed);
    }
    if session.expired(now) {
        return Err(ConnectError::PairingExpired);
    }
    if session.attempt_count >= MAX_PAIRING_ATTEMPTS {
        return Err(ConnectError::PairingAttemptLimitExceeded);
    }
    Ok(())
}

fn validate_optional_hint_url(value: Option<&str>, relay: bool) -> ConnectResult<()> {
    let Some(value) = value else { return Ok(()) };
    if relay {
        // The daemon must never mint a QR relay hint that the companion client will refuse.
        return validate_relay_url(value);
    }
    Url::parse(value)
        .map_err(|_| ConnectError::InvalidInput("pairing hint is not a valid URL".to_string()))?;
    Ok(())
}

fn generate_short_code() -> String {
    // 12 Crockford characters require 60 bits. Draw exactly 64 bits and use the
    // top 60, avoiding ambiguous I/L/O/U characters entirely.
    let mut bytes = [0u8; 8];
    OsRng.fill_bytes(&mut bytes);
    let bits = u64::from_be_bytes(bytes);
    let mut raw = String::with_capacity(CODE_LEN);
    for index in 0..CODE_LEN {
        let shift = 59 - index * 5;
        let value = ((bits >> shift) & 0x1f) as usize;
        raw.push(CROCKFORD[value] as char);
    }
    format!("{}-{}-{}", &raw[..4], &raw[4..8], &raw[8..])
}

pub fn normalize_short_code(code: &str) -> ConnectResult<String> {
    let normalized: String = code
        .chars()
        .filter(|c| *c != '-' && !c.is_whitespace())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if normalized.len() != CODE_LEN || !normalized.bytes().all(|b| CROCKFORD.contains(&b)) {
        return Err(ConnectError::InvalidInput(
            "pairing code must contain 12 Crockford base32 characters".to_string(),
        ));
    }
    Ok(normalized)
}

pub fn pairing_lookup_key_hash(normalized_code: &str) -> String {
    let mut input = b"opensui-pair-lookup-v1".to_vec();
    input.push(0);
    input.extend_from_slice(normalized_code.as_bytes());
    encode_b64u(&blake2s256_digest(&input))
}

fn build_pairing_qr_uri(
    config: &PairingSessionConfig,
    session_id: &str,
    psk: &PairingPsk,
    expires_at: DateTime<Utc>,
) -> ConnectResult<String> {
    let mut url = Url::parse("opensui://pair")?;
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("v", "1");
        query.append_pair("kind", "environment");
        query.append_pair("env", &config.environment_id);
        query.append_pair("fp", &config.environment_noise_fingerprint);
        if let Some(public_key) = &config.environment_noise_public_key {
            query.append_pair("npub", public_key);
        }
        query.append_pair("sid", session_id);
        query.append_pair("psk", &encode_b64u(psk.as_bytes()));
        if let Some(relay) = &config.relay_url {
            query.append_pair("relay", relay);
        }
        if let Some(lan) = &config.lan_hint {
            query.append_pair("lan", lan);
        }
        query.append_pair("exp", &expires_at.timestamp().to_string());
    }
    Ok(url.to_string())
}

pub fn parse_pairing_qr_uri(uri: &str) -> ConnectResult<ScannedPairingOffer> {
    let url = Url::parse(uri)?;
    if url.scheme() != "opensui" || url.host_str() != Some("pair") {
        return Err(ConnectError::InvalidInput(
            "not an OpenSUI environment pairing URI".to_string(),
        ));
    }
    let mut values = HashMap::new();
    for (key, value) in url.query_pairs() {
        values.insert(key.into_owned(), value.into_owned());
    }
    if values.get("v").map(String::as_str) != Some("1")
        || values.get("kind").map(String::as_str) != Some("environment")
    {
        return Err(ConnectError::InvalidInput(
            "unsupported pairing URI version or kind".to_string(),
        ));
    }
    let psk_bytes = values
        .get("psk")
        .ok_or_else(|| ConnectError::InvalidInput("pairing URI missing psk".to_string()))
        .and_then(|v| decode_b64u(v))?;
    let psk_bytes: [u8; 32] = psk_bytes
        .as_slice()
        .try_into()
        .map_err(|_| ConnectError::InvalidInput("pairing psk must be 32 bytes".to_string()))?;
    let expires_at = values
        .get("exp")
        .and_then(|v| v.parse::<i64>().ok())
        .and_then(|secs| DateTime::from_timestamp(secs, 0))
        .ok_or_else(|| ConnectError::InvalidInput("pairing URI has invalid expiry".to_string()))?;
    let required = |key: &str| -> ConnectResult<String> {
        values
            .get(key)
            .filter(|v| !v.is_empty())
            .cloned()
            .ok_or_else(|| ConnectError::InvalidInput(format!("pairing URI missing {key}")))
    };
    let environment_noise_public_key = values.get("npub").cloned();
    let environment_id = required("env")?;
    let environment_noise_fingerprint = required("fp")?;
    if let Some(public_key) = &environment_noise_public_key {
        let decoded = decode_b64u(public_key)?;
        if decoded.len() != 32
            || canonical_key_fingerprint("env", &decoded) != environment_noise_fingerprint
        {
            return Err(ConnectError::InvalidKeyMaterial);
        }
    }
    Ok(ScannedPairingOffer {
        environment_id,
        environment_noise_fingerprint,
        environment_noise_public_key,
        session_id: required("sid")?,
        psk: PairingPsk::from_bytes(psk_bytes),
        relay_url: values.get("relay").cloned(),
        lan_hint: values.get("lan").cloned(),
        expires_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;

    fn config() -> PairingSessionConfig {
        let mut cfg = PairingSessionConfig::new("env-1", "env:fingerprint");
        cfg.relay_url = Some("wss://relay.example/ws".to_string());
        cfg.scopes = vec!["orchestration:read".to_string()];
        cfg
    }

    #[test]
    fn pairing_offer_debug_redacts_qr_code_lookup_and_secret_material() {
        let engine = PairingEngine::new();
        let offer = engine.create_session(config()).unwrap();
        let debug = format!("{offer:?}");
        assert!(!debug.contains(&offer.short_code));
        assert!(!debug.contains(&offer.lookup_key_hash));
        assert!(!debug.contains(&offer.qr_uri));
        assert!(!debug.contains(&encode_b64u(offer.psk.as_bytes())));
        assert!(debug.contains("REDACTED_PAIRING_QR_URI"));
    }

    #[test]
    fn pairing_offer_contains_qr_short_code_and_single_use_material() {
        let engine = PairingEngine::new();
        let offer = engine.create_session(config()).unwrap();
        assert!(offer.qr_uri.starts_with("opensui://pair?"));
        assert_eq!(offer.short_code.len(), 14);
        assert!(offer.short_code.matches('-').count() == 2);
        assert_eq!(
            engine.status(&offer.session_id).unwrap(),
            PairingSessionStatus::Pending
        );
    }

    #[test]
    fn qr_round_trip_preserves_secret_material_and_expiry() {
        let engine = PairingEngine::new();
        let offer = engine.create_session(config()).unwrap();
        let scanned = parse_pairing_qr_uri(&offer.qr_uri).unwrap();
        assert_eq!(scanned.environment_id, "env-1");
        assert_eq!(scanned.session_id, offer.session_id);
        assert!(scanned.psk.constant_time_eq(&offer.psk));
        assert_eq!(scanned.expires_at.timestamp(), offer.expires_at.timestamp());
    }

    #[test]
    fn typed_code_attempt_is_rate_limited_and_requires_host_approval() {
        let engine = PairingEngine::new();
        let offer = engine.create_session(config()).unwrap();
        let lowered = offer.short_code.to_ascii_lowercase();
        let session_id = engine.begin_code_attempt(&lowered).unwrap();
        assert_eq!(session_id, offer.session_id);
        engine.validate_psk(&session_id, &offer.psk).unwrap();
        assert!(engine.consume(&session_id).is_err());
        engine.approve_on_host(&session_id).unwrap();
        engine.consume(&session_id).unwrap();
        assert_eq!(
            engine.status(&session_id).unwrap(),
            PairingSessionStatus::Consumed
        );
        assert!(engine.consume(&session_id).is_err());
    }

    #[test]
    fn remote_app_version_cannot_embed_exact_or_grouped_live_psk() {
        let engine = PairingEngine::new();
        let offer = engine
            .create_session(PairingSessionConfig::new("env", "fp"))
            .unwrap();
        let encoded = URL_SAFE_NO_PAD.encode(offer.psk.as_bytes());
        for version in [
            encoded.clone(),
            encoded
                .chars()
                .collect::<Vec<_>>()
                .chunks(4)
                .map(|c| c.iter().collect::<String>())
                .collect::<Vec<_>>()
                .join(" "),
        ] {
            let input = RemoteNoiseEnrollmentInput {
                pairing_session_id: offer.session_id.clone(),
                environment_id: "env".into(),
                device: DeviceIdentityV1 {
                    device_id: "dev".into(),
                    label: "Phone".into(),
                    platform: DevicePlatform::Android,
                    app_version: version,
                    noise_public_key: "noise".into(),
                    signing_public_key: "sign".into(),
                },
                requested_scopes: vec!["read-only".into()],
                parent_scopes: vec!["read-only".into()],
                transcript_hash: [0; 32],
                handshake_sas: "x".into(),
                host_approved_sas: "x".into(),
                device_expires_at: None,
            };
            assert!(engine
                .complete_remote_noise_enrollment(&IdentityKeypair::generate(), input)
                .is_err());
        }
    }

    #[test]
    fn unicode16_format_controls_and_joiners_are_handled() {
        for (start, end) in VISUAL_FORMAT_CONTROL_RANGES {
            for ch in [*start, *end] {
                assert_eq!(
                    sanitize_pairing_display_label(&format!("a{ch}b"), 60),
                    "ab",
                    "format control U+{:04X} survived",
                    ch as u32
                );
            }
        }
        let family =
            sanitize_pairing_display_label("family phone 👨\u{200d}👩\u{200d}👧\u{200d}👦", 60);
        assert!(family.contains('\u{200d}'));
        assert_eq!(
            sanitize_pairing_display_label("a\u{200c}b", 60),
            "a\u{200c}b"
        );
    }

    #[test]
    fn pairing_attempts_are_capped() {
        let engine = PairingEngine::new();
        let offer = engine.create_session(config()).unwrap();
        for _ in 0..MAX_PAIRING_ATTEMPTS {
            engine.begin_code_attempt(&offer.short_code).unwrap();
        }
        assert!(engine.begin_code_attempt(&offer.short_code).is_err());
    }

    #[test]
    fn relay_hint_validation_matches_companion_transport_rule() {
        for rejected in [
            "https://relay.example/ws",
            "http://localhost:9000/ws",
            "ftp://127.0.0.1/socket",
            "ws://relay.example/ws",
            "wss://user:pass@relay.example/ws",
            " wss://relay.example/ws",
            "",
        ] {
            let mut cfg = config();
            cfg.relay_url = Some(rejected.to_string());
            assert!(
                PairingEngine::new().create_session(cfg).is_err(),
                "relay hint must be rejected: {rejected}"
            );
        }
        for accepted in [
            "wss://relay.example/ws",
            "WSS://relay.example/ws",
            "ws://[::1]:9000/ws",
        ] {
            let mut cfg = config();
            cfg.relay_url = Some(accepted.to_string());
            assert!(
                PairingEngine::new().create_session(cfg).is_ok(),
                "relay hint must be accepted: {accepted}"
            );
        }
    }

    #[test]
    fn lookup_hash_does_not_equal_or_embed_normalized_code() {
        let normalized = normalize_short_code("0123-4567-89AB").unwrap();
        let hash = pairing_lookup_key_hash(&normalized);
        assert_ne!(hash, normalized);
        assert!(!hash.contains(&normalized));
        let raw = URL_SAFE_NO_PAD.decode(hash.as_bytes()).unwrap();
        assert_eq!(raw.len(), 32);
    }
    fn remote_input(
        offer: &PairingOffer,
        device_identity: &IdentityKeypair,
        transcript_hash: [u8; 32],
    ) -> RemoteNoiseEnrollmentInput {
        RemoteNoiseEnrollmentInput {
            pairing_session_id: offer.session_id.clone(),
            environment_id: offer.environment_id.clone(),
            device: DeviceIdentityV1 {
                device_id: "dev-remote-unit".to_string(),
                label: "Remote unit-test phone".to_string(),
                platform: DevicePlatform::Android,
                app_version: "0.1-test".to_string(),
                noise_public_key: device_identity.noise_public_key_b64(),
                signing_public_key: device_identity.signing_public_key_b64(),
            },
            requested_scopes: vec!["orchestration:read".to_string()],
            parent_scopes: vec![
                "orchestration:read".to_string(),
                "orchestration:write".to_string(),
            ],
            transcript_hash,
            handshake_sas: sas_from_transcript_hash(&transcript_hash),
            host_approved_sas: sas_from_transcript_hash(&transcript_hash),
            device_expires_at: None,
        }
    }

    #[test]
    fn remote_noise_enrollment_issues_real_grant_and_consumes_one_time_session() {
        let engine = PairingEngine::new();
        let issuer = IdentityKeypair::generate();
        let device_identity = IdentityKeypair::generate();
        let offer = engine.create_session(config()).unwrap();
        let transcript = [9u8; 32];
        let mut input = remote_input(&offer, &device_identity, transcript);
        input.device.label = format!("Rem\u{202e}o\u{200b}te `phone` {}", "x".repeat(140));
        let enrollment = engine
            .complete_remote_noise_enrollment(&issuer, input)
            .unwrap();
        assert_eq!(enrollment.new_device.paired_via, "remote-noise-xxpsk3");
        assert!(!enrollment.new_device.label.contains('\u{202e}'));
        assert!(!enrollment.new_device.label.contains('\u{200b}'));
        assert!(!enrollment.new_device.label.contains('`'));
        assert!(enrollment.new_device.label.chars().count() <= 120);
        assert_eq!(
            enrollment.new_device.noise_public_key,
            device_identity.noise_public_key_b64()
        );
        assert_ne!(
            enrollment.new_device.key_fingerprint,
            enrollment.new_device.signing_key_fingerprint
        );
        enrollment
            .grant
            .verify_strict(
                &issuer.signing_public_key_b64(),
                &[
                    "orchestration:read".to_string(),
                    "orchestration:write".to_string(),
                ],
                Utc::now(),
            )
            .unwrap();
        assert_eq!(
            engine.status(&offer.session_id).unwrap(),
            PairingSessionStatus::Consumed
        );
    }

    #[test]
    fn remote_noise_enrollment_requires_real_transcript_sas_and_nonwidening_scopes() {
        let engine = PairingEngine::new();
        let issuer = IdentityKeypair::generate();
        let device_identity = IdentityKeypair::generate();
        let offer = engine.create_session(config()).unwrap();
        let mut input = remote_input(&offer, &device_identity, [7u8; 32]);
        input.host_approved_sas = "0000-0000".to_string();
        assert!(matches!(
            engine.complete_remote_noise_enrollment(&issuer, input),
            Err(ConnectError::PairingSasMismatch)
        ));
        assert_eq!(
            engine.status(&offer.session_id).unwrap(),
            PairingSessionStatus::Pending
        );

        let mut widening = remote_input(&offer, &device_identity, [8u8; 32]);
        widening.requested_scopes = vec!["admin:all".to_string()];
        assert!(engine
            .complete_remote_noise_enrollment(&issuer, widening)
            .is_err());
        assert_eq!(
            engine.status(&offer.session_id).unwrap(),
            PairingSessionStatus::Pending
        );
    }

    #[test]
    fn cancelled_session_fails_closed_for_codes_psk_approval_and_consumption() {
        let engine = PairingEngine::new();
        let offer = engine.create_session(config()).unwrap();
        assert!(engine.cancel_session(&offer.session_id).unwrap());
        assert!(!engine.cancel_session(&offer.session_id).unwrap());
        assert_eq!(
            engine.status(&offer.session_id).unwrap(),
            PairingSessionStatus::Cancelled
        );
        assert!(engine.begin_code_attempt(&offer.short_code).is_err());
        assert!(engine.validate_psk(&offer.session_id, &offer.psk).is_err());
        assert!(engine.approve_on_host(&offer.session_id).is_err());
        assert!(engine.consume(&offer.session_id).is_err());
    }

    #[test]
    fn overlapping_same_item_claim_rollback_clears_only_own_generation() {
        let engine = PairingEngine::new();
        let offer = engine.create_session(config()).unwrap();
        let first = engine
            .claim_pairing_winner(&offer.session_id, "att_same")
            .unwrap();
        let second = engine
            .claim_pairing_winner(&offer.session_id, "att_same")
            .unwrap();
        assert_ne!(first, second);
        assert!(!engine.clear_pairing_winner_if_exact(&offer.session_id, "att_same", first));
        assert_eq!(
            engine.pairing_winner(&offer.session_id).as_deref(),
            Some("att_same"),
            "the overlapping retry generation must survive the stale rollback"
        );
        engine.approve_on_host(&offer.session_id).unwrap();
        engine.consume(&offer.session_id).unwrap();
    }

    #[test]
    fn device_pairing_ack_binds_all_fields_and_fails_closed_on_tampering() {
        let device_key = IdentityKeypair::generate();
        let other_key = IdentityKeypair::generate();
        let tx_hash_b64 = encode_b64u(&[42u8; 32]);
        let ack = DevicePairingAckV1::sign(&device_key, "dev_1", "sess_1", 2, &tx_hash_b64);

        ack.verify_strict(
            "dev_1",
            &device_key.signing_public_key_b64(),
            "sess_1",
            2,
            Some(&tx_hash_b64),
        )
        .unwrap();

        // Tampered transcript hash, generation, session, device id, or wrong verifying key fails closed.
        let wrong_tx = encode_b64u(&[99u8; 32]);
        assert!(ack
            .verify_strict(
                "dev_1",
                &device_key.signing_public_key_b64(),
                "sess_1",
                2,
                Some(&wrong_tx),
            )
            .is_err());
        assert!(ack
            .verify_strict(
                "dev_1",
                &device_key.signing_public_key_b64(),
                "sess_1",
                1,
                Some(&tx_hash_b64),
            )
            .is_err());
        assert!(ack
            .verify_strict(
                "dev_1",
                &device_key.signing_public_key_b64(),
                "sess_other",
                2,
                Some(&tx_hash_b64),
            )
            .is_err());
        assert!(ack
            .verify_strict(
                "dev_other",
                &device_key.signing_public_key_b64(),
                "sess_1",
                2,
                Some(&tx_hash_b64),
            )
            .is_err());
        assert!(ack
            .verify_strict(
                "dev_1",
                &other_key.signing_public_key_b64(),
                "sess_1",
                2,
                Some(&tx_hash_b64),
            )
            .is_err());
        let mut tampered_sig = ack.clone();
        tampered_sig.transcript_hash_b64 = wrong_tx;
        assert!(tampered_sig
            .verify_strict(
                "dev_1",
                &device_key.signing_public_key_b64(),
                "sess_1",
                2,
                None,
            )
            .is_err());
    }

    #[test]
    fn stale_generation_cancel_never_invalidates_newer_epoch() {
        let engine = PairingEngine::new();
        let offer = engine.create_session(config()).unwrap();
        assert_eq!(offer.session_generation, 1);
        let gen2 = engine
            .advance_session_generation(&offer.session_id)
            .unwrap();
        assert_eq!(gen2, 2);

        let stale = engine
            .cancel_session_for_generation(&offer.session_id, Some(1))
            .unwrap();
        assert_eq!(
            stale,
            GenerationCancelMemoryOutcome::StaleGeneration {
                current_generation: 2
            }
        );
        assert_eq!(
            engine.status(&offer.session_id).unwrap(),
            PairingSessionStatus::Pending
        );

        let current = engine
            .cancel_session_for_generation(&offer.session_id, Some(2))
            .unwrap();
        assert_eq!(
            current,
            GenerationCancelMemoryOutcome::Cancelled { generation: 2 }
        );
        assert_eq!(
            engine.status(&offer.session_id).unwrap(),
            PairingSessionStatus::Cancelled
        );
    }

    #[test]
    fn stale_generation_invalidation_cannot_consume_newer_epoch() {
        let engine = PairingEngine::new();
        let offer = engine.create_session(config()).unwrap();
        let gen2 = engine
            .advance_session_generation(&offer.session_id)
            .unwrap();
        assert_eq!(gen2, 2);
        assert!(!engine.invalidate_session_for_generation(&offer.session_id, Some(1)));
        assert_eq!(
            engine.status(&offer.session_id).unwrap(),
            PairingSessionStatus::Pending
        );
        assert!(engine.invalidate_session_for_generation(&offer.session_id, Some(2)));
        assert_eq!(
            engine.status(&offer.session_id).unwrap(),
            PairingSessionStatus::Consumed
        );
    }

    #[test]
    fn aborted_pre_auth_attempt_consumes_cap_exact_once_without_double_counting() {
        let engine = PairingEngine::new();
        let offer = engine.create_session(config()).unwrap();

        for idx in 1..=MAX_PAIRING_ATTEMPTS {
            let corr = format!("corr-abort-{idx}");
            let (_psk, gen) = engine
                .begin_pre_auth_attempt(&offer.session_id, &corr)
                .unwrap();
            assert_eq!(gen, 1);

            // First abort counts the attempt exactly once.
            let settled = engine.abort_pre_auth_attempt(&offer.session_id, Some(gen), &corr);
            assert_eq!(settled, Some((idx, 1)));

            // Duplicate abort or late finish_pre_auth_attempt_failed for the same correlation_id
            // must be a deterministic no-op without double-counting.
            assert_eq!(
                engine.abort_pre_auth_attempt(&offer.session_id, Some(gen), &corr),
                None
            );
            let (count, mem_gen, newly_counted) = engine
                .finish_pre_auth_attempt_failed(&offer.session_id, &corr)
                .unwrap();
            assert_eq!((count, mem_gen, newly_counted), (idx, 1, false));
        }

        // 6th pre-auth reservation must fail closed once the 5-attempt cap is exhausted.
        let err = engine
            .begin_pre_auth_attempt(&offer.session_id, "corr-abort-6")
            .unwrap_err();
        assert!(matches!(err, ConnectError::PairingAttemptLimitExceeded));
    }
}
