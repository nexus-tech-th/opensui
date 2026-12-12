use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use rand::Rng;
use serde::{Deserialize, Serialize};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};
use uuid::Uuid;

use crate::error::{ConnectError, ConnectResult};
use crate::identity::{
    blake2s256_digest, canonical_key_fingerprint, decode_b64u, encode_b64u, ensure_scope_narrowing,
    fingerprints_match, verify_signed_message, DeviceGrantV1, DeviceIdentityV1, IdentityKeypair,
};
use crate::noise::{connect_prologue, NoiseHandshake, NoiseTransport, CONNECT_PROTOCOL_VERSION};
use crate::pairing::{
    DevicePairingAckV1, PairingEngine, PairingPostCommitStage, RemoteNoiseEnrollmentInput,
    ScannedPairingOffer,
};
use crate::pairing_actor::{
    new_pairing_correlation_id, PairingActorOutcome, PairingActorRegistry, PairingCommandHeader,
};
use crate::relay_frames::{
    RelayCloseReason, RelayErrorCode, RelayFrame, DEFAULT_MAX_CHUNK_BYTES, MAX_RELAY_FRAME_BYTES,
    RELAY_FRAME_VERSION,
};
use crate::relay_url::validate_relay_url;
use crate::repo::{ConnectDeviceRecord, ConnectRepository, NewConnectSession};

pub const RELAY_CONTROL_VERSION: u8 = 1;
pub const RELAY_HOST_REGISTRATION_DOMAIN: &[u8] = b"opensui-relay-host-registration-v1";
pub const DEVICE_PAIRING_PROOF_DOMAIN: &[u8] = b"opensui-device-pairing-hello-v1";
pub const PAIRED_DEVICE_NOISE_PURPOSE: &str = "paired-device";
pub const PAIRING_NOISE_PURPOSE: &str = "pairing";
pub const MAX_RPC_APPLICATION_BYTES: usize = 48 * 1024;
const RELAY_CONTROL_TIMEOUT: Duration = Duration::from_secs(10);
const STABLE_CONNECTION_RESET: Duration = Duration::from_secs(30);

pub type BoxedConnectFuture<T> = Pin<Box<dyn Future<Output = ConnectResult<T>> + Send + 'static>>;
pub type RelayRpcHandler =
    Arc<dyn Fn(String, Vec<u8>) -> BoxedConnectFuture<Vec<u8>> + Send + Sync>;
#[derive(Clone, Debug)]
pub struct PairingApprovalDecision {
    pub approved: bool,
    /// Opaque control-plane correlation id. OpenSUI uses the exact attention item id so the
    /// enrollment outcome can never be attached to the wrong sibling approval.
    pub attempt_id: Option<String>,
}

#[derive(Clone, Debug)]
pub struct PairingEnrollmentOutcome {
    pub session_id: String,
    pub attempt_id: Option<String>,
    pub enrolled: bool,
    /// Snapshot of the row claimed inside the atomic enrollment transaction, when this is a
    /// successful pairing enrollment. Failure compensation has no winning success snapshot.
    pub item: Option<opensui_protocol::AttentionItem>,
}

pub type PairingApprovalHandler = Arc<
    dyn Fn(RemotePairingApprovalRequest) -> BoxedConnectFuture<PairingApprovalDecision>
        + Send
        + Sync,
>;
pub type PairingEnrollmentOutcomeHandler =
    Arc<dyn Fn(PairingEnrollmentOutcome) -> BoxedConnectFuture<()> + Send + Sync>;

/// Last-resort in-process outcome reporter for the post-approval enrollment boundary.
/// If the relay task is aborted while persistence is in flight, dropping the task still asks
/// the control plane to record a failed terminal outcome. The conditional database transition
/// makes a duplicate report harmless when the explicit outcome raced the abort and won.
struct EnrollmentOutcomeDropGuard {
    outcome: PairingEnrollmentOutcomeHandler,
    session_id: String,
    attempt_id: Option<String>,
    armed: bool,
}

impl EnrollmentOutcomeDropGuard {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for EnrollmentOutcomeDropGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let outcome = Arc::clone(&self.outcome);
        let event = PairingEnrollmentOutcome {
            session_id: self.session_id.clone(),
            attempt_id: self.attempt_id.clone(),
            enrolled: false,
            item: None,
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                if let Err(error) = outcome(event).await {
                    tracing::warn!(error = %error, "aborted pairing enrollment outcome could not be reported");
                }
            });
        }
    }
}

type ConnectWebSocket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Derive the public relay mailbox identifier from the environment Noise public key.
/// This mirrors the zero-knowledge relay rendezvous formula; it is not a credential.
pub fn derive_relay_mailbox_id(
    noise_public_key_b64: &str,
    relay_epoch: &str,
) -> ConnectResult<String> {
    let noise_public_key = decode_b64u(noise_public_key_b64)?;
    if noise_public_key.len() != 32 {
        return Err(ConnectError::InvalidKeyMaterial);
    }
    let mut input = b"opensui-mailbox-v1".to_vec();
    input.push(0);
    input.extend_from_slice(&noise_public_key);
    input.push(0);
    input.extend_from_slice(relay_epoch.as_bytes());
    Ok(encode_b64u(&blake2s256_digest(&input)))
}

/// Canonical host-registration proof message signed by the environment Ed25519 key.
pub fn relay_host_registration_message(
    mailbox_id: &str,
    nonce: &str,
    noise_public_key: &str,
) -> Vec<u8> {
    let mut msg = Vec::new();
    msg.extend_from_slice(mailbox_id.as_bytes());
    msg.push(0);
    msg.extend_from_slice(nonce.as_bytes());
    msg.push(0);
    msg.extend_from_slice(noise_public_key.as_bytes());
    msg
}

/// Deterministic public PSK label used only for already-paired device reconnects.
///
/// Initial enrollment uses the high-entropy one-time pairing PSK. For reconnects, XX
/// static-key possession plus the signed grant and host device table provide the actual
/// authentication boundary; this value merely satisfies the Noise psk3 pattern input and
/// is deliberately not treated as a secret.
pub fn paired_device_resume_psk() -> [u8; 32] {
    blake2s256_digest(b"opensui-paired-device-resume-v1")
}

/// Canonical message the device Ed25519 key signs inside its encrypted pairing hello.
/// This proves possession of the declared signing key while the Noise static key is
/// independently proven by the XX handshake itself.
pub fn device_pairing_proof_message(
    pairing_session_id: &str,
    noise_public_key: &str,
    signing_public_key: &str,
    client_nonce: &str,
) -> Vec<u8> {
    let mut out = Vec::new();
    for part in [
        pairing_session_id,
        noise_public_key,
        signing_public_key,
        client_nonce,
    ] {
        out.extend_from_slice(&(part.len() as u32).to_be_bytes());
        out.extend_from_slice(part.as_bytes());
    }
    out
}

/// Pairing hello used by the live relay pipeline. It intentionally adds proof of
/// possession for the declared Ed25519 device signing key instead of trusting key bytes
/// merely because they arrived inside the encrypted Noise payload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenPairingClientHelloV1 {
    pub v: u8,
    pub pairing_session_id: String,
    pub device: DeviceIdentityV1,
    pub requested_scopes: Vec<String>,
    pub client_nonce: String,
    pub capabilities: Vec<String>,
    pub device_proof_signature: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconnectClientHelloV1 {
    pub v: u8,
    pub device_id: String,
    pub grant: DeviceGrantV1,
    pub client_nonce: String,
    pub capabilities: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SecureClientHelloV1 {
    Pairing { hello: ProvenPairingClientHelloV1 },
    Reconnect { hello: ReconnectClientHelloV1 },
}

/// First encrypted application message emitted by the host after it has verified the
/// pairing approval or an existing non-widening device grant. It is encrypted inside the
/// Noise channel and is therefore never visible to the relay.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecureHostHelloV1 {
    pub v: u8,
    pub environment_id: String,
    pub environment_label: String,
    pub environment_noise_public_key: String,
    pub sas: String,
    pub accepted: bool,
    pub error: Option<String>,
    pub device_grant: Option<DeviceGrantV1>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pairing_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enrollment_generation: Option<u64>,
}

/// Encrypted host confirmation emitted immediately after verifying the device's signed
/// `DevicePairingAckV1` and durably recording `device_acknowledged` in SQLite.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecureHostAckConfirmV1 {
    pub v: u8,
    pub pairing_session_id: String,
    pub enrollment_generation: u64,
    pub accepted: bool,
    pub post_commit_stage: String,
    pub acknowledged_at: String,
}

/// Secret-free pairing approval input passed to the host approval authority. The SAS is
/// derived from the actual Noise transcript hash, not from deterministic session data.
#[derive(Clone, Debug)]
pub struct RemotePairingApprovalRequest {
    pub pairing_session_id: String,
    pub environment_id: String,
    pub client_instance_id: String,
    pub device: DeviceIdentityV1,
    pub requested_scopes: Vec<String>,
    pub sas: String,
    pub transcript_hash: [u8; 32],
}

#[derive(Clone)]
pub struct RelayClientConfig {
    pub relay_url: String,
    pub environment_id: String,
    pub environment_label: String,
    pub identity: IdentityKeypair,
    pub pairing_engine: Arc<PairingEngine>,
    /// Shared per-session pairing actor registry. When `None`, `RelayClient::new` creates a
    /// registry bound to `pairing_engine` and `repository` automatically.
    pub pairing_actors: Option<Arc<PairingActorRegistry>>,
    pub repository: ConnectRepository,
    pub parent_scopes: Vec<String>,
    pub rpc_handler: RelayRpcHandler,
    pub pairing_approver: PairingApprovalHandler,
    pub pairing_enrollment_outcome: Option<PairingEnrollmentOutcomeHandler>,
    pub initial_reconnect_delay: Duration,
    pub max_reconnect_delay: Duration,
    pub max_reconnect_attempts: Option<u32>,
    pub max_streams: usize,
}

/// Real outbound host relay client. It registers the environment mailbox using a fresh
/// Ed25519 proof for every connection, accepts relayed logical streams, completes real
/// Noise_XXpsk3 handshakes, and serves encrypted request/response traffic.
pub struct RelayClient {
    config: RelayClientConfig,
}

async fn wait_for_relay_shutdown(rx: &mut watch::Receiver<bool>) {
    loop {
        if *rx.borrow() {
            return;
        }
        if rx.changed().await.is_err() {
            if *rx.borrow() {
                return;
            }
            std::future::pending::<()>().await;
        }
    }
}

impl RelayClient {
    pub fn new(mut config: RelayClientConfig) -> ConnectResult<Self> {
        validate_relay_url(&config.relay_url)?;
        if config.environment_id.trim().is_empty()
            || config.environment_label.trim().is_empty()
            || config.parent_scopes.is_empty()
        {
            return Err(ConnectError::InvalidInput(
                "relay client requires environment metadata and parent scopes".to_string(),
            ));
        }
        if config.initial_reconnect_delay.is_zero()
            || config.max_reconnect_delay < config.initial_reconnect_delay
            || config.max_streams == 0
        {
            return Err(ConnectError::InvalidInput(
                "invalid relay reconnect or stream limits".to_string(),
            ));
        }
        if config.pairing_actors.is_none() {
            config.pairing_actors = Some(Arc::new(PairingActorRegistry::new(
                Arc::clone(&config.pairing_engine),
                config.repository.clone(),
            )));
        }
        Ok(Self { config })
    }

    pub fn config(&self) -> &RelayClientConfig {
        &self.config
    }

    /// Establish one authenticated host mailbox connection. The caller owns the returned
    /// connection lifecycle, which is useful for tests and for a server supervisor that
    /// already has its own retry policy.
    pub async fn connect(&self) -> ConnectResult<RelayHostConnection> {
        let (mut ws, _) = connect_async(&self.config.relay_url)
            .await
            .map_err(|err| ConnectError::WebSocket(err.to_string()))?;
        let hello = read_control_message(&mut ws).await?;
        let WireControlMessage::ServerHello {
            v,
            nonce,
            relay_epoch,
        } = hello
        else {
            return Err(ConnectError::RelayProtocol(
                "relay did not send a server hello".to_string(),
            ));
        };
        if v != RELAY_CONTROL_VERSION {
            return Err(ConnectError::RelayProtocol(
                "unsupported relay control version".to_string(),
            ));
        }
        let noise_public_key = self.config.identity.noise_public_key_b64();
        let mailbox_id = derive_relay_mailbox_id(&noise_public_key, &relay_epoch)?;
        let proof_message = relay_host_registration_message(&mailbox_id, &nonce, &noise_public_key);
        let signature = self
            .config
            .identity
            .sign_message(RELAY_HOST_REGISTRATION_DOMAIN, &proof_message);
        let register = WireControlMessage::RegisterHost {
            v: RELAY_CONTROL_VERSION,
            mailbox_id: mailbox_id.clone(),
            noise_public_key,
            signing_public_key: self.config.identity.signing_public_key_b64(),
            signature,
        };
        send_control_message(&mut ws, &register).await?;
        match read_control_message(&mut ws).await? {
            WireControlMessage::RegisterHostAck { accepted: true, .. } => {}
            WireControlMessage::RegisterHostAck { error, .. } => {
                return Err(ConnectError::RelayProtocol(format!(
                    "relay host registration rejected: {}",
                    error.unwrap_or_else(|| "unknown".to_string())
                )));
            }
            _ => {
                return Err(ConnectError::RelayProtocol(
                    "relay sent unexpected control response".to_string(),
                ));
            }
        }
        Ok(RelayHostConnection {
            ws,
            mailbox_id,
            relay_epoch,
            config: self.config.clone(),
        })
    }

    /// Connect and serve until the websocket closes or a protocol/transport error occurs.
    pub async fn run_once(&self) -> ConnectResult<()> {
        self.connect().await?.run().await
    }

    /// Supervise the outbound relay connection with bounded exponential backoff and
    /// jitter. Reconnection never refreshes or weakens device grants; every new socket
    /// performs a fresh mailbox proof and every logical stream performs a fresh Noise
    /// handshake.
    pub async fn run_with_reconnect(
        &self,
        mut shutdown: watch::Receiver<bool>,
    ) -> ConnectResult<()> {
        let mut attempts = 0u32;
        loop {
            if *shutdown.borrow() {
                return Ok(());
            }
            let started = Instant::now();
            let connect_result = tokio::select! {
                biased;
                _ = wait_for_relay_shutdown(&mut shutdown) => return Ok(()),
                res = self.connect() => res,
            };
            if let Ok(connection) = connect_result {
                let _run_result = connection.run_until_shutdown(shutdown.clone()).await;
            }
            if *shutdown.borrow() {
                return Ok(());
            }
            if started.elapsed() >= STABLE_CONNECTION_RESET {
                attempts = 0;
            }
            if let Some(max_attempts) = self.config.max_reconnect_attempts {
                if attempts >= max_attempts {
                    return Err(ConnectError::RelayReconnectExhausted);
                }
            }
            let delay = jittered_reconnect_delay(
                self.config.initial_reconnect_delay,
                self.config.max_reconnect_delay,
                attempts,
            );
            attempts = attempts.saturating_add(1);
            tokio::select! {
                biased;
                _ = wait_for_relay_shutdown(&mut shutdown) => return Ok(()),
                _ = tokio::time::sleep(delay) => {}
            }
        }
    }
}

/// Bounded exponential backoff with ±25% jitter. The cap is applied before jitter and
/// then clamped again so jitter can never exceed the configured maximum.
pub fn jittered_reconnect_delay(initial: Duration, max: Duration, attempt: u32) -> Duration {
    let shift = attempt.min(16);
    let factor = 1u32 << shift;
    let capped = initial.checked_mul(factor).unwrap_or(max).min(max);
    let capped_ms = capped.as_millis() as u64;
    if capped_ms == 0 {
        return capped;
    }
    let min = capped_ms.saturating_mul(3) / 4;
    let spread = capped_ms / 2;
    let jitter = if spread == 0 {
        0
    } else {
        rand::thread_rng().gen_range(0..=spread)
    };
    Duration::from_millis((min + jitter).min(max.as_millis() as u64))
}

/// One live host mailbox websocket registration.
pub struct RelayHostConnection {
    ws: ConnectWebSocket,
    mailbox_id: String,
    relay_epoch: String,
    config: RelayClientConfig,
}

async fn send_relay_frame_or_shutdown(
    outbound: &mpsc::Sender<Message>,
    frame: RelayFrame,
    shutdown: &mut watch::Receiver<bool>,
) -> ConnectResult<bool> {
    let encoded = frame.encode()?;
    tokio::select! {
        biased;
        _ = wait_for_relay_shutdown(shutdown) => Ok(false),
        res = outbound.send(Message::Binary(encoded.into())) => {
            res.map_err(|_| ConnectError::WebSocket("relay writer task closed".to_string()))?;
            Ok(true)
        }
    }
}

async fn run_relay_host_frame_loop<S>(
    mut stream: S,
    outbound_tx: mpsc::Sender<Message>,
    mailbox_id: String,
    config: RelayClientConfig,
    mut shutdown: watch::Receiver<bool>,
) -> (ConnectResult<()>, bool)
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let mut streams: HashMap<
        u64,
        (
            mpsc::UnboundedSender<RelayFrame>,
            tokio::task::JoinHandle<()>,
        ),
    > = HashMap::new();
    let mut result = Ok(());
    let mut shutting_down = false;
    loop {
        let next_message = tokio::select! {
            biased;
            _ = wait_for_relay_shutdown(&mut shutdown) => {
                shutting_down = true;
                // Non-blocking best-effort close enqueue: if the writer is stalled under
                // backpressure with a full bounded channel, proceed directly to aborting
                // streams and closing/aborting the writer within the bounded deadline.
                let _ = outbound_tx.try_send(Message::Close(None));
                break;
            }
            msg = stream.next() => msg,
        };
        let Some(message) = next_message else {
            break;
        };
        streams.retain(|_, (_, task)| !task.is_finished());
        match message {
            Ok(Message::Binary(bytes)) => {
                let frame = match RelayFrame::decode(&bytes) {
                    Ok(frame) => frame,
                    Err(err) => {
                        result = Err(err);
                        break;
                    }
                };
                match frame {
                    RelayFrame::Open {
                        v,
                        mailbox_id: open_mailbox_id,
                        stream_id,
                        client_instance_id,
                        pairing_session_id,
                        max_chunk_bytes,
                    } => {
                        if streams.len() >= config.max_streams {
                            match send_relay_frame_or_shutdown(
                                &outbound_tx,
                                RelayFrame::OpenAck {
                                    stream_id,
                                    accepted: false,
                                    error: Some(RelayErrorCode::RateLimited),
                                },
                                &mut shutdown,
                            )
                            .await
                            {
                                Ok(true) => continue,
                                Ok(false) => {
                                    shutting_down = true;
                                    let _ = outbound_tx.try_send(Message::Close(None));
                                    break;
                                }
                                Err(err) => {
                                    result = Err(err);
                                    break;
                                }
                            }
                        }
                        let (stream_tx, stream_rx) = mpsc::unbounded_channel();
                        let open = OpenStreamMetadata {
                            v,
                            mailbox_id: open_mailbox_id,
                            expected_mailbox_id: mailbox_id.clone(),
                            stream_id,
                            client_instance_id,
                            pairing_session_id,
                            max_chunk_bytes,
                        };
                        let task = tokio::spawn(host_stream_task(
                            config.clone(),
                            open,
                            stream_rx,
                            outbound_tx.clone(),
                        ));
                        streams.insert(stream_id, (stream_tx, task));
                        match send_relay_frame_or_shutdown(
                            &outbound_tx,
                            RelayFrame::OpenAck {
                                stream_id,
                                accepted: true,
                                error: None,
                            },
                            &mut shutdown,
                        )
                        .await
                        {
                            Ok(true) => {}
                            Ok(false) => {
                                shutting_down = true;
                                let _ = outbound_tx.try_send(Message::Close(None));
                                break;
                            }
                            Err(err) => {
                                result = Err(err);
                                break;
                            }
                        }
                    }
                    RelayFrame::Data { stream_id, .. }
                    | RelayFrame::Credit { stream_id, .. }
                    | RelayFrame::Close { stream_id, .. } => {
                        if let Some((tx, _)) = streams.get(&stream_id) {
                            let _ = tx.send(frame);
                        }
                    }
                    RelayFrame::Ping { nonce } => {
                        match send_relay_frame_or_shutdown(
                            &outbound_tx,
                            RelayFrame::Pong { nonce },
                            &mut shutdown,
                        )
                        .await
                        {
                            Ok(true) => {}
                            Ok(false) => {
                                shutting_down = true;
                                let _ = outbound_tx.try_send(Message::Close(None));
                                break;
                            }
                            Err(err) => {
                                result = Err(err);
                                break;
                            }
                        }
                    }
                    RelayFrame::OpenAck { .. } | RelayFrame::Pong { .. } => {}
                }
            }
            Ok(Message::Text(_)) => {
                result = Err(ConnectError::RelayProtocol(
                    "unexpected relay control message after registration".to_string(),
                ));
                break;
            }
            Ok(Message::Close(_)) => break,
            Ok(Message::Ping(_) | Message::Pong(_)) => {}
            Ok(Message::Frame(_)) => {
                result = Err(ConnectError::RelayProtocol(
                    "unexpected raw websocket frame".to_string(),
                ));
                break;
            }
            Err(err) => {
                result = Err(ConnectError::WebSocket(err.to_string()));
                break;
            }
        }
    }

    // Close stream receivers first so in-flight stream tasks (including pre-auth Noise
    // handshakes) wake up and settle their bounded attempt accounting gracefully before
    // any straggler task is aborted.
    let mut pending_tasks = Vec::with_capacity(streams.len());
    for (_, (tx, task)) in streams.drain() {
        drop(tx);
        pending_tasks.push(task);
    }
    if !pending_tasks.is_empty() {
        let _ = tokio::time::timeout(
            Duration::from_millis(250),
            futures_util::future::join_all(pending_tasks.iter_mut()),
        )
        .await;
        for task in pending_tasks {
            task.abort();
        }
    }
    drop(outbound_tx);
    (result, shutting_down)
}

impl RelayHostConnection {
    pub fn mailbox_id(&self) -> &str {
        &self.mailbox_id
    }

    pub fn relay_epoch(&self) -> &str {
        &self.relay_epoch
    }

    pub async fn run(self) -> ConnectResult<()> {
        let (_tx, rx) = watch::channel(false);
        self.run_until_shutdown(rx).await
    }

    pub async fn run_until_shutdown(self, shutdown: watch::Receiver<bool>) -> ConnectResult<()> {
        let (sink, stream) = self.ws.split();
        let (outbound_tx, mut outbound_rx) = mpsc::channel::<Message>(256);
        let mut writer = tokio::spawn(async move {
            let mut sink = sink;
            while let Some(message) = outbound_rx.recv().await {
                if sink.send(message).await.is_err() {
                    break;
                }
            }
            let _ = sink.close().await;
        });

        let (result, shutting_down) =
            run_relay_host_frame_loop(stream, outbound_tx, self.mailbox_id, self.config, shutdown)
                .await;

        if shutting_down {
            if tokio::time::timeout(Duration::from_millis(250), &mut writer)
                .await
                .is_err()
            {
                writer.abort();
            }
        } else {
            writer.abort();
        }
        result
    }
}

#[derive(Clone, Debug)]
struct OpenStreamMetadata {
    v: u8,
    mailbox_id: String,
    expected_mailbox_id: String,
    stream_id: u64,
    client_instance_id: String,
    pairing_session_id: Option<String>,
    max_chunk_bytes: u32,
}

struct HostStreamIo {
    rx: mpsc::UnboundedReceiver<RelayFrame>,
    outbound: mpsc::Sender<Message>,
    stream_id: u64,
    outbound_credit: u32,
}

struct PreAuthAttemptGuard {
    pairing_engine: Arc<PairingEngine>,
    pairing_actors: Arc<PairingActorRegistry>,
    session_id: String,
    session_generation: Option<u64>,
    correlation_id: String,
    armed: bool,
}

impl PreAuthAttemptGuard {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PreAuthAttemptGuard {
    fn drop(&mut self) {
        if self.armed {
            // An armed pre-auth task that is dropped/aborted mid-handshake (or even right as
            // `begin_pre_auth_attempt` replies) must still consume one attempt synchronously
            // in memory and asynchronously persist durable attempt accounting so websocket
            // drops/aborts can never leak a slot or reset the five-attempt cap.
            if let Some((attempt_count, generation)) = self.pairing_engine.abort_pre_auth_attempt(
                &self.session_id,
                self.session_generation,
                &self.correlation_id,
            ) {
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    let actors = Arc::clone(&self.pairing_actors);
                    let session_id = self.session_id.clone();
                    let correlation_id = self.correlation_id.clone();
                    handle.spawn(async move {
                        let _ = actors
                            .sync_aborted_pre_auth_attempt(
                                &session_id,
                                PairingCommandHeader::new(generation, &correlation_id),
                                attempt_count,
                            )
                            .await;
                    });
                }
            }
        }
    }
}

impl HostStreamIo {
    async fn send_frame(&self, frame: RelayFrame) -> ConnectResult<()> {
        send_relay_frame(&self.outbound, frame).await
    }

    async fn send_data(&mut self, payload: Vec<u8>) -> ConnectResult<()> {
        let len = payload.len() as u32;
        if len > self.outbound_credit {
            return Err(ConnectError::RelayProtocol(
                "relay stream flow-control credit exhausted".to_string(),
            ));
        }
        self.outbound_credit -= len;
        self.send_frame(RelayFrame::Data {
            stream_id: self.stream_id,
            payload: payload.into(),
        })
        .await
    }

    async fn recv_handshake_data(&mut self) -> ConnectResult<Bytes> {
        tokio::time::timeout(RELAY_CONTROL_TIMEOUT, self.recv_data())
            .await
            .map_err(|_| ConnectError::RelayProtocol("pairing handshake timeout".to_string()))?
    }

    async fn wait_for_stream_close(&mut self) -> ConnectResult<()> {
        loop {
            let Some(frame) = self.rx.recv().await else {
                return Err(ConnectError::RelayProtocol(
                    "relay stream closed by websocket supervisor".to_string(),
                ));
            };
            match frame {
                RelayFrame::Credit { stream_id, bytes } if stream_id == self.stream_id => {
                    self.outbound_credit = self
                        .outbound_credit
                        .saturating_add(bytes)
                        .min(MAX_RELAY_FRAME_BYTES as u32);
                }
                RelayFrame::Close { .. } => {
                    return Err(ConnectError::RemoteStreamClosed);
                }
                _ => {
                    return Err(ConnectError::RelayProtocol(
                        "unexpected frame while awaiting pairing approval".to_string(),
                    ));
                }
            }
        }
    }

    async fn recv_data(&mut self) -> ConnectResult<Bytes> {
        loop {
            let Some(frame) = self.rx.recv().await else {
                return Err(ConnectError::RelayProtocol(
                    "relay stream closed by websocket supervisor".to_string(),
                ));
            };
            match frame {
                RelayFrame::Data { stream_id, payload } if stream_id == self.stream_id => {
                    let credit = payload.len() as u32;
                    if credit > 0 {
                        // Replenish exactly what we consumed. Credit frames are relay control
                        // metadata only and contain no application bytes.
                        let _ = self
                            .send_frame(RelayFrame::Credit {
                                stream_id,
                                bytes: credit,
                            })
                            .await;
                    }
                    return Ok(payload);
                }
                RelayFrame::Credit { stream_id, bytes } if stream_id == self.stream_id => {
                    self.outbound_credit = self
                        .outbound_credit
                        .saturating_add(bytes)
                        .min(MAX_RELAY_FRAME_BYTES as u32);
                }
                RelayFrame::Close { .. } => {
                    return Err(ConnectError::RemoteStreamClosed);
                }
                _ => {
                    return Err(ConnectError::RelayProtocol(
                        "unexpected frame inside logical relay stream".to_string(),
                    ));
                }
            }
        }
    }
}

async fn host_stream_task(
    config: RelayClientConfig,
    open: OpenStreamMetadata,
    rx: mpsc::UnboundedReceiver<RelayFrame>,
    outbound: mpsc::Sender<Message>,
) {
    let mut io = HostStreamIo {
        rx,
        outbound,
        stream_id: open.stream_id,
        outbound_credit: open.max_chunk_bytes,
    };
    if let Err(err) = host_stream_task_inner(&config, &open, &mut io).await {
        if matches!(err, ConnectError::RemoteStreamClosed) {
            return;
        }
        tracing::warn!(stream_id = open.stream_id, error = %err, "relay stream authentication or RPC loop failed");
        let _ = io
            .send_frame(RelayFrame::Close {
                stream_id: open.stream_id,
                reason: RelayCloseReason::ProtocolError,
            })
            .await;
    }
}

async fn host_stream_task_inner(
    config: &RelayClientConfig,
    open: &OpenStreamMetadata,
    io: &mut HostStreamIo,
) -> ConnectResult<()> {
    if open.v != RELAY_FRAME_VERSION
        || open.max_chunk_bytes == 0
        || open.max_chunk_bytes > DEFAULT_MAX_CHUNK_BYTES
        || open.mailbox_id != open.expected_mailbox_id
    {
        return Err(ConnectError::RelayProtocol(
            "invalid relay stream open parameters".to_string(),
        ));
    }
    config.pairing_engine.purge_expired();
    let pairing_actors = config.pairing_actors.clone().unwrap_or_else(|| {
        Arc::new(PairingActorRegistry::new(
            Arc::clone(&config.pairing_engine),
            config.repository.clone(),
        ))
    });
    let stream_correlation_id = new_pairing_correlation_id("relay");
    let (pairing_session_id, pairing_psk, stream_generation, mut pre_auth_guard) =
        if let Some(session_id) = &open.pairing_session_id {
            // Arm the guard BEFORE awaiting `begin_pre_auth_attempt` so even if this stream
            // task is aborted right as the actor replies with a reservation, `Drop` settles
            // the reservation synchronously without leaking an in-flight slot.
            let mut guard = PreAuthAttemptGuard {
                pairing_engine: Arc::clone(&config.pairing_engine),
                pairing_actors: Arc::clone(&pairing_actors),
                session_id: session_id.clone(),
                session_generation: None,
                correlation_id: stream_correlation_id.clone(),
                armed: true,
            };
            let attempt = match pairing_actors
                .begin_pre_auth_attempt(
                    session_id,
                    PairingCommandHeader::current(&stream_correlation_id),
                )
                .await
            {
                Ok(attempt) => attempt,
                Err(err) => {
                    guard.disarm();
                    return Err(err);
                }
            };
            let reservation = match attempt {
                PairingActorOutcome::Applied(res) => res,
                PairingActorOutcome::StaleGeneration {
                    expected_generation,
                    current_generation,
                } => {
                    guard.disarm();
                    return Err(ConnectError::PairingStaleGeneration {
                        expected_generation,
                        current_generation,
                    });
                }
                PairingActorOutcome::StaleCorrelation { .. }
                | PairingActorOutcome::AlreadyCommitted { .. }
                | PairingActorOutcome::AlreadyTerminal { .. } => {
                    guard.disarm();
                    return Err(ConnectError::PairingConsumed);
                }
            };
            guard.session_generation = Some(reservation.session_generation);
            (
                Some(session_id.clone()),
                Some(reservation.psk),
                Some(reservation.session_generation),
                Some(guard),
            )
        } else {
            (None, None, None, None)
        };
    let resume_psk = paired_device_resume_psk();
    let psk: &[u8; 32] = pairing_psk
        .as_ref()
        .map(|psk| psk.as_bytes())
        .unwrap_or(&resume_psk);
    let purpose = if pairing_session_id.is_some() {
        PAIRING_NOISE_PURPOSE
    } else {
        PAIRED_DEVICE_NOISE_PURPOSE
    };
    let prologue = connect_prologue(&config.environment_id, purpose);

    let pre_auth_result = async {
        let mut responder = NoiseHandshake::new_responder(&config.identity, psk, &prologue)?;
        let m1 = io.recv_handshake_data().await?;
        responder.read_message(&m1)?;
        let m2 = responder.write_message(&[])?;
        io.send_data(m2).await?;
        let m3 = io.recv_handshake_data().await?;
        let client_hello_bytes = responder.read_message(&m3)?;
        if !responder.is_finished() {
            return Err(ConnectError::HandshakeIncomplete);
        }
        let transcript_hash = responder.transcript_hash();
        let sas = crate::noise::sas_from_transcript_hash(&transcript_hash);
        let transport = responder.into_transport()?;
        let remote_static = *transport.remote_static_key();
        let client_hello: SecureClientHelloV1 = serde_json::from_slice(&client_hello_bytes)?;

        if let Some(expected_session_id) = &pairing_session_id {
            let SecureClientHelloV1::Pairing {
                hello: pairing_hello,
            } = &client_hello
            else {
                return Err(ConnectError::RelayProtocol(
                    "client hello type does not match stream authentication mode".to_string(),
                ));
            };
            if pairing_hello.v != 1 || &pairing_hello.pairing_session_id != expected_session_id {
                return Err(ConnectError::RelayProtocol(
                    "pairing hello does not match relayed pairing session".to_string(),
                ));
            }
            let remote_noise_key = decode_fixed_public_key(&pairing_hello.device.noise_public_key)?;
            decode_fixed_public_key(&pairing_hello.device.signing_public_key)?;
            let proof_message = device_pairing_proof_message(
                &pairing_hello.pairing_session_id,
                &pairing_hello.device.noise_public_key,
                &pairing_hello.device.signing_public_key,
                &pairing_hello.client_nonce,
            );
            verify_signed_message(
                &pairing_hello.device.signing_public_key,
                DEVICE_PAIRING_PROOF_DOMAIN,
                &proof_message,
                &pairing_hello.device_proof_signature,
            )?;
            if remote_noise_key != remote_static {
                return Err(ConnectError::DeviceKeyMismatch);
            }
        }

        Ok((client_hello, transport, remote_static, transcript_hash, sas))
    }
    .await;

    let (client_hello, mut transport, remote_static, transcript_hash, sas) = match pre_auth_result {
        Ok(ok) => ok,
        Err(err) => {
            if let (Some(sid), Some(gen)) = (&pairing_session_id, stream_generation) {
                // Pre-authentication closes or Noise/identity failures count only toward the
                // bounded failed scan-attempt cap and never emit a terminal `"disconnected"` outcome.
                // Keep `pre_auth_guard` armed across this await: `in_flight_pre_auth_ids` is
                // keyed by `stream_correlation_id`, so normal settlement is exact-once and an
                // abort during the await still settles synchronously via `Drop`.
                let _ = pairing_actors
                    .record_failed_scan_attempt(
                        sid,
                        PairingCommandHeader::new(gen, &stream_correlation_id),
                    )
                    .await;
            }
            if let Some(mut guard) = pre_auth_guard.take() {
                guard.disarm();
            }
            return Err(err);
        }
    };

    if let (Some(sid), Some(gen)) = (&pairing_session_id, stream_generation) {
        let auth_outcome = pairing_actors
            .mark_pairing_attempt_authenticated(
                sid,
                PairingCommandHeader::new(gen, &stream_correlation_id),
            )
            .await;
        if let Some(mut guard) = pre_auth_guard.take() {
            guard.disarm();
        }
        match auth_outcome? {
            PairingActorOutcome::Applied(_) => {}
            PairingActorOutcome::StaleGeneration {
                expected_generation,
                current_generation,
            } => {
                return Err(ConnectError::PairingStaleGeneration {
                    expected_generation,
                    current_generation,
                });
            }
            PairingActorOutcome::StaleCorrelation { .. }
            | PairingActorOutcome::AlreadyCommitted { .. }
            | PairingActorOutcome::AlreadyTerminal { .. } => {
                return Err(ConnectError::PairingConsumed);
            }
        }
    }

    let mut authenticated = match (pairing_session_id, client_hello) {
        (
            Some(expected_session_id),
            SecureClientHelloV1::Pairing {
                hello: pairing_hello,
            },
        ) => {
            if pairing_hello.v != 1 || pairing_hello.pairing_session_id != expected_session_id {
                return Err(ConnectError::RelayProtocol(
                    "pairing hello does not match relayed pairing session".to_string(),
                ));
            }
            authenticate_pairing_device(
                config,
                &pairing_actors,
                io,
                open,
                pairing_hello,
                stream_generation.unwrap_or(1),
                &stream_correlation_id,
                remote_static,
                transcript_hash,
                sas.clone(),
                &mut transport,
            )
            .await?
        }
        (None, SecureClientHelloV1::Reconnect { hello }) => {
            authenticate_reconnecting_device(
                config,
                &pairing_actors,
                hello,
                remote_static,
                transcript_hash,
                &mut transport,
            )
            .await?
        }
        _ => {
            return Err(ConnectError::RelayProtocol(
                "client hello type does not match stream authentication mode".to_string(),
            ));
        }
    };

    let host_hello = SecureHostHelloV1 {
        v: 1,
        environment_id: config.environment_id.clone(),
        environment_label: config.environment_label.clone(),
        environment_noise_public_key: config.identity.noise_public_key_b64(),
        sas,
        accepted: true,
        error: None,
        device_grant: authenticated.enrollment_grant,
        pairing_session_id: authenticated
            .pairing_ack_context
            .as_ref()
            .map(|(sid, _)| sid.clone()),
        enrollment_generation: authenticated
            .pairing_ack_context
            .as_ref()
            .map(|(_, gen)| *gen),
    };
    let host_hello_bytes = serde_json::to_vec(&host_hello)?;
    let encrypted = transport.encrypt(&host_hello_bytes)?;
    io.send_data(encrypted).await?;
    if let Some(mut guard) = authenticated.enrollment_outcome_guard.take() {
        if let Err(error) = (guard.outcome)(PairingEnrollmentOutcome {
            session_id: guard.session_id.clone(),
            attempt_id: guard.attempt_id.clone(),
            enrolled: true,
            item: authenticated.enrollment_outcome_item.take(),
        })
        .await
        {
            tracing::warn!(error = %error, "pairing enrollment outcome could not be reported");
        }
        guard.disarm();
    }

    if let Some((ack_session_id, ack_generation)) = authenticated.pairing_ack_context.take() {
        let encrypted_ack = match io.recv_data().await {
            Ok(bytes) => bytes,
            // Disconnect after `SecureHostHelloV1` leaves the durable SQLite state at
            // `enrollment_committed` recovery floor so the device can reconnect directly.
            Err(ConnectError::RemoteStreamClosed) => return Ok(()),
            Err(err) => return Err(err),
        };
        let ack_bytes = transport.decrypt(&encrypted_ack)?;
        let ack: DevicePairingAckV1 = serde_json::from_slice(&ack_bytes).map_err(|_| {
            ConnectError::DeviceAcknowledgementFailed(
                "invalid device acknowledgement payload".to_string(),
            )
        })?;
        let ack_outcome = pairing_actors
            .acknowledge_device(
                &ack_session_id,
                PairingCommandHeader::new(ack_generation, format!("{stream_correlation_id}-ack")),
                ack,
            )
            .await?;
        let ack_verified = match ack_outcome {
            PairingActorOutcome::Applied(res) => res,
            _ => {
                return Err(ConnectError::DeviceAcknowledgementFailed(
                    "pairing actor rejected device acknowledgement".to_string(),
                ));
            }
        };
        let confirm = SecureHostAckConfirmV1 {
            v: 1,
            pairing_session_id: ack_verified.pairing_session_id,
            enrollment_generation: ack_verified.session_generation,
            accepted: true,
            post_commit_stage: ack_verified.post_commit_stage.as_str().to_string(),
            acknowledged_at: ack_verified.acknowledged_at.to_rfc3339(),
        };
        let confirm_bytes = serde_json::to_vec(&confirm)?;
        let encrypted_confirm = transport.encrypt(&confirm_bytes)?;
        io.send_data(encrypted_confirm).await?;
    }

    loop {
        let ciphertext = io.recv_data().await?;
        if ciphertext.len() > MAX_RPC_APPLICATION_BYTES + 32 {
            return Err(ConnectError::RelayProtocol(
                "encrypted RPC frame exceeds application limit".to_string(),
            ));
        }
        let plaintext = transport.decrypt(&ciphertext)?;
        if plaintext.len() > MAX_RPC_APPLICATION_BYTES {
            return Err(ConnectError::RelayProtocol(
                "RPC plaintext exceeds application limit".to_string(),
            ));
        }
        // Authentication is not a one-time bypass: revocation or expiry must terminate
        // application authority even when the Noise session itself remains mathematically
        // valid. The durable device row is checked before every application dispatch.
        let device = config
            .repository
            .device_by_id(&authenticated.device_id)
            .await
            .map_err(|_| ConnectError::RemoteDeviceRejected)?;
        if device.trust_state != "trusted"
            || device.revoked_at.is_some()
            || device
                .expires_at
                .map(|expires| expires <= Utc::now())
                .unwrap_or(false)
        {
            return Err(ConnectError::RemoteDeviceRejected);
        }
        let response = (config.rpc_handler)(authenticated.device_id.clone(), plaintext).await?;
        if response.len() > MAX_RPC_APPLICATION_BYTES {
            return Err(ConnectError::RelayProtocol(
                "RPC response exceeds application limit".to_string(),
            ));
        }
        let encrypted_response = transport.encrypt(&response)?;
        io.send_data(encrypted_response).await?;
    }
}

struct AuthenticatedDevice {
    device_id: String,
    enrollment_grant: Option<DeviceGrantV1>,
    enrollment_outcome_guard: Option<EnrollmentOutcomeDropGuard>,
    enrollment_outcome_item: Option<opensui_protocol::AttentionItem>,
    pairing_ack_context: Option<(String, u64)>,
}

#[allow(clippy::too_many_arguments)]
async fn authenticate_pairing_device(
    config: &RelayClientConfig,
    pairing_actors: &PairingActorRegistry,
    io: &mut HostStreamIo,
    open: &OpenStreamMetadata,
    hello: ProvenPairingClientHelloV1,
    stream_generation: u64,
    stream_correlation_id: &str,
    remote_static: [u8; 32],
    transcript_hash: [u8; 32],
    sas: String,
    transport: &mut NoiseTransport,
) -> ConnectResult<AuthenticatedDevice> {
    let remote_noise_key = decode_fixed_public_key(&hello.device.noise_public_key)?;
    decode_fixed_public_key(&hello.device.signing_public_key)?;
    let proof_message = device_pairing_proof_message(
        &hello.pairing_session_id,
        &hello.device.noise_public_key,
        &hello.device.signing_public_key,
        &hello.client_nonce,
    );
    verify_signed_message(
        &hello.device.signing_public_key,
        DEVICE_PAIRING_PROOF_DOMAIN,
        &proof_message,
        &hello.device_proof_signature,
    )?;
    if remote_noise_key != remote_static {
        return Err(ConnectError::DeviceKeyMismatch);
    }
    let approval = {
        let mut approver_fut = (config.pairing_approver)(RemotePairingApprovalRequest {
            pairing_session_id: hello.pairing_session_id.clone(),
            environment_id: config.environment_id.clone(),
            client_instance_id: open.client_instance_id.clone(),
            device: hello.device.clone(),
            requested_scopes: hello.requested_scopes.clone(),
            sas: sas.clone(),
            transcript_hash,
        });
        tokio::select! {
            biased;
            res = &mut approver_fut => res?,
            close_res = io.wait_for_stream_close() => {
                if matches!(close_res, Err(ConnectError::RemoteStreamClosed)) {
                    let _ = pairing_actors
                        .record_disconnect(
                            &hello.pairing_session_id,
                            PairingCommandHeader::new(stream_generation, stream_correlation_id),
                            None,
                            Some("the phone disconnected before pairing finished"),
                        )
                        .await;
                }
                return Err(close_res.err().unwrap_or(ConnectError::RemoteStreamClosed));
            }
        }
    };
    if !approval.approved {
        return Err(ConnectError::RemoteDeviceRejected);
    }
    let pairing_session_id_for_outcome = hello.pairing_session_id.clone();
    let pairing_attempt_id_for_outcome = approval.attempt_id.clone();
    let outcome_drop_guard =
        config
            .pairing_enrollment_outcome
            .as_ref()
            .map(|outcome| EnrollmentOutcomeDropGuard {
                outcome: Arc::clone(outcome),
                session_id: pairing_session_id_for_outcome.clone(),
                attempt_id: pairing_attempt_id_for_outcome.clone(),
                armed: true,
            });
    transport.verify_remote_fingerprint(&canonical_key_fingerprint("dev", &remote_noise_key))?;
    let host_approved_sas = transport.sas();
    if host_approved_sas != sas {
        return Err(ConnectError::PairingSasMismatch);
    }
    let connect_session = NewConnectSession {
        device_id: hello.device.device_id.clone(),
        environment_id: config.environment_id.clone(),
        noise_session_id: format!("noise_{}", Uuid::new_v4().simple()),
        transcript_hash: encode_b64u(&transcript_hash),
        route_kind: "relay-ws".to_string(),
        remote_addr_hash: None,
        protocol_version: CONNECT_PROTOCOL_VERSION,
        expires_at: None,
    };
    let commit_outcome = pairing_actors
        .commit_remote_enrollment(
            &pairing_session_id_for_outcome,
            PairingCommandHeader::new(stream_generation, stream_correlation_id),
            config.identity.clone(),
            RemoteNoiseEnrollmentInput {
                pairing_session_id: hello.pairing_session_id,
                environment_id: config.environment_id.clone(),
                device: hello.device,
                requested_scopes: hello.requested_scopes,
                parent_scopes: config.parent_scopes.clone(),
                transcript_hash,
                handshake_sas: sas,
                host_approved_sas,
                device_expires_at: None,
            },
            connect_session,
            pairing_attempt_id_for_outcome,
        )
        .await?;
    let committed = match commit_outcome {
        PairingActorOutcome::Applied(res) => res,
        PairingActorOutcome::StaleGeneration {
            expected_generation,
            current_generation,
        } => {
            return Err(ConnectError::PairingStaleGeneration {
                expected_generation,
                current_generation,
            });
        }
        PairingActorOutcome::StaleCorrelation { .. }
        | PairingActorOutcome::AlreadyCommitted { .. }
        | PairingActorOutcome::AlreadyTerminal { .. } => {
            return Err(ConnectError::PairingConsumed);
        }
    };
    Ok(AuthenticatedDevice {
        device_id: committed.persisted.device.id,
        enrollment_grant: Some(committed.enrollment.grant),
        enrollment_outcome_guard: outcome_drop_guard,
        enrollment_outcome_item: committed.persisted.outcome_item,
        pairing_ack_context: Some((
            pairing_session_id_for_outcome,
            committed.persisted.session_generation,
        )),
    })
}

async fn authenticate_reconnecting_device(
    config: &RelayClientConfig,
    pairing_actors: &PairingActorRegistry,
    hello: ReconnectClientHelloV1,
    remote_static: [u8; 32],
    transcript_hash: [u8; 32],
    transport: &mut NoiseTransport,
) -> ConnectResult<AuthenticatedDevice> {
    if hello.v != 1 || hello.device_id.trim().is_empty() {
        return Err(ConnectError::RelayProtocol(
            "invalid reconnect client hello".to_string(),
        ));
    }
    hello.grant.verify_strict(
        &config.identity.signing_public_key_b64(),
        &config.parent_scopes,
        Utc::now(),
    )?;
    if hello.grant.environment_id != config.environment_id
        || hello.grant.device_id != hello.device_id
    {
        return Err(ConnectError::RemoteDeviceRejected);
    }
    let remote_fingerprint = canonical_key_fingerprint("dev", &remote_static);
    if !fingerprints_match(&hello.grant.noise_key_fingerprint, &remote_static)?
        || remote_fingerprint != hello.grant.noise_key_fingerprint
    {
        return Err(ConnectError::DeviceKeyMismatch);
    }
    let Some(device) = config
        .repository
        .device_by_fingerprint(&hello.grant.noise_key_fingerprint)
        .await?
    else {
        return Err(ConnectError::RemoteDeviceRejected);
    };
    if device.id != hello.device_id
        || device.trust_state != "trusted"
        || device.revoked_at.is_some()
        || device
            .expires_at
            .map(|expires| expires <= Utc::now())
            .unwrap_or(false)
    {
        return Err(ConnectError::RemoteDeviceRejected);
    }
    let stored_noise_key = decode_fixed_public_key(&device.noise_public_key)?;
    if stored_noise_key != remote_static
        || device.signing_key_fingerprint != hello.grant.signing_key_fingerprint
    {
        return Err(ConnectError::DeviceKeyMismatch);
    }
    // The signed grant is a capability artifact, but the host's current device row is
    // the narrower live authority. If scopes were subsequently reduced, an old broader
    // grant must not resurrect them.
    ensure_scope_narrowing(&device.scopes, &hello.grant.scopes)?;
    transport.verify_remote_fingerprint(&device.key_fingerprint)?;
    let connect_session_id =
        insert_connect_session(&config.repository, &device, &encode_b64u(&transcript_hash)).await?;
    if let Some(pairing_sid) = device.pairing_session_id.as_deref() {
        let ready_res = pairing_actors
            .mark_ready(
                pairing_sid,
                PairingCommandHeader::new(
                    device.pairing_generation.unwrap_or(1),
                    new_pairing_correlation_id("reconnect"),
                ),
                &device.id,
                &connect_session_id,
            )
            .await?;
        if let PairingActorOutcome::StaleGeneration {
            expected_generation,
            current_generation,
        } = ready_res
        {
            return Err(ConnectError::PairingStaleGeneration {
                expected_generation,
                current_generation,
            });
        }
    }
    Ok(AuthenticatedDevice {
        device_id: device.id,
        enrollment_grant: None,
        enrollment_outcome_guard: None,
        enrollment_outcome_item: None,
        pairing_ack_context: None,
    })
}

async fn insert_connect_session(
    repository: &ConnectRepository,
    device: &ConnectDeviceRecord,
    transcript_hash_b64: &str,
) -> ConnectResult<String> {
    repository
        .insert_connect_session(NewConnectSession {
            device_id: device.id.clone(),
            environment_id: device.environment_id.clone(),
            noise_session_id: format!("noise_{}", Uuid::new_v4().simple()),
            transcript_hash: transcript_hash_b64.to_string(),
            route_kind: "relay-ws".to_string(),
            remote_addr_hash: None,
            protocol_version: CONNECT_PROTOCOL_VERSION,
            expires_at: None,
        })
        .await
}

fn decode_fixed_public_key(value: &str) -> ConnectResult<[u8; 32]> {
    let bytes = decode_b64u(value)?;
    <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| ConnectError::InvalidKeyMaterial)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum WireControlMessage {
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

async fn send_control_message(
    ws: &mut ConnectWebSocket,
    control: &WireControlMessage,
) -> ConnectResult<()> {
    let text = serde_json::to_string(control)?;
    ws.send(Message::Text(text.into()))
        .await
        .map_err(|err| ConnectError::WebSocket(err.to_string()))
}

async fn read_control_message(ws: &mut ConnectWebSocket) -> ConnectResult<WireControlMessage> {
    loop {
        let message = tokio::time::timeout(RELAY_CONTROL_TIMEOUT, ws.next())
            .await
            .map_err(|_| ConnectError::RelayProtocol("relay control timeout".to_string()))?
            .ok_or_else(|| ConnectError::RelayProtocol("relay websocket closed".to_string()))?
            .map_err(|err| ConnectError::WebSocket(err.to_string()))?;
        match message {
            Message::Text(text) => {
                return serde_json::from_str(&text).map_err(|_| {
                    ConnectError::RelayProtocol("malformed relay control message".to_string())
                });
            }
            Message::Ping(_) | Message::Pong(_) => continue,
            _ => {
                return Err(ConnectError::RelayProtocol(
                    "unexpected websocket message during relay registration".to_string(),
                ));
            }
        }
    }
}

async fn send_relay_frame(
    outbound: &mpsc::Sender<Message>,
    frame: RelayFrame,
) -> ConnectResult<()> {
    let encoded = frame.encode()?;
    outbound
        .send(Message::Binary(encoded.into()))
        .await
        .map_err(|_| ConnectError::RelayProtocol("relay websocket writer closed".to_string()))
}

/// Pairing session plus the exact outbound relay frame bytes used for test-only
/// zero-knowledge verification. The byte vectors are outer binary relay frames; their
/// Noise payloads must be ciphertext, never application plaintext.
pub struct RelayPairingExchange {
    pub session: RelayPeerSession,
    pub outbound_handshake_relay_frame_bytes: Vec<Vec<u8>>,
}

/// Companion/mobile-side relay client. It opens logical streams through the same
/// zero-knowledge relay and performs the initiator side of the real Noise_XXpsk3
/// handshake for either initial pairing or signed-grant reconnect.
pub struct RelayPeerClient {
    relay_url: String,
    client_instance_id: String,
    identity: IdentityKeypair,
}

impl RelayPeerClient {
    pub fn new(
        relay_url: impl Into<String>,
        client_instance_id: impl Into<String>,
        identity: IdentityKeypair,
    ) -> ConnectResult<Self> {
        let relay_url = relay_url.into();
        validate_relay_url(&relay_url)?;
        let client_instance_id = client_instance_id.into();
        if client_instance_id.trim().is_empty() || client_instance_id.len() > 256 {
            return Err(ConnectError::InvalidInput(
                "client instance id must be 1..256 characters".to_string(),
            ));
        }
        Ok(Self {
            relay_url,
            client_instance_id,
            identity,
        })
    }

    /// Complete initial remote pairing through the relay using a scanned QR offer. The
    /// offer must carry the non-secret environment Noise public key (`npub`) so the
    /// client can derive the relay mailbox without trusting an unauthenticated lookup.
    pub async fn pair_with_offer(
        &self,
        offer: &ScannedPairingOffer,
        device: DeviceIdentityV1,
        requested_scopes: Vec<String>,
        capabilities: Vec<String>,
    ) -> ConnectResult<RelayPeerSession> {
        Ok(self
            .pair_with_offer_observed(offer, device, requested_scopes, capabilities)
            .await?
            .session)
    }

    /// Pairing variant that also returns exact outbound relay frame bytes for integration
    /// tests which prove the relay never sees pairing metadata or application plaintext.
    /// Production callers should use `pair_with_offer`.
    pub async fn pair_with_offer_observed(
        &self,
        offer: &ScannedPairingOffer,
        device: DeviceIdentityV1,
        requested_scopes: Vec<String>,
        capabilities: Vec<String>,
    ) -> ConnectResult<RelayPairingExchange> {
        self.pair_with_offer_inner(offer, device, requested_scopes, capabilities, true)
            .await
    }

    /// Pairing helper that stops cleanly right after receiving `SecureHostHelloV1` without
    /// sending `DevicePairingAckV1`, modeling a client drop/crash at the `enrollment_committed`
    /// recovery floor before cryptographic acknowledgement completes.
    pub async fn pair_with_offer_without_ack(
        &self,
        offer: &ScannedPairingOffer,
        device: DeviceIdentityV1,
        requested_scopes: Vec<String>,
        capabilities: Vec<String>,
    ) -> ConnectResult<RelayPairingExchange> {
        self.pair_with_offer_inner(offer, device, requested_scopes, capabilities, false)
            .await
    }

    async fn pair_with_offer_inner(
        &self,
        offer: &ScannedPairingOffer,
        device: DeviceIdentityV1,
        requested_scopes: Vec<String>,
        capabilities: Vec<String>,
        send_ack: bool,
    ) -> ConnectResult<RelayPairingExchange> {
        if offer.expires_at <= Utc::now() {
            return Err(ConnectError::PairingExpired);
        }
        if device.noise_public_key != self.identity.noise_public_key_b64()
            || device.signing_public_key != self.identity.signing_public_key_b64()
        {
            return Err(ConnectError::DeviceKeyMismatch);
        }
        let environment_noise_public_key =
            offer.environment_noise_public_key.clone().ok_or_else(|| {
                ConnectError::InvalidInput(
                    "pairing offer is missing environment Noise public key".to_string(),
                )
            })?;
        let mut wire = self
            .open_stream(
                &environment_noise_public_key,
                Some(offer.session_id.clone()),
            )
            .await?;
        let prologue = connect_prologue(&offer.environment_id, PAIRING_NOISE_PURPOSE);
        let mut handshake =
            NoiseHandshake::new_initiator(&self.identity, offer.psk.as_bytes(), &prologue)?;
        let m1 = handshake.write_message(&[])?;
        let m1_frame_bytes = wire.send_data(m1).await?;
        let m2 = wire.recv_data().await?;
        handshake.read_message(&m2)?;
        let client_nonce = Uuid::new_v4().to_string();
        let proof_message = device_pairing_proof_message(
            &offer.session_id,
            &device.noise_public_key,
            &device.signing_public_key,
            &client_nonce,
        );
        let device_proof_signature = self
            .identity
            .sign_message(DEVICE_PAIRING_PROOF_DOMAIN, &proof_message);
        let device_id = device.device_id.clone();
        let hello = ProvenPairingClientHelloV1 {
            v: 1,
            pairing_session_id: offer.session_id.clone(),
            device,
            requested_scopes,
            client_nonce,
            capabilities,
            device_proof_signature,
        };
        let payload = serde_json::to_vec(&SecureClientHelloV1::Pairing { hello })?;
        let m3 = handshake.write_message(&payload)?;
        let m3_frame_bytes = wire.send_data(m3).await?;
        if !handshake.is_finished() {
            return Err(ConnectError::HandshakeIncomplete);
        }
        let mut transport = handshake.into_transport()?;
        transport.verify_remote_fingerprint(&offer.environment_noise_fingerprint)?;
        let pairing_ack_ctx = if send_ack {
            Some((
                &self.identity,
                device_id.as_str(),
                offer.session_id.as_str(),
            ))
        } else {
            None
        };
        let session = finish_peer_handshake(
            wire,
            transport,
            &offer.environment_id,
            true,
            pairing_ack_ctx,
        )
        .await?;
        Ok(RelayPairingExchange {
            session,
            outbound_handshake_relay_frame_bytes: vec![m1_frame_bytes, m3_frame_bytes],
        })
    }

    /// Reconnect an already paired device using its real static X25519 key and signed
    /// non-widening grant. The host checks the current device table on every reconnect,
    /// so revoked devices fail before any application plaintext is accepted.
    pub async fn connect_paired_device(
        &self,
        environment_id: &str,
        environment_noise_public_key: &str,
        environment_noise_fingerprint: &str,
        grant: DeviceGrantV1,
        capabilities: Vec<String>,
    ) -> ConnectResult<RelayPeerSession> {
        let mut wire = self.open_stream(environment_noise_public_key, None).await?;
        let prologue = connect_prologue(environment_id, PAIRED_DEVICE_NOISE_PURPOSE);
        let psk = paired_device_resume_psk();
        let mut handshake = NoiseHandshake::new_initiator(&self.identity, &psk, &prologue)?;
        let m1 = handshake.write_message(&[])?;
        wire.send_data(m1).await?;
        let m2 = wire.recv_data().await?;
        handshake.read_message(&m2)?;
        let hello = ReconnectClientHelloV1 {
            v: 1,
            device_id: grant.device_id.clone(),
            grant,
            client_nonce: Uuid::new_v4().to_string(),
            capabilities,
        };
        let payload = serde_json::to_vec(&SecureClientHelloV1::Reconnect { hello })?;
        let m3 = handshake.write_message(&payload)?;
        wire.send_data(m3).await?;
        if !handshake.is_finished() {
            return Err(ConnectError::HandshakeIncomplete);
        }
        let mut transport = handshake.into_transport()?;
        transport.verify_remote_fingerprint(environment_noise_fingerprint)?;
        finish_peer_handshake(wire, transport, environment_id, false, None).await
    }

    async fn open_stream(
        &self,
        environment_noise_public_key: &str,
        pairing_session_id: Option<String>,
    ) -> ConnectResult<PeerWire> {
        let (mut ws, _) = connect_async(&self.relay_url)
            .await
            .map_err(|err| ConnectError::WebSocket(err.to_string()))?;
        let hello = read_control_message(&mut ws).await?;
        let WireControlMessage::ServerHello { relay_epoch, .. } = hello else {
            return Err(ConnectError::RelayProtocol(
                "relay did not send a server hello".to_string(),
            ));
        };
        let register = WireControlMessage::RegisterClient {
            v: RELAY_CONTROL_VERSION,
            client_instance_id: self.client_instance_id.clone(),
        };
        send_control_message(&mut ws, &register).await?;
        match read_control_message(&mut ws).await? {
            WireControlMessage::RegisterClientAck { accepted: true, .. } => {}
            WireControlMessage::RegisterClientAck { error, .. } => {
                return Err(ConnectError::RelayProtocol(format!(
                    "relay client registration rejected: {}",
                    error.unwrap_or_else(|| "unknown".to_string())
                )));
            }
            _ => {
                return Err(ConnectError::RelayProtocol(
                    "relay sent unexpected client registration response".to_string(),
                ));
            }
        }
        let mailbox_id = derive_relay_mailbox_id(environment_noise_public_key, &relay_epoch)?;
        let mut stream_id = rand::random::<u64>();
        if stream_id == 0 {
            stream_id = 1;
        }
        let open = RelayFrame::Open {
            v: RELAY_FRAME_VERSION,
            mailbox_id,
            stream_id,
            client_instance_id: self.client_instance_id.clone(),
            pairing_session_id,
            max_chunk_bytes: DEFAULT_MAX_CHUNK_BYTES,
        };
        send_frame_ws(&mut ws, open).await?;
        let mut wire = PeerWire {
            ws,
            stream_id,
            outbound_credit: DEFAULT_MAX_CHUNK_BYTES,
        };
        match wire.read_frame().await? {
            RelayFrame::OpenAck {
                stream_id: ack_stream,
                accepted: true,
                error: None,
            } if ack_stream == stream_id => {}
            RelayFrame::OpenAck { error, .. } => {
                return Err(ConnectError::RelayProtocol(format!(
                    "relay stream open rejected: {error:?}"
                )));
            }
            other => {
                return Err(ConnectError::RelayProtocol(format!(
                    "unexpected relay frame before open acknowledgement: {other:?}"
                )));
            }
        }
        Ok(wire)
    }
}

struct PeerWire {
    ws: ConnectWebSocket,
    stream_id: u64,
    outbound_credit: u32,
}

impl PeerWire {
    async fn send_data(&mut self, payload: Vec<u8>) -> ConnectResult<Vec<u8>> {
        let len = payload.len() as u32;
        if len > self.outbound_credit {
            return Err(ConnectError::RelayProtocol(
                "relay stream flow-control credit exhausted".to_string(),
            ));
        }
        self.outbound_credit -= len;
        let frame = RelayFrame::Data {
            stream_id: self.stream_id,
            payload: payload.into(),
        };
        let encoded = frame.encode()?;
        self.ws
            .send(Message::Binary(encoded.clone().into()))
            .await
            .map_err(|err| ConnectError::WebSocket(err.to_string()))?;
        Ok(encoded)
    }

    async fn send_control_frame(&mut self, frame: RelayFrame) -> ConnectResult<()> {
        send_frame_ws(&mut self.ws, frame).await
    }

    async fn read_frame(&mut self) -> ConnectResult<RelayFrame> {
        loop {
            let message = tokio::time::timeout(RELAY_CONTROL_TIMEOUT, self.ws.next())
                .await
                .map_err(|_| ConnectError::RelayProtocol("relay stream timeout".to_string()))?
                .ok_or_else(|| ConnectError::RelayProtocol("relay websocket closed".to_string()))?
                .map_err(|err| ConnectError::WebSocket(err.to_string()))?;
            match message {
                Message::Binary(bytes) => return RelayFrame::decode(&bytes),
                Message::Ping(_) | Message::Pong(_) => continue,
                Message::Close(_) => {
                    return Err(ConnectError::RelayProtocol(
                        "relay websocket closed".to_string(),
                    ));
                }
                Message::Text(_) => {
                    return Err(ConnectError::RelayProtocol(
                        "unexpected relay control text after registration".to_string(),
                    ));
                }
                Message::Frame(_) => {
                    return Err(ConnectError::RelayProtocol(
                        "unexpected raw websocket frame".to_string(),
                    ));
                }
            }
        }
    }

    async fn recv_data(&mut self) -> ConnectResult<Bytes> {
        loop {
            match self.read_frame().await? {
                RelayFrame::Data { stream_id, payload } if stream_id == self.stream_id => {
                    let credit = payload.len() as u32;
                    if credit > 0 {
                        self.send_control_frame(RelayFrame::Credit {
                            stream_id,
                            bytes: credit,
                        })
                        .await?;
                    }
                    return Ok(payload);
                }
                RelayFrame::Credit { stream_id, bytes } if stream_id == self.stream_id => {
                    self.outbound_credit = self
                        .outbound_credit
                        .saturating_add(bytes)
                        .min(MAX_RELAY_FRAME_BYTES as u32);
                }
                RelayFrame::Close { .. } => return Err(ConnectError::RemoteDeviceRejected),
                RelayFrame::Ping { nonce } => {
                    self.send_control_frame(RelayFrame::Pong { nonce }).await?;
                }
                other => {
                    return Err(ConnectError::RelayProtocol(format!(
                        "unexpected relay frame inside peer stream: {other:?}"
                    )));
                }
            }
        }
    }
}

async fn finish_peer_handshake(
    mut wire: PeerWire,
    mut transport: NoiseTransport,
    expected_environment_id: &str,
    pairing: bool,
    pairing_ack_identity: Option<(&IdentityKeypair, &str, &str)>,
) -> ConnectResult<RelayPeerSession> {
    let encrypted_hello = wire.recv_data().await?;
    let hello_bytes = transport.decrypt(&encrypted_hello)?;
    let host_hello: SecureHostHelloV1 = serde_json::from_slice(&hello_bytes)?;
    if host_hello.v != 1
        || !host_hello.accepted
        || host_hello.environment_id != expected_environment_id
    {
        return Err(ConnectError::RemoteDeviceRejected);
    }
    if host_hello.sas != transport.sas() {
        return Err(ConnectError::PairingSasMismatch);
    }
    if pairing && host_hello.device_grant.is_none() {
        return Err(ConnectError::RelayProtocol(
            "pairing host hello did not include a device grant".to_string(),
        ));
    }
    let ack_confirm = if pairing {
        if let Some((identity, device_id, fallback_session_id)) = pairing_ack_identity {
            let session_id = host_hello
                .pairing_session_id
                .as_deref()
                .unwrap_or(fallback_session_id);
            let generation = host_hello.enrollment_generation.unwrap_or(1);
            let transcript_hash_b64 = encode_b64u(transport.transcript_hash());
            let ack = DevicePairingAckV1::sign(
                identity,
                device_id,
                session_id,
                generation,
                &transcript_hash_b64,
            );
            let ack_bytes = serde_json::to_vec(&ack)?;
            let encrypted_ack = transport.encrypt(&ack_bytes)?;
            wire.send_data(encrypted_ack).await?;
            let encrypted_confirm = wire.recv_data().await?;
            let confirm_bytes = transport.decrypt(&encrypted_confirm)?;
            let confirm: SecureHostAckConfirmV1 = serde_json::from_slice(&confirm_bytes)?;
            if confirm.v != 1
                || !confirm.accepted
                || confirm.pairing_session_id != session_id
                || confirm.enrollment_generation != generation
                || confirm.post_commit_stage != PairingPostCommitStage::DeviceAcknowledged.as_str()
            {
                return Err(ConnectError::DeviceAcknowledgementFailed(
                    "host acknowledgement confirmation invalid".to_string(),
                ));
            }
            Some(confirm)
        } else {
            None
        }
    } else {
        None
    };
    Ok(RelayPeerSession {
        wire,
        transport,
        sas: host_hello.sas.clone(),
        host_hello,
        ack_confirm,
    })
}

/// Live encrypted peer session. Application payloads pass only through `NoiseTransport`;
/// outer relay frames expose stream metadata and ciphertext bytes only.
pub struct RelayPeerSession {
    wire: PeerWire,
    transport: NoiseTransport,
    sas: String,
    host_hello: SecureHostHelloV1,
    ack_confirm: Option<SecureHostAckConfirmV1>,
}

impl RelayPeerSession {
    pub fn sas(&self) -> &str {
        &self.sas
    }

    pub fn host_hello(&self) -> &SecureHostHelloV1 {
        &self.host_hello
    }

    pub fn ack_confirm(&self) -> Option<&SecureHostAckConfirmV1> {
        self.ack_confirm.as_ref()
    }

    pub async fn rpc(&mut self, plaintext: Vec<u8>) -> ConnectResult<Vec<u8>> {
        Ok(self.rpc_observed(plaintext).await?.response)
    }

    /// Perform one encrypted RPC and return the exact ciphertext/outer frame bytes for
    /// zero-knowledge relay verification tests. Production callers should use `rpc`.
    pub async fn rpc_observed(&mut self, plaintext: Vec<u8>) -> ConnectResult<RelayRpcExchange> {
        if plaintext.len() > MAX_RPC_APPLICATION_BYTES {
            return Err(ConnectError::InvalidInput(
                "RPC plaintext exceeds application limit".to_string(),
            ));
        }
        let ciphertext = self.transport.encrypt(&plaintext)?;
        let relay_frame_bytes = self.wire.send_data(ciphertext.clone()).await?;
        let encrypted_response = self.wire.recv_data().await?;
        let response = self.transport.decrypt(&encrypted_response)?;
        Ok(RelayRpcExchange {
            response,
            request_ciphertext: ciphertext,
            request_relay_frame_bytes: relay_frame_bytes,
            response_ciphertext: encrypted_response.to_vec(),
        })
    }

    pub async fn close(mut self) -> ConnectResult<()> {
        self.wire
            .send_control_frame(RelayFrame::Close {
                stream_id: self.wire.stream_id,
                reason: RelayCloseReason::Normal,
            })
            .await
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelayRpcExchange {
    pub response: Vec<u8>,
    pub request_ciphertext: Vec<u8>,
    pub request_relay_frame_bytes: Vec<u8>,
    pub response_ciphertext: Vec<u8>,
}

async fn send_frame_ws(ws: &mut ConnectWebSocket, frame: RelayFrame) -> ConnectResult<()> {
    let encoded = frame.encode()?;
    ws.send(Message::Binary(encoded.into()))
        .await
        .map_err(|err| ConnectError::WebSocket(err.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnect_backoff_is_bounded_and_jittered() {
        for attempt in 0..16 {
            let delay = jittered_reconnect_delay(
                Duration::from_millis(500),
                Duration::from_secs(30),
                attempt,
            );
            assert!(delay <= Duration::from_secs(30));
            assert!(delay >= Duration::from_millis(250));
        }
    }

    #[tokio::test]
    async fn dropped_enrollment_guard_reports_failed_terminal_outcome() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<PairingEnrollmentOutcome>();
        let outcome: PairingEnrollmentOutcomeHandler = Arc::new(move |event| {
            let tx = tx.clone();
            Box::pin(async move {
                tx.send(event)
                    .map_err(|_| ConnectError::RelayProtocol("outcome receiver closed".into()))?;
                Ok(())
            })
        });
        {
            let _guard = EnrollmentOutcomeDropGuard {
                outcome,
                session_id: "sess_abort".into(),
                attempt_id: Some("att_exact".into()),
                armed: true,
            };
        }
        let event = tokio::time::timeout(Duration::from_secs(1), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event.session_id, "sess_abort");
        assert_eq!(event.attempt_id.as_deref(), Some("att_exact"));
        assert!(!event.enrolled);
    }

    #[test]
    fn mailbox_derivation_matches_relay_rendezvous_formula() {
        let identity = IdentityKeypair::generate();
        let key = identity.noise_public_key_b64();
        let mailbox = derive_relay_mailbox_id(&key, "epoch").unwrap();
        assert_eq!(mailbox, derive_relay_mailbox_id(&key, "epoch").unwrap());
        assert_ne!(mailbox, derive_relay_mailbox_id(&key, "epoch2").unwrap());
    }

    #[tokio::test]
    async fn relay_client_exits_promptly_on_shutdown_while_connection_is_healthy() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (connected_tx, connected_rx) = tokio::sync::oneshot::channel();
        let (closed_tx, closed_rx) = tokio::sync::oneshot::channel();

        let server_task = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            let hello = WireControlMessage::ServerHello {
                v: RELAY_CONTROL_VERSION,
                nonce: "0123456789abcdef0123456789abcdef".into(),
                relay_epoch: "epoch-test".into(),
            };
            ws.send(Message::Text(serde_json::to_string(&hello).unwrap().into()))
                .await
                .unwrap();
            let first = ws.next().await.unwrap().unwrap();
            let Message::Text(text) = first else {
                panic!("expected text RegisterHost control message");
            };
            let WireControlMessage::RegisterHost { .. } = serde_json::from_str(&text).unwrap()
            else {
                panic!("expected RegisterHost control message");
            };
            let ack = WireControlMessage::RegisterHostAck {
                accepted: true,
                error: None,
            };
            ws.send(Message::Text(serde_json::to_string(&ack).unwrap().into()))
                .await
                .unwrap();
            // Ping/Pong proves the client has exited connect() and entered run_until_shutdown().
            ws.send(Message::Ping(b"alive".to_vec().into()))
                .await
                .unwrap();
            let pong = ws.next().await.unwrap().unwrap();
            assert!(matches!(pong, Message::Pong(_)));
            let _ = connected_tx.send(());
            while let Some(frame) = ws.next().await {
                match frame {
                    Ok(Message::Close(_)) => {
                        let _ = closed_tx.send(true);
                        break;
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        });

        let db = opensui_db::Database::connect_in_memory().await.unwrap();
        let identity = IdentityKeypair::generate();
        let pairing_engine = Arc::new(crate::PairingEngine::new());
        let repo = crate::ConnectRepository::new(db);
        let client = RelayClient::new(RelayClientConfig {
            relay_url: format!("ws://{addr}/ws"),
            environment_id: "env-relay-shutdown".into(),
            environment_label: "Test Host".into(),
            identity,
            pairing_engine,
            pairing_actors: None,
            repository: repo,
            parent_scopes: vec!["chat".into()],
            rpc_handler: Arc::new(|_, _| Box::pin(async { Ok(Vec::new()) })),
            pairing_approver: Arc::new(|_| {
                Box::pin(async {
                    Ok(crate::PairingApprovalDecision {
                        approved: false,
                        attempt_id: None,
                    })
                })
            }),
            pairing_enrollment_outcome: None,
            initial_reconnect_delay: Duration::from_secs(1),
            max_reconnect_delay: Duration::from_secs(5),
            max_reconnect_attempts: None,
            max_streams: 4,
        })
        .unwrap();

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let client_task = tokio::spawn(async move { client.run_with_reconnect(shutdown_rx).await });

        tokio::time::timeout(Duration::from_secs(3), connected_rx)
            .await
            .expect("relay client did not register within 3s")
            .unwrap();

        shutdown_tx.send_modify(|v| *v = true);

        let res = tokio::time::timeout(Duration::from_secs(2), client_task)
            .await
            .expect("relay client did not exit promptly after shutdown while healthy")
            .unwrap();
        assert!(res.is_ok(), "expected clean Ok(()), got {res:?}");
        let saw_close = tokio::time::timeout(Duration::from_secs(2), closed_rx)
            .await
            .expect("relay server did not observe Close frame")
            .unwrap();
        assert!(saw_close);
        server_task.await.unwrap();
    }

    #[tokio::test]
    async fn relay_frame_loop_exits_promptly_on_shutdown_when_outbound_queue_is_full() {
        let db = opensui_db::Database::connect_in_memory().await.unwrap();
        let identity = IdentityKeypair::generate();
        let config = RelayClientConfig {
            relay_url: "ws://127.0.0.1:4320/ws".into(),
            environment_id: "env-stalled".into(),
            environment_label: "Stalled Host".into(),
            identity,
            pairing_engine: Arc::new(crate::PairingEngine::new()),
            pairing_actors: None,
            repository: crate::ConnectRepository::new(db),
            parent_scopes: vec!["chat".into()],
            rpc_handler: Arc::new(|_, _| Box::pin(async { Ok(Vec::new()) })),
            pairing_approver: Arc::new(|_| {
                Box::pin(async {
                    Ok(crate::PairingApprovalDecision {
                        approved: false,
                        attempt_id: None,
                    })
                })
            }),
            pairing_enrollment_outcome: None,
            initial_reconnect_delay: Duration::from_secs(1),
            max_reconnect_delay: Duration::from_secs(5),
            max_reconnect_attempts: None,
            max_streams: 4,
        };

        // Create a bounded outbound channel with a completely stalled (undrained) receiver and
        // fill it to capacity so any unbounded `.send().await` would hang forever.
        let (outbound_tx, _stalled_rx) = mpsc::channel::<Message>(1);
        outbound_tx
            .try_send(Message::Binary(vec![0u8].into()))
            .unwrap();

        // Feed a Ping frame that attempts to enqueue a Pong onto the full outbound channel.
        let ping_bytes = RelayFrame::Ping { nonce: 42 }.encode().unwrap();
        let (inbound_tx, inbound_rx) =
            mpsc::unbounded_channel::<Result<Message, tokio_tungstenite::tungstenite::Error>>();
        inbound_tx
            .send(Ok(Message::Binary(ping_bytes.into())))
            .unwrap();
        let inbound_stream = futures_util::stream::unfold(inbound_rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let loop_task = tokio::spawn(run_relay_host_frame_loop(
            Box::pin(inbound_stream),
            outbound_tx,
            "mbox-stalled".into(),
            config,
            shutdown_rx,
        ));

        // Let the frame loop park inside `send_relay_frame_or_shutdown` on the full queue.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !loop_task.is_finished(),
            "frame loop should be parked on full outbound queue before shutdown"
        );

        shutdown_tx.send_modify(|v| *v = true);

        let (res, shutting_down) = tokio::time::timeout(Duration::from_secs(1), loop_task)
            .await
            .expect(
                "frame loop must exit promptly on shutdown even with a full stalled outbound queue",
            )
            .unwrap();
        assert!(res.is_ok(), "expected clean Ok(()), got {res:?}");
        assert!(shutting_down);
    }
}
