use std::path::Path;
use std::sync::Arc;

use axum::body::to_bytes;
use axum::http::{Method, StatusCode};
use opensui_acp::ProviderRegistry;
use opensui_db::Database;
use opensui_engine::OrchestratorEngine;
use opensui_server::build_router_with_web_dist;
use opensui_vault::RedactionRegistry;
use serde_json::{json, Value};
use tower::ServiceExt;

const TOKEN: &str = "2222222222222222222222222222222222222222222222222222222222222222";

fn init_repo(path: &Path) {
    std::fs::create_dir_all(path.join("scripts")).unwrap();
    std::fs::write(
        path.join("scripts/eval.sh"),
        "#!/bin/sh\necho OPENSUI_METRIC=42.5\n",
    )
    .unwrap();
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.name", "OpenSUI Test"],
        vec!["config", "user.email", "test@opensui.local"],
        vec!["add", "."],
        vec!["commit", "-m", "init"],
    ] {
        assert!(std::process::Command::new("git")
            .current_dir(path)
            .args(&args)
            .output()
            .unwrap()
            .status
            .success());
    }
}

async fn req(
    router: &axum::Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, String) {
    let builder = axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header("host", "127.0.0.1:4310")
        .header("authorization", format!("Bearer {TOKEN}"))
        .header("content-type", "application/json");
    let request = match body {
        Some(v) => builder.body(axum::body::Body::from(v.to_string())).unwrap(),
        None => builder.body(axum::body::Body::empty()).unwrap(),
    };
    let resp = router.clone().oneshot(request).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

#[tokio::test]
async fn rsi_http_endpoints_end_to_end_and_security_codes() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();

    let db = Database::connect_in_memory().await.unwrap();
    let redaction = RedactionRegistry::new();
    let secret = "rsi_http_secret_leak_check_777";
    redaction.register_secret(secret);
    let engine = OrchestratorEngine::new_with_security(
        db,
        ProviderRegistry::new(),
        tmp.path().join("worktrees"),
        redaction,
        None,
        None,
        None,
        None,
        Some(TOKEN.to_string()),
    );
    let dist = tmp.path().join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<!doctype html>").unwrap();
    let router = build_router_with_web_dist(Arc::clone(&engine), Some(dist));

    // (a) Reject goal creation when raw registered secret appears in evaluator_command or hard_invariants (400),
    //     and verify nothing was persisted to SQLite.
    let (status, body) = req(
        &router,
        Method::POST,
        "/api/rsi/goals",
        Some(json!({
            "repo_path": repo_path,
            "title": "Secret Command",
            "objective_md": "Should fail closed",
            "metric_name": "throughput",
            "metric_direction": "MAXIMIZE",
            "evaluator_command": format!("OPENSUI_TOKEN={secret} sh scripts/eval.sh"),
            "evaluator_paths": ["scripts/eval.sh"]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(!body.contains(secret));
    let persisted_after_reject: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM rsi_goals")
        .fetch_one(engine.db().pool())
        .await
        .unwrap();
    assert_eq!(persisted_after_reject, 0);

    let (status, body) = req(
        &router,
        Method::POST,
        "/api/rsi/goals",
        Some(json!({
            "repo_path": repo_path,
            "title": "Secret Invariant",
            "objective_md": "Should fail closed",
            "metric_name": "throughput",
            "metric_direction": "MAXIMIZE",
            "evaluator_command": "sh scripts/eval.sh",
            "evaluator_paths": ["scripts/eval.sh"],
            "hard_invariants": [format!("TOKEN={secret} true")]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(!body.contains(secret));

    // (b) Create legit goal (201) with secret only in title/objective_md — redacted in DB and HTTP.
    let (status, body) = req(
        &router,
        Method::POST,
        "/api/rsi/goals",
        Some(json!({
            "repo_path": repo_path,
            "title": format!("Latency Quest {secret}"),
            "objective_md": format!("Improve metric safely (no {secret})"),
            "metric_name": "throughput",
            "metric_direction": "MAXIMIZE",
            "target_score": 100.0,
            "evaluator_command": "sh scripts/eval.sh",
            "evaluator_paths": ["scripts/eval.sh"],
            "parallel_candidates": 2,
            "max_generations": 5,
            "plateau_patience": 3,
            "max_budget_usd": 5.0,
            "meta_loop_interval": 2
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(!body.contains(secret));
    let goal: Value = serde_json::from_str(&body).unwrap();
    let goal_id = goal["id"].as_str().unwrap().to_string();
    let stored_obj: String = sqlx::query_scalar("SELECT objective_md FROM rsi_goals WHERE id = ?")
        .bind(&goal_id)
        .fetch_one(engine.db().pool())
        .await
        .unwrap();
    assert!(!stored_obj.contains(secret));

    // List and get goal — verify secrets in title/objective_md are redacted.
    let (status, body) = req(&router, Method::GET, "/api/rsi/goals", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        !body.contains(secret),
        "secret leaked in list goals: {body}"
    );
    let listed: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 1);

    let (status, body) = req(
        &router,
        Method::GET,
        &format!("/api/rsi/goals/{goal_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains(secret), "secret leaked in get goal: {body}");

    // 404 on unknown goal.
    let (status, _) = req(&router, Method::GET, "/api/rsi/goals/rsi_missing", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Pause / resume.
    let (status, body) = req(
        &router,
        Method::POST,
        &format!("/api/rsi/goals/{goal_id}/pause"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let paused: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(paused["status"], "PAUSED");

    let (status, body) = req(
        &router,
        Method::POST,
        &format!("/api/rsi/goals/{goal_id}/resume"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let resumed: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(resumed["status"], "ACTIVE");

    // Step creates Gen 1 pending candidate slots.
    let (status, body) = req(
        &router,
        Method::POST,
        &format!("/api/rsi/goals/{goal_id}/step"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let stepped: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(stepped["goal"]["current_generation"], 1);
    assert_eq!(stepped["candidates"].as_array().unwrap().len(), 2);

    // Reject forged metric_score on register (400).
    let (status, body) = req(
        &router,
        Method::POST,
        &format!("/api/rsi/goals/{goal_id}/candidates"),
        Some(json!({ "hypothesis": "forge", "metric_score": 99999.0 })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // Reject unknown camelCase alias field via deny_unknown_fields (400).
    let (status, body) = req(
        &router,
        Method::POST,
        &format!("/api/rsi/goals/{goal_id}/candidates"),
        Some(json!({ "hypothesis": "alias", "metricScore": 99999.0 })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // Reject non-numeric/boolean/negative cost_usd on evaluate (400).
    let cand_slot = stepped["candidates"][0]["id"].as_str().unwrap().to_string();
    for bad_cost in [json!("5.0"), json!(true), json!(-1.0)] {
        let (status, body) = req(
            &router,
            Method::POST,
            &format!("/api/rsi/goals/{goal_id}/candidates/{cand_slot}/evaluate"),
            Some(json!({ "cost_usd": bad_cost })),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "bad cost {bad_cost}: {body}"
        );
    }

    // Register legit candidate containing a secret in metadata (201) — secret must be redacted.
    let (status, body) = req(
        &router,
        Method::POST,
        &format!("/api/rsi/goals/{goal_id}/candidates"),
        Some(json!({
            "candidate_id": cand_slot,
            "hypothesis": format!("Tune buffer size {secret}"),
            "strategy": "EXPLOIT",
            "provider": format!("claude-{secret}"),
            "model": "sonnet"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(
        !body.contains(secret),
        "secret leaked in register response: {body}"
    );

    // Evaluate candidate (200) -> KEPT with verified score 42.5.
    let (status, body) = req(
        &router,
        Method::POST,
        &format!("/api/rsi/goals/{goal_id}/candidates/{cand_slot}/evaluate"),
        Some(json!({ "cost_usd": 0.25 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let evaluated: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(evaluated["candidate"]["status"], "KEPT");
    assert_eq!(evaluated["candidate"]["metric_score"], 42.5);

    // Promote PENDING slot fails (409).
    let pending_slot = stepped["candidates"][1]["id"].as_str().unwrap().to_string();
    let (status, _) = req(
        &router,
        Method::POST,
        &format!("/api/rsi/goals/{goal_id}/promote/{pending_slot}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // Promote verified KEPT winner succeeds (200).
    let (status, body) = req(
        &router,
        Method::POST,
        &format!("/api/rsi/goals/{goal_id}/promote/{cand_slot}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let promoted: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(promoted["status"], "PROMOTED");

    // Archive endpoint returns goal, candidates, meta_upgrades, provider_stats, next_plan (redacted).
    let (status, body) = req(
        &router,
        Method::GET,
        &format!("/api/rsi/goals/{goal_id}/archive"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains(secret), "secret leaked in archive: {body}");
    let archive: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(archive["candidates"].as_array().unwrap().len(), 2);
    assert!(!archive["provider_stats"].as_array().unwrap().is_empty());
    assert!(archive["next_plan"].is_object());

    // Phase 4: autopilot toggle endpoint (200).
    let (status, body) = req(
        &router,
        Method::POST,
        &format!("/api/rsi/goals/{goal_id}/autopilot"),
        Some(json!({ "enabled": false, "kickoff": false })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let ap: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(ap["goal"]["autopilot_enabled"], false);

    // Phase 4: meta-upgrade apply/reject + CORE_PR_PROPOSAL 403 human gate + Needs You resolve E2E.
    let now_s = chrono::Utc::now().to_rfc3339();
    for (id, kind, target, summary, payload_json, status_str) in [
        (
            "rmu_http_pr",
            "CORE_PR_PROPOSAL",
            "opensui/rsi-http",
            "Approve via human gate",
            "{}",
            "AWAITING_HUMAN",
        ),
        (
            "rmu_http_rej",
            "ROUTING_PRIOR",
            "router:http",
            "Reject routing prior",
            r#"{"provider":"codex","model":"gpt-5"}"#,
            "PROPOSED",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO rsi_meta_upgrades (
                id, goal_id, generation, upgrade_kind, target_ref,
                summary, payload_json, holdout_baseline_score, holdout_candidate_score,
                status, attention_item_id, created_at, updated_at
            ) VALUES (?, ?, 1, ?, ?, ?, ?, NULL, NULL, ?, NULL, ?, ?)"#,
        )
        .bind(id)
        .bind(&goal_id)
        .bind(kind)
        .bind(target)
        .bind(summary)
        .bind(payload_json)
        .bind(status_str)
        .bind(&now_s)
        .bind(&now_s)
        .execute(engine.db().pool())
        .await
        .unwrap();
    }

    // Non-human apply of CORE_PR_PROPOSAL -> 403 FORBIDDEN.
    let (status, body) = req(
        &router,
        Method::POST,
        &format!("/api/rsi/goals/{goal_id}/meta-upgrades/rmu_http_pr/apply"),
        Some(json!({ "approved_by_human": false })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    // Resolve via one-tap Needs You attention endpoint!
    let agent_id = goal["agent_id"].as_str().unwrap();
    let att = engine
        .db()
        .create_attention_item_with_context(
            agent_id,
            None,
            None,
            opensui_protocol::AttentionKind::DiffApproval,
            "RSI Meta-Loop Proposal",
            "Approve core PR",
            &["Approve & promote".into(), "Reject proposal".into()],
            Some(json!({
                "type": "rsi_meta_upgrade",
                "goal_id": goal_id,
                "meta_upgrade_id": "rmu_http_pr",
            })),
        )
        .await
        .unwrap();
    let (status, body) = req(
        &router,
        Method::POST,
        &format!("/api/attention/{}/resolve", att.id),
        Some(json!({ "choice": "Invalid choice" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let (status, body) = req(
        &router,
        Method::POST,
        &format!("/api/attention/{}/resolve", att.id),
        Some(json!({ "choice": "Approve & promote" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let resolved: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(resolved["rsi_action"]["action"], "meta_upgrade_promoted");
    assert_eq!(resolved["rsi_action"]["meta_upgrade"]["status"], "PROMOTED");

    // Double-resolve must conflict (409) and never re-execute.
    let (status, _) = req(
        &router,
        Method::POST,
        &format!("/api/attention/{}/resolve", att.id),
        Some(json!({ "choice": "Approve & promote" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // Phase 4: strict deny_unknown_fields on autopilot / apply / create payloads (400).
    for (uri, body) in [
        (
            format!("/api/rsi/goals/{goal_id}/autopilot"),
            json!({ "enabled": false, "rogue": true }),
        ),
        (
            format!("/api/rsi/goals/{goal_id}/meta-upgrades/rmu_http_pr/apply"),
            json!({ "approved_by_human": false, "rogue": true }),
        ),
        (
            "/api/rsi/goals".to_string(),
            json!({
                "repo_path": repo_path,
                "objective_md": "bad",
                "metric_name": "m",
                "metric_direction": "MAXIMIZE",
                "evaluator_command": "sh scripts/eval.sh",
                "evaluator_paths": ["scripts/eval.sh"],
                "rogue": true
            }),
        ),
    ] {
        let (status, resp_body) = req(&router, Method::POST, &uri, Some(body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {resp_body}");
    }

    // Strict attention payload validation: non-string choice, conflicting choice/option, missing choice (400).
    for bad_payload in [
        json!({ "choice": 42 }),
        json!({ "choice": "Approve & promote", "option": "Reject proposal" }),
        json!({}),
    ] {
        let (status, resp_body) = req(
            &router,
            Method::POST,
            &format!("/api/attention/{}/resolve", att.id),
            Some(bad_payload.clone()),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{bad_payload}: {resp_body}"
        );
    }

    // Reject endpoint works (200) and double-reject conflicts (409).
    let (status, body) = req(
        &router,
        Method::POST,
        &format!("/api/rsi/goals/{goal_id}/meta-upgrades/rmu_http_rej/reject"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rej: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(rej["status"], "REJECTED");
    let (status, _) = req(
        &router,
        Method::POST,
        &format!("/api/rsi/goals/{goal_id}/meta-upgrades/rmu_http_rej/reject"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
}
