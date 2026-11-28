use async_trait::async_trait;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::{Deserialize, Serialize};

use crate::error::{RelayError, RelayResult};

pub const MAX_OPAQUE_PUSH_BYTES: usize = 16 * 1024;

/// Hook for optional APNs/FCM/WebPush forwarding. Implementations receive only sealed
/// ciphertext and opaque provider routing references, never notification plaintext.
#[async_trait]
pub trait OpaquePushForwarder: Send + Sync {
    async fn forward_opaque(
        &self,
        provider: &str,
        opaque_route_ref: &str,
        sealed_payload: &[u8],
    ) -> RelayResult<()>;
}

/// Default self-host-safe hook: accepts the envelope for the caller's own outbound
/// worker integration but performs no network side effect and retains nothing.
#[derive(Debug, Default)]
pub struct NoopOpaquePushForwarder;

#[async_trait]
impl OpaquePushForwarder for NoopOpaquePushForwarder {
    async fn forward_opaque(
        &self,
        provider: &str,
        opaque_route_ref: &str,
        sealed_payload: &[u8],
    ) -> RelayResult<()> {
        validate_push_fields(provider, opaque_route_ref, sealed_payload)
    }
}

pub fn validate_push_fields(
    provider: &str,
    opaque_route_ref: &str,
    sealed_payload: &[u8],
) -> RelayResult<()> {
    if !matches!(provider, "apns" | "fcm" | "webpush") {
        return Err(RelayError::InvalidInput(
            "unknown push provider".to_string(),
        ));
    }
    if opaque_route_ref.is_empty()
        || opaque_route_ref.len() > 1024
        || sealed_payload.is_empty()
        || sealed_payload.len() > MAX_OPAQUE_PUSH_BYTES
    {
        return Err(RelayError::InvalidInput(
            "invalid opaque push route or payload".to_string(),
        ));
    }
    Ok(())
}

#[derive(Clone, Debug, Deserialize)]
pub struct PushForwardRequest {
    pub provider: String,
    pub opaque_route_ref: String,
    pub sealed_payload_b64: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct PushForwardResponse {
    pub accepted: bool,
}

pub fn decode_push_payload(value: &str) -> RelayResult<Vec<u8>> {
    URL_SAFE_NO_PAD
        .decode(value.as_bytes())
        .map_err(|_| RelayError::InvalidInput("invalid push payload encoding".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn noop_forwarder_validates_opaque_shape_without_retaining_content() {
        let forwarder = NoopOpaquePushForwarder;
        forwarder
            .forward_opaque("fcm", "opaque-route-ref", b"ciphertext")
            .await
            .unwrap();
        assert!(forwarder
            .forward_opaque("fcm", "opaque-route-ref", b"")
            .await
            .is_err());
    }
}
