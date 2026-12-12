use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConnectError {
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("invalid key material")]
    InvalidKeyMaterial,
    #[error("invalid fingerprint")]
    InvalidFingerprint,
    #[error("signature verification failed")]
    SignatureVerificationFailed,
    #[error("scope widening is forbidden: {0}")]
    ScopeWidening(String),
    #[error("noise error: {0}")]
    Noise(#[from] snow::Error),
    #[error("noise handshake is incomplete")]
    HandshakeIncomplete,
    #[error("remote static key fingerprint mismatch")]
    RemoteFingerprintMismatch,
    #[error("remote static key fingerprint has not been verified")]
    UnverifiedRemote,
    #[error("pairing session expired")]
    PairingExpired,
    #[error("pairing session was already consumed")]
    PairingConsumed,
    #[error("pairing session generation mismatch (expected {expected_generation}, current {current_generation})")]
    PairingStaleGeneration {
        expected_generation: u64,
        current_generation: u64,
    },
    #[error("pairing attempt limit exceeded")]
    PairingAttemptLimitExceeded,
    #[error("pairing session requires explicit host approval")]
    PairingApprovalRequired,
    #[error("pairing session not found")]
    PairingNotFound,
    #[error("active pairing actor limit exceeded")]
    PairingActorCapacityExceeded,
    #[error("host-approved SAS does not match the Noise transcript SAS")]
    PairingSasMismatch,
    #[error("device pairing acknowledgement failed: {0}")]
    DeviceAcknowledgementFailed(String),
    #[error("remote device key material does not match the authenticated Noise identity")]
    DeviceKeyMismatch,
    #[error("remote device is unknown, revoked, expired, or otherwise rejected")]
    RemoteDeviceRejected,
    #[error("remote peer closed the relay stream")]
    RemoteStreamClosed,
    #[error("websocket transport error: {0}")]
    WebSocket(String),
    #[error("relay protocol error: {0}")]
    RelayProtocol(String),
    #[error("relay reconnect attempt budget exhausted")]
    RelayReconnectExhausted,
    #[error("route would silently downgrade transport security")]
    RouteDowngrade,
    #[error("route is not currently usable")]
    RouteUnavailable,
    #[error("sync replay window does not cover the requested cursor")]
    SnapshotRequired,
    #[error("destructive offline action requires fresh user confirmation")]
    DestructiveActionNeedsConfirmation,
    #[error("push encryption failed")]
    PushEncryptionFailed,
    #[error("push decryption failed")]
    PushDecryptionFailed,
    #[error("oauth tunnel error: {0}")]
    OAuthTunnel(String),
    #[error("oauth callback validation failed")]
    OAuthCallbackInvalid,
    #[error("database error: {0}")]
    Database(#[from] opensui_db::DbError),
    #[error("sqlite error: {0}")]
    Sqlx(#[from] sqlx::Error),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("url parse error: {0}")]
    Url(#[from] url::ParseError),
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub type ConnectResult<T> = Result<T, ConnectError>;
