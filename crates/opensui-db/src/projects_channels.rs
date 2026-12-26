use chrono::{DateTime, SecondsFormat, Utc};
use opensui_protocol::*;
use sqlx::Row;
use uuid::Uuid;

use crate::error::{DbError, DbResult};
use crate::pool::Database;
use crate::repos::{parse_dt, parse_opt_dt};

fn fmt_dt(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::Nanos, true)
}

fn require_nonempty(value: &str, field: &str) -> DbResult<()> {
    if value.trim().is_empty() {
        return Err(DbError::InvalidInput(format!("{field} must not be empty")));
    }
    Ok(())
}

fn json_string_vec(value: &[String]) -> DbResult<String> {
    Ok(serde_json::to_string(value)?)
}

fn parse_string_vec(raw: String) -> DbResult<Vec<String>> {
    Ok(serde_json::from_str(&raw)?)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpsertExternalChatGroupInput {
    pub platform: String,
    pub external_group_id: String,
    pub chat_type: String,
    pub title: Option<String>,
    pub default_project_id: Option<String>,
    pub multi_project: bool,
    pub retention_days: u32,
}

/// Database-owned PATCH input for external group metadata and ACL replacement. Nested
/// options are intentional patch semantics: outer `None` leaves the nullable value untouched,
/// while `Some(None)` writes SQL NULL.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct UpdateExternalChatGroupInput {
    pub title: Option<String>,
    pub default_project_id: Option<Option<String>>,
    pub multi_project: Option<bool>,
    pub retention_days: Option<u32>,
    pub allowed_agent_ids: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewExternalChatMessage {
    pub group_id: String,
    pub external_message_id: String,
    pub sender_external_id: Option<String>,
    pub sender_display_name: Option<String>,
    pub sender_agent_id: Option<String>,
    pub message_type: String,
    pub content_text: Option<String>,
    pub quoted_message_id: Option<String>,
    pub quote_token: Option<String>,
    pub mentions: Vec<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPendingChannelAction {
    pub platform: String,
    pub channel_id: Option<String>,
    pub group_id: Option<String>,
    pub external_chat_id: Option<String>,
    pub agent_id: Option<String>,
    pub requester_external_id: String,
    pub kind: String,
    pub task_prompt: String,
    pub candidate_project_ids: Vec<String>,
    pub attention_item_id: Option<String>,
    pub quote_token: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
}

/// Input for creating a project-bound durable thread and its lineage event in one
/// immediate SQLite transaction. The thread is a root thread; `repo_path` is written
/// directly with `project_id` rather than patched in a later, non-atomic UPDATE.
#[derive(Debug, Clone)]
pub struct NewProjectBoundThreadTx {
    pub agent_id: String,
    pub project_id: String,
    pub title: String,
    pub runtime_instructions_profile: RuntimeInstructionsProfile,
    pub permission_ceiling: AccessPolicy,
    pub provider: String,
    pub model: String,
    pub reasoning_effort: String,
    pub repo_path: Option<String>,
    pub lineage_event_type: String,
    pub lineage_event_payload: serde_json::Value,
}

/// Input for the Needs You row created atomically with a pending channel action.
#[derive(Debug, Clone)]
pub struct NewAttentionItemTx {
    pub agent_id: String,
    pub thread_id: Option<String>,
    pub delegated_task_id: Option<String>,
    pub kind: AttentionKind,
    pub title: String,
    pub summary: String,
    pub options: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct PendingChannelActionWithAttention {
    pub attention: AttentionItem,
    pub action: PendingChannelActionRecord,
}

#[derive(Debug, Clone)]
pub struct ResolvedPendingChannelActionTx {
    pub action: PendingChannelActionRecord,
    pub thread: Option<Thread>,
}

#[derive(Debug, Clone)]
pub enum ResolvePendingChannelActionTxOutcome {
    Resolved(Box<ResolvedPendingChannelActionTx>),
    AlreadyResolved(Box<PendingChannelActionRecord>),
}

impl Database {
    // =========================== PROJECTS ===========================

    pub async fn create_project(&self, req: CreateProjectRequest) -> DbResult<ProjectRecord> {
        require_nonempty(&req.slug, "project slug")?;
        require_nonempty(&req.name, "project name")?;
        require_nonempty(&req.default_branch, "project default branch")?;
        let now = fmt_dt(Utc::now());
        let id = format!("prj_{}", Uuid::new_v4().simple());
        sqlx::query(
            r#"
            INSERT INTO projects (
                id, slug, name, description, repo_path, default_branch, aliases_json,
                tags_json, default_access_policy, start_confirmation_mode, archived,
                created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(req.slug.trim())
        .bind(req.name.trim())
        .bind(&req.description)
        .bind(&req.repo_path)
        .bind(req.default_branch.trim())
        .bind(json_string_vec(&req.aliases)?)
        .bind(json_string_vec(&req.tags)?)
        .bind(req.default_access_policy.as_str())
        .bind(req.start_confirmation_mode.as_str())
        .bind(&now)
        .bind(&now)
        .execute(self.pool())
        .await?;
        self.get_project(&id).await
    }

    pub async fn get_project(&self, project_id: &str) -> DbResult<ProjectRecord> {
        let row = sqlx::query("SELECT * FROM projects WHERE id = ?")
            .bind(project_id)
            .fetch_optional(self.pool())
            .await?
            .ok_or_else(|| DbError::NotFound(format!("project {project_id}")))?;
        row_to_project(row)
    }

    pub async fn get_project_by_slug(&self, slug: &str) -> DbResult<Option<ProjectRecord>> {
        let row = sqlx::query("SELECT * FROM projects WHERE slug = ?")
            .bind(slug)
            .fetch_optional(self.pool())
            .await?;
        row.map(row_to_project).transpose()
    }

    /// List active (non-archived) projects in stable slug order.
    pub async fn list_projects(&self) -> DbResult<Vec<ProjectRecord>> {
        let rows = sqlx::query(
            "SELECT * FROM projects WHERE archived = 0 ORDER BY slug ASC, created_at ASC",
        )
        .fetch_all(self.pool())
        .await?;
        rows.into_iter().map(row_to_project).collect()
    }

    pub async fn list_projects_including_archived(&self) -> DbResult<Vec<ProjectRecord>> {
        let rows =
            sqlx::query("SELECT * FROM projects ORDER BY archived ASC, slug ASC, created_at ASC")
                .fetch_all(self.pool())
                .await?;
        rows.into_iter().map(row_to_project).collect()
    }

    pub async fn update_project(
        &self,
        project_id: &str,
        req: UpdateProjectRequest,
    ) -> DbResult<ProjectRecord> {
        if req
            .repo_path
            .as_deref()
            .is_some_and(|path| path.trim().is_empty())
        {
            return Err(DbError::InvalidInput(
                "project repo_path must not be empty".into(),
            ));
        }
        let current = self.get_project(project_id).await?;
        let slug = req.slug.unwrap_or(current.slug);
        let name = req.name.unwrap_or(current.name);
        let description = req.description.unwrap_or(current.description);
        let repo_path = req.repo_path.or(current.repo_path);
        let default_branch = req.default_branch.unwrap_or(current.default_branch);
        let aliases = req.aliases.unwrap_or(current.aliases);
        let tags = req.tags.unwrap_or(current.tags);
        let access = req
            .default_access_policy
            .unwrap_or(current.default_access_policy);
        let mode = req
            .start_confirmation_mode
            .unwrap_or(current.start_confirmation_mode);
        let archived = req.archived.unwrap_or(current.archived);
        require_nonempty(&slug, "project slug")?;
        require_nonempty(&name, "project name")?;
        require_nonempty(&default_branch, "project default branch")?;

        sqlx::query(
            r#"
            UPDATE projects
            SET slug = ?, name = ?, description = ?, repo_path = ?, default_branch = ?,
                aliases_json = ?, tags_json = ?, default_access_policy = ?,
                start_confirmation_mode = ?, archived = ?, updated_at = ?
            WHERE id = ?
            "#,
        )
        .bind(slug.trim())
        .bind(name.trim())
        .bind(description)
        .bind(repo_path)
        .bind(default_branch.trim())
        .bind(json_string_vec(&aliases)?)
        .bind(json_string_vec(&tags)?)
        .bind(access.as_str())
        .bind(mode.as_str())
        .bind(if archived { 1i64 } else { 0i64 })
        .bind(fmt_dt(Utc::now()))
        .bind(project_id)
        .execute(self.pool())
        .await?;
        self.get_project(project_id).await
    }

    pub async fn delete_project(&self, project_id: &str) -> DbResult<bool> {
        let result = sqlx::query("DELETE FROM projects WHERE id = ?")
            .bind(project_id)
            .execute(self.pool())
            .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn list_project_agents(
        &self,
        project_id: &str,
    ) -> DbResult<Vec<ProjectAgentAssignment>> {
        let rows = sqlx::query(
            r#"
            SELECT * FROM project_agents
            WHERE project_id = ?
            ORDER BY is_primary DESC, created_at ASC, agent_id ASC
            "#,
        )
        .bind(project_id)
        .fetch_all(self.pool())
        .await?;
        rows.into_iter().map(row_to_project_agent).collect()
    }

    /// Atomically replace a project's agent assignment set. At most one assignment may
    /// be primary; existing rows are removed and recreated inside one immediate transaction.
    pub async fn set_project_agents(
        &self,
        project_id: &str,
        assignments: &[ProjectAgentAssignmentInput],
    ) -> DbResult<Vec<ProjectAgentAssignment>> {
        self.get_project(project_id).await?;
        let mut unique = assignments.to_vec();
        unique.sort_by(|a, b| a.agent_id.cmp(&b.agent_id));
        unique.dedup_by(|a, b| a.agent_id == b.agent_id);
        if unique.len() != assignments.len() {
            return Err(DbError::InvalidInput(
                "project agent assignments contain duplicate agent_id values".into(),
            ));
        }
        if unique
            .iter()
            .filter(|assignment| assignment.is_primary)
            .count()
            > 1
        {
            return Err(DbError::InvalidInput(
                "project agent assignments contain multiple primary agents".into(),
            ));
        }
        for assignment in &unique {
            require_nonempty(&assignment.agent_id, "project agent id")?;
            require_nonempty(&assignment.role_in_project, "project agent role")?;
            self.get_agent(&assignment.agent_id).await?;
        }

        let now = fmt_dt(Utc::now());
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query("DELETE FROM project_agents WHERE project_id = ?")
            .bind(project_id)
            .execute(&mut *tx)
            .await?;
        for assignment in &unique {
            sqlx::query(
                r#"
                INSERT INTO project_agents (
                    project_id, agent_id, role_in_project, is_primary, created_at
                ) VALUES (?, ?, ?, ?, ?)
                "#,
            )
            .bind(project_id)
            .bind(&assignment.agent_id)
            .bind(assignment.role_in_project.trim())
            .bind(if assignment.is_primary { 1i64 } else { 0i64 })
            .bind(&now)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        self.list_project_agents(project_id).await
    }

    /// Atomically add one agent to a project team or update that agent's role. The
    /// transaction itself is the concurrency boundary: concurrent single-agent upserts
    /// must merge rather than replacing each other's roster entries.
    pub async fn upsert_project_agent(
        &self,
        project_id: &str,
        agent_id: &str,
        req: UpsertProjectAgentRequest,
    ) -> DbResult<Vec<ProjectAgentAssignment>> {
        require_nonempty(agent_id, "project agent id")?;
        let supplied_role = req
            .role_in_project
            .as_deref()
            .map(str::trim)
            .map(str::to_string);
        if let Some(role) = supplied_role.as_deref() {
            require_nonempty(role, "project agent role")?;
        }
        let make_primary_if_none = req.make_primary_if_none.unwrap_or(false);

        let now = fmt_dt(Utc::now());
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let project_exists: Option<String> =
            sqlx::query_scalar("SELECT id FROM projects WHERE id = ?")
                .bind(project_id)
                .fetch_optional(&mut *tx)
                .await?;
        if project_exists.is_none() {
            return Err(DbError::NotFound(format!("project {project_id}")));
        }
        let agent_exists: Option<String> = sqlx::query_scalar("SELECT id FROM agents WHERE id = ?")
            .bind(agent_id)
            .fetch_optional(&mut *tx)
            .await?;
        if agent_exists.is_none() {
            return Err(DbError::NotFound(format!("agent {agent_id}")));
        }

        let existing = sqlx::query(
            "SELECT role_in_project, is_primary FROM project_agents WHERE project_id = ? AND agent_id = ?",
        )
        .bind(project_id)
        .bind(agent_id)
        .fetch_optional(&mut *tx)
        .await?;
        let existing_role = existing
            .as_ref()
            .map(|row| row.get::<String, _>("role_in_project"));
        let existing_primary = existing.as_ref().map(|row| row.get::<i64, _>("is_primary"));
        let other_primary_count: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*) FROM project_agents
            WHERE project_id = ? AND agent_id <> ? AND is_primary != 0
            "#,
        )
        .bind(project_id)
        .bind(agent_id)
        .fetch_one(&mut *tx)
        .await?;

        let mut primary = match req.is_primary {
            Some(true) => {
                sqlx::query(
                    r#"
                    UPDATE project_agents
                    SET is_primary = 0
                    WHERE project_id = ? AND agent_id <> ? AND is_primary != 0
                    "#,
                )
                .bind(project_id)
                .bind(agent_id)
                .execute(&mut *tx)
                .await?;
                true
            }
            Some(false) => false,
            None => existing_primary.is_some_and(|value| value != 0),
        };
        if !primary && make_primary_if_none && other_primary_count == 0 {
            primary = true;
        }
        let role = supplied_role
            .or(existing_role)
            .unwrap_or_else(|| "member".to_string());

        if existing.is_some() {
            sqlx::query(
                r#"
                UPDATE project_agents
                SET role_in_project = ?, is_primary = ?
                WHERE project_id = ? AND agent_id = ?
                "#,
            )
            .bind(&role)
            .bind(if primary { 1i64 } else { 0i64 })
            .bind(project_id)
            .bind(agent_id)
            .execute(&mut *tx)
            .await?;
        } else {
            sqlx::query(
                r#"
                INSERT INTO project_agents (
                    project_id, agent_id, role_in_project, is_primary, created_at
                ) VALUES (?, ?, ?, ?, ?)
                "#,
            )
            .bind(project_id)
            .bind(agent_id)
            .bind(&role)
            .bind(if primary { 1i64 } else { 0i64 })
            .bind(&now)
            .execute(&mut *tx)
            .await?;
        }

        let rows = sqlx::query(
            r#"
            SELECT * FROM project_agents
            WHERE project_id = ?
            ORDER BY is_primary DESC, created_at ASC, agent_id ASC
            "#,
        )
        .bind(project_id)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        rows.into_iter().map(row_to_project_agent).collect()
    }

    pub async fn remove_project_agent(&self, project_id: &str, agent_id: &str) -> DbResult<bool> {
        let result =
            sqlx::query("DELETE FROM project_agents WHERE project_id = ? AND agent_id = ?")
                .bind(project_id)
                .bind(agent_id)
                .execute(self.pool())
                .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn list_projects_for_agent(&self, agent_id: &str) -> DbResult<Vec<ProjectRecord>> {
        let rows = sqlx::query(
            r#"
            SELECT p.* FROM projects p
            JOIN project_agents pa ON pa.project_id = p.id
            WHERE pa.agent_id = ? AND p.archived = 0
            ORDER BY p.slug ASC, p.created_at ASC
            "#,
        )
        .bind(agent_id)
        .fetch_all(self.pool())
        .await?;
        rows.into_iter().map(row_to_project).collect()
    }

    pub async fn count_threads_for_project(&self, project_id: &str) -> DbResult<u64> {
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM threads WHERE project_id = ?")
            .bind(project_id)
            .fetch_one(self.pool())
            .await?;
        Ok(count as u64)
    }

    pub async fn count_groups_for_project(&self, project_id: &str) -> DbResult<u64> {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM external_chat_groups WHERE default_project_id = ?",
        )
        .bind(project_id)
        .fetch_one(self.pool())
        .await?;
        Ok(count as u64)
    }

    pub async fn get_project_summary(&self, project_id: &str) -> DbResult<ProjectSummary> {
        let project = self.get_project(project_id).await?;
        let agents = self.list_project_agents(project_id).await?;
        let thread_count = self.count_threads_for_project(project_id).await?;
        let external_group_count = self.count_groups_for_project(project_id).await?;
        Ok(ProjectSummary {
            project,
            agents,
            thread_count,
            external_group_count,
        })
    }

    pub async fn list_project_summaries(&self) -> DbResult<Vec<ProjectSummary>> {
        let projects = self.list_projects().await?;
        let mut out = Vec::with_capacity(projects.len());
        for project in projects {
            out.push(self.get_project_summary(&project.id).await?);
        }
        Ok(out)
    }

    // =========================== LINE CHANNEL METADATA ===========================

    /// Create LINE channel metadata. Secret fields in `CreateLineChannelRequest` are
    /// deliberately not read or bound here; vault persistence is owned by another layer.
    pub async fn create_line_channel(
        &self,
        req: CreateLineChannelRequest,
    ) -> DbResult<LineChannelRecord> {
        require_nonempty(&req.name, "LINE channel name")?;
        if let Some(agent_id) = &req.agent_id {
            self.get_agent(agent_id).await?;
        }
        let now = fmt_dt(Utc::now());
        let id = format!("lch_{}", Uuid::new_v4().simple());
        sqlx::query(
            r#"
            INSERT INTO line_channels (
                id, name, routing_mode, agent_id, bot_user_id, bot_display_name,
                mention_aliases_json, owner_user_ids_json, allowed_approver_user_ids_json,
                allowed_group_ids_json, approval_actor_policy, default_confirmation_mode,
                enabled, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(req.name.trim())
        .bind(req.routing_mode.as_str())
        .bind(&req.agent_id)
        .bind(&req.bot_user_id)
        .bind(&req.bot_display_name)
        .bind(json_string_vec(&req.mention_aliases)?)
        .bind(json_string_vec(&req.owner_user_ids)?)
        .bind(json_string_vec(&req.allowed_approver_user_ids)?)
        .bind(json_string_vec(&req.allowed_group_ids)?)
        .bind(req.approval_actor_policy.as_str())
        .bind(req.default_confirmation_mode.as_str())
        .bind(if req.enabled { 1i64 } else { 0i64 })
        .bind(&now)
        .bind(&now)
        .execute(self.pool())
        .await?;
        self.get_line_channel(&id).await
    }

    pub async fn get_line_channel(&self, channel_id: &str) -> DbResult<LineChannelRecord> {
        let row = sqlx::query("SELECT * FROM line_channels WHERE id = ?")
            .bind(channel_id)
            .fetch_optional(self.pool())
            .await?
            .ok_or_else(|| DbError::NotFound(format!("line channel {channel_id}")))?;
        row_to_line_channel(row)
    }

    pub async fn list_line_channels(&self) -> DbResult<Vec<LineChannelRecord>> {
        let rows = sqlx::query(
            "SELECT * FROM line_channels ORDER BY enabled DESC, updated_at DESC, name ASC",
        )
        .fetch_all(self.pool())
        .await?;
        rows.into_iter().map(row_to_line_channel).collect()
    }

    /// Update LINE channel metadata only. Secret rotation fields are intentionally ignored
    /// by this repository and remain the responsibility of opensui-vault callers.
    pub async fn update_line_channel(
        &self,
        channel_id: &str,
        req: UpdateLineChannelRequest,
    ) -> DbResult<LineChannelRecord> {
        let current = self.get_line_channel(channel_id).await?;
        let name = req.name.unwrap_or(current.name);
        require_nonempty(&name, "LINE channel name")?;
        let routing_mode = req.routing_mode.unwrap_or(current.routing_mode);
        let agent_id = match req.agent_id {
            Some(patch) => patch,
            None => current.agent_id,
        };
        if let Some(agent_id) = &agent_id {
            self.get_agent(agent_id).await?;
        }
        let bot_user_id = match req.bot_user_id {
            Some(patch) => patch,
            None => current.bot_user_id,
        };
        let bot_display_name = match req.bot_display_name {
            Some(patch) => patch,
            None => current.bot_display_name,
        };
        let mention_aliases = req.mention_aliases.unwrap_or(current.mention_aliases);
        let owner_user_ids = req.owner_user_ids.unwrap_or(current.owner_user_ids);
        let allowed_approver_user_ids = req
            .allowed_approver_user_ids
            .unwrap_or(current.allowed_approver_user_ids);
        let allowed_group_ids = req.allowed_group_ids.unwrap_or(current.allowed_group_ids);
        let approval_actor_policy = req
            .approval_actor_policy
            .unwrap_or(current.approval_actor_policy);
        let default_confirmation_mode = req
            .default_confirmation_mode
            .unwrap_or(current.default_confirmation_mode);
        let enabled = req.enabled.unwrap_or(current.enabled);

        sqlx::query(
            r#"
            UPDATE line_channels
            SET name = ?, routing_mode = ?, agent_id = ?, bot_user_id = ?, bot_display_name = ?,
                mention_aliases_json = ?, owner_user_ids_json = ?, allowed_approver_user_ids_json = ?,
                allowed_group_ids_json = ?, approval_actor_policy = ?, default_confirmation_mode = ?,
                enabled = ?, updated_at = ?
            WHERE id = ?
            "#,
        )
        .bind(name.trim())
        .bind(routing_mode.as_str())
        .bind(agent_id)
        .bind(bot_user_id)
        .bind(bot_display_name)
        .bind(json_string_vec(&mention_aliases)?)
        .bind(json_string_vec(&owner_user_ids)?)
        .bind(json_string_vec(&allowed_approver_user_ids)?)
        .bind(json_string_vec(&allowed_group_ids)?)
        .bind(approval_actor_policy.as_str())
        .bind(default_confirmation_mode.as_str())
        .bind(if enabled { 1i64 } else { 0i64 })
        .bind(fmt_dt(Utc::now()))
        .bind(channel_id)
        .execute(self.pool())
        .await?;
        self.get_line_channel(channel_id).await
    }

    pub async fn delete_line_channel(&self, channel_id: &str) -> DbResult<bool> {
        let result = sqlx::query("DELETE FROM line_channels WHERE id = ?")
            .bind(channel_id)
            .execute(self.pool())
            .await?;
        Ok(result.rows_affected() > 0)
    }

    // =========================== EXTERNAL GROUPS & ACCESS ===========================

    /// Record a provider webhook delivery exactly once. `false` means this delivery was
    /// already accepted and must be treated as an idempotent redelivery.
    pub async fn record_webhook_event_once(
        &self,
        platform: &str,
        webhook_event_id: &str,
        channel_id: Option<&str>,
    ) -> DbResult<bool> {
        require_nonempty(platform, "webhook platform")?;
        require_nonempty(webhook_event_id, "webhook event id")?;
        let result = sqlx::query(
            r#"
            INSERT OR IGNORE INTO external_webhook_events (
                platform, webhook_event_id, channel_id, received_at
            ) VALUES (?, ?, ?, ?)
            "#,
        )
        .bind(platform)
        .bind(webhook_event_id)
        .bind(channel_id)
        .bind(fmt_dt(Utc::now()))
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Remove a webhook delivery claim after transient downstream processing failed. This
    /// intentionally reopens exactly one provider event id so the platform's retry is not
    /// swallowed as a duplicate; permanent ignore/duplicate success paths never call it.
    pub async fn delete_webhook_event_record(
        &self,
        platform: &str,
        webhook_event_id: &str,
    ) -> DbResult<bool> {
        require_nonempty(platform, "webhook platform")?;
        require_nonempty(webhook_event_id, "webhook event id")?;
        let result = sqlx::query(
            "DELETE FROM external_webhook_events WHERE platform = ? AND webhook_event_id = ?",
        )
        .bind(platform)
        .bind(webhook_event_id)
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn upsert_external_chat_group(
        &self,
        input: UpsertExternalChatGroupInput,
    ) -> DbResult<ExternalChatGroupRecord> {
        require_nonempty(&input.platform, "external chat platform")?;
        require_nonempty(&input.external_group_id, "external group id")?;
        require_nonempty(&input.chat_type, "external chat type")?;
        let now = fmt_dt(Utc::now());
        let id = format!("ecg_{}", Uuid::new_v4().simple());
        sqlx::query(
            r#"
            INSERT INTO external_chat_groups (
                id, platform, external_group_id, chat_type, title, default_project_id,
                multi_project, retention_days, last_message_at, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?)
            ON CONFLICT(platform, external_group_id) DO UPDATE SET
                chat_type = excluded.chat_type,
                title = coalesce(excluded.title, external_chat_groups.title),
                default_project_id = coalesce(excluded.default_project_id, external_chat_groups.default_project_id),
                multi_project = excluded.multi_project,
                retention_days = excluded.retention_days,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(&id)
        .bind(input.platform.trim())
        .bind(input.external_group_id.trim())
        .bind(input.chat_type.trim())
        .bind(&input.title)
        .bind(&input.default_project_id)
        .bind(if input.multi_project { 1i64 } else { 0i64 })
        .bind(input.retention_days as i64)
        .bind(&now)
        .bind(&now)
        .execute(self.pool())
        .await?;
        self.get_external_chat_group_by_external_id(&input.platform, &input.external_group_id)
            .await?
            .ok_or_else(|| DbError::NotFound("upserted external chat group".into()))
    }

    pub async fn get_external_chat_group(
        &self,
        group_id: &str,
    ) -> DbResult<ExternalChatGroupRecord> {
        let row = sqlx::query("SELECT * FROM external_chat_groups WHERE id = ?")
            .bind(group_id)
            .fetch_optional(self.pool())
            .await?
            .ok_or_else(|| DbError::NotFound(format!("external chat group {group_id}")))?;
        row_to_external_group(row)
    }

    pub async fn get_external_chat_group_by_external_id(
        &self,
        platform: &str,
        external_group_id: &str,
    ) -> DbResult<Option<ExternalChatGroupRecord>> {
        let row = sqlx::query(
            "SELECT * FROM external_chat_groups WHERE platform = ? AND external_group_id = ?",
        )
        .bind(platform)
        .bind(external_group_id)
        .fetch_optional(self.pool())
        .await?;
        row.map(row_to_external_group).transpose()
    }

    pub async fn list_external_chat_groups(&self) -> DbResult<Vec<ExternalChatGroupRecord>> {
        let rows = sqlx::query(
            "SELECT * FROM external_chat_groups ORDER BY last_message_at DESC NULLS LAST, updated_at DESC",
        )
        .fetch_all(self.pool())
        .await?;
        rows.into_iter().map(row_to_external_group).collect()
    }

    pub async fn list_external_chat_groups_for_project(
        &self,
        project_id: &str,
    ) -> DbResult<Vec<ExternalChatGroupRecord>> {
        let rows = sqlx::query(
            r#"
            SELECT * FROM external_chat_groups
            WHERE default_project_id = ?
            ORDER BY last_message_at DESC NULLS LAST, updated_at DESC
            "#,
        )
        .bind(project_id)
        .fetch_all(self.pool())
        .await?;
        rows.into_iter().map(row_to_external_group).collect()
    }

    pub async fn count_external_messages_for_group(&self, group_id: &str) -> DbResult<i64> {
        let count = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM external_chat_messages WHERE group_id = ?",
        )
        .bind(group_id)
        .fetch_one(self.pool())
        .await?;
        Ok(count)
    }

    /// Atomically patch external-group metadata and, when supplied, replace its agent ACL in
    /// the same immediate transaction. Nullable `default_project_id` uses double-option patch
    /// semantics so `Some(None)` is a genuine SQL NULL write rather than an absent field.
    pub async fn update_external_chat_group(
        &self,
        group_id: &str,
        input: UpdateExternalChatGroupInput,
    ) -> DbResult<ExternalChatGroupRecord> {
        let current = self.get_external_chat_group(group_id).await?;
        let title = input.title.or(current.title);
        let default_project_id = match input.default_project_id {
            Some(patch) => patch,
            None => current.default_project_id,
        };
        if let Some(project_id) = default_project_id.as_deref() {
            self.get_project(project_id).await?;
        }
        let multi_project = input.multi_project.unwrap_or(current.multi_project);
        let retention_days = input.retention_days.unwrap_or(current.retention_days);

        let access_replacement = input.allowed_agent_ids.map(|agent_ids| {
            let mut unique = agent_ids;
            unique.sort();
            unique.dedup();
            unique
        });
        if let Some(agent_ids) = access_replacement.as_deref() {
            for agent_id in agent_ids {
                self.get_agent(agent_id).await?;
            }
        }

        let now = fmt_dt(Utc::now());
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query(
            r#"
            UPDATE external_chat_groups
            SET title = ?, default_project_id = ?, multi_project = ?, retention_days = ?, updated_at = ?
            WHERE id = ?
            "#,
        )
        .bind(title)
        .bind(default_project_id)
        .bind(if multi_project { 1i64 } else { 0i64 })
        .bind(retention_days as i64)
        .bind(&now)
        .bind(group_id)
        .execute(&mut *tx)
        .await?;
        if let Some(agent_ids) = access_replacement.as_deref() {
            replace_external_group_agent_access_in_conn(&mut tx, group_id, agent_ids, &now).await?;
        }
        tx.commit().await?;
        self.get_external_chat_group(group_id).await
    }

    /// Replace the set of agents admitted to a group. Existing permission flags are
    /// preserved for members that remain; newly admitted members receive read+reply access.
    pub async fn set_external_group_agent_access(
        &self,
        group_id: &str,
        agent_ids: &[String],
    ) -> DbResult<()> {
        self.get_external_chat_group(group_id).await?;
        let mut unique = agent_ids.to_vec();
        unique.sort();
        unique.dedup();
        for agent_id in &unique {
            self.get_agent(agent_id).await?;
        }

        let now = fmt_dt(Utc::now());
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        replace_external_group_agent_access_in_conn(&mut tx, group_id, &unique, &now).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn agent_can_read_external_group(
        &self,
        group_id: &str,
        agent_id: &str,
    ) -> DbResult<bool> {
        let count: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*) FROM external_group_agent_access
            WHERE group_id = ? AND agent_id = ? AND can_read_history != 0
            "#,
        )
        .bind(group_id)
        .bind(agent_id)
        .fetch_one(self.pool())
        .await?;
        Ok(count > 0)
    }

    pub async fn list_external_group_agent_ids(&self, group_id: &str) -> DbResult<Vec<String>> {
        let rows = sqlx::query_scalar::<_, String>(
            "SELECT agent_id FROM external_group_agent_access WHERE group_id = ? ORDER BY agent_id ASC",
        )
        .bind(group_id)
        .fetch_all(self.pool())
        .await?;
        Ok(rows)
    }

    // =========================== SHARED GROUP HISTORY ===========================

    /// Insert one canonical copy of an external group message. `false` means the
    /// `(group_id, external_message_id)` pair already exists and nothing was duplicated.
    pub async fn insert_external_chat_message_dedup(
        &self,
        input: NewExternalChatMessage,
    ) -> DbResult<bool> {
        require_nonempty(&input.group_id, "external message group id")?;
        require_nonempty(&input.external_message_id, "external message id")?;
        require_nonempty(&input.message_type, "external message type")?;
        let id = format!("ecm_{}", Uuid::new_v4().simple());
        let created_at = fmt_dt(input.created_at);
        let now = fmt_dt(Utc::now());
        let mentions_json = json_string_vec(&input.mentions)?;

        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let inserted = sqlx::query(
            r#"
            INSERT OR IGNORE INTO external_chat_messages (
                id, group_id, external_message_id, sender_external_id, sender_display_name,
                sender_agent_id, message_type, content_text, quoted_message_id, quote_token,
                mentions_json, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(&input.group_id)
        .bind(&input.external_message_id)
        .bind(&input.sender_external_id)
        .bind(&input.sender_display_name)
        .bind(&input.sender_agent_id)
        .bind(input.message_type.trim())
        .bind(&input.content_text)
        .bind(&input.quoted_message_id)
        .bind(&input.quote_token)
        .bind(&mentions_json)
        .bind(&created_at)
        .execute(&mut *tx)
        .await?
        .rows_affected();

        if inserted == 1 {
            sqlx::query(
                r#"
                UPDATE external_chat_groups
                SET last_message_at = CASE
                        WHEN last_message_at IS NULL OR last_message_at < ? THEN ?
                        ELSE last_message_at
                    END,
                    updated_at = ?
                WHERE id = ?
                "#,
            )
            .bind(&created_at)
            .bind(&created_at)
            .bind(&now)
            .bind(&input.group_id)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(inserted == 1)
    }

    pub async fn get_external_chat_message(
        &self,
        message_id: &str,
    ) -> DbResult<ExternalChatMessageRecord> {
        let row = sqlx::query("SELECT * FROM external_chat_messages WHERE id = ?")
            .bind(message_id)
            .fetch_optional(self.pool())
            .await?
            .ok_or_else(|| DbError::NotFound(format!("external chat message {message_id}")))?;
        row_to_external_message(row)
    }

    pub async fn find_external_message_by_external_id(
        &self,
        group_id: &str,
        external_message_id: &str,
    ) -> DbResult<Option<ExternalChatMessageRecord>> {
        let row = sqlx::query(
            r#"
            SELECT * FROM external_chat_messages
            WHERE group_id = ? AND external_message_id = ?
            "#,
        )
        .bind(group_id)
        .bind(external_message_id)
        .fetch_optional(self.pool())
        .await?;
        row.map(row_to_external_message).transpose()
    }

    /// Delete one canonical external message by its provider identity. This is the
    /// compensating action for a webhook that inserted its message but failed before
    /// durable routing completed; removing the row lets the provider retry become the
    /// single canonical insertion. Group activity metadata is repaired in the same
    /// immediate transaction and FTS stays synchronized through its delete trigger.
    pub async fn delete_external_chat_message_by_external_id(
        &self,
        group_id: &str,
        external_message_id: &str,
    ) -> DbResult<()> {
        let now = fmt_dt(Utc::now());
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let deleted = sqlx::query(
            r#"
            DELETE FROM external_chat_messages
            WHERE group_id = ? AND external_message_id = ?
            "#,
        )
        .bind(group_id)
        .bind(external_message_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if deleted > 0 {
            sqlx::query(
                r#"
                UPDATE external_chat_groups
                SET last_message_at = (
                        SELECT MAX(created_at) FROM external_chat_messages WHERE group_id = ?
                    ),
                    updated_at = ?
                WHERE id = ?
                "#,
            )
            .bind(group_id)
            .bind(&now)
            .bind(group_id)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Atomically compensate BOTH a newly inserted canonical external message AND its
    /// webhook delivery claim in one `BEGIN IMMEDIATE` transaction. Either both rows are
    /// removed together (allowing a clean provider retry) or neither is removed, preventing
    /// a split state where a retry sees a surviving message as duplicate and drops routing.
    pub async fn delete_external_chat_message_and_webhook_event_tx(
        &self,
        platform: &str,
        webhook_event_id: &str,
        group_id: &str,
        external_message_id: &str,
    ) -> DbResult<()> {
        require_nonempty(platform, "webhook platform")?;
        require_nonempty(webhook_event_id, "webhook event id")?;
        let now = fmt_dt(Utc::now());
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let deleted = sqlx::query(
            r#"
            DELETE FROM external_chat_messages
            WHERE group_id = ? AND external_message_id = ?
            "#,
        )
        .bind(group_id)
        .bind(external_message_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if deleted > 0 {
            sqlx::query(
                r#"
                UPDATE external_chat_groups
                SET last_message_at = (
                        SELECT MAX(created_at) FROM external_chat_messages WHERE group_id = ?
                    ),
                    updated_at = ?
                WHERE id = ?
                "#,
            )
            .bind(group_id)
            .bind(&now)
            .bind(group_id)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query(
            "DELETE FROM external_webhook_events WHERE platform = ? AND webhook_event_id = ?",
        )
        .bind(platform)
        .bind(webhook_event_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Return recent messages in chronological ascending order. When `before_message_id`
    /// is present, the window strictly precedes that stable `(created_at,rowid)` position.
    pub async fn list_recent_external_messages(
        &self,
        group_id: &str,
        limit: i64,
        before_message_id: Option<&str>,
    ) -> DbResult<Vec<ExternalChatMessageRecord>> {
        let limit = limit.clamp(1, 500);
        let rows = if let Some(before_message_id) = before_message_id {
            let (created_at, rid) = self
                .external_message_position(group_id, before_message_id)
                .await?;
            sqlx::query(
                r#"
                SELECT * FROM (
                    SELECT rowid AS rid, * FROM external_chat_messages
                    WHERE group_id = ?
                      AND (created_at < ? OR (created_at = ? AND rowid < ?))
                    ORDER BY created_at DESC, rowid DESC
                    LIMIT ?
                ) ORDER BY created_at ASC, rid ASC
                "#,
            )
            .bind(group_id)
            .bind(&created_at)
            .bind(&created_at)
            .bind(rid)
            .bind(limit)
            .fetch_all(self.pool())
            .await?
        } else {
            sqlx::query(
                r#"
                SELECT * FROM (
                    SELECT rowid AS rid, * FROM external_chat_messages
                    WHERE group_id = ?
                    ORDER BY created_at DESC, rowid DESC
                    LIMIT ?
                ) ORDER BY created_at ASC, rid ASC
                "#,
            )
            .bind(group_id)
            .bind(limit)
            .fetch_all(self.pool())
            .await?
        };
        rows.into_iter().map(row_to_external_message).collect()
    }

    /// Safe full-text search over canonical group history. User input is tokenized and
    /// quoted rather than interpolated as FTS syntax; punctuation-only input cleanly
    /// falls back to escaped LIKE matching.
    pub async fn search_external_messages_fts(
        &self,
        group_id: &str,
        query: &str,
        sender_filter: Option<&str>,
        limit: i64,
    ) -> DbResult<Vec<ExternalChatMessageRecord>> {
        if query.trim().is_empty() {
            return Ok(Vec::new());
        }
        let limit = limit.clamp(1, 100);
        let sender = sender_filter.unwrap_or("");
        let rows = if let Some(fts_query) = sanitized_fts_query(query) {
            sqlx::query(
                r#"
                SELECT m.rowid AS rid, m.* FROM external_chat_messages_fts
                JOIN external_chat_messages m ON m.id = external_chat_messages_fts.message_id
                WHERE external_chat_messages_fts MATCH ?
                  AND m.group_id = ?
                  AND (? = '' OR m.sender_display_name = ? OR m.sender_external_id = ?)
                ORDER BY m.created_at DESC, m.rowid DESC
                LIMIT ?
                "#,
            )
            .bind(fts_query)
            .bind(group_id)
            .bind(sender)
            .bind(sender)
            .bind(sender)
            .bind(limit)
            .fetch_all(self.pool())
            .await?
        } else {
            let like = like_pattern(query);
            sqlx::query(
                r#"
                SELECT m.rowid AS rid, m.* FROM external_chat_messages m
                WHERE m.group_id = ?
                  AND (? = '' OR m.sender_display_name = ? OR m.sender_external_id = ?)
                  AND (
                      COALESCE(m.content_text, '') LIKE ? ESCAPE '\'
                      OR COALESCE(m.sender_display_name, '') LIKE ? ESCAPE '\'
                  )
                ORDER BY m.created_at DESC, m.rowid DESC
                LIMIT ?
                "#,
            )
            .bind(group_id)
            .bind(sender)
            .bind(sender)
            .bind(sender)
            .bind(&like)
            .bind(&like)
            .bind(limit)
            .fetch_all(self.pool())
            .await?
        };
        rows.into_iter().map(row_to_external_message).collect()
    }

    /// Return a stable exact window centered on `message_id`, ordered chronologically.
    pub async fn get_external_messages_around(
        &self,
        group_id: &str,
        message_id: &str,
        before: i64,
        after: i64,
    ) -> DbResult<Vec<ExternalChatMessageRecord>> {
        let before = before.clamp(0, 100);
        let after = after.clamp(0, 100);
        let (created_at, rid) = self.external_message_position(group_id, message_id).await?;

        let mut older = if before > 0 {
            sqlx::query(
                r#"
                SELECT rowid AS rid, * FROM external_chat_messages
                WHERE group_id = ?
                  AND (created_at < ? OR (created_at = ? AND rowid < ?))
                ORDER BY created_at DESC, rowid DESC
                LIMIT ?
                "#,
            )
            .bind(group_id)
            .bind(&created_at)
            .bind(&created_at)
            .bind(rid)
            .bind(before)
            .fetch_all(self.pool())
            .await?
        } else {
            Vec::new()
        };
        older.reverse();

        let anchor =
            sqlx::query("SELECT rowid AS rid, * FROM external_chat_messages WHERE rowid = ?")
                .bind(rid)
                .fetch_one(self.pool())
                .await?;
        let newer = if after > 0 {
            sqlx::query(
                r#"
                SELECT rowid AS rid, * FROM external_chat_messages
                WHERE group_id = ?
                  AND (created_at > ? OR (created_at = ? AND rowid > ?))
                ORDER BY created_at ASC, rowid ASC
                LIMIT ?
                "#,
            )
            .bind(group_id)
            .bind(&created_at)
            .bind(&created_at)
            .bind(rid)
            .bind(after)
            .fetch_all(self.pool())
            .await?
        } else {
            Vec::new()
        };

        let mut rows = older;
        rows.push(anchor);
        rows.extend(newer);
        rows.into_iter().map(row_to_external_message).collect()
    }

    /// Delete messages older than each group's configured retention window. Positive
    /// `retention_days` values are honored per group; zero/negative values disable pruning.
    pub async fn prune_expired_external_messages(&self) -> DbResult<u64> {
        let result = sqlx::query(
            r#"
            DELETE FROM external_chat_messages
            WHERE EXISTS (
                SELECT 1 FROM external_chat_groups g
                WHERE g.id = external_chat_messages.group_id
                  AND g.retention_days > 0
                  AND datetime(external_chat_messages.created_at) < datetime('now', '-' || g.retention_days || ' days')
            )
            "#,
        )
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected())
    }

    async fn external_message_position(
        &self,
        group_id: &str,
        message_id: &str,
    ) -> DbResult<(String, i64)> {
        let row = sqlx::query(
            "SELECT rowid AS rid, created_at FROM external_chat_messages WHERE id = ? AND group_id = ?",
        )
        .bind(message_id)
        .bind(group_id)
        .fetch_optional(self.pool())
        .await?
        .ok_or_else(|| DbError::NotFound(format!("external chat message {message_id}")))?;
        Ok((row.try_get("created_at")?, row.try_get("rid")?))
    }

    /// Create a project-bound root thread and its durable lineage event in one immediate
    /// transaction. `thread.created` is preserved for event-stream compatibility, and the
    /// caller-supplied lineage event is inserted before the same commit; there is never an
    /// orphan thread followed by a separate project-binding UPDATE.
    pub async fn create_project_bound_thread_tx(
        &self,
        input: NewProjectBoundThreadTx,
    ) -> DbResult<Thread> {
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let thread = insert_project_bound_thread_in_conn(&mut tx, &input).await?;
        tx.commit().await?;
        Ok(thread)
    }

    // =========================== PENDING CHANNEL ACTIONS ===========================

    pub async fn create_pending_channel_action(
        &self,
        input: NewPendingChannelAction,
    ) -> DbResult<PendingChannelActionRecord> {
        require_nonempty(&input.platform, "pending action platform")?;
        require_nonempty(&input.requester_external_id, "pending action requester")?;
        require_nonempty(&input.kind, "pending action kind")?;
        require_nonempty(&input.task_prompt, "pending action task prompt")?;
        let now = fmt_dt(Utc::now());
        let id = format!("pca_{}", Uuid::new_v4().simple());
        sqlx::query(
            r#"
            INSERT INTO pending_channel_actions (
                id, platform, channel_id, group_id, external_chat_id, agent_id,
                requester_external_id, kind, task_prompt, candidate_project_ids_json,
                selected_project_id, attention_item_id, quote_token, status, resolved_by,
                expires_at, created_at, resolved_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?, 'PENDING', NULL, ?, ?, NULL)
            "#,
        )
        .bind(&id)
        .bind(input.platform.trim())
        .bind(&input.channel_id)
        .bind(&input.group_id)
        .bind(&input.external_chat_id)
        .bind(&input.agent_id)
        .bind(input.requester_external_id.trim())
        .bind(input.kind.trim())
        .bind(&input.task_prompt)
        .bind(json_string_vec(&input.candidate_project_ids)?)
        .bind(&input.attention_item_id)
        .bind(&input.quote_token)
        .bind(input.expires_at.map(fmt_dt))
        .bind(&now)
        .execute(self.pool())
        .await?;
        self.get_pending_channel_action(&id).await
    }

    /// Create the Needs You attention row and its pending channel action in one immediate
    /// transaction. The action input must not pre-populate `attention_item_id`; the generated
    /// attention id is written into the action before the single commit.
    pub async fn create_pending_channel_action_with_attention_tx(
        &self,
        input: NewPendingChannelAction,
        attention_input: NewAttentionItemTx,
    ) -> DbResult<PendingChannelActionWithAttention> {
        require_nonempty(&input.platform, "pending action platform")?;
        require_nonempty(&input.requester_external_id, "pending action requester")?;
        require_nonempty(&input.kind, "pending action kind")?;
        require_nonempty(&input.task_prompt, "pending action task prompt")?;
        require_nonempty(&attention_input.agent_id, "attention item agent id")?;
        require_nonempty(&attention_input.title, "attention item title")?;
        if input.attention_item_id.is_some() {
            return Err(DbError::InvalidInput(
                "atomic channel action creation generates its attention item id".into(),
            ));
        }

        let now = Utc::now();
        let attention_id = format!("att_{}", Uuid::new_v4().simple());
        let action_id = format!("pca_{}", Uuid::new_v4().simple());
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let attention =
            insert_attention_item_in_conn(&mut tx, &attention_input, &attention_id, now).await?;
        let action = insert_pending_channel_action_in_conn(
            &mut tx,
            &input,
            &action_id,
            Some(&attention_id),
            now,
        )
        .await?;
        tx.commit().await?;
        Ok(PendingChannelActionWithAttention { attention, action })
    }

    pub async fn get_pending_channel_action(
        &self,
        action_id: &str,
    ) -> DbResult<PendingChannelActionRecord> {
        let row = sqlx::query("SELECT * FROM pending_channel_actions WHERE id = ?")
            .bind(action_id)
            .fetch_optional(self.pool())
            .await?
            .ok_or_else(|| DbError::NotFound(format!("pending channel action {action_id}")))?;
        row_to_pending_action(row)
    }

    pub async fn get_pending_channel_action_by_attention_item(
        &self,
        attention_item_id: &str,
    ) -> DbResult<Option<PendingChannelActionRecord>> {
        let row = sqlx::query(
            r#"
            SELECT * FROM pending_channel_actions
            WHERE attention_item_id = ?
            ORDER BY created_at DESC, rowid DESC
            LIMIT 1
            "#,
        )
        .bind(attention_item_id)
        .fetch_optional(self.pool())
        .await?;
        row.map(row_to_pending_action).transpose()
    }

    pub async fn list_pending_channel_actions(
        &self,
        status_filter: Option<PendingChannelActionStatus>,
    ) -> DbResult<Vec<PendingChannelActionRecord>> {
        let rows = if let Some(status) = status_filter {
            sqlx::query(
                "SELECT * FROM pending_channel_actions WHERE status = ? ORDER BY created_at DESC, rowid DESC LIMIT 500",
            )
            .bind(status.as_str())
            .fetch_all(self.pool())
            .await?
        } else {
            sqlx::query(
                "SELECT * FROM pending_channel_actions ORDER BY created_at DESC, rowid DESC LIMIT 500",
            )
            .fetch_all(self.pool())
            .await?
        };
        rows.into_iter().map(row_to_pending_action).collect()
    }

    /// Resolve a pending action through the atomic single-winner path.
    pub async fn resolve_pending_channel_action(
        &self,
        action_id: &str,
        new_status: PendingChannelActionStatus,
        selected_project_id: Option<&str>,
        resolved_by: &str,
        now: DateTime<Utc>,
    ) -> DbResult<Option<PendingChannelActionRecord>> {
        self.resolve_pending_channel_action_atomic(
            action_id,
            new_status,
            selected_project_id,
            resolved_by,
            now,
        )
        .await
    }

    /// Resolve a pending action, optionally create its project-bound thread + lineage
    /// events, and close its linked attention item in exactly one immediate transaction.
    /// Any failure before the single commit rolls back every durable mutation, so an
    /// approval can never strand an APPROVED action, orphan thread, or open Needs You row.
    pub async fn resolve_pending_channel_action_tx(
        &self,
        action_id: &str,
        new_status: PendingChannelActionStatus,
        selected_project_id: Option<&str>,
        resolved_by: &str,
        now: DateTime<Utc>,
        new_thread: Option<NewProjectBoundThreadTx>,
    ) -> DbResult<ResolvePendingChannelActionTxOutcome> {
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let (outcome, _) = self
            .resolve_pending_channel_action_in_transaction(
                &mut tx,
                action_id,
                new_status,
                selected_project_id,
                resolved_by,
                now,
                new_thread,
            )
            .await?;
        tx.commit().await?;
        Ok(outcome)
    }

    /// Return the linked attention item only when this transaction closed it.
    /// Replays must not unblock a later turn on the same thread.
    #[allow(clippy::too_many_arguments)]
    pub async fn resolve_pending_channel_action_in_transaction(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        action_id: &str,
        new_status: PendingChannelActionStatus,
        selected_project_id: Option<&str>,
        resolved_by: &str,
        now: DateTime<Utc>,
        new_thread: Option<NewProjectBoundThreadTx>,
    ) -> DbResult<(ResolvePendingChannelActionTxOutcome, Option<AttentionItem>)> {
        if new_status == PendingChannelActionStatus::Pending {
            return Err(DbError::InvalidInput(
                "pending channel action cannot resolve back to PENDING".into(),
            ));
        }
        if new_status != PendingChannelActionStatus::Approved && new_thread.is_some() {
            return Err(DbError::InvalidInput(
                "project-bound thread input is only valid for an approved channel action".into(),
            ));
        }
        require_nonempty(resolved_by, "pending action resolver")?;
        let now_s = fmt_dt(now);
        let transitioned = sqlx::query(
            r#"
            UPDATE pending_channel_actions
            SET status = ?, selected_project_id = ?, resolved_by = ?, resolved_at = ?
            WHERE id = ?
              AND status = 'PENDING'
              AND (expires_at IS NULL OR expires_at > ?)
            "#,
        )
        .bind(new_status.as_str())
        .bind(selected_project_id)
        .bind(resolved_by)
        .bind(&now_s)
        .bind(action_id)
        .bind(&now_s)
        .execute(&mut **tx)
        .await?
        .rows_affected();

        if transitioned == 0 {
            let (current, item) = self
                .reconcile_resolved_channel_action_attention_in_transaction(tx, action_id)
                .await?;
            return Ok((
                ResolvePendingChannelActionTxOutcome::AlreadyResolved(Box::new(current)),
                item,
            ));
        }

        let action = fetch_pending_channel_action_in_conn(tx, action_id).await?;
        let thread = match new_thread {
            Some(input) => Some(insert_project_bound_thread_in_conn(tx, &input).await?),
            None => None,
        };
        let item = close_attention_for_channel_action_in_conn(
            tx,
            &action,
            thread.as_ref().map(|thread| thread.id.as_str()),
            &now_s,
            false,
        )
        .await?;
        Ok((
            ResolvePendingChannelActionTxOutcome::Resolved(Box::new(
                ResolvedPendingChannelActionTx { action, thread },
            )),
            item,
        ))
    }

    /// Reconcile legacy drift in which a channel action is already resolved but its linked
    /// attention row was left open by an older non-atomic implementation. The check and
    /// attention close are performed in one immediate transaction.
    pub async fn reconcile_resolved_channel_action_attention_tx(
        &self,
        action_id: &str,
    ) -> DbResult<PendingChannelActionRecord> {
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let (action, _) = self
            .reconcile_resolved_channel_action_attention_in_transaction(&mut tx, action_id)
            .await?;
        tx.commit().await?;
        Ok(action)
    }

    pub async fn reconcile_resolved_channel_action_attention_in_transaction(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        action_id: &str,
    ) -> DbResult<(PendingChannelActionRecord, Option<AttentionItem>)> {
        let action = fetch_pending_channel_action_in_conn(tx, action_id).await?;
        let item = if action.status != PendingChannelActionStatus::Pending {
            close_attention_for_channel_action_in_conn(tx, &action, None, &fmt_dt(Utc::now()), true)
                .await?
        } else {
            None
        };
        Ok((action, item))
    }

    /// Atomically resolve a pending action exactly once. The single UPDATE winner gets
    /// the row; any concurrent/double tap, prior resolution, or expired action receives None.
    pub async fn resolve_pending_channel_action_atomic(
        &self,
        action_id: &str,
        new_status: PendingChannelActionStatus,
        selected_project_id: Option<&str>,
        resolved_by: &str,
        now: DateTime<Utc>,
    ) -> DbResult<Option<PendingChannelActionRecord>> {
        match self
            .resolve_pending_channel_action_tx(
                action_id,
                new_status,
                selected_project_id,
                resolved_by,
                now,
                None,
            )
            .await?
        {
            ResolvePendingChannelActionTxOutcome::Resolved(resolved) => Ok(Some(resolved.action)),
            ResolvePendingChannelActionTxOutcome::AlreadyResolved(_) => Ok(None),
        }
    }

    /// Compensating rollback for a resolution winner whose downstream durable thread binding
    /// failed. Only the atomic winner's `APPROVED` row can be reopened; already rejected,
    /// cancelled, expired, or concurrently re-resolved rows are never mutated.
    pub async fn reopen_pending_channel_action_to_pending(
        &self,
        action_id: &str,
    ) -> DbResult<Option<PendingChannelActionRecord>> {
        let row = sqlx::query(
            r#"
            UPDATE pending_channel_actions
            SET status = 'PENDING', resolved_by = NULL, resolved_at = NULL
            WHERE id = ? AND status = 'APPROVED'
            RETURNING *
            "#,
        )
        .bind(action_id)
        .fetch_optional(self.pool())
        .await?;
        row.map(row_to_pending_action).transpose()
    }
}

async fn fetch_pending_channel_action_in_conn(
    conn: &mut sqlx::SqliteConnection,
    action_id: &str,
) -> DbResult<PendingChannelActionRecord> {
    let row = sqlx::query("SELECT * FROM pending_channel_actions WHERE id = ?")
        .bind(action_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(|| DbError::NotFound(format!("pending channel action {action_id}")))?;
    row_to_pending_action(row)
}

async fn insert_attention_item_in_conn(
    conn: &mut sqlx::SqliteConnection,
    input: &NewAttentionItemTx,
    attention_id: &str,
    created_at: DateTime<Utc>,
) -> DbResult<AttentionItem> {
    let created_s = fmt_dt(created_at);
    let options_json = serde_json::to_string(&input.options)?;
    sqlx::query(
        r#"
        INSERT INTO attention_items (
            id, agent_id, thread_id, delegated_task_id, kind, title, summary, options_json, created_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
        "#,
    )
    .bind(attention_id)
    .bind(&input.agent_id)
    .bind(&input.thread_id)
    .bind(&input.delegated_task_id)
    .bind(input.kind.as_str())
    .bind(&input.title)
    .bind(&input.summary)
    .bind(&options_json)
    .bind(&created_s)
    .execute(&mut *conn)
    .await?;
    Ok(AttentionItem {
        id: attention_id.to_string(),
        agent_id: input.agent_id.clone(),
        thread_id: input.thread_id.clone(),
        delegated_task_id: input.delegated_task_id.clone(),
        kind: input.kind,
        title: input.title.clone(),
        summary: input.summary.clone(),
        options: input.options.clone(),
        context: None,
        resolved_at: None,
        resolution_payload: None,
        created_at,
    })
}

async fn insert_pending_channel_action_in_conn(
    conn: &mut sqlx::SqliteConnection,
    input: &NewPendingChannelAction,
    action_id: &str,
    attention_item_id: Option<&str>,
    created_at: DateTime<Utc>,
) -> DbResult<PendingChannelActionRecord> {
    let created_s = fmt_dt(created_at);
    let candidate_ids_json = json_string_vec(&input.candidate_project_ids)?;
    sqlx::query(
        r#"
        INSERT INTO pending_channel_actions (
            id, platform, channel_id, group_id, external_chat_id, agent_id,
            requester_external_id, kind, task_prompt, candidate_project_ids_json,
            selected_project_id, attention_item_id, quote_token, status, resolved_by,
            expires_at, created_at, resolved_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?, 'PENDING', NULL, ?, ?, NULL)
        "#,
    )
    .bind(action_id)
    .bind(input.platform.trim())
    .bind(&input.channel_id)
    .bind(&input.group_id)
    .bind(&input.external_chat_id)
    .bind(&input.agent_id)
    .bind(input.requester_external_id.trim())
    .bind(input.kind.trim())
    .bind(&input.task_prompt)
    .bind(&candidate_ids_json)
    .bind(attention_item_id)
    .bind(&input.quote_token)
    .bind(input.expires_at.map(fmt_dt))
    .bind(&created_s)
    .execute(&mut *conn)
    .await?;
    Ok(PendingChannelActionRecord {
        id: action_id.to_string(),
        platform: input.platform.trim().to_string(),
        channel_id: input.channel_id.clone(),
        group_id: input.group_id.clone(),
        external_chat_id: input.external_chat_id.clone(),
        agent_id: input.agent_id.clone(),
        requester_external_id: input.requester_external_id.trim().to_string(),
        kind: input.kind.trim().to_string(),
        task_prompt: input.task_prompt.clone(),
        candidate_project_ids: input.candidate_project_ids.clone(),
        selected_project_id: None,
        attention_item_id: attention_item_id.map(str::to_string),
        quote_token: input.quote_token.clone(),
        status: PendingChannelActionStatus::Pending,
        resolved_by: None,
        expires_at: input.expires_at,
        created_at,
        resolved_at: None,
    })
}

async fn insert_orchestration_event_in_conn(
    conn: &mut sqlx::SqliteConnection,
    thread_id: Option<&str>,
    event_type: &str,
    payload: &serde_json::Value,
    created_s: &str,
) -> DbResult<i64> {
    let payload_s = serde_json::to_string(payload)?;
    let result = sqlx::query(
        "INSERT INTO orchestration_events (thread_id, event_type, payload_json, created_at) VALUES (?, ?, ?, ?)",
    )
    .bind(thread_id)
    .bind(event_type)
    .bind(&payload_s)
    .bind(created_s)
    .execute(&mut *conn)
    .await?;
    Ok(result.last_insert_rowid())
}

async fn insert_project_bound_thread_in_conn(
    conn: &mut sqlx::SqliteConnection,
    input: &NewProjectBoundThreadTx,
) -> DbResult<Thread> {
    require_nonempty(&input.agent_id, "project-bound thread agent id")?;
    require_nonempty(&input.project_id, "project-bound thread project id")?;
    require_nonempty(&input.title, "project-bound thread title")?;
    require_nonempty(&input.provider, "project-bound thread provider")?;
    require_nonempty(&input.model, "project-bound thread model")?;
    require_nonempty(
        &input.lineage_event_type,
        "project-bound lineage event type",
    )?;

    let project_exists: Option<String> = sqlx::query_scalar("SELECT id FROM projects WHERE id = ?")
        .bind(&input.project_id)
        .fetch_optional(&mut *conn)
        .await?;
    if project_exists.is_none() {
        return Err(DbError::NotFound(format!(
            "project {} for project-bound thread",
            input.project_id
        )));
    }

    let now = Utc::now();
    let now_s = fmt_dt(now);
    let thread_id = format!("thr_{}", Uuid::new_v4().simple());
    let default_sandbox_tier = SandboxTier::default_for_host();
    sqlx::query(
        r#"
        INSERT INTO threads (
            id, agent_id, project_id, parent_thread_id, relationship_to_parent, title, work_state,
            runtime_instructions_profile, permission_ceiling, sandbox_tier, provider, model, reasoning_effort,
            repo_path, worktree_path, worktree_branch, created_at, updated_at
        ) VALUES (?, ?, ?, NULL, 'root', ?, 'idle', ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?)
        "#,
    )
    .bind(&thread_id)
    .bind(&input.agent_id)
    .bind(&input.project_id)
    .bind(&input.title)
    .bind(input.runtime_instructions_profile.as_str())
    .bind(input.permission_ceiling.as_str())
    .bind(default_sandbox_tier as i64)
    .bind(&input.provider)
    .bind(&input.model)
    .bind(&input.reasoning_effort)
    .bind(&input.repo_path)
    .bind(&input.repo_path)
    .bind(&now_s)
    .bind(&now_s)
    .execute(&mut *conn)
    .await?;

    let created_payload = serde_json::json!({
        "agent_id": input.agent_id,
        "title": input.title,
    });
    insert_orchestration_event_in_conn(
        conn,
        Some(&thread_id),
        "thread.created",
        &created_payload,
        &now_s,
    )
    .await?;
    insert_orchestration_event_in_conn(
        conn,
        Some(&thread_id),
        input.lineage_event_type.trim(),
        &input.lineage_event_payload,
        &now_s,
    )
    .await?;

    Ok(Thread {
        id: thread_id,
        agent_id: input.agent_id.clone(),
        project_id: Some(input.project_id.clone()),
        parent_thread_id: None,
        relationship_to_parent: RelationshipToParent::Root,
        title: input.title.clone(),
        work_state: WorkState::Idle,
        runtime_instructions_profile: input.runtime_instructions_profile,
        permission_ceiling: input.permission_ceiling,
        sandbox_tier: default_sandbox_tier,
        provider: input.provider.clone(),
        provider_instance_id: None,
        model: input.model.clone(),
        reasoning_effort: input.reasoning_effort.clone(),
        provider_session_id: None,
        session_epoch: 1,
        repo_path: input.repo_path.clone(),
        worktree_path: input.repo_path.clone(),
        worktree_branch: None,
        context_tokens_used: 0,
        context_tokens_limit: 200_000,
        last_user_activity_at: None,
        last_turn_activity_at: None,
        last_background_wakeup_at: None,
        rate_limit_reset_at: None,
        settled_at: None,
        pinned: false,
        snoozed_until: None,
        archived: false,
        unread_count: 0,
        interaction_mode: InteractionMode::Default,
        forked_from_thread_id: None,
        forked_from_message_id: None,
        created_at: now,
        updated_at: now,
    })
}

fn channel_action_resolution_payload(
    action: &PendingChannelActionRecord,
    thread_id: Option<&str>,
    resolved_by: Option<&str>,
    reconciled: bool,
) -> serde_json::Value {
    serde_json::json!({
        "source": if reconciled { "line_channel_action_reconciliation" } else { "line_channel_action" },
        "action_id": action.id,
        "status": action.status.as_str(),
        "selected_project_id": action.selected_project_id,
        "thread_id": thread_id,
        "resolved_by": resolved_by.or(action.resolved_by.as_deref()),
        "reconciled": reconciled,
    })
}

async fn close_attention_for_channel_action_in_conn(
    conn: &mut sqlx::SqliteConnection,
    action: &PendingChannelActionRecord,
    thread_id: Option<&str>,
    resolved_s: &str,
    reconciled: bool,
) -> DbResult<Option<AttentionItem>> {
    let Some(attention_id) = action.attention_item_id.as_deref() else {
        return Ok(None);
    };
    let resolved_by = if reconciled {
        None
    } else {
        action.resolved_by.as_deref()
    };
    let payload = channel_action_resolution_payload(action, thread_id, resolved_by, reconciled);
    let payload_s = serde_json::to_string(&payload)?;
    let row = sqlx::query(
        r#"
        UPDATE attention_items
        SET resolved_at = ?, resolution_payload = ?
        WHERE id = ? AND resolved_at IS NULL
        RETURNING *
        "#,
    )
    .bind(resolved_s)
    .bind(&payload_s)
    .bind(attention_id)
    .fetch_optional(&mut *conn)
    .await?;
    row.map(crate::repos::attention_item_from_row).transpose()
}

async fn replace_external_group_agent_access_in_conn(
    conn: &mut sqlx::SqliteConnection,
    group_id: &str,
    agent_ids: &[String],
    now: &str,
) -> DbResult<()> {
    if agent_ids.is_empty() {
        sqlx::query("DELETE FROM external_group_agent_access WHERE group_id = ?")
            .bind(group_id)
            .execute(&mut *conn)
            .await?;
    } else {
        let placeholders = vec!["?"; agent_ids.len()].join(", ");
        let delete_sql = format!(
            "DELETE FROM external_group_agent_access WHERE group_id = ? AND agent_id NOT IN ({placeholders})"
        );
        let mut delete_query = sqlx::query(&delete_sql).bind(group_id);
        for agent_id in agent_ids {
            delete_query = delete_query.bind(agent_id);
        }
        delete_query.execute(&mut *conn).await?;
    }
    for agent_id in agent_ids {
        sqlx::query(
            r#"
            INSERT INTO external_group_agent_access (
                group_id, agent_id, can_read_history, can_reply, created_at
            ) VALUES (?, ?, 1, 1, ?)
            ON CONFLICT(group_id, agent_id) DO NOTHING
            "#,
        )
        .bind(group_id)
        .bind(agent_id)
        .bind(now)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

fn row_to_project(row: sqlx::sqlite::SqliteRow) -> DbResult<ProjectRecord> {
    Ok(ProjectRecord {
        id: row.try_get("id")?,
        slug: row.try_get("slug")?,
        name: row.try_get("name")?,
        description: row.try_get("description")?,
        repo_path: row.try_get("repo_path")?,
        default_branch: row.try_get("default_branch")?,
        aliases: parse_string_vec(row.try_get("aliases_json")?)?,
        tags: parse_string_vec(row.try_get("tags_json")?)?,
        default_access_policy: AccessPolicy::from_db(
            &row.try_get::<String, _>("default_access_policy")?,
        ),
        start_confirmation_mode: ProjectStartConfirmationMode::from_db(
            &row.try_get::<String, _>("start_confirmation_mode")?,
        ),
        archived: row.try_get::<i64, _>("archived")? != 0,
        created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
        updated_at: parse_dt(&row.try_get::<String, _>("updated_at")?)?,
    })
}

fn row_to_project_agent(row: sqlx::sqlite::SqliteRow) -> DbResult<ProjectAgentAssignment> {
    Ok(ProjectAgentAssignment {
        project_id: row.try_get("project_id")?,
        agent_id: row.try_get("agent_id")?,
        role_in_project: row.try_get("role_in_project")?,
        is_primary: row.try_get::<i64, _>("is_primary")? != 0,
        created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
    })
}

fn row_to_line_channel(row: sqlx::sqlite::SqliteRow) -> DbResult<LineChannelRecord> {
    Ok(LineChannelRecord {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        routing_mode: LineRoutingMode::from_db(&row.try_get::<String, _>("routing_mode")?),
        agent_id: row.try_get("agent_id")?,
        bot_user_id: row.try_get("bot_user_id")?,
        bot_display_name: row.try_get("bot_display_name")?,
        mention_aliases: parse_string_vec(row.try_get("mention_aliases_json")?)?,
        owner_user_ids: parse_string_vec(row.try_get("owner_user_ids_json")?)?,
        allowed_approver_user_ids: parse_string_vec(
            row.try_get("allowed_approver_user_ids_json")?,
        )?,
        allowed_group_ids: parse_string_vec(row.try_get("allowed_group_ids_json")?)?,
        approval_actor_policy: ApprovalActorPolicy::from_db(
            &row.try_get::<String, _>("approval_actor_policy")?,
        ),
        default_confirmation_mode: ProjectStartConfirmationMode::from_db(
            &row.try_get::<String, _>("default_confirmation_mode")?,
        ),
        enabled: row.try_get::<i64, _>("enabled")? != 0,
        created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
        updated_at: parse_dt(&row.try_get::<String, _>("updated_at")?)?,
    })
}

fn row_to_external_group(row: sqlx::sqlite::SqliteRow) -> DbResult<ExternalChatGroupRecord> {
    Ok(ExternalChatGroupRecord {
        id: row.try_get("id")?,
        platform: row.try_get("platform")?,
        external_group_id: row.try_get("external_group_id")?,
        chat_type: row.try_get("chat_type")?,
        title: row.try_get("title")?,
        default_project_id: row.try_get("default_project_id")?,
        multi_project: row.try_get::<i64, _>("multi_project")? != 0,
        retention_days: u32::try_from(row.try_get::<i64, _>("retention_days")?).unwrap_or(0),
        last_message_at: parse_opt_dt(row.try_get("last_message_at")?)?,
        created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
        updated_at: parse_dt(&row.try_get::<String, _>("updated_at")?)?,
    })
}

fn row_to_external_message(row: sqlx::sqlite::SqliteRow) -> DbResult<ExternalChatMessageRecord> {
    Ok(ExternalChatMessageRecord {
        id: row.try_get("id")?,
        group_id: row.try_get("group_id")?,
        external_message_id: row.try_get("external_message_id")?,
        sender_external_id: row.try_get("sender_external_id")?,
        sender_display_name: row.try_get("sender_display_name")?,
        sender_agent_id: row.try_get("sender_agent_id")?,
        message_type: row.try_get("message_type")?,
        content_text: row.try_get("content_text")?,
        quoted_message_id: row.try_get("quoted_message_id")?,
        quote_token: row.try_get("quote_token")?,
        mentions: parse_string_vec(row.try_get("mentions_json")?)?,
        created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
    })
}

fn row_to_pending_action(row: sqlx::sqlite::SqliteRow) -> DbResult<PendingChannelActionRecord> {
    Ok(PendingChannelActionRecord {
        id: row.try_get("id")?,
        platform: row.try_get("platform")?,
        channel_id: row.try_get("channel_id")?,
        group_id: row.try_get("group_id")?,
        external_chat_id: row.try_get("external_chat_id")?,
        agent_id: row.try_get("agent_id")?,
        requester_external_id: row.try_get("requester_external_id")?,
        kind: row.try_get("kind")?,
        task_prompt: row.try_get("task_prompt")?,
        candidate_project_ids: parse_string_vec(row.try_get("candidate_project_ids_json")?)?,
        selected_project_id: row.try_get("selected_project_id")?,
        attention_item_id: row.try_get("attention_item_id")?,
        quote_token: row.try_get("quote_token")?,
        status: PendingChannelActionStatus::from_db(&row.try_get::<String, _>("status")?),
        resolved_by: row.try_get("resolved_by")?,
        expires_at: parse_opt_dt(row.try_get("expires_at")?)?,
        created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
        resolved_at: parse_opt_dt(row.try_get("resolved_at")?)?,
    })
}

fn sanitized_fts_query(query: &str) -> Option<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    for ch in query.chars() {
        if ch.is_alphanumeric() {
            current.push(ch);
        } else if !current.is_empty() {
            tokens.push(std::mem::take(&mut current));
        }
        if tokens.len() >= 16 {
            break;
        }
    }
    if !current.is_empty() && tokens.len() < 16 {
        tokens.push(current);
    }
    if tokens.is_empty() {
        return None;
    }
    Some(
        tokens
            .into_iter()
            .map(|token| format!("\"{}\"", token.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(" AND "),
    )
}

fn like_pattern(query: &str) -> String {
    let escaped = query
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    struct TestTempDir(PathBuf);

    impl TestTempDir {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("opensui-db-test-{}", Uuid::new_v4().simple()));
            std::fs::create_dir_all(&path).expect("create test tempdir");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    async fn wal_test_db() -> (TestTempDir, Database) {
        let dir = TestTempDir::new();
        let db = Database::connect_file(dir.path().join("state.sqlite"))
            .await
            .expect("WAL test database");
        (dir, db)
    }

    async fn create_test_agent(db: &Database, name: &str) -> Agent {
        db.create_agent(CreateAgentRequest {
            name: name.into(),
            role_title: "Test Agent".into(),
            execution_role: ExecutionRole::Orchestrator,
            workspace_path: format!("/tmp/{name}"),
            standing_instructions: String::new(),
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
        .expect("create test agent")
    }

    fn project_request(slug: &str) -> CreateProjectRequest {
        CreateProjectRequest {
            slug: slug.into(),
            name: format!("Project {slug}"),
            description: "test project".into(),
            repo_path: Some(format!("/repos/{slug}")),
            default_branch: "main".into(),
            aliases: vec![slug.into()],
            tags: vec!["test".into()],
            default_access_policy: AccessPolicy::AskFirst,
            start_confirmation_mode: ProjectStartConfirmationMode::AlwaysConfirm,
        }
    }

    fn line_channel_request(agent_id: Option<String>) -> CreateLineChannelRequest {
        CreateLineChannelRequest {
            name: "LINE OA Test".into(),
            routing_mode: LineRoutingMode::Dedicated,
            agent_id,
            bot_user_id: Some("Ubot".into()),
            bot_display_name: Some("Sui Bot".into()),
            mention_aliases: vec!["@sui".into()],
            owner_user_ids: vec!["Uowner".into()],
            allowed_approver_user_ids: vec!["Uapprover".into()],
            allowed_group_ids: vec![],
            approval_actor_policy: ApprovalActorPolicy::OwnerAndAllowedOnly,
            default_confirmation_mode: ProjectStartConfirmationMode::AlwaysConfirm,
            enabled: true,
            channel_secret: Some(RedactedSecret::new("super-secret-line-secret")),
            channel_access_token: Some(RedactedSecret::new("super-secret-access-token")),
        }
    }

    async fn create_group(
        db: &Database,
        external_group_id: &str,
        project_id: Option<String>,
    ) -> ExternalChatGroupRecord {
        db.upsert_external_chat_group(UpsertExternalChatGroupInput {
            platform: "line".into(),
            external_group_id: external_group_id.into(),
            chat_type: "group".into(),
            title: Some("Engineering".into()),
            default_project_id: project_id,
            multi_project: true,
            retention_days: 90,
        })
        .await
        .expect("upsert external group")
    }

    fn external_message(
        group_id: &str,
        external_message_id: &str,
        content: &str,
        created_at: DateTime<Utc>,
    ) -> NewExternalChatMessage {
        NewExternalChatMessage {
            group_id: group_id.into(),
            external_message_id: external_message_id.into(),
            sender_external_id: Some("Uuser".into()),
            sender_display_name: Some("Mizu User".into()),
            sender_agent_id: None,
            message_type: "text".into(),
            content_text: Some(content.into()),
            quoted_message_id: None,
            quote_token: None,
            mentions: vec![],
            created_at,
        }
    }

    fn timestamp(seconds: i64) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
            + chrono::Duration::seconds(seconds)
    }

    #[tokio::test]
    async fn migration_0014_and_0015_apply_as_wal_migrations_without_secret_columns() {
        let (_dir, db) = wal_test_db().await;
        let journal_mode: String = sqlx::query_scalar("PRAGMA journal_mode")
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(journal_mode, "wal");

        let migration_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM _sqlx_migrations")
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(migration_count, 35);

        let columns = sqlx::query("PRAGMA table_info(line_channels)")
            .fetch_all(db.pool())
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.get::<String, _>("name"))
            .collect::<Vec<_>>();
        assert!(columns.contains(&"approval_actor_policy".to_string()));
        assert!(!columns.iter().any(|name| name.contains("secret")));
        assert!(!columns.iter().any(|name| name.contains("token")));
    }

    #[tokio::test]
    async fn project_crud_assignments_counts_and_line_channel_defaults_work() {
        let (_dir, db) = wal_test_db().await;
        let primary = create_test_agent(&db, "primary").await;
        let specialist = create_test_agent(&db, "specialist").await;
        let project = db
            .create_project(project_request("opensui"))
            .await
            .expect("create project");
        assert_eq!(
            project.start_confirmation_mode,
            ProjectStartConfirmationMode::AlwaysConfirm
        );
        assert_eq!(project.default_access_policy, AccessPolicy::AskFirst);

        let assignments = db
            .set_project_agents(
                &project.id,
                &[
                    ProjectAgentAssignmentInput {
                        agent_id: primary.id.clone(),
                        role_in_project: "lead".into(),
                        is_primary: true,
                    },
                    ProjectAgentAssignmentInput {
                        agent_id: specialist.id.clone(),
                        role_in_project: "reviewer".into(),
                        is_primary: false,
                    },
                ],
            )
            .await
            .expect("set project agents");
        assert_eq!(assignments.len(), 2);
        assert!(assignments
            .iter()
            .any(|a| a.agent_id == primary.id && a.is_primary));
        assert!(db
            .set_project_agents(
                &project.id,
                &[
                    ProjectAgentAssignmentInput {
                        agent_id: primary.id.clone(),
                        role_in_project: "lead".into(),
                        is_primary: true,
                    },
                    ProjectAgentAssignmentInput {
                        agent_id: specialist.id.clone(),
                        role_in_project: "lead".into(),
                        is_primary: true,
                    },
                ],
            )
            .await
            .is_err());

        let thread = db
            .create_thread(
                &primary.id,
                None,
                RelationshipToParent::Root,
                "Project thread",
                RuntimeInstructionsProfile::Orchestrator,
                AccessPolicy::AskFirst,
                "mock",
                "mock-model",
                "high",
                None,
                None,
                None,
            )
            .await
            .unwrap();
        sqlx::query("UPDATE threads SET project_id = ? WHERE id = ?")
            .bind(&project.id)
            .bind(&thread.id)
            .execute(db.pool())
            .await
            .unwrap();
        let group = create_group(&db, "Cproject", Some(project.id.clone())).await;
        assert_eq!(db.count_threads_for_project(&project.id).await.unwrap(), 1);
        assert_eq!(db.count_groups_for_project(&project.id).await.unwrap(), 1);
        assert_eq!(
            db.list_projects_for_agent(&primary.id).await.unwrap().len(),
            1
        );
        let summary = db.get_project_summary(&project.id).await.unwrap();
        assert_eq!(summary.thread_count, 1);
        assert_eq!(summary.external_group_count, 1);
        assert_eq!(summary.agents.len(), 2);

        let updated = db
            .update_project(
                &project.id,
                UpdateProjectRequest {
                    description: Some("updated".into()),
                    tags: Some(vec!["core".into(), "line".into()]),
                    ..UpdateProjectRequest::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(updated.description, "updated");
        assert_eq!(updated.tags, vec!["core", "line"]);

        let channel = db
            .create_line_channel(line_channel_request(Some(primary.id.clone())))
            .await
            .expect("create line channel");
        assert_eq!(channel.routing_mode, LineRoutingMode::Dedicated);
        assert_eq!(
            channel.approval_actor_policy,
            ApprovalActorPolicy::OwnerAndAllowedOnly
        );
        assert_eq!(
            channel.default_confirmation_mode,
            ProjectStartConfirmationMode::AlwaysConfirm
        );
        assert!(channel.enabled);
        assert!(!format!("{channel:?}").contains("super-secret"));

        let channel = db
            .update_line_channel(
                &channel.id,
                UpdateLineChannelRequest {
                    routing_mode: Some(LineRoutingMode::GroupHub),
                    mention_aliases: Some(vec!["@sui".into(), "@น้องหยดน้ำ".into()]),
                    ..UpdateLineChannelRequest::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(channel.routing_mode, LineRoutingMode::GroupHub);
        assert_eq!(channel.mention_aliases.len(), 2);
        assert_eq!(db.list_line_channels().await.unwrap().len(), 1);

        assert!(db
            .remove_project_agent(&project.id, &specialist.id)
            .await
            .unwrap());
        assert!(!db
            .remove_project_agent(&project.id, &specialist.id)
            .await
            .unwrap());
        assert_eq!(
            group.default_project_id.as_deref(),
            Some(project.id.as_str())
        );
        assert!(db.delete_line_channel(&channel.id).await.unwrap());
        assert!(db.delete_project(&project.id).await.unwrap());
        assert!(!db.delete_project(&project.id).await.unwrap());
    }

    #[tokio::test]
    async fn nullable_patch_fields_preserve_existing_values_and_json_null_writes_sql_null() {
        let (_dir, db) = wal_test_db().await;
        let agent = create_test_agent(&db, "patch-agent").await;
        let project = db
            .create_project(project_request("patch-project"))
            .await
            .unwrap();
        let channel = db
            .create_line_channel(line_channel_request(Some(agent.id.clone())))
            .await
            .unwrap();
        let group = create_group(&db, "Cpatch", Some(project.id.clone())).await;

        let preserved_channel = db
            .update_line_channel(&channel.id, UpdateLineChannelRequest::default())
            .await
            .unwrap();
        assert_eq!(
            preserved_channel.agent_id.as_deref(),
            Some(agent.id.as_str())
        );
        assert_eq!(preserved_channel.bot_user_id.as_deref(), Some("Ubot"));
        assert_eq!(
            preserved_channel.bot_display_name.as_deref(),
            Some("Sui Bot")
        );

        let cleared_channel = db
            .update_line_channel(
                &channel.id,
                UpdateLineChannelRequest {
                    agent_id: Some(None),
                    bot_user_id: Some(None),
                    bot_display_name: Some(None),
                    ..UpdateLineChannelRequest::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(cleared_channel.agent_id, None);
        assert_eq!(cleared_channel.bot_user_id, None);
        assert_eq!(cleared_channel.bot_display_name, None);

        let reset_channel = db
            .update_line_channel(
                &channel.id,
                UpdateLineChannelRequest {
                    agent_id: Some(Some(agent.id.clone())),
                    bot_user_id: Some(Some("Ubot2".into())),
                    bot_display_name: Some(Some("Sui Bot 2".into())),
                    ..UpdateLineChannelRequest::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(reset_channel.agent_id.as_deref(), Some(agent.id.as_str()));
        assert_eq!(reset_channel.bot_user_id.as_deref(), Some("Ubot2"));
        assert_eq!(reset_channel.bot_display_name.as_deref(), Some("Sui Bot 2"));

        let preserved_group = db
            .update_external_chat_group(&group.id, UpdateExternalChatGroupInput::default())
            .await
            .unwrap();
        assert_eq!(
            preserved_group.default_project_id.as_deref(),
            Some(project.id.as_str())
        );
        let cleared_group = db
            .update_external_chat_group(
                &group.id,
                UpdateExternalChatGroupInput {
                    default_project_id: Some(None),
                    ..UpdateExternalChatGroupInput::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(cleared_group.default_project_id, None);
        let reset_group = db
            .update_external_chat_group(
                &group.id,
                UpdateExternalChatGroupInput {
                    default_project_id: Some(Some(project.id.clone())),
                    ..UpdateExternalChatGroupInput::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(
            reset_group.default_project_id.as_deref(),
            Some(project.id.as_str())
        );

        assert!(db
            .update_project(
                &project.id,
                UpdateProjectRequest {
                    repo_path: Some("   ".into()),
                    ..UpdateProjectRequest::default()
                },
            )
            .await
            .is_err());
        let unchanged_project = db.get_project(&project.id).await.unwrap();
        assert_eq!(
            unchanged_project.repo_path,
            Some(format!("/repos/{}", project.slug))
        );
    }

    #[tokio::test]
    async fn concurrent_single_agent_upserts_both_survive() {
        let (_dir, db) = wal_test_db().await;
        let project = db
            .create_project(project_request("team-merge"))
            .await
            .unwrap();
        let first = create_test_agent(&db, "team-first").await;
        let second = create_test_agent(&db, "team-second").await;

        let db_first = db.clone();
        let db_second = db.clone();
        let project_first = project.id.clone();
        let project_second = project.id.clone();
        let first_id = first.id.clone();
        let second_id = second.id.clone();
        let (first_result, second_result) = tokio::join!(
            async move {
                db_first
                    .upsert_project_agent(
                        &project_first,
                        &first_id,
                        UpsertProjectAgentRequest {
                            role_in_project: Some("lead".into()),
                            ..UpsertProjectAgentRequest::default()
                        },
                    )
                    .await
            },
            async move {
                db_second
                    .upsert_project_agent(
                        &project_second,
                        &second_id,
                        UpsertProjectAgentRequest {
                            role_in_project: Some("reviewer".into()),
                            ..UpsertProjectAgentRequest::default()
                        },
                    )
                    .await
            }
        );
        first_result.unwrap();
        second_result.unwrap();

        let roster = db.list_project_agents(&project.id).await.unwrap();
        assert_eq!(roster.len(), 2);
        assert!(roster
            .iter()
            .any(|row| row.agent_id == first.id && row.role_in_project == "lead"));
        assert!(roster
            .iter()
            .any(|row| row.agent_id == second.id && row.role_in_project == "reviewer"));
    }

    #[tokio::test]
    async fn reupsert_same_agent_changes_role_and_preserves_other_fields() {
        let (_dir, db) = wal_test_db().await;
        let project = db
            .create_project(project_request("team-update"))
            .await
            .unwrap();
        let target = create_test_agent(&db, "target").await;
        let other = create_test_agent(&db, "other").await;
        db.upsert_project_agent(
            &project.id,
            &other.id,
            UpsertProjectAgentRequest {
                role_in_project: Some("observer".into()),
                ..UpsertProjectAgentRequest::default()
            },
        )
        .await
        .unwrap();
        let initial = db
            .upsert_project_agent(
                &project.id,
                &target.id,
                UpsertProjectAgentRequest {
                    role_in_project: Some("lead".into()),
                    is_primary: Some(true),
                    ..UpsertProjectAgentRequest::default()
                },
            )
            .await
            .unwrap();
        let initial_target = initial
            .iter()
            .find(|row| row.agent_id == target.id)
            .unwrap()
            .clone();
        let initial_other = initial
            .iter()
            .find(|row| row.agent_id == other.id)
            .unwrap()
            .clone();

        let updated = db
            .upsert_project_agent(
                &project.id,
                &target.id,
                UpsertProjectAgentRequest {
                    role_in_project: Some("reviewer".into()),
                    ..UpsertProjectAgentRequest::default()
                },
            )
            .await
            .unwrap();
        let updated_target = updated
            .iter()
            .find(|row| row.agent_id == target.id)
            .unwrap();
        assert_eq!(updated_target.role_in_project, "reviewer");
        assert!(updated_target.is_primary);
        assert_eq!(updated_target.created_at, initial_target.created_at);
        let updated_other = updated.iter().find(|row| row.agent_id == other.id).unwrap();
        assert_eq!(updated_other, &initial_other);

        let unchanged = db
            .upsert_project_agent(
                &project.id,
                &target.id,
                UpsertProjectAgentRequest::default(),
            )
            .await
            .unwrap();
        let unchanged_target = unchanged
            .iter()
            .find(|row| row.agent_id == target.id)
            .unwrap();
        assert_eq!(unchanged_target.role_in_project, "reviewer");
        assert!(unchanged_target.is_primary);

        let promoted = db
            .upsert_project_agent(
                &project.id,
                &other.id,
                UpsertProjectAgentRequest {
                    is_primary: Some(true),
                    ..UpsertProjectAgentRequest::default()
                },
            )
            .await
            .unwrap();
        let promoted_other = promoted
            .iter()
            .find(|row| row.agent_id == other.id)
            .unwrap();
        assert_eq!(promoted_other.role_in_project, "observer");
        assert!(promoted_other.is_primary);
    }

    #[tokio::test]
    async fn upsert_primary_rules_are_atomic_and_exact() {
        let (_dir, db) = wal_test_db().await;
        let project = db
            .create_project(project_request("team-primary"))
            .await
            .unwrap();
        let first = create_test_agent(&db, "primary-first").await;
        let second = create_test_agent(&db, "primary-second").await;

        let roster = db
            .upsert_project_agent(
                &project.id,
                &first.id,
                UpsertProjectAgentRequest {
                    make_primary_if_none: Some(true),
                    ..UpsertProjectAgentRequest::default()
                },
            )
            .await
            .unwrap();
        assert!(
            roster
                .iter()
                .find(|row| row.agent_id == first.id)
                .unwrap()
                .is_primary
        );
        assert_eq!(roster[0].role_in_project, "member");

        let roster = db
            .upsert_project_agent(
                &project.id,
                &second.id,
                UpsertProjectAgentRequest {
                    make_primary_if_none: Some(true),
                    ..UpsertProjectAgentRequest::default()
                },
            )
            .await
            .unwrap();
        assert!(
            !roster
                .iter()
                .find(|row| row.agent_id == second.id)
                .unwrap()
                .is_primary
        );

        let roster = db
            .upsert_project_agent(
                &project.id,
                &second.id,
                UpsertProjectAgentRequest {
                    is_primary: Some(true),
                    ..UpsertProjectAgentRequest::default()
                },
            )
            .await
            .unwrap();
        assert!(
            roster
                .iter()
                .find(|row| row.agent_id == second.id)
                .unwrap()
                .is_primary
        );
        assert!(
            !roster
                .iter()
                .find(|row| row.agent_id == first.id)
                .unwrap()
                .is_primary
        );
        assert_eq!(
            roster.iter().filter(|row| row.is_primary).count(),
            1,
            "exactly one primary must remain"
        );

        let roster = db
            .upsert_project_agent(
                &project.id,
                &first.id,
                UpsertProjectAgentRequest {
                    make_primary_if_none: Some(true),
                    ..UpsertProjectAgentRequest::default()
                },
            )
            .await
            .unwrap();
        assert!(
            !roster
                .iter()
                .find(|row| row.agent_id == first.id)
                .unwrap()
                .is_primary
        );

        let roster = db
            .upsert_project_agent(
                &project.id,
                &second.id,
                UpsertProjectAgentRequest {
                    is_primary: Some(false),
                    ..UpsertProjectAgentRequest::default()
                },
            )
            .await
            .unwrap();
        assert!(
            !roster
                .iter()
                .find(|row| row.agent_id == second.id)
                .unwrap()
                .is_primary
        );
        assert_eq!(roster.iter().filter(|row| row.is_primary).count(), 0);

        let roster = db
            .upsert_project_agent(
                &project.id,
                &second.id,
                UpsertProjectAgentRequest {
                    make_primary_if_none: Some(true),
                    ..UpsertProjectAgentRequest::default()
                },
            )
            .await
            .unwrap();
        assert!(
            roster
                .iter()
                .find(|row| row.agent_id == second.id)
                .unwrap()
                .is_primary
        );

        let roster = db
            .upsert_project_agent(
                &project.id,
                &second.id,
                UpsertProjectAgentRequest {
                    is_primary: Some(false),
                    make_primary_if_none: Some(true),
                    ..UpsertProjectAgentRequest::default()
                },
            )
            .await
            .unwrap();
        assert!(
            roster
                .iter()
                .find(|row| row.agent_id == second.id)
                .unwrap()
                .is_primary,
            "make_primary_if_none must run after the explicit demotion"
        );
    }

    #[tokio::test]
    async fn upsert_project_agent_reports_missing_project_or_agent() {
        let (_dir, db) = wal_test_db().await;
        let project = db
            .create_project(project_request("team-missing"))
            .await
            .unwrap();
        let agent = create_test_agent(&db, "existing-agent").await;

        let err = db
            .upsert_project_agent(
                "missing-project",
                &agent.id,
                UpsertProjectAgentRequest::default(),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, DbError::NotFound(message) if message == "project missing-project"));
        let err = db
            .upsert_project_agent(
                &project.id,
                "missing-agent",
                UpsertProjectAgentRequest::default(),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, DbError::NotFound(message) if message == "agent missing-agent"));
    }

    #[tokio::test]
    async fn webhook_event_claim_delete_reopens_retry_and_group_message_count_is_exact() {
        let (_dir, db) = wal_test_db().await;
        let group = create_group(&db, "Ccount", None).await;
        assert!(db
            .record_webhook_event_once("line", "evt-retry", None)
            .await
            .unwrap());
        assert!(db
            .delete_webhook_event_record("line", "evt-retry")
            .await
            .unwrap());
        assert!(db
            .record_webhook_event_once("line", "evt-retry", None)
            .await
            .unwrap());
        assert!(!db
            .record_webhook_event_once("line", "evt-retry", None)
            .await
            .unwrap());

        assert_eq!(
            db.count_external_messages_for_group(&group.id)
                .await
                .unwrap(),
            0
        );
        assert!(db
            .insert_external_chat_message_dedup(external_message(
                &group.id,
                "count-1",
                "count me",
                timestamp(1),
            ))
            .await
            .unwrap());
        assert_eq!(
            db.count_external_messages_for_group(&group.id)
                .await
                .unwrap(),
            1
        );
    }

    #[tokio::test]
    async fn webhook_group_upsert_and_shared_history_are_idempotent_across_agents() {
        let (_dir, db) = wal_test_db().await;
        let agent_a = create_test_agent(&db, "agent-a").await;
        let agent_b = create_test_agent(&db, "agent-b").await;
        let agent_c = create_test_agent(&db, "agent-c").await;
        let group = create_group(&db, "Cshared", None).await;

        assert!(db
            .record_webhook_event_once("line", "evt-1", None)
            .await
            .unwrap());
        assert!(!db
            .record_webhook_event_once("line", "evt-1", None)
            .await
            .unwrap());

        let first_id = group.id.clone();
        let first_created_at = group.created_at;
        let upserted = db
            .upsert_external_chat_group(UpsertExternalChatGroupInput {
                platform: "line".into(),
                external_group_id: "Cshared".into(),
                chat_type: "group".into(),
                title: Some("Engineering updated".into()),
                default_project_id: None,
                multi_project: true,
                retention_days: 45,
            })
            .await
            .unwrap();
        assert_eq!(upserted.id, first_id);
        assert_eq!(upserted.created_at, first_created_at);
        assert_eq!(upserted.title.as_deref(), Some("Engineering updated"));
        assert_eq!(upserted.retention_days, 45);

        for (sender, agent) in [("Ua", &agent_a), ("Ub", &agent_b), ("Uc", &agent_c)] {
            let mut input = external_message(
                &upserted.id,
                "same-line-message-id",
                "canonical shared group message",
                timestamp(10),
            );
            input.sender_external_id = Some(sender.into());
            input.sender_agent_id = Some(agent.id.clone());
            let inserted = db.insert_external_chat_message_dedup(input).await.unwrap();
            if sender == "Ua" {
                assert!(inserted);
            } else {
                assert!(!inserted, "duplicate observer must not create a second row");
            }
        }

        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM external_chat_messages WHERE group_id = ? AND external_message_id = 'same-line-message-id'",
        )
        .bind(&upserted.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(count, 1);
        let fts_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM external_chat_messages_fts WHERE group_id = ? AND content_text = 'canonical shared group message'",
        )
        .bind(&upserted.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(fts_count, 1);

        let concurrent_a = external_message(
            &upserted.id,
            "concurrent-shared-id",
            "concurrent canonical copy",
            timestamp(11),
        );
        let mut concurrent_b = concurrent_a.clone();
        concurrent_b.sender_agent_id = Some(agent_b.id.clone());
        let (insert_a, insert_b) = tokio::join!(
            db.insert_external_chat_message_dedup(concurrent_a),
            db.insert_external_chat_message_dedup(concurrent_b)
        );
        assert_eq!(
            [insert_a.unwrap(), insert_b.unwrap()]
                .into_iter()
                .filter(|inserted| *inserted)
                .count(),
            1,
            "concurrent observers must race into exactly one canonical row"
        );
        let concurrent_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM external_chat_messages WHERE group_id = ? AND external_message_id = 'concurrent-shared-id'",
        )
        .bind(&upserted.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(concurrent_count, 1);

        let canonical = db
            .find_external_message_by_external_id(&upserted.id, "same-line-message-id")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            canonical.sender_agent_id.as_deref(),
            Some(agent_a.id.as_str())
        );
        let refreshed = db.get_external_chat_group(&upserted.id).await.unwrap();
        assert_eq!(refreshed.last_message_at, Some(timestamp(11)));
    }

    #[tokio::test]
    async fn external_group_access_is_strictly_per_group_and_replaceable() {
        let (_dir, db) = wal_test_db().await;
        let allowed = create_test_agent(&db, "allowed").await;
        let stranger = create_test_agent(&db, "stranger").await;
        let group_one = create_group(&db, "Cone", None).await;
        let group_two = create_group(&db, "Ctwo", None).await;

        db.set_external_group_agent_access(&group_one.id, std::slice::from_ref(&allowed.id))
            .await
            .unwrap();
        assert!(db
            .agent_can_read_external_group(&group_one.id, &allowed.id)
            .await
            .unwrap());
        assert!(!db
            .agent_can_read_external_group(&group_one.id, &stranger.id)
            .await
            .unwrap());
        assert!(!db
            .agent_can_read_external_group(&group_two.id, &allowed.id)
            .await
            .unwrap());
        assert_eq!(
            db.list_external_group_agent_ids(&group_one.id)
                .await
                .unwrap(),
            vec![allowed.id.clone()]
        );

        db.set_external_group_agent_access(&group_one.id, std::slice::from_ref(&stranger.id))
            .await
            .unwrap();
        assert!(!db
            .agent_can_read_external_group(&group_one.id, &allowed.id)
            .await
            .unwrap());
        assert!(db
            .agent_can_read_external_group(&group_one.id, &stranger.id)
            .await
            .unwrap());
        db.set_external_group_agent_access(&group_one.id, &[])
            .await
            .unwrap();
        assert!(db
            .list_external_group_agent_ids(&group_one.id)
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn fts_search_supports_thai_english_sender_filters_and_hostile_input() {
        let (_dir, db) = wal_test_db().await;
        let group = create_group(&db, "Csearch", None).await;
        let mut thai =
            external_message(&group.id, "thai-1", "แก้บั๊กหน้า checkout ด่วนที่สุด", timestamp(1));
        thai.sender_display_name = Some("คุณมิizu".into());
        assert!(db.insert_external_chat_message_dedup(thai).await.unwrap());

        let mut english = external_message(
            &group.id,
            "en-1",
            "Fix checkout regression in the payment page",
            timestamp(2),
        );
        english.sender_display_name = Some("Alice".into());
        english.sender_external_id = Some("Ualice".into());
        assert!(db
            .insert_external_chat_message_dedup(english)
            .await
            .unwrap());
        assert!(db
            .insert_external_chat_message_dedup(external_message(
                &group.id,
                "punct-1",
                "emergency !!! breakpoint",
                timestamp(3),
            ))
            .await
            .unwrap());

        let thai_hits = db
            .search_external_messages_fts(&group.id, "แก้บั๊กหน้า checkout", None, 10)
            .await
            .expect("Thai FTS query must not error");
        assert!(thai_hits
            .iter()
            .any(|message| message.external_message_id == "thai-1"));

        let english_hits = db
            .search_external_messages_fts(&group.id, "checkout regression", Some("Alice"), 10)
            .await
            .expect("English sender-filtered FTS query must not error");
        assert_eq!(english_hits.len(), 1);
        assert_eq!(english_hits[0].external_message_id, "en-1");

        let hostile = db
            .search_external_messages_fts(&group.id, "foo\" OR (bar*", None, 10)
            .await;
        assert!(
            hostile.is_ok(),
            "hostile FTS syntax must be safely sanitized: {hostile:?}"
        );

        let punctuation_hits = db
            .search_external_messages_fts(&group.id, "!!!", None, 10)
            .await
            .expect("punctuation-only query must fall back cleanly");
        assert!(punctuation_hits
            .iter()
            .any(|message| message.external_message_id == "punct-1"));

        sqlx::query(
            "UPDATE external_chat_messages SET content_text = 'deploy invoice dashboard' WHERE group_id = ? AND external_message_id = 'en-1'",
        )
        .bind(&group.id)
        .execute(db.pool())
        .await
        .unwrap();
        assert!(db
            .search_external_messages_fts(&group.id, "checkout regression", None, 10)
            .await
            .unwrap()
            .iter()
            .all(|message| message.external_message_id != "en-1"));
        assert!(db
            .search_external_messages_fts(&group.id, "deploy invoice", None, 10)
            .await
            .unwrap()
            .iter()
            .any(|message| message.external_message_id == "en-1"));
    }

    #[tokio::test]
    async fn around_window_and_recent_pagination_are_stable_and_chronological() {
        let (_dir, db) = wal_test_db().await;
        let group = create_group(&db, "Cwindow", None).await;
        for index in 1..=7 {
            assert!(db
                .insert_external_chat_message_dedup(external_message(
                    &group.id,
                    &format!("m{index}"),
                    &format!("message {index}"),
                    timestamp(index),
                ))
                .await
                .unwrap());
        }
        let anchor = db
            .find_external_message_by_external_id(&group.id, "m4")
            .await
            .unwrap()
            .unwrap();
        let window = db
            .get_external_messages_around(&group.id, &anchor.id, 2, 2)
            .await
            .unwrap();
        assert_eq!(
            window
                .iter()
                .map(|message| message.external_message_id.as_str())
                .collect::<Vec<_>>(),
            vec!["m2", "m3", "m4", "m5", "m6"]
        );

        let recent = db
            .list_recent_external_messages(&group.id, 3, None)
            .await
            .unwrap();
        assert_eq!(
            recent
                .iter()
                .map(|message| message.external_message_id.as_str())
                .collect::<Vec<_>>(),
            vec!["m5", "m6", "m7"]
        );
        let before = db
            .list_recent_external_messages(&group.id, 2, Some(&anchor.id))
            .await
            .unwrap();
        assert_eq!(
            before
                .iter()
                .map(|message| message.external_message_id.as_str())
                .collect::<Vec<_>>(),
            vec!["m2", "m3"]
        );

        let tied_group = create_group(&db, "Cties", None).await;
        for index in 1..=5 {
            assert!(db
                .insert_external_chat_message_dedup(external_message(
                    &tied_group.id,
                    &format!("tie{index}"),
                    &format!("tied message {index}"),
                    timestamp(100),
                ))
                .await
                .unwrap());
        }
        let tied_anchor = db
            .find_external_message_by_external_id(&tied_group.id, "tie3")
            .await
            .unwrap()
            .unwrap();
        let tied_window = db
            .get_external_messages_around(&tied_group.id, &tied_anchor.id, 2, 2)
            .await
            .unwrap();
        assert_eq!(
            tied_window
                .iter()
                .map(|message| message.external_message_id.as_str())
                .collect::<Vec<_>>(),
            vec!["tie1", "tie2", "tie3", "tie4", "tie5"]
        );
    }

    #[tokio::test]
    async fn pending_action_resolution_is_single_winner_and_expiry_safe() {
        let (_dir, db) = wal_test_db().await;
        let agent = create_test_agent(&db, "approver-agent").await;
        let project = db
            .create_project(project_request("confirm-me"))
            .await
            .unwrap();
        let attention = db
            .create_attention_item(
                &agent.id,
                None,
                None,
                AttentionKind::CommandApproval,
                "Choose project",
                "Choose the project for this LINE request",
                &["approve".into(), "reject".into()],
            )
            .await
            .unwrap();

        let action = db
            .create_pending_channel_action(NewPendingChannelAction {
                platform: "line".into(),
                channel_id: None,
                group_id: None,
                external_chat_id: Some("Cconfirm".into()),
                agent_id: Some(agent.id.clone()),
                requester_external_id: "Urequester".into(),
                kind: "project_confirmation".into(),
                task_prompt: "fix checkout".into(),
                candidate_project_ids: vec![project.id.clone()],
                attention_item_id: Some(attention.id.clone()),
                quote_token: Some("quote-token".into()),
                expires_at: Some(Utc::now() + chrono::Duration::minutes(5)),
            })
            .await
            .unwrap();
        assert_eq!(action.status, PendingChannelActionStatus::Pending);
        assert_eq!(
            db.get_pending_channel_action_by_attention_item(&attention.id)
                .await
                .unwrap()
                .map(|row| row.id),
            Some(action.id.clone())
        );

        let now = Utc::now();
        let resolved = db
            .resolve_pending_channel_action_atomic(
                &action.id,
                PendingChannelActionStatus::Approved,
                Some(&project.id),
                "Uowner",
                now,
            )
            .await
            .unwrap()
            .expect("first resolver wins");
        assert_eq!(resolved.status, PendingChannelActionStatus::Approved);
        assert_eq!(
            resolved.selected_project_id.as_deref(),
            Some(project.id.as_str())
        );
        assert_eq!(resolved.resolved_by.as_deref(), Some("Uowner"));
        assert!(db
            .resolve_pending_channel_action_atomic(
                &action.id,
                PendingChannelActionStatus::Rejected,
                None,
                "Uother",
                Utc::now(),
            )
            .await
            .unwrap()
            .is_none());

        let concurrent = db
            .create_pending_channel_action(NewPendingChannelAction {
                platform: "line".into(),
                channel_id: None,
                group_id: None,
                external_chat_id: Some("Cconcurrent".into()),
                agent_id: Some(agent.id.clone()),
                requester_external_id: "Urequester".into(),
                kind: "project_confirmation".into(),
                task_prompt: "race test".into(),
                candidate_project_ids: vec![project.id.clone()],
                attention_item_id: None,
                quote_token: None,
                expires_at: Some(Utc::now() + chrono::Duration::minutes(5)),
            })
            .await
            .unwrap();
        let (first, second) = tokio::join!(
            db.resolve_pending_channel_action_atomic(
                &concurrent.id,
                PendingChannelActionStatus::Approved,
                Some(&project.id),
                "Uowner",
                Utc::now(),
            ),
            db.resolve_pending_channel_action_atomic(
                &concurrent.id,
                PendingChannelActionStatus::Rejected,
                None,
                "Uother",
                Utc::now(),
            )
        );
        let approved_won = first.unwrap().is_some();
        let rejected_won = second.unwrap().is_some();
        assert_ne!(
            approved_won, rejected_won,
            "concurrent double tap must have exactly one winner"
        );

        let expired = db
            .create_pending_channel_action(NewPendingChannelAction {
                platform: "line".into(),
                channel_id: None,
                group_id: None,
                external_chat_id: Some("Cexpired".into()),
                agent_id: Some(agent.id.clone()),
                requester_external_id: "Urequester".into(),
                kind: "project_confirmation".into(),
                task_prompt: "expired test".into(),
                candidate_project_ids: vec![project.id.clone()],
                attention_item_id: None,
                quote_token: None,
                expires_at: Some(Utc::now() - chrono::Duration::minutes(1)),
            })
            .await
            .unwrap();
        assert!(db
            .resolve_pending_channel_action_atomic(
                &expired.id,
                PendingChannelActionStatus::Approved,
                Some(&project.id),
                "Uowner",
                Utc::now(),
            )
            .await
            .unwrap()
            .is_none());
        assert_eq!(
            db.list_pending_channel_actions(Some(PendingChannelActionStatus::Approved))
                .await
                .unwrap()
                .len(),
            1 + usize::from(approved_won)
        );
    }

    #[tokio::test]
    async fn retention_pruning_removes_expired_messages_and_keeps_fts_synced() {
        let (_dir, db) = wal_test_db().await;
        let group = create_group(&db, "Cprune", None).await;
        sqlx::query("UPDATE external_chat_groups SET retention_days = 1 WHERE id = ?")
            .bind(&group.id)
            .execute(db.pool())
            .await
            .unwrap();
        assert!(db
            .insert_external_chat_message_dedup(external_message(
                &group.id,
                "old",
                "old prune target",
                Utc::now() - chrono::Duration::days(3),
            ))
            .await
            .unwrap());
        assert!(db
            .insert_external_chat_message_dedup(external_message(
                &group.id,
                "new",
                "fresh retained message",
                Utc::now(),
            ))
            .await
            .unwrap());

        assert_eq!(db.prune_expired_external_messages().await.unwrap(), 1);
        assert!(db
            .find_external_message_by_external_id(&group.id, "old")
            .await
            .unwrap()
            .is_none());
        assert!(db
            .find_external_message_by_external_id(&group.id, "new")
            .await
            .unwrap()
            .is_some());
        let fts_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM external_chat_messages_fts WHERE group_id = ?",
        )
        .bind(&group.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(fts_count, 1);
    }
}
