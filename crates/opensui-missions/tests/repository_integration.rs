use std::collections::BTreeMap;

use chrono::{Duration, Utc};
use opensui_db::Database;
use opensui_missions::{
    AttemptStatus, ChangedFile, ClosedLoopVerifyConfig, CompositeConfidenceAssessor,
    ConfidenceComponents, ConfidenceInput, ConfidenceRedFlag, CrossPlatformParityDriver,
    ErrorObservation, ExecutionTelemetry, LockMode, Mission, MissionAttempt, MissionItemStatus,
    MissionKind, MissionPlan, MissionPlanStatus, MissionRepository, MissionStatus,
    ParallelResearchConfig, ParityLayer, ParityModuleSpec, PlaybookEdge, PlaybookInput, PlaybookIr,
    PlaybookNode, PlaybookNodeKind, PlaybookRun, PlaybookRunStatus, Port, PortType,
    ProviderCapability, StuckDetector, StuckSignalKind, TakeoverDelta, TakeoverLeaseStateMachine,
    Ticket,
};
use serde_json::Value;
use sqlx::Row;

async fn seed_core(db: &Database) -> (String, String) {
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        r#"
        INSERT INTO agents (
            id, name, role_title, workspace_path, droplet_config_json, primary_provider,
            primary_model, created_at, updated_at
        ) VALUES ('agt_test', 'Owner', 'Primary Orchestrator', '/tmp/opensui-test', '{}', 'test-provider', 'test-model', ?, ?)
        "#,
    )
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT INTO threads (id, agent_id, title, provider, model, created_at, updated_at)
        VALUES ('thr_test', 'agt_test', 'Mission orchestrator', 'test-provider', 'test-model', ?, ?)
        "#,
    )
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await
    .unwrap();
    ("agt_test".to_string(), "thr_test".to_string())
}

fn mission(owner_agent_id: &str, thread_id: &str) -> Mission {
    let now = Utc::now();
    Mission {
        id: "msn_test".to_string(),
        kind: MissionKind::CrossPlatformParitySync,
        name: "test mission".to_string(),
        goal_prompt: "test mission goal".to_string(),
        owner_agent_id: owner_agent_id.to_string(),
        orchestrator_thread_id: Some(thread_id.to_string()),
        status: MissionStatus::Active,
        config: serde_json::json!({}),
        policy: serde_json::json!({"budgets": {"max_parallel_children": 3}}),
        target_repos: vec!["repo".to_string()],
        confidence_score: None,
        confidence_level: None,
        current_plan_version: 0,
        last_progress_at: None,
        next_wake_at: None,
        completed_at: None,
        created_at: now,
        updated_at: now,
    }
}

fn module(key: &str, layer: ParityLayer) -> ParityModuleSpec {
    ParityModuleSpec {
        key: key.to_string(),
        title: key.to_string(),
        layer,
        priority: 0,
        source_paths: vec![format!("Sources/{key}.swift")],
        target_paths: vec![format!("target/{key}.kt")],
        file_pairs: Vec::new(),
        acceptance_criteria: vec!["verified".to_string()],
    }
}

fn sample_modules() -> Vec<ParityModuleSpec> {
    vec![
        module("scaffold", ParityLayer::Layer0Scaffold),
        module("network", ParityLayer::Layer1CoreNetworkAuth),
        module("login", ParityLayer::Layer3ParallelFeatureScreens),
    ]
}

async fn setup_repo() -> (Database, MissionRepository, Mission, String) {
    let db = Database::connect_in_memory().await.unwrap();
    let (agent_id, thread_id) = seed_core(&db).await;
    let repository = MissionRepository::from_database(&db);
    let mission = mission(&agent_id, &thread_id);
    repository.insert_mission(&mission).await.unwrap();
    (db, repository, mission, thread_id)
}

fn sample_playbook_ir() -> PlaybookIr {
    let mut ir = PlaybookIr::new("repo-test-playbook");
    ir.inputs = vec![PlaybookInput {
        name: "goal".to_string(),
        input_type: "string".to_string(),
        required: true,
        description: None,
    }];
    ir.add_node(
        PlaybookNode::new(
            "research",
            PlaybookNodeKind::ParallelResearch(ParallelResearchConfig {
                output: Some("report".to_string()),
                max_parallelism: 1,
            }),
        )
        .with_outputs(vec![Port::new("report", PortType::Report)]),
    )
    .unwrap();
    ir.add_node(
        PlaybookNode::new(
            "verify",
            PlaybookNodeKind::ClosedLoopVerify(ClosedLoopVerifyConfig {
                commands: vec!["cargo test".to_string()],
                devices: Vec::new(),
                max_rounds: 1,
            }),
        )
        .with_inputs(vec![Port::new("report", PortType::Report)])
        .with_outputs(vec![Port::new("result", PortType::Json)]),
    )
    .unwrap();
    ir.edges
        .push(PlaybookEdge::new("research", "report", "verify", "report"));
    ir
}

#[tokio::test]
async fn repository_persists_missions_items_dag_plans_and_coalesced_inbox() {
    let (_db, repository, mission, _thread_id) = setup_repo().await;
    let plan = CrossPlatformParityDriver::build_bottom_up_plan(
        &sample_modules(),
        mission.goal_prompt.clone(),
        1,
    )
    .unwrap();

    let now = Utc::now();
    let first = repository
        .upsert_planned_items(&mission, &plan.items, now)
        .await
        .unwrap();
    let second = repository
        .upsert_planned_items(&mission, &plan.items, now)
        .await
        .unwrap();
    assert_eq!(first.len(), second.len());
    assert_eq!(
        repository
            .list_mission_items(&mission.id)
            .await
            .unwrap()
            .len(),
        3
    );

    let network = repository
        .get_mission_item_by_key(&mission.id, "network")
        .await
        .unwrap();
    let dependencies = repository.list_dependencies(&network.id).await.unwrap();
    assert_eq!(dependencies.len(), 1);
    assert_eq!(dependencies[0].depends_on_item_key, "scaffold");

    let scaffold = repository
        .get_mission_item_by_key(&mission.id, "scaffold")
        .await
        .unwrap();
    repository
        .update_mission_item_status(&scaffold.id, MissionItemStatus::Done, now)
        .await
        .unwrap();
    repository
        .upsert_planned_items(&mission, &plan.items, now)
        .await
        .unwrap();
    let scaffold_after_replay = repository
        .get_mission_item_by_key(&mission.id, "scaffold")
        .await
        .unwrap();
    assert_eq!(scaffold_after_replay.status, MissionItemStatus::Done);

    repository
        .insert_mission_plan(&MissionPlan {
            id: "mpl_1".to_string(),
            mission_id: mission.id.clone(),
            version: 1,
            status: MissionPlanStatus::Approved,
            planner_thread_id: mission.orchestrator_thread_id.clone(),
            plan_md: "# plan".to_string(),
            dag: serde_json::to_value(&plan).unwrap(),
            confidence_assessment_id: None,
            approved_by: Some("test-user".to_string()),
            approved_at: Some(now),
            created_at: now,
        })
        .await
        .unwrap();
    let stored_plan = repository.get_mission_plan(&mission.id, 1).await.unwrap();
    assert_eq!(stored_plan.status, MissionPlanStatus::Approved);
    assert_eq!(
        repository
            .latest_mission_plan(&mission.id)
            .await
            .unwrap()
            .unwrap()
            .version,
        1
    );

    let payload = serde_json::json!({"head": "abc"});
    let first = repository
        .enqueue_inbox(
            &mission.id,
            None,
            "SOURCE_GIT_DELTA",
            Some("git:abc"),
            payload.clone(),
            now,
        )
        .await
        .unwrap();
    let second = repository
        .enqueue_inbox(
            &mission.id,
            None,
            "SOURCE_GIT_DELTA",
            Some("git:abc"),
            payload,
            now,
        )
        .await
        .unwrap();
    assert!(!first.coalesced);
    assert!(second.coalesced);
    assert_eq!(second.occurrence_count, 2);

    let drained = repository.drain_inbox(&mission.id, now).await.unwrap();
    assert_eq!(drained.len(), 1);
    assert_eq!(drained[0].created_by, "system");
    assert!(repository
        .drain_inbox(&mission.id, now)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        repository
            .list_mission_events(&mission.id)
            .await
            .unwrap()
            .len(),
        1
    );

    let manual_seq = repository
        .record_mission_event(
            &mission.id,
            Some(&network.id),
            "OPERATOR_NOTE",
            serde_json::json!({"note": "approved"}),
            "user",
            now,
        )
        .await
        .unwrap();
    assert!(manual_seq > drained[0].seq);
}

#[tokio::test]
async fn repository_enforces_locks_attempts_tickets_and_provider_capabilities() {
    let (_db, repository, mission, _thread_id) = setup_repo().await;
    let plan = CrossPlatformParityDriver::build_bottom_up_plan(
        &sample_modules(),
        mission.goal_prompt.clone(),
        1,
    )
    .unwrap();
    let now = Utc::now();
    let items = repository
        .upsert_planned_items(&mission, &plan.items, now)
        .await
        .unwrap();
    let first = &items[0];
    let second = &items[1];

    let attempt = MissionAttempt {
        id: "att_1".to_string(),
        mission_item_id: first.id.clone(),
        delegated_task_id: None,
        ticket_id: None,
        provider: "test-provider".to_string(),
        model: "test-model".to_string(),
        role: "implementation".to_string(),
        status: AttemptStatus::Working,
        context_pack_id: None,
        output: None,
        cost_usage: serde_json::json!({}),
        started_at: now,
        finished_at: None,
    };
    repository.insert_mission_attempt(&attempt).await.unwrap();

    let locks = repository
        .acquire_target_path_locks(
            "repo",
            &first.id,
            Some(&attempt.id),
            &["target/**".to_string()],
            LockMode::Exclusive,
            Some(now + Duration::hours(1)),
            now,
        )
        .await
        .unwrap();
    assert_eq!(locks.len(), 1);
    let conflict = repository
        .acquire_target_path_locks(
            "repo",
            &second.id,
            None,
            &["target/login.kt".to_string()],
            LockMode::Exclusive,
            None,
            now,
        )
        .await;
    assert!(conflict.is_err());
    assert_eq!(
        repository
            .release_locks_for_attempt(&attempt.id, now)
            .await
            .unwrap(),
        1
    );
    repository
        .acquire_target_path_locks(
            "repo",
            &second.id,
            None,
            &["target/login.kt".to_string()],
            LockMode::Exclusive,
            None,
            now,
        )
        .await
        .unwrap();

    repository
        .finish_mission_attempt(
            &attempt.id,
            AttemptStatus::Completed,
            Some(serde_json::json!({"summary": "done"})),
            now,
        )
        .await
        .unwrap();
    let finished = repository.get_mission_attempt(&attempt.id).await.unwrap();
    assert_eq!(finished.status, AttemptStatus::Completed);
    assert_eq!(
        repository
            .list_item_attempts(&first.id)
            .await
            .unwrap()
            .len(),
        1
    );

    let ticket = Ticket {
        id: "tic_1".to_string(),
        mission_id: mission.id.clone(),
        mission_item_id: Some(first.id.clone()),
        kind: "SYNC".to_string(),
        external_system: Some("git".to_string()),
        external_id: Some("abc".to_string()),
        title: "sync ticket".to_string(),
        status: "OPEN".to_string(),
        confidence_level: Some("GREEN".to_string()),
        payload: serde_json::json!({"a": 1}),
        unified_diff: Some("diff".to_string()),
        coalesce_key: Some("coa_1".to_string()),
        created_at: now,
        updated_at: now,
        resolved_at: None,
    };
    repository.upsert_ticket(&ticket).await.unwrap();
    let mut updated = ticket.clone();
    updated.id = "tic_replayed".to_string();
    updated.title = "sync ticket updated".to_string();
    repository.upsert_ticket(&updated).await.unwrap();
    let tickets = repository.list_tickets(&mission.id).await.unwrap();
    assert_eq!(tickets.len(), 1);
    assert_eq!(tickets[0].title, "sync ticket updated");
    repository
        .update_ticket_status(&tickets[0].id, "RESOLVED", now)
        .await
        .unwrap();
    assert_eq!(
        repository.get_ticket(&tickets[0].id).await.unwrap().status,
        "RESOLVED"
    );

    let capability = ProviderCapability {
        id: "pcap_1".to_string(),
        provider: "test-provider".to_string(),
        model: "test-model".to_string(),
        provider_family: "test".to_string(),
        reasoning_strength: "high".to_string(),
        coding_edit_strength: "high".to_string(),
        adversarial_review_strength: "medium".to_string(),
        context_window: Some(200_000),
        vision_capability: "screenshot".to_string(),
        tool_surface: serde_json::json!({"shell": true, "edit": true}),
        cost_mode: "subscription_quota".to_string(),
        max_concurrency: Some(2),
        rate_limit: serde_json::json!({}),
        role_overrides: serde_json::json!({}),
        enabled: true,
        probed_at: Some(now),
        updated_at: now,
    };
    repository
        .upsert_provider_capability(&capability)
        .await
        .unwrap();
    repository
        .upsert_provider_capability(&capability)
        .await
        .unwrap();
    let capabilities = repository.list_provider_capabilities().await.unwrap();
    assert_eq!(capabilities.len(), 1);
    assert_eq!(capabilities[0].context_window, Some(200_000));
}

#[tokio::test]
async fn repository_persists_confidence_stuck_takeover_and_playbook_runs() {
    let (_db, repository, mission, thread_id) = setup_repo().await;
    let plan = CrossPlatformParityDriver::build_bottom_up_plan(
        &sample_modules(),
        mission.goal_prompt.clone(),
        1,
    )
    .unwrap();
    let now = Utc::now();
    let items = repository
        .upsert_planned_items(&mission, &plan.items, now)
        .await
        .unwrap();
    let item = &items[0];

    let confidence = CompositeConfidenceAssessor::assess_at(
        ConfidenceInput {
            stage: "PRE_DISPATCH".to_string(),
            components: ConfidenceComponents {
                scope_clarity: 1.0,
                repo_grounding: 1.0,
                environment_readiness: 1.0,
                verification_path: 1.0,
                dependency_risk_inverse: 1.0,
                prior_success: 1.0,
            },
            red_flags: vec![ConfidenceRedFlag::MissingSecretOrPermission],
            open_questions: Vec::new(),
            model_reported_level: None,
        },
        now,
    );
    repository
        .record_confidence_assessment(Some(&mission.id), Some(&item.id), &confidence)
        .await
        .unwrap();
    let stored_confidence = repository
        .list_confidence_assessments(&mission.id)
        .await
        .unwrap();
    assert_eq!(stored_confidence.len(), 1);
    assert_eq!(
        stored_confidence[0].assessment.level,
        opensui_missions::ConfidenceLevel::Red
    );
    assert_eq!(
        stored_confidence[0].assessment.decision,
        opensui_missions::ConfidenceDecision::RequireApproval
    );

    let telemetry = ExecutionTelemetry {
        errors: (0..3)
            .map(|index| ErrorObservation {
                message: format!("2026-11-28T07:0{index}:00Z error /tmp/work/file.rs:10:2 same"),
                occurred_at: now,
            })
            .collect(),
        ..ExecutionTelemetry::at(now)
    };
    let assessment = StuckDetector::assess(&telemetry);
    let signal = assessment
        .signals
        .iter()
        .find(|signal| signal.kind == StuckSignalKind::RepeatedErrorFingerprint)
        .unwrap();
    repository
        .record_stuck_signal(Some(&item.id), Some(&thread_id), None, signal)
        .await
        .unwrap();
    assert_eq!(
        repository
            .list_open_stuck_signals(Some(&thread_id))
            .await
            .unwrap()
            .len(),
        1
    );
    repository
        .resolve_stuck_signal(&signal.id, now)
        .await
        .unwrap();
    assert!(repository
        .list_open_stuck_signals(Some(&thread_id))
        .await
        .unwrap()
        .is_empty());

    let mut takeover_machine = TakeoverLeaseStateMachine::new(&thread_id, now);
    takeover_machine
        .request_takeover(Some(item.id.clone()), now)
        .unwrap();
    let mut takeover = takeover_machine.takeover.clone().unwrap();
    repository.insert_human_takeover(&takeover).await.unwrap();
    takeover_machine
        .complete_handoff("refs/opensui/checkpoints/thr_test/before", now)
        .unwrap();
    takeover = takeover_machine.takeover.clone().unwrap();
    repository.update_human_takeover(&takeover).await.unwrap();
    takeover_machine.request_resume(now).unwrap();
    takeover = takeover_machine.takeover.clone().unwrap();
    repository.update_human_takeover(&takeover).await.unwrap();
    takeover_machine
        .complete_resume(
            "refs/opensui/checkpoints/thr_test/after",
            TakeoverDelta {
                files_changed: vec![ChangedFile {
                    path: "target/login.kt".to_string(),
                    change_kind: "modified".to_string(),
                    diff_stat: "1 file changed".to_string(),
                    unified_diff_excerpt: None,
                }],
                commands_run: Vec::new(),
                browser_state_changes: Vec::new(),
                user_note: Some("human fixed it".to_string()),
                before_checkpoint_ref: String::new(),
                after_checkpoint_ref: String::new(),
            },
            None,
            now,
        )
        .unwrap();
    takeover = takeover_machine.takeover.clone().unwrap();
    repository.update_human_takeover(&takeover).await.unwrap();
    let stored_takeover = repository.get_human_takeover(&takeover.id).await.unwrap();
    assert_eq!(
        stored_takeover
            .takeover_delta
            .as_ref()
            .unwrap()
            .before_checkpoint_ref,
        "refs/opensui/checkpoints/thr_test/before"
    );
    assert_eq!(
        stored_takeover
            .takeover_delta
            .as_ref()
            .unwrap()
            .after_checkpoint_ref,
        "refs/opensui/checkpoints/thr_test/after"
    );

    let ir = sample_playbook_ir();
    let inputs = BTreeMap::from([("goal".to_string(), Value::String("test".to_string()))]);
    let (mut run, steps) = PlaybookRun::start(ir, inputs, now).unwrap();
    assert_eq!(steps.len(), 1);
    repository
        .insert_playbook_run(Some(&mission.id), Some(&thread_id), &run, None)
        .await
        .unwrap();
    run.mark_started("research", now).unwrap();
    let mut outputs = BTreeMap::new();
    outputs.insert(
        "report".to_string(),
        opensui_missions::PortValue {
            port_type: PortType::Report,
            value: serde_json::json!({"summary": "done"}),
        },
    );
    let next = run.complete_node("research", outputs, now).unwrap();
    assert_eq!(next.len(), 1);
    let running_version = repository
        .update_playbook_run_if_not_terminal(&run, None)
        .await
        .unwrap();
    let stored_run = repository.get_playbook_run(&run.id).await.unwrap();
    assert_eq!(stored_run.status, PlaybookRunStatus::Running);
    assert_eq!(stored_run.checkpoint_version, running_version);

    let mut terminal_run = stored_run.clone();
    terminal_run.status = PlaybookRunStatus::Failed;
    let terminal_version = repository
        .update_playbook_run_if_not_terminal(&terminal_run, Some("terminal failure"))
        .await
        .unwrap();
    assert!(terminal_version > running_version);
    let mut resurrection_attempt = terminal_run;
    resurrection_attempt.status = PlaybookRunStatus::Running;
    resurrection_attempt.checkpoint_version = terminal_version;
    assert!(
        repository
            .update_playbook_run_if_not_terminal(&resurrection_attempt, None)
            .await
            .is_err(),
        "a checkpoint writer must never resurrect a terminal playbook run"
    );
    assert_eq!(
        repository.get_playbook_run(&run.id).await.unwrap().status,
        PlaybookRunStatus::Failed
    );
    assert!(stored_run.node_states["research"]
        .outputs
        .contains_key("report"));
    assert_eq!(
        repository
            .list_playbook_runs(Some(&mission.id))
            .await
            .unwrap()
            .len(),
        1
    );

    let table_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name IN (
            'missions', 'mission_items', 'mission_item_dependencies', 'mission_attempts',
            'mission_plans', 'mission_inbox', 'mission_events', 'provider_capabilities',
            'target_path_locks', 'tickets', 'confidence_assessments', 'stuck_signals',
            'human_takeovers', 'playbook_runs'
        )",
    )
    .fetch_one(repository.pool())
    .await
    .unwrap();
    assert_eq!(table_count, 14);

    let migration_row =
        sqlx::query("SELECT version, success FROM _sqlx_migrations WHERE version = 3")
            .fetch_one(repository.pool())
            .await
            .unwrap();
    let version: i64 = migration_row.get("version");
    let success: bool = migration_row.get("success");
    assert_eq!(version, 3);
    assert!(success);
}
