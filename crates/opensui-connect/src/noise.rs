use snow::TransportState;
use zeroize::Zeroize;

use crate::error::{ConnectError, ConnectResult};
use crate::identity::{canonical_key_fingerprint, fingerprint_body, IdentityKeypair};

pub const NOISE_PATTERN: &str = "Noise_XXpsk3_25519_ChaChaPoly_BLAKE2s";
pub const CONNECT_PROTOCOL_VERSION: u8 = 1;
const MAX_NOISE_MESSAGE_LEN: usize = 65_535;
const HANDSHAKE_BUFFER_OVERHEAD: usize = 256;
const TRANSPORT_TAG_LEN: usize = 16;
const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Domain-separated prologue binding the Noise transcript to the protocol version,
/// environment, and purpose. This prevents cross-protocol/cross-environment replays.
pub fn connect_prologue(environment_id: &str, purpose: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(environment_id.len() + purpose.len() + 32);
    out.extend_from_slice(b"opensui-connect-v1");
    out.push(0);
    out.extend_from_slice(environment_id.as_bytes());
    out.push(0);
    out.extend_from_slice(purpose.as_bytes());
    out
}

/// Stateful Noise_XXpsk3 handshake. Payloads carried by handshake messages are
/// exposed as handshake payloads, never as application frames; application data
/// is only available through a verified [`NoiseTransport`].
pub struct NoiseHandshake {
    state: snow::HandshakeState,
    role: NoiseRole,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoiseRole {
    Initiator,
    Responder,
}

impl NoiseHandshake {
    pub fn new_initiator(
        identity: &IdentityKeypair,
        psk: &[u8; 32],
        prologue: &[u8],
    ) -> ConnectResult<Self> {
        let params = NOISE_PATTERN
            .parse()
            .map_err(|_| ConnectError::InvalidInput("invalid Noise pattern".to_string()))?;
        let state = snow::Builder::new(params)
            .local_private_key(identity.x25519_private_key())
            .prologue(prologue)
            .psk(3, psk)
            .build_initiator()?;
        Ok(Self {
            state,
            role: NoiseRole::Initiator,
        })
    }

    pub fn new_responder(
        identity: &IdentityKeypair,
        psk: &[u8; 32],
        prologue: &[u8],
    ) -> ConnectResult<Self> {
        let params = NOISE_PATTERN
            .parse()
            .map_err(|_| ConnectError::InvalidInput("invalid Noise pattern".to_string()))?;
        let state = snow::Builder::new(params)
            .local_private_key(identity.x25519_private_key())
            .prologue(prologue)
            .psk(3, psk)
            .build_responder()?;
        Ok(Self {
            state,
            role: NoiseRole::Responder,
        })
    }

    pub fn role(&self) -> NoiseRole {
        self.role
    }

    pub fn is_finished(&self) -> bool {
        self.state.is_handshake_finished()
    }

    pub fn is_my_turn_to_write(&self) -> bool {
        self.state.is_my_turn()
    }

    /// Write the next handshake message. `payload` may be empty; when non-empty it
    /// remains inside the Noise handshake transcript and is not delivered by the
    /// transport verification boundary.
    pub fn write_message(&mut self, payload: &[u8]) -> ConnectResult<Vec<u8>> {
        if payload.len() + HANDSHAKE_BUFFER_OVERHEAD > MAX_NOISE_MESSAGE_LEN {
            return Err(ConnectError::InvalidInput(
                "Noise handshake payload exceeds maximum frame size".to_string(),
            ));
        }
        let mut buf = vec![0u8; payload.len() + HANDSHAKE_BUFFER_OVERHEAD];
        let len = self.state.write_message(payload, &mut buf)?;
        buf.truncate(len);
        Ok(buf)
    }

    /// Read a handshake message and return any payload carried inside that handshake.
    pub fn read_message(&mut self, message: &[u8]) -> ConnectResult<Vec<u8>> {
        if message.len() > MAX_NOISE_MESSAGE_LEN {
            return Err(ConnectError::InvalidInput(
                "Noise handshake message exceeds maximum frame size".to_string(),
            ));
        }
        let mut payload = vec![0u8; message.len()];
        let len = self.state.read_message(message, &mut payload)?;
        payload.truncate(len);
        Ok(payload)
    }

    pub fn remote_static_key(&self) -> Option<[u8; 32]> {
        let key = self.state.get_remote_static()?;
        <[u8; 32]>::try_from(key).ok()
    }

    pub fn transcript_hash(&self) -> [u8; 32] {
        let mut out = [0u8; 32];
        let hash = self.state.get_handshake_hash();
        let copy_len = hash.len().min(32);
        out[..copy_len].copy_from_slice(&hash[..copy_len]);
        out
    }

    /// Split into transport mode. The caller must still verify the remote static-key
    /// fingerprint before encrypting or decrypting any application frame.
    pub fn into_transport(self) -> ConnectResult<NoiseTransport> {
        if !self.state.is_handshake_finished() {
            return Err(ConnectError::HandshakeIncomplete);
        }
        let transcript_hash = self.transcript_hash();
        let remote_static_key = self
            .state
            .get_remote_static()
            .and_then(|k| <[u8; 32]>::try_from(k).ok())
            .ok_or(ConnectError::InvalidKeyMaterial)?;
        let state = self.state.into_transport_mode()?;
        Ok(NoiseTransport {
            state,
            remote_static_key,
            transcript_hash,
            fingerprint_verified: false,
        })
    }
}

/// Noise transport channel. `encrypt`/`decrypt` fail closed until the remote static
/// key fingerprint has been explicitly verified by the caller.
pub struct NoiseTransport {
    state: TransportState,
    remote_static_key: [u8; 32],
    transcript_hash: [u8; 32],
    fingerprint_verified: bool,
}

impl std::fmt::Debug for NoiseTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NoiseTransport")
            .field(
                "remote_static_fingerprint",
                &self.remote_static_fingerprint("key"),
            )
            .field("transcript_hash_len", &self.transcript_hash.len())
            .field("fingerprint_verified", &self.fingerprint_verified)
            .finish_non_exhaustive()
    }
}

impl NoiseTransport {
    pub fn remote_static_key(&self) -> &[u8; 32] {
        &self.remote_static_key
    }

    pub fn remote_static_fingerprint(&self, prefix: &str) -> String {
        canonical_key_fingerprint(prefix, &self.remote_static_key)
    }

    pub fn transcript_hash(&self) -> &[u8; 32] {
        &self.transcript_hash
    }

    pub fn sas(&self) -> String {
        sas_from_transcript_hash(&self.transcript_hash)
    }

    pub fn fingerprint_verified(&self) -> bool {
        self.fingerprint_verified
    }

    /// Verify the remote static key fingerprint. The comparison uses the canonical
    /// fingerprint body so `env:`/`dev:` owner-class prefixes cannot alter the key binding.
    pub fn verify_remote_fingerprint(&mut self, expected: &str) -> ConnectResult<()> {
        let expected_body = fingerprint_body(expected)?;
        let actual = self.remote_static_fingerprint("key");
        let actual_body = fingerprint_body(&actual)?;
        if expected_body != actual_body {
            return Err(ConnectError::RemoteFingerprintMismatch);
        }
        self.fingerprint_verified = true;
        Ok(())
    }

    pub fn encrypt(&mut self, plaintext: &[u8]) -> ConnectResult<Vec<u8>> {
        self.require_verified()?;
        if plaintext.len() + TRANSPORT_TAG_LEN > MAX_NOISE_MESSAGE_LEN {
            return Err(ConnectError::InvalidInput(
                "Noise application frame exceeds maximum size".to_string(),
            ));
        }
        let mut buf = vec![0u8; plaintext.len() + TRANSPORT_TAG_LEN];
        let len = self.state.write_message(plaintext, &mut buf)?;
        buf.truncate(len);
        Ok(buf)
    }

    pub fn decrypt(&mut self, ciphertext: &[u8]) -> ConnectResult<Vec<u8>> {
        self.require_verified()?;
        if ciphertext.len() > MAX_NOISE_MESSAGE_LEN {
            return Err(ConnectError::InvalidInput(
                "Noise application frame exceeds maximum size".to_string(),
            ));
        }
        let mut buf = vec![0u8; ciphertext.len()];
        let len = self.state.read_message(ciphertext, &mut buf)?;
        buf.truncate(len);
        Ok(buf)
    }

    pub fn rekey_outgoing(&mut self) {
        self.state.rekey_outgoing();
    }

    pub fn rekey_incoming(&mut self) {
        self.state.rekey_incoming();
    }

    fn require_verified(&self) -> ConnectResult<()> {
        if self.fingerprint_verified {
            Ok(())
        } else {
            Err(ConnectError::UnverifiedRemote)
        }
    }
}

/// Derive the human-comparable Short Authentication String from a Noise transcript hash.
pub fn sas_from_transcript_hash(transcript_hash: &[u8; 32]) -> String {
    // Eight Crockford base32 characters from the first five transcript bytes.
    let mut bits = 0u64;
    for byte in &transcript_hash[..5] {
        bits = (bits << 8) | u64::from(*byte);
    }
    let mut chars = Vec::with_capacity(8);
    for shift in (0..8).rev() {
        let idx = ((bits >> (shift * 5)) & 0x1f) as usize;
        chars.push(CROCKFORD[idx] as char);
    }
    let s: String = chars.into_iter().collect();
    format!("{}-{}", &s[..4], &s[4..])
}

/// Random 32-byte pairing pre-shared key wrapper that redacts debug output.
#[derive(Clone)]
pub struct PairingPsk([u8; 32]);

impl std::fmt::Debug for PairingPsk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PairingPsk([REDACTED])")
    }
}

impl Drop for PairingPsk {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl PairingPsk {
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn constant_time_eq(&self, other: &Self) -> bool {
        let mut diff = 0u8;
        for (a, b) in self.0.iter().zip(other.0.iter()) {
            diff |= a ^ b;
        }
        diff == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xxpsk3_handshake_produces_matching_transcript_and_encrypted_transport() {
        let psk = [7u8; 32];
        let host = IdentityKeypair::generate();
        let client = IdentityKeypair::generate();
        let prologue = connect_prologue("env-test", "pairing");
        let mut initiator = NoiseHandshake::new_initiator(&client, &psk, &prologue).unwrap();
        let mut responder = NoiseHandshake::new_responder(&host, &psk, &prologue).unwrap();

        let m1 = initiator.write_message(&[]).unwrap();
        assert!(responder.read_message(&m1).unwrap().is_empty());
        let m2 = responder.write_message(&[]).unwrap();
        assert!(initiator.read_message(&m2).unwrap().is_empty());
        let m3 = initiator.write_message(&[]).unwrap();
        assert!(responder.read_message(&m3).unwrap().is_empty());
        assert!(initiator.is_finished());
        assert!(responder.is_finished());

        let client_transcript = initiator.transcript_hash();
        assert_eq!(client_transcript, responder.transcript_hash());
        let mut client_transport = initiator.into_transport().unwrap();
        let mut host_transport = responder.into_transport().unwrap();
        client_transport
            .verify_remote_fingerprint(&host.noise_fingerprint(true))
            .unwrap();
        host_transport
            .verify_remote_fingerprint(&client.noise_fingerprint(false))
            .unwrap();
        assert_eq!(client_transport.sas(), host_transport.sas());

        let encrypted = client_transport.encrypt(b"hello host").unwrap();
        assert!(!encrypted
            .windows(b"hello host".len())
            .any(|w| w == b"hello host"));
        let decrypted = host_transport.decrypt(&encrypted).unwrap();
        assert_eq!(decrypted, b"hello host");
    }

    #[test]
    fn wrong_psk_fails_handshake_closed() {
        let host = IdentityKeypair::generate();
        let client = IdentityKeypair::generate();
        let prologue = connect_prologue("env-test", "pairing");
        let mut initiator = NoiseHandshake::new_initiator(&client, &[1u8; 32], &prologue).unwrap();
        let mut responder = NoiseHandshake::new_responder(&host, &[2u8; 32], &prologue).unwrap();
        let m1 = initiator.write_message(&[]).unwrap();
        responder.read_message(&m1).unwrap();
        let m2 = responder.write_message(&[]).unwrap();
        initiator.read_message(&m2).unwrap();
        let m3 = initiator.write_message(&[]).unwrap();
        // psk3 is mixed at the third handshake message; the responder must reject a
        // mismatched pairing secret there and never split a usable transport channel.
        assert!(responder.read_message(&m3).is_err());
        assert!(!responder.is_finished());
    }

    #[test]
    fn transport_refuses_application_frames_before_fingerprint_verification() {
        let psk = [9u8; 32];
        let host = IdentityKeypair::generate();
        let client = IdentityKeypair::generate();
        let prologue = connect_prologue("env-test", "pairing");
        let mut initiator = NoiseHandshake::new_initiator(&client, &psk, &prologue).unwrap();
        let mut responder = NoiseHandshake::new_responder(&host, &psk, &prologue).unwrap();
        let m1 = initiator.write_message(&[]).unwrap();
        responder.read_message(&m1).unwrap();
        let m2 = responder.write_message(&[]).unwrap();
        initiator.read_message(&m2).unwrap();
        let m3 = initiator.write_message(&[]).unwrap();
        responder.read_message(&m3).unwrap();
        let mut transport = initiator.into_transport().unwrap();
        assert!(transport.encrypt(b"application").is_err());
        assert!(transport
            .verify_remote_fingerprint(&client.noise_fingerprint(true))
            .is_err());
        transport
            .verify_remote_fingerprint(&host.noise_fingerprint(true))
            .unwrap();
        assert!(transport.encrypt(b"application").is_ok());
    }

    #[test]
    fn sas_is_stable_eight_character_crockford_groups() {
        let sas = sas_from_transcript_hash(&[0u8; 32]);
        assert_eq!(sas, "0000-0000");
    }
}
