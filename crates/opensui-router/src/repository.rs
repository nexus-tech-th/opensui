use opensui_db::Database;
use opensui_quota::BudgetPolicy;
use sqlx::Row;

use crate::error::RouterResult;
use crate::router::SmartModelRouter;
use crate::types::{
    GuardState, PriorityClass, RouteCandidate, RouteDecision, RouteRequest, TaskRole,
};

#[derive(Debug, Clone)]
pub struct RouterRepository {
    db: Database,
}

impl RouterRepository {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    /// Persist a complete routing decision and explanation for auditability.
    pub async fn record_decision(&self, decision: &RouteDecision) -> RouterResult<()> {
        sqlx::query(
            r#"
            INSERT INTO routing_decisions (
                id, created_at, priority_class, task_role, agent_id, thread_id, delegated_task_id,
                mission_id, parity_item_id, ticket_id, chosen_provider, chosen_provider_account_id,
                chosen_model, backup_chain_json, guard_state, score, explanation_json, created_by
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(decision.id.to_string())
        .bind(decision.created_at.to_rfc3339())
        .bind(decision.priority_class.as_db_str())
        .bind(decision.task_role.as_db_str())
        .bind(&decision.agent_id)
        .bind(&decision.thread_id)
        .bind(&decision.delegated_task_id)
        .bind(&decision.mission_id)
        .bind(&decision.parity_item_id)
        .bind(&decision.ticket_id)
        .bind(&decision.chosen_provider)
        .bind(&decision.chosen_provider_account_id)
        .bind(&decision.chosen_model)
        .bind(serde_json::to_string(&decision.backup_chain)?)
        .bind(decision.guard_state.as_db_str())
        .bind(decision.score)
        .bind(serde_json::to_string(&decision.explanation)?)
        .bind(&decision.created_by)
        .execute(self.db.pool())
        .await?;
        Ok(())
    }

    /// Pure routing first, persistence second. No network/subprocess I/O occurs inside
    /// the scoring step, preserving the pure-core/outbox architectural invariant.
    pub async fn route_and_persist(
        &self,
        router: &SmartModelRouter,
        request: &RouteRequest,
        candidates: &[RouteCandidate],
        policy: &BudgetPolicy,
    ) -> RouterResult<RouteDecision> {
        let decision = router.route(request, candidates, policy)?;
        self.record_decision(&decision).await?;
        Ok(decision)
    }

    pub async fn decision_count(&self) -> RouterResult<i64> {
        Ok(sqlx::query_scalar("SELECT COUNT(*) FROM routing_decisions")
            .fetch_one(self.db.pool())
            .await?)
    }

    pub async fn latest_decision_summary(&self) -> RouterResult<Option<(String, String, String)>> {
        let row = sqlx::query(
            "SELECT priority_class, task_role, chosen_provider, chosen_model, guard_state FROM routing_decisions ORDER BY created_at DESC LIMIT 1",
        )
        .fetch_optional(self.db.pool())
        .await?;
        row.map(|row| {
            let priority =
                PriorityClass::from_db_str(row.try_get::<String, _>("priority_class")?.as_str());
            let role = TaskRole::from_db_str(row.try_get::<String, _>("task_role")?.as_str());
            let provider: String = row.try_get("chosen_provider")?;
            let model: String = row.try_get("chosen_model")?;
            let guard = GuardState::from_db_str(row.try_get::<String, _>("guard_state")?.as_str());
            Ok((
                format!("{:?}/{:?}", priority, role),
                format!("{provider}/{model}"),
                guard.as_db_str().to_string(),
            ))
        })
        .transpose()
    }
}
