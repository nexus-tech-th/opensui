use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use opensui_protocol::AttentionItem;
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;
use uuid::Uuid;

use crate::error::{ConnectError, ConnectResult};
use crate::identity::IdentityKeypair;
use crate::noise::PairingPsk;
use crate::pairing::{
    DevicePairingAckV1, GenerationCancelMemoryOutcome, LocalTofuEnrollmentInput, PairingEngine,
    PairingPostCommitStage, PairingSessionStatus, RemoteNoiseEnrollment,
    RemoteNoiseEnrollmentInput, MAX_PAIRING_ATTEMPTS,
};
use crate::repo::{
    ConnectDeviceRecord, ConnectPairingCancellation, ConnectPairingCancellationStatus,
    ConnectPairingOutcomeSnapshot, ConnectRepository, NewConnectSession,
    PairingAckVerificationOutcome, PairingReadyPromotionOutcome, PersistedTrustedDeviceEnrollment,
};

const MAX_SEEN_CORRELATIONS: usize = 64;

/// Configuration governing bounded actor channels, post-commit acknowledgement windows, and
/// fallback expiry bounds so pairing actors never leak memory or background tasks.
#[derive(Clone, Debug)]
pub struct PairingActorConfig {
    pub channel_capacity: usize,
    pub post_commit_grace: Duration,
    pub idle_ttl_fallback: Duration,
    pub max_active_actors: usize,
}

impl Default for PairingActorConfig {
    fn default() -> Self {
        Self {
            channel_capacity: 64,
            post_commit_grace: Duration::from_secs(30),
            idle_ttl_fallback: Duration::from_secs(15 * 60),
            max_active_actors: 256,
        }
    }
}

/// Every command entering a per-session actor carries a generation epoch target and a caller
/// correlation id so delayed relay callbacks, disconnects, and superseded HTTP calls are rejected
/// deterministically before touching SQLite or in-memory session state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingCommandHeader {
    pub session_generation: Option<u64>,
    pub correlation_id: String,
}

impl PairingCommandHeader {
    pub fn new(session_generation: u64, correlation_id: impl Into<String>) -> Self {
        Self {
            session_generation: Some(session_generation.max(1)),
            correlation_id: correlation_id.into(),
        }
    }

    pub fn current(correlation_id: impl Into<String>) -> Self {
        Self {
            session_generation: None,
            correlation_id: correlation_id.into(),
        }
    }
}

pub fn new_pairing_correlation_id(prefix: &str) -> String {
    let clean: String = prefix
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '_' || *ch == '-')
        .take(24)
        .collect();
    let tag = if clean.is_empty() {
        "pair"
    } else {
        clean.as_str()
    };
    format!("{tag}_{}", Uuid::new_v4().simple())
}

/// Non-blocking outbox event emitted by a pairing actor after durable SQLite commit.
#[derive(Clone, Debug)]
pub enum PairingActorEvent {
    AttentionUpserted(opensui_protocol::AttentionItem),
    AttentionResolved(opensui_protocol::AttentionItem),
    PairingStageChanged {
        pairing_session_id: String,
        session_generation: u64,
        post_commit_stage: PairingPostCommitStage,
        device_id: String,
    },
}

pub type PairingEventSink = Arc<dyn Fn(PairingActorEvent) + Send + Sync>;
type AttentionProjection = Arc<dyn Fn(HashSet<String>) -> BoxFuture<'static, ()> + Send + Sync>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PairingActorOutcome<T> {
    Applied(T),
    StaleGeneration {
        expected_generation: u64,
        current_generation: u64,
    },
    StaleCorrelation {
        correlation_id: String,
        current_generation: u64,
    },
    AlreadyCommitted {
        current_generation: u64,
        stage: PairingPostCommitStage,
    },
    AlreadyTerminal {
        current_generation: u64,
        status: String,
    },
}

#[derive(Clone, Debug)]
pub struct RegisterPairingActorSession {
    pub expires_at: DateTime<Utc>,
    pub session_generation: u64,
}

#[derive(Clone, Debug)]
pub struct PairingScanAttemptResult {
    pub attempt_count: u32,
    pub session_generation: u64,
    pub correlation_id: String,
}

#[derive(Clone, Debug)]
pub struct PreAuthAttemptReservation {
    pub session_generation: u64,
    pub psk: PairingPsk,
}

#[derive(Clone, Debug)]
pub struct RaisePairingAttentionParams {
    pub agent_id: String,
    pub thread_id: Option<String>,
    pub delegated_task_id: Option<String>,
    pub title: String,
    pub summary: String,
    pub options: Vec<String>,
    pub context: serde_json::Value,
    pub bind_attempt_correlation: bool,
}

#[derive(Clone, Debug)]
pub struct PersistedRemoteEnrollmentResult {
    pub enrollment: RemoteNoiseEnrollment,
    pub persisted: PersistedTrustedDeviceEnrollment,
    pub sibling_items: Vec<opensui_protocol::AttentionItem>,
}

#[derive(Clone, Debug)]
pub struct PersistedLocalTofuResult {
    pub enrollment: RemoteNoiseEnrollment,
    pub device: ConnectDeviceRecord,
    pub session_generation: u64,
}

#[derive(Clone, Debug)]
pub struct PairingDisconnectResult {
    pub disconnected: bool,
    pub updated_item: Option<opensui_protocol::AttentionItem>,
    pub sibling_items: Vec<opensui_protocol::AttentionItem>,
}

#[derive(Clone, Debug)]
pub struct PairingFailureResult {
    pub recorded: bool,
    pub updated_item: Option<opensui_protocol::AttentionItem>,
    pub sibling_items: Vec<opensui_protocol::AttentionItem>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingActorStateSnapshot {
    pub pairing_session_id: String,
    pub session_generation: u64,
    pub active_correlation_id: Option<String>,
    pub post_commit_stage: Option<PairingPostCommitStage>,
    pub terminal_status: Option<String>,
    pub durable: Option<ConnectPairingOutcomeSnapshot>,
}

pub type PairingAttentionResolveTuple = (
    opensui_protocol::AttentionItem,
    Vec<opensui_protocol::AttentionItem>,
    Option<u64>,
);

enum ActorCommand {
    RegisterSession {
        header: PairingCommandHeader,
        params: RegisterPairingActorSession,
        reply: oneshot::Sender<ConnectResult<u64>>,
    },
    BeginPreAuthAttempt {
        header: PairingCommandHeader,
        reply: oneshot::Sender<ConnectResult<PairingActorOutcome<PreAuthAttemptReservation>>>,
    },
    RecordFailedScanAttempt {
        header: PairingCommandHeader,
        reply: oneshot::Sender<ConnectResult<PairingActorOutcome<PairingScanAttemptResult>>>,
    },
    RecordAbortedPreAuthAttempt {
        header: PairingCommandHeader,
        attempt_count: u32,
        reply: oneshot::Sender<ConnectResult<PairingActorOutcome<PairingScanAttemptResult>>>,
    },
    MarkAttemptAuthenticated {
        header: PairingCommandHeader,
        reply: oneshot::Sender<ConnectResult<PairingActorOutcome<u64>>>,
    },
    RecordScanAttempt {
        header: PairingCommandHeader,
        reply: oneshot::Sender<ConnectResult<PairingActorOutcome<PairingScanAttemptResult>>>,
    },
    RejectSession {
        header: PairingCommandHeader,
        attention_id: Option<String>,
        reply: oneshot::Sender<ConnectResult<PairingActorOutcome<bool>>>,
    },
    AdvanceGeneration {
        header: PairingCommandHeader,
        reply: oneshot::Sender<ConnectResult<PairingActorOutcome<u64>>>,
    },
    RaiseAttention {
        header: PairingCommandHeader,
        params: Box<RaisePairingAttentionParams>,
        reply: oneshot::Sender<
            ConnectResult<PairingActorOutcome<Option<opensui_protocol::AttentionItem>>>,
        >,
    },
    ResolveAttention {
        header: PairingCommandHeader,
        attention_id: String,
        redacted_payload: serde_json::Value,
        use_claim_hook: bool,
        reply: oneshot::Sender<ConnectResult<PairingActorOutcome<PairingAttentionResolveTuple>>>,
    },
    CommitLocalTofu {
        header: PairingCommandHeader,
        issuer: Box<IdentityKeypair>,
        input: Box<LocalTofuEnrollmentInput>,
        reply: oneshot::Sender<ConnectResult<PairingActorOutcome<PersistedLocalTofuResult>>>,
    },
    CommitRemoteEnrollment {
        header: PairingCommandHeader,
        issuer: Box<IdentityKeypair>,
        input: Box<RemoteNoiseEnrollmentInput>,
        connect_session: Box<NewConnectSession>,
        attention_id: Option<String>,
        reply: oneshot::Sender<ConnectResult<PairingActorOutcome<PersistedRemoteEnrollmentResult>>>,
    },
    AcknowledgeDevice {
        header: PairingCommandHeader,
        ack: DevicePairingAckV1,
        reply: oneshot::Sender<ConnectResult<PairingActorOutcome<PairingAckVerificationOutcome>>>,
    },
    MarkReady {
        header: PairingCommandHeader,
        device_id: String,
        connect_session_id: String,
        reply: oneshot::Sender<
            ConnectResult<PairingActorOutcome<Option<PairingReadyPromotionOutcome>>>,
        >,
    },
    RecordDisconnect {
        header: PairingCommandHeader,
        attention_id: Option<String>,
        reason: Option<String>,
        reply: oneshot::Sender<ConnectResult<PairingActorOutcome<PairingDisconnectResult>>>,
    },
    RecordFailure {
        header: PairingCommandHeader,
        attention_id: Option<String>,
        reason: String,
        reply: oneshot::Sender<ConnectResult<PairingActorOutcome<PairingFailureResult>>>,
    },
    Expire {
        header: PairingCommandHeader,
        reply: oneshot::Sender<ConnectResult<PairingActorOutcome<bool>>>,
    },
    Cancel {
        header: PairingCommandHeader,
        reply: oneshot::Sender<ConnectResult<ConnectPairingCancellation>>,
    },
    Snapshot {
        reply: oneshot::Sender<ConnectResult<PairingActorStateSnapshot>>,
    },
}

#[derive(Clone)]
struct ActorHandle {
    actor_id: u64,
    tx: mpsc::Sender<ActorCommand>,
}

enum ActorSlot {
    Running(ActorHandle),
    Draining {
        actor_id: u64,
        done: watch::Receiver<bool>,
    },
}

struct ActorExitCleanupGuard {
    session_id: String,
    actor_id: u64,
    actors: Arc<Mutex<HashMap<String, ActorSlot>>>,
    done_tx: watch::Sender<bool>,
    live_tasks: Arc<AtomicUsize>,
}

impl Drop for ActorExitCleanupGuard {
    fn drop(&mut self) {
        {
            let mut guard = self.actors.lock().expect("pairing actors map lock");
            if let Some(entry) = guard.get(&self.session_id) {
                let is_mine = match entry {
                    ActorSlot::Running(h) => h.actor_id == self.actor_id,
                    ActorSlot::Draining { actor_id, .. } => *actor_id == self.actor_id,
                };
                if is_mine {
                    guard.remove(&self.session_id);
                }
            }
        }
        let _ = self.done_tx.send(true);
        self.live_tasks.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Registry owning bounded per-session pairing actors backed by SQLite + `PairingEngine`.
pub struct PairingActorRegistry {
    pairing_engine: Arc<PairingEngine>,
    repo: ConnectRepository,
    config: PairingActorConfig,
    event_sink: Option<PairingEventSink>,
    attention_projection: Option<AttentionProjection>,
    actors: Arc<Mutex<HashMap<String, ActorSlot>>>,
    next_actor_id: AtomicU64,
    live_tasks: Arc<AtomicUsize>,
    shutdown_tx: watch::Sender<bool>,
}

impl PairingActorRegistry {
    pub fn new(pairing_engine: Arc<PairingEngine>, repo: ConnectRepository) -> Self {
        Self::with_config(pairing_engine, repo, PairingActorConfig::default())
    }

    pub fn with_config(
        pairing_engine: Arc<PairingEngine>,
        repo: ConnectRepository,
        config: PairingActorConfig,
    ) -> Self {
        let (shutdown_tx, _) = watch::channel(false);
        Self {
            pairing_engine,
            repo,
            config,
            event_sink: None,
            attention_projection: None,
            actors: Arc::new(Mutex::new(HashMap::new())),
            next_actor_id: AtomicU64::new(1),
            live_tasks: Arc::new(AtomicUsize::new(0)),
            shutdown_tx,
        }
    }

    pub fn with_event_sink(mut self, sink: PairingEventSink) -> Self {
        self.event_sink = Some(sink);
        self
    }

    /// Await the control plane's projection of affected agents after the committed
    /// attention events, before replying or processing the next session command.
    /// The callback must not call back into the actor.
    pub fn with_attention_projection(mut self, project: AttentionProjection) -> Self {
        self.attention_projection = Some(project);
        self
    }

    pub fn active_actor_count(&self) -> usize {
        self.actors.lock().expect("pairing actors map lock").len()
    }

    pub fn live_task_count(&self) -> usize {
        self.live_tasks.load(Ordering::Acquire)
    }

    pub fn pairing_engine(&self) -> &Arc<PairingEngine> {
        &self.pairing_engine
    }

    pub fn repo(&self) -> &ConnectRepository {
        &self.repo
    }

    /// Broadcast shutdown to every active actor and wait up to `timeout` for every task to
    /// drain and clean up cleanly.
    pub async fn shutdown_and_drain(&self, timeout: Duration) -> usize {
        let _ = self.shutdown_tx.send(true);
        let deadline = Instant::now() + timeout;
        while self.live_task_count() > 0 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        self.live_task_count()
    }

    async fn session_exists(&self, session_id: &str) -> ConnectResult<bool> {
        if self.pairing_engine.session_exists(session_id) {
            return Ok(true);
        }
        self.repo.pairing_session_exists(session_id).await
    }

    async fn get_or_spawn_actor(
        &self,
        session_id: &str,
        allow_missing: bool,
    ) -> ConnectResult<ActorHandle> {
        loop {
            if *self.shutdown_tx.borrow() {
                return Err(ConnectError::InvalidInput(
                    "pairing actor shut down before completing command".to_string(),
                ));
            }
            let wait_done = {
                let mut guard = self.actors.lock().expect("pairing actors map lock");
                match guard.get(session_id) {
                    Some(ActorSlot::Running(existing)) if !existing.tx.is_closed() => {
                        return Ok(existing.clone());
                    }
                    Some(ActorSlot::Running(_)) => {
                        guard.remove(session_id);
                        None
                    }
                    Some(ActorSlot::Draining { done, .. }) => Some(done.clone()),
                    None => None,
                }
            };
            if let Some(mut done) = wait_done {
                let _ = done.wait_for(|finished| *finished).await;
                continue;
            }
            if !allow_missing && !self.session_exists(session_id).await? {
                return Err(ConnectError::PairingNotFound);
            }
            let next_step = {
                let mut guard = self.actors.lock().expect("pairing actors map lock");
                if *self.shutdown_tx.borrow() {
                    return Err(ConnectError::InvalidInput(
                        "pairing actor shut down before completing command".to_string(),
                    ));
                }
                let draining_done = match guard.get(session_id) {
                    Some(ActorSlot::Running(existing)) if !existing.tx.is_closed() => {
                        Some(Ok(existing.clone()))
                    }
                    Some(ActorSlot::Running(_)) => {
                        guard.remove(session_id);
                        None
                    }
                    Some(ActorSlot::Draining { done, .. }) => Some(Err(done.clone())),
                    None => None,
                };
                match draining_done {
                    Some(step) => step,
                    None => {
                        if guard.len() >= self.config.max_active_actors.max(1) {
                            return Err(ConnectError::PairingActorCapacityExceeded);
                        }
                        Ok(self.create_and_spawn_locked(&mut guard, session_id))
                    }
                }
            };
            match next_step {
                Ok(handle) => return Ok(handle),
                Err(mut done) => {
                    let _ = done.wait_for(|finished| *finished).await;
                }
            }
        }
    }

    fn create_and_spawn_locked(
        &self,
        guard: &mut HashMap<String, ActorSlot>,
        session_id: &str,
    ) -> ActorHandle {
        let actor_id = self.next_actor_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel(self.config.channel_capacity.max(8));
        let handle = ActorHandle {
            actor_id,
            tx: tx.clone(),
        };
        guard.insert(session_id.to_string(), ActorSlot::Running(handle.clone()));

        let session_id_owned = session_id.to_string();
        let pairing_engine = Arc::clone(&self.pairing_engine);
        let repo = self.repo.clone();
        let config = self.config.clone();
        let event_sink = self.event_sink.clone();
        let attention_projection = self.attention_projection.clone();
        let actors = Arc::clone(&self.actors);
        let live_tasks = Arc::clone(&self.live_tasks);
        let shutdown_rx = self.shutdown_tx.subscribe();
        live_tasks.fetch_add(1, Ordering::AcqRel);

        tokio::spawn(async move {
            let (done_tx, done_rx) = watch::channel(false);
            let _exit_guard = ActorExitCleanupGuard {
                session_id: session_id_owned.clone(),
                actor_id,
                actors: Arc::clone(&actors),
                done_tx,
                live_tasks,
            };
            let actor = PairingSessionActor {
                session_id: session_id_owned,
                actor_id,
                pairing_engine,
                repo,
                config,
                event_sink,
                attention_projection,
                actors,
                shutdown_rx,
                state: ActorRuntimeState::default(),
            };
            actor.run(rx, done_rx).await;
        });

        handle
    }

    async fn call<R>(
        &self,
        session_id: &str,
        make_cmd: impl Fn(oneshot::Sender<ConnectResult<R>>) -> ActorCommand,
    ) -> ConnectResult<R> {
        self.call_inner(session_id, false, make_cmd).await
    }

    async fn call_inner<R>(
        &self,
        session_id: &str,
        allow_missing: bool,
        make_cmd: impl Fn(oneshot::Sender<ConnectResult<R>>) -> ActorCommand,
    ) -> ConnectResult<R> {
        if session_id.trim().is_empty() || session_id.len() > 128 {
            return Err(ConnectError::InvalidInput(
                "pairing session id must be 1..128 characters".into(),
            ));
        }
        for _ in 0..8 {
            let handle = self.get_or_spawn_actor(session_id, allow_missing).await?;
            let (tx, rx) = oneshot::channel();
            if handle.tx.send(make_cmd(tx)).await.is_err() {
                continue;
            }
            match rx.await {
                Ok(res) => return res,
                Err(_) => continue,
            }
        }
        Err(ConnectError::InvalidInput(
            "pairing actor shut down before completing command".to_string(),
        ))
    }

    pub async fn register_session(
        &self,
        session_id: &str,
        header: PairingCommandHeader,
        params: RegisterPairingActorSession,
    ) -> ConnectResult<u64> {
        self.call_inner(session_id, true, move |reply| {
            ActorCommand::RegisterSession {
                header: header.clone(),
                params: params.clone(),
                reply,
            }
        })
        .await
    }

    pub async fn begin_pre_auth_attempt(
        &self,
        session_id: &str,
        header: PairingCommandHeader,
    ) -> ConnectResult<PairingActorOutcome<PreAuthAttemptReservation>> {
        self.call(session_id, move |reply| ActorCommand::BeginPreAuthAttempt {
            header: header.clone(),
            reply,
        })
        .await
    }

    pub async fn record_failed_scan_attempt(
        &self,
        session_id: &str,
        header: PairingCommandHeader,
    ) -> ConnectResult<PairingActorOutcome<PairingScanAttemptResult>> {
        self.call(session_id, move |reply| {
            ActorCommand::RecordFailedScanAttempt {
                header: header.clone(),
                reply,
            }
        })
        .await
    }

    pub async fn sync_aborted_pre_auth_attempt(
        &self,
        session_id: &str,
        header: PairingCommandHeader,
        attempt_count: u32,
    ) -> ConnectResult<PairingActorOutcome<PairingScanAttemptResult>> {
        self.call(session_id, move |reply| {
            ActorCommand::RecordAbortedPreAuthAttempt {
                header: header.clone(),
                attempt_count,
                reply,
            }
        })
        .await
    }

    pub async fn mark_pairing_attempt_authenticated(
        &self,
        session_id: &str,
        header: PairingCommandHeader,
    ) -> ConnectResult<PairingActorOutcome<u64>> {
        self.call(session_id, move |reply| {
            ActorCommand::MarkAttemptAuthenticated {
                header: header.clone(),
                reply,
            }
        })
        .await
    }

    pub async fn reject_session(
        &self,
        session_id: &str,
        header: PairingCommandHeader,
        attention_id: Option<&str>,
    ) -> ConnectResult<PairingActorOutcome<bool>> {
        let attention_id = attention_id.map(str::to_string);
        self.call(session_id, move |reply| ActorCommand::RejectSession {
            header: header.clone(),
            attention_id: attention_id.clone(),
            reply,
        })
        .await
    }

    pub async fn record_scan_attempt(
        &self,
        session_id: &str,
        header: PairingCommandHeader,
    ) -> ConnectResult<PairingActorOutcome<PairingScanAttemptResult>> {
        self.call(session_id, move |reply| ActorCommand::RecordScanAttempt {
            header: header.clone(),
            reply,
        })
        .await
    }

    pub async fn advance_generation(
        &self,
        session_id: &str,
        header: PairingCommandHeader,
    ) -> ConnectResult<PairingActorOutcome<u64>> {
        self.call(session_id, move |reply| ActorCommand::AdvanceGeneration {
            header: header.clone(),
            reply,
        })
        .await
    }

    pub async fn raise_attention(
        &self,
        session_id: &str,
        header: PairingCommandHeader,
        params: RaisePairingAttentionParams,
    ) -> ConnectResult<PairingActorOutcome<Option<opensui_protocol::AttentionItem>>> {
        self.call(session_id, move |reply| ActorCommand::RaiseAttention {
            header: header.clone(),
            params: Box::new(params.clone()),
            reply,
        })
        .await
    }

    pub async fn resolve_attention(
        &self,
        session_id: &str,
        header: PairingCommandHeader,
        attention_id: &str,
        redacted_payload: serde_json::Value,
        use_claim_hook: bool,
    ) -> ConnectResult<PairingActorOutcome<PairingAttentionResolveTuple>> {
        let attention_id = attention_id.to_string();
        self.call(session_id, move |reply| ActorCommand::ResolveAttention {
            header: header.clone(),
            attention_id: attention_id.clone(),
            redacted_payload: redacted_payload.clone(),
            use_claim_hook,
            reply,
        })
        .await
    }

    pub async fn commit_local_tofu(
        &self,
        session_id: &str,
        header: PairingCommandHeader,
        issuer: IdentityKeypair,
        input: LocalTofuEnrollmentInput,
    ) -> ConnectResult<PairingActorOutcome<PersistedLocalTofuResult>> {
        self.call(session_id, move |reply| ActorCommand::CommitLocalTofu {
            header: header.clone(),
            issuer: Box::new(issuer.clone()),
            input: Box::new(input.clone()),
            reply,
        })
        .await
    }

    pub async fn commit_remote_enrollment(
        &self,
        session_id: &str,
        header: PairingCommandHeader,
        issuer: IdentityKeypair,
        input: RemoteNoiseEnrollmentInput,
        connect_session: NewConnectSession,
        attention_id: Option<String>,
    ) -> ConnectResult<PairingActorOutcome<PersistedRemoteEnrollmentResult>> {
        self.call(session_id, move |reply| {
            ActorCommand::CommitRemoteEnrollment {
                header: header.clone(),
                issuer: Box::new(issuer.clone()),
                input: Box::new(input.clone()),
                connect_session: Box::new(connect_session.clone()),
                attention_id: attention_id.clone(),
                reply,
            }
        })
        .await
    }

    pub async fn acknowledge_device(
        &self,
        session_id: &str,
        header: PairingCommandHeader,
        ack: DevicePairingAckV1,
    ) -> ConnectResult<PairingActorOutcome<PairingAckVerificationOutcome>> {
        self.call(session_id, move |reply| ActorCommand::AcknowledgeDevice {
            header: header.clone(),
            ack: ack.clone(),
            reply,
        })
        .await
    }

    pub async fn mark_ready(
        &self,
        session_id: &str,
        header: PairingCommandHeader,
        device_id: &str,
        connect_session_id: &str,
    ) -> ConnectResult<PairingActorOutcome<Option<PairingReadyPromotionOutcome>>> {
        let device_id = device_id.to_string();
        let connect_session_id = connect_session_id.to_string();
        self.call(session_id, move |reply| ActorCommand::MarkReady {
            header: header.clone(),
            device_id: device_id.clone(),
            connect_session_id: connect_session_id.clone(),
            reply,
        })
        .await
    }

    pub async fn record_disconnect(
        &self,
        session_id: &str,
        header: PairingCommandHeader,
        attention_id: Option<&str>,
        reason: Option<&str>,
    ) -> ConnectResult<PairingActorOutcome<PairingDisconnectResult>> {
        let attention_id = attention_id.map(str::to_string);
        let reason = reason.map(str::to_string);
        self.call(session_id, move |reply| ActorCommand::RecordDisconnect {
            header: header.clone(),
            attention_id: attention_id.clone(),
            reason: reason.clone(),
            reply,
        })
        .await
    }

    pub async fn record_failure(
        &self,
        session_id: &str,
        header: PairingCommandHeader,
        attention_id: Option<&str>,
        reason: &str,
    ) -> ConnectResult<PairingActorOutcome<PairingFailureResult>> {
        let attention_id = attention_id.map(str::to_string);
        let reason = reason.to_string();
        self.call(session_id, move |reply| ActorCommand::RecordFailure {
            header: header.clone(),
            attention_id: attention_id.clone(),
            reason: reason.clone(),
            reply,
        })
        .await
    }

    pub async fn expire_session(
        &self,
        session_id: &str,
        header: PairingCommandHeader,
    ) -> ConnectResult<PairingActorOutcome<bool>> {
        self.call(session_id, move |reply| ActorCommand::Expire {
            header: header.clone(),
            reply,
        })
        .await
    }

    pub async fn cancel_session(
        &self,
        session_id: &str,
        header: PairingCommandHeader,
    ) -> ConnectResult<ConnectPairingCancellation> {
        self.call(session_id, move |reply| ActorCommand::Cancel {
            header: header.clone(),
            reply,
        })
        .await
    }

    pub async fn snapshot(&self, session_id: &str) -> ConnectResult<PairingActorStateSnapshot> {
        self.call(session_id, move |reply| ActorCommand::Snapshot { reply })
            .await
    }
}

#[derive(Debug, Default)]
struct ActorRuntimeState {
    hydrated: bool,
    not_found: bool,
    session_generation: u64,
    active_attempt_correlation: Option<String>,
    winning_attention_id: Option<String>,
    post_commit_stage: Option<PairingPostCommitStage>,
    terminal_status: Option<String>,
    expires_at: Option<DateTime<Utc>>,
    post_commit_deadline: Option<Instant>,
    seen_correlations: VecDeque<(u64, String)>,
    recorded_pre_auth_failures: std::collections::HashSet<String>,
}

impl ActorRuntimeState {
    fn record_correlation(&mut self, gen: u64, correlation_id: &str) {
        if correlation_id.is_empty() {
            return;
        }
        let key = (gen, correlation_id.to_string());
        if self.seen_correlations.contains(&key) {
            return;
        }
        if self.seen_correlations.len() >= MAX_SEEN_CORRELATIONS {
            self.seen_correlations.pop_front();
        }
        self.seen_correlations.push_back(key);
    }

    fn should_exit_immediately(&self) -> bool {
        self.not_found
            || self.terminal_status.is_some()
            || self.post_commit_stage == Some(PairingPostCommitStage::Ready)
    }

    fn next_deadline(&self, fallback: Duration) -> Instant {
        if let Some(deadline) = self.post_commit_deadline {
            return deadline;
        }
        if let Some(expires_at) = self.expires_at {
            let delta = (expires_at - Utc::now()).to_std().unwrap_or(Duration::ZERO);
            return Instant::now() + delta;
        }
        Instant::now() + fallback
    }
}

struct PairingSessionActor {
    session_id: String,
    actor_id: u64,
    pairing_engine: Arc<PairingEngine>,
    repo: ConnectRepository,
    config: PairingActorConfig,
    event_sink: Option<PairingEventSink>,
    attention_projection: Option<AttentionProjection>,
    actors: Arc<Mutex<HashMap<String, ActorSlot>>>,
    shutdown_rx: watch::Receiver<bool>,
    state: ActorRuntimeState,
}

impl PairingSessionActor {
    fn emit(&self, event: PairingActorEvent) {
        if let Some(sink) = &self.event_sink {
            sink(event);
        }
    }

    async fn emit_attention(&self, items: impl IntoIterator<Item = AttentionItem>) {
        let mut owners = HashSet::new();
        for item in items {
            owners.insert(item.agent_id.clone());
            self.emit(if item.resolved_at.is_some() {
                PairingActorEvent::AttentionResolved(item)
            } else {
                PairingActorEvent::AttentionUpserted(item)
            });
        }
        if let Some(project) = &self.attention_projection {
            if !owners.is_empty() {
                project(owners).await;
            }
        }
    }

    async fn ensure_hydrated(&mut self) -> ConnectResult<()> {
        self.ensure_hydrated_inner(false).await
    }

    async fn ensure_hydrated_inner(&mut self, allow_unregistered: bool) -> ConnectResult<()> {
        if self.state.hydrated {
            return Ok(());
        }
        let mut found = false;
        if let Ok(snap) = self.pairing_engine.snapshot(&self.session_id) {
            found = true;
            self.state.session_generation = snap.session_generation.max(1);
            self.state.expires_at.get_or_insert(snap.expires_at);
            self.state.winning_attention_id = self
                .state
                .winning_attention_id
                .take()
                .or(snap.winning_attention_id);
            if let Some(stage) = snap.post_commit_stage {
                self.state.post_commit_stage = Some(stage);
            } else {
                match snap.status {
                    PairingSessionStatus::Cancelled => {
                        self.state.terminal_status = Some("cancelled".to_string());
                    }
                    PairingSessionStatus::Expired => {
                        self.state.terminal_status = Some("expired".to_string());
                    }
                    _ => {}
                }
            }
        }
        if let Some((db_gen, db_expires_at)) = self
            .repo
            .load_pairing_session_state(&self.session_id)
            .await?
        {
            found = true;
            self.state.expires_at.get_or_insert(db_expires_at);
            if db_gen > self.state.session_generation {
                self.state.session_generation = db_gen;
                self.pairing_engine
                    .sync_session_generation(&self.session_id, db_gen);
            }
        }
        if let Some(durable) = self.repo.pairing_outcome_snapshot(&self.session_id).await? {
            found = true;
            if durable.session_generation > self.state.session_generation {
                self.state.session_generation = durable.session_generation;
            }
            if let Some(stage) = durable.post_commit_stage {
                self.state.post_commit_stage = Some(stage);
                self.state.terminal_status = None;
                self.pairing_engine.record_post_commit_stage(
                    &self.session_id,
                    self.state.session_generation,
                    stage,
                );
                if stage != PairingPostCommitStage::Ready
                    && self.state.post_commit_deadline.is_none()
                {
                    self.state.post_commit_deadline =
                        Some(Instant::now() + self.config.post_commit_grace);
                }
            } else if matches!(
                durable.status.as_str(),
                "cancelled" | "expired" | "rejected" | "failed" | "disconnected"
            ) {
                self.state.terminal_status = Some(durable.status);
            }
        }
        if !found && !allow_unregistered {
            self.state.not_found = true;
            return Err(ConnectError::PairingNotFound);
        }
        if self.state.session_generation == 0 {
            self.state.session_generation = 1;
        }
        self.state.hydrated = true;
        Ok(())
    }

    fn check_generation<T>(&self, header: &PairingCommandHeader) -> Option<PairingActorOutcome<T>> {
        let current = self.state.session_generation.max(1);
        if let Some(expected) = header.session_generation {
            if expected != current {
                return Some(PairingActorOutcome::StaleGeneration {
                    expected_generation: expected,
                    current_generation: current,
                });
            }
        }
        None
    }

    fn check_pre_commit_live<T>(
        &self,
        header: &PairingCommandHeader,
    ) -> Option<PairingActorOutcome<T>> {
        if let Some(rej) = self.check_generation(header) {
            return Some(rej);
        }
        let current = self.state.session_generation.max(1);
        if let Some(stage) = self.state.post_commit_stage {
            return Some(PairingActorOutcome::AlreadyCommitted {
                current_generation: current,
                stage,
            });
        }
        if let Some(status) = &self.state.terminal_status {
            return Some(PairingActorOutcome::AlreadyTerminal {
                current_generation: current,
                status: status.clone(),
            });
        }
        None
    }

    async fn run(mut self, mut rx: mpsc::Receiver<ActorCommand>, done_rx: watch::Receiver<bool>) {
        loop {
            if *self.shutdown_rx.borrow() || self.state.should_exit_immediately() {
                break;
            }
            let deadline = self.state.next_deadline(self.config.idle_ttl_fallback);
            tokio::select! {
                _ = self.shutdown_rx.changed() => {
                    break;
                }
                _ = tokio::time::sleep_until(deadline) => {
                    if self.state.not_found || self.state.post_commit_stage.is_some() {
                        // Missing session or post-commit grace expired: exit cleanly without
                        // writing expiry rows against nonexistent/already-committed sessions.
                        break;
                    }
                    let _ = self.handle_expire(&PairingCommandHeader::current("actor-expiry-reaper")).await;
                    break;
                }
                maybe_cmd = rx.recv() => {
                    let Some(cmd) = maybe_cmd else {
                        break;
                    };
                    self.handle_command(cmd).await;
                    if self.state.should_exit_immediately() {
                        break;
                    }
                }
            }
        }

        // Transition slot to `Draining` BEFORE closing and draining `rx`, and retain the
        // `Draining` tombstone in `self.actors` until draining finishes. Callers seeing `Draining`
        // wait on `done_rx` so a replacement actor can never overlap this draining actor.
        {
            let mut guard = self.actors.lock().expect("pairing actors map lock");
            if let Some(entry) = guard.get(&self.session_id) {
                if matches!(entry, ActorSlot::Running(h) if h.actor_id == self.actor_id) {
                    guard.insert(
                        self.session_id.clone(),
                        ActorSlot::Draining {
                            actor_id: self.actor_id,
                            done: done_rx,
                        },
                    );
                }
            }
        }
        rx.close();
        while let Ok(cmd) = rx.try_recv() {
            self.handle_command(cmd).await;
        }
    }

    async fn handle_command(&mut self, cmd: ActorCommand) {
        match cmd {
            ActorCommand::RegisterSession {
                header,
                params,
                reply,
            } => {
                let res = self.handle_register_session(&header, params).await;
                let _ = reply.send(res);
            }
            ActorCommand::BeginPreAuthAttempt { header, reply } => {
                let res = self.handle_begin_pre_auth_attempt(&header).await;
                if let Err(Ok(PairingActorOutcome::Applied(reservation))) = reply.send(res) {
                    // Caller dropped/aborted while awaiting reservation; immediately settle
                    // the in-flight slot as a failed pre-auth attempt so it can never leak
                    // or bypass the five-attempt cap.
                    let _ = self
                        .handle_record_failed_scan_attempt(&PairingCommandHeader::new(
                            reservation.session_generation,
                            &header.correlation_id,
                        ))
                        .await;
                }
            }
            ActorCommand::RecordFailedScanAttempt { header, reply } => {
                let res = self.handle_record_failed_scan_attempt(&header).await;
                let _ = reply.send(res);
            }
            ActorCommand::RecordAbortedPreAuthAttempt {
                header,
                attempt_count,
                reply,
            } => {
                let res = self
                    .handle_record_aborted_pre_auth_attempt(&header, attempt_count)
                    .await;
                let _ = reply.send(res);
            }
            ActorCommand::MarkAttemptAuthenticated { header, reply } => {
                let res = self.handle_mark_attempt_authenticated(&header).await;
                let _ = reply.send(res);
            }
            ActorCommand::RecordScanAttempt { header, reply } => {
                let res = self.handle_record_scan_attempt(&header).await;
                let _ = reply.send(res);
            }
            ActorCommand::RejectSession {
                header,
                attention_id,
                reply,
            } => {
                let res = self
                    .handle_reject_session(&header, attention_id.as_deref())
                    .await;
                let _ = reply.send(res);
            }
            ActorCommand::AdvanceGeneration { header, reply } => {
                let res = self.handle_advance_generation(&header).await;
                let _ = reply.send(res);
            }
            ActorCommand::RaiseAttention {
                header,
                params,
                reply,
            } => {
                let res = self.handle_raise_attention(&header, *params).await;
                let _ = reply.send(res);
            }
            ActorCommand::ResolveAttention {
                header,
                attention_id,
                redacted_payload,
                use_claim_hook,
                reply,
            } => {
                let res = self
                    .handle_resolve_attention(
                        &header,
                        &attention_id,
                        redacted_payload,
                        use_claim_hook,
                    )
                    .await;
                let _ = reply.send(res);
            }
            ActorCommand::CommitLocalTofu {
                header,
                issuer,
                input,
                reply,
            } => {
                let res = self
                    .handle_commit_local_tofu(&header, &issuer, *input)
                    .await;
                let _ = reply.send(res);
            }
            ActorCommand::CommitRemoteEnrollment {
                header,
                issuer,
                input,
                connect_session,
                attention_id,
                reply,
            } => {
                let res = self
                    .handle_commit_remote_enrollment(
                        &header,
                        &issuer,
                        *input,
                        *connect_session,
                        attention_id.as_deref(),
                    )
                    .await;
                let _ = reply.send(res);
            }
            ActorCommand::AcknowledgeDevice { header, ack, reply } => {
                let res = self.handle_acknowledge_device(&header, ack).await;
                let _ = reply.send(res);
            }
            ActorCommand::MarkReady {
                header,
                device_id,
                connect_session_id,
                reply,
            } => {
                let res = self
                    .handle_mark_ready(&header, &device_id, &connect_session_id)
                    .await;
                let _ = reply.send(res);
            }
            ActorCommand::RecordDisconnect {
                header,
                attention_id,
                reason,
                reply,
            } => {
                let res = self
                    .handle_record_disconnect(&header, attention_id.as_deref(), reason.as_deref())
                    .await;
                let _ = reply.send(res);
            }
            ActorCommand::RecordFailure {
                header,
                attention_id,
                reason,
                reply,
            } => {
                let res = self
                    .handle_record_failure(&header, attention_id.as_deref(), &reason)
                    .await;
                let _ = reply.send(res);
            }
            ActorCommand::Expire { header, reply } => {
                let res = self.handle_expire(&header).await;
                let _ = reply.send(res);
            }
            ActorCommand::Cancel { header, reply } => {
                let res = self.handle_cancel(&header).await;
                let _ = reply.send(res);
            }
            ActorCommand::Snapshot { reply } => {
                let res = self.handle_snapshot().await;
                let _ = reply.send(res);
            }
        }
    }

    async fn handle_register_session(
        &mut self,
        header: &PairingCommandHeader,
        params: RegisterPairingActorSession,
    ) -> ConnectResult<u64> {
        self.state.not_found = false;
        self.ensure_hydrated_inner(true).await?;
        let gen = params
            .session_generation
            .max(self.state.session_generation)
            .max(1);
        self.state.session_generation = gen;
        self.state.expires_at = Some(params.expires_at);
        self.state.record_correlation(gen, &header.correlation_id);
        Ok(gen)
    }

    #[allow(clippy::too_many_arguments)]
    async fn record_lifecycle_outcome_allowing_in_memory(
        &self,
        gen: u64,
        correlation_id: &str,
        attention_id: Option<&str>,
        device_id: Option<&str>,
        outcome: &str,
        reason: Option<&str>,
        cause: Option<&str>,
        resolved_at: Option<DateTime<Utc>>,
    ) -> ConnectResult<bool> {
        match self
            .repo
            .record_pairing_lifecycle_outcome(
                &self.session_id,
                gen,
                correlation_id,
                attention_id,
                device_id,
                outcome,
                reason,
                cause,
                resolved_at,
            )
            .await
        {
            Ok(recorded) => Ok(recorded),
            Err(ConnectError::PairingNotFound)
                if self.pairing_engine.session_exists(&self.session_id) =>
            {
                Ok(true)
            }
            Err(err) => Err(err),
        }
    }

    async fn handle_begin_pre_auth_attempt(
        &mut self,
        header: &PairingCommandHeader,
    ) -> ConnectResult<PairingActorOutcome<PreAuthAttemptReservation>> {
        self.ensure_hydrated().await?;
        if let Some(rej) = self.check_pre_commit_live(header) {
            return Ok(rej);
        }
        let gen = self.state.session_generation.max(1);
        let (psk, mem_gen) = self
            .pairing_engine
            .begin_pre_auth_attempt(&self.session_id, &header.correlation_id)?;
        if mem_gen != gen {
            self.pairing_engine
                .release_pre_auth_attempt(&self.session_id, &header.correlation_id);
            return Ok(PairingActorOutcome::StaleGeneration {
                expected_generation: mem_gen,
                current_generation: gen,
            });
        }
        self.state.record_correlation(gen, &header.correlation_id);
        Ok(PairingActorOutcome::Applied(PreAuthAttemptReservation {
            session_generation: gen,
            psk,
        }))
    }

    async fn handle_record_failed_scan_attempt(
        &mut self,
        header: &PairingCommandHeader,
    ) -> ConnectResult<PairingActorOutcome<PairingScanAttemptResult>> {
        self.ensure_hydrated().await?;
        if let Some(rej) = self.check_pre_commit_live(header) {
            self.pairing_engine
                .release_pre_auth_attempt(&self.session_id, &header.correlation_id);
            return Ok(rej);
        }
        let gen = self.state.session_generation.max(1);
        let (attempt_count, mem_gen, _newly_counted) = self
            .pairing_engine
            .finish_pre_auth_attempt_failed(&self.session_id, &header.correlation_id)?;
        if mem_gen != gen {
            return Ok(PairingActorOutcome::StaleGeneration {
                expected_generation: mem_gen,
                current_generation: gen,
            });
        }
        if self
            .state
            .recorded_pre_auth_failures
            .insert(header.correlation_id.clone())
        {
            match self.repo.record_pairing_attempt(&self.session_id).await {
                Ok(_) | Err(ConnectError::PairingNotFound) => {}
                Err(err) => return Err(err),
            }
        }
        if attempt_count >= MAX_PAIRING_ATTEMPTS && self.state.active_attempt_correlation.is_none()
        {
            let _ = self
                .record_lifecycle_outcome_allowing_in_memory(
                    gen,
                    &header.correlation_id,
                    None,
                    None,
                    "failed",
                    Some("pairing attempt limit exceeded"),
                    Some("failed"),
                    Some(Utc::now()),
                )
                .await?;
            self.state.terminal_status = Some("failed".to_string());
        }
        self.state.record_correlation(gen, &header.correlation_id);
        Ok(PairingActorOutcome::Applied(PairingScanAttemptResult {
            attempt_count,
            session_generation: gen,
            correlation_id: header.correlation_id.clone(),
        }))
    }

    async fn handle_record_aborted_pre_auth_attempt(
        &mut self,
        header: &PairingCommandHeader,
        attempt_count: u32,
    ) -> ConnectResult<PairingActorOutcome<PairingScanAttemptResult>> {
        self.ensure_hydrated().await?;
        if let Some(rej) = self.check_pre_commit_live(header) {
            return Ok(rej);
        }
        let gen = self.state.session_generation.max(1);
        if self
            .state
            .recorded_pre_auth_failures
            .insert(header.correlation_id.clone())
        {
            match self.repo.record_pairing_attempt(&self.session_id).await {
                Ok(_) | Err(ConnectError::PairingNotFound) => {}
                Err(err) => return Err(err),
            }
        }
        if attempt_count >= MAX_PAIRING_ATTEMPTS && self.state.active_attempt_correlation.is_none()
        {
            let _ = self
                .record_lifecycle_outcome_allowing_in_memory(
                    gen,
                    &header.correlation_id,
                    None,
                    None,
                    "failed",
                    Some("pairing attempt limit exceeded"),
                    Some("failed"),
                    Some(Utc::now()),
                )
                .await?;
            self.state.terminal_status = Some("failed".to_string());
        }
        self.state.record_correlation(gen, &header.correlation_id);
        Ok(PairingActorOutcome::Applied(PairingScanAttemptResult {
            attempt_count,
            session_generation: gen,
            correlation_id: header.correlation_id.clone(),
        }))
    }

    async fn handle_mark_attempt_authenticated(
        &mut self,
        header: &PairingCommandHeader,
    ) -> ConnectResult<PairingActorOutcome<u64>> {
        self.ensure_hydrated().await?;
        if let Some(rej) = self.check_pre_commit_live(header) {
            self.pairing_engine
                .release_pre_auth_attempt(&self.session_id, &header.correlation_id);
            return Ok(rej);
        }
        let gen = self.state.session_generation.max(1);
        let verified_gen = self
            .pairing_engine
            .complete_pre_auth_attempt_authenticated(
                &self.session_id,
                Some(gen),
                &header.correlation_id,
            )?;
        self.state.active_attempt_correlation = Some(header.correlation_id.clone());
        self.state
            .record_correlation(verified_gen, &header.correlation_id);
        Ok(PairingActorOutcome::Applied(verified_gen))
    }

    async fn handle_record_scan_attempt(
        &mut self,
        header: &PairingCommandHeader,
    ) -> ConnectResult<PairingActorOutcome<PairingScanAttemptResult>> {
        self.ensure_hydrated().await?;
        if let Some(rej) = self.check_pre_commit_live(header) {
            return Ok(rej);
        }
        let gen = self.state.session_generation.max(1);
        let (attempt_count, mem_gen) = self
            .pairing_engine
            .record_remote_attempt_with_generation(&self.session_id)?;
        if mem_gen != gen {
            return Ok(PairingActorOutcome::StaleGeneration {
                expected_generation: mem_gen,
                current_generation: gen,
            });
        }
        match self.repo.record_pairing_attempt(&self.session_id).await {
            Ok(_) | Err(ConnectError::PairingNotFound) => {}
            Err(err) => return Err(err),
        }
        self.state.active_attempt_correlation = Some(header.correlation_id.clone());
        self.state.record_correlation(gen, &header.correlation_id);
        Ok(PairingActorOutcome::Applied(PairingScanAttemptResult {
            attempt_count,
            session_generation: gen,
            correlation_id: header.correlation_id.clone(),
        }))
    }

    async fn handle_advance_generation(
        &mut self,
        header: &PairingCommandHeader,
    ) -> ConnectResult<PairingActorOutcome<u64>> {
        self.ensure_hydrated().await?;
        if let Some(rej) = self.check_pre_commit_live(header) {
            return Ok(rej);
        }
        if let Ok(snap) = self.pairing_engine.snapshot(&self.session_id) {
            if !matches!(
                snap.status,
                PairingSessionStatus::Pending | PairingSessionStatus::Approved
            ) || snap.post_commit_stage.is_some()
                || snap.committed_generation.is_some()
            {
                return Err(ConnectError::PairingConsumed);
            }
        }
        let (effective, superseded_items) = match self
            .repo
            .advance_pairing_session_generation_with_superseded(
                &self.session_id,
                &header.correlation_id,
            )
            .await
        {
            Ok((db_gen, superseded)) => {
                let synced = match self
                    .pairing_engine
                    .sync_or_advance_session_generation(&self.session_id, db_gen)
                {
                    Ok(g) => g,
                    Err(ConnectError::PairingNotFound) => db_gen,
                    Err(err) => {
                        // Expiry or a waiter drop can win the in-memory race after
                        // SQLite already committed the superseded cards.
                        self.emit_attention(superseded).await;
                        return Err(err);
                    }
                };
                (synced.max(db_gen), superseded)
            }
            Err(ConnectError::PairingNotFound) => {
                let new_gen = self
                    .pairing_engine
                    .advance_session_generation(&self.session_id)?;
                let prev_gen = new_gen.saturating_sub(1).max(1);
                let superseded = self
                    .repo
                    .database()
                    .resolve_open_device_pairing_siblings_for_generation(
                        &self.session_id,
                        Some(prev_gen),
                        None,
                        serde_json::json!({
                            "approved": false,
                            "superseded": true,
                            "session_generation": prev_gen,
                            "superseded_by_generation": new_gen,
                            "cause": "superseded",
                            "reason": "superseded by newer pairing generation",
                        }),
                    )
                    .await
                    .unwrap_or_default();
                (new_gen, superseded)
            }
            Err(err) => return Err(err),
        };
        self.emit_attention(superseded_items).await;
        self.state.session_generation = effective;
        self.state.active_attempt_correlation = None;
        self.state.winning_attention_id = None;
        self.state
            .record_correlation(effective, &header.correlation_id);
        Ok(PairingActorOutcome::Applied(effective))
    }

    async fn handle_raise_attention(
        &mut self,
        header: &PairingCommandHeader,
        mut params: RaisePairingAttentionParams,
    ) -> ConnectResult<PairingActorOutcome<Option<opensui_protocol::AttentionItem>>> {
        self.ensure_hydrated().await?;
        if let Some(rej) = self.check_pre_commit_live(header) {
            return Ok(rej);
        }
        let gen = self.state.session_generation.max(1);
        if self.state.winning_attention_id.is_some()
            || self
                .pairing_engine
                .pairing_winner(&self.session_id)
                .is_some()
        {
            return Err(ConnectError::PairingConsumed);
        }
        if let Ok(status) = self.pairing_engine.status(&self.session_id) {
            if status != PairingSessionStatus::Pending {
                return Err(ConnectError::PairingConsumed);
            }
        }
        if params.bind_attempt_correlation {
            if let Some(active) = &self.state.active_attempt_correlation {
                if active != &header.correlation_id {
                    return Ok(PairingActorOutcome::StaleCorrelation {
                        correlation_id: header.correlation_id.clone(),
                        current_generation: gen,
                    });
                }
            }
        }
        if let Some(obj) = params.context.as_object_mut() {
            obj.insert("session_generation".into(), serde_json::json!(gen));
            obj.insert(
                "correlation_id".into(),
                serde_json::json!(&header.correlation_id),
            );
        }
        let created = self
            .repo
            .database()
            .create_device_pairing_attention_if_session_live(
                &params.agent_id,
                params.thread_id.as_deref(),
                params.delegated_task_id.as_deref(),
                &params.title,
                &params.summary,
                &params.options,
                params.context,
            )
            .await?;
        if let Some(item) = &created {
            let device_id = item
                .context
                .as_ref()
                .and_then(|c| c.get("device_id"))
                .and_then(|v| v.as_str());
            let _ = self
                .record_lifecycle_outcome_allowing_in_memory(
                    gen,
                    &header.correlation_id,
                    Some(&item.id),
                    device_id,
                    "claimed",
                    Some("pairing approval requested"),
                    None,
                    None,
                )
                .await;
            self.emit_attention([item.clone()]).await;
        }
        self.state.record_correlation(gen, &header.correlation_id);
        Ok(PairingActorOutcome::Applied(created))
    }

    async fn handle_resolve_attention(
        &mut self,
        header: &PairingCommandHeader,
        attention_id: &str,
        redacted_payload: serde_json::Value,
        use_claim_hook: bool,
    ) -> ConnectResult<PairingActorOutcome<PairingAttentionResolveTuple>> {
        self.ensure_hydrated().await?;
        if let Some(rej) = self.check_pre_commit_live(header) {
            return Ok(rej);
        }
        let gen = self.state.session_generation.max(1);
        let pairing_engine = Arc::clone(&self.pairing_engine);
        let session_id = self.session_id.clone();
        let choice_is_approve =
            redacted_payload.get("choice").and_then(|v| v.as_str()) == Some("Approve pairing");
        let is_reject =
            redacted_payload.get("choice").and_then(|v| v.as_str()) == Some("Reject pairing");

        let mut claimed_winner_gen: Option<u64> = None;
        let result = self
            .repo
            .database()
            .resolve_device_pairing_attention_item_with_claim_hook(
                attention_id,
                redacted_payload,
                |resolved_item| {
                    if !use_claim_hook || !choice_is_approve {
                        return Ok(Box::new(|_| {}));
                    }
                    let winner_gen = pairing_engine
                        .claim_pairing_winner_for_generation(
                            &session_id,
                            &resolved_item.id,
                            Some(gen),
                        )
                        .map_err(|err| err.to_string())?;
                    claimed_winner_gen = Some(winner_gen);
                    let session_for_recovery = session_id.clone();
                    let attention_for_recovery = resolved_item.id.clone();
                    let engine_for_recovery = Arc::clone(&pairing_engine);
                    Ok(Box::new(move |commit_state| match commit_state {
                        opensui_db::DevicePairingClaimCommitState::Committed => {
                            let _ = engine_for_recovery.record_pairing_winner(
                                &session_for_recovery,
                                &attention_for_recovery,
                            );
                        }
                        opensui_db::DevicePairingClaimCommitState::NotCommitted => {
                            engine_for_recovery.clear_pairing_winner_if_exact(
                                &session_for_recovery,
                                &attention_for_recovery,
                                winner_gen,
                            );
                        }
                        opensui_db::DevicePairingClaimCommitState::Indeterminate => {
                            engine_for_recovery.invalidate_session_for_generation(
                                &session_for_recovery,
                                Some(gen),
                            );
                        }
                    }))
                },
            )
            .await;

        let (item, mut siblings) = match result {
            Ok(pair) => pair,
            Err(err) => return Err(err.into()),
        };

        if choice_is_approve {
            self.state.winning_attention_id = Some(item.id.clone());
            let _ = self
                .record_lifecycle_outcome_allowing_in_memory(
                    gen,
                    &header.correlation_id,
                    Some(&item.id),
                    None,
                    "approved",
                    Some("pairing approved; waiting for enrollment commit"),
                    None,
                    item.resolved_at,
                )
                .await;
        } else if is_reject {
            let _ = self
                .pairing_engine
                .cancel_session_for_generation(&self.session_id, Some(gen));
            let _ = self
                .record_lifecycle_outcome_allowing_in_memory(
                    gen,
                    &header.correlation_id,
                    Some(&item.id),
                    None,
                    "rejected",
                    Some("pairing rejected by owner"),
                    Some("rejected"),
                    item.resolved_at,
                )
                .await;
            let reject_siblings = self
                .repo
                .database()
                .resolve_open_device_pairing_siblings_for_generation(
                    &self.session_id,
                    Some(gen),
                    Some(&item.id),
                    serde_json::json!({
                        "approved": false,
                        "reason": "rejected",
                        "cause": "rejected",
                        "sibling": true,
                        "session_generation": gen,
                    }),
                )
                .await
                .unwrap_or_default();
            siblings.extend(reject_siblings);
            self.state.terminal_status = Some("rejected".to_string());
        }

        self.emit_attention(std::iter::once(&item).chain(&siblings).cloned())
            .await;
        self.state.record_correlation(gen, &header.correlation_id);
        Ok(PairingActorOutcome::Applied((
            item,
            siblings,
            claimed_winner_gen,
        )))
    }

    async fn handle_commit_local_tofu(
        &mut self,
        header: &PairingCommandHeader,
        issuer: &IdentityKeypair,
        input: LocalTofuEnrollmentInput,
    ) -> ConnectResult<PairingActorOutcome<PersistedLocalTofuResult>> {
        self.ensure_hydrated().await?;
        if let Some(rej) = self.check_pre_commit_live(header) {
            return Ok(rej);
        }
        let gen = self.state.session_generation.max(1);
        let enrollment = self
            .pairing_engine
            .complete_local_tofu_enrollment_for_generation(issuer, input, Some(gen))?;
        let device = match self
            .repo
            .persist_trusted_local_device_enrollment_at_generation(
                &enrollment.grant.device_id,
                enrollment.new_device.clone(),
                Some(gen),
                Some(&header.correlation_id),
            )
            .await
        {
            Ok(dev) => dev,
            Err(err) => {
                self.pairing_engine
                    .invalidate_session_for_generation(&self.session_id, Some(gen));
                return Err(err);
            }
        };
        self.state.post_commit_stage = Some(PairingPostCommitStage::EnrollmentCommitted);
        self.state.post_commit_deadline = Some(Instant::now() + self.config.post_commit_grace);
        self.state.record_correlation(gen, &header.correlation_id);
        self.emit(PairingActorEvent::PairingStageChanged {
            pairing_session_id: self.session_id.clone(),
            session_generation: gen,
            post_commit_stage: PairingPostCommitStage::EnrollmentCommitted,
            device_id: device.id.clone(),
        });
        Ok(PairingActorOutcome::Applied(PersistedLocalTofuResult {
            enrollment,
            device,
            session_generation: gen,
        }))
    }

    async fn handle_commit_remote_enrollment(
        &mut self,
        header: &PairingCommandHeader,
        issuer: &IdentityKeypair,
        input: RemoteNoiseEnrollmentInput,
        connect_session: NewConnectSession,
        attention_id: Option<&str>,
    ) -> ConnectResult<PairingActorOutcome<PersistedRemoteEnrollmentResult>> {
        self.ensure_hydrated().await?;
        if let Some(rej) = self.check_pre_commit_live(header) {
            return Ok(rej);
        }
        let gen = self.state.session_generation.max(1);
        let enrollment = self
            .pairing_engine
            .complete_remote_noise_enrollment_for_generation(issuer, input, Some(gen))?;
        let persisted = match self
            .repo
            .persist_trusted_device_enrollment_with_outcome_and_generation(
                &enrollment.grant.device_id,
                enrollment.new_device.clone(),
                connect_session,
                attention_id,
                Some(gen),
                Some(&enrollment.transcript_hash_b64),
                Some(&header.correlation_id),
            )
            .await
        {
            Ok(persisted) => persisted,
            Err(err) => {
                self.pairing_engine
                    .invalidate_session_for_generation(&self.session_id, Some(gen));
                return Err(err);
            }
        };
        let sibling_resolution = serde_json::json!({
            "choice": "Approve pairing",
            "approved": false,
            "enrolled": false,
            "sibling": true,
            "session_generation": gen,
            "reason": "superseded by completed device enrollment",
        });
        let sibling_items = self
            .repo
            .database()
            .resolve_open_device_pairing_siblings_for_generation(
                &self.session_id,
                Some(gen),
                attention_id,
                sibling_resolution,
            )
            .await
            .unwrap_or_default();
        self.emit_attention(persisted.outcome_item.iter().chain(&sibling_items).cloned())
            .await;
        self.state.post_commit_stage = Some(PairingPostCommitStage::EnrollmentCommitted);
        self.state.post_commit_deadline = Some(Instant::now() + self.config.post_commit_grace);
        self.state.record_correlation(gen, &header.correlation_id);
        self.emit(PairingActorEvent::PairingStageChanged {
            pairing_session_id: self.session_id.clone(),
            session_generation: gen,
            post_commit_stage: PairingPostCommitStage::EnrollmentCommitted,
            device_id: persisted.device.id.clone(),
        });
        Ok(PairingActorOutcome::Applied(
            PersistedRemoteEnrollmentResult {
                enrollment,
                persisted,
                sibling_items,
            },
        ))
    }

    async fn handle_acknowledge_device(
        &mut self,
        header: &PairingCommandHeader,
        ack: DevicePairingAckV1,
    ) -> ConnectResult<PairingActorOutcome<PairingAckVerificationOutcome>> {
        self.ensure_hydrated().await?;
        let outcome = self
            .repo
            .verify_and_record_device_acknowledgement(
                &self.session_id,
                &ack,
                &header.correlation_id,
            )
            .await?;
        self.state.session_generation = outcome.session_generation;
        self.state.post_commit_stage = Some(outcome.post_commit_stage);
        self.pairing_engine.record_post_commit_stage(
            &self.session_id,
            outcome.session_generation,
            outcome.post_commit_stage,
        );
        self.state
            .record_correlation(outcome.session_generation, &header.correlation_id);
        if outcome.post_commit_stage != PairingPostCommitStage::Ready {
            self.state.post_commit_deadline = Some(Instant::now() + self.config.post_commit_grace);
        }
        if !outcome.idempotent_replay {
            self.emit(PairingActorEvent::PairingStageChanged {
                pairing_session_id: self.session_id.clone(),
                session_generation: outcome.session_generation,
                post_commit_stage: outcome.post_commit_stage,
                device_id: outcome.device_id.clone(),
            });
        }
        Ok(PairingActorOutcome::Applied(outcome))
    }

    async fn handle_mark_ready(
        &mut self,
        header: &PairingCommandHeader,
        device_id: &str,
        connect_session_id: &str,
    ) -> ConnectResult<PairingActorOutcome<Option<PairingReadyPromotionOutcome>>> {
        self.ensure_hydrated().await?;
        if let Some(rej) = self.check_generation(header) {
            return Ok(rej);
        }
        let outcome = self
            .repo
            .mark_pairing_ready_for_reconnect(
                device_id,
                connect_session_id,
                header.session_generation,
            )
            .await?;
        if let Some(promoted) = &outcome {
            self.state.session_generation = promoted.session_generation;
            self.state.post_commit_stage = Some(PairingPostCommitStage::Ready);
            self.pairing_engine.record_post_commit_stage(
                &self.session_id,
                promoted.session_generation,
                PairingPostCommitStage::Ready,
            );
            if !promoted.already_ready {
                self.emit(PairingActorEvent::PairingStageChanged {
                    pairing_session_id: self.session_id.clone(),
                    session_generation: promoted.session_generation,
                    post_commit_stage: PairingPostCommitStage::Ready,
                    device_id: promoted.device_id.clone(),
                });
            }
        }
        Ok(PairingActorOutcome::Applied(outcome))
    }

    async fn handle_record_disconnect(
        &mut self,
        header: &PairingCommandHeader,
        attention_id: Option<&str>,
        reason: Option<&str>,
    ) -> ConnectResult<PairingActorOutcome<PairingDisconnectResult>> {
        self.ensure_hydrated().await?;
        if let Some(rej) = self.check_pre_commit_live(header) {
            return Ok(rej);
        }
        let gen = self.state.session_generation.max(1);
        if let Some(active) = &self.state.active_attempt_correlation {
            let winner_matches = attention_id.is_some()
                && self.state.winning_attention_id.as_deref() == attention_id;
            let winner_unset_for_internal_drop = self.state.winning_attention_id.is_none()
                && attention_id.is_some()
                && header.correlation_id.starts_with("waiter-drop-disconnect_");
            if active != &header.correlation_id
                && !winner_matches
                && !winner_unset_for_internal_drop
            {
                return Ok(PairingActorOutcome::StaleCorrelation {
                    correlation_id: header.correlation_id.clone(),
                    current_generation: gen,
                });
            }
        }
        let reason_str = reason.unwrap_or("the phone disconnected before pairing finished");
        if let Some(att_id) = attention_id {
            self.pairing_engine
                .invalidate_session_for_waiter_drop_for_generation(
                    &self.session_id,
                    att_id,
                    Some(gen),
                );
        } else {
            self.pairing_engine
                .invalidate_session_for_generation(&self.session_id, Some(gen));
        }
        let recorded = self
            .record_lifecycle_outcome_allowing_in_memory(
                gen,
                &header.correlation_id,
                attention_id,
                None,
                "disconnected",
                Some(reason_str),
                Some("disconnected"),
                Some(Utc::now()),
            )
            .await?;
        if !recorded {
            if let Some(durable) = self.repo.pairing_outcome_snapshot(&self.session_id).await? {
                if let Some(stage) = durable.post_commit_stage {
                    self.state.post_commit_stage = Some(stage);
                    return Ok(PairingActorOutcome::AlreadyCommitted {
                        current_generation: durable.session_generation,
                        stage,
                    });
                }
            }
            return Ok(PairingActorOutcome::Applied(PairingDisconnectResult {
                disconnected: false,
                updated_item: None,
                sibling_items: Vec::new(),
            }));
        }
        let mut updated_item = None;
        if let Some(att_id) = attention_id {
            updated_item = self
                .repo
                .database()
                .commit_device_pairing_enrollment_outcome(att_id, false, reason_str)
                .await?;
        }
        let sibling_items = self
            .repo
            .database()
            .resolve_open_device_pairing_siblings_for_generation(
                &self.session_id,
                Some(gen),
                attention_id,
                serde_json::json!({
                    "approved": false,
                    "enrolled": false,
                    "cause": "disconnected",
                    "session_generation": gen,
                    "reason": reason_str,
                }),
            )
            .await
            .unwrap_or_default();
        self.emit_attention(updated_item.iter().chain(&sibling_items).cloned())
            .await;
        self.state.terminal_status = Some("disconnected".to_string());
        self.state.record_correlation(gen, &header.correlation_id);
        Ok(PairingActorOutcome::Applied(PairingDisconnectResult {
            disconnected: true,
            updated_item,
            sibling_items,
        }))
    }

    async fn handle_record_failure(
        &mut self,
        header: &PairingCommandHeader,
        attention_id: Option<&str>,
        reason: &str,
    ) -> ConnectResult<PairingActorOutcome<PairingFailureResult>> {
        self.ensure_hydrated().await?;
        if let Some(rej) = self.check_pre_commit_live(header) {
            return Ok(rej);
        }
        let gen = self.state.session_generation.max(1);
        if let Some(active) = &self.state.active_attempt_correlation {
            let winner_mismatch = self
                .state
                .winning_attention_id
                .as_deref()
                .is_some_and(|w| Some(w) != attention_id);
            let is_internal_enroll_fail =
                header.correlation_id.starts_with("enroll-fail_") && attention_id.is_some();
            if active != &header.correlation_id
                && (winner_mismatch
                    || (!is_internal_enroll_fail
                        && self.state.winning_attention_id.as_deref() != attention_id))
            {
                return Ok(PairingActorOutcome::StaleCorrelation {
                    correlation_id: header.correlation_id.clone(),
                    current_generation: gen,
                });
            }
        }
        self.pairing_engine
            .invalidate_session_for_generation(&self.session_id, Some(gen));
        let recorded = self
            .record_lifecycle_outcome_allowing_in_memory(
                gen,
                &header.correlation_id,
                attention_id,
                None,
                "failed",
                Some(reason),
                Some("failed"),
                Some(Utc::now()),
            )
            .await?;
        if !recorded {
            return Ok(PairingActorOutcome::Applied(PairingFailureResult {
                recorded: false,
                updated_item: None,
                sibling_items: Vec::new(),
            }));
        }
        let mut updated_item = None;
        if let Some(att_id) = attention_id {
            updated_item = self
                .repo
                .database()
                .commit_device_pairing_enrollment_outcome(att_id, false, reason)
                .await?;
        }
        let sibling_items = self
            .repo
            .database()
            .resolve_open_device_pairing_siblings_for_generation(
                &self.session_id,
                Some(gen),
                attention_id,
                serde_json::json!({
                    "approved": false,
                    "enrolled": false,
                    "cause": "failed",
                    "session_generation": gen,
                    "reason": reason,
                }),
            )
            .await
            .unwrap_or_default();
        self.emit_attention(updated_item.iter().chain(&sibling_items).cloned())
            .await;
        self.state.terminal_status = Some("failed".to_string());
        self.state.record_correlation(gen, &header.correlation_id);
        Ok(PairingActorOutcome::Applied(PairingFailureResult {
            recorded: true,
            updated_item,
            sibling_items,
        }))
    }

    async fn handle_reject_session(
        &mut self,
        header: &PairingCommandHeader,
        attention_id: Option<&str>,
    ) -> ConnectResult<PairingActorOutcome<bool>> {
        self.ensure_hydrated().await?;
        if let Some(rej) = self.check_pre_commit_live(header) {
            return Ok(rej);
        }
        let gen = self.state.session_generation.max(1);
        let _ = self
            .pairing_engine
            .cancel_session_for_generation(&self.session_id, Some(gen));
        let recorded = self
            .record_lifecycle_outcome_allowing_in_memory(
                gen,
                &header.correlation_id,
                attention_id,
                None,
                "rejected",
                Some("pairing rejected by owner"),
                Some("rejected"),
                Some(Utc::now()),
            )
            .await?;
        if recorded {
            self.state.terminal_status = Some("rejected".to_string());
            let siblings = self
                .repo
                .database()
                .resolve_open_device_pairing_siblings_for_generation(
                    &self.session_id,
                    Some(gen),
                    attention_id,
                    serde_json::json!({
                        "approved": false,
                        "reason": "rejected",
                        "cause": "rejected",
                        "sibling": true,
                        "session_generation": gen,
                    }),
                )
                .await
                .unwrap_or_default();
            self.emit_attention(siblings).await;
        }
        self.state.record_correlation(gen, &header.correlation_id);
        Ok(PairingActorOutcome::Applied(recorded))
    }

    async fn handle_expire(
        &mut self,
        header: &PairingCommandHeader,
    ) -> ConnectResult<PairingActorOutcome<bool>> {
        self.ensure_hydrated().await?;
        if let Some(rej) = self.check_pre_commit_live(header) {
            return Ok(rej);
        }
        let gen = self.state.session_generation.max(1);
        self.pairing_engine
            .invalidate_session_for_generation(&self.session_id, Some(gen));
        let recorded = self
            .record_lifecycle_outcome_allowing_in_memory(
                gen,
                &header.correlation_id,
                None,
                None,
                "expired",
                Some("pairing session expired"),
                Some("expired"),
                Some(Utc::now()),
            )
            .await?;
        if recorded {
            self.state.terminal_status = Some("expired".to_string());
            let siblings = self
                .repo
                .database()
                .resolve_open_device_pairing_siblings_for_generation(
                    &self.session_id,
                    Some(gen),
                    None,
                    serde_json::json!({
                        "expired": true,
                        "approved": false,
                        "cause": "expired",
                        "session_generation": gen,
                        "reason": "pairing session expired",
                    }),
                )
                .await
                .unwrap_or_default();
            self.emit_attention(siblings).await;
        }
        Ok(PairingActorOutcome::Applied(recorded))
    }

    async fn handle_cancel(
        &mut self,
        header: &PairingCommandHeader,
    ) -> ConnectResult<ConnectPairingCancellation> {
        self.ensure_hydrated().await?;
        if let Some(db_gen) = self
            .repo
            .load_pairing_session_generation(&self.session_id)
            .await?
        {
            if db_gen > self.state.session_generation {
                self.state.session_generation = db_gen;
                self.pairing_engine
                    .sync_session_generation(&self.session_id, db_gen);
            }
        }
        let current_gen = self.state.session_generation.max(1);
        if let Some(expected) = header.session_generation {
            if expected < current_gen {
                if let Some(durable) = self.repo.pairing_outcome_snapshot(&self.session_id).await? {
                    return Ok(ConnectPairingCancellation {
                        status: if durable.enrolled {
                            ConnectPairingCancellationStatus::EnrollmentCommitted
                        } else if durable.cancelled {
                            ConnectPairingCancellationStatus::AlreadyCancelled
                        } else {
                            ConnectPairingCancellationStatus::StaleGeneration
                        },
                        session_generation: current_gen,
                        cancelled_at: if durable.cancelled {
                            durable.resolved_at
                        } else {
                            None
                        },
                        enrollment_committed: durable.enrolled,
                        post_commit_stage: durable.post_commit_stage,
                        committed_at: durable.committed_at,
                        acknowledged_at: durable.acknowledged_at,
                        ready_at: durable.ready_at,
                        stale_generation: true,
                        preexisting_terminal: true,
                        device_id: durable.device_id,
                        attention_items: Vec::new(),
                    });
                }
                return Ok(ConnectPairingCancellation {
                    status: if self.state.post_commit_stage.is_some() {
                        ConnectPairingCancellationStatus::EnrollmentCommitted
                    } else {
                        ConnectPairingCancellationStatus::StaleGeneration
                    },
                    session_generation: current_gen,
                    cancelled_at: None,
                    enrollment_committed: self.state.post_commit_stage.is_some(),
                    post_commit_stage: self.state.post_commit_stage,
                    committed_at: None,
                    acknowledged_at: None,
                    ready_at: None,
                    stale_generation: true,
                    preexisting_terminal: true,
                    device_id: None,
                    attention_items: Vec::new(),
                });
            }
        }

        let target_gen = header.session_generation.unwrap_or(current_gen);
        let mem_outcome = match self
            .pairing_engine
            .cancel_session_for_generation(&self.session_id, Some(target_gen))
        {
            Ok(outcome) => Some(outcome),
            Err(ConnectError::PairingNotFound) => None,
            Err(err) => return Err(err),
        };
        if let Some(GenerationCancelMemoryOutcome::StaleGeneration { current_generation }) =
            mem_outcome
        {
            self.state.session_generation = current_generation;
            let durable = self.repo.pairing_outcome_snapshot(&self.session_id).await?;
            return Ok(ConnectPairingCancellation {
                status: if durable.as_ref().is_some_and(|d| d.enrolled) {
                    ConnectPairingCancellationStatus::EnrollmentCommitted
                } else {
                    ConnectPairingCancellationStatus::StaleGeneration
                },
                session_generation: current_generation,
                cancelled_at: None,
                enrollment_committed: durable.as_ref().is_some_and(|d| d.enrolled),
                post_commit_stage: durable.as_ref().and_then(|d| d.post_commit_stage),
                committed_at: durable.as_ref().and_then(|d| d.committed_at),
                acknowledged_at: durable.as_ref().and_then(|d| d.acknowledged_at),
                ready_at: durable.as_ref().and_then(|d| d.ready_at),
                stale_generation: true,
                preexisting_terminal: true,
                device_id: durable.and_then(|d| d.device_id),
                attention_items: Vec::new(),
            });
        }

        let cancellation = self
            .repo
            .cancel_pairing_session_for_generation(
                &self.session_id,
                Some(target_gen),
                &header.correlation_id,
            )
            .await?;

        self.emit_attention(cancellation.attention_items.iter().cloned())
            .await;
        if let Some(stage) = cancellation.post_commit_stage {
            self.state.post_commit_stage = Some(stage);
        } else if !cancellation.stale_generation {
            self.state.terminal_status = Some(cancellation.status.as_str().to_string());
        }
        self.state
            .record_correlation(current_gen, &header.correlation_id);
        Ok(cancellation)
    }

    async fn handle_snapshot(&mut self) -> ConnectResult<PairingActorStateSnapshot> {
        self.ensure_hydrated().await?;
        let durable = self.repo.pairing_outcome_snapshot(&self.session_id).await?;
        Ok(PairingActorStateSnapshot {
            pairing_session_id: self.session_id.clone(),
            session_generation: self.state.session_generation.max(1),
            active_correlation_id: self.state.active_attempt_correlation.clone(),
            post_commit_stage: self.state.post_commit_stage,
            terminal_status: self.state.terminal_status.clone(),
            durable,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use chrono::{Duration as ChronoDuration, Utc};
    use opensui_db::Database;

    use super::*;
    use crate::identity::{DeviceIdentityV1, IdentityKeypair};
    use crate::noise::{connect_prologue, sas_from_transcript_hash, NoiseHandshake};
    use crate::pairing::{PairingSessionConfig, PairingSessionStatus};
    use crate::repo::NewPairingSessionMetadata;

    async fn test_repo() -> ConnectRepository {
        let db = Database::connect_in_memory().await.unwrap();
        ConnectRepository::new(db)
    }

    fn device_identity_for(
        identity: &IdentityKeypair,
        device_id: &str,
        label: &str,
    ) -> DeviceIdentityV1 {
        DeviceIdentityV1 {
            device_id: device_id.to_string(),
            label: label.to_string(),
            platform: crate::DevicePlatform::Ios,
            app_version: "1.0".to_string(),
            noise_public_key: identity.noise_public_key_b64(),
            signing_public_key: identity.signing_public_key_b64(),
        }
    }

    async fn create_registered_session(
        registry: &PairingActorRegistry,
        env_id: &str,
        ttl: Duration,
    ) -> (IdentityKeypair, crate::pairing::PairingOffer) {
        let host = IdentityKeypair::generate();
        let mut config =
            PairingSessionConfig::new(env_id.to_string(), host.noise_fingerprint(true));
        config.environment_noise_public_key = Some(host.noise_public_key_b64());
        config.relay_url = Some("wss://relay.opensui.test/v1/connect".to_string());
        config.ttl = ttl;
        config.requires_approval = true;
        let offer = registry.pairing_engine().create_session(config).unwrap();
        registry
            .repo()
            .insert_pairing_session_metadata_with_id(
                &offer.session_id,
                NewPairingSessionMetadata {
                    environment_id: env_id.to_string(),
                    code_hash: None,
                    lookup_key_hash: Some(offer.lookup_key_hash.clone()),
                    psk_secret_ref: "test-ephemeral".to_string(),
                    routes: serde_json::json!([]),
                    scopes: vec!["sessions.read".to_string()],
                    requires_approval: true,
                    expires_at: offer.expires_at,
                },
                offer.session_generation,
            )
            .await
            .unwrap();
        registry
            .register_session(
                &offer.session_id,
                PairingCommandHeader::new(offer.session_generation, "register-test"),
                RegisterPairingActorSession {
                    expires_at: offer.expires_at,
                    session_generation: offer.session_generation,
                },
            )
            .await
            .unwrap();
        (host, offer)
    }

    #[tokio::test]
    async fn stale_generation_and_correlation_commands_are_deterministic_noops() {
        let repo = test_repo().await;
        let engine = Arc::new(PairingEngine::new());
        let registry = Arc::new(PairingActorRegistry::new(Arc::clone(&engine), repo.clone()));
        let (_host, offer) =
            create_registered_session(&registry, "env_1", Duration::from_secs(60)).await;

        let scan1 = registry
            .record_scan_attempt(&offer.session_id, PairingCommandHeader::new(1, "stream-1"))
            .await
            .unwrap();
        assert!(matches!(scan1, PairingActorOutcome::Applied(r) if r.session_generation == 1));

        // Same generation, newer stream correlation supersedes stream-1.
        let scan2 = registry
            .record_scan_attempt(&offer.session_id, PairingCommandHeader::new(1, "stream-2"))
            .await
            .unwrap();
        assert!(matches!(scan2, PairingActorOutcome::Applied(r) if r.correlation_id == "stream-2"));

        // Delayed disconnect from superseded stream-1 is rejected as stale correlation.
        let stale_disc = registry
            .record_disconnect(
                &offer.session_id,
                PairingCommandHeader::new(1, "stream-1"),
                None,
                Some("delayed disconnect"),
            )
            .await
            .unwrap();
        assert!(matches!(
            stale_disc,
            PairingActorOutcome::StaleCorrelation { .. }
        ));
        assert_eq!(
            engine.status(&offer.session_id).unwrap(),
            PairingSessionStatus::Pending
        );

        // Retry advances epoch from generation 1 -> generation 2.
        let adv = registry
            .advance_generation(&offer.session_id, PairingCommandHeader::new(1, "retry-2"))
            .await
            .unwrap();
        assert!(matches!(adv, PairingActorOutcome::Applied(2)));

        // Delayed cancel carrying generation 1 cannot cancel generation 2.
        let stale_cancel = registry
            .cancel_session(
                &offer.session_id,
                PairingCommandHeader::new(1, "cancel-gen1"),
            )
            .await
            .unwrap();
        assert!(stale_cancel.stale_generation);
        assert!(!stale_cancel.cancelled_at.is_some());
        assert_eq!(
            engine.status(&offer.session_id).unwrap(),
            PairingSessionStatus::Pending
        );

        registry.shutdown_and_drain(Duration::from_secs(1)).await;
    }

    #[tokio::test]
    async fn full_remote_lifecycle_ack_and_ready_clean_up_actors() {
        let repo = test_repo().await;
        let engine = Arc::new(PairingEngine::new());
        let registry = Arc::new(PairingActorRegistry::with_config(
            Arc::clone(&engine),
            repo.clone(),
            PairingActorConfig {
                channel_capacity: 32,
                post_commit_grace: Duration::from_secs(5),
                idle_ttl_fallback: Duration::from_secs(60),
                max_active_actors: 256,
            },
        ));
        let (host, offer) =
            create_registered_session(&registry, "env_1", Duration::from_secs(60)).await;
        let phone = IdentityKeypair::generate();

        let prologue = connect_prologue("env_1", "pairing");
        let mut hs_phone =
            NoiseHandshake::new_initiator(&phone, offer.psk.as_bytes(), &prologue).unwrap();
        let mut hs_host =
            NoiseHandshake::new_responder(&host, offer.psk.as_bytes(), &prologue).unwrap();
        let m1 = hs_phone.write_message(&[]).unwrap();
        hs_host.read_message(&m1).unwrap();
        let m2 = hs_host.write_message(&[]).unwrap();
        hs_phone.read_message(&m2).unwrap();
        let m3 = hs_phone.write_message(&[]).unwrap();
        hs_host.read_message(&m3).unwrap();
        let transcript_hash = hs_host.transcript_hash();
        let sas = sas_from_transcript_hash(&transcript_hash);
        let tx_hash_b64 = crate::identity::encode_b64u(&transcript_hash);

        let device = device_identity_for(&phone, "dev_phone_1", "Phone");
        let committed = registry
            .commit_remote_enrollment(
                &offer.session_id,
                PairingCommandHeader::new(1, "stream-commit"),
                host.clone(),
                RemoteNoiseEnrollmentInput {
                    pairing_session_id: offer.session_id.clone(),
                    environment_id: "env_1".to_string(),
                    device,
                    requested_scopes: vec!["sessions.read".to_string()],
                    parent_scopes: vec!["sessions.read".to_string()],
                    transcript_hash,
                    handshake_sas: sas.clone(),
                    host_approved_sas: sas,
                    device_expires_at: None,
                },
                NewConnectSession {
                    device_id: "dev_phone_1".to_string(),
                    environment_id: "env_1".to_string(),
                    noise_session_id: "ns_1".to_string(),
                    transcript_hash: tx_hash_b64.clone(),
                    route_kind: "relay".to_string(),
                    remote_addr_hash: None,
                    protocol_version: 1,
                    expires_at: Some(Utc::now() + ChronoDuration::minutes(10)),
                },
                None,
            )
            .await
            .unwrap();
        let PairingActorOutcome::Applied(committed) = committed else {
            panic!("expected applied commit");
        };
        assert_eq!(
            committed.persisted.post_commit_stage,
            PairingPostCommitStage::EnrollmentCommitted
        );

        // Stale gen-1 cancellation after commit cannot overwrite committed floor.
        let post_cancel = registry
            .cancel_session(
                &offer.session_id,
                PairingCommandHeader::new(1, "late-cancel"),
            )
            .await
            .unwrap();
        assert!(post_cancel.enrollment_committed);
        assert_eq!(
            post_cancel.post_commit_stage,
            Some(PairingPostCommitStage::EnrollmentCommitted)
        );

        // Forged ack signed by wrong key fails closed.
        let wrong_key = IdentityKeypair::generate();
        let forged_ack = DevicePairingAckV1::sign(
            &wrong_key,
            "dev_phone_1",
            &offer.session_id,
            1,
            &tx_hash_b64,
        );
        let err = registry
            .acknowledge_device(
                &offer.session_id,
                PairingCommandHeader::new(1, "forged-ack"),
                forged_ack,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, ConnectError::DeviceAcknowledgementFailed(_)));

        // Valid ack advances enrollment_committed -> device_acknowledged.
        let valid_ack =
            DevicePairingAckV1::sign(&phone, "dev_phone_1", &offer.session_id, 1, &tx_hash_b64);
        let acked = registry
            .acknowledge_device(
                &offer.session_id,
                PairingCommandHeader::new(1, "valid-ack"),
                valid_ack,
            )
            .await
            .unwrap();
        let PairingActorOutcome::Applied(ack_outcome) = acked else {
            panic!("expected ack outcome");
        };
        assert_eq!(
            ack_outcome.post_commit_stage,
            PairingPostCommitStage::DeviceAcknowledged
        );

        // First authenticated reconnect promotes device_acknowledged -> ready and tears down actor.
        let ready = registry
            .mark_ready(
                &offer.session_id,
                PairingCommandHeader::new(1, "reconnect-1"),
                "dev_phone_1",
                "csess_reconnect_1",
            )
            .await
            .unwrap();
        assert!(matches!(
            ready,
            PairingActorOutcome::Applied(Some(ref r)) if r.post_commit_stage == PairingPostCommitStage::Ready
        ));

        // Give the actor task a brief tick to finish draining and cleaning up.
        tokio::time::sleep(Duration::from_millis(25)).await;
        assert_eq!(registry.active_actor_count(), 0);
        assert_eq!(registry.live_task_count(), 0);
    }

    #[tokio::test]
    async fn post_commit_actor_exits_after_grace_and_hydrates_on_restart() {
        let repo = test_repo().await;
        let engine = Arc::new(PairingEngine::new());
        let registry = Arc::new(PairingActorRegistry::with_config(
            Arc::clone(&engine),
            repo.clone(),
            PairingActorConfig {
                channel_capacity: 16,
                post_commit_grace: Duration::from_millis(30),
                idle_ttl_fallback: Duration::from_secs(60),
                max_active_actors: 256,
            },
        ));
        let (host, offer) =
            create_registered_session(&registry, "env_1", Duration::from_secs(60)).await;
        let phone = IdentityKeypair::generate();
        let dev_id = device_identity_for(&phone, "dev_local_1", "Local");
        let committed = registry
            .commit_local_tofu(
                &offer.session_id,
                PairingCommandHeader::new(1, "local-commit"),
                host,
                LocalTofuEnrollmentInput {
                    pairing_session_id: offer.session_id.clone(),
                    environment_id: "env_1".to_string(),
                    device: dev_id,
                    requested_scopes: vec!["sessions.read".to_string()],
                    parent_scopes: vec!["sessions.read".to_string()],
                    device_expires_at: None,
                },
            )
            .await
            .unwrap();
        assert!(matches!(committed, PairingActorOutcome::Applied(_)));

        // Actor cleans up automatically after bounded grace without losing SQLite committed floor.
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(registry.active_actor_count(), 0);
        assert_eq!(registry.live_task_count(), 0);

        // Simulated restart with fresh empty PairingEngine + fresh registry still promotes to ready!
        let fresh_registry = Arc::new(PairingActorRegistry::new(
            Arc::new(PairingEngine::new()),
            repo.clone(),
        ));
        let snap = fresh_registry.snapshot(&offer.session_id).await.unwrap();
        assert_eq!(
            snap.post_commit_stage,
            Some(PairingPostCommitStage::EnrollmentCommitted)
        );
        let ready = fresh_registry
            .mark_ready(
                &offer.session_id,
                PairingCommandHeader::new(1, "restart-reconnect"),
                "dev_local_1",
                "csess_restart_1",
            )
            .await
            .unwrap();
        assert!(matches!(
            ready,
            PairingActorOutcome::Applied(Some(ref r)) if r.post_commit_stage == PairingPostCommitStage::Ready
        ));
        tokio::time::sleep(Duration::from_millis(25)).await;
        assert_eq!(fresh_registry.active_actor_count(), 0);
        assert_eq!(fresh_registry.live_task_count(), 0);
    }

    #[tokio::test]
    async fn expired_session_actor_auto_terminates_without_leaking_tasks() {
        let repo = test_repo().await;
        let engine = Arc::new(PairingEngine::new());
        let registry = Arc::new(PairingActorRegistry::new(engine, repo));
        let (_host, offer) =
            create_registered_session(&registry, "env_1", Duration::from_millis(30)).await;
        tokio::time::sleep(Duration::from_millis(90)).await;
        assert_eq!(registry.active_actor_count(), 0);
        assert_eq!(registry.live_task_count(), 0);
        let snap = registry.snapshot(&offer.session_id).await.unwrap();
        assert_eq!(
            snap.durable.as_ref().map(|d| d.status.as_str()),
            Some("expired")
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
        assert_eq!(registry.active_actor_count(), 0);
        assert_eq!(registry.live_task_count(), 0);
    }

    #[tokio::test]
    async fn concurrent_commands_serialize_without_race_or_task_leaks() {
        let repo = test_repo().await;
        let engine = Arc::new(PairingEngine::new());
        let registry = Arc::new(PairingActorRegistry::new(Arc::clone(&engine), repo.clone()));
        let (host, offer) =
            create_registered_session(&registry, "env_1", Duration::from_secs(60)).await;
        let phone = IdentityKeypair::generate();
        let dev_id = device_identity_for(&phone, "dev_conc_1", "Concurrent Phone");

        // Launch concurrent local-tofu commit + multiple cancellations against the same session.
        // Exactly one winner must take effect cleanly without panics, double-enrollments, or leaks.
        let mut set = tokio::task::JoinSet::new();
        {
            let reg = Arc::clone(&registry);
            let sid = offer.session_id.clone();
            let host_clone = host.clone();
            set.spawn(async move {
                let _ = reg
                    .commit_local_tofu(
                        &sid,
                        PairingCommandHeader::new(1, "conc-commit"),
                        host_clone,
                        LocalTofuEnrollmentInput {
                            pairing_session_id: sid.clone(),
                            environment_id: "env_1".to_string(),
                            device: dev_id,
                            requested_scopes: vec!["sessions.read".to_string()],
                            parent_scopes: vec!["sessions.read".to_string()],
                            device_expires_at: None,
                        },
                    )
                    .await;
            });
        }
        for i in 0..10 {
            let reg = Arc::clone(&registry);
            let sid = offer.session_id.clone();
            set.spawn(async move {
                let _ = reg
                    .cancel_session(
                        &sid,
                        PairingCommandHeader::new(1, format!("conc-cancel-{i}")),
                    )
                    .await;
            });
        }
        while let Some(joined) = set.join_next().await {
            joined.unwrap();
        }

        // Regardless of scheduling order, SQLite & actor snapshot agree on a single honest outcome
        // (`enrolled` or `cancelled`), and shutting down leaks zero actors or background tasks.
        let snap = registry.snapshot(&offer.session_id).await.unwrap();
        let durable = snap.durable.unwrap();
        assert!(
            durable.enrolled || durable.cancelled,
            "expected deterministic single terminal state, got {durable:?}"
        );
        let remaining = registry.shutdown_and_drain(Duration::from_secs(1)).await;
        assert_eq!(remaining, 0);
        assert_eq!(registry.active_actor_count(), 0);
        assert_eq!(registry.live_task_count(), 0);
    }

    #[tokio::test]
    async fn unknown_session_spawns_zero_actors_and_writes_zero_orphan_rows() {
        let repo = test_repo().await;
        let engine = Arc::new(PairingEngine::new());
        let registry = Arc::new(PairingActorRegistry::new(Arc::clone(&engine), repo.clone()));

        for sid in ["pair_unknown_1", "pair_unknown_2", "pair_unknown_3"] {
            let scan_err = registry
                .begin_pre_auth_attempt(sid, PairingCommandHeader::current("scan-unknown"))
                .await
                .unwrap_err();
            assert!(matches!(scan_err, ConnectError::PairingNotFound));

            let snap_err = registry.snapshot(sid).await.unwrap_err();
            assert!(matches!(snap_err, ConnectError::PairingNotFound));

            let cancel_err = registry
                .cancel_session(sid, PairingCommandHeader::current("cancel-unknown"))
                .await
                .unwrap_err();
            assert!(matches!(cancel_err, ConnectError::PairingNotFound));
        }

        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(registry.active_actor_count(), 0);
        assert_eq!(registry.live_task_count(), 0);
        let outcomes: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM connect_pairing_outcomes")
            .fetch_one(repo.database().pool())
            .await
            .unwrap();
        let cancels: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM connect_pairing_cancellations")
            .fetch_one(repo.database().pool())
            .await
            .unwrap();
        assert_eq!(outcomes, 0);
        assert_eq!(cancels, 0);
    }

    #[tokio::test]
    async fn max_active_actors_cap_fails_closed_for_new_sessions() {
        let repo = test_repo().await;
        let engine = Arc::new(PairingEngine::new());
        let registry = Arc::new(PairingActorRegistry::with_config(
            Arc::clone(&engine),
            repo.clone(),
            PairingActorConfig {
                channel_capacity: 16,
                post_commit_grace: Duration::from_secs(5),
                idle_ttl_fallback: Duration::from_secs(60),
                max_active_actors: 2,
            },
        ));

        let (_h1, offer1) =
            create_registered_session(&registry, "env_1", Duration::from_secs(60)).await;
        let (_h2, offer2) =
            create_registered_session(&registry, "env_1", Duration::from_secs(60)).await;
        assert_eq!(registry.active_actor_count(), 2);

        // Creating a third valid session fails closed at the actor cap.
        let host3 = IdentityKeypair::generate();
        let cfg3 = PairingSessionConfig::new("env_1", host3.noise_fingerprint(true));
        let offer3 = engine.create_session(cfg3).unwrap();
        repo.insert_pairing_session_metadata_with_id(
            &offer3.session_id,
            NewPairingSessionMetadata {
                environment_id: "env_1".into(),
                code_hash: None,
                lookup_key_hash: Some(offer3.lookup_key_hash.clone()),
                psk_secret_ref: "test-ephemeral".into(),
                routes: serde_json::json!([]),
                scopes: vec!["sessions.read".into()],
                requires_approval: true,
                expires_at: offer3.expires_at,
            },
            1,
        )
        .await
        .unwrap();

        let cap_err = registry.snapshot(&offer3.session_id).await.unwrap_err();
        assert!(matches!(
            cap_err,
            ConnectError::PairingActorCapacityExceeded
        ));
        assert_eq!(registry.active_actor_count(), 2);

        // Existing actors remain reachable even when the cap is full.
        assert_eq!(
            registry
                .snapshot(&offer1.session_id)
                .await
                .unwrap()
                .session_generation,
            1
        );
        assert_eq!(
            registry
                .snapshot(&offer2.session_id)
                .await
                .unwrap()
                .session_generation,
            1
        );

        let remaining = registry.shutdown_and_drain(Duration::from_secs(1)).await;
        assert_eq!(remaining, 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn actor_exit_drain_preserves_strict_single_actor_serialization() {
        let repo = test_repo().await;
        let engine = Arc::new(PairingEngine::new());
        let registry = Arc::new(PairingActorRegistry::with_config(
            Arc::clone(&engine),
            repo.clone(),
            PairingActorConfig {
                channel_capacity: 64,
                post_commit_grace: Duration::from_millis(10),
                idle_ttl_fallback: Duration::from_secs(60),
                max_active_actors: 64,
            },
        ));
        let (host, offer) =
            create_registered_session(&registry, "env_1", Duration::from_secs(60)).await;
        let phone = IdentityKeypair::generate();
        let dev_id = device_identity_for(&phone, "dev_serial_1", "Serial Phone");

        // Commit local TOFU so the actor enters its very short post-commit grace and exits
        // repeatedly while concurrent `mark_ready` and `snapshot` commands race exit/re-entry.
        let committed = registry
            .commit_local_tofu(
                &offer.session_id,
                PairingCommandHeader::new(1, "commit-serial"),
                host,
                LocalTofuEnrollmentInput {
                    pairing_session_id: offer.session_id.clone(),
                    environment_id: "env_1".to_string(),
                    device: dev_id,
                    requested_scopes: vec!["sessions.read".to_string()],
                    parent_scopes: vec!["sessions.read".to_string()],
                    device_expires_at: None,
                },
            )
            .await
            .unwrap();
        assert!(matches!(committed, PairingActorOutcome::Applied(_)));

        let max_observed_tasks = Arc::new(AtomicUsize::new(0));
        let mut set = tokio::task::JoinSet::new();
        for i in 0..32 {
            let reg = Arc::clone(&registry);
            let sid = offer.session_id.clone();
            let max_tasks = Arc::clone(&max_observed_tasks);
            set.spawn(async move {
                if i % 3 == 0 {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                let count = reg.live_task_count();
                max_tasks.fetch_max(count, Ordering::AcqRel);
                if i % 2 == 0 {
                    let _ = reg.snapshot(&sid).await.unwrap();
                } else {
                    let _ = reg
                        .mark_ready(
                            &sid,
                            PairingCommandHeader::new(1, format!("ready-{i}")),
                            "dev_serial_1",
                            &format!("csess_{i}"),
                        )
                        .await
                        .unwrap();
                }
                let count_after = reg.live_task_count();
                max_tasks.fetch_max(count_after, Ordering::AcqRel);
            });
        }
        while let Some(joined) = set.join_next().await {
            joined.unwrap();
        }
        assert!(
            max_observed_tasks.load(Ordering::Acquire) <= 1,
            "observed concurrent actors for a single pairing session: {}",
            max_observed_tasks.load(Ordering::Acquire)
        );
        let snap = registry.snapshot(&offer.session_id).await.unwrap();
        assert_eq!(snap.post_commit_stage, Some(PairingPostCommitStage::Ready));
        let remaining = registry.shutdown_and_drain(Duration::from_secs(1)).await;
        assert_eq!(remaining, 0);
        assert_eq!(registry.active_actor_count(), 0);
        assert_eq!(registry.live_task_count(), 0);
    }

    #[tokio::test]
    async fn fifth_aborted_pre_auth_records_exact_once_durable_attempt_count() {
        let engine = Arc::new(PairingEngine::new());
        let repo = test_repo().await;
        let registry = PairingActorRegistry::new(Arc::clone(&engine), repo.clone());
        let (_host, offer) =
            create_registered_session(&registry, "env_1", Duration::from_secs(60)).await;

        // First 4 normal failed pre-auth attempts.
        for idx in 1..=4u32 {
            let corr = format!("pre-auth-{idx}");
            let res = registry
                .begin_pre_auth_attempt(&offer.session_id, PairingCommandHeader::current(&corr))
                .await
                .unwrap();
            assert!(matches!(res, PairingActorOutcome::Applied(_)));
            let failed = registry
                .record_failed_scan_attempt(&offer.session_id, PairingCommandHeader::new(1, &corr))
                .await
                .unwrap();
            assert!(matches!(failed, PairingActorOutcome::Applied(_)));
        }

        // 5th attempt: begins normally, then the Drop abort fallback runs BEFORE the already-queued
        // RecordFailedScanAttempt runs, followed by sync_aborted_pre_auth_attempt.
        let corr5 = "pre-auth-5";
        let res5 = registry
            .begin_pre_auth_attempt(&offer.session_id, PairingCommandHeader::current(corr5))
            .await
            .unwrap();
        assert!(matches!(res5, PairingActorOutcome::Applied(_)));

        let settled = engine.abort_pre_auth_attempt(&offer.session_id, Some(1), corr5);
        assert_eq!(settled, Some((5, 1)));

        let failed5 = registry
            .record_failed_scan_attempt(&offer.session_id, PairingCommandHeader::new(1, corr5))
            .await
            .unwrap();
        assert!(matches!(failed5, PairingActorOutcome::Applied(_)));

        let sync5 = registry
            .sync_aborted_pre_auth_attempt(
                &offer.session_id,
                PairingCommandHeader::new(1, corr5),
                5,
            )
            .await
            .unwrap();
        assert!(matches!(sync5, PairingActorOutcome::AlreadyTerminal { .. }));

        // Durable SQLite attempt_count must be exact-once 5 (neither 4 nor 6).
        assert_eq!(
            repo.pairing_session_attempt_count(&offer.session_id)
                .await
                .unwrap(),
            Some(5)
        );
        let snap = repo
            .pairing_outcome_snapshot(&offer.session_id)
            .await
            .unwrap()
            .expect("terminal failed outcome");
        assert_eq!(snap.status, "failed");

        let remaining = registry.shutdown_and_drain(Duration::from_secs(1)).await;
        assert_eq!(remaining, 0);
    }

    #[tokio::test]
    async fn dropped_begin_pre_auth_reply_immediately_settles_without_slot_leak() {
        let engine = Arc::new(PairingEngine::new());
        let repo = test_repo().await;
        let registry = PairingActorRegistry::new(Arc::clone(&engine), repo.clone());
        let (_host, offer) =
            create_registered_session(&registry, "env_1", Duration::from_secs(60)).await;

        // Send a raw BeginPreAuthAttempt whose reply receiver is dropped before the actor
        // replies, reproducing a stream task aborted mid-begin_pre_auth_attempt.await.
        let handle = {
            let guard = registry.actors.lock().expect("actors lock");
            match guard.get(&offer.session_id) {
                Some(ActorSlot::Running(h)) => h.tx.clone(),
                _ => panic!("expected running actor slot"),
            }
        };
        let (reply_tx, reply_rx) = oneshot::channel();
        drop(reply_rx);
        handle
            .send(ActorCommand::BeginPreAuthAttempt {
                header: PairingCommandHeader::current("dropped-begin-1"),
                reply: reply_tx,
            })
            .await
            .unwrap();

        // Next 4 normal failed attempts must exhaust the 5-attempt cap (proving the dropped
        // BeginPreAuthAttempt did not leak an in-flight slot AND counted toward the 5-cap).
        for idx in 2..=5u32 {
            let corr = format!("after-drop-{idx}");
            let res = registry
                .begin_pre_auth_attempt(&offer.session_id, PairingCommandHeader::current(&corr))
                .await
                .unwrap();
            assert!(matches!(res, PairingActorOutcome::Applied(_)));
            let failed = registry
                .record_failed_scan_attempt(&offer.session_id, PairingCommandHeader::new(1, &corr))
                .await
                .unwrap();
            assert!(matches!(failed, PairingActorOutcome::Applied(_)));
        }

        assert_eq!(
            repo.pairing_session_attempt_count(&offer.session_id)
                .await
                .unwrap(),
            Some(5)
        );
        assert!(matches!(
            engine.begin_pre_auth_attempt(&offer.session_id, "after-drop-6"),
            Err(ConnectError::PairingAttemptLimitExceeded)
        ));

        let remaining = registry.shutdown_and_drain(Duration::from_secs(1)).await;
        assert_eq!(remaining, 0);
    }
}
