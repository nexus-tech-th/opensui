use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};

use std::sync::Arc;

use chrono::Utc;
use opensui_missions::{
    compute_ready_items,
    drivers::greenfield::{GreenfieldMilestoneSpec, GreenfieldSliceSpec},
    CrossPlatformParityDriver, ExecutionTelemetry, GreenfieldBuildDriver, LockMode, Mission,
    MissionAttempt, MissionItemStatus, MissionKind, MissionPlan, MissionPlanStatus, MissionStatus,
    ParityLayer, ParityModuleSpec, PlannedMissionItem, PlaybookIr, PlaybookNodeKind,
    PlaybookNodeStatus, PlaybookRun, PlaybookRunStatus, ProviderCapacitySnapshot,
    StructuredMissionPlan, StuckDetector, TakeoverDelta, TakeoverLeaseStateMachine, TakeoverStatus,
    ZeroLlmGitWatcher,
};
use opensui_protocol::{
    AttentionKind, CreatedBy, DelegateTaskRequest, DelegationMode, DelegationRole, IsolationMode,
    QueueMode, WsServerEvent,
};
use opensui_worktree::{CheckpointManager, WorktreeCleanupMode, WorktreeHandle};
use serde_json::{json, Value};
use sqlx::Row;

use crate::error::{EngineError, EngineResult};
use crate::orchestrator::OrchestratorEngine;

const WAITING_HUMAN_RESUME_NOTE: &str = "WAITING_HUMAN nodes keep waiting; resume does not create another attention item or attempt. Applying a gate's resolution to the run is not implemented yet (pre-existing gap); resume returns such a run unchanged.";

pub fn initial_plan_for_mission(
    mission: &Mission,
    config: Option<&Value>,
) -> EngineResult<StructuredMissionPlan> {
    let version = mission.current_plan_version + 1;
    let plan = match mission.kind {
        MissionKind::GreenfieldBuild => {
            let milestones = config
                .and_then(|v| v.get("greenfield"))
                .and_then(|v| v.get("milestones"))
                .cloned()
                .and_then(|v| serde_json::from_value::<Vec<GreenfieldMilestoneSpec>>(v).ok())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| {
                    vec![GreenfieldMilestoneSpec {
                        key: "foundation".into(),
                        title: format!("Foundation for {}", mission.name),
                        target_paths: vec![],
                        acceptance_criteria: vec![mission.goal_prompt.clone()],
                        slices: vec![GreenfieldSliceSpec {
                            key: "implementation".into(),
                            title: format!("Implement {}", mission.name),
                            target_paths: vec!["**".into()],
                            acceptance_criteria: vec![mission.goal_prompt.clone()],
                        }],
                    }]
                });
            GreenfieldBuildDriver::build_milestone_plan(
                &milestones,
                mission.goal_prompt.clone(),
                version,
            )
        }
        MissionKind::ParitySync | MissionKind::CrossPlatformParitySync => {
            let modules = config
                .and_then(|v| v.get("parity"))
                .and_then(|v| v.get("modules"))
                .cloned()
                .and_then(|v| serde_json::from_value::<Vec<ParityModuleSpec>>(v).ok())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| {
                    vec![
                        ParityModuleSpec {
                            key: "layer0-scaffold".into(),
                            title: "Layer 0 scaffold parity".into(),
                            layer: ParityLayer::Layer0Scaffold,
                            priority: 90,
                            source_paths: vec![],
                            target_paths: vec![],
                            file_pairs: vec![],
                            acceptance_criteria: vec!["scaffold parity verified".into()],
                        },
                        ParityModuleSpec {
                            key: "layer1-core".into(),
                            title: "Layer 1 core parity".into(),
                            layer: ParityLayer::Layer1CoreNetworkAuth,
                            priority: 80,
                            source_paths: vec![],
                            target_paths: vec![],
                            file_pairs: vec![],
                            acceptance_criteria: vec!["core parity verified".into()],
                        },
                    ]
                });
            CrossPlatformParityDriver::build_bottom_up_plan(
                &modules,
                mission.goal_prompt.clone(),
                version,
            )
        }
        _ => {
            // Backlog/custom/dependency missions still receive a genuine inspectable DAG.
            // The backlog driver is used for externally discovered tickets during discovery;
            // a freshly created mission needs a deterministic bootstrap unit so the runtime
            // never starts in the old empty-DAG success-theater state.
            let item_key = "bootstrap:primary".to_string();
            Ok(StructuredMissionPlan {
                plan_version: version,
                objective: mission.goal_prompt.clone(),
                non_goals: vec![],
                assumptions: vec![],
                open_questions: vec![],
                milestones: vec![],
                items: vec![PlannedMissionItem {
                    item_key: item_key.clone(),
                    title: mission.name.clone(),
                    kind: opensui_missions::MissionItemKind::Ticket,
                    status: MissionItemStatus::Ready,
                    priority: 50,
                    layer_rank: 0,
                    depends_on: vec![],
                    source_paths: vec![],
                    target_paths: vec![],
                    acceptance_criteria: vec![mission.goal_prompt.clone()],
                    verification_requirements: vec!["control_plane_verification".into()],
                    estimated_complexity: None,
                    implementation_hints_from_index: vec![],
                    input: json!({"bootstrap": true}),
                }],
                dependencies: vec![],
                global_verification: Some("default_strict".into()),
                risks: vec![],
                rollback_strategy: Some("restore hidden checkpoint before retry".into()),
            })
        }
    }
    .map_err(EngineError::Mission)?;
    opensui_missions::validate_plan_dag(&plan).map_err(EngineError::Mission)?;
    Ok(plan)
}

impl OrchestratorEngine {
    pub async fn initialize_mission_plan(
        &self,
        mission: &Mission,
        planner_thread_id: Option<&str>,
        config: Option<&Value>,
    ) -> EngineResult<StructuredMissionPlan> {
        let plan = initial_plan_for_mission(mission, config)?;
        let now = Utc::now();
        let persisted_items = self
            .mission_repo
            .upsert_planned_items(mission, &plan.items, now)
            .await?;
        let stored = MissionPlan {
            id: opensui_missions::new_id("mpl"),
            mission_id: mission.id.clone(),
            version: plan.plan_version,
            status: MissionPlanStatus::Approved,
            planner_thread_id: planner_thread_id.map(str::to_string),
            plan_md: format!(
                "# Mission Plan v{}\n\n{}\n\n{} item(s), {} dependency edge(s).",
                plan.plan_version,
                plan.objective,
                plan.items.len(),
                plan.dependencies.len()
            ),
            dag: serde_json::to_value(&plan)?,
            confidence_assessment_id: None,
            approved_by: Some("system".into()),
            approved_at: Some(now),
            created_at: now,
        };
        self.mission_repo.insert_mission_plan(&stored).await?;
        sqlx::query("UPDATE missions SET current_plan_version = ?, orchestrator_thread_id = COALESCE(orchestrator_thread_id, ?), updated_at = ? WHERE id = ?")
            .bind(plan.plan_version as i64)
            .bind(planner_thread_id)
            .bind(now.to_rfc3339())
            .bind(&mission.id)
            .execute(self.db().pool())
            .await?;
        self.mission_repo
            .record_mission_event(
                &mission.id,
                None,
                "mission.plan_initialized",
                json!({
                    "plan_version": plan.plan_version,
                    "items": persisted_items.iter().map(|i| &i.item_key).collect::<Vec<_>>(),
                }),
                "system",
                now,
            )
            .await?;
        Ok(plan)
    }

    pub async fn mission_dag(&self, mission_id: &str) -> EngineResult<Value> {
        let mission = self.mission_repo.get_mission(mission_id).await?;
        let items = self.mission_repo.list_mission_items(mission_id).await?;
        let mut dependencies = Vec::new();
        for item in &items {
            dependencies.extend(self.mission_repo.list_dependencies(&item.id).await?);
        }
        let stuck = self
            .mission_repo
            .list_open_stuck_signals(None)
            .await?
            .into_iter()
            .filter(|stored| {
                stored
                    .mission_item_id
                    .as_ref()
                    .and_then(|id| items.iter().find(|item| &item.id == id))
                    .is_some()
            })
            .map(|stored| {
                json!({
                    "id": stored.signal.id,
                    "mission_item_id": stored.mission_item_id,
                    "thread_id": stored.thread_id,
                    "attempt_id": stored.attempt_id,
                    "kind": stored.signal.kind.as_str(),
                    "severity": stored.signal.severity.as_str(),
                    "evidence": stored.signal.evidence,
                    "first_seen_at": stored.signal.first_seen_at,
                    "last_seen_at": stored.signal.last_seen_at,
                })
            })
            .collect::<Vec<_>>();
        let file_pairs = items
            .iter()
            .flat_map(|item| {
                item.input
                    .get("file_pair_ledger")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|mut pair| {
                        pair["mission_item_id"] = Value::String(item.id.clone());
                        pair["item_key"] = Value::String(item.item_key.clone());
                        pair
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        Ok(json!({
            "mission": mission,
            "items": items,
            "dependencies": dependencies,
            "file_pairs": file_pairs,
            "stuck_signals": stuck,
        }))
    }

    /// Reconcile a terminal delegated-task outcome back into the mission DAG. Every
    /// terminal path (success, verification failure, spawn/verification error, timeout,
    /// cancellation) must pass through here exactly once; the helper is idempotent for
    /// attempts that already reached a terminal state. It transactionally marks the
    /// mission attempt terminal, transitions the mission item out of DELEGATED, releases
    /// durable SQLite target-path locks, and broadcasts a MissionUpdated projection.
    pub(crate) async fn reconcile_mission_for_task(
        &self,
        delegated_task_id: &str,
        outcome: opensui_missions::AttemptStatus,
        summary: &str,
    ) -> EngineResult<()> {
        // P1-4: attempts are pre-created before spawn with the deterministic client
        // request id as a placeholder linkage, so a fast child can finish before the
        // re-link UPDATE lands. Match either the real task id or the placeholder.
        let task_request_id: Option<String> = sqlx::query_scalar(
            "SELECT client_request_id FROM delegated_tasks WHERE id = ?",
        )
        .bind(delegated_task_id)
        .fetch_optional(self.db().pool())
        .await?
        .flatten();
        let now = Utc::now();
        let now_s = now.to_rfc3339();
        let safe_summary = self.redaction().redact_text(summary);

        // P1-2: attempt finalization, item transition, durable lock release, and the
        // terminal event ALL commit in one BEGIN IMMEDIATE transaction. A crash between
        // them can no longer strand items in Delegated with locks held forever. On
        // re-entry with an already-terminal attempt, we idempotently repair item state
        // and release any lingering ACTIVE locks instead of returning early.
        // P1-1 R3c: the attempt status read (and the retry-decision item read) happen
        // INSIDE the transaction on the same connection. BEGIN IMMEDIATE serializes
        // concurrent terminal racers on the SQLite write lock, so the second racer
        // always observes the first racer's committed terminal status and runs
        // idempotent cleanup only — never a duplicate transition, retry increment, or
        // terminal event.
        let attempt_output_json = serde_json::to_string(&json!({"summary": safe_summary}))?;
        let mut conn = self.db().pool().acquire().await?;
        sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await?;
        let tx_result: Result<Option<(String, String)>, sqlx::Error> = async {
            use sqlx::Row;
            let row = if let Some(request_id) = task_request_id.as_deref() {
                sqlx::query(
                    "SELECT id, mission_item_id, status, started_at FROM mission_attempts WHERE delegated_task_id = ? OR (delegated_task_id IS NULL AND json_extract(output_json, '$.link_request_id') = ?) ORDER BY started_at DESC LIMIT 1",
                )
                .bind(delegated_task_id)
                .bind(request_id)
                .fetch_optional(&mut *conn)
                .await?
            } else {
                sqlx::query(
                    "SELECT id, mission_item_id, status, started_at FROM mission_attempts WHERE delegated_task_id = ? ORDER BY started_at DESC LIMIT 1",
                )
                .bind(delegated_task_id)
                .fetch_optional(&mut *conn)
                .await?
            };
            let Some(row) = row else {
                return Ok(None);
            };
            let attempt_id: String = row.get("id");
            let item_id: String = row.get("mission_item_id");
            let prior_status: String = row.get("status");
            let attempt_started_at: String = row.get("started_at");
            let already_terminal =
                matches!(prior_status.as_str(), "COMPLETED" | "FAILED" | "CANCELLED");

            // Retry decision reads the item's retry counter and max_retries inside the
            // transaction so concurrent racers can never double-increment.
            let item_row = sqlx::query(
                "SELECT mission_id, retry_count, json_extract(input_json, '$.max_retries') AS max_retries FROM mission_items WHERE id = ?",
            )
            .bind(&item_id)
            .fetch_one(&mut *conn)
            .await?;
            let mission_id: String = item_row.get("mission_id");
            let retry_count: i64 = item_row.get("retry_count");
            let max_retries: Option<i64> = item_row.get("max_retries");
            let item_status = match outcome {
                opensui_missions::AttemptStatus::Completed => MissionItemStatus::Done,
                opensui_missions::AttemptStatus::Cancelled => MissionItemStatus::Cancelled,
                _ => {
                    if (retry_count as u64) < max_retries.unwrap_or(3) as u64 {
                        MissionItemStatus::Ready
                    } else {
                        MissionItemStatus::Failed
                    }
                }
            };
            let terminal_event_json = serde_json::to_string(&json!({
                "attempt_id": attempt_id,
                "delegated_task_id": delegated_task_id,
                "outcome": outcome.as_str(),
                "item_status": item_status.as_str(),
            }))
            .map_err(|e| sqlx::Error::Encode(Box::new(e)))?;

            if !already_terminal {
                sqlx::query(
                    "UPDATE mission_attempts SET status = ?, output_json = ?, finished_at = ? WHERE id = ?",
                )
                .bind(outcome.as_str())
                .bind(&attempt_output_json)
                .bind(&now_s)
                .bind(&attempt_id)
                .execute(&mut *conn)
                .await?;
                if matches!(item_status, MissionItemStatus::Ready)
                    && !matches!(outcome, opensui_missions::AttemptStatus::Completed | opensui_missions::AttemptStatus::Cancelled)
                {
                    sqlx::query("UPDATE mission_items SET retry_count = retry_count + 1 WHERE id = ?")
                        .bind(&item_id)
                        .execute(&mut *conn)
                        .await?;
                }
                sqlx::query(
                    "INSERT INTO mission_events (mission_id, mission_item_id, event_type, inbox_entry_id, payload_json, created_by, created_at) VALUES (?, ?, ?, NULL, ?, 'system', ?)",
                )
                .bind(&mission_id)
                .bind(&item_id)
                .bind("mission.attempt_terminal")
.bind(&terminal_event_json)
                .bind(&now_s)
                .execute(&mut *conn)
                .await?;
            }
            // Item repair semantics differ by racer position. The FIRST racer
            // (!already_terminal) authoritatively transitions the item, including crash
            // repair of RUNNING/READY/PENDING stragglers. A DUPLICATE racer
            // (already_terminal) must NEVER overwrite a valid non-stuck state: the item
            // may already sit in READY because the first racer's retry budget logic put
            // it there — recomputing the outcome against the incremented retry_count
            // would wrongly overwrite READY back to FAILED. The duplicate only repairs an
            // item still genuinely stuck in DELEGATED.
            if already_terminal {
                // P1 R3e generation check: a late duplicate reconcile for attempt #1 must
                // NEVER overwrite the DELEGATED state of a NEWER retry attempt #2 that
                // has already claimed the item. Repair only when no newer attempt exists
                // for this item; lingering locks owned by THIS attempt are still always
                // released below regardless.
                let newer_attempt_exists: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM mission_attempts WHERE mission_item_id = ? AND id != ? AND started_at >= ?)",
                )
                .bind(&item_id)
                .bind(&attempt_id)
                .bind(&attempt_started_at)
                .fetch_one(&mut *conn)
                .await?;
                if !newer_attempt_exists {
                    sqlx::query("UPDATE mission_items SET status = ?, updated_at = ? WHERE id = ? AND status = 'DELEGATED'")
                        .bind(item_status.as_str())
                        .bind(&now_s)
                        .bind(&item_id)
                        .execute(&mut *conn)
                        .await?;
                }
            } else {
                sqlx::query("UPDATE mission_items SET status = ?, updated_at = ? WHERE id = ? AND status IN ('DELEGATED','RUNNING','READY','PENDING')")
                    .bind(item_status.as_str())
                    .bind(&now_s)
                    .bind(&item_id)
                    .execute(&mut *conn)
                    .await?;
            }
            sqlx::query(
                "UPDATE target_path_locks SET status = 'RELEASED', released_at = ? WHERE owner_attempt_id = ? AND status = 'ACTIVE'",
            )
            .bind(&now_s)
            .bind(&attempt_id)
            .execute(&mut *conn)
            .await?;
            Ok(Some((mission_id, item_id)))
        }
        .await;
        let committed = match tx_result {
            Ok(ids) => {
                sqlx::query("COMMIT").execute(&mut *conn).await?;
                ids
            }
            Err(err) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                return Err(err.into());
            }
        };
        // The transaction connection MUST be returned to the pool before any further
        // pool work: single-connection pools (in-memory SQLite) otherwise starve here —
        // the next acquire blocks for the full 30s pool timeout and the broadcast is
        // silently swallowed by the `if let Ok` below. Dropping early is also correct
        // for multi-connection pools, where holding an idle connection across an await
        // needlessly shrinks headroom for concurrent reconciliations.
        drop(conn);
        let Some((mission_id, _item_id)) = committed else {
            // No attempt row is linked to this task (e.g. non-mission delegation): nothing
            // to reconcile, nothing to broadcast.
            return Ok(());
        };
        if let Ok(mission) = self.mission_repo.get_mission(&mission_id).await {
            self.broadcast_ws(WsServerEvent::MissionUpdated {
                mission: serde_json::to_value(&mission)?,
            });
        }
        Ok(())
    }

    /// Run one deterministic mission scheduler tick. This method is shared by the
    /// background loop and `POST /api/missions/{id}/tick`, making it directly testable.
    pub async fn mission_tick(self: &Arc<Self>, mission_id: &str) -> EngineResult<Value> {
        // P1-4: serialize concurrent ticks (background loop + manual POST) per mission so
        // two ticks can never select and double-dispatch the same ready item.
        let tick_lock = self.mission_tick_lock(mission_id);
        let _tick_guard = tick_lock.lock().await;
        let mut mission = self.mission_repo.get_mission(mission_id).await?;
        if mission.status.is_terminal() || mission.status == MissionStatus::Paused {
            return Ok(
                json!({"mission_id": mission_id, "skipped": true, "reason": mission.status.as_str()}),
            );
        }
        let now = Utc::now();
        let repo_key = mission.target_repos.first().cloned().unwrap_or_default();

        // Zero-LLM git watching costs exactly zero model tokens when HEAD is unchanged.
        let mut watcher = json!({"enabled": false});
        if !repo_key.is_empty() && Path::new(&repo_key).join(".git").exists() {
            let last_sha = mission
                .config
                .get("last_synced_sha")
                .and_then(Value::as_str)
                .map(str::to_string);
            match ZeroLlmGitWatcher::new(&repo_key).check(last_sha.as_deref()) {
                Ok(check) => {
                    watcher = json!({"enabled": true, "burns_zero_tokens": check.burns_zero_tokens(), "changed": !check.burns_zero_tokens()});
                    let observed_head_sha = match &check {
                        opensui_missions::GitWatcherCheck::Uninitialized { head_sha }
                        | opensui_missions::GitWatcherCheck::NoChange { head_sha } => {
                            Some(head_sha.clone())
                        }
                        opensui_missions::GitWatcherCheck::Changed(delta) => {
                            Some(delta.head_sha.clone())
                        }
                    };
                    if let opensui_missions::GitWatcherCheck::Changed(delta) = &check {
                        let previous_sha = &delta.previous_sha;
                        let head_sha = &delta.head_sha;
                        self.mission_repo.record_mission_event(
                            mission_id,
                            None,
                            "source_git_delta",
                            json!({"previous_sha": previous_sha, "head_sha": head_sha, "zero_llm": true}),
                            "system",
                            now,
                        ).await?;
                    }
                    if let Some(head_sha) = observed_head_sha {
                        let mut config = mission.config.clone();
                        config["last_synced_sha"] = Value::String(head_sha);
                        sqlx::query(
                            "UPDATE missions SET config_json = ?, updated_at = ? WHERE id = ?",
                        )
                        .bind(config.to_string())
                        .bind(now.to_rfc3339())
                        .bind(mission_id)
                        .execute(self.db().pool())
                        .await?;
                    }
                }
                Err(err) => {
                    watcher = json!({"enabled": true, "error": self.redaction().redact_text(&err.to_string())})
                }
            }
        }

        if mission.orchestrator_thread_id.is_none() {
            let thread = self
                .create_root_thread(
                    &mission.owner_agent_id,
                    &format!("Mission orchestrator: {}", mission.name),
                    mission.target_repos.first().map(String::as_str),
                )
                .await?;
            sqlx::query(
                "UPDATE missions SET orchestrator_thread_id = ?, updated_at = ? WHERE id = ?",
            )
            .bind(&thread.id)
            .bind(now.to_rfc3339())
            .bind(mission_id)
            .execute(self.db().pool())
            .await?;
            mission.orchestrator_thread_id = Some(thread.id);
        }

        if self
            .mission_repo
            .latest_mission_plan(mission_id)
            .await?
            .is_none()
        {
            self.initialize_mission_plan(&mission, mission.orchestrator_thread_id.as_deref(), None)
                .await?;
        }

        let items = self.mission_repo.list_mission_items(mission_id).await?;
        let active_attempts = items
            .iter()
            .filter(|item| {
                matches!(
                    item.status,
                    MissionItemStatus::Delegated
                        | MissionItemStatus::Implementing
                        | MissionItemStatus::SelfVerifying
                        | MissionItemStatus::ControlVerifying
                )
            })
            .count() as u32;
        let max_parallel = mission
            .policy
            .get("budgets")
            .and_then(|v| v.get("max_parallel_children"))
            .and_then(Value::as_u64)
            .unwrap_or(3)
            .clamp(1, 8) as u32;
        let capacity = ProviderCapacitySnapshot {
            max_parallel_children: max_parallel,
            active_attempts,
            ..Default::default()
        };
        let ready = compute_ready_items(&items, &capacity);
        let item_by_key: std::collections::HashMap<_, _> = items
            .iter()
            .map(|item| (item.item_key.as_str(), item))
            .collect();
        let mut dispatched = Vec::new();
        let mut dispatch_errors = Vec::new();
        let parent_thread_id = mission.orchestrator_thread_id.clone().ok_or_else(|| {
            EngineError::InvalidState("mission has no orchestrator thread".into())
        })?;

        let parent_thread_row = self.db().get_thread(&parent_thread_id).await?;
        let parent_provider = parent_thread_row.provider.clone();
        let parent_model = parent_thread_row.model.clone();

        for ready_item in ready {
            let Some(item) = item_by_key.get(ready_item.item_key.as_str()).copied() else {
                continue;
            };
            let repo_for_lock = if repo_key.is_empty() {
                "local"
            } else {
                repo_key.as_str()
            };
            let attempt_id = opensui_missions::new_id("atm");

            // P1-4: atomically claim the item BEFORE spawning anything. The guarded
            // status transition makes concurrent/re-entrant dispatch impossible even if
            // the per-mission tick mutex is ever bypassed.
            let claimed = sqlx::query(
                "UPDATE mission_items SET status = 'DELEGATED', updated_at = ? WHERE id = ? AND status IN ('READY','OUT_OF_SYNC')",
            )
            .bind(now.to_rfc3339())
            .bind(&item.id)
            .execute(self.db().pool())
            .await?
            .rows_affected()
                == 1;
            if !claimed {
                continue;
            }
            let request_id = format!("mission:{}:{}:{}", mission.id, item.item_key, item.retry_count + 1);

            // P1-4: lock paths are normalized ONCE through the shared conservative
            // helper — empty target scopes become the repo-wide `.` lock (never a silent
            // bypass), `*`/`**` collapse to `.`, and glob metacharacters truncate to
            // their parent directory prefix. The in-memory registry inside
            // `spawn_delegated_task` applies the exact same normalization.
            let lock_paths: Vec<String> =
                opensui_missions::driver::normalize_target_lock_paths(&item.target_paths);
            // P1-4: the mission attempt row exists BEFORE locks are acquired and the
            // child is spawned — `target_path_locks.owner_attempt_id` has a real FK to
            // `mission_attempts(id)`, so the row must exist first. Until the
            // real task id is known, `delegated_task_id` carries the deterministic client
            // request id — reconciliation matches either value, so a fast child can never
            // finish into a void where no attempt row is linked yet.
            let pre_attempt = MissionAttempt {
                id: attempt_id.clone(),
                mission_item_id: item.id.clone(),
                // FK-safe placeholder linkage: `delegated_task_id` references
                // `delegated_tasks(id)`, so it must stay NULL until the real task exists.
                // The deterministic client request id rides in output_json instead —
                // reconciliation matches either path, closing the fast-child race.
                delegated_task_id: None,
                ticket_id: None,
                provider: parent_provider.clone(),
                model: parent_model.clone(),
                role: "implementation".into(),
                status: opensui_missions::AttemptStatus::Working,
                context_pack_id: ready_item.context_pack_id.clone(),
                output: Some(json!({"link_request_id": request_id})),
                cost_usage: json!({}),
                started_at: now,
                finished_at: None,
            };
            if let Err(err) = self.mission_repo.insert_mission_attempt(&pre_attempt).await {
                let _ = self.mission_repo.release_locks_for_attempt(&attempt_id, now).await;
                let _ = self.mission_repo
                    .update_mission_item_status(&item.id, MissionItemStatus::Ready, now)
                    .await;
                dispatch_errors.push(json!({"item_key": item.item_key, "error": self.redaction().redact_text(&err.to_string())}));
                continue;
            }

            if let Err(err) = self
                .mission_repo
                .acquire_target_path_locks(
                    repo_for_lock,
                    &item.id,
                    Some(&attempt_id),
                    &lock_paths,
                    LockMode::Exclusive,
                    None,
                    now,
                )
                .await
            {
                // Compensation: lock acquisition failed after the atomic claim and
                // attempt pre-creation — finish the attempt terminally and restore the
                // item so a later tick can retry cleanly.
                let _ = self
                    .mission_repo
                    .finish_mission_attempt(
                        &attempt_id,
                        opensui_missions::AttemptStatus::Failed,
                        Some(json!({"summary": "target path lock acquisition failed"})),
                        now,
                    )
                    .await;
                let _ = self
                    .mission_repo
                    .update_mission_item_status(&item.id, MissionItemStatus::Ready, now)
                    .await;
                // P2-6: redact lock acquisition errors before they enter logs/events.
                let safe = self.redaction().redact_text(&err.to_string());
                dispatch_errors.push(json!({"item_key": item.item_key, "error": safe}));
                continue;
            }

            let req = DelegateTaskRequest {
                client_request_id: Some(request_id.clone()),
                title: item.title.clone(),
                task: format!(
                    "Mission item `{}`.\n\nObjective:\n{}\n\nAcceptance criteria:\n- {}\n\nTarget paths: {}",
                    item.item_key,
                    mission.goal_prompt,
                    item.acceptance_criteria.join("\n- "),
                    item.target_paths.join(", ")
                ),
                role: DelegationRole::Implementation,
                target: None,
                isolation: if item.target_paths.is_empty() { IsolationMode::Shared } else { IsolationMode::Worktree },
                base_ref: None,
                target_paths: item.target_paths.clone(),
                verify_command: item.input.get("verify_command").and_then(Value::as_str).map(str::to_string),
                max_retries: mission.policy.get("budgets").and_then(|v| v.get("max_retries_per_item")).and_then(Value::as_u64).unwrap_or(3) as u32,
                requested_access_policy: None,
                output_schema: Some(opensui_missions::default_worker_output_schema()),
                mode: DelegationMode::Async,
            };
            match self.spawn_delegated_task(&parent_thread_id, req).await {
                Ok(task) => {
                    // Re-link the pre-created attempt to the real task id. On ANY
                    // persistence error here the child is cancelled and everything
                    // compensated — a running child never outlives its bookkeeping.
                    if let Err(err) = sqlx::query(
                        "UPDATE mission_attempts SET delegated_task_id = ? WHERE id = ?",
                    )
                    .bind(&task.id)
                    .bind(&attempt_id)
                    .execute(self.db().pool())
                    .await
                    {
                        let safe = self.redaction().redact_text(&err.to_string());
                        let _ = self.cancel_delegated_task_cascade(&task.id, Some("mission attempt linkage failed")).await;
                        let _ = self.mission_repo.release_locks_for_attempt(&attempt_id, now).await;
                        let _ = self.mission_repo
                            .update_mission_item_status(&item.id, MissionItemStatus::Ready, now)
                            .await;
                        dispatch_errors.push(json!({"item_key": item.item_key, "error": safe}));
                        continue;
                    }
                    // P1-3 R3c: a fast child may have ALREADY reconciled this item to a
                    // terminal state before the post-spawn bookkeeping lands. The guarded
                    // transition can never overwrite DONE/FAILED/CANCELLED back to
                    // DELEGATED; the same guard covers the assigned-thread backfill.
                    self.mission_repo
                        .update_mission_item_status_if_not_terminal(&item.id, MissionItemStatus::Delegated, now)
                        .await?;
                    sqlx::query("UPDATE mission_items SET assigned_thread_id = ?, updated_at = ? WHERE id = ? AND status NOT IN ('DONE', 'FAILED', 'CANCELLED', 'BLOCKED_NEEDS_HUMAN')")
                        .bind(&task.child_thread_id)
                        .bind(now.to_rfc3339())
                        .bind(&item.id)
                        .execute(self.db().pool())
                        .await?;
                    self.mission_repo.record_mission_event(
                        mission_id,
                        Some(&item.id),
                        "mission.item_delegated",
                        json!({"attempt_id": attempt_id, "delegated_task_id": task.id, "child_thread_id": task.child_thread_id}),
                        "system",
                        now,
                    ).await?;
                    dispatched.push(json!({"item_key": item.item_key, "attempt_id": attempt_id, "delegated_task_id": task.id}));
                }
                Err(err) => {
                    // P1-4 compensation: the item was atomically claimed, durable locks
                    // acquired, and the attempt pre-created before the spawn failed —
                    // unwind ALL THREE so nothing is stuck DELEGATED with locks held and
                    // no underlying work running.
                    let _ = self
                        .mission_repo
                        .finish_mission_attempt(
                            &attempt_id,
                            opensui_missions::AttemptStatus::Failed,
                            Some(json!({"summary": "spawn failed before child start"})),
                            now,
                        )
                        .await;
                    let _ = self
                        .mission_repo
                        .release_locks_for_attempt(&attempt_id, now)
                        .await;
                    let _ = self
                        .mission_repo
                        .update_mission_item_status(&item.id, MissionItemStatus::Ready, now)
                        .await;
                    dispatch_errors.push(json!({"item_key": item.item_key, "error": self.redaction().redact_text(&err.to_string())}));
                }
            }
        }

        // Stuck detection is deterministic and deduped by stable fingerprint.
        let refreshed_items = self.mission_repo.list_mission_items(mission_id).await?;
        let ready_waiting = compute_ready_items(&refreshed_items, &capacity).len() as u32;
        let mut telemetry = ExecutionTelemetry::at(now);
        telemetry.ready_items_waiting = ready_waiting;
        telemetry.target_paths = refreshed_items
            .iter()
            .flat_map(|item| item.target_paths.clone())
            .collect();
        telemetry.expect_heartbeat = active_attempts > 0;
        let assessment = StuckDetector::assess(&telemetry);
        let mut signal_count = 0usize;
        for signal in assessment.signals {
            let fingerprint = signal.fingerprint.clone().unwrap_or_else(|| {
                format!(
                    "{}:{}:{}",
                    mission_id,
                    signal.kind.as_str(),
                    signal.severity.as_str()
                )
            });
            let exists: Option<String> = sqlx::query_scalar(
                "SELECT id FROM stuck_signals WHERE fingerprint = ? AND status = 'OPEN' LIMIT 1",
            )
            .bind(&fingerprint)
            .fetch_optional(self.db().pool())
            .await?;
            if exists.is_none() {
                self.mission_repo
                    .record_stuck_signal(
                        None,
                        mission.orchestrator_thread_id.as_deref(),
                        None,
                        &signal,
                    )
                    .await?;
                signal_count += 1;
            }
        }
        if signal_count > 0 {
            let agent_id = mission.owner_agent_id.clone();
            let item = self.db().create_attention_item(
                &agent_id,
                mission.orchestrator_thread_id.as_deref(),
                None,
                AttentionKind::BuildBlocker,
                &format!("Mission may be stuck: {}", mission.name),
                "The deterministic stuck detector found repeated or blocked execution evidence. Inspect the mission DAG and delegated workers.",
                &["Inspect mission".into(), "Pause mission".into(), "Take over".into()],
            ).await?;
            self.broadcast_ws(WsServerEvent::AttentionRaised { item: item.clone() });
            self.queue_attention_notifications(&item).await;
        }

        let refreshed = self.mission_repo.get_mission(mission_id).await?;
        self.broadcast_ws(WsServerEvent::MissionUpdated {
            mission: serde_json::to_value(&refreshed)?,
        });
        Ok(json!({
            "mission_id": mission_id,
            "watcher": watcher,
            "ready_count": ready_waiting,
            "dispatched": dispatched,
            "dispatch_errors": dispatch_errors,
            "stuck_signals_recorded": signal_count,
        }))
    }

    pub async fn create_thread_takeover(
        &self,
        thread_id: &str,
        body: &Value,
    ) -> EngineResult<Value> {
        // Fire the operator's cancellation intent before any database or checkpoint work.
        // In-memory SQLite tests and busy production daemons can serialize the metadata
        // read behind a non-yielding provider adapter; cancellation must not wait behind
        // either. Even if takeover creation later fails, cancelling active agent work is
        // the safe fail-closed interpretation of an explicit takeover request.
        let slot = self.turn_slot(thread_id);
        slot.takeover_intent.store(true, std::sync::atomic::Ordering::SeqCst);
        let cancelled = self.cancel_active_turn(thread_id);
        let thread = self.db().get_thread(thread_id).await?;
        let now = Utc::now();
        let mut machine = TakeoverLeaseStateMachine::new(thread_id, now);
        machine
            .request_takeover(
                body.get("mission_item_id")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                now,
            )
            .map_err(EngineError::Mission)?;
        let workdir = thread
            .worktree_path
            .as_deref()
            .or(thread.repo_path.as_deref())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let before = if workdir.join(".git").exists() {
            CheckpointManager::capture(&workdir, thread_id, Utc::now().timestamp_micros())
                .await
                .map(|c| c.git_ref)
                .unwrap_or_else(|_| format!("checkpoint-unavailable:{thread_id}"))
        } else {
            format!("checkpoint-unavailable:{thread_id}")
        };
        machine
            .complete_handoff(before, now)
            .map_err(EngineError::Mission)?;
        let mut takeover = machine
            .takeover
            .clone()
            .ok_or_else(|| EngineError::InvalidState("takeover state missing".into()))?;
        takeover.user_note = body
            .get("user_note")
            .and_then(Value::as_str)
            .map(|v| self.redaction().redact_text(v));
        // P1-11 R3b: fire the cancellation token FIRST and OUTSIDE the commit gate so an
        // in-flight provider turn is interrupted immediately — no waiting for a committing
        // turn to finish. Then insert the takeover record INSIDE the per-thread commit
        // gate: turn commits re-check takeover status under the same gate, so insertion
        // and commit writes are fully linearized and zero post-takeover writes can race.
        {
            let _commit_guard = slot.commit_gate.lock().await;
            self.mission_repo.insert_human_takeover(&takeover).await?;
        }
        // Keep the in-memory intent set for the whole human-control lifetime. It is
        // cleared only when resume reconciliation commits the terminal takeover state.
        self.db()
            .append_event(
                Some(thread_id),
                "takeover.started",
                json!({"takeover_id": takeover.id, "in_flight_turn_cancelled": cancelled}),
            )
            .await?;
        Ok(json!({"takeover": takeover, "lease": machine.lease}))
    }

    pub async fn resume_thread_takeover(
        &self,
        takeover_id: &str,
        body: &Value,
    ) -> EngineResult<Value> {
        let mut stored = self.mission_repo.get_human_takeover(takeover_id).await?;
        if stored.status != TakeoverStatus::HumanControl {
            return Err(EngineError::InvalidState(format!(
                "takeover {takeover_id} cannot resume from {}",
                stored.status.as_str()
            )));
        }
        let thread = self.db().get_thread(&stored.thread_id).await?;
        let now = Utc::now();
        let workdir = thread
            .worktree_path
            .as_deref()
            .or(thread.repo_path.as_deref())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let after = if workdir.join(".git").exists() {
            CheckpointManager::capture(&workdir, &stored.thread_id, Utc::now().timestamp_micros())
                .await
                .map(|c| c.git_ref)
                .unwrap_or_else(|_| format!("checkpoint-unavailable:{}", stored.thread_id))
        } else {
            format!("checkpoint-unavailable:{}", stored.thread_id)
        };
        let note = body
            .get("user_note")
            .and_then(Value::as_str)
            .map(|v| self.redaction().redact_text(v));
        let mut delta = TakeoverDelta {
            files_changed: vec![],
            commands_run: vec![],
            browser_state_changes: vec![],
            user_note: note.clone().or(Some(
                "Human takeover completed; no detailed diff was supplied.".into(),
            )),
            before_checkpoint_ref: stored.before_checkpoint_ref.clone().unwrap_or_default(),
            after_checkpoint_ref: after.clone(),
        };
        if let Some(input) = body.get("takeover_delta") {
            delta = serde_json::from_value(input.clone())?;
            delta.user_note = delta.user_note.map(|v| self.redaction().redact_text(&v));
        }
        let mut machine = TakeoverLeaseStateMachine::new(&stored.thread_id, now);
        machine.lease.owner = opensui_missions::LeaseOwner::Human;
        machine.lease.write_locked = true;
        machine.lease.input_locked = true;
        machine.takeover = Some(stored.clone());
        machine.request_resume(now).map_err(EngineError::Mission)?;
        machine
            .complete_resume(after, delta, note, now)
            .map_err(EngineError::Mission)?;
        stored = machine
            .takeover
            .clone()
            .ok_or_else(|| EngineError::InvalidState("takeover state missing".into()))?;
        if let Some(delta) = &stored.takeover_delta {
            let redacted = self.redaction().redact_json(&serde_json::to_value(delta)?);
            let text = format!(
                "## Human Takeover Delta\n\n```json\n{}\n```\n\nIncorporate these human changes before continuing autonomously.",
                serde_json::to_string_pretty(&redacted)?
            );
            self.db()
                .enqueue_mailbox(
                    &stored.thread_id,
                    Some(&format!("takeover-resume:{}", stored.id)),
                    QueueMode::Queue,
                    false,
                    CreatedBy::System,
                    &text,
                    json!({"takeover_id": stored.id}),
                )
                .await?;
        }
        self.mission_repo.update_human_takeover(&stored).await?;
        if stored.status == TakeoverStatus::Completed {
            self.turn_slot(&stored.thread_id)
                .takeover_intent
                .store(false, std::sync::atomic::Ordering::SeqCst);
        }
        Ok(json!({"takeover": stored, "lease": machine.lease}))
    }

    pub async fn takeover_status(
        &self,
        thread_id: Option<&str>,
        takeover_id: Option<&str>,
    ) -> EngineResult<Value> {
        if let Some(id) = takeover_id {
            let takeover = self.mission_repo.get_human_takeover(id).await?;
            return Ok(json!({"takeover": takeover}));
        }
        let rows = if let Some(thread_id) = thread_id {
            sqlx::query(
                "SELECT * FROM human_takeovers WHERE thread_id = ? ORDER BY started_at DESC",
            )
            .bind(thread_id)
            .fetch_all(self.db().pool())
            .await?
        } else {
            sqlx::query("SELECT * FROM human_takeovers ORDER BY started_at DESC LIMIT 100")
                .fetch_all(self.db().pool())
                .await?
        };
        let mut out = Vec::new();
        for row in rows {
            let id: String = row.get("id");
            out.push(self.mission_repo.get_human_takeover(&id).await?);
        }
        Ok(json!({"takeovers": out}))
    }

    pub async fn restore_thread_checkpoint(
        &self,
        thread_id: &str,
        checkpoint_id: &str,
    ) -> EngineResult<Value> {
        let row = sqlx::query("SELECT * FROM turn_checkpoints WHERE id = ? AND thread_id = ?")
            .bind(checkpoint_id)
            .bind(thread_id)
            .fetch_optional(self.db().pool())
            .await?
            .ok_or_else(|| EngineError::InvalidState("checkpoint not found".into()))?;
        let git_ref: Option<String> = row.get("git_checkpoint_ref");
        let git_ref = git_ref
            .filter(|v| !v.trim().is_empty())
            .ok_or_else(|| EngineError::InvalidState("checkpoint has no hidden git ref".into()))?;
        let thread = self.db().get_thread(thread_id).await?;
        let workdir = thread
            .worktree_path
            .as_deref()
            .or(thread.repo_path.as_deref())
            .map(PathBuf::from)
            .ok_or_else(|| {
                EngineError::InvalidState("thread has no repository working directory".into())
            })?;
        if !workdir.join(".git").exists() {
            return Err(EngineError::InvalidState(
                "thread working directory is not a git checkout".into(),
            ));
        }
        let safety = CheckpointManager::capture(&workdir, thread_id, Utc::now().timestamp_micros())
            .await
            .map_err(EngineError::Worktree)?;
        CheckpointManager::rollback_to_ref(&workdir, &git_ref)
            .await
            .map_err(EngineError::Worktree)?;
        self.db().append_event(
            Some(thread_id),
            "checkpoint.restored",
            json!({"checkpoint_id": checkpoint_id, "restored_ref": git_ref, "safety_ref": safety.git_ref}),
        ).await?;
        Ok(
            json!({"restored": true, "checkpoint_id": checkpoint_id, "restored_ref": git_ref, "safety_checkpoint_ref": safety.git_ref}),
        )
    }

    pub async fn cleanup_worktree_api(&self, body: &Value) -> EngineResult<Value> {
        let repo_root = required_string(body, "repo_root")?;
        let worktree_path = required_string(body, "worktree_path")?;
        let branch = body
            .get("branch")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if branch.is_empty() {
            return Err(EngineError::InvalidState("branch is required".into()));
        }
        let base_ref = body
            .get("base_ref")
            .and_then(Value::as_str)
            .unwrap_or("HEAD")
            .to_string();
        let mode = match body
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("checkpoint_if_dirty")
        {
            "refuse_if_dirty" => WorktreeCleanupMode::RefuseIfDirty,
            "force_with_approval"
                if body.get("approved").and_then(Value::as_bool) == Some(true) =>
            {
                WorktreeCleanupMode::ForceWithApproval
            }
            "force_with_approval" => {
                return Err(EngineError::PermissionDenied(
                    "force cleanup requires explicit approved=true".into(),
                ))
            }
            _ => WorktreeCleanupMode::CheckpointIfDirty,
        };
        let handle = WorktreeHandle {
            repo_root: PathBuf::from(repo_root),
            worktree_path: PathBuf::from(worktree_path),
            branch,
            base_ref,
        };
        let outcome = self
            .worktree_manager()
            .cleanup_worktree_safely(&handle, mode)
            .await
            .map_err(EngineError::Worktree)?;
        Ok(json!({
            "removed_worktree": outcome.removed_worktree,
            "branch_deleted": outcome.branch_deleted,
            "branch_retained_reason": outcome.branch_retained_reason,
            "checkpoint": outcome.checkpoint.map(|c| json!({
                "git_ref": c.git_ref,
                "commit_sha": c.commit_sha,
                "tree_sha": c.tree_sha,
                "base_sha": c.base_sha,
            })),
        }))
    }

    pub async fn run_playbook(
        self: &Arc<Self>,
        playbook_id: &str,
        body: &Value,
    ) -> EngineResult<Value> {
        let row = sqlx::query("SELECT * FROM playbook_templates WHERE id = ? OR slug = ? ORDER BY updated_at DESC LIMIT 1")
            .bind(playbook_id)
            .bind(playbook_id)
            .fetch_optional(self.db().pool())
            .await?
            .ok_or_else(|| EngineError::InvalidState("playbook not found".into()))?;
        let markdown: String = row.get("markdown");
        let redaction = self.redaction();
        if body
            .get("inputs")
            .is_some_and(|inputs| opensui_vault::contains_raw_secret_field(inputs, redaction))
            || body
                .get("ir")
                .is_some_and(|ir| opensui_vault::contains_raw_secret_field(ir, redaction))
        {
            return Err(EngineError::InvalidState(
                "invalid playbook run payload: sensitive values must use vault secret references (opensui-secret://... or sec_...), never raw secrets".into(),
            ));
        }
        let resume_run_id = body.get("run_id").and_then(Value::as_str);
        let ir = if resume_run_id.is_some() {
            None
        } else {
            let ir = if let Some(ir_value) = body.get("ir") {
                serde_path_to_error::deserialize::<_, PlaybookIr>(ir_value.clone()).map_err(|error| {
                    let path = error.path().to_string();
                    let path = if path.is_empty() {
                        "ir".to_string()
                    } else {
                        format!("ir.{path}")
                    };
                    EngineError::InvalidState(format!(
                        "invalid playbook IR at `{}`",
                        redaction.redact_text(&path)
                    ))
                })?
            } else {
                PlaybookIr::from_markdown(&markdown).map_err(EngineError::Mission)?
            };
            ir.validate().map_err(EngineError::Mission)?;
            Some(ir)
        };
        // Validate `thread_id` upfront BEFORE creating durable playbook state or running any
        // node so forged/nonexistent IDs (including `"system"`) always fail closed immediately.
        let validated_thread = match body.get("thread_id") {
            None | Some(Value::Null) => None,
            Some(Value::String(tid)) => {
                if tid.trim().is_empty() {
                    return Err(EngineError::InvalidState(
                        "playbook `thread_id` must not be empty".into(),
                    ));
                }
                Some(self.db().get_thread(tid).await?)
            }
            Some(_) => {
                return Err(EngineError::InvalidState(
                    "playbook `thread_id` must be a string".into(),
                ));
            }
        };
        let inputs = body
            .get("inputs")
            .and_then(Value::as_object)
            .map(|obj| {
                obj.iter()
                    .map(|(k, v)| (redaction.redact_text(k), redact_json_value(redaction, v)))
                    .collect::<BTreeMap<_, _>>()
            })
            .unwrap_or_default();
        let now = Utc::now();
        let mut pending_human = Vec::new();
        let mut waiting_resume_note = false;
        let (mut run, initial_steps) = if let Some(run_id) = resume_run_id {
            let mut restored = self.mission_repo.get_playbook_run(run_id).await?;
            // Conservative resume recovery policy: only RUNNING and WAITING_HUMAN runs
            // are resumable. Terminal or otherwise non-resumable runs return a
            // non-echoing conflict and are unchanged. PENDING nodes are emitted
            // normally. READY/RUNNING nodes are uncertain because they may have
            // partially run; they are never re-executed. Each is failed with
            // "interrupted before completion; it may have partially run — check its
            // effects and start a new run", and the run is FAILED with that error. A
            // legacy empty-command verify node instead fails closed with
            // "verification not configured" because there is nothing to execute.
            // WAITING_HUMAN nodes keep waiting; resume does not create another
            // attention item or attempt. Applying a gate's resolution to the run is
            // not implemented yet (pre-existing gap); resume returns such a run
            // unchanged. No downstream steps are emitted for a failed run.
            if !matches!(
                restored.status,
                PlaybookRunStatus::Running | PlaybookRunStatus::WaitingHuman
            ) {
                return Err(EngineError::Conflict(
                    "playbook run is terminal or non-resumable and cannot be resumed".into(),
                ));
            }
            let uncertain_nodes = restored
                .ir
                .nodes
                .keys()
                .filter(|node_id| {
                    matches!(
                        restored.node_states.get(*node_id).map(|state| state.status),
                        Some(PlaybookNodeStatus::Ready | PlaybookNodeStatus::Running)
                    )
                })
                .cloned()
                .collect::<Vec<_>>();
            let interrupted_error = "interrupted before completion; it may have partially run — check its effects and start a new run";
            let failures = uncertain_nodes
                .iter()
                .map(|node_id| {
                    let legacy_empty_verify = matches!(
                        restored.ir.nodes.get(node_id).map(|node| &node.kind),
                        Some(PlaybookNodeKind::ClosedLoopVerify(config))
                            if config.commands.iter().all(|command| command.trim().is_empty())
                    );
                    (
                        node_id.clone(),
                        if legacy_empty_verify {
                            "verification not configured"
                        } else {
                            interrupted_error
                        },
                    )
                })
                .collect::<Vec<_>>();
            if !failures.is_empty() {
                for (node_id, error) in &failures {
                    restored
                        .fail_node_terminal(node_id, *error, now)
                        .map_err(EngineError::Mission)?;
                }
                let run_error = failures[0].1;
                self.mission_repo
                    .update_playbook_run(&restored, Some(run_error))
                    .await?;
                return Err(EngineError::InvalidState(run_error.into()));
            }
            pending_human.extend(
                restored
                    .ir
                    .nodes
                    .keys()
                    .filter(|node_id| {
                        matches!(
                            restored.node_states.get(*node_id).map(|state| state.status),
                            Some(PlaybookNodeStatus::WaitingHuman)
                        )
                    })
                    .cloned(),
            );
            waiting_resume_note = !pending_human.is_empty();
            let has_pending_nodes = restored
                .node_states
                .values()
                .any(|state| state.status == PlaybookNodeStatus::Pending);
            let steps = if has_pending_nodes {
                restored
                    .emit_ready_steps(true, now)
                    .map_err(EngineError::Mission)?
            } else {
                Vec::new()
            };
            (restored, steps)
        } else {
            let mission_id = body
                .get("mission_id")
                .and_then(Value::as_str)
                .map(str::to_string);
            let (run, steps) = PlaybookRun::start(
                ir.expect("new playbook runs require validated IR"),
                inputs,
                now,
            )
            .map_err(EngineError::Mission)?;
            self.mission_repo
                .insert_playbook_run(
                    mission_id.as_deref(),
                    validated_thread.as_ref().map(|t| t.id.as_str()),
                    &run,
                )
                .await?;
            (run, steps)
        };
        let mut executed = Vec::new();
        let mut processed_steps = false;
        let mut steps: VecDeque<_> = initial_steps.into_iter().collect();
        while let Some(step) = steps.pop_front() {
            processed_steps = true;
            run.mark_started(&step.node_id, Utc::now())
                .map_err(EngineError::Mission)?;
            let node = run
                .ir
                .nodes
                .get(&step.node_id)
                .cloned()
                .ok_or_else(|| EngineError::InvalidState("playbook node missing".into()))?;
            match &node.kind {
                PlaybookNodeKind::HumanGate(config) => {
                    let agent = body
                        .get("agent_id")
                        .and_then(Value::as_str)
                        .or_else(|| validated_thread.as_ref().map(|t| t.agent_id.as_str()))
                        .unwrap_or("system");
                    let item = self
                        .db()
                        .create_attention_item(
                            agent,
                            validated_thread.as_ref().map(|t| t.id.as_str()),
                            None,
                            AttentionKind::DiffApproval,
                            &format!("Playbook gate: {}", node.id),
                            &format!(
                                "Human approval gate `{}` ({}) is waiting.",
                                node.id, config.card
                            ),
                            &["Approve".into(), "Reject".into()],
                        )
                        .await?;
                    self.broadcast_ws(WsServerEvent::AttentionRaised { item: item.clone() });
                    self.queue_attention_notifications(&item).await;
                    pending_human.push(node.id.clone());
                }
                PlaybookNodeKind::ClosedLoopVerify(config) => {
                    let workdir = body
                        .get("repo_path")
                        .and_then(Value::as_str)
                        .map(PathBuf::from)
                        .unwrap_or_else(|| PathBuf::from("."));
                    let (scope_thread_id, scope_agent_id) = if let Some(thread) = &validated_thread
                    {
                        (thread.id.clone(), thread.agent_id.clone())
                    } else {
                        ("operator-global".to_string(), "system".to_string())
                    };
                    let mut secret_env = BTreeMap::new();
                    for (k, v) in run
                        .inputs
                        .iter()
                        .chain(step.inputs.iter().map(|(k, pv)| (k, &pv.value)))
                    {
                        if let Some(secret_id) = v.as_str().and_then(opensui_vault::vault_secret_ref_id)
                        {
                            if !secret_id.is_empty() {
                                let resolved = self
                                    .vault()
                                    .resolve_secret_by_id_for_scope(
                                        secret_id,
                                        &scope_thread_id,
                                        &scope_agent_id,
                                    )
                                    .map_err(EngineError::Vault)?;
                                secret_env.insert(
                                    crate::orchestrator::secret_env_var_name(k),
                                    resolved,
                                );
                            }
                        }
                    }
                    let commands: Vec<&String> = config
                        .commands
                        .iter()
                        .filter(|command| !command.trim().is_empty())
                        .collect();
                    if commands.is_empty() {
                        run.fail_node_terminal(
                            &step.node_id,
                            "verification not configured",
                            Utc::now(),
                        )
                        .map_err(EngineError::Mission)?;
                        self.mission_repo
                            .update_playbook_run(&run, Some("verification not configured"))
                            .await?;
                        return Err(EngineError::InvalidState(
                            "verification not configured".into(),
                        ));
                    }
                    let mut all = true;
                    let mut summaries = Vec::new();
                    for command in commands {
                        let outcome = crate::verifier::ClosedLoopVerifier::run_with_env(
                            &workdir,
                            command,
                            opensui_protocol::SandboxTier::Tier0LocalTrusted,
                            self.redaction(),
                            4000,
                            &secret_env,
                        )
                        .await?;
                        if let Some(evidence) = &outcome.evidence {
                            let _ = crate::verifier::ClosedLoopVerifier::persist_evidence(
                                self.db().pool(),
                                evidence,
                                validated_thread.as_ref().map(|t| t.id.as_str()),
                            )
                            .await;
                        }
                        all &= outcome.passed;
                        summaries.push(format!("{}:{}", outcome.command, outcome.exit_code));
                    }
                    if !all {
                        run.fail_node(&step.node_id, summaries.join("; "), Utc::now())
                            .map_err(EngineError::Mission)?;
                        self.mission_repo
                            .update_playbook_run(&run, Some("verification failed"))
                            .await?;
                        return Err(EngineError::InvalidState(format!(
                            "playbook verification failed: {}",
                            summaries.join("; ")
                        )));
                    }
                    let output_value = json!({
                        "passed": true,
                        "summary": summaries.join("; "),
                        "verification_configured": true,
                    });
                    let outputs = port_outputs(&node, output_value);
                    steps.extend(
                        run.complete_node(&step.node_id, outputs, Utc::now())
                            .map_err(EngineError::Mission)?,
                    );
                    executed.push(node.id.clone());
                }
                PlaybookNodeKind::DelegatedAgents(_) => {
                    if let Some(thread) = &validated_thread {
                        let req = DelegateTaskRequest {
                            client_request_id: Some(step.step_key.clone()),
                            title: format!("Playbook {}", node.id),
                            task: format!(
                                "Execute playbook node {} with inputs {}",
                                node.id,
                                serde_json::to_string(&step.inputs)?
                            ),
                            role: DelegationRole::General,
                            target: None,
                            isolation: IsolationMode::Shared,
                            base_ref: None,
                            target_paths: vec![],
                            verify_command: None,
                            max_retries: node.retry.max_attempts,
                            requested_access_policy: None,
                            output_schema: None,
                            mode: DelegationMode::Async,
                        };
                        let task = self.spawn_delegated_task(&thread.id, req).await?;
                        let outputs = port_outputs(&node, json!({"delegated_task_id": task.id}));
                        steps.extend(
                            run.complete_node(&step.node_id, outputs, Utc::now())
                                .map_err(EngineError::Mission)?,
                        );
                    } else {
                        let outputs = port_outputs(&node, json!({"planned": true}));
                        steps.extend(
                            run.complete_node(&step.node_id, outputs, Utc::now())
                                .map_err(EngineError::Mission)?,
                        );
                    }
                    executed.push(node.id.clone());
                }
                _ => {
                    let outputs = port_outputs(
                        &node,
                        json!({"completed": true, "node_kind": step.node_kind}),
                    );
                    steps.extend(
                        run.complete_node(&step.node_id, outputs, Utc::now())
                            .map_err(EngineError::Mission)?,
                    );
                    executed.push(node.id.clone());
                }
            }
            self.mission_repo.update_playbook_run(&run, None).await?;
        }
        if processed_steps {
            self.mission_repo.update_playbook_run(&run, None).await?;
        }
        let mut response = json!({
            "run_id": run.id,
            "status": run.status.as_str(),
            "executed_nodes": executed,
            "waiting_human_nodes": pending_human,
            "outputs": run.outputs,
            "checkpoint": run.checkpoint(Utc::now()).map_err(EngineError::Mission)?,
        });
        if waiting_resume_note {
            response["note"] = json!(WAITING_HUMAN_RESUME_NOTE);
        }
        Ok(response)
    }
}

fn port_outputs(
    node: &opensui_missions::PlaybookNode,
    value: Value,
) -> BTreeMap<String, opensui_missions::PortValue> {
    node.output_ports
        .iter()
        .map(|port| {
            (
                port.name.clone(),
                opensui_missions::PortValue {
                    port_type: port.port_type,
                    value: value.clone(),
                },
            )
        })
        .collect()
}

fn required_string<'a>(body: &'a Value, key: &str) -> EngineResult<&'a str> {
    body.get(key)
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| EngineError::InvalidState(format!("{key} is required")))
}


fn redact_json_value(redaction: &opensui_vault::RedactionRegistry, value: &Value) -> Value {
    match value {
        Value::String(text) => Value::String(redaction.redact_text(text)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| redact_json_value(redaction, item))
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (redaction.redact_text(k), redact_json_value(redaction, v)))
                .collect(),
        ),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opensui_acp::{MockProviderAdapter, ProviderRegistry};
    use opensui_db::Database;
    use opensui_protocol::{
        AccessPolicy, BusyMessageMode, CreateAgentRequest, ExecutionRole, IsolationMode,
        RelationshipToParent, RuntimeInstructionsProfile, SuiDropletConfig,
    };
    use opensui_vault::RedactionRegistry;

    #[test]
    fn redact_json_value_redacts_secret_shaped_object_keys() {
        let redaction = RedactionRegistry::new();
        let key = "\x78oxb-123456789012-123456789012-abcdefghijklmn";
        let redacted = redact_json_value(&redaction, &json!({ key: { "nested": "ok" } }));
        let object = redacted.as_object().unwrap();
        assert!(!object.contains_key(key));
        assert!(object.contains_key("[REDACTED_SECRET]"));
    }

    /// P1 R3d regression: duplicate FAILED reconciliation after the retry increment must
    /// NEVER overwrite the READY item back to FAILED. First racer at retry_count = 2
    /// (max_retries = 3) transitions the item to READY and increments the counter to 3;
    /// a duplicate terminal racer recomputing against the incremented count would derive
    /// FAILED — the guarded repair must leave READY untouched.
    #[tokio::test]
    async fn duplicate_failed_reconciliation_preserves_ready_retry_state() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        for args in [
            vec!["init"],
            vec!["-c", "user.email=t@t", "-c", "user.name=t", "commit", "--allow-empty", "-m", "init"],
        ] {
            let out = std::process::Command::new("git")
                .args(&args)
                .current_dir(&repo)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?} failed");
        }
        let repo_path = repo.to_string_lossy().to_string();

        let providers = ProviderRegistry::new();
        providers.register(Arc::new(MockProviderAdapter::echo("mock")));
        let db = Database::connect_in_memory().await.unwrap();
        let engine = OrchestratorEngine::new(
            db.clone(),
            providers,
            tmp.path().join("worktrees"),
            RedactionRegistry::new(),
            None,
        );

        let agent = engine
            .create_agent(CreateAgentRequest {
                name: "reconcile-test".into(),
                role_title: "Orchestrator".into(),
                execution_role: ExecutionRole::Orchestrator,
                workspace_path: repo_path.clone(),
                standing_instructions: String::new(),
                droplet_config: SuiDropletConfig::default(),
                primary_provider: "mock".into(),
                primary_provider_instance_id: None,
                primary_model: "mock-model".into(),
                reasoning_effort: "high".into(),
                backup_models: vec![],
                delegation_policy: Default::default(),
                access_policy: AccessPolicy::AskFirst,
                busy_message_mode: BusyMessageMode::Queue,
                handoff_token_cap: 8000,
                auto_compact_threshold_pct: 75,
            })
            .await
            .unwrap();
        let parent = engine
            .create_root_thread(&agent.id, "parent", Some(&repo_path))
            .await
            .unwrap();
        let child = engine
            .db()
            .create_thread(
                &agent.id,
                Some(&parent.id),
                RelationshipToParent::Subagent,
                "child",
                RuntimeInstructionsProfile::Worker,
                AccessPolicy::AskFirst,
                "mock",
                "mock-model",
                "high",
                Some(&repo_path),
                None,
                None,
            )
            .await
            .unwrap();
        let task = engine
            .db()
            .create_delegated_task(
                Some("reconcile-dupe-test"),
                &parent.id,
                &child.id,
                opensui_protocol::DelegationRole::Implementation,
                "dupe test",
                "task prompt",
                IsolationMode::Shared,
                &["src/**".to_string()],
                None,
                3,
                None,
                "mock",
                "mock-model",
            )
            .await
            .unwrap();

        // Seed mission + item (DELEGATED, retry_count = 2, max_retries = 3) + WORKING
        // attempt linked to the task.
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO missions (id, kind, name, goal_prompt, owner_agent_id, orchestrator_thread_id, status, config_json, policy_json, target_repos_json, created_at, updated_at) VALUES ('msn_dupe', 'GREENFIELD_BUILD', 'dupe', 'goal', ?, ?, 'ACTIVE', '{}', '{}', '[]', ?, ?)",
        )
        .bind(&agent.id)
        .bind(&parent.id)
        .bind(&now)
        .bind(&now)
        .execute(db.pool())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO mission_items (id, mission_id, item_key, kind, title, status, priority, layer_rank, depends_on_json, input_json, source_paths_json, target_paths_json, acceptance_criteria_json, retry_count, created_at, updated_at) VALUES ('itm_dupe', 'msn_dupe', 'k1', 'FEATURE', 'item', 'DELEGATED', 0, 0, '[]', ?, '[]', '[]', '[]', 2, ?, ?)",
        )
        .bind(r#"{"max_retries":3}"#)
        .bind(&now)
        .bind(&now)
        .execute(db.pool())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO mission_attempts (id, mission_item_id, delegated_task_id, provider, model, role, status, started_at) VALUES ('att_dupe', 'itm_dupe', ?, 'mock', 'mock-model', 'implementation', 'WORKING', ?)",
        )
        .bind(&task.id)
        .bind(&now)
        .execute(db.pool())
        .await
        .unwrap();

        // First reconciliation: retry budget remains (2 < 3) so the item returns to
        // READY and the retry counter increments to 3.
        engine
            .reconcile_mission_for_task(&task.id, opensui_missions::AttemptStatus::Failed, "first failure")
            .await
            .unwrap();
        let (status, retries): (String, i64) =
            sqlx::query_as("SELECT status, retry_count FROM mission_items WHERE id = 'itm_dupe'")
                .fetch_one(db.pool())
                .await
                .unwrap();
        assert_eq!(status, "READY", "first reconcile must retry to READY, got {status}");
        assert_eq!(retries, 3, "retry counter must increment exactly once");

        // Duplicate reconciliation (e.g. cascade cancellation racing the terminal
        // finalizer): the attempt is already terminal. Recomputing against the
        // incremented retry_count would derive FAILED — the guarded repair must NOT
        // overwrite the valid READY state.
        engine
            .reconcile_mission_for_task(&task.id, opensui_missions::AttemptStatus::Failed, "duplicate failure")
            .await
            .unwrap();
        let (status, retries): (String, i64) =
            sqlx::query_as("SELECT status, retry_count FROM mission_items WHERE id = 'itm_dupe'")
                .fetch_one(db.pool())
                .await
                .unwrap();
        assert_eq!(
            status, "READY",
            "duplicate reconciliation overwrote READY with a recomputed outcome: {status}"
        );
        assert_eq!(retries, 3, "duplicate reconciliation double-incremented the retry counter");

        // Terminal-event rows: exactly one, never duplicated by the second racer.
        let events: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM mission_events WHERE mission_item_id = 'itm_dupe' AND event_type = 'mission.attempt_terminal'",
        )
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(events, 1, "duplicate racer emitted a second terminal event");
    }

    /// P1 R3e regression: a late duplicate reconcile for attempt #1 must NEVER overwrite
    /// the DELEGATED state of a newer retry attempt #2 that already claimed the item —
    /// and attempt #2's durable lock must stay ACTIVE while attempt #1's lingering lock
    /// is still released.
    #[tokio::test]
    async fn duplicate_reconcile_never_overwrites_newer_attempts_delegated_state() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        for args in [
            vec!["init"],
            vec!["-c", "user.email=t@t", "-c", "user.name=t", "commit", "--allow-empty", "-m", "init"],
        ] {
            let out = std::process::Command::new("git")
                .args(&args)
                .current_dir(&repo)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?} failed");
        }
        let repo_path = repo.to_string_lossy().to_string();

        let providers = ProviderRegistry::new();
        providers.register(Arc::new(MockProviderAdapter::echo("mock")));
        let db = Database::connect_in_memory().await.unwrap();
        let engine = OrchestratorEngine::new(
            db.clone(),
            providers,
            tmp.path().join("worktrees"),
            RedactionRegistry::new(),
            None,
        );
        let agent = engine
            .create_agent(CreateAgentRequest {
                name: "generation-test".into(),
                role_title: "Orchestrator".into(),
                execution_role: ExecutionRole::Orchestrator,
                workspace_path: repo_path.clone(),
                standing_instructions: String::new(),
                droplet_config: SuiDropletConfig::default(),
                primary_provider: "mock".into(),
                primary_provider_instance_id: None,
                primary_model: "mock-model".into(),
                reasoning_effort: "high".into(),
                backup_models: vec![],
                delegation_policy: Default::default(),
                access_policy: AccessPolicy::AskFirst,
                busy_message_mode: BusyMessageMode::Queue,
                handoff_token_cap: 8000,
                auto_compact_threshold_pct: 75,
            })
            .await
            .unwrap();
        let parent = engine
            .create_root_thread(&agent.id, "parent", Some(&repo_path))
            .await
            .unwrap();
        let make_task = |request_id: &'static str, title: &'static str| {
            let engine = &engine;
            let parent = &parent;
            let agent = &agent;
            let repo_path = repo_path.clone();
            async move {
                let child = engine
                    .db()
                    .create_thread(
                        &agent.id,
                        Some(&parent.id),
                        RelationshipToParent::Subagent,
                        title,
                        RuntimeInstructionsProfile::Worker,
                        AccessPolicy::AskFirst,
                        "mock",
                        "mock-model",
                        "high",
                        Some(&repo_path),
                        None,
                        None,
                    )
                    .await
                    .unwrap();
                engine
                    .db()
                    .create_delegated_task(
                        Some(request_id),
                        &parent.id,
                        &child.id,
                        opensui_protocol::DelegationRole::Implementation,
                        title,
                        "task prompt",
                        IsolationMode::Shared,
                        &["src/**".to_string()],
                        None,
                        3,
                        None,
                        "mock",
                        "mock-model",
                    )
                    .await
                    .unwrap()
            }
        };
        let task1 = make_task("gen-test-1", "attempt one").await;
        let task2 = make_task("gen-test-2", "attempt two").await;

        let t0 = "2026-01-01T00:00:00Z";
        let t1 = "2026-01-01T00:01:00Z";
        let t2 = "2026-01-01T00:02:00Z";
        sqlx::query(
            "INSERT INTO missions (id, kind, name, goal_prompt, owner_agent_id, orchestrator_thread_id, status, config_json, policy_json, target_repos_json, created_at, updated_at) VALUES ('msn_gen', 'GREENFIELD_BUILD', 'gen', 'goal', ?, ?, 'ACTIVE', '{}', '{}', '[]', ?, ?)",
        )
        .bind(&agent.id)
        .bind(&parent.id)
        .bind(t0)
        .bind(t0)
        .execute(db.pool())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO mission_items (id, mission_id, item_key, kind, title, status, priority, layer_rank, depends_on_json, input_json, source_paths_json, target_paths_json, acceptance_criteria_json, retry_count, created_at, updated_at) VALUES ('itm_gen', 'msn_gen', 'k1', 'FEATURE', 'item', 'DELEGATED', 0, 0, '[]', ?, '[]', '[]', '[]', 2, ?, ?)",
        )
        .bind(r#"{"max_retries":3}"#)
        .bind(t0)
        .bind(t0)
        .execute(db.pool())
        .await
        .unwrap();
        // Attempt #1 (WORKING, linked to task1) plus its lingering durable lock.
        sqlx::query(
            "INSERT INTO mission_attempts (id, mission_item_id, delegated_task_id, provider, model, role, status, started_at) VALUES ('att_one', 'itm_gen', ?, 'mock', 'mock-model', 'implementation', 'WORKING', ?)",
        )
        .bind(&task1.id)
        .bind(t1)
        .execute(db.pool())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO target_path_locks (id, repo_url, path_glob, owner_mission_item_id, owner_attempt_id, mode, status, acquired_at) VALUES ('lck_one', ?, 'src/**', 'itm_gen', 'att_one', 'EXCLUSIVE', 'ACTIVE', ?)",
        )
        .bind(&repo_path)
        .bind(t1)
        .execute(db.pool())
        .await
        .unwrap();

        // Attempt #1 fails terminally: item returns to READY (retry budget 2 < 3).
        engine
            .reconcile_mission_for_task(&task1.id, opensui_missions::AttemptStatus::Failed, "attempt one failed")
            .await
            .unwrap();
        let status: String = sqlx::query_scalar("SELECT status FROM mission_items WHERE id = 'itm_gen'")
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(status, "READY", "first failure must retry to READY, got {status}");

        // The retry redispatches: attempt #2 claims the item into DELEGATED with its own
        // durable lock, started strictly after attempt #1.
        sqlx::query("UPDATE mission_items SET status = 'DELEGATED', updated_at = ? WHERE id = 'itm_gen'")
            .bind(t2)
            .execute(db.pool())
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO mission_attempts (id, mission_item_id, delegated_task_id, provider, model, role, status, started_at) VALUES ('att_two', 'itm_gen', ?, 'mock', 'mock-model', 'implementation', 'WORKING', ?)",
        )
        .bind(&task2.id)
        .bind(t2)
        .execute(db.pool())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO target_path_locks (id, repo_url, path_glob, owner_mission_item_id, owner_attempt_id, mode, status, acquired_at) VALUES ('lck_two', ?, 'src/**', 'itm_gen', 'att_two', 'EXCLUSIVE', 'ACTIVE', ?)",
        )
        .bind(&repo_path)
        .bind(t2)
        .execute(db.pool())
        .await
        .unwrap();

        // The LATE duplicate reconcile for attempt #1 arrives (e.g. cascade cancellation
        // racing the original finalizer). It must not overwrite attempt #2's claim.
        engine
            .reconcile_mission_for_task(&task1.id, opensui_missions::AttemptStatus::Failed, "late duplicate failure")
            .await
            .unwrap();
        let status: String = sqlx::query_scalar("SELECT status FROM mission_items WHERE id = 'itm_gen'")
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(
            status, "DELEGATED",
            "late duplicate reconcile overwrote the newer attempt's DELEGATED state: {status}"
        );
        let lock_two: String = sqlx::query_scalar("SELECT status FROM target_path_locks WHERE id = 'lck_two'")
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(lock_two, "ACTIVE", "attempt #2's durable lock was disturbed: {lock_two}");
        let lock_one: String = sqlx::query_scalar("SELECT status FROM target_path_locks WHERE id = 'lck_one'")
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(
            lock_one, "RELEASED",
            "attempt #1's lingering lock must still be released idempotently: {lock_one}"
        );
    }
}
