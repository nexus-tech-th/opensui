//! OpenSUI Connect accountless E2EE connectivity primitives.
//!
//! The crate keeps durable truth and raw secrets out of connectivity metadata:
//! devices authenticate with X25519 Noise keys, grants/revocations are Ed25519-signed,
//! pairing PSKs are memory/secure-store material only, and push/relay payloads are
//! opaque ciphertext by construction.

pub mod error;
pub mod identity;
pub mod noise;
pub mod oauth_tunnel;
pub mod pairing;
pub mod pairing_actor;

pub use pairing::{
    device_pairing_ack_message, DevicePairingAckV1, GenerationCancelMemoryOutcome,
    PairingPostCommitStage, PairingSessionSnapshot, DEVICE_PAIRING_ACK_DOMAIN,
};
pub use pairing_actor::{
    new_pairing_correlation_id, PairingActorConfig, PairingActorEvent, PairingActorOutcome,
    PairingActorRegistry, PairingActorStateSnapshot, PairingCommandHeader, PairingDisconnectResult,
    PairingEventSink, PairingFailureResult, PairingScanAttemptResult, PersistedLocalTofuResult,
    PersistedRemoteEnrollmentResult, PreAuthAttemptReservation, RaisePairingAttentionParams,
    RegisterPairingActorSession,
};
pub mod presence;
pub mod push;
pub mod relay_client;
pub mod relay_frames;
mod relay_url;
pub mod repo;
pub mod routes;
pub mod sync;

pub use error::{ConnectError, ConnectResult};
pub use identity::{
    canonical_key_fingerprint, ensure_scope_narrowing, DeviceGrantV1, DeviceIdentityV1,
    DevicePlatform, IdentityKeypair, IdentityPublicParts, LinkedAccessLevel, LinkedEnvironmentV1,
    RevocationRecord,
};
pub use noise::{
    connect_prologue, sas_from_transcript_hash, NoiseHandshake, NoiseRole, NoiseTransport,
    PairingPsk, CONNECT_PROTOCOL_VERSION, NOISE_PATTERN,
};
pub use oauth_tunnel::{OAuthTunnelManager, OAuthTunnelSessionPublic, OAuthTunnelStatus};
pub use pairing::{
    sanitize_pairing_display_label, LocalTofuEnrollmentInput, PairingEngine, PairingOffer,
    PairingSessionConfig, PairingSessionStatus, RemoteNoiseEnrollment, RemoteNoiseEnrollmentInput,
    ScannedPairingOffer,
};
pub use presence::{ClientSurface, ExplicitPresenceTracker, PresenceSignal};
pub use push::{
    derive_notification_key, open_notification, seal_notification, LiveActivityBudgeter,
    NotificationKind, PushEnqueueOutcome, PushEnqueueStatus, PushNotificationCoordinator,
    PushNotificationTarget, SealedNotificationPayload, SealedPushEnvelope,
};
pub use relay_client::{
    derive_relay_mailbox_id, device_pairing_proof_message, jittered_reconnect_delay,
    paired_device_resume_psk, BoxedConnectFuture, PairingApprovalDecision, PairingApprovalHandler,
    PairingEnrollmentOutcome, PairingEnrollmentOutcomeHandler, ProvenPairingClientHelloV1,
    ReconnectClientHelloV1, RelayClient, RelayClientConfig, RelayHostConnection,
    RelayPairingExchange, RelayPeerClient, RelayPeerSession, RelayRpcExchange, RelayRpcHandler,
    RemotePairingApprovalRequest, SecureClientHelloV1, SecureHostAckConfirmV1, SecureHostHelloV1,
};
pub use relay_frames::{RelayCloseReason, RelayErrorCode, RelayFrame};
pub use repo::{
    ConnectPairingCancellation, ConnectPairingCancellationStatus, ConnectRepository,
    LinkedEnvironmentRecord, NewConnectDevice, NewLinkedEnvironmentRow, NewPairingSessionMetadata,
    NewPushDevice,
};
pub use routes::{RouteCandidate, RouteKind, RouteSelector};
pub use sync::{
    plan_thread_sync, replay_decision, ClientOutbox, CollectionSyncServerMessage, CommandReceipt,
    CommandReceiptStatus, DataFreshness, EphemeralDelta, OfflineAction, OfflineActionStatus,
    ReplayDecision, SubscribeThread, SyncRow, SyncSubscribeCollection, ThreadSyncDecision,
    ThreadSyncItem,
};
