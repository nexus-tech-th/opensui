use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use opensui_protocol::{
    ApplicationAgentAccessMode, ApplicationAuthKind, ApplicationStatus, ApplicationToolSummary,
    ApplicationTransport, InstalledApplication, MAX_APPLICATION_DISCOVERED_TOOLS_JSON_BYTES,
    MAX_APPLICATION_ERROR_BYTES, MAX_APPLICATION_TOOL_ANNOTATIONS_BYTES,
    MAX_APPLICATION_TOOL_SCHEMA_BYTES,
};
use sqlx::Row;

use crate::error::{DbError, DbResult};
use crate::pool::Database;
use crate::repos::{parse_dt, parse_opt_dt};

/// `updated_at` doubles as the opaque edit revision. Even a backwards clock
/// must give a new revision to each committed change to an application.
pub fn next_application_revision(
    previous: DateTime<Utc>,
    observed: DateTime<Utc>,
) -> DbResult<DateTime<Utc>> {
    if observed > previous {
        return Ok(observed);
    }
    previous
        .checked_add_signed(chrono::Duration::nanoseconds(1))
        .ok_or_else(|| DbError::InvalidInput("application revision is out of range".into()))
}

impl Database {
    /// Create one non-secret installed application row in an immediate write transaction.
    pub async fn create_application(
        &self,
        application: &InstalledApplication,
    ) -> DbResult<InstalledApplication> {
        validate_application(application)?;
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        insert_application_row(&mut tx, application).await?;
        tx.commit().await?;
        self.get_application(&application.id).await
    }

    pub async fn get_application(&self, application_id: &str) -> DbResult<InstalledApplication> {
        let row = sqlx::query("SELECT * FROM applications WHERE id = ?")
            .bind(application_id)
            .fetch_optional(self.pool())
            .await?
            .ok_or_else(|| DbError::NotFound(format!("application {application_id}")))?;
        row_to_application(row)
    }

    pub async fn list_applications(&self) -> DbResult<Vec<InstalledApplication>> {
        let rows = sqlx::query(
            r#"
            SELECT * FROM applications
            ORDER BY enabled DESC, name COLLATE NOCASE ASC, created_at ASC
            "#,
        )
        .fetch_all(self.pool())
        .await?;
        rows.into_iter().map(row_to_application).collect()
    }

    /// List enabled applications visible to one agent. Selected-agent rows are
    /// filtered after JSON decoding rather than by substring matching so an agent
    /// id can never be confused with a prefix/suffix of another id.
    pub async fn list_applications_for_agent(
        &self,
        agent_id: &str,
    ) -> DbResult<Vec<InstalledApplication>> {
        if agent_id.trim().is_empty() || agent_id.len() > 128 {
            return Err(DbError::InvalidInput(
                "agent id must be 1..=128 chars".into(),
            ));
        }
        let rows = sqlx::query(
            r#"
            SELECT * FROM applications
            WHERE enabled != 0
            ORDER BY name COLLATE NOCASE ASC, created_at ASC
            "#,
        )
        .fetch_all(self.pool())
        .await?;
        rows.into_iter()
            .map(row_to_application)
            .filter_map(|row| match row {
                Ok(app)
                    if app.agent_access_mode == ApplicationAgentAccessMode::AllAgents
                        || app
                            .allowed_agent_ids
                            .iter()
                            .any(|allowed| allowed == agent_id) =>
                {
                    Some(Ok(app))
                }
                Ok(_) => None,
                Err(err) => Some(Err(err)),
            })
            .collect()
    }

    /// Replace one application row. Like provider instances, this is a full-row
    /// metadata update: secret values are never represented in the input type.
    pub async fn update_application(
        &self,
        application: &InstalledApplication,
    ) -> DbResult<InstalledApplication> {
        validate_application(application)?;
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let rows_affected = update_application_row(&mut tx, application, None).await?;
        if rows_affected == 0 {
            return Err(DbError::NotFound(format!("application {}", application.id)));
        }
        tx.commit().await?;
        self.get_application(&application.id).await
    }

    /// Persist the non-secret result of an MCP probe atomically.
    pub async fn update_application_probe(
        &self,
        application_id: &str,
        status: ApplicationStatus,
        discovered_tools: Vec<ApplicationToolSummary>,
        probed_at: DateTime<Utc>,
        last_error: Option<&str>,
    ) -> DbResult<InstalledApplication> {
        validate_discovered_tools(&discovered_tools)?;
        validate_last_error(last_error)?;
        let tools_json = serde_json::to_string(&discovered_tools)?;
        let probed = probed_at.to_rfc3339();
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let result = sqlx::query(
            r#"
            UPDATE applications
            SET status = ?, discovered_tools_json = ?, last_probed_at = ?, last_error = ?, updated_at = ?
            WHERE id = ?
            "#,
        )
        .bind(status.as_str())
        .bind(&tools_json)
        .bind(&probed)
        .bind(last_error)
        .bind(&probed)
        .bind(application_id)
        .execute(&mut *tx)
        .await?;
        if result.rows_affected() == 0 {
            return Err(DbError::NotFound(format!("application {application_id}")));
        }
        tx.commit().await?;
        self.get_application(application_id).await
    }

    /// Persist a probe only when the application row is still the exact snapshot that
    /// initiated network/process I/O. A concurrent PATCH/DELETE changes `updated_at` (or
    /// removes the row), causing this method to return `Ok(None)` instead of letting a
    /// stale probe overwrite newer operator intent.
    #[allow(clippy::too_many_arguments)]
    pub async fn update_application_probe_if_current(
        &self,
        application_id: &str,
        expected_updated_at: DateTime<Utc>,
        status: ApplicationStatus,
        discovered_tools: Vec<ApplicationToolSummary>,
        probed_at: DateTime<Utc>,
        last_error: Option<&str>,
    ) -> DbResult<Option<InstalledApplication>> {
        validate_discovered_tools(&discovered_tools)?;
        validate_last_error(last_error)?;
        let tools_json = serde_json::to_string(&discovered_tools)?;
        let probed = probed_at.to_rfc3339();
        let expected = expected_updated_at.to_rfc3339();
        let revision = next_application_revision(expected_updated_at, probed_at)?.to_rfc3339();
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let result = sqlx::query(
            r#"
            UPDATE applications
            SET status = ?, discovered_tools_json = ?, last_probed_at = ?, last_error = ?, updated_at = ?
            WHERE id = ? AND updated_at = ?
            "#,
        )
        .bind(status.as_str())
        .bind(&tools_json)
        .bind(&probed)
        .bind(last_error)
        .bind(&revision)
        .bind(application_id)
        .bind(&expected)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        if result.rows_affected() == 0 {
            return Ok(None);
        }
        self.get_application(application_id).await.map(Some)
    }

    pub async fn application_install_was_revoked(&self, application_id: &str) -> DbResult<bool> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM revoked_application_installs WHERE application_id = ?)",
        )
        .bind(application_id)
        .fetch_one(self.pool())
        .await?)
    }

    pub async fn delete_application(&self, application_id: &str) -> DbResult<bool> {
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let result = sqlx::query("DELETE FROM applications WHERE id = ?")
            .bind(application_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(result.rows_affected() > 0)
    }
}

pub(crate) async fn insert_application_row(
    tx: &mut sqlx::SqliteConnection,
    application: &InstalledApplication,
) -> DbResult<()> {
    let encoded = ApplicationRowEncoding::try_from(application)?;
    sqlx::query(
        r#"
        INSERT INTO applications (
            id, slug, name, tagline, category, transport, url, command, args_json,
            auth_kind, credential_keys_json, header_prefixes_json, has_credentials,
            enabled, status, agent_access_mode, allowed_agent_ids_json,
            discovered_tools_json, last_probed_at, last_error, created_at, updated_at, allow_stdio_network
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        "#,
    )
    .bind(&application.id)
    .bind(&application.slug)
    .bind(&application.name)
    .bind(&application.tagline)
    .bind(&application.category)
    .bind(application.transport.as_str())
    .bind(&application.url)
    .bind(&application.command)
    .bind(&encoded.args_json)
    .bind(application.auth_kind.as_str())
    .bind(&encoded.credential_keys_json)
    .bind(&encoded.header_prefixes_json)
    .bind(application.has_credentials as i64)
    .bind(application.enabled as i64)
    .bind(application.status.as_str())
    .bind(application.agent_access_mode.as_str())
    .bind(&encoded.allowed_agent_ids_json)
    .bind(&encoded.discovered_tools_json)
    .bind(application.last_probed_at.map(|d| d.to_rfc3339()))
    .bind(&application.last_error)
    .bind(application.created_at.to_rfc3339())
    .bind(application.updated_at.to_rfc3339())
    .bind(application.allow_stdio_network)
    .execute(&mut *tx)
    .await?;
    Ok(())
}

pub(crate) async fn update_application_row(
    tx: &mut sqlx::SqliteConnection,
    application: &InstalledApplication,
    expected_revision: Option<DateTime<Utc>>,
) -> DbResult<u64> {
    let encoded = ApplicationRowEncoding::try_from(application)?;
    let result = sqlx::query(
        r#"
        UPDATE applications SET
            slug = ?, name = ?, tagline = ?, category = ?, transport = ?, url = ?,
            command = ?, args_json = ?, auth_kind = ?, credential_keys_json = ?,
            header_prefixes_json = ?, has_credentials = ?, enabled = ?, status = ?,
            agent_access_mode = ?, allowed_agent_ids_json = ?, discovered_tools_json = ?,
            last_probed_at = ?, last_error = ?, created_at = ?, updated_at = ?, allow_stdio_network = ?
        WHERE id = ? AND updated_at = COALESCE(?, updated_at)
        "#,
    )
    .bind(&application.slug)
    .bind(&application.name)
    .bind(&application.tagline)
    .bind(&application.category)
    .bind(application.transport.as_str())
    .bind(&application.url)
    .bind(&application.command)
    .bind(&encoded.args_json)
    .bind(application.auth_kind.as_str())
    .bind(&encoded.credential_keys_json)
    .bind(&encoded.header_prefixes_json)
    .bind(application.has_credentials as i64)
    .bind(application.enabled as i64)
    .bind(application.status.as_str())
    .bind(application.agent_access_mode.as_str())
    .bind(&encoded.allowed_agent_ids_json)
    .bind(&encoded.discovered_tools_json)
    .bind(application.last_probed_at.map(|d| d.to_rfc3339()))
    .bind(&application.last_error)
    .bind(application.created_at.to_rfc3339())
    .bind(application.updated_at.to_rfc3339())
    .bind(application.allow_stdio_network)
    .bind(&application.id)
    .bind(expected_revision.map(|revision| revision.to_rfc3339()))
    .execute(&mut *tx)
    .await?;
    Ok(result.rows_affected())
}

pub(crate) fn validate_application_row(application: &InstalledApplication) -> DbResult<()> {
    validate_application(application)
}

struct ApplicationRowEncoding {
    args_json: String,
    credential_keys_json: String,
    header_prefixes_json: String,
    allowed_agent_ids_json: String,
    discovered_tools_json: String,
}

impl TryFrom<&InstalledApplication> for ApplicationRowEncoding {
    type Error = DbError;

    fn try_from(application: &InstalledApplication) -> Result<Self, Self::Error> {
        Ok(Self {
            args_json: serde_json::to_string(&application.args)?,
            credential_keys_json: serde_json::to_string(&application.credential_keys)?,
            header_prefixes_json: serde_json::to_string(&application.header_prefixes)?,
            allowed_agent_ids_json: serde_json::to_string(&application.allowed_agent_ids)?,
            discovered_tools_json: serde_json::to_string(&application.discovered_tools)?,
        })
    }
}

fn validate_application(application: &InstalledApplication) -> DbResult<()> {
    if application.id.trim().is_empty() || application.id.len() > 128 {
        return Err(DbError::InvalidInput(
            "application id must be 1..=128 chars".into(),
        ));
    }
    if application.name.trim().is_empty() || application.name.len() > 200 {
        return Err(DbError::InvalidInput(
            "application name must be 1..=200 chars".into(),
        ));
    }
    if application.tagline.len() > 300 {
        return Err(DbError::InvalidInput(
            "application tagline must be at most 300 chars".into(),
        ));
    }
    if application.category.trim().is_empty() || application.category.len() > 64 {
        return Err(DbError::InvalidInput(
            "application category must be 1..=64 chars".into(),
        ));
    }
    if let Some(slug) = &application.slug {
        if slug.is_empty()
            || slug.len() > 128
            || !slug
                .chars()
                .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
        {
            return Err(DbError::InvalidInput(
                "application slug must use lowercase letters, digits, and hyphens".into(),
            ));
        }
    }

    match application.transport {
        ApplicationTransport::Http => {
            let url = application
                .url
                .as_deref()
                .ok_or_else(|| DbError::InvalidInput("http application requires a URL".into()))?;
            validate_application_url(url)?;
        }
        ApplicationTransport::Stdio => {
            let command = application.command.as_deref().ok_or_else(|| {
                DbError::InvalidInput("stdio application requires a command".into())
            })?;
            validate_command_text(command, "stdio application command")?;
        }
    }
    if let Some(url) = &application.url {
        validate_application_url(url)?;
    }
    if let Some(command) = &application.command {
        validate_command_text(command, "application command")?;
    }
    if application.args.len() > 64 {
        return Err(DbError::InvalidInput(
            "application cannot have more than 64 arguments".into(),
        ));
    }
    for arg in &application.args {
        validate_command_text(arg, "application argument")?;
    }
    if application.credential_keys.len() > 64 {
        return Err(DbError::InvalidInput(
            "application cannot have more than 64 credential keys".into(),
        ));
    }
    for key in &application.credential_keys {
        validate_metadata_text(key, 128, "credential key")?;
    }
    for (key, prefix) in &application.header_prefixes {
        validate_metadata_text(key, 128, "credential header key")?;
        if !application.credential_keys.iter().any(|known| known == key) {
            return Err(DbError::InvalidInput(
                "header prefix keys must also be listed in credential_keys".into(),
            ));
        }
        // An empty prefix declares a raw HTTP header, such as x-api-key.
        if !prefix.is_empty() {
            validate_metadata_text(prefix, 64, "credential header prefix")?;
        }
    }
    if application.allowed_agent_ids.len() > 1024 {
        return Err(DbError::InvalidInput(
            "application cannot allow more than 1024 selected agents".into(),
        ));
    }
    for agent_id in &application.allowed_agent_ids {
        validate_metadata_text(agent_id, 128, "allowed agent id")?;
    }
    validate_discovered_tools(&application.discovered_tools)?;
    validate_last_error(application.last_error.as_deref())?;
    Ok(())
}

fn json_len(value: &impl serde::Serialize) -> DbResult<usize> {
    serde_json::to_string(value)
        .map(|encoded| encoded.len())
        .map_err(Into::into)
}

fn validate_last_error(last_error: Option<&str>) -> DbResult<()> {
    let Some(error) = last_error else {
        return Ok(());
    };
    if error.len() > MAX_APPLICATION_ERROR_BYTES {
        return Err(DbError::InvalidInput(format!(
            "application last_error must be at most {MAX_APPLICATION_ERROR_BYTES} bytes"
        )));
    }
    if error
        .chars()
        .any(|ch| ch == '\0' || (ch.is_control() && !matches!(ch, '\n' | '\r' | '\t')))
    {
        return Err(DbError::InvalidInput(
            "application last_error contains forbidden control characters".into(),
        ));
    }
    Ok(())
}

fn validate_metadata_value(
    value: Option<&serde_json::Value>,
    max_bytes: usize,
    label: &str,
) -> DbResult<()> {
    let Some(value) = value else { return Ok(()) };
    if !value.is_object() {
        return Err(DbError::InvalidInput(format!(
            "discovered tool {label} must be a JSON object"
        )));
    }
    if json_len(value)? > max_bytes {
        return Err(DbError::InvalidInput(format!(
            "discovered tool {label} must be at most {max_bytes} bytes"
        )));
    }
    Ok(())
}

fn validate_discovered_tools(tools: &[ApplicationToolSummary]) -> DbResult<()> {
    if tools.len() > 256 {
        return Err(DbError::InvalidInput(
            "application cannot persist more than 256 discovered tools".into(),
        ));
    }
    for tool in tools {
        validate_metadata_text(&tool.name, 256, "discovered tool name")?;
        if let Some(description) = &tool.description {
            if description.len() > 16_384 {
                return Err(DbError::InvalidInput(
                    "discovered tool description must be at most 16 KiB".into(),
                ));
            }
        }
        validate_metadata_value(
            tool.input_schema.as_ref(),
            MAX_APPLICATION_TOOL_SCHEMA_BYTES,
            "input schema",
        )?;
        validate_metadata_value(
            tool.output_schema.as_ref(),
            MAX_APPLICATION_TOOL_SCHEMA_BYTES,
            "output schema",
        )?;
        validate_metadata_value(
            tool.annotations.as_ref(),
            MAX_APPLICATION_TOOL_ANNOTATIONS_BYTES,
            "annotations",
        )?;
    }
    if json_len(&tools)? > MAX_APPLICATION_DISCOVERED_TOOLS_JSON_BYTES {
        return Err(DbError::InvalidInput(format!(
            "discovered tool metadata must be at most {MAX_APPLICATION_DISCOVERED_TOOLS_JSON_BYTES} serialized bytes"
        )));
    }
    Ok(())
}

fn validate_metadata_text(value: &str, max_len: usize, label: &str) -> DbResult<()> {
    if value.is_empty()
        || value.len() > max_len
        || value.chars().any(|ch| ch.is_control() || ch == '\u{7f}')
    {
        return Err(DbError::InvalidInput(format!(
            "{label} must be non-empty, at most {max_len} chars, and contain no control characters"
        )));
    }
    Ok(())
}

fn validate_command_text(value: &str, label: &str) -> DbResult<()> {
    if value.is_empty()
        || value.len() > 2048
        || value
            .chars()
            .any(|ch| ch == '\0' || ch == '\n' || ch == '\r')
    {
        return Err(DbError::InvalidInput(format!(
            "{label} must be non-empty and contain no NUL or newline characters"
        )));
    }
    Ok(())
}

/// Reject URL forms that the hardened MCP client forbids and that could smuggle
/// credentials into durable metadata (userinfo/query/fragment). This is not a
/// replacement for the client's DNS-pinning validation; it is a storage-layer
/// zero-secret invariant.
fn validate_application_url(raw: &str) -> DbResult<()> {
    if raw.is_empty()
        || raw.len() > 2048
        || raw.chars().any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(DbError::InvalidInput(
            "application URL must be 1..=2048 chars with no whitespace or control characters"
                .into(),
        ));
    }
    let rest = raw
        .strip_prefix("http://")
        .or_else(|| raw.strip_prefix("https://"))
        .ok_or_else(|| {
            DbError::InvalidInput("application URL must use http:// or https://".into())
        })?;
    if rest.is_empty() || rest.starts_with('/') {
        return Err(DbError::InvalidInput(
            "application URL must include a host".into(),
        ));
    }
    let authority_end = rest.find('/').unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return Err(DbError::InvalidInput(
            "application URL userinfo is forbidden".into(),
        ));
    }
    if raw.contains('?') || raw.contains('#') {
        return Err(DbError::InvalidInput(
            "application URL query strings and fragments are forbidden".into(),
        ));
    }
    Ok(())
}

fn row_to_application(row: sqlx::sqlite::SqliteRow) -> DbResult<InstalledApplication> {
    let args_json: String = row.try_get("args_json")?;
    let credential_keys_json: String = row.try_get("credential_keys_json")?;
    let header_prefixes_json: String = row.try_get("header_prefixes_json")?;
    let allowed_agent_ids_json: String = row.try_get("allowed_agent_ids_json")?;
    let discovered_tools_json: String = row.try_get("discovered_tools_json")?;
    Ok(InstalledApplication {
        id: row.try_get("id")?,
        slug: row.try_get("slug")?,
        name: row.try_get("name")?,
        tagline: row.try_get("tagline")?,
        category: row.try_get("category")?,
        transport: ApplicationTransport::from_db(&row.try_get::<String, _>("transport")?),
        allow_stdio_network: row.try_get("allow_stdio_network")?,
        url: row.try_get("url")?,
        command: row.try_get("command")?,
        args: serde_json::from_str(&args_json)?,
        auth_kind: ApplicationAuthKind::from_db(&row.try_get::<String, _>("auth_kind")?),
        credential_keys: serde_json::from_str(&credential_keys_json)?,
        header_prefixes: serde_json::from_str::<BTreeMap<String, String>>(&header_prefixes_json)?,
        has_credentials: row.try_get::<i64, _>("has_credentials")? != 0,
        enabled: row.try_get::<i64, _>("enabled")? != 0,
        status: ApplicationStatus::from_db(&row.try_get::<String, _>("status")?),
        agent_access_mode: match row.try_get::<String, _>("agent_access_mode")?.as_str() {
            "all_agents" => ApplicationAgentAccessMode::AllAgents,
            "selected_agents" => ApplicationAgentAccessMode::SelectedAgents,
            other => {
                return Err(DbError::InvalidInput(format!(
                    "unknown application agent access policy {other:?}"
                )))
            }
        },
        allowed_agent_ids: serde_json::from_str(&allowed_agent_ids_json)?,
        discovered_tools: serde_json::from_str(&discovered_tools_json)?,
        last_probed_at: parse_opt_dt(row.try_get("last_probed_at")?)?,
        last_error: row.try_get("last_error")?,
        created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
        updated_at: parse_dt(&row.try_get::<String, _>("updated_at")?)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use opensui_protocol::ApplicationCredentialTarget;
    use uuid::Uuid;

    fn application(slug: &str, access_mode: ApplicationAgentAccessMode) -> InstalledApplication {
        let now = Utc::now();
        InstalledApplication {
            id: format!("app_{}", Uuid::new_v4().simple()),
            slug: Some(slug.into()),
            name: format!("Test {slug}"),
            tagline: "test application".into(),
            category: "coding".into(),
            transport: ApplicationTransport::Http,
            allow_stdio_network: false,
            url: Some("https://example.com/mcp".into()),
            command: None,
            args: vec![],
            auth_kind: ApplicationAuthKind::ApiKey,
            credential_keys: vec!["Authorization".into()],
            header_prefixes: BTreeMap::from([("Authorization".into(), "Bearer ".into())]),
            has_credentials: false,
            enabled: true,
            status: ApplicationStatus::NotTested,
            agent_access_mode: access_mode,
            allowed_agent_ids: vec![],
            discovered_tools: vec![],
            last_probed_at: None,
            last_error: None,
            created_at: now,
            updated_at: now,
        }
    }

    #[tokio::test]
    async fn migration_0017_adds_zero_secret_application_schema_and_indexes() {
        let db = Database::connect_in_memory().await.unwrap();
        let migration_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM _sqlx_migrations")
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(migration_count, 23);

        let columns = sqlx::query("PRAGMA table_info(applications)")
            .fetch_all(db.pool())
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.get::<String, _>("name"))
            .collect::<Vec<_>>();
        for required in [
            "id",
            "slug",
            "name",
            "transport",
            "url",
            "command",
            "args_json",
            "auth_kind",
            "credential_keys_json",
            "header_prefixes_json",
            "has_credentials",
            "enabled",
            "status",
            "agent_access_mode",
            "allowed_agent_ids_json",
            "discovered_tools_json",
            "last_probed_at",
            "last_error",
        ] {
            assert!(columns.contains(&required.to_string()), "{required}");
        }
        assert!(!columns.iter().any(|name| {
            matches!(
                name.as_str(),
                "secret" | "api_key" | "token" | "password" | "credential" | "credential_values"
            )
        }));

        let index_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name IN ('idx_applications_enabled_name', 'idx_applications_slug')",
        )
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(index_count, 2);
    }

    #[tokio::test]
    async fn adding_stdio_network_consent_keeps_existing_installations_offline() {
        use sqlx::Connection;
        let mut conn = sqlx::SqliteConnection::connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::raw_sql(include_str!("../migrations/0017_applications.sql"))
            .execute(&mut conn)
            .await
            .unwrap();
        sqlx::query("INSERT INTO applications(id,name,transport,command,created_at,updated_at) VALUES ('prior','Local','stdio','sh','2026-01-01','2026-01-01')")
            .execute(&mut conn).await.unwrap();
        sqlx::raw_sql(include_str!(
            "../migrations/0021_application_stdio_network.sql"
        ))
        .execute(&mut conn)
        .await
        .unwrap();
        let row =
            sqlx::query("SELECT command,allow_stdio_network FROM applications WHERE id='prior'")
                .fetch_one(&mut conn)
                .await
                .unwrap();
        assert_eq!(row.get::<String, _>("command"), "sh");
        assert!(!row.get::<bool, _>("allow_stdio_network"));
        assert!(sqlx::query("UPDATE applications SET allow_stdio_network=2")
            .execute(&mut conn)
            .await
            .is_err());
    }

    #[test]
    fn edit_revision_advances_when_the_clock_repeats_or_moves_back() {
        let previous = Utc::now();
        let same = next_application_revision(previous, previous).unwrap();
        let earlier = next_application_revision(same, previous).unwrap();
        assert!(previous < same && same < earlier);
    }

    #[tokio::test]
    async fn application_crud_and_probe_round_trip_non_secret_metadata() {
        let db = Database::connect_in_memory().await.unwrap();
        let mut app = application("github", ApplicationAgentAccessMode::AllAgents);
        app.credential_keys.push("x-api-key".into());
        app.header_prefixes
            .insert("x-api-key".into(), String::new());
        app.discovered_tools = vec![ApplicationToolSummary {
            name: "get_issue".into(),
            description: Some("Read one issue".into()),
            input_schema: Some(serde_json::json!({"type":"object"})),
            annotations: None,
            output_schema: None,
        }];
        db.create_application(&app).await.unwrap();

        let fetched = db.get_application(&app.id).await.unwrap();
        assert_eq!(fetched.slug.as_deref(), Some("github"));
        assert_eq!(fetched.credential_keys, vec!["Authorization", "x-api-key"]);
        assert_eq!(fetched.header_prefixes["x-api-key"], "");
        assert_eq!(
            fetched.header_prefixes.get("Authorization"),
            Some(&"Bearer ".to_string())
        );
        assert_eq!(fetched.discovered_tools.len(), 1);
        assert!(!fetched.has_credentials);

        let probed_at = Utc::now();
        let probed = db
            .update_application_probe(
                &app.id,
                ApplicationStatus::Connected,
                vec![
                    ApplicationToolSummary {
                        name: "list_issues".into(),
                        description: None,
                        input_schema: None,
                        annotations: None,
                        output_schema: None,
                    },
                    ApplicationToolSummary {
                        name: "create_issue".into(),
                        description: Some("Create an issue".into()),
                        input_schema: Some(
                            serde_json::json!({"type":"object","required":["title"]}),
                        ),
                        annotations: Some(serde_json::json!({"readOnlyHint": false})),
                        output_schema: Some(serde_json::json!({"type":"object"})),
                    },
                ],
                probed_at,
                None,
            )
            .await
            .unwrap();
        assert_eq!(probed.status, ApplicationStatus::Connected);
        assert_eq!(probed.discovered_tools.len(), 2);
        assert!(probed.last_probed_at.is_some());

        app.enabled = false;
        app.has_credentials = true;
        app.status = ApplicationStatus::Disabled;
        app.updated_at = Utc::now();
        let updated = db.update_application(&app).await.unwrap();
        assert!(!updated.enabled);
        assert!(updated.has_credentials);
        assert_eq!(updated.status, ApplicationStatus::Disabled);

        assert!(db.delete_application(&app.id).await.unwrap());
        assert!(!db.delete_application(&app.id).await.unwrap());
        assert!(matches!(
            db.get_application(&app.id).await,
            Err(DbError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn application_probe_validation_bounds_metadata_and_last_error_before_persistence() {
        let db = Database::connect_in_memory().await.unwrap();
        let app = application("bounded", ApplicationAgentAccessMode::AllAgents);
        db.create_application(&app).await.unwrap();
        let oversized_schema = serde_json::json!({"type":"object","padding":"p".repeat(33_000)});
        let tool = ApplicationToolSummary {
            name: "oversized".into(),
            description: None,
            input_schema: Some(oversized_schema),
            annotations: None,
            output_schema: None,
        };
        let err = db
            .update_application_probe(
                &app.id,
                ApplicationStatus::Connected,
                vec![tool.clone()],
                Utc::now(),
                None,
            )
            .await
            .expect_err("oversized schema must be rejected");
        assert!(matches!(err, DbError::InvalidInput(_)), "{err}");
        assert!(matches!(
            db.update_application_probe_if_current(
                &app.id,
                app.updated_at,
                ApplicationStatus::Connected,
                vec![tool],
                Utc::now(),
                None
            )
            .await,
            Err(DbError::InvalidInput(_))
        ));

        let err = db
            .update_application_probe(
                &app.id,
                ApplicationStatus::Error,
                vec![],
                Utc::now(),
                Some(&"x".repeat(MAX_APPLICATION_ERROR_BYTES + 1)),
            )
            .await
            .expect_err("oversized last_error must be rejected");
        assert!(matches!(err, DbError::InvalidInput(_)), "{err}");
    }

    #[tokio::test]
    async fn list_applications_for_agent_enforces_exact_acl_and_enabled_flag() {
        let db = Database::connect_in_memory().await.unwrap();
        let all = application("all-agents", ApplicationAgentAccessMode::AllAgents);
        let mut selected = application("selected", ApplicationAgentAccessMode::SelectedAgents);
        selected.allowed_agent_ids = vec!["agt_allowed".into(), "agt_allowed_suffix".into()];
        let mut selected_prefix_trap =
            application("prefix-trap", ApplicationAgentAccessMode::SelectedAgents);
        selected_prefix_trap.allowed_agent_ids = vec!["agt_allowed_suffix".into()];
        let mut disabled = application("disabled", ApplicationAgentAccessMode::AllAgents);
        disabled.enabled = false;
        let mut disabled_selected = application(
            "disabled-selected",
            ApplicationAgentAccessMode::SelectedAgents,
        );
        disabled_selected.enabled = false;
        disabled_selected.allowed_agent_ids = vec!["agt_allowed".into()];

        for app in [
            &all,
            &selected,
            &selected_prefix_trap,
            &disabled,
            &disabled_selected,
        ] {
            db.create_application(app).await.unwrap();
        }

        let visible = db.list_applications_for_agent("agt_allowed").await.unwrap();
        let slugs = visible
            .iter()
            .filter_map(|app| app.slug.as_deref())
            .collect::<Vec<_>>();
        assert!(slugs.contains(&"all-agents"));
        assert!(slugs.contains(&"selected"));
        assert!(!slugs.contains(&"disabled"));
        assert!(!slugs.contains(&"disabled-selected"));

        let prefix_probe = db
            .list_applications_for_agent("agt_allowed_s")
            .await
            .unwrap();
        assert!(
            prefix_probe
                .iter()
                .all(|app| app.agent_access_mode == ApplicationAgentAccessMode::AllAgents),
            "selected-agent ACL must compare exact ids, never substrings"
        );

        let unrelated = db
            .list_applications_for_agent("agt_unrelated")
            .await
            .unwrap();
        assert_eq!(unrelated.len(), 1);
        assert_eq!(unrelated[0].slug.as_deref(), Some("all-agents"));
    }

    #[tokio::test]
    async fn unknown_agent_access_policy_is_rejected_instead_of_failing_open() {
        let db = Database::connect_in_memory().await.unwrap();
        let app = application("unknown-policy", ApplicationAgentAccessMode::AllAgents);
        db.create_application(&app).await.unwrap();
        sqlx::query("UPDATE applications SET agent_access_mode = 'sometimes', allowed_agent_ids_json = ? WHERE id = ?")
            .bind(r#"["agt_allowed"]"#)
            .bind(&app.id)
            .execute(db.pool())
            .await
            .unwrap();

        let err = db
            .list_applications_for_agent("agt_allowed")
            .await
            .expect_err("unknown access policies must fail closed");
        assert!(matches!(err, DbError::InvalidInput(_)), "{err}");
        let err = db
            .get_application(&app.id)
            .await
            .expect_err("direct reads must reject unknown access policies");
        assert!(matches!(err, DbError::InvalidInput(_)), "{err}");
    }

    #[tokio::test]
    async fn application_validation_rejects_secret_carrying_url_forms_and_bad_commands() {
        let db = Database::connect_in_memory().await.unwrap();
        for bad_url in [
            "https://user:password@example.com/mcp",
            "https://example.com/mcp?api_key=abcdef",
            "https://example.com/mcp#token",
            "file:///etc/passwd",
        ] {
            let mut app = application("bad-url", ApplicationAgentAccessMode::AllAgents);
            app.url = Some(bad_url.into());
            let err = db
                .create_application(&app)
                .await
                .expect_err("secret-carrying or non-http URL must be rejected");
            assert!(matches!(err, DbError::InvalidInput(_)), "{err}");
        }

        let mut bad_command = application("bad-command", ApplicationAgentAccessMode::AllAgents);
        bad_command.transport = ApplicationTransport::Stdio;
        bad_command.url = None;
        bad_command.command = Some("bad\ncommand".into());
        let err = db
            .create_application(&bad_command)
            .await
            .expect_err("control characters in command must be rejected");
        assert!(matches!(err, DbError::InvalidInput(_)), "{err}");
    }

    #[test]
    fn protocol_credential_target_has_stable_snake_case_wire_values() {
        assert_eq!(
            serde_json::to_string(&ApplicationCredentialTarget::Header).unwrap(),
            "\"header\""
        );
        assert_eq!(
            serde_json::to_string(&ApplicationCredentialTarget::Env).unwrap(),
            "\"env\""
        );
    }
}
