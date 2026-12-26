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
            primary_provider_instance_id: None,
            primary_model: "mock-model".into(),
            reasoning_effort: "high".into(),
            backup_models: vec![],
            delegation_policy: Default::default(),
            access_policy: AccessPolicy::AutonomousPr,
            busy_message_mode: BusyMessageMode::Queue,
            handoff_token_cap: 8000,
            auto_compact_threshold_pct: 75,
            target_environment_id: None,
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
            None,
        )
        .await
        .unwrap();
    assert_eq!(second.hop_count, 1);

    // Build the chain to hop 3 with correctly alternating replies (each reply is sent
    // by the addressee of its causation parent), then prove hop 4 is deterministically
    // halted. `second` was beta -> alpha, so alpha replies next.
    let mut parent = second;
    let mut sender = alpha.id.clone();
    let mut recipient = beta.id.clone();
    for i in 2..4u32 {
        parent = h
            .engine
            .send_teammate_message(
                None,
                Some(&sender),
                &recipient,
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
        std::mem::swap(&mut sender, &mut recipient);
    }
    // `parent` was sent by `recipient` (after the final swap `sender` is the addressee),
    // so the next reply correctly comes from the parent's addressee.
    let halted = h
        .engine
        .send_teammate_message(
            None,
            Some(&sender),
            &recipient,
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

// ---------- R7 P0-1: server-bound teammate anti-loop regression tests ----------

/// Worker A → B → A → B → A where every agent reply omits `causation_id`. The
/// server-bound executing-turn causation context must still thread the chain, so hop 4
/// is deterministically halted in Rust instead of looping forever.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn teammate_chain_without_causation_id_still_halts_at_hop_four() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();

    // The provider callback performs the agent's reply during its own turn, exactly as
    // a real agent would through MCP. `block_in_place`+`block_on` is safe because this
    // test runs a multi-threaded runtime and the nested send never touches the turn lease.
    let engine_slot: Arc<Mutex<Option<Arc<OrchestratorEngine>>>> = Arc::new(Mutex::new(None));
    type AgentIds = (String, String, String, String);
    let ids_slot: Arc<Mutex<Option<AgentIds>>> = Arc::new(Mutex::new(None));
    let nested_results: Arc<Mutex<Vec<(u32, TeammateMessageStatus)>>> =
        Arc::new(Mutex::new(Vec::new()));

    let engine_slot_cb = Arc::clone(&engine_slot);
    let ids_slot_cb = Arc::clone(&ids_slot);
    let nested_cb = Arc::clone(&nested_results);
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(MockProviderAdapter::new(
        "mock",
        "Mock",
        vec!["mock-model".into()],
        Arc::new(move |req| {
            let prompt = req.prompt.clone();
            if prompt.contains("Teammate message from") {
                let engine = engine_slot_cb.lock().unwrap().clone();
                let ids = ids_slot_cb.lock().unwrap().clone();
                if let (Some(engine), Some((alpha, beta, t_alpha, t_beta))) = (engine, ids) {
                    let (target, executing) = if prompt.contains("from Alpha") {
                        (alpha.clone(), t_beta.clone())
                    } else {
                        (beta.clone(), t_alpha.clone())
                    };
                    let from = if prompt.contains("from Alpha") {
                        beta.clone()
                    } else {
                        alpha.clone()
                    };
                    let nested = Arc::clone(&nested_cb);
                    tokio::task::block_in_place(|| {
                        tokio::runtime::Handle::current().block_on(async move {
                            // Deliberately omit causation_id: the server-bound turn
                            // context must carry the chain depth on its own.
                            let record = engine
                                .send_teammate_message(
                                    None,
                                    Some(&from),
                                    &target,
                                    None,
                                    "reply without causation",
                                    None,
                                    false,
                                    None,
                                    Some(&executing),
                                )
                                .await
                                .unwrap();
                            nested
                                .lock()
                                .unwrap()
                                .push((record.hop_count, record.status));
                        });
                    });
                }
            }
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
    *engine_slot.lock().unwrap() = Some(Arc::clone(&engine));

    let (alpha, t_alpha) = agent_and_thread(&engine, &repo_path, "Alpha").await;
    let (beta, t_beta) = agent_and_thread(&engine, &repo_path, "Beta").await;
    *ids_slot.lock().unwrap() = Some((
        alpha.id.clone(),
        beta.id.clone(),
        t_alpha.id.clone(),
        t_beta.id.clone(),
    ));

    // Operator-level initiation: hop 0 wake queued into Beta's mailbox.
    let first = engine
        .send_teammate_message(
            None,
            Some(&alpha.id),
            &beta.id,
            None,
            "initial peer ping",
            None,
            false,
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(first.hop_count, 0);

    engine.start_background_workers();

    // Wait until the chain reaches the hard ceiling (each dispatcher tick is 1s).
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let halted = loop {
        let rows: Vec<(i64, String)> = sqlx::query_as(
            "SELECT hop_count, status FROM teammate_messages ORDER BY created_at ASC",
        )
        .fetch_all(engine.db().pool())
        .await
        .unwrap();
        if rows
            .iter()
            .any(|(hop, status)| *hop >= 4 && status == "REJECTED")
        {
            break rows;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "teammate chain never reached the hop-4 halt; rows: {rows:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    };

    // Exactly one halted message at hop 4, and hops monotonically increased despite
    // every reply omitting causation_id.
    let rejected: Vec<_> = halted.iter().filter(|(_, s)| s == "REJECTED").collect();
    assert_eq!(
        rejected.len(),
        1,
        "exactly one deterministic halt: {halted:?}"
    );
    assert_eq!(rejected[0].0, 4);
    let hops: Vec<i64> = halted.iter().map(|(h, _)| *h).collect();
    assert!(
        hops.windows(2).all(|w| w[1] >= w[0]),
        "hop count must never reset to zero mid-chain: {hops:?}"
    );

    // The halt surfaced a NeedsYou notice instead of queueing another wakeup.
    let attention = engine.db().list_open_attention_items().await.unwrap();
    assert!(attention
        .iter()
        .any(|item| item.title.contains("loop halted")));

    // Nested sends recorded the strictly increasing chain 1,2,3 and the halt at 4.
    let nested = nested_results.lock().unwrap().clone();
    assert!(
        nested.iter().any(|(hop, _)| *hop == 4),
        "hop-4 reply must have been attempted and halted: {nested:?}"
    );
    assert!(
        nested
            .iter()
            .take_while(|(_hop, status)| *status != TeammateMessageStatus::Rejected)
            .all(|(_, status)| *status == TeammateMessageStatus::Queued),
        "pre-ceiling replies must queue normally: {nested:?}"
    );
}

#[tokio::test]
async fn forged_or_foreign_causation_id_is_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let h = harness(&tmp).await;
    let repo_path = repo.to_string_lossy().to_string();
    let (alpha, _ta) = agent_and_thread(&h.engine, &repo_path, "Alpha").await;
    let (beta, _tb) = agent_and_thread(&h.engine, &repo_path, "Beta").await;
    let (gamma, _tg) = agent_and_thread(&h.engine, &repo_path, "Gamma").await;

    // A message addressed to Beta only.
    let to_beta = h
        .engine
        .send_teammate_message(
            None,
            Some(&gamma.id),
            &beta.id,
            None,
            "for beta's eyes",
            None,
            false,
            None,
            None,
        )
        .await
        .unwrap();

    // Alpha tries to use it as a causation parent: not addressed to Alpha -> rejected.
    let forged = h
        .engine
        .send_teammate_message(
            None,
            Some(&alpha.id),
            &gamma.id,
            None,
            "forged lineage",
            None,
            false,
            Some(&to_beta.id),
            None,
        )
        .await;
    assert!(
        matches!(
            forged,
            Err(opensui_engine::EngineError::PermissionDenied(_))
        ),
        "foreign causation must be rejected: {forged:?}"
    );
    let forged_msg = forged.unwrap_err().to_string();

    // A message genuinely addressed to Alpha is a valid causation parent.
    let to_alpha = h
        .engine
        .send_teammate_message(
            None,
            Some(&beta.id),
            &alpha.id,
            None,
            "legitimate ping",
            None,
            false,
            None,
            None,
        )
        .await
        .unwrap();
    let valid = h
        .engine
        .send_teammate_message(
            None,
            Some(&alpha.id),
            &beta.id,
            None,
            "legitimate reply",
            None,
            false,
            Some(&to_alpha.id),
            None,
        )
        .await
        .unwrap();
    assert_eq!(valid.hop_count, 1);
    assert_eq!(valid.status, TeammateMessageStatus::Queued);

    // A nonexistent causation id returns the exact same PermissionDenied error class and
    // message as a foreign causation id (zero existence oracle).
    let missing = h
        .engine
        .send_teammate_message(
            None,
            Some(&alpha.id),
            &beta.id,
            None,
            "phantom parent",
            None,
            false,
            Some("tmm_does_not_exist"),
            None,
        )
        .await;
    assert!(
        matches!(
            missing,
            Err(opensui_engine::EngineError::PermissionDenied(_))
        ),
        "nonexistent causation must return PermissionDenied: {missing:?}"
    );
    assert_eq!(missing.unwrap_err().to_string(), forged_msg);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_memory_posts_and_patches_never_lose_updates_or_lock_index() {
    let tmp = tempfile::tempdir().unwrap();
    let h = harness(&tmp).await;

    let note = h
        .engine
        .create_memory_note(
            "contended note".into(),
            "initial content".into(),
            Some("engineering".into()),
            false,
            false,
        )
        .await
        .unwrap();

    // 8 concurrent PATCHes against the same note plus 8 concurrent POSTs of new notes.
    let mut handles = Vec::new();
    for i in 0..8usize {
        let engine = Arc::clone(&h.engine);
        let id = note.id.clone();
        handles.push(tokio::spawn(async move {
            engine
                .patch_memory_note(&id, json!({"content": format!("patched content {i}")}))
                .await
                .map(|_| ())
        }));
        let engine = Arc::clone(&h.engine);
        handles.push(tokio::spawn(async move {
            engine
                .create_memory_note(
                    format!("concurrent note {i}"),
                    format!("concurrent body {i}"),
                    Some("engineering".into()),
                    false,
                    false,
                )
                .await
                .map(|_| ())
        }));
    }
    let mut failures = Vec::new();
    for handle in handles {
        match handle.await.unwrap() {
            Ok(()) => {}
            Err(err) => failures.push(err.to_string()),
        }
    }
    assert!(
        failures.is_empty(),
        "concurrent memory writes must never fail with lost updates or index locks: {failures:?}"
    );
    for failure in &failures {
        assert!(!failure.contains("index.lock"));
        assert!(!failure.contains("unrelated paths are already staged"));
    }

    // Every concurrent POST is durably visible; nothing was lost.
    let notes = h
        .engine
        .list_memory_notes(None, Some("engineering".into()))
        .await
        .unwrap();
    for i in 0..8usize {
        assert!(
            notes
                .iter()
                .any(|n| n.title == format!("concurrent note {i}")),
            "missing concurrent note {i}"
        );
    }
    // The contended note survived with one of the patched contents (serialized, never blank).
    let contended = notes.iter().find(|n| n.id == note.id).unwrap();
    assert!(contended.content.starts_with("patched content"));
}

// ---------- R7 P1-2/P1-3/P2-1/P2-2 regression tests ----------

#[tokio::test]
async fn short_secrets_are_rejected_at_fulfill() {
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
            "tiny-secret",
            "short secret test",
            None,
        )
        .await
        .unwrap();
    // A 5-byte secret must be rejected: redaction protection cannot safely guard tiny
    // strings without false positives.
    let err = h.engine.fulfill_secret_request(&request.id, "12345").await;
    assert!(err.is_err(), "5-byte secret must be rejected");
    assert!(
        err.unwrap_err().to_string().contains("at least 6 bytes"),
        "rejection must explain the redaction rationale"
    );
    // Whitespace-padded short secrets (including interior whitespace) must not bypass the minimum.
    for padded in ["  123  ", "\t12345\n", "      ", "ab    cd", "a b c d e"] {
        let padded_err = h.engine.fulfill_secret_request(&request.id, padded).await;
        assert!(
            padded_err.is_err(),
            "whitespace-padded secret {padded:?} must be rejected"
        );
    }
    // The request stays pending so the user can retry with a real secret.
    let still = h.engine.db().get_secret_request(&request.id).await.unwrap();
    assert_eq!(still.status, SecretRequestStatus::Pending);

    // A valid secret with surrounding whitespace fulfills and redacts BOTH the literal
    // and its canonical trimmed form.
    let ok = h
        .engine
        .fulfill_secret_request(&request.id, "  padded-secret-123456  ")
        .await
        .unwrap();
    assert_eq!(ok.status, SecretRequestStatus::Fulfilled);
    let scrubbed = h
        .engine
        .redaction()
        .redact_text("canonical token is padded-secret-123456 in log");
    assert!(
        !scrubbed.contains("padded-secret-123456"),
        "canonical trimmed secret must be redacted: {scrubbed}"
    );
}

#[tokio::test]
async fn expired_secret_requests_cannot_be_fulfilled_and_leave_no_orphan() {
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
            "expiring",
            "expiry race test",
            Some(60),
        )
        .await
        .unwrap();
    // Force expiry directly in SQL, simulating the race where the request expires
    // between the engine pre-check and the atomic update.
    sqlx::query("UPDATE secret_requests SET expires_at = ? WHERE id = ?")
        .bind((chrono::Utc::now() - chrono::Duration::seconds(5)).to_rfc3339())
        .bind(&request.id)
        .execute(h.engine.db().pool())
        .await
        .unwrap();
    let err = h
        .engine
        .fulfill_secret_request(&request.id, "valid-length-secret")
        .await;
    assert!(err.is_err(), "expired request must not fulfill");
    // The row is still pending-expired, never fulfilled, and carries no secret_ref.
    let row = h.engine.db().get_secret_request(&request.id).await.unwrap();
    assert_eq!(row.status, SecretRequestStatus::Pending);
    assert!(row.secret_ref.is_none());
}

#[tokio::test]
async fn fork_redacts_registered_secret_in_source_thread_title() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let h = harness(&tmp).await;
    let canary = "sk-fork-title-canary-never-copy";
    h.engine.redaction().register_secret(canary);
    let (agent, _t) = agent_and_thread(&h.engine, &repo.to_string_lossy(), "Wave4E").await;
    let source = h
        .engine
        .create_root_thread(
            &agent.id,
            &format!("deploy with {canary}"),
            Some(&repo.to_string_lossy()),
        )
        .await
        .unwrap();
    h.engine
        .db()
        .append_message(
            &source.id,
            MessageRole::User,
            CreatedBy::User,
            "work on the deployment",
            json!({}),
        )
        .await
        .unwrap();

    let forked = h
        .engine
        .fork_thread_context(&source.id, None, None)
        .await
        .unwrap();
    assert!(
        !forked.title.contains(canary),
        "forked thread title must not carry the registered secret: {}",
        forked.title
    );
    let messages = h
        .engine
        .db()
        .list_messages(&forked.id, 0, 10)
        .await
        .unwrap();
    let snapshot = &messages[0].content;
    assert!(
        !snapshot.contains(canary),
        "handoff snapshot must redact the secret-bearing thread title"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plan_mode_mcp_denies_request_secret_and_task_status_is_read_only() {
    use opensui_engine::orchestrator::EngineMcpBackend;
    use opensui_mcp::{JsonRpcRequest, McpServer};

    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let h = harness(&tmp).await;
    let (agent, thread) = agent_and_thread(&h.engine, &repo.to_string_lossy(), "Wave4E").await;
    let mcp = McpServer::new(
        h.engine.mcp_sessions().clone(),
        Arc::new(EngineMcpBackend(Arc::clone(&h.engine))),
    );

    // Plan-mode session token.
    let plan_token = h.engine.mcp_sessions().issue_token_with_mode(
        &thread.id,
        &agent.id,
        RuntimeInstructionsProfile::Orchestrator,
        AccessPolicy::WorkspaceOnly,
        InteractionMode::Plan,
    );
    let call = |token: &str, name: &str, args: serde_json::Value| {
        let mcp = mcp.clone();
        let token = token.to_string();
        let name = name.to_string();
        async move {
            mcp.handle_rpc(
                &token,
                JsonRpcRequest {
                    jsonrpc: "2.0".into(),
                    id: Some(json!(1)),
                    method: "tools/call".into(),
                    params: json!({"name": name, "arguments": args}),
                },
            )
            .await
        }
    };

    // request_secret is rejected in Plan mode.
    let resp = call(
        &plan_token,
        "request_secret",
        json!({"label": "plan-secret", "reason": "should be denied"}),
    )
    .await;
    let result = resp.result.clone().unwrap_or_default();
    assert_eq!(
        result["isError"], true,
        "plan-mode request_secret must fail: {result}"
    );
    let text = result["content"][0]["text"].as_str().unwrap_or("");
    assert!(
        text.contains("Plan mode"),
        "error must explain the plan-mode restriction: {text}"
    );
    // And no durable secret request row was created.
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM secret_requests")
        .fetch_one(h.engine.db().pool())
        .await
        .unwrap();
    assert_eq!(rows, 0);

    // task_status in Plan mode must not mutate delivered_at.
    let child = h
        .engine
        .create_root_thread(&agent.id, "child", Some(&repo.to_string_lossy()))
        .await
        .unwrap();
    let task = h
        .engine
        .db()
        .create_delegated_task(
            None,
            &thread.id,
            &child.id,
            DelegationRole::Implementation,
            "delegated work",
            "do the work",
            IsolationMode::Shared,
            &[],
            None,
            0,
            None,
            "mock",
            "mock-model",
            None,
        )
        .await
        .unwrap();
    h.engine
        .db()
        .update_delegated_task_result(
            &task.id,
            WorkState::ResultAvailable,
            Some("finished"),
            Some(&json!({"ok": true})),
            None,
        )
        .await
        .unwrap();

    let resp = call(&plan_token, "task_status", json!({"task_id": task.id})).await;
    let result = resp.result.clone().unwrap_or_default();
    assert!(
        result["isError"].is_null() || result["isError"] == false,
        "read-only task_status must succeed in plan mode: {result}"
    );
    let after_plan = h.engine.db().get_delegated_task(&task.id).await.unwrap();
    assert!(
        after_plan.delivered_at.is_none(),
        "plan-mode task_status must not consume the delivery cursor"
    );

    // Default-mode sessions still mark delivery as before.
    let default_token = h.engine.mcp_sessions().issue_token_with_mode(
        &thread.id,
        &agent.id,
        RuntimeInstructionsProfile::Orchestrator,
        AccessPolicy::WorkspaceOnly,
        InteractionMode::Default,
    );
    let resp = call(&default_token, "task_status", json!({"task_id": task.id})).await;
    assert!(resp.error.is_none());
    let after_default = h.engine.db().get_delegated_task(&task.id).await.unwrap();
    assert!(
        after_default.delivered_at.is_some(),
        "default-mode task_status must retain the original delivery semantics"
    );
}

/// R7b P0-1 regression test: calling MCP `send_teammate_message` with a valid recipient
/// `thread_id` (and omitting `causation_id`) must NEVER switch the executing-thread
/// context lookup to the recipient's inactive thread. The chain must still halt at hop 4.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mcp_send_teammate_message_with_recipient_thread_id_cannot_bypass_hop_limit() {
    use opensui_engine::orchestrator::EngineMcpBackend;
    use opensui_mcp::{JsonRpcRequest, McpServer};

    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();

    let engine_slot: Arc<Mutex<Option<Arc<OrchestratorEngine>>>> = Arc::new(Mutex::new(None));
    type AgentIds = (String, String, String, String, String, String);
    let ids_slot: Arc<Mutex<Option<AgentIds>>> = Arc::new(Mutex::new(None));
    let nested_results: Arc<Mutex<Vec<(u32, String)>>> = Arc::new(Mutex::new(Vec::new()));

    let engine_slot_cb = Arc::clone(&engine_slot);
    let ids_slot_cb = Arc::clone(&ids_slot);
    let nested_cb = Arc::clone(&nested_results);
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(MockProviderAdapter::new(
        "mock",
        "Mock",
        vec!["mock-model".into()],
        Arc::new(move |req| {
            let prompt = req.prompt.clone();
            if prompt.contains("Teammate message from") {
                let engine = engine_slot_cb.lock().unwrap().clone();
                let ids = ids_slot_cb.lock().unwrap().clone();
                if let (Some(engine), Some((alpha, beta, t_alpha, t_beta, tok_alpha, tok_beta))) =
                    (engine, ids)
                {
                    // Exploit attempt: pass the RECIPIENT's thread_id in MCP args and omit
                    // causation_id. Server must still resolve executing context from caller.thread_id.
                    let (caller_tok, target_agent, recipient_thread) =
                        if prompt.contains("from Alpha") {
                            (tok_beta, alpha, t_alpha)
                        } else {
                            (tok_alpha, beta, t_beta)
                        };
                    let nested = Arc::clone(&nested_cb);
                    tokio::task::block_in_place(|| {
                        tokio::runtime::Handle::current().block_on(async move {
                            let mcp = McpServer::new(
                                engine.mcp_sessions().clone(),
                                Arc::new(EngineMcpBackend(Arc::clone(&engine))),
                            );
                            let resp = mcp
                                .handle_rpc(
                                    &caller_tok,
                                    JsonRpcRequest {
                                        jsonrpc: "2.0".into(),
                                        id: Some(json!(1)),
                                        method: "tools/call".into(),
                                        params: json!({
                                            "name": "send_teammate_message",
                                            "arguments": {
                                                "to_agent_id": target_agent,
                                                "thread_id": recipient_thread,
                                                "body": "attempting recipient-thread bypass"
                                            }
                                        }),
                                    },
                                )
                                .await;
                            let result = resp.result.unwrap();
                            assert!(
                                result["isError"].is_null() || result["isError"] == false,
                                "MCP call should return structured message record: {result}"
                            );
                            let payload: serde_json::Value = serde_json::from_str(
                                result["content"][0]["text"].as_str().unwrap(),
                            )
                            .unwrap();
                            nested.lock().unwrap().push((
                                payload["hop_count"].as_u64().unwrap() as u32,
                                payload["status"].as_str().unwrap().to_string(),
                            ));
                        });
                    });
                }
            }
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
    *engine_slot.lock().unwrap() = Some(Arc::clone(&engine));

    let (alpha, t_alpha) = agent_and_thread(&engine, &repo_path, "Alpha").await;
    let (beta, t_beta) = agent_and_thread(&engine, &repo_path, "Beta").await;
    let tok_alpha = engine.mcp_sessions().issue_token(
        &t_alpha.id,
        &alpha.id,
        RuntimeInstructionsProfile::Orchestrator,
        AccessPolicy::WorkspaceOnly,
    );
    let tok_beta = engine.mcp_sessions().issue_token(
        &t_beta.id,
        &beta.id,
        RuntimeInstructionsProfile::Orchestrator,
        AccessPolicy::WorkspaceOnly,
    );
    *ids_slot.lock().unwrap() = Some((
        alpha.id.clone(),
        beta.id.clone(),
        t_alpha.id.clone(),
        t_beta.id.clone(),
        tok_alpha,
        tok_beta,
    ));

    let first = engine
        .send_teammate_message(
            None,
            Some(&alpha.id),
            &beta.id,
            Some(&t_beta.id),
            "initial peer ping",
            None,
            false,
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(first.hop_count, 0);

    engine.start_background_workers();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let halted = loop {
        let rows: Vec<(i64, String)> = sqlx::query_as(
            "SELECT hop_count, status FROM teammate_messages ORDER BY created_at ASC",
        )
        .fetch_all(engine.db().pool())
        .await
        .unwrap();
        if rows
            .iter()
            .any(|(hop, status)| *hop >= 4 && status == "REJECTED")
        {
            break rows;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "MCP recipient-thread bypass test never reached hop-4 halt; rows: {rows:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    };

    let rejected: Vec<_> = halted.iter().filter(|(_, s)| s == "REJECTED").collect();
    assert_eq!(
        rejected.len(),
        1,
        "expected exactly one hop-4 halt: {halted:?}"
    );
    assert_eq!(rejected[0].0, 4);
    let hops: Vec<i64> = halted.iter().map(|(h, _)| *h).collect();
    assert_eq!(
        hops,
        vec![0, 1, 2, 3, 4],
        "hops must strictly increment: {hops:?}"
    );

    let nested = nested_results.lock().unwrap().clone();
    assert_eq!(
        nested.last(),
        Some(&(4, "REJECTED".to_string())),
        "final MCP reply must halt at hop 4: {nested:?}"
    );
}

#[tokio::test]
async fn lowering_agent_access_policy_immediately_caps_existing_threads_and_delegations() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();

    let captured_ceilings = Arc::new(Mutex::new(Vec::<AccessPolicy>::new()));
    let captured_mcp_ceilings = Arc::new(Mutex::new(Vec::<AccessPolicy>::new()));
    let cc = Arc::clone(&captured_ceilings);
    let cm = Arc::clone(&captured_mcp_ceilings);
    let engine_slot: Arc<Mutex<Option<Arc<OrchestratorEngine>>>> = Arc::new(Mutex::new(None));
    let es = Arc::clone(&engine_slot);

    let providers = ProviderRegistry::new();
    providers.register(Arc::new(MockProviderAdapter::new(
        "mock",
        "Mock",
        vec!["mock-model".into()],
        Arc::new(move |req| {
            cc.lock().unwrap().push(req.permission_ceiling);
            if let (Some(tok), Some(eng)) = (
                req.mcp_session_token.as_deref(),
                es.lock().unwrap().as_ref(),
            ) {
                if let Some(claims) = eng.mcp_sessions().resolve(tok) {
                    cm.lock().unwrap().push(claims.permission_ceiling);
                }
            }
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
    *engine_slot.lock().unwrap() = Some(Arc::clone(&engine));

    let agent = engine
        .create_agent(CreateAgentRequest {
            name: "PolicyAgent".into(),
            role_title: "Orchestrator".into(),
            execution_role: ExecutionRole::Orchestrator,
            primary_provider: "mock".into(),
            primary_provider_instance_id: None,
            primary_model: "mock-model".into(),
            reasoning_effort: "medium".into(),
            workspace_path: repo_path.clone(),
            standing_instructions: String::new(),
            access_policy: AccessPolicy::FullAutoMerge,
            busy_message_mode: BusyMessageMode::Queue,
            droplet_config: SuiDropletConfig::default(),
            backup_models: Vec::new(),
            delegation_policy: Default::default(),
            handoff_token_cap: 8000,
            auto_compact_threshold_pct: 75,
            target_environment_id: None,
        })
        .await
        .unwrap();
    let thread = engine
        .create_root_thread(&agent.id, "Existing thread", Some(&repo_path))
        .await
        .unwrap();
    assert_eq!(thread.permission_ceiling, AccessPolicy::FullAutoMerge);

    // Lower the agent's access policy after the thread already exists.
    let patched = engine
        .db()
        .update_agent(&agent.id, &json!({ "access_policy": "WORKSPACE_ONLY" }))
        .await
        .unwrap();
    assert_eq!(patched.access_policy, AccessPolicy::WorkspaceOnly);

    engine
        .execute_turn(&thread.id, "check policy", CreatedBy::User, false)
        .await
        .unwrap();
    assert_eq!(
        captured_ceilings.lock().unwrap().as_slice(),
        &[AccessPolicy::WorkspaceOnly]
    );
    assert_eq!(
        captured_mcp_ceilings.lock().unwrap().as_slice(),
        &[AccessPolicy::WorkspaceOnly]
    );

    // Delegating with a wider policy on that existing thread must now be rejected.
    let err = engine
        .spawn_delegated_task(
            &thread.id,
            DelegateTaskRequest {
                client_request_id: None,
                title: "Too wide".into(),
                task: "Try wider access".into(),
                role: DelegationRole::Implementation,
                mode: DelegationMode::Async,
                target: None,
                isolation: IsolationMode::Shared,
                base_ref: None,
                target_paths: vec!["README.md".into()],
                verify_command: None,
                max_retries: 0,
                requested_access_policy: Some(AccessPolicy::AutonomousPr),
                output_schema: None,
                target_environment_id: None,
                remote_repo_path: None,
            },
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("exceeds parent ceiling"),
        "expected ceiling denial, got: {err}"
    );
}

#[tokio::test]
async fn mcp_submit_output_ask_user_routine_no_update_and_child_failure_redact_secrets() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();

    let custom_secret = "custom-vault-secret-value-xyz987654";
    let ghp_secret = "ghp_1234567890abcdefghijklmnopqrstuv1234";

    let providers = ProviderRegistry::new();
    let cs = custom_secret.to_string();
    let gs = ghp_secret.to_string();
    providers.register(Arc::new(MockProviderAdapter::new(
        "mock",
        "Mock",
        vec!["mock-model".into()],
        Arc::new(move |_req| {
            Err(opensui_acp::ProviderError::ExecutionFailed {
                provider: "mock".into(),
                message: format!("stderr leaked {cs} and {gs}"),
            })
        }),
    )));
    let redaction = RedactionRegistry::new();
    redaction.register_secret(custom_secret);
    let db = Database::connect_in_memory().await.unwrap();
    let engine = OrchestratorEngine::new(
        db,
        providers,
        tmp.path().join("daemon").join("worktrees"),
        redaction,
        None,
    );
    let mut ws_rx = engine.subscribe_ws();
    let (agent, parent) = agent_and_thread(&engine, &repo_path, "RedactionAgent").await;

    let task = engine
        .spawn_delegated_task(
            &parent.id,
            DelegateTaskRequest {
                client_request_id: None,
                title: "Child worker".into(),
                task: "Do work".into(),
                role: DelegationRole::General,
                mode: DelegationMode::Async,
                target: None,
                isolation: IsolationMode::Shared,
                base_ref: None,
                target_paths: vec!["README.md".into()],
                verify_command: None,
                max_retries: 0,
                requested_access_policy: None,
                output_schema: None,
                target_environment_id: None,
                remote_repo_path: None,
            },
        )
        .await
        .unwrap();

    let worker_tok = engine.mcp_sessions().issue_token(
        &task.child_thread_id,
        &agent.id,
        RuntimeInstructionsProfile::Worker,
        AccessPolicy::WorkspaceOnly,
    );
    let routine_tok = engine.mcp_sessions().issue_token(
        &parent.id,
        &agent.id,
        RuntimeInstructionsProfile::Routine,
        AccessPolicy::WorkspaceOnly,
    );
    let mcp = opensui_mcp::McpServer::new(engine.mcp_sessions().clone(), engine.clone());

    let submit_resp = mcp
        .handle_rpc(
            &worker_tok,
            opensui_mcp::JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(1)),
                method: "tools/call".into(),
                params: json!({
                    "name": "submit_output",
                    "arguments": { "output": { "token": ghp_secret, "vault": custom_secret } }
                }),
            },
        )
        .await;
    assert!(submit_resp.error.is_none());

    let ask_resp = mcp
        .handle_rpc(
            &worker_tok,
            opensui_mcp::JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(2)),
                method: "tools/call".into(),
                params: json!({
                    "name": "ask_user",
                    "arguments": {
                        "title": format!("Approve {ghp_secret}"),
                        "summary": format!("Found {custom_secret}"),
                        "options": [format!("Use {ghp_secret}"), "Cancel"]
                    }
                }),
            },
        )
        .await;
    assert!(ask_resp.error.is_none());

    let quiet_resp = mcp
        .handle_rpc(
            &routine_tok,
            opensui_mcp::JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(3)),
                method: "tools/call".into(),
                params: json!({
                    "name": "routine_no_update",
                    "arguments": { "note": format!("quiet {ghp_secret} {custom_secret}") }
                }),
            },
        )
        .await;
    assert!(quiet_resp.error.is_none());

    // Run the failing child loop so provider stderr containing secrets enters task summary.
    engine
        .run_delegated_child_closed_loop(&task.id, &repo_path)
        .await
        .unwrap();

    let updated_task = engine.db().get_delegated_task(&task.id).await.unwrap();
    let out_json = updated_task.output_json.unwrap().to_string();
    assert!(
        !out_json.contains(ghp_secret),
        "raw ghp in output_json: {out_json}"
    );
    assert!(
        !out_json.contains(custom_secret),
        "raw vault secret in output_json: {out_json}"
    );
    assert!(out_json.contains("[REDACTED"));

    let summary = updated_task.summary.unwrap_or_default();
    assert!(
        !summary.contains(ghp_secret),
        "raw ghp in child summary: {summary}"
    );
    assert!(
        !summary.contains(custom_secret),
        "raw vault secret in child summary: {summary}"
    );

    let attentions = engine.db().list_open_attention_items().await.unwrap();
    let att_json = serde_json::to_string(&attentions).unwrap();
    assert!(
        !att_json.contains(ghp_secret),
        "raw ghp in attention_items: {att_json}"
    );
    assert!(
        !att_json.contains(custom_secret),
        "raw vault secret in attention_items: {att_json}"
    );

    let events: Vec<String> = sqlx::query_scalar(
        "SELECT payload_json FROM orchestration_events WHERE event_type = 'routine.no_update'",
    )
    .fetch_all(engine.db().pool())
    .await
    .unwrap();
    assert!(!events.is_empty());
    let events_joined = events.join("\n");
    assert!(!events_joined.contains(ghp_secret));
    assert!(!events_joined.contains(custom_secret));

    while let Ok(evt) = ws_rx.try_recv() {
        let serialized = serde_json::to_string(&evt).unwrap();
        assert!(
            !serialized.contains(ghp_secret),
            "raw ghp in WS event: {serialized}"
        );
        assert!(
            !serialized.contains(custom_secret),
            "raw vault secret in WS event: {serialized}"
        );
    }
}

#[tokio::test]
async fn mcp_thread_organize_cannot_exit_plan_mode_on_sibling_thread() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();
    let h = harness(&tmp).await;
    let (agent, main_thread) = agent_and_thread(&h.engine, &repo_path, "PlanGuardAgent").await;
    let sibling = h
        .engine
        .create_root_thread(&agent.id, "Plan sibling", Some(&repo_path))
        .await
        .unwrap();
    // Human puts sibling thread into Plan mode.
    h.engine
        .organize_thread(
            &sibling.id,
            &ThreadOrganizeRequest {
                action: ThreadOrganizeAction::SetInteractionMode,
                snoozed_until: None,
                interaction_mode: Some(InteractionMode::Plan),
            },
        )
        .await
        .unwrap();

    // Non-Plan orchestrator session tries to clear Plan mode on the sibling thread via MCP.
    let tok = h.engine.mcp_sessions().issue_token(
        &main_thread.id,
        &agent.id,
        RuntimeInstructionsProfile::Orchestrator,
        AccessPolicy::FullAutoMerge,
    );
    let mcp = opensui_mcp::McpServer::new(h.engine.mcp_sessions().clone(), h.engine.clone());
    for args in [
        json!({ "thread_id": sibling.id, "action": "set_interaction_mode", "interaction_mode": "default" }),
        json!({ "thread_id": sibling.id, "action": "pin", "interaction_mode": "default" }),
    ] {
        let resp = mcp
            .handle_rpc(
                &tok,
                opensui_mcp::JsonRpcRequest {
                    jsonrpc: "2.0".into(),
                    id: Some(json!(1)),
                    method: "tools/call".into(),
                    params: json!({ "name": "thread_organize", "arguments": args }),
                },
            )
            .await;
        let is_err = resp
            .result
            .as_ref()
            .and_then(|r| r.get("isError"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        assert!(is_err, "MCP must refuse exiting Plan mode: {resp:?}");
    }
    let still_plan = h.engine.db().get_thread(&sibling.id).await.unwrap();
    assert_eq!(still_plan.interaction_mode, InteractionMode::Plan);
}

#[tokio::test]
async fn teammate_hop_count_persists_across_subagent_wakeup_turn_boundary() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();
    let h = harness(&tmp).await;
    let (alpha, t_alpha) = agent_and_thread(&h.engine, &repo_path, "AlphaHop").await;
    let (beta, t_beta) = agent_and_thread(&h.engine, &repo_path, "BetaHop").await;

    // Beta messages Alpha (hop 0); Alpha executes its mailbox wakeup turn.
    let ping = h
        .engine
        .send_teammate_message(
            None,
            Some(&beta.id),
            &alpha.id,
            Some(&t_alpha.id),
            "start chain",
            None,
            true,
            None,
            Some(&t_beta.id),
        )
        .await
        .unwrap();
    assert_eq!(ping.hop_count, 0);

    // Pop and run the teammate wakeup on Alpha's thread.
    let queued = h
        .engine
        .db()
        .pop_next_mailbox(&t_alpha.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(queued.metadata["hop_count"], 0);
    h.engine.start_background_workers();
    // Re-enqueue so the background worker runs with teammate_wake binding.
    let ping2 = h
        .engine
        .send_teammate_message(
            None,
            Some(&beta.id),
            &alpha.id,
            Some(&t_alpha.id),
            "wake with lineage",
            None,
            true,
            None,
            Some(&t_beta.id),
        )
        .await
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let msgs = h
            .engine
            .db()
            .list_latest_messages(&t_alpha.id, 10)
            .await
            .unwrap();
        if msgs.iter().any(|m| m.role == MessageRole::Assistant) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "wakeup turn did not run"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }

    // Now run a subsequent SubagentWakeup turn on Alpha's thread (no explicit teammate_wake).
    h.engine
        .execute_turn(
            &t_alpha.id,
            "child finished",
            CreatedBy::SubagentWakeup,
            false,
        )
        .await
        .unwrap();

    // Replying without causation_id MUST still derive hop 1 (never reset to 0).
    let reply = h
        .engine
        .send_teammate_message(
            None,
            Some(&alpha.id),
            &beta.id,
            Some(&t_beta.id),
            "reply after subagent wakeup",
            None,
            false,
            None,
            Some(&t_alpha.id),
        )
        .await
        .unwrap();
    assert_eq!(
        reply.hop_count, 1,
        "hop count must persist across non-user turn boundaries (ping2={})",
        ping2.id
    );

    // A genuine human turn resets the lineage cleanly.
    h.engine
        .execute_turn(&t_alpha.id, "fresh human request", CreatedBy::User, false)
        .await
        .unwrap();
    let fresh = h
        .engine
        .send_teammate_message(
            None,
            Some(&alpha.id),
            &beta.id,
            Some(&t_beta.id),
            "fresh chain after human turn",
            None,
            false,
            None,
            Some(&t_alpha.id),
        )
        .await
        .unwrap();
    assert_eq!(fresh.hop_count, 0);
}

#[tokio::test]
async fn dropped_turn_future_revokes_mcp_token_and_recovers_thread_state() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();

    struct HangingAdapter {
        captured_token: Arc<Mutex<Option<String>>>,
        entered: Arc<tokio::sync::Notify>,
    }

    #[async_trait::async_trait]
    impl opensui_acp::ProviderAdapter for HangingAdapter {
        fn provider_id(&self) -> &'static str {
            "mock"
        }
        fn capabilities(&self) -> opensui_acp::ProviderCapabilities {
            opensui_acp::ProviderCapabilities {
                provider_id: "mock".into(),
                display_name: "Hanging Mock".into(),
                models: vec!["mock-model".into()],
                supports_resume: true,
                supports_native_compact: false,
                supports_mcp: true,
                binary_available: true,
                installed: true,
                model_details: Vec::new(),
                models_source: Some("static".into()),
            }
        }
        async fn execute_turn(
            &self,
            req: opensui_acp::ProviderTurnRequest,
        ) -> Result<ProviderTurnResponse, opensui_acp::ProviderError> {
            *self.captured_token.lock().unwrap() = req.mcp_session_token.clone();
            self.entered.notify_waiters();
            std::future::pending::<()>().await;
            unreachable!()
        }
    }

    let captured_token = Arc::new(Mutex::new(None));
    let entered = Arc::new(tokio::sync::Notify::new());
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(HangingAdapter {
        captured_token: Arc::clone(&captured_token),
        entered: Arc::clone(&entered),
    }));
    let db = Database::connect_in_memory().await.unwrap();
    let engine = OrchestratorEngine::new(
        db,
        providers,
        tmp.path().join("daemon").join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    let (_agent, thread) = agent_and_thread(&engine, &repo_path, "DropGuardAgent").await;

    let turn_engine = Arc::clone(&engine);
    let tid = thread.id.clone();
    let handle = tokio::spawn(async move {
        let _ = turn_engine
            .execute_turn(&tid, "hang forever", CreatedBy::User, false)
            .await;
    });

    entered.notified().await;
    let tok = captured_token
        .lock()
        .unwrap()
        .clone()
        .expect("token issued");
    assert!(engine.mcp_sessions().resolve(&tok).is_some());

    // Abort/drop the turn future mid-flight (simulating dropped HTTP steer connection).
    handle.abort();
    let _ = handle.await;

    assert!(
        engine.mcp_sessions().resolve(&tok).is_none(),
        "RAII guard must revoke MCP token when turn future is dropped"
    );

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        let current = engine.db().get_thread(&thread.id).await.unwrap();
        if current.work_state == WorkState::Idle {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "thread stayed stuck in {:?}",
            current.work_state
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn fulfilled_secret_request_injects_scoped_env_into_turn_without_leaking() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();

    let captured_secret_env = Arc::new(Mutex::new(
        std::collections::BTreeMap::<String, String>::new(),
    ));
    let captured_prompt = Arc::new(Mutex::new(String::new()));
    let cse = Arc::clone(&captured_secret_env);
    let cp = Arc::clone(&captured_prompt);

    let providers = ProviderRegistry::new();
    providers.register(Arc::new(MockProviderAdapter::new(
        "mock",
        "Mock",
        vec!["mock-model".into()],
        Arc::new(move |req| {
            *cse.lock().unwrap() = req.secret_env.clone();
            *cp.lock().unwrap() = req.prompt.clone();
            Ok(response("deployed safely"))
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
    let (agent, thread) = agent_and_thread(&engine, &repo_path, "SecretEnvAgent").await;

    let req = engine
        .create_secret_request(
            &thread.id,
            &agent.id,
            "Staging Deploy Token",
            "Need deploy token for staging smoke test",
            Some(900),
        )
        .await
        .unwrap();
    let secret_value = "staging_deploy_secret_top_secret_42";
    engine
        .fulfill_secret_request(&req.id, secret_value)
        .await
        .unwrap();

    engine
        .execute_turn(&thread.id, "run deploy", CreatedBy::User, false)
        .await
        .unwrap();

    let env = captured_secret_env.lock().unwrap().clone();
    assert_eq!(
        env.get("OPENSUI_SECRET_STAGING_DEPLOY_TOKEN")
            .map(String::as_str),
        Some(secret_value)
    );
    assert!(!captured_prompt.lock().unwrap().contains(secret_value));
    let messages = engine
        .db()
        .list_latest_messages(&thread.id, 20)
        .await
        .unwrap();
    assert!(!serde_json::to_string(&messages)
        .unwrap()
        .contains(secret_value));
}

#[tokio::test]
async fn teammate_hop_count_propagates_across_thread_send_and_fork() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();
    let h = harness(&tmp).await;
    let (alpha, t_alpha) = agent_and_thread(&h.engine, &repo_path, "AlphaBounce").await;
    let (beta, t_beta) = agent_and_thread(&h.engine, &repo_path, "BetaBounce").await;
    let sibling = h
        .engine
        .create_root_thread(&alpha.id, "Sibling thread", Some(&repo_path))
        .await
        .unwrap();

    // Beta wakes Alpha at hop 0.
    h.engine
        .send_teammate_message(
            None,
            Some(&beta.id),
            &alpha.id,
            Some(&t_alpha.id),
            "wake hop 0",
            None,
            false,
            None,
            Some(&t_beta.id),
        )
        .await
        .unwrap();
    h.engine.start_background_workers();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let msgs = h
            .engine
            .db()
            .list_latest_messages(&t_alpha.id, 10)
            .await
            .unwrap();
        if msgs.iter().any(|m| m.role == MessageRole::Assistant) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "wakeup turn did not run"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }

    // 1. Bouncing through MCP `thread_send` to a sibling thread must propagate hop lineage.
    let tok = h.engine.mcp_sessions().issue_token(
        &t_alpha.id,
        &alpha.id,
        RuntimeInstructionsProfile::Orchestrator,
        AccessPolicy::AutonomousPr,
    );
    let mcp = opensui_mcp::McpServer::new(h.engine.mcp_sessions().clone(), h.engine.clone());
    let send_resp = mcp
        .handle_rpc(
            &tok,
            opensui_mcp::JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(1)),
                method: "tools/call".into(),
                params: json!({
                    "name": "thread_send",
                    "arguments": { "thread_id": sibling.id, "message": "relay to beta" }
                }),
            },
        )
        .await;
    assert!(send_resp.error.is_none());

    let sibling_reply = h
        .engine
        .send_teammate_message(
            None,
            Some(&alpha.id),
            &beta.id,
            Some(&t_beta.id),
            "reply from sibling",
            None,
            false,
            None,
            Some(&sibling.id),
        )
        .await
        .unwrap();
    assert_eq!(
        sibling_reply.hop_count, 1,
        "thread_send to sibling thread must preserve hop lineage"
    );

    // 2. Forking Alpha's thread must ALSO preserve hop lineage.
    let forked = h
        .engine
        .fork_thread_context(&t_alpha.id, Some("Forked hop"), None)
        .await
        .unwrap();
    let fork_reply = h
        .engine
        .send_teammate_message(
            None,
            Some(&alpha.id),
            &beta.id,
            Some(&t_beta.id),
            "reply from fork",
            None,
            false,
            None,
            Some(&forked.id),
        )
        .await
        .unwrap();
    assert_eq!(
        fork_reply.hop_count, 1,
        "fork_thread must preserve hop lineage"
    );
}

#[tokio::test]
async fn aborted_turn_guard_does_not_corrupt_replacement_turn_state() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();

    struct TwoPhaseAdapter {
        call_num: Arc<std::sync::atomic::AtomicUsize>,
        first_entered: Arc<tokio::sync::Notify>,
        second_entered: Arc<tokio::sync::Notify>,
        release_second: Arc<tokio::sync::Notify>,
    }

    #[async_trait::async_trait]
    impl opensui_acp::ProviderAdapter for TwoPhaseAdapter {
        fn provider_id(&self) -> &'static str {
            "mock"
        }
        fn capabilities(&self) -> opensui_acp::ProviderCapabilities {
            opensui_acp::ProviderCapabilities {
                provider_id: "mock".into(),
                display_name: "TwoPhase".into(),
                models: vec!["mock-model".into()],
                supports_resume: true,
                supports_native_compact: false,
                supports_mcp: false,
                binary_available: true,
                installed: true,
                model_details: Vec::new(),
                models_source: Some("static".into()),
            }
        }
        async fn execute_turn(
            &self,
            _req: opensui_acp::ProviderTurnRequest,
        ) -> Result<ProviderTurnResponse, opensui_acp::ProviderError> {
            let n = self
                .call_num
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if n == 0 {
                self.first_entered.notify_waiters();
                std::future::pending::<()>().await;
                unreachable!()
            } else {
                self.second_entered.notify_waiters();
                self.release_second.notified().await;
                Ok(response("replacement complete"))
            }
        }
    }

    let first_entered = Arc::new(tokio::sync::Notify::new());
    let second_entered = Arc::new(tokio::sync::Notify::new());
    let release_second = Arc::new(tokio::sync::Notify::new());
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(TwoPhaseAdapter {
        call_num: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        first_entered: Arc::clone(&first_entered),
        second_entered: Arc::clone(&second_entered),
        release_second: Arc::clone(&release_second),
    }));
    let db = Database::connect_in_memory().await.unwrap();
    let engine = OrchestratorEngine::new(
        db,
        providers,
        tmp.path().join("daemon").join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    let (_agent, thread) = agent_and_thread(&engine, &repo_path, "FenceAgent").await;

    let e1 = Arc::clone(&engine);
    let t1 = thread.id.clone();
    let h1 = tokio::spawn(async move {
        let _ = e1.execute_turn(&t1, "first", CreatedBy::User, false).await;
    });
    first_entered.notified().await;
    h1.abort();
    let _ = h1.await;

    // Immediately launch a replacement turn on the same thread.
    let e2 = Arc::clone(&engine);
    let t2 = thread.id.clone();
    let h2 = tokio::spawn(async move {
        e2.execute_turn(&t2, "second", CreatedBy::User, false)
            .await
            .unwrap()
    });
    second_entered.notified().await;
    // Allow any stale spawned drop task from h1 plenty of time to run.
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    let mid = engine.db().get_thread(&thread.id).await.unwrap();
    assert_eq!(
        mid.work_state,
        WorkState::Working,
        "stale aborted-turn cleanup must never reset an active replacement turn to Idle"
    );
    release_second.notify_waiters();
    h2.await.unwrap();
    let done = engine.db().get_thread(&thread.id).await.unwrap();
    assert_eq!(done.work_state, WorkState::Idle);
}
