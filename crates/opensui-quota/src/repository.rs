use chrono::{DateTime, Utc};
use opensui_db::Database;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use uuid::Uuid;

use crate::error::{QuotaError, QuotaResult};
use crate::pricing::{ModelPricing, PricingEngine};
use crate::probe::FailureClass;
use crate::recovery::{arm_key, recovery_state_at, resume_key, RecoveryState};
use crate::types::{
    AuthKind, BudgetPolicy, BudgetScopeType, PoolStrategy, ProbeEvidence, ProviderAccount,
    ProviderHealthState, QuotaSnapshot, ResetCreditRedeemPolicy, UsageLedgerEntry,
};

#[derive(Debug, Clone)]
pub struct QuotaRepository {
    db: Database,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredQuotaSnapshot {
    pub id: Uuid,
    pub snapshot: QuotaSnapshot,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CostSummary {
    pub entry_count: i64,
    pub total_cost_usd: f64,
    pub cache_savings_usd: f64,
    pub uncached_input_tokens: i64,
    pub cached_input_tokens: i64,
    pub cache_creation_tokens: i64,
    pub cache_creation_1h_tokens: i64,
    pub output_tokens: i64,
    pub reasoning_tokens: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageLimitRecoveryRow {
    pub id: String,
    pub thread_id: String,
    pub run_id: String,
    pub provider: String,
    pub provider_account_id: Option<String>,
    pub model: String,
    pub failure_class: String,
    pub reset_at: Option<DateTime<Utc>>,
    pub auto_resume: bool,
    pub snooze_until: Option<DateTime<Utc>>,
    pub state: RecoveryState,
    pub arm_key: String,
    pub resume_key: Option<String>,
    pub attempts: i64,
    pub last_error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderFailureHoldRow {
    pub id: String,
    pub provider: String,
    pub provider_account_id: Option<String>,
    pub model: String,
    pub cause_code: String,
    pub ends_at: Option<DateTime<Utc>>,
    pub spent: bool,
    pub refused: bool,
    pub not_offered: bool,
}

impl QuotaRepository {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub fn database(&self) -> &Database {
        &self.db
    }

    // ---------------- provider accounts ----------------

    pub async fn upsert_provider_account(&self, account: &ProviderAccount) -> QuotaResult<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            INSERT INTO provider_accounts (
                id, provider, environment_id, label, email, workspace_id, plan, auth_kind,
                credential_ref, credential_fingerprint, pool_strategy, interactive_reserve_percent,
                enabled, health_state, health_message, last_probe_at, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(id) DO UPDATE SET
                provider = excluded.provider,
                environment_id = excluded.environment_id,
                label = excluded.label,
                email = excluded.email,
                workspace_id = excluded.workspace_id,
                plan = excluded.plan,
                auth_kind = excluded.auth_kind,
                credential_ref = excluded.credential_ref,
                credential_fingerprint = excluded.credential_fingerprint,
                pool_strategy = excluded.pool_strategy,
                interactive_reserve_percent = excluded.interactive_reserve_percent,
                enabled = excluded.enabled,
                health_state = excluded.health_state,
                health_message = excluded.health_message,
                last_probe_at = excluded.last_probe_at,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(&account.id)
        .bind(&account.provider)
        .bind(&account.environment_id)
        .bind(&account.label)
        .bind(&account.email)
        .bind(&account.workspace_id)
        .bind(&account.plan)
        .bind(account.auth_kind.as_db_str())
        .bind(&account.credential_ref)
        .bind(&account.credential_fingerprint)
        .bind(account.pool_strategy.as_db_str())
        .bind(account.interactive_reserve_percent)
        .bind(if account.enabled { 1 } else { 0 })
        .bind(account.health_state.as_db_str())
        .bind(&account.health_message)
        .bind(account.last_probe_at.map(|value| value.to_rfc3339()))
        .bind(account.created_at.to_rfc3339())
        .bind(now)
        .execute(self.db.pool())
        .await?;
        Ok(())
    }

    pub async fn get_provider_account(&self, account_id: &str) -> QuotaResult<ProviderAccount> {
        let row = sqlx::query("SELECT * FROM provider_accounts WHERE id = ?")
            .bind(account_id)
            .fetch_optional(self.db.pool())
            .await?
            .ok_or_else(|| QuotaError::NotFound(format!("provider account {account_id}")))?;
        row_to_account(&row)
    }

    pub async fn list_provider_accounts(
        &self,
        provider: Option<&str>,
        enabled_only: bool,
    ) -> QuotaResult<Vec<ProviderAccount>> {
        let rows = match (provider, enabled_only) {
            (Some(provider), true) => sqlx::query(
                "SELECT * FROM provider_accounts WHERE provider = ? AND enabled = 1 ORDER BY id",
            )
            .bind(provider)
            .fetch_all(self.db.pool())
            .await?,
            (Some(provider), false) => {
                sqlx::query("SELECT * FROM provider_accounts WHERE provider = ? ORDER BY id")
                    .bind(provider)
                    .fetch_all(self.db.pool())
                    .await?
            }
            (None, true) => {
                sqlx::query(
                    "SELECT * FROM provider_accounts WHERE enabled = 1 ORDER BY provider, id",
                )
                .fetch_all(self.db.pool())
                .await?
            }
            (None, false) => {
                sqlx::query("SELECT * FROM provider_accounts ORDER BY provider, id")
                    .fetch_all(self.db.pool())
                    .await?
            }
        };
        rows.iter().map(row_to_account).collect()
    }

    pub async fn mark_probe_success(
        &self,
        account_id: &str,
        checked_at: DateTime<Utc>,
    ) -> QuotaResult<()> {
        sqlx::query(
            "UPDATE provider_accounts SET health_state = 'OK', health_message = NULL, last_probe_at = ?, updated_at = ? WHERE id = ?",
        )
        .bind(checked_at.to_rfc3339())
        .bind(Utc::now().to_rfc3339())
        .bind(account_id)
        .execute(self.db.pool())
        .await?;
        Ok(())
    }

    /// Record a probe failure without touching `quota_latest`. This preserves the last
    /// good account-specific snapshot and prevents cross-account mislabeling.
    pub async fn record_probe_failure(
        &self,
        account_id: &str,
        health_state: ProviderHealthState,
        message: &str,
    ) -> QuotaResult<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "UPDATE provider_accounts SET health_state = ?, health_message = ?, last_probe_at = ?, updated_at = ? WHERE id = ?",
        )
        .bind(health_state.as_db_str())
        .bind(message)
        .bind(&now)
        .bind(&now)
        .bind(account_id)
        .execute(self.db.pool())
        .await?;
        Ok(())
    }

    // ---------------- snapshots ----------------

    pub async fn record_snapshot(&self, snapshot: &QuotaSnapshot) -> QuotaResult<Uuid> {
        let id = Uuid::new_v4();
        let created_at = Utc::now().to_rfc3339();
        let windows_json = serde_json::to_string(&snapshot.windows)?;
        let reset_credits_json = snapshot
            .reset_credits
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let unavailable_json = snapshot
            .unavailable
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let worst_remaining = snapshot.worst_remaining_percent();
        let next_reset = snapshot.next_reset_at().map(|value| value.to_rfc3339());
        let pace_json = serde_json::json!({
            "evidence": snapshot.evidence,
            "staleness_seconds": snapshot.staleness_seconds,
        })
        .to_string();

        let mut tx = self.db.pool().begin().await?;
        sqlx::query(
            r#"
            INSERT INTO quota_snapshots (
                id, provider_account_id, checked_at, windows_json, reset_credits_json,
                zero_spend_cap, evidence, unavailable_json, raw_hash, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(id.to_string())
        .bind(&snapshot.provider_account_id)
        .bind(snapshot.checked_at.to_rfc3339())
        .bind(&windows_json)
        .bind(reset_credits_json)
        .bind(if snapshot.zero_spend_cap { 1 } else { 0 })
        .bind(snapshot.evidence.as_db_str())
        .bind(unavailable_json)
        .bind(&snapshot.raw_hash)
        .bind(&created_at)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            r#"
            INSERT INTO quota_latest (
                provider_account_id, snapshot_id, windows_json, worst_remaining_percent,
                next_reset_at, pace_json, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(provider_account_id) DO UPDATE SET
                snapshot_id = excluded.snapshot_id,
                windows_json = excluded.windows_json,
                worst_remaining_percent = excluded.worst_remaining_percent,
                next_reset_at = excluded.next_reset_at,
                pace_json = excluded.pace_json,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(&snapshot.provider_account_id)
        .bind(id.to_string())
        .bind(&windows_json)
        .bind(worst_remaining)
        .bind(next_reset)
        .bind(&pace_json)
        .bind(&created_at)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "UPDATE provider_accounts SET health_state = 'OK', health_message = NULL, last_probe_at = ?, updated_at = ? WHERE id = ?",
        )
        .bind(snapshot.checked_at.to_rfc3339())
        .bind(&created_at)
        .bind(&snapshot.provider_account_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(id)
    }

    pub async fn latest_snapshot(
        &self,
        account_id: &str,
    ) -> QuotaResult<Option<StoredQuotaSnapshot>> {
        let row = sqlx::query(
            r#"
            SELECT s.id AS snapshot_id, s.*
            FROM quota_latest l
            JOIN quota_snapshots s ON s.id = l.snapshot_id
            WHERE l.provider_account_id = ?
            "#,
        )
        .bind(account_id)
        .fetch_optional(self.db.pool())
        .await?;
        row.map(|row| row_to_stored_snapshot(&row)).transpose()
    }

    pub async fn snapshot_history(
        &self,
        account_id: &str,
        limit: i64,
    ) -> QuotaResult<Vec<StoredQuotaSnapshot>> {
        let rows = sqlx::query(
            "SELECT id AS snapshot_id, * FROM quota_snapshots WHERE provider_account_id = ? ORDER BY checked_at DESC LIMIT ?",
        )
        .bind(account_id)
        .bind(limit)
        .fetch_all(self.db.pool())
        .await?;
        rows.iter().map(row_to_stored_snapshot).collect()
    }

    // ---------------- exact usage ledger ----------------

    /// Insert exact per-turn usage. Returns `false` when `(provider, dedupe_key)`
    /// already exists, making transcript replays and adapter retries safe.
    pub async fn insert_usage_ledger_entry(&self, entry: &UsageLedgerEntry) -> QuotaResult<bool> {
        Self::insert_usage_ledger_entry_on(self.db.pool(), entry).await
    }

    /// Transaction-composable form of the canonical usage-ledger insert. The SQL and
    /// idempotence boundary are intentionally shared with `insert_usage_ledger_entry`.
    pub async fn insert_usage_ledger_entry_in_transaction(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        entry: &UsageLedgerEntry,
    ) -> QuotaResult<bool> {
        Self::insert_usage_ledger_entry_on(&mut **tx, entry).await
    }

    async fn insert_usage_ledger_entry_on<'e, E>(
        executor: E,
        entry: &UsageLedgerEntry,
    ) -> QuotaResult<bool>
    where
        E: sqlx::Executor<'e, Database = sqlx::Sqlite>,
    {
        let metadata_json = serde_json::to_string(&entry.metadata)?;
        let result = sqlx::query(
            r#"
            INSERT OR IGNORE INTO usage_ledger (
                id, occurred_at, agent_id, thread_id, run_id, turn_seq, delegated_task_id,
                mission_id, parity_item_id, ticket_id, pr_url, provider, provider_account_id,
                provider_instance_id, provider_session_id, native_session_id, requested_model,
                executed_model, reasoning_effort, service_tier, uncached_input_tokens,
                cached_input_tokens, cache_creation_tokens, cache_creation_1h_tokens,
                output_tokens, reasoning_tokens, cost_usd, cost_source, input_cost_usd,
                cache_read_cost_usd, cache_write_cost_usd, output_cost_usd, speed_premium_usd,
                cache_savings_usd, usage_status, usage_scope, attribution_confidence,
                dedupe_key, source_event_id, metadata_json, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(entry.id.to_string())
        .bind(entry.occurred_at.to_rfc3339())
        .bind(&entry.agent_id)
        .bind(&entry.thread_id)
        .bind(&entry.run_id)
        .bind(entry.turn_seq)
        .bind(&entry.delegated_task_id)
        .bind(&entry.mission_id)
        .bind(&entry.parity_item_id)
        .bind(&entry.ticket_id)
        .bind(&entry.pr_url)
        .bind(&entry.provider)
        .bind(&entry.provider_account_id)
        .bind(&entry.provider_instance_id)
        .bind(&entry.provider_session_id)
        .bind(&entry.native_session_id)
        .bind(&entry.requested_model)
        .bind(&entry.executed_model)
        .bind(&entry.reasoning_effort)
        .bind(&entry.service_tier)
        .bind(entry.uncached_input_tokens)
        .bind(entry.cached_input_tokens)
        .bind(entry.cache_creation_tokens)
        .bind(entry.cache_creation_1h_tokens)
        .bind(entry.output_tokens)
        .bind(entry.reasoning_tokens)
        .bind(entry.cost_usd)
        .bind(entry.cost_source.as_db_str())
        .bind(entry.input_cost_usd)
        .bind(entry.cache_read_cost_usd)
        .bind(entry.cache_write_cost_usd)
        .bind(entry.output_cost_usd)
        .bind(entry.speed_premium_usd)
        .bind(entry.cache_savings_usd)
        .bind(entry.usage_status.as_db_str())
        .bind(entry.usage_scope.as_db_str())
        .bind(entry.attribution_confidence.as_db_str())
        .bind(&entry.dedupe_key)
        .bind(&entry.source_event_id)
        .bind(metadata_json)
        .bind(Utc::now().to_rfc3339())
        .execute(executor)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    pub async fn usage_ledger_count(&self) -> QuotaResult<i64> {
        Ok(sqlx::query_scalar("SELECT COUNT(*) FROM usage_ledger")
            .fetch_one(self.db.pool())
            .await?)
    }

    pub async fn cost_per_pr(&self, pr_url: &str) -> QuotaResult<CostSummary> {
        self.cost_summary_where("pr_url = ?", pr_url).await
    }

    pub async fn cost_per_mission(&self, mission_id: &str) -> QuotaResult<CostSummary> {
        self.cost_summary_where("mission_id = ?", mission_id).await
    }

    pub async fn cost_per_ticket(&self, ticket_id: &str) -> QuotaResult<CostSummary> {
        self.cost_summary_where("ticket_id = ?", ticket_id).await
    }

    async fn cost_summary_where(&self, predicate: &str, value: &str) -> QuotaResult<CostSummary> {
        let sql = format!(
            r#"
            SELECT COUNT(*) AS entry_count,
                   COALESCE(SUM(cost_usd), 0.0) AS total_cost_usd,
                   COALESCE(SUM(cache_savings_usd), 0.0) AS cache_savings_usd,
                   COALESCE(SUM(uncached_input_tokens), 0) AS uncached_input_tokens,
                   COALESCE(SUM(cached_input_tokens), 0) AS cached_input_tokens,
                   COALESCE(SUM(cache_creation_tokens), 0) AS cache_creation_tokens,
                   COALESCE(SUM(cache_creation_1h_tokens), 0) AS cache_creation_1h_tokens,
                   COALESCE(SUM(output_tokens), 0) AS output_tokens,
                   COALESCE(SUM(reasoning_tokens), 0) AS reasoning_tokens
            FROM usage_ledger
            WHERE {predicate}
            "#
        );
        let row = sqlx::query(&sql)
            .bind(value)
            .fetch_one(self.db.pool())
            .await?;
        Ok(CostSummary {
            entry_count: row.try_get("entry_count")?,
            total_cost_usd: row.try_get("total_cost_usd")?,
            cache_savings_usd: row.try_get("cache_savings_usd")?,
            uncached_input_tokens: row.try_get("uncached_input_tokens")?,
            cached_input_tokens: row.try_get("cached_input_tokens")?,
            cache_creation_tokens: row.try_get("cache_creation_tokens")?,
            cache_creation_1h_tokens: row.try_get("cache_creation_1h_tokens")?,
            output_tokens: row.try_get("output_tokens")?,
            reasoning_tokens: row.try_get("reasoning_tokens")?,
        })
    }

    // ---------------- budget policies ----------------

    pub async fn upsert_budget_policy(&self, policy: &BudgetPolicy) -> QuotaResult<()> {
        sqlx::query(
            r#"
            INSERT INTO budget_policies (
                id, name, scope_type, scope_id, warn_percent, throttle_percent, hard_stop_percent,
                interactive_reserve_percent, monthly_cost_cap_usd, mission_cost_cap_usd,
                ticket_cost_cap_usd, allow_overage, allow_reset_credit_redeem,
                deferrable_batch_reset_margin_seconds, enabled, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                scope_type = excluded.scope_type,
                scope_id = excluded.scope_id,
                warn_percent = excluded.warn_percent,
                throttle_percent = excluded.throttle_percent,
                hard_stop_percent = excluded.hard_stop_percent,
                interactive_reserve_percent = excluded.interactive_reserve_percent,
                monthly_cost_cap_usd = excluded.monthly_cost_cap_usd,
                mission_cost_cap_usd = excluded.mission_cost_cap_usd,
                ticket_cost_cap_usd = excluded.ticket_cost_cap_usd,
                allow_overage = excluded.allow_overage,
                allow_reset_credit_redeem = excluded.allow_reset_credit_redeem,
                deferrable_batch_reset_margin_seconds = excluded.deferrable_batch_reset_margin_seconds,
                enabled = excluded.enabled,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(&policy.id)
        .bind(&policy.name)
        .bind(policy.scope_type.as_db_str())
        .bind(&policy.scope_id)
        .bind(policy.warn_percent)
        .bind(policy.throttle_percent)
        .bind(policy.hard_stop_percent)
        .bind(policy.interactive_reserve_percent)
        .bind(policy.monthly_cost_cap_usd)
        .bind(policy.mission_cost_cap_usd)
        .bind(policy.ticket_cost_cap_usd)
        .bind(if policy.allow_overage { 1 } else { 0 })
        .bind(policy.allow_reset_credit_redeem.as_db_str())
        .bind(policy.deferrable_batch_reset_margin_seconds)
        .bind(if policy.enabled { 1 } else { 0 })
        .bind(policy.created_at.to_rfc3339())
        .bind(Utc::now().to_rfc3339())
        .execute(self.db.pool())
        .await?;
        Ok(())
    }

    pub async fn get_budget_policy(&self, id: &str) -> QuotaResult<BudgetPolicy> {
        let row = sqlx::query("SELECT * FROM budget_policies WHERE id = ?")
            .bind(id)
            .fetch_optional(self.db.pool())
            .await?
            .ok_or_else(|| QuotaError::NotFound(format!("budget policy {id}")))?;
        row_to_budget_policy(&row)
    }

    // ---------------- durable recovery ----------------

    #[allow(clippy::too_many_arguments)]
    pub async fn arm_usage_limit_recovery(
        &self,
        thread_id: &str,
        run_id: &str,
        provider: &str,
        provider_account_id: Option<&str>,
        model: &str,
        failure_class: FailureClass,
        reset_at: Option<DateTime<Utc>>,
        auto_resume: bool,
        snooze_until: Option<DateTime<Utc>>,
    ) -> QuotaResult<UsageLimitRecoveryRow> {
        let arm_key = arm_key(thread_id, run_id, reset_at);
        let resume_key = resume_key(thread_id, run_id, reset_at);
        let now = Utc::now();
        let state = recovery_state_at(reset_at, snooze_until, now);
        sqlx::query(
            r#"
            INSERT OR IGNORE INTO usage_limit_recoveries (
                id, thread_id, run_id, provider, provider_account_id, model, failure_class,
                reset_at, auto_resume, snooze_until, state, arm_key, resume_key, attempts,
                created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?)
            "#,
        )
        .bind(format!("ulr_{}", Uuid::new_v4().simple()))
        .bind(thread_id)
        .bind(run_id)
        .bind(provider)
        .bind(provider_account_id)
        .bind(model)
        .bind(failure_class.as_db_str())
        .bind(reset_at.map(|value| value.to_rfc3339()))
        .bind(if auto_resume { 1 } else { 0 })
        .bind(snooze_until.map(|value| value.to_rfc3339()))
        .bind(state.as_db_str())
        .bind(&arm_key)
        .bind(&resume_key)
        .bind(now.to_rfc3339())
        .bind(now.to_rfc3339())
        .execute(self.db.pool())
        .await?;
        self.recovery_by_arm_key(&arm_key).await
    }

    pub async fn recovery_by_arm_key(&self, key: &str) -> QuotaResult<UsageLimitRecoveryRow> {
        let row = sqlx::query("SELECT * FROM usage_limit_recoveries WHERE arm_key = ?")
            .bind(key)
            .fetch_optional(self.db.pool())
            .await?
            .ok_or_else(|| QuotaError::NotFound(format!("usage limit recovery {key}")))?;
        row_to_recovery(&row)
    }

    /// List armed recoveries whose reset+grace/snooze time is due. Overdue rows are
    /// surfaced as expired by pure state evaluation and can be reconciled by callers.
    pub async fn due_usage_limit_recoveries(
        &self,
        now: DateTime<Utc>,
    ) -> QuotaResult<Vec<UsageLimitRecoveryRow>> {
        let rows = sqlx::query(
            "SELECT * FROM usage_limit_recoveries WHERE state IN ('ARMED', 'RESUME_DUE') ORDER BY reset_at ASC",
        )
        .fetch_all(self.db.pool())
        .await?;
        let mut due = Vec::new();
        for row in &rows {
            let recovery = row_to_recovery(row)?;
            if matches!(
                recovery_state_at(recovery.reset_at, recovery.snooze_until, now),
                RecoveryState::ResumeDue
            ) {
                due.push(recovery);
            }
        }
        Ok(due)
    }

    /// Atomically mark a recovery resumed once. A restart or duplicate worker cannot
    /// fire the same deterministic `resume_key` twice.
    pub async fn mark_recovery_resumed_once(&self, key: &str) -> QuotaResult<bool> {
        let now = Utc::now().to_rfc3339();
        let result = sqlx::query(
            r#"
            UPDATE usage_limit_recoveries
            SET state = 'RESUMED', attempts = attempts + 1, updated_at = ?
            WHERE resume_key = ? AND state IN ('ARMED', 'RESUME_DUE')
            "#,
        )
        .bind(&now)
        .bind(key)
        .execute(self.db.pool())
        .await?;
        Ok(result.rows_affected() == 1)
    }

    // ---------------- provider failure holds ----------------

    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_failure_hold(
        &self,
        provider: &str,
        provider_account_id: Option<&str>,
        model: &str,
        cause_code: &str,
        ends_at: Option<DateTime<Utc>>,
        spent: bool,
        refused: bool,
        not_offered: bool,
    ) -> QuotaResult<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            INSERT INTO provider_failure_holds (
                id, provider, provider_account_id, model, cause_code, ends_at, spent, refused,
                not_offered, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(provider, provider_account_id, model) DO UPDATE SET
                cause_code = excluded.cause_code,
                ends_at = excluded.ends_at,
                spent = excluded.spent,
                refused = excluded.refused,
                not_offered = excluded.not_offered,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(format!("pfh_{}", Uuid::new_v4().simple()))
        .bind(provider)
        .bind(provider_account_id)
        .bind(model)
        .bind(cause_code)
        .bind(ends_at.map(|value| value.to_rfc3339()))
        .bind(if spent { 1 } else { 0 })
        .bind(if refused { 1 } else { 0 })
        .bind(if not_offered { 1 } else { 0 })
        .bind(&now)
        .bind(&now)
        .execute(self.db.pool())
        .await?;
        Ok(())
    }

    pub async fn active_failure_hold(
        &self,
        provider: &str,
        provider_account_id: Option<&str>,
        model: &str,
        now: DateTime<Utc>,
    ) -> QuotaResult<Option<ProviderFailureHoldRow>> {
        let row = sqlx::query(
            r#"
            SELECT * FROM provider_failure_holds
            WHERE provider = ? AND model = ?
              AND (provider_account_id IS ? OR provider_account_id = ?)
              AND (ends_at IS NULL OR ends_at > ?)
            ORDER BY ends_at DESC LIMIT 1
            "#,
        )
        .bind(provider)
        .bind(model)
        .bind(provider_account_id)
        .bind(provider_account_id)
        .bind(now.to_rfc3339())
        .fetch_optional(self.db.pool())
        .await?;
        row.map(|row| row_to_failure_hold(&row)).transpose()
    }

    pub async fn clear_failure_holds_for_account(
        &self,
        provider: &str,
        account_id: &str,
    ) -> QuotaResult<()> {
        sqlx::query(
            "DELETE FROM provider_failure_holds WHERE provider = ? AND provider_account_id = ?",
        )
        .bind(provider)
        .bind(account_id)
        .execute(self.db.pool())
        .await?;
        Ok(())
    }

    // ---------------- pricing overrides ----------------

    pub async fn upsert_price_override(
        &self,
        provider: Option<&str>,
        model: &str,
        map_to_model: Option<&str>,
        pricing: ModelPricing,
    ) -> QuotaResult<()> {
        let now = Utc::now().to_rfc3339();
        let conflict_clause = match provider {
            Some(provider) if !provider.trim().is_empty() => "ON CONFLICT(provider, model)",
            _ => "ON CONFLICT(model) WHERE provider IS NULL",
        };
        let sql = format!(
            r#"
            INSERT INTO usage_price_overrides (
                id, provider, model, map_to_model, input_cost_per_million_usd,
                output_cost_per_million_usd, cache_read_cost_per_million_usd,
                cache_write_cost_per_million_usd, cache_write_1h_cost_per_million_usd,
                created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            {conflict_clause} DO UPDATE SET
                map_to_model = excluded.map_to_model,
                input_cost_per_million_usd = excluded.input_cost_per_million_usd,
                output_cost_per_million_usd = excluded.output_cost_per_million_usd,
                cache_read_cost_per_million_usd = excluded.cache_read_cost_per_million_usd,
                cache_write_cost_per_million_usd = excluded.cache_write_cost_per_million_usd,
                cache_write_1h_cost_per_million_usd = excluded.cache_write_1h_cost_per_million_usd,
                updated_at = excluded.updated_at
            "#
        );
        sqlx::query(&sql)
            .bind(format!("upo_{}", Uuid::new_v4().simple()))
            .bind(provider.filter(|value| !value.trim().is_empty()))
            .bind(model)
            .bind(map_to_model)
            .bind(pricing.input_per_million_usd)
            .bind(pricing.output_per_million_usd)
            .bind(pricing.cache_read_per_million_usd)
            .bind(pricing.cache_write_per_million_usd)
            .bind(pricing.cache_write_1h_per_million_usd)
            .bind(&now)
            .bind(&now)
            .execute(self.db.pool())
            .await?;
        Ok(())
    }

    pub async fn pricing_engine_with_overrides(&self) -> QuotaResult<PricingEngine> {
        let rows = sqlx::query("SELECT * FROM usage_price_overrides")
            .fetch_all(self.db.pool())
            .await?;
        let mut engine = PricingEngine::with_defaults();
        for row in rows {
            let model: String = row.try_get("model")?;
            let pricing = ModelPricing {
                input_per_million_usd: row
                    .try_get::<Option<f64>, _>("input_cost_per_million_usd")?
                    .unwrap_or(0.0),
                output_per_million_usd: row
                    .try_get::<Option<f64>, _>("output_cost_per_million_usd")?
                    .unwrap_or(0.0),
                cache_read_per_million_usd: row
                    .try_get::<Option<f64>, _>("cache_read_cost_per_million_usd")?
                    .unwrap_or(0.0),
                cache_write_per_million_usd: row
                    .try_get::<Option<f64>, _>("cache_write_cost_per_million_usd")?
                    .unwrap_or(0.0),
                cache_write_1h_per_million_usd: row
                    .try_get::<Option<f64>, _>("cache_write_1h_cost_per_million_usd")?
                    .unwrap_or(0.0),
            };
            let map_to_model = row.try_get::<Option<String>, _>("map_to_model")?;
            match row.try_get::<Option<String>, _>("provider")? {
                Some(provider) if !provider.trim().is_empty() => {
                    engine.set_provider_override(&provider, model, pricing, map_to_model);
                }
                _ => engine.set_override(model, pricing, map_to_model),
            }
        }
        Ok(engine)
    }
}

fn parse_dt(text: &str) -> QuotaResult<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .map(|value| value.with_timezone(&Utc))
        .map_err(|_| QuotaError::InvalidInput(format!("invalid RFC3339 timestamp {text}")))
}

fn parse_opt_dt(value: Option<String>) -> QuotaResult<Option<DateTime<Utc>>> {
    value.map(|value| parse_dt(&value)).transpose()
}

fn row_to_account(row: &sqlx::sqlite::SqliteRow) -> QuotaResult<ProviderAccount> {
    Ok(ProviderAccount {
        id: row.try_get("id")?,
        provider: row.try_get("provider")?,
        environment_id: row.try_get("environment_id")?,
        label: row.try_get("label")?,
        email: row.try_get("email")?,
        workspace_id: row.try_get("workspace_id")?,
        plan: row.try_get("plan")?,
        auth_kind: AuthKind::from_db_str(row.try_get::<String, _>("auth_kind")?.as_str()),
        credential_ref: row.try_get("credential_ref")?,
        credential_fingerprint: row.try_get("credential_fingerprint")?,
        pool_strategy: PoolStrategy::from_db_str(
            row.try_get::<String, _>("pool_strategy")?.as_str(),
        ),
        interactive_reserve_percent: row.try_get("interactive_reserve_percent")?,
        enabled: row.try_get::<i64, _>("enabled")? != 0,
        health_state: ProviderHealthState::from_db_str(
            row.try_get::<String, _>("health_state")?.as_str(),
        ),
        health_message: row.try_get("health_message")?,
        last_probe_at: parse_opt_dt(row.try_get("last_probe_at")?)?,
        created_at: parse_dt(row.try_get::<String, _>("created_at")?.as_str())?,
        updated_at: parse_dt(row.try_get::<String, _>("updated_at")?.as_str())?,
    })
}

fn row_to_stored_snapshot(row: &sqlx::sqlite::SqliteRow) -> QuotaResult<StoredQuotaSnapshot> {
    let id = Uuid::parse_str(row.try_get::<String, _>("snapshot_id")?.as_str())
        .map_err(|error| QuotaError::InvalidInput(format!("invalid snapshot uuid: {error}")))?;
    let windows_json: String = row.try_get("windows_json")?;
    let reset_credits_json: Option<String> = row.try_get("reset_credits_json")?;
    let unavailable_json: Option<String> = row.try_get("unavailable_json")?;
    let checked_at = parse_dt(row.try_get::<String, _>("checked_at")?.as_str())?;
    let staleness_seconds = (Utc::now() - checked_at).num_seconds().max(0) as u64;
    Ok(StoredQuotaSnapshot {
        id,
        snapshot: QuotaSnapshot {
            provider_account_id: row.try_get("provider_account_id")?,
            checked_at,
            windows: serde_json::from_str(&windows_json)?,
            reset_credits: reset_credits_json
                .map(|json| serde_json::from_str(&json))
                .transpose()?,
            zero_spend_cap: row.try_get::<i64, _>("zero_spend_cap")? != 0,
            evidence: ProbeEvidence::from_db_str(row.try_get::<String, _>("evidence")?.as_str()),
            staleness_seconds,
            unavailable: unavailable_json
                .map(|json| serde_json::from_str(&json))
                .transpose()?,
            raw_hash: row.try_get("raw_hash")?,
        },
    })
}

fn row_to_budget_policy(row: &sqlx::sqlite::SqliteRow) -> QuotaResult<BudgetPolicy> {
    Ok(BudgetPolicy {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        scope_type: BudgetScopeType::from_db_str(row.try_get::<String, _>("scope_type")?.as_str()),
        scope_id: row.try_get("scope_id")?,
        warn_percent: row.try_get("warn_percent")?,
        throttle_percent: row.try_get("throttle_percent")?,
        hard_stop_percent: row.try_get("hard_stop_percent")?,
        interactive_reserve_percent: row.try_get("interactive_reserve_percent")?,
        monthly_cost_cap_usd: row.try_get("monthly_cost_cap_usd")?,
        mission_cost_cap_usd: row.try_get("mission_cost_cap_usd")?,
        ticket_cost_cap_usd: row.try_get("ticket_cost_cap_usd")?,
        allow_overage: row.try_get::<i64, _>("allow_overage")? != 0,
        allow_reset_credit_redeem: ResetCreditRedeemPolicy::from_db_str(
            row.try_get::<String, _>("allow_reset_credit_redeem")?
                .as_str(),
        ),
        deferrable_batch_reset_margin_seconds: row
            .try_get("deferrable_batch_reset_margin_seconds")?,
        enabled: row.try_get::<i64, _>("enabled")? != 0,
        created_at: parse_dt(row.try_get::<String, _>("created_at")?.as_str())?,
        updated_at: parse_dt(row.try_get::<String, _>("updated_at")?.as_str())?,
    })
}

fn row_to_recovery(row: &sqlx::sqlite::SqliteRow) -> QuotaResult<UsageLimitRecoveryRow> {
    Ok(UsageLimitRecoveryRow {
        id: row.try_get("id")?,
        thread_id: row.try_get("thread_id")?,
        run_id: row.try_get("run_id")?,
        provider: row.try_get("provider")?,
        provider_account_id: row.try_get("provider_account_id")?,
        model: row.try_get("model")?,
        failure_class: row.try_get("failure_class")?,
        reset_at: parse_opt_dt(row.try_get("reset_at")?)?,
        auto_resume: row.try_get::<i64, _>("auto_resume")? != 0,
        snooze_until: parse_opt_dt(row.try_get("snooze_until")?)?,
        state: RecoveryState::from_db_str(row.try_get::<String, _>("state")?.as_str()),
        arm_key: row.try_get("arm_key")?,
        resume_key: row.try_get("resume_key")?,
        attempts: row.try_get("attempts")?,
        last_error: row.try_get("last_error")?,
        created_at: parse_dt(row.try_get::<String, _>("created_at")?.as_str())?,
        updated_at: parse_dt(row.try_get::<String, _>("updated_at")?.as_str())?,
    })
}

fn row_to_failure_hold(row: &sqlx::sqlite::SqliteRow) -> QuotaResult<ProviderFailureHoldRow> {
    Ok(ProviderFailureHoldRow {
        id: row.try_get("id")?,
        provider: row.try_get("provider")?,
        provider_account_id: row.try_get("provider_account_id")?,
        model: row.try_get("model")?,
        cause_code: row.try_get("cause_code")?,
        ends_at: parse_opt_dt(row.try_get("ends_at")?)?,
        spent: row.try_get::<i64, _>("spent")? != 0,
        refused: row.try_get::<i64, _>("refused")? != 0,
        not_offered: row.try_get::<i64, _>("not_offered")? != 0,
    })
}
