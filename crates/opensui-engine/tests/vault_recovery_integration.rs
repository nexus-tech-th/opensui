use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use opensui_acp::ProviderRegistry;
use opensui_db::Database;
use opensui_engine::applications::{CreateApplicationInput, UpdateApplicationInput};
use opensui_engine::provider_control::{CreateProviderInstanceInput, UpdateProviderInstanceInput};
use opensui_engine::{EngineError, OrchestratorEngine};
use opensui_vault::{RedactionRegistry, SecretBroker, SecretRef, SecretScope};
use serde_json::json;

const OLD_APPLICATION_SECRET: &str = "fixture-old-application-secret-123456";
const NEW_APPLICATION_SECRET: &str = "fixture-new-application-secret-123456";
const OLD_PROVIDER_SECRET: &str = "fixture-old-provider-key-123456";
const NEW_PROVIDER_SECRET: &str = "fixture-new-provider-key-123456";
const FIXED_FAILURE: &str =
    "vault storage recovery is required; the credential operation was not applied";

async fn engine(root: &Path) -> Arc<OrchestratorEngine> {
    let db = Database::connect_file(root.join("state.sqlite"))
        .await
        .unwrap();
    let redaction = RedactionRegistry::new();
    let broker = SecretBroker::new_file_backed(
        root.join("vault.key"),
        root.join("vault-secrets.json"),
        redaction.clone(),
    )
    .unwrap();
    OrchestratorEngine::new_with_security(
        db,
        ProviderRegistry::new(),
        root.join("worktrees"),
        redaction,
        None,
        None,
        None,
        Some(broker),
        Some("fixture-vault-recovery-operator-token".into()),
    )
}

fn vault_entry_ids(root: &Path) -> BTreeSet<String> {
    let text = std::fs::read_to_string(root.join("vault-secrets.json"))
        .unwrap_or_else(|_| "{}".to_string());
    serde_json::from_str::<serde_json::Value>(&text)
        .unwrap()
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect()
}

async fn recovery_ticket_tokens(engine: &OrchestratorEngine) -> Vec<String> {
    sqlx::query_scalar("SELECT sealed_handle FROM vault_recovery_tickets ORDER BY id")
        .fetch_all(engine.db().pool())
        .await
        .unwrap()
}

async fn recovery_ticket_count(engine: &OrchestratorEngine) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM vault_recovery_tickets")
        .fetch_one(engine.db().pool())
        .await
        .unwrap()
}

fn assert_fixed_failure(error: &EngineError, plaintexts: &[&str]) {
    assert!(
        matches!(error, EngineError::VaultRecoveryRequired),
        "expected fixed recovery failure, got {error:?}"
    );
    let rendered = format!("{error} {error:?}");
    assert_eq!(error.to_string(), FIXED_FAILURE);
    for plaintext in plaintexts {
        assert!(!rendered.contains(plaintext));
    }
    assert!(!rendered.contains("osv1."));
    assert!(!rendered.contains("application:"));
    assert!(!rendered.contains("provider_instance:"));
}

#[tokio::test]
async fn application_rotation_recovery_ticket_survives_restart_and_preserves_old_credential() {
    let root = tempfile::tempdir().unwrap();
    let first = engine(root.path()).await;
    let input: CreateApplicationInput = serde_json::from_value(json!({
        "name": "Fixture Notes",
        "transport": "http",
        "url": "http://127.0.0.1/mcp",
        "auth_kind": "api_key",
        "credentials": {"Authorization": OLD_APPLICATION_SECRET},
        "header_prefixes": {"Authorization": "Bearer "}
    }))
    .unwrap();
    let application = first.create_application(input).await.unwrap();
    assert_eq!(recovery_ticket_count(&first).await, 0);

    let old_ref_json: String = sqlx::query_scalar(
        "SELECT secret_ref_json FROM application_credentials WHERE application_id = ? AND credential_key = 'Authorization'",
    )
    .bind(&application.id)
    .fetch_one(first.db().pool())
    .await
    .unwrap();
    let old_ref: SecretRef = serde_json::from_str(&old_ref_json).unwrap();
    let old_id = old_ref.id.clone();
    assert_eq!(
        vault_entry_ids(root.path()),
        BTreeSet::from([old_id.clone()])
    );

    first
        .vault()
        .inject_uncertain_store_recovery_required_with_cleanup_failure();
    let patch: UpdateApplicationInput = serde_json::from_value(json!({
        "credentials": {"Authorization": NEW_APPLICATION_SECRET}
    }))
    .unwrap();
    let error = first
        .update_application(&application.id, patch)
        .await
        .unwrap_err();
    assert_fixed_failure(
        &error,
        &[OLD_APPLICATION_SECRET, NEW_APPLICATION_SECRET, &old_id],
    );

    let tickets = recovery_ticket_tokens(&first).await;
    assert_eq!(tickets.len(), 1);
    assert!(tickets[0].starts_with("osv1."));
    assert!(!tickets[0].contains(NEW_APPLICATION_SECRET));
    assert!(!tickets[0].contains(&old_id));
    let during = vault_entry_ids(root.path());
    assert_eq!(during.len(), 2);
    assert!(during.contains(&old_id));

    let persisted_ref_json: String = sqlx::query_scalar(
        "SELECT secret_ref_json FROM application_credentials WHERE application_id = ? AND credential_key = 'Authorization'",
    )
    .bind(&application.id)
    .fetch_one(first.db().pool())
    .await
    .unwrap();
    assert_eq!(persisted_ref_json, old_ref_json);
    drop(first);

    let restarted = engine(root.path()).await;
    assert_eq!(vault_entry_ids(root.path()).len(), 2);
    let reconciled = restarted.reconcile_vault_recovery_tickets().await.unwrap();
    assert_eq!(reconciled, 1);
    assert_eq!(recovery_ticket_count(&restarted).await, 0);
    assert_eq!(
        vault_entry_ids(root.path()),
        BTreeSet::from([old_id.clone()])
    );

    let scope = SecretScope {
        thread_id: format!("application:{}", application.id),
        agent_id: "application-credential".into(),
        label: "Authorization".into(),
    };
    let preserved = restarted.vault().resolve_secret(&old_ref, &scope).unwrap();
    assert_eq!(preserved, OLD_APPLICATION_SECRET);
}

#[tokio::test]
async fn provider_rotation_recovery_ticket_survives_restart_and_preserves_old_key() {
    let root = tempfile::tempdir().unwrap();
    let first = engine(root.path()).await;
    let input: CreateProviderInstanceInput = serde_json::from_value(json!({
        "provider_id": "local",
        "display_name": "Fixture Local Provider",
        "auth_method": "api_key",
        "base_url": "http://127.0.0.1:11434/v1",
        "api_key": OLD_PROVIDER_SECRET,
        "enabled": true
    }))
    .unwrap();
    let instance = first.create_provider_instance(input).await.unwrap();
    assert_eq!(recovery_ticket_count(&first).await, 0);

    let index_text = std::fs::read_to_string(root.path().join("provider-secret-ids.json")).unwrap();
    let index: serde_json::Value = serde_json::from_str(&index_text).unwrap();
    let old_id = index[&instance.id].as_str().unwrap().to_string();
    assert!(old_id.starts_with("sec_"));
    assert_eq!(
        vault_entry_ids(root.path()),
        BTreeSet::from([old_id.clone()])
    );

    first
        .vault()
        .inject_uncertain_store_recovery_required_with_cleanup_failure();
    let patch: UpdateProviderInstanceInput = serde_json::from_value(json!({
        "api_key": NEW_PROVIDER_SECRET
    }))
    .unwrap();
    let error = first
        .update_provider_instance(&instance.id, patch)
        .await
        .unwrap_err();
    assert_fixed_failure(&error, &[OLD_PROVIDER_SECRET, NEW_PROVIDER_SECRET, &old_id]);

    let tickets = recovery_ticket_tokens(&first).await;
    assert_eq!(tickets.len(), 1);
    assert!(tickets[0].starts_with("osv1."));
    assert!(!tickets[0].contains(NEW_PROVIDER_SECRET));
    assert!(!tickets[0].contains(&old_id));
    let during = vault_entry_ids(root.path());
    assert_eq!(during.len(), 2);
    assert!(during.contains(&old_id));

    let index_after_failure: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(root.path().join("provider-secret-ids.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(index_after_failure[&instance.id].as_str().unwrap(), old_id);
    drop(first);

    let restarted = engine(root.path()).await;
    assert_eq!(vault_entry_ids(root.path()).len(), 2);
    let reconciled = restarted.reconcile_vault_recovery_tickets().await.unwrap();
    assert_eq!(reconciled, 1);
    assert_eq!(recovery_ticket_count(&restarted).await, 0);
    assert_eq!(
        vault_entry_ids(root.path()),
        BTreeSet::from([old_id.clone()])
    );

    let scope_thread = format!("provider_instance:{}", instance.id);
    let preserved = restarted
        .vault()
        .resolve_secret_by_id_for_scope(&old_id, &scope_thread, "system")
        .unwrap();
    assert_eq!(preserved, OLD_PROVIDER_SECRET);
}
