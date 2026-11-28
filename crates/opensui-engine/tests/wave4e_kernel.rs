use std::path::Path;
use std::sync::{Arc, Mutex};

use opensui_acp::{MockProviderAdapter, ProviderRegistry, ProviderTurnResponse, TokenUsage};
use opensui_db::Database;
use opensui_engine::OrchestratorEngine;
use opensui_protocol::*;
use opensui_vault::RedactionRegistry;
use serde_json::json;

fn init_repo(path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    std::fs::write(path.join("README.md"), "test repo\n").unwrap();
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.name", "OpenSUI Test"],
        vec!["config", "user.email", "test@opensui.local"],
        vec!["add", "."],
        vec!["commit", "-m", "init"],
    ] {
        let output = std::process::Command::new("git")
            .current_dir(path)
            .args(&args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

fn response(text: &str) -> ProviderTurnResponse {
    ProviderTurnResponse {
        provider_session_id: format!("sess_{}", uuid::Uuid::new_v4().simple()),
        assistant_text: text.into(),
        usage: TokenUsage {
            uncached_input_tokens: 64,
            cached_input_tokens: 0,
            output_tokens: 16,
            reasoning_tokens: 0,
        },
        resumed_existing_session: false,
        structured_output: None,
        metadata: json!({"mock": true}),
    }
}

struct Harness {
    engine: Arc<OrchestratorEngine>,
    captured_instructions: Arc<Mutex<Vec<String>>>,
    captured_permission_ceiling: Arc<Mutex<Vec<AccessPolicy>>>,
}

async fn harness(tmp: &tempfile::TempDir) -> Harness {
    let captured_instructions = Arc::new(Mutex::new(Vec::<String>::new()));
    let captured_permission_ceiling = Arc::new(Mutex::new(Vec::<AccessPolicy>::new()));
    let ci = Arc::clone(&captured_instructions);
    let cp = Arc::clone(&captured_permission_ceiling);
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(MockProviderAdapter::new(
        "mock",
        "Mock",
        vec!["mock-model".into()],
        Arc::new(move |req| {
            ci.lock().unwrap().push(req.system_instructions.clone());
            cp.lock().unwrap().push(req.permission_ceiling);
            Ok(response("done"))
        }),
    )));
    let db = Database::connect_in_memory().await.unwrap();
    let engine = OrchestratorEngine::new(
        db,
        providers,
        tmp.path().join("daemon").join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    Harness {
        engine,
        captured_instructions,
        captured_permission_ceiling,
    }
}

async fn agent_and_thread(
    engine: &Arc<OrchestratorEngine>,
    repo_path: &str,
    name: &str,
) -> (Agent, Thread) {
    let agent = engine
        .create_agent(CreateAgentRequest {
            name: name.into(),
            role_title: "Orchestrator".into(),
            execution_role: ExecutionRole::Orchestrator,
            workspace_path: repo_path.into(),
            standing_instructions: String::new(),
            droplet_config: SuiDropletConfig::default(),
            primary_provider: "mock".into(),
            primary_model: "mock-model".into(),
            reasoning_effort: "high".into(),
            backup_models: vec![],
            delegation_policy: Default::default(),
            access_policy: AccessPolicy::AutonomousPr,
            busy_message_mode: BusyMessageMode::Queue,
            handoff_token_cap: 8000,
            auto_compact_threshold_pct: 75,
        })
        .await
        .unwrap();
    let thread = engine
        .create_root_thread(&agent.id, "wave4e kernel", Some(repo_path))
        .await
        .unwrap();
    (agent, thread)
}

async fn enqueue(engine: &OrchestratorEngine, thread_id: &str, text: &str) -> MailboxMessage {
    engine
        .db()
        .enqueue_mailbox(
            thread_id,
            None,
            QueueMode::Queue,
            false,
            CreatedBy::User,
            text,
            json!({}),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn queue_list_edit_cancel_reorder_and_promote_to_steer() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let h = harness(&tmp).await;
    let (_agent, thread) = agent_and_thread(&h.engine, &repo.to_string_lossy(), "Wave4E").await;

    let m1 = enqueue(&h.engine, &thread.id, "first").await;
    let m2 = enqueue(&h.engine, &thread.id, "second").await;
    let m3 = enqueue(&h.engine, &thread.id, "third").await;

    let queue = h
        .engine
        .db()
        .list_queued_messages(&thread.id)
        .await
        .unwrap();
    assert_eq!(queue.len(), 3);
    assert_eq!(queue[0].id, m1.id);
    assert!(queue[0].queue_position < queue[1].queue_position);

    // Edit while pending succeeds.
    let edited = h
        .engine
        .db()
        .edit_queued_message(&thread.id, &m1.id, "first-edited")
        .await
        .unwrap();
    assert_eq!(edited.payload_text, "first-edited");

    // Reorder m3 before m1.
    let queue = h
        .engine
        .db()
        .reorder_queued_message(&thread.id, &m3.id, Some(&m1.id))
        .await
        .unwrap();
    assert_eq!(queue[0].id, m3.id);
    assert_eq!(queue[1].id, m1.id);

    // Cancel m2 atomically.
    let cancelled = h
        .engine
        .db()
        .cancel_queued_message(&thread.id, &m2.id)
        .await
        .unwrap();
    assert_eq!(cancelled.status, "CANCELLED");
    let queue = h
        .engine
        .db()
        .list_queued_messages(&thread.id)
        .await
        .unwrap();
    assert_eq!(queue.len(), 2);

    // Promote m3 to a live steering note.
    let (mailbox, steering) = h
        .engine
        .promote_queued_message_to_steer(&thread.id, &m3.id)
        .await
        .unwrap();
    assert_eq!(mailbox.status, "DISPATCHED");
    assert!(steering.content.contains("Promoted Steering Instruction"));
    assert!(steering.content.contains("third"));

    // Editing a dispatched message now conflicts.
    let conflict = h
        .engine
        .db()
        .edit_queued_message(&thread.id, &m3.id, "too-late")
        .await;
    assert!(matches!(conflict, Err(opensui_db::DbError::Conflict(_))));
    let conflict = h
        .engine
        .db()
        .cancel_queued_message(&thread.id, &m3.id)
        .await;
    assert!(matches!(conflict, Err(opensui_db::DbError::Conflict(_))));

    // pop_next_mailbox respects queue ordering (m1 is next after m3 dispatched, m2 cancelled).
    let popped = h.engine.db().pop_next_mailbox(&thread.id).await.unwrap();
    assert_eq!(popped.map(|m| m.id), Some(m1.id));
}

#[tokio::test]
async fn thread_organize_search_fork_and_plan_mode_enforcement() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let h = harness(&tmp).await;
    let (_agent, thread) = agent_and_thread(&h.engine, &repo.to_string_lossy(), "Wave4E").await;

    // Organize actions persist durably.
    let organized = h
        .engine
        .organize_thread(
            &thread.id,
            &ThreadOrganizeRequest {
                action: ThreadOrganizeAction::Pin,
                snoozed_until: None,
                interaction_mode: None,
            },
        )
        .await
        .unwrap();
    assert!(organized.pinned);

    let snooze_until = chrono::Utc::now() + chrono::Duration::hours(2);
    let organized = h
        .engine
        .organize_thread(
            &thread.id,
            &ThreadOrganizeRequest {
                action: ThreadOrganizeAction::Snooze,
                snoozed_until: Some(snooze_until),
                interaction_mode: None,
            },
        )
        .await
        .unwrap();
    assert!(organized.snoozed_until.is_some());

    for (action, check) in [
        (ThreadOrganizeAction::Settle, "settled"),
        (ThreadOrganizeAction::Archive, "archived"),
    ] {
        let organized = h
            .engine
            .organize_thread(
                &thread.id,
                &ThreadOrganizeRequest {
                    action,
                    snoozed_until: None,
                    interaction_mode: None,
                },
            )
            .await
            .unwrap();
        match check {
            "settled" => assert!(organized.settled_at.is_some()),
            _ => assert!(organized.archived),
        }
    }
    let organized = h
        .engine
        .organize_thread(
            &thread.id,
            &ThreadOrganizeRequest {
                action: ThreadOrganizeAction::MarkUnread,
                snoozed_until: None,
                interaction_mode: None,
            },
        )
        .await
        .unwrap();
    assert!(organized.unread_count > 0);

    // Search finds the thread by title and message content.
    h.engine
        .db()
        .append_message(
            &thread.id,
            MessageRole::User,
            CreatedBy::User,
            "quixotic zebra dagger",
            json!({}),
        )
        .await
        .unwrap();
    let hits = h.engine.search_threads("quixotic zebra", 10).await.unwrap();
    assert!(hits.iter().any(|hit| hit.thread.id == thread.id));
    let hits = h.engine.search_threads("wave4e kernel", 10).await.unwrap();
    assert!(hits.iter().any(|hit| hit.thread.id == thread.id));

    // Fork with explicit up_to_message_id bounds the snapshot and records origin.
    let boundary = h
        .engine
        .db()
        .append_message(
            &thread.id,
            MessageRole::Assistant,
            CreatedBy::Agent,
            "boundary conclusion",
            json!({}),
        )
        .await
        .unwrap();
    h.engine
        .db()
        .append_message(
            &thread.id,
            MessageRole::Assistant,
            CreatedBy::Agent,
            "after boundary must not appear",
            json!({}),
        )
        .await
        .unwrap();
    let forked = h
        .engine
        .fork_thread_context(&thread.id, Some("bounded fork"), Some(&boundary.id))
        .await
        .unwrap();
    assert_eq!(
        forked.forked_from_thread_id.as_deref(),
        Some(thread.id.as_str())
    );
    assert_eq!(
        forked.forked_from_message_id.as_deref(),
        Some(boundary.id.as_str())
    );
    let fork_messages = h
        .engine
        .db()
        .list_messages(&forked.id, 0, 10)
        .await
        .unwrap();
    assert_eq!(fork_messages.len(), 1);
    let snapshot = &fork_messages[0].content;
    assert!(snapshot.contains("Historical Fork Context"));
    assert!(snapshot.contains("not a new command"));
    assert!(snapshot.contains("boundary conclusion"));
    assert!(!snapshot.contains("after boundary must not appear"));

    // Plan mode enforcement: after switching interaction_mode to plan, execute_turn
    // downgrades effective provider permission ceiling without mutating the stored ceiling.
    h.engine
        .organize_thread(
            &thread.id,
            &ThreadOrganizeRequest {
                action: ThreadOrganizeAction::Unarchive,
                snoozed_until: None,
                interaction_mode: Some(InteractionMode::Plan),
            },
        )
        .await
        .unwrap();
    let stored = h.engine.db().get_thread(&thread.id).await.unwrap();
    assert_eq!(stored.interaction_mode, InteractionMode::Plan);
    assert_eq!(stored.permission_ceiling, AccessPolicy::AutonomousPr);

    h.engine
        .execute_turn(&thread.id, "plan-only analysis", CreatedBy::User, false)
        .await
        .unwrap();
    let ceilings = h.captured_permission_ceiling.lock().unwrap().clone();
    assert_eq!(ceilings.last(), Some(&AccessPolicy::WorkspaceOnly));
    let instructions = h.captured_instructions.lock().unwrap().clone();
    let last = instructions.last().cloned().unwrap_or_default();
    assert!(
        last.to_ascii_lowercase().contains("plan"),
        "plan mode must appear in compiled instructions"
    );
}

#[tokio::test]
async fn secret_request_fulfillment_never_leaks_raw_secret_anywhere() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let h = harness(&tmp).await;
    let (agent, thread) = agent_and_thread(&h.engine, &repo.to_string_lossy(), "Wave4E").await;

    let request = h
        .engine
        .create_secret_request(
            &thread.id,
            &agent.id,
            "registry-login",
            "needed for private registry auth",
            Some(900),
        )
        .await
        .unwrap();
    assert_eq!(request.status, SecretRequestStatus::Pending);
    assert!(request.attention_item_id.is_some());

    let raw_secret = "sk-wave4e-never-ever-leak-abc123";
    let fulfilled = h
        .engine
        .fulfill_secret_request(&request.id, raw_secret)
        .await
        .unwrap();
    assert_eq!(fulfilled.status, SecretRequestStatus::Fulfilled);
    let secret_ref = fulfilled.secret_ref.clone().expect("secret_ref stored");
    assert!(secret_ref.contains("sec_"));
    assert!(!secret_ref.contains(raw_secret));

    // The broker can consume the ref exactly within its scope.
    let ref_parsed: opensui_vault::SecretRef = serde_json::from_str(&secret_ref).unwrap();
    let scope = opensui_vault::SecretScope {
        thread_id: thread.id.clone(),
        agent_id: agent.id.clone(),
        label: "registry-login".into(),
    };
    let revealed = h
        .engine
        .vault()
        .resolve_secret(&ref_parsed, &scope)
        .unwrap();
    assert_eq!(revealed, raw_secret);

    // Zero raw secret bytes anywhere in durable SQLite tables: concatenate the
    // sensitive text columns of each critical table and scan for the plaintext.
    for (table, cols) in [
        ("secret_requests", "id || ' ' || thread_id || ' ' || label || ' ' || reason || ' ' || status || ' ' || COALESCE(secret_ref,'') || ' ' || COALESCE(scope_json,'')"),
        ("thread_messages", "id || ' ' || content || ' ' || metadata_json"),
        ("orchestration_events", "event_type || ' ' || payload_json"),
        ("attention_items", "title || ' ' || summary || ' ' || COALESCE(resolution_payload,'')"),
        ("mailbox_messages", "payload_text || ' ' || metadata_json"),
    ] {
        let blobs: Vec<String> = sqlx::query_scalar(&format!("SELECT {cols} FROM {table}"))
            .fetch_all(h.engine.db().pool())
            .await
            .unwrap();
        for blob in blobs {
            assert!(
                !blob.contains(raw_secret),
                "raw secret leaked into {table}: {blob}"
            );
        }
    }

    // Double fulfillment is rejected.
    let err = h
        .engine
        .fulfill_secret_request(&request.id, raw_secret)
        .await;
    assert!(err.is_err());

    // Cancel flow resolves a fresh request without leakage.
    let request2 = h
        .engine
        .create_secret_request(&thread.id, &agent.id, "second-token", "cancel case", None)
        .await
        .unwrap();
    let cancelled = h.engine.cancel_secret_request(&request2.id).await.unwrap();
    assert_eq!(cancelled.status, SecretRequestStatus::Cancelled);
}

#[tokio::test]
async fn teammate_mailbox_and_channel_routing_halt_at_hop_count_four() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let h = harness(&tmp).await;
    let repo_path = repo.to_string_lossy().to_string();
    let (alpha, _t1) = agent_and_thread(&h.engine, &repo_path, "Alpha").await;
    let (beta, _t2) = agent_and_thread(&h.engine, &repo_path, "Beta").await;

    // Direct message hop 0 -> queued.
    let first = h
        .engine
        .send_teammate_message(
            None,
            Some(&alpha.id),
            &beta.id,
            None,
            "peer ping",
            None,
            true,
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(first.status, TeammateMessageStatus::Queued);
    assert_eq!(first.hop_count, 0);

    // Chain causation: hop counts derive server-side from causation lineage.
    let second = h
        .engine
        .send_teammate_message(
            None,
            Some(&beta.id),
            &alpha.id,
            None,
            "reply one",
            None,
            false,
            Some(&first.id),
            Some(0), // even a lying caller hint cannot lower the server-derived hop
        )
        .await
        .unwrap();
    assert_eq!(second.hop_count, 1);

    // Build the chain to hop 3, then prove hop 4 is deterministically halted.
    let mut parent = second;
    for i in 2..4u32 {
        parent = h
            .engine
            .send_teammate_message(
                None,
                Some(&alpha.id),
                &beta.id,
                None,
                &format!("chain link {i}"),
                None,
                false,
                Some(&parent.id),
                None,
            )
            .await
            .unwrap();
        assert_eq!(parent.hop_count, i);
        assert_eq!(parent.status, TeammateMessageStatus::Queued);
    }
    let halted = h
        .engine
        .send_teammate_message(
            None,
            Some(&beta.id),
            &alpha.id,
            None,
            "one hop too far",
            None,
            false,
            Some(&parent.id),
            None,
        )
        .await
        .unwrap();
    assert_eq!(halted.hop_count, 4);
    assert_eq!(halted.status, TeammateMessageStatus::Rejected);
    // A NeedsYou attention notice was created instead of an infinite wakeup loop.
    let attention = h.engine.db().list_open_attention_items().await.unwrap();
    assert!(
        attention
            .iter()
            .any(|item| item.title.contains("loop halted")),
        "anti-loop halt must surface a NeedsYou notice"
    );

    // Self-loops are rejected deterministically.
    let self_loop = h
        .engine
        .send_teammate_message(
            None,
            Some(&alpha.id),
            &alpha.id,
            None,
            "talking to myself",
            None,
            false,
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(self_loop.status, TeammateMessageStatus::Rejected);

    // Channel routing: @mention routes to the mentioned member, otherwise the lead.
    let channel = h
        .engine
        .db()
        .create_channel(
            "platform",
            "platform channel",
            &alpha.id,
            std::slice::from_ref(&beta.id),
            Some(&repo_path),
        )
        .await
        .unwrap();
    let mention = h
        .engine
        .post_channel_message(
            &channel.channel.id,
            Some(&alpha.id),
            "hey @Beta please review the queue",
            None,
            false,
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(mention.to_agent_id.as_deref(), Some(beta.id.as_str()));
    let default_route = h
        .engine
        .post_channel_message(
            &channel.channel.id,
            Some(&beta.id),
            "no mention routes to lead",
            None,
            false,
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        default_route.to_agent_id.as_deref(),
        Some(alpha.id.as_str())
    );

    // Non-members cannot post to the channel.
    let outsider = h
        .engine
        .create_agent(CreateAgentRequest {
            name: "Outsider".into(),
            role_title: "Worker".into(),
            execution_role: ExecutionRole::Specialist,
            workspace_path: repo_path.clone(),
            standing_instructions: String::new(),
            droplet_config: SuiDropletConfig::default(),
            primary_provider: "mock".into(),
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
    let denied = h
        .engine
        .post_channel_message(
            &channel.channel.id,
            Some(&outsider.id),
            "unauthorized post",
            None,
            false,
            None,
            None,
        )
        .await;
    assert!(denied.is_err());
}

#[tokio::test]
async fn memory_api_create_search_pin_update_delete_and_reject_secrets() {
    let tmp = tempfile::tempdir().unwrap();
    let h = harness(&tmp).await;

    let note = h
        .engine
        .create_memory_note(
            "Verify-first habit".into(),
            "Always run cargo test before reporting done".into(),
            Some("engineering".into()),
            false,
            false,
        )
        .await
        .unwrap();
    assert!(note.id.starts_with("mem_"));

    // Search by query and category.
    let hits = h
        .engine
        .list_memory_notes(Some("cargo test".into()), None)
        .await
        .unwrap();
    assert!(hits.iter().any(|n| n.id == note.id));
    let hits = h
        .engine
        .list_memory_notes(None, Some("engineering".into()))
        .await
        .unwrap();
    assert!(hits.iter().any(|n| n.id == note.id));
    let misses = h
        .engine
        .list_memory_notes(None, Some("nonexistent-category".into()))
        .await
        .unwrap();
    assert!(misses.is_empty());

    // Patch pin + content.
    let updated = h
        .engine
        .patch_memory_note(
            &note.id,
            json!({"pinned": true, "content": "run cargo test and clippy"}),
        )
        .await
        .unwrap();
    assert!(updated.pinned);
    assert!(updated.content.contains("clippy"));

    // Secret material is rejected before write.
    let rejected = h
        .engine
        .create_memory_note(
            "bad note".into(),
            "aws key AKIAIOSFODNN7EXAMPLE inside".into(),
            None,
            false,
            false,
        )
        .await;
    assert!(rejected.is_err());

    // Delete forgets the note.
    assert!(h.engine.delete_memory_note(&note.id).await.unwrap());
    let hits = h
        .engine
        .list_memory_notes(Some("clippy".into()), None)
        .await
        .unwrap();
    assert!(hits.is_empty());
}
