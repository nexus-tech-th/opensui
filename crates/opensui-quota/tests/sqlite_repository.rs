use chrono::{Duration, Utc};
use opensui_db::Database;
use opensui_quota::{
    AuthKind, FailureClass, ModelPricing, PoolStrategy, ProbeEvidence, ProviderAccount,
    ProviderHealthState, QuotaRepository, QuotaSnapshot, QuotaUnit, QuotaWindow, QuotaWindowKind,
    UsageLedgerEntry,
};
use uuid::Uuid;

fn now() -> chrono::DateTime<Utc> {
    Utc::now()
}

fn account(id: &str, provider: &str) -> ProviderAccount {
    let now = now();
    ProviderAccount {
        id: id.into(),
        provider: provider.into(),
        environment_id: "test-env".into(),
        label: Some(format!("{provider} test account")),
        email: Some("dev@example.com".into()),
        workspace_id: Some("workspace-1".into()),
        plan: Some("pro".into()),
        auth_kind: AuthKind::SubscriptionOAuth,
        credential_ref: Some("vault://redacted-reference".into()),
        credential_fingerprint: Some("fingerprint-1".into()),
        pool_strategy: PoolStrategy::LeastLoaded,
        interactive_reserve_percent: 20.0,
        enabled: true,
        health_state: ProviderHealthState::Unknown,
        health_message: None,
        last_probe_at: None,
        created_at: now,
        updated_at: now,
    }
}

fn snapshot(account_id: &str, used: f64, evidence: ProbeEvidence) -> QuotaSnapshot {
    let checked_at = now() - Duration::minutes(2);
    QuotaSnapshot {
        provider_account_id: account_id.into(),
        checked_at,
        windows: vec![QuotaWindow {
            id: "primary".into(),
            kind: QuotaWindowKind::Session,
            label: "Primary".into(),
            used_percent: used,
            resets_at: Some(now() + Duration::minutes(30)),
            window_duration_mins: Some(300),
            model_ids: None,
            provider_ids: None,
            unit: QuotaUnit::PercentOnly,
            used_amount: None,
            limit_amount: None,
        }],
        reset_credits: None,
        zero_spend_cap: false,
        evidence,
        staleness_seconds: 0,
        unavailable: None,
        raw_hash: Some("hash-not-secret".into()),
    }
}

async fn create_agent_and_thread(db: &Database) -> (String, String) {
    let agent_id = format!("agt_{}", Uuid::new_v4().simple());
    let thread_id = format!("thr_{}", Uuid::new_v4().simple());
    let now = now().to_rfc3339();
    sqlx::query(
        r#"
        INSERT INTO agents (id, name, role_title, workspace_path, droplet_config_json,
            primary_provider, primary_model, created_at, updated_at)
        VALUES (?, 'Mizu', 'Orchestrator', '/tmp/test', '{}', 'claude-code', 'claude', ?, ?)
        "#,
    )
    .bind(&agent_id)
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT INTO threads (id, agent_id, title, provider, model, created_at, updated_at)
        VALUES (?, ?, 'Main', 'claude-code', 'claude', ?, ?)
        "#,
    )
    .bind(&thread_id)
    .bind(&agent_id)
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await
    .unwrap();
    (agent_id, thread_id)
}

#[tokio::test]
async fn snapshots_persist_latest_and_probe_failure_retains_last_good_account_snapshot() {
    let db = Database::connect_in_memory().await.unwrap();
    let repo = QuotaRepository::new(db.clone());
    let first = account("acct-1", "claude-code");
    let mut second = account("acct-2", "claude-code");
    second.credential_fingerprint = Some("fingerprint-2".into());
    second.email = Some("other@example.com".into());
    repo.upsert_provider_account(&first).await.unwrap();
    repo.upsert_provider_account(&second).await.unwrap();

    let good = snapshot("acct-1", 42.0, ProbeEvidence::NativeExact);
    let snapshot_id = repo.record_snapshot(&good).await.unwrap();
    repo.record_probe_failure("acct-1", ProviderHealthState::ProbeFailed, "network down")
        .await
        .unwrap();

    // A snapshot from another account must never relabel or replace acct-1's last good row.
    let other = snapshot("acct-2", 90.0, ProbeEvidence::NativeExact);
    repo.record_snapshot(&other).await.unwrap();

    let latest = repo.latest_snapshot("acct-1").await.unwrap().unwrap();
    assert_eq!(latest.id, snapshot_id);
    assert_eq!(latest.snapshot.provider_account_id, "acct-1");
    assert_eq!(latest.snapshot.windows[0].used_percent, 42.0);
    assert!(latest.snapshot.staleness_seconds > 0);
    let account = repo.get_provider_account("acct-1").await.unwrap();
    assert_eq!(account.health_state, ProviderHealthState::ProbeFailed);
    assert_eq!(account.health_message.as_deref(), Some("network down"));
}

#[tokio::test]
async fn ledger_dedupes_transcript_replays_and_cost_helpers_attribute_without_mission_fks() {
    let db = Database::connect_in_memory().await.unwrap();
    let repo = QuotaRepository::new(db.clone());
    let (agent_id, thread_id) = create_agent_and_thread(&db).await;
    let acct = account("acct-usage", "claude-code");
    repo.upsert_provider_account(&acct).await.unwrap();

    let claude_record = serde_json::json!({
        "requestId": "req-duplicate",
        "message": {
            "id": "msg-duplicate", "model": "claude-sonnet-4-5",
            "usage": {"input_tokens": 100, "cache_read_input_tokens": 40, "cache_creation_input_tokens": 10, "output_tokens": 30}
        }
    });
    let transcript = opensui_quota::parse_claude_transcript_record(&claude_record).unwrap();
    let mut first =
        UsageLedgerEntry::new(&agent_id, &thread_id, "claude-code", "claude-sonnet-4-5");
    first.provider_account_id = Some("acct-usage".into());
    first.dedupe_key = Some(transcript.dedupe_key.clone());
    first.uncached_input_tokens = transcript.usage.uncached_input_tokens;
    first.cached_input_tokens = transcript.usage.cached_input_tokens;
    first.cache_creation_tokens = transcript.usage.cache_creation_tokens;
    first.output_tokens = transcript.usage.output_tokens;
    first.mission_id = Some("mission-foreign-keyless".into());
    first.parity_item_id = Some("parity-foreign-keyless".into());
    first.ticket_id = Some("ticket-foreign-keyless".into());
    first.pr_url = Some("https://github.com/example/repo/pull/1".into());
    first.cost_usd = 0.25;
    first.cache_savings_usd = 0.02;
    first.cost_source = opensui_quota::CostSource::ProviderReported;

    assert!(repo.insert_usage_ledger_entry(&first).await.unwrap());
    let mut replay = first.clone();
    replay.id = Uuid::new_v4();
    replay.occurred_at = now() + Duration::seconds(1);
    assert!(!repo.insert_usage_ledger_entry(&replay).await.unwrap());
    assert_eq!(repo.usage_ledger_count().await.unwrap(), 1);

    let mission = repo
        .cost_per_mission("mission-foreign-keyless")
        .await
        .unwrap();
    assert_eq!(mission.entry_count, 1);
    assert_eq!(mission.output_tokens, 30);
    let pr = repo
        .cost_per_pr("https://github.com/example/repo/pull/1")
        .await
        .unwrap();
    assert_eq!(pr.total_cost_usd, 0.25);
}

#[tokio::test]
async fn recovery_keys_survive_repository_recreation_and_resume_once() {
    let db = Database::connect_in_memory().await.unwrap();
    let (_agent_id, thread_id) = create_agent_and_thread(&db).await;
    let repo = QuotaRepository::new(db.clone());
    let reset = now() - Duration::seconds(31);

    let first = repo
        .arm_usage_limit_recovery(
            &thread_id,
            "run-1",
            "codex",
            None,
            "gpt-5-codex",
            FailureClass::UsageLimit,
            Some(reset),
            true,
            None,
        )
        .await
        .unwrap();
    let second = repo
        .arm_usage_limit_recovery(
            &thread_id,
            "run-1",
            "codex",
            None,
            "gpt-5-codex",
            FailureClass::UsageLimit,
            Some(reset),
            true,
            None,
        )
        .await
        .unwrap();
    assert_eq!(first.id, second.id);
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM usage_limit_recoveries")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(count, 1);

    // Simulates a server restart: a fresh repository over the same durable SQLite pool
    // sees the same deterministic arm/resume keys and cannot emit the resume twice.
    let restarted_repo = QuotaRepository::new(db.clone());
    let due = restarted_repo
        .due_usage_limit_recoveries(now())
        .await
        .unwrap();
    assert_eq!(due.len(), 1);
    let key = due[0].resume_key.clone().unwrap();
    assert!(restarted_repo
        .mark_recovery_resumed_once(&key)
        .await
        .unwrap());
    assert!(!restarted_repo
        .mark_recovery_resumed_once(&key)
        .await
        .unwrap());
}

#[tokio::test]
async fn pricing_overrides_round_trip_into_engine() {
    let db = Database::connect_in_memory().await.unwrap();
    let repo = QuotaRepository::new(db);
    repo.upsert_price_override(
        Some("custom"),
        "my-model",
        None,
        ModelPricing::new(2.0, 8.0, 0.2, 2.5, 4.0),
    )
    .await
    .unwrap();
    let engine = repo.pricing_engine_with_overrides().await.unwrap();
    let cost = engine
        .price_tokens(
            "my-model",
            opensui_quota::TokenUsage {
                uncached_input_tokens: 1_000_000,
                output_tokens: 1_000_000,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(cost.total_cost_usd, 10.0);
}

#[tokio::test]
async fn pricing_global_migration_normalizes_blank_providers_and_deduplicates() {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .connect("sqlite::memory:")
        .await
        .unwrap();
    sqlx::query(
        "CREATE TABLE usage_price_overrides (id TEXT PRIMARY KEY, provider TEXT, model TEXT NOT NULL)",
    )
    .execute(&pool)
    .await
    .unwrap();
    for (id, provider) in [
        ("null-old", None),
        ("empty-middle", Some("")),
        ("spaces-middle", Some("   ")),
        ("ascii-whitespace-newest", Some("\t\n ")),
    ] {
        sqlx::query(
            "INSERT INTO usage_price_overrides (id, provider, model) VALUES (?, ?, 'model-x')",
        )
        .bind(id)
        .bind(provider)
        .execute(&pool)
        .await
        .unwrap();
    }

    let migration =
        include_str!("../../opensui-db/migrations/0012_pricing_override_global_unique.sql");
    sqlx::raw_sql(migration).execute(&pool).await.unwrap();
    let rows: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT id, provider FROM usage_price_overrides WHERE model = 'model-x'")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, "ascii-whitespace-newest");
    assert_eq!(rows[0].1, None);

    // The partial unique index now treats normalized global rows as one conflict target.
    sqlx::query("INSERT INTO usage_price_overrides (id, provider, model) VALUES ('duplicate', NULL, 'model-x')")
        .execute(&pool)
        .await
        .unwrap_err();
}
