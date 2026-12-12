use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use opensui_missions::{
    HumanGateConfig, PlaybookNode, PlaybookNodeKind, PlaybookNodeStatus, PlaybookRun,
    PlaybookRunStatus, PortValue,
};
use opensui_protocol::{
    AttentionItem, AttentionKind, OutboxEffect, OutboxKind, Thread, WsServerEvent,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

use crate::error::{EngineError, EngineResult};
use crate::orchestrator::OrchestratorEngine;

const GATE_STATUS_PENDING: &str = "PENDING";
const GATE_STATUS_APPLIED: &str = "APPLIED";
const GATE_STATUS_CLOSED: &str = "CLOSED";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybookGateDecision {
    Approved,
    Rejected,
    TimedOut,
}

impl PlaybookGateDecision {
    fn as_str(self) -> &'static str {
        match self {
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::TimedOut => "timed_out",
        }
    }

    fn choice(self) -> &'static str {
        match self {
            Self::Approved => "Approve",
            Self::Rejected => "Reject",
            Self::TimedOut => "Timed out",
        }
    }

    fn approved(self) -> bool {
        self == Self::Approved
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PlaybookGateAttentionContext {
    #[serde(rename = "type")]
    context_type: String,
    run_id: String,
    node_id: String,
    attempt: u32,
    step_key: String,
    gate_instance_id: String,
    #[serde(default)]
    timeout_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    repair_note: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct PlaybookGateRow {
    pub id: String,
    pub run_id: String,
    pub node_id: String,
    pub attempt: u32,
    pub step_key: String,
    pub attention_item_id: String,
    pub status: String,
    pub decision: Option<String>,
    pub timeout_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub(crate) struct EnsuredPlaybookGate {
    pub gate: PlaybookGateRow,
    pub item: AttentionItem,
    pub created: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlaybookGateResolutionOutcome {
    pub item: AttentionItem,
    pub run_id: String,
    pub node_id: String,
    pub decision: PlaybookGateDecision,
    pub timed_out: bool,
    pub continuation_scheduled: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct PlaybookGateReconcileOutcome {
    pub gate: PlaybookGateRow,
    pub applied: bool,
    pub closed: bool,
    pub decision: Option<PlaybookGateDecision>,
}

fn parse_dt(value: &str) -> EngineResult<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .map(|value| value.with_timezone(&Utc))
        .map_err(|_| EngineError::InvalidState(format!("invalid RFC3339 timestamp '{value}'")))
}

fn parse_opt_dt(value: Option<String>) -> EngineResult<Option<DateTime<Utc>>> {
    value.map(|value| parse_dt(&value)).transpose()
}

fn row_to_gate(row: sqlx::sqlite::SqliteRow) -> EngineResult<PlaybookGateRow> {
    let attempt = row.try_get::<i64, _>("attempt")?;
    if attempt < 1 || attempt > u32::MAX as i64 {
        return Err(EngineError::InvalidState(format!(
            "playbook gate attempt {attempt} is outside the supported range"
        )));
    }
    Ok(PlaybookGateRow {
        id: row.try_get("id")?,
        run_id: row.try_get("run_id")?,
        node_id: row.try_get("node_id")?,
        attempt: attempt as u32,
        step_key: row.try_get("step_key")?,
        attention_item_id: row.try_get("attention_item_id")?,
        status: row.try_get("status")?,
        decision: row.try_get("decision")?,
        timeout_at: parse_opt_dt(row.try_get("timeout_at")?)?,
    })
}

async fn gate_by_id_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    gate_id: &str,
) -> EngineResult<Option<PlaybookGateRow>> {
    let row = sqlx::query("SELECT * FROM playbook_gate_instances WHERE id = ?")
        .bind(gate_id)
        .fetch_optional(&mut **tx)
        .await?;
    row.map(row_to_gate).transpose()
}

async fn gate_by_tuple_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    run_id: &str,
    node_id: &str,
    attempt: u32,
) -> EngineResult<Option<PlaybookGateRow>> {
    let row = sqlx::query(
        "SELECT * FROM playbook_gate_instances WHERE run_id = ? AND node_id = ? AND attempt = ?",
    )
    .bind(run_id)
    .bind(node_id)
    .bind(attempt as i64)
    .fetch_optional(&mut **tx)
    .await?;
    row.map(row_to_gate).transpose()
}

async fn attention_by_id_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    attention_id: &str,
) -> EngineResult<Option<AttentionItem>> {
    let row = sqlx::query("SELECT * FROM attention_items WHERE id = ?")
        .bind(attention_id)
        .fetch_optional(&mut **tx)
        .await?;
    row.map(opensui_db::attention_item_from_row)
        .transpose()
        .map_err(EngineError::from)
}

fn gate_context(
    gate_id: &str,
    run: &PlaybookRun,
    node_id: &str,
    attempt: u32,
    step_key: &str,
    timeout_at: Option<DateTime<Utc>>,
) -> EngineResult<Value> {
    if gate_id.trim().is_empty()
        || run.id.trim().is_empty()
        || node_id.trim().is_empty()
        || step_key.trim().is_empty()
        || attempt == 0
    {
        return Err(EngineError::InvalidState(
            "playbook gate context requires a run, node, attempt, step, and gate id".into(),
        ));
    }
    serde_json::to_value(PlaybookGateAttentionContext {
        context_type: "playbook_gate".to_string(),
        run_id: run.id.clone(),
        node_id: node_id.to_string(),
        attempt,
        step_key: step_key.to_string(),
        gate_instance_id: gate_id.to_string(),
        timeout_at,
        repair_note: None,
    })
    .map_err(EngineError::from)
}

fn parse_gate_context(item: &AttentionItem) -> EngineResult<PlaybookGateAttentionContext> {
    let context = item.context.as_ref().ok_or_else(|| {
        EngineError::InvalidState("playbook gate attention item is missing its context".into())
    })?;
    let parsed: PlaybookGateAttentionContext = serde_json::from_value(context.clone())?;
    if parsed.context_type != "playbook_gate"
        || parsed.run_id.trim().is_empty()
        || parsed.node_id.trim().is_empty()
        || parsed.step_key.trim().is_empty()
        || parsed.gate_instance_id.trim().is_empty()
        || parsed.attempt == 0
    {
        return Err(EngineError::InvalidState(
            "playbook gate attention context is malformed".into(),
        ));
    }
    Ok(parsed)
}

fn validate_gate_correlation(
    context: &PlaybookGateAttentionContext,
    gate: &PlaybookGateRow,
    item: &AttentionItem,
) -> EngineResult<()> {
    if context.gate_instance_id != gate.id
        || context.run_id != gate.run_id
        || context.node_id != gate.node_id
        || context.attempt != gate.attempt
        || context.step_key != gate.step_key
        || gate.attention_item_id != item.id
    {
        return Err(EngineError::InvalidState(
            "playbook gate attention context does not match its durable correlation".into(),
        ));
    }
    Ok(())
}

fn canonical_step_key(run_id: &str, node_id: &str, attempt: u32) -> String {
    format!("{run_id}:{node_id}:{attempt}")
}

fn gate_title(node_id: &str) -> String {
    format!("Playbook gate: {node_id}")
}

fn gate_summary(node_id: &str, card: &str) -> String {
    format!("Human approval gate `{node_id}` ({card}) is waiting.")
}

fn gate_timeout_at(
    run: &PlaybookRun,
    node_id: &str,
    config: &HumanGateConfig,
    fallback: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let seconds = config.timeout_seconds?;
    let started = run
        .node_states
        .get(node_id)
        .and_then(|state| state.started_at)
        .unwrap_or(fallback);
    let seconds = seconds.min(opensui_missions::MAX_HUMAN_GATE_TIMEOUT_SECONDS);
    Duration::try_seconds(seconds as i64).and_then(|duration| started.checked_add_signed(duration))
}

fn human_gate_decision(payload: &Value) -> Option<PlaybookGateDecision> {
    let raw = payload
        .get("choice")
        .or_else(|| payload.get("decision"))
        .and_then(Value::as_str)?
        .trim()
        .to_ascii_lowercase();
    match raw.as_str() {
        "approve" | "approved" => Some(PlaybookGateDecision::Approved),
        "reject" | "rejected" => Some(PlaybookGateDecision::Rejected),
        _ => None,
    }
}

fn ensure_human_gate_actor(actor: &str) -> EngineResult<()> {
    if actor == "opensui-owner" {
        return Ok(());
    }
    Err(EngineError::PermissionDenied(
        "playbook human gates may only be resolved by an authenticated human operator".into(),
    ))
}

fn gate_port_outputs(node: &PlaybookNode, value: Value) -> BTreeMap<String, PortValue> {
    node.output_ports
        .iter()
        .map(|port| {
            (
                port.name.clone(),
                PortValue {
                    port_type: port.port_type,
                    value: value.clone(),
                },
            )
        })
        .collect()
}

fn decision_from_db(value: Option<&str>) -> Option<PlaybookGateDecision> {
    match value {
        Some("approved") => Some(PlaybookGateDecision::Approved),
        Some("rejected") => Some(PlaybookGateDecision::Rejected),
        Some("timed_out") => Some(PlaybookGateDecision::TimedOut),
        _ => None,
    }
}

fn resolution_is_expired(
    deadline: Option<DateTime<Utc>>,
    resolved_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> bool {
    let Some(deadline) = deadline else {
        return false;
    };
    match resolved_at {
        Some(resolved_at) => resolved_at > deadline,
        None => now >= deadline,
    }
}

fn sqlite_write_race(error: &EngineError) -> bool {
    match error {
        EngineError::Sqlx(sqlx::Error::Database(db)) => {
            let message = db.message().to_ascii_lowercase();
            message.contains("busy_snapshot")
                || message.contains("database is locked")
                || message.contains("database table is locked")
        }
        _ => false,
    }
}

impl OrchestratorEngine {
    pub(crate) fn playbook_run_lock(&self, run_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self
            .playbook_run_locks
            .lock()
            .expect("playbook run lock registry");
        locks
            .entry(run_id.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    pub(crate) async fn playbook_run_scope(
        &self,
        run_id: &str,
    ) -> EngineResult<(Option<String>, Option<String>)> {
        let row = sqlx::query(
            r#"
            SELECT playbook_runs.thread_id AS thread_id, threads.agent_id AS agent_id
            FROM playbook_runs
            LEFT JOIN threads ON threads.id = playbook_runs.thread_id
            WHERE playbook_runs.id = ?
            "#,
        )
        .bind(run_id)
        .fetch_optional(self.db().pool())
        .await?
        .ok_or_else(|| EngineError::NotFound(format!("playbook run {run_id}")))?;
        Ok((row.try_get("thread_id")?, row.try_get("agent_id")?))
    }

    pub(crate) async fn playbook_gate_scope(
        &self,
        requested_agent_id: Option<&str>,
        validated_thread: Option<&Thread>,
        run_id: &str,
    ) -> EngineResult<(String, Option<String>)> {
        if let Some(agent_id) = requested_agent_id.filter(|value| !value.trim().is_empty()) {
            let agent = self.db().get_agent(agent_id).await?;
            return Ok((agent.id, validated_thread.map(|thread| thread.id.clone())));
        }
        if let Some(thread) = validated_thread {
            return Ok((thread.agent_id.clone(), Some(thread.id.clone())));
        }
        if let Some(context) = self
            .mission_repo
            .playbook_invocation_context(run_id)
            .await
            .map_err(EngineError::Mission)?
        {
            if let Some(agent_id) = context.agent_id {
                return Ok((agent_id, context.thread_id));
            }
            if let Some(thread_id) = context.thread_id {
                let thread = self.db().get_thread(&thread_id).await?;
                return Ok((thread.agent_id.clone(), Some(thread.id.clone())));
            }
        }
        let (stored_thread_id, stored_agent_id) = self.playbook_run_scope(run_id).await?;
        if let Some(agent_id) = stored_agent_id {
            return Ok((agent_id, stored_thread_id));
        }
        let agents = self.db().list_agents().await?;
        if agents.len() == 1 {
            return Ok((agents[0].id.clone(), None));
        }
        Err(EngineError::InvalidState(
            "playbook human gate requires an agent_id or thread_id when no single agent owns the run".into(),
        ))
    }

    /// Insert the durable gate/item correlation inside an existing write transaction.
    /// The waiting-node checkpoint and this binding must commit atomically. If a racing
    /// binder wins the unique `(run,node,attempt)` tuple, the just-created item is removed
    /// in the same transaction and the durable winner is returned instead.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn bind_playbook_gate_in_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        run: &PlaybookRun,
        node: &PlaybookNode,
        config: &HumanGateConfig,
        agent_id: &str,
        thread_id: Option<&str>,
        attempt: u32,
        step_key: &str,
        legacy_same_title_seen: bool,
    ) -> EngineResult<EnsuredPlaybookGate> {
        if let Some(gate) = gate_by_tuple_in_tx(tx, &run.id, &node.id, attempt).await? {
            let item = attention_by_id_in_tx(tx, &gate.attention_item_id)
                .await?
                .ok_or_else(|| {
                    EngineError::InvalidState(
                        "playbook gate correlation references a missing attention item".into(),
                    )
                })?;
            return Ok(EnsuredPlaybookGate {
                gate,
                item,
                created: false,
            });
        }

        let now = Utc::now();
        let timeout_at = gate_timeout_at(run, &node.id, config, now);
        let gate_id = format!("pbg_{}", Uuid::new_v4().simple());
        let mut context = gate_context(&gate_id, run, &node.id, attempt, step_key, timeout_at)?;
        let title = gate_title(&node.id);
        if legacy_same_title_seen {
            context["repair_note"] = json!(
                "older legacy approval cards for this gate cannot be safely attributed to this run and have no effect"
            );
        }
        let summary = if legacy_same_title_seen {
            format!(
                "{} Any older approval card for this gate cannot be safely attributed to this run and has no effect; decide here.",
                gate_summary(&node.id, &config.card)
            )
        } else {
            gate_summary(&node.id, &config.card)
        };
        let item = self
            .db()
            .create_attention_item_with_context_in_transaction(
                tx,
                agent_id,
                thread_id,
                None,
                AttentionKind::PlaybookGate,
                &title,
                &summary,
                &["Approve".into(), "Reject".into()],
                Some(context),
            )
            .await?;

        let inserted = sqlx::query(
            r#"
            INSERT INTO playbook_gate_instances (
                id, run_id, node_id, attempt, step_key, attention_item_id, status, timeout_at, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(run_id, node_id, attempt) DO NOTHING
            "#,
        )
        .bind(&gate_id)
        .bind(&run.id)
        .bind(&node.id)
        .bind(attempt as i64)
        .bind(step_key)
        .bind(&item.id)
        .bind(GATE_STATUS_PENDING)
        .bind(timeout_at.map(|value| value.to_rfc3339()))
        .bind(now.to_rfc3339())
        .execute(&mut **tx)
        .await?;
        if inserted.rows_affected() == 0 {
            sqlx::query("DELETE FROM attention_items WHERE id = ?")
                .bind(&item.id)
                .execute(&mut **tx)
                .await?;
            let gate = gate_by_tuple_in_tx(tx, &run.id, &node.id, attempt)
                .await?
                .ok_or_else(|| {
                    EngineError::InvalidState(
                        "playbook gate unique conflict did not produce a durable winner".into(),
                    )
                })?;
            let item = attention_by_id_in_tx(tx, &gate.attention_item_id)
                .await?
                .ok_or_else(|| {
                    EngineError::InvalidState(
                        "playbook gate correlation references a missing attention item".into(),
                    )
                })?;
            return Ok(EnsuredPlaybookGate {
                gate,
                item,
                created: false,
            });
        }
        if let Some(timeout_at) = timeout_at {
            self.enqueue_playbook_gate_effect_in_tx(
                tx,
                &gate_id,
                run,
                &node.id,
                attempt,
                "timeout",
                timeout_at,
                &format!("playbook-gate-timeout:{gate_id}"),
            )
            .await?;
        }
        let gate = PlaybookGateRow {
            id: gate_id,
            run_id: run.id.clone(),
            node_id: node.id.clone(),
            attempt,
            step_key: step_key.to_string(),
            attention_item_id: item.id.clone(),
            status: GATE_STATUS_PENDING.to_string(),
            decision: None,
            timeout_at,
        };
        Ok(EnsuredPlaybookGate {
            gate,
            item,
            created: true,
        })
    }

    pub(crate) async fn ensure_playbook_gate_instance(
        &self,
        run: &PlaybookRun,
        node: &PlaybookNode,
        config: &HumanGateConfig,
        agent_id: &str,
        thread_id: Option<&str>,
    ) -> EngineResult<EnsuredPlaybookGate> {
        let state = run.node_states.get(&node.id).ok_or_else(|| {
            EngineError::InvalidState(format!("playbook node state {} is missing", node.id))
        })?;
        if state.status != PlaybookNodeStatus::WaitingHuman {
            return Err(EngineError::InvalidState(format!(
                "playbook gate {} is not waiting for a human",
                node.id
            )));
        }
        let title = gate_title(&node.id);
        let mut tx = self.db().pool().begin_with("BEGIN IMMEDIATE").await?;
        // Normalize crash-window legacy rows in the same transaction that binds them.
        // A pre-corruption checkpoint can say WAITING_HUMAN with attempt 0; that is the
        // first waiting attempt, but the durable state must say so exactly once because
        // application requires the gate row and checkpoint attempt to match.
        let mut durable_run = self
            .mission_repo
            .get_playbook_run_in_tx(&mut tx, &run.id)
            .await
            .map_err(EngineError::Mission)?;
        let durable_state = durable_run.node_states.get_mut(&node.id).ok_or_else(|| {
            EngineError::InvalidState(format!("playbook node state {} is missing", node.id))
        })?;
        if durable_state.status != PlaybookNodeStatus::WaitingHuman {
            return Err(EngineError::InvalidState(format!(
                "playbook gate {} is not waiting for a human",
                node.id
            )));
        }
        let mut normalized = false;
        if durable_state.attempts == 0 {
            durable_state.attempts = 1;
            durable_state.started_at.get_or_insert_with(Utc::now);
            normalized = true;
        }
        if normalized {
            let version = self
                .mission_repo
                .update_playbook_run_if_not_terminal_in_tx(&mut tx, &durable_run, None)
                .await
                .map_err(EngineError::Mission)?;
            durable_run.checkpoint_version = version;
        }
        let attempt = durable_run
            .node_states
            .get(&node.id)
            .map(|state| state.attempts)
            .unwrap_or(1);
        let step_key = canonical_step_key(&durable_run.id, &node.id, attempt);
        let legacy_same_title_seen: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM attention_items WHERE kind='DIFF_APPROVAL' AND title=?)",
        )
        .bind(&title)
        .fetch_one(&mut *tx)
        .await?;
        let ensured = self
            .bind_playbook_gate_in_tx(
                &mut tx,
                &durable_run,
                node,
                config,
                agent_id,
                thread_id,
                attempt,
                &step_key,
                legacy_same_title_seen,
            )
            .await?;
        tx.commit().await?;
        if ensured.created {
            self.broadcast_ws(WsServerEvent::AttentionRaised {
                item: ensured.item.clone(),
            });
            self.queue_attention_notifications(&ensured.item).await;
        }
        Ok(ensured)
    }

    #[allow(clippy::too_many_arguments)]
    async fn enqueue_playbook_gate_effect_in_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        gate_id: &str,
        run: &PlaybookRun,
        node_id: &str,
        attempt: u32,
        purpose: &str,
        run_after: DateTime<Utc>,
        idempotency_key: &str,
    ) -> EngineResult<()> {
        self.db()
            .enqueue_outbox_idempotent_in_transaction(
                tx,
                OutboxKind::PlaybookGateReconcile,
                json!({
                    "purpose": purpose,
                    "gate_instance_id": gate_id,
                    "run_id": run.id,
                    "node_id": node_id,
                    "attempt": attempt,
                }),
                Some(run_after),
                idempotency_key,
            )
            .await?;
        Ok(())
    }

    pub async fn resolve_playbook_gate_attention(
        self: &Arc<Self>,
        attention_id: &str,
        payload: &Value,
        actor: &str,
    ) -> EngineResult<PlaybookGateResolutionOutcome> {
        ensure_human_gate_actor(actor)?;
        let requested = human_gate_decision(payload).ok_or_else(|| {
            EngineError::InvalidState(
                "playbook gate resolution must choose exactly Approve or Reject".into(),
            )
        })?;
        match self
            .resolve_playbook_gate_attention_inner(attention_id, payload, actor, requested)
            .await
        {
            Err(error) if sqlite_write_race(&error) => Err(EngineError::Conflict(
                "playbook gate attention item is already resolved".into(),
            )),
            result => result,
        }
    }

    async fn resolve_playbook_gate_attention_inner(
        self: &Arc<Self>,
        attention_id: &str,
        payload: &Value,
        actor: &str,
        requested: PlaybookGateDecision,
    ) -> EngineResult<PlaybookGateResolutionOutcome> {
        let now = Utc::now();
        let mut tx = self.db().pool().begin_with("BEGIN IMMEDIATE").await?;
        let item = attention_by_id_in_tx(&mut tx, attention_id)
            .await?
            .ok_or_else(|| EngineError::NotFound(format!("attention item {attention_id}")))?;
        if item.kind != AttentionKind::PlaybookGate {
            return Err(EngineError::InvalidState(
                "attention item is not a playbook human gate".into(),
            ));
        }
        let context = parse_gate_context(&item)?;
        let gate = gate_by_id_in_tx(&mut tx, &context.gate_instance_id)
            .await?
            .ok_or_else(|| {
                EngineError::InvalidState(
                    "playbook gate attention item has no durable gate correlation".into(),
                )
            })?;
        validate_gate_correlation(&context, &gate, &item)?;
        let run = self
            .mission_repo
            .get_playbook_run_in_tx(&mut tx, &gate.run_id)
            .await?;
        if matches!(
            run.status,
            PlaybookRunStatus::Completed | PlaybookRunStatus::Failed | PlaybookRunStatus::Cancelled
        ) {
            return Err(EngineError::Conflict(
                "playbook run is terminal; its human gate can no longer be resolved".into(),
            ));
        }
        if gate.status != GATE_STATUS_PENDING || item.resolved_at.is_some() {
            return Err(EngineError::Conflict(
                "playbook gate attention item is already resolved".into(),
            ));
        }

        let expired = resolution_is_expired(gate.timeout_at, None, now);
        let (decision, resolution) = if expired {
            (
                PlaybookGateDecision::TimedOut,
                json!({
                    "choice": PlaybookGateDecision::TimedOut.choice(),
                    "approved": false,
                    "reason": "human gate timed out",
                    "resolved_by": "system",
                    "cause": "timeout",
                }),
            )
        } else {
            let mut resolution = payload.clone();
            if let Some(object) = resolution.as_object_mut() {
                object.insert("choice".into(), json!(requested.choice()));
                object.insert("approved".into(), json!(requested.approved()));
                object.insert("resolved_by".into(), json!(actor));
            }
            (requested, resolution)
        };
        let applied = self
            .apply_playbook_gate_decision_in_tx(
                &mut tx,
                &gate,
                &item,
                decision,
                Some(resolution),
                now,
            )
            .await?;
        self.commit_operator_projection(tx, &applied.item.agent_id)
            .await?;
        for item in &applied.created_attention_items {
            self.broadcast_ws(WsServerEvent::AttentionRaised { item: item.clone() });
            self.queue_attention_notifications(item).await;
        }
        Ok(PlaybookGateResolutionOutcome {
            item: applied.item,
            run_id: gate.run_id,
            node_id: gate.node_id,
            decision,
            timed_out: decision == PlaybookGateDecision::TimedOut,
            continuation_scheduled: applied.continuation_scheduled,
        })
    }

    pub(crate) async fn reconcile_playbook_gate(
        self: &Arc<Self>,
        gate_id: &str,
    ) -> EngineResult<PlaybookGateReconcileOutcome> {
        let now = Utc::now();
        let mut tx = self.db().pool().begin_with("BEGIN IMMEDIATE").await?;
        let gate = gate_by_id_in_tx(&mut tx, gate_id)
            .await?
            .ok_or_else(|| EngineError::NotFound(format!("playbook gate {gate_id}")))?;
        let mut item = attention_by_id_in_tx(&mut tx, &gate.attention_item_id)
            .await?
            .ok_or_else(|| {
                EngineError::InvalidState(
                    "playbook gate correlation references a missing attention item".into(),
                )
            })?;
        let context = parse_gate_context(&item)?;
        validate_gate_correlation(&context, &gate, &item)?;
        let run = self
            .mission_repo
            .get_playbook_run_in_tx(&mut tx, &gate.run_id)
            .await?;

        if matches!(
            run.status,
            PlaybookRunStatus::Completed | PlaybookRunStatus::Failed | PlaybookRunStatus::Cancelled
        ) {
            let mut changed = false;
            if item.resolved_at.is_none() {
                let resolution = json!({
                    "choice": "Unavailable",
                    "approved": false,
                    "reason": "playbook run is terminal",
                    "resolved_by": "system",
                    "cause": "run_terminal",
                });
                item = resolve_attention_in_tx(&mut tx, &item, resolution, now).await?;
                changed = true;
            }
            if gate.status == GATE_STATUS_PENDING {
                close_gate_in_tx(&mut tx, &gate.id, now).await?;
                changed = true;
            }
            if changed {
                self.commit_operator_projection(tx, &item.agent_id).await?;
                self.broadcast_ws(WsServerEvent::AttentionResolved {
                    attention_id: item.id.clone(),
                    item: Some(item.clone()),
                });
            } else {
                tx.commit().await?;
            }
            let decision = decision_from_db(gate.decision.as_deref());
            return Ok(PlaybookGateReconcileOutcome {
                gate,
                applied: false,
                closed: changed,
                decision,
            });
        }

        if gate.status != GATE_STATUS_PENDING {
            let decision = decision_from_db(gate.decision.as_deref());
            tx.commit().await?;
            return Ok(PlaybookGateReconcileOutcome {
                gate,
                applied: false,
                closed: false,
                decision,
            });
        }

        let mut resolution_decision = None;
        let mut resolution_payload = None;
        if let Some(resolved_at) = item.resolved_at {
            if resolution_is_expired(gate.timeout_at, Some(resolved_at), now) {
                resolution_decision = Some(PlaybookGateDecision::TimedOut);
            } else {
                resolution_decision = item
                    .resolution_payload
                    .as_ref()
                    .and_then(human_gate_decision)
                    .or(Some(PlaybookGateDecision::Rejected));
            }
        } else if resolution_is_expired(gate.timeout_at, None, now) {
            resolution_decision = Some(PlaybookGateDecision::TimedOut);
            resolution_payload = Some(json!({
                "choice": PlaybookGateDecision::TimedOut.choice(),
                "approved": false,
                "reason": "human gate timed out",
                "resolved_by": "system",
                "cause": "timeout",
            }));
        }

        let Some(decision) = resolution_decision else {
            tx.commit().await?;
            return Ok(PlaybookGateReconcileOutcome {
                gate,
                applied: false,
                closed: false,
                decision: None,
            });
        };
        let applied = self
            .apply_playbook_gate_decision_in_tx(
                &mut tx,
                &gate,
                &item,
                decision,
                resolution_payload,
                now,
            )
            .await?;
        self.commit_operator_projection(tx, &applied.item.agent_id)
            .await?;
        self.broadcast_ws(WsServerEvent::AttentionResolved {
            attention_id: applied.item.id.clone(),
            item: Some(applied.item.clone()),
        });
        for item in &applied.created_attention_items {
            self.broadcast_ws(WsServerEvent::AttentionRaised { item: item.clone() });
            self.queue_attention_notifications(item).await;
        }
        Ok(PlaybookGateReconcileOutcome {
            gate,
            applied: true,
            closed: false,
            decision: Some(decision),
        })
    }

    async fn apply_playbook_gate_decision_in_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        gate: &PlaybookGateRow,
        item: &AttentionItem,
        decision: PlaybookGateDecision,
        resolution_payload: Option<Value>,
        now: DateTime<Utc>,
    ) -> EngineResult<AppliedPlaybookGate> {
        let item = if let Some(resolution) = resolution_payload {
            resolve_attention_in_tx(tx, item, resolution, now).await?
        } else {
            item.clone()
        };
        let mut run = self
            .mission_repo
            .get_playbook_run_in_tx(tx, &gate.run_id)
            .await?;
        let node = run
            .ir
            .nodes
            .get(&gate.node_id)
            .cloned()
            .ok_or_else(|| EngineError::InvalidState("playbook gate node missing".into()))?;
        if !matches!(node.kind, PlaybookNodeKind::HumanGate(_)) {
            return Err(EngineError::InvalidState(
                "playbook gate correlation points at a non-human-gate node".into(),
            ));
        }
        let state = run.node_states.get(&gate.node_id).ok_or_else(|| {
            EngineError::InvalidState(format!("playbook node state {} is missing", gate.node_id))
        })?;
        if state.status != PlaybookNodeStatus::WaitingHuman || state.attempts != gate.attempt {
            return Err(EngineError::Conflict(format!(
                "playbook gate {} is no longer waiting on attempt {}",
                gate.node_id, gate.attempt
            )));
        }
        let mut continuation_steps = Vec::new();
        let error = match decision {
            PlaybookGateDecision::Approved => {
                let outputs = gate_port_outputs(
                    &node,
                    json!({
                        "approved": true,
                        "decision": decision.as_str(),
                        "run_id": gate.run_id,
                        "node_id": gate.node_id,
                        "attempt": gate.attempt,
                    }),
                );
                continuation_steps = run
                    .complete_node(&gate.node_id, outputs, now)
                    .map_err(EngineError::Mission)?;
                None
            }
            PlaybookGateDecision::Rejected => {
                let reason = "human gate rejected by the operator";
                run.fail_node_terminal(&gate.node_id, reason, now)
                    .map_err(EngineError::Mission)?;
                Some(reason)
            }
            PlaybookGateDecision::TimedOut => {
                let reason = "human gate timed out";
                run.fail_node_terminal(&gate.node_id, reason, now)
                    .map_err(EngineError::Mission)?;
                Some(reason)
            }
        };
        let new_version = self
            .mission_repo
            .update_playbook_run_if_not_terminal_in_tx(tx, &run, error)
            .await?;
        run.checkpoint_version = new_version;
        let mut created_attention_items = Vec::new();
        if decision.approved() {
            for next_step in &continuation_steps {
                let next_node = run.ir.nodes.get(&next_step.node_id).ok_or_else(|| {
                    EngineError::InvalidState("playbook downstream node missing".into())
                })?;
                let PlaybookNodeKind::HumanGate(config) = &next_node.kind else {
                    continue;
                };
                let attempt = next_step
                    .step_key
                    .rsplit(':')
                    .next()
                    .and_then(|value| value.parse::<u32>().ok())
                    .ok_or_else(|| {
                        EngineError::InvalidState(
                            "playbook downstream gate step key has no valid attempt".into(),
                        )
                    })?;
                let ensured = self
                    .bind_playbook_gate_in_tx(
                        tx,
                        &run,
                        next_node,
                        config,
                        &item.agent_id,
                        item.thread_id.as_deref(),
                        attempt,
                        &next_step.step_key,
                        false,
                    )
                    .await?;
                if ensured.created {
                    created_attention_items.push(ensured.item);
                }
            }
        }
        let updated = sqlx::query(
            r#"
            UPDATE playbook_gate_instances
            SET status = ?, decision = ?, resolved_at = ?, applied_at = ?
            WHERE id = ? AND status = ?
            "#,
        )
        .bind(GATE_STATUS_APPLIED)
        .bind(decision.as_str())
        .bind(item.resolved_at.unwrap_or(now).to_rfc3339())
        .bind(now.to_rfc3339())
        .bind(&gate.id)
        .bind(GATE_STATUS_PENDING)
        .execute(&mut **tx)
        .await?;
        if updated.rows_affected() != 1 {
            return Err(EngineError::Conflict(
                "playbook gate resolution was already applied".into(),
            ));
        }
        let continuation_scheduled = decision.approved() && !continuation_steps.is_empty();
        if continuation_scheduled {
            crate::mission_runtime::enqueue_playbook_advance_in_tx(tx, &run.id, now).await?;
        }
        Ok(AppliedPlaybookGate {
            item,
            continuation_scheduled,
            created_attention_items,
        })
    }

    /// Boot-time crash recovery for the single-driver design. Any RUNNING claim whose
    /// boot id is not this process's boot is provably dead: fail it closed with an
    /// honest reason and raise a visible attention item so the owner learns the run
    /// needs attention. Every other non-terminal run gets a coalesced PLAYBOOK_ADVANCE
    /// trigger so crash-interrupted work (committed nodes with unstarted downstream,
    /// retry backoff expiries, never-claimed READY steps) resumes automatically.
    pub async fn reconcile_playbook_crash_recovery(self: &Arc<Self>) -> EngineResult<usize> {
        let mut recovered = 0usize;
        let run_ids: Vec<String> = sqlx::query_scalar(
            "SELECT id FROM playbook_runs WHERE status NOT IN ('COMPLETED', 'FAILED', 'CANCELLED') ORDER BY updated_at ASC",
        )
        .fetch_all(self.db().pool())
        .await?;
        let boot = self.boot_id.clone();
        for run_id in run_ids {
            // Per-run isolation: one malformed or otherwise broken run must never abort
            // recovery for the others. Errors are logged (redacted) and the pass
            // continues; the run is retried by the low-frequency periodic pass.
            match self
                .reconcile_playbook_crash_recovery_one(&run_id, &boot)
                .await
            {
                Ok(true) => recovered += 1,
                Ok(false) => {}
                Err(error) => {
                    tracing::error!(
                        run_id = %run_id,
                        error = %self.redaction().redact_text(&error.to_string()),
                        "playbook crash recovery failed for one run; continuing with others"
                    );
                }
            }
        }
        Ok(recovered)
    }

    async fn reconcile_playbook_crash_recovery_one(
        self: &Arc<Self>,
        run_id: &str,
        boot: &str,
    ) -> EngineResult<bool> {
        let mut recovered_any = false;
        {
            let lock = self.playbook_run_lock(run_id);
            let _guard = lock.lock().await;
            let now = Utc::now();
            let mut tx = self.db().pool().begin_with("BEGIN IMMEDIATE").await?;
            let mut run = self
                .mission_repo
                .get_playbook_run_in_tx(&mut tx, run_id)
                .await
                .map_err(EngineError::Mission)?;
            if matches!(
                run.status,
                PlaybookRunStatus::Completed
                    | PlaybookRunStatus::Failed
                    | PlaybookRunStatus::Cancelled
            ) {
                tx.commit().await?;
                return Ok(false);
            }
            let dead: Vec<String> = run
                .node_states
                .iter()
                .filter(|(_, state)| {
                    if state.status != PlaybookNodeStatus::Running {
                        return false;
                    }
                    match state.claim_token.as_deref().and_then(|token| {
                        let rest = token.strip_prefix("pbc:")?;
                        rest.split_once(':').map(|(boot, _)| boot)
                    }) {
                        Some(claim_boot) => claim_boot != boot,
                        None => true,
                    }
                })
                .map(|(node_id, _)| node_id.clone())
                .collect();
            let mut crash_items: Vec<AttentionItem> = Vec::new();
            if !dead.is_empty() {
                let dead_with_attempts: Vec<(String, u32)> = dead
                    .iter()
                    .map(|node_id| {
                        (
                            node_id.clone(),
                            run.node_states
                                .get(node_id)
                                .map(|state| state.attempts)
                                .unwrap_or(1),
                        )
                    })
                    .collect();
                crash_items = self
                    .fail_dead_claims_with_alert_in_tx(&mut tx, &mut run, &dead_with_attempts, now)
                    .await?;
                recovered_any = true;
            } else {
                // Insert a driver only when the run has work due right now and no driver
                // row is active. Retry timing is owned by the durable not_before plus
                // the driver row's own rescheduling: a speculative reconciler must
                // never pull an active row earlier or churn idle WAITING_HUMAN runs.
                let active_driver: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status IN ('PENDING','RUNNING') AND json_extract(payload_json,'$.run_id') = ?)",
                )
                .bind(&run.id)
                .fetch_one(&mut *tx)
                .await?;
                let due_work = run.node_states.values().any(|state| {
                    state.status == PlaybookNodeStatus::Ready
                        && state.started_at.is_none()
                        && state.not_before.is_none_or(|not_before| not_before <= now)
                });
                if !active_driver && due_work {
                    crate::mission_runtime::enqueue_playbook_advance_in_tx(&mut tx, &run.id, now)
                        .await?;
                }
            }
            tx.commit().await?;
            for item in crash_items {
                self.broadcast_ws(WsServerEvent::AttentionRaised { item: item.clone() });
                self.queue_attention_notifications(&item).await;
            }
        }
        Ok(recovered_any)
    }

    pub async fn reconcile_playbook_human_gates(self: &Arc<Self>) -> EngineResult<usize> {
        let mut changed = 0usize;
        let waiting_run_ids: Vec<String> = sqlx::query_scalar(
            "SELECT id FROM playbook_runs WHERE status NOT IN ('COMPLETED', 'FAILED', 'CANCELLED') ORDER BY updated_at ASC",
        )
        .fetch_all(self.db().pool())
        .await?;
        let mut seen = std::collections::HashSet::new();
        for run_id in waiting_run_ids {
            // One broken run must never abort the pass for every other run: log the
            // redacted error and continue, exactly like crash recovery.
            let per_run: EngineResult<usize> = async {
                let mut per_run_changed = 0usize;
                let run = self.mission_repo.get_playbook_run(&run_id).await?;
                let gate_scope = self.playbook_gate_scope(None, None, &run.id).await.ok();
                // Legacy pre-correlation runs can carry WAITING_HUMAN gates whose scope
                // is no longer inferable (no thread, no invocation context, multi-agent
                // install). They must never be skipped silently forever: fail the run
                // closed with an honest reason and one deduplicated owner alert in a
                // single transaction, consistent with legacy runs without stored context.
                let waiting_gates: Vec<String> = run
                    .ir
                    .nodes
                    .iter()
                    .filter(|(node_id, node)| {
                        matches!(node.kind, PlaybookNodeKind::HumanGate(_))
                            && run.node_states.get(*node_id).map(|state| state.status)
                                == Some(PlaybookNodeStatus::WaitingHuman)
                    })
                    .map(|(node_id, _)| node_id.clone())
                    .collect();
                if gate_scope.is_none() && !waiting_gates.is_empty() {
                    let mut tx = self.db().pool().begin_with("BEGIN IMMEDIATE").await?;
                    let mut run_tx = self
                        .mission_repo
                        .get_playbook_run_in_tx(&mut tx, &run_id)
                        .await?;
                    if !matches!(
                        run_tx.status,
                        PlaybookRunStatus::Completed
                            | PlaybookRunStatus::Failed
                            | PlaybookRunStatus::Cancelled
                    ) {
                        let dead: Vec<(String, u32)> = waiting_gates
                            .iter()
                            .map(|node_id| {
                                let attempt = run_tx
                                    .node_states
                                    .get(node_id)
                                    .map(|state| state.attempts)
                                    .unwrap_or(1);
                                (node_id.clone(), attempt)
                            })
                            .collect();
                        let items = self
                            .fail_dead_claims_with_alert_and_reason_in_tx(
                                &mut tx,
                                &mut run_tx,
                                &dead,
                                Utc::now(),
                                "legacy run cannot be resumed safely; start a new run",
                            )
                            .await?;
                        tx.commit().await?;
                        for item in items {
                            self.broadcast_ws(WsServerEvent::AttentionRaised {
                                item: item.clone(),
                            });
                            self.queue_attention_notifications(&item).await;
                        }
                        return Ok(1usize);
                    }
                    tx.commit().await?;
                    return Ok(0usize);
                }
                for (node_id, node) in &run.ir.nodes {
                    let PlaybookNodeKind::HumanGate(config) = &node.kind else {
                        continue;
                    };
                    if run.node_states.get(node_id).map(|state| state.status)
                        != Some(PlaybookNodeStatus::WaitingHuman)
                    {
                        continue;
                    }
                    let Some((agent_id, scope_thread_id)) = gate_scope.clone() else {
                        continue;
                    };
                    let ensured = self
                        .ensure_playbook_gate_instance(
                            &run,
                            node,
                            config,
                            &agent_id,
                            scope_thread_id.as_deref(),
                        )
                        .await?;
                    seen.insert(ensured.gate.id.clone());
                    let outcome = self.reconcile_playbook_gate(&ensured.gate.id).await?;
                    per_run_changed +=
                        usize::from(outcome.applied || outcome.closed || ensured.created);
                }
                Ok(per_run_changed)
            }
            .await;
            match per_run {
                Ok(per_run_changed) => changed += per_run_changed,
                Err(error) => {
                    tracing::warn!(
                        run_id = %run_id,
                        error = %self.redaction().redact_text(&error.to_string()),
                        "playbook gate reconciliation skipped a broken run"
                    );
                }
            }
        }
        let pending_gate_ids: Vec<String> = sqlx::query_scalar(
            "SELECT id FROM playbook_gate_instances WHERE status = 'PENDING' ORDER BY created_at ASC",
        )
        .fetch_all(self.db().pool())
        .await?;
        for gate_id in pending_gate_ids {
            if seen.contains(&gate_id) {
                continue;
            }
            match self.reconcile_playbook_gate(&gate_id).await {
                Ok(outcome) => changed += usize::from(outcome.applied || outcome.closed),
                Err(error) => {
                    tracing::warn!(
                        gate_id = %gate_id,
                        error = %self.redaction().redact_text(&error.to_string()),
                        "playbook gate reconciliation skipped a broken gate"
                    );
                }
            }
        }
        Ok(changed)
    }

    pub(crate) async fn run_playbook_gate_effect(
        self: &Arc<Self>,
        effect: &OutboxEffect,
    ) -> EngineResult<()> {
        let gate_id = effect.payload["gate_instance_id"]
            .as_str()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                EngineError::InvalidState(
                    "playbook gate outbox effect is missing gate_instance_id".into(),
                )
            })?;
        let outcome = self.reconcile_playbook_gate(gate_id).await?;
        let _ = (&outcome.gate, outcome.decision);
        Ok(())
    }
}

struct AppliedPlaybookGate {
    item: AttentionItem,
    continuation_scheduled: bool,
    created_attention_items: Vec<AttentionItem>,
}

async fn resolve_attention_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    item: &AttentionItem,
    resolution: Value,
    now: DateTime<Utc>,
) -> EngineResult<AttentionItem> {
    let row = sqlx::query(
        r#"
        UPDATE attention_items
        SET resolved_at = ?, resolution_payload = ?
        WHERE id = ? AND resolved_at IS NULL
        RETURNING *
        "#,
    )
    .bind(now.to_rfc3339())
    .bind(serde_json::to_string(&resolution)?)
    .bind(&item.id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = row else {
        return Err(EngineError::Conflict(
            "playbook gate attention item is already resolved".into(),
        ));
    };
    opensui_db::attention_item_from_row(row).map_err(EngineError::from)
}

async fn close_gate_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    gate_id: &str,
    now: DateTime<Utc>,
) -> EngineResult<()> {
    sqlx::query(
        r#"
        UPDATE playbook_gate_instances
        SET status = ?, resolved_at = COALESCE(resolved_at, ?)
        WHERE id = ? AND status = ?
        "#,
    )
    .bind(GATE_STATUS_CLOSED)
    .bind(now.to_rfc3339())
    .bind(gate_id)
    .bind(GATE_STATUS_PENDING)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
