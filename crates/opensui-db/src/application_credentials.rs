use chrono::{DateTime, Utc};
use opensui_protocol::{AccessPolicy, InstalledApplication, InteractionMode};
use sqlx::Row;

use crate::applications::{
    insert_application_row, update_application_row, validate_application_row,
};
use crate::error::{DbError, DbResult};
use crate::pool::Database;
use crate::repos::parse_dt;

/// Opaque binding between one installed application's non-secret wiring metadata and a
/// vault-held credential. `secret_ref_json` is a serialized vault reference, never a secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplicationCredentialBinding {
    pub application_id: String,
    pub credential_key: String,
    pub secret_ref_json: String,
    pub wiring_hash: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Replacement binding input used when credentials are first attached or rotated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewApplicationCredentialBinding {
    pub credential_key: String,
    pub secret_ref_json: String,
    pub wiring_hash: String,
}

/// Explicit operator grant allowing agents to invoke one discovered application tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplicationAgentToolGrant {
    pub application_id: String,
    pub tool_name: String,
    pub wiring_hash: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Database {
    /// Create the non-secret application row and its opaque credential bindings in one
    /// immediate transaction. Either the complete installation becomes visible or none of it does.
    pub async fn create_application_with_credentials(
        &self,
        application: &InstalledApplication,
        bindings: &[NewApplicationCredentialBinding],
    ) -> DbResult<InstalledApplication> {
        validate_application_row(application)?;
        validate_bindings(application, bindings)?;
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        insert_application_row(&mut tx, application).await?;
        insert_bindings(&mut tx, &application.id, bindings).await?;
        tx.commit().await?;
        self.get_application(&application.id).await
    }

    /// Atomically replace an application row and, when `bindings` is `Some`, its complete
    /// credential-binding set. Passing `None` leaves existing bindings untouched for patches
    /// that cannot affect credential validity.
    pub async fn update_application_with_credentials(
        &self,
        application: &InstalledApplication,
        bindings: Option<&[NewApplicationCredentialBinding]>,
    ) -> DbResult<InstalledApplication> {
        self.update_application_with_credentials_and_tool_invalidation(application, bindings, false)
            .await
    }

    /// Atomically update application metadata/credential bindings and optionally erase all
    /// agent tool grants. The erase decision is part of the same immediate transaction so a
    /// crash cannot leave new destination bindings beside stale tool authority.
    pub async fn update_application_with_credentials_and_tool_invalidation(
        &self,
        application: &InstalledApplication,
        bindings: Option<&[NewApplicationCredentialBinding]>,
        invalidate_agent_tools: bool,
    ) -> DbResult<InstalledApplication> {
        self.update_application_at_revision(application, bindings, invalidate_agent_tools, None)
            .await
    }

    /// Apply the operator edit and its credential/grant changes to the revision it was based on.
    pub async fn update_application_at_revision(
        &self,
        application: &InstalledApplication,
        bindings: Option<&[NewApplicationCredentialBinding]>,
        invalidate_agent_tools: bool,
        expected_revision: Option<DateTime<Utc>>,
    ) -> DbResult<InstalledApplication> {
        validate_application_row(application)?;
        if let Some(bindings) = bindings {
            validate_bindings(application, bindings)?;
        }
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let rows_affected = update_application_row(&mut tx, application, expected_revision).await?;
        if rows_affected == 0 {
            if expected_revision.is_some() {
                return Err(DbError::Conflict(
                    "Application changed while saving. Refresh and retry.".into(),
                ));
            }
            return Err(DbError::NotFound(format!("application {}", application.id)));
        }
        if let Some(bindings) = bindings {
            sqlx::query("DELETE FROM application_credentials WHERE application_id = ?")
                .bind(&application.id)
                .execute(&mut *tx)
                .await?;
            insert_bindings(&mut tx, &application.id, bindings).await?;
        }
        if invalidate_agent_tools {
            sqlx::query("DELETE FROM application_agent_tool_grants WHERE application_id = ?")
                .bind(&application.id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        self.get_application(&application.id).await
    }

    /// Read opaque credential bindings for point-of-use resolution. This never returns
    /// plaintext credential material.
    pub async fn list_application_credential_bindings(
        &self,
        application_id: &str,
    ) -> DbResult<Vec<ApplicationCredentialBinding>> {
        let rows = sqlx::query(
            r#"
            SELECT application_id, credential_key, secret_ref_json, wiring_hash, created_at, updated_at
            FROM application_credentials
            WHERE application_id = ?
            ORDER BY credential_key ASC
            "#,
        )
        .bind(application_id)
        .fetch_all(self.pool())
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(ApplicationCredentialBinding {
                    application_id: row.try_get("application_id")?,
                    credential_key: row.try_get("credential_key")?,
                    secret_ref_json: row.try_get("secret_ref_json")?,
                    wiring_hash: row.try_get("wiring_hash")?,
                    created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
                    updated_at: parse_dt(&row.try_get::<String, _>("updated_at")?)?,
                })
            })
            .collect()
    }
    /// List explicit operator tool grants. These rows contain no credential material.
    pub async fn list_application_agent_tool_grants(
        &self,
        application_id: &str,
    ) -> DbResult<Vec<ApplicationAgentToolGrant>> {
        let rows = sqlx::query(
            r#"
            SELECT application_id, tool_name, wiring_hash, created_at, updated_at
            FROM application_agent_tool_grants
            WHERE application_id = ?
            ORDER BY tool_name ASC
            "#,
        )
        .bind(application_id)
        .fetch_all(self.pool())
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(ApplicationAgentToolGrant {
                    application_id: row.try_get("application_id")?,
                    tool_name: row.try_get("tool_name")?,
                    wiring_hash: row.try_get("wiring_hash")?,
                    created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
                    updated_at: parse_dt(&row.try_get::<String, _>("updated_at")?)?,
                })
            })
            .collect()
    }

    /// Read the current grant, application revision and caller's durable policy together.
    pub async fn application_tool_grant_is_current(
        &self,
        application: &InstalledApplication,
        tool_name: &str,
        wiring_hash: &str,
        thread_id: &str,
        agent_id: &str,
    ) -> DbResult<bool> {
        let policy: Option<(String, String, String)> = sqlx::query_as(
            r#"SELECT t.interaction_mode, t.permission_ceiling, caller.access_policy
                FROM applications a
                JOIN application_agent_tool_grants g ON g.application_id = a.id
                JOIN threads t ON t.id = ? AND t.agent_id = ?
                JOIN agents caller ON caller.id = t.agent_id
                WHERE a.id = ? AND a.enabled != 0 AND a.updated_at = ?
                  AND g.tool_name = ? AND g.wiring_hash = ?"#,
        )
        .bind(thread_id)
        .bind(agent_id)
        .bind(&application.id)
        .bind(application.updated_at.to_rfc3339())
        .bind(tool_name)
        .bind(wiring_hash)
        .fetch_optional(self.pool())
        .await?;
        Ok(policy.is_some_and(|(mode, thread, agent)| {
            mode == InteractionMode::Default.as_str()
                && AccessPolicy::from_db(&thread)
                    .stricter(AccessPolicy::from_db(&agent))
                    .permits(AccessPolicy::AutonomousPr)
        }))
    }

    /// Atomically replace operator grants only while the application row is still the exact
    /// metadata snapshot whose discovery was validated by the engine.
    pub async fn replace_application_agent_tools_if_current(
        &self,
        application_id: &str,
        expected_updated_at: DateTime<Utc>,
        tool_names: &[String],
        wiring_hash: &str,
    ) -> DbResult<bool> {
        self.replace_application_agent_tools_if_unchanged(
            application_id,
            expected_updated_at,
            tool_names,
            wiring_hash,
            None,
        )
        .await
    }

    pub async fn replace_application_agent_tools_if_unchanged(
        &self,
        application_id: &str,
        expected_updated_at: DateTime<Utc>,
        tool_names: &[String],
        wiring_hash: &str,
        expected_tools: Option<&[String]>,
    ) -> DbResult<bool> {
        validate_tool_names(tool_names)?;
        validate_wiring_hash(wiring_hash)?;
        if let Some(expected) = expected_tools {
            validate_tool_names(expected)?;
        }
        let expected = expected_updated_at.to_rfc3339();
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let current: Option<String> =
            sqlx::query_scalar("SELECT updated_at FROM applications WHERE id = ?")
                .bind(application_id)
                .fetch_optional(&mut *tx)
                .await?;
        if current.as_deref() != Some(expected.as_str()) {
            return Ok(false);
        }
        if let Some(expected) = expected_tools {
            let stored: Vec<String> = sqlx::query_scalar(
                "SELECT tool_name FROM application_agent_tool_grants
                 WHERE application_id = ? AND wiring_hash = ? ORDER BY tool_name",
            )
            .bind(application_id)
            .bind(wiring_hash)
            .fetch_all(&mut *tx)
            .await?;
            let mut expected: Vec<&str> = expected.iter().map(String::as_str).collect();
            expected.sort_unstable();
            if stored != expected {
                return Ok(false);
            }
        }
        sqlx::query("DELETE FROM application_agent_tool_grants WHERE application_id = ?")
            .bind(application_id)
            .execute(&mut *tx)
            .await?;
        let now = Utc::now().to_rfc3339();
        for tool_name in tool_names {
            sqlx::query(
                r#"
                INSERT INTO application_agent_tool_grants (
                    application_id, tool_name, wiring_hash, created_at, updated_at
                ) VALUES (?, ?, ?, ?, ?)
                "#,
            )
            .bind(application_id)
            .bind(tool_name)
            .bind(wiring_hash)
            .bind(&now)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(true)
    }
}

async fn insert_bindings(
    tx: &mut sqlx::SqliteConnection,
    application_id: &str,
    bindings: &[NewApplicationCredentialBinding],
) -> DbResult<()> {
    let now = Utc::now().to_rfc3339();
    for binding in bindings {
        sqlx::query(
            r#"
            INSERT INTO application_credentials (
                application_id, credential_key, secret_ref_json, wiring_hash, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(application_id)
        .bind(&binding.credential_key)
        .bind(&binding.secret_ref_json)
        .bind(&binding.wiring_hash)
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

fn validate_bindings(
    application: &InstalledApplication,
    bindings: &[NewApplicationCredentialBinding],
) -> DbResult<()> {
    if bindings.len() > 64 {
        return Err(DbError::InvalidInput(
            "application cannot bind more than 64 credentials".into(),
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    for binding in bindings {
        if !seen.insert(binding.credential_key.as_str()) {
            return Err(DbError::InvalidInput(
                "application credential keys must be unique".into(),
            ));
        }
        if !application
            .credential_keys
            .iter()
            .any(|key| key == &binding.credential_key)
        {
            return Err(DbError::InvalidInput(
                "credential binding key must be declared by the application".into(),
            ));
        }
        validate_opaque_text(&binding.credential_key, 128, "credential key")?;
        validate_opaque_text(&binding.secret_ref_json, 4096, "secret reference")?;
        if binding.wiring_hash.len() != 64
            || !binding.wiring_hash.chars().all(|ch| ch.is_ascii_hexdigit())
        {
            return Err(DbError::InvalidInput(
                "credential wiring hash must be a hex digest".into(),
            ));
        }
    }
    Ok(())
}

fn validate_tool_names(tool_names: &[String]) -> DbResult<()> {
    if tool_names.len() > 256 {
        return Err(DbError::InvalidInput(
            "application cannot grant more than 256 tools".into(),
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    for tool_name in tool_names {
        if !seen.insert(tool_name.as_str()) {
            return Err(DbError::InvalidInput(
                "application tool grants must be unique".into(),
            ));
        }
        validate_opaque_text(tool_name, 256, "application tool name")?;
    }
    Ok(())
}

fn validate_wiring_hash(wiring_hash: &str) -> DbResult<()> {
    if wiring_hash.len() != 64 || !wiring_hash.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return Err(DbError::InvalidInput(
            "credential wiring hash must be a hex digest".into(),
        ));
    }
    Ok(())
}

fn validate_opaque_text(value: &str, max_len: usize, label: &str) -> DbResult<()> {
    if value.is_empty()
        || value.len() > max_len
        || value.chars().any(|ch| ch.is_control() || ch == '\u{7f}')
    {
        return Err(DbError::InvalidInput(format!(
            "{label} must be non-empty, bounded, and contain no control characters"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use opensui_protocol::{
        ApplicationAgentAccessMode, ApplicationAuthKind, ApplicationStatus, ApplicationTransport,
    };
    use std::collections::BTreeMap;
    use uuid::Uuid;

    fn application() -> InstalledApplication {
        let now = Utc::now();
        InstalledApplication {
            id: format!("app_{}", Uuid::new_v4().simple()),
            slug: Some("test".into()),
            name: "Test".into(),
            tagline: "test".into(),
            category: "coding".into(),
            transport: ApplicationTransport::Http,
            allow_stdio_network: false,
            url: Some("https://example.com/mcp".into()),
            command: None,
            args: vec![],
            auth_kind: ApplicationAuthKind::ApiKey,
            credential_keys: vec!["Authorization".into()],
            header_prefixes: BTreeMap::from([("Authorization".into(), "Bearer ".into())]),
            has_credentials: true,
            enabled: true,
            status: ApplicationStatus::NotTested,
            agent_access_mode: ApplicationAgentAccessMode::AllAgents,
            allowed_agent_ids: vec![],
            discovered_tools: vec![],
            last_probed_at: None,
            last_error: None,
            created_at: now,
            updated_at: now,
        }
    }

    fn binding() -> NewApplicationCredentialBinding {
        NewApplicationCredentialBinding {
            credential_key: "Authorization".into(),
            secret_ref_json:
                "{\"id\":\"sec_test\",\"mac\":\"mac\",\"expires_at\":\"2030-01-01T00:00:00+00:00\"}"
                    .into(),
            wiring_hash: "a".repeat(64),
        }
    }

    #[tokio::test]
    async fn operator_patch_at_an_old_revision_cannot_erase_a_committed_probe_or_binding() {
        let db = Database::connect_in_memory().await.unwrap();
        let mut previous = application();
        db.create_application_with_credentials(&previous, &[binding()])
            .await
            .unwrap();
        let probe_time = previous.updated_at + chrono::Duration::seconds(1);
        let probed = db
            .update_application_probe_if_current(
                &previous.id,
                previous.updated_at,
                ApplicationStatus::Connected,
                vec![],
                probe_time,
                None,
            )
            .await
            .unwrap()
            .unwrap();
        let revision = previous.updated_at;
        previous.name = "Edited".into();
        previous.updated_at = probe_time + chrono::Duration::seconds(1);
        let lost = db
            .update_application_at_revision(&previous, Some(&[]), true, Some(revision))
            .await;
        assert!(matches!(lost, Err(DbError::Conflict(_))));
        assert_eq!(db.get_application(&previous.id).await.unwrap(), probed);
        assert_eq!(
            db.list_application_credential_bindings(&previous.id)
                .await
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn credential_bindings_are_created_replaced_and_cascade_with_application() {
        let db = Database::connect_in_memory().await.unwrap();
        let app = application();
        let created = db
            .create_application_with_credentials(&app, &[binding()])
            .await
            .unwrap();
        assert_eq!(created.id, app.id);
        assert_eq!(
            db.list_application_credential_bindings(&app.id)
                .await
                .unwrap()
                .len(),
            1
        );

        let mut updated = created.clone();
        updated.updated_at = Utc::now();
        db.update_application_with_credentials(&updated, Some(&[]))
            .await
            .unwrap();
        assert!(db
            .list_application_credential_bindings(&app.id)
            .await
            .unwrap()
            .is_empty());

        db.update_application_with_credentials(&updated, Some(&[binding()]))
            .await
            .unwrap();
        assert_eq!(
            db.list_application_credential_bindings(&app.id)
                .await
                .unwrap()
                .len(),
            1
        );
        assert!(db.delete_application(&app.id).await.unwrap());
        assert!(db
            .list_application_credential_bindings(&app.id)
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn credential_binding_rejects_undeclared_keys_and_never_stores_values() {
        let db = Database::connect_in_memory().await.unwrap();
        let app = application();
        let bad = NewApplicationCredentialBinding {
            credential_key: "unknown".into(),
            ..binding()
        };
        assert!(db
            .create_application_with_credentials(&app, &[bad])
            .await
            .is_err());
        assert!(db.get_application(&app.id).await.is_err());
    }
}
