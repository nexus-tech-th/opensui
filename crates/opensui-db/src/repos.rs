use chrono::{DateTime, Utc};
use opensui_protocol::*;
use sqlx::Row;
use uuid::Uuid;

use crate::error::{DbError, DbResult};
use crate::pool::Database;

fn parse_dt(s: &str) -> DbResult<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .map(|d| d.with_timezone(&Utc))
        .map_err(|_| DbError::InvalidTimestamp(s.to_string()))
}

fn parse_opt_dt(s: Option<String>) -> DbResult<Option<DateTime<Utc>>> {
    match s {
        Some(v) => Ok(Some(parse_dt(&v)?)),
        None => Ok(None),
    }
}

impl Database {
    // =========================== AGENTS ===========================

    pub async fn create_agent(&self, req: CreateAgentRequest) -> DbResult<Agent> {
        let now = Utc::now();
        let id = format!("agt_{}", Uuid::new_v4().simple());
        let droplet_json = serde_json::to_string(&req.droplet_config)?;
        let backup_json = serde_json::to_string(&req.backup_models)?;
        let delegation_json = serde_json::to_string(&req.delegation_policy)?;
        let now_s = now.to_rfc3339();

        sqlx::query(
            r#"
            INSERT INTO agents (
                id, name, role_title, execution_role, workspace_path, standing_instructions,
                status, droplet_config_json, primary_provider, primary_model, reasoning_effort,
                backup_models_json, delegation_policy_json, access_policy, busy_message_mode,
                handoff_token_cap, auto_compact_threshold_pct, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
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
        let rows =
            sqlx::query("SELECT * FROM agents WHERE hidden_at IS NULL ORDER BY created_at ASC")
                .fetch_all(self.pool())
                .await?;
        rows.into_iter().map(row_to_agent).collect()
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

        sqlx::query(
            r#"
            INSERT INTO threads (
                id, agent_id, parent_thread_id, relationship_to_parent, title, work_state,
                runtime_instructions_profile, permission_ceiling, provider, model, reasoning_effort,
                repo_path, worktree_path, worktree_branch, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, 'idle', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(agent_id)
        .bind(parent_thread_id)
        .bind(relationship.as_str())
        .bind(title)
        .bind(profile.as_str())
        .bind(permission_ceiling.as_str())
        .bind(provider)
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

    pub async fn update_thread_session(
        &self,
        thread_id: &str,
        provider: &str,
        model: &str,
        provider_session_id: Option<&str>,
        bump_epoch: bool,
        tokens_used: Option<u64>,
    ) -> DbResult<Thread> {
        let now = Utc::now().to_rfc3339();
        let current = self.get_thread(thread_id).await?;
        let next_epoch = if bump_epoch {
            current.session_epoch + 1
        } else {
            current.session_epoch
        };
        let next_tokens = tokens_used.unwrap_or(current.context_tokens_used);

        sqlx::query(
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
        .bind(next_epoch as i64)
        .bind(next_tokens as i64)
        .bind(&now)
        .bind(&now)
        .bind(thread_id)
        .execute(self.pool())
        .await?;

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

    // =========================== MESSAGES ===========================

    pub async fn append_message(
        &self,
        thread_id: &str,
        role: MessageRole,
        created_by: CreatedBy,
        content: &str,
        metadata: serde_json::Value,
    ) -> DbResult<ThreadMessage> {
        let thread = self.get_thread(thread_id).await?;
        let turn_lock = self.turn_lock(thread_id);
        let _turn_guard = turn_lock.lock().await;
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let next_seq: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM thread_messages WHERE thread_id = ?",
        )
        .bind(thread_id)
        .fetch_one(&mut *tx)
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
        .bind(thread.session_epoch as i64)
        .bind(role.as_str())
        .bind(created_by.as_str())
        .bind(content)
        .bind(&meta_s)
        .bind(&now_s)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        if created_by == CreatedBy::User {
            self.touch_user_activity(thread_id).await?;
        } else if created_by == CreatedBy::SubagentWakeup || created_by == CreatedBy::Routine {
            self.touch_background_wakeup(thread_id).await?;
        }

        Ok(ThreadMessage {
            id,
            thread_id: thread_id.to_string(),
            seq: next_seq,
            session_epoch: thread.session_epoch,
            role,
            created_by,
            content: content.to_string(),
            metadata,
            created_at: now,
        })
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
    ) -> DbResult<DelegatedTask> {
        if let Some(cid) = client_request_id {
            if let Some(existing) = self
                .find_delegated_task_by_request_id(parent_thread_id, cid)
                .await?
            {
                return Ok(existing);
            }
        }
        let now = Utc::now().to_rfc3339();
        let id = format!("tsk_{}", Uuid::new_v4().simple());
        let paths_json = serde_json::to_string(target_paths)?;
        let schema_json = output_schema.map(serde_json::to_string).transpose()?;

        sqlx::query(
            r#"
            INSERT INTO delegated_tasks (
                id, client_request_id, parent_thread_id, child_thread_id, role, title,
                task_prompt, provider, model, isolation, target_paths_json, verify_command, max_retries,
                retry_count, output_schema_json, work_state, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, 'working', ?, ?)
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
        .execute(self.pool())
        .await?;

        self.get_delegated_task(&id).await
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

    pub async fn update_delegated_task_result(
        &self,
        task_id: &str,
        work_state: WorkState,
        summary: Option<&str>,
        output_json: Option<&serde_json::Value>,
        retry_count: Option<u32>,
    ) -> DbResult<DelegatedTask> {
        let current = self.get_delegated_task(task_id).await?;
        let now = Utc::now().to_rfc3339();
        let next_summary = summary.map(str::to_string).or(current.summary);
        let next_output = match output_json {
            Some(v) => Some(serde_json::to_string(v)?),
            None => current
                .output_json
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
        };
        let next_retries = retry_count.unwrap_or(current.retry_count);

        sqlx::query(
            r#"
            UPDATE delegated_tasks
            SET work_state = ?, summary = ?, output_json = ?, retry_count = ?, updated_at = ?
            WHERE id = ?
            "#,
        )
        .bind(work_state.as_str())
        .bind(next_summary)
        .bind(next_output)
        .bind(next_retries as i64)
        .bind(&now)
        .bind(task_id)
        .execute(self.pool())
        .await?;

        self.get_delegated_task(task_id).await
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
        let next_seq: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM work_steps WHERE thread_id = ?",
        )
        .bind(thread_id)
        .fetch_one(self.pool())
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
        .execute(self.pool())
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
        sqlx::query(
            r#"
            INSERT INTO mailbox_messages (
                id, thread_id, coalesce_key, mode, fresh_context, created_by,
                payload_text, metadata_json, status, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'PENDING', ?)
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
        .bind(&now_s)
        .execute(self.pool())
        .await?;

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
                ORDER BY created_at ASC, rowid ASC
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
        .execute(self.pool())
        .await?;

        if result.rows_affected() == 0 {
            let row = sqlx::query("SELECT * FROM outbox_effects WHERE idempotency_key = ?")
                .bind(idempotency_key)
                .fetch_one(self.pool())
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

    pub async fn claim_due_outbox(&self, limit: i64) -> DbResult<Vec<OutboxEffect>> {
        let now = Utc::now().to_rfc3339();
        // Claim selection and RUNNING transition are one immediate transaction. Competing
        // workers can therefore never select the same effect and mark it running twice.
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let rows = sqlx::query(
            r#"
            SELECT * FROM outbox_effects
            WHERE status = 'PENDING' AND run_after <= ?
            ORDER BY run_after ASC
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
            sqlx::query(
                "UPDATE outbox_effects SET status = 'RUNNING', attempts = attempts + 1, updated_at = ? WHERE id = ? AND status = 'PENDING'",
            )
            .bind(&now)
            .bind(&eff.id)
            .execute(&mut *tx)
            .await?;
            effects.push(eff);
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

    pub async fn complete_outbox(&self, id: &str) -> DbResult<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query("UPDATE outbox_effects SET status = 'DONE', updated_at = ? WHERE id = ?")
            .bind(&now)
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    pub async fn fail_outbox(
        &self,
        id: &str,
        err: &str,
        retry_at: Option<DateTime<Utc>>,
    ) -> DbResult<()> {
        let now = Utc::now().to_rfc3339();
        let (status, run_after) = match retry_at {
            Some(dt) => ("PENDING", dt.to_rfc3339()),
            None => ("FAILED", now.clone()),
        };
        sqlx::query(
            "UPDATE outbox_effects SET status = ?, run_after = ?, last_error = ?, updated_at = ? WHERE id = ?",
        )
        .bind(status)
        .bind(&run_after)
        .bind(err)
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

        sqlx::query(
            r#"
            INSERT INTO notification_webhooks (id, kind, label, url_secret_ref, enabled, created_at)
            VALUES (?, ?, ?, ?, ?, ?)
            ON CONFLICT(id) DO UPDATE SET
                kind = excluded.kind,
                label = excluded.label,
                url_secret_ref = excluded.url_secret_ref,
                enabled = excluded.enabled
            "#,
        )
        .bind(id)
        .bind(kind)
        .bind(label)
        .bind(url_secret_ref)
        .bind(if enabled { 1i64 } else { 0i64 })
        .bind(Utc::now().to_rfc3339())
        .execute(self.pool())
        .await?;

        let row = sqlx::query("SELECT * FROM notification_webhooks WHERE id = ?")
            .bind(id)
            .fetch_one(self.pool())
            .await?;
        row_to_notification_webhook(row)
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
        let now = Utc::now();
        let id = format!("att_{}", Uuid::new_v4().simple());
        let opts_json = serde_json::to_string(options)?;

        sqlx::query(
            r#"
            INSERT INTO attention_items (
                id, agent_id, thread_id, delegated_task_id, kind, title, summary, options_json, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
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
        .bind(now.to_rfc3339())
        .execute(self.pool())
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
            resolved_at: None,
            resolution_payload: None,
            created_at: now,
        })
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
    pub async fn resolve_attention_item(
        &self,
        attention_id: &str,
        resolution: serde_json::Value,
    ) -> DbResult<AttentionItem> {
        let existing = self.get_attention_item(attention_id).await?;
        if existing.resolved_at.is_some() {
            return Err(DbError::InvalidTimestamp(format!(
                "attention item {attention_id} is already resolved"
            )));
        }
        let now = Utc::now().to_rfc3339();
        let res_s = serde_json::to_string(&resolution)?;
        sqlx::query(
            "UPDATE attention_items SET resolved_at = ?, resolution_payload = ? WHERE id = ? AND resolved_at IS NULL",
        )
        .bind(&now)
        .bind(&res_s)
        .bind(attention_id)
        .execute(self.pool())
        .await?;
        self.get_attention_item(attention_id).await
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

fn row_to_attention(row: sqlx::sqlite::SqliteRow) -> DbResult<AttentionItem> {
    let opts_s: String = row.try_get("options_json")?;
    let res_s: Option<String> = row.try_get("resolution_payload")?;
    Ok(AttentionItem {
        id: row.try_get("id")?,
        agent_id: row.try_get("agent_id")?,
        thread_id: row.try_get("thread_id")?,
        delegated_task_id: row.try_get("delegated_task_id")?,
        kind: AttentionKind::from_db(&row.try_get::<String, _>("kind")?),
        title: row.try_get("title")?,
        summary: row.try_get("summary")?,
        options: serde_json::from_str(&opts_s)?,
        resolved_at: parse_opt_dt(row.try_get("resolved_at")?)?,
        resolution_payload: res_s.as_deref().map(serde_json::from_str).transpose()?,
        created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
    })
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
            primary_model: "mock-model".into(),
            reasoning_effort: "high".into(),
            backup_models: vec![],
            delegation_policy: DelegationPolicy::default(),
            access_policy: AccessPolicy::AskFirst,
            busy_message_mode: BusyMessageMode::Queue,
            handoff_token_cap: 16_000,
            auto_compact_threshold_pct: 75,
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
                primary_model: "claude-opus-5-5".into(),
                reasoning_effort: "high".into(),
                backup_models: vec![],
                delegation_policy: DelegationPolicy::default(),
                access_policy: AccessPolicy::AutonomousPr,
                busy_message_mode: BusyMessageMode::Queue,
                handoff_token_cap: 16_000,
                auto_compact_threshold_pct: 75,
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
}
