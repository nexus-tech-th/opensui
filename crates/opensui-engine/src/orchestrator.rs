use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{Duration, Utc};
use opensui_acp::{
    ContextHandoffService, InstructionBuilder, ProviderError, ProviderRegistry, ProviderTurnRequest,
};
use opensui_connect::{ConnectRepository, IdentityKeypair, OAuthTunnelManager, PairingEngine};
use opensui_db::Database;
use opensui_index::IndexRepository;
use opensui_knowledge::KnowledgeRepository;
use opensui_mcp::server::validate_output_against_schema;
use opensui_mcp::{ControlPlaneBackend, McpError, McpSessionRegistry, SessionClaims};
use opensui_missions::MissionRepository;
use opensui_protocol::*;
use opensui_quota::{PricingEngine, QuotaRepository, UsageLedgerEntry, UsageScope};
use opensui_router::RouterRepository;
use opensui_vault::{AuditLogger, RedactionRegistry, SecretBroker};
use opensui_worktree::{CheckpointManager, DiffLedger, TargetPathLockRegistry, WorktreeManager};
use serde_json::json;
use tokio::sync::broadcast;

use crate::error::{EngineError, EngineResult};

fn generate_daemon_token() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
use crate::verifier::ClosedLoopVerifier;

/// Pure-core + Outbox Orchestrator Engine implementing:
/// - Full-session cross-provider delegation with zero-polling parent wakeups
/// - 6-layer session continuity (durable threads, Portable Handoff, compaction, hidden checkpoints)
/// - Closed-loop verification + self-healing retry loop
/// - Strict permission ceilings, target-path locks, redaction & hash-chained audit logs
pub struct OrchestratorEngine {
    db: Database,
    providers: ProviderRegistry,
    worktrees: WorktreeManager,
    path_locks: TargetPathLockRegistry,
    vault: SecretBroker,
    audit: AuditLogger,
    handoff: ContextHandoffService,
    mcp_sessions: McpSessionRegistry,
    ws_tx: broadcast::Sender<WsServerEvent>,
    mcp_endpoint_url: Option<String>,
    pub(crate) mission_repo: MissionRepository,
    pub(crate) quota_repo: QuotaRepository,
    pub(crate) router_repo: RouterRepository,
    pub(crate) knowledge_repo: KnowledgeRepository,
    pub(crate) index_repo: IndexRepository,
    pub(crate) connect_repo: ConnectRepository,
    pub(crate) pairing_engine: PairingEngine,
    pub(crate) oauth_tunnels: OAuthTunnelManager,
    pub(crate) connect_identity: IdentityKeypair,
    pub(crate) environment_id: String,
    daemon_token: String,
}

impl OrchestratorEngine {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        db: Database,
        providers: ProviderRegistry,
        worktrees_dir: impl Into<PathBuf>,
        redaction: RedactionRegistry,
        mcp_endpoint_url: Option<String>,
    ) -> Arc<Self> {
        Self::new_with_connect_identity(
            db,
            providers,
            worktrees_dir,
            redaction,
            mcp_endpoint_url,
            None,
            None,
        )
    }

    /// Construct the engine with a persistent Connect identity. The original `new`
    /// constructor remains source-compatible and uses an ephemeral in-memory identity,
    /// while the CLI/daemon uses this variant so pairing fingerprints and signed
    /// revocations survive restarts without placing private keys in SQLite.
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_connect_identity(
        db: Database,
        providers: ProviderRegistry,
        worktrees_dir: impl Into<PathBuf>,
        redaction: RedactionRegistry,
        mcp_endpoint_url: Option<String>,
        connect_identity: Option<IdentityKeypair>,
        environment_id: Option<String>,
    ) -> Arc<Self> {
        Self::new_with_security(
            db,
            providers,
            worktrees_dir,
            redaction,
            mcp_endpoint_url,
            connect_identity,
            environment_id,
            None,
            None,
        )
    }

    /// Full daemon constructor used by `opensui serve` and security tests. It permits
    /// explicit injection of a persistent vault broker and daemon token while retaining
    /// secure random defaults for in-memory deployments.
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_security(
        db: Database,
        providers: ProviderRegistry,
        worktrees_dir: impl Into<PathBuf>,
        redaction: RedactionRegistry,
        mcp_endpoint_url: Option<String>,
        connect_identity: Option<IdentityKeypair>,
        environment_id: Option<String>,
        vault: Option<SecretBroker>,
        daemon_token: Option<String>,
    ) -> Arc<Self> {
        let (ws_tx, _) = broadcast::channel(512);
        let vault = vault.unwrap_or_else(|| SecretBroker::new(redaction.clone()));
        let audit = AuditLogger::new(db.clone(), redaction.clone(), "local");
        let handoff = ContextHandoffService::from_env(redaction);
        let connect_identity = connect_identity.unwrap_or_else(IdentityKeypair::generate);
        let environment_id = environment_id.unwrap_or_else(|| {
            let fp = connect_identity.noise_fingerprint(true);
            let body = fp.split(':').nth(1).unwrap_or("local");
            format!("env-{}", &body[..body.len().min(16)])
        });
        Arc::new(Self {
            mission_repo: MissionRepository::from_database(&db),
            quota_repo: QuotaRepository::new(db.clone()),
            router_repo: RouterRepository::new(db.clone()),
            knowledge_repo: KnowledgeRepository::new(db.clone()),
            index_repo: IndexRepository::new(db.clone()),
            connect_repo: ConnectRepository::new(db.clone()),
            pairing_engine: PairingEngine::new(),
            oauth_tunnels: OAuthTunnelManager::new(),
            connect_identity,
            environment_id,
            daemon_token: daemon_token
                .filter(|v| v.len() >= 32)
                .or_else(|| {
                    std::env::var("OPENSUI_DAEMON_TOKEN")
                        .ok()
                        .filter(|v| v.len() >= 32)
                })
                .unwrap_or_else(generate_daemon_token),
            db,
            providers,
            worktrees: WorktreeManager::new(worktrees_dir),
            path_locks: TargetPathLockRegistry::new(),
            vault,
            audit,
            handoff,
            mcp_sessions: McpSessionRegistry::new(),
            ws_tx,
            mcp_endpoint_url,
        })
    }

    pub fn db(&self) -> &Database {
        &self.db
    }

    pub fn providers(&self) -> &ProviderRegistry {
        &self.providers
    }

    pub fn vault(&self) -> &SecretBroker {
        &self.vault
    }

    pub fn redaction(&self) -> &RedactionRegistry {
        self.vault.redaction()
    }

    pub fn connect_identity(&self) -> &IdentityKeypair {
        &self.connect_identity
    }

    pub fn environment_id(&self) -> &str {
        &self.environment_id
    }

    /// Local daemon bearer token. Never log or print this value; callers may compare it
    /// for loopback HTTP/WebSocket authentication and tests may inject it through
    /// OPENSUI_DAEMON_TOKEN before constructing the engine.
    pub fn daemon_token(&self) -> &str {
        &self.daemon_token
    }

    pub fn audit(&self) -> &AuditLogger {
        &self.audit
    }

    pub fn mcp_sessions(&self) -> &McpSessionRegistry {
        &self.mcp_sessions
    }

    pub fn subscribe_ws(&self) -> broadcast::Receiver<WsServerEvent> {
        self.ws_tx.subscribe()
    }

    fn emit_ws(&self, ev: WsServerEvent) {
        let _ = self.ws_tx.send(ev);
    }

    /// Broadcast a first-party HTTP control-plane mutation using the same locked event
    /// envelope as engine-originated changes.
    pub fn broadcast_ws(&self, ev: WsServerEvent) {
        self.emit_ws(ev);
    }

    /// Start durable runtime hygiene workers for the real daemon. Tests can simply not call
    /// this; production `opensui serve` invokes it exactly once after constructing the engine.
    pub fn start_background_workers(self: &Arc<Self>) {
        let engine = Arc::clone(self);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_millis(750));
            loop {
                interval.tick().await;
                let effects = match engine.db.claim_due_outbox(16).await {
                    Ok(v) => v,
                    Err(err) => {
                        tracing::warn!(error = %engine.redaction().redact_text(&err.to_string()), "outbox claim failed");
                        continue;
                    }
                };
                for effect in effects {
                    let engine = Arc::clone(&engine);
                    tokio::spawn(async move {
                        let result = match effect.kind {
                            OutboxKind::StartTurn | OutboxKind::RetryRateLimit => {
                                let thread_id = effect
                                    .payload
                                    .get("thread_id")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("");
                                let prompt = effect
                                    .payload
                                    .get("prompt")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("Continue where you left off.");
                                if thread_id.is_empty() {
                                    Err(EngineError::InvalidState(
                                        "outbox turn missing thread_id".into(),
                                    ))
                                } else {
                                    engine
                                        .execute_turn(thread_id, prompt, CreatedBy::System, false)
                                        .await
                                        .map(|_| ())
                                }
                            }
                            OutboxKind::WakeParent => {
                                if let Some(thread_id) =
                                    effect.payload.get("thread_id").and_then(|v| v.as_str())
                                {
                                    engine.maybe_wake_parent(thread_id).await
                                } else {
                                    Ok(())
                                }
                            }
                            _ => Ok(()),
                        };
                        match result {
                            Ok(()) => {
                                let _ = engine.db.complete_outbox(&effect.id).await;
                            }
                            Err(err) => {
                                let safe = engine.redaction().redact_text(&err.to_string());
                                let retry = (effect.attempts < 5)
                                    .then(|| Utc::now() + Duration::seconds(15));
                                let _ = engine.db.fail_outbox(&effect.id, &safe, retry).await;
                            }
                        }
                    });
                }
            }
        });

        let engine = Arc::clone(self);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_millis(1_000));
            loop {
                interval.tick().await;
                if let Ok(threads) = engine.db.list_threads(None).await {
                    for thread in threads {
                        match engine.db.pop_next_mailbox(&thread.id).await {
                            Ok(Some(msg)) => {
                                let engine = Arc::clone(&engine);
                                tokio::spawn(async move {
                                    let created = msg.created_by;
                                    let _ = engine
                                        .execute_turn(
                                            &thread.id,
                                            &msg.payload_text,
                                            created,
                                            msg.fresh_context,
                                        )
                                        .await;
                                });
                            }
                            Ok(None) => {}
                            Err(err) => {
                                tracing::warn!(error = %engine.redaction().redact_text(&err.to_string()), "mailbox pop failed")
                            }
                        }
                    }
                }
            }
        });

        let engine = Arc::clone(self);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(30));
            loop {
                interval.tick().await;
                let removed = engine.pairing_engine.purge_expired();
                if removed > 0 {
                    tracing::debug!(removed, "expired pairing sessions purged");
                }
            }
        });
    }

    pub async fn create_agent(&self, req: CreateAgentRequest) -> EngineResult<Agent> {
        let agent = self.db.create_agent(req).await?;
        self.audit
            .record(
                "user",
                "owner",
                "agent.create",
                Some("agent"),
                Some(&agent.id),
                None,
                Some(&agent.id),
                json!({
                    "name": agent.name,
                    "provider": agent.primary_provider,
                    "model": agent.primary_model,
                    "access_policy": agent.access_policy.as_str(),
                }),
            )
            .await?;
        Ok(agent)
    }

    pub async fn create_root_thread(
        &self,
        agent_id: &str,
        title: &str,
        repo_path: Option<&str>,
    ) -> EngineResult<Thread> {
        let agent = self.db.get_agent(agent_id).await?;
        let profile = match agent.execution_role {
            ExecutionRole::Orchestrator => RuntimeInstructionsProfile::Orchestrator,
            ExecutionRole::Specialist => RuntimeInstructionsProfile::Worker,
        };
        let thread = self
            .db
            .create_thread(
                &agent.id,
                None,
                RelationshipToParent::Root,
                title,
                profile,
                agent.access_policy,
                &agent.primary_provider,
                &agent.primary_model,
                &agent.reasoning_effort,
                repo_path,
                repo_path,
                None,
            )
            .await?;
        self.db
            .append_event(
                Some(&thread.id),
                "thread.created",
                json!({"agent_id": agent.id, "title": title}),
            )
            .await?;
        Ok(thread)
    }

    /// Execute a user or system turn on a durable thread with automatic pre-send compaction,
    /// resume-first + Portable Handoff fallback, backup-chain failover, and hidden Git checkpointing.
    pub async fn execute_turn(
        self: &Arc<Self>,
        thread_id: &str,
        prompt: &str,
        created_by: CreatedBy,
        fresh_context: bool,
    ) -> EngineResult<ThreadMessage> {
        let mut thread = self.db.get_thread(thread_id).await?;
        let agent = self.db.get_agent(&thread.agent_id).await?;

        let redacted_prompt = self.vault.redaction().redact_text(prompt);
        let role = match created_by {
            CreatedBy::SubagentWakeup => MessageRole::SubagentResult,
            CreatedBy::System | CreatedBy::Routine => MessageRole::System,
            CreatedBy::Agent => MessageRole::Assistant,
            _ => MessageRole::User,
        };
        let user_msg = self
            .db
            .append_message(&thread.id, role, created_by, &redacted_prompt, json!({}))
            .await?;
        self.emit_ws(WsServerEvent::MessageAppended {
            message: user_msg.clone(),
        });

        // Pre-send auto-compaction check (Layer 4 Continuity).
        let util_pct = (thread.context_tokens_used.saturating_mul(100))
            .checked_div(thread.context_tokens_limit)
            .unwrap_or(0)
            .min(100) as u8;
        let mut portable_handoff = None;
        if fresh_context {
            thread = self
                .db
                .update_thread_session(
                    &thread.id,
                    &thread.provider,
                    &thread.model,
                    None,
                    true,
                    Some(0),
                )
                .await?;
        } else if util_pct >= agent.auto_compact_threshold_pct
            && thread.provider_session_id.is_some()
        {
            let bundle = self.compact_thread(&thread.id).await?;
            portable_handoff = Some(bundle.rendered_context);
            thread = self.db.get_thread(&thread.id).await?;
        }

        self.db
            .update_thread_state(&thread.id, WorkState::Working)
            .await?;
        self.set_agent_status(&agent.id, AgentStatus::Coding, &thread.id)
            .await?;

        let messages = self.db.list_latest_messages(&thread.id, 500).await?;
        let work_steps = self.db.list_recent_work_steps(&thread.id, 60).await?;
        let handoff_svc = self.handoff.clone();
        let thread_title = thread.title.clone();
        let profile = thread.runtime_instructions_profile;

        if thread.provider_session_id.is_none()
            && !fresh_context
            && messages.len() > 1
            && portable_handoff.is_none()
        {
            let bundle = handoff_svc.build_handoff(&thread_title, profile, &messages, &work_steps);
            portable_handoff = Some(bundle.rendered_context);
        }

        let child_task = self
            .db
            .find_delegated_task_by_child_thread(&thread.id)
            .await?;
        let system_instructions = InstructionBuilder::build(
            thread.runtime_instructions_profile,
            &agent.standing_instructions,
            child_task.as_ref().map(|t| t.role),
            child_task
                .as_ref()
                .and_then(|t| t.output_schema.as_ref())
                .is_some(),
        );

        let working_dir = thread
            .worktree_path
            .as_deref()
            .or(thread.repo_path.as_deref())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(&agent.workspace_path));

        // Issue a per-turn scoped MCP token with pinned tool catalog.
        let mcp_token = self.mcp_sessions.issue_token(
            &thread.id,
            &agent.id,
            thread.runtime_instructions_profile,
            thread.permission_ceiling,
        );

        let req = ProviderTurnRequest {
            thread_id: thread.id.clone(),
            agent_id: agent.id.clone(),
            provider: thread.provider.clone(),
            model: thread.model.clone(),
            reasoning_effort: thread.reasoning_effort.clone(),
            working_dir: working_dir.clone(),
            system_instructions,
            profile: thread.runtime_instructions_profile,
            resume_session_id: thread.provider_session_id.clone(),
            portable_handoff,
            prompt: redacted_prompt,
            mcp_endpoint_url: self.mcp_endpoint_url.clone(),
            mcp_session_token: Some(mcp_token.clone()),
            permission_ceiling: thread.permission_ceiling,
            sandbox_tier: thread.sandbox_tier,
            on_delta: None,
        };

        let result = self
            .providers
            .execute_with_failover(req, &agent.backup_models, || {
                handoff_svc
                    .build_handoff(&thread_title, profile, &messages, &work_steps)
                    .rendered_context
            })
            .await;

        self.mcp_sessions.revoke(&mcp_token);

        match result {
            Ok((used_provider, used_model, resp, failed_over)) => {
                if failed_over {
                    self.set_agent_status(&agent.id, AgentStatus::FailoverSwitching, &thread.id)
                        .await?;
                    self.db
                        .append_event(
                            Some(&thread.id),
                            "provider.failover",
                            json!({
                                "from": thread.provider,
                                "to_provider": used_provider,
                                "to_model": used_model,
                            }),
                        )
                        .await?;
                }

                let next_tokens = thread.context_tokens_used + resp.usage.total_context_tokens();
                let updated_thread = self
                    .db
                    .update_thread_session(
                        &thread.id,
                        &used_provider,
                        &used_model,
                        Some(&resp.provider_session_id),
                        failed_over || !resp.resumed_existing_session,
                        Some(next_tokens),
                    )
                    .await?;

                let safe_reply = self.vault.redaction().redact_text(&resp.assistant_text);
                let assistant_msg = self
                    .db
                    .append_message(
                        &thread.id,
                        MessageRole::Assistant,
                        CreatedBy::Agent,
                        &safe_reply,
                        json!({
                            "provider": used_provider,
                            "model": used_model,
                            "resumed": resp.resumed_existing_session,
                            "structured_output": resp.structured_output,
                        }),
                    )
                    .await?;
                self.emit_ws(WsServerEvent::MessageAppended {
                    message: assistant_msg.clone(),
                });

                // Exact per-turn usage ledger. Provider-reported cost remains authoritative when
                // adapters supply it; otherwise public/model pricing is applied only as an explicit
                // model-priced estimate. Token counts are exact adapter-reported usage either way.
                let mut usage_entry =
                    UsageLedgerEntry::new(&agent.id, &thread.id, &used_provider, &thread.model);
                usage_entry.turn_seq = Some(assistant_msg.seq);
                usage_entry.delegated_task_id = child_task.as_ref().map(|task| task.id.clone());
                usage_entry.provider_session_id = Some(resp.provider_session_id.clone());
                usage_entry.native_session_id = Some(resp.provider_session_id.clone());
                usage_entry.executed_model = Some(used_model.clone());
                usage_entry.reasoning_effort = Some(thread.reasoning_effort.clone());
                usage_entry.uncached_input_tokens = resp.usage.uncached_input_tokens as i64;
                usage_entry.cached_input_tokens = resp.usage.cached_input_tokens as i64;
                usage_entry.output_tokens = resp.usage.output_tokens as i64;
                usage_entry.reasoning_tokens = resp.usage.reasoning_tokens as i64;
                usage_entry.usage_scope = if child_task.is_some() {
                    UsageScope::NativeSubagents
                } else {
                    UsageScope::MainAgent
                };
                usage_entry.dedupe_key =
                    Some(format!("engine-turn:{}:{}", thread.id, assistant_msg.seq));
                usage_entry.metadata = self.vault.redaction().redact_json(&json!({
                    "failed_over": failed_over,
                    "resumed_existing_session": resp.resumed_existing_session,
                }));
                PricingEngine::default().price_entry(&mut usage_entry);
                self.quota_repo
                    .insert_usage_ledger_entry(&usage_entry)
                    .await?;

                // Capture hidden Git checkpoint + Diff Ledger if inside a Git checkout.
                if working_dir.join(".git").exists() {
                    if let Ok(chk) =
                        CheckpointManager::capture(&working_dir, &thread.id, assistant_msg.seq)
                            .await
                    {
                        if let Ok(diff) = DiffLedger::capture_diff(&working_dir, 32_768).await {
                            let safe_diff = self.vault.redaction().redact_text(&diff.unified_diff);
                            if let Ok(cp) = self
                                .db
                                .record_checkpoint(
                                    &thread.id,
                                    assistant_msg.seq,
                                    Some(&chk.git_ref),
                                    Some(&chk.base_sha),
                                    Some(&chk.tree_sha),
                                    &diff.changed_files,
                                    json!({
                                        "insertions": diff.insertions,
                                        "deletions": diff.deletions,
                                    }),
                                    Some(&safe_diff),
                                    None,
                                )
                                .await
                            {
                                if !diff.changed_files.is_empty() {
                                    let _ = self
                                        .db
                                        .record_work_step(
                                            &thread.id,
                                            WorkStepKind::FileEdit,
                                            &format!(
                                                "Edited {} file(s): {}",
                                                diff.changed_files.len(),
                                                diff.changed_files.join(", ")
                                            ),
                                            json!({
                                                "checkpoint_ref": chk.git_ref,
                                                "insertions": diff.insertions,
                                                "deletions": diff.deletions,
                                            }),
                                        )
                                        .await;
                                }
                                self.emit_ws(WsServerEvent::CheckpointRecorded { checkpoint: cp });
                            }
                        }
                    }
                }

                // Transition parent state cleanly: keep WaitingForChildren if async children are running.
                let active_children = self.db.count_active_child_delegations(&thread.id).await?;
                let next_state = if active_children > 0 {
                    WorkState::WaitingForChildren
                } else {
                    WorkState::Idle
                };
                self.db.update_thread_state(&thread.id, next_state).await?;
                let next_agent_status = if active_children > 0 {
                    AgentStatus::WaitingForChildren
                } else {
                    AgentStatus::Idle
                };
                self.set_agent_status(&agent.id, next_agent_status, &thread.id)
                    .await?;

                self.emit_ws(WsServerEvent::ThreadStateChanged {
                    thread_id: thread.id.clone(),
                    work_state: next_state,
                    context: ContextWindowSnapshot {
                        tokens_used: updated_thread.context_tokens_used,
                        tokens_limit: updated_thread.context_tokens_limit,
                        utilization_pct: (updated_thread.context_tokens_used.saturating_mul(100))
                            .checked_div(updated_thread.context_tokens_limit)
                            .unwrap_or(0)
                            .min(100) as u8,
                    },
                });

                Ok(assistant_msg)
            }
            Err(ProviderError::UsageLimitExceeded {
                provider,
                resets_at,
                message,
            }) => {
                // Schedule durable system-authored auto-recovery (NEVER masquerading as user).
                let retry_at = resets_at.unwrap_or_else(|| Utc::now() + Duration::minutes(5))
                    + Duration::seconds(30);
                self.db
                    .update_thread_state(&thread.id, WorkState::RateLimitWaiting)
                    .await?;
                self.db
                    .set_thread_rate_limit(&thread.id, Some(retry_at))
                    .await?;
                self.set_agent_status(&agent.id, AgentStatus::RateLimitWaiting, &thread.id)
                    .await?;
                self.db
                    .enqueue_outbox(
                        OutboxKind::RetryRateLimit,
                        json!({
                            "thread_id": thread.id,
                            "provider": provider,
                            "created_by": "system",
                            "prompt": "Continue where you left off."
                        }),
                        Some(retry_at),
                    )
                    .await?;
                Err(EngineError::Provider(ProviderError::UsageLimitExceeded {
                    provider,
                    resets_at,
                    message,
                }))
            }
            Err(other) => {
                self.db
                    .update_thread_state(&thread.id, WorkState::Failed)
                    .await?;
                self.set_agent_status(&agent.id, AgentStatus::NeedsYou, &thread.id)
                    .await?;
                Err(EngineError::Provider(other))
            }
        }
    }

    /// Trigger explicit or pre-send compaction while preserving full canonical message history in SQLite.
    pub async fn compact_thread(
        &self,
        thread_id: &str,
    ) -> EngineResult<opensui_acp::PortableHandoffBundle> {
        let thread = self.db.get_thread(thread_id).await?;
        let agent = self.db.get_agent(&thread.agent_id).await?;
        self.db
            .update_thread_state(thread_id, WorkState::Compacting)
            .await?;
        self.set_agent_status(&agent.id, AgentStatus::Compacting, thread_id)
            .await?;

        let messages = self.db.list_latest_messages(thread_id, 1000).await?;
        let work_steps = self.db.list_recent_work_steps(thread_id, 60).await?;
        let svc = ContextHandoffService::new(
            agent.handoff_token_cap as usize,
            self.vault.redaction().clone(),
        );
        let bundle = svc.build_handoff(
            &thread.title,
            thread.runtime_instructions_profile,
            &messages,
            &work_steps,
        );

        self.db
            .update_thread_session(
                thread_id,
                &thread.provider,
                &thread.model,
                None,
                true,
                Some(bundle.estimated_tokens as u64),
            )
            .await?;
        self.db
            .append_event(
                Some(thread_id),
                "thread.compacted",
                json!({
                    "estimated_tokens": bundle.estimated_tokens,
                    "included_messages": bundle.included_messages,
                    "omitted_messages": bundle.omitted_messages,
                }),
            )
            .await?;
        Ok(bundle)
    }

    /// Spawn a full-session cross-provider delegated child thread with strict permission ceiling,
    /// target-path lock, optional git worktree isolation, and reactive zero-polling parent wakeup.
    pub async fn spawn_delegated_task(
        self: &Arc<Self>,
        parent_thread_id: &str,
        req: DelegateTaskRequest,
    ) -> EngineResult<DelegatedTask> {
        // Idempotent replay check.
        if let Some(cid) = &req.client_request_id {
            if let Some(existing) = self
                .db
                .find_delegated_task_by_request_id(parent_thread_id, cid)
                .await?
            {
                return Ok(existing);
            }
        }

        let parent = self.db.get_thread(parent_thread_id).await?;
        let agent = self.db.get_agent(&parent.agent_id).await?;

        if let Some(target_req) = &req.target {
            if !agent.delegation_policy.allowed_providers.is_empty()
                && !agent
                    .delegation_policy
                    .allowed_providers
                    .iter()
                    .any(|p| p == &target_req.provider)
            {
                return Err(EngineError::PermissionDenied(format!(
                    "provider {} is outside delegation policy allowed_providers",
                    target_req.provider
                )));
            }
        }
        if agent.delegation_policy.enforce_cross_provider_review
            && req.role == DelegationRole::Review
        {
            if let Some(target_req) = &req.target {
                if target_req.provider == parent.provider {
                    return Err(EngineError::PermissionDenied(
                        "cross-provider review policy forbids same-provider reviewer".into(),
                    ));
                }
            }
        }

        // Enforce strict permission ceiling: child NEVER exceeds parent.
        let child_ceiling = req
            .requested_access_policy
            .unwrap_or(parent.permission_ceiling);
        if !parent.permission_ceiling.permits(child_ceiling) {
            return Err(EngineError::PermissionDenied(format!(
                "requested access policy {:?} exceeds parent ceiling {:?}",
                child_ceiling, parent.permission_ceiling
            )));
        }

        // Enforce max concurrent children.
        let active = self.db.count_active_child_delegations(&parent.id).await?;
        if active >= agent.delegation_policy.max_concurrent_children {
            return Err(EngineError::ConcurrencyLimit(format!(
                "parent {} already has {} active children (limit {})",
                parent.id, active, agent.delegation_policy.max_concurrent_children
            )));
        }

        // Acquire target-path locks before touching git/DB.
        let repo_key = parent
            .repo_path
            .clone()
            .unwrap_or_else(|| agent.workspace_path.clone());
        let lock_holder = req
            .client_request_id
            .clone()
            .unwrap_or_else(|| format!("hold_{}", uuid::Uuid::new_v4().simple()));
        self.path_locks
            .acquire(&repo_key, &lock_holder, &req.target_paths)?;

        // Prepare isolated git worktree if requested.
        let (worktree_path, worktree_branch) = if req.isolation == IsolationMode::Worktree {
            let repo_path = parent.repo_path.as_deref().ok_or_else(|| {
                self.path_locks.release(&repo_key, &lock_holder);
                EngineError::InvalidState(
                    "worktree isolation requested on a thread without repo_path".into(),
                )
            })?;
            let slug = format!(
                "{}-{}",
                req.role.as_str(),
                &uuid::Uuid::new_v4().simple().to_string()[..8]
            );
            match self
                .worktrees
                .create_worktree(repo_path, &slug, req.base_ref.as_deref())
                .await
            {
                Ok(handle) => (
                    Some(handle.worktree_path.to_string_lossy().to_string()),
                    Some(handle.branch),
                ),
                Err(e) => {
                    self.path_locks.release(&repo_key, &lock_holder);
                    return Err(EngineError::Worktree(e));
                }
            }
        } else {
            (parent.worktree_path.clone(), parent.worktree_branch.clone())
        };

        let target = req.target.clone().unwrap_or(ModelTarget {
            provider: parent.provider.clone(),
            model: parent.model.clone(),
            reasoning_effort: parent.reasoning_effort.clone(),
        });

        let child_thread = self
            .db
            .create_thread(
                &agent.id,
                Some(&parent.id),
                RelationshipToParent::Subagent,
                &req.title,
                RuntimeInstructionsProfile::Worker, // Lean worker profile!
                child_ceiling,
                &target.provider,
                &target.model,
                &target.reasoning_effort,
                parent.repo_path.as_deref(),
                worktree_path.as_deref(),
                worktree_branch.as_deref(),
            )
            .await?;

        let task = self
            .db
            .create_delegated_task(
                req.client_request_id.as_deref(),
                &parent.id,
                &child_thread.id,
                req.role,
                &req.title,
                &self.vault.redaction().redact_text(&req.task),
                req.isolation,
                &req.target_paths,
                req.verify_command
                    .as_deref()
                    .map(|v| self.vault.redaction().redact_text(v))
                    .as_deref(),
                req.max_retries,
                req.output_schema.as_ref(),
                &target.provider,
                &target.model,
            )
            .await?;

        // Re-key path lock from temporary holder to durable task.id.
        self.path_locks.release(&repo_key, &lock_holder);
        self.path_locks
            .acquire(&repo_key, &task.id, &req.target_paths)?;

        self.db
            .update_thread_state(&parent.id, WorkState::WaitingForChildren)
            .await?;
        self.set_agent_status(&agent.id, AgentStatus::WaitingForChildren, &parent.id)
            .await?;

        self.db
            .append_event(
                Some(&parent.id),
                "delegation.created",
                json!({
                    "task_id": task.id,
                    "child_thread_id": child_thread.id,
                    "provider": target.provider,
                    "model": target.model,
                    "isolation": req.isolation.as_str(),
                    "worktree_path": worktree_path,
                }),
            )
            .await?;
        self.audit
            .record(
                "agent",
                &agent.id,
                "delegate.create",
                Some("delegated_task"),
                Some(&task.id),
                Some(&parent.id),
                Some(&agent.id),
                json!({
                    "child_thread_id": child_thread.id,
                    "provider": target.provider,
                    "model": target.model,
                    "ceiling": child_ceiling.as_str(),
                    "target_paths": req.target_paths,
                }),
            )
            .await?;

        self.emit_ws(WsServerEvent::DelegationUpdated { task: task.clone() });

        match req.mode {
            DelegationMode::Async => {
                let engine = Arc::clone(self);
                let task_id = task.id.clone();
                let repo_key_owned = repo_key.clone();
                tokio::spawn(async move {
                    if let Err(e) = engine
                        .run_delegated_child_closed_loop(&task_id, &repo_key_owned)
                        .await
                    {
                        tracing::error!(task_id = %task_id, error = %e, "delegated child failed");
                    }
                });
                Ok(task)
            }
            DelegationMode::Wait => {
                self.run_delegated_child_closed_loop(&task.id, &repo_key)
                    .await?;
                Ok(self.db.get_delegated_task(&task.id).await?)
            }
        }
    }

    /// Runs a full-session child task with Closed-Loop Verification & Self-Healing Retries,
    /// then finalizes and automatically wakes the parent orchestrator (Zero-Polling!).
    pub async fn run_delegated_child_closed_loop(
        self: &Arc<Self>,
        task_id: &str,
        repo_key: &str,
    ) -> EngineResult<()> {
        let mut task = self.db.get_delegated_task(task_id).await?;
        let child_thread = self.db.get_thread(&task.child_thread_id).await?;
        let agent = self.db.get_agent(&child_thread.agent_id).await?;

        let working_dir = child_thread
            .worktree_path
            .as_deref()
            .or(child_thread.repo_path.as_deref())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(&agent.workspace_path));

        let mut prompt = task.task_prompt.clone();
        let mut attempt: u32 = 0;

        loop {
            // Check cancellation before starting/retrying.
            task = self.db.get_delegated_task(task_id).await?;
            if task.work_state == WorkState::Cancelled {
                self.path_locks.release(repo_key, task_id);
                return Ok(());
            }

            let reply = match self
                .execute_turn(&child_thread.id, &prompt, CreatedBy::System, attempt == 0)
                .await
            {
                Ok(m) => m,
                Err(e) => {
                    self.path_locks.release(repo_key, task_id);
                    let err_summary = format!("Child execution failed: {e}");
                    let failed = self
                        .db
                        .update_delegated_task_result(
                            task_id,
                            WorkState::Failed,
                            Some(&err_summary),
                            None,
                            Some(attempt),
                        )
                        .await?;
                    self.emit_ws(WsServerEvent::DelegationUpdated { task: failed });
                    self.maybe_wake_parent(&task.parent_thread_id).await?;
                    return Ok(());
                }
            };

            // Persist any structured output returned directly by the adapter/mock.
            if let Some(so) = reply
                .metadata
                .get("structured_output")
                .filter(|v| !v.is_null())
            {
                if let Some(schema) = &task.output_schema {
                    validate_output_against_schema(schema, so)?;
                }
                self.db
                    .update_delegated_task_result(
                        task_id,
                        WorkState::Working,
                        None,
                        Some(so),
                        Some(attempt),
                    )
                    .await?;
            }

            // Closed-loop control-plane verification gate!
            if let Some(verify_cmd) = &task.verify_command {
                self.set_agent_status(&agent.id, AgentStatus::Verifying, &child_thread.id)
                    .await?;
                let requested_tier = child_thread.sandbox_tier;
                let risk = ClosedLoopVerifier::risk_decision(
                    verify_cmd,
                    requested_tier,
                    self.vault.redaction(),
                )
                .await;
                if risk.risk_level == RiskLevel::RequireApproval
                    || risk.risk_level == RiskLevel::RequireTierUpgrade
                {
                    let summary = format!(
                        "Verification command blocked pending human approval: `{}`
Reasons: {}",
                        risk.command_redacted,
                        risk.reasons.join("; ")
                    );
                    let att = self
                        .db
                        .create_attention_item(
                            &agent.id,
                            Some(&child_thread.id),
                            Some(task_id),
                            AttentionKind::CommandApproval,
                            &format!("Approve verification command: {}", task.title),
                            &summary,
                            &[
                                "Approve and run".into(),
                                "Edit command".into(),
                                "Cancel task".into(),
                            ],
                        )
                        .await?;
                    self.emit_ws(WsServerEvent::AttentionRaised { item: att });
                    self.set_agent_status(&agent.id, AgentStatus::NeedsYou, &child_thread.id)
                        .await?;
                    return Ok(());
                }
                let outcome = ClosedLoopVerifier::run(
                    &working_dir,
                    verify_cmd,
                    requested_tier,
                    self.vault.redaction(),
                    4000,
                )
                .await?;

                self.db
                    .record_work_step(
                        &child_thread.id,
                        WorkStepKind::VerifyResult,
                        &format!(
                            "`{}` exit={} ({}ms)",
                            outcome.command, outcome.exit_code, outcome.duration_ms
                        ),
                        json!({
                            "passed": outcome.passed,
                            "exit_code": outcome.exit_code,
                            "duration_ms": outcome.duration_ms,
                            "tail": outcome.output_tail,
                            "actual_tier": outcome.actual_tier.as_str(),
                        }),
                    )
                    .await?;

                if outcome.passed {
                    // Record final passing verification on latest checkpoint if inside git.
                    if working_dir.join(".git").exists() {
                        if let Ok(chk) =
                            CheckpointManager::capture(&working_dir, &child_thread.id, reply.seq)
                                .await
                        {
                            if let Ok(diff) = DiffLedger::capture_diff(&working_dir, 32_768).await {
                                let _ = self
                                    .db
                                    .record_checkpoint(
                                        &child_thread.id,
                                        reply.seq,
                                        Some(&chk.git_ref),
                                        Some(&chk.base_sha),
                                        Some(&chk.tree_sha),
                                        &diff.changed_files,
                                        json!({
                                            "insertions": diff.insertions,
                                            "deletions": diff.deletions,
                                        }),
                                        Some(
                                            &self.vault.redaction().redact_text(&diff.unified_diff),
                                        ),
                                        Some(true),
                                    )
                                    .await;
                            }
                        }
                    }
                    let summary = format!(
                        "{}\n\n[Verification Passed] `{}` exited 0 in {}ms (retries: {}).",
                        reply.content, outcome.command, outcome.duration_ms, attempt
                    );
                    self.finalize_subagent_task(task_id, repo_key, &summary, attempt)
                        .await?;
                    return Ok(());
                }

                // Verification failed -> self-heal or escalate!
                attempt += 1;
                if attempt > task.max_retries {
                    self.path_locks.release(repo_key, task_id);
                    let summary = format!(
                        "Verification failed after {} retries (`{}` exit={}):\n{}",
                        task.max_retries, outcome.command, outcome.exit_code, outcome.output_tail
                    );
                    let failed = self
                        .db
                        .update_delegated_task_result(
                            task_id,
                            WorkState::Failed,
                            Some(&summary),
                            None,
                            Some(attempt),
                        )
                        .await?;
                    let att = self
                        .db
                        .create_attention_item(
                            &agent.id,
                            Some(&child_thread.id),
                            Some(task_id),
                            AttentionKind::BuildBlocker,
                            &format!("Verification failed: {}", task.title),
                            &summary,
                            &[
                                "Retry with backup provider".into(),
                                "Inspect worktree & takeover".into(),
                                "Discard worktree".into(),
                            ],
                        )
                        .await?;
                    self.emit_ws(WsServerEvent::AttentionRaised { item: att });
                    self.emit_ws(WsServerEvent::DelegationUpdated { task: failed });
                    self.set_agent_status(&agent.id, AgentStatus::NeedsYou, &child_thread.id)
                        .await?;
                    self.maybe_wake_parent(&task.parent_thread_id).await?;
                    return Ok(());
                }

                self.set_agent_status(&agent.id, AgentStatus::SelfHealing, &child_thread.id)
                    .await?;
                self.db
                    .update_delegated_task_result(
                        task_id,
                        WorkState::Working,
                        None,
                        None,
                        Some(attempt),
                    )
                    .await?;
                prompt = format!(
                    "Verification command `{}` failed (exit {}, retry {}/{}). Fix the root cause and verify:\n\n{}",
                    outcome.command, outcome.exit_code, attempt, task.max_retries, outcome.output_tail
                );
            } else {
                // No verify_command configured -> finalize directly.
                self.finalize_subagent_task(task_id, repo_key, &reply.content, attempt)
                    .await?;
                return Ok(());
            }
        }
    }

    async fn finalize_subagent_task(
        self: &Arc<Self>,
        task_id: &str,
        repo_key: &str,
        summary: &str,
        retries: u32,
    ) -> EngineResult<()> {
        let current = self.db.get_delegated_task(task_id).await?;
        if current.work_state == WorkState::Cancelled {
            return Ok(());
        }
        // Ensure required output schema was satisfied if configured.
        if let Some(schema) = &current.output_schema {
            match &current.output_json {
                Some(val) => validate_output_against_schema(schema, val)?,
                None => {
                    return Err(EngineError::Mcp(McpError::SchemaValidation(
                        "delegated task required output_schema but no structured output was submitted"
                            .into(),
                    )));
                }
            }
        }

        self.path_locks.release(repo_key, task_id);

        let updated = self
            .db
            .update_delegated_task_result(
                task_id,
                WorkState::ResultAvailable,
                Some(summary),
                None,
                Some(retries),
            )
            .await?;
        self.db
            .update_thread_state(&updated.child_thread_id, WorkState::ResultAvailable)
            .await?;
        self.db
            .append_event(
                Some(&updated.parent_thread_id),
                "subagent.result_available",
                json!({
                    "task_id": updated.id,
                    "child_thread_id": updated.child_thread_id,
                    "title": updated.title,
                    "retries": retries,
                }),
            )
            .await?;
        self.emit_ws(WsServerEvent::DelegationUpdated {
            task: updated.clone(),
        });

        self.maybe_wake_parent(&updated.parent_thread_id).await?;
        Ok(())
    }

    /// Zero-polling reactive parent wakeup: once all active children of a parent thread have reached
    /// terminal states, deliver a single concise batch summary back to the parent orchestrator.
    async fn maybe_wake_parent(self: &Arc<Self>, parent_thread_id: &str) -> EngineResult<()> {
        let remaining = self
            .db
            .count_active_child_delegations(parent_thread_id)
            .await?;
        if remaining > 0 {
            return Ok(());
        }

        let children = self.db.list_child_delegations(parent_thread_id).await?;
        let undelivered: Vec<DelegatedTask> = children
            .into_iter()
            .filter(|t| {
                t.delivered_at.is_none()
                    && matches!(
                        t.work_state,
                        WorkState::ResultAvailable | WorkState::Failed | WorkState::Cancelled
                    )
            })
            .collect();
        if undelivered.is_empty() {
            return Ok(());
        }

        let mut wakeup_body = String::from("## Delegated Subagent Completion Wakeup\n");
        for t in &undelivered {
            wakeup_body.push_str(&format!(
                "\n### [{}] {} ({})\n- Task ID: `{}` | Child Thread: `{}`\n- Summary: {}\n",
                t.work_state.as_str(),
                t.title,
                t.role.as_str(),
                t.id,
                t.child_thread_id,
                t.summary.as_deref().unwrap_or("(no summary)")
            ));
            if let Some(out) = &t.output_json {
                wakeup_body.push_str(&format!("- Structured Output: `{}`\n", out));
            }
            self.db.mark_delegated_task_delivered(&t.id).await?;
            self.db
                .record_work_step(
                    parent_thread_id,
                    WorkStepKind::SubagentSummary,
                    &format!(
                        "{} [{}]: {}",
                        t.title,
                        t.work_state.as_str(),
                        t.summary
                            .as_deref()
                            .unwrap_or("")
                            .lines()
                            .next()
                            .unwrap_or("")
                    ),
                    json!({"task_id": t.id, "child_thread_id": t.child_thread_id}),
                )
                .await?;
        }

        self.db
            .enqueue_outbox(
                OutboxKind::WakeParent,
                json!({
                    "parent_thread_id": parent_thread_id,
                    "delivered_tasks": undelivered.iter().map(|t| &t.id).collect::<Vec<_>>(),
                }),
                None,
            )
            .await?;

        // Wake the parent orchestrator with CreatedBy::SubagentWakeup (NEVER touching last_user_activity_at).
        let _ = self
            .execute_turn(
                parent_thread_id,
                &wakeup_body,
                CreatedBy::SubagentWakeup,
                false,
            )
            .await?;

        Ok(())
    }

    /// Recursively cancel a delegated task and all of its descendants.
    pub fn cancel_delegated_task_cascade<'a>(
        &'a self,
        task_id: &'a str,
        reason: Option<&'a str>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = EngineResult<Vec<String>>> + Send + 'a>>
    {
        Box::pin(async move {
            let task = self.db.get_delegated_task(task_id).await?;
            let mut cancelled_ids = Vec::new();

            // Cascade to grandchildren first.
            let descendants = self
                .db
                .list_child_delegations(&task.child_thread_id)
                .await?;
            for child in descendants {
                let mut sub = self
                    .cancel_delegated_task_cascade(&child.id, reason)
                    .await?;
                cancelled_ids.append(&mut sub);
            }

            // Locks were acquired against the parent repository key (falling back to the
            // agent workspace), not necessarily the child thread repo. Release the exact key.
            let parent_thread = self.db.get_thread(&task.parent_thread_id).await?;
            let agent = self.db.get_agent(&parent_thread.agent_id).await?;
            let repo_key = parent_thread
                .repo_path
                .clone()
                .unwrap_or(agent.workspace_path.clone());
            self.path_locks.release(&repo_key, &task.id);

            let msg = format!(
                "Cancelled: {}",
                reason.unwrap_or("requested by orchestrator")
            );
            let updated = self
                .db
                .update_delegated_task_result(
                    &task.id,
                    WorkState::Cancelled,
                    Some(&msg),
                    None,
                    None,
                )
                .await?;
            self.db
                .update_thread_state(&task.child_thread_id, WorkState::Cancelled)
                .await?;
            self.emit_ws(WsServerEvent::DelegationUpdated { task: updated });
            cancelled_ids.push(task.id);
            Ok(cancelled_ids)
        })
    }

    /// Fork a side thread or merge distilled findings back into a parent thread.
    pub async fn transfer_thread(
        &self,
        action: &str,
        source_thread_id: &str,
        target_thread_id: Option<&str>,
        title: Option<&str>,
    ) -> EngineResult<serde_json::Value> {
        let src = self.db.get_thread(source_thread_id).await?;
        match action {
            "fork" => {
                let messages = self.db.list_latest_messages(&src.id, 500).await?;
                let steps = self.db.list_recent_work_steps(&src.id, 60).await?;
                let bundle = self.handoff.build_handoff(
                    &src.title,
                    src.runtime_instructions_profile,
                    &messages,
                    &steps,
                );
                let forked = self
                    .db
                    .create_thread(
                        &src.agent_id,
                        Some(&src.id),
                        RelationshipToParent::Fork,
                        title.unwrap_or(&format!("Fork: {}", src.title)),
                        src.runtime_instructions_profile,
                        src.permission_ceiling,
                        &src.provider,
                        &src.model,
                        &src.reasoning_effort,
                        src.repo_path.as_deref(),
                        src.worktree_path.as_deref(),
                        src.worktree_branch.as_deref(),
                    )
                    .await?;
                self.db
                    .append_message(
                        &forked.id,
                        MessageRole::System,
                        CreatedBy::System,
                        &bundle.rendered_context,
                        json!({"forked_from": src.id}),
                    )
                    .await?;
                Ok(json!({
                    "action": "fork",
                    "forked_thread_id": forked.id,
                    "estimated_handoff_tokens": bundle.estimated_tokens
                }))
            }
            "merge_back" => {
                let dst_id = target_thread_id
                    .or(src.parent_thread_id.as_deref())
                    .ok_or_else(|| {
                        EngineError::InvalidState(
                            "merge_back requires target_thread_id or a parent thread".into(),
                        )
                    })?;
                let src_msgs = self.db.list_latest_messages(&src.id, 500).await?;
                let latest = src_msgs
                    .iter()
                    .rev()
                    .find(|m| m.role == MessageRole::Assistant)
                    .map(|m| m.content.as_str())
                    .unwrap_or("(no assistant conclusions)");
                let merged_text = format!(
                    "## Merged Side-Thread Findings from `{}` ({})\n{}",
                    src.id, src.title, latest
                );
                let msg = self
                    .db
                    .append_message(
                        dst_id,
                        MessageRole::SubagentResult,
                        CreatedBy::SubagentWakeup,
                        &merged_text,
                        json!({"merged_from_thread_id": src.id}),
                    )
                    .await?;
                self.emit_ws(WsServerEvent::MessageAppended {
                    message: msg.clone(),
                });
                Ok(json!({
                    "action": "merge_back",
                    "target_thread_id": dst_id,
                    "message_id": msg.id
                }))
            }
            other => Err(EngineError::InvalidState(format!(
                "unsupported thread_transfer action '{other}'"
            ))),
        }
    }

    async fn set_agent_status(
        &self,
        agent_id: &str,
        status: AgentStatus,
        thread_id: &str,
    ) -> EngineResult<()> {
        self.db.update_agent_status(agent_id, status).await?;
        let active_children = self.db.count_active_child_delegations(thread_id).await?;
        self.emit_ws(WsServerEvent::AgentStatusChanged {
            agent_id: agent_id.to_string(),
            status,
            active_children,
        });
        Ok(())
    }
}

impl OrchestratorEngine {
    async fn thread_is_descendant_of(
        &self,
        thread_id: &str,
        ancestor_id: &str,
    ) -> EngineResult<bool> {
        let mut current = self.db.get_thread(thread_id).await?;
        for _ in 0..128 {
            if current.id == ancestor_id {
                return Ok(true);
            }
            let Some(parent) = current.parent_thread_id.clone() else {
                return Ok(false);
            };
            current = self.db.get_thread(&parent).await?;
        }
        Ok(false)
    }

    /// Object-level MCP authorization. Session possession alone is never authority:
    /// workers/routines are confined to their own thread, while orchestrators may act only
    /// within their agent or the delegated subtree rooted at their own thread.
    async fn authorize_thread_access(
        &self,
        caller: &SessionClaims,
        thread_id: &str,
    ) -> Result<opensui_protocol::Thread, McpError> {
        let target = self
            .db
            .get_thread(thread_id)
            .await
            .map_err(|_| McpError::PermissionDenied("thread is outside caller scope".into()))?;
        let allowed = match caller.profile {
            RuntimeInstructionsProfile::Worker | RuntimeInstructionsProfile::Routine => {
                target.id == caller.thread_id
            }
            RuntimeInstructionsProfile::Orchestrator => {
                target.agent_id == caller.agent_id
                    || self
                        .thread_is_descendant_of(&target.id, &caller.thread_id)
                        .await
                        .unwrap_or(false)
            }
        };
        if !allowed {
            return Err(McpError::PermissionDenied(
                "cross-agent or cross-subtree thread access denied".into(),
            ));
        }
        Ok(target)
    }

    async fn authorize_task_access(
        &self,
        caller: &SessionClaims,
        task_id: &str,
    ) -> Result<DelegatedTask, McpError> {
        let task = self
            .db
            .get_delegated_task(task_id)
            .await
            .map_err(|_| McpError::PermissionDenied("task is outside caller scope".into()))?;
        self.authorize_thread_access(caller, &task.parent_thread_id)
            .await?;
        Ok(task)
    }
}

#[async_trait]
impl ControlPlaneBackend for OrchestratorEngine {
    async fn orchestrator_capabilities(
        &self,
        caller: &SessionClaims,
    ) -> Result<serde_json::Value, McpError> {
        let caps = self.providers.list_capabilities();
        Ok(json!({
            "caller_thread_id": caller.thread_id,
            "permission_ceiling": caller.permission_ceiling,
            "providers": caps,
        }))
    }

    async fn delegate_task(
        &self,
        _caller: &SessionClaims,
        _request: DelegateTaskRequest,
    ) -> Result<serde_json::Value, McpError> {
        Err(McpError::Internal(
            "Use Arc<OrchestratorEngine> wrapper for ControlPlaneBackend".into(),
        ))
    }

    async fn task_status(
        &self,
        caller: &SessionClaims,
        task_id: &str,
    ) -> Result<serde_json::Value, McpError> {
        self.authorize_task_access(caller, task_id).await?;
        let task = self
            .db
            .get_delegated_task(task_id)
            .await
            .map_err(|e| McpError::Internal(e.to_string()))?;
        if task.work_state == WorkState::ResultAvailable {
            let _ = self.db.mark_delegated_task_delivered(task_id).await;
        }
        serde_json::to_value(task).map_err(|e| McpError::Internal(e.to_string()))
    }

    async fn task_cancel(
        &self,
        caller: &SessionClaims,
        task_id: &str,
        reason: Option<&str>,
    ) -> Result<serde_json::Value, McpError> {
        self.authorize_task_access(caller, task_id).await?;
        let cancelled = self
            .cancel_delegated_task_cascade(task_id, reason)
            .await
            .map_err(|e| McpError::Internal(e.to_string()))?;
        Ok(json!({ "cancelled_task_ids": cancelled }))
    }

    async fn submit_output(
        &self,
        caller: &SessionClaims,
        output: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        let task = self
            .db
            .find_delegated_task_by_child_thread(&caller.thread_id)
            .await
            .map_err(|e| McpError::Internal(e.to_string()))?
            .ok_or_else(|| {
                McpError::InvalidParams("caller thread is not a delegated task".into())
            })?;
        if let Some(schema) = &task.output_schema {
            validate_output_against_schema(schema, &output)?;
        }
        self.db
            .update_delegated_task_result(&task.id, task.work_state, None, Some(&output), None)
            .await
            .map_err(|e| McpError::Internal(e.to_string()))?;
        Ok(json!({ "accepted": true, "task_id": task.id }))
    }

    async fn thread_read(
        &self,
        caller: &SessionClaims,
        thread_id: &str,
        after_seq: i64,
        limit: i64,
    ) -> Result<serde_json::Value, McpError> {
        self.authorize_thread_access(caller, thread_id).await?;
        let msgs = self
            .db
            .list_messages(thread_id, after_seq, limit)
            .await
            .map_err(|e| McpError::Internal(e.to_string()))?;
        Ok(json!({ "thread_id": thread_id, "messages": msgs }))
    }

    async fn thread_send(
        &self,
        caller: &SessionClaims,
        thread_id: &str,
        message: &str,
        mode: QueueMode,
        fresh_context: bool,
    ) -> Result<serde_json::Value, McpError> {
        self.authorize_thread_access(caller, thread_id).await?;
        let mbx = self
            .db
            .enqueue_mailbox(
                thread_id,
                None,
                mode,
                fresh_context,
                CreatedBy::Agent,
                &self.vault.redaction().redact_text(message),
                json!({"sender_thread_id": caller.thread_id}),
            )
            .await
            .map_err(|e| McpError::Internal(e.to_string()))?;
        Ok(json!({ "queued": true, "mailbox_id": mbx.id }))
    }

    async fn thread_transfer(
        &self,
        caller: &SessionClaims,
        action: &str,
        source_thread_id: Option<&str>,
        target_thread_id: Option<&str>,
        title: Option<&str>,
    ) -> Result<serde_json::Value, McpError> {
        let src = source_thread_id.unwrap_or(&caller.thread_id);
        self.authorize_thread_access(caller, src).await?;
        if let Some(target) = target_thread_id {
            self.authorize_thread_access(caller, target).await?;
        }
        self.transfer_thread(action, src, target_thread_id, title)
            .await
            .map_err(|e| McpError::Internal(e.to_string()))
    }

    async fn ask_user(
        &self,
        caller: &SessionClaims,
        title: &str,
        summary: &str,
        options: Vec<String>,
    ) -> Result<serde_json::Value, McpError> {
        let item = self
            .db
            .create_attention_item(
                &caller.agent_id,
                Some(&caller.thread_id),
                None,
                AttentionKind::ArchitectureQuestion,
                title,
                summary,
                &options,
            )
            .await
            .map_err(|e| McpError::Internal(e.to_string()))?;
        self.emit_ws(WsServerEvent::AttentionRaised { item: item.clone() });
        Ok(json!({ "attention_id": item.id, "status": "waiting_for_human" }))
    }

    async fn routine_no_update(
        &self,
        caller: &SessionClaims,
        note: Option<&str>,
    ) -> Result<serde_json::Value, McpError> {
        self.db
            .append_event(
                Some(&caller.thread_id),
                "routine.no_update",
                json!({ "quiet": true, "note": note }),
            )
            .await
            .map_err(|e| McpError::Internal(e.to_string()))?;
        Ok(json!({ "quiet": true }))
    }

    async fn mission_status(
        &self,
        _caller: &SessionClaims,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        let value = self
            .mcp_mission_status(args)
            .await
            .map_err(|e| McpError::Internal(e.to_string()))?;
        Ok(self.redaction().redact_json(&value))
    }

    async fn context_pack_get(
        &self,
        caller: &SessionClaims,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        let value = self
            .mcp_context_pack_get(args, caller.permission_ceiling, &caller.thread_id)
            .await
            .map_err(|e| match e {
                EngineError::PermissionDenied(m) => McpError::PermissionDenied(m),
                other => McpError::Internal(other.to_string()),
            })?;
        Ok(self.redaction().redact_json(&value))
    }

    async fn directive_search(
        &self,
        caller: &SessionClaims,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        let value = self
            .mcp_directive_search(args, caller.profile)
            .await
            .map_err(|e| McpError::Internal(e.to_string()))?;
        Ok(self.redaction().redact_json(&value))
    }

    async fn quota_status(
        &self,
        _caller: &SessionClaims,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        let value = self
            .mcp_quota_status(args)
            .await
            .map_err(|e| McpError::Internal(e.to_string()))?;
        Ok(self.redaction().redact_json(&value))
    }

    async fn forge_pr_status(
        &self,
        _caller: &SessionClaims,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        let value = self
            .mcp_forge_pr_status(args)
            .await
            .map_err(|e| McpError::Internal(e.to_string()))?;
        Ok(self.redaction().redact_json(&value))
    }

    async fn forge_read_pr_guide(
        &self,
        _caller: &SessionClaims,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        let value = self
            .mcp_forge_read_pr_guide(args)
            .await
            .map_err(|e| McpError::Internal(e.to_string()))?;
        Ok(self.redaction().redact_json(&value))
    }

    async fn sandbox_capabilities(
        &self,
        _caller: &SessionClaims,
        _args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        let value = self
            .mcp_sandbox_capabilities()
            .await
            .map_err(|e| McpError::Internal(e.to_string()))?;
        Ok(self.redaction().redact_json(&value))
    }
}

/// Newtype wrapper enabling `Arc<OrchestratorEngine>` to implement `ControlPlaneBackend`
/// including spawning async full-session delegated children.
#[derive(Clone)]
pub struct EngineMcpBackend(pub Arc<OrchestratorEngine>);

#[async_trait]
impl ControlPlaneBackend for EngineMcpBackend {
    async fn orchestrator_capabilities(
        &self,
        caller: &SessionClaims,
    ) -> Result<serde_json::Value, McpError> {
        self.0.orchestrator_capabilities(caller).await
    }

    async fn delegate_task(
        &self,
        caller: &SessionClaims,
        request: DelegateTaskRequest,
    ) -> Result<serde_json::Value, McpError> {
        let task = self
            .0
            .spawn_delegated_task(&caller.thread_id, request)
            .await
            .map_err(|e| match e {
                EngineError::PermissionDenied(m) => McpError::PermissionDenied(m),
                EngineError::LockConflict(c) => McpError::InvalidParams(c.to_string()),
                other => McpError::Internal(other.to_string()),
            })?;
        Ok(json!({
            "task_id": task.id,
            "child_thread_id": task.child_thread_id,
            "work_state": task.work_state,
            "next": "Completion automatically wakes this parent thread. Do not poll."
        }))
    }

    async fn task_status(
        &self,
        caller: &SessionClaims,
        task_id: &str,
    ) -> Result<serde_json::Value, McpError> {
        self.0.task_status(caller, task_id).await
    }

    async fn task_cancel(
        &self,
        caller: &SessionClaims,
        task_id: &str,
        reason: Option<&str>,
    ) -> Result<serde_json::Value, McpError> {
        self.0.task_cancel(caller, task_id, reason).await
    }

    async fn submit_output(
        &self,
        caller: &SessionClaims,
        output: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        self.0.submit_output(caller, output).await
    }

    async fn thread_read(
        &self,
        caller: &SessionClaims,
        thread_id: &str,
        after_seq: i64,
        limit: i64,
    ) -> Result<serde_json::Value, McpError> {
        self.0
            .thread_read(caller, thread_id, after_seq, limit)
            .await
    }

    async fn thread_send(
        &self,
        caller: &SessionClaims,
        thread_id: &str,
        message: &str,
        mode: QueueMode,
        fresh_context: bool,
    ) -> Result<serde_json::Value, McpError> {
        self.0
            .thread_send(caller, thread_id, message, mode, fresh_context)
            .await
    }

    async fn thread_transfer(
        &self,
        caller: &SessionClaims,
        action: &str,
        source_thread_id: Option<&str>,
        target_thread_id: Option<&str>,
        title: Option<&str>,
    ) -> Result<serde_json::Value, McpError> {
        self.0
            .thread_transfer(caller, action, source_thread_id, target_thread_id, title)
            .await
    }

    async fn ask_user(
        &self,
        caller: &SessionClaims,
        title: &str,
        summary: &str,
        options: Vec<String>,
    ) -> Result<serde_json::Value, McpError> {
        self.0.ask_user(caller, title, summary, options).await
    }

    async fn routine_no_update(
        &self,
        caller: &SessionClaims,
        note: Option<&str>,
    ) -> Result<serde_json::Value, McpError> {
        self.0.routine_no_update(caller, note).await
    }

    async fn mission_status(
        &self,
        caller: &SessionClaims,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        ControlPlaneBackend::mission_status(self.0.as_ref(), caller, args).await
    }

    async fn context_pack_get(
        &self,
        caller: &SessionClaims,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        ControlPlaneBackend::context_pack_get(self.0.as_ref(), caller, args).await
    }

    async fn directive_search(
        &self,
        caller: &SessionClaims,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        ControlPlaneBackend::directive_search(self.0.as_ref(), caller, args).await
    }

    async fn quota_status(
        &self,
        caller: &SessionClaims,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        ControlPlaneBackend::quota_status(self.0.as_ref(), caller, args).await
    }

    async fn forge_pr_status(
        &self,
        caller: &SessionClaims,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        ControlPlaneBackend::forge_pr_status(self.0.as_ref(), caller, args).await
    }

    async fn forge_read_pr_guide(
        &self,
        caller: &SessionClaims,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        ControlPlaneBackend::forge_read_pr_guide(self.0.as_ref(), caller, args).await
    }

    async fn sandbox_capabilities(
        &self,
        caller: &SessionClaims,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        ControlPlaneBackend::sandbox_capabilities(self.0.as_ref(), caller, args).await
    }
}
