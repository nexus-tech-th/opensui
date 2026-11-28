use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;
use std::time::Duration;

use chrono::{DateTime, Utc};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

use crate::error::{ConnectError, ConnectResult};
use crate::identity::{blake2s256_digest, decode_b64u, encode_b64u};
use crate::noise::PairingPsk;

pub const PAIRING_TTL: Duration = Duration::from_secs(10 * 60);
pub const MAX_PAIRING_ATTEMPTS: u32 = 5;
const CODE_LEN: usize = 12;
const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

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
            routes: Vec::new(),
            relay_url: None,
            lan_hint: None,
            scopes: Vec::new(),
            requires_approval: true,
            ttl: PAIRING_TTL,
        }
    }
}

/// One-time pairing offer shown as QR or typed short code. The PSK is intentionally
/// in-memory/display-only; durable storage must persist only an opaque secret reference.
#[derive(Clone)]
pub struct PairingOffer {
    pub session_id: String,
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
    Expired,
    Exhausted,
}

struct PairingSessionRecord {
    environment_id: String,
    psk: PairingPsk,
    lookup_key_hash: String,
    expires_at: DateTime<Utc>,
    requires_approval: bool,
    host_approved: bool,
    remaining_uses: u32,
    attempt_count: u32,
    consumed_at: Option<DateTime<Utc>>,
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
            .field("remaining_uses", &self.remaining_uses)
            .field("attempt_count", &self.attempt_count)
            .field("consumed_at", &self.consumed_at)
            .finish()
    }
}

impl PairingSessionRecord {
    fn expired(&self, now: DateTime<Utc>) -> bool {
        self.expires_at <= now
    }

    fn status(&self, now: DateTime<Utc>) -> PairingSessionStatus {
        if self.consumed_at.is_some() {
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
            remaining_uses: 1,
            attempt_count: 0,
            consumed_at: None,
        };
        self.sessions
            .lock()
            .expect("pairing sessions lock")
            .insert(session_id.clone(), record);

        Ok(PairingOffer {
            session_id,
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
    if session.consumed_at.is_some() || session.remaining_uses == 0 {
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
    let url = Url::parse(value)
        .map_err(|_| ConnectError::InvalidInput("pairing hint is not a valid URL".to_string()))?;
    if relay && !matches!(url.scheme(), "wss" | "https") && url.host_str() != Some("localhost") {
        return Err(ConnectError::InvalidInput(
            "relay pairing hint must use wss/https".to_string(),
        ));
    }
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
    Ok(ScannedPairingOffer {
        environment_id: required("env")?,
        environment_noise_fingerprint: required("fp")?,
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
    fn pairing_attempts_are_capped() {
        let engine = PairingEngine::new();
        let offer = engine.create_session(config()).unwrap();
        for _ in 0..MAX_PAIRING_ATTEMPTS {
            engine.begin_code_attempt(&offer.short_code).unwrap();
        }
        assert!(engine.begin_code_attempt(&offer.short_code).is_err());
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
}
