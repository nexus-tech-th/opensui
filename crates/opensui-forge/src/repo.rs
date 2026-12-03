use std::collections::BTreeSet;
use std::collections::HashSet;

use chrono::{DateTime, Utc};
use opensui_db::Database;
use serde::Deserialize;
use sqlx::Row;
use uuid::Uuid;

use crate::error::{ForgeError, ForgeResult};
use crate::intake::{CoalescePolicy, DeliveryOutcome, IntakeSkipReason};
use crate::merge_governor::SecretScanner;
use crate::review_guide::ReviewGuide;
use crate::types::{sha256_hex, PullRequestDetail};
use crate::watch::{PrWatchState, WatchLifecycle, WatchUntil};

pub fn new_forge_id(prefix: &str) -> String {
    format!("{prefix}_{}", Uuid::new_v4().simple())
}

pub fn stable_pull_request_id(provider: &str, host: &str, repository: &str, number: u64) -> String {
    let key = format!("{provider}|{host}|{repository}|{number}");
    format!("pr_{}", &sha256_hex(key.as_bytes())[..24])
}

/// SQLite repository for the 0007 forge/SDLC projection. Methods are small, explicit,
/// and transaction-oriented; callers must still re-read canonical host state before writes.
pub struct ForgeRepository<'a> {
    db: &'a Database,
}

impl<'a> ForgeRepository<'a> {
    pub fn new(db: &'a Database) -> Self {
        Self { db }
    }

    pub fn database(&self) -> &'a Database {
        self.db
    }

    // ---------------------------------------------------------------------
    // Webhook triggers and durable intake
    // ---------------------------------------------------------------------

    pub async fn create_webhook_trigger(&self, input: &WebhookTriggerInput) -> ForgeResult<String> {
        let id = new_forge_id("wht");
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            INSERT INTO webhook_triggers (
                id, agent_id, mission_id, name, source_kind, signing_secret_ref,
                signing_scheme, endpoint_token_hash, repo_scope_json, filter_rules_json,
                coalesce_policy, prompt_injection_mode, enabled, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'data_only', 1, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(&input.agent_id)
        .bind(&input.mission_id)
        .bind(&input.name)
        .bind(&input.source_kind)
        .bind(&input.signing_secret_ref)
        .bind(&input.signing_scheme)
        .bind(&input.endpoint_token_hash)
        .bind(serde_json::to_string(&input.repo_scope)?)
        .bind(serde_json::to_string(&input.filter_rules)?)
        .bind(input.coalesce_policy.as_str())
        .bind(&now)
        .bind(&now)
        .execute(self.db.pool())
        .await?;
        Ok(id)
    }

    /// Insert a delivery once. `(trigger_id, delivery_id)` is the replay fence and is
    /// checked inside a transaction before any side effect can be scheduled.
    pub async fn record_delivery(
        &self,
        input: &DeliveryRecordInput,
    ) -> ForgeResult<DeliveryInsertOutcome> {
        // P2-4: replay dedupe is atomic — a single INSERT ... ON CONFLICT DO NOTHING.
        // Concurrent duplicate deliveries can never both insert nor error as a 500; the
        // loser of the race observes rows_affected == 0 and resolves to a clean Replay.
        let id = new_forge_id("whd");
        let now = Utc::now().to_rfc3339();
        let insert_result = sqlx::query(
            r#"
            INSERT INTO webhook_deliveries (
                id, trigger_id, delivery_id, semantic_event_key, event_type, provider,
                repository, object_kind, object_key, actor_login, actor_is_bot,
                caused_by_opensui, caused_object_ids_json, payload_json, payload_sha256,
                received_at, outcome, skip_reason, coalesce_key, run_thread_id, error,
                created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(trigger_id, delivery_id) DO NOTHING
            "#,
        )
        .bind(&id)
        .bind(&input.trigger_id)
        .bind(&input.delivery_id)
        .bind(&input.semantic_event_key)
        .bind(&input.event_type)
        .bind(&input.provider)
        .bind(&input.repository)
        .bind(&input.object_kind)
        .bind(&input.object_key)
        .bind(&input.actor_login)
        .bind(input.actor_is_bot.map(|v| if v { 1 } else { 0 }))
        .bind(if input.caused_by_opensui { 1 } else { 0 })
        .bind(serde_json::to_string(&input.caused_object_ids)?)
        .bind(serde_json::to_string(&sanitized_storage_json(
            &input.payload,
        ))?)
        .bind(&input.payload_sha256)
        .bind(input.received_at.to_rfc3339())
        .bind(input.outcome.as_str())
        .bind(input.skip_reason.map(IntakeSkipReason::as_str))
        .bind(&input.coalesce_key)
        .bind(&input.run_thread_id)
        .bind(&input.error)
        .bind(&now)
        .bind(&now)
        .execute(self.db.pool())
        .await?;
        if insert_result.rows_affected() == 0 {
            let existing = sqlx::query_scalar::<_, String>(
                "SELECT id FROM webhook_deliveries WHERE trigger_id = ? AND delivery_id = ?",
            )
            .bind(&input.trigger_id)
            .bind(&input.delivery_id)
            .fetch_optional(self.db.pool())
            .await?
            .unwrap_or_else(|| "unknown".to_string());
            return Ok(DeliveryInsertOutcome::Replay {
                existing_id: existing,
            });
        }
        Ok(DeliveryInsertOutcome::Inserted { id })
    }

    /// Merge a new event into the newest waiting delivery for a busy object.
    pub async fn coalesce_waiting_delivery(
        &self,
        trigger_id: &str,
        coalesce_key: &str,
        merged_payload: &serde_json::Value,
    ) -> ForgeResult<Option<String>> {
        let mut tx = self.db.pool().begin().await?;
        let row = sqlx::query(
            r#"
            SELECT id FROM webhook_deliveries
            WHERE trigger_id = ? AND coalesce_key = ? AND outcome = 'waiting'
            ORDER BY received_at DESC LIMIT 1
            "#,
        )
        .bind(trigger_id)
        .bind(coalesce_key)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = row else {
            tx.commit().await?;
            return Ok(None);
        };
        let id: String = row.get("id");
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            UPDATE webhook_deliveries
            SET payload_json = ?, payload_sha256 = ?, outcome = ?, updated_at = ?
            WHERE id = ?
            "#,
        )
        .bind(serde_json::to_string(&sanitized_storage_json(
            merged_payload,
        ))?)
        .bind(sha256_hex(
            serde_json::to_string(&sanitized_storage_json(merged_payload))?.as_bytes(),
        ))
        .bind(DeliveryOutcome::Coalesced.as_str())
        .bind(&now)
        .bind(&id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(id))
    }

    pub async fn delivery_count(&self, trigger_id: &str) -> ForgeResult<i64> {
        let count = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM webhook_deliveries WHERE trigger_id = ?",
        )
        .bind(trigger_id)
        .fetch_one(self.db.pool())
        .await?;
        Ok(count)
    }

    pub async fn count_bot_deliveries_since(
        &self,
        trigger_id: &str,
        since: DateTime<Utc>,
    ) -> ForgeResult<u32> {
        let count = sqlx::query_scalar::<_, i64>(
            r#"
            SELECT COUNT(*) FROM webhook_deliveries
            WHERE trigger_id = ? AND actor_is_bot = 1 AND received_at >= ?
            "#,
        )
        .bind(trigger_id)
        .bind(since.to_rfc3339())
        .fetch_one(self.db.pool())
        .await?;
        Ok(count.max(0) as u32)
    }

    // ---------------------------------------------------------------------
    // Outbound forge action lineage / self-echo suppression / crash recovery
    // ---------------------------------------------------------------------

    pub async fn record_forge_action(
        &self,
        input: &ForgeActionInput,
    ) -> ForgeResult<ForgeActionInsertOutcome> {
        let mut tx = self.db.pool().begin().await?;
        let existing = sqlx::query_scalar::<_, String>(
            "SELECT id FROM forge_actions WHERE provider = ? AND host = ? AND idempotency_key = ?",
        )
        .bind(&input.provider)
        .bind(&input.host)
        .bind(&input.idempotency_key)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(id) = existing {
            tx.commit().await?;
            return Ok(ForgeActionInsertOutcome::AlreadyExists { id });
        }

        let id = new_forge_id("fact");
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            INSERT INTO forge_actions (
                id, provider, host, repository, object_kind, object_key, action, status,
                actor_login, thread_id, ticket_id, auto_fix_attempt_id, idempotency_key,
                request_digest, response_object_ids_json, error, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, '[]', NULL, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(&input.provider)
        .bind(&input.host)
        .bind(&input.repository)
        .bind(&input.object_kind)
        .bind(&input.object_key)
        .bind(&input.action)
        .bind(&input.status)
        .bind(&input.actor_login)
        .bind(&input.thread_id)
        .bind(&input.ticket_id)
        .bind(&input.auto_fix_attempt_id)
        .bind(&input.idempotency_key)
        .bind(&input.request_digest)
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(ForgeActionInsertOutcome::Inserted { id })
    }

    pub async fn mark_forge_action_done(
        &self,
        action_id: &str,
        response_object_ids: &[String],
    ) -> ForgeResult<()> {
        sqlx::query(
            r#"
            UPDATE forge_actions
            SET status = 'done', response_object_ids_json = ?, error = NULL, updated_at = ?
            WHERE id = ?
            "#,
        )
        .bind(serde_json::to_string(response_object_ids)?)
        .bind(Utc::now().to_rfc3339())
        .bind(action_id)
        .execute(self.db.pool())
        .await?;
        Ok(())
    }

    pub async fn mark_forge_action_failed(&self, action_id: &str, error: &str) -> ForgeResult<()> {
        sqlx::query(
            "UPDATE forge_actions SET status = 'failed', error = ?, updated_at = ? WHERE id = ?",
        )
        .bind(error)
        .bind(Utc::now().to_rfc3339())
        .bind(action_id)
        .execute(self.db.pool())
        .await?;
        Ok(())
    }

    pub async fn list_response_object_ids(
        &self,
        provider: &str,
        host: &str,
        repository: Option<&str>,
    ) -> ForgeResult<HashSet<String>> {
        let rows = sqlx::query(
            r#"
            SELECT response_object_ids_json FROM forge_actions
            WHERE provider = ? AND host = ? AND (? IS NULL OR repository = ?)
            "#,
        )
        .bind(provider)
        .bind(host)
        .bind(repository)
        .bind(repository)
        .fetch_all(self.db.pool())
        .await?;
        let mut ids = HashSet::new();
        for row in rows {
            let raw: String = row.get("response_object_ids_json");
            let parsed: Vec<String> = serde_json::from_str(&raw)?;
            ids.extend(parsed);
        }
        Ok(ids)
    }

    pub async fn list_sending_actions(&self) -> ForgeResult<Vec<ForgeActionRecovery>> {
        let rows = sqlx::query(
            r#"
            SELECT id, provider, host, repository, action, idempotency_key, request_digest,
                   response_object_ids_json, created_at
            FROM forge_actions WHERE status = 'sending' ORDER BY created_at ASC
            "#,
        )
        .fetch_all(self.db.pool())
        .await?;
        rows.into_iter()
            .map(|row| {
                let response_raw: String = row.get("response_object_ids_json");
                Ok(ForgeActionRecovery {
                    id: row.get("id"),
                    provider: row.get("provider"),
                    host: row.get("host"),
                    repository: row.get("repository"),
                    action: row.get("action"),
                    idempotency_key: row.get("idempotency_key"),
                    request_digest: row.get("request_digest"),
                    response_object_ids: serde_json::from_str(&response_raw)?,
                    created_at: parse_dt(&row.get::<String, _>("created_at"))?,
                })
            })
            .collect()
    }

    // ---------------------------------------------------------------------
    // Pull request projections, links, and watches
    // ---------------------------------------------------------------------

    pub async fn upsert_pull_request(&self, detail: &PullRequestDetail) -> ForgeResult<String> {
        let id = stable_pull_request_id(
            &detail.provider,
            &detail.host,
            &detail.repository,
            detail.number,
        );
        let now = Utc::now().to_rfc3339();
        let snapshot =
            serde_json::to_string(&sanitized_storage_json(&pull_request_snapshot(detail)))?;
        let labels = serde_json::to_string(&detail.labels)?;
        let reviewers = serde_json::to_string(&detail.reviewers)?;
        let checks_state = checks_state_summary(detail);
        sqlx::query(
            r#"
            INSERT INTO pull_requests (
                id, provider, host, repository, number, url, title, author_login,
                head_branch, base_branch, head_sha, state, is_draft, mergeability,
                rebase_required, review_decision, checks_state, additions, deletions,
                changed_files, labels_json, reviewers_json, snapshot_json, first_seen_at,
                last_synced_at, merged_at, closed_at, merge_commit_sha, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(provider, host, repository, number) DO UPDATE SET
                url = excluded.url,
                title = excluded.title,
                author_login = excluded.author_login,
                head_branch = excluded.head_branch,
                base_branch = excluded.base_branch,
                head_sha = excluded.head_sha,
                state = excluded.state,
                is_draft = excluded.is_draft,
                mergeability = excluded.mergeability,
                rebase_required = excluded.rebase_required,
                review_decision = excluded.review_decision,
                checks_state = excluded.checks_state,
                additions = excluded.additions,
                deletions = excluded.deletions,
                changed_files = excluded.changed_files,
                labels_json = excluded.labels_json,
                reviewers_json = excluded.reviewers_json,
                snapshot_json = excluded.snapshot_json,
                last_synced_at = excluded.last_synced_at,
                merged_at = excluded.merged_at,
                closed_at = excluded.closed_at,
                merge_commit_sha = excluded.merge_commit_sha,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(&id)
        .bind(&detail.provider)
        .bind(&detail.host)
        .bind(&detail.repository)
        .bind(detail.number as i64)
        .bind(&detail.url)
        .bind(&detail.title)
        .bind(detail.author.as_ref().map(|actor| actor.login.clone()))
        .bind(&detail.head_branch)
        .bind(&detail.base_branch)
        .bind(&detail.head_sha)
        .bind(detail.state.as_str())
        .bind(if detail.is_draft { 1 } else { 0 })
        .bind(detail.mergeability.as_str())
        .bind(detail.rebase_required.map(|v| if v { 1 } else { 0 }))
        .bind(detail.review_decision.as_str())
        .bind(checks_state)
        .bind(detail.additions as i64)
        .bind(detail.deletions as i64)
        .bind(detail.changed_files as i64)
        .bind(labels)
        .bind(reviewers)
        .bind(snapshot)
        .bind(&now)
        .bind(&now)
        .bind(detail.merged_at.map(|dt| dt.to_rfc3339()))
        .bind(detail.closed_at.map(|dt| dt.to_rfc3339()))
        .bind(&detail.merge_commit_sha)
        .bind(&now)
        .bind(&now)
        .execute(self.db.pool())
        .await?;
        Ok(id)
    }

    pub async fn link_thread_pull_request(
        &self,
        thread_id: &str,
        pull_request_id: &str,
        source: &str,
        created_by: &str,
    ) -> ForgeResult<String> {
        let existing = sqlx::query_scalar::<_, String>(
            "SELECT id FROM thread_pull_requests WHERE thread_id = ? AND pull_request_id = ?",
        )
        .bind(thread_id)
        .bind(pull_request_id)
        .fetch_optional(self.db.pool())
        .await?;
        if let Some(id) = existing {
            return Ok(id);
        }
        let id = new_forge_id("tpr");
        sqlx::query(
            r#"
            INSERT INTO thread_pull_requests (id, thread_id, pull_request_id, source, linked_at, created_by)
            VALUES (?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(thread_id)
        .bind(pull_request_id)
        .bind(source)
        .bind(Utc::now().to_rfc3339())
        .bind(created_by)
        .execute(self.db.pool())
        .await?;
        Ok(id)
    }

    pub async fn upsert_watch(
        &self,
        thread_id: &str,
        pull_request_id: &str,
        until: WatchUntil,
        initial: &PrWatchState,
    ) -> ForgeResult<String> {
        let existing = sqlx::query_scalar::<_, String>(
            "SELECT id FROM pr_watches WHERE thread_id = ? AND pull_request_id = ?",
        )
        .bind(thread_id)
        .bind(pull_request_id)
        .fetch_optional(self.db.pool())
        .await?;
        let now = Utc::now().to_rfc3339();
        if let Some(id) = existing {
            self.save_watch_state_by_id(&id, initial).await?;
            return Ok(id);
        }
        let id = new_forge_id("watch");
        sqlx::query(
            r#"
            INSERT INTO pr_watches (
                id, thread_id, pull_request_id, until, state, started_at,
                baseline_head_sha, head_sha, failed_checks_json, passed_checks_json,
                owed_checks_json, awaiting_approval_json, remarks_through, remark_ids_json,
                conflicting, rebase_required, merge_queue_removal_id, checks_awaited_since,
                checks_pending, comment_only_wakes, consecutive_read_failures, last_read_at,
                next_poll_after, watch_state_json, created_at, updated_at
            ) VALUES (?, ?, ?, ?, 'watching', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(thread_id)
        .bind(pull_request_id)
        .bind(until.as_str())
        .bind(&now)
        .bind(&initial.baseline_head_sha)
        .bind(&initial.head_sha)
        .bind(serde_json::to_string(&initial.failed_checks)?)
        .bind(serde_json::to_string(&initial.passed_checks)?)
        .bind(serde_json::to_string(&initial.owed_checks)?)
        .bind(serde_json::to_string(&initial.awaiting_approval_checks)?)
        .bind(initial.remarks_through.map(|dt| dt.to_rfc3339()))
        .bind(serde_json::to_string(&initial.remark_ids)?)
        .bind(if initial.conflicting { 1 } else { 0 })
        .bind(initial.rebase_required.map(|v| if v { 1 } else { 0 }))
        .bind(&initial.merge_queue_removal_id)
        .bind(initial.checks_awaited_since.map(|dt| dt.to_rfc3339()))
        .bind(initial.checks_pending.map(|v| v as i64))
        .bind(initial.comment_only_wakes as i64)
        .bind(initial.consecutive_read_failures as i64)
        .bind(initial.last_read_at.map(|dt| dt.to_rfc3339()))
        .bind(initial.next_poll_after.map(|dt| dt.to_rfc3339()))
        .bind(serde_json::to_string(initial)?)
        .bind(&now)
        .bind(&now)
        .execute(self.db.pool())
        .await?;
        Ok(id)
    }

    pub async fn load_watch(
        &self,
        watch_id: &str,
    ) -> ForgeResult<Option<(String, String, WatchUntil, PrWatchState)>> {
        let row = sqlx::query(
            r#"
            SELECT thread_id, pull_request_id, until, baseline_head_sha, head_sha,
                   failed_checks_json, passed_checks_json, owed_checks_json,
                   awaiting_approval_json, remarks_through, remark_ids_json, conflicting,
                   rebase_required, merge_queue_removal_id, checks_awaited_since,
                   checks_pending, comment_only_wakes, consecutive_read_failures,
                   last_read_at, next_poll_after
            FROM pr_watches WHERE id = ?
            "#,
        )
        .bind(watch_id)
        .fetch_optional(self.db.pool())
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let until = match row.get::<String, _>("until").as_str() {
            "merged" => WatchUntil::Merged,
            "manual" => WatchUntil::Manual,
            _ => WatchUntil::Checks,
        };
        let state = PrWatchState {
            until,
            lifecycle: WatchLifecycle::Watching,
            baseline_head_sha: row.get("baseline_head_sha"),
            head_sha: row.get("head_sha"),
            failed_checks: parse_json_row(&row, "failed_checks_json")?,
            passed_checks: parse_json_row(&row, "passed_checks_json")?,
            owed_checks: parse_json_row(&row, "owed_checks_json")?,
            awaiting_approval_checks: parse_json_row(&row, "awaiting_approval_json")?,
            remarks_through: parse_opt_dt(row.get("remarks_through"))?,
            remark_ids: parse_json_row(&row, "remark_ids_json")?,
            conflicting: row.get::<i64, _>("conflicting") != 0,
            rebase_required: row.get::<Option<i64>, _>("rebase_required").map(|v| v != 0),
            merge_queue_removal_id: row.get("merge_queue_removal_id"),
            checks_awaited_since: parse_opt_dt(row.get("checks_awaited_since"))?,
            checks_pending: row
                .get::<Option<i64>, _>("checks_pending")
                .map(|v| v as u32),
            comment_only_wakes: row.get::<i64, _>("comment_only_wakes") as u32,
            consecutive_read_failures: row.get::<i64, _>("consecutive_read_failures") as u32,
            last_read_at: parse_opt_dt(row.get("last_read_at"))?,
            next_poll_after: parse_opt_dt(row.get("next_poll_after"))?,
        };
        Ok(Some((
            row.get("thread_id"),
            row.get("pull_request_id"),
            until,
            state,
        )))
    }

    pub async fn save_watch_state_by_id(
        &self,
        watch_id: &str,
        state: &PrWatchState,
    ) -> ForgeResult<()> {
        sqlx::query(
            r#"
            UPDATE pr_watches SET
                state = ?, baseline_head_sha = ?, head_sha = ?, failed_checks_json = ?,
                passed_checks_json = ?, owed_checks_json = ?, awaiting_approval_json = ?,
                remarks_through = ?, remark_ids_json = ?, conflicting = ?, rebase_required = ?,
                merge_queue_removal_id = ?, checks_awaited_since = ?, checks_pending = ?,
                comment_only_wakes = ?, consecutive_read_failures = ?, last_read_at = ?,
                next_poll_after = ?, watch_state_json = ?, updated_at = ?
            WHERE id = ?
            "#,
        )
        .bind(state.lifecycle.as_str())
        .bind(&state.baseline_head_sha)
        .bind(&state.head_sha)
        .bind(serde_json::to_string(&state.failed_checks)?)
        .bind(serde_json::to_string(&state.passed_checks)?)
        .bind(serde_json::to_string(&state.owed_checks)?)
        .bind(serde_json::to_string(&state.awaiting_approval_checks)?)
        .bind(state.remarks_through.map(|dt| dt.to_rfc3339()))
        .bind(serde_json::to_string(&state.remark_ids)?)
        .bind(if state.conflicting { 1 } else { 0 })
        .bind(state.rebase_required.map(|v| if v { 1 } else { 0 }))
        .bind(&state.merge_queue_removal_id)
        .bind(state.checks_awaited_since.map(|dt| dt.to_rfc3339()))
        .bind(state.checks_pending.map(|v| v as i64))
        .bind(state.comment_only_wakes as i64)
        .bind(state.consecutive_read_failures as i64)
        .bind(state.last_read_at.map(|dt| dt.to_rfc3339()))
        .bind(state.next_poll_after.map(|dt| dt.to_rfc3339()))
        .bind(serde_json::to_string(state)?)
        .bind(Utc::now().to_rfc3339())
        .bind(watch_id)
        .execute(self.db.pool())
        .await?;
        Ok(())
    }

    // ---------------------------------------------------------------------
    // CI runs and anti-runaway accounting
    // ---------------------------------------------------------------------

    pub async fn record_ci_run(&self, input: &CiRunRecordInput) -> ForgeResult<String> {
        let id = new_forge_id("ci");
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            INSERT INTO ci_runs (
                id, pull_request_id, provider, host, repository, pr_number, head_sha,
                check_name, workflow_name, external_id, url, status, conclusion, required,
                started_at, completed_at, log_tail, log_truncated, annotations_json,
                failure_signature, classification, classification_json, rerun_count,
                first_seen_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(pull_request_id, head_sha, check_name) DO UPDATE SET
                workflow_name = excluded.workflow_name,
                external_id = excluded.external_id,
                url = excluded.url,
                status = excluded.status,
                conclusion = excluded.conclusion,
                required = excluded.required,
                started_at = excluded.started_at,
                completed_at = excluded.completed_at,
                log_tail = excluded.log_tail,
                log_truncated = excluded.log_truncated,
                annotations_json = excluded.annotations_json,
                failure_signature = excluded.failure_signature,
                classification = excluded.classification,
                classification_json = excluded.classification_json,
                rerun_count = excluded.rerun_count,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(&id)
        .bind(&input.pull_request_id)
        .bind(&input.provider)
        .bind(&input.host)
        .bind(&input.repository)
        .bind(input.pr_number as i64)
        .bind(&input.head_sha)
        .bind(&input.check_name)
        .bind(&input.workflow_name)
        .bind(&input.external_id)
        .bind(&input.url)
        .bind(&input.status)
        .bind(&input.conclusion)
        .bind(if input.required { 1 } else { 0 })
        .bind(input.started_at.map(|dt| dt.to_rfc3339()))
        .bind(input.completed_at.map(|dt| dt.to_rfc3339()))
        .bind(&input.log_tail)
        .bind(if input.log_truncated { 1 } else { 0 })
        .bind(serde_json::to_string(&input.annotations)?)
        .bind(&input.failure_signature)
        .bind(&input.classification)
        .bind(serde_json::to_string(&input.classification_json)?)
        .bind(input.rerun_count as i64)
        .bind(&now)
        .bind(&now)
        .execute(self.db.pool())
        .await?;
        let stored_id: String = sqlx::query_scalar(
            "SELECT id FROM ci_runs WHERE pull_request_id = ? AND head_sha = ? AND check_name = ?",
        )
        .bind(&input.pull_request_id)
        .bind(&input.head_sha)
        .bind(&input.check_name)
        .fetch_one(self.db.pool())
        .await?;
        Ok(stored_id)
    }

    pub async fn record_auto_fix_attempt(
        &self,
        input: &AutoFixAttemptInput,
    ) -> ForgeResult<String> {
        let id = new_forge_id("afa");
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            INSERT INTO auto_fix_attempts (
                id, pull_request_id, ci_run_id, thread_id, delegated_task_id, kind, status,
                failure_signature, prompt_digest, base_head_sha, pushed_commit_sha,
                verify_passed, error_summary, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(&input.pull_request_id)
        .bind(&input.ci_run_id)
        .bind(&input.thread_id)
        .bind(&input.delegated_task_id)
        .bind(&input.kind)
        .bind(&input.status)
        .bind(&input.failure_signature)
        .bind(&input.prompt_digest)
        .bind(&input.base_head_sha)
        .bind(&input.pushed_commit_sha)
        .bind(input.verify_passed.map(|v| if v { 1 } else { 0 }))
        .bind(&input.error_summary)
        .bind(&now)
        .bind(&now)
        .execute(self.db.pool())
        .await?;
        Ok(id)
    }

    pub async fn count_auto_fix_attempts(
        &self,
        pull_request_id: &str,
        kind: Option<&str>,
    ) -> ForgeResult<u32> {
        let count = if let Some(kind) = kind {
            sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM auto_fix_attempts WHERE pull_request_id = ? AND kind = ?",
            )
            .bind(pull_request_id)
            .bind(kind)
            .fetch_one(self.db.pool())
            .await?
        } else {
            sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM auto_fix_attempts WHERE pull_request_id = ?",
            )
            .bind(pull_request_id)
            .fetch_one(self.db.pool())
            .await?
        };
        Ok(count.max(0) as u32)
    }

    pub async fn count_identical_failure_attempts(
        &self,
        pull_request_id: &str,
        failure_signature: &str,
    ) -> ForgeResult<u32> {
        let count = sqlx::query_scalar::<_, i64>(
            r#"
            SELECT COUNT(*) FROM auto_fix_attempts
            WHERE pull_request_id = ? AND failure_signature = ?
            "#,
        )
        .bind(pull_request_id)
        .bind(failure_signature)
        .fetch_one(self.db.pool())
        .await?;
        Ok(count.max(0) as u32)
    }

    // ---------------------------------------------------------------------
    // Review guides
    // ---------------------------------------------------------------------

    pub async fn insert_review_guide(
        &self,
        pull_request_id: &str,
        guide: &ReviewGuide,
        coverage_complete: bool,
    ) -> ForgeResult<String> {
        let seq = self.reserve_guide_generation_seq(pull_request_id).await?;
        self.insert_review_guide_with_status(pull_request_id, seq, guide, coverage_complete, true)
            .await
    }

    /// P1-14: `ready` requires BOTH real parsed diff evidence and complete exact-once
    /// coverage. Guides without diff evidence or with incomplete coverage are stored as
    /// `degraded` so reviewers never mistake them for evidence-grounded walkthroughs.
    /// Reserve the next monotonic generation sequence for a pull request. Reservations happen
    /// before generation work starts so a generation that started earlier always carries the
    /// lower sequence, even when it commits later; the conflict upsert then rejects it.
    pub async fn reserve_guide_generation_seq(&self, pr_id: &str) -> ForgeResult<i64> {
        let mut conn = self.db.pool().acquire().await?;
        sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await?;
        let result: ForgeResult<i64> = async {
            let row = sqlx::query(
                "SELECT next_seq FROM pr_guide_generation_counters WHERE pull_request_id = ?",
            )
            .bind(pr_id)
            .fetch_optional(&mut *conn)
            .await?;
            let seq = match row {
                Some(row) => {
                    let seq: i64 = row.get("next_seq");
                    sqlx::query(
                        "UPDATE pr_guide_generation_counters SET next_seq = next_seq + 1 WHERE pull_request_id = ?",
                    )
                    .bind(pr_id)
                    .execute(&mut *conn)
                    .await?;
                    seq
                }
                None => {
                    sqlx::query(
                        "INSERT INTO pr_guide_generation_counters (pull_request_id, next_seq) VALUES (?, 2)",
                    )
                    .bind(pr_id)
                    .execute(&mut *conn)
                    .await?;
                    1
                }
            };
            Ok(seq)
        }
        .await;
        match result {
            Ok(seq) => {
                sqlx::query("COMMIT").execute(&mut *conn).await?;
                Ok(seq)
            }
            Err(err) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                Err(err)
            }
        }
    }

    pub async fn insert_review_guide_with_status(
        &self,
        pull_request_id: &str,
        generation_seq: i64,
        guide: &ReviewGuide,
        coverage_complete: bool,
        has_diff_evidence: bool,
    ) -> ForgeResult<String> {
        let id = new_forge_id("prg");
        let now = Utc::now().to_rfc3339();
        let status = if guide.stale {
            "stale"
        } else if coverage_complete && has_diff_evidence {
            "ready"
        } else {
            "degraded"
        };
        sqlx::query(
            r#"
            INSERT INTO pr_review_guides (
                id, pull_request_id, head_sha, guide_version, generation_seq, status, decision_summary_json,
                risk_heatmap_json, architecture_flow_json, verification_proof_json, stops_json,
                mechanical_groups_json, coverage_json, generation_started_at, generated_at,
                coverage_complete, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(pull_request_id, head_sha, guide_version) DO UPDATE SET
                status = excluded.status,
                decision_summary_json = excluded.decision_summary_json,
                risk_heatmap_json = excluded.risk_heatmap_json,
                architecture_flow_json = excluded.architecture_flow_json,
                verification_proof_json = excluded.verification_proof_json,
                stops_json = excluded.stops_json,
                mechanical_groups_json = excluded.mechanical_groups_json,
                coverage_json = excluded.coverage_json,
                generated_at = excluded.generated_at,
                generation_seq = excluded.generation_seq,
                coverage_complete = excluded.coverage_complete,
                updated_at = excluded.updated_at
            WHERE excluded.generation_seq > pr_review_guides.generation_seq
            "#,
        )
        .bind(&id)
        .bind(pull_request_id)
        .bind(&guide.head_sha)
        .bind(guide.guide_version as i64)
        .bind(generation_seq)
        .bind(status)
        .bind(serde_json::to_string(&guide.decision_summary)?)
        .bind(serde_json::to_string(&guide.risk_heatmap)?)
        .bind(serde_json::to_string(&guide.architecture_flow)?)
        .bind(serde_json::to_string(&guide.verification_proof)?)
        .bind(serde_json::to_string(&guide.stops)?)
        .bind(serde_json::to_string(&guide.mechanical_groups)?)
        .bind(serde_json::to_string(&guide.coverage)?)
        .bind(guide.generated_at.to_rfc3339())
        .bind(guide.generated_at.to_rfc3339())
        .bind(if coverage_complete { 1 } else { 0 })
        .bind(&now)
        .bind(&now)
        .execute(self.db.pool())
        .await?;
        let stored_id: String = sqlx::query_scalar(
            "SELECT id FROM pr_review_guides WHERE pull_request_id = ? AND head_sha = ? AND guide_version = ?",
        )
        .bind(pull_request_id)
        .bind(&guide.head_sha)
        .bind(guide.guide_version as i64)
        .fetch_one(self.db.pool())
        .await?;
        Ok(stored_id)
    }

    pub async fn mark_review_guides_stale_for_new_head(
        &self,
        pull_request_id: &str,
        current_head_sha: &str,
    ) -> ForgeResult<u64> {
        let result = sqlx::query(
            r#"
            UPDATE pr_review_guides
            SET status = 'stale', updated_at = ?
            WHERE pull_request_id = ? AND head_sha != ? AND status IN ('ready','degraded')
            "#,
        )
        .bind(Utc::now().to_rfc3339())
        .bind(pull_request_id)
        .bind(current_head_sha)
        .execute(self.db.pool())
        .await?;
        Ok(result.rows_affected())
    }

    // ---------------------------------------------------------------------
    // Issue links and stack layers (projection helpers)
    // ---------------------------------------------------------------------

    pub async fn upsert_issue_link(&self, input: &IssueLinkInput) -> ForgeResult<String> {
        let id = new_forge_id("issuelink");
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            INSERT INTO issue_links (
                id, thread_id, ticket_id, provider, host, scope, issue_key, display_key,
                url, title, state_category, state_name, linked_by, snapshot_json,
                last_synced_at, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(thread_id, provider, host, scope, issue_key) DO UPDATE SET
                ticket_id = excluded.ticket_id,
                display_key = excluded.display_key,
                url = excluded.url,
                title = excluded.title,
                state_category = excluded.state_category,
                state_name = excluded.state_name,
                linked_by = excluded.linked_by,
                snapshot_json = excluded.snapshot_json,
                last_synced_at = excluded.last_synced_at,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(&id)
        .bind(&input.thread_id)
        .bind(&input.ticket_id)
        .bind(&input.provider)
        .bind(&input.host)
        .bind(&input.scope)
        .bind(&input.issue_key)
        .bind(&input.display_key)
        .bind(&input.url)
        .bind(&input.title)
        .bind(&input.state_category)
        .bind(&input.state_name)
        .bind(&input.linked_by)
        .bind(serde_json::to_string(&sanitized_storage_json(
            &input.snapshot,
        ))?)
        .bind(input.last_synced_at.map(|dt| dt.to_rfc3339()))
        .bind(&now)
        .bind(&now)
        .execute(self.db.pool())
        .await?;
        let stored_id: String = sqlx::query_scalar(
            "SELECT id FROM issue_links WHERE thread_id = ? AND provider = ? AND host = ? AND scope = ? AND issue_key = ?",
        )
        .bind(&input.thread_id)
        .bind(&input.provider)
        .bind(&input.host)
        .bind(&input.scope)
        .bind(&input.issue_key)
        .fetch_one(self.db.pool())
        .await?;
        Ok(stored_id)
    }

    pub async fn upsert_stack_layer(&self, input: &StackLayerInput) -> ForgeResult<String> {
        let existing = sqlx::query_scalar::<_, String>(
            "SELECT id FROM pr_stack_layers WHERE pull_request_id = ? AND stack_key = ?",
        )
        .bind(&input.pull_request_id)
        .bind(&input.stack_key)
        .fetch_optional(self.db.pool())
        .await?;
        if let Some(id) = existing {
            sqlx::query(
                r#"
                UPDATE pr_stack_layers
                SET stack_kind = ?, position = ?, size = ?, base_layer_pr_id = ?, updated_at = ?
                WHERE id = ?
                "#,
            )
            .bind(&input.stack_kind)
            .bind(input.position as i64)
            .bind(input.size as i64)
            .bind(&input.base_layer_pr_id)
            .bind(Utc::now().to_rfc3339())
            .bind(&id)
            .execute(self.db.pool())
            .await?;
            return Ok(id);
        }
        let id = new_forge_id("stack");
        sqlx::query(
            r#"
            INSERT INTO pr_stack_layers (
                id, pull_request_id, stack_key, stack_kind, position, size, base_layer_pr_id, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(&input.pull_request_id)
        .bind(&input.stack_key)
        .bind(&input.stack_kind)
        .bind(input.position as i64)
        .bind(input.size as i64)
        .bind(&input.base_layer_pr_id)
        .bind(Utc::now().to_rfc3339())
        .execute(self.db.pool())
        .await?;
        Ok(id)
    }

    /// List active watches joined to their pull-request projection identity. This is the
    /// coordinator's durable polling queue; canonical provider state is still re-read every tick.
    pub async fn list_active_watch_targets(&self) -> ForgeResult<Vec<ActiveWatchTarget>> {
        let rows = sqlx::query(
            r#"
            SELECT w.id, w.thread_id, w.pull_request_id, w.until, w.baseline_head_sha, w.head_sha,
                   w.failed_checks_json, w.passed_checks_json, w.owed_checks_json,
                   w.awaiting_approval_json, w.remarks_through, w.remark_ids_json, w.conflicting,
                   w.rebase_required, w.merge_queue_removal_id, w.checks_awaited_since,
                   w.checks_pending, w.comment_only_wakes, w.consecutive_read_failures,
                   w.last_read_at, w.next_poll_after,
                   p.provider, p.host, p.repository, p.number
            FROM pr_watches w
            JOIN pull_requests p ON p.id = w.pull_request_id
            WHERE w.state = 'watching'
            ORDER BY w.updated_at ASC
            "#,
        )
        .fetch_all(self.db.pool())
        .await?;
        let mut out = Vec::new();
        for row in rows {
            let until = match row.get::<String, _>("until").as_str() {
                "merged" => WatchUntil::Merged,
                "manual" => WatchUntil::Manual,
                _ => WatchUntil::Checks,
            };
            let state = PrWatchState {
                until,
                lifecycle: WatchLifecycle::Watching,
                baseline_head_sha: row.get("baseline_head_sha"),
                head_sha: row.get("head_sha"),
                failed_checks: parse_json_row(&row, "failed_checks_json")?,
                passed_checks: parse_json_row(&row, "passed_checks_json")?,
                owed_checks: parse_json_row(&row, "owed_checks_json")?,
                awaiting_approval_checks: parse_json_row(&row, "awaiting_approval_json")?,
                remarks_through: parse_opt_dt(row.get("remarks_through"))?,
                remark_ids: parse_json_row(&row, "remark_ids_json")?,
                conflicting: row.get::<i64, _>("conflicting") != 0,
                rebase_required: row.get::<Option<i64>, _>("rebase_required").map(|v| v != 0),
                merge_queue_removal_id: row.get("merge_queue_removal_id"),
                checks_awaited_since: parse_opt_dt(row.get("checks_awaited_since"))?,
                checks_pending: row
                    .get::<Option<i64>, _>("checks_pending")
                    .map(|v| v as u32),
                comment_only_wakes: row.get::<i64, _>("comment_only_wakes") as u32,
                consecutive_read_failures: row.get::<i64, _>("consecutive_read_failures") as u32,
                last_read_at: parse_opt_dt(row.get("last_read_at"))?,
                next_poll_after: parse_opt_dt(row.get("next_poll_after"))?,
            };
            out.push(ActiveWatchTarget {
                watch_id: row.get("id"),
                thread_id: row.get("thread_id"),
                pull_request_id: row.get("pull_request_id"),
                provider: row.get("provider"),
                host: row.get("host"),
                repository: row.get("repository"),
                number: row.get::<i64, _>("number") as u64,
                until,
                state,
            });
        }
        Ok(out)
    }

    /// Count durable rerun intents previously emitted for a check. Auto-fix attempts are the
    /// conservative budget ledger because they survive process crashes before outbox execution.
    pub async fn count_ci_rerun_requests(
        &self,
        pull_request_id: &str,
        check_name: &str,
    ) -> ForgeResult<u32> {
        let count = sqlx::query_scalar::<_, i64>(
            r#"
            SELECT COUNT(*) FROM auto_fix_attempts a
            JOIN ci_runs c ON c.id = a.ci_run_id
            WHERE a.pull_request_id = ? AND c.check_name = ? AND a.kind = 'ci_rerun'
            "#,
        )
        .bind(pull_request_id)
        .bind(check_name)
        .fetch_one(self.db.pool())
        .await?;
        Ok(count.max(0) as u32)
    }

    /// Count targeted-fix attempts with the same deterministic failure signature. CI reruns
    /// deliberately do not count here so flaky infrastructure can use its separate rerun budget.
    pub async fn count_identical_targeted_fix_attempts(
        &self,
        pull_request_id: &str,
        failure_signature: &str,
    ) -> ForgeResult<u32> {
        let count = sqlx::query_scalar::<_, i64>(
            r#"
            SELECT COUNT(*) FROM auto_fix_attempts
            WHERE pull_request_id = ? AND failure_signature = ? AND kind = 'targeted_fix'
            "#,
        )
        .bind(pull_request_id)
        .bind(failure_signature)
        .fetch_one(self.db.pool())
        .await?;
        Ok(count.max(0) as u32)
    }

    pub async fn review_guide_status(
        &self,
        pull_request_id: &str,
        head_sha: &str,
    ) -> ForgeResult<Option<(String, bool)>> {
        let row = sqlx::query(
            r#"
            SELECT status, coverage_complete FROM pr_review_guides
            WHERE pull_request_id = ? AND head_sha = ?
            ORDER BY generated_at DESC LIMIT 1
            "#,
        )
        .bind(pull_request_id)
        .bind(head_sha)
        .fetch_optional(self.db.pool())
        .await?;
        Ok(row.map(|row| {
            (
                row.get::<String, _>("status"),
                row.get::<i64, _>("coverage_complete") != 0,
            )
        }))
    }
}

#[derive(Debug, Clone)]
pub struct ActiveWatchTarget {
    pub watch_id: String,
    pub thread_id: String,
    pub pull_request_id: String,
    pub provider: String,
    pub host: String,
    pub repository: String,
    pub number: u64,
    pub until: WatchUntil,
    pub state: PrWatchState,
}

#[derive(Debug, Clone)]
pub struct WebhookTriggerInput {
    pub agent_id: Option<String>,
    pub mission_id: Option<String>,
    pub name: String,
    pub source_kind: String,
    pub signing_secret_ref: String,
    pub signing_scheme: String,
    pub endpoint_token_hash: String,
    pub repo_scope: Vec<String>,
    pub filter_rules: serde_json::Value,
    pub coalesce_policy: CoalescePolicy,
}

#[derive(Debug, Clone)]
pub struct DeliveryRecordInput {
    pub trigger_id: String,
    pub delivery_id: String,
    pub semantic_event_key: Option<String>,
    pub event_type: String,
    pub provider: Option<String>,
    pub repository: Option<String>,
    pub object_kind: Option<String>,
    pub object_key: Option<String>,
    pub actor_login: Option<String>,
    pub actor_is_bot: Option<bool>,
    pub caused_by_opensui: bool,
    pub caused_object_ids: Vec<String>,
    pub payload: serde_json::Value,
    pub payload_sha256: String,
    pub received_at: DateTime<Utc>,
    pub outcome: DeliveryOutcome,
    pub skip_reason: Option<IntakeSkipReason>,
    pub coalesce_key: Option<String>,
    pub run_thread_id: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliveryInsertOutcome {
    Inserted { id: String },
    Replay { existing_id: String },
}

#[derive(Debug, Clone)]
pub struct ForgeActionInput {
    pub provider: String,
    pub host: String,
    pub repository: Option<String>,
    pub object_kind: Option<String>,
    pub object_key: Option<String>,
    pub action: String,
    pub status: String,
    pub actor_login: String,
    pub thread_id: Option<String>,
    pub ticket_id: Option<String>,
    pub auto_fix_attempt_id: Option<String>,
    pub idempotency_key: String,
    pub request_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForgeActionInsertOutcome {
    Inserted { id: String },
    AlreadyExists { id: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForgeActionRecovery {
    pub id: String,
    pub provider: String,
    pub host: String,
    pub repository: Option<String>,
    pub action: String,
    pub idempotency_key: String,
    pub request_digest: String,
    pub response_object_ids: Vec<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct CiRunRecordInput {
    pub pull_request_id: String,
    pub provider: String,
    pub host: String,
    pub repository: String,
    pub pr_number: u64,
    pub head_sha: String,
    pub check_name: String,
    pub workflow_name: Option<String>,
    pub external_id: Option<String>,
    pub url: Option<String>,
    pub status: String,
    pub conclusion: Option<String>,
    pub required: bool,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub log_tail: Option<String>,
    pub log_truncated: bool,
    pub annotations: Vec<crate::types::CheckAnnotation>,
    pub failure_signature: Option<String>,
    pub classification: Option<String>,
    pub classification_json: serde_json::Value,
    pub rerun_count: u32,
}

#[derive(Debug, Clone)]
pub struct AutoFixAttemptInput {
    pub pull_request_id: String,
    pub ci_run_id: Option<String>,
    pub thread_id: Option<String>,
    pub delegated_task_id: Option<String>,
    pub kind: String,
    pub status: String,
    pub failure_signature: Option<String>,
    pub prompt_digest: String,
    pub base_head_sha: Option<String>,
    pub pushed_commit_sha: Option<String>,
    pub verify_passed: Option<bool>,
    pub error_summary: Option<String>,
}

#[derive(Debug, Clone)]
pub struct IssueLinkInput {
    pub thread_id: String,
    pub ticket_id: Option<String>,
    pub provider: String,
    pub host: String,
    pub scope: String,
    pub issue_key: String,
    pub display_key: String,
    pub url: String,
    pub title: String,
    pub state_category: Option<String>,
    pub state_name: Option<String>,
    pub linked_by: String,
    pub snapshot: serde_json::Value,
    pub last_synced_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct StackLayerInput {
    pub pull_request_id: String,
    pub stack_key: String,
    pub stack_kind: String,
    pub position: u32,
    pub size: u32,
    pub base_layer_pr_id: Option<String>,
}

fn pull_request_snapshot(detail: &PullRequestDetail) -> serde_json::Value {
    let raw = match detail
        .raw
        .get("unified_diff")
        .and_then(serde_json::Value::as_str)
        .filter(|diff| !diff.trim().is_empty())
    {
        Some(diff) => serde_json::json!({ "unified_diff": diff }),
        None => serde_json::json!({}),
    };
    serde_json::json!({
        "schema_version": 1,
        "provider": detail.provider,
        "host": detail.host,
        "repository": detail.repository,
        "number": detail.number,
        "url": detail.url,
        "title": detail.title,
        "body": detail.body,
        "author": detail.author,
        "author_login": detail.author.as_ref().map(|actor| actor.login.clone()),
        "head_branch": detail.head_branch,
        "base_branch": detail.base_branch,
        "head_sha": detail.head_sha,
        "state": detail.state,
        "is_draft": detail.is_draft,
        "mergeability": detail.mergeability,
        "rebase_required": detail.rebase_required,
        "review_decision": detail.review_decision,
        "additions": detail.additions,
        "deletions": detail.deletions,
        "changed_files": detail.changed_files,
        "labels": detail.labels,
        "reviewers": detail.reviewers,
        "updated_at": detail.updated_at,
        "merged_at": detail.merged_at,
        "closed_at": detail.closed_at,
        "merge_commit_sha": detail.merge_commit_sha,
        "merge_queue_removal_id": detail.merge_queue_removal_id,
        "raw": raw,
        "checks": detail.checks.iter().map(|check| serde_json::json!({
            "name": check.name,
            "external_id": check.external_id,
            "status": check.status,
            "conclusion": check.conclusion,
            "required": check.required,
            "url": check.url,
            "started_at": check.started_at,
            "completed_at": check.completed_at,
        })).collect::<Vec<_>>(),
        "files": detail.files.iter().map(|file| serde_json::json!({
            "path": file.path,
            "status": file.status,
            "additions": file.additions,
            "deletions": file.deletions,
        })).collect::<Vec<_>>(),
    })
}

/// Sanitize provider-controlled JSON before durable storage. String leaves are capped and
/// deterministic token-shaped secrets are replaced; object structure and provenance remain.
fn sanitized_storage_json(value: &serde_json::Value) -> serde_json::Value {
    const DEFAULT_MAX_CHARS: usize = 4_096;
    const DIFF_MAX_CHARS: usize = 65_536;

    fn sanitize(
        value: &serde_json::Value,
        key: Option<&str>,
        scanner: &SecretScanner,
    ) -> serde_json::Value {
        match value {
            serde_json::Value::String(text) => {
                let redacted = scanner.redact_text(text);
                let limit = if key == Some("unified_diff") {
                    DIFF_MAX_CHARS
                } else {
                    DEFAULT_MAX_CHARS
                };
                let truncated: String = redacted.chars().take(limit).collect();
                if redacted.chars().count() > limit {
                    serde_json::Value::String(format!("{truncated}…[truncated]"))
                } else {
                    serde_json::Value::String(truncated)
                }
            }
            serde_json::Value::Array(values) => serde_json::Value::Array(
                values
                    .iter()
                    .map(|item| sanitize(item, None, scanner))
                    .collect(),
            ),
            serde_json::Value::Object(object) => serde_json::Value::Object(
                object
                    .iter()
                    .map(|(child_key, item)| {
                        (
                            child_key.clone(),
                            sanitize(item, Some(child_key.as_str()), scanner),
                        )
                    })
                    .collect(),
            ),
            other => other.clone(),
        }
    }
    sanitize(value, None, &SecretScanner::default())
}

fn checks_state_summary(detail: &PullRequestDetail) -> &'static str {
    if detail.checks.iter().any(|check| check.is_failure()) {
        "failure"
    } else if detail.checks.iter().any(|check| !check.is_complete()) {
        "pending"
    } else if detail.checks.is_empty() {
        "unknown"
    } else {
        "success"
    }
}

fn parse_json_row<T>(row: &sqlx::sqlite::SqliteRow, column: &str) -> ForgeResult<T>
where
    T: for<'de> Deserialize<'de>,
{
    let raw: String = row.try_get(column)?;
    serde_json::from_str(&raw).map_err(ForgeError::from)
}

fn parse_dt(raw: &str) -> ForgeResult<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|_| ForgeError::MalformedData(format!("invalid RFC3339 timestamp `{raw}`")))
}

fn parse_opt_dt(raw: Option<String>) -> ForgeResult<Option<DateTime<Utc>>> {
    raw.map(|value| parse_dt(&value)).transpose()
}

#[allow(dead_code)]
fn _assert_btree_serde(_: BTreeSet<String>) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{
        CheckConclusion, CheckRun, CheckStatus, Mergeability, PullRequestState, ReviewDecision,
    };
    use opensui_db::Database;

    async fn db() -> Database {
        Database::connect_in_memory().await.unwrap()
    }

    async fn seed_thread(db: &Database, agent_id: &str, thread_id: &str) {
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            INSERT INTO agents (
                id, name, role_title, workspace_path, droplet_config_json, primary_provider,
                primary_model, created_at, updated_at
            ) VALUES (?, 'agent', 'role', '/tmp', '{}', 'mock', 'mock', ?, ?)
            "#,
        )
        .bind(agent_id)
        .bind(&now)
        .bind(&now)
        .execute(db.pool())
        .await
        .unwrap();
        sqlx::query(
            r#"
            INSERT INTO threads (id, agent_id, title, provider, model, created_at, updated_at)
            VALUES (?, ?, 'thread', 'mock', 'mock', ?, ?)
            "#,
        )
        .bind(thread_id)
        .bind(agent_id)
        .bind(&now)
        .bind(&now)
        .execute(db.pool())
        .await
        .unwrap();
    }

    fn trigger_input() -> WebhookTriggerInput {
        WebhookTriggerInput {
            agent_id: None,
            mission_id: Some("mission-text-no-fk".into()),
            name: "github".into(),
            source_kind: "github".into(),
            signing_secret_ref: "sec_ref".into(),
            signing_scheme: "hmac-sha256-v1".into(),
            endpoint_token_hash: "hash".into(),
            repo_scope: vec!["org/repo".into()],
            filter_rules: serde_json::json!([]),
            coalesce_policy: CoalescePolicy::LatestWins,
        }
    }

    fn delivery(
        trigger_id: &str,
        delivery_id: &str,
        outcome: DeliveryOutcome,
    ) -> DeliveryRecordInput {
        DeliveryRecordInput {
            trigger_id: trigger_id.into(),
            delivery_id: delivery_id.into(),
            semantic_event_key: Some("semantic".into()),
            event_type: "check_run".into(),
            provider: Some("github".into()),
            repository: Some("org/repo".into()),
            object_kind: Some("check_run".into()),
            object_key: Some("check-1".into()),
            actor_login: Some("bot[bot]".into()),
            actor_is_bot: Some(true),
            caused_by_opensui: false,
            caused_object_ids: vec![],
            payload: serde_json::json!({"x":1}),
            payload_sha256: "hash".into(),
            received_at: Utc::now(),
            outcome,
            skip_reason: None,
            coalesce_key: Some("github:org/repo:pr:42:ci".into()),
            run_thread_id: None,
            error: None,
        }
    }

    #[tokio::test]
    async fn migration_applies_and_delivery_replay_dedupes() {
        let db = db().await;
        let repo = ForgeRepository::new(&db);
        let trigger = repo.create_webhook_trigger(&trigger_input()).await.unwrap();
        let first = repo
            .record_delivery(&delivery(&trigger, "delivery-1", DeliveryOutcome::Started))
            .await
            .unwrap();
        assert!(matches!(first, DeliveryInsertOutcome::Inserted { .. }));
        let second = repo
            .record_delivery(&delivery(&trigger, "delivery-1", DeliveryOutcome::Started))
            .await
            .unwrap();
        assert!(matches!(second, DeliveryInsertOutcome::Replay { .. }));
        assert_eq!(repo.delivery_count(&trigger).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn forge_action_idempotency_echo_ids_and_crash_recovery_projection() {
        let db = db().await;
        let repo = ForgeRepository::new(&db);
        let input = ForgeActionInput {
            provider: "github".into(),
            host: "github.com".into(),
            repository: Some("org/repo".into()),
            object_kind: Some("pull_request".into()),
            object_key: Some("org/repo#42".into()),
            action: "pr.comment".into(),
            status: "sending".into(),
            actor_login: "opensui[bot]".into(),
            thread_id: None,
            ticket_id: Some("ticket-text-no-fk".into()),
            auto_fix_attempt_id: None,
            idempotency_key: "comment-42-abc".into(),
            request_digest: "digest".into(),
        };
        let first = repo.record_forge_action(&input).await.unwrap();
        let second = repo.record_forge_action(&input).await.unwrap();
        assert!(matches!(first, ForgeActionInsertOutcome::Inserted { .. }));
        assert!(matches!(
            second,
            ForgeActionInsertOutcome::AlreadyExists { .. }
        ));

        let action_id = match first {
            ForgeActionInsertOutcome::Inserted { id } => id,
            _ => unreachable!(),
        };
        assert_eq!(repo.list_sending_actions().await.unwrap().len(), 1);
        repo.mark_forge_action_done(&action_id, &["comment-node-1".into()])
            .await
            .unwrap();
        assert!(repo
            .list_response_object_ids("github", "github.com", Some("org/repo"))
            .await
            .unwrap()
            .contains("comment-node-1"));
    }

    fn detail() -> PullRequestDetail {
        PullRequestDetail {
            provider: "github".into(),
            host: "github.com".into(),
            repository: "org/repo".into(),
            number: 42,
            url: "https://github.com/org/repo/pull/42".into(),
            title: "PR".into(),
            body: String::new(),
            author: None,
            head_branch: "feature".into(),
            base_branch: "main".into(),
            head_sha: "head".into(),
            state: PullRequestState::Open,
            is_draft: false,
            mergeability: Mergeability::Mergeable,
            rebase_required: Some(false),
            review_decision: ReviewDecision::Approved,
            checks: vec![CheckRun {
                external_id: "1".into(),
                name: "test".into(),
                workflow_name: None,
                status: CheckStatus::Completed,
                conclusion: Some(CheckConclusion::Success),
                required: true,
                url: None,
                details_url: None,
                started_at: None,
                completed_at: None,
                annotations: Vec::new(),
            }],
            labels: vec![],
            reviewers: vec![],
            additions: 1,
            deletions: 1,
            changed_files: 1,
            files: vec![],
            updated_at: Utc::now(),
            merged_at: None,
            closed_at: None,
            merge_commit_sha: None,
            merge_queue_removal_id: None,
            raw: serde_json::Value::Null,
        }
    }

    #[tokio::test]
    async fn pr_projection_and_watch_state_survive_roundtrip() {
        let db = db().await;
        seed_thread(&db, "agt_test", "thr_test").await;
        let repo = ForgeRepository::new(&db);
        let pr_id = repo.upsert_pull_request(&detail()).await.unwrap();
        repo.link_thread_pull_request("thr_test", &pr_id, "created", "agent")
            .await
            .unwrap();

        let mut state = PrWatchState {
            head_sha: Some("head".into()),
            ..Default::default()
        };
        state.failed_checks.insert("test".into());
        state.remark_ids.insert("remark-1".into());
        let watch_id = repo
            .upsert_watch("thr_test", &pr_id, WatchUntil::Checks, &state)
            .await
            .unwrap();
        let loaded = repo.load_watch(&watch_id).await.unwrap().unwrap();
        assert_eq!(loaded.0, "thr_test");
        assert_eq!(loaded.1, pr_id);
        assert!(loaded.3.failed_checks.contains("test"));
        assert!(loaded.3.remark_ids.contains("remark-1"));
    }

    #[tokio::test]
    async fn auto_fix_budget_counts_are_durable() {
        let db = db().await;
        let repo = ForgeRepository::new(&db);
        let pr_id = repo.upsert_pull_request(&detail()).await.unwrap();
        for _ in 0..2 {
            repo.record_auto_fix_attempt(&AutoFixAttemptInput {
                pull_request_id: pr_id.clone(),
                ci_run_id: None,
                thread_id: None,
                delegated_task_id: None,
                kind: "targeted_fix".into(),
                status: "pushed".into(),
                failure_signature: Some("sig".into()),
                prompt_digest: "digest".into(),
                base_head_sha: None,
                pushed_commit_sha: None,
                verify_passed: Some(true),
                error_summary: None,
            })
            .await
            .unwrap();
        }
        assert_eq!(
            repo.count_auto_fix_attempts(&pr_id, Some("targeted_fix"))
                .await
                .unwrap(),
            2
        );
        assert_eq!(
            repo.count_identical_failure_attempts(&pr_id, "sig")
                .await
                .unwrap(),
            2
        );
    }
}
