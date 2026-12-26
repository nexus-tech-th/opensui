use chrono::{DateTime, Utc};
use opensui_protocol::*;
use sqlx::Row;
use uuid::Uuid;

use crate::error::{DbError, DbResult};
use crate::pool::Database;

/// A newly stored webhook URL whose private cleanup ticket is still armed.
pub struct WebhookReplacement<'a> {
    pub kind: &'a str,
    pub label: &'a str,
    pub url_secret_ref: &'a str,
    pub enabled: bool,
    pub store_ticket_id: &'a str,
}

pub(crate) fn parse_dt(s: &str) -> DbResult<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .map(|d| d.with_timezone(&Utc))
        .map_err(|_| DbError::InvalidTimestamp(s.to_string()))
}

pub(crate) fn parse_opt_dt(s: Option<String>) -> DbResult<Option<DateTime<Utc>>> {
    match s {
        Some(v) => Ok(Some(parse_dt(&v)?)),
        None => Ok(None),
    }
}

/// Best-effort determination of an approval claim after a transaction commit error. Recovery
/// must distinguish these states: only `NotCommitted` may clear an in-memory winner; ambiguous
/// outcomes must fail closed instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevicePairingClaimCommitState {
    Committed,
    NotCommitted,
    Indeterminate,
}

pub type DevicePairingClaimRecovery = Box<dyn FnOnce(DevicePairingClaimCommitState) + Send>;

#[cfg(feature = "pairing-fault-injection")]
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevicePairingCommitFault {
    Rollback,
    CommittedThenError,
    AmbiguousRollback,
    AmbiguousCommitted,
    PendingCommit,
}

#[cfg(not(feature = "pairing-fault-injection"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DevicePairingCommitFault {}

fn no_pairing_claim_recovery() -> DevicePairingClaimRecovery {
    Box::new(|_| {})
}

/// The outcome of settling an exact outbox claim. `ClaimLost` is a normal
/// control-flow outcome — the row is owned by a newer generation or already settled —
/// never an error; every caller handles it deliberately and benignly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimSettlement {
    Settled,
    ClaimLost,
}

impl Database {
    // =========================== AGENTS ===========================

    pub async fn create_agent(&self, mut req: CreateAgentRequest) -> DbResult<Agent> {
        let now = Utc::now();
        let id = format!("agt_{}", Uuid::new_v4().simple());
        req.delegation_policy.max_child_summary_chars =
            req.delegation_policy.clamped_max_child_summary_chars();
        let droplet_json = serde_json::to_string(&req.droplet_config)?;
        let backup_json = serde_json::to_string(&req.backup_models)?;
        let delegation_json = serde_json::to_string(&req.delegation_policy)?;
        let now_s = now.to_rfc3339();

        // Agent lifecycle invariant: agents are archived (`hidden_at`) and never
        // physically deleted in production code. Owner-level attention items
        // (crash BUILD_BLOCKER alerts, device pairing) are anchored on visible
        // agents, and attention_items.agent_id is ON DELETE CASCADE: a hard delete
        // would cascade away the owner's only record of a crashed run.
        sqlx::query(
            r#"
            INSERT INTO agents (
                id, name, role_title, execution_role, workspace_path, standing_instructions,
                status, droplet_config_json, primary_provider, primary_provider_instance_id,
                target_environment_id,
                primary_model, reasoning_effort, backup_models_json, delegation_policy_json,
                access_policy, busy_message_mode, handoff_token_cap, auto_compact_threshold_pct,
                created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(&req.name)
        .bind(&req.role_title)
        .bind(req.execution_role.as_str())
        .bind(&req.workspace_path)
        .bind(&req.standing_instructions)
        .bind(AgentStatus::Idle.as_str())
        .bind(&droplet_json)
        .bind(&req.primary_provider)
        .bind(&req.primary_provider_instance_id)
        .bind(
            req.target_environment_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
        )
        .bind(&req.primary_model)
        .bind(&req.reasoning_effort)
        .bind(&backup_json)
        .bind(&delegation_json)
        .bind(req.access_policy.as_str())
        .bind(req.busy_message_mode.as_str())
        .bind(req.handoff_token_cap as i64)
        .bind(req.auto_compact_threshold_pct as i64)
        .bind(&now_s)
        .bind(&now_s)
        .execute(self.pool())
        .await?;

        self.get_agent(&id).await
    }

    pub async fn get_agent(&self, agent_id: &str) -> DbResult<Agent> {
        let row = sqlx::query("SELECT * FROM agents WHERE id = ?")
            .bind(agent_id)
            .fetch_optional(self.pool())
            .await?
            .ok_or_else(|| DbError::NotFound(format!("agent {agent_id}")))?;
        row_to_agent(row)
    }

    pub async fn list_agents(&self) -> DbResult<Vec<Agent>> {
        self.list_agents_filtered(false).await
    }

    /// List agents with explicit archive visibility. `list_agents` retains the
    /// backwards-compatible behavior of hiding archived rows.
    pub async fn list_agents_filtered(&self, include_archived: bool) -> DbResult<Vec<Agent>> {
        let rows = if include_archived {
            sqlx::query("SELECT * FROM agents ORDER BY created_at ASC")
                .fetch_all(self.pool())
                .await?
        } else {
            sqlx::query("SELECT * FROM agents WHERE hidden_at IS NULL ORDER BY created_at ASC")
                .fetch_all(self.pool())
                .await?
        };
        rows.into_iter().map(row_to_agent).collect()
    }

    pub async fn archive_agent(&self, agent_id: &str, now: DateTime<Utc>) -> DbResult<Agent> {
        let now_s = now.to_rfc3339();
        let result = sqlx::query("UPDATE agents SET hidden_at = ?, updated_at = ? WHERE id = ?")
            .bind(&now_s)
            .bind(&now_s)
            .bind(agent_id)
            .execute(self.pool())
            .await?;
        if result.rows_affected() == 0 {
            return Err(DbError::NotFound(format!("agent {agent_id}")));
        }
        self.get_agent(agent_id).await
    }

    pub async fn restore_agent(&self, agent_id: &str, now: DateTime<Utc>) -> DbResult<Agent> {
        let result = sqlx::query("UPDATE agents SET hidden_at = NULL, updated_at = ? WHERE id = ?")
            .bind(now.to_rfc3339())
            .bind(agent_id)
            .execute(self.pool())
            .await?;
        if result.rows_affected() == 0 {
            return Err(DbError::NotFound(format!("agent {agent_id}")));
        }
        self.get_agent(agent_id).await
    }

    pub async fn update_agent_status(&self, agent_id: &str, status: AgentStatus) -> DbResult<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query("UPDATE agents SET status = ?, updated_at = ? WHERE id = ?")
            .bind(status.as_str())
            .bind(&now)
            .bind(agent_id)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// Transaction-composable variant of `update_agent_status` for multi-write
    /// control-plane state transitions.
    pub async fn update_agent_status_in_transaction(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        agent_id: &str,
        status: AgentStatus,
    ) -> DbResult<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query("UPDATE agents SET status = ?, updated_at = ? WHERE id = ?")
            .bind(status.as_str())
            .bind(&now)
            .bind(agent_id)
            .execute(&mut **tx)
            .await?;
        Ok(())
    }

    /// Apply a first-party agent patch. JSON columns are re-serialized atomically;
    /// callers intentionally cannot patch hidden/deleted identity fields through this method.
    pub async fn update_agent(&self, agent_id: &str, patch: &serde_json::Value) -> DbResult<Agent> {
        let current = self.get_agent(agent_id).await?;
        let string_field = |key: &str, fallback: &str| {
            patch
                .get(key)
                .and_then(|v| v.as_str())
                .unwrap_or(fallback)
                .to_string()
        };
        let name = string_field("name", &current.name);
        let role_title = string_field("role_title", &current.role_title);
        let primary_provider = string_field("primary_provider", &current.primary_provider);
        let primary_model = string_field("primary_model", &current.primary_model);
        let reasoning_effort = string_field("reasoning_effort", &current.reasoning_effort);
        let droplet_config = patch
            .get("droplet_config")
            .cloned()
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or(current.droplet_config);
        let access_policy = patch
            .get("access_policy")
            .and_then(|v| v.as_str())
            .map(AccessPolicy::from_db)
            .unwrap_or(current.access_policy);
        let status = patch
            .get("status")
            .and_then(|v| v.as_str())
            .map(AgentStatus::from_db)
            .unwrap_or(current.status);
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            UPDATE agents SET name = ?, role_title = ?, status = ?, droplet_config_json = ?,
                primary_provider = ?, primary_model = ?, reasoning_effort = ?, access_policy = ?, updated_at = ?
            WHERE id = ?
            "#,
        )
        .bind(name)
        .bind(role_title)
        .bind(status.as_str())
        .bind(serde_json::to_string(&droplet_config)?)
        .bind(primary_provider)
        .bind(primary_model)
        .bind(reasoning_effort)
        .bind(access_policy.as_str())
        .bind(&now)
        .bind(agent_id)
        .execute(self.pool())
        .await?;
        self.get_agent(agent_id).await
    }

    /// Apply a complete operator patch to agent execution and behavior fields in
    /// one atomic UPDATE. Nullable `primary_provider_instance_id` preserves explicit
    /// clear semantics through `UpdateAgentRequest`'s double-option patch shape.
    pub async fn update_agent_full(
        &self,
        agent_id: &str,
        patch: UpdateAgentRequest,
    ) -> DbResult<Agent> {
        let current = self.get_agent(agent_id).await?;
        let name = patch.name.unwrap_or(current.name);
        let role_title = patch.role_title.unwrap_or(current.role_title);
        let workspace_path = patch.workspace_path.unwrap_or(current.workspace_path);
        let standing_instructions = patch
            .standing_instructions
            .unwrap_or(current.standing_instructions);
        let primary_provider = patch.primary_provider.unwrap_or(current.primary_provider);
        let primary_provider_instance_id = match patch.primary_provider_instance_id {
            Some(value) => value,
            None => current.primary_provider_instance_id,
        };
        let target_environment_id = match patch.target_environment_id {
            Some(value) => {
                let trimmed = value.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                }
            }
            None => current.target_environment_id,
        };
        let primary_model = patch.primary_model.unwrap_or(current.primary_model);
        let reasoning_effort = patch.reasoning_effort.unwrap_or(current.reasoning_effort);
        let backup_models = patch.backup_models.unwrap_or(current.backup_models);
        let mut delegation_policy = patch.delegation_policy.unwrap_or(current.delegation_policy);
        delegation_policy.max_child_summary_chars =
            delegation_policy.clamped_max_child_summary_chars();
        let access_policy = patch.access_policy.unwrap_or(current.access_policy);
        let busy_message_mode = patch.busy_message_mode.unwrap_or(current.busy_message_mode);
        let droplet_config = patch.droplet_config.unwrap_or(current.droplet_config);
        let handoff_token_cap = patch.handoff_token_cap.unwrap_or(current.handoff_token_cap);
        let auto_compact_threshold_pct = patch
            .auto_compact_threshold_pct
            .unwrap_or(current.auto_compact_threshold_pct);
        let now = Utc::now().to_rfc3339();
        let result = sqlx::query(
            r#"
            UPDATE agents SET
                name = ?, role_title = ?, workspace_path = ?, standing_instructions = ?,
                droplet_config_json = ?, primary_provider = ?, primary_provider_instance_id = ?,
                target_environment_id = ?,
                primary_model = ?, reasoning_effort = ?, backup_models_json = ?,
                delegation_policy_json = ?, access_policy = ?, busy_message_mode = ?,
                handoff_token_cap = ?, auto_compact_threshold_pct = ?, updated_at = ?
            WHERE id = ?
            "#,
        )
        .bind(name)
        .bind(role_title)
        .bind(workspace_path)
        .bind(standing_instructions)
        .bind(serde_json::to_string(&droplet_config)?)
        .bind(primary_provider)
        .bind(primary_provider_instance_id)
        .bind(target_environment_id)
        .bind(primary_model)
        .bind(reasoning_effort)
        .bind(serde_json::to_string(&backup_models)?)
        .bind(serde_json::to_string(&delegation_policy)?)
        .bind(access_policy.as_str())
        .bind(busy_message_mode.as_str())
        .bind(handoff_token_cap as i64)
        .bind(auto_compact_threshold_pct as i64)
        .bind(&now)
        .bind(agent_id)
        .execute(self.pool())
        .await?;
        if result.rows_affected() == 0 {
            return Err(DbError::NotFound(format!("agent {agent_id}")));
        }
        self.get_agent(agent_id).await
    }

    // =========================== THREADS ===========================

    #[allow(clippy::too_many_arguments)]
    pub async fn create_thread(
        &self,
        agent_id: &str,
        parent_thread_id: Option<&str>,
        relationship: RelationshipToParent,
        title: &str,
        profile: RuntimeInstructionsProfile,
        permission_ceiling: AccessPolicy,
        provider: &str,
        model: &str,
        reasoning_effort: &str,
        repo_path: Option<&str>,
        worktree_path: Option<&str>,
        worktree_branch: Option<&str>,
    ) -> DbResult<Thread> {
        let now = Utc::now();
        let now_s = now.to_rfc3339();
        let id = format!("thr_{}", Uuid::new_v4().simple());
        let default_sandbox_tier = SandboxTier::default_for_host() as i64;

        sqlx::query(
            r#"
            INSERT INTO threads (
                id, agent_id, parent_thread_id, relationship_to_parent, title, work_state,
                runtime_instructions_profile, permission_ceiling, sandbox_tier, provider, provider_instance_id,
                model, reasoning_effort, repo_path, worktree_path, worktree_branch, created_at, updated_at
            ) VALUES (
                ?, ?, ?, ?, ?, 'idle', ?, ?,
                COALESCE((SELECT sandbox_tier FROM threads WHERE id = ?), ?),
                ?, ?, ?, ?, ?, ?, ?, ?, ?
            )
            "#,
        )
        .bind(&id)
        .bind(agent_id)
        .bind(parent_thread_id)
        .bind(relationship.as_str())
        .bind(title)
        .bind(profile.as_str())
        .bind(permission_ceiling.as_str())
        .bind(parent_thread_id)
        .bind(default_sandbox_tier)
        .bind(provider)
        .bind(None::<String>)
        .bind(model)
        .bind(reasoning_effort)
        .bind(repo_path)
        .bind(worktree_path)
        .bind(worktree_branch)
        .bind(&now_s)
        .bind(&now_s)
        .execute(self.pool())
        .await?;

        self.get_thread(&id).await
    }

    /// Transaction-composable variant of `create_thread`: inserts the child thread row
    /// inside the caller's transaction and returns the new thread id.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_thread_in_transaction(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        thread_id: &str,
        agent_id: &str,
        parent_thread_id: Option<&str>,
        relationship: RelationshipToParent,
        title: &str,
        profile: RuntimeInstructionsProfile,
        permission_ceiling: AccessPolicy,
        provider: &str,
        model: &str,
        reasoning_effort: &str,
        repo_path: Option<&str>,
        worktree_path: Option<&str>,
        worktree_branch: Option<&str>,
    ) -> DbResult<String> {
        let now_s = Utc::now().to_rfc3339();
        let id = thread_id.to_string();
        let default_sandbox_tier = SandboxTier::default_for_host() as i64;
        sqlx::query(
            r#"
            INSERT INTO threads (
                id, agent_id, parent_thread_id, relationship_to_parent, title, work_state,
                runtime_instructions_profile, permission_ceiling, sandbox_tier, provider, provider_instance_id,
                model, reasoning_effort, repo_path, worktree_path, worktree_branch, created_at, updated_at
            ) VALUES (
                ?, ?, ?, ?, ?, 'idle', ?, ?,
                COALESCE((SELECT sandbox_tier FROM threads WHERE id = ?), ?),
                ?, ?, ?, ?, ?, ?, ?, ?, ?
            )
            "#,
        )
        .bind(&id)
        .bind(agent_id)
        .bind(parent_thread_id)
        .bind(relationship.as_str())
        .bind(title)
        .bind(profile.as_str())
        .bind(permission_ceiling.as_str())
        .bind(parent_thread_id)
        .bind(default_sandbox_tier)
        .bind(provider)
        .bind(None::<String>)
        .bind(model)
        .bind(reasoning_effort)
        .bind(repo_path)
        .bind(worktree_path)
        .bind(worktree_branch)
        .bind(&now_s)
        .bind(&now_s)
        .execute(&mut **tx)
        .await?;
        Ok(id)
    }

    pub async fn get_thread_in_transaction(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        thread_id: &str,
    ) -> DbResult<Thread> {
        let row = sqlx::query("SELECT * FROM threads WHERE id = ?")
            .bind(thread_id)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or_else(|| DbError::NotFound(format!("thread {thread_id}")))?;
        row_to_thread(row)
    }

    pub async fn get_agent_in_transaction(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        agent_id: &str,
    ) -> DbResult<Agent> {
        let row = sqlx::query("SELECT * FROM agents WHERE id = ?")
            .bind(agent_id)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or_else(|| DbError::NotFound(format!("agent {agent_id}")))?;
        row_to_agent(row)
    }

    pub async fn get_thread(&self, thread_id: &str) -> DbResult<Thread> {
        let row = sqlx::query("SELECT * FROM threads WHERE id = ?")
            .bind(thread_id)
            .fetch_optional(self.pool())
            .await?
            .ok_or_else(|| DbError::NotFound(format!("thread {thread_id}")))?;
        row_to_thread(row)
    }

    pub async fn list_threads(&self, agent_id: Option<&str>) -> DbResult<Vec<Thread>> {
        let rows = match agent_id {
            Some(aid) => {
                sqlx::query("SELECT * FROM threads WHERE agent_id = ? ORDER BY updated_at DESC")
                    .bind(aid)
                    .fetch_all(self.pool())
                    .await?
            }
            None => {
                sqlx::query("SELECT * FROM threads ORDER BY updated_at DESC")
                    .fetch_all(self.pool())
                    .await?
            }
        };
        rows.into_iter().map(row_to_thread).collect()
    }

    pub async fn list_threads_for_project(&self, project_id: &str) -> DbResult<Vec<Thread>> {
        let rows = sqlx::query(
            "SELECT * FROM threads WHERE project_id = ? ORDER BY updated_at DESC, created_at DESC",
        )
        .bind(project_id)
        .fetch_all(self.pool())
        .await?;
        rows.into_iter().map(row_to_thread).collect()
    }

    pub async fn update_thread_state(
        &self,
        thread_id: &str,
        work_state: WorkState,
    ) -> DbResult<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query("UPDATE threads SET work_state = ?, updated_at = ? WHERE id = ?")
            .bind(work_state.as_str())
            .bind(&now)
            .bind(thread_id)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// Transaction-composable variant of `update_thread_state` for dependent
    /// turn-completion writes.
    pub async fn update_thread_state_in_transaction(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        thread_id: &str,
        work_state: WorkState,
    ) -> DbResult<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query("UPDATE threads SET work_state = ?, updated_at = ? WHERE id = ?")
            .bind(work_state.as_str())
            .bind(&now)
            .bind(thread_id)
            .execute(&mut **tx)
            .await?;
        Ok(())
    }

    pub async fn update_thread_session(
        &self,
        thread_id: &str,
        provider: &str,
        model: &str,
        provider_session_id: Option<&str>,
        bump_epoch: bool,
        tokens_used: Option<u64>,
    ) -> DbResult<Thread> {
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let updated = self
            .update_thread_session_in_transaction(
                &mut tx,
                thread_id,
                provider,
                model,
                provider_session_id,
                bump_epoch,
                tokens_used,
            )
            .await?;
        tx.commit().await?;
        Ok(updated)
    }

    /// Update the durable provider binding inside a caller-owned immediate transaction.
    /// The current epoch/token baseline is read through the same transaction, and the
    /// returned row reflects the post-update binding. This keeps native-session binding,
    /// epoch advancement, and any enclosing dependent writes on one SQLite timeline.
    #[allow(clippy::too_many_arguments)]
    pub async fn update_thread_session_in_transaction(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        thread_id: &str,
        provider: &str,
        model: &str,
        provider_session_id: Option<&str>,
        bump_epoch: bool,
        tokens_used: Option<u64>,
    ) -> DbResult<Thread> {
        let now = Utc::now().to_rfc3339();
        let current =
            sqlx::query("SELECT session_epoch, context_tokens_used FROM threads WHERE id = ?")
                .bind(thread_id)
                .fetch_optional(&mut **tx)
                .await?
                .ok_or_else(|| DbError::NotFound(format!("thread {thread_id}")))?;
        let current_epoch: i64 = current.try_get("session_epoch")?;
        let current_tokens: i64 = current.try_get("context_tokens_used")?;
        let next_epoch = if bump_epoch {
            current_epoch + 1
        } else {
            current_epoch
        };
        let next_tokens = tokens_used
            .map(|tokens| tokens as i64)
            .unwrap_or(current_tokens);

        let updated = sqlx::query(
            r#"
            UPDATE threads
            SET provider = ?, model = ?, provider_session_id = ?, session_epoch = ?,
                context_tokens_used = ?, last_turn_activity_at = ?, updated_at = ?
            WHERE id = ?
            "#,
        )
        .bind(provider)
        .bind(model)
        .bind(provider_session_id)
        .bind(next_epoch)
        .bind(next_tokens)
        .bind(&now)
        .bind(&now)
        .bind(thread_id)
        .execute(&mut **tx)
        .await?;
        if updated.rows_affected() == 0 {
            return Err(DbError::NotFound(format!("thread {thread_id}")));
        }
        let row = sqlx::query("SELECT * FROM threads WHERE id = ?")
            .bind(thread_id)
            .fetch_one(&mut **tx)
            .await?;
        row_to_thread(row)
    }

    /// Atomically update the durable execution target for a thread. When
    /// `reset_session` is set, the disposable provider session is cleared and the
    /// session epoch is incremented in the same SQL statement, so stale native
    /// sessions can never be resumed after the target switch.
    #[allow(clippy::too_many_arguments)] // Public repository API contract is intentionally explicit.
    pub async fn update_thread_execution(
        &self,
        thread_id: &str,
        provider: &str,
        provider_instance_id: Option<&str>,
        model: &str,
        reasoning_effort: &str,
        reset_session: bool,
        now: DateTime<Utc>,
    ) -> DbResult<Thread> {
        let now_s = now.to_rfc3339();
        // The reset invariant is enforced inside the SQL statement itself: SQLite's
        // `IS`/`IS NOT` comparisons are NULL-safe, so changing either provider or
        // provider instance always clears the disposable native session and bumps the
        // epoch even when the caller forgot to request a reset. A model-only edit with
        // the same provider+instance remains the sole preservation path.
        let result = sqlx::query(
            r#"
            UPDATE threads
            SET provider = ?, provider_instance_id = ?, model = ?, reasoning_effort = ?,
                provider_session_id = CASE
                    WHEN ? OR provider IS NOT ? OR provider_instance_id IS NOT ? THEN NULL
                    ELSE provider_session_id
                END,
                session_epoch = session_epoch + CASE
                    WHEN ? OR provider IS NOT ? OR provider_instance_id IS NOT ? THEN 1
                    ELSE 0
                END,
                updated_at = ?
            WHERE id = ?
            "#,
        )
        .bind(provider)
        .bind(provider_instance_id)
        .bind(model)
        .bind(reasoning_effort)
        .bind(reset_session)
        .bind(provider)
        .bind(provider_instance_id)
        .bind(reset_session)
        .bind(provider)
        .bind(provider_instance_id)
        .bind(&now_s)
        .bind(thread_id)
        .execute(self.pool())
        .await?;
        if result.rows_affected() == 0 {
            return Err(DbError::NotFound(format!("thread {thread_id}")));
        }
        self.get_thread(thread_id).await
    }

    pub async fn touch_user_activity(&self, thread_id: &str) -> DbResult<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query("UPDATE threads SET last_user_activity_at = ?, updated_at = ? WHERE id = ?")
            .bind(&now)
            .bind(&now)
            .bind(thread_id)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    pub async fn touch_background_wakeup(&self, thread_id: &str) -> DbResult<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "UPDATE threads SET last_background_wakeup_at = ?, updated_at = ? WHERE id = ?",
        )
        .bind(&now)
        .bind(&now)
        .bind(thread_id)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    pub async fn set_thread_rate_limit(
        &self,
        thread_id: &str,
        reset_at: Option<DateTime<Utc>>,
    ) -> DbResult<()> {
        let now = Utc::now().to_rfc3339();
        let reset_s = reset_at.map(|d| d.to_rfc3339());
        sqlx::query("UPDATE threads SET rate_limit_reset_at = ?, updated_at = ? WHERE id = ?")
            .bind(reset_s)
            .bind(&now)
            .bind(thread_id)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// Apply one durable thread-organization action. Organization state is control-plane
    /// metadata only: it never alters the thread's immutable permission ceiling.
    pub async fn organize_thread(
        &self,
        thread_id: &str,
        action: ThreadOrganizeAction,
        snoozed_until: Option<DateTime<Utc>>,
        interaction_mode: Option<InteractionMode>,
    ) -> DbResult<Thread> {
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let thread = self
            .organize_thread_in_transaction(
                &mut tx,
                thread_id,
                action,
                snoozed_until,
                interaction_mode,
            )
            .await?;
        tx.commit().await?;
        Ok(thread)
    }

    /// Let the engine record the action and its effect on the agent in the same commit.
    pub async fn organize_thread_in_transaction(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        thread_id: &str,
        action: ThreadOrganizeAction,
        snoozed_until: Option<DateTime<Utc>>,
        interaction_mode: Option<InteractionMode>,
    ) -> DbResult<Thread> {
        self.get_thread_in_transaction(tx, thread_id).await?;
        let now = Utc::now().to_rfc3339();
        match action {
            ThreadOrganizeAction::Pin => {
                sqlx::query("UPDATE threads SET pinned = 1, updated_at = ? WHERE id = ?")
                    .bind(&now)
                    .bind(thread_id)
                    .execute(&mut **tx)
                    .await?;
            }
            ThreadOrganizeAction::Unpin => {
                sqlx::query("UPDATE threads SET pinned = 0, updated_at = ? WHERE id = ?")
                    .bind(&now)
                    .bind(thread_id)
                    .execute(&mut **tx)
                    .await?;
            }
            ThreadOrganizeAction::Snooze => {
                let until = snoozed_until.ok_or_else(|| {
                    DbError::InvalidInput("snooze requires snoozed_until".to_string())
                })?;
                sqlx::query("UPDATE threads SET snoozed_until = ?, updated_at = ? WHERE id = ?")
                    .bind(until.to_rfc3339())
                    .bind(&now)
                    .bind(thread_id)
                    .execute(&mut **tx)
                    .await?;
            }
            ThreadOrganizeAction::Unsnooze => {
                sqlx::query("UPDATE threads SET snoozed_until = NULL, updated_at = ? WHERE id = ?")
                    .bind(&now)
                    .bind(thread_id)
                    .execute(&mut **tx)
                    .await?;
            }
            ThreadOrganizeAction::Settle => {
                sqlx::query("UPDATE threads SET settled_at = ?, updated_at = ? WHERE id = ?")
                    .bind(&now)
                    .bind(&now)
                    .bind(thread_id)
                    .execute(&mut **tx)
                    .await?;
            }
            ThreadOrganizeAction::Unsettle => {
                sqlx::query("UPDATE threads SET settled_at = NULL, updated_at = ? WHERE id = ?")
                    .bind(&now)
                    .bind(thread_id)
                    .execute(&mut **tx)
                    .await?;
            }
            ThreadOrganizeAction::Archive => {
                sqlx::query("UPDATE threads SET archived = 1, updated_at = ? WHERE id = ?")
                    .bind(&now)
                    .bind(thread_id)
                    .execute(&mut **tx)
                    .await?;
            }
            ThreadOrganizeAction::Unarchive => {
                sqlx::query("UPDATE threads SET archived = 0, updated_at = ? WHERE id = ?")
                    .bind(&now)
                    .bind(thread_id)
                    .execute(&mut **tx)
                    .await?;
            }
            ThreadOrganizeAction::MarkUnread => {
                sqlx::query("UPDATE threads SET unread_count = 1, updated_at = ? WHERE id = ?")
                    .bind(&now)
                    .bind(thread_id)
                    .execute(&mut **tx)
                    .await?;
            }
            ThreadOrganizeAction::MarkRead => {
                sqlx::query("UPDATE threads SET unread_count = 0, updated_at = ? WHERE id = ?")
                    .bind(&now)
                    .bind(thread_id)
                    .execute(&mut **tx)
                    .await?;
            }
            ThreadOrganizeAction::SetInteractionMode => {
                if interaction_mode.is_none() {
                    return Err(DbError::InvalidInput(
                        "set_interaction_mode requires interaction_mode".to_string(),
                    ));
                }
            }
        }
        if let Some(mode) = interaction_mode {
            sqlx::query("UPDATE threads SET interaction_mode = ?, updated_at = ? WHERE id = ?")
                .bind(mode.as_str())
                .bind(Utc::now().to_rfc3339())
                .bind(thread_id)
                .execute(&mut **tx)
                .await?;
        }
        self.get_thread_in_transaction(tx, thread_id).await
    }

    pub async fn set_thread_interaction_mode(
        &self,
        thread_id: &str,
        interaction_mode: InteractionMode,
    ) -> DbResult<Thread> {
        let now = Utc::now().to_rfc3339();
        let result =
            sqlx::query("UPDATE threads SET interaction_mode = ?, updated_at = ? WHERE id = ?")
                .bind(interaction_mode.as_str())
                .bind(&now)
                .bind(thread_id)
                .execute(self.pool())
                .await?;
        if result.rows_affected() == 0 {
            return Err(DbError::NotFound(format!("thread {thread_id}")));
        }
        self.get_thread(thread_id).await
    }

    pub async fn set_thread_fork_origin(
        &self,
        thread_id: &str,
        forked_from_thread_id: &str,
        forked_from_message_id: Option<&str>,
    ) -> DbResult<Thread> {
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "UPDATE threads SET forked_from_thread_id = ?, forked_from_message_id = ?, updated_at = ? WHERE id = ?",
        )
        .bind(forked_from_thread_id)
        .bind(forked_from_message_id)
        .bind(&now)
        .bind(thread_id)
        .execute(self.pool())
        .await?;
        self.get_thread(thread_id).await
    }

    /// Bounded thread search across title, workspace/branch, and message text. User input is
    /// parameterized and LIKE metacharacters are escaped with `!` so search cannot become a
    /// pattern-injection or full-table wildcard accidentally.
    pub async fn search_threads(
        &self,
        query_text: &str,
        limit: i64,
    ) -> DbResult<Vec<ThreadSearchHit>> {
        let trimmed = query_text.trim();
        if trimmed.is_empty() {
            return Err(DbError::InvalidInput(
                "thread search query must not be empty".to_string(),
            ));
        }
        if trimmed.chars().count() > 200 {
            return Err(DbError::InvalidInput(
                "thread search query is limited to 200 characters".to_string(),
            ));
        }
        let limit = limit.clamp(1, 50);
        let pattern = format!("%{}%", escape_like_pattern(trimmed));
        let rows = sqlx::query(
            r#"
            SELECT
                t.*,
                CASE
                    WHEN t.title LIKE ? ESCAPE '!' THEN 'title'
                    WHEN COALESCE(t.repo_path, '') LIKE ? ESCAPE '!'
                      OR COALESCE(t.worktree_path, '') LIKE ? ESCAPE '!'
                      OR COALESCE(t.worktree_branch, '') LIKE ? ESCAPE '!' THEN 'workspace'
                    ELSE 'message'
                END AS matched_in,
                (
                    SELECT m.content FROM thread_messages AS m
                    WHERE m.thread_id = t.id AND m.content LIKE ? ESCAPE '!'
                    ORDER BY m.seq DESC
                    LIMIT 1
                ) AS snippet
            FROM threads AS t
            WHERE t.title LIKE ? ESCAPE '!'
               OR COALESCE(t.repo_path, '') LIKE ? ESCAPE '!'
               OR COALESCE(t.worktree_path, '') LIKE ? ESCAPE '!'
               OR COALESCE(t.worktree_branch, '') LIKE ? ESCAPE '!'
               OR EXISTS (
                    SELECT 1 FROM thread_messages AS m
                    WHERE m.thread_id = t.id AND m.content LIKE ? ESCAPE '!'
               )
            ORDER BY t.pinned DESC, t.updated_at DESC
            LIMIT ?
            "#,
        )
        .bind(&pattern)
        .bind(&pattern)
        .bind(&pattern)
        .bind(&pattern)
        .bind(&pattern)
        .bind(&pattern)
        .bind(&pattern)
        .bind(&pattern)
        .bind(&pattern)
        .bind(&pattern)
        .bind(limit)
        .fetch_all(self.pool())
        .await?;
        rows.into_iter()
            .map(|row| {
                let snippet: Option<String> = row.try_get("snippet")?;
                let matched_in: String = row.try_get("matched_in")?;
                Ok(ThreadSearchHit {
                    thread: row_to_thread(row)?,
                    snippet,
                    matched_in,
                })
            })
            .collect()
    }

    // =========================== MESSAGES ===========================

    pub async fn append_message(
        &self,
        thread_id: &str,
        role: MessageRole,
        created_by: CreatedBy,
        content: &str,
        metadata: serde_json::Value,
    ) -> DbResult<ThreadMessage> {
        self.append_message_with_claim(thread_id, role, created_by, content, metadata, None)
            .await
    }

    /// Append and, for a queued turn, bind its original input to the claimed job in
    /// the same transaction. A replay can resume this message after a daemon restart.
    pub async fn append_message_with_claim(
        &self,
        thread_id: &str,
        role: MessageRole,
        created_by: CreatedBy,
        content: &str,
        metadata: serde_json::Value,
        claim: Option<&OutboxEffect>,
    ) -> DbResult<ThreadMessage> {
        let turn_lock = self.turn_lock(thread_id);
        let _turn_guard = turn_lock.lock().await;
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let message = self
            .append_message_with_claim_in_transaction(
                &mut tx, thread_id, role, created_by, content, metadata, claim,
            )
            .await?;
        tx.commit().await?;

        if created_by == CreatedBy::User {
            self.touch_user_activity(thread_id).await?;
        } else if created_by == CreatedBy::SubagentWakeup || created_by == CreatedBy::Routine {
            self.touch_background_wakeup(thread_id).await?;
        }

        Ok(message)
    }

    /// Append a message inside a caller-owned immediate transaction. The sequence number
    /// and session epoch are read through that transaction, so callers can bind the row
    /// atomically to a just-updated native-session epoch.
    pub async fn append_message_in_transaction(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        thread_id: &str,
        role: MessageRole,
        created_by: CreatedBy,
        content: &str,
        metadata: serde_json::Value,
    ) -> DbResult<ThreadMessage> {
        self.append_message_with_claim_in_transaction(
            tx, thread_id, role, created_by, content, metadata, None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn append_message_with_claim_in_transaction(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        thread_id: &str,
        role: MessageRole,
        created_by: CreatedBy,
        content: &str,
        metadata: serde_json::Value,
        claim: Option<&OutboxEffect>,
    ) -> DbResult<ThreadMessage> {
        let session_epoch: i64 =
            sqlx::query_scalar("SELECT session_epoch FROM threads WHERE id = ?")
                .bind(thread_id)
                .fetch_optional(&mut **tx)
                .await?
                .ok_or_else(|| DbError::NotFound(format!("thread {thread_id}")))?;
        let next_seq: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM thread_messages WHERE thread_id = ?",
        )
        .bind(thread_id)
        .fetch_one(&mut **tx)
        .await?;

        let now = Utc::now();
        let now_s = now.to_rfc3339();
        let id = format!("msg_{}", Uuid::new_v4().simple());
        let meta_s = serde_json::to_string(&metadata)?;

        sqlx::query(
            r#"
            INSERT INTO thread_messages (
                id, thread_id, seq, session_epoch, role, created_by, content, metadata_json, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(thread_id)
        .bind(next_seq)
        .bind(session_epoch)
        .bind(role.as_str())
        .bind(created_by.as_str())
        .bind(content)
        .bind(&meta_s)
        .bind(&now_s)
        .execute(&mut **tx)
        .await?;
        if let Some(claim) = claim {
            let linked = sqlx::query(
                "UPDATE outbox_effects SET payload_json = json_set(json_remove(payload_json, '$.prompt'), '$.input_message_id', ?), updated_at = ?
                 WHERE id = ? AND attempts = ? AND status = 'RUNNING' AND kind IN ('START_TURN','RETRY_RATE_LIMIT','WAKE_PARENT')
                 AND json_extract(payload_json, '$.thread_id') = ? AND json_extract(payload_json, '$.input_message_id') IS NULL",
            )
            .bind(&id).bind(&now_s).bind(&claim.id).bind(claim.attempts).bind(thread_id)
            .execute(&mut **tx).await?;
            if linked.rows_affected() != 1 {
                return Err(DbError::Conflict(
                    "turn input already linked or outbox claim expired".into(),
                ));
            }
            if created_by == CreatedBy::SubagentWakeup {
                Self::acknowledge_wake_input_on(tx, &claim.id, thread_id, &now_s).await?;
            }
        }

        Ok(ThreadMessage {
            id,
            thread_id: thread_id.to_string(),
            seq: next_seq,
            session_epoch: session_epoch as u32,
            role,
            created_by,
            content: content.to_string(),
            metadata,
            created_at: now,
        })
    }

    pub async fn get_thread_message(
        &self,
        thread_id: &str,
        message_id: &str,
    ) -> DbResult<ThreadMessage> {
        let row = sqlx::query("SELECT * FROM thread_messages WHERE thread_id = ? AND id = ?")
            .bind(thread_id)
            .bind(message_id)
            .fetch_one(self.pool())
            .await?;
        row_to_message(row)
    }

    /// A reply can outlive its outbox acknowledgment if the daemon exits during delivery.
    pub async fn reply_to_input(&self, input: &ThreadMessage) -> DbResult<Option<ThreadMessage>> {
        sqlx::query(
            "SELECT * FROM thread_messages WHERE thread_id = ? AND seq > ? AND role = 'assistant'
             AND created_by = 'agent' AND json_extract(metadata_json, '$.in_reply_to') = ? ORDER BY seq LIMIT 1",
        ).bind(&input.thread_id).bind(input.seq).bind(&input.id).fetch_optional(self.pool()).await?
        .map(row_to_message).transpose()
    }

    pub async fn list_messages(
        &self,
        thread_id: &str,
        after_seq: i64,
        limit: i64,
    ) -> DbResult<Vec<ThreadMessage>> {
        let rows = sqlx::query(
            r#"
            SELECT * FROM thread_messages
            WHERE thread_id = ? AND seq > ?
            ORDER BY seq ASC
            LIMIT ?
            "#,
        )
        .bind(thread_id)
        .bind(after_seq)
        .bind(limit)
        .fetch_all(self.pool())
        .await?;
        rows.into_iter().map(row_to_message).collect()
    }

    /// Return the newest N messages in chronological order. This is the correct source
    /// for Portable Handoff and merge-back; offset pagination must never silently use
    /// only the oldest turns.
    pub async fn list_latest_messages(
        &self,
        thread_id: &str,
        limit: i64,
    ) -> DbResult<Vec<ThreadMessage>> {
        let rows = sqlx::query(
            r#"
            SELECT * FROM (
                SELECT * FROM thread_messages WHERE thread_id = ? ORDER BY seq DESC LIMIT ?
            ) ORDER BY seq ASC
            "#,
        )
        .bind(thread_id)
        .bind(limit)
        .fetch_all(self.pool())
        .await?;
        rows.into_iter().map(row_to_message).collect()
    }

    /// Return a bounded chronological slice ending at a specific message id. Context forks
    /// use this so `up_to_message_id` is explicit lineage rather than a silent latest-state copy.
    pub async fn list_messages_through_id(
        &self,
        thread_id: &str,
        up_to_message_id: &str,
        limit: i64,
    ) -> DbResult<Vec<ThreadMessage>> {
        let limit = limit.clamp(1, 2_000);
        let seq: i64 =
            sqlx::query_scalar("SELECT seq FROM thread_messages WHERE thread_id = ? AND id = ?")
                .bind(thread_id)
                .bind(up_to_message_id)
                .fetch_optional(self.pool())
                .await?
                .ok_or_else(|| {
                    DbError::NotFound(format!("message {up_to_message_id} in thread {thread_id}"))
                })?;
        let rows = sqlx::query(
            r#"
            SELECT * FROM (
                SELECT * FROM thread_messages
                WHERE thread_id = ? AND seq <= ?
                ORDER BY seq DESC
                LIMIT ?
            ) ORDER BY seq ASC
            "#,
        )
        .bind(thread_id)
        .bind(seq)
        .bind(limit)
        .fetch_all(self.pool())
        .await?;
        rows.into_iter().map(row_to_message).collect()
    }

    /// Locked HTTP pagination contract: `after_seq` pages forward, `before_seq` pages
    /// backward, and the default is the latest 200 messages in chronological order.
    pub async fn list_messages_window(
        &self,
        thread_id: &str,
        after_seq: Option<i64>,
        before_seq: Option<i64>,
        limit: i64,
    ) -> DbResult<Vec<ThreadMessage>> {
        let limit = limit.clamp(1, 500);
        let rows = if let Some(after) = after_seq {
            sqlx::query(
                "SELECT * FROM thread_messages WHERE thread_id = ? AND seq > ? ORDER BY seq ASC LIMIT ?",
            )
            .bind(thread_id)
            .bind(after)
            .bind(limit)
            .fetch_all(self.pool())
            .await?
        } else if let Some(before) = before_seq {
            sqlx::query(
                r#"
                SELECT * FROM (
                    SELECT * FROM thread_messages WHERE thread_id = ? AND seq < ? ORDER BY seq DESC LIMIT ?
                ) ORDER BY seq ASC
                "#,
            )
            .bind(thread_id)
            .bind(before)
            .bind(limit)
            .fetch_all(self.pool())
            .await?
        } else {
            sqlx::query(
                r#"
                SELECT * FROM (
                    SELECT * FROM thread_messages WHERE thread_id = ? ORDER BY seq DESC LIMIT ?
                ) ORDER BY seq ASC
                "#,
            )
            .bind(thread_id)
            .bind(limit)
            .fetch_all(self.pool())
            .await?
        };
        rows.into_iter().map(row_to_message).collect()
    }

    // =========================== DELEGATIONS ===========================

    #[allow(clippy::too_many_arguments)]
    pub async fn create_delegated_task(
        &self,
        client_request_id: Option<&str>,
        parent_thread_id: &str,
        child_thread_id: &str,
        role: DelegationRole,
        title: &str,
        task_prompt: &str,
        isolation: IsolationMode,
        target_paths: &[String],
        verify_command: Option<&str>,
        max_retries: u32,
        output_schema: Option<&serde_json::Value>,
        provider: &str,
        model: &str,
        claim_fence: Option<(&str, u32)>,
    ) -> DbResult<DelegatedTask> {
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        // When the spawn is driven by a playbook outbox delivery, the exact claim is
        // verified inside this same write transaction before anything is created:
        // both writes serialize on the database write lock, so either the reap commits
        // first (the fence fires and no child side effect ever exists) or the task
        // publishes first (a concurrent reaper then observes it). There is no window.
        if let Some((effect_id, attempts)) = claim_fence {
            let held: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM outbox_effects WHERE id=? AND status='RUNNING' AND attempts=?)",
            )
            .bind(effect_id)
            .bind(attempts as i64)
            .fetch_one(&mut *tx)
            .await?;
            if !held {
                return Err(DbError::ClaimLost);
            }
        }
        let task = self
            .create_delegated_task_in_transaction(
                &mut tx,
                client_request_id,
                parent_thread_id,
                child_thread_id,
                role,
                title,
                task_prompt,
                isolation,
                target_paths,
                verify_command,
                max_retries,
                output_schema,
                provider,
                model,
            )
            .await?;
        tx.commit().await?;
        Ok(task)
    }

    /// Transaction-composable variant of `create_delegated_task`'s publish step:
    /// inserts the delegated task row and its runnable START_TURN outbox intent
    /// inside the caller's transaction. Idempotent on
    /// `(parent_thread_id, client_request_id)`: an existing row is returned
    /// unchanged with no duplicate insert.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_delegated_task_in_transaction(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        client_request_id: Option<&str>,
        parent_thread_id: &str,
        child_thread_id: &str,
        role: DelegationRole,
        title: &str,
        task_prompt: &str,
        isolation: IsolationMode,
        target_paths: &[String],
        verify_command: Option<&str>,
        max_retries: u32,
        output_schema: Option<&serde_json::Value>,
        provider: &str,
        model: &str,
    ) -> DbResult<DelegatedTask> {
        if let Some(cid) = client_request_id {
            if let Some(existing) = sqlx::query(
                "SELECT * FROM delegated_tasks WHERE parent_thread_id=? AND client_request_id=?",
            )
            .bind(parent_thread_id)
            .bind(cid)
            .fetch_optional(&mut **tx)
            .await?
            {
                return row_to_delegated_task(existing);
            }
        }
        let now = Utc::now().to_rfc3339();
        let id = format!("tsk_{}", Uuid::new_v4().simple());
        let paths_json = serde_json::to_string(target_paths)?;
        let schema_json = output_schema.map(serde_json::to_string).transpose()?;

        let row = sqlx::query(
            r#"
            INSERT INTO delegated_tasks (
                id, client_request_id, parent_thread_id, child_thread_id, role, title,
                task_prompt, provider, model, isolation, target_paths_json, verify_command, max_retries,
                retry_count, output_schema_json, work_state, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, 'working', ?, ?) RETURNING *
            "#,
        )
        .bind(&id)
        .bind(client_request_id)
        .bind(parent_thread_id)
        .bind(child_thread_id)
        .bind(role.as_str())
        .bind(title)
        .bind(task_prompt)
        .bind(provider)
        .bind(model)
        .bind(isolation.as_str())
        .bind(&paths_json)
        .bind(verify_command)
        .bind(max_retries as i64)
        .bind(&schema_json)
        .bind(&now)
        .bind(&now)
        .fetch_one(&mut **tx)
        .await?;
        let task = row_to_delegated_task(row)?;
        Self::enqueue_idempotent_on(
            tx,
            OutboxKind::StartTurn,
            serde_json::json!({
                "thread_id": child_thread_id, "delegated_task_id": id,
                "verification_attempt": 0, "prompt": task_prompt,
                "created_by": "system", "fresh_context": true,
            }),
            None,
            &format!("delegated-start:{id}"),
        )
        .await?;
        Ok(task)
    }

    pub async fn find_delegated_task_by_request_id(
        &self,
        parent_thread_id: &str,
        client_request_id: &str,
    ) -> DbResult<Option<DelegatedTask>> {
        let row = sqlx::query(
            "SELECT * FROM delegated_tasks WHERE parent_thread_id = ? AND client_request_id = ?",
        )
        .bind(parent_thread_id)
        .bind(client_request_id)
        .fetch_optional(self.pool())
        .await?;
        row.map(row_to_delegated_task).transpose()
    }

    pub async fn find_delegated_task_by_client_id(
        &self,
        client_request_id: &str,
    ) -> DbResult<Option<DelegatedTask>> {
        let row = sqlx::query("SELECT * FROM delegated_tasks WHERE client_request_id = ?")
            .bind(client_request_id)
            .fetch_optional(self.pool())
            .await?;
        row.map(row_to_delegated_task).transpose()
    }

    pub async fn get_delegated_task(&self, task_id: &str) -> DbResult<DelegatedTask> {
        let row = sqlx::query("SELECT * FROM delegated_tasks WHERE id = ?")
            .bind(task_id)
            .fetch_optional(self.pool())
            .await?
            .ok_or_else(|| DbError::NotFound(format!("delegated_task {task_id}")))?;
        row_to_delegated_task(row)
    }

    pub async fn find_delegated_task_by_child_thread(
        &self,
        child_thread_id: &str,
    ) -> DbResult<Option<DelegatedTask>> {
        let row = sqlx::query("SELECT * FROM delegated_tasks WHERE child_thread_id = ?")
            .bind(child_thread_id)
            .fetch_optional(self.pool())
            .await?;
        row.map(row_to_delegated_task).transpose()
    }

    /// Transaction-composable variant used when a turn's delegation baseline and its
    /// visible `working` claim must be read/written on one immediate SQLite timeline.
    pub async fn get_delegated_task_in_transaction(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        task_id: &str,
    ) -> DbResult<DelegatedTask> {
        let row = sqlx::query("SELECT * FROM delegated_tasks WHERE id = ?")
            .bind(task_id)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or_else(|| DbError::NotFound(format!("delegated task {task_id}")))?;
        row_to_delegated_task(row)
    }

    pub async fn find_delegated_task_by_child_thread_in_transaction(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        child_thread_id: &str,
    ) -> DbResult<Option<DelegatedTask>> {
        let row = sqlx::query("SELECT * FROM delegated_tasks WHERE child_thread_id = ?")
            .bind(child_thread_id)
            .fetch_optional(&mut **tx)
            .await?;
        row.map(row_to_delegated_task).transpose()
    }

    pub async fn list_child_delegations(
        &self,
        parent_thread_id: &str,
    ) -> DbResult<Vec<DelegatedTask>> {
        let rows = sqlx::query(
            "SELECT * FROM delegated_tasks WHERE parent_thread_id = ? ORDER BY created_at ASC",
        )
        .bind(parent_thread_id)
        .fetch_all(self.pool())
        .await?;
        rows.into_iter().map(row_to_delegated_task).collect()
    }

    pub async fn count_active_child_delegations(&self, parent_thread_id: &str) -> DbResult<u32> {
        let count: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*) FROM delegated_tasks
            WHERE parent_thread_id = ? AND work_state IN ('working', 'waiting_for_children')
            "#,
        )
        .bind(parent_thread_id)
        .fetch_one(self.pool())
        .await?;
        Ok(count as u32)
    }

    /// Transaction-composable variant of `count_active_child_delegations` used when
    /// terminal thread and agent states must agree with the same delegation snapshot.
    pub async fn count_active_child_delegations_in_transaction(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        parent_thread_id: &str,
    ) -> DbResult<u32> {
        let count: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*) FROM delegated_tasks
            WHERE parent_thread_id = ? AND work_state IN ('working', 'waiting_for_children')
            "#,
        )
        .bind(parent_thread_id)
        .fetch_one(&mut **tx)
        .await?;
        Ok(count as u32)
    }

    pub async fn update_delegated_task_result(
        &self,
        task_id: &str,
        work_state: WorkState,
        summary: Option<&str>,
        output_json: Option<&serde_json::Value>,
        retry_count: Option<u32>,
    ) -> DbResult<DelegatedTask> {
        let mut conn = self.pool().acquire().await?;
        Self::write_delegated_result(
            &mut conn,
            task_id,
            work_state,
            summary,
            output_json,
            retry_count,
        )
        .await
        .map(|(task, _)| task)
    }

    async fn write_delegated_result(
        conn: &mut sqlx::SqliteConnection,
        task_id: &str,
        work_state: WorkState,
        summary: Option<&str>,
        output_json: Option<&serde_json::Value>,
        retry_count: Option<u32>,
    ) -> DbResult<(DelegatedTask, bool)> {
        let row = sqlx::query(
            "UPDATE delegated_tasks SET work_state=?, summary=COALESCE(?,summary),
             output_json=COALESCE(?,output_json), retry_count=COALESCE(?,retry_count),
             updated_at=? WHERE id=? AND work_state NOT IN ('result_available','failed','cancelled') RETURNING *",
        )
        .bind(work_state.as_str())
        .bind(summary)
        .bind(output_json.map(serde_json::to_string).transpose()?)
        .bind(retry_count)
        .bind(Utc::now().to_rfc3339())
        .bind(task_id)
        .fetch_optional(&mut *conn)
        .await?;
        if let Some(updated) = row {
            return Ok((row_to_delegated_task(updated)?, true));
        }
        let row = sqlx::query("SELECT * FROM delegated_tasks WHERE id=?")
            .bind(task_id)
            .fetch_optional(conn)
            .await?
            .ok_or_else(|| DbError::NotFound(format!("delegated task {task_id}")))?;
        let terminal = row_to_delegated_task(row)?;
        if terminal.work_state != work_state
            || summary.is_some_and(|s| terminal.summary.as_deref() != Some(s))
            || output_json.is_some_and(|v| terminal.output_json.as_ref() != Some(v))
            || retry_count.is_some_and(|n| terminal.retry_count != n)
        {
            return Err(DbError::Conflict(format!(
                "delegated task {task_id} already has a terminal result"
            )));
        }
        Ok((terminal, false))
    }

    /// Publish the terminal child state and reserve the closed sibling batch before
    /// either becomes visible. The outbox retains delivery if the driver stops here.
    pub async fn finish_delegation_and_reserve_wake(
        &self,
        task_id: &str,
        state: WorkState,
        summary: &str,
        retries: Option<u32>,
        render: impl FnOnce(&str, &[DelegatedTask]) -> (String, String),
    ) -> DbResult<(DelegatedTask, Option<OutboxEffect>)> {
        if !matches!(
            state,
            WorkState::ResultAvailable | WorkState::Failed | WorkState::Cancelled
        ) {
            return Err(DbError::InvalidInput(
                "expected a terminal delegation state".into(),
            ));
        }
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let (task, changed) =
            Self::write_delegated_result(&mut tx, task_id, state, Some(summary), None, retries)
                .await?;
        if changed {
            self.update_thread_state_in_transaction(&mut tx, &task.child_thread_id, state)
                .await?;
        }
        let wake =
            Self::reserve_completed_child_wake(&mut tx, &task.parent_thread_id, |children| {
                render(&task.parent_thread_id, children)
            })
            .await?;
        tx.commit().await?;
        Ok((task, wake))
    }

    pub async fn mark_delegated_task_delivered(&self, task_id: &str) -> DbResult<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "UPDATE delegated_tasks SET delivered_at = COALESCE(delivered_at, ?), updated_at = ? WHERE id = ?",
        )
        .bind(&now)
        .bind(&now)
        .bind(task_id)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// Create a local tracking row for a delegation executing on a linked remote environment.
    /// Does NOT enqueue a local `START_TURN` outbox intent because the remote daemon drives execution.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_remote_delegated_task(
        &self,
        client_request_id: Option<&str>,
        parent_thread_id: &str,
        placeholder_child_thread_id: &str,
        role: DelegationRole,
        title: &str,
        task_prompt: &str,
        isolation: IsolationMode,
        target_paths: &[String],
        verify_command: Option<&str>,
        max_retries: u32,
        output_schema: Option<&serde_json::Value>,
        provider: &str,
        model: &str,
        target_environment_id: &str,
        remote_task_id: &str,
        remote_thread_id: &str,
    ) -> DbResult<DelegatedTask> {
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        if let Some(cid) = client_request_id {
            if let Some(existing) = sqlx::query(
                "SELECT * FROM delegated_tasks WHERE parent_thread_id = ? AND client_request_id = ?",
            )
            .bind(parent_thread_id)
            .bind(cid)
            .fetch_optional(&mut *tx)
            .await?
            {
                return row_to_delegated_task(existing);
            }
        }
        let now = Utc::now().to_rfc3339();
        let id = format!("tsk_{}", Uuid::new_v4().simple());
        let paths_json = serde_json::to_string(target_paths)?;
        let schema_json = output_schema.map(serde_json::to_string).transpose()?;
        let row = sqlx::query(
            r#"
            INSERT INTO delegated_tasks (
                id, client_request_id, parent_thread_id, child_thread_id, role, title,
                task_prompt, provider, model, isolation, target_paths_json, verify_command,
                max_retries, retry_count, output_schema_json, work_state,
                target_environment_id, remote_task_id, remote_thread_id,
                created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, 'working', ?, ?, ?, ?, ?)
            RETURNING *
            "#,
        )
        .bind(&id)
        .bind(client_request_id)
        .bind(parent_thread_id)
        .bind(placeholder_child_thread_id)
        .bind(role.as_str())
        .bind(title)
        .bind(task_prompt)
        .bind(provider)
        .bind(model)
        .bind(isolation.as_str())
        .bind(&paths_json)
        .bind(verify_command)
        .bind(max_retries as i64)
        .bind(&schema_json)
        .bind(target_environment_id)
        .bind(remote_task_id)
        .bind(remote_thread_id)
        .bind(&now)
        .bind(&now)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        row_to_delegated_task(row)
    }

    /// Atomically stamp remote provenance on an inbound delegated task row inside the
    /// publishing transaction so non-chaining fences hold from the very first instant.
    pub async fn set_delegated_task_origin_in_transaction(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        task_id: &str,
        origin_environment_id: &str,
        origin_link_id: &str,
    ) -> DbResult<DelegatedTask> {
        let now = Utc::now().to_rfc3339();
        let row = sqlx::query(
            r#"
            UPDATE delegated_tasks
            SET origin_environment_id = ?, origin_link_id = ?, updated_at = ?
            WHERE id = ?
            RETURNING *
            "#,
        )
        .bind(origin_environment_id)
        .bind(origin_link_id)
        .bind(&now)
        .bind(task_id)
        .fetch_one(&mut **tx)
        .await?;
        row_to_delegated_task(row)
    }

    /// Transaction-composable creation of a local tracking row for a remote delegated task.
    /// Does NOT enqueue a local `START_TURN` outbox intent because the remote daemon drives execution.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_remote_delegated_task_in_transaction(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        client_request_id: Option<&str>,
        parent_thread_id: &str,
        placeholder_child_thread_id: &str,
        role: DelegationRole,
        title: &str,
        task_prompt: &str,
        isolation: IsolationMode,
        target_paths: &[String],
        verify_command: Option<&str>,
        max_retries: u32,
        output_schema: Option<&serde_json::Value>,
        provider: &str,
        model: &str,
        target_environment_id: &str,
        remote_task_id: &str,
        remote_thread_id: &str,
    ) -> DbResult<DelegatedTask> {
        if let Some(cid) = client_request_id {
            if let Some(existing) = sqlx::query(
                "SELECT * FROM delegated_tasks WHERE parent_thread_id = ? AND client_request_id = ?",
            )
            .bind(parent_thread_id)
            .bind(cid)
            .fetch_optional(&mut **tx)
            .await?
            {
                return row_to_delegated_task(existing);
            }
        }
        let now = Utc::now().to_rfc3339();
        let id = format!("tsk_{}", Uuid::new_v4().simple());
        let paths_json = serde_json::to_string(target_paths)?;
        let schema_json = output_schema.map(serde_json::to_string).transpose()?;
        let row = sqlx::query(
            r#"
            INSERT INTO delegated_tasks (
                id, client_request_id, parent_thread_id, child_thread_id, role, title,
                task_prompt, provider, model, isolation, target_paths_json, verify_command,
                max_retries, retry_count, output_schema_json, work_state,
                target_environment_id, remote_task_id, remote_thread_id,
                created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, 'working', ?, ?, ?, ?, ?)
            RETURNING *
            "#,
        )
        .bind(&id)
        .bind(client_request_id)
        .bind(parent_thread_id)
        .bind(placeholder_child_thread_id)
        .bind(role.as_str())
        .bind(title)
        .bind(task_prompt)
        .bind(provider)
        .bind(model)
        .bind(isolation.as_str())
        .bind(&paths_json)
        .bind(verify_command)
        .bind(max_retries as i64)
        .bind(&schema_json)
        .bind(target_environment_id)
        .bind(remote_task_id)
        .bind(remote_thread_id)
        .bind(&now)
        .bind(&now)
        .fetch_one(&mut **tx)
        .await?;
        row_to_delegated_task(row)
    }

    pub async fn list_working_remote_delegated_tasks(&self) -> DbResult<Vec<DelegatedTask>> {
        let rows = sqlx::query(
            "SELECT * FROM delegated_tasks WHERE target_environment_id IS NOT NULL AND work_state = 'working' ORDER BY created_at ASC",
        )
        .fetch_all(self.pool())
        .await?;
        rows.into_iter().map(row_to_delegated_task).collect()
    }

    /// Walk `thread_id` and its local ancestors to determine whether execution originated
    /// from a linked remote environment. Uses separate deterministic queries for origin
    /// provenance vs parent thread link, and FAILS CLOSED on cycles or >64-hop depth.
    pub async fn find_origin_fence_for_thread(
        &self,
        thread_id: &str,
    ) -> DbResult<Option<(Option<String>, Option<String>)>> {
        let mut cursor = Some(thread_id.to_string());
        let mut visited = std::collections::HashSet::new();
        for _ in 0..64 {
            let Some(current) = cursor.take() else {
                return Ok(None);
            };
            if !visited.insert(current.clone()) {
                // Cycle detected: fail closed so chaining cannot bypass provenance checks.
                return Ok(Some((
                    Some("fence:cycle-detected".to_string()),
                    Some("fence:cycle-detected".to_string()),
                )));
            }
            if let Some(origin_row) = sqlx::query(
                r#"
                SELECT origin_environment_id, origin_link_id
                FROM delegated_tasks
                WHERE child_thread_id = ?
                  AND (origin_environment_id IS NOT NULL OR origin_link_id IS NOT NULL)
                ORDER BY created_at ASC
                LIMIT 1
                "#,
            )
            .bind(&current)
            .fetch_optional(self.pool())
            .await?
            {
                let origin_env: Option<String> = origin_row.try_get("origin_environment_id")?;
                let origin_link: Option<String> = origin_row.try_get("origin_link_id")?;
                return Ok(Some((origin_env, origin_link)));
            }
            let parent_row = sqlx::query("SELECT parent_thread_id FROM threads WHERE id = ?")
                .bind(&current)
                .fetch_optional(self.pool())
                .await?;
            let Some(parent_row) = parent_row else {
                return Ok(None);
            };
            cursor = parent_row.try_get("parent_thread_id")?;
        }
        if cursor.is_some() {
            // Depth limit (64 hops) exhausted while ancestors remain: fail closed.
            return Ok(Some((
                Some("fence:depth-limit-exceeded".to_string()),
                Some("fence:depth-limit-exceeded".to_string()),
            )));
        }
        Ok(None)
    }

    // =========================== CHECKPOINTS & WORK STEPS ===========================

    #[allow(clippy::too_many_arguments)]
    pub async fn record_checkpoint(
        &self,
        thread_id: &str,
        turn_seq: i64,
        git_checkpoint_ref: Option<&str>,
        base_sha: Option<&str>,
        tree_sha: Option<&str>,
        changed_files: &[String],
        diff_stat: serde_json::Value,
        unified_diff: Option<&str>,
        verify_passed: Option<bool>,
    ) -> DbResult<TurnCheckpoint> {
        let now = Utc::now();
        let now_s = now.to_rfc3339();
        let id = format!("chk_{}", Uuid::new_v4().simple());
        let files_json = serde_json::to_string(changed_files)?;
        let stat_json = serde_json::to_string(&diff_stat)?;
        let vp = verify_passed.map(|b| if b { 1i64 } else { 0i64 });

        sqlx::query(
            r#"
            INSERT INTO turn_checkpoints (
                id, thread_id, turn_seq, git_checkpoint_ref, base_sha, tree_sha,
                changed_files_json, diff_stat_json, unified_diff, verify_passed, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(thread_id, turn_seq) DO UPDATE SET
                git_checkpoint_ref = excluded.git_checkpoint_ref,
                tree_sha = excluded.tree_sha,
                changed_files_json = excluded.changed_files_json,
                diff_stat_json = excluded.diff_stat_json,
                unified_diff = excluded.unified_diff,
                verify_passed = excluded.verify_passed
            "#,
        )
        .bind(&id)
        .bind(thread_id)
        .bind(turn_seq)
        .bind(git_checkpoint_ref)
        .bind(base_sha)
        .bind(tree_sha)
        .bind(&files_json)
        .bind(&stat_json)
        .bind(unified_diff)
        .bind(vp)
        .bind(&now_s)
        .execute(self.pool())
        .await?;

        Ok(TurnCheckpoint {
            id,
            thread_id: thread_id.to_string(),
            turn_seq,
            git_checkpoint_ref: git_checkpoint_ref.map(str::to_string),
            base_sha: base_sha.map(str::to_string),
            tree_sha: tree_sha.map(str::to_string),
            changed_files: changed_files.to_vec(),
            diff_stat,
            unified_diff: unified_diff.map(str::to_string),
            verify_passed,
            created_at: now,
        })
    }

    pub async fn list_checkpoints(&self, thread_id: &str) -> DbResult<Vec<TurnCheckpoint>> {
        let rows =
            sqlx::query("SELECT * FROM turn_checkpoints WHERE thread_id = ? ORDER BY turn_seq ASC")
                .bind(thread_id)
                .fetch_all(self.pool())
                .await?;
        rows.into_iter().map(row_to_checkpoint).collect()
    }

    pub async fn record_work_step(
        &self,
        thread_id: &str,
        kind: WorkStepKind,
        summary: &str,
        details: serde_json::Value,
    ) -> DbResult<WorkStep> {
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let step = Self::record_work_step_on(&mut tx, thread_id, kind, summary, details).await?;
        tx.commit().await?;
        Ok(step)
    }

    async fn record_work_step_on(
        conn: &mut sqlx::SqliteConnection,
        thread_id: &str,
        kind: WorkStepKind,
        summary: &str,
        details: serde_json::Value,
    ) -> DbResult<WorkStep> {
        let next_seq: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM work_steps WHERE thread_id = ?",
        )
        .bind(thread_id)
        .fetch_one(&mut *conn)
        .await?;
        let now = Utc::now();
        let now_s = now.to_rfc3339();
        let id = format!("wst_{}", Uuid::new_v4().simple());
        let details_s = serde_json::to_string(&details)?;

        sqlx::query(
            r#"
            INSERT INTO work_steps (id, thread_id, seq, kind, summary, details_json, created_at)
            VALUES (?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(thread_id)
        .bind(next_seq)
        .bind(kind.as_str())
        .bind(summary)
        .bind(&details_s)
        .bind(&now_s)
        .execute(&mut *conn)
        .await?;

        Ok(WorkStep {
            id,
            thread_id: thread_id.to_string(),
            seq: next_seq,
            kind,
            summary: summary.to_string(),
            details,
            created_at: now,
        })
    }

    pub async fn list_recent_work_steps(
        &self,
        thread_id: &str,
        limit: i64,
    ) -> DbResult<Vec<WorkStep>> {
        let rows = sqlx::query(
            r#"
            SELECT * FROM (
                SELECT * FROM work_steps WHERE thread_id = ? ORDER BY seq DESC LIMIT ?
            ) ORDER BY seq ASC
            "#,
        )
        .bind(thread_id)
        .bind(limit)
        .fetch_all(self.pool())
        .await?;
        rows.into_iter().map(row_to_work_step).collect()
    }

    // =========================== MAILBOX (CRASH-SAFE FIFO + COALESCING) ===========================

    #[allow(clippy::too_many_arguments)]
    pub async fn enqueue_mailbox(
        &self,
        thread_id: &str,
        coalesce_key: Option<&str>,
        mode: QueueMode,
        fresh_context: bool,
        created_by: CreatedBy,
        payload_text: &str,
        metadata: serde_json::Value,
    ) -> DbResult<MailboxMessage> {
        let now = Utc::now();
        let now_s = now.to_rfc3339();
        let meta_s = serde_json::to_string(&metadata)?;

        // Coalesce duplicate pending routine/watcher wakes to prevent queue bloat.
        if let Some(ck) = coalesce_key {
            if let Some(existing) = sqlx::query(
                "SELECT * FROM mailbox_messages WHERE thread_id = ? AND coalesce_key = ? AND status = 'PENDING'",
            )
            .bind(thread_id)
            .bind(ck)
            .fetch_optional(self.pool())
            .await?
            {
                let existing_id: String = existing.try_get("id")?;
                sqlx::query(
                    "UPDATE mailbox_messages SET payload_text = ?, metadata_json = ? WHERE id = ?",
                )
                .bind(payload_text)
                .bind(&meta_s)
                .bind(&existing_id)
                .execute(self.pool())
                .await?;
                let updated = sqlx::query("SELECT * FROM mailbox_messages WHERE id = ?")
                    .bind(&existing_id)
                    .fetch_one(self.pool())
                    .await?;
                return row_to_mailbox(updated);
            }
        }

        let id = format!("mbx_{}", Uuid::new_v4().simple());
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let queue_position: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(queue_position), 0) + 1 FROM mailbox_messages WHERE thread_id = ?",
        )
        .bind(thread_id)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query(
            r#"
            INSERT INTO mailbox_messages (
                id, thread_id, coalesce_key, mode, fresh_context, created_by,
                payload_text, metadata_json, status, queue_position, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'PENDING', ?, ?)
            "#,
        )
        .bind(&id)
        .bind(thread_id)
        .bind(coalesce_key)
        .bind(mode.as_str())
        .bind(if fresh_context { 1i64 } else { 0i64 })
        .bind(created_by.as_str())
        .bind(payload_text)
        .bind(&meta_s)
        .bind(queue_position)
        .bind(&now_s)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        Ok(MailboxMessage {
            id,
            thread_id: thread_id.to_string(),
            coalesce_key: coalesce_key.map(str::to_string),
            mode,
            fresh_context,
            created_by,
            payload_text: payload_text.to_string(),
            metadata,
            status: "PENDING".to_string(),
            queue_position,
            created_at: now,
            dispatched_at: None,
        })
    }

    /// Atomically claim the oldest PENDING mailbox message for a thread. The claim is a
    /// single SQLite `UPDATE ... RETURNING` statement conditioned on `status = 'PENDING'`,
    /// so two racing dispatchers can never pop the same row twice.
    pub async fn pop_next_mailbox(&self, thread_id: &str) -> DbResult<Option<MailboxMessage>> {
        let now = Utc::now();
        let row = sqlx::query(
            r#"
            UPDATE mailbox_messages
            SET status = 'DISPATCHED', dispatched_at = ?
            WHERE id = (
                SELECT id FROM mailbox_messages
                WHERE thread_id = ? AND status = 'PENDING'
                ORDER BY queue_position ASC, created_at ASC, rowid ASC
                LIMIT 1
            ) AND status = 'PENDING'
            RETURNING *
            "#,
        )
        .bind(now.to_rfc3339())
        .bind(thread_id)
        .fetch_optional(self.pool())
        .await?;
        row.map(row_to_mailbox).transpose()
    }

    pub async fn get_mailbox_message(
        &self,
        thread_id: &str,
        msg_id: &str,
    ) -> DbResult<MailboxMessage> {
        let row = sqlx::query("SELECT * FROM mailbox_messages WHERE thread_id = ? AND id = ?")
            .bind(thread_id)
            .bind(msg_id)
            .fetch_optional(self.pool())
            .await?
            .ok_or_else(|| DbError::NotFound(format!("mailbox message {msg_id}")))?;
        row_to_mailbox(row)
    }

    /// List the editable pending queue in the exact dispatch order used by `pop_next_mailbox`.
    pub async fn list_queued_messages(&self, thread_id: &str) -> DbResult<Vec<MailboxMessage>> {
        let rows = sqlx::query(
            r#"
            SELECT * FROM mailbox_messages
            WHERE thread_id = ? AND status = 'PENDING'
            ORDER BY queue_position ASC, created_at ASC, rowid ASC
            "#,
        )
        .bind(thread_id)
        .fetch_all(self.pool())
        .await?;
        rows.into_iter().map(row_to_mailbox).collect()
    }

    /// Edit queue content only while it is still pending. A dispatched row is a conflict:
    /// rewriting history after dispatch would make audit and provider execution diverge.
    pub async fn edit_queued_message(
        &self,
        thread_id: &str,
        msg_id: &str,
        new_content: &str,
    ) -> DbResult<MailboxMessage> {
        let row = sqlx::query(
            r#"
            UPDATE mailbox_messages
            SET payload_text = ?
            WHERE thread_id = ? AND id = ? AND status = 'PENDING'
            RETURNING *
            "#,
        )
        .bind(new_content)
        .bind(thread_id)
        .bind(msg_id)
        .fetch_optional(self.pool())
        .await?;
        if let Some(row) = row {
            return row_to_mailbox(row);
        }
        match self.get_mailbox_message(thread_id, msg_id).await {
            Ok(existing) => Err(DbError::Conflict(format!(
                "queued message {} is already {} and cannot be edited",
                existing.id, existing.status
            ))),
            Err(err) => Err(err),
        }
    }

    /// Atomically transition a pending queued message to CANCELLED exactly once.
    pub async fn cancel_queued_message(
        &self,
        thread_id: &str,
        msg_id: &str,
    ) -> DbResult<MailboxMessage> {
        let row = sqlx::query(
            r#"
            UPDATE mailbox_messages
            SET status = 'CANCELLED'
            WHERE thread_id = ? AND id = ? AND status = 'PENDING'
            RETURNING *
            "#,
        )
        .bind(thread_id)
        .bind(msg_id)
        .fetch_optional(self.pool())
        .await?;
        if let Some(row) = row {
            return row_to_mailbox(row);
        }
        match self.get_mailbox_message(thread_id, msg_id).await {
            Ok(existing) => Err(DbError::Conflict(format!(
                "queued message {} is already {} and cannot be cancelled",
                existing.id, existing.status
            ))),
            Err(err) => Err(err),
        }
    }

    /// Deterministically reorder the pending queue inside one immediate write transaction.
    /// Positions are resequenced densely (1..N), so crashes and concurrent writers cannot
    /// leave fractional or duplicate ordering keys behind.
    pub async fn reorder_queued_message(
        &self,
        thread_id: &str,
        msg_id: &str,
        before_msg_id: Option<&str>,
    ) -> DbResult<Vec<MailboxMessage>> {
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let rows = sqlx::query(
            r#"
            SELECT id FROM mailbox_messages
            WHERE thread_id = ? AND status = 'PENDING'
            ORDER BY queue_position ASC, created_at ASC, rowid ASC
            "#,
        )
        .bind(thread_id)
        .fetch_all(&mut *tx)
        .await?;
        let mut ids: Vec<String> = rows
            .into_iter()
            .map(|row| row.try_get::<String, _>("id"))
            .collect::<Result<_, _>>()?;
        let Some(moving_index) = ids.iter().position(|id| id == msg_id) else {
            return Err(DbError::NotFound(format!(
                "pending queued message {msg_id}"
            )));
        };
        let moving = ids.remove(moving_index);
        let insert_index = match before_msg_id {
            Some(before) if before == msg_id => moving_index.min(ids.len()),
            Some(before) => ids
                .iter()
                .position(|id| id == before)
                .ok_or_else(|| DbError::NotFound(format!("pending queued message {before}")))?,
            None => ids.len(),
        };
        ids.insert(insert_index, moving);
        for (index, id) in ids.iter().enumerate() {
            sqlx::query(
                "UPDATE mailbox_messages SET queue_position = ? WHERE thread_id = ? AND id = ? AND status = 'PENDING'",
            )
            .bind((index + 1) as i64)
            .bind(thread_id)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        }
        let rows = sqlx::query(
            r#"
            SELECT * FROM mailbox_messages
            WHERE thread_id = ? AND status = 'PENDING'
            ORDER BY queue_position ASC, created_at ASC, rowid ASC
            "#,
        )
        .bind(thread_id)
        .fetch_all(&mut *tx)
        .await?;
        let messages = rows
            .into_iter()
            .map(row_to_mailbox)
            .collect::<DbResult<Vec<_>>>()?;
        tx.commit().await?;
        Ok(messages)
    }

    /// Promote a queued message and durably inject its steering wake in one immediate
    /// transaction. The state transition, historical steering note, orchestration event,
    /// and idempotent START_TURN outbox effect commit or roll back together.
    #[allow(clippy::too_many_arguments)]
    pub async fn promote_queued_message_to_steer(
        &self,
        thread_id: &str,
        msg_id: &str,
        steering_prompt: &str,
        steering_role: MessageRole,
        steering_created_by: CreatedBy,
        steering_metadata: serde_json::Value,
    ) -> DbResult<(MailboxMessage, ThreadMessage)> {
        let now = Utc::now();
        let now_s = now.to_rfc3339();
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let mailbox_row = sqlx::query(
            r#"
            UPDATE mailbox_messages
            SET status = 'DISPATCHED', dispatched_at = ?
            WHERE thread_id = ? AND id = ? AND status = 'PENDING'
            RETURNING *
            "#,
        )
        .bind(&now_s)
        .bind(thread_id)
        .bind(msg_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(mailbox_row) = mailbox_row else {
            let exists: Option<String> = sqlx::query_scalar(
                "SELECT status FROM mailbox_messages WHERE thread_id = ? AND id = ?",
            )
            .bind(thread_id)
            .bind(msg_id)
            .fetch_optional(&mut *tx)
            .await?;
            return match exists {
                Some(status) => Err(DbError::Conflict(format!(
                    "queued message {msg_id} is already {status} and cannot be promoted"
                ))),
                None => Err(DbError::NotFound(format!(
                    "pending queued message {msg_id}"
                ))),
            };
        };
        let mailbox = row_to_mailbox(mailbox_row)?;

        let session_epoch: i64 =
            sqlx::query_scalar("SELECT session_epoch FROM threads WHERE id = ?")
                .bind(thread_id)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| DbError::NotFound(format!("thread {thread_id}")))?;
        let next_seq: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM thread_messages WHERE thread_id = ?",
        )
        .bind(thread_id)
        .fetch_one(&mut *tx)
        .await?;
        let steering_id = format!("msg_{}", Uuid::new_v4().simple());
        let metadata_s = serde_json::to_string(&steering_metadata)?;
        sqlx::query(
            r#"
            INSERT INTO thread_messages (
                id, thread_id, seq, session_epoch, role, created_by, content, metadata_json, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&steering_id)
        .bind(thread_id)
        .bind(next_seq)
        .bind(session_epoch)
        .bind(steering_role.as_str())
        .bind(steering_created_by.as_str())
        .bind(steering_prompt)
        .bind(&metadata_s)
        .bind(&now_s)
        .execute(&mut *tx)
        .await?;

        let outbox_id = format!("obx_{}", Uuid::new_v4().simple());
        let outbox_payload = serde_json::json!({
            "thread_id": thread_id,
            "prompt": steering_prompt,
            "created_by": steering_created_by.as_str(),
            "steering_mailbox_id": msg_id,
        });
        sqlx::query(
            r#"
            INSERT OR IGNORE INTO outbox_effects (
                id, kind, payload_json, status, attempts, run_after, created_at, updated_at, idempotency_key
            ) VALUES (?, ?, ?, 'PENDING', 0, ?, ?, ?, ?)
            "#,
        )
        .bind(&outbox_id)
        .bind(OutboxKind::StartTurn.as_str())
        .bind(serde_json::to_string(&outbox_payload)?)
        .bind(&now_s)
        .bind(&now_s)
        .bind(&now_s)
        .bind(format!("promote-steer:{msg_id}"))
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "INSERT INTO orchestration_events (thread_id, event_type, payload_json, created_at) VALUES (?, ?, ?, ?)",
        )
        .bind(thread_id)
        .bind("queue.promoted_to_steer")
        .bind(serde_json::to_string(&serde_json::json!({
            "mailbox_id": msg_id,
            "steering_message_id": steering_id,
        }))?)
        .bind(&now_s)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        let steering = ThreadMessage {
            id: steering_id,
            thread_id: thread_id.to_string(),
            seq: next_seq,
            session_epoch: session_epoch as u32,
            role: steering_role,
            created_by: steering_created_by,
            content: steering_prompt.to_string(),
            metadata: steering_metadata,
            created_at: now,
        };
        Ok((mailbox, steering))
    }

    // =========================== EVENTS, OUTBOX & ATTENTION ===========================

    pub async fn append_event(
        &self,
        thread_id: Option<&str>,
        event_type: &str,
        payload: serde_json::Value,
    ) -> DbResult<OrchestrationEvent> {
        let now = Utc::now();
        let now_s = now.to_rfc3339();
        let payload_s = serde_json::to_string(&payload)?;
        let res = sqlx::query(
            "INSERT INTO orchestration_events (thread_id, event_type, payload_json, created_at) VALUES (?, ?, ?, ?)",
        )
        .bind(thread_id)
        .bind(event_type)
        .bind(&payload_s)
        .bind(&now_s)
        .execute(self.pool())
        .await?;
        Ok(OrchestrationEvent {
            seq: res.last_insert_rowid(),
            thread_id: thread_id.map(str::to_string),
            event_type: event_type.to_string(),
            payload,
            created_at: now,
        })
    }

    /// Transaction-composable variant of `append_event`.
    pub async fn append_event_in_transaction(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        thread_id: Option<&str>,
        event_type: &str,
        payload: serde_json::Value,
    ) -> DbResult<OrchestrationEvent> {
        let now = Utc::now();
        let now_s = now.to_rfc3339();
        let payload_s = serde_json::to_string(&payload)?;
        let res = sqlx::query(
            "INSERT INTO orchestration_events (thread_id, event_type, payload_json, created_at) VALUES (?, ?, ?, ?)",
        )
        .bind(thread_id)
        .bind(event_type)
        .bind(&payload_s)
        .bind(&now_s)
        .execute(&mut **tx)
        .await?;
        Ok(OrchestrationEvent {
            seq: res.last_insert_rowid(),
            thread_id: thread_id.map(str::to_string),
            event_type: event_type.to_string(),
            payload,
            created_at: now,
        })
    }

    pub async fn enqueue_outbox(
        &self,
        kind: OutboxKind,
        payload: serde_json::Value,
        run_after: Option<DateTime<Utc>>,
    ) -> DbResult<OutboxEffect> {
        let now = Utc::now();
        let run_at = run_after.unwrap_or(now);
        let id = format!("obx_{}", Uuid::new_v4().simple());
        let payload_s = serde_json::to_string(&payload)?;

        sqlx::query(
            r#"
            INSERT INTO outbox_effects (id, kind, payload_json, status, attempts, run_after, created_at, updated_at)
            VALUES (?, ?, ?, 'PENDING', 0, ?, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(kind.as_str())
        .bind(&payload_s)
        .bind(run_at.to_rfc3339())
        .bind(now.to_rfc3339())
        .bind(now.to_rfc3339())
        .execute(self.pool())
        .await?;

        Ok(OutboxEffect {
            id,
            kind,
            payload,
            status: "PENDING".to_string(),
            attempts: 0,
            run_after: run_at,
            last_error: None,
            idempotency_key: None,
            created_at: now,
            updated_at: now,
        })
    }

    /// Enqueue an outbox effect at most once for a stable caller-provided idempotency key.
    /// If a crash or retry races the original insert, the existing durable effect is returned
    /// instead of producing a second externally visible side effect.
    pub async fn enqueue_outbox_idempotent(
        &self,
        kind: OutboxKind,
        payload: serde_json::Value,
        run_after: Option<DateTime<Utc>>,
        idempotency_key: &str,
    ) -> DbResult<OutboxEffect> {
        let mut conn = self.pool().acquire().await?;
        Self::enqueue_idempotent_on(&mut conn, kind, payload, run_after, idempotency_key).await
    }

    /// Transactional variant for state transitions whose durable outbox intent must become
    /// visible in exactly the same immediate SQLite commit as the state that caused it.
    pub async fn enqueue_outbox_idempotent_in_transaction(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        kind: OutboxKind,
        payload: serde_json::Value,
        run_after: Option<DateTime<Utc>>,
        idempotency_key: &str,
    ) -> DbResult<OutboxEffect> {
        Self::enqueue_idempotent_on(&mut *tx, kind, payload, run_after, idempotency_key).await
    }

    async fn enqueue_idempotent_on(
        conn: &mut sqlx::SqliteConnection,
        kind: OutboxKind,
        payload: serde_json::Value,
        run_after: Option<DateTime<Utc>>,
        idempotency_key: &str,
    ) -> DbResult<OutboxEffect> {
        if idempotency_key.trim().is_empty() {
            return Err(DbError::InvalidInput(
                "outbox idempotency key must not be empty".to_string(),
            ));
        }

        let now = Utc::now();
        let run_at = run_after.unwrap_or(now);
        let id = format!("obx_{}", Uuid::new_v4().simple());
        let payload_s = serde_json::to_string(&payload)?;

        let result = sqlx::query(
            r#"
            INSERT OR IGNORE INTO outbox_effects (
                id, kind, payload_json, status, attempts, run_after, created_at, updated_at, idempotency_key
            ) VALUES (?, ?, ?, 'PENDING', 0, ?, ?, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(kind.as_str())
        .bind(&payload_s)
        .bind(run_at.to_rfc3339())
        .bind(now.to_rfc3339())
        .bind(now.to_rfc3339())
        .bind(idempotency_key)
        .execute(&mut *conn)
        .await?;

        if result.rows_affected() == 0 {
            let row = sqlx::query("SELECT * FROM outbox_effects WHERE idempotency_key = ?")
                .bind(idempotency_key)
                .fetch_one(&mut *conn)
                .await?;
            return row_to_outbox(row);
        }

        Ok(OutboxEffect {
            id,
            kind,
            payload,
            status: "PENDING".to_string(),
            attempts: 0,
            run_after: run_at,
            last_error: None,
            idempotency_key: Some(idempotency_key.to_string()),
            created_at: now,
            updated_at: now,
        })
    }

    /// Keep the thread, agent and durable recovery job in agreement. A claimed turn
    /// that still lacks quota evidence reschedules itself, regardless of retry count.
    pub async fn defer_turn_for_quota(
        &self,
        thread_id: &str,
        payload: serde_json::Value,
        key: &str,
        run_after: DateTime<Utc>,
        claim: Option<&OutboxEffect>,
    ) -> DbResult<()> {
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        self.defer_turn_for_quota_in_transaction(
            &mut tx, thread_id, payload, key, run_after, claim,
        )
        .await?;
        // Standalone callers have no turn registry. Preserve another worker's
        // live phase and any operator decision. The engine projects its own
        // aggregate when composing the thread write into a turn settlement.
        sqlx::query(
            "UPDATE agents SET status = 'RATE_LIMIT_WAITING', updated_at = ?
             WHERE id = (SELECT agent_id FROM threads WHERE id = ?) AND hidden_at IS NULL
               AND status IN ('IDLE','CODING','COMPACTING','WAITING_FOR_CHILDREN','FAILOVER_SWITCHING','RATE_LIMIT_WAITING')
               AND NOT EXISTS (SELECT 1 FROM threads WHERE agent_id = agents.id AND work_state IN ('working','compacting'))",
        )
        .bind(Utc::now().to_rfc3339())
        .bind(thread_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Defer this thread and its retry job. The caller must project the shared
    /// agent status in the same transaction, taking live siblings into account.
    pub async fn defer_turn_for_quota_in_transaction(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        thread_id: &str,
        payload: serde_json::Value,
        key: &str,
        run_after: DateTime<Utc>,
        claim: Option<&OutboxEffect>,
    ) -> DbResult<()> {
        let now = Utc::now().to_rfc3339();
        let retry = run_after.to_rfc3339();
        let payload = serde_json::to_string(&payload)?;
        if let Some(claim) = claim {
            let rescheduled = sqlx::query(
                "UPDATE outbox_effects SET kind = CASE WHEN kind='WAKE_PARENT' THEN kind ELSE 'RETRY_RATE_LIMIT' END,
                 status = 'PENDING', payload_json = ?, run_after = ?, updated_at = ?
                 WHERE id = ? AND attempts = ? AND status = 'RUNNING' AND kind IN ('START_TURN','RETRY_RATE_LIMIT','WAKE_PARENT')
                 AND json_extract(payload_json, '$.thread_id') = ?",
            )
            .bind(&payload).bind(&retry).bind(&now).bind(&claim.id).bind(claim.attempts).bind(thread_id)
            .execute(&mut **tx).await?;
            if rescheduled.rows_affected() != 1 {
                return Err(DbError::Conflict(
                    "outbox claim expired during quota deferral".into(),
                ));
            }
        } else {
            // The same text may be requested again after an earlier job has finished.
            sqlx::query("UPDATE outbox_effects SET idempotency_key = NULL WHERE idempotency_key = ? AND status IN ('DONE','FAILED')")
                .bind(key).execute(&mut **tx).await?;
            sqlx::query(
                "INSERT INTO outbox_effects (id, kind, payload_json, status, attempts, run_after, created_at, updated_at, idempotency_key)
                 VALUES (?, 'RETRY_RATE_LIMIT', ?, 'PENDING', 0, ?, ?, ?, ?)
                 ON CONFLICT(idempotency_key) WHERE idempotency_key IS NOT NULL DO NOTHING",
            )
            .bind(format!("obx_{}", Uuid::new_v4().simple()))
            .bind(&payload).bind(&retry).bind(&now).bind(&now).bind(key).execute(&mut **tx).await?;
        }
        sqlx::query("UPDATE threads SET work_state = ?, rate_limit_reset_at = ?, updated_at = ? WHERE id = ?")
            .bind(WorkState::RateLimitWaiting.as_str()).bind(&retry).bind(&now).bind(thread_id).execute(&mut **tx).await?;
        Ok(())
    }

    /// Record the next verifier attempt, its exact correction prompt and its outbox
    /// owner in one commit. The live driver can use the claim immediately; after a
    /// crash the regular outbox reaper delivers the same attempt and input.
    pub async fn claim_delegated_verification_retry(
        &self,
        task: &DelegatedTask,
        next: u32,
        prompt: &str,
        previous: Option<&OutboxEffect>,
    ) -> DbResult<Option<OutboxEffect>> {
        let now = Utc::now().to_rfc3339();
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let advanced = sqlx::query(
            "UPDATE delegated_tasks SET retry_count=?, updated_at=?
            WHERE id=? AND child_thread_id=? AND work_state='working' AND retry_count=?",
        )
        .bind(i64::from(next))
        .bind(&now)
        .bind(&task.id)
        .bind(&task.child_thread_id)
        .bind(i64::from(task.retry_count))
        .execute(&mut *tx)
        .await?;
        if advanced.rows_affected() == 0 {
            return Ok(None);
        }
        let key = format!("delegated-verification:{}:{next}", task.id);
        let mut payload = serde_json::json!({
            "thread_id": task.child_thread_id,
            "delegated_task_id": task.id,
            "verification_attempt": next,
            "prompt": prompt,
            "created_by": "system",
        });
        if next == task.retry_count {
            // An older driver advanced the counter and may already have written the
            // correction and its direct reply before crashing.
            payload["recover_legacy_input"] = serde_json::Value::Bool(true);
        }
        let effect =
            Self::enqueue_idempotent_on(&mut tx, OutboxKind::StartTurn, payload, None, &key)
                .await?;
        let successor = Self::claim_due_on(&mut tx, &effect.id).await?;
        if let Some(previous) = previous {
            // A newer claim for the same old attempt is superseded by the durable successor.
            sqlx::query(
                "UPDATE outbox_effects SET status='DONE', updated_at=? WHERE id=? AND id!=?
                 AND json_extract(payload_json,'$.delegated_task_id')=? AND status IN ('RUNNING','PENDING')",
            )
            .bind(&now)
            .bind(&previous.id)
            .bind(&effect.id)
            .bind(&task.id)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(successor)
    }

    pub async fn failed_verification_for_retry(
        &self,
        thread_id: &str,
        retry: u32,
    ) -> DbResult<Option<WorkStep>> {
        sqlx::query(
            "SELECT * FROM work_steps WHERE thread_id=? AND kind=? AND json_extract(details_json,'$.passed')=0
             ORDER BY seq LIMIT 1 OFFSET ?",
        )
        .bind(thread_id)
        .bind(WorkStepKind::VerifyResult.as_str())
        .bind(i64::from(retry.saturating_sub(1)))
        .fetch_optional(self.pool())
        .await?
        .map(row_to_work_step)
        .transpose()
    }

    /// Take one specific job for immediate delivery using the same claim generation as
    /// the periodic worker. Exactly one of the two can change a pending job to running.
    pub async fn claim_due_outbox_by_id(&self, id: &str) -> DbResult<Option<OutboxEffect>> {
        let mut conn = self.pool().acquire().await?;
        Self::claim_due_on(&mut conn, id).await
    }

    /// The caller owns the per-child driver mutex. A background worker may already
    /// hold the current database claim while waiting for the same mutex.
    pub async fn claim_delegated_execution(&self, task_id: &str) -> DbResult<Option<OutboxEffect>> {
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let job = sqlx::query(
            "SELECT * FROM outbox_effects WHERE json_extract(payload_json,'$.delegated_task_id')=?
             AND status IN ('PENDING','RUNNING') AND kind IN ('START_TURN','RETRY_RATE_LIMIT')
             ORDER BY created_at, id LIMIT 1",
        )
        .bind(task_id)
        .fetch_optional(&mut *tx)
        .await?
        .map(row_to_outbox)
        .transpose()?;
        let claimed = match job {
            Some(job) if job.status == "PENDING" => Self::claim_due_on(&mut tx, &job.id).await?,
            other => other,
        };
        tx.commit().await?;
        Ok(claimed)
    }

    async fn claim_due_on(
        conn: &mut sqlx::SqliteConnection,
        id: &str,
    ) -> DbResult<Option<OutboxEffect>> {
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "UPDATE outbox_effects SET status='RUNNING', attempts=attempts+1, updated_at=?
            WHERE id=? AND status='PENDING' AND run_after<=?
              AND (kind <> 'WAKE_PARENT' OR NOT EXISTS (
                  SELECT 1 FROM outbox_effects AS earlier
                  WHERE earlier.kind = 'WAKE_PARENT'
                    AND earlier.status IN ('PENDING','RUNNING')
                    AND COALESCE(json_extract(earlier.payload_json,'$.parent_thread_id'), json_extract(earlier.payload_json,'$.thread_id'))
                      = COALESCE(json_extract(outbox_effects.payload_json,'$.parent_thread_id'), json_extract(outbox_effects.payload_json,'$.thread_id'))
                    AND earlier.rowid < outbox_effects.rowid
              ))
            RETURNING *",
        )
        .bind(&now)
        .bind(id)
        .bind(&now)
        .fetch_optional(conn)
        .await?
        .map(row_to_outbox)
        .transpose()
    }

    /// Reserve the closed batch while publishing its wake and summaries. The parent
    /// transcript append advances delivery cursors in its own transaction.
    pub async fn enqueue_completed_child_wake(
        &self,
        parent: &str,
        render: impl FnOnce(&[DelegatedTask]) -> (String, String),
    ) -> DbResult<Option<OutboxEffect>> {
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let effect = Self::reserve_completed_child_wake(&mut tx, parent, render).await?;
        tx.commit().await?;
        Ok(effect)
    }

    async fn completed_children_ready_for_wake(
        conn: &mut sqlx::SqliteConnection,
        parent: &str,
    ) -> DbResult<Vec<DelegatedTask>> {
        sqlx::query(
            "SELECT * FROM delegated_tasks AS task WHERE parent_thread_id=? AND delivered_at IS NULL
             AND work_state IN ('result_available','failed','cancelled')
             AND NOT EXISTS (SELECT 1 FROM delegated_wake_members WHERE task_id=task.id)
             AND NOT EXISTS (SELECT 1 FROM delegated_tasks WHERE parent_thread_id=?
                             AND work_state IN ('working','waiting_for_children'))
             ORDER BY created_at ASC, id ASC",
        )
        .bind(parent)
        .bind(parent)
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(row_to_delegated_task)
        .collect()
    }

    /// Terminal, undelivered, memberless children of a parent regardless of whether
    /// siblings are still active. Legacy marker materialization must not be diluted by
    /// later children: the marker owns the causal position of every child that was
    /// already terminal when it was written, so an active sibling neither empties the
    /// batch nor defers it.
    async fn undelivered_terminal_children(
        conn: &mut sqlx::SqliteConnection,
        parent: &str,
    ) -> DbResult<Vec<DelegatedTask>> {
        sqlx::query(
            "SELECT * FROM delegated_tasks AS task WHERE parent_thread_id=? AND delivered_at IS NULL
             AND work_state IN ('result_available','failed','cancelled')
             AND NOT EXISTS (SELECT 1 FROM delegated_wake_members WHERE task_id=task.id)
             ORDER BY created_at ASC, id ASC",
        )
        .bind(parent)
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(row_to_delegated_task)
        .collect()
    }

    /// Earliest still-live bare recovery marker for a parent, if any. Bare markers are
    /// the causal position of their legacy batch, so a later completion must reuse this
    /// row rather than inserting a replacement behind intervening follow-ups.
    async fn earliest_bare_marker_on(
        conn: &mut sqlx::SqliteConnection,
        parent: &str,
    ) -> DbResult<Option<OutboxEffect>> {
        sqlx::query(
            "SELECT * FROM outbox_effects WHERE kind = 'WAKE_PARENT' AND status IN ('PENDING','RUNNING')
             AND json_extract(payload_json, '$.prompt') IS NULL
             AND json_extract(payload_json, '$.input_message_id') IS NULL
             AND COALESCE(json_extract(payload_json,'$.parent_thread_id'), json_extract(payload_json,'$.thread_id')) = ?
             ORDER BY rowid ASC LIMIT 1",
        )
        .bind(parent)
        .fetch_optional(&mut *conn)
        .await?
        .map(row_to_outbox)
        .transpose()
    }

    fn materialized_wake_payload(
        marker_payload: &serde_json::Value,
        parent: &str,
        prompt: &str,
        ids: &[&String],
    ) -> DbResult<String> {
        let mut payload = marker_payload.clone();
        payload["thread_id"] = serde_json::json!(parent);
        payload["parent_thread_id"] = serde_json::json!(parent);
        payload["created_by"] = serde_json::json!("subagent_wakeup");
        payload["prompt"] = serde_json::json!(prompt);
        payload["delivered_tasks"] = serde_json::json!(ids);
        if let Some(object) = payload.as_object_mut() {
            object.remove("input_message_id");
        }
        Ok(serde_json::to_string(&payload)?)
    }

    async fn record_completed_wake_members(
        conn: &mut sqlx::SqliteConnection,
        parent: &str,
        effect_id: &str,
        children: &[DelegatedTask],
    ) -> DbResult<()> {
        for child in children {
            let first_line = child
                .summary
                .as_deref()
                .and_then(|s| s.lines().next())
                .unwrap_or("");
            Self::record_work_step_on(
                conn,
                parent,
                WorkStepKind::SubagentSummary,
                &format!(
                    "{} [{}]: {}",
                    child.title,
                    child.work_state.as_str(),
                    first_line
                ),
                serde_json::json!({"task_id":child.id, "child_thread_id":child.child_thread_id}),
            )
            .await?;
            sqlx::query("INSERT INTO delegated_wake_members(task_id, effect_id) VALUES (?,?)")
                .bind(&child.id)
                .bind(effect_id)
                .execute(&mut *conn)
                .await?;
        }
        Ok(())
    }

    async fn reserve_completed_child_wake(
        conn: &mut sqlx::SqliteConnection,
        parent: &str,
        render: impl FnOnce(&[DelegatedTask]) -> (String, String),
    ) -> DbResult<Option<OutboxEffect>> {
        let children = Self::completed_children_ready_for_wake(conn, parent).await?;
        if children.is_empty() {
            return Ok(None);
        }
        let (prompt, key) = render(&children);
        let ids: Vec<_> = children.iter().map(|c| &c.id).collect();
        // A live bare recovery marker owns the causal position of this parent's oldest
        // undelivered completion. Materialize the batch into that row instead of
        // inserting a replacement whose rowid would fall behind follow-ups that were
        // committed after the marker.
        if let Some(marker) = Self::earliest_bare_marker_on(conn, parent).await? {
            let payload = Self::materialized_wake_payload(&marker.payload, parent, &prompt, &ids)?;
            sqlx::query(
                "UPDATE outbox_effects SET payload_json = ?, updated_at = ? WHERE id = ?
                 AND json_extract(payload_json, '$.prompt') IS NULL
                 AND json_extract(payload_json, '$.input_message_id') IS NULL",
            )
            .bind(&payload)
            .bind(Utc::now().to_rfc3339())
            .bind(&marker.id)
            .execute(&mut *conn)
            .await?;
            Self::record_completed_wake_members(conn, parent, &marker.id, &children).await?;
            let mut effect = marker.clone();
            effect.payload = serde_json::from_str(&payload)?;
            return Ok(Some(effect));
        }
        let effect = Self::enqueue_idempotent_on(
            conn,
            OutboxKind::WakeParent,
            serde_json::json!({
                "thread_id": parent,
                "parent_thread_id": parent,
                "created_by": "subagent_wakeup",
                "prompt": prompt,
                "delivered_tasks": ids,
            }),
            None,
            &key,
        )
        .await?;
        Self::record_completed_wake_members(conn, parent, &effect.id, &children).await?;
        Ok(Some(effect))
    }

    /// Materialize a legacy recovery marker into the completion wake it represents.
    /// Updating the same row preserves its rowid — and therefore its causal position —
    /// while the member rows and payload become visible in one immediate transaction.
    /// When the parent cannot execute immediately, the materialized row is intentionally
    /// left `PENDING`; the abandoned marker claim then cannot acknowledge it as done.
    pub async fn materialize_completed_child_wake(
        &self,
        marker: &OutboxEffect,
        parent: &str,
        execute_now: bool,
        render: impl FnOnce(&[DelegatedTask]) -> (String, String),
    ) -> DbResult<Option<OutboxEffect>> {
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let now = Utc::now();
        let status = if execute_now { "RUNNING" } else { "PENDING" };
        let current: Option<OutboxEffect> =
            sqlx::query("SELECT * FROM outbox_effects WHERE id = ?")
                .bind(&marker.id)
                .fetch_optional(&mut *tx)
                .await?
                .map(row_to_outbox)
                .transpose()?;
        let Some(current) = current else {
            tx.commit().await?;
            return Ok(None);
        };
        let bare = current
            .payload
            .get("prompt")
            .and_then(|v| v.as_str())
            .is_none()
            && current
                .payload
                .get("input_message_id")
                .and_then(|v| v.as_str())
                .is_none();
        if !bare {
            // A completion reservation already materialized this row in place. The claim
            // owner still executes it: normalize the visibility state exactly as a fresh
            // materialization would, then deliver the current payload.
            if current.status == "RUNNING" && current.attempts == marker.attempts {
                if !execute_now {
                    sqlx::query(
                        "UPDATE outbox_effects SET status = 'PENDING', updated_at = ? WHERE id = ? AND attempts = ? AND status = 'RUNNING'",
                    )
                    .bind(now.to_rfc3339())
                    .bind(&marker.id)
                    .bind(marker.attempts)
                    .execute(&mut *tx)
                    .await?;
                }
                let adopted: Option<OutboxEffect> =
                    sqlx::query("SELECT * FROM outbox_effects WHERE id = ?")
                        .bind(&marker.id)
                        .fetch_optional(&mut *tx)
                        .await?
                        .map(row_to_outbox)
                        .transpose()?;
                tx.commit().await?;
                return Ok(adopted);
            }
            tx.commit().await?;
            return Ok(None);
        }
        let children = Self::undelivered_terminal_children(&mut tx, parent).await?;
        if children.is_empty() {
            // The empty-scan decision and the DONE transition must be one atomic write:
            // a completion reservation can legitimately materialize this same row, and
            // acknowledging that payload away would lose the child outcome forever.
            // The conditional update rechecks the claim ownership, the bare payload and
            // the absence of member rows inside the same immediate transaction, so a
            // materialization that won the writer lock first can never be clobbered.
            sqlx::query(
                "UPDATE outbox_effects SET status = 'DONE', updated_at = ?
                 WHERE id = ? AND attempts = ? AND status = 'RUNNING' AND kind = 'WAKE_PARENT'
                   AND json_extract(payload_json, '$.prompt') IS NULL
                   AND json_extract(payload_json, '$.input_message_id') IS NULL
                   AND NOT EXISTS (SELECT 1 FROM delegated_wake_members WHERE effect_id = outbox_effects.id)",
            )
            .bind(now.to_rfc3339())
            .bind(&marker.id)
            .bind(marker.attempts)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            return Ok(None);
        }
        let (prompt, _key) = render(&children);
        let ids: Vec<_> = children.iter().map(|c| &c.id).collect();
        let payload = Self::materialized_wake_payload(&marker.payload, parent, &prompt, &ids)?;
        let updated = sqlx::query(
            "UPDATE outbox_effects SET payload_json = ?, status = ?, updated_at = ?
             WHERE id = ? AND attempts = ? AND status = 'RUNNING' AND kind = 'WAKE_PARENT'
               AND json_extract(payload_json, '$.prompt') IS NULL
               AND json_extract(payload_json, '$.input_message_id') IS NULL
             RETURNING *",
        )
        .bind(&payload)
        .bind(status)
        .bind(now.to_rfc3339())
        .bind(&marker.id)
        .bind(marker.attempts)
        .fetch_optional(&mut *tx)
        .await?
        .map(row_to_outbox)
        .transpose()?;
        let Some(effect) = updated else {
            tx.commit().await?;
            return Ok(None);
        };
        Self::record_completed_wake_members(&mut tx, parent, &effect.id, &children).await?;
        tx.commit().await?;
        Ok(Some(effect))
    }

    /// Does any parent wake created before `effect` still await or run? Bare recovery
    /// markers count as blockers because their completion payload is materialized into
    /// the same row rather than into a newer independent wake.
    pub async fn has_earlier_blocking_parent_wake(&self, effect: &OutboxEffect) -> DbResult<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM outbox_effects AS earlier
                JOIN outbox_effects AS current ON current.id = ?
                WHERE earlier.kind = 'WAKE_PARENT'
                  AND earlier.status IN ('PENDING','RUNNING')
                  AND COALESCE(json_extract(earlier.payload_json,'$.parent_thread_id'), json_extract(earlier.payload_json,'$.thread_id'))
                    = COALESCE(json_extract(current.payload_json,'$.parent_thread_id'), json_extract(current.payload_json,'$.thread_id'))
                  AND earlier.rowid < current.rowid
            )",
        )
        .bind(&effect.id)
        .fetch_one(self.pool())
        .await
        .map_err(Into::into)
    }

    /// Fold a post-terminal child follow-up into its still-unclaimed completion wake.
    /// The wake member row is the causal link: the parent must see the terminal result
    /// before, or together with, any follow-up produced on the durable child thread.
    pub async fn fold_delegated_followup_into_pending_completion_wake_in_transaction(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        task: &DelegatedTask,
        followup_prompt: &str,
        source_message_id: &str,
    ) -> DbResult<Option<OutboxEffect>> {
        let row = sqlx::query(
            "SELECT effect.*, effect.rowid AS causal_rowid FROM outbox_effects AS effect
             JOIN delegated_wake_members AS member ON member.effect_id = effect.id
             WHERE member.task_id = ? AND effect.kind = 'WAKE_PARENT' AND effect.status = 'PENDING'
             ORDER BY effect.rowid DESC LIMIT 1",
        )
        .bind(&task.id)
        .fetch_optional(&mut **tx)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let causal_rowid: i64 = row.try_get("causal_rowid")?;
        let mut effect = row_to_outbox(row)?;
        if effect
            .payload
            .get("input_message_id")
            .is_some_and(|v| v.is_string())
        {
            return Ok(None);
        }
        // Folding rewrites history at the completion wake's rowid. If any later wake for
        // this parent is still pending or running, the folded follow-up would jump ahead
        // of it, breaking per-parent FIFO. Refuse; the caller inserts a detached wake at
        // the tail instead.
        let blocked: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM outbox_effects AS later
                WHERE later.kind = 'WAKE_PARENT' AND later.status IN ('PENDING','RUNNING')
                  AND later.rowid > ?
                  AND COALESCE(json_extract(later.payload_json,'$.parent_thread_id'), json_extract(later.payload_json,'$.thread_id')) = ?
            )",
        )
        .bind(causal_rowid)
        .bind(&task.parent_thread_id)
        .fetch_one(&mut **tx)
        .await?;
        if blocked {
            return Ok(None);
        }
        let Some(base_prompt) = effect.payload.get("prompt").and_then(|v| v.as_str()) else {
            return Ok(None);
        };
        let mut payload = effect.payload.clone();
        payload["prompt"] =
            serde_json::Value::String(format!("{base_prompt}\n\n{followup_prompt}"));
        if !payload.get("followups").is_some_and(|v| v.is_array()) {
            payload["followups"] = serde_json::json!([]);
        }
        if let Some(followups) = payload
            .get_mut("followups")
            .and_then(serde_json::Value::as_array_mut)
        {
            followups.push(serde_json::json!({
                "delegated_task_id": task.id,
                "child_thread_id": task.child_thread_id,
                "source_message_id": source_message_id,
                "prompt": followup_prompt,
            }));
        }
        let now = Utc::now();
        let updated = sqlx::query(
            "UPDATE outbox_effects SET payload_json = ?, updated_at = ? WHERE id = ? AND status = 'PENDING'",
        )
        .bind(serde_json::to_string(&payload)?)
        .bind(now.to_rfc3339())
        .bind(&effect.id)
        .execute(&mut **tx)
        .await?;
        if updated.rows_affected() != 1 {
            return Ok(None);
        }
        effect.payload = payload;
        effect.updated_at = now;
        Ok(Some(effect))
    }

    async fn acknowledge_wake_input_on(
        conn: &mut sqlx::SqliteConnection,
        effect_id: &str,
        parent: &str,
        now: &str,
    ) -> DbResult<()> {
        sqlx::query(
            "UPDATE delegated_tasks SET delivered_at=?, updated_at=?
            WHERE parent_thread_id=? AND delivered_at IS NULL
            AND id IN (SELECT task_id FROM delegated_wake_members WHERE effect_id=?)",
        )
        .bind(now)
        .bind(now)
        .bind(parent)
        .bind(effect_id)
        .execute(conn)
        .await?;
        Ok(())
    }

    pub async fn claim_due_outbox(&self, limit: i64) -> DbResult<Vec<OutboxEffect>> {
        let now = Utc::now().to_rfc3339();
        // Claim selection and RUNNING transition are one immediate transaction. Competing
        // workers can therefore never select the same effect and mark it running twice.
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        // Causal eligibility is part of selection, not just of the RUNNING transition:
        // blocked wakes must never consume batch slots, or enough of them would starve
        // the very earlier wake they wait on (and every unrelated effect) forever.
        // `claim_due_on` below remains the atomic defense in depth.
        let rows = sqlx::query(
            r#"
            SELECT * FROM outbox_effects AS candidate
            WHERE status = 'PENDING' AND run_after <= ?
              AND (kind <> 'WAKE_PARENT' OR NOT EXISTS (
                  SELECT 1 FROM outbox_effects AS earlier
                  WHERE earlier.kind = 'WAKE_PARENT'
                    AND earlier.status IN ('PENDING','RUNNING')
                    AND COALESCE(json_extract(earlier.payload_json,'$.parent_thread_id'), json_extract(earlier.payload_json,'$.thread_id'))
                      = COALESCE(json_extract(candidate.payload_json,'$.parent_thread_id'), json_extract(candidate.payload_json,'$.thread_id'))
                    AND earlier.rowid < candidate.rowid
              ))
            ORDER BY run_after ASC, rowid ASC
            LIMIT ?
            "#,
        )
        .bind(&now)
        .bind(limit)
        .fetch_all(&mut *tx)
        .await?;

        let mut effects = Vec::with_capacity(rows.len());
        for row in rows {
            let eff = row_to_outbox(row)?;
            // Use the same causally guarded transition as single-row claiming. A later
            // parent wake whose predecessor is still pending/running remains PENDING
            // instead of accumulating a live worker that only polls the ordering rule.
            if let Some(claimed) = Self::claim_due_on(&mut tx, &eff.id).await? {
                effects.push(claimed);
            }
        }
        tx.commit().await?;
        Ok(effects)
    }

    /// Crash-recovery reaper: rows claimed as RUNNING by a process that died (or a worker
    /// stuck past the visibility timeout) are transitioned back to PENDING so their
    /// idempotent handlers can execute them. `stale_before_ms` is the visibility timeout
    /// measured from the row's last `updated_at`.
    pub async fn requeue_stale_running_outbox(&self, stale_before_ms: i64) -> DbResult<u64> {
        let cutoff = Utc::now() - chrono::Duration::milliseconds(stale_before_ms.max(0));
        let now = Utc::now().to_rfc3339();
        let result = sqlx::query(
            "UPDATE outbox_effects SET status = 'PENDING', run_after = ?, updated_at = ? WHERE status = 'RUNNING' AND updated_at < ?",
        )
        .bind(&now)
        .bind(&now)
        .bind(cutoff.to_rfc3339())
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected())
    }

    /// Reload after taking the thread lease, since a queued claim can expire while waiting.
    pub async fn current_outbox_claim(
        &self,
        effect: &OutboxEffect,
    ) -> DbResult<Option<OutboxEffect>> {
        sqlx::query(
            "SELECT * FROM outbox_effects WHERE id = ? AND attempts = ? AND status = 'RUNNING'",
        )
        .bind(&effect.id)
        .bind(effect.attempts)
        .fetch_optional(self.pool())
        .await?
        .map(row_to_outbox)
        .transpose()
    }

    /// Adopt a pre-outbox input on its original thread. Older direct turns had no
    /// reply ID. Only the immediate assistant successor can be attributed to this
    /// input without crossing a different turn.
    pub async fn adopt_legacy_turn_input(
        &self,
        claim: &OutboxEffect,
        thread_id: &str,
    ) -> DbResult<Option<OutboxEffect>> {
        let (role, actor) = match claim.kind {
            OutboxKind::WakeParent => (MessageRole::SubagentResult, CreatedBy::SubagentWakeup),
            _ if claim.payload["delegated_task_id"].is_string() => {
                (MessageRole::System, CreatedBy::System)
            }
            _ => return Err(DbError::InvalidInput("unexpected legacy turn kind".into())),
        };
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let mut payload = claim
            .payload
            .as_object()
            .cloned()
            .ok_or_else(|| DbError::InvalidInput("invalid legacy turn payload".into()))?;
        let linked = payload
            .get("input_message_id")
            .and_then(serde_json::Value::as_str);
        let input: Option<(String, i64)> = sqlx::query_as(
            "SELECT id, seq FROM thread_messages WHERE thread_id=? AND role=? AND created_by=?
             AND ((? IS NOT NULL AND id=?) OR (? IS NULL AND content=?))
             ORDER BY seq LIMIT 1",
        )
        .bind(thread_id)
        .bind(role.as_str())
        .bind(actor.as_str())
        .bind(linked)
        .bind(linked)
        .bind(linked)
        .bind(payload.get("prompt").and_then(serde_json::Value::as_str))
        .fetch_optional(&mut *tx)
        .await?;
        let now = Utc::now().to_rfc3339();
        if let Some((id, seq)) = input {
            sqlx::query(
                "UPDATE thread_messages SET metadata_json=json_set(metadata_json,'$.in_reply_to',?)
                 WHERE thread_id=? AND seq=? AND role='assistant' AND created_by='agent'
                   AND json_extract(metadata_json,'$.in_reply_to') IS NULL",
            )
            .bind(&id)
            .bind(thread_id)
            .bind(seq + 1)
            .execute(&mut *tx)
            .await?;
            payload.insert("input_message_id".to_owned(), serde_json::Value::String(id));
            payload.remove("prompt");
            if actor == CreatedBy::SubagentWakeup {
                Self::acknowledge_wake_input_on(&mut tx, &claim.id, thread_id, &now).await?;
            }
        } else if linked.is_some() {
            return Err(DbError::Conflict(
                "legacy turn input has inconsistent provenance".into(),
            ));
        }
        payload.remove("recover_legacy_input");
        let updated = sqlx::query(
            "UPDATE outbox_effects SET payload_json=?, updated_at=? WHERE id=? AND attempts=? AND status='RUNNING' RETURNING *",
        )
        .bind(serde_json::to_string(&payload)?)
        .bind(&now)
        .bind(&claim.id)
        .bind(claim.attempts)
        .fetch_optional(&mut *tx)
        .await?
        .map(row_to_outbox)
        .transpose()?;
        if updated.is_some() {
            tx.commit().await?;
        }
        Ok(updated)
    }

    pub async fn finish_outbox_claim(
        &self,
        effect: &OutboxEffect,
        error: Option<&str>,
        retry: Option<DateTime<Utc>>,
    ) -> DbResult<ClaimSettlement> {
        let status = if retry.is_some() {
            "PENDING"
        } else if error.is_some() {
            "FAILED"
        } else {
            "DONE"
        };
        let now = Utc::now();
        // Defense in depth: a parent wake whose member tasks are still undelivered and
        // whose input was never appended must never be acknowledged as DONE — the
        // terminal child outcome it carries would be unrecoverable. The row then stays
        // RUNNING until the visibility reaper makes it claimable again.
        let written = sqlx::query(
            "UPDATE outbox_effects SET status = ?, last_error = ?, run_after = ?, updated_at = ?
             WHERE id = ? AND attempts = ? AND status = 'RUNNING'
               AND (? <> 'DONE' OR kind <> 'WAKE_PARENT'
                    OR json_extract(payload_json, '$.input_message_id') IS NOT NULL
                    OR NOT EXISTS (
                        SELECT 1 FROM delegated_wake_members AS member
                        JOIN delegated_tasks AS task ON task.id = member.task_id
                        WHERE member.effect_id = outbox_effects.id AND task.delivered_at IS NULL
                    ))",
        )
        .bind(status)
        .bind(error)
        .bind(retry.unwrap_or(now).to_rfc3339())
        .bind(now.to_rfc3339())
        .bind(&effect.id)
        .bind(effect.attempts)
        .bind(status)
        .execute(self.pool())
        .await?;
        // Claim loss is a normal control-flow outcome, never an error: zero rows means
        // the exact claim (id + attempts + RUNNING) no longer belongs to this delivery —
        // the row was reaped and reclaimed by a newer generation, already settled, or
        // deliberately left PENDING. The caller decides what the loss means; nothing
        // here is marked failed and nothing retries on account of the loss itself.
        if written.rows_affected() == 0 {
            return Ok(ClaimSettlement::ClaimLost);
        }
        Ok(ClaimSettlement::Settled)
    }

    pub async fn complete_outbox(&self, id: &str) -> DbResult<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query("UPDATE outbox_effects SET status = 'DONE', updated_at = ? WHERE id = ?")
            .bind(&now)
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    // =========================== RUNTIME SESSIONS & LOOP SAFETY ===========================

    pub async fn create_browser_session(
        &self,
        expires_at: DateTime<Utc>,
    ) -> DbResult<BrowserSession> {
        let now = Utc::now();
        if expires_at <= now {
            return Err(DbError::InvalidInput(
                "browser session expiry must be in the future".to_string(),
            ));
        }
        let session = BrowserSession {
            session_id: format!("bss_{}", Uuid::new_v4().simple()),
            csrf_token: format!(
                "csrf_{}{}",
                Uuid::new_v4().simple(),
                Uuid::new_v4().simple()
            ),
            created_at: now,
            expires_at,
            revoked_at: None,
        };

        sqlx::query(
            "INSERT INTO browser_sessions (session_id, csrf_token, created_at, expires_at, revoked_at) VALUES (?, ?, ?, ?, NULL)",
        )
        .bind(&session.session_id)
        .bind(&session.csrf_token)
        .bind(session.created_at.to_rfc3339())
        .bind(session.expires_at.to_rfc3339())
        .execute(self.pool())
        .await?;
        Ok(session)
    }

    async fn find_browser_session(&self, session_id: &str) -> DbResult<Option<BrowserSession>> {
        let row = sqlx::query("SELECT * FROM browser_sessions WHERE session_id = ?")
            .bind(session_id)
            .fetch_optional(self.pool())
            .await?;
        row.map(row_to_browser_session).transpose()
    }

    pub async fn validate_browser_session(
        &self,
        session_id: &str,
    ) -> DbResult<Option<BrowserSession>> {
        let Some(session) = self.find_browser_session(session_id).await? else {
            return Ok(None);
        };
        Ok(session.is_active_at(Utc::now()).then_some(session))
    }

    pub async fn revoke_browser_session(&self, session_id: &str) -> DbResult<bool> {
        let result = sqlx::query(
            "UPDATE browser_sessions SET revoked_at = ? WHERE session_id = ? AND revoked_at IS NULL",
        )
        .bind(Utc::now().to_rfc3339())
        .bind(session_id)
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Slide one active browser session forward. The WHERE clause is part of the security
    /// invariant: revoked and expired sessions can never be made valid again by renewal.
    pub async fn extend_browser_session(
        &self,
        session_id: &str,
        expires_at: DateTime<Utc>,
    ) -> DbResult<Option<BrowserSession>> {
        let now = Utc::now();
        if expires_at <= now {
            return Err(DbError::InvalidInput(
                "browser session renewal expiry must be in the future".to_string(),
            ));
        }
        let result = sqlx::query(
            "UPDATE browser_sessions SET expires_at = ? WHERE session_id = ? AND revoked_at IS NULL AND expires_at > ?",
        )
        .bind(expires_at.to_rfc3339())
        .bind(session_id)
        .bind(now.to_rfc3339())
        .execute(self.pool())
        .await?;
        if result.rows_affected() == 0 {
            return Ok(None);
        }
        self.find_browser_session(session_id).await
    }

    /// Revoke every browser session row that is not already revoked. Expired rows are
    /// transition-counted too: this is an operator-visible global sign-out, not a purge.
    pub async fn revoke_all_browser_sessions(&self) -> DbResult<u64> {
        let result =
            sqlx::query("UPDATE browser_sessions SET revoked_at = ? WHERE revoked_at IS NULL")
                .bind(Utc::now().to_rfc3339())
                .execute(self.pool())
                .await?;
        Ok(result.rows_affected())
    }

    pub async fn purge_expired_browser_sessions(&self) -> DbResult<u64> {
        let result = sqlx::query("DELETE FROM browser_sessions WHERE expires_at <= ?")
            .bind(Utc::now().to_rfc3339())
            .execute(self.pool())
            .await?;
        Ok(result.rows_affected())
    }

    pub async fn upsert_notification_webhook(
        &self,
        id: &str,
        kind: &str,
        label: &str,
        url_secret_ref: &str,
        enabled: bool,
    ) -> DbResult<NotificationWebhook> {
        let mut conn = self.pool().acquire().await?;
        Self::upsert_notification_webhook_on(&mut conn, id, kind, label, url_secret_ref, enabled)
            .await
    }

    async fn upsert_notification_webhook_on(
        conn: &mut sqlx::SqliteConnection,
        id: &str,
        kind: &str,
        label: &str,
        url_secret_ref: &str,
        enabled: bool,
    ) -> DbResult<NotificationWebhook> {
        for (name, value) in [
            ("id", id),
            ("kind", kind),
            ("label", label),
            ("url_secret_ref", url_secret_ref),
        ] {
            if value.trim().is_empty() {
                return Err(DbError::InvalidInput(format!(
                    "notification webhook {name} must not be empty"
                )));
            }
        }

        let row = sqlx::query(
            r#"
            INSERT INTO notification_webhooks (id, kind, label, url_secret_ref, enabled, created_at)
            VALUES (?, ?, ?, ?, ?, ?)
            ON CONFLICT(id) DO UPDATE SET
                kind = excluded.kind,
                label = excluded.label,
                url_secret_ref = excluded.url_secret_ref,
                enabled = excluded.enabled
            RETURNING *
            "#,
        )
        .bind(id)
        .bind(kind)
        .bind(label)
        .bind(url_secret_ref)
        .bind(if enabled { 1i64 } else { 0i64 })
        .bind(Utc::now().to_rfc3339())
        .fetch_one(conn)
        .await?;
        row_to_notification_webhook(row)
    }

    /// Publish the webhook binding and transfer cleanup responsibility in a single
    /// FULL-sync transaction. The callback only authenticates and seals the old
    /// reference. No Vault file access is required while holding the write lock.
    pub async fn publish_notification_webhook(
        &self,
        id: &str,
        replacement: Option<WebhookReplacement<'_>>,
        retirement_ticket_id: &str,
        max_tickets: i64,
        seal_retired: impl FnOnce(&NotificationWebhook) -> DbResult<String>,
    ) -> DbResult<Option<NotificationWebhook>> {
        let mut tx = self
            .vault_ticket_writes
            .begin_with("BEGIN IMMEDIATE")
            .await?;
        let previous = sqlx::query("SELECT * FROM notification_webhooks WHERE id = ?")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .map(row_to_notification_webhook)
            .transpose()?;
        let row = if let Some(new) = replacement {
            let disarmed = sqlx::query("DELETE FROM vault_recovery_tickets WHERE id = ?")
                .bind(new.store_ticket_id)
                .execute(&mut *tx)
                .await?;
            if disarmed.rows_affected() != 1 {
                return Err(DbError::Conflict(
                    "webhook credential reservation missing".into(),
                ));
            }
            Some(
                Self::upsert_notification_webhook_on(
                    &mut tx,
                    id,
                    new.kind,
                    new.label,
                    new.url_secret_ref,
                    new.enabled,
                )
                .await?,
            )
        } else {
            sqlx::query("DELETE FROM notification_webhooks WHERE id = ?")
                .bind(id)
                .execute(&mut *tx)
                .await?;
            None
        };
        if let Some(old) = previous.as_ref() {
            let sealed_handle = seal_retired(old)?;
            if !Self::reserve_vault_recovery_ticket_on(
                &mut tx,
                retirement_ticket_id,
                &sealed_handle,
                max_tickets,
            )
            .await?
            {
                return Err(DbError::Conflict("vault cleanup capacity exhausted".into()));
            }
        }
        tx.commit().await?;
        Ok(row.or(previous))
    }

    pub async fn list_enabled_notification_webhooks(&self) -> DbResult<Vec<NotificationWebhook>> {
        let rows = sqlx::query(
            "SELECT * FROM notification_webhooks WHERE enabled != 0 ORDER BY label ASC, id ASC",
        )
        .fetch_all(self.pool())
        .await?;
        rows.into_iter().map(row_to_notification_webhook).collect()
    }

    pub async fn delete_notification_webhook(&self, id: &str) -> DbResult<bool> {
        let result = sqlx::query("DELETE FROM notification_webhooks WHERE id = ?")
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn mint_ics_feed_token(
        &self,
        agent_id: &str,
        label: Option<&str>,
        expires_at: Option<DateTime<Utc>>,
    ) -> DbResult<IcsFeedToken> {
        let now = Utc::now();
        if expires_at.is_some_and(|expires| expires <= now) {
            return Err(DbError::InvalidInput(
                "ICS feed token expiry must be in the future".to_string(),
            ));
        }
        let label = label
            .map(str::trim)
            .filter(|label| !label.is_empty())
            .unwrap_or("default")
            .to_string();
        let token = IcsFeedToken {
            token: format!("ics_{}", Uuid::new_v4().simple()),
            agent_id: agent_id.to_string(),
            label,
            expires_at,
            revoked_at: None,
            created_at: now,
        };

        sqlx::query(
            "INSERT INTO ics_feed_tokens (token, agent_id, label, expires_at, revoked_at, created_at) VALUES (?, ?, ?, ?, NULL, ?)",
        )
        .bind(&token.token)
        .bind(&token.agent_id)
        .bind(&token.label)
        .bind(token.expires_at.map(|expires| expires.to_rfc3339()))
        .bind(token.created_at.to_rfc3339())
        .execute(self.pool())
        .await?;
        Ok(token)
    }

    async fn find_ics_feed_token(&self, token: &str) -> DbResult<Option<IcsFeedToken>> {
        let row = sqlx::query("SELECT * FROM ics_feed_tokens WHERE token = ?")
            .bind(token)
            .fetch_optional(self.pool())
            .await?;
        row.map(row_to_ics_feed_token).transpose()
    }

    pub async fn validate_ics_feed_token(&self, token: &str) -> DbResult<Option<IcsFeedToken>> {
        let Some(token) = self.find_ics_feed_token(token).await? else {
            return Ok(None);
        };
        Ok(token.is_active_at(Utc::now()).then_some(token))
    }

    /// List every ICS feed token row for management UIs. Callers must treat the raw
    /// `token` value as secret material: this exists so the HTTP layer can project the
    /// rows down to non-sensitive metadata (a keyed fingerprint plus label/timestamps).
    pub async fn list_ics_feed_tokens(&self) -> DbResult<Vec<IcsFeedToken>> {
        let rows = sqlx::query("SELECT * FROM ics_feed_tokens ORDER BY created_at DESC")
            .fetch_all(self.pool())
            .await?;
        rows.into_iter().map(row_to_ics_feed_token).collect()
    }

    pub async fn revoke_ics_feed_token(&self, token: &str) -> DbResult<bool> {
        let result = sqlx::query(
            "UPDATE ics_feed_tokens SET revoked_at = ? WHERE token = ? AND revoked_at IS NULL",
        )
        .bind(Utc::now().to_rfc3339())
        .bind(token)
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() > 0)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_attention_item(
        &self,
        agent_id: &str,
        thread_id: Option<&str>,
        delegated_task_id: Option<&str>,
        kind: AttentionKind,
        title: &str,
        summary: &str,
        options: &[String],
    ) -> DbResult<AttentionItem> {
        self.create_attention_item_with_context(
            agent_id,
            thread_id,
            delegated_task_id,
            kind,
            title,
            summary,
            options,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_attention_item_with_context(
        &self,
        agent_id: &str,
        thread_id: Option<&str>,
        delegated_task_id: Option<&str>,
        kind: AttentionKind,
        title: &str,
        summary: &str,
        options: &[String],
        context: Option<serde_json::Value>,
    ) -> DbResult<AttentionItem> {
        let mut conn = self.pool().acquire().await?;
        Self::create_attention_item_with_context_on(
            &mut conn,
            agent_id,
            thread_id,
            delegated_task_id,
            kind,
            title,
            summary,
            options,
            context,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_attention_item_with_context_in_transaction(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        agent_id: &str,
        thread_id: Option<&str>,
        delegated_task_id: Option<&str>,
        kind: AttentionKind,
        title: &str,
        summary: &str,
        options: &[String],
        context: Option<serde_json::Value>,
    ) -> DbResult<AttentionItem> {
        Self::create_attention_item_with_context_on(
            &mut *tx,
            agent_id,
            thread_id,
            delegated_task_id,
            kind,
            title,
            summary,
            options,
            context,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn create_attention_item_with_context_on(
        conn: &mut sqlx::SqliteConnection,
        agent_id: &str,
        thread_id: Option<&str>,
        delegated_task_id: Option<&str>,
        kind: AttentionKind,
        title: &str,
        summary: &str,
        options: &[String],
        context: Option<serde_json::Value>,
    ) -> DbResult<AttentionItem> {
        let now = Utc::now();
        let id = format!("att_{}", Uuid::new_v4().simple());
        let opts_json = serde_json::to_string(options)?;
        let mut context = context;
        if context
            .as_ref()
            .and_then(|value| value.get("type"))
            .and_then(|value| value.as_str())
            == Some("device_pairing")
        {
            if let Some(object) = context.as_mut().and_then(|value| value.as_object_mut()) {
                let default_deadline = now + chrono::Duration::seconds(90);
                let deadline = object
                    .get("expires_at")
                    .and_then(|value| value.as_str())
                    .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
                    .map(|value| value.with_timezone(&Utc))
                    .map(|provided| std::cmp::min(provided, default_deadline))
                    .unwrap_or(default_deadline);
                object.insert(
                    "expires_at".into(),
                    serde_json::json!(deadline.to_rfc3339()),
                );
            }
        }
        let context_json = context.as_ref().map(serde_json::to_string).transpose()?;

        sqlx::query(
            r#"
            INSERT INTO attention_items (
                id, agent_id, thread_id, delegated_task_id, kind, title, summary, options_json, context_json, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(agent_id)
        .bind(thread_id)
        .bind(delegated_task_id)
        .bind(kind.as_str())
        .bind(title)
        .bind(summary)
        .bind(&opts_json)
        .bind(&context_json)
        .bind(now.to_rfc3339())
        .execute(&mut *conn)
        .await?;

        Ok(AttentionItem {
            id,
            agent_id: agent_id.to_string(),
            thread_id: thread_id.map(str::to_string),
            delegated_task_id: delegated_task_id.map(str::to_string),
            kind,
            title: title.to_string(),
            summary: summary.to_string(),
            options: options.to_vec(),
            context,
            resolved_at: None,
            resolution_payload: None,
            created_at: now,
        })
    }

    /// Create a DEVICE_PAIRING attention row only while its durable pairing session is still
    /// live. The existence check and insert share one immediate SQLite transaction, so a scan
    /// cannot pass an earlier memory-only check, lose a race with cancellation, and then insert
    /// a row that cancellation never saw. Returns `None` when the session is missing or already
    /// terminal; callers must fail closed rather than broadcasting a raise.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_device_pairing_attention_if_session_live(
        &self,
        agent_id: &str,
        thread_id: Option<&str>,
        delegated_task_id: Option<&str>,
        title: &str,
        summary: &str,
        options: &[String],
        context: serde_json::Value,
    ) -> DbResult<Option<AttentionItem>> {
        let Some(pairing_session_id) = context
            .get("pairing_session_id")
            .and_then(|value| value.as_str())
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string)
        else {
            return Err(DbError::InvalidInput(
                "device pairing attention requires pairing_session_id".into(),
            ));
        };
        if context.get("type").and_then(|value| value.as_str()) != Some("device_pairing") {
            return Err(DbError::InvalidInput(
                "device pairing attention requires device_pairing context".into(),
            ));
        }

        let now = Utc::now();
        let id = format!("att_{}", Uuid::new_v4().simple());
        let opts_json = serde_json::to_string(options)?;
        let mut context = Some(context);
        if let Some(object) = context.as_mut().and_then(|value| value.as_object_mut()) {
            let default_deadline = now + chrono::Duration::seconds(90);
            let deadline = object
                .get("expires_at")
                .and_then(|value| value.as_str())
                .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
                .map(|value| value.with_timezone(&Utc))
                .map(|provided| std::cmp::min(provided, default_deadline))
                .unwrap_or(default_deadline);
            object.insert(
                "expires_at".into(),
                serde_json::json!(deadline.to_rfc3339()),
            );
        }
        let session_generation = context
            .as_ref()
            .and_then(|value| value.get("session_generation"))
            .and_then(|value| value.as_u64())
            .map(|value| value.max(1) as i64)
            .unwrap_or(1);
        let context_json = context.as_ref().map(serde_json::to_string).transpose()?;

        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let live_session: Option<i64> = sqlx::query_scalar(
            r#"
            SELECT 1 FROM connect_pairing_sessions
            WHERE id = ?
              AND session_generation = ?
              AND cancelled_at IS NULL
              AND consumed_at IS NULL
              AND remaining_uses > 0
              AND committed_generation IS NULL
              AND post_commit_stage IS NULL
              AND julianday(expires_at) > julianday(?)
              AND NOT EXISTS (
                SELECT 1 FROM connect_pairing_cancellations cpc
                WHERE cpc.pairing_session_id = connect_pairing_sessions.id
                  AND cpc.session_generation = connect_pairing_sessions.session_generation
              )
              AND NOT EXISTS (
                SELECT 1 FROM connect_devices
                WHERE connect_devices.pairing_session_id = connect_pairing_sessions.id
              )
              AND NOT EXISTS (
                SELECT 1 FROM attention_items
                WHERE attention_items.kind = 'DEVICE_PAIRING'
                  AND json_extract(attention_items.context_json, '$.pairing_session_id') = connect_pairing_sessions.id
                  AND COALESCE(CAST(json_extract(attention_items.context_json, '$.session_generation') AS INTEGER), 1) = connect_pairing_sessions.session_generation
                  AND json_extract(attention_items.resolution_payload, '$.enrolled') = 1
              )
            LIMIT 1
            "#,
        )
        .bind(&pairing_session_id)
        .bind(session_generation)
        .bind(now.to_rfc3339())
        .fetch_optional(&mut *tx)
        .await?;
        if live_session.is_none() {
            tx.rollback().await?;
            return Ok(None);
        }

        sqlx::query(
            r#"
            INSERT INTO attention_items (
                id, agent_id, thread_id, delegated_task_id, kind, title, summary, options_json, context_json, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(agent_id)
        .bind(thread_id)
        .bind(delegated_task_id)
        .bind(AttentionKind::DevicePairing.as_str())
        .bind(title)
        .bind(summary)
        .bind(&opts_json)
        .bind(&context_json)
        .bind(now.to_rfc3339())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        Ok(Some(AttentionItem {
            id,
            agent_id: agent_id.to_string(),
            thread_id: thread_id.map(str::to_string),
            delegated_task_id: delegated_task_id.map(str::to_string),
            kind: AttentionKind::DevicePairing,
            title: title.to_string(),
            summary: summary.to_string(),
            options: options.to_vec(),
            context,
            resolved_at: None,
            resolution_payload: None,
            created_at: now,
        }))
    }

    pub async fn list_open_attention_items(&self) -> DbResult<Vec<AttentionItem>> {
        let rows = sqlx::query(
            "SELECT * FROM attention_items WHERE resolved_at IS NULL ORDER BY created_at DESC",
        )
        .fetch_all(self.pool())
        .await?;
        rows.into_iter().map(row_to_attention).collect()
    }

    pub async fn get_attention_item(&self, attention_id: &str) -> DbResult<AttentionItem> {
        let row = sqlx::query("SELECT * FROM attention_items WHERE id = ?")
            .bind(attention_id)
            .fetch_optional(self.pool())
            .await?
            .ok_or_else(|| DbError::NotFound(format!("attention_item {attention_id}")))?;
        row_to_attention(row)
    }

    /// Resolve exactly once. Missing rows are 404-able and already-resolved rows are
    /// 409-able rather than being silently overwritten.
    /// Open device-pairing approvals are control-plane state independent of any relay stream.
    /// The engine reaper scans this small set and uses the structured daemon deadline in context.
    pub async fn list_open_device_pairing_attention_items(&self) -> DbResult<Vec<AttentionItem>> {
        let rows = sqlx::query(
            "SELECT * FROM attention_items WHERE kind = 'DEVICE_PAIRING' AND resolved_at IS NULL ORDER BY created_at ASC",
        )
        .fetch_all(self.pool())
        .await?;
        rows.into_iter().map(row_to_attention).collect()
    }

    pub async fn resolve_attention_item(
        &self,
        attention_id: &str,
        resolution: serde_json::Value,
    ) -> DbResult<AttentionItem> {
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let item = self
            .resolve_attention_item_in_transaction(&mut tx, attention_id, resolution)
            .await?;
        tx.commit().await?;
        Ok(item)
    }

    /// Resolve exactly once, distinguishing missing items from already-resolved ones.
    pub async fn resolve_attention_item_in_transaction(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        attention_id: &str,
        resolution: serde_json::Value,
    ) -> DbResult<AttentionItem> {
        let now = Utc::now().to_rfc3339();
        let res_s = serde_json::to_string(&resolution)?;
        let row = sqlx::query(
            "UPDATE attention_items SET resolved_at = ?, resolution_payload = ? WHERE id = ? AND resolved_at IS NULL RETURNING *",
        )
        .bind(&now)
        .bind(&res_s)
        .bind(attention_id)
        .fetch_optional(&mut **tx)
        .await?;
        let Some(row) = row else {
            let exists: bool =
                sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM attention_items WHERE id = ?)")
                    .bind(attention_id)
                    .fetch_one(&mut **tx)
                    .await?;
            if !exists {
                return Err(DbError::NotFound(format!("attention_item {attention_id}")));
            }
            return Err(DbError::InvalidTimestamp(format!(
                "attention item {attention_id} is already resolved"
            )));
        };
        row_to_attention(row)
    }

    /// Atomically resolve a live device pairing only while its daemon deadline is still in
    /// the future. The deadline check is part of the same conditional write, so a reaper and a
    /// human approval cannot both win across a TOCTOU precheck.
    pub async fn resolve_device_pairing_attention_item(
        &self,
        attention_id: &str,
        resolution: serde_json::Value,
    ) -> DbResult<(AttentionItem, Vec<AttentionItem>)> {
        self.resolve_device_pairing_attention_item_with_claim_hook(attention_id, resolution, |_| {
            Ok(no_pairing_claim_recovery())
        })
        .await
    }

    /// Atomic device-pairing resolution with a synchronous claim hook. The hook runs after the
    /// winning row and sibling consequences are written but before the transaction commits, so
    /// callers can synchronize in-memory one-time-session winner state without a post-commit
    /// visibility race. The hook must be small, synchronous, and must not perform I/O.
    pub async fn resolve_device_pairing_attention_item_with_claim_hook<F>(
        &self,
        attention_id: &str,
        resolution: serde_json::Value,
        on_approval_claim: F,
    ) -> DbResult<(AttentionItem, Vec<AttentionItem>)>
    where
        F: FnOnce(&AttentionItem) -> Result<DevicePairingClaimRecovery, String>,
    {
        self.resolve_device_pairing_attention_item_with_claim_hook_inner(
            attention_id,
            resolution,
            on_approval_claim,
            None,
        )
        .await
    }

    #[cfg(feature = "pairing-fault-injection")]
    #[doc(hidden)]
    pub async fn resolve_device_pairing_attention_item_with_claim_hook_and_commit_fault<F>(
        &self,
        attention_id: &str,
        resolution: serde_json::Value,
        on_approval_claim: F,
        commit_fault: DevicePairingCommitFault,
    ) -> DbResult<(AttentionItem, Vec<AttentionItem>)>
    where
        F: FnOnce(&AttentionItem) -> Result<DevicePairingClaimRecovery, String>,
    {
        self.resolve_device_pairing_attention_item_with_claim_hook_inner(
            attention_id,
            resolution,
            on_approval_claim,
            Some(commit_fault),
        )
        .await
    }

    async fn resolve_device_pairing_attention_item_with_claim_hook_inner<F>(
        &self,
        attention_id: &str,
        resolution: serde_json::Value,
        on_approval_claim: F,
        commit_fault: Option<DevicePairingCommitFault>,
    ) -> DbResult<(AttentionItem, Vec<AttentionItem>)>
    where
        F: FnOnce(&AttentionItem) -> Result<DevicePairingClaimRecovery, String>,
    {
        let now = Utc::now().to_rfc3339();
        let res_s = serde_json::to_string(&resolution)?;
        let mut tx = self.pool().begin().await?;
        let primary = sqlx::query(
            r#"
            UPDATE attention_items
            SET resolved_at = ?, resolution_payload = ?
            WHERE id = ?
              AND kind = 'DEVICE_PAIRING'
              AND resolved_at IS NULL
              AND julianday(json_extract(context_json, '$.expires_at')) > julianday(?)
              AND (
                json_extract(?, '$.choice') != 'Approve pairing'
                OR (
                  NOT EXISTS (
                    SELECT 1 FROM connect_pairing_sessions cps
                    WHERE cps.id = json_extract(attention_items.context_json, '$.pairing_session_id')
                      AND (
                        cps.session_generation != COALESCE(CAST(json_extract(attention_items.context_json, '$.session_generation') AS INTEGER), 1)
                        OR cps.cancelled_at IS NOT NULL
                        OR cps.committed_generation IS NOT NULL
                        OR julianday(cps.expires_at) <= julianday(?)
                      )
                  )
                  AND NOT EXISTS (
                    SELECT 1 FROM attention_items other
                    WHERE other.id != attention_items.id
                      AND other.kind = 'DEVICE_PAIRING'
                      AND json_extract(other.context_json, '$.pairing_session_id') = json_extract(attention_items.context_json, '$.pairing_session_id')
                      AND COALESCE(CAST(json_extract(other.context_json, '$.session_generation') AS INTEGER), 1) = COALESCE(CAST(json_extract(attention_items.context_json, '$.session_generation') AS INTEGER), 1)
                      AND json_extract(other.resolution_payload, '$.choice') = 'Approve pairing'
                  )
                )
              )
            RETURNING *
            "#,
        )
        .bind(&now)
        .bind(&res_s)
        .bind(attention_id)
        .bind(&now)
        .bind(&res_s)
        .bind(&now)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(primary) = primary else {
            return Err(DbError::InvalidTimestamp(format!(
                "attention item {attention_id} is already resolved, expired, or another request for this session was approved"
            )));
        };
        let item = row_to_attention(primary)?;
        let mut siblings = Vec::new();
        if resolution.get("choice").and_then(|v| v.as_str()) == Some("Approve pairing") {
            let sibling = serde_json::json!({"approved":false,"reason":"another request for this session was approved","cause":"paired_elsewhere","sibling":true}).to_string();
            let context_str = item
                .context
                .as_ref()
                .map(|c| c.to_string())
                .unwrap_or_else(|| "null".into());
            let rows = sqlx::query(
                r#"
                UPDATE attention_items
                SET resolved_at = ?, resolution_payload = ?
                WHERE kind = 'DEVICE_PAIRING'
                  AND resolved_at IS NULL
                  AND id != ?
                  AND json_extract(context_json, '$.pairing_session_id') = json_extract(?, '$.pairing_session_id')
                  AND COALESCE(CAST(json_extract(context_json, '$.session_generation') AS INTEGER), 1) = COALESCE(CAST(json_extract(?, '$.session_generation') AS INTEGER), 1)
                RETURNING *
                "#,
            )
            .bind(&now)
            .bind(sibling)
            .bind(attention_id)
            .bind(&context_str)
            .bind(&context_str)
            .fetch_all(&mut *tx)
            .await?;
            siblings = rows
                .into_iter()
                .map(row_to_attention)
                .collect::<DbResult<Vec<_>>>()?;
        }
        let mut claim_recovery = None;
        if resolution.get("choice").and_then(|v| v.as_str()) == Some("Approve pairing") {
            claim_recovery = Some(on_approval_claim(&item).map_err(DbError::Conflict)?);
        }
        let commit_result = match commit_fault {
            None => tx.commit().await,
            #[cfg(feature = "pairing-fault-injection")]
            Some(DevicePairingCommitFault::Rollback) => {
                drop(tx);
                Err(sqlx::Error::Protocol(
                    "injected pairing commit rollback".into(),
                ))
            }
            #[cfg(feature = "pairing-fault-injection")]
            Some(DevicePairingCommitFault::AmbiguousRollback) => {
                drop(tx);
                Err(sqlx::Error::Protocol(
                    "injected ambiguous pairing commit".into(),
                ))
            }
            #[cfg(feature = "pairing-fault-injection")]
            Some(DevicePairingCommitFault::CommittedThenError) => {
                let result = tx.commit().await;
                if result.is_ok() {
                    Err(sqlx::Error::Protocol(
                        "injected committed pairing commit error".into(),
                    ))
                } else {
                    result
                }
            }
            #[cfg(feature = "pairing-fault-injection")]
            Some(DevicePairingCommitFault::AmbiguousCommitted) => {
                let result = tx.commit().await;
                if result.is_ok() {
                    Err(sqlx::Error::Protocol(
                        "injected ambiguous pairing commit".into(),
                    ))
                } else {
                    result
                }
            }
            #[cfg(feature = "pairing-fault-injection")]
            Some(DevicePairingCommitFault::PendingCommit) => std::future::pending().await,
            #[cfg(not(feature = "pairing-fault-injection"))]
            Some(fault) => match fault {},
        };
        if let Err(error) = commit_result {
            if let Some(recover) = claim_recovery {
                let ambiguous_fault = match commit_fault {
                    #[cfg(feature = "pairing-fault-injection")]
                    Some(DevicePairingCommitFault::AmbiguousRollback)
                    | Some(DevicePairingCommitFault::AmbiguousCommitted) => true,
                    #[cfg(not(feature = "pairing-fault-injection"))]
                    Some(fault) => match fault {},
                    _ => false,
                };
                let commit_state = if ambiguous_fault {
                    DevicePairingClaimCommitState::Indeterminate
                } else {
                    self.device_pairing_claim_commit_state(attention_id).await
                };
                let indeterminate = commit_state == DevicePairingClaimCommitState::Indeterminate;
                recover(commit_state);
                if indeterminate {
                    self.settle_device_pairing_claim_rows_after_ambiguous_commit(&item, &siblings)
                        .await;
                }
            }
            return Err(error.into());
        }
        if let Some(recover) = claim_recovery {
            recover(DevicePairingClaimCommitState::Committed);
        }
        Ok((item, siblings))
    }

    async fn device_pairing_claim_commit_state(
        &self,
        attention_id: &str,
    ) -> DevicePairingClaimCommitState {
        match self.get_attention_item(attention_id).await {
            Ok(item) => {
                let approved = item
                    .resolution_payload
                    .as_ref()
                    .and_then(|payload| payload.get("choice"))
                    .and_then(|choice| choice.as_str())
                    == Some("Approve pairing");
                if approved {
                    DevicePairingClaimCommitState::Committed
                } else {
                    DevicePairingClaimCommitState::NotCommitted
                }
            }
            Err(_) => DevicePairingClaimCommitState::Indeterminate,
        }
    }

    /// Best-effort fail-closed row settlement after an ambiguous commit. A committed primary
    /// approval is terminally marked as failed; if the transaction rolled back, still-open rows
    /// are expired so no live-looking approval remains usable after session invalidation.
    async fn settle_device_pairing_claim_rows_after_ambiguous_commit(
        &self,
        item: &AttentionItem,
        siblings: &[AttentionItem],
    ) {
        let terminal_failure = self
            .commit_device_pairing_enrollment_outcome(
                &item.id,
                false,
                "pairing outcome could not be confirmed",
            )
            .await;
        if !matches!(terminal_failure, Ok(Some(_))) {
            let _ = self
                .resolve_attention_item(
                    &item.id,
                    serde_json::json!({
                        "expired": true,
                        "approved": false,
                        "reason": "pairing outcome could not be confirmed"
                    }),
                )
                .await;
        }
        for row in siblings {
            let _ = self
                .resolve_attention_item(
                    &row.id,
                    serde_json::json!({
                        "expired": true,
                        "approved": false,
                        "reason": "pairing outcome could not be confirmed"
                    }),
                )
                .await;
        }
    }

    /// Conditionally commit the terminal enrollment outcome for the exact approved attention
    /// item. The UPDATE is the claim: a timeout/reconciliation path and a live outcome hook can
    /// race, but only the first terminal transition wins.
    pub async fn commit_device_pairing_enrollment_outcome(
        &self,
        attention_id: &str,
        enrolled: bool,
        reason: &str,
    ) -> DbResult<Option<AttentionItem>> {
        let payload = if enrolled {
            serde_json::json!({
                "choice": "Approve pairing",
                "approved": true,
                "enrolled": true,
                "post_commit_stage": "enrollment_committed",
                "reason": reason,
            })
        } else {
            serde_json::json!({
                "choice": "Approve pairing",
                "approved": true,
                "enrolled": false,
                "reason": reason,
            })
        };
        let row = sqlx::query(
            r#"
            UPDATE attention_items
            SET resolution_payload = ?
            WHERE id = ?
              AND kind = 'DEVICE_PAIRING'
              AND resolved_at IS NOT NULL
              AND json_extract(resolution_payload, '$.choice') = 'Approve pairing'
              AND NOT EXISTS (
                SELECT 1 FROM json_each(attention_items.resolution_payload)
                WHERE json_each.key <> 'choice'
              )
              AND json_extract(resolution_payload, '$.enrolled') IS NULL
            RETURNING *
            "#,
        )
        .bind(payload.to_string())
        .bind(attention_id)
        .fetch_optional(self.pool())
        .await?;
        row.map(row_to_attention).transpose()
    }

    /// Approved pairing items that have no terminal enrollment outcome after the bounded
    /// completion window. Startup and periodic reconciliation use these durable rows rather
    /// than relay task liveness.
    pub async fn list_unterminal_approved_device_pairing_attention_items(
        &self,
        cutoff: DateTime<Utc>,
    ) -> DbResult<Vec<AttentionItem>> {
        let rows = sqlx::query(
            r#"
            SELECT * FROM attention_items
            WHERE kind = 'DEVICE_PAIRING'
              AND resolved_at IS NOT NULL
              AND json_extract(resolution_payload, '$.choice') = 'Approve pairing'
              AND NOT EXISTS (
                SELECT 1 FROM json_each(attention_items.resolution_payload)
                WHERE json_each.key <> 'choice'
              )
              AND json_extract(resolution_payload, '$.enrolled') IS NULL
              AND julianday(resolved_at) <= julianday(?)
            ORDER BY resolved_at ASC
            "#,
        )
        .bind(cutoff.to_rfc3339())
        .fetch_all(self.pool())
        .await?;
        rows.into_iter().map(row_to_attention).collect()
    }

    /// Return the causal terminal outcome for a pairing session when one exists. This read is
    /// additive recovery for clients that missed a websocket broadcast; it never exposes pairing
    /// secrets and does not mutate resolution state.
    pub async fn get_device_pairing_terminal_outcome(
        &self,
        session_id: &str,
    ) -> DbResult<Option<AttentionItem>> {
        let session_generation: Option<i64> = sqlx::query_scalar(
            "SELECT session_generation FROM connect_pairing_sessions WHERE id = ?",
        )
        .bind(session_id)
        .fetch_optional(self.pool())
        .await?;
        self.get_device_pairing_terminal_outcome_for_generation(
            session_id,
            session_generation.map(|gen| gen.max(1) as u64),
        )
        .await
    }

    /// Generation-scoped causal terminal outcome lookup. When `session_generation` is provided,
    /// superseded items from earlier generations are excluded so an older cancellation or failure
    /// can never mask a newer generation's outcome.
    pub async fn get_device_pairing_terminal_outcome_for_generation(
        &self,
        session_id: &str,
        session_generation: Option<u64>,
    ) -> DbResult<Option<AttentionItem>> {
        let rows = if let Some(gen) = session_generation {
            sqlx::query(
                r#"
                SELECT * FROM attention_items
                WHERE kind = 'DEVICE_PAIRING'
                  AND resolved_at IS NOT NULL
                  AND json_extract(context_json, '$.pairing_session_id') = ?
                  AND COALESCE(CAST(json_extract(context_json, '$.session_generation') AS INTEGER), 1) = ?
                ORDER BY resolved_at DESC
                LIMIT 32
                "#,
            )
            .bind(session_id)
            .bind(gen as i64)
            .fetch_all(self.pool())
            .await?
        } else {
            sqlx::query(
                r#"
                SELECT * FROM attention_items
                WHERE kind = 'DEVICE_PAIRING'
                  AND resolved_at IS NOT NULL
                  AND json_extract(context_json, '$.pairing_session_id') = ?
                ORDER BY resolved_at DESC
                LIMIT 32
                "#,
            )
            .bind(session_id)
            .fetch_all(self.pool())
            .await?
        };
        let items = rows
            .into_iter()
            .map(row_to_attention)
            .collect::<DbResult<Vec<_>>>()?;
        Ok(items
            .iter()
            .find(|item| {
                item.resolution_payload
                    .as_ref()
                    .and_then(|p| p.get("enrolled"))
                    .is_some()
            })
            .or_else(|| {
                items.iter().find(|item| {
                    item.resolution_payload
                        .as_ref()
                        .and_then(|p| p.get("sibling"))
                        .and_then(|v| v.as_bool())
                        != Some(true)
                })
            })
            .or_else(|| items.first())
            .cloned())
    }

    /// Resolve every still-open pairing approval for a session in one transaction. A pairing
    /// session is single-use across all concurrent relay streams, so sibling approvals must not
    /// remain acceptable after the session ends. `except_id` preserves the row whose terminal
    /// resolution caused the session cleanup.
    pub async fn resolve_open_device_pairing_siblings(
        &self,
        session_id: &str,
        except_id: Option<&str>,
        resolution: serde_json::Value,
    ) -> DbResult<Vec<AttentionItem>> {
        self.resolve_open_device_pairing_siblings_for_generation(
            session_id, None, except_id, resolution,
        )
        .await
    }

    pub async fn resolve_open_device_pairing_siblings_for_generation(
        &self,
        session_id: &str,
        session_generation: Option<u64>,
        except_id: Option<&str>,
        resolution: serde_json::Value,
    ) -> DbResult<Vec<AttentionItem>> {
        let mut tx = self.pool().begin().await?;
        let ids: Vec<String> = if let Some(gen) = session_generation {
            sqlx::query_scalar(
                r#"
                SELECT id FROM attention_items
                WHERE kind = 'DEVICE_PAIRING'
                  AND resolved_at IS NULL
                  AND json_extract(context_json, '$.pairing_session_id') = ?
                  AND COALESCE(CAST(json_extract(context_json, '$.session_generation') AS INTEGER), 1) = ?
                  AND (? IS NULL OR id != ?)
                "#,
            )
            .bind(session_id)
            .bind(gen as i64)
            .bind(except_id)
            .bind(except_id)
            .fetch_all(&mut *tx)
            .await?
        } else {
            sqlx::query_scalar(
                r#"
                SELECT id FROM attention_items
                WHERE kind = 'DEVICE_PAIRING'
                  AND resolved_at IS NULL
                  AND json_extract(context_json, '$.pairing_session_id') = ?
                  AND (? IS NULL OR id != ?)
                "#,
            )
            .bind(session_id)
            .bind(except_id)
            .bind(except_id)
            .fetch_all(&mut *tx)
            .await?
        };
        let now = Utc::now().to_rfc3339();
        let res_s = serde_json::to_string(&resolution)?;
        let rows = sqlx::query(
            "UPDATE attention_items SET resolved_at = ?, resolution_payload = ? WHERE resolved_at IS NULL AND id IN (SELECT value FROM json_each(?)) RETURNING *",
        )
        .bind(&now)
        .bind(&res_s)
        .bind(serde_json::to_string(&ids)?)
        .fetch_all(&mut *tx)
        .await?;
        let items = rows
            .into_iter()
            .map(row_to_attention)
            .collect::<DbResult<Vec<_>>>()?;
        tx.commit().await?;
        Ok(items)
    }

    /// Correct the approved attention item for a session after Noise enrollment or durable
    /// persistence fails. The approval decision remains true, but enrollment is honestly false.
    /// Correct an approved pairing that was never consumed by its Noise waiter. This is not a
    /// second approval decision: it replaces the outcome with the honest enrollment failure.
    pub async fn mark_device_pairing_enrollment_disconnected(
        &self,
        attention_id: &str,
    ) -> DbResult<Option<AttentionItem>> {
        self.commit_device_pairing_enrollment_outcome(
            attention_id,
            false,
            "the phone disconnected before pairing finished",
        )
        .await
    }

    // =========================== SECRET REQUESTS (METADATA ONLY) ===========================

    pub async fn create_secret_request(
        &self,
        thread_id: &str,
        agent_id: &str,
        label: &str,
        reason: &str,
        expires_at: Option<DateTime<Utc>>,
    ) -> DbResult<SecretRequest> {
        if label.trim().is_empty() || reason.trim().is_empty() {
            return Err(DbError::InvalidInput(
                "secret request label and reason must not be empty".to_string(),
            ));
        }
        let now = Utc::now();
        let id = format!("srq_{}", Uuid::new_v4().simple());
        let scope = serde_json::json!({
            "thread_id": thread_id,
            "agent_id": agent_id,
            "label": label,
        });
        sqlx::query(
            r#"
            INSERT INTO secret_requests (
                id, thread_id, requester_agent_id, label, reason, delivery, scope_json,
                status, expires_at, created_at
            ) VALUES (?, ?, ?, ?, ?, 'private_card', ?, 'PENDING', ?, ?)
            "#,
        )
        .bind(&id)
        .bind(thread_id)
        .bind(agent_id)
        .bind(label)
        .bind(reason)
        .bind(serde_json::to_string(&scope)?)
        .bind(expires_at.map(|value| value.to_rfc3339()))
        .bind(now.to_rfc3339())
        .execute(self.pool())
        .await?;
        self.get_secret_request(&id).await
    }

    pub async fn attach_secret_request_attention(
        &self,
        request_id: &str,
        attention_item_id: &str,
    ) -> DbResult<SecretRequest> {
        sqlx::query("UPDATE secret_requests SET attention_item_id = ? WHERE id = ?")
            .bind(attention_item_id)
            .bind(request_id)
            .execute(self.pool())
            .await?;
        self.get_secret_request(request_id).await
    }

    pub async fn get_secret_request(&self, request_id: &str) -> DbResult<SecretRequest> {
        let row = sqlx::query("SELECT * FROM secret_requests WHERE id = ?")
            .bind(request_id)
            .fetch_optional(self.pool())
            .await?
            .ok_or_else(|| DbError::NotFound(format!("secret request {request_id}")))?;
        row_to_secret_request(row)
    }

    pub async fn list_secret_requests(
        &self,
        thread_id: Option<&str>,
    ) -> DbResult<Vec<SecretRequest>> {
        let rows = match thread_id {
            Some(thread_id) => {
                sqlx::query(
                    "SELECT * FROM secret_requests WHERE thread_id = ? ORDER BY created_at DESC LIMIT 200",
                )
                .bind(thread_id)
                .fetch_all(self.pool())
                .await?
            }
            None => {
                sqlx::query("SELECT * FROM secret_requests ORDER BY created_at DESC LIMIT 200")
                    .fetch_all(self.pool())
                    .await?
            }
        };
        rows.into_iter().map(row_to_secret_request).collect()
    }

    /// Fulfill exactly once. The opaque vault handle is the only value accepted here;
    /// plaintext is confined to opensui-vault memory/ciphertext and never enters SQLite.
    pub async fn fulfill_secret_request(
        &self,
        request_id: &str,
        secret_ref: &str,
    ) -> DbResult<SecretRequest> {
        let now = Utc::now().to_rfc3339();
        let row = sqlx::query(
            r#"
            UPDATE secret_requests
            SET status = 'FULFILLED', secret_ref = ?, resolved_at = ?
            WHERE id = ? AND status = 'PENDING'
              AND (expires_at IS NULL OR expires_at > ?)
            RETURNING *
            "#,
        )
        .bind(secret_ref)
        .bind(&now)
        .bind(request_id)
        .bind(&now)
        .fetch_optional(self.pool())
        .await?;
        if let Some(row) = row {
            return row_to_secret_request(row);
        }
        let existing = self.get_secret_request(request_id).await?;
        if existing.status == opensui_protocol::SecretRequestStatus::Pending
            && existing
                .expires_at
                .map(|expires| expires <= Utc::now())
                .unwrap_or(false)
        {
            return Err(DbError::InvalidInput(format!(
                "secret request {request_id} has expired"
            )));
        }
        Err(DbError::Conflict(format!(
            "secret request {request_id} is already {}",
            existing.status.as_str()
        )))
    }

    pub async fn cancel_secret_request(&self, request_id: &str) -> DbResult<SecretRequest> {
        let now = Utc::now().to_rfc3339();
        let row = sqlx::query(
            r#"
            UPDATE secret_requests
            SET status = 'CANCELLED', resolved_at = ?
            WHERE id = ? AND status = 'PENDING'
            RETURNING *
            "#,
        )
        .bind(&now)
        .bind(request_id)
        .fetch_optional(self.pool())
        .await?;
        if let Some(row) = row {
            return row_to_secret_request(row);
        }
        let existing = self.get_secret_request(request_id).await?;
        Err(DbError::Conflict(format!(
            "secret request {request_id} is already {}",
            existing.status.as_str()
        )))
    }

    // =========================== CHANNELS & TEAMMATE MESSAGES ===========================

    pub async fn create_channel(
        &self,
        name: &str,
        description: &str,
        lead_agent_id: &str,
        member_agent_ids: &[String],
        workspace_path: Option<&str>,
    ) -> DbResult<ChannelSummary> {
        if name.trim().is_empty() {
            return Err(DbError::InvalidInput(
                "channel name must not be empty".to_string(),
            ));
        }
        self.get_agent(lead_agent_id).await?;
        let now = Utc::now().to_rfc3339();
        let id = format!("chn_{}", Uuid::new_v4().simple());
        let mut members = member_agent_ids.to_vec();
        if !members.iter().any(|member| member == lead_agent_id) {
            members.push(lead_agent_id.to_string());
        }
        members.sort();
        members.dedup();
        for member in &members {
            self.get_agent(member).await?;
        }

        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query(
            r#"
            INSERT INTO channels (id, name, description, lead_agent_id, workspace_path, created_at, updated_at)
            VALUES (?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(name.trim())
        .bind(description)
        .bind(lead_agent_id)
        .bind(workspace_path)
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
        for member in &members {
            let role = if member == lead_agent_id {
                "lead"
            } else {
                "member"
            };
            sqlx::query(
                "INSERT INTO channel_members (channel_id, agent_id, role, joined_at) VALUES (?, ?, ?, ?)",
            )
            .bind(&id)
            .bind(member)
            .bind(role)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        self.get_channel_summary(&id).await
    }

    pub async fn get_channel(&self, channel_id: &str) -> DbResult<Channel> {
        let row = sqlx::query("SELECT * FROM channels WHERE id = ?")
            .bind(channel_id)
            .fetch_optional(self.pool())
            .await?
            .ok_or_else(|| DbError::NotFound(format!("channel {channel_id}")))?;
        row_to_channel(row)
    }

    pub async fn get_channel_summary(&self, channel_id: &str) -> DbResult<ChannelSummary> {
        let channel = self.get_channel(channel_id).await?;
        let rows = sqlx::query(
            "SELECT * FROM channel_members WHERE channel_id = ? ORDER BY joined_at ASC, agent_id ASC",
        )
        .bind(channel_id)
        .fetch_all(self.pool())
        .await?;
        let members = rows
            .into_iter()
            .map(row_to_channel_member)
            .collect::<DbResult<Vec<_>>>()?;
        Ok(ChannelSummary { channel, members })
    }

    pub async fn list_channels(&self) -> DbResult<Vec<ChannelSummary>> {
        let rows = sqlx::query("SELECT * FROM channels ORDER BY updated_at DESC, name ASC")
            .fetch_all(self.pool())
            .await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let channel = row_to_channel(row)?;
            out.push(self.get_channel_summary(&channel.id).await?);
        }
        Ok(out)
    }

    pub async fn is_channel_member(&self, channel_id: &str, agent_id: &str) -> DbResult<bool> {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM channel_members WHERE channel_id = ? AND agent_id = ?",
        )
        .bind(channel_id)
        .bind(agent_id)
        .fetch_one(self.pool())
        .await?;
        Ok(count > 0)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn insert_teammate_message(
        &self,
        channel_id: Option<&str>,
        from_agent_id: Option<&str>,
        to_agent_id: Option<&str>,
        thread_id: Option<&str>,
        body: &str,
        reply_to_id: Option<&str>,
        reply_required: bool,
        causation_id: Option<&str>,
        hop_count: u32,
        status: TeammateMessageStatus,
    ) -> DbResult<TeammateMessage> {
        if body.trim().is_empty() {
            return Err(DbError::InvalidInput(
                "teammate message body must not be empty".to_string(),
            ));
        }
        let now = Utc::now();
        let id = format!("tmm_{}", Uuid::new_v4().simple());
        sqlx::query(
            r#"
            INSERT INTO teammate_messages (
                id, channel_id, from_agent_id, to_agent_id, thread_id, body,
                reply_to_id, reply_required, causation_id, hop_count, status, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(channel_id)
        .bind(from_agent_id)
        .bind(to_agent_id)
        .bind(thread_id)
        .bind(body)
        .bind(reply_to_id)
        .bind(if reply_required { 1i64 } else { 0i64 })
        .bind(causation_id)
        .bind(hop_count as i64)
        .bind(status.as_str())
        .bind(now.to_rfc3339())
        .execute(self.pool())
        .await?;
        self.get_teammate_message(&id).await
    }

    pub async fn get_teammate_message(&self, message_id: &str) -> DbResult<TeammateMessage> {
        let row = sqlx::query("SELECT * FROM teammate_messages WHERE id = ?")
            .bind(message_id)
            .fetch_optional(self.pool())
            .await?
            .ok_or_else(|| DbError::NotFound(format!("teammate message {message_id}")))?;
        row_to_teammate_message(row)
    }

    pub async fn list_channel_messages(
        &self,
        channel_id: &str,
        limit: i64,
    ) -> DbResult<Vec<TeammateMessage>> {
        let rows = sqlx::query(
            r#"
            SELECT * FROM (
                SELECT rowid AS rid, * FROM teammate_messages WHERE channel_id = ?
                ORDER BY created_at DESC, rowid DESC LIMIT ?
            ) ORDER BY created_at ASC, rid ASC
            "#,
        )
        .bind(channel_id)
        .bind(limit.clamp(1, 500))
        .fetch_all(self.pool())
        .await?;
        rows.into_iter().map(row_to_teammate_message).collect()
    }

    pub async fn list_agent_teammate_mailbox(
        &self,
        agent_id: &str,
        limit: i64,
    ) -> DbResult<Vec<TeammateMessage>> {
        let rows = sqlx::query(
            r#"
            SELECT * FROM teammate_messages
            WHERE to_agent_id = ? OR from_agent_id = ?
            ORDER BY created_at DESC, rowid DESC
            LIMIT ?
            "#,
        )
        .bind(agent_id)
        .bind(agent_id)
        .bind(limit.clamp(1, 500))
        .fetch_all(self.pool())
        .await?;
        rows.into_iter().map(row_to_teammate_message).collect()
    }

    pub async fn update_teammate_message_status(
        &self,
        message_id: &str,
        status: TeammateMessageStatus,
    ) -> DbResult<TeammateMessage> {
        sqlx::query("UPDATE teammate_messages SET status = ? WHERE id = ?")
            .bind(status.as_str())
            .bind(message_id)
            .execute(self.pool())
            .await?;
        self.get_teammate_message(message_id).await
    }

    // =========================== HASH-CHAINED AUDIT LOG ===========================

    pub async fn latest_audit_hash(&self) -> DbResult<Option<String>> {
        let hash: Option<String> =
            sqlx::query_scalar("SELECT event_hash FROM audit_events ORDER BY seq DESC LIMIT 1")
                .fetch_optional(self.pool())
                .await?;
        Ok(hash)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn insert_audit_event(
        &self,
        actor_type: &str,
        actor_id: &str,
        action: &str,
        target_type: Option<&str>,
        target_id: Option<&str>,
        thread_id: Option<&str>,
        agent_id: Option<&str>,
        environment_id: &str,
        payload_json: &str,
        previous_hash: Option<&str>,
        event_hash: &str,
        created_at: DateTime<Utc>,
    ) -> DbResult<i64> {
        let res = sqlx::query(
            r#"
            INSERT INTO audit_events (
                actor_type, actor_id, action, target_type, target_id, thread_id, agent_id,
                environment_id, payload_json, previous_hash, event_hash, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(actor_type)
        .bind(actor_id)
        .bind(action)
        .bind(target_type)
        .bind(target_id)
        .bind(thread_id)
        .bind(agent_id)
        .bind(environment_id)
        .bind(payload_json)
        .bind(previous_hash)
        .bind(event_hash)
        .bind(created_at.to_rfc3339())
        .execute(self.pool())
        .await?;
        Ok(res.last_insert_rowid())
    }

    pub async fn list_audit_events(&self, limit: i64) -> DbResult<Vec<AuditEvent>> {
        let rows = sqlx::query("SELECT * FROM audit_events ORDER BY seq ASC LIMIT ?")
            .bind(limit)
            .fetch_all(self.pool())
            .await?;
        rows.into_iter().map(row_to_audit).collect()
    }
}

fn row_to_agent(row: sqlx::sqlite::SqliteRow) -> DbResult<Agent> {
    let droplet_s: String = row.try_get("droplet_config_json")?;
    let backup_s: String = row.try_get("backup_models_json")?;
    let del_s: String = row.try_get("delegation_policy_json")?;
    Ok(Agent {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        role_title: row.try_get("role_title")?,
        execution_role: ExecutionRole::from_db(&row.try_get::<String, _>("execution_role")?),
        workspace_path: row.try_get("workspace_path")?,
        standing_instructions: row.try_get("standing_instructions")?,
        status: AgentStatus::from_db(&row.try_get::<String, _>("status")?),
        droplet_config: serde_json::from_str(&droplet_s)?,
        primary_provider: row.try_get("primary_provider")?,
        primary_provider_instance_id: row.try_get("primary_provider_instance_id")?,
        target_environment_id: row.try_get("target_environment_id")?,
        primary_model: row.try_get("primary_model")?,
        reasoning_effort: row.try_get("reasoning_effort")?,
        backup_models: serde_json::from_str(&backup_s)?,
        delegation_policy: serde_json::from_str(&del_s).unwrap_or_default(),
        access_policy: AccessPolicy::from_db(&row.try_get::<String, _>("access_policy")?),
        busy_message_mode: BusyMessageMode::from_db(
            &row.try_get::<String, _>("busy_message_mode")?,
        ),
        handoff_token_cap: row.try_get::<i64, _>("handoff_token_cap")? as u32,
        auto_compact_threshold_pct: row.try_get::<i64, _>("auto_compact_threshold_pct")? as u8,
        hidden_at: parse_opt_dt(row.try_get("hidden_at")?)?,
        created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
        updated_at: parse_dt(&row.try_get::<String, _>("updated_at")?)?,
    })
}

fn row_to_thread(row: sqlx::sqlite::SqliteRow) -> DbResult<Thread> {
    Ok(Thread {
        id: row.try_get("id")?,
        agent_id: row.try_get("agent_id")?,
        project_id: row.try_get("project_id")?,
        parent_thread_id: row.try_get("parent_thread_id")?,
        relationship_to_parent: RelationshipToParent::from_db(
            &row.try_get::<String, _>("relationship_to_parent")?,
        ),
        title: row.try_get("title")?,
        work_state: WorkState::from_db(&row.try_get::<String, _>("work_state")?),
        runtime_instructions_profile: RuntimeInstructionsProfile::from_db(
            &row.try_get::<String, _>("runtime_instructions_profile")?,
        ),
        permission_ceiling: AccessPolicy::from_db(&row.try_get::<String, _>("permission_ceiling")?),
        sandbox_tier: SandboxTier::from_i64(row.try_get::<i64, _>("sandbox_tier")?)
            .unwrap_or(SandboxTier::Tier1OsSandbox),
        provider: row.try_get("provider")?,
        provider_instance_id: row.try_get("provider_instance_id")?,
        model: row.try_get("model")?,
        reasoning_effort: row.try_get("reasoning_effort")?,
        provider_session_id: row.try_get("provider_session_id")?,
        session_epoch: row.try_get::<i64, _>("session_epoch")? as u32,
        repo_path: row.try_get("repo_path")?,
        worktree_path: row.try_get("worktree_path")?,
        worktree_branch: row.try_get("worktree_branch")?,
        context_tokens_used: row.try_get::<i64, _>("context_tokens_used")? as u64,
        context_tokens_limit: row.try_get::<i64, _>("context_tokens_limit")? as u64,
        last_user_activity_at: parse_opt_dt(row.try_get("last_user_activity_at")?)?,
        last_turn_activity_at: parse_opt_dt(row.try_get("last_turn_activity_at")?)?,
        last_background_wakeup_at: parse_opt_dt(row.try_get("last_background_wakeup_at")?)?,
        rate_limit_reset_at: parse_opt_dt(row.try_get("rate_limit_reset_at")?)?,
        settled_at: parse_opt_dt(row.try_get("settled_at")?)?,
        pinned: row.try_get::<i64, _>("pinned")? != 0,
        snoozed_until: parse_opt_dt(row.try_get("snoozed_until")?)?,
        archived: row.try_get::<i64, _>("archived")? != 0,
        unread_count: row.try_get::<i64, _>("unread_count")? as u32,
        interaction_mode: InteractionMode::from_db(&row.try_get::<String, _>("interaction_mode")?),
        forked_from_thread_id: row.try_get("forked_from_thread_id")?,
        forked_from_message_id: row.try_get("forked_from_message_id")?,
        created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
        updated_at: parse_dt(&row.try_get::<String, _>("updated_at")?)?,
    })
}

fn row_to_message(row: sqlx::sqlite::SqliteRow) -> DbResult<ThreadMessage> {
    let meta_s: String = row.try_get("metadata_json")?;
    Ok(ThreadMessage {
        id: row.try_get("id")?,
        thread_id: row.try_get("thread_id")?,
        seq: row.try_get("seq")?,
        session_epoch: row.try_get::<i64, _>("session_epoch")? as u32,
        role: MessageRole::from_db(&row.try_get::<String, _>("role")?),
        created_by: CreatedBy::from_db(&row.try_get::<String, _>("created_by")?),
        content: row.try_get("content")?,
        metadata: serde_json::from_str(&meta_s)?,
        created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
    })
}

fn row_to_delegated_task(row: sqlx::sqlite::SqliteRow) -> DbResult<DelegatedTask> {
    let paths_s: String = row.try_get("target_paths_json")?;
    let schema_s: Option<String> = row.try_get("output_schema_json")?;
    let out_s: Option<String> = row.try_get("output_json")?;
    Ok(DelegatedTask {
        id: row.try_get("id")?,
        client_request_id: row.try_get("client_request_id")?,
        parent_thread_id: row.try_get("parent_thread_id")?,
        child_thread_id: row.try_get("child_thread_id")?,
        role: DelegationRole::from_db(&row.try_get::<String, _>("role")?),
        title: row.try_get("title")?,
        task_prompt: row.try_get("task_prompt")?,
        provider: row.try_get("provider")?,
        model: row.try_get("model")?,
        isolation: IsolationMode::from_db(&row.try_get::<String, _>("isolation")?),
        target_paths: serde_json::from_str(&paths_s)?,
        verify_command: row.try_get("verify_command")?,
        max_retries: row.try_get::<i64, _>("max_retries")? as u32,
        retry_count: row.try_get::<i64, _>("retry_count")? as u32,
        output_schema: schema_s.as_deref().map(serde_json::from_str).transpose()?,
        work_state: WorkState::from_db(&row.try_get::<String, _>("work_state")?),
        summary: row.try_get("summary")?,
        output_json: out_s.as_deref().map(serde_json::from_str).transpose()?,
        delivered_at: parse_opt_dt(row.try_get("delivered_at")?)?,
        target_environment_id: row.try_get("target_environment_id")?,
        remote_task_id: row.try_get("remote_task_id")?,
        remote_thread_id: row.try_get("remote_thread_id")?,
        origin_environment_id: row.try_get("origin_environment_id")?,
        origin_link_id: row.try_get("origin_link_id")?,
        created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
        updated_at: parse_dt(&row.try_get::<String, _>("updated_at")?)?,
    })
}

fn row_to_checkpoint(row: sqlx::sqlite::SqliteRow) -> DbResult<TurnCheckpoint> {
    let files_s: String = row.try_get("changed_files_json")?;
    let stat_s: String = row.try_get("diff_stat_json")?;
    let vp: Option<i64> = row.try_get("verify_passed")?;
    Ok(TurnCheckpoint {
        id: row.try_get("id")?,
        thread_id: row.try_get("thread_id")?,
        turn_seq: row.try_get("turn_seq")?,
        git_checkpoint_ref: row.try_get("git_checkpoint_ref")?,
        base_sha: row.try_get("base_sha")?,
        tree_sha: row.try_get("tree_sha")?,
        changed_files: serde_json::from_str(&files_s)?,
        diff_stat: serde_json::from_str(&stat_s)?,
        unified_diff: row.try_get("unified_diff")?,
        verify_passed: vp.map(|v| v != 0),
        created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
    })
}

fn row_to_work_step(row: sqlx::sqlite::SqliteRow) -> DbResult<WorkStep> {
    let det_s: String = row.try_get("details_json")?;
    Ok(WorkStep {
        id: row.try_get("id")?,
        thread_id: row.try_get("thread_id")?,
        seq: row.try_get("seq")?,
        kind: WorkStepKind::from_db(&row.try_get::<String, _>("kind")?),
        summary: row.try_get("summary")?,
        details: serde_json::from_str(&det_s)?,
        created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
    })
}

fn row_to_mailbox(row: sqlx::sqlite::SqliteRow) -> DbResult<MailboxMessage> {
    let meta_s: String = row.try_get("metadata_json")?;
    let fresh: i64 = row.try_get("fresh_context")?;
    Ok(MailboxMessage {
        id: row.try_get("id")?,
        thread_id: row.try_get("thread_id")?,
        coalesce_key: row.try_get("coalesce_key")?,
        mode: QueueMode::from_db(&row.try_get::<String, _>("mode")?),
        fresh_context: fresh != 0,
        created_by: CreatedBy::from_db(&row.try_get::<String, _>("created_by")?),
        payload_text: row.try_get("payload_text")?,
        metadata: serde_json::from_str(&meta_s)?,
        status: row.try_get("status")?,
        queue_position: row.try_get("queue_position")?,
        created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
        dispatched_at: parse_opt_dt(row.try_get("dispatched_at")?)?,
    })
}

fn row_to_browser_session(row: sqlx::sqlite::SqliteRow) -> DbResult<BrowserSession> {
    Ok(BrowserSession {
        session_id: row.try_get("session_id")?,
        csrf_token: row.try_get("csrf_token")?,
        created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
        expires_at: parse_dt(&row.try_get::<String, _>("expires_at")?)?,
        revoked_at: parse_opt_dt(row.try_get("revoked_at")?)?,
    })
}

fn row_to_notification_webhook(row: sqlx::sqlite::SqliteRow) -> DbResult<NotificationWebhook> {
    Ok(NotificationWebhook {
        id: row.try_get("id")?,
        kind: row.try_get("kind")?,
        label: row.try_get("label")?,
        url_secret_ref: row.try_get("url_secret_ref")?,
        enabled: row.try_get::<i64, _>("enabled")? != 0,
        created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
    })
}

fn row_to_ics_feed_token(row: sqlx::sqlite::SqliteRow) -> DbResult<IcsFeedToken> {
    Ok(IcsFeedToken {
        token: row.try_get("token")?,
        agent_id: row.try_get("agent_id")?,
        label: row.try_get("label")?,
        expires_at: parse_opt_dt(row.try_get("expires_at")?)?,
        revoked_at: parse_opt_dt(row.try_get("revoked_at")?)?,
        created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
    })
}

fn row_to_outbox(row: sqlx::sqlite::SqliteRow) -> DbResult<OutboxEffect> {
    let payload_s: String = row.try_get("payload_json")?;
    Ok(OutboxEffect {
        id: row.try_get("id")?,
        kind: OutboxKind::from_db(&row.try_get::<String, _>("kind")?),
        payload: serde_json::from_str(&payload_s)?,
        status: row.try_get("status")?,
        attempts: row.try_get::<i64, _>("attempts")? as u32,
        run_after: parse_dt(&row.try_get::<String, _>("run_after")?)?,
        last_error: row.try_get("last_error")?,
        idempotency_key: row.try_get("idempotency_key")?,
        created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
        updated_at: parse_dt(&row.try_get::<String, _>("updated_at")?)?,
    })
}

pub fn attention_item_from_row(row: sqlx::sqlite::SqliteRow) -> DbResult<AttentionItem> {
    row_to_attention(row)
}

fn row_to_attention(row: sqlx::sqlite::SqliteRow) -> DbResult<AttentionItem> {
    let opts_s: String = row.try_get("options_json")?;
    let res_s: Option<String> = row.try_get("resolution_payload")?;
    let context_s: Option<String> = row.try_get("context_json")?;
    Ok(AttentionItem {
        id: row.try_get("id")?,
        agent_id: row.try_get("agent_id")?,
        thread_id: row.try_get("thread_id")?,
        delegated_task_id: row.try_get("delegated_task_id")?,
        kind: AttentionKind::from_db(&row.try_get::<String, _>("kind")?),
        title: row.try_get("title")?,
        summary: row.try_get("summary")?,
        options: serde_json::from_str(&opts_s)?,
        context: context_s.as_deref().map(serde_json::from_str).transpose()?,
        resolved_at: parse_opt_dt(row.try_get("resolved_at")?)?,
        resolution_payload: res_s.as_deref().map(serde_json::from_str).transpose()?,
        created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
    })
}

fn row_to_secret_request(row: sqlx::sqlite::SqliteRow) -> DbResult<SecretRequest> {
    Ok(SecretRequest {
        id: row.try_get("id")?,
        thread_id: row.try_get("thread_id")?,
        agent_id: row.try_get("requester_agent_id")?,
        label: row.try_get("label")?,
        reason: row.try_get("reason")?,
        status: SecretRequestStatus::from_db(&row.try_get::<String, _>("status")?),
        secret_ref: row.try_get("secret_ref")?,
        attention_item_id: row.try_get("attention_item_id")?,
        created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
        resolved_at: parse_opt_dt(row.try_get("resolved_at")?)?,
        expires_at: parse_opt_dt(row.try_get("expires_at")?)?,
    })
}

fn row_to_channel(row: sqlx::sqlite::SqliteRow) -> DbResult<Channel> {
    Ok(Channel {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        description: row.try_get("description")?,
        lead_agent_id: row.try_get("lead_agent_id")?,
        workspace_path: row.try_get("workspace_path")?,
        created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
        updated_at: parse_dt(&row.try_get::<String, _>("updated_at")?)?,
    })
}

fn row_to_channel_member(row: sqlx::sqlite::SqliteRow) -> DbResult<ChannelMember> {
    Ok(ChannelMember {
        channel_id: row.try_get("channel_id")?,
        agent_id: row.try_get("agent_id")?,
        role: row.try_get("role")?,
        joined_at: parse_dt(&row.try_get::<String, _>("joined_at")?)?,
    })
}

fn row_to_teammate_message(row: sqlx::sqlite::SqliteRow) -> DbResult<TeammateMessage> {
    Ok(TeammateMessage {
        id: row.try_get("id")?,
        channel_id: row.try_get("channel_id")?,
        from_agent_id: row.try_get("from_agent_id")?,
        to_agent_id: row.try_get("to_agent_id")?,
        thread_id: row.try_get("thread_id")?,
        body: row.try_get("body")?,
        reply_to_id: row.try_get("reply_to_id")?,
        reply_required: row.try_get::<i64, _>("reply_required")? != 0,
        causation_id: row.try_get("causation_id")?,
        hop_count: row.try_get::<i64, _>("hop_count")? as u32,
        status: TeammateMessageStatus::from_db(&row.try_get::<String, _>("status")?),
        created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
    })
}

fn escape_like_pattern(input: &str) -> String {
    input
        .replace('!', "!!")
        .replace('%', "!%")
        .replace('_', "!_")
}

fn row_to_audit(row: sqlx::sqlite::SqliteRow) -> DbResult<AuditEvent> {
    let payload_s: String = row.try_get("payload_json")?;
    Ok(AuditEvent {
        seq: row.try_get("seq")?,
        actor_type: row.try_get("actor_type")?,
        actor_id: row.try_get("actor_id")?,
        action: row.try_get("action")?,
        target_type: row.try_get("target_type")?,
        target_id: row.try_get("target_id")?,
        thread_id: row.try_get("thread_id")?,
        agent_id: row.try_get("agent_id")?,
        environment_id: row.try_get("environment_id")?,
        payload: serde_json::from_str(&payload_s)?,
        previous_hash: row.try_get("previous_hash")?,
        event_hash: row.try_get("event_hash")?,
        created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn create_test_agent(db: &Database) -> Agent {
        db.create_agent(CreateAgentRequest {
            name: "Mizu Test".into(),
            role_title: "Test Orchestrator".into(),
            execution_role: ExecutionRole::Orchestrator,
            workspace_path: "/tmp/mizu-test".into(),
            standing_instructions: "Be careful".into(),
            droplet_config: SuiDropletConfig::default(),
            primary_provider: "mock".into(),
            primary_provider_instance_id: None,
            primary_model: "mock-model".into(),
            reasoning_effort: "high".into(),
            backup_models: vec![],
            delegation_policy: DelegationPolicy::default(),
            access_policy: AccessPolicy::AskFirst,
            busy_message_mode: BusyMessageMode::Queue,
            handoff_token_cap: 16_000,
            auto_compact_threshold_pct: 75,
            target_environment_id: None,
        })
        .await
        .expect("test agent is created")
    }

    #[tokio::test]
    async fn sqlite_core_repos_and_mailbox_coalescing_work() {
        let db = Database::connect_in_memory().await.unwrap();
        let agent = db
            .create_agent(CreateAgentRequest {
                name: "Mizu".into(),
                role_title: "Principal Orchestrator".into(),
                execution_role: ExecutionRole::Orchestrator,
                workspace_path: "/tmp/mizu".into(),
                standing_instructions: "Be concise".into(),
                droplet_config: SuiDropletConfig::default(),
                primary_provider: "claude-code".into(),
                primary_provider_instance_id: None,
                primary_model: "claude-opus-5-5".into(),
                reasoning_effort: "high".into(),
                backup_models: vec![],
                delegation_policy: DelegationPolicy::default(),
                access_policy: AccessPolicy::AutonomousPr,
                busy_message_mode: BusyMessageMode::Queue,
                handoff_token_cap: 16_000,
                auto_compact_threshold_pct: 75,
                target_environment_id: None,
            })
            .await
            .unwrap();

        let thread = db
            .create_thread(
                &agent.id,
                None,
                RelationshipToParent::Root,
                "Main",
                RuntimeInstructionsProfile::Orchestrator,
                AccessPolicy::AutonomousPr,
                "claude-code",
                "claude-opus-5-5",
                "high",
                None,
                None,
                None,
            )
            .await
            .unwrap();

        // Coalesce duplicate pending routine wakes under the same coalesce_key.
        let m1 = db
            .enqueue_mailbox(
                &thread.id,
                Some("mission:sync-ios"),
                QueueMode::Queue,
                true,
                CreatedBy::Routine,
                "sync tick 1",
                serde_json::json!({}),
            )
            .await
            .unwrap();
        let m2 = db
            .enqueue_mailbox(
                &thread.id,
                Some("mission:sync-ios"),
                QueueMode::Queue,
                true,
                CreatedBy::Routine,
                "sync tick 2",
                serde_json::json!({}),
            )
            .await
            .unwrap();
        assert_eq!(m1.id, m2.id);
        assert_eq!(m2.payload_text, "sync tick 2");

        let popped = db.pop_next_mailbox(&thread.id).await.unwrap().unwrap();
        assert_eq!(popped.payload_text, "sync tick 2");
        assert!(db.pop_next_mailbox(&thread.id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn agent_archive_restore_and_filtered_listing_are_explicit() {
        let db = Database::connect_in_memory().await.unwrap();
        let agent = create_test_agent(&db).await;
        assert_eq!(db.list_agents().await.unwrap().len(), 1);
        assert_eq!(db.list_agents_filtered(true).await.unwrap().len(), 1);

        let archived = db.archive_agent(&agent.id, Utc::now()).await.unwrap();
        assert!(archived.hidden_at.is_some());
        assert!(db.list_agents().await.unwrap().is_empty());
        assert_eq!(db.list_agents_filtered(true).await.unwrap().len(), 1);

        let restored = db.restore_agent(&agent.id, Utc::now()).await.unwrap();
        assert!(restored.hidden_at.is_none());
        assert_eq!(db.list_agents().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn update_agent_full_supports_daily_driver_fields_and_null_instance_clear() {
        let db = Database::connect_in_memory().await.unwrap();
        let agent = create_test_agent(&db).await;
        let backup = ModelTarget {
            provider: "codex".into(),
            model: "gpt-test".into(),
            reasoning_effort: "medium".into(),
        };
        let delegation = DelegationPolicy {
            max_concurrent_children: 2,
            ..DelegationPolicy::default()
        };
        let patched = db
            .update_agent_full(
                &agent.id,
                UpdateAgentRequest {
                    name: Some("Renamed".into()),
                    role_title: Some("Daily Driver".into()),
                    workspace_path: Some("/tmp/daily-driver".into()),
                    standing_instructions: Some("Prefer safe verification".into()),
                    primary_provider: Some("devin".into()),
                    primary_provider_instance_id: Some(Some("pinst_primary".into())),
                    primary_model: Some("swe-2-1-medium".into()),
                    reasoning_effort: Some("max".into()),
                    backup_models: Some(vec![backup.clone()]),
                    delegation_policy: Some(delegation.clone()),
                    access_policy: Some(AccessPolicy::WorkspaceOnly),
                    busy_message_mode: Some(BusyMessageMode::Steer),
                    droplet_config: None,
                    handoff_token_cap: Some(24_000),
                    auto_compact_threshold_pct: Some(80),
                    target_environment_id: None,
                },
            )
            .await
            .unwrap();

        assert_eq!(patched.name, "Renamed");
        assert_eq!(patched.role_title, "Daily Driver");
        assert_eq!(patched.workspace_path, "/tmp/daily-driver");
        assert_eq!(patched.standing_instructions, "Prefer safe verification");
        assert_eq!(patched.primary_provider, "devin");
        assert_eq!(
            patched.primary_provider_instance_id.as_deref(),
            Some("pinst_primary")
        );
        assert_eq!(patched.primary_model, "swe-2-1-medium");
        assert_eq!(patched.reasoning_effort, "max");
        assert_eq!(patched.backup_models, vec![backup]);
        assert_eq!(patched.delegation_policy.max_concurrent_children, 2);
        assert_eq!(patched.access_policy, AccessPolicy::WorkspaceOnly);
        assert_eq!(patched.busy_message_mode, BusyMessageMode::Steer);
        assert_eq!(patched.handoff_token_cap, 24_000);
        assert_eq!(patched.auto_compact_threshold_pct, 80);

        let cleared = db
            .update_agent_full(
                &agent.id,
                UpdateAgentRequest {
                    primary_provider_instance_id: Some(None),
                    ..UpdateAgentRequest::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(cleared.primary_provider_instance_id, None);
        assert_eq!(cleared.primary_provider, "devin");
    }

    #[tokio::test]
    async fn update_thread_execution_updates_target_and_reset_bumps_epoch_atomically() {
        let db = Database::connect_in_memory().await.unwrap();
        let agent = create_test_agent(&db).await;
        let thread = db
            .create_thread(
                &agent.id,
                None,
                RelationshipToParent::Root,
                "Execution target",
                RuntimeInstructionsProfile::Worker,
                AccessPolicy::AskFirst,
                "claude-code",
                "claude-sonnet-5-5",
                "high",
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let resumed = db
            .update_thread_session(
                &thread.id,
                "claude-code",
                "claude-sonnet-5-5",
                Some("native-session-1"),
                false,
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            resumed.provider_session_id.as_deref(),
            Some("native-session-1")
        );
        let epoch_before = resumed.session_epoch;

        let switched = db
            .update_thread_execution(
                &thread.id,
                "devin",
                Some("pinst_devin"),
                "swe-2-1-medium",
                "max",
                false,
                Utc::now(),
            )
            .await
            .unwrap();
        assert_eq!(switched.provider, "devin");
        assert_eq!(
            switched.provider_instance_id.as_deref(),
            Some("pinst_devin")
        );
        assert_eq!(switched.model, "swe-2-1-medium");
        assert_eq!(switched.reasoning_effort, "max");
        assert_eq!(switched.provider_session_id, None);
        assert_eq!(
            switched.session_epoch,
            epoch_before + 1,
            "changing provider must force a session reset even when reset_session=false"
        );

        let reset = db
            .update_thread_execution(
                &thread.id,
                "codex",
                None,
                "gpt-test",
                "medium",
                true,
                Utc::now(),
            )
            .await
            .unwrap();
        assert_eq!(reset.provider, "codex");
        assert_eq!(reset.provider_instance_id, None);
        assert_eq!(reset.provider_session_id, None);
        assert_eq!(reset.session_epoch, epoch_before + 2);
    }

    #[tokio::test]
    async fn update_thread_execution_preserves_session_for_model_only_change() {
        let db = Database::connect_in_memory().await.unwrap();
        let agent = create_test_agent(&db).await;
        let thread = db
            .create_thread(
                &agent.id,
                None,
                RelationshipToParent::Root,
                "Model-only target edit",
                RuntimeInstructionsProfile::Worker,
                AccessPolicy::AskFirst,
                "devin",
                "swe-2-1-medium",
                "max",
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let thread = db
            .update_thread_execution(
                &thread.id,
                "devin",
                Some("pinst_devin"),
                "swe-2-1-medium",
                "max",
                false,
                Utc::now(),
            )
            .await
            .unwrap();
        let resumed = db
            .update_thread_session(
                &thread.id,
                "devin",
                "swe-2-1-medium",
                Some("devin-native-session"),
                false,
                None,
            )
            .await
            .unwrap();
        let epoch_before = resumed.session_epoch;
        let edited = db
            .update_thread_execution(
                &thread.id,
                "devin",
                Some("pinst_devin"),
                "swe-2-1-medium-202511",
                "high",
                false,
                Utc::now(),
            )
            .await
            .unwrap();
        assert_eq!(edited.model, "swe-2-1-medium-202511");
        assert_eq!(
            edited.provider_session_id.as_deref(),
            Some("devin-native-session")
        );
        assert_eq!(edited.session_epoch, epoch_before);

        let instance_changed = db
            .update_thread_execution(
                &thread.id,
                "devin",
                Some("pinst_devin_work"),
                "swe-2-1-medium-202511",
                "high",
                false,
                Utc::now(),
            )
            .await
            .unwrap();
        assert_eq!(instance_changed.provider_session_id, None);
        assert_eq!(instance_changed.session_epoch, epoch_before + 1);
    }

    #[tokio::test]
    async fn browser_sessions_validate_revoke_and_purge_without_daemon_token_cookies() {
        let db = Database::connect_in_memory().await.unwrap();
        let expires = Utc::now() + chrono::Duration::hours(2);
        let session = db.create_browser_session(expires).await.unwrap();
        assert!(session.session_id.starts_with("bss_"));
        assert!(session.csrf_token.starts_with("csrf_"));
        assert!(session.csrf_token.len() > 40);

        let validated = db
            .validate_browser_session(&session.session_id)
            .await
            .unwrap()
            .expect("fresh session is active");
        assert_eq!(validated.csrf_token, session.csrf_token);

        assert!(db
            .revoke_browser_session(&session.session_id)
            .await
            .unwrap());
        assert!(!db
            .revoke_browser_session(&session.session_id)
            .await
            .unwrap());
        assert!(db
            .validate_browser_session(&session.session_id)
            .await
            .unwrap()
            .is_none());

        let expired_at = (Utc::now() - chrono::Duration::hours(1)).to_rfc3339();
        sqlx::query(
            "INSERT INTO browser_sessions (session_id, csrf_token, created_at, expires_at) VALUES ('bss-expired-test', 'csrf-expired', ?, ?)",
        )
        .bind(&expired_at)
        .bind(&expired_at)
        .execute(db.pool())
        .await
        .unwrap();
        assert_eq!(db.purge_expired_browser_sessions().await.unwrap(), 1);
        assert!(db
            .validate_browser_session("bss-expired-test")
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn browser_session_extension_is_active_only_and_revoke_all_counts_rows() {
        let db = Database::connect_in_memory().await.unwrap();
        let active = db
            .create_browser_session(Utc::now() + chrono::Duration::hours(2))
            .await
            .unwrap();
        let new_expiry = Utc::now() + chrono::Duration::days(30);
        let extended = db
            .extend_browser_session(&active.session_id, new_expiry)
            .await
            .unwrap()
            .expect("active session extends");
        assert!(extended.expires_at > active.expires_at);

        let revoked = db
            .create_browser_session(Utc::now() + chrono::Duration::hours(2))
            .await
            .unwrap();
        assert!(db
            .revoke_browser_session(&revoked.session_id)
            .await
            .unwrap());
        assert!(db
            .extend_browser_session(&revoked.session_id, Utc::now() + chrono::Duration::days(30))
            .await
            .unwrap()
            .is_none());

        let expired_id = "bss-expired-extension-test";
        let expired_at = (Utc::now() - chrono::Duration::minutes(1)).to_rfc3339();
        sqlx::query(
            "INSERT INTO browser_sessions (session_id, csrf_token, created_at, expires_at) VALUES (?, 'csrf-expired-extension', ?, ?)",
        )
        .bind(expired_id)
        .bind(&expired_at)
        .bind(&expired_at)
        .execute(db.pool())
        .await
        .unwrap();
        assert!(db
            .extend_browser_session(expired_id, Utc::now() + chrono::Duration::days(30))
            .await
            .unwrap()
            .is_none());

        // active + the expired unrevoked row transition; the already-revoked row does not.
        assert_eq!(db.revoke_all_browser_sessions().await.unwrap(), 2);
        assert_eq!(db.revoke_all_browser_sessions().await.unwrap(), 0);
        assert!(db
            .validate_browser_session(&active.session_id)
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn notification_webhook_upsert_list_and_delete_use_secret_references() {
        let db = Database::connect_in_memory().await.unwrap();
        let first = db
            .upsert_notification_webhook(
                "webhook-main",
                "slack",
                "Operations",
                "vault://notification/slack-operations",
                true,
            )
            .await
            .unwrap();
        assert!(first.enabled);
        assert!(!first.url_secret_ref.starts_with("https://"));

        let updated = db
            .upsert_notification_webhook(
                "webhook-main",
                "discord",
                "Operations",
                "vault://notification/discord-operations",
                false,
            )
            .await
            .unwrap();
        assert_eq!(updated.kind, "discord");
        assert_eq!(updated.created_at, first.created_at);
        assert!(db
            .list_enabled_notification_webhooks()
            .await
            .unwrap()
            .is_empty());

        db.upsert_notification_webhook(
            "webhook-main",
            "discord",
            "Operations",
            "vault://notification/discord-operations",
            true,
        )
        .await
        .unwrap();
        let enabled = db.list_enabled_notification_webhooks().await.unwrap();
        assert_eq!(enabled.len(), 1);
        assert!(db
            .delete_notification_webhook("webhook-main")
            .await
            .unwrap());
        assert!(!db
            .delete_notification_webhook("webhook-main")
            .await
            .unwrap());
    }

    #[tokio::test]
    async fn ics_feed_tokens_mint_validate_expire_and_revoke() {
        let db = Database::connect_in_memory().await.unwrap();
        let agent = create_test_agent(&db).await;
        let token = db.mint_ics_feed_token(&agent.id, None, None).await.unwrap();
        assert!(token.token.starts_with("ics_"));
        assert_eq!(token.label, "default");
        assert_eq!(
            db.validate_ics_feed_token(&token.token)
                .await
                .unwrap()
                .map(|row| row.agent_id),
            Some(agent.id.clone())
        );

        assert!(db.revoke_ics_feed_token(&token.token).await.unwrap());
        assert!(db
            .validate_ics_feed_token(&token.token)
            .await
            .unwrap()
            .is_none());

        let expiring = db
            .mint_ics_feed_token(
                &agent.id,
                Some("mobile"),
                Some(Utc::now() + chrono::Duration::minutes(5)),
            )
            .await
            .unwrap();
        sqlx::query("UPDATE ics_feed_tokens SET expires_at = ? WHERE token = ?")
            .bind((Utc::now() - chrono::Duration::minutes(1)).to_rfc3339())
            .bind(&expiring.token)
            .execute(db.pool())
            .await
            .unwrap();
        assert!(db
            .validate_ics_feed_token(&expiring.token)
            .await
            .unwrap()
            .is_none());

        assert!(matches!(
            db.mint_ics_feed_token(
                &agent.id,
                None,
                Some(Utc::now() - chrono::Duration::minutes(1)),
            )
            .await,
            Err(DbError::InvalidInput(_))
        ));
    }

    #[tokio::test]
    async fn causally_blocked_wake_stays_pending_until_earlier_wake_finishes() {
        let db = Database::connect_in_memory().await.unwrap();
        let parent = "thr_causal_parent";
        let earlier = db
            .enqueue_outbox(
                OutboxKind::WakeParent,
                serde_json::json!({
                    "thread_id": parent,
                    "parent_thread_id": parent,
                    "created_by": "subagent_wakeup",
                    "prompt": "original completion",
                }),
                None,
            )
            .await
            .unwrap();
        let later = db
            .enqueue_outbox(
                OutboxKind::WakeParent,
                serde_json::json!({
                    "thread_id": parent,
                    "parent_thread_id": parent,
                    "created_by": "subagent_wakeup",
                    "prompt": "later follow-up",
                }),
                None,
            )
            .await
            .unwrap();

        let claimed = db.claim_due_outbox(16).await.unwrap();
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].id, earlier.id);
        let (status, attempts): (String, i64) =
            sqlx::query_as("SELECT status, attempts FROM outbox_effects WHERE id = ?")
                .bind(&later.id)
                .fetch_one(db.pool())
                .await
                .unwrap();
        assert_eq!(status, "PENDING");
        assert_eq!(attempts, 0);

        db.finish_outbox_claim(&claimed[0], None, None)
            .await
            .unwrap();
        let claimed = db.claim_due_outbox(16).await.unwrap();
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].id, later.id);
        assert_eq!(claimed[0].status, "RUNNING");
    }

    #[tokio::test]
    async fn blocked_wakes_do_not_consume_claim_batch() {
        let db = Database::connect_in_memory().await.unwrap();
        let parent = "thr_starved_parent";
        let earlier_run = (Utc::now() - chrono::Duration::seconds(60)).to_rfc3339();
        let later_run = (Utc::now() - chrono::Duration::seconds(30)).to_rfc3339();
        let first = db
            .enqueue_outbox(
                OutboxKind::WakeParent,
                serde_json::json!({
                    "thread_id": parent,
                    "parent_thread_id": parent,
                    "created_by": "subagent_wakeup",
                    "prompt": "original completion",
                }),
                None,
            )
            .await
            .unwrap();
        // The backed-off completion wake becomes due slightly later than a crowd of
        // causally blocked successors. Selection must still find it; otherwise every
        // batch fills with blocked rows and the predecessor starves forever.
        sqlx::query("UPDATE outbox_effects SET run_after = ? WHERE id = ?")
            .bind(&later_run)
            .bind(&first.id)
            .execute(db.pool())
            .await
            .unwrap();
        let mut blocked_ids = Vec::new();
        for index in 0..18 {
            let row = db
                .enqueue_outbox(
                    OutboxKind::WakeParent,
                    serde_json::json!({
                        "thread_id": parent,
                        "parent_thread_id": parent,
                        "created_by": "subagent_wakeup",
                        "prompt": format!("blocked follow-up {index}"),
                    }),
                    None,
                )
                .await
                .unwrap();
            sqlx::query("UPDATE outbox_effects SET run_after = ? WHERE id = ?")
                .bind(&earlier_run)
                .bind(&row.id)
                .execute(db.pool())
                .await
                .unwrap();
            blocked_ids.push(row.id);
        }
        let unrelated = db
            .enqueue_outbox(
                OutboxKind::SendNotify,
                serde_json::json!({"message": "unrelated work"}),
                None,
            )
            .await
            .unwrap();

        let claimed = db.claim_due_outbox(4).await.unwrap();
        let claimed_ids: Vec<_> = claimed.iter().map(|effect| effect.id.as_str()).collect();
        assert!(
            claimed_ids.contains(&first.id.as_str()),
            "the causal predecessor must be claimable despite a crowd of blocked rows"
        );
        assert!(
            claimed_ids.contains(&unrelated.id.as_str()),
            "blocked rows must not crowd out unrelated effects"
        );
        for blocked in &blocked_ids {
            assert!(!claimed_ids.contains(&blocked.as_str()));
        }

        db.finish_outbox_claim(
            claimed.iter().find(|effect| effect.id == first.id).unwrap(),
            None,
            None,
        )
        .await
        .unwrap();
        let claimed = db.claim_due_outbox(16).await.unwrap();
        assert!(
            claimed.iter().any(|effect| effect.id == blocked_ids[0]),
            "the first successor becomes claimable once the predecessor finishes"
        );
        assert!(
            !claimed.iter().any(|effect| effect.id == blocked_ids[1]),
            "the second successor is still causally blocked behind the first"
        );
    }

    #[tokio::test]
    async fn causal_wake_selection_uses_active_parent_index() {
        let db = Database::connect_in_memory().await.unwrap();
        let index_exists: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_outbox_active_wake_parent'",
        )
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(
            index_exists, 1,
            "migration 0026 must create the partial index"
        );

        let plan: Vec<(i64, i64, i64, String)> = sqlx::query_as(
            "EXPLAIN QUERY PLAN
             SELECT * FROM outbox_effects AS candidate
             WHERE status = 'PENDING' AND run_after <= '2999-01-01T00:00:00Z'
               AND (kind <> 'WAKE_PARENT' OR NOT EXISTS (
                   SELECT 1 FROM outbox_effects AS earlier
                   WHERE earlier.kind = 'WAKE_PARENT'
                     AND earlier.status IN ('PENDING','RUNNING')
                     AND COALESCE(json_extract(earlier.payload_json,'$.parent_thread_id'), json_extract(earlier.payload_json,'$.thread_id'))
                       = COALESCE(json_extract(candidate.payload_json,'$.parent_thread_id'), json_extract(candidate.payload_json,'$.thread_id'))
                     AND earlier.rowid < candidate.rowid
               ))
             ORDER BY run_after ASC, rowid ASC
             LIMIT 16",
        )
        .fetch_all(db.pool())
        .await
        .unwrap();
        let detail = plan
            .iter()
            .map(|row| row.3.as_str())
            .collect::<Vec<_>>()
            .join(
                "
",
            );
        assert!(
            detail.contains("idx_outbox_active_wake_parent"),
            "the correlated causal scan must use the partial expression index, plan was:
{detail}"
        );

        // At scale the predecessor must remain selectable behind a crowd of blocked
        // successors; the index keeps the claim query bounded inside the write lock.
        let parent = "thr_index_scale";
        let first = db
            .enqueue_outbox(
                OutboxKind::WakeParent,
                serde_json::json!({
                    "thread_id": parent,
                    "parent_thread_id": parent,
                    "created_by": "subagent_wakeup",
                    "prompt": "original completion",
                }),
                None,
            )
            .await
            .unwrap();
        for index in 0..2000 {
            db.enqueue_outbox(
                OutboxKind::WakeParent,
                serde_json::json!({
                    "thread_id": parent,
                    "parent_thread_id": parent,
                    "created_by": "subagent_wakeup",
                    "prompt": format!("blocked successor {index}"),
                }),
                None,
            )
            .await
            .unwrap();
        }
        let started = std::time::Instant::now();
        let claimed = db.claim_due_outbox(16).await.unwrap();
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].id, first.id);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "causal claim over 2000 blocked rows stayed bounded"
        );
    }

    #[tokio::test]
    async fn idempotent_outbox_insert_returns_existing_effect_without_duplication() {
        let db = Database::connect_in_memory().await.unwrap();
        let first = db
            .enqueue_outbox_idempotent(
                OutboxKind::SendNotify,
                serde_json::json!({"attempt": 1}),
                None,
                "mission:mission-1:notify",
            )
            .await
            .unwrap();
        let replay = db
            .enqueue_outbox_idempotent(
                OutboxKind::SendNotify,
                serde_json::json!({"attempt": 2}),
                None,
                "mission:mission-1:notify",
            )
            .await
            .unwrap();

        assert_eq!(replay.id, first.id);
        assert_eq!(replay.payload, serde_json::json!({"attempt": 1}));
        assert_eq!(
            replay.idempotency_key.as_deref(),
            Some("mission:mission-1:notify")
        );
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM outbox_effects WHERE idempotency_key = 'mission:mission-1:notify'",
        )
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(count, 1);

        db.enqueue_outbox(OutboxKind::SendNotify, serde_json::json!({}), None)
            .await
            .unwrap();
        db.enqueue_outbox(OutboxKind::SendNotify, serde_json::json!({}), None)
            .await
            .unwrap();
        let null_key_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM outbox_effects WHERE idempotency_key IS NULL")
                .fetch_one(db.pool())
                .await
                .unwrap();
        assert_eq!(null_key_count, 2);

        assert!(matches!(
            db.enqueue_outbox_idempotent(
                OutboxKind::SendNotify,
                serde_json::json!({}),
                None,
                "  ",
            )
            .await,
            Err(DbError::InvalidInput(_))
        ));
    }
    #[tokio::test]
    async fn attention_context_round_trips_and_double_resolve_cannot_succeed_twice() {
        let db = Database::connect_in_memory().await.unwrap();
        let agent = create_test_agent(&db).await;
        let context = serde_json::json!({
            "type":"device_pairing",
            "device_id":"dev_context",
            "device_label":"Pocket Phone",
            "platform":"android",
            "requested_scopes":["task-delegate"],
            "sas":"AAAA-BBBB-CCCC"
        });
        let item = db
            .create_attention_item_with_context(
                &agent.id,
                None,
                None,
                AttentionKind::DevicePairing,
                "Approve remote device pairing",
                "Remote device `Pocket Phone` (dev_context) requests scopes task-delegate. Compare SAS `AAAA-BBBB-CCCC` on both devices before approving.",
                &["Approve pairing".into(), "Reject pairing".into()],
                Some(context.clone()),
            )
            .await
            .unwrap();
        assert_eq!(item.kind, AttentionKind::DevicePairing);
        let persisted = db.get_attention_item(&item.id).await.unwrap();
        let persisted_context = persisted.context.clone().unwrap();
        assert_eq!(persisted_context["device_id"], "dev_context");
        assert_eq!(persisted_context["sas"], "AAAA-BBBB-CCCC");
        let expires =
            DateTime::parse_from_rfc3339(persisted_context["expires_at"].as_str().unwrap())
                .unwrap()
                .with_timezone(&Utc);
        assert_eq!(
            expires,
            persisted.created_at + chrono::Duration::seconds(90)
        );

        let (first, second) = tokio::join!(
            db.resolve_attention_item(&item.id, serde_json::json!({"choice":"Approve pairing"})),
            db.resolve_attention_item(&item.id, serde_json::json!({"choice":"Approve pairing"})),
        );
        let err = match (first, second) {
            (Err(err), Ok(_)) | (Ok(_), Err(err)) => err,
            other => panic!("exactly one concurrent resolve may succeed: {other:?}"),
        };
        assert!(err.to_string().contains("already resolved"));

        let near = Utc::now() + chrono::Duration::seconds(20);
        let mut near_context = context.clone();
        near_context["expires_at"] = serde_json::json!(near.to_rfc3339());
        let near_item = db
            .create_attention_item_with_context(
                &agent.id,
                None,
                None,
                AttentionKind::DevicePairing,
                "Approve remote device pairing",
                "summary",
                &["Approve pairing".into(), "Reject pairing".into()],
                Some(near_context),
            )
            .await
            .unwrap();
        let stored_near = db.get_attention_item(&near_item.id).await.unwrap();
        let stored_deadline = DateTime::parse_from_rfc3339(
            stored_near.context.as_ref().unwrap()["expires_at"]
                .as_str()
                .unwrap(),
        )
        .unwrap()
        .with_timezone(&Utc);
        assert_eq!(stored_deadline, near);
        assert!(db
            .resolve_device_pairing_attention_item(
                &near_item.id,
                serde_json::json!({"choice":"Approve pairing"})
            )
            .await
            .is_ok());

        let mut expired_context = context;
        expired_context["expires_at"] =
            serde_json::json!((Utc::now() - chrono::Duration::seconds(1)).to_rfc3339());
        let expired_item = db
            .create_attention_item_with_context(
                &agent.id,
                None,
                None,
                AttentionKind::DevicePairing,
                "Approve remote device pairing",
                "summary",
                &["Approve pairing".into(), "Reject pairing".into()],
                Some(expired_context),
            )
            .await
            .unwrap();
        assert!(db
            .resolve_device_pairing_attention_item(
                &expired_item.id,
                serde_json::json!({"choice":"Approve pairing"})
            )
            .await
            .is_err());
    }

    async fn create_pairing_approval_item(
        db: &Database,
        agent_id: &str,
        session_id: &str,
    ) -> AttentionItem {
        db.create_attention_item_with_context(
            agent_id,
            None,
            None,
            AttentionKind::DevicePairing,
            "Approve remote device pairing",
            "summary",
            &["Approve pairing".into(), "Reject pairing".into()],
            Some(serde_json::json!({
                "type":"device_pairing",
                "pairing_session_id":session_id,
                "device_id":"dev_context",
                "device_label":"Pocket Phone",
                "platform":"android",
                "requested_scopes":["task-delegate"],
                "sas":"AAAA-BBBB-CCCC",
                "expires_at":(Utc::now() + chrono::Duration::seconds(90)).to_rfc3339(),
            })),
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn second_device_pairing_approval_is_conflict_and_first_claim_returns_sibling_snapshot() {
        let db = Database::connect_in_memory().await.unwrap();
        let agent = create_test_agent(&db).await;
        let first = create_pairing_approval_item(&db, &agent.id, "sess_atomic").await;
        let second = create_pairing_approval_item(&db, &agent.id, "sess_atomic").await;

        let (claimed, siblings) = db
            .resolve_device_pairing_attention_item(
                &first.id,
                serde_json::json!({"choice":"Approve pairing"}),
            )
            .await
            .unwrap();
        assert_eq!(claimed.id, first.id);
        assert_eq!(siblings.len(), 1);
        assert_eq!(siblings[0].id, second.id);
        let sibling_payload = siblings[0].resolution_payload.as_ref().unwrap();
        assert_eq!(sibling_payload["sibling"], true);
        assert_eq!(sibling_payload["cause"], "paired_elsewhere");
        assert!(db
            .resolve_device_pairing_attention_item(
                &second.id,
                serde_json::json!({"choice":"Approve pairing"})
            )
            .await
            .is_err());
    }

    #[tokio::test]
    async fn concurrent_sibling_closure_returns_each_transitioned_row_exactly_once() {
        let db = Database::connect_in_memory().await.unwrap();
        let agent = create_test_agent(&db).await;
        let causal = create_pairing_approval_item(&db, &agent.id, "sess_close").await;
        let sibling = create_pairing_approval_item(&db, &agent.id, "sess_close").await;
        let (a, b) = tokio::join!(
            db.resolve_open_device_pairing_siblings("sess_close", Some(&causal.id), serde_json::json!({"sibling":true,"approved":false,"reason":"paired_elsewhere","cause":"paired_elsewhere"})),
            db.resolve_open_device_pairing_siblings("sess_close", Some(&causal.id), serde_json::json!({"sibling":true,"approved":false,"reason":"paired_elsewhere","cause":"paired_elsewhere"})),
        );
        let a = a.unwrap();
        let b = b.unwrap();
        let mut ids = a
            .iter()
            .chain(&b)
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>();
        ids.sort();
        ids.dedup();
        assert_eq!(ids, vec![sibling.id.as_str()]);
        assert_eq!(a.len() + b.len(), 1);
        assert!(db
            .resolve_open_device_pairing_siblings("sess_close", Some(&causal.id), serde_json::json!({"sibling":true,"approved":false,"reason":"paired_elsewhere","cause":"paired_elsewhere"}))
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn terminal_pairing_outcome_lookup_prefers_causal_enrollment_for_recovery() {
        let db = Database::connect_in_memory().await.unwrap();
        let agent = create_test_agent(&db).await;
        let causal = create_pairing_approval_item(&db, &agent.id, "sess_recover").await;
        let sibling = create_pairing_approval_item(&db, &agent.id, "sess_recover").await;
        let (causal, siblings) = db
            .resolve_device_pairing_attention_item(
                &causal.id,
                serde_json::json!({"choice":"Approve pairing"}),
            )
            .await
            .unwrap();
        assert_eq!(siblings[0].id, sibling.id);
        let enrolled = db
            .commit_device_pairing_enrollment_outcome(
                &causal.id,
                true,
                "device enrollment committed",
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            enrolled.resolution_payload.as_ref().unwrap()["enrolled"],
            true
        );
        let recovered = db
            .get_device_pairing_terminal_outcome("sess_recover")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(recovered.id, causal.id);
        assert_eq!(
            recovered.resolution_payload.as_ref().unwrap()["enrolled"],
            true
        );
    }
}
