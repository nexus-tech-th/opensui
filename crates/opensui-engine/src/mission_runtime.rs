use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};

use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use opensui_missions::{
    compute_ready_items,
    drivers::greenfield::{GreenfieldMilestoneSpec, GreenfieldSliceSpec},
    CrossPlatformParityDriver, ExecutionTelemetry, GreenfieldBuildDriver, LockMode, Mission,
    MissionAttempt, MissionItemStatus, MissionKind, MissionPlan, MissionPlanStatus, MissionStatus,
    ParityLayer, ParityModuleSpec, PlannedMissionItem, PlaybookInvocationContext, PlaybookIr,
    PlaybookNodeKind, PlaybookNodeStatus, PlaybookRun, PlaybookRunStatus, PlaybookStepIntent,
    PortValue, ProviderCapacitySnapshot, StructuredMissionPlan, StuckDetector, TakeoverDelta,
    TakeoverLeaseStateMachine, TakeoverStatus, ZeroLlmGitWatcher,
};
use opensui_protocol::{
    AttentionItem, AttentionKind, CreatedBy, DelegateTaskRequest, DelegationMode, DelegationRole,
    IsolationMode, QueueMode, Thread, WsServerEvent,
};
use opensui_worktree::{CheckpointManager, WorktreeCleanupMode, WorktreeHandle};
use serde_json::{json, Value};
use sqlx::Row;

use crate::error::{EngineError, EngineResult};
use crate::orchestrator::OrchestratorEngine;

/// Fully validated preparation for a delegated-agents playbook node: validation
/// and worktree preparation only, no writes. The child thread, the delegated
/// task, and its START_TURN intent are inserted inside the same fenced
/// transaction that records the node result, so a crash or lease loss anywhere
/// in between leaves nothing runnable. The child then runs strictly via the
/// outbox after that commit.
pub(crate) struct DelegatedNodeSpawn {
    pub parent_thread_id: String,
    pub child_thread_id: String,
    pub request: DelegateTaskRequest,
    pub repo_key: String,
    pub lock_holder: String,
    pub normalized_lock_paths: Vec<String>,
    /// RAII owner of the temporary target-path hold: armed from acquisition until the
    /// post-commit rekey, so a dropped or panicking driver future can never leak it.
    pub lock_guard: Option<crate::orchestrator::PathLockGuard>,
}

const WAITING_HUMAN_RESUME_NOTE: &str = "WAITING_HUMAN gates are bound to exactly one durable attention item; resume reconciles an existing resolution at most once and leaves unresolved gates waiting.";

struct PlaybookStepClaim {
    claimed: bool,
    token: String,
    run: PlaybookRun,
}

pub(crate) struct PlaybookStepExecution {
    pub run: PlaybookRun,
    pub executed: Vec<String>,
}

enum PlaybookStepOutcome {
    Completed {
        outputs: BTreeMap<String, PortValue>,
    },
    Failed {
        error: String,
        terminal: bool,
    },
}

struct PlaybookStepCommit {
    run: PlaybookRun,
    next_steps: Vec<PlaybookStepIntent>,
    created_attention_items: Vec<AttentionItem>,
    already_applied: bool,
    run_terminal: bool,
    /// Present when this commit atomically published a delegated child: the caller
    /// must run the shared post-commit spawn actions (projections, lineage, lock
    /// rekeying, broadcast) exactly as canonical spawning does.
    spawned_delegation: Option<crate::orchestrator::DelegationSpawnTxOutcome>,
}

fn playbook_step_attempt(step: &PlaybookStepIntent) -> EngineResult<u32> {
    step.step_key
        .rsplit(':')
        .next()
        .and_then(|attempt| attempt.parse::<u32>().ok())
        .filter(|attempt| *attempt > 0)
        .ok_or_else(|| {
            EngineError::InvalidState(format!(
                "playbook step key {} does not encode a positive attempt",
                step.step_key
            ))
        })
}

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
        MissionKind::RecursiveSelfImprovement => Ok(StructuredMissionPlan {
            plan_version: version,
            objective: mission.goal_prompt.clone(),
            non_goals: vec![
                "Never modify pinned evaluator paths or frozen TCB crates.".into(),
                "Never self-report metric scores outside the Rust control plane.".into(),
            ],
            assumptions: vec![],
            open_questions: vec![],
            milestones: vec![],
            items: vec![PlannedMissionItem {
                item_key: "rsi:evolution-loop".to_string(),
                title: format!("RSI Evolution Loop: {}", mission.name),
                kind: opensui_missions::MissionItemKind::Milestone,
                status: MissionItemStatus::Ready,
                priority: 100,
                layer_rank: 0,
                depends_on: vec![],
                source_paths: vec![],
                target_paths: vec![],
                acceptance_criteria: vec![
                    "Pinned evaluator hashes remain intact before and after each trial.".into(),
                    "Hard invariants pass before any score can be kept.".into(),
                    "Lessons distilled to .opensui/wiki/experiments/.".into(),
                ],
                verification_requirements: vec!["rsi_pinned_evaluator".into()],
                estimated_complexity: None,
                implementation_hints_from_index: vec![],
                input: json!({"rsi_loop": true}),
            }],
            dependencies: vec![],
            global_verification: Some("rsi_tcb_locked".into()),
            risks: vec![],
            rollback_strategy: Some(
                "discard non-kept candidate worktrees; promote only verified KEPT winners".into(),
            ),
        }),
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
        let task_request_id: Option<String> =
            sqlx::query_scalar("SELECT client_request_id FROM delegated_tasks WHERE id = ?")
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
            let request_id = format!(
                "mission:{}:{}:{}",
                mission.id,
                item.item_key,
                item.retry_count + 1
            );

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
                let _ = self
                    .mission_repo
                    .release_locks_for_attempt(&attempt_id, now)
                    .await;
                let _ = self
                    .mission_repo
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
                target_environment_id: None,
                remote_repo_path: None,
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
                        let _ = self
                            .cancel_delegated_task_cascade(
                                &task.id,
                                Some("mission attempt linkage failed"),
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
                        dispatch_errors.push(json!({"item_key": item.item_key, "error": safe}));
                        continue;
                    }
                    // P1-3 R3c: a fast child may have ALREADY reconciled this item to a
                    // terminal state before the post-spawn bookkeeping lands. The guarded
                    // transition can never overwrite DONE/FAILED/CANCELLED back to
                    // DELEGATED; the same guard covers the assigned-thread backfill.
                    self.mission_repo
                        .update_mission_item_status_if_not_terminal(
                            &item.id,
                            MissionItemStatus::Delegated,
                            now,
                        )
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
        slot.takeover_intent
            .store(true, std::sync::atomic::Ordering::SeqCst);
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
                serde_path_to_error::deserialize::<_, PlaybookIr>(ir_value.clone()).map_err(
                    |error| {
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
                    },
                )?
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
        let validated_agent_id = match body.get("agent_id") {
            None | Some(Value::Null) => None,
            Some(Value::String(agent_id)) => {
                if agent_id.trim().is_empty() {
                    return Err(EngineError::InvalidState(
                        "playbook `agent_id` must not be empty".into(),
                    ));
                }
                Some(self.db().get_agent(agent_id).await?.id)
            }
            Some(_) => {
                return Err(EngineError::InvalidState(
                    "playbook `agent_id` must be a string".into(),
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
        let (run, _initial_steps) = if let Some(run_id) = resume_run_id {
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
                let run_error = failures[0].1;
                let mut tx = self.db().pool().begin_with("BEGIN IMMEDIATE").await?;
                let mut durable = self
                    .mission_repo
                    .get_playbook_run_in_tx(&mut tx, &restored.id)
                    .await?;
                let mut failed_any = false;
                if matches!(
                    durable.status,
                    PlaybookRunStatus::Running | PlaybookRunStatus::WaitingHuman
                ) {
                    for (node_id, error) in &failures {
                        // The candidate list was captured before this write transaction.
                        // Re-filter on the durable row so a continuation that committed
                        // meanwhile is never downgraded from COMPLETED to FAILED.
                        let still_uncertain =
                            durable.node_states.get(node_id).is_some_and(|state| {
                                matches!(
                                    state.status,
                                    PlaybookNodeStatus::Ready | PlaybookNodeStatus::Running
                                )
                            });
                        if still_uncertain {
                            durable
                                .fail_node_terminal(node_id, *error, now)
                                .map_err(EngineError::Mission)?;
                            failed_any = true;
                        }
                    }
                    if failed_any {
                        let version = self
                            .mission_repo
                            .update_playbook_run_if_not_terminal_in_tx(
                                &mut tx,
                                &durable,
                                Some(run_error),
                            )
                            .await
                            .map_err(EngineError::Mission)?;
                        durable.checkpoint_version = version;
                    }
                }
                tx.commit().await?;
                if failed_any {
                    return Err(EngineError::InvalidState(run_error.into()));
                }
                restored = self.mission_repo.get_playbook_run(&restored.id).await?;
            }
            let waiting_nodes = restored
                .ir
                .nodes
                .keys()
                .filter(|node_id| {
                    matches!(
                        restored.node_states.get(*node_id).map(|state| state.status),
                        Some(PlaybookNodeStatus::WaitingHuman)
                    )
                })
                .cloned()
                .collect::<Vec<_>>();
            let mut applied_or_closed = false;
            for node_id in &waiting_nodes {
                let Some(node) = restored.ir.nodes.get(node_id) else {
                    continue;
                };
                let PlaybookNodeKind::HumanGate(config) = &node.kind else {
                    continue;
                };
                let (agent_id, scope_thread_id) = self
                    .playbook_gate_scope(
                        validated_agent_id.as_deref(),
                        validated_thread.as_ref(),
                        &restored.id,
                    )
                    .await?;
                let ensured = self
                    .ensure_playbook_gate_instance(
                        &restored,
                        node,
                        config,
                        &agent_id,
                        scope_thread_id.as_deref(),
                    )
                    .await?;
                let outcome = self.reconcile_playbook_gate(&ensured.gate.id).await?;
                applied_or_closed |= outcome.applied || outcome.closed;
            }
            if applied_or_closed {
                restored = self.mission_repo.get_playbook_run(&restored.id).await?;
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
                let (emitted_run, steps, created_items) = self
                    .emit_playbook_ready_steps_atomically(
                        &restored.id,
                        validated_thread.as_ref(),
                        validated_agent_id.as_deref(),
                    )
                    .await?;
                restored = emitted_run;
                for item in created_items {
                    self.broadcast_ws(WsServerEvent::AttentionRaised { item: item.clone() });
                    self.queue_attention_notifications(&item).await;
                }
                steps
            } else {
                Vec::new()
            };
            (restored, steps)
        } else {
            let mission_id = body
                .get("mission_id")
                .and_then(Value::as_str)
                .map(str::to_string);
            let playbook_ir = ir.expect("new playbook runs require validated IR");
            let has_verification = playbook_ir
                .nodes
                .values()
                .any(|node| matches!(node.kind, PlaybookNodeKind::ClosedLoopVerify(_)));
            if has_verification
                && body
                    .get("repo_path")
                    .and_then(Value::as_str)
                    .filter(|value| !value.trim().is_empty())
                    .is_none()
            {
                return Err(EngineError::InvalidState(
                    "playbook verification requires an explicit repo_path; refusing the daemon working directory".into(),
                ));
            }
            let (run, steps) =
                PlaybookRun::start(playbook_ir, inputs, now).map_err(EngineError::Mission)?;
            let has_human_gates = run
                .ir
                .nodes
                .values()
                .any(|node| matches!(node.kind, PlaybookNodeKind::HumanGate(_)));
            let initial_scope = if has_human_gates {
                if let Some(agent_id) = validated_agent_id.as_deref() {
                    Some((
                        agent_id.to_string(),
                        validated_thread.as_ref().map(|thread| thread.id.clone()),
                    ))
                } else if let Some(thread) = validated_thread.as_ref() {
                    Some((thread.agent_id.clone(), Some(thread.id.clone())))
                } else {
                    let agents = self.db().list_agents().await?;
                    if agents.len() == 1 {
                        Some((agents[0].id.clone(), None))
                    } else {
                        return Err(EngineError::InvalidState(
                            "playbook human gate requires an agent_id or thread_id when no single agent owns the run".into(),
                        ));
                    }
                }
            } else {
                None
            };
            let invocation_context = PlaybookInvocationContext {
                repo_path: absolute_repo_path(body.get("repo_path").and_then(Value::as_str))?,
                thread_id: initial_scope
                    .as_ref()
                    .and_then(|(_, thread_id)| thread_id.clone())
                    .or_else(|| validated_thread.as_ref().map(|thread| thread.id.clone())),
                agent_id: initial_scope
                    .as_ref()
                    .map(|(agent_id, _)| agent_id.clone())
                    .or_else(|| validated_agent_id.clone()),
            };
            let mut tx = self.db().pool().begin_with("BEGIN IMMEDIATE").await?;
            self.mission_repo
                .insert_playbook_run_in_tx(
                    &mut tx,
                    mission_id.as_deref(),
                    validated_thread.as_ref().map(|t| t.id.as_str()),
                    &run,
                    Some(&invocation_context),
                )
                .await
                .map_err(EngineError::Mission)?;
            let mut executable_steps = Vec::new();
            let mut created_items = Vec::new();
            for step in steps {
                let node = run.ir.nodes.get(&step.node_id).ok_or_else(|| {
                    EngineError::InvalidState("playbook initial node missing".into())
                })?;
                if let PlaybookNodeKind::HumanGate(config) = &node.kind {
                    let (agent_id, thread_id) = initial_scope.as_ref().ok_or_else(|| {
                        EngineError::InvalidState(
                            "playbook human gate requires a validated agent or thread scope".into(),
                        )
                    })?;
                    let ensured = self
                        .bind_playbook_gate_in_tx(
                            &mut tx,
                            &run,
                            node,
                            config,
                            agent_id,
                            thread_id.as_deref(),
                            playbook_step_attempt(&step)?,
                            &step.step_key,
                            false,
                        )
                        .await?;
                    if ensured.created {
                        created_items.push(ensured.item);
                    }
                    if !pending_human.contains(&node.id) {
                        pending_human.push(node.id.clone());
                    }
                } else {
                    executable_steps.push(step);
                }
            }
            tx.commit().await?;
            for item in created_items {
                self.broadcast_ws(WsServerEvent::AttentionRaised { item: item.clone() });
                self.queue_attention_notifications(&item).await;
            }
            (run, executable_steps)
        };
        // The initial invocation is the run's first driver: lease the single
        // PLAYBOOK_ADVANCE row as already-RUNNING before driving the same loop inline,
        // so gate approvals or retry timers during execution coalesce into this row
        // instead of starting a concurrent writer. `INSERT OR IGNORE` plus ownership
        // verification makes the practically impossible approval-before-lease race
        // honest: if another owner won, execution is already theirs and we report
        // current durable state instead of double-driving.
        let leased_effect: Option<opensui_protocol::OutboxEffect> = {
            let now = Utc::now().to_rfc3339();
            let row_id = format!("obx_{}", uuid::Uuid::new_v4().simple());
            sqlx::query(
                r#"
                INSERT OR IGNORE INTO outbox_effects (
                    id, kind, payload_json, status, attempts, run_after, created_at, updated_at, idempotency_key
                ) VALUES (?, 'PLAYBOOK_ADVANCE', ?, 'RUNNING', 1, ?, ?, ?, ?)
                "#,
            )
            .bind(&row_id)
            .bind(json!({ "run_id": run.id }).to_string())
            .bind(&now)
            .bind(&now)
            .bind(&now)
            .bind(format!("playbook-advance:{}:initial", run.id))
            .execute(self.db().pool())
            .await?;
            sqlx::query_as::<_, (String,)>(
                "SELECT id FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status='RUNNING' AND json_extract(payload_json,'$.run_id') = ?",
            )
            .bind(&run.id)
            .fetch_optional(self.db().pool())
            .await?
            .and_then(|(id,)| {
                (id == row_id).then(|| opensui_protocol::OutboxEffect {
                    id,
                    kind: opensui_protocol::OutboxKind::PlaybookAdvance,
                    payload: json!({ "run_id": run.id }),
                    status: "RUNNING".to_string(),
                    attempts: 1,
                    run_after: Utc::now(),
                    created_at: Utc::now(),
                    updated_at: Utc::now(),
                    idempotency_key: None,
                    last_error: None,
                })
            })
        };
        let completed_before: std::collections::BTreeSet<String> = run
            .node_states
            .iter()
            .filter(|(_, state)| state.status == PlaybookNodeStatus::Completed)
            .map(|(node_id, _)| node_id.clone())
            .collect();
        if let Some(effect) = leased_effect {
            self.run_playbook_advance_effect(&effect).await?;
        }
        let run = self.mission_repo.get_playbook_run(&run.id).await?;
        let mut waiting_human_nodes: Vec<String> = run
            .node_states
            .iter()
            .filter(|(_, state)| state.status == PlaybookNodeStatus::WaitingHuman)
            .map(|(node_id, _)| node_id.clone())
            .collect();
        for node_id in pending_human {
            if !waiting_human_nodes.contains(&node_id) {
                waiting_human_nodes.push(node_id);
            }
        }
        let executed_nodes: Vec<String> = run
            .node_states
            .iter()
            .filter(|(_, state)| state.status == PlaybookNodeStatus::Completed)
            .map(|(node_id, _)| node_id.clone())
            .filter(|node_id| !completed_before.contains(node_id))
            .collect();
        let execution = PlaybookStepExecution {
            run: run.clone(),
            executed: executed_nodes,
        };
        let run = execution.run;
        let mut response = json!({
            "run_id": run.id,
            "status": run.status.as_str(),
            "executed_nodes": execution.executed,
            "waiting_human_nodes": waiting_human_nodes,
            "outputs": run.outputs,
            "checkpoint": run.checkpoint(Utc::now()).map_err(EngineError::Mission)?,
        });
        if waiting_resume_note {
            response["note"] = json!(WAITING_HUMAN_RESUME_NOTE);
        }
        Ok(response)
    }

    /// Persist newly emitted READY/WAITING_HUMAN transitions and bind any new human
    /// gates in the same write transaction. Returning steps before this commit would
    /// let execution observe work whose state transition was not durable yet.
    async fn emit_playbook_ready_steps_atomically(
        &self,
        run_id: &str,
        validated_thread: Option<&Thread>,
        validated_agent_id: Option<&str>,
    ) -> EngineResult<(PlaybookRun, Vec<PlaybookStepIntent>, Vec<AttentionItem>)> {
        let probe = self.mission_repo.get_playbook_run(run_id).await?;
        let gate_scope = if probe
            .ir
            .nodes
            .values()
            .any(|node| matches!(node.kind, PlaybookNodeKind::HumanGate(_)))
        {
            Some(
                self.playbook_gate_scope(validated_agent_id, validated_thread, run_id)
                    .await?,
            )
        } else {
            None
        };
        let now = Utc::now();
        let mut tx = self.db().pool().begin_with("BEGIN IMMEDIATE").await?;
        let mut run = self
            .mission_repo
            .get_playbook_run_in_tx(&mut tx, run_id)
            .await?;
        let steps = run
            .emit_ready_steps(true, now)
            .map_err(EngineError::Mission)?;
        if steps.is_empty() {
            tx.commit().await?;
            return Ok((run, steps, Vec::new()));
        }
        let version = self
            .mission_repo
            .update_playbook_run_if_not_terminal_in_tx(&mut tx, &run, None)
            .await
            .map_err(EngineError::Mission)?;
        run.checkpoint_version = version;
        let mut created_items = Vec::new();
        for step in &steps {
            let node =
                run.ir.nodes.get(&step.node_id).ok_or_else(|| {
                    EngineError::InvalidState("playbook emitted node missing".into())
                })?;
            let PlaybookNodeKind::HumanGate(config) = &node.kind else {
                continue;
            };
            let (agent_id, thread_id) = gate_scope.as_ref().ok_or_else(|| {
                EngineError::InvalidState(
                    "playbook human gate requires a validated agent or thread scope".into(),
                )
            })?;
            let ensured = self
                .bind_playbook_gate_in_tx(
                    &mut tx,
                    &run,
                    node,
                    config,
                    agent_id,
                    thread_id.as_deref(),
                    playbook_step_attempt(step)?,
                    &step.step_key,
                    false,
                )
                .await?;
            if ensured.created {
                created_items.push(ensured.item);
            }
        }
        tx.commit().await?;
        Ok((run, steps, created_items))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn execute_playbook_steps_fenced(
        self: &Arc<Self>,
        mut run: PlaybookRun,
        initial_steps: Vec<PlaybookStepIntent>,
        body: &Value,
        validated_thread: Option<&Thread>,
        validated_agent_id: Option<&str>,
        claimant: &str,
        lease_lost: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
        outbox_effect: &opensui_protocol::OutboxEffect,
    ) -> EngineResult<PlaybookStepExecution> {
        let mut pending_human = Vec::new();
        let mut executed = Vec::new();
        let mut steps: VecDeque<_> = initial_steps.into_iter().collect();
        let gate_scope = if run
            .ir
            .nodes
            .values()
            .any(|node| matches!(node.kind, PlaybookNodeKind::HumanGate(_)))
        {
            Some(
                self.playbook_gate_scope(validated_agent_id, validated_thread, &run.id)
                    .await?,
            )
        } else {
            None
        };
        while let Some(step) = steps.pop_front() {
            let node = run
                .ir
                .nodes
                .get(&step.node_id)
                .cloned()
                .ok_or_else(|| EngineError::InvalidState("playbook node missing".into()))?;

            if let PlaybookNodeKind::HumanGate(_) = &node.kind {
                // The driver never mutates gate state itself: new gates are bound
                // atomically in the emit/commit transactions, and legacy repair belongs
                // exclusively to the independent reconciler, which is not exposed to
                // this delivery's lease. The driver only waits.
                if !pending_human.contains(&node.id) {
                    pending_human.push(node.id.clone());
                }
                continue;
            }

            if lease_lost
                .as_ref()
                .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::SeqCst))
            {
                // Fencing loss means another owner holds the driver row: stop before
                // any further side effect rather than executing work we cannot settle.
                // This is a quiet driver-abort, never an execution error — the
                // synchronous initial invocation must report durable state, not fail.
                return Err(EngineError::DriverLeaseLost);
            }
            // Durable exactly-once claim: the node becomes RUNNING with a unique claim
            // token before any subprocess/network side effect. A concurrent continuation
            // that loses this transaction never executes the command. The transaction is
            // committed before the side effect begins, so no lock or DB transaction is
            // held across subprocess I/O.
            let claim = self
                .claim_playbook_step(&step, claimant, outbox_effect)
                .await?;
            if matches!(
                claim.run.status,
                PlaybookRunStatus::Completed
                    | PlaybookRunStatus::Failed
                    | PlaybookRunStatus::Cancelled
            ) {
                run = claim.run;
                break;
            }
            if !claim.claimed {
                run = claim.run;
                continue;
            }
            let claim_token = claim.token;
            // Cancellation-safe registration: if this delivery is cancelled, panics or
            // is dropped before the commit, the token leaves the live registry here, so
            // a later driver can prove the claim dead instead of stranding the run.
            struct ClaimGuard {
                registry: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
                token: String,
            }
            impl Drop for ClaimGuard {
                fn drop(&mut self) {
                    if let Ok(mut registry) = self.registry.lock() {
                        registry.remove(&self.token);
                    }
                }
            }
            let _claim_guard = ClaimGuard {
                registry: self.live_claim_tokens.clone(),
                token: claim_token.clone(),
            };

            let mut step_evidence: Vec<(opensui_verify::VerificationEvidence, Option<String>)> =
                Vec::new();
            let mut delegated_spawn_plan: Option<DelegatedNodeSpawn> = None;
            let outcome_result: EngineResult<(PlaybookStepOutcome, bool, Option<EngineError>)> = async {
            let mut outcome_success = false;
            let mut step_error = None;
            let outcome = match &node.kind {
                PlaybookNodeKind::ClosedLoopVerify(config) => {
                    let workdir = body
                        .get("repo_path")
                        .and_then(Value::as_str)
                        .map(PathBuf::from)
                        .unwrap_or_else(|| PathBuf::from("."));
                    let (scope_thread_id, scope_agent_id) = if let Some(thread) = validated_thread {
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
                        if let Some(secret_id) =
                            v.as_str().and_then(opensui_vault::vault_secret_ref_id)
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
                                secret_env
                                    .insert(crate::orchestrator::secret_env_var_name(k), resolved);
                            }
                        }
                    }
                    let commands: Vec<&String> = config
                        .commands
                        .iter()
                        .filter(|command| !command.trim().is_empty())
                        .collect();
                    if commands.is_empty() {
                        let error = "verification not configured".to_string();
                        step_error = Some(EngineError::InvalidState(error.clone()));
                        PlaybookStepOutcome::Failed {
                            error,
                            terminal: true,
                        }
                    } else {
                        let mut all = true;
                        let mut summaries = Vec::new();
                        for command in commands {
                            // Lease loss is a driver-abort, never a step outcome: the
                            // exact-claim read is deterministic (no heartbeat-timing
                            // dependence) and the shared flag covers the cancel path.
                            // Nothing is committed here; the newer owner or recovery
                            // classifies the interrupted node.
                            let lease_flag_lost = lease_lost
                                .as_ref()
                                .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::SeqCst));
                            let claim_held: bool = sqlx::query_scalar(
                                "SELECT EXISTS(SELECT 1 FROM outbox_effects WHERE id=? AND status='RUNNING' AND attempts=?)",
                            )
                            .bind(&outbox_effect.id)
                            .bind(outbox_effect.attempts as i64)
                            .fetch_one(self.db().pool())
                            .await?;
                            if lease_flag_lost || !claim_held {
                                return Err(EngineError::DriverLeaseLost);
                            }
                            let outcome = crate::verifier::ClosedLoopVerifier::run_with_env(
                                &workdir,
                                command,
                                opensui_protocol::SandboxTier::Tier0LocalTrusted,
                                self.redaction(),
                                4000,
                                &secret_env,
                            )
                            .await?;
                            if let Some(evidence) = outcome.evidence.clone() {
                                // Evidence is collected in memory and written inside the
                                // same fenced transaction as the node result: no evidence
                                // row is ever committed without its node result.
                                let evidence_thread = validated_thread.map(|t| t.id.clone());
                                step_evidence.push((evidence, evidence_thread));
                            }
                            all &= outcome.passed;
                            summaries.push(format!("{}:{}", outcome.command, outcome.exit_code));
                        }
                        if !all {
                            let summary = summaries.join("; ");
                            step_error = Some(EngineError::InvalidState(format!(
                                "playbook verification failed: {summary}"
                            )));
                            PlaybookStepOutcome::Failed {
                                error: summary,
                                terminal: false,
                            }
                        } else {
                            outcome_success = true;
                            let output_value = json!({
                                "passed": true,
                                "summary": summaries.join("; "),
                                "verification_configured": true,
                            });
                            PlaybookStepOutcome::Completed {
                                outputs: port_outputs(&node, output_value),
                            }
                        }
                    }
                }
                PlaybookNodeKind::DelegatedAgents(_) => {
                    if let Some(thread) = validated_thread {
                        // Validation and preparation only — no writes here. The child
                        // thread, the delegated task, and its START_TURN intent are
                        // inserted inside the same fenced transaction that records the
                        // node result, so a crash or lease loss anywhere in between
                        // leaves nothing runnable; the child then runs strictly via
                        // the outbox after that commit.
                        let agent = self.db().get_agent(&thread.agent_id).await?;
                        let active = self
                            .db()
                            .count_active_child_delegations(&thread.id)
                            .await?;
                        if active >= agent.delegation_policy.max_concurrent_children {
                            return Err(EngineError::ConcurrencyLimit(format!(
                                "thread {} already has {} active delegated children",
                                thread.id, active
                            )));
                        }
                        let attempt = playbook_step_attempt(&step)?;
                        let already_applied = self
                            .mission_repo
                            .get_playbook_run(&step.run_id)
                            .await?
                            .node_states
                            .get(&step.node_id)
                            .is_some_and(|state| {
                                state.attempts == attempt
                                    && matches!(
                                        state.status,
                                        PlaybookNodeStatus::Completed | PlaybookNodeStatus::Failed
                                    )
                            });
                        let child_thread_id = format!("thr_{}", uuid::Uuid::new_v4().simple());
                        let request = DelegateTaskRequest {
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
                            target_environment_id: None,
                            remote_repo_path: None,
                        };
                        // Target-path locks mirror canonical spawning: empty scopes
                        // normalize to the repo-wide `.` lock. The temporary hold is
                        // re-keyed to the durable task id in the post-commit actions;
                        // on any abort before commit it is released so nothing leaks.
                        let repo_key = thread
                            .repo_path
                            .clone()
                            .unwrap_or_else(|| agent.workspace_path.clone());
                        let normalized_lock_paths =
                            opensui_missions::driver::normalize_target_lock_paths(&request.target_paths);
                        let mut same_step_lock_conflict = None;
                        if !already_applied {
                            let lock_holder = format!(
                                "tmp:{}:{}",
                                step.step_key,
                                uuid::Uuid::new_v4().simple()
                            );
                            match self.path_locks().acquire(
                                &repo_key,
                                &lock_holder,
                                &normalized_lock_paths,
                            ) {
                                Ok(()) => {
                                    let lock_guard = crate::orchestrator::PathLockGuard::arm(
                                        self.path_locks().clone(),
                                        repo_key.clone(),
                                        lock_holder.clone(),
                                    );
                                    delegated_spawn_plan = Some(DelegatedNodeSpawn {
                                        parent_thread_id: thread.id.clone(),
                                        child_thread_id,
                                        request,
                                        repo_key,
                                        lock_holder,
                                        normalized_lock_paths,
                                        lock_guard: Some(lock_guard),
                                    });
                                }
                                Err(conflict)
                                    if is_same_step_temporary_lock_holder(
                                        &conflict.holder_id,
                                        &step.step_key,
                                    ) =>
                                {
                                    // A predecessor attempt of THIS SAME logical step can still be
                                    // unwinding its temporary hold. That is a transient handoff, not
                                    // overlapping independent work: use the bounded playbook retry
                                    // policy instead of terminal-failing the run. A different holder
                                    // keeps the honest conflict failure below.
                                    same_step_lock_conflict = Some(conflict);
                                }
                                Err(conflict) => return Err(conflict.into()),
                            }
                        }
                        if let Some(conflict) = same_step_lock_conflict {
                            let error = conflict.to_string();
                            step_error = Some(EngineError::LockConflict(conflict));
                            PlaybookStepOutcome::Failed {
                                error,
                                terminal: false,
                            }
                        } else {
                            outcome_success = true;
                            PlaybookStepOutcome::Completed {
                                outputs: port_outputs(&node, json!({"delegated_task_planned": true})),
                            }
                        }
                    } else {
                        outcome_success = true;
                        PlaybookStepOutcome::Completed {
                            outputs: port_outputs(&node, json!({"planned": true})),
                        }
                    }
                }
                _ => {
                    outcome_success = true;
                    PlaybookStepOutcome::Completed {
                        outputs: port_outputs(
                            &node,
                            json!({"completed": true, "node_kind": step.node_kind}),
                        ),
                    }
                }
            };
            Ok((outcome, outcome_success, step_error))
            }
            .await;
            let (outcome, outcome_success, step_error) = match outcome_result {
                Ok(values) => values,
                Err(error) => {
                    // Lease loss is a driver-abort, not a step outcome: stop immediately
                    // without committing any run or node state. The newer owner or
                    // recovery classifies the interrupted node honestly.
                    if matches!(error, EngineError::DriverLeaseLost) {
                        return Err(error);
                    }
                    // Every other post-claim setup/execution error crosses the same
                    // settlement boundary. The side effect may not have started or may
                    // have partially run; either way the durable node must not be
                    // stranded RUNNING.
                    let reason = error.to_string();
                    (
                        PlaybookStepOutcome::Failed {
                            error: reason,
                            terminal: true,
                        },
                        false,
                        Some(error),
                    )
                }
            };

            #[cfg(feature = "test-hooks")]
            if matches!(node.kind, PlaybookNodeKind::DelegatedAgents(_)) {
                if let Some(hook) = self.playbook_step_commit_test_hook(&step.run_id) {
                    hook.wait_turn().await;
                }
            }
            // Canonical spawn ordering: when this step publishes a delegated child, the
            // child slot's delegated_driver mutex is held across the fenced commit and
            // the entire post-commit setup (projections, lineage, rekey, broadcast).
            // drive_delegated_child takes the same mutex, so no worker can start the
            // child — even though its runnable START_TURN is committed — until setup is
            // complete. Lock order: this mutex is always taken BEFORE the path-lock
            // registry, matching both canonical spawning and drive_delegated_child, so
            // no inversion exists. Nothing here awaits child progress while holding it.
            // The guard is RAII: every error path and driver drop releases it.
            let setup_slot;
            let setup_guard = if outcome_success {
                if let Some(spawn) = delegated_spawn_plan.as_ref() {
                    setup_slot = self.turn_slot(&spawn.child_thread_id);
                    Some(setup_slot.delegated_driver.lock().await)
                } else {
                    None
                }
            } else {
                None
            };
            let commit = match self
                .commit_playbook_step_result(
                    &step,
                    &claim_token,
                    outcome,
                    gate_scope.as_ref(),
                    outbox_effect,
                    &step_evidence,
                    if outcome_success {
                        delegated_spawn_plan.as_ref()
                    } else {
                        None
                    },
                )
                .await
            {
                Ok(commit) => commit,
                Err(error) => {
                    return Err(error);
                }
            };
            // Test hook: deterministic pause in the post-commit window (never installed
            // in production). The pause happens while the setup mutex is held, so a test
            // can prove the committed child cannot run until setup completes.
            #[cfg(feature = "test-hooks")]
            if commit.spawned_delegation.is_some() {
                if let Some(hook) = self.playbook_setup_test_hook(&step.run_id) {
                    hook.entered.notify_one();
                    hook.release.notified().await;
                }
            }
            // Post-commit delegated-spawn actions, mirroring canonical spawning: the
            // waiting projections, teammate lineage propagation, path-lock rekeying,
            // and the DelegationUpdated broadcast. The delegation.created event and the
            // delegate.create audit record were written inside the fenced commit
            // transaction itself, so they exist exactly once iff the node committed.
            // The waiting projection remains post-commit by design: if it is lost to a
            // crash here, the child still completes and its terminal wake rewrites the
            // parent state — the canonical recovery semantics.
            let temp_lock_guard = delegated_spawn_plan
                .as_mut()
                .and_then(|sp| sp.lock_guard.take());
            if let Some(outcome) = &commit.spawned_delegation {
                if let Some(spawn) = delegated_spawn_plan.as_ref() {
                    if let Err(error) = self
                        .finalize_delegation_spawn_projections(
                            outcome,
                            &spawn.request,
                            outcome.child_ceiling,
                            None,
                            false,
                        )
                        .await
                    {
                        tracing::warn!(
                            run_id = %step.run_id,
                            error = %self.redaction().redact_text(&error.to_string()),
                            "playbook delegated waiting projection incomplete; the child terminal wake rewrites the parent state"
                        );
                    }
                    // Teammate lineage propagation (in-memory anti-loop causation).
                    let parent_lineage = {
                        self.active_teammate_context
                            .lock()
                            .expect("teammate context lock")
                            .get(&outcome.parent_thread_id)
                            .cloned()
                    };
                    if let Some(lineage) = parent_lineage {
                        self.active_teammate_context
                            .lock()
                            .expect("teammate context lock")
                            .insert(outcome.child_thread_id.clone(), lineage);
                    }
                    // Re-key the target-path lock from the temporary holder to the durable
                    // task id atomically; the outbox-driven child's terminal finalizer owns
                    // release. The RAII guard stays armed unless ownership transfers.
                    #[cfg(feature = "test-hooks")]
                    let rekey_hook = spawn
                        .request
                        .client_request_id
                        .as_deref()
                        .and_then(|request_id| self.delegated_spawn_rekey_test_hook(request_id));
                    #[cfg(feature = "test-hooks")]
                    if let Some(hook) = &rekey_hook {
                        hook.entered.notify_one();
                        hook.release.notified().await;
                    }
                    match self.path_locks().rekey(
                        &spawn.repo_key,
                        &spawn.lock_holder,
                        &outcome.task.id,
                        &spawn.normalized_lock_paths,
                    ) {
                        Ok(()) => {
                            if let Some(guard) = temp_lock_guard {
                                guard.disarm();
                            }
                            #[cfg(feature = "test-hooks")]
                            if let Some(hook) = &rekey_hook {
                                hook.finished.notify_one();
                            }
                        }
                        Err(error) => {
                            tracing::warn!(
                                run_id = %step.run_id,
                                error = %self.redaction().redact_text(&error.to_string()),
                                "playbook delegated path-lock rekey failed; continuing without the lock"
                            );
                        }
                    }
                    self.broadcast_ws(WsServerEvent::DelegationUpdated {
                        task: outcome.task.clone(),
                    });
                }
            }
            drop(setup_guard);
            #[cfg(feature = "test-hooks")]
            if commit.spawned_delegation.is_some() {
                if let Some(hook) = self.playbook_setup_test_hook(&step.run_id) {
                    hook.finished.notify_one();
                }
            }
            run = commit.run;
            for item in commit.created_attention_items {
                self.broadcast_ws(WsServerEvent::AttentionRaised { item: item.clone() });
                self.queue_attention_notifications(&item).await;
            }
            steps.extend(commit.next_steps);
            if !commit.already_applied && outcome_success {
                executed.push(node.id.clone());
            }
            // Never return a delivery error after the result was durably committed:
            // the outbox effect must settle DONE. The honest failure is already visible
            // in the node state, the run error, and (for retryable failures) a durable
            // retry effect with its policy backoff.
            let _ = step_error;
            if commit.run_terminal {
                break;
            }
        }
        let _ = pending_human;
        Ok(PlaybookStepExecution { run, executed })
    }

    /// Claim one emitted node attempt in a short immediate transaction. The claim is
    /// deliberately only a state transition: the claimant performs subprocess or network
    /// work after this transaction commits, and completion later must present the same
    /// claim token. RUNNING nodes without this token are crash-uncertain and are failed
    /// closed by resume rather than silently re-run.
    async fn claim_playbook_step(
        &self,
        step: &PlaybookStepIntent,
        claimant: &str,
        outbox_effect: &opensui_protocol::OutboxEffect,
    ) -> EngineResult<PlaybookStepClaim> {
        let attempt = playbook_step_attempt(step)?;
        let now = Utc::now();
        let mut tx = self.db().pool().begin_with("BEGIN IMMEDIATE").await?;
        // The exact outbox claim is verified inside the same immediate transaction
        // before the run is even loaded: if the driver row was reaped and reclaimed
        // after the deciding scan committed, the stale delivery must not write the
        // READY -> RUNNING transition or its claim token. Rollback is implicit.
        let claim_held: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM outbox_effects WHERE id=? AND status='RUNNING' AND attempts=?)",
        )
        .bind(&outbox_effect.id)
        .bind(outbox_effect.attempts as i64)
        .fetch_one(&mut *tx)
        .await?;
        if !claim_held {
            return Err(EngineError::DriverLeaseLost);
        }
        let mut run = self
            .mission_repo
            .get_playbook_run_in_tx(&mut tx, &step.run_id)
            .await?;
        if matches!(
            run.status,
            PlaybookRunStatus::Completed | PlaybookRunStatus::Failed | PlaybookRunStatus::Cancelled
        ) {
            tx.commit().await?;
            return Ok(PlaybookStepClaim {
                claimed: false,
                token: String::new(),
                run,
            });
        }
        let state = run.node_states.get(&step.node_id).ok_or_else(|| {
            EngineError::InvalidState(format!("playbook node state {} is missing", step.node_id))
        })?;
        let already_finished = state.attempts == attempt
            && matches!(
                state.status,
                PlaybookNodeStatus::Completed | PlaybookNodeStatus::Failed
            );
        let claimable = state.status == PlaybookNodeStatus::Ready && state.attempts + 1 == attempt;
        if already_finished || !claimable {
            tx.commit().await?;
            return Ok(PlaybookStepClaim {
                claimed: false,
                token: String::new(),
                run,
            });
        }
        run.mark_started(&step.node_id, now)
            .map_err(EngineError::Mission)?;
        let token = format!("pbc:{claimant}:{}", uuid::Uuid::new_v4().simple());
        run.node_states
            .get_mut(&step.node_id)
            .ok_or_else(|| {
                EngineError::InvalidState("playbook node state missing after claim".into())
            })?
            .claim_token = Some(token.clone());
        let version = self
            .mission_repo
            .update_playbook_run_if_not_terminal_in_tx(&mut tx, &run, None)
            .await
            .map_err(EngineError::Mission)?;
        run.checkpoint_version = version;
        // Register before committing: a scanner must never observe a committed
        // same-boot claim that is not yet registered as live. An uncommitted claim
        // is invisible to scanners, so a failed commit simply unregisters.
        self.live_claim_tokens
            .lock()
            .expect("claim registry poisoned")
            .insert(token.clone());
        if let Err(err) = tx.commit().await {
            self.live_claim_tokens
                .lock()
                .expect("claim registry poisoned")
                .remove(&token);
            return Err(err.into());
        }
        Ok(PlaybookStepClaim {
            claimed: true,
            token,
            run,
        })
    }

    /// Apply exactly one finished step to the freshest durable checkpoint in a single
    /// write transaction. The side effect has already happened outside every lock and
    /// transaction; this transaction only records its result, derives downstream work,
    /// and binds any newly emitted human gates atomically. Loading inside the write
    /// transaction is the merge: concurrent gate decisions and other node results are
    /// preserved instead of being overwritten by a stale in-memory checkpoint.
    #[allow(clippy::too_many_arguments)]
    async fn commit_playbook_step_result(
        &self,
        step: &PlaybookStepIntent,
        claim_token: &str,
        outcome: PlaybookStepOutcome,
        gate_scope: Option<&(String, Option<String>)>,
        outbox_effect: &opensui_protocol::OutboxEffect,
        evidence: &[(opensui_verify::VerificationEvidence, Option<String>)],
        delegated_spawn: Option<&DelegatedNodeSpawn>,
    ) -> EngineResult<PlaybookStepCommit> {
        let attempt = playbook_step_attempt(step)?;
        let now = Utc::now();
        let mut tx = self.db().pool().begin_with("BEGIN IMMEDIATE").await?;
        // The exact outbox claim is verified in the same transaction before anything
        // can mutate the run: a delivery whose driver row was reaped or reclaimed
        // aborts here without writes, even when its command finished legitimately.
        // The newer owner or crash recovery classifies the interrupted node.
        let claim_held: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM outbox_effects WHERE id=? AND status='RUNNING' AND attempts=?)",
        )
        .bind(&outbox_effect.id)
        .bind(outbox_effect.attempts as i64)
        .fetch_one(&mut *tx)
        .await?;
        if !claim_held {
            return Err(EngineError::DriverLeaseLost);
        }
        let mut run = self
            .mission_repo
            .get_playbook_run_in_tx(&mut tx, &step.run_id)
            .await?;
        if matches!(
            run.status,
            PlaybookRunStatus::Completed | PlaybookRunStatus::Failed | PlaybookRunStatus::Cancelled
        ) {
            tx.commit().await?;
            return Ok(PlaybookStepCommit {
                run,
                next_steps: Vec::new(),
                created_attention_items: Vec::new(),
                already_applied: false,
                run_terminal: true,
                spawned_delegation: None,
            });
        }
        let state = run.node_states.get(&step.node_id).ok_or_else(|| {
            EngineError::InvalidState(format!("playbook node state {} is missing", step.node_id))
        })?;
        if state.attempts == attempt
            && matches!(
                state.status,
                PlaybookNodeStatus::Completed | PlaybookNodeStatus::Failed
            )
        {
            tx.commit().await?;
            return Ok(PlaybookStepCommit {
                run,
                next_steps: Vec::new(),
                created_attention_items: Vec::new(),
                already_applied: true,
                run_terminal: false,
                spawned_delegation: None,
            });
        }
        if state.status != PlaybookNodeStatus::Running
            || state.attempts != attempt
            || state.claim_token.as_deref() != Some(claim_token)
        {
            return Err(EngineError::Conflict(format!(
                "playbook node {} cannot accept a result without its durable execution claim",
                step.node_id
            )));
        }

        // Atomic node side effects: for a delegated-agents node the shared spawn core
        // re-reads the current agent and parent rows, re-validates every ceiling
        // (effective access policy, max concurrent children) inside this transaction,
        // and inserts the child thread, the delegated task and its START_TURN intent —
        // atomically with the node result below. A crash or lease loss at any earlier
        // point therefore leaves nothing runnable, a redelivery after commit
        // short-circuits above, and the child runs strictly via the outbox after this
        // commit. The waiting/event/audit projections, lineage propagation, lock
        // rekeying and broadcasts run as post-commit actions in the driver loop,
        // exactly mirroring canonical spawning.
        let mut spawn_outcome = None;
        if let Some(spawn) = delegated_spawn {
            let outcome = self
                .spawn_delegated_task_writes_in_tx(
                    &mut tx,
                    &spawn.parent_thread_id,
                    &spawn.child_thread_id,
                    &spawn.request,
                    None,
                    None,
                    None,
                )
                .await?;
            if outcome.freshly_published {
                // The delegation.created event and the delegate.create audit record are
                // written inside this same fenced transaction: they exist exactly once
                // if and only if the node result commits, and never without it. Only
                // the waiting-state projection is post-commit (canonical semantics).
                self.db()
                    .append_event_in_transaction(
                        &mut tx,
                        Some(&outcome.parent_thread_id),
                        "delegation.created",
                        json!({
                            "task_id": outcome.task.id,
                            "child_thread_id": outcome.child_thread_id,
                            "provider": outcome.task.provider,
                            "model": outcome.task.model,
                            "isolation": spawn.request.isolation.as_str(),
                            "worktree_path": null,
                        }),
                    )
                    .await?;
                self.audit()
                    .record_in_transaction(
                        &mut tx,
                        "agent",
                        &outcome.agent_id,
                        "delegate.create",
                        Some("delegated_task"),
                        Some(&outcome.task.id),
                        Some(&outcome.parent_thread_id),
                        Some(&outcome.agent_id),
                        json!({
                            "child_thread_id": outcome.child_thread_id,
                            "provider": outcome.task.provider,
                            "model": outcome.task.model,
                            "ceiling": outcome.child_ceiling.as_str(),
                            "target_paths": spawn.request.target_paths,
                        }),
                    )
                    .await?;
                spawn_outcome = Some(outcome);
            }
        }

        // Verification evidence is written in this same transaction, correlated to
        // the run/node/attempt: no evidence row is ever committed without its node
        // result.
        for (ev, ev_thread) in evidence {
            let now_s = Utc::now().to_rfc3339();
            let correlated_summary = format!(
                "[{}/{}#{}] {}",
                step.run_id,
                step.node_id,
                attempt,
                ev.summary()
            );
            sqlx::query(
                r#"INSERT INTO verification_runs (
                    id, thread_id, executor, independence_level, run_kind, status, head_sha,
                    environment_fingerprint, summary, artifact_manifest_hash, started_at, finished_at, created_at
                ) VALUES (?, ?, ?, ?, 'command_suite', ?, ?, ?, ?, ?, ?, ?, ?)"#,
            )
            .bind(ev.verification_run_id())
            .bind(ev_thread.as_deref())
            .bind(ev.executor().as_str())
            .bind(ev.independence_level().as_u8() as i64)
            .bind(if ev.passed() { "PASSED" } else { "FAILED" })
            .bind(ev.repo_sha())
            .bind(ev.environment_fingerprint())
            .bind(&correlated_summary)
            .bind(ev.artifact_manifest_hash())
            .bind(ev.started_at().to_rfc3339())
            .bind(ev.finished_at().to_rfc3339())
            .bind(&now_s)
            .execute(&mut *tx)
            .await?;
        }

        let outcome_at_commit = match &outcome {
            PlaybookStepOutcome::Completed { .. } => None,
            PlaybookStepOutcome::Failed { terminal, .. } => Some(*terminal),
        };
        let (next_steps, error) = match outcome {
            PlaybookStepOutcome::Completed { outputs } => (
                run.complete_node(&step.node_id, outputs, now)
                    .map_err(EngineError::Mission)?,
                None,
            ),
            PlaybookStepOutcome::Failed { error, terminal } => {
                if terminal {
                    run.fail_node_terminal(&step.node_id, error.clone(), now)
                        .map_err(EngineError::Mission)?;
                } else {
                    run.fail_node(&step.node_id, error.clone(), now)
                        .map_err(EngineError::Mission)?;
                }
                (Vec::new(), Some(error))
            }
        };
        // Retryable failure: fail_node re-armed the node as an unstarted READY step.
        // Enqueue exactly one durable retry effect with the policy backoff in the same
        // settlement transaction, so a crash after commit cannot lose the retry.
        let mut retry_enqueued = false;
        if outcome_at_commit == Some(false) {
            let rearmed = run.node_states.get(&step.node_id).is_some_and(|state| {
                state.status == PlaybookNodeStatus::Ready && state.started_at.is_none()
            });
            if rearmed {
                let backoff = run
                    .ir
                    .nodes
                    .get(&step.node_id)
                    .map(|node| node.retry.backoff_seconds.min(86_400))
                    .unwrap_or(0);
                let run_after = now + Duration::seconds(backoff as i64);
                let next_attempt = run
                    .node_states
                    .get(&step.node_id)
                    .map(|state| state.attempts + 1)
                    .unwrap_or(1);
                let _ = next_attempt;
                enqueue_playbook_advance_in_tx(&mut tx, &step.run_id, run_after).await?;
                retry_enqueued = true;
            }
        }
        let _ = retry_enqueued;
        if let Some(state) = run.node_states.get_mut(&step.node_id) {
            state.claim_token = None;
        }
        let new_version = self
            .mission_repo
            .update_playbook_run_if_not_terminal_in_tx(&mut tx, &run, error.as_deref())
            .await
            .map_err(EngineError::Mission)?;
        run.checkpoint_version = new_version;

        let mut created_attention_items = Vec::new();
        for next_step in &next_steps {
            let node = run.ir.nodes.get(&next_step.node_id).ok_or_else(|| {
                EngineError::InvalidState("playbook downstream node missing".into())
            })?;
            let PlaybookNodeKind::HumanGate(config) = &node.kind else {
                continue;
            };
            let (agent_id, thread_id) = gate_scope.ok_or_else(|| {
                EngineError::InvalidState(
                    "playbook human gate requires a validated agent or thread scope".into(),
                )
            })?;
            let ensured = self
                .bind_playbook_gate_in_tx(
                    &mut tx,
                    &run,
                    node,
                    config,
                    agent_id,
                    thread_id.as_deref(),
                    playbook_step_attempt(next_step)?,
                    &next_step.step_key,
                    false,
                )
                .await?;
            if ensured.created {
                created_attention_items.push(ensured.item);
            }
        }
        tx.commit().await?;
        self.live_claim_tokens
            .lock()
            .expect("claim registry poisoned")
            .remove(claim_token);
        let run_terminal = matches!(
            run.status,
            PlaybookRunStatus::Completed | PlaybookRunStatus::Failed | PlaybookRunStatus::Cancelled
        );
        Ok(PlaybookStepCommit {
            run,
            next_steps,
            created_attention_items,
            already_applied: false,
            run_terminal,
            spawned_delegation: spawn_outcome,
        })
    }

    /// The single in-transaction alert-recipient resolver used by every alert path
    /// (full settlement, minimal escalation, crash recovery, malformed context). The
    /// context thread is validated exactly once — a dangling thread becomes NULL and
    /// can never violate the attention-items foreign key — and the ordered chain is:
    /// visible context agent → visible thread agent → oldest visible → archived
    /// context agent → archived thread agent → oldest agent regardless of visibility.
    /// `None` means the agents table is genuinely empty.
    pub(crate) async fn resolve_alert_recipient_in_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        run_id: &str,
    ) -> EngineResult<Option<(String, Option<String>)>> {
        let raw_context: Option<String> =
            sqlx::query_scalar("SELECT invocation_context_json FROM playbook_runs WHERE id = ?")
                .bind(run_id)
                .fetch_optional(&mut **tx)
                .await?
                .flatten();
        let parsed = raw_context
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok());
        let context_agent = parsed
            .as_ref()
            .and_then(|p| p.get("agent_id"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let context_thread = parsed
            .as_ref()
            .and_then(|p| p.get("thread_id"))
            .and_then(Value::as_str)
            .map(str::to_string);
        // Validate the context thread exactly once: dangling becomes NULL.
        let valid_thread: Option<String> =
            match context_thread.as_deref().filter(|v| !v.trim().is_empty()) {
                Some(thread_id) => {
                    let exists: bool =
                        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM threads WHERE id = ?)")
                            .bind(thread_id)
                            .fetch_one(&mut **tx)
                            .await?;
                    if exists {
                        Some(thread_id.to_string())
                    } else {
                        None
                    }
                }
                None => None,
            };
        let thread_agent: Option<String> =
            match context_thread.as_deref().filter(|v| !v.trim().is_empty()) {
                Some(thread_id) => {
                    sqlx::query_scalar("SELECT agent_id FROM threads WHERE id = ?")
                        .bind(thread_id)
                        .fetch_optional(&mut **tx)
                        .await?
                }
                None => None,
            };
        // Visible chain.
        if let Some(agent_id) = context_agent.clone() {
            let is_visible: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM agents WHERE id = ? AND hidden_at IS NULL)",
            )
            .bind(&agent_id)
            .fetch_one(&mut **tx)
            .await?;
            if is_visible {
                return Ok(Some((agent_id, valid_thread)));
            }
        }
        if let Some(agent_id) = thread_agent.clone() {
            let is_visible: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM agents WHERE id = ? AND hidden_at IS NULL)",
            )
            .bind(&agent_id)
            .fetch_one(&mut **tx)
            .await?;
            if is_visible {
                return Ok(Some((agent_id, valid_thread)));
            }
        }
        let oldest_visible: Option<String> = sqlx::query_scalar(
            "SELECT id FROM agents WHERE hidden_at IS NULL ORDER BY created_at ASC LIMIT 1",
        )
        .fetch_optional(&mut **tx)
        .await?;
        if let Some(agent) = oldest_visible {
            return Ok(Some((agent, None)));
        }
        // Archived chain: open attention is listed regardless of agent visibility.
        if let Some(agent_id) = context_agent {
            let exists: bool =
                sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM agents WHERE id = ?)")
                    .bind(&agent_id)
                    .fetch_one(&mut **tx)
                    .await?;
            if exists {
                return Ok(Some((agent_id, valid_thread)));
            }
        }
        if let Some(agent_id) = thread_agent {
            let exists: bool =
                sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM agents WHERE id = ?)")
                    .bind(&agent_id)
                    .fetch_one(&mut **tx)
                    .await?;
            if exists {
                return Ok(Some((agent_id, valid_thread)));
            }
        }
        let oldest_any: Option<String> =
            sqlx::query_scalar("SELECT id FROM agents ORDER BY created_at ASC LIMIT 1")
                .fetch_optional(&mut **tx)
                .await?;
        Ok(oldest_any.map(|agent| (agent, None)))
    }

    /// Transactional dead-claim settlement shared by the driver, boot crash recovery,
    /// and same-boot dead-token detection. Nodes are failed closed on the freshly
    /// loaded run inside the caller's immediate write transaction — the exact token and
    /// attempt recheck is inherent because no live owner can write concurrently — and
    /// exactly one owner-visible attention item per run+node+attempt is created in the
    /// same transaction. A degraded alert with the invocation-context agent is still
    /// raised when full gate-scope resolution fails, so the owner always learns.
    pub(crate) async fn fail_dead_claims_with_alert_in_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        run: &mut PlaybookRun,
        dead: &[(String, u32)],
        now: DateTime<Utc>,
    ) -> EngineResult<Vec<opensui_protocol::AttentionItem>> {
        let error = "interrupted before completion; it may have partially run — check its effects and start a new run";
        self.fail_dead_claims_with_alert_and_reason_in_tx(tx, run, dead, now, error)
            .await
    }

    /// As above, with an explicit honest reason: permanent precondition failures
    /// (malformed/missing invocation context) must not claim the work "may have
    /// partially run" when it provably never started.
    pub(crate) async fn fail_dead_claims_with_alert_and_reason_in_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        run: &mut PlaybookRun,
        dead: &[(String, u32)],
        now: DateTime<Utc>,
        error: &str,
    ) -> EngineResult<Vec<opensui_protocol::AttentionItem>> {
        let mut items = Vec::new();
        // Capture pre-failure status: crash wording is honest only for genuinely
        // interrupted RUNNING claims; after the loop below everything reads FAILED.
        let running_before: std::collections::BTreeSet<String> = dead
            .iter()
            .filter(|(node_id, _)| {
                run.node_states
                    .get(node_id)
                    .is_some_and(|state| state.status == PlaybookNodeStatus::Running)
            })
            .map(|(node_id, _)| node_id.clone())
            .collect();
        for (node_id, _attempt) in dead {
            run.fail_node_terminal(node_id, error, now)
                .map_err(EngineError::Mission)?;
        }
        let version = self
            .mission_repo
            .update_playbook_run_if_not_terminal_in_tx(tx, run, Some(error))
            .await
            .map_err(EngineError::Mission)?;
        run.checkpoint_version = version;
        // Recipient resolution runs entirely on this transaction's connection: the
        // in-memory database allows a single connection, so any pool acquisition here
        // would self-starve and silently lose the alert. Lookup errors propagate as
        // EngineResult, rolling the settlement back so a later recovery retries; only
        // a successfully queried empty agents table takes the zero-agent path. Every
        // candidate is validated against visible agent rows inside the transaction, so
        // a hard-deleted context agent never aborts the fail-closed transition — the
        // chain simply continues: invocation-context agent → context thread's agent →
        // oldest visible agent (the owner-level anchor device pairing uses) → honest
        // zero-agent outcome. Agents are never physically deleted in production code:
        // archiving (`hidden_at`) is the agent lifecycle invariant, which is what keeps
        // owner alerts addressed to them reachable; see repos.rs agent archiving.
        let recipient = self.resolve_alert_recipient_in_tx(tx, &run.id).await?;
        if recipient.is_none() && !dead.is_empty() {
            tracing::warn!(
                run_id = %run.id,
                "dead playbook claim failed closed with no agent to alert: installation has no visible agents"
            );
        }
        for (node_id, attempt) in dead {
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM attention_items WHERE kind = 'BUILD_BLOCKER' AND json_extract(context_json,'$.playbook_run_id') = ? AND json_extract(context_json,'$.node_id') = ? AND json_extract(context_json,'$.attempt') = ?)",
            )
            .bind(&run.id)
            .bind(node_id)
            .bind(*attempt as i64)
            .fetch_one(&mut **tx)
            .await?;
            if exists {
                continue;
            }
            // Exactly one owner-visible alert per dead attempt. Verification-only
            // playbooks legitimately have neither a gate scope nor a context agent;
            // they fall back to the owner-level "system" agent, whose items surface
            // in the Needs You inbox like every other unresolved attention item.
            let Some((agent_id, thread_id)) = recipient.clone() else {
                continue;
            };
            // Honest wording per cause: only genuinely interrupted RUNNING claims say
            // "may have partially run"; unstarted work is stated as never started, and
            // permanent precondition/driver failures say exactly what happened.
            let was_running = running_before.contains(node_id);
            let (cause, title, summary) = if error.contains("invocation context") {
                (
                    "playbook_invocation_context_invalid",
                    format!("Playbook run {} cannot execute", run.id),
                    format!(
                        "Playbook run {} cannot execute `{}` honestly: {error}. The work never started — check the playbook and start a new run.",
                        run.id, node_id
                    ),
                )
            } else if error.contains("exhausted its retry budget") {
                (
                    "playbook_driver_exhausted",
                    format!("Playbook run {} driver exhausted", run.id),
                    format!(
                        "The driver for playbook run {} exhausted its retry budget at `{}` and the run cannot make progress. {} — check its state and start a new run.",
                        run.id,
                        node_id,
                        if was_running {
                            "The interrupted step may have partially run"
                        } else {
                            "The step never started"
                        }
                    ),
                )
            } else if error.contains("legacy run cannot be resumed") {
                (
                    "playbook_legacy_unresumable",
                    format!("Playbook run {} cannot be resumed", run.id),
                    format!(
                        "Playbook run {} is a legacy run without stored invocation context, so `{}` cannot be resumed safely and the gate was never delivered. The work was never continued — start a new run.",
                        run.id, node_id
                    ),
                )
            } else {
                (
                    "playbook_crash_recovery",
                    format!("Playbook run {} crashed", run.id),
                    format!(
                        "The daemon restarted while playbook run {} was executing `{}`. It may have partially run — check its effects and start a new run.",
                        run.id, node_id
                    ),
                )
            };
            let item = self
                .db()
                .create_attention_item_with_context_in_transaction(
                    tx,
                    &agent_id,
                    thread_id.as_deref(),
                    None,
                    opensui_protocol::AttentionKind::BuildBlocker,
                    &title,
                    &summary,
                    &["Acknowledge".into()],
                    Some(json!({
                        "playbook_run_id": run.id,
                        "node_id": node_id,
                        "attempt": attempt,
                        "cause": cause,
                    })),
                )
                .await?;
            items.push(item);
        }
        Ok(items)
    }

    /// Invariant: a PLAYBOOK_ADVANCE row is never FAILED while its run is nonterminal.
    /// Retry exhaustion is a targeted terminal settlement, not a recovery scan: in one
    /// immediate transaction the outbox row is marked FAILED, the run and its
    /// uncertain/unstarted nodes are failed closed with an honest redacted reason, and
    /// the deduplicated owner alert is created. No replacement driver is ever enqueued
    /// for the same failing state. If this transaction fails, the caller leaves the row
    /// retryable — the row must never sit FAILED beside a live run.
    pub async fn settle_exhausted_playbook_advance(
        self: &Arc<Self>,
        effect: &opensui_protocol::OutboxEffect,
    ) -> EngineResult<()> {
        let Some(run_id) = effect.payload["run_id"].as_str().map(str::to_string) else {
            return Err(EngineError::InvalidState(
                "playbook advance effect is missing run_id".into(),
            ));
        };
        let lock = self.playbook_run_lock(&run_id);
        let _guard = lock.lock().await;
        // Fencing recheck after taking the run lock: a live replacement driver owning
        // the run in this boot settles its own state; a stale delivery must not kill it.
        if self
            .driver_ownership
            .lock()
            .expect("driver ownership poisoned")
            .contains(&run_id)
        {
            return Err(EngineError::Conflict(
                "run has a live fenced driver; exhaustion settlement deferred".into(),
            ));
        }
        let now = Utc::now();
        let mut tx = self.db().pool().begin_with("BEGIN IMMEDIATE").await?;
        // Exact-claim verification FIRST, before any run mutation: the row is marked
        // FAILED only when it is still RUNNING at exactly this attempt. A reaped and
        // reclaimed newer attempt (or a lost lease) matches zero rows, the transaction
        // rolls back, and the run is never touched by a stale delivery.
        let claimed = sqlx::query(
            "UPDATE outbox_effects SET status='FAILED', updated_at=? WHERE id=? AND status='RUNNING' AND attempts=?",
        )
        .bind(now.to_rfc3339())
        .bind(&effect.id)
        .bind(effect.attempts as i64)
        .execute(&mut *tx)
        .await?;
        if claimed.rows_affected() != 1 {
            return Err(EngineError::Conflict(
                "playbook advance claim is no longer owned by this delivery; settlement aborted"
                    .into(),
            ));
        }
        let run = self
            .mission_repo
            .get_playbook_run_in_tx(&mut tx, &run_id)
            .await
            .map_err(EngineError::Mission);
        match run {
            Ok(mut run) => {
                if matches!(
                    run.status,
                    PlaybookRunStatus::Completed
                        | PlaybookRunStatus::Failed
                        | PlaybookRunStatus::Cancelled
                ) {
                    tx.commit().await?;
                    return Ok(());
                }
                let reason = format!(
                    "playbook driver for run {run_id} exhausted its retry budget; the run cannot make progress — check its state and start a new run"
                );
                let dead: Vec<(String, u32)> = run
                    .node_states
                    .iter()
                    .filter(|(_, state)| {
                        matches!(
                            state.status,
                            PlaybookNodeStatus::Ready
                                | PlaybookNodeStatus::Running
                                | PlaybookNodeStatus::Pending
                                | PlaybookNodeStatus::WaitingHuman
                        )
                    })
                    .map(|(node_id, state)| (node_id.clone(), state.attempts))
                    .collect();
                let alert_items = self
                    .fail_dead_claims_with_alert_and_reason_in_tx(
                        &mut tx, &mut run, &dead, now, &reason,
                    )
                    .await?;
                tx.commit().await?;
                for item in alert_items {
                    self.broadcast_ws(WsServerEvent::AttentionRaised { item: item.clone() });
                    self.queue_attention_notifications(&item).await;
                }
                Ok(())
            }
            Err(decode_error) => {
                // Minimal escalation: the checkpoint itself is undecodable, so the full
                // settlement can never converge. Do not depend on decoding anything: the
                // claim is already FAILED in this transaction, the run is failed by
                // direct column update with an honest redacted reason, and the alert
                // goes to the fallback recipient with thread NULL. Retrying the full
                // path forever would never produce any owner-visible signal.
                let diagnostic = self.redaction().redact_text(&decode_error.to_string());
                let diagnostic: String = diagnostic.chars().take(120).collect();
                let safe_reason = format!(
                    "playbook driver for run {run_id} exhausted its retry budget and its durable checkpoint cannot be decoded ({diagnostic}); the run cannot make progress — check its state and start a new run"
                );
                let updated = sqlx::query(
                    "UPDATE playbook_runs SET status='FAILED', error=?, updated_at=?, finished_at=COALESCE(finished_at, ?) WHERE id=? AND status NOT IN ('COMPLETED','FAILED','CANCELLED')",
                )
                .bind(&safe_reason)
                .bind(now.to_rfc3339())
                .bind(now.to_rfc3339())
                .bind(&run_id)
                .execute(&mut *tx)
                .await?;
                if updated.rows_affected() == 0 {
                    // Already terminal: row FAILED is honest, nothing more to do.
                    tx.commit().await?;
                    return Ok(());
                }
                // Same agent order as every other alert path via the unified resolver;
                // the minimal path forces thread NULL because the checkpoint (and thus
                // honest thread attribution) is undecodable.
                let recipient = self
                    .resolve_alert_recipient_in_tx(&mut tx, &run_id)
                    .await?
                    .map(|(agent, _thread)| agent);
                let mut items = Vec::new();
                if let Some(agent_id) = recipient {
                    let exists: bool = sqlx::query_scalar(
                        "SELECT EXISTS(SELECT 1 FROM attention_items WHERE kind='BUILD_BLOCKER' AND json_extract(context_json,'$.playbook_run_id') = ? AND json_extract(context_json,'$.cause') = 'playbook_driver_exhausted')",
                    )
                    .bind(&run_id)
                    .fetch_one(&mut *tx)
                    .await?;
                    if !exists {
                        let item = self
                            .db()
                            .create_attention_item_with_context_in_transaction(
                                &mut tx,
                                &agent_id,
                                None,
                                None,
                                opensui_protocol::AttentionKind::BuildBlocker,
                                &format!("Playbook run {} driver exhausted", run_id),
                                &format!(
                                    "The driver for playbook run {} exhausted its retry budget and its durable state cannot be decoded. The run cannot make progress — check its state and start a new run.",
                                    run_id
                                ),
                                &["Acknowledge".into()],
                                Some(json!({
                                    "playbook_run_id": run_id,
                                    "cause": "playbook_driver_exhausted",
                                })),
                            )
                            .await?;
                        items.push(item);
                    }
                } else {
                    tracing::warn!(
                        run_id = %run_id,
                        error = %self.redaction().redact_text(&decode_error.to_string()),
                        "exhausted playbook driver converged with no agent to alert"
                    );
                }
                tx.commit().await?;
                for item in items {
                    self.broadcast_ws(WsServerEvent::AttentionRaised { item: item.clone() });
                    self.queue_attention_notifications(&item).await;
                }
                Ok(())
            }
        }
    }

    /// Unified single-driver loop for a run. Retry and lease timing use wall-clock UTC:
    /// a forward clock jump can make work due early, and a backward jump delays it. Every trigger (gate decision, retry
    /// backoff expiry, legacy repair, timeout, crash recovery) coalesces into the one
    /// active PLAYBOOK_ADVANCE row; this loop re-derives all work from durable run
    /// state, executes due nodes outside every lock and transaction, and repeats until
    /// nothing is runnable. Final settlement is atomic with the deciding scan, so a
    /// trigger racing the last iteration can never be lost.
    pub(crate) async fn run_playbook_advance_effect(
        self: &Arc<Self>,
        effect: &opensui_protocol::OutboxEffect,
    ) -> EngineResult<()> {
        let run_id = effect.payload["run_id"]
            .as_str()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                EngineError::InvalidState("playbook advance effect is missing run_id".into())
            })?
            .to_string();
        // In-process per-run driver ownership: at most one delivery per run may scan
        // or execute work in this boot. A redelivery that cannot acquire ownership —
        // because the first owner is still live — must never execute parallel ready
        // work; it releases its outbox claim to a near-future PENDING row so a later
        // delivery continues once ownership is free. The guard releases ownership
        // even on cancellation or panic, and the registry is separate from every
        // gate/cancellation lock so approvals are never blocked by a running command.
        struct OwnershipGuard {
            registry: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
            run_id: String,
        }
        impl Drop for OwnershipGuard {
            fn drop(&mut self) {
                if let Ok(mut registry) = self.registry.lock() {
                    registry.remove(&self.run_id);
                }
            }
        }
        let acquired = {
            let mut registry = self
                .driver_ownership
                .lock()
                .expect("driver ownership poisoned");
            if registry.contains(&run_id) {
                false
            } else {
                registry.insert(run_id.clone());
                true
            }
        };
        if !acquired {
            sqlx::query(
                "UPDATE outbox_effects SET status='PENDING', run_after=? WHERE id=? AND status='RUNNING' AND attempts=?",
            )
            .bind((Utc::now() + chrono::Duration::seconds(5)).to_rfc3339())
            .bind(&effect.id)
            .bind(effect.attempts as i64)
            .execute(self.db().pool())
            .await?;
            return Ok(());
        }
        let _ownership_guard = OwnershipGuard {
            registry: self.driver_ownership.clone(),
            run_id: run_id.clone(),
        };
        // Heartbeat the outbox lease while long-running commands execute, so the
        // visibility reaper never requeues a live delivery. The guard aborts the
        // heartbeat even when the driver future is cancelled or dropped — a dropped
        // JoinHandle alone never stops a task — and a heartbeat that can no longer
        // write its lease (zero rows affected) flips the shared fencing flag so the
        // driver stops instead of executing side effects it cannot settle.
        struct HeartbeatGuard(tokio::task::JoinHandle<()>);
        impl Drop for HeartbeatGuard {
            fn drop(&mut self) {
                self.0.abort();
            }
        }
        let db = self.db().clone();
        let heartbeat_id = effect.id.clone();
        let heartbeat_attempts = effect.attempts;
        let lease_lost = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let heartbeat_flag = lease_lost.clone();
        let heartbeat = tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(20));
            loop {
                interval.tick().await;
                let written = sqlx::query(
                    "UPDATE outbox_effects SET updated_at = ? WHERE id = ? AND status = 'RUNNING' AND attempts = ?",
                )
                .bind(Utc::now().to_rfc3339())
                .bind(&heartbeat_id)
                .bind(heartbeat_attempts as i64)
                .execute(db.pool())
                .await;
                match written {
                    Ok(result) if result.rows_affected() == 0 => {
                        heartbeat_flag.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                    Err(_) => {
                        heartbeat_flag.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                    _ => {}
                }
            }
        });
        let _heartbeat_guard = HeartbeatGuard(heartbeat);
        // Lease loss anywhere in the driver — the deciding scan, a row settlement, the
        // pre-command fence, or a step commit — is a normal control-flow outcome: the
        // newer generation owns the row and classifies durable state. It is never an
        // error, never a step outcome, and never a settlement failure.
        match self
            .drive_playbook_advance(effect, &run_id, lease_lost)
            .await
        {
            Err(EngineError::DriverLeaseLost) => Ok(()),
            other => other,
        }
    }

    async fn drive_playbook_advance(
        self: &Arc<Self>,
        effect: &opensui_protocol::OutboxEffect,
        run_id: &str,
        lease_lost: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> EngineResult<()> {
        loop {
            if lease_lost.load(std::sync::atomic::Ordering::SeqCst) {
                // Fencing loss: another owner holds the row. Stop without further work.
                return Ok(());
            }
            let lock = self.playbook_run_lock(run_id);
            let guard = lock.lock().await;
            // Decide inside one immediate transaction. When nothing is runnable the
            // settlement write happens in the same transaction as the deciding scan,
            // so a trigger committing either before (visible in the scan) or after
            // (its insert succeeds once this row is DONE) can never be lost.
            let mut tx = self.db().pool().begin_with("BEGIN IMMEDIATE").await?;
            let decision = self
                .decide_playbook_advance_in_tx(&mut tx, effect, run_id)
                .await?;
            match decision {
                AdvanceDecision::Settled => {
                    tx.commit().await?;
                    return Ok(());
                }
                AdvanceDecision::SettledWithAlerts(items) => {
                    tx.commit().await?;
                    for item in items {
                        self.broadcast_ws(WsServerEvent::AttentionRaised { item: item.clone() });
                        self.queue_attention_notifications(&item).await;
                    }
                    return Ok(());
                }
                AdvanceDecision::Execute(execution) => {
                    let AdvanceExecution {
                        run,
                        steps,
                        context,
                    } = *execution;
                    tx.commit().await?;
                    let thread = match context.thread_id.as_deref() {
                        Some(thread_id) => Some(self.db().get_thread(thread_id).await?),
                        None => None,
                    };
                    let body = invocation_body(&context);
                    let claimant = format!("{}:{}", self.boot_id, effect.id);
                    drop(guard);
                    self.execute_playbook_steps_fenced(
                        run,
                        steps,
                        &body,
                        thread.as_ref(),
                        context.agent_id.as_deref(),
                        &claimant,
                        Some(lease_lost.clone()),
                        effect,
                    )
                    .await?;
                }
            }
        }
    }

    async fn decide_playbook_advance_in_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        effect: &opensui_protocol::OutboxEffect,
        run_id: &str,
    ) -> EngineResult<AdvanceDecision> {
        let now = Utc::now();
        // The exact-claim fence is verified before anything in this transaction can
        // mutate the run: a delivery whose lease was reaped and reclaimed aborts here.
        self.assert_exact_advance_claim_in_tx(tx, effect).await?;
        let mut run = self
            .mission_repo
            .get_playbook_run_in_tx(tx, run_id)
            .await
            .map_err(EngineError::Mission)?;
        if matches!(
            run.status,
            PlaybookRunStatus::Completed | PlaybookRunStatus::Failed | PlaybookRunStatus::Cancelled
        ) {
            self.settle_advance_row_in_tx(tx, effect, None).await?;
            return Ok(AdvanceDecision::Settled);
        }
        // A RUNNING claim is provably dead when its boot id is not this process's boot,
        // when it predates boot-scoped tokens, or when it is same-boot but absent from
        // the in-process live-claim registry: cancellation-safe drop guards keep that
        // registry exact, so absence means no commit can ever arrive.
        let boot = self.boot_id.to_string();
        let dead: Vec<(String, u32)> = run
            .node_states
            .iter()
            .filter(|(_, state)| {
                if state.status != PlaybookNodeStatus::Running {
                    return false;
                }
                let token = state.claim_token.as_deref();
                match token.and_then(parse_claim_token) {
                    Some((claim_boot, _)) if claim_boot == boot => !self
                        .live_claim_tokens
                        .lock()
                        .expect("claim registry poisoned")
                        .contains(token.unwrap_or_default()),
                    Some(_) => true,
                    None => true,
                }
            })
            .map(|(node_id, state)| (node_id.clone(), state.attempts))
            .collect();
        if !dead.is_empty() {
            let alert_items = self
                .fail_dead_claims_with_alert_in_tx(tx, &mut run, &dead, now)
                .await?;
            // Terminal failure settles the driver; nothing else is runnable.
            self.settle_advance_row_in_tx(tx, effect, None).await?;
            return Ok(AdvanceDecision::SettledWithAlerts(alert_items));
        }
        // Same-boot RUNNING nodes still present in the live registry are provably owned
        // by a live executor. Never fail them; leave them and reschedule.
        let live_same_boot = run.node_states.values().any(|state| {
            if state.status != PlaybookNodeStatus::Running {
                return false;
            }
            let token = state.claim_token.as_deref();
            token
                .and_then(parse_claim_token)
                .is_some_and(|(claim_boot, _)| claim_boot == boot)
                && self
                    .live_claim_tokens
                    .lock()
                    .expect("claim registry poisoned")
                    .contains(token.unwrap_or_default())
        });
        if live_same_boot {
            // A live same-boot owner is still executing work for this run. Never scan
            // for or execute other ready work concurrently: reschedule and let the
            // owner's own loop (or a later redelivery after it finishes) pick it up.
            self.settle_advance_row_in_tx(tx, effect, Some(now + Duration::seconds(5)))
                .await?;
            return Ok(AdvanceDecision::Settled);
        }
        let steps: Vec<PlaybookStepIntent> = run
            .emitted_unstarted_steps(None)
            .map_err(EngineError::Mission)?
            .into_iter()
            .filter(|step| {
                run.node_states
                    .get(&step.node_id)
                    .and_then(|state| state.not_before)
                    .is_none_or(|not_before| not_before <= now)
            })
            .collect();
        if !steps.is_empty() {
            let raw_context: Option<String> = sqlx::query_scalar(
                "SELECT invocation_context_json FROM playbook_runs WHERE id = ?",
            )
            .bind(run_id)
            .fetch_optional(&mut **tx)
            .await?
            .flatten();
            // Malformed or missing invocation context is a permanent condition: no
            // amount of retrying repairs it, so the run fails closed immediately with
            // the honest reason and the deduplicated owner alert instead of burning
            // the driver's retry budget.
            let context = raw_context
                .as_deref()
                .and_then(|raw| serde_json::from_str::<PlaybookInvocationContext>(raw).ok());
            let Some(context) = context else {
                let reason = if raw_context.is_some() {
                    format!("playbook run {run_id} invocation context is malformed and the run cannot execute honestly")
                } else {
                    format!("playbook run {run_id} has no durable invocation context")
                };
                let dead: Vec<(String, u32)> = steps
                    .iter()
                    .map(|step| {
                        (
                            step.node_id.clone(),
                            run.node_states
                                .get(&step.node_id)
                                .map(|state| state.attempts)
                                .unwrap_or(0),
                        )
                    })
                    .collect();
                // fail_dead_claims_with_alert_in_tx terminal-fails the nodes and run and
                // creates the deduplicated owner alert in this same transaction.
                let alert_items = self
                    .fail_dead_claims_with_alert_and_reason_in_tx(tx, &mut run, &dead, now, &reason)
                    .await?;
                self.settle_advance_row_in_tx(tx, effect, None).await?;
                return Ok(AdvanceDecision::SettledWithAlerts(alert_items));
            };
            return Ok(AdvanceDecision::Execute(Box::new(AdvanceExecution {
                run,
                steps,
                context,
            })));
        }
        // Nothing due right now. Reschedule for the earliest future retry, or briefly
        // while a same-boot owner is live; otherwise this run is genuinely settled.
        let earliest_retry = run
            .node_states
            .values()
            .filter(|state| state.status == PlaybookNodeStatus::Ready)
            .filter_map(|state| state.not_before)
            .filter(|not_before| *not_before > now)
            .min();
        if live_same_boot {
            self.settle_advance_row_in_tx(tx, effect, Some(now + Duration::seconds(5)))
                .await?;
        } else if let Some(at) = earliest_retry {
            self.settle_advance_row_in_tx(tx, effect, Some(at)).await?;
        } else {
            self.settle_advance_row_in_tx(tx, effect, None).await?;
        }
        Ok(AdvanceDecision::Settled)
    }

    /// Exact-claim fence for PLAYBOOK_ADVANCE mutations: verifies the row is still
    /// RUNNING at precisely this delivery's id+attempts. Zero matching rows means the
    /// lease was reaped and reclaimed by a newer delivery (or lost entirely) — the
    /// caller must abort the transaction with Conflict before any run mutation.
    async fn assert_exact_advance_claim_in_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        effect: &opensui_protocol::OutboxEffect,
    ) -> EngineResult<()> {
        let owned: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM outbox_effects WHERE id=? AND status='RUNNING' AND attempts=?)",
        )
        .bind(&effect.id)
        .bind(effect.attempts as i64)
        .fetch_one(&mut **tx)
        .await?;
        if !owned {
            return Err(EngineError::DriverLeaseLost);
        }
        Ok(())
    }

    /// Settle the driver row inside the deciding transaction: mark it DONE, or
    /// reschedule the same row PENDING at a future not-before time. Every write is
    /// fenced on the exact claim and must affect exactly one row; zero rows aborts
    /// the transaction with Conflict so a racing settlement can never resurrect it
    /// and a stale delivery can never mutate the run.
    async fn settle_advance_row_in_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        effect: &opensui_protocol::OutboxEffect,
        reschedule_at: Option<DateTime<Utc>>,
    ) -> EngineResult<()> {
        let now = Utc::now().to_rfc3339();
        let written = match reschedule_at {
            Some(at) => {
                sqlx::query(
                    "UPDATE outbox_effects SET status='PENDING', run_after=?, updated_at=? WHERE id=? AND status='RUNNING' AND attempts=?",
                )
                .bind(at.to_rfc3339())
                .bind(&now)
                .bind(&effect.id)
                .bind(effect.attempts as i64)
                .execute(&mut **tx)
                .await?
            }
            None => {
                sqlx::query(
                    "UPDATE outbox_effects SET status='DONE', updated_at=? WHERE id=? AND status='RUNNING' AND attempts=?",
                )
                .bind(&now)
                .bind(&effect.id)
                .bind(effect.attempts as i64)
                .execute(&mut **tx)
                .await?
            }
        };
        if written.rows_affected() != 1 {
            return Err(EngineError::DriverLeaseLost);
        }
        Ok(())
    }
}

enum AdvanceDecision {
    Settled,
    #[allow(dead_code)]
    SettledWithAlerts(Vec<opensui_protocol::AttentionItem>),
    Execute(Box<AdvanceExecution>),
}

struct AdvanceExecution {
    run: PlaybookRun,
    steps: Vec<PlaybookStepIntent>,
    context: PlaybookInvocationContext,
}

/// Enqueue-or-coalesce the single PLAYBOOK_ADVANCE driver for a run inside the
/// triggering transaction. The partial unique index guarantees at most one active row;
/// when one exists, the trigger only pulls its not-before time earlier so no trigger
/// is ever lost. All work is re-derived from durable run state by the driver.
pub(crate) async fn enqueue_playbook_advance_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    run_id: &str,
    run_after: DateTime<Utc>,
) -> EngineResult<()> {
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        r#"
        INSERT OR IGNORE INTO outbox_effects (
            id, kind, payload_json, status, attempts, run_after, created_at, updated_at, idempotency_key
        ) VALUES (?, 'PLAYBOOK_ADVANCE', ?, 'PENDING', 0, ?, ?, ?, ?)
        "#,
    )
    .bind(format!("obx_{}", uuid::Uuid::new_v4().simple()))
    .bind(json!({ "run_id": run_id }).to_string())
    .bind(run_after.to_rfc3339())
    .bind(&now)
    .bind(&now)
    .bind(format!("playbook-advance:{run_id}:{}", uuid::Uuid::new_v4().simple()))
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "UPDATE outbox_effects SET run_after = MIN(run_after, ?) WHERE kind='PLAYBOOK_ADVANCE' AND status='PENDING' AND json_extract(payload_json,'$.run_id') = ?",
    )
    .bind(run_after.to_rfc3339())
    .bind(run_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// The temporary delegated-spawn owner is exactly `tmp:<step key>:<uuid-simple>`.
/// Step keys themselves contain colons (`run:node:attempt`, and node ids may contain
/// colons too), so classification must strip exactly one concrete lowercase-hex UUID
/// suffix and compare the complete remainder. A prefix test would treat a longer,
/// unrelated step key as the same logical step.
fn is_same_step_temporary_lock_holder(holder_id: &str, step_key: &str) -> bool {
    let Some(holder) = holder_id.strip_prefix("tmp:") else {
        return false;
    };
    let Some((holder_step_key, uuid)) = holder.rsplit_once(':') else {
        return false;
    };
    holder_step_key == step_key
        && uuid.len() == 32
        && uuid
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Parse a boot-scoped claim token `pbc:<boot>:<delivery>:<uuid>` into (boot, delivery).
fn parse_claim_token(token: &str) -> Option<(&str, &str)> {
    let rest = token.strip_prefix("pbc:")?;
    let (boot, rest) = rest.split_once(':')?;
    let (delivery, _uuid) = rest.rsplit_once(':')?;
    Some((boot, delivery))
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

fn absolute_repo_path(requested: Option<&str>) -> EngineResult<String> {
    let cwd = std::env::current_dir()?;
    let raw = requested
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| cwd.clone());
    let absolute = if raw.is_absolute() {
        raw
    } else {
        cwd.join(raw)
    };
    let resolved = absolute.canonicalize().map_err(|error| {
        EngineError::InvalidState(format!(
            "playbook repo_path `{}` cannot be canonicalized: {error}",
            absolute.display()
        ))
    })?;
    Ok(resolved.to_string_lossy().to_string())
}

fn invocation_body(context: &PlaybookInvocationContext) -> Value {
    json!({
        "repo_path": context.repo_path,
        "thread_id": context.thread_id,
        "agent_id": context.agent_id,
    })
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
    fn same_step_temporary_lock_holder_requires_exact_uuid_suffix() {
        let uuid = "0123456789abcdef0123456789abcdef";
        let step = "pbr_1:work:1";
        assert!(is_same_step_temporary_lock_holder(
            &format!("tmp:{step}:{uuid}"),
            step
        ));
        assert!(!is_same_step_temporary_lock_holder(
            &format!("tmp:{step}:2:{uuid}"),
            step
        ));
        assert!(!is_same_step_temporary_lock_holder(
            &format!("tmp:{step}:{uuid}x"),
            step
        ));
        assert!(!is_same_step_temporary_lock_holder(
            &format!("tmp:{step}:0123456789ABCDEF0123456789ABCDEF"),
            step
        ));
        assert!(!is_same_step_temporary_lock_holder(
            &format!("other:{step}:{uuid}"),
            step
        ));

        let colon_node_step = "pbr_1:work:part:1";
        assert!(is_same_step_temporary_lock_holder(
            &format!("tmp:{colon_node_step}:{uuid}"),
            colon_node_step
        ));
        assert!(!is_same_step_temporary_lock_holder(
            &format!("tmp:{colon_node_step}:other:{uuid}"),
            colon_node_step
        ));
    }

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
            vec![
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "--allow-empty",
                "-m",
                "init",
            ],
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
                target_environment_id: None,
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
                None,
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
            .reconcile_mission_for_task(
                &task.id,
                opensui_missions::AttemptStatus::Failed,
                "first failure",
            )
            .await
            .unwrap();
        let (status, retries): (String, i64) =
            sqlx::query_as("SELECT status, retry_count FROM mission_items WHERE id = 'itm_dupe'")
                .fetch_one(db.pool())
                .await
                .unwrap();
        assert_eq!(
            status, "READY",
            "first reconcile must retry to READY, got {status}"
        );
        assert_eq!(retries, 3, "retry counter must increment exactly once");

        // Duplicate reconciliation (e.g. cascade cancellation racing the terminal
        // finalizer): the attempt is already terminal. Recomputing against the
        // incremented retry_count would derive FAILED — the guarded repair must NOT
        // overwrite the valid READY state.
        engine
            .reconcile_mission_for_task(
                &task.id,
                opensui_missions::AttemptStatus::Failed,
                "duplicate failure",
            )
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
        assert_eq!(
            retries, 3,
            "duplicate reconciliation double-incremented the retry counter"
        );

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
            vec![
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "--allow-empty",
                "-m",
                "init",
            ],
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
                target_environment_id: None,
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
                        None,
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
            .reconcile_mission_for_task(
                &task1.id,
                opensui_missions::AttemptStatus::Failed,
                "attempt one failed",
            )
            .await
            .unwrap();
        let status: String =
            sqlx::query_scalar("SELECT status FROM mission_items WHERE id = 'itm_gen'")
                .fetch_one(db.pool())
                .await
                .unwrap();
        assert_eq!(
            status, "READY",
            "first failure must retry to READY, got {status}"
        );

        // The retry redispatches: attempt #2 claims the item into DELEGATED with its own
        // durable lock, started strictly after attempt #1.
        sqlx::query(
            "UPDATE mission_items SET status = 'DELEGATED', updated_at = ? WHERE id = 'itm_gen'",
        )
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
            .reconcile_mission_for_task(
                &task1.id,
                opensui_missions::AttemptStatus::Failed,
                "late duplicate failure",
            )
            .await
            .unwrap();
        let status: String =
            sqlx::query_scalar("SELECT status FROM mission_items WHERE id = 'itm_gen'")
                .fetch_one(db.pool())
                .await
                .unwrap();
        assert_eq!(
            status, "DELEGATED",
            "late duplicate reconcile overwrote the newer attempt's DELEGATED state: {status}"
        );
        let lock_two: String =
            sqlx::query_scalar("SELECT status FROM target_path_locks WHERE id = 'lck_two'")
                .fetch_one(db.pool())
                .await
                .unwrap();
        assert_eq!(
            lock_two, "ACTIVE",
            "attempt #2's durable lock was disturbed: {lock_two}"
        );
        let lock_one: String =
            sqlx::query_scalar("SELECT status FROM target_path_locks WHERE id = 'lck_one'")
                .fetch_one(db.pool())
                .await
                .unwrap();
        assert_eq!(
            lock_one, "RELEASED",
            "attempt #1's lingering lock must still be released idempotently: {lock_one}"
        );
    }

    /// Round-16 fence proof: the READY -> RUNNING node-claim write verifies the exact
    /// PLAYBOOK_ADVANCE outbox claim inside its own immediate transaction. A stale
    /// delivery whose row was reaped and reclaimed must abort with DriverLeaseLost and
    /// leave the node untouched; a live exact claim still claims normally.
    #[tokio::test]
    async fn claim_playbook_step_is_fenced_on_exact_outbox_claim() {
        let tmp = tempfile::tempdir().unwrap();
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
                name: "claim-fence-test".into(),
                role_title: "Orchestrator".into(),
                execution_role: ExecutionRole::Orchestrator,
                workspace_path: tmp.path().to_string_lossy().to_string(),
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
                target_environment_id: None,
            })
            .await
            .unwrap();
        let playbook = engine
            .create_playbook("claim-fence", "claim fence", "# probe\n")
            .await
            .unwrap();
        let ir = json!({
            "id": playbook.id,
            "version": "1",
            "inputs": [],
            "nodes": {
                "gate": {
                    "id": "gate",
                    "kind": { "type": "human_gate", "config": { "card": "review" } },
                    "output_ports": [{ "name": "decision", "port_type": "json" }]
                },
                "verify": {
                    "id": "verify",
                    "kind": { "type": "closed_loop_verify", "config": { "commands": ["echo ok"] } },
                    "input_ports": [{ "name": "decision", "port_type": "json" }],
                    "output_ports": [{ "name": "evidence", "port_type": "report" }]
                }
            },
            "edges": [{ "from_node": "gate", "from_port": "decision", "to_node": "verify", "to_port": "decision" }]
        });
        let run = engine
            .run_playbook(
                &playbook.id,
                &json!({
                    "ir": ir,
                    "agent_id": agent.id,
                    "repo_path": tmp.path(),
                }),
            )
            .await
            .unwrap();
        let run_id = run["run_id"].as_str().unwrap().to_string();
        // Surface the verify node as an emitted READY step (it is downstream of the
        // waiting gate, so the checkpoint alone never exposes it to a claim).
        sqlx::query(
            "UPDATE playbook_runs SET checkpoint_json = json_set(checkpoint_json, '$.node_states.verify.status', 'READY', '$.node_states.verify.attempts', 0) WHERE id = ?",
        )
        .bind(&run_id)
        .execute(db.pool())
        .await
        .unwrap();
        let step = PlaybookStepIntent {
            run_id: run_id.clone(),
            node_id: "verify".to_string(),
            node_kind: "closed_loop_verify".to_string(),
            step_key: format!("{run_id}:verify:1"),
            inputs: Default::default(),
            sandbox_tier: 0,
            secret_scopes: vec![],
            replayed: false,
        };
        // A fabricated delivery whose exact row does not exist must be refused before
        // any mutation: DriverLeaseLost and the node stays READY with no claim token.
        let lost_effect = opensui_protocol::OutboxEffect {
            id: "obx_never_existed".to_string(),
            kind: opensui_protocol::OutboxKind::PlaybookAdvance,
            payload: json!({ "run_id": run_id }),
            status: "RUNNING".to_string(),
            attempts: 3,
            run_after: Utc::now(),
            created_at: Utc::now(),
            updated_at: Utc::now(),
            idempotency_key: None,
            last_error: None,
        };
        let refused = engine
            .claim_playbook_step(&step, "boottest:delivery", &lost_effect)
            .await;
        assert!(
            matches!(refused, Err(EngineError::DriverLeaseLost)),
            "a stale delivery must be refused with DriverLeaseLost"
        );
        let (status, token): (String, Option<String>) = sqlx::query_as(
            "SELECT json_extract(checkpoint_json,'$.node_states.verify.status'), json_extract(checkpoint_json,'$.node_states.verify.claim_token') FROM playbook_runs WHERE id=?",
        )
        .bind(&run_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(status, "READY", "the refused claim must not write RUNNING");
        assert!(
            token.is_none(),
            "the refused claim must not write a claim token"
        );

        // A live exact claim still claims normally.
        sqlx::query(
            "INSERT INTO outbox_effects (id, kind, payload_json, status, attempts, run_after, created_at, updated_at, idempotency_key) VALUES ('obx_claim_live', 'PLAYBOOK_ADVANCE', '{\"run_id\":\"r\"}', 'RUNNING', 2, '2000-01-01T00:00:00Z', '2000-01-01T00:00:00Z', '2000-01-01T00:00:00Z', 'claim-fence-live')",
        )
        .execute(db.pool())
        .await
        .unwrap();
        let live_effect = opensui_protocol::OutboxEffect {
            id: "obx_claim_live".to_string(),
            attempts: 2,
            ..lost_effect
        };
        // The live row is for another run id payload; only id + attempts + RUNNING are fenced.
        let claimed = engine
            .claim_playbook_step(&step, "boottest:delivery", &live_effect)
            .await
            .unwrap();
        assert!(claimed.claimed, "a live exact claim must claim the node");
        assert!(!claimed.token.is_empty());
    }
}
