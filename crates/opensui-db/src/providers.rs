use chrono::{DateTime, Utc};
use opensui_protocol::{ProviderAuthMethod, ProviderAuthState, ProviderInstance};
use sqlx::Row;

use crate::error::{DbError, DbResult};
use crate::pool::Database;
use crate::repos::{parse_dt, parse_opt_dt};

impl Database {
    /// Create one non-secret provider instance. When it is marked default, sibling
    /// defaults for the same provider are cleared in the same immediate transaction so
    /// the single-default invariant cannot be split by concurrent writers.
    pub async fn create_provider_instance(
        &self,
        instance: &ProviderInstance,
    ) -> DbResult<ProviderInstance> {
        validate_provider_instance(instance)?;
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        if instance.is_default {
            sqlx::query(
                "UPDATE provider_instances SET is_default = 0, updated_at = ? WHERE provider_id = ?",
            )
            .bind(instance.updated_at.to_rfc3339())
            .bind(&instance.provider_id)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query(
            r#"
            INSERT INTO provider_instances (
                id, provider_id, display_name, auth_method, auth_state, account_label,
                base_url, default_model, default_reasoning_effort, enabled, is_default,
                has_api_key, api_key_env_var, last_checked_at, last_error, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&instance.id)
        .bind(&instance.provider_id)
        .bind(&instance.display_name)
        .bind(instance.auth_method.as_str())
        .bind(instance.auth_state.as_str())
        .bind(&instance.account_label)
        .bind(&instance.base_url)
        .bind(&instance.default_model)
        .bind(&instance.default_reasoning_effort)
        .bind(instance.enabled as i64)
        .bind(instance.is_default as i64)
        .bind(instance.has_api_key as i64)
        .bind(&instance.api_key_env_var)
        .bind(instance.last_checked_at.map(|d| d.to_rfc3339()))
        .bind(&instance.last_error)
        .bind(instance.created_at.to_rfc3339())
        .bind(instance.updated_at.to_rfc3339())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        self.get_provider_instance(&instance.id).await
    }

    pub async fn get_provider_instance(&self, instance_id: &str) -> DbResult<ProviderInstance> {
        let row = sqlx::query("SELECT * FROM provider_instances WHERE id = ?")
            .bind(instance_id)
            .fetch_optional(self.pool())
            .await?
            .ok_or_else(|| DbError::NotFound(format!("provider instance {instance_id}")))?;
        row_to_provider_instance(row)
    }

    pub async fn list_provider_instances(&self) -> DbResult<Vec<ProviderInstance>> {
        let rows = sqlx::query(
            r#"
            SELECT * FROM provider_instances
            ORDER BY provider_id ASC, enabled DESC, is_default DESC, display_name ASC, created_at ASC
            "#,
        )
        .fetch_all(self.pool())
        .await?;
        rows.into_iter().map(row_to_provider_instance).collect()
    }

    /// Return the enabled operator-selected default for one provider, if one exists.
    pub async fn find_default_provider_instance(
        &self,
        provider_id: &str,
    ) -> DbResult<Option<ProviderInstance>> {
        let row = sqlx::query(
            r#"
            SELECT * FROM provider_instances
            WHERE provider_id = ? AND enabled = 1 AND is_default = 1
            ORDER BY updated_at DESC
            LIMIT 1
            "#,
        )
        .bind(provider_id)
        .fetch_optional(self.pool())
        .await?;
        row.map(row_to_provider_instance).transpose()
    }

    /// Replace one provider instance row. If `instance.is_default` is set, sibling
    /// instances of the same provider are atomically cleared in the same transaction.
    pub async fn update_provider_instance(
        &self,
        instance: &ProviderInstance,
    ) -> DbResult<ProviderInstance> {
        validate_provider_instance(instance)?;
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        if instance.is_default {
            sqlx::query(
                "UPDATE provider_instances SET is_default = 0, updated_at = ? WHERE provider_id = ? AND id != ?",
            )
            .bind(instance.updated_at.to_rfc3339())
            .bind(&instance.provider_id)
            .bind(&instance.id)
            .execute(&mut *tx)
            .await?;
        }
        let result = sqlx::query(
            r#"
            UPDATE provider_instances SET
                provider_id = ?, display_name = ?, auth_method = ?, auth_state = ?,
                account_label = ?, base_url = ?, default_model = ?, default_reasoning_effort = ?,
                enabled = ?, is_default = ?, has_api_key = ?, api_key_env_var = ?,
                last_checked_at = ?, last_error = ?, created_at = ?, updated_at = ?
            WHERE id = ?
            "#,
        )
        .bind(&instance.provider_id)
        .bind(&instance.display_name)
        .bind(instance.auth_method.as_str())
        .bind(instance.auth_state.as_str())
        .bind(&instance.account_label)
        .bind(&instance.base_url)
        .bind(&instance.default_model)
        .bind(&instance.default_reasoning_effort)
        .bind(instance.enabled as i64)
        .bind(instance.is_default as i64)
        .bind(instance.has_api_key as i64)
        .bind(&instance.api_key_env_var)
        .bind(instance.last_checked_at.map(|d| d.to_rfc3339()))
        .bind(&instance.last_error)
        .bind(instance.created_at.to_rfc3339())
        .bind(instance.updated_at.to_rfc3339())
        .bind(&instance.id)
        .execute(&mut *tx)
        .await?;
        if result.rows_affected() == 0 {
            return Err(DbError::NotFound(format!(
                "provider instance {}",
                instance.id
            )));
        }
        tx.commit().await?;
        self.get_provider_instance(&instance.id).await
    }

    /// Persist the non-secret result of a provider authentication probe.
    pub async fn update_provider_instance_auth_probe(
        &self,
        instance_id: &str,
        auth_state: ProviderAuthState,
        account_label: Option<&str>,
        checked_at: DateTime<Utc>,
        last_error: Option<&str>,
    ) -> DbResult<ProviderInstance> {
        let checked = checked_at.to_rfc3339();
        let result = sqlx::query(
            r#"
            UPDATE provider_instances
            SET auth_state = ?, account_label = ?, last_checked_at = ?, last_error = ?, updated_at = ?
            WHERE id = ?
            "#,
        )
        .bind(auth_state.as_str())
        .bind(account_label)
        .bind(&checked)
        .bind(last_error)
        .bind(&checked)
        .bind(instance_id)
        .execute(self.pool())
        .await?;
        if result.rows_affected() == 0 {
            return Err(DbError::NotFound(format!(
                "provider instance {instance_id}"
            )));
        }
        self.get_provider_instance(instance_id).await
    }

    pub async fn set_provider_instance_has_api_key(
        &self,
        instance_id: &str,
        has_api_key: bool,
    ) -> DbResult<ProviderInstance> {
        let result = sqlx::query(
            "UPDATE provider_instances SET has_api_key = ?, updated_at = ? WHERE id = ?",
        )
        .bind(has_api_key as i64)
        .bind(Utc::now().to_rfc3339())
        .bind(instance_id)
        .execute(self.pool())
        .await?;
        if result.rows_affected() == 0 {
            return Err(DbError::NotFound(format!(
                "provider instance {instance_id}"
            )));
        }
        self.get_provider_instance(instance_id).await
    }

    /// Delete an instance only after atomically clearing durable execution references
    /// on threads and agents in the same immediate transaction. SQLite has no foreign
    /// key on this metadata column deliberately; the compensating writes are the invariant.
    pub async fn delete_provider_instance(&self, instance_id: &str) -> DbResult<bool> {
        let now = Utc::now().to_rfc3339();
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query(
            "UPDATE threads SET provider_instance_id = NULL, provider_session_id = NULL, session_epoch = session_epoch + 1, updated_at = ? WHERE provider_instance_id = ?",
        )
        .bind(&now)
        .bind(instance_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE agents SET primary_provider_instance_id = NULL, updated_at = ? WHERE primary_provider_instance_id = ?",
        )
        .bind(&now)
        .bind(instance_id)
        .execute(&mut *tx)
        .await?;
        let result = sqlx::query("DELETE FROM provider_instances WHERE id = ?")
            .bind(instance_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(result.rows_affected() > 0)
    }
}

fn validate_provider_instance(instance: &ProviderInstance) -> DbResult<()> {
    if instance.id.trim().is_empty() || instance.id.len() > 128 {
        return Err(DbError::InvalidInput(
            "provider instance id must be 1..=128 chars".into(),
        ));
    }
    if instance.provider_id.trim().is_empty() || instance.provider_id.len() > 128 {
        return Err(DbError::InvalidInput(
            "provider instance provider_id must be 1..=128 chars".into(),
        ));
    }
    if instance.display_name.trim().is_empty() || instance.display_name.len() > 200 {
        return Err(DbError::InvalidInput(
            "provider instance display_name must be 1..=200 chars".into(),
        ));
    }
    Ok(())
}

fn row_to_provider_instance(row: sqlx::sqlite::SqliteRow) -> DbResult<ProviderInstance> {
    Ok(ProviderInstance {
        id: row.try_get("id")?,
        provider_id: row.try_get("provider_id")?,
        display_name: row.try_get("display_name")?,
        auth_method: ProviderAuthMethod::from_db(&row.try_get::<String, _>("auth_method")?),
        auth_state: ProviderAuthState::from_db(&row.try_get::<String, _>("auth_state")?),
        account_label: row.try_get("account_label")?,
        base_url: row.try_get("base_url")?,
        default_model: row.try_get("default_model")?,
        default_reasoning_effort: row.try_get("default_reasoning_effort")?,
        enabled: row.try_get::<i64, _>("enabled")? != 0,
        is_default: row.try_get::<i64, _>("is_default")? != 0,
        has_api_key: row.try_get::<i64, _>("has_api_key")? != 0,
        api_key_env_var: row.try_get("api_key_env_var")?,
        last_checked_at: parse_opt_dt(row.try_get("last_checked_at")?)?,
        last_error: row.try_get("last_error")?,
        created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
        updated_at: parse_dt(&row.try_get::<String, _>("updated_at")?)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use opensui_protocol::{
        AccessPolicy, BusyMessageMode, CreateAgentRequest, DelegationPolicy, ExecutionRole,
        ProviderAuthMethod, ProviderAuthState, RelationshipToParent, RuntimeInstructionsProfile,
        SuiDropletConfig,
    };
    use uuid::Uuid;

    fn instance(provider_id: &str, label: &str, is_default: bool) -> ProviderInstance {
        let now = Utc::now();
        ProviderInstance {
            id: format!("pinst_{}", Uuid::new_v4().simple()),
            provider_id: provider_id.into(),
            display_name: label.into(),
            auth_method: ProviderAuthMethod::CliHosted,
            auth_state: ProviderAuthState::SignedOut,
            account_label: None,
            base_url: None,
            default_model: Some("default".into()),
            default_reasoning_effort: Some("high".into()),
            enabled: true,
            is_default,
            has_api_key: false,
            api_key_env_var: Some("TEST_API_KEY".into()),
            last_checked_at: None,
            last_error: None,
            created_at: now,
            updated_at: now,
        }
    }

    async fn create_agent(db: &Database, instance_id: Option<String>) -> opensui_protocol::Agent {
        db.create_agent(CreateAgentRequest {
            name: "Provider Test".into(),
            role_title: "Tester".into(),
            execution_role: ExecutionRole::Orchestrator,
            workspace_path: "/tmp/provider-test".into(),
            standing_instructions: String::new(),
            droplet_config: SuiDropletConfig::default(),
            primary_provider: "mock".into(),
            primary_provider_instance_id: instance_id,
            primary_model: "mock-model".into(),
            reasoning_effort: "high".into(),
            backup_models: vec![],
            delegation_policy: DelegationPolicy::default(),
            access_policy: AccessPolicy::AskFirst,
            busy_message_mode: BusyMessageMode::Queue,
            handoff_token_cap: 16_000,
            auto_compact_threshold_pct: 75,
            target_environment_id: None,
        })
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn migration_0015_adds_non_secret_provider_instance_schema_and_execution_columns() {
        let db = Database::connect_in_memory().await.unwrap();
        let migration_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM _sqlx_migrations")
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(migration_count, 35);

        let provider_columns = sqlx::query("PRAGMA table_info(provider_instances)")
            .fetch_all(db.pool())
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.get::<String, _>("name"))
            .collect::<Vec<_>>();
        for required in [
            "id",
            "provider_id",
            "display_name",
            "auth_method",
            "auth_state",
            "enabled",
            "is_default",
            "has_api_key",
            "api_key_env_var",
        ] {
            assert!(
                provider_columns.contains(&required.to_string()),
                "{required}"
            );
        }
        assert!(!provider_columns.iter().any(|name| {
            matches!(
                name.as_str(),
                "api_key" | "secret" | "token" | "access_token" | "refresh_token"
            )
        }));

        let thread_columns = sqlx::query("PRAGMA table_info(threads)")
            .fetch_all(db.pool())
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.get::<String, _>("name"))
            .collect::<Vec<_>>();
        assert!(thread_columns.contains(&"provider_instance_id".to_string()));
        let agent_columns = sqlx::query("PRAGMA table_info(agents)")
            .fetch_all(db.pool())
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.get::<String, _>("name"))
            .collect::<Vec<_>>();
        assert!(agent_columns.contains(&"primary_provider_instance_id".to_string()));

        let index_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name IN ('idx_provider_instances_provider_enabled', 'idx_threads_project_updated')",
        )
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(index_count, 2);
        let unique_default_index: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'provider_instances_one_default_per_provider'",
        )
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(unique_default_index, 1);
    }

    #[tokio::test]
    async fn migration_0016_unique_partial_index_enforces_one_default_per_provider() {
        let db = Database::connect_in_memory().await.unwrap();
        let now = Utc::now().to_rfc3339();
        for (id, is_default) in [("pinst_direct_a", 1), ("pinst_direct_b", 0)] {
            sqlx::query(
                "INSERT INTO provider_instances (id, provider_id, display_name, auth_method, auth_state, enabled, is_default, created_at, updated_at) VALUES (?, 'direct-provider', ?, 'cli_hosted', 'signed_out', 1, ?, ?, ?)",
            )
            .bind(id)
            .bind(id)
            .bind(is_default)
            .bind(&now)
            .bind(&now)
            .execute(db.pool())
            .await
            .unwrap();
        }
        let err = sqlx::query(
            "INSERT INTO provider_instances (id, provider_id, display_name, auth_method, auth_state, enabled, is_default, created_at, updated_at) VALUES ('pinst_direct_c', 'direct-provider', 'duplicate default', 'cli_hosted', 'signed_out', 1, 1, ?, ?)",
        )
        .bind(&now)
        .bind(&now)
        .execute(db.pool())
        .await
        .expect_err("second default for the same provider must violate the partial unique index");
        assert!(err.to_string().contains("UNIQUE"), "{err}");

        sqlx::query(
            "INSERT INTO provider_instances (id, provider_id, display_name, auth_method, auth_state, enabled, is_default, created_at, updated_at) VALUES ('pinst_direct_other', 'other-provider', 'other default', 'cli_hosted', 'signed_out', 1, 1, ?, ?)",
        )
        .bind(&now)
        .bind(&now)
        .execute(db.pool())
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn provider_instances_crud_and_single_default_are_atomic() {
        let db = Database::connect_in_memory().await.unwrap();
        let first = instance("claude-code", "Personal", true);
        let second = instance("claude-code", "Work", false);
        let other_provider = instance("codex", "Codex default", true);
        db.create_provider_instance(&first).await.unwrap();
        db.create_provider_instance(&second).await.unwrap();
        db.create_provider_instance(&other_provider).await.unwrap();

        assert_eq!(
            db.find_default_provider_instance("claude-code")
                .await
                .unwrap()
                .map(|i| i.id),
            Some(first.id.clone())
        );

        let mut second_default = second.clone();
        second_default.is_default = true;
        second_default.updated_at = Utc::now();
        db.update_provider_instance(&second_default).await.unwrap();

        assert_eq!(
            db.find_default_provider_instance("claude-code")
                .await
                .unwrap()
                .map(|i| i.id),
            Some(second.id.clone())
        );
        let first_after = db.get_provider_instance(&first.id).await.unwrap();
        assert!(!first_after.is_default);
        let other_after = db.get_provider_instance(&other_provider.id).await.unwrap();
        assert!(other_after.is_default);

        let listed = db.list_provider_instances().await.unwrap();
        assert_eq!(listed.len(), 3);
        assert!(listed.iter().all(|i| i.base_url.is_none()));
    }

    #[tokio::test]
    async fn auth_probe_and_api_key_flag_update_non_secret_metadata() {
        let db = Database::connect_in_memory().await.unwrap();
        let inst = instance("local", "Local endpoint", true);
        db.create_provider_instance(&inst).await.unwrap();
        let checked = Utc::now();
        let updated = db
            .update_provider_instance_auth_probe(
                &inst.id,
                ProviderAuthState::SignedIn,
                Some("http://127.0.0.1:11434/v1"),
                checked,
                None,
            )
            .await
            .unwrap();
        assert_eq!(updated.auth_state, ProviderAuthState::SignedIn);
        assert_eq!(
            updated.account_label.as_deref(),
            Some("http://127.0.0.1:11434/v1")
        );
        assert!(updated.last_checked_at.is_some());

        let keyed = db
            .set_provider_instance_has_api_key(&inst.id, true)
            .await
            .unwrap();
        assert!(keyed.has_api_key);
    }

    #[tokio::test]
    async fn deleting_instance_clears_thread_and_agent_references_atomically() {
        let db = Database::connect_in_memory().await.unwrap();
        let inst = instance("mock", "Mock default", true);
        db.create_provider_instance(&inst).await.unwrap();
        let agent = create_agent(&db, Some(inst.id.clone())).await;
        let thread = db
            .create_thread(
                &agent.id,
                None,
                RelationshipToParent::Root,
                "provider ref",
                RuntimeInstructionsProfile::Worker,
                AccessPolicy::AskFirst,
                "mock",
                "mock-model",
                "high",
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let thread = db
            .update_thread_execution(
                &thread.id,
                "mock",
                Some(&inst.id),
                "mock-model",
                "high",
                false,
                Utc::now(),
            )
            .await
            .unwrap();
        assert_eq!(
            thread.provider_instance_id.as_deref(),
            Some(inst.id.as_str())
        );

        assert!(db.delete_provider_instance(&inst.id).await.unwrap());
        assert!(!db.delete_provider_instance(&inst.id).await.unwrap());
        assert_eq!(
            db.get_agent(&agent.id)
                .await
                .unwrap()
                .primary_provider_instance_id,
            None
        );
        assert_eq!(
            db.get_thread(&thread.id)
                .await
                .unwrap()
                .provider_instance_id,
            None
        );
        assert!(matches!(
            db.get_provider_instance(&inst.id).await,
            Err(DbError::NotFound(_))
        ));
    }
}
