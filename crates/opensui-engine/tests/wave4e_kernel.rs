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
                            nested.lock().unwrap().push((record.hop_count, record.status));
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
    *ids_slot.lock().unwrap() = Some((alpha.id.clone(), beta.id.clone(), t_alpha.id.clone(), t_beta.id.clone()));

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
    assert_eq!(rejected.len(), 1, "exactly one deterministic halt: {halted:?}");
    assert_eq!(rejected[0].0, 4);
    let hops: Vec<i64> = halted.iter().map(|(h, _)| *h).collect();
    assert!(
        hops.windows(2).all(|w| w[1] >= w[0]),
        "hop count must never reset to zero mid-chain: {hops:?}"
    );

    // The halt surfaced a NeedsYou notice instead of queueing another wakeup.
    let attention = engine.db().list_open_attention_items().await.unwrap();
    assert!(attention.iter().any(|item| item.title.contains("loop halted")));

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
        matches!(forged, Err(opensui_engine::EngineError::PermissionDenied(_))),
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
        matches!(missing, Err(opensui_engine::EngineError::PermissionDenied(_))),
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
            notes.iter().any(|n| n.title == format!("concurrent note {i}")),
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
        .create_secret_request(&thread.id, &agent.id, "tiny-secret", "short secret test", None)
        .await
        .unwrap();
    // A 5-byte secret must be rejected: redaction protection cannot safely guard tiny
    // strings without false positives.
    let err = h
        .engine
        .fulfill_secret_request(&request.id, "12345")
        .await;
    assert!(err.is_err(), "5-byte secret must be rejected");
    assert!(
        err.unwrap_err().to_string().contains("at least 6 bytes"),
        "rejection must explain the redaction rationale"
    );
    // Whitespace-padded short secrets must not bypass the 6-byte minimum.
    for padded in ["  123  ", "\t12345\n", "      "] {
        let padded_err = h
            .engine
            .fulfill_secret_request(&request.id, padded)
            .await;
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
        .create_secret_request(&thread.id, &agent.id, "expiring", "expiry race test", Some(60))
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
    let messages = h.engine.db().list_messages(&forked.id, 0, 10).await.unwrap();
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
    assert_eq!(rejected.len(), 1, "expected exactly one hop-4 halt: {halted:?}");
    assert_eq!(rejected[0].0, 4);
    let hops: Vec<i64> = halted.iter().map(|(h, _)| *h).collect();
    assert_eq!(hops, vec![0, 1, 2, 3, 4], "hops must strictly increment: {hops:?}");

    let nested = nested_results.lock().unwrap().clone();
    assert_eq!(
        nested.last(),
        Some(&(4, "REJECTED".to_string())),
        "final MCP reply must halt at hop 4: {nested:?}"
    );
}
