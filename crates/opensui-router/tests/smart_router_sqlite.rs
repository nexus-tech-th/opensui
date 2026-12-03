use chrono::Utc;
use opensui_db::Database;
use opensui_quota::{
    AuthKind, PoolStrategy, ProbeEvidence, ProviderAccount, ProviderHealthState, QuotaRepository,
    QuotaSnapshot, QuotaUnit, QuotaWindow, QuotaWindowKind,
};
use opensui_router::{RouteCandidate, RouteRequest, RouterRepository, SmartModelRouter, TaskRole};

fn account(id: &str, provider: &str) -> ProviderAccount {
    let now = Utc::now();
    ProviderAccount {
        id: id.into(),
        provider: provider.into(),
        environment_id: "test".into(),
        label: None,
        email: None,
        workspace_id: None,
        plan: None,
        auth_kind: AuthKind::SubscriptionOAuth,
        credential_ref: None,
        credential_fingerprint: Some(format!("fp-{id}")),
        pool_strategy: PoolStrategy::LeastLoaded,
        interactive_reserve_percent: 20.0,
        enabled: true,
        health_state: ProviderHealthState::Ok,
        health_message: None,
        last_probe_at: None,
        created_at: now,
        updated_at: now,
    }
}

fn window(id: &str, label: &str, used: f64, duration: u32) -> QuotaWindow {
    QuotaWindow {
        id: id.into(),
        kind: QuotaWindowKind::from_duration_mins(Some(duration)),
        label: label.into(),
        used_percent: used,
        resets_at: None,
        window_duration_mins: Some(duration),
        model_ids: None,
        provider_ids: None,
        unit: QuotaUnit::PercentOnly,
        used_amount: None,
        limit_amount: None,
    }
}

fn snapshot(account_id: &str, windows: Vec<QuotaWindow>) -> QuotaSnapshot {
    QuotaSnapshot {
        provider_account_id: account_id.into(),
        checked_at: Utc::now(),
        windows,
        reset_credits: None,
        zero_spend_cap: false,
        evidence: ProbeEvidence::NativeExact,
        staleness_seconds: 0,
        unavailable: None,
        raw_hash: None,
    }
}

fn candidate(
    provider: &str,
    account_id: &str,
    model: &str,
    quota: QuotaSnapshot,
    quality: f64,
) -> RouteCandidate {
    RouteCandidate {
        provider: provider.into(),
        account: account(account_id, provider),
        model: model.into(),
        quality_fit: quality,
        expected_cost_usd: Some(1.0),
        latency_ms: Some(1_000),
        cache_affinity: 0.5,
        reliability: 0.95,
        quota: Some(quota),
        installed: true,
        authenticated: true,
        permission_allowed: true,
        supports_required_capabilities: true,
        known_failure_cooldown: false,
        manual_retry_allowed: false,
        shared_quota_group: Some(format!("{account_id}-shared")),
    }
}

#[tokio::test]
async fn claude_five_hour_exhausted_weekly_partial_routes_to_backup_and_persists_explanation() {
    let db = Database::connect_in_memory().await.unwrap();
    let quota_repo = QuotaRepository::new(db.clone());
    for acct in [
        account("claude-acct", "claude-code"),
        account("codex-acct", "codex"),
    ] {
        quota_repo.upsert_provider_account(&acct).await.unwrap();
    }

    let claude_quota = snapshot(
        "claude-acct",
        vec![
            window("five_hour", "Session · five hour", 100.0, 300),
            window("seven_day", "Weekly", 42.0, 10_080),
        ],
    );
    let codex_quota = snapshot("codex-acct", vec![window("primary", "Primary", 25.0, 300)]);
    let candidates = vec![
        candidate(
            "claude-code",
            "claude-acct",
            "claude-opus",
            claude_quota,
            1.0,
        ),
        candidate("codex", "codex-acct", "gpt-5-codex", codex_quota, 0.8),
    ];

    let router_repo = RouterRepository::new(db);
    let decision = router_repo
        .route_and_persist(
            &SmartModelRouter::default(),
            &RouteRequest {
                task_role: TaskRole::Implementation,
                ..RouteRequest::default()
            },
            &candidates,
            &opensui_quota::BudgetPolicy::default(),
        )
        .await
        .unwrap();

    assert_eq!(decision.chosen_provider, "codex");
    assert_eq!(decision.created_by, "system");
    assert_eq!(router_repo.decision_count().await.unwrap(), 1);
    let claude_eval = decision
        .explanation
        .candidates
        .iter()
        .find(|evaluation| evaluation.provider == "claude-code")
        .unwrap();
    assert!(!claude_eval.admitted);
    assert!(claude_eval
        .reject_reasons
        .iter()
        .any(|reason| reason.contains("exhausted")));
    // The 42% weekly window is retained in the explanation inputs but is not itself treated as exhausted.
    let stored = router_repo
        .latest_decision_summary()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.1, "codex/gpt-5-codex");
}
