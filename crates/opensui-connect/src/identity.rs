use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use blake2::{Blake2s256, Digest};
use chrono::{DateTime, Utc};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use x25519_dalek::{PublicKey as X25519PublicKey, StaticSecret};
use zeroize::Zeroize;

use crate::error::{ConnectError, ConnectResult};

pub type EnvironmentId = String;
pub type DeviceId = String;
pub type KeyFingerprint = String;

const IDENTITY_FILE_VERSION: u8 = 1;
const SIGNATURE_DOMAIN_DEVICE_GRANT: &[u8] = b"opensui-device-grant-v1";
const SIGNATURE_DOMAIN_LINKED_ENV: &[u8] = b"opensui-linked-environment-v1";
const SIGNATURE_DOMAIN_REVOCATION: &[u8] = b"opensui-revocation-v1";

/// Canonical public-key fingerprint used across Connect.
///
/// OpenSUI uses BLAKE3 for its own canonical fingerprints (independent of the
/// Noise handshake hash, which is BLAKE2s because the selected Noise pattern
/// requires it). The lowercase RFC 4648 base32 body has no padding and is
/// prefixed by the key-owner class (`env`, `dev`, or `sig`).
pub fn canonical_key_fingerprint(prefix: &str, public_key: &[u8]) -> KeyFingerprint {
    let digest = blake3::hash(public_key);
    let body = data_encoding::BASE32_NOPAD
        .encode(digest.as_bytes())
        .to_ascii_lowercase();
    format!("{prefix}:{body}")
}

/// BLAKE2s-256 digest used by the relay/pairing rendezvous lookup identifiers.
/// Canonical OpenSUI public-key fingerprints remain BLAKE3 as required by the
/// implementation specification; these opaque lookup identifiers intentionally
/// follow the connectivity blueprint's BLAKE2s formulas exactly.
pub fn blake2s256_digest(input: &[u8]) -> [u8; 32] {
    Blake2s256::digest(input).into()
}

pub fn fingerprint_body(fingerprint: &str) -> ConnectResult<&str> {
    fingerprint
        .split_once(':')
        .map(|(_, body)| body)
        .filter(|body| !body.is_empty())
        .ok_or(ConnectError::InvalidFingerprint)
}

pub fn encode_b64u(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn decode_b64u(input: &str) -> ConnectResult<Vec<u8>> {
    URL_SAFE_NO_PAD
        .decode(input.as_bytes())
        .map_err(|_| ConnectError::InvalidInput("invalid base64url encoding".to_string()))
}

fn decode_fixed_32(input: &str) -> ConnectResult<[u8; 32]> {
    let bytes = decode_b64u(input)?;
    <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| ConnectError::InvalidKeyMaterial)
}

fn decode_signature(input: &str) -> ConnectResult<Signature> {
    let bytes = decode_b64u(input)?;
    let bytes: &[u8; 64] = bytes
        .as_slice()
        .try_into()
        .map_err(|_| ConnectError::SignatureVerificationFailed)?;
    Ok(Signature::from_bytes(bytes))
}

fn signing_key_from_bytes(bytes: &[u8; 32]) -> SigningKey {
    SigningKey::from_bytes(bytes)
}

fn verifying_key_from_b64(public_key: &str) -> ConnectResult<VerifyingKey> {
    let bytes = decode_fixed_32(public_key)?;
    VerifyingKey::from_bytes(&bytes).map_err(|_| ConnectError::InvalidKeyMaterial)
}

fn sign_canonical(identity: &IdentityKeypair, domain: &[u8], canonical_json: &[u8]) -> String {
    let signing_key = signing_key_from_bytes(&identity.ed25519_private_key);
    let mut msg = Vec::with_capacity(domain.len() + canonical_json.len());
    msg.extend_from_slice(domain);
    msg.push(0);
    msg.extend_from_slice(canonical_json);
    let sig: Signature = signing_key.sign(&msg);
    encode_b64u(&sig.to_bytes())
}

fn verify_canonical(
    public_key_b64: &str,
    domain: &[u8],
    canonical_json: &[u8],
    signature_b64: &str,
) -> ConnectResult<()> {
    let key = verifying_key_from_b64(public_key_b64)?;
    let signature = decode_signature(signature_b64)?;
    let mut msg = Vec::with_capacity(domain.len() + canonical_json.len());
    msg.extend_from_slice(domain);
    msg.push(0);
    msg.extend_from_slice(canonical_json);
    key.verify_strict(&msg, &signature)
        .map_err(|_| ConnectError::SignatureVerificationFailed)
}

/// X25519 Noise transport keypair plus independent Ed25519 signing keypair.
///
/// The type deliberately redacts its `Debug` representation. Persistence is a
/// 0600 JSON file intended as a portable fallback; production host integrations
/// may instead store the serialized form in OS secure storage.
#[derive(Clone)]
pub struct IdentityKeypair {
    x25519_private_key: [u8; 32],
    x25519_public_key: [u8; 32],
    ed25519_private_key: [u8; 32],
    ed25519_public_key: [u8; 32],
}

impl std::fmt::Debug for IdentityKeypair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IdentityKeypair")
            .field("x25519_public_key", &encode_b64u(&self.x25519_public_key))
            .field("ed25519_public_key", &encode_b64u(&self.ed25519_public_key))
            .finish_non_exhaustive()
    }
}

impl Drop for IdentityKeypair {
    fn drop(&mut self) {
        self.x25519_private_key.zeroize();
        self.ed25519_private_key.zeroize();
    }
}

impl IdentityKeypair {
    pub fn generate() -> Self {
        let mut x25519_private_key = [0u8; 32];
        let mut ed25519_private_key = [0u8; 32];
        OsRng.fill_bytes(&mut x25519_private_key);
        OsRng.fill_bytes(&mut ed25519_private_key);
        Self::from_private_keys(x25519_private_key, ed25519_private_key)
    }

    pub fn from_private_keys(x25519_private_key: [u8; 32], ed25519_private_key: [u8; 32]) -> Self {
        let static_secret = StaticSecret::from(x25519_private_key);
        let x25519_public_key = X25519PublicKey::from(&static_secret).to_bytes();
        let signing = signing_key_from_bytes(&ed25519_private_key);
        let ed25519_public_key = signing.verifying_key().to_bytes();
        Self {
            x25519_private_key,
            x25519_public_key,
            ed25519_private_key,
            ed25519_public_key,
        }
    }

    pub fn x25519_private_key(&self) -> &[u8; 32] {
        &self.x25519_private_key
    }

    pub fn x25519_public_key(&self) -> &[u8; 32] {
        &self.x25519_public_key
    }

    pub fn ed25519_public_key(&self) -> &[u8; 32] {
        &self.ed25519_public_key
    }

    pub fn noise_public_key_b64(&self) -> String {
        encode_b64u(&self.x25519_public_key)
    }

    pub fn signing_public_key_b64(&self) -> String {
        encode_b64u(&self.ed25519_public_key)
    }

    pub fn noise_fingerprint(&self, environment: bool) -> KeyFingerprint {
        canonical_key_fingerprint(
            if environment { "env" } else { "dev" },
            &self.x25519_public_key,
        )
    }

    pub fn signing_fingerprint(&self) -> KeyFingerprint {
        canonical_key_fingerprint("sig", &self.ed25519_public_key)
    }

    /// Sign an application/domain-separated control-plane message with the Ed25519
    /// identity key. This is intended for relay registration proofs and signed grants;
    /// it never signs transport Noise keys or session secrets.
    pub fn sign_message(&self, domain: &[u8], message: &[u8]) -> String {
        sign_canonical(self, domain, message)
    }

    pub fn public_parts(&self, environment: bool) -> IdentityPublicParts {
        IdentityPublicParts {
            noise_public_key: self.noise_public_key_b64(),
            signing_public_key: self.signing_public_key_b64(),
            noise_key_fingerprint: self.noise_fingerprint(environment),
            signing_key_fingerprint: self.signing_fingerprint(),
        }
    }

    /// Persist identity keys atomically-ish with owner-only permissions on Unix.
    /// The serialized file contains private key material and must never be logged,
    /// committed, copied into SQLite, or world-readable.
    pub fn save_to_file(&self, path: impl AsRef<Path>) -> ConnectResult<()> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let persisted = PersistedIdentityV1 {
            v: IDENTITY_FILE_VERSION,
            x25519_private_key: encode_b64u(&self.x25519_private_key),
            ed25519_private_key: encode_b64u(&self.ed25519_private_key),
        };
        let bytes = serde_json::to_vec(&persisted)?;
        let tmp = path.with_extension("tmp");
        write_private_file(&tmp, &bytes)?;
        fs::rename(&tmp, path)?;
        set_owner_only_permissions(path)?;
        Ok(())
    }

    pub fn load_from_file(path: impl AsRef<Path>) -> ConnectResult<Self> {
        let bytes = fs::read(path)?;
        let persisted: PersistedIdentityV1 = serde_json::from_slice(&bytes)?;
        if persisted.v != IDENTITY_FILE_VERSION {
            return Err(ConnectError::InvalidInput(
                "unsupported identity file version".to_string(),
            ));
        }
        let x = decode_fixed_32(&persisted.x25519_private_key)?;
        let e = decode_fixed_32(&persisted.ed25519_private_key)?;
        Ok(Self::from_private_keys(x, e))
    }

    pub fn load_or_generate(path: impl AsRef<Path>) -> ConnectResult<Self> {
        let path = path.as_ref();
        if path.exists() {
            Self::load_from_file(path)
        } else {
            let identity = Self::generate();
            identity.save_to_file(path)?;
            Ok(identity)
        }
    }
}

#[cfg(unix)]
fn write_private_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(not(unix))]
fn write_private_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    fs::write(path, bytes)
}

#[cfg(unix)]
fn set_owner_only_permissions(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn set_owner_only_permissions(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct PersistedIdentityV1 {
    v: u8,
    x25519_private_key: String,
    ed25519_private_key: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityPublicParts {
    pub noise_public_key: String,
    pub signing_public_key: String,
    pub noise_key_fingerprint: KeyFingerprint,
    pub signing_key_fingerprint: KeyFingerprint,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DevicePlatform {
    Ios,
    Android,
    Macos,
    Linux,
    Windows,
    Web,
    Unknown(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceIdentityV1 {
    pub device_id: DeviceId,
    pub label: String,
    pub platform: DevicePlatform,
    pub app_version: String,
    pub noise_public_key: String,
    pub signing_public_key: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingClientHelloV1 {
    pub v: u8,
    pub pairing_session_id: String,
    pub device: DeviceIdentityV1,
    pub requested_scopes: Vec<String>,
    pub client_nonce: String,
    pub capabilities: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingServerHelloV1 {
    pub v: u8,
    pub environment_id: EnvironmentId,
    pub environment_label: String,
    pub environment_noise_fingerprint: KeyFingerprint,
    pub server_nonce: String,
    pub requires_sas_confirmation: bool,
    pub sas: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceGrantV1 {
    pub v: u8,
    pub environment_id: EnvironmentId,
    pub device_id: DeviceId,
    pub noise_key_fingerprint: KeyFingerprint,
    pub signing_key_fingerprint: KeyFingerprint,
    pub scopes: Vec<String>,
    pub issued_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
    pub grant_nonce: String,
    pub signature: String,
}

#[derive(Serialize)]
struct DeviceGrantCanonical<'a> {
    v: u8,
    environment_id: &'a str,
    device_id: &'a str,
    noise_key_fingerprint: &'a str,
    signing_key_fingerprint: &'a str,
    scopes: &'a [String],
    issued_at: DateTime<Utc>,
    expires_at: Option<DateTime<Utc>>,
    grant_nonce: &'a str,
}

impl DeviceGrantV1 {
    #[allow(clippy::too_many_arguments)]
    pub fn issue(
        issuer: &IdentityKeypair,
        environment_id: impl Into<String>,
        device_id: impl Into<String>,
        noise_key_fingerprint: impl Into<String>,
        signing_key_fingerprint: impl Into<String>,
        parent_scopes: &[String],
        requested_scopes: Vec<String>,
        expires_at: Option<DateTime<Utc>>,
    ) -> ConnectResult<Self> {
        ensure_scope_narrowing(parent_scopes, &requested_scopes)?;
        let mut scopes = normalize_scopes(requested_scopes);
        if scopes.is_empty() {
            return Err(ConnectError::InvalidInput(
                "device grant requires at least one scope".to_string(),
            ));
        }
        // Sorting is part of canonical semantics; it does not widen authority.
        scopes.sort();
        let mut grant = Self {
            v: 1,
            environment_id: environment_id.into(),
            device_id: device_id.into(),
            noise_key_fingerprint: noise_key_fingerprint.into(),
            signing_key_fingerprint: signing_key_fingerprint.into(),
            scopes,
            issued_at: Utc::now(),
            expires_at,
            grant_nonce: Uuid::new_v4().to_string(),
            signature: String::new(),
        };
        grant.signature = sign_canonical(
            issuer,
            SIGNATURE_DOMAIN_DEVICE_GRANT,
            &grant.canonical_bytes()?,
        );
        Ok(grant)
    }

    fn canonical_bytes(&self) -> ConnectResult<Vec<u8>> {
        let canonical = DeviceGrantCanonical {
            v: self.v,
            environment_id: &self.environment_id,
            device_id: &self.device_id,
            noise_key_fingerprint: &self.noise_key_fingerprint,
            signing_key_fingerprint: &self.signing_key_fingerprint,
            scopes: &self.scopes,
            issued_at: self.issued_at,
            expires_at: self.expires_at,
            grant_nonce: &self.grant_nonce,
        };
        Ok(serde_json::to_vec(&canonical)?)
    }

    pub fn verify_strict(
        &self,
        issuer_signing_public_key: &str,
        parent_scopes: &[String],
        at: DateTime<Utc>,
    ) -> ConnectResult<()> {
        if self.v != 1 {
            return Err(ConnectError::InvalidInput(
                "unsupported device grant version".to_string(),
            ));
        }
        if self.scopes.is_empty() || has_duplicates(&self.scopes) {
            return Err(ConnectError::InvalidInput(
                "invalid device grant scope set".to_string(),
            ));
        }
        if let Some(expires_at) = self.expires_at {
            if expires_at <= at {
                return Err(ConnectError::InvalidInput(
                    "device grant is expired".to_string(),
                ));
            }
        }
        ensure_scope_narrowing(parent_scopes, &self.scopes)?;
        verify_canonical(
            issuer_signing_public_key,
            SIGNATURE_DOMAIN_DEVICE_GRANT,
            &self.canonical_bytes()?,
            &self.signature,
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LinkedAccessLevel {
    ReadOnly,
    ApprovalRequired,
    TaskDelegate,
    FullAccess,
}

impl LinkedAccessLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::ApprovalRequired => "approval-required",
            Self::TaskDelegate => "task-delegate",
            Self::FullAccess => "full-access",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedEnvironmentV1 {
    pub v: u8,
    pub link_id: String,
    pub remote_environment_id: EnvironmentId,
    pub label: String,
    pub access_level: LinkedAccessLevel,
    pub scopes: Vec<String>,
    pub permission_ceiling: Vec<String>,
    pub link_origin: String,
    pub expires_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub signature: String,
}

#[derive(Serialize)]
struct LinkedEnvironmentCanonical<'a> {
    v: u8,
    link_id: &'a str,
    remote_environment_id: &'a str,
    label: &'a str,
    access_level: LinkedAccessLevel,
    scopes: &'a [String],
    permission_ceiling: &'a [String],
    link_origin: &'a str,
    expires_at: Option<DateTime<Utc>>,
    revoked_at: Option<DateTime<Utc>>,
}

impl LinkedEnvironmentV1 {
    #[allow(clippy::too_many_arguments)]
    pub fn issue(
        issuer: &IdentityKeypair,
        link_id: impl Into<String>,
        remote_environment_id: impl Into<String>,
        label: impl Into<String>,
        access_level: LinkedAccessLevel,
        parent_access_level: LinkedAccessLevel,
        parent_scopes: &[String],
        scopes: Vec<String>,
        parent_permission_ceiling: &[String],
        permission_ceiling: Vec<String>,
        link_origin: impl Into<String>,
        expires_at: Option<DateTime<Utc>>,
    ) -> ConnectResult<Self> {
        if access_level > parent_access_level {
            return Err(ConnectError::ScopeWidening(format!(
                "access level {} exceeds {}",
                access_level.as_str(),
                parent_access_level.as_str()
            )));
        }
        ensure_scope_narrowing(parent_scopes, &scopes)?;
        ensure_scope_narrowing(parent_permission_ceiling, &permission_ceiling)?;
        let mut link = Self {
            v: 1,
            link_id: link_id.into(),
            remote_environment_id: remote_environment_id.into(),
            label: label.into(),
            access_level,
            scopes: normalize_scopes(scopes),
            permission_ceiling: normalize_scopes(permission_ceiling),
            link_origin: link_origin.into(),
            expires_at,
            revoked_at: None,
            signature: String::new(),
        };
        if link.link_origin.trim().is_empty() {
            return Err(ConnectError::InvalidInput(
                "linked environment requires immutable link_origin".to_string(),
            ));
        }
        link.signature = sign_canonical(
            issuer,
            SIGNATURE_DOMAIN_LINKED_ENV,
            &link.canonical_bytes()?,
        );
        Ok(link)
    }

    fn canonical_bytes(&self) -> ConnectResult<Vec<u8>> {
        let canonical = LinkedEnvironmentCanonical {
            v: self.v,
            link_id: &self.link_id,
            remote_environment_id: &self.remote_environment_id,
            label: &self.label,
            access_level: self.access_level,
            scopes: &self.scopes,
            permission_ceiling: &self.permission_ceiling,
            link_origin: &self.link_origin,
            expires_at: self.expires_at,
            revoked_at: self.revoked_at,
        };
        Ok(serde_json::to_vec(&canonical)?)
    }

    pub fn verify_strict(
        &self,
        issuer_signing_public_key: &str,
        parent_access_level: LinkedAccessLevel,
        parent_scopes: &[String],
        parent_permission_ceiling: &[String],
        at: DateTime<Utc>,
    ) -> ConnectResult<()> {
        if self.v != 1 || self.link_origin.trim().is_empty() {
            return Err(ConnectError::InvalidInput(
                "invalid linked environment grant".to_string(),
            ));
        }
        if self.access_level > parent_access_level {
            return Err(ConnectError::ScopeWidening(
                "linked access level widened".to_string(),
            ));
        }
        if self.revoked_at.is_some() {
            return Err(ConnectError::InvalidInput(
                "linked environment grant is revoked".to_string(),
            ));
        }
        if let Some(expires_at) = self.expires_at {
            if expires_at <= at {
                return Err(ConnectError::InvalidInput(
                    "linked environment grant is expired".to_string(),
                ));
            }
        }
        ensure_scope_narrowing(parent_scopes, &self.scopes)?;
        ensure_scope_narrowing(parent_permission_ceiling, &self.permission_ceiling)?;
        verify_canonical(
            issuer_signing_public_key,
            SIGNATURE_DOMAIN_LINKED_ENV,
            &self.canonical_bytes()?,
            &self.signature,
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevocationRecord {
    pub v: u8,
    pub environment_id: EnvironmentId,
    pub device_id: Option<DeviceId>,
    pub key_fingerprint: Option<KeyFingerprint>,
    pub reason: String,
    pub revoked_at: DateTime<Utc>,
    pub signature: String,
}

#[derive(Serialize)]
struct RevocationCanonical<'a> {
    v: u8,
    environment_id: &'a str,
    device_id: Option<&'a str>,
    key_fingerprint: Option<&'a str>,
    reason: &'a str,
    revoked_at: DateTime<Utc>,
}

impl RevocationRecord {
    pub fn issue(
        issuer: &IdentityKeypair,
        environment_id: impl Into<String>,
        device_id: Option<String>,
        key_fingerprint: Option<String>,
        reason: impl Into<String>,
    ) -> ConnectResult<Self> {
        if device_id.is_none() && key_fingerprint.is_none() {
            return Err(ConnectError::InvalidInput(
                "revocation requires a device id or key fingerprint".to_string(),
            ));
        }
        let mut record = Self {
            v: 1,
            environment_id: environment_id.into(),
            device_id,
            key_fingerprint,
            reason: reason.into(),
            revoked_at: Utc::now(),
            signature: String::new(),
        };
        record.signature = sign_canonical(
            issuer,
            SIGNATURE_DOMAIN_REVOCATION,
            &record.canonical_bytes()?,
        );
        Ok(record)
    }

    fn canonical_bytes(&self) -> ConnectResult<Vec<u8>> {
        let canonical = RevocationCanonical {
            v: self.v,
            environment_id: &self.environment_id,
            device_id: self.device_id.as_deref(),
            key_fingerprint: self.key_fingerprint.as_deref(),
            reason: &self.reason,
            revoked_at: self.revoked_at,
        };
        Ok(serde_json::to_vec(&canonical)?)
    }

    pub fn verify_strict(&self, issuer_signing_public_key: &str) -> ConnectResult<()> {
        if self.v != 1 || (self.device_id.is_none() && self.key_fingerprint.is_none()) {
            return Err(ConnectError::InvalidInput(
                "invalid revocation record".to_string(),
            ));
        }
        verify_canonical(
            issuer_signing_public_key,
            SIGNATURE_DOMAIN_REVOCATION,
            &self.canonical_bytes()?,
            &self.signature,
        )
    }
}

/// Verify an Ed25519 domain-separated control-plane signature with a base64url public key.
pub fn verify_signed_message(
    public_key_b64: &str,
    domain: &[u8],
    message: &[u8],
    signature_b64: &str,
) -> ConnectResult<()> {
    verify_canonical(public_key_b64, domain, message, signature_b64)
}

pub fn normalize_scopes(scopes: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = scopes
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    out.sort();
    out
}

fn has_duplicates(scopes: &[String]) -> bool {
    scopes.iter().collect::<BTreeSet<_>>().len() != scopes.len()
}

/// Enforce the core grant invariant: a child grant may narrow but never widen.
/// `admin:full` is the only owner-level scope that covers the other named scopes;
/// unknown custom scopes still require exact parental coverage.
pub fn ensure_scope_narrowing(
    parent_scopes: &[String],
    child_scopes: &[String],
) -> ConnectResult<()> {
    let parent: BTreeSet<&str> = parent_scopes.iter().map(String::as_str).collect();
    for child in child_scopes {
        let child = child.trim();
        if child.is_empty() {
            return Err(ConnectError::InvalidInput("empty scope".to_string()));
        }
        let covered = parent.contains(child) || parent.contains("admin:full");
        if !covered {
            return Err(ConnectError::ScopeWidening(child.to_string()));
        }
    }
    Ok(())
}

pub fn fingerprints_match(expected: &str, public_key: &[u8]) -> ConnectResult<bool> {
    let expected_body = fingerprint_body(expected)?;
    let actual_body = canonical_key_fingerprint("key", public_key);
    let actual_body = fingerprint_body(&actual_body)?;
    Ok(expected_body == actual_body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scopes() -> Vec<String> {
        vec![
            "orchestration:read".to_string(),
            "orchestration:write".to_string(),
            "attention:respond".to_string(),
        ]
    }

    #[test]
    fn blake2s256_matches_standard_empty_digest_vector() {
        assert_eq!(
            data_encoding::HEXLOWER.encode(&blake2s256_digest(b"")),
            "69217a3079908094e11121d042354a7c1f55b6482ca1a51e1b250dfd1ed0eef9"
        );
    }

    #[test]
    fn generated_identity_has_stable_public_parts_and_redacted_debug() {
        let id = IdentityKeypair::generate();
        let parts = id.public_parts(false);
        assert!(parts.noise_key_fingerprint.starts_with("dev:"));
        assert!(parts.signing_key_fingerprint.starts_with("sig:"));
        assert!(fingerprints_match(&parts.noise_key_fingerprint, id.x25519_public_key()).unwrap());
        let debug = format!("{id:?}");
        assert!(!debug.contains(&encode_b64u(&id.x25519_private_key)));
        assert!(!debug.contains(&encode_b64u(&id.ed25519_private_key)));
    }

    #[test]
    fn identity_file_round_trips_without_changing_public_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("identity.json");
        let id = IdentityKeypair::generate();
        id.save_to_file(&path).unwrap();
        let loaded = IdentityKeypair::load_from_file(&path).unwrap();
        assert_eq!(id.x25519_public_key(), loaded.x25519_public_key());
        assert_eq!(id.ed25519_public_key(), loaded.ed25519_public_key());
    }

    #[test]
    fn device_grant_verifies_and_rejects_scope_widening() {
        let issuer = IdentityKeypair::generate();
        let grant = DeviceGrantV1::issue(
            &issuer,
            "env-1",
            "dev-1",
            "dev:fingerprint",
            "sig:fingerprint",
            &scopes(),
            vec!["orchestration:read".to_string()],
            None,
        )
        .unwrap();
        grant
            .verify_strict(&issuer.signing_public_key_b64(), &scopes(), Utc::now())
            .unwrap();

        assert!(DeviceGrantV1::issue(
            &issuer,
            "env-1",
            "dev-1",
            "dev:fingerprint",
            "sig:fingerprint",
            &scopes(),
            vec!["filesystem:write".to_string()],
            None,
        )
        .is_err());
    }

    #[test]
    fn tampered_signed_grant_fails_strict_verification() {
        let issuer = IdentityKeypair::generate();
        let mut grant = DeviceGrantV1::issue(
            &issuer,
            "env-1",
            "dev-1",
            "dev:fingerprint",
            "sig:fingerprint",
            &scopes(),
            vec!["orchestration:read".to_string()],
            None,
        )
        .unwrap();
        grant.scopes.push("attention:respond".to_string());
        assert!(grant
            .verify_strict(&issuer.signing_public_key_b64(), &scopes(), Utc::now())
            .is_err());
    }

    #[test]
    fn linked_environment_is_non_widening_and_signed() {
        let issuer = IdentityKeypair::generate();
        let ceiling = vec![
            "orchestration:read".to_string(),
            "orchestration:write".to_string(),
        ];
        let link = LinkedEnvironmentV1::issue(
            &issuer,
            "link-1",
            "env-remote",
            "GPU server",
            LinkedAccessLevel::TaskDelegate,
            LinkedAccessLevel::FullAccess,
            &ceiling,
            vec!["orchestration:read".to_string()],
            &ceiling,
            vec!["orchestration:read".to_string()],
            "local-owner-approval-1",
            None,
        )
        .unwrap();
        link.verify_strict(
            &issuer.signing_public_key_b64(),
            LinkedAccessLevel::FullAccess,
            &ceiling,
            &ceiling,
            Utc::now(),
        )
        .unwrap();

        assert!(LinkedEnvironmentV1::issue(
            &issuer,
            "link-2",
            "env-remote",
            "GPU server",
            LinkedAccessLevel::FullAccess,
            LinkedAccessLevel::TaskDelegate,
            &ceiling,
            vec!["orchestration:read".to_string()],
            &ceiling,
            vec!["orchestration:read".to_string()],
            "origin",
            None,
        )
        .is_err());
    }

    #[test]
    fn revocation_verifies_strictly() {
        let issuer = IdentityKeypair::generate();
        let revocation = RevocationRecord::issue(
            &issuer,
            "env-1",
            Some("dev-1".to_string()),
            None,
            "user revoked device",
        )
        .unwrap();
        revocation
            .verify_strict(&issuer.signing_public_key_b64())
            .unwrap();
    }
}
