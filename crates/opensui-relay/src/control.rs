use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use opensui_connect::identity::{
    blake2s256_digest, decode_b64u, encode_b64u, verify_signed_message,
};
use serde::{Deserialize, Serialize};

use crate::error::{RelayError, RelayResult};

pub const RELAY_CONTROL_VERSION: u8 = 1;
pub const HOST_REGISTRATION_DOMAIN: &[u8] = b"opensui-relay-host-registration-v1";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RelayControlMessage {
    ServerHello {
        v: u8,
        nonce: String,
        relay_epoch: String,
    },
    RegisterHost {
        v: u8,
        mailbox_id: String,
        noise_public_key: String,
        signing_public_key: String,
        signature: String,
    },
    RegisterHostAck {
        accepted: bool,
        error: Option<String>,
    },
    RegisterClient {
        v: u8,
        client_instance_id: String,
    },
    RegisterClientAck {
        accepted: bool,
        error: Option<String>,
    },
}

impl RelayControlMessage {
    pub fn server_hello(nonce: impl Into<String>, relay_epoch: impl Into<String>) -> Self {
        Self::ServerHello {
            v: RELAY_CONTROL_VERSION,
            nonce: nonce.into(),
            relay_epoch: relay_epoch.into(),
        }
    }

    pub fn to_json_text(&self) -> RelayResult<String> {
        serde_json::to_string(self).map_err(|err| RelayError::InvalidInput(err.to_string()))
    }

    pub fn from_json_text(text: &str) -> RelayResult<Self> {
        if text.len() > 16 * 1024 {
            return Err(RelayError::InvalidInput(
                "control message too large".to_string(),
            ));
        }
        serde_json::from_str(text)
            .map_err(|_| RelayError::InvalidInput("malformed relay control message".to_string()))
    }
}

pub fn host_registration_message(mailbox_id: &str, nonce: &str, noise_public_key: &str) -> Vec<u8> {
    let mut msg = Vec::new();
    msg.extend_from_slice(mailbox_id.as_bytes());
    msg.push(0);
    msg.extend_from_slice(nonce.as_bytes());
    msg.push(0);
    msg.extend_from_slice(noise_public_key.as_bytes());
    msg
}

/// Derive the rotating-ish public mailbox identifier from the environment Noise key
/// and relay epoch. The relay can verify possession but never derives credentials.
pub fn derive_mailbox_id(noise_public_key_b64: &str, relay_epoch: &str) -> RelayResult<String> {
    let noise_public_key = decode_b64u(noise_public_key_b64)
        .map_err(|_| RelayError::InvalidInput("invalid Noise public key".to_string()))?;
    if noise_public_key.len() != 32 {
        return Err(RelayError::InvalidInput(
            "Noise public key must be 32 bytes".to_string(),
        ));
    }
    let mut input = b"opensui-mailbox-v1".to_vec();
    input.push(0);
    input.extend_from_slice(&noise_public_key);
    input.push(0);
    input.extend_from_slice(relay_epoch.as_bytes());
    Ok(encode_b64u(&blake2s256_digest(&input)))
}

pub fn verify_host_registration(
    mailbox_id: &str,
    nonce: &str,
    noise_public_key: &str,
    signing_public_key: &str,
    signature: &str,
    relay_epoch: &str,
) -> RelayResult<()> {
    if derive_mailbox_id(noise_public_key, relay_epoch)? != mailbox_id {
        return Err(RelayError::InvalidHostProof);
    }
    // Validate signatures are canonical base64url-shaped before cryptographic verification.
    if URL_SAFE_NO_PAD.decode(signature.as_bytes()).is_err() {
        return Err(RelayError::InvalidHostProof);
    }
    let msg = host_registration_message(mailbox_id, nonce, noise_public_key);
    verify_signed_message(
        signing_public_key,
        HOST_REGISTRATION_DOMAIN,
        &msg,
        signature,
    )
    .map_err(|_| RelayError::InvalidHostProof)
}

#[cfg(test)]
mod tests {
    use super::*;
    use opensui_connect::identity::IdentityKeypair;

    #[test]
    fn mailbox_registration_proof_verifies_and_rejects_wrong_mailbox() {
        let identity = IdentityKeypair::generate();
        let noise = identity.noise_public_key_b64();
        let signing = identity.signing_public_key_b64();
        let mailbox = derive_mailbox_id(&noise, "epoch-test").unwrap();
        let msg = host_registration_message(&mailbox, "nonce", &noise);
        let sig = identity.sign_message(HOST_REGISTRATION_DOMAIN, &msg);
        verify_host_registration(&mailbox, "nonce", &noise, &signing, &sig, "epoch-test").unwrap();
        assert!(
            verify_host_registration("wrong", "nonce", &noise, &signing, &sig, "epoch-test")
                .is_err()
        );
    }
}
