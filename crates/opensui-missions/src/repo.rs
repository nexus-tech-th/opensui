use chrono::{DateTime, Utc};
use opensui_db::Database;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Row, SqlitePool};
use uuid::Uuid;

use crate::confidence::{ConfidenceAssessment, ConfidenceDecision, ConfidenceLevel};
use crate::driver::{
    materialize_mission_item, path_globs_overlap, PlannedDependency, PlannedMissionItem,
};
use crate::error::{MissionError, MissionResult};
use crate::mission::{
    new_id, AttemptStatus, InboxStatus, LockMode, LockStatus, Mission, MissionAttempt, MissionItem,
    MissionItemKind, MissionItemStatus, MissionKind, MissionPlan, MissionStatus, ReviewStatus,
    VerificationStatus,
};
use crate::playbook::{PlaybookInvocationContext, PlaybookRun, PlaybookRunStatus};
use crate::stuck::{StuckSignal, StuckSignalKind};
use crate::takeover::{HumanTakeover, TakeoverStatus};

#[derive(Debug, Clone)]
pub struct MissionRepository {
    pool: SqlitePool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ticket {
    pub id: String,
    pub mission_id: String,
    pub mission_item_id: Option<String>,
    pub kind: String,
    pub external_system: Option<String>,
    pub external_id: Option<String>,
    pub title: String,
    pub status: String,
    pub confidence_level: Option<String>,
    pub payload: Value,
    pub unified_diff: Option<String>,
    pub coalesce_key: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub resolved_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TargetPathLock {
    pub id: String,
    pub repo_url: String,
    pub path_glob: String,
    pub owner_mission_item_id: String,
    pub owner_attempt_id: Option<String>,
    pub mode: LockMode,
    pub status: LockStatus,
    pub acquired_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
    pub released_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderCapability {
    pub id: String,
    pub provider: String,
    pub model: String,
    pub provider_family: String,
    pub reasoning_strength: String,
    pub coding_edit_strength: String,
    pub adversarial_review_strength: String,
    pub context_window: Option<u32>,
    pub vision_capability: String,
    pub tool_surface: Value,
    pub cost_mode: String,
    pub max_concurrency: Option<u32>,
    pub rate_limit: Value,
    pub role_overrides: Value,
    pub enabled: bool,
    pub probed_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredConfidenceAssessment {
    pub assessment: ConfidenceAssessment,
    pub mission_id: Option<String>,
    pub mission_item_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredStuckSignal {
    pub signal: StuckSignal,
    pub mission_item_id: Option<String>,
    pub thread_id: Option<String>,
    pub attempt_id: Option<String>,
    pub status: String,
    pub resolved_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct EnqueueResult {
    pub inbox_id: String,
    pub coalesced: bool,
    pub occurrence_count: u32,
}

impl MissionRepository {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    pub fn from_database(database: &Database) -> Self {
        Self {
            pool: database.pool().clone(),
        }
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    pub async fn insert_mission(&self, mission: &Mission) -> MissionResult<()> {
        sqlx::query(
            r#"
            INSERT INTO missions (
                id, kind, name, goal_prompt, owner_agent_id, orchestrator_thread_id, status,
                config_json, policy_json, target_repos_json, confidence_score, confidence_level,
                current_plan_version, last_progress_at, next_wake_at, completed_at, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&mission.id)
        .bind(mission.kind.as_str())
        .bind(&mission.name)
        .bind(&mission.goal_prompt)
        .bind(&mission.owner_agent_id)
        .bind(&mission.orchestrator_thread_id)
        .bind(mission.status.as_str())
        .bind(json_string(&mission.config)?)
        .bind(json_string(&mission.policy)?)
        .bind(json_string(&mission.target_repos)?)
        .bind(mission.confidence_score)
        .bind(&mission.confidence_level)
        .bind(mission.current_plan_version as i64)
        .bind(mission.last_progress_at.map(fmt_dt))
        .bind(mission.next_wake_at.map(fmt_dt))
        .bind(mission.completed_at.map(fmt_dt))
        .bind(fmt_dt(mission.created_at))
        .bind(fmt_dt(mission.updated_at))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn get_mission(&self, mission_id: &str) -> MissionResult<Mission> {
        let row = sqlx::query("SELECT * FROM missions WHERE id = ?")
            .bind(mission_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| MissionError::NotFound(format!("mission {mission_id}")))?;
        row_to_mission(row)
    }

    pub async fn list_missions(&self) -> MissionResult<Vec<Mission>> {
        let rows = sqlx::query("SELECT * FROM missions ORDER BY created_at ASC")
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter().map(row_to_mission).collect()
    }

    pub async fn update_mission_status(
        &self,
        mission_id: &str,
        status: MissionStatus,
        now: DateTime<Utc>,
    ) -> MissionResult<()> {
        let completed_at = status.is_terminal().then(|| fmt_dt(now));
        sqlx::query(
            "UPDATE missions SET status = ?, updated_at = ?, completed_at = COALESCE(?, completed_at) WHERE id = ?",
        )
        .bind(status.as_str())
        .bind(fmt_dt(now))
        .bind(completed_at)
        .bind(mission_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn upsert_mission_item(&self, item: &MissionItem) -> MissionResult<()> {
        let mut tx = self.pool.begin().await?;
        upsert_item_tx(&mut tx, item).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn upsert_planned_items(
        &self,
        mission: &Mission,
        planned_items: &[PlannedMissionItem],
        now: DateTime<Utc>,
    ) -> MissionResult<Vec<MissionItem>> {
        let mut tx = self.pool.begin().await?;
        let materialized: Vec<MissionItem> = planned_items
            .iter()
            .map(|planned| materialize_mission_item(&mission.id, planned, now))
            .collect();
        for item in &materialized {
            upsert_item_tx(&mut tx, item).await?;
        }

        for item in &materialized {
            let persisted_item_id: Option<String> = sqlx::query_scalar(
                "SELECT id FROM mission_items WHERE mission_id = ? AND item_key = ?",
            )
            .bind(&item.mission_id)
            .bind(&item.item_key)
            .fetch_optional(&mut *tx)
            .await?;
            for depends_on_key in &item.depends_on {
                let dependency_id: Option<String> = sqlx::query_scalar(
                    "SELECT id FROM mission_items WHERE mission_id = ? AND item_key = ?",
                )
                .bind(&item.mission_id)
                .bind(depends_on_key)
                .fetch_optional(&mut *tx)
                .await?;
                if let (Some(item_id), Some(dependency_id)) = (&persisted_item_id, dependency_id) {
                    insert_dependency_tx(&mut tx, item_id, &dependency_id, "BLOCKS", now).await?;
                }
            }
        }
        tx.commit().await?;

        let mut persisted = Vec::new();
        for item in &materialized {
            persisted.push(
                self.get_mission_item_by_key(&mission.id, &item.item_key)
                    .await?,
            );
        }
        Ok(persisted)
    }

    pub async fn get_mission_item(&self, item_id: &str) -> MissionResult<MissionItem> {
        let row = sqlx::query("SELECT * FROM mission_items WHERE id = ?")
            .bind(item_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| MissionError::NotFound(format!("mission item {item_id}")))?;
        row_to_item(row)
    }

    pub async fn get_mission_item_by_key(
        &self,
        mission_id: &str,
        item_key: &str,
    ) -> MissionResult<MissionItem> {
        let row = sqlx::query("SELECT * FROM mission_items WHERE mission_id = ? AND item_key = ?")
            .bind(mission_id)
            .bind(item_key)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| {
                MissionError::NotFound(format!("mission item {mission_id}/{item_key}"))
            })?;
        row_to_item(row)
    }

    pub async fn list_mission_items(&self, mission_id: &str) -> MissionResult<Vec<MissionItem>> {
        let rows = sqlx::query(
            "SELECT * FROM mission_items WHERE mission_id = ? ORDER BY layer_rank ASC, priority DESC, item_key ASC",
        )
        .bind(mission_id)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(row_to_item).collect()
    }

    pub async fn update_mission_item_status(
        &self,
        item_id: &str,
        status: MissionItemStatus,
        now: DateTime<Utc>,
    ) -> MissionResult<()> {
        sqlx::query("UPDATE mission_items SET status = ?, updated_at = ? WHERE id = ?")
            .bind(status.as_str())
            .bind(fmt_dt(now))
            .bind(item_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Guarded status transition that can never resurrect a terminal item. A fast child
    /// can reconcile its item to DONE/FAILED/CANCELLED before the dispatcher's post-spawn
    /// bookkeeping lands; without the non-terminal SQL guard that late write would
    /// overwrite the terminal state back to DELEGATED and strand the mission forever.
    /// Returns whether the transition was applied.
    pub async fn update_mission_item_status_if_not_terminal(
        &self,
        item_id: &str,
        status: MissionItemStatus,
        now: DateTime<Utc>,
    ) -> MissionResult<bool> {
        let result = sqlx::query(
            "UPDATE mission_items SET status = ?, updated_at = ? WHERE id = ? AND status NOT IN ('DONE', 'FAILED', 'CANCELLED', 'BLOCKED_NEEDS_HUMAN')",
        )
        .bind(status.as_str())
        .bind(fmt_dt(now))
        .bind(item_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn list_dependencies(&self, item_id: &str) -> MissionResult<Vec<PlannedDependency>> {
        let rows = sqlx::query(
            r#"
            SELECT child.item_key AS item_key, parent.item_key AS depends_on_item_key, edge.dependency_kind
            FROM mission_item_dependencies edge
            JOIN mission_items child ON child.id = edge.mission_item_id
            JOIN mission_items parent ON parent.id = edge.depends_on_item_id
            WHERE edge.mission_item_id = ?
            "#,
        )
        .bind(item_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| PlannedDependency {
                item_key: row.get("item_key"),
                depends_on_item_key: row.get("depends_on_item_key"),
                dependency_kind: row.get("dependency_kind"),
            })
            .collect())
    }

    pub async fn insert_mission_attempt(&self, attempt: &MissionAttempt) -> MissionResult<()> {
        sqlx::query(
            r#"
            INSERT INTO mission_attempts (
                id, mission_item_id, delegated_task_id, ticket_id, provider, model, role, status,
                context_pack_id, output_json, cost_usage_json, started_at, finished_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&attempt.id)
        .bind(&attempt.mission_item_id)
        .bind(&attempt.delegated_task_id)
        .bind(&attempt.ticket_id)
        .bind(&attempt.provider)
        .bind(&attempt.model)
        .bind(&attempt.role)
        .bind(attempt.status.as_str())
        .bind(&attempt.context_pack_id)
        .bind(optional_json_string(attempt.output.as_ref())?)
        .bind(json_string(&attempt.cost_usage)?)
        .bind(fmt_dt(attempt.started_at))
        .bind(attempt.finished_at.map(fmt_dt))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn finish_mission_attempt(
        &self,
        attempt_id: &str,
        status: AttemptStatus,
        output: Option<Value>,
        now: DateTime<Utc>,
    ) -> MissionResult<()> {
        sqlx::query(
            "UPDATE mission_attempts SET status = ?, output_json = ?, finished_at = ? WHERE id = ?",
        )
        .bind(status.as_str())
        .bind(optional_json_string(output.as_ref())?)
        .bind(fmt_dt(now))
        .bind(attempt_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn get_mission_attempt(&self, attempt_id: &str) -> MissionResult<MissionAttempt> {
        let row = sqlx::query("SELECT * FROM mission_attempts WHERE id = ?")
            .bind(attempt_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| MissionError::NotFound(format!("mission attempt {attempt_id}")))?;
        row_to_attempt(row)
    }

    pub async fn list_item_attempts(&self, item_id: &str) -> MissionResult<Vec<MissionAttempt>> {
        let rows = sqlx::query(
            "SELECT * FROM mission_attempts WHERE mission_item_id = ? ORDER BY started_at ASC",
        )
        .bind(item_id)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(row_to_attempt).collect()
    }

    pub async fn insert_mission_plan(&self, plan: &MissionPlan) -> MissionResult<()> {
        sqlx::query(
            r#"
            INSERT INTO mission_plans (
                id, mission_id, version, status, planner_thread_id, plan_md, dag_json,
                confidence_assessment_id, approved_by, approved_at, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&plan.id)
        .bind(&plan.mission_id)
        .bind(plan.version as i64)
        .bind(plan.status.as_str())
        .bind(&plan.planner_thread_id)
        .bind(&plan.plan_md)
        .bind(json_string(&plan.dag)?)
        .bind(&plan.confidence_assessment_id)
        .bind(&plan.approved_by)
        .bind(plan.approved_at.map(fmt_dt))
        .bind(fmt_dt(plan.created_at))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn get_mission_plan(
        &self,
        mission_id: &str,
        version: u32,
    ) -> MissionResult<MissionPlan> {
        let row = sqlx::query("SELECT * FROM mission_plans WHERE mission_id = ? AND version = ?")
            .bind(mission_id)
            .bind(version as i64)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| {
                MissionError::NotFound(format!("mission plan {mission_id}/v{version}"))
            })?;
        row_to_plan(row)
    }

    pub async fn latest_mission_plan(
        &self,
        mission_id: &str,
    ) -> MissionResult<Option<MissionPlan>> {
        let row = sqlx::query(
            "SELECT * FROM mission_plans WHERE mission_id = ? ORDER BY version DESC LIMIT 1",
        )
        .bind(mission_id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(row_to_plan).transpose()
    }

    pub async fn record_mission_event(
        &self,
        mission_id: &str,
        mission_item_id: Option<&str>,
        event_type: &str,
        payload: Value,
        created_by: &str,
        now: DateTime<Utc>,
    ) -> MissionResult<i64> {
        if created_by == "user" && event_type.starts_with("SYSTEM_") {
            return Err(MissionError::Validation(
                "system mission events cannot be attributed to the user".to_string(),
            ));
        }
        sqlx::query(
            r#"
            INSERT INTO mission_events (mission_id, mission_item_id, event_type, inbox_entry_id, payload_json, created_by, created_at)
            VALUES (?, ?, ?, NULL, ?, ?, ?)
            "#,
        )
        .bind(mission_id)
        .bind(mission_item_id)
        .bind(event_type)
        .bind(json_string(&payload)?)
        .bind(created_by)
        .bind(fmt_dt(now))
        .execute(&self.pool)
        .await?;
        let seq: i64 = sqlx::query_scalar("SELECT last_insert_rowid()")
            .fetch_one(&self.pool)
            .await?;
        Ok(seq)
    }

    pub async fn enqueue_inbox(
        &self,
        mission_id: &str,
        mission_item_id: Option<&str>,
        event_type: &str,
        coalesce_key: Option<&str>,
        payload: Value,
        now: DateTime<Utc>,
    ) -> MissionResult<EnqueueResult> {
        let mut tx = self.pool.begin().await?;
        if let Some(key) = coalesce_key {
            let existing = sqlx::query(
                r#"
                SELECT id, occurrence_count FROM mission_inbox
                WHERE mission_id = ? AND coalesce_key = ? AND status = 'PENDING'
                "#,
            )
            .bind(mission_id)
            .bind(key)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some(row) = existing {
                let id: String = row.get("id");
                let count: i64 = row.get("occurrence_count");
                let next = count as u32 + 1;
                sqlx::query(
                    "UPDATE mission_inbox SET occurrence_count = ?, payload_json = ?, last_seen_at = ? WHERE id = ?",
                )
                .bind(next as i64)
                .bind(json_string(&payload)?)
                .bind(fmt_dt(now))
                .bind(&id)
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;
                return Ok(EnqueueResult {
                    inbox_id: id,
                    coalesced: true,
                    occurrence_count: next,
                });
            }
        }

        let id = new_id("inb");
        sqlx::query(
            r#"
            INSERT INTO mission_inbox (
                id, mission_id, mission_item_id, event_type, coalesce_key, payload_json,
                occurrence_count, status, first_seen_at, last_seen_at, dispatched_at
            ) VALUES (?, ?, ?, ?, ?, ?, 1, 'PENDING', ?, ?, NULL)
            "#,
        )
        .bind(&id)
        .bind(mission_id)
        .bind(mission_item_id)
        .bind(event_type)
        .bind(coalesce_key)
        .bind(json_string(&payload)?)
        .bind(fmt_dt(now))
        .bind(fmt_dt(now))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(EnqueueResult {
            inbox_id: id,
            coalesced: false,
            occurrence_count: 1,
        })
    }

    pub async fn drain_inbox(
        &self,
        mission_id: &str,
        now: DateTime<Utc>,
    ) -> MissionResult<Vec<crate::mission::MissionEvent>> {
        let mut tx = self.pool.begin().await?;
        let rows = sqlx::query(
            "SELECT * FROM mission_inbox WHERE mission_id = ? AND status = 'PENDING' ORDER BY first_seen_at ASC, id ASC",
        )
        .bind(mission_id)
        .fetch_all(&mut *tx)
        .await?;
        let mut events = Vec::new();
        for row in rows {
            let inbox = row_to_inbox(row)?;
            let payload = json_string(&inbox.payload)?;
            sqlx::query(
                r#"
                INSERT INTO mission_events (mission_id, mission_item_id, event_type, inbox_entry_id, payload_json, created_by, created_at)
                VALUES (?, ?, ?, ?, ?, 'system', ?)
                "#,
            )
            .bind(&inbox.mission_id)
            .bind(&inbox.mission_item_id)
            .bind(&inbox.event_type)
            .bind(&inbox.id)
            .bind(&payload)
            .bind(fmt_dt(now))
            .execute(&mut *tx)
            .await?;
            let seq: i64 = sqlx::query_scalar("SELECT last_insert_rowid()")
                .fetch_one(&mut *tx)
                .await?;
            sqlx::query(
                "UPDATE mission_inbox SET status = 'DISPATCHED', dispatched_at = ? WHERE id = ?",
            )
            .bind(fmt_dt(now))
            .bind(&inbox.id)
            .execute(&mut *tx)
            .await?;
            events.push(crate::mission::MissionEvent {
                seq,
                mission_id: inbox.mission_id,
                mission_item_id: inbox.mission_item_id,
                event_type: inbox.event_type,
                inbox_entry_id: Some(inbox.id),
                payload: inbox.payload,
                created_by: "system".to_string(),
                created_at: now,
            });
        }
        tx.commit().await?;
        Ok(events)
    }

    pub async fn list_mission_events(
        &self,
        mission_id: &str,
    ) -> MissionResult<Vec<crate::mission::MissionEvent>> {
        let rows =
            sqlx::query("SELECT * FROM mission_events WHERE mission_id = ? ORDER BY seq ASC")
                .bind(mission_id)
                .fetch_all(&self.pool)
                .await?;
        rows.into_iter().map(row_to_event).collect()
    }

    pub async fn upsert_ticket(&self, ticket: &Ticket) -> MissionResult<()> {
        sqlx::query(
            r#"
            INSERT INTO tickets (
                id, mission_id, mission_item_id, kind, external_system, external_id, title, status,
                confidence_level, payload_json, unified_diff, coalesce_key, created_at, updated_at, resolved_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(mission_id, coalesce_key) DO UPDATE SET
                mission_item_id = COALESCE(excluded.mission_item_id, tickets.mission_item_id),
                title = excluded.title,
                status = excluded.status,
                confidence_level = excluded.confidence_level,
                payload_json = excluded.payload_json,
                unified_diff = excluded.unified_diff,
                updated_at = excluded.updated_at,
                resolved_at = excluded.resolved_at
            "#,
        )
        .bind(&ticket.id)
        .bind(&ticket.mission_id)
        .bind(&ticket.mission_item_id)
        .bind(&ticket.kind)
        .bind(&ticket.external_system)
        .bind(&ticket.external_id)
        .bind(&ticket.title)
        .bind(&ticket.status)
        .bind(&ticket.confidence_level)
        .bind(json_string(&ticket.payload)?)
        .bind(&ticket.unified_diff)
        .bind(&ticket.coalesce_key)
        .bind(fmt_dt(ticket.created_at))
        .bind(fmt_dt(ticket.updated_at))
        .bind(ticket.resolved_at.map(fmt_dt))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn get_ticket(&self, ticket_id: &str) -> MissionResult<Ticket> {
        let row = sqlx::query("SELECT * FROM tickets WHERE id = ?")
            .bind(ticket_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| MissionError::NotFound(format!("ticket {ticket_id}")))?;
        row_to_ticket(row)
    }

    pub async fn update_ticket_status(
        &self,
        ticket_id: &str,
        status: &str,
        now: DateTime<Utc>,
    ) -> MissionResult<()> {
        let resolved_at = matches!(status, "RESOLVED" | "CANCELLED").then(|| fmt_dt(now));
        sqlx::query("UPDATE tickets SET status = ?, updated_at = ?, resolved_at = COALESCE(?, resolved_at) WHERE id = ?")
            .bind(status)
            .bind(fmt_dt(now))
            .bind(resolved_at)
            .bind(ticket_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn list_tickets(&self, mission_id: &str) -> MissionResult<Vec<Ticket>> {
        let rows =
            sqlx::query("SELECT * FROM tickets WHERE mission_id = ? ORDER BY created_at ASC")
                .bind(mission_id)
                .fetch_all(&self.pool)
                .await?;
        rows.into_iter().map(row_to_ticket).collect()
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn acquire_target_path_locks(
        &self,
        repo_url: &str,
        owner_mission_item_id: &str,
        owner_attempt_id: Option<&str>,
        path_globs: &[String],
        mode: LockMode,
        expires_at: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> MissionResult<Vec<TargetPathLock>> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "UPDATE target_path_locks SET status = 'RELEASED', released_at = ? WHERE status = 'ACTIVE' AND expires_at IS NOT NULL AND expires_at <= ?",
        )
        .bind(fmt_dt(now))
        .bind(fmt_dt(now))
        .execute(&mut *tx)
        .await?;
        let rows =
            sqlx::query("SELECT * FROM target_path_locks WHERE repo_url = ? AND status = 'ACTIVE'")
                .bind(repo_url)
                .fetch_all(&mut *tx)
                .await?;
        let active: Vec<TargetPathLock> = rows
            .into_iter()
            .map(row_to_lock)
            .collect::<MissionResult<_>>()?;

        for requested in path_globs {
            for existing in &active {
                let compatible_shared_reads =
                    mode == LockMode::SharedRead && existing.mode == LockMode::SharedRead;
                if !compatible_shared_reads && path_globs_overlap(requested, &existing.path_glob) {
                    return Err(MissionError::Validation(format!(
                        "target path lock conflict: '{requested}' overlaps '{}' held by item {}",
                        existing.path_glob, existing.owner_mission_item_id
                    )));
                }
            }
        }

        let mut locks = Vec::new();
        for path in path_globs {
            let lock = TargetPathLock {
                id: new_id("lck"),
                repo_url: repo_url.to_string(),
                path_glob: path.clone(),
                owner_mission_item_id: owner_mission_item_id.to_string(),
                owner_attempt_id: owner_attempt_id.map(ToOwned::to_owned),
                mode,
                status: LockStatus::Active,
                acquired_at: now,
                expires_at,
                released_at: None,
            };
            sqlx::query(
                r#"
                INSERT INTO target_path_locks (
                    id, repo_url, path_glob, owner_mission_item_id, owner_attempt_id, mode, status,
                    acquired_at, expires_at, released_at
                ) VALUES (?, ?, ?, ?, ?, ?, 'ACTIVE', ?, ?, NULL)
                "#,
            )
            .bind(&lock.id)
            .bind(&lock.repo_url)
            .bind(&lock.path_glob)
            .bind(&lock.owner_mission_item_id)
            .bind(&lock.owner_attempt_id)
            .bind(mode.as_str())
            .bind(fmt_dt(now))
            .bind(expires_at.map(fmt_dt))
            .execute(&mut *tx)
            .await?;
            locks.push(lock);
        }
        tx.commit().await?;
        Ok(locks)
    }

    pub async fn release_locks_for_attempt(
        &self,
        attempt_id: &str,
        now: DateTime<Utc>,
    ) -> MissionResult<u64> {
        let result = sqlx::query(
            "UPDATE target_path_locks SET status = 'RELEASED', released_at = ? WHERE owner_attempt_id = ? AND status = 'ACTIVE'",
        )
        .bind(fmt_dt(now))
        .bind(attempt_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    pub async fn active_target_path_locks(
        &self,
        repo_url: &str,
    ) -> MissionResult<Vec<TargetPathLock>> {
        let rows = sqlx::query(
            "SELECT * FROM target_path_locks WHERE repo_url = ? AND status = 'ACTIVE' ORDER BY acquired_at ASC",
        )
        .bind(repo_url)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(row_to_lock).collect()
    }

    pub async fn upsert_provider_capability(
        &self,
        capability: &ProviderCapability,
    ) -> MissionResult<()> {
        sqlx::query(
            r#"
            INSERT INTO provider_capabilities (
                id, provider, model, provider_family, reasoning_strength, coding_edit_strength,
                adversarial_review_strength, context_window, vision_capability, tool_surface_json,
                cost_mode, max_concurrency, rate_limit_json, role_overrides_json, enabled, probed_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(provider, model) DO UPDATE SET
                provider_family = excluded.provider_family,
                reasoning_strength = excluded.reasoning_strength,
                coding_edit_strength = excluded.coding_edit_strength,
                adversarial_review_strength = excluded.adversarial_review_strength,
                context_window = excluded.context_window,
                vision_capability = excluded.vision_capability,
                tool_surface_json = excluded.tool_surface_json,
                cost_mode = excluded.cost_mode,
                max_concurrency = excluded.max_concurrency,
                rate_limit_json = excluded.rate_limit_json,
                role_overrides_json = excluded.role_overrides_json,
                enabled = excluded.enabled,
                probed_at = excluded.probed_at,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(&capability.id)
        .bind(&capability.provider)
        .bind(&capability.model)
        .bind(&capability.provider_family)
        .bind(&capability.reasoning_strength)
        .bind(&capability.coding_edit_strength)
        .bind(&capability.adversarial_review_strength)
        .bind(capability.context_window.map(|value| value as i64))
        .bind(&capability.vision_capability)
        .bind(json_string(&capability.tool_surface)?)
        .bind(&capability.cost_mode)
        .bind(capability.max_concurrency.map(|value| value as i64))
        .bind(json_string(&capability.rate_limit)?)
        .bind(json_string(&capability.role_overrides)?)
        .bind(capability.enabled)
        .bind(capability.probed_at.map(fmt_dt))
        .bind(fmt_dt(capability.updated_at))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn list_provider_capabilities(&self) -> MissionResult<Vec<ProviderCapability>> {
        let rows = sqlx::query("SELECT * FROM provider_capabilities ORDER BY provider, model")
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter().map(row_to_provider_capability).collect()
    }

    pub async fn record_confidence_assessment(
        &self,
        mission_id: Option<&str>,
        mission_item_id: Option<&str>,
        assessment: &ConfidenceAssessment,
    ) -> MissionResult<()> {
        sqlx::query(
            r#"
            INSERT INTO confidence_assessments (
                id, mission_id, mission_item_id, stage, model_reported_level, level, deterministic_score,
                components_json, red_flags_json, open_questions_json, decision, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&assessment.id)
        .bind(mission_id)
        .bind(mission_item_id)
        .bind(&assessment.stage)
        .bind(assessment.model_reported_level.map(|level| level.as_str()))
        .bind(assessment.level.as_str())
        .bind(assessment.score)
        .bind(json_string(&assessment.components)?)
        .bind(json_string(&assessment.red_flags)?)
        .bind(json_string(&assessment.open_questions)?)
        .bind(assessment.decision.as_str())
        .bind(fmt_dt(assessment.created_at))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn list_confidence_assessments(
        &self,
        mission_id: &str,
    ) -> MissionResult<Vec<StoredConfidenceAssessment>> {
        let rows = sqlx::query(
            "SELECT * FROM confidence_assessments WHERE mission_id = ? ORDER BY created_at ASC",
        )
        .bind(mission_id)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(row_to_confidence).collect()
    }

    pub async fn record_stuck_signal(
        &self,
        mission_item_id: Option<&str>,
        thread_id: Option<&str>,
        attempt_id: Option<&str>,
        signal: &StuckSignal,
    ) -> MissionResult<()> {
        sqlx::query(
            r#"
            INSERT INTO stuck_signals (
                id, mission_item_id, thread_id, attempt_id, signal_kind, severity, score_penalty,
                fingerprint, evidence_json, status, first_seen_at, last_seen_at, resolved_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 'OPEN', ?, ?, NULL)
            "#,
        )
        .bind(&signal.id)
        .bind(mission_item_id)
        .bind(thread_id)
        .bind(attempt_id)
        .bind(signal.kind.as_str())
        .bind(signal.severity.as_str())
        .bind(signal.score_penalty)
        .bind(&signal.fingerprint)
        .bind(json_string(&signal.evidence)?)
        .bind(fmt_dt(signal.first_seen_at))
        .bind(fmt_dt(signal.last_seen_at))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn list_open_stuck_signals(
        &self,
        thread_id: Option<&str>,
    ) -> MissionResult<Vec<StoredStuckSignal>> {
        let rows = if let Some(thread_id) = thread_id {
            sqlx::query(
                "SELECT * FROM stuck_signals WHERE status = 'OPEN' AND thread_id = ? ORDER BY last_seen_at DESC",
            )
            .bind(thread_id)
            .fetch_all(&self.pool)
            .await?
        } else {
            sqlx::query(
                "SELECT * FROM stuck_signals WHERE status = 'OPEN' ORDER BY last_seen_at DESC",
            )
            .fetch_all(&self.pool)
            .await?
        };
        rows.into_iter().map(row_to_stuck).collect()
    }

    pub async fn resolve_stuck_signal(
        &self,
        signal_id: &str,
        now: DateTime<Utc>,
    ) -> MissionResult<()> {
        sqlx::query("UPDATE stuck_signals SET status = 'RESOLVED', resolved_at = ? WHERE id = ?")
            .bind(fmt_dt(now))
            .bind(signal_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn insert_human_takeover(&self, takeover: &HumanTakeover) -> MissionResult<()> {
        sqlx::query(
            r#"
            INSERT INTO human_takeovers (
                id, thread_id, mission_item_id, status, before_checkpoint_ref, after_checkpoint_ref,
                takeover_delta_json, user_note, started_at, completed_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&takeover.id)
        .bind(&takeover.thread_id)
        .bind(&takeover.mission_item_id)
        .bind(takeover.status.as_str())
        .bind(&takeover.before_checkpoint_ref)
        .bind(&takeover.after_checkpoint_ref)
        .bind(optional_json_string(takeover.takeover_delta.as_ref())?)
        .bind(&takeover.user_note)
        .bind(fmt_dt(takeover.started_at))
        .bind(takeover.completed_at.map(fmt_dt))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn update_human_takeover(&self, takeover: &HumanTakeover) -> MissionResult<()> {
        sqlx::query(
            r#"
            UPDATE human_takeovers SET
                status = ?, before_checkpoint_ref = ?, after_checkpoint_ref = ?, takeover_delta_json = ?,
                user_note = ?, completed_at = ?
            WHERE id = ?
            "#,
        )
        .bind(takeover.status.as_str())
        .bind(&takeover.before_checkpoint_ref)
        .bind(&takeover.after_checkpoint_ref)
        .bind(optional_json_string(takeover.takeover_delta.as_ref())?)
        .bind(&takeover.user_note)
        .bind(takeover.completed_at.map(fmt_dt))
        .bind(&takeover.id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn get_human_takeover(&self, takeover_id: &str) -> MissionResult<HumanTakeover> {
        let row = sqlx::query("SELECT * FROM human_takeovers WHERE id = ?")
            .bind(takeover_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| MissionError::NotFound(format!("human takeover {takeover_id}")))?;
        row_to_takeover(row)
    }

    pub async fn insert_playbook_run(
        &self,
        mission_id: Option<&str>,
        thread_id: Option<&str>,
        run: &PlaybookRun,
        invocation_context: Option<&PlaybookInvocationContext>,
    ) -> MissionResult<()> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        self.insert_playbook_run_in_tx(&mut tx, mission_id, thread_id, run, invocation_context)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn insert_playbook_run_in_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        mission_id: Option<&str>,
        thread_id: Option<&str>,
        run: &PlaybookRun,
        invocation_context: Option<&PlaybookInvocationContext>,
    ) -> MissionResult<()> {
        let checkpoint = run.checkpoint(Utc::now())?;
        sqlx::query(
            r#"
            INSERT INTO playbook_runs (
                id, mission_id, thread_id, playbook_id, playbook_version, ir_json, inputs_json,
                status, checkpoint_json, outputs_json, error, started_at, finished_at, created_at, updated_at,
                invocation_context_json, checkpoint_version
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, NULL, ?, ?, ?, ?)
            "#,
        )
        .bind(&run.id)
        .bind(mission_id)
        .bind(thread_id)
        .bind(&run.ir.id)
        .bind(&run.ir.version)
        .bind(json_string(&run.ir)?)
        .bind(json_string(&run.inputs)?)
        .bind(run.status.as_str())
        .bind(json_string(&checkpoint)?)
        .bind(json_string(&run.outputs)?)
        .bind(fmt_dt(run.created_at))
        .bind(fmt_dt(run.created_at))
        .bind(fmt_dt(run.updated_at))
        .bind(optional_json_string(invocation_context)?)
        .bind(run.checkpoint_version as i64)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    /// Compare-and-set a playbook checkpoint previously read at `run.checkpoint_version`.
    /// Returns the new durable version. Every engine state transition must use this
    /// fencing write rather than replacing the checkpoint unconditionally.
    pub async fn update_playbook_run_if_not_terminal(
        &self,
        run: &PlaybookRun,
        error: Option<&str>,
    ) -> MissionResult<u64> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let version = self
            .update_playbook_run_tx_inner(&mut tx, run, error)
            .await?;
        tx.commit().await?;
        Ok(version)
    }

    pub async fn update_playbook_run_if_not_terminal_in_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        run: &PlaybookRun,
        error: Option<&str>,
    ) -> MissionResult<u64> {
        self.update_playbook_run_tx_inner(tx, run, error)
            .await
    }

    async fn update_playbook_run_tx_inner(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        run: &PlaybookRun,
        error: Option<&str>,
    ) -> MissionResult<u64> {
        let checkpoint = run.checkpoint(Utc::now())?;
        let finished = matches!(
            run.status,
            PlaybookRunStatus::Completed | PlaybookRunStatus::Failed | PlaybookRunStatus::Cancelled
        )
        .then(|| fmt_dt(Utc::now()));
        let result = sqlx::query(
            r#"
            UPDATE playbook_runs SET
                status = ?, checkpoint_json = ?, outputs_json = ?, error = ?, finished_at = COALESCE(?, finished_at), updated_at = ?,
                checkpoint_version = checkpoint_version + 1
            WHERE id = ? AND checkpoint_version = ? AND status NOT IN ('COMPLETED', 'FAILED', 'CANCELLED')
            "#,
        )
            .bind(run.status.as_str())
            .bind(json_string(&checkpoint)?)
            .bind(json_string(&run.outputs)?)
            .bind(error)
            .bind(finished)
            .bind(fmt_dt(run.updated_at))
            .bind(&run.id)
            .bind(run.checkpoint_version as i64)
            .execute(&mut **tx)
            .await?;
        if result.rows_affected() != 1 {
            return Err(MissionError::InvalidTransition(format!(
                "playbook run {} checkpoint version {} is stale, terminal, missing, or changed underneath the transition",
                run.id, run.checkpoint_version
            )));
        }
        Ok(run.checkpoint_version + 1)
    }

    pub async fn get_playbook_run_in_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        run_id: &str,
    ) -> MissionResult<PlaybookRun> {
        let row = sqlx::query("SELECT * FROM playbook_runs WHERE id = ?")
            .bind(run_id)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or_else(|| MissionError::NotFound(format!("playbook run {run_id}")))?;
        row_to_playbook_run(row)
    }

    pub async fn playbook_invocation_context(
        &self,
        run_id: &str,
    ) -> MissionResult<Option<PlaybookInvocationContext>> {
        let raw: Option<String> =
            sqlx::query_scalar("SELECT invocation_context_json FROM playbook_runs WHERE id = ?")
                .bind(run_id)
                .fetch_optional(&self.pool)
                .await?
                .ok_or_else(|| MissionError::NotFound(format!("playbook run {run_id}")))?;
        raw.map(|value| parse_json(&value)).transpose()
    }

    pub async fn get_playbook_run(&self, run_id: &str) -> MissionResult<PlaybookRun> {
        let row = sqlx::query("SELECT * FROM playbook_runs WHERE id = ?")
            .bind(run_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| MissionError::NotFound(format!("playbook run {run_id}")))?;
        row_to_playbook_run(row)
    }
    pub async fn list_playbook_runs(
        &self,
        mission_id: Option<&str>,
    ) -> MissionResult<Vec<PlaybookRun>> {
        let rows = if let Some(mission_id) = mission_id {
            sqlx::query("SELECT * FROM playbook_runs WHERE mission_id = ? ORDER BY updated_at DESC")
                .bind(mission_id)
                .fetch_all(&self.pool)
                .await?
        } else {
            sqlx::query("SELECT * FROM playbook_runs ORDER BY updated_at DESC")
                .fetch_all(&self.pool)
                .await?
        };
        rows.into_iter().map(row_to_playbook_run).collect()
    }
}

async fn upsert_item_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    item: &MissionItem,
) -> MissionResult<()> {
    sqlx::query(
        r#"
        INSERT INTO mission_items (
            id, mission_id, item_key, parent_item_id, kind, title, status, priority, layer_rank,
            depends_on_json, input_json, source_paths_json, target_paths_json, acceptance_criteria_json,
            assigned_thread_id, result_json, verification_status, review_status, retry_count,
            last_error_fingerprint, created_at, updated_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(mission_id, item_key) DO UPDATE SET
            parent_item_id = excluded.parent_item_id,
            kind = excluded.kind,
            title = excluded.title,
            priority = excluded.priority,
            layer_rank = excluded.layer_rank,
            depends_on_json = excluded.depends_on_json,
            input_json = excluded.input_json,
            source_paths_json = excluded.source_paths_json,
            target_paths_json = excluded.target_paths_json,
            acceptance_criteria_json = excluded.acceptance_criteria_json,
            assigned_thread_id = excluded.assigned_thread_id,
            updated_at = excluded.updated_at
        "#,
    )
    .bind(&item.id)
    .bind(&item.mission_id)
    .bind(&item.item_key)
    .bind(&item.parent_item_id)
    .bind(item.kind.as_str())
    .bind(&item.title)
    .bind(item.status.as_str())
    .bind(item.priority)
    .bind(item.layer_rank)
    .bind(json_string(&item.depends_on)?)
    .bind(json_string(&item.input)?)
    .bind(json_string(&item.source_paths)?)
    .bind(json_string(&item.target_paths)?)
    .bind(json_string(&item.acceptance_criteria)?)
    .bind(&item.assigned_thread_id)
    .bind(optional_json_string(item.result.as_ref())?)
    .bind(item.verification_status.as_str())
    .bind(item.review_status.as_str())
    .bind(item.retry_count as i64)
    .bind(&item.last_error_fingerprint)
    .bind(fmt_dt(item.created_at))
    .bind(fmt_dt(item.updated_at))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn insert_dependency_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    item_id: &str,
    depends_on_item_id: &str,
    dependency_kind: &str,
    now: DateTime<Utc>,
) -> MissionResult<()> {
    sqlx::query(
        "INSERT OR IGNORE INTO mission_item_dependencies (mission_item_id, depends_on_item_id, dependency_kind, created_at) VALUES (?, ?, ?, ?)",
    )
    .bind(item_id)
    .bind(depends_on_item_id)
    .bind(dependency_kind)
    .bind(fmt_dt(now))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

fn row_to_mission(row: sqlx::sqlite::SqliteRow) -> MissionResult<Mission> {
    Ok(Mission {
        id: row.get("id"),
        kind: MissionKind::parse(&row.get::<String, _>("kind"))?,
        name: row.get("name"),
        goal_prompt: row.get("goal_prompt"),
        owner_agent_id: row.get("owner_agent_id"),
        orchestrator_thread_id: row.get("orchestrator_thread_id"),
        status: MissionStatus::parse(&row.get::<String, _>("status"))?,
        config: parse_json(&row.get::<String, _>("config_json"))?,
        policy: parse_json(&row.get::<String, _>("policy_json"))?,
        target_repos: parse_json(&row.get::<String, _>("target_repos_json"))?,
        confidence_score: row.get("confidence_score"),
        confidence_level: row.get("confidence_level"),
        current_plan_version: row.get::<i64, _>("current_plan_version") as u32,
        last_progress_at: parse_opt_dt(row.get("last_progress_at"))?,
        next_wake_at: parse_opt_dt(row.get("next_wake_at"))?,
        completed_at: parse_opt_dt(row.get("completed_at"))?,
        created_at: parse_dt(&row.get::<String, _>("created_at"))?,
        updated_at: parse_dt(&row.get::<String, _>("updated_at"))?,
    })
}

fn row_to_item(row: sqlx::sqlite::SqliteRow) -> MissionResult<MissionItem> {
    Ok(MissionItem {
        id: row.get("id"),
        mission_id: row.get("mission_id"),
        item_key: row.get("item_key"),
        parent_item_id: row.get("parent_item_id"),
        kind: MissionItemKind::parse(&row.get::<String, _>("kind"))?,
        title: row.get("title"),
        status: MissionItemStatus::parse(&row.get::<String, _>("status"))?,
        priority: row.get::<i64, _>("priority") as i32,
        layer_rank: row.get::<i64, _>("layer_rank") as i32,
        depends_on: parse_json(&row.get::<String, _>("depends_on_json"))?,
        input: parse_json(&row.get::<String, _>("input_json"))?,
        source_paths: parse_json(&row.get::<String, _>("source_paths_json"))?,
        target_paths: parse_json(&row.get::<String, _>("target_paths_json"))?,
        acceptance_criteria: parse_json(&row.get::<String, _>("acceptance_criteria_json"))?,
        assigned_thread_id: row.get("assigned_thread_id"),
        result: parse_opt_json(row.get::<Option<String>, _>("result_json"))?,
        verification_status: VerificationStatus::parse(
            &row.get::<String, _>("verification_status"),
        )?,
        review_status: ReviewStatus::parse(&row.get::<String, _>("review_status"))?,
        retry_count: row.get::<i64, _>("retry_count") as u32,
        last_error_fingerprint: row.get("last_error_fingerprint"),
        created_at: parse_dt(&row.get::<String, _>("created_at"))?,
        updated_at: parse_dt(&row.get::<String, _>("updated_at"))?,
    })
}

fn row_to_attempt(row: sqlx::sqlite::SqliteRow) -> MissionResult<MissionAttempt> {
    Ok(MissionAttempt {
        id: row.get("id"),
        mission_item_id: row.get("mission_item_id"),
        delegated_task_id: row.get("delegated_task_id"),
        ticket_id: row.get("ticket_id"),
        provider: row.get("provider"),
        model: row.get("model"),
        role: row.get("role"),
        status: AttemptStatus::parse(&row.get::<String, _>("status"))?,
        context_pack_id: row.get("context_pack_id"),
        output: parse_opt_json(row.get::<Option<String>, _>("output_json"))?,
        cost_usage: parse_json(&row.get::<String, _>("cost_usage_json"))?,
        started_at: parse_dt(&row.get::<String, _>("started_at"))?,
        finished_at: parse_opt_dt(row.get("finished_at"))?,
    })
}

fn row_to_plan(row: sqlx::sqlite::SqliteRow) -> MissionResult<MissionPlan> {
    Ok(MissionPlan {
        id: row.get("id"),
        mission_id: row.get("mission_id"),
        version: row.get::<i64, _>("version") as u32,
        status: crate::mission::MissionPlanStatus::parse(&row.get::<String, _>("status"))?,
        planner_thread_id: row.get("planner_thread_id"),
        plan_md: row.get("plan_md"),
        dag: parse_json(&row.get::<String, _>("dag_json"))?,
        confidence_assessment_id: row.get("confidence_assessment_id"),
        approved_by: row.get("approved_by"),
        approved_at: parse_opt_dt(row.get("approved_at"))?,
        created_at: parse_dt(&row.get::<String, _>("created_at"))?,
    })
}

fn row_to_playbook_run(row: sqlx::sqlite::SqliteRow) -> MissionResult<PlaybookRun> {
    let ir = parse_json(&row.get::<String, _>("ir_json"))?;
    let inputs = parse_json(&row.get::<String, _>("inputs_json"))?;
    let checkpoint: crate::playbook::PlaybookCheckpoint =
        parse_json(&row.get::<String, _>("checkpoint_json"))?;
    let status = PlaybookRunStatus::parse(&row.get::<String, _>("status"))?;
    Ok(PlaybookRun {
        id: row.get("id"),
        ir,
        status,
        inputs,
        node_states: checkpoint.node_states,
        emitted_step_keys: checkpoint.emitted_step_keys,
        outputs: parse_json(&row.get::<String, _>("outputs_json"))?,
        replay_seq: checkpoint.replay_seq,
        checkpoint_version: row.get::<i64, _>("checkpoint_version") as u64,
        created_at: parse_dt(&row.get::<String, _>("created_at"))?,
        updated_at: parse_dt(&row.get::<String, _>("updated_at"))?,
    })
}

fn row_to_inbox(row: sqlx::sqlite::SqliteRow) -> MissionResult<crate::mission::MissionInboxEntry> {
    Ok(crate::mission::MissionInboxEntry {
        id: row.get("id"),
        mission_id: row.get("mission_id"),
        mission_item_id: row.get("mission_item_id"),
        event_type: row.get("event_type"),
        coalesce_key: row.get("coalesce_key"),
        payload: parse_json(&row.get::<String, _>("payload_json"))?,
        occurrence_count: row.get::<i64, _>("occurrence_count") as u32,
        status: InboxStatus::parse(&row.get::<String, _>("status"))?,
        first_seen_at: parse_dt(&row.get::<String, _>("first_seen_at"))?,
        last_seen_at: parse_dt(&row.get::<String, _>("last_seen_at"))?,
        dispatched_at: parse_opt_dt(row.get("dispatched_at"))?,
    })
}

fn row_to_event(row: sqlx::sqlite::SqliteRow) -> MissionResult<crate::mission::MissionEvent> {
    Ok(crate::mission::MissionEvent {
        seq: row.get("seq"),
        mission_id: row.get("mission_id"),
        mission_item_id: row.get("mission_item_id"),
        event_type: row.get("event_type"),
        inbox_entry_id: row.get("inbox_entry_id"),
        payload: parse_json(&row.get::<String, _>("payload_json"))?,
        created_by: row.get("created_by"),
        created_at: parse_dt(&row.get::<String, _>("created_at"))?,
    })
}

fn row_to_ticket(row: sqlx::sqlite::SqliteRow) -> MissionResult<Ticket> {
    Ok(Ticket {
        id: row.get("id"),
        mission_id: row.get("mission_id"),
        mission_item_id: row.get("mission_item_id"),
        kind: row.get("kind"),
        external_system: row.get("external_system"),
        external_id: row.get("external_id"),
        title: row.get("title"),
        status: row.get("status"),
        confidence_level: row.get("confidence_level"),
        payload: parse_json(&row.get::<String, _>("payload_json"))?,
        unified_diff: row.get("unified_diff"),
        coalesce_key: row.get("coalesce_key"),
        created_at: parse_dt(&row.get::<String, _>("created_at"))?,
        updated_at: parse_dt(&row.get::<String, _>("updated_at"))?,
        resolved_at: parse_opt_dt(row.get("resolved_at"))?,
    })
}

fn row_to_lock(row: sqlx::sqlite::SqliteRow) -> MissionResult<TargetPathLock> {
    Ok(TargetPathLock {
        id: row.get("id"),
        repo_url: row.get("repo_url"),
        path_glob: row.get("path_glob"),
        owner_mission_item_id: row.get("owner_mission_item_id"),
        owner_attempt_id: row.get("owner_attempt_id"),
        mode: LockMode::parse(&row.get::<String, _>("mode"))?,
        status: LockStatus::parse(&row.get::<String, _>("status"))?,
        acquired_at: parse_dt(&row.get::<String, _>("acquired_at"))?,
        expires_at: parse_opt_dt(row.get("expires_at"))?,
        released_at: parse_opt_dt(row.get("released_at"))?,
    })
}

fn row_to_provider_capability(row: sqlx::sqlite::SqliteRow) -> MissionResult<ProviderCapability> {
    Ok(ProviderCapability {
        id: row.get("id"),
        provider: row.get("provider"),
        model: row.get("model"),
        provider_family: row.get("provider_family"),
        reasoning_strength: row.get("reasoning_strength"),
        coding_edit_strength: row.get("coding_edit_strength"),
        adversarial_review_strength: row.get("adversarial_review_strength"),
        context_window: row
            .get::<Option<i64>, _>("context_window")
            .map(|value| value as u32),
        vision_capability: row.get("vision_capability"),
        tool_surface: parse_json(&row.get::<String, _>("tool_surface_json"))?,
        cost_mode: row.get("cost_mode"),
        max_concurrency: row
            .get::<Option<i64>, _>("max_concurrency")
            .map(|value| value as u32),
        rate_limit: parse_json(&row.get::<String, _>("rate_limit_json"))?,
        role_overrides: parse_json(&row.get::<String, _>("role_overrides_json"))?,
        enabled: row.get::<i64, _>("enabled") != 0,
        probed_at: parse_opt_dt(row.get("probed_at"))?,
        updated_at: parse_dt(&row.get::<String, _>("updated_at"))?,
    })
}

fn row_to_confidence(row: sqlx::sqlite::SqliteRow) -> MissionResult<StoredConfidenceAssessment> {
    let components = parse_json(&row.get::<String, _>("components_json"))?;
    let red_flags = parse_json(&row.get::<String, _>("red_flags_json"))?;
    let open_questions = parse_json(&row.get::<String, _>("open_questions_json"))?;
    let decision = match row.get::<String, _>("decision").as_str() {
        "PROCEED" => ConfidenceDecision::Proceed,
        "ASK_CLARIFYING" => ConfidenceDecision::AskClarifying,
        "REQUIRE_APPROVAL" => ConfidenceDecision::RequireApproval,
        "REPLAN" => ConfidenceDecision::Replan,
        "ABORT" => ConfidenceDecision::Abort,
        other => {
            return Err(MissionError::Validation(format!(
                "unknown confidence decision '{other}'"
            )))
        }
    };
    let level = match row.get::<String, _>("level").as_str() {
        "GREEN" => ConfidenceLevel::Green,
        "YELLOW" => ConfidenceLevel::Yellow,
        "RED" => ConfidenceLevel::Red,
        other => {
            return Err(MissionError::Validation(format!(
                "unknown confidence level '{other}'"
            )))
        }
    };
    Ok(StoredConfidenceAssessment {
        mission_id: row.get("mission_id"),
        mission_item_id: row.get("mission_item_id"),
        assessment: ConfidenceAssessment {
            id: row.get("id"),
            stage: row.get("stage"),
            score: row.get("deterministic_score"),
            level,
            components,
            red_flags,
            open_questions,
            decision,
            model_reported_level: row.get::<Option<String>, _>("model_reported_level").map(
                |level| match level.as_str() {
                    "GREEN" => ConfidenceLevel::Green,
                    "YELLOW" => ConfidenceLevel::Yellow,
                    _ => ConfidenceLevel::Red,
                },
            ),
            created_at: parse_dt(&row.get::<String, _>("created_at"))?,
        },
    })
}

fn row_to_stuck(row: sqlx::sqlite::SqliteRow) -> MissionResult<StoredStuckSignal> {
    let kind = match row.get::<String, _>("signal_kind").as_str() {
        "REPEATED_ERROR_FINGERPRINT" => StuckSignalKind::RepeatedErrorFingerprint,
        "TOOL_CYCLE_SIGNATURE" => StuckSignalKind::ToolCycleSignature,
        "NO_DIFF_PROGRESS" => StuckSignalKind::NoDiffProgress,
        "VERIFY_OSCILLATION" => StuckSignalKind::VerifyOscillation,
        "CONTEXT_CHURN" => StuckSignalKind::ContextChurn,
        "SESSION_SIZE_OVERGROWN" => StuckSignalKind::SessionSizeOvergrown,
        "BROWSER_STATE_LOOP" => StuckSignalKind::BrowserStateLoop,
        "BUDGET_BURN" => StuckSignalKind::BudgetBurn,
        "EXECUTOR_SILENCE" => StuckSignalKind::ExecutorSilence,
        "SCOPE_DRIFT" => StuckSignalKind::ScopeDrift,
        "DEPENDENCY_DEADLOCK" => StuckSignalKind::DependencyDeadlock,
        other => {
            return Err(MissionError::Validation(format!(
                "unknown stuck signal kind '{other}'"
            )))
        }
    };
    let severity = match row.get::<String, _>("severity").as_str() {
        "INFO" => crate::stuck::SignalSeverity::Info,
        "WATCH" => crate::stuck::SignalSeverity::Watch,
        "WARNING" => crate::stuck::SignalSeverity::Warning,
        "CRITICAL" => crate::stuck::SignalSeverity::Critical,
        other => {
            return Err(MissionError::Validation(format!(
                "unknown stuck severity '{other}'"
            )))
        }
    };
    Ok(StoredStuckSignal {
        mission_item_id: row.get("mission_item_id"),
        thread_id: row.get("thread_id"),
        attempt_id: row.get("attempt_id"),
        status: row.get("status"),
        resolved_at: parse_opt_dt(row.get("resolved_at"))?,
        signal: StuckSignal {
            id: row.get("id"),
            kind,
            severity,
            score_penalty: row.get("score_penalty"),
            fingerprint: row.get("fingerprint"),
            evidence: parse_json(&row.get::<String, _>("evidence_json"))?,
            first_seen_at: parse_dt(&row.get::<String, _>("first_seen_at"))?,
            last_seen_at: parse_dt(&row.get::<String, _>("last_seen_at"))?,
        },
    })
}

fn row_to_takeover(row: sqlx::sqlite::SqliteRow) -> MissionResult<HumanTakeover> {
    Ok(HumanTakeover {
        id: row.get("id"),
        thread_id: row.get("thread_id"),
        mission_item_id: row.get("mission_item_id"),
        status: TakeoverStatus::parse(&row.get::<String, _>("status"))?,
        before_checkpoint_ref: row.get("before_checkpoint_ref"),
        after_checkpoint_ref: row.get("after_checkpoint_ref"),
        takeover_delta: parse_opt_json(row.get::<Option<String>, _>("takeover_delta_json"))?,
        user_note: row.get("user_note"),
        started_at: parse_dt(&row.get::<String, _>("started_at"))?,
        completed_at: parse_opt_dt(row.get("completed_at"))?,
    })
}

fn fmt_dt(value: DateTime<Utc>) -> String {
    value.to_rfc3339()
}

fn parse_dt(value: &str) -> MissionResult<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .map(|value| value.with_timezone(&Utc))
        .map_err(|_| MissionError::Validation(format!("invalid RFC3339 timestamp '{value}'")))
}

fn parse_opt_dt(value: Option<String>) -> MissionResult<Option<DateTime<Utc>>> {
    value.map(|value| parse_dt(&value)).transpose()
}

fn json_string<T: Serialize>(value: &T) -> MissionResult<String> {
    serde_json::to_string(value).map_err(MissionError::from)
}

fn optional_json_string<T: Serialize>(value: Option<&T>) -> MissionResult<Option<String>> {
    value.map(json_string).transpose()
}

fn parse_json<T: for<'de> Deserialize<'de>>(value: &str) -> MissionResult<T> {
    serde_json::from_str(value).map_err(MissionError::from)
}

fn parse_opt_json<T: for<'de> Deserialize<'de>>(value: Option<String>) -> MissionResult<Option<T>> {
    value.map(|value| parse_json(&value)).transpose()
}

#[allow(dead_code)]
fn new_test_uuid() -> String {
    Uuid::new_v4().simple().to_string()
}
