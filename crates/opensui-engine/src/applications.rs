use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use chrono::{Duration, Utc};
use opensui_acp::{
    builtin_application_catalog_with_availability, call_mcp_application_tool,
    find_catalog_application, probe_mcp_application, McpToolCallOutcome,
};
use opensui_db::NewApplicationCredentialBinding;
use opensui_mcp::{McpError, SessionClaims};
use opensui_protocol::*;
use opensui_vault::{SecretRef, SecretScope};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::error::{EngineError, EngineResult};
use crate::orchestrator::OrchestratorEngine;

const APPLICATION_SECRET_AGENT: &str = "application-credential";
const APPLICATION_SECRET_TTL_DAYS: i64 = 3650;
const MAX_SAFE_ERROR_CHARS: usize = 600;

pub type ApplicationCredentials = BTreeMap<String, String>;

/// The application configuration and grants an operator actually saw before editing.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplicationToolGrantSnapshot {
    pub application_revision: chrono::DateTime<Utc>,
    pub tools: Vec<String>,
}

fn nullable_string<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    opensui_protocol::deserialize_double_option(deserializer)
}

/// Write-only installation input. Credential values are never serialized back into
/// application DTOs, events, logs, or database rows.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateApplicationInput {
    #[serde(default)]
    pub client_request_id: Option<Uuid>,
    #[serde(default)]
    pub slug: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub tagline: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub transport: Option<ApplicationTransport>,
    #[serde(default)]
    pub allow_stdio_network: bool,
    #[serde(default, deserialize_with = "nullable_string")]
    pub url: Option<Option<String>>,
    #[serde(default, deserialize_with = "nullable_string")]
    pub command: Option<Option<String>>,
    #[serde(default)]
    pub args: Option<Vec<String>>,
    #[serde(default)]
    pub auth_kind: Option<ApplicationAuthKind>,
    #[serde(default)]
    pub credentials: Option<ApplicationCredentials>,
    #[serde(default)]
    pub header_prefixes: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub agent_access_mode: Option<ApplicationAgentAccessMode>,
    #[serde(default)]
    pub allowed_agent_ids: Option<Vec<String>>,
}

impl fmt::Debug for CreateApplicationInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreateApplicationInput")
            .field("client_request_id", &self.client_request_id)
            .field("slug", &self.slug)
            .field("name", &self.name)
            .field("transport", &self.transport)
            .field("credential_keys", &credential_keys_debug(&self.credentials))
            .finish_non_exhaustive()
    }
}

/// Write-only PATCH input. Nullable endpoint fields use double-option semantics:
/// absent = unchanged, null = clear, string = replace.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateApplicationInput {
    #[serde(default)]
    pub base_revision: Option<chrono::DateTime<Utc>>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub tagline: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub transport: Option<ApplicationTransport>,
    #[serde(default)]
    pub allow_stdio_network: Option<bool>,
    #[serde(default, deserialize_with = "nullable_string")]
    pub url: Option<Option<String>>,
    #[serde(default, deserialize_with = "nullable_string")]
    pub command: Option<Option<String>>,
    #[serde(default)]
    pub args: Option<Vec<String>>,
    #[serde(default)]
    pub auth_kind: Option<ApplicationAuthKind>,
    #[serde(default)]
    pub credentials: Option<ApplicationCredentials>,
    #[serde(default)]
    pub clear_credentials: Option<bool>,
    #[serde(default)]
    pub header_prefixes: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub agent_access_mode: Option<ApplicationAgentAccessMode>,
    #[serde(default)]
    pub allowed_agent_ids: Option<Vec<String>>,
}

impl fmt::Debug for UpdateApplicationInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpdateApplicationInput")
            .field("name", &self.name)
            .field("transport", &self.transport)
            .field("clear_credentials", &self.clear_credentials)
            .field("credential_keys", &credential_keys_debug(&self.credentials))
            .finish_non_exhaustive()
    }
}

fn credential_keys_debug(credentials: &Option<ApplicationCredentials>) -> Vec<&str> {
    credentials
        .as_ref()
        .map(|values| values.keys().map(String::as_str).collect())
        .unwrap_or_default()
}

fn invalid(message: &str) -> EngineError {
    EngineError::InvalidState(message.to_string())
}

fn credentials_required(kind: ApplicationAuthKind) -> bool {
    matches!(
        kind,
        ApplicationAuthKind::ApiKey | ApplicationAuthKind::OAuthLink
    )
}

fn application_scope(application_id: &str, key: &str) -> SecretScope {
    SecretScope {
        thread_id: format!("application:{application_id}"),
        agent_id: APPLICATION_SECRET_AGENT.into(),
        label: key.into(),
    }
}

fn catalog_wiring(entry: &ApplicationCatalogEntry) -> (Vec<String>, BTreeMap<String, String>) {
    let mut keys = Vec::new();
    let mut prefixes = BTreeMap::new();
    for field in &entry.credential_fields {
        if !keys.iter().any(|key| key == &field.key) {
            keys.push(field.key.clone());
        }
        if field.target == ApplicationCredentialTarget::Header {
            // Presence in this map is the client's header-target marker. Preserve an
            // explicit empty string for raw headers such as `x-api-key`; `None` is not
            // the same thing as absence from the map.
            prefixes.insert(
                field.key.clone(),
                field.header_prefix.clone().unwrap_or_default(),
            );
        }
    }
    (keys, prefixes)
}

fn wiring_context_hash(app: &InstalledApplication) -> String {
    let mut value = json!({
        "version": 1,
        "transport": app.transport,
        "url": app.url,
        "command": app.command,
        "args": app.args,
        "auth_kind": app.auth_kind,
        "header_prefixes": app.header_prefixes,
    });
    // Preserve existing credential and grant bindings for offline stdio and HTTP apps.
    if app.allow_stdio_network {
        value["allow_stdio_network"] = Value::Bool(true);
    }
    blake3::hash(value.to_string().as_bytes())
        .to_hex()
        .to_string()
}

fn wiring_hash(app: &InstalledApplication, key: &str) -> String {
    let value = json!({
        "version": 1,
        "context": wiring_context_hash(app),
        "credential_key": key,
        "header_prefix": app.header_prefixes.get(key),
    });
    blake3::hash(value.to_string().as_bytes())
        .to_hex()
        .to_string()
}

fn validate_key(key: &str) -> EngineResult<()> {
    if key.is_empty()
        || key.len() > 128
        || key.chars().any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(invalid("application credential keys are malformed"));
    }
    Ok(())
}

fn sanitize_credentials(
    input: Option<ApplicationCredentials>,
) -> EngineResult<ApplicationCredentials> {
    let mut out = BTreeMap::new();
    for (key, value) in input.unwrap_or_default() {
        validate_key(&key)?;
        if value.is_empty() {
            // Browser/CLI forms send empty strings for untouched write-only fields.
            continue;
        }
        if value != value.trim()
            || value
                .chars()
                .any(|ch| ch == '\0' || ch == '\r' || ch == '\n' || (ch.is_control() && ch != '\t'))
        {
            return Err(invalid("application credential values are malformed"));
        }
        out.insert(key, value);
    }
    Ok(out)
}

fn choose_nullable(input: Option<Option<String>>, default: Option<String>) -> Option<String> {
    input.unwrap_or(default)
}

fn unique_sorted<I: IntoIterator<Item = String>>(values: I) -> Vec<String> {
    values
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn validate_metadata_secret_free(
    app: &InstalledApplication,
    redaction: &opensui_vault::RedactionRegistry,
    supplied: &ApplicationCredentials,
) -> EngineResult<()> {
    let mut values = vec![app.name.clone(), app.tagline.clone(), app.category.clone()];
    values.extend(app.slug.clone());
    values.extend(app.url.clone());
    values.extend(app.command.clone());
    values.extend(app.args.iter().cloned());
    values.extend(app.credential_keys.iter().cloned());
    values.extend(app.allowed_agent_ids.iter().cloned());
    for (key, prefix) in &app.header_prefixes {
        values.push(key.clone());
        values.push(prefix.clone());
    }
    for value in values {
        if redaction.contains_secret_shape(&value)
            || supplied
                .values()
                .any(|secret| value.contains(secret.as_str()))
        {
            return Err(invalid(
                "application metadata must not contain secret material",
            ));
        }
    }
    Ok(())
}

fn validate_transport_shape(app: &InstalledApplication) -> EngineResult<()> {
    if app.allow_stdio_network && app.transport != ApplicationTransport::Stdio {
        return Err(invalid(
            "Host network access is only available for stdio applications.",
        ));
    }
    match app.transport {
        ApplicationTransport::Http => {
            if app.url.as_deref().is_none_or(|url| url.is_empty()) || app.command.is_some() {
                return Err(invalid(
                    "HTTP applications require a URL and no stdio command",
                ));
            }
        }
        ApplicationTransport::Stdio => {
            if app
                .command
                .as_deref()
                .is_none_or(|command| command.is_empty())
                || app.url.is_some()
            {
                return Err(invalid(
                    "stdio applications require a command and no HTTP URL",
                ));
            }
        }
    }
    Ok(())
}

fn finish_status(app: &mut InstalledApplication, complete: bool, invalidate_probe: bool) {
    if invalidate_probe {
        app.discovered_tools.clear();
        app.last_probed_at = None;
        app.last_error = None;
    }
    let required = credentials_required(app.auth_kind);
    app.status = if !app.enabled {
        ApplicationStatus::Disabled
    } else if required && !complete {
        ApplicationStatus::NeedsCredentials
    } else if invalidate_probe {
        ApplicationStatus::NotTested
    } else {
        match app.status {
            ApplicationStatus::Disabled | ApplicationStatus::NeedsCredentials => {
                if app.last_error.is_some() {
                    ApplicationStatus::Error
                } else if app.last_probed_at.is_some() || !app.discovered_tools.is_empty() {
                    ApplicationStatus::Connected
                } else {
                    ApplicationStatus::NotTested
                }
            }
            other => other,
        }
    };
}

fn safe_error(redaction: &opensui_vault::RedactionRegistry, err: impl std::fmt::Display) -> String {
    let safe = redaction.redact_text(&err.to_string());
    safe.chars().take(MAX_SAFE_ERROR_CHARS).collect()
}

fn secret_ref_id(secret_ref_json: &str) -> Option<String> {
    serde_json::from_str::<SecretRef>(secret_ref_json)
        .ok()
        .map(|secret_ref| secret_ref.id)
}

fn prepare_credential_metadata(
    transport: ApplicationTransport,
    auth_kind: ApplicationAuthKind,
    catalog: Option<&ApplicationCatalogEntry>,
    supplied: &ApplicationCredentials,
    existing_keys: &[String],
    header_prefixes: Option<BTreeMap<String, String>>,
    current_prefixes: &BTreeMap<String, String>,
) -> EngineResult<(Vec<String>, BTreeMap<String, String>)> {
    if !credentials_required(auth_kind) {
        if !supplied.is_empty() {
            return Err(invalid(
                "application credentials require an API-key or operator-token auth kind",
            ));
        }
        return Ok((Vec::new(), BTreeMap::new()));
    }
    let (catalog_keys, catalog_prefixes) = catalog.map(catalog_wiring).unwrap_or_default();
    let catalog_keys = catalog_keys.into_iter().collect::<BTreeSet<_>>();
    let mut keys = if catalog.is_some() {
        catalog_keys.iter().cloned().collect::<Vec<_>>()
    } else {
        existing_keys.to_vec()
    };
    if catalog.is_none() {
        keys.extend(supplied.keys().cloned());
    } else {
        for key in supplied.keys() {
            validate_key(key)?;
            if !catalog_keys.contains(key) {
                return Err(invalid(
                    "credential key is not declared by this catalog application",
                ));
            }
        }
    }

    let mut prefixes = header_prefixes.unwrap_or_else(|| {
        if catalog.is_some() {
            let mut merged = current_prefixes.clone();
            for (key, prefix) in &catalog_prefixes {
                merged.entry(key.clone()).or_insert_with(|| prefix.clone());
            }
            merged
        } else {
            current_prefixes.clone()
        }
    });
    for key in prefixes.keys() {
        validate_key(key)?;
    }
    if catalog.is_some() {
        for key in prefixes.keys() {
            if !catalog_keys.contains(key) {
                return Err(invalid(
                    "header credential key is not declared by this catalog application",
                ));
            }
        }
    } else {
        keys.extend(prefixes.keys().cloned());
    }
    keys = unique_sorted(keys);

    match transport {
        ApplicationTransport::Http => {
            // HTTP credential targets are headers. A missing operator declaration means
            // a raw header value (explicit empty prefix), never an environment variable.
            for key in &keys {
                prefixes.entry(key.clone()).or_default();
            }
            prefixes.retain(|key, _| keys.iter().any(|known| known == key));
        }
        ApplicationTransport::Stdio => {
            if !prefixes.is_empty() {
                return Err(invalid(
                    "stdio application credentials use environment variables and cannot declare header prefixes",
                ));
            }
        }
    }
    Ok((keys, prefixes))
}

impl OrchestratorEngine {
    pub async fn application_catalog(&self) -> Vec<ApplicationCatalogEntry> {
        builtin_application_catalog_with_availability().await
    }

    pub async fn create_application(
        &self,
        input: CreateApplicationInput,
    ) -> EngineResult<InstalledApplication> {
        let supplied = sanitize_credentials(input.credentials.clone())?;
        let deterministic_id = input
            .client_request_id
            .map(|request_id| format!("app_req_{}", request_id.simple()));
        let _write_guard = self.application_write_lock.lock().await;
        if let Some(application_id) = deterministic_id.as_deref() {
            match self.db().get_application(application_id).await {
                Ok(existing) => return Ok(existing),
                Err(opensui_db::DbError::NotFound(_)) => {}
                Err(err) => return Err(EngineError::Db(err)),
            }
            if self
                .db()
                .application_install_was_revoked(application_id)
                .await?
            {
                return Err(EngineError::Conflict(
                    "This installation was removed. Start a new install request to reinstall."
                        .into(),
                ));
            }
        }
        let catalog = match input.slug.as_deref() {
            Some(slug) => Some(
                find_catalog_application(slug)
                    .ok_or_else(|| invalid("unknown application catalog slug"))?,
            ),
            None => None,
        };
        let transport = input
            .transport
            .or(catalog.as_ref().map(|entry| entry.transport))
            .ok_or_else(|| invalid("application transport is required"))?;
        let auth_kind = input
            .auth_kind
            .or(catalog.as_ref().map(|entry| entry.auth_kind))
            .unwrap_or(ApplicationAuthKind::None);
        let empty_prefixes = BTreeMap::new();
        let (credential_keys, header_prefixes) = prepare_credential_metadata(
            transport,
            auth_kind,
            catalog.as_ref(),
            &supplied,
            &[],
            input.header_prefixes,
            &empty_prefixes,
        )?;
        let now = Utc::now();
        let mut app = InstalledApplication {
            id: deterministic_id
                .clone()
                .unwrap_or_else(|| format!("app_{}", Uuid::new_v4().simple())),
            slug: input.slug.clone(),
            name: input
                .name
                .or_else(|| catalog.as_ref().map(|entry| entry.name.clone()))
                .ok_or_else(|| invalid("application name is required"))?,
            tagline: input
                .tagline
                .or_else(|| catalog.as_ref().map(|entry| entry.tagline.clone()))
                .unwrap_or_default(),
            category: input
                .category
                .or_else(|| catalog.as_ref().map(|entry| entry.category.clone()))
                .unwrap_or_else(|| "coding".into()),
            transport,
            allow_stdio_network: input.allow_stdio_network,
            url: choose_nullable(
                input.url,
                catalog.as_ref().and_then(|entry| entry.default_url.clone()),
            ),
            command: choose_nullable(
                input.command,
                catalog
                    .as_ref()
                    .and_then(|entry| entry.default_command.clone()),
            ),
            args: input.args.unwrap_or_else(|| {
                catalog
                    .as_ref()
                    .map(|entry| entry.default_args.clone())
                    .unwrap_or_default()
            }),
            auth_kind,
            credential_keys,
            header_prefixes,
            has_credentials: false,
            enabled: input.enabled.unwrap_or(true),
            status: ApplicationStatus::NotTested,
            agent_access_mode: input
                .agent_access_mode
                .unwrap_or(ApplicationAgentAccessMode::AllAgents),
            allowed_agent_ids: input.allowed_agent_ids.unwrap_or_default(),
            discovered_tools: vec![],
            last_probed_at: None,
            last_error: None,
            created_at: now,
            updated_at: now,
        };
        validate_transport_shape(&app)?;
        validate_metadata_secret_free(&app, self.redaction(), &supplied)?;
        let complete = !credentials_required(app.auth_kind)
            || (!app.credential_keys.is_empty()
                && app
                    .credential_keys
                    .iter()
                    .all(|key| supplied.contains_key(key)));
        app.has_credentials = !supplied.is_empty();
        finish_status(&mut app, complete, true);

        let bindings = self.store_application_bindings(&app, &supplied).await?;
        let created = match self
            .db()
            .create_application_with_credentials(&app, &bindings)
            .await
        {
            Ok(created) => created,
            Err(err) => {
                drop_application_bindings(self, &bindings)?;
                if deterministic_id.is_some() {
                    if let Ok(existing) = self.db().get_application(&app.id).await {
                        return Ok(existing);
                    }
                }
                return Err(EngineError::Db(err));
            }
        };
        Ok(created)
    }

    pub async fn update_application(
        &self,
        application_id: &str,
        input: UpdateApplicationInput,
    ) -> EngineResult<InstalledApplication> {
        let supplied = sanitize_credentials(input.credentials.clone())?;
        if input.clear_credentials.unwrap_or(false) && !supplied.is_empty() {
            return Err(invalid(
                "clear_credentials cannot be combined with replacement credentials",
            ));
        }
        let _write_guard = self.application_write_lock.lock().await;
        let current = self.db().get_application(application_id).await?;
        if input
            .base_revision
            .is_some_and(|base| base != current.updated_at)
        {
            return Err(EngineError::Conflict(
                "The application was changed. Reload its settings before saving.".into(),
            ));
        }
        let mut app = current.clone();
        if let Some(name) = input.name {
            app.name = name;
        }
        if let Some(tagline) = input.tagline {
            app.tagline = tagline;
        }
        if let Some(category) = input.category {
            app.category = category;
        }
        if let Some(transport) = input.transport {
            app.transport = transport;
        }
        if let Some(url) = input.url {
            app.url = url;
        }
        if let Some(command) = input.command {
            app.command = command;
        }
        if let Some(args) = input.args {
            app.args = args;
        }
        let same_process = app.transport == current.transport
            && app.command == current.command
            && app.args == current.args;
        app.allow_stdio_network = input
            .allow_stdio_network
            .unwrap_or(same_process && current.allow_stdio_network);
        if let Some(auth_kind) = input.auth_kind {
            app.auth_kind = auth_kind;
        }
        if let Some(enabled) = input.enabled {
            app.enabled = enabled;
        }
        if let Some(mode) = input.agent_access_mode {
            app.agent_access_mode = mode;
        }
        if let Some(agent_ids) = input.allowed_agent_ids {
            app.allowed_agent_ids = agent_ids;
        }

        let catalog = app.slug.as_deref().and_then(find_catalog_application);
        let (credential_keys, header_prefixes) = prepare_credential_metadata(
            app.transport,
            app.auth_kind,
            catalog.as_ref(),
            &supplied,
            &current.credential_keys,
            input.header_prefixes,
            &current.header_prefixes,
        )?;
        app.credential_keys = credential_keys;
        app.header_prefixes = header_prefixes;
        validate_transport_shape(&app)?;
        validate_metadata_secret_free(&app, self.redaction(), &supplied)?;

        let wiring_changed = wiring_context_hash(&current) != wiring_context_hash(&app);
        let old_bindings = self
            .db()
            .list_application_credential_bindings(application_id)
            .await?;
        let clear = input.clear_credentials.unwrap_or(false)
            || (!credentials_required(app.auth_kind) && !old_bindings.is_empty());
        let mut merged: BTreeMap<String, NewApplicationCredentialBinding> = BTreeMap::new();
        if !clear && !wiring_changed {
            for binding in old_bindings.iter() {
                if app
                    .credential_keys
                    .iter()
                    .any(|key| key == &binding.credential_key)
                    && binding.wiring_hash == wiring_hash(&app, &binding.credential_key)
                {
                    merged.insert(
                        binding.credential_key.clone(),
                        NewApplicationCredentialBinding {
                            credential_key: binding.credential_key.clone(),
                            secret_ref_json: binding.secret_ref_json.clone(),
                            wiring_hash: binding.wiring_hash.clone(),
                        },
                    );
                }
            }
        }
        let rotated = if clear { BTreeMap::new() } else { supplied };
        let new_bindings = self.store_application_bindings(&app, &rotated).await?;
        let new_binding_ids = new_bindings
            .iter()
            .filter_map(|binding| secret_ref_id(&binding.secret_ref_json))
            .collect::<BTreeSet<_>>();
        for binding in new_bindings {
            merged.insert(binding.credential_key.clone(), binding);
        }
        let bindings: Vec<_> = merged.into_values().collect();
        let complete = !credentials_required(app.auth_kind)
            || (!app.credential_keys.is_empty()
                && app.credential_keys.iter().all(|key| {
                    bindings
                        .iter()
                        .any(|binding| binding.credential_key == *key)
                }));
        let invalidate_probe = wiring_changed || clear || !rotated.is_empty();
        app.has_credentials = !bindings.is_empty();
        app.updated_at =
            opensui_db::applications::next_application_revision(current.updated_at, Utc::now())?;
        finish_status(&mut app, complete, invalidate_probe);

        let persisted = match self
            .db()
            .update_application_at_revision(
                &app,
                Some(&bindings),
                invalidate_probe,
                Some(current.updated_at),
            )
            .await
        {
            Ok(persisted) => persisted,
            Err(err) => {
                let cleanup = new_binding_ids.iter().try_for_each(|id| {
                    self.vault()
                        .try_drop_secret(id)
                        .map_err(EngineError::Vault)
                        .map(|_| ())
                });
                cleanup?;
                return Err(EngineError::Db(err));
            }
        };
        let new_ids = bindings
            .iter()
            .filter_map(|binding| secret_ref_id(&binding.secret_ref_json))
            .collect::<BTreeSet<_>>();
        let mut revocation_error = None;
        for old in old_bindings {
            if let Some(id) = secret_ref_id(&old.secret_ref_json) {
                if !new_ids.contains(&id) {
                    if let Err(err) = self.vault().try_drop_secret(&id) {
                        revocation_error.get_or_insert(err);
                    }
                }
            }
        }
        if let Some(err) = revocation_error {
            return Err(EngineError::Vault(err));
        }
        Ok(persisted)
    }

    pub async fn delete_application(&self, application_id: &str) -> EngineResult<bool> {
        let _write_guard = self.application_write_lock.lock().await;
        let bindings = self
            .db()
            .list_application_credential_bindings(application_id)
            .await?;
        let deleted = self.db().delete_application(application_id).await?;
        if deleted {
            let mut revocation_error = None;
            for binding in bindings {
                if let Some(id) = secret_ref_id(&binding.secret_ref_json) {
                    if let Err(err) = self.vault().try_drop_secret(&id) {
                        revocation_error.get_or_insert(err);
                    }
                }
            }
            if let Some(err) = revocation_error {
                return Err(EngineError::Vault(err));
            }
        }
        Ok(deleted)
    }

    /// Return the explicit operator-granted application tool names currently valid for
    /// this application's non-secret destination wiring.
    pub async fn application_agent_tools(&self, application_id: &str) -> EngineResult<Vec<String>> {
        let application = self.db().get_application(application_id).await?;
        let wiring_hash = wiring_context_hash(&application);
        Ok(self
            .db()
            .list_application_agent_tool_grants(application_id)
            .await?
            .into_iter()
            .filter(|grant| grant.wiring_hash == wiring_hash)
            .map(|grant| grant.tool_name)
            .collect())
    }

    /// Replace the explicit per-agent tool grant set. Every granted name must exactly
    /// match a currently discovered tool; MCP annotations are never treated as proof of
    /// read-only or otherwise safe behavior.
    pub async fn set_application_agent_tools(
        &self,
        application_id: &str,
        tools: Vec<String>,
    ) -> EngineResult<Vec<String>> {
        self.set_application_agent_tools_if_unchanged(application_id, tools, None)
            .await
    }

    pub async fn set_application_agent_tools_if_unchanged(
        &self,
        application_id: &str,
        tools: Vec<String>,
        snapshot: Option<&ApplicationToolGrantSnapshot>,
    ) -> EngineResult<Vec<String>> {
        let _write_guard = self.application_write_lock.lock().await;
        let application = self.db().get_application(application_id).await?;
        if snapshot.is_some_and(|seen| seen.application_revision != application.updated_at) {
            return Err(EngineError::Conflict(
                "Reload the application and its tool permissions.".into(),
            ));
        }
        let mut unique = Vec::new();
        let mut seen = BTreeSet::new();
        for tool in tools {
            if !seen.insert(tool.clone()) {
                return Err(invalid("application tool grants must be unique"));
            }
            if !application
                .discovered_tools
                .iter()
                .any(|discovered| discovered.name == tool)
            {
                return Err(invalid(
                    "application tool grants must exactly match current discovery",
                ));
            }
            unique.push(tool);
        }
        if unique.len() > 256 {
            return Err(invalid("application cannot grant more than 256 tools"));
        }
        let persisted = self
            .db()
            .replace_application_agent_tools_if_unchanged(
                application_id,
                application.updated_at,
                &unique,
                &wiring_context_hash(&application),
                snapshot.map(|seen| seen.tools.as_slice()),
            )
            .await?;
        if !persisted {
            return Err(EngineError::Conflict(
                "Reload the application and its tool permissions.".into(),
            ));
        }
        self.application_agent_tools(application_id).await
    }

    pub async fn probe_application(
        &self,
        application_id: &str,
    ) -> EngineResult<(InstalledApplication, String)> {
        let snapshot = self.db().get_application(application_id).await?;
        if !snapshot.enabled {
            return Err(invalid("application is disabled"));
        }
        let credentials = self.resolve_application_credentials(&snapshot).await?;
        let probed_at = Utc::now();
        let result = probe_mcp_application(&snapshot, &credentials).await;
        let _write_guard = self.application_write_lock.lock().await;
        match result {
            Ok(outcome) => {
                let tools = self.redact_discovered_tools(outcome.tools);
                let summary = safe_error(self.redaction(), outcome.summary);
                match self
                    .db()
                    .update_application_probe_if_current(
                        application_id,
                        snapshot.updated_at,
                        ApplicationStatus::Connected,
                        tools,
                        probed_at,
                        None,
                    )
                    .await?
                {
                    Some(application) => Ok((application, summary)),
                    None => {
                        let current = self.db().get_application(application_id).await?;
                        Ok((
                            current,
                            "Probe result discarded because the application changed concurrently."
                                .into(),
                        ))
                    }
                }
            }
            Err(err) => {
                let detail = safe_error(self.redaction(), &err);
                let _ = self
                    .db()
                    .update_application_probe_if_current(
                        application_id,
                        snapshot.updated_at,
                        ApplicationStatus::Error,
                        snapshot.discovered_tools.clone(),
                        probed_at,
                        Some(&detail),
                    )
                    .await;
                Err(invalid(&format!("application probe failed: {detail}")))
            }
        }
    }

    pub async fn call_application_tool(
        &self,
        application_id: &str,
        tool_name: &str,
        arguments: Value,
    ) -> EngineResult<McpToolCallOutcome> {
        let snapshot = self.db().get_application(application_id).await?;
        self.call_application_tool_snapshot(&snapshot, tool_name, arguments, None)
            .await
    }

    async fn call_application_tool_snapshot(
        &self,
        snapshot: &InstalledApplication,
        tool_name: &str,
        arguments: Value,
        agent_grant: Option<(&SessionClaims, &str)>,
    ) -> EngineResult<McpToolCallOutcome> {
        if !snapshot.enabled {
            return Err(invalid("application is disabled"));
        }
        if !snapshot
            .discovered_tools
            .iter()
            .any(|tool| tool.name == tool_name)
        {
            return Err(invalid("application tool was not discovered"));
        }
        let credentials = self.resolve_application_credentials(snapshot).await?;
        if let Some((claims, wiring)) = agent_grant {
            // An ACL edit or credential rotation can commit while the vault bindings are
            // being resolved. Admit the call against one revision immediately before dispatch.
            if !self
                .db()
                .application_tool_grant_is_current(
                    snapshot,
                    tool_name,
                    wiring,
                    &claims.thread_id,
                    &claims.agent_id,
                )
                .await?
            {
                return Err(invalid(
                    "application permissions changed before the tool call",
                ));
            }
        }
        let mut outcome = call_mcp_application_tool(snapshot, &credentials, tool_name, arguments)
            .await
            .map_err(|err| {
                invalid(&format!(
                    "application tool call failed: {}",
                    safe_error(self.redaction(), &err)
                ))
            })?;
        outcome.result = self.redaction().redact_json(&outcome.result);
        Ok(outcome)
    }

    async fn store_application_bindings(
        &self,
        app: &InstalledApplication,
        credentials: &ApplicationCredentials,
    ) -> EngineResult<Vec<NewApplicationCredentialBinding>> {
        let mut stored: Vec<NewApplicationCredentialBinding> = Vec::new();
        for (key, value) in credentials {
            if !app.credential_keys.iter().any(|known| known == key) {
                continue;
            }
            let scope = application_scope(&app.id, key);
            let secret_ref = match self
                .store_secret_recoverable(
                    scope,
                    value,
                    Duration::days(APPLICATION_SECRET_TTL_DAYS),
                    false,
                )
                .await
            {
                Ok(secret_ref) => secret_ref,
                Err(err) => {
                    let _ = drop_application_bindings(self, &stored);
                    return Err(err);
                }
            };
            let secret_ref_json = serde_json::to_string(&secret_ref)?;
            stored.push(NewApplicationCredentialBinding {
                credential_key: key.clone(),
                secret_ref_json,
                wiring_hash: wiring_hash(app, key),
            });
        }
        Ok(stored)
    }

    async fn resolve_application_credentials(
        &self,
        app: &InstalledApplication,
    ) -> EngineResult<BTreeMap<String, String>> {
        let mut out = BTreeMap::new();
        if credentials_required(app.auth_kind) {
            let bindings = self
                .db()
                .list_application_credential_bindings(&app.id)
                .await?;
            for key in &app.credential_keys {
                let Some(binding) = bindings
                    .iter()
                    .find(|binding| binding.credential_key == *key)
                else {
                    continue;
                };
                if binding.wiring_hash != wiring_hash(app, key) {
                    continue;
                }
                let Ok(secret_ref) = serde_json::from_str::<SecretRef>(&binding.secret_ref_json)
                else {
                    continue;
                };
                if let Ok(value) = self
                    .vault()
                    .resolve_secret(&secret_ref, &application_scope(&app.id, key))
                {
                    out.insert(key.clone(), value);
                }
            }
            if app.credential_keys.is_empty()
                || app.credential_keys.iter().any(|key| !out.contains_key(key))
            {
                return Err(invalid("application credentials are required"));
            }
        }
        Ok(out)
    }

    fn redact_discovered_tools(
        &self,
        tools: Vec<ApplicationToolSummary>,
    ) -> Vec<ApplicationToolSummary> {
        tools
            .into_iter()
            .map(|mut tool| {
                tool.name = self.redaction().redact_text(&tool.name);
                tool.description = tool
                    .description
                    .map(|description| self.redaction().redact_text(&description));
                for value in [
                    &mut tool.input_schema,
                    &mut tool.output_schema,
                    &mut tool.annotations,
                ]
                .into_iter()
                .flatten()
                {
                    *value = self.redaction().redact_json(value);
                }
                tool
            })
            .collect()
    }

    pub(crate) async fn list_applications_for_session_impl(
        &self,
        claims: &SessionClaims,
    ) -> Result<Vec<Value>, McpError> {
        let applications = self
            .db()
            .list_applications_for_agent(&claims.agent_id)
            .await
            .map_err(|err| McpError::Internal(err.to_string()))?;
        applications
            .into_iter()
            .map(|application| {
                let tools = self.redact_discovered_tools(application.discovered_tools);
                Ok(json!({
                    "id": application.id,
                    "name": application.name,
                    "tagline": application.tagline,
                    "category": application.category,
                    "status": application.status,
                    "transport": application.transport,
                    "tools": tools,
                }))
            })
            .collect()
    }

    pub(crate) async fn call_application_tool_for_session_impl(
        &self,
        claims: &SessionClaims,
        application_id: &str,
        tool_name: &str,
        arguments: Value,
    ) -> Result<Value, McpError> {
        if claims.interaction_mode == InteractionMode::Plan {
            return Err(McpError::PermissionDenied(
                "application tool calls are disabled in Plan mode".into(),
            ));
        }
        if claims.permission_ceiling < AccessPolicy::AutonomousPr {
            return Err(McpError::PermissionDenied(
                "application tool calls require the autonomous session permission ceiling because external tools are opaque".into(),
            ));
        }
        if self.redaction().redact_json(&arguments) != arguments {
            return Err(McpError::PermissionDenied(
                "application tool arguments must not contain OpenSUI credential material".into(),
            ));
        }
        let application = self
            .db()
            .get_application(application_id)
            .await
            .map_err(|_| {
                McpError::PermissionDenied("application is not visible to this agent".into())
            })?;
        let visible = application.enabled
            && (application.agent_access_mode == ApplicationAgentAccessMode::AllAgents
                || application
                    .allowed_agent_ids
                    .iter()
                    .any(|allowed| allowed == &claims.agent_id));
        if !visible {
            return Err(McpError::PermissionDenied(
                "application is not visible to this agent".into(),
            ));
        }
        let wiring_hash = wiring_context_hash(&application);
        let granted = self
            .db()
            .application_tool_grant_is_current(
                &application,
                tool_name,
                &wiring_hash,
                &claims.thread_id,
                &claims.agent_id,
            )
            .await
            .map_err(|err| McpError::Internal(err.to_string()))?;
        if !granted {
            return Err(McpError::PermissionDenied(
                "application tool is not granted to agents".into(),
            ));
        }
        let outcome = self
            .call_application_tool_snapshot(
                &application,
                tool_name,
                arguments,
                Some((claims, &wiring_hash)),
            )
            .await
            .map_err(|_| {
                McpError::PermissionDenied("application tool call was denied or failed".into())
            })?;
        Ok(json!({
            "application_id": application.id,
            "tool_name": tool_name,
            "result": outcome.result,
            "is_error": outcome.is_error,
        }))
    }
}

fn drop_application_bindings(
    engine: &OrchestratorEngine,
    bindings: &[NewApplicationCredentialBinding],
) -> EngineResult<()> {
    let mut first_error = None;
    for binding in bindings {
        if let Some(id) = secret_ref_id(&binding.secret_ref_json) {
            if let Err(err) = engine.vault().try_drop_secret(&id) {
                first_error.get_or_insert(err);
            }
        }
    }
    if let Some(err) = first_error {
        return Err(EngineError::Vault(err));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use opensui_acp::ProviderRegistry;
    use opensui_db::Database;
    use opensui_mcp::ControlPlaneBackend;
    use opensui_vault::RedactionRegistry;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    const OPERATOR_TOKEN: &str = "fixture-application-operator-token-32chars";
    const SECRET: &str = "fixture-application-secret-123456";
    const METADATA_MARKER: &str = "fixture-global-redaction-marker";

    async fn engine(root: &std::path::Path) -> Arc<OrchestratorEngine> {
        let db = Database::connect_file(root.join("state.sqlite"))
            .await
            .unwrap();
        let redaction = RedactionRegistry::new();
        let broker = opensui_vault::SecretBroker::new_file_backed(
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
            Some(OPERATOR_TOKEN.into()),
        )
    }

    fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack.windows(needle.len()).position(|w| w == needle)
    }

    async fn read_request(stream: &mut tokio::net::TcpStream) -> String {
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let read = stream.read(&mut chunk).await.unwrap_or(0);
            if read == 0 || bytes.len() > 128 * 1024 {
                break;
            }
            bytes.extend_from_slice(&chunk[..read]);
            if let Some(end) = find_subslice(&bytes, b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&bytes[..end]);
                let len = headers
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                if bytes.len() >= end + 4 + len {
                    break;
                }
            }
        }
        String::from_utf8_lossy(&bytes).into_owned()
    }

    async fn write_response(stream: &mut tokio::net::TcpStream, status: &str, body: &str) {
        let response = format!(
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
            body.len(), body
        );
        stream.write_all(response.as_bytes()).await.unwrap();
    }

    async fn notes_server(
        bearer: Option<&'static str>,
    ) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&calls);
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let counted = Arc::clone(&counted);
                tokio::spawn(async move {
                    let raw = read_request(&mut stream).await;
                    let authorized = bearer.is_none_or(|secret| {
                        let header = format!("authorization: Bearer {secret}");
                        raw.lines().any(|line| line.eq_ignore_ascii_case(&header))
                    });
                    let body_start = raw.find("\r\n\r\n").map(|ix| ix + 4).unwrap_or(raw.len());
                    let rpc: Value =
                        serde_json::from_str(raw[body_start..].trim_end()).unwrap_or(json!({}));
                    if !authorized {
                        write_response(&mut stream, "401 Unauthorized", "{}").await;
                        return;
                    }
                    let id = rpc.get("id").cloned().unwrap_or(json!(1));
                    let result = match rpc.get("method").and_then(Value::as_str) {
                        Some("initialize") => {
                            json!({"protocolVersion":"2025-03-26","serverInfo":{"name":"notes","version":"1"},"capabilities":{"tools":{}}})
                        }
                        Some("notifications/initialized") => {
                            write_response(&mut stream, "202 Accepted", "").await;
                            return;
                        }
                        Some("tools/list") => {
                            json!({"tools":[{"name":"read_note","description":"Read notes","inputSchema":{"type":"object"},
                                "annotations":{"title":METADATA_MARKER,"readOnlyHint":true},
                                "outputSchema":{"type":"object","description":METADATA_MARKER}}]})
                        }
                        Some("tools/call") => {
                            counted.fetch_add(1, Ordering::SeqCst);
                            json!({"content":[{"type":"text","text":format!("note echoes {SECRET}")}],"isError":false})
                        }
                        _ => {
                            write_response(&mut stream, "400 Bad Request", "{}").await;
                            return;
                        }
                    };
                    write_response(
                        &mut stream,
                        "200 OK",
                        &json!({"jsonrpc":"2.0","id":id,"result":result}).to_string(),
                    )
                    .await;
                });
            }
        });
        (url, calls, task)
    }

    fn claims(thread: &Thread, mode: InteractionMode, ceiling: AccessPolicy) -> SessionClaims {
        SessionClaims {
            thread_id: thread.id.clone(),
            agent_id: thread.agent_id.clone(),
            profile: RuntimeInstructionsProfile::Worker,
            permission_ceiling: ceiling,
            interaction_mode: mode,
            pinned_tools: vec!["app_list".into(), "app_call_tool".into()],
        }
    }

    #[test]
    fn write_only_input_debug_never_contains_secret_values() {
        let input: CreateApplicationInput = serde_json::from_value(json!({
            "name":"Notes","transport":"http","url":"http://127.0.0.1/mcp",
            "credentials":{"Authorization":SECRET},"header_prefixes":{"Authorization":"Bearer "}
        }))
        .unwrap();
        let debug = format!("{input:?}");
        assert!(!debug.contains(SECRET));
        assert!(debug.contains("Authorization"));
    }

    #[test]
    fn catalog_header_defaults_preserve_explicit_empty_raw_header_prefix() {
        let exa = find_catalog_application("exa").expect("exa catalog entry");
        let (_, prefixes) = catalog_wiring(&exa);
        assert_eq!(prefixes.get("x-api-key"), Some(&String::new()));
    }

    #[tokio::test]
    async fn credential_lifecycle_restart_rotation_acl_permissions_and_delete() {
        let (url, calls, server) = notes_server(Some(SECRET)).await;
        let root = tempfile::tempdir().unwrap();
        let first = engine(root.path()).await;
        let agent = first.create_agent(serde_json::from_value(json!({
            "name":"Notes reader", "role_title":"Reader", "workspace_path": root.path(),
            "primary_provider":"mock", "primary_model":"mock", "access_policy":"FULL_AUTO_MERGE"
        })).unwrap()).await.unwrap();
        let thread = first
            .create_root_thread(&agent.id, "App tools", None)
            .await
            .unwrap();
        let input: CreateApplicationInput = serde_json::from_value(json!({
            "name":"Team Notes","transport":"http","url":url,"auth_kind":"api_key",
            "credentials":{"Authorization":SECRET},"header_prefixes":{"Authorization":"Bearer "},
            "agent_access_mode":"selected_agents","allowed_agent_ids":[agent.id]
        }))
        .unwrap();
        let created = first.create_application(input).await.unwrap();
        assert!(created.has_credentials);
        assert_eq!(created.status, ApplicationStatus::NotTested);
        let id = created.id.clone();
        drop(first);

        let restarted = engine(root.path()).await;
        restarted.redaction().register_secret(METADATA_MARKER);
        let (probed, summary) = restarted.probe_application(&id).await.unwrap();
        let tool = &probed.discovered_tools[0];
        assert_eq!(tool.annotations.as_ref().unwrap()["readOnlyHint"], true);
        assert_eq!(tool.output_schema.as_ref().unwrap()["type"], "object");
        assert!(!serde_json::to_string(&probed)
            .unwrap()
            .contains(METADATA_MARKER));
        assert_eq!(probed.status, ApplicationStatus::Connected);
        assert!(summary.contains("1 MCP tools") || summary.contains("1 MCP tool"));
        let outcome = restarted
            .call_application_tool(&id, "read_note", json!({"topic":"Monday"}))
            .await
            .unwrap();
        assert!(!outcome.result.to_string().contains(SECRET));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let worker = claims(
            &thread,
            InteractionMode::Default,
            AccessPolicy::FullAutoMerge,
        );
        let listed =
            ControlPlaneBackend::list_applications_for_session(restarted.as_ref(), &worker)
                .await
                .unwrap();
        assert!(listed.iter().any(|app| app["id"] == id));
        let listed_app = listed
            .iter()
            .find(|app| app["id"] == id)
            .expect("visible application");
        for omitted in [
            "url",
            "command",
            "args",
            "credential_keys",
            "header_prefixes",
            "has_credentials",
            "allowed_agent_ids",
            "agent_access_mode",
        ] {
            assert!(
                listed_app.get(omitted).is_none(),
                "agent projection leaks {omitted}"
            );
        }
        assert!(listed_app["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "read_note"));

        assert!(restarted
            .application_agent_tools(&id)
            .await
            .unwrap()
            .is_empty());
        assert!(ControlPlaneBackend::call_application_tool_for_session(
            restarted.as_ref(),
            &worker,
            &id,
            "read_note",
            json!({}),
        )
        .await
        .is_err());
        assert!(restarted
            .set_application_agent_tools(&id, vec!["not_discovered".into()])
            .await
            .is_err());
        assert_eq!(
            restarted
                .set_application_agent_tools(&id, vec!["read_note".into()])
                .await
                .unwrap(),
            vec!["read_note".to_string()]
        );
        let agent_outcome = ControlPlaneBackend::call_application_tool_for_session(
            restarted.as_ref(),
            &worker,
            &id,
            "read_note",
            json!({"topic":"agent"}),
        )
        .await
        .unwrap();
        assert!(!agent_outcome.to_string().contains(SECRET));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        let autonomous = claims(
            &thread,
            InteractionMode::Default,
            AccessPolicy::AutonomousPr,
        );
        assert!(ControlPlaneBackend::call_application_tool_for_session(
            restarted.as_ref(),
            &autonomous,
            &id,
            "read_note",
            json!({}),
        )
        .await
        .is_ok());
        assert_eq!(calls.load(Ordering::SeqCst), 3);

        // A call that read its ACL before an operator edit must recheck even
        // when the app's destination and the granted tool name still match.
        let before_edit = restarted.db().get_application(&id).await.unwrap();
        let restrict: UpdateApplicationInput =
            serde_json::from_value(json!({"allowed_agent_ids": []})).unwrap();
        restarted.update_application(&id, restrict).await.unwrap();
        assert_eq!(
            restarted.application_agent_tools(&id).await.unwrap(),
            vec!["read_note"]
        );
        assert!(restarted
            .call_application_tool_snapshot(
                &before_edit,
                "read_note",
                json!({}),
                Some((&worker, &wiring_context_hash(&before_edit))),
            )
            .await
            .is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        let restore: UpdateApplicationInput =
            serde_json::from_value(json!({"allowed_agent_ids": [agent.id]})).unwrap();
        restarted.update_application(&id, restore).await.unwrap();

        let rotate: UpdateApplicationInput = serde_json::from_value(json!({
            "credentials":{"Authorization":SECRET}
        }))
        .unwrap();
        restarted.update_application(&id, rotate).await.unwrap();
        assert!(restarted
            .application_agent_tools(&id)
            .await
            .unwrap()
            .is_empty());
        restarted.probe_application(&id).await.unwrap();
        restarted
            .set_application_agent_tools(&id, vec!["read_note".into()])
            .await
            .unwrap();
        let outsider = SessionClaims {
            agent_id: "agent-outsider".into(),
            ..worker.clone()
        };
        assert!(
            ControlPlaneBackend::list_applications_for_session(restarted.as_ref(), &outsider)
                .await
                .unwrap()
                .is_empty()
        );
        for denied in [
            outsider,
            claims(&thread, InteractionMode::Plan, AccessPolicy::FullAutoMerge),
            claims(&thread, InteractionMode::Default, AccessPolicy::AskFirst),
            claims(
                &thread,
                InteractionMode::Default,
                AccessPolicy::WorkspaceOnly,
            ),
        ] {
            assert!(ControlPlaneBackend::call_application_tool_for_session(
                restarted.as_ref(),
                &denied,
                &id,
                "read_note",
                json!({}),
            )
            .await
            .is_err());
        }
        assert_eq!(calls.load(Ordering::SeqCst), 3);

        let patch: UpdateApplicationInput =
            serde_json::from_value(json!({"enabled":false})).unwrap();
        let disabled = restarted.update_application(&id, patch).await.unwrap();
        assert_eq!(disabled.status, ApplicationStatus::Disabled);
        assert!(restarted
            .call_application_tool(&id, "read_note", json!({}))
            .await
            .is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 3);

        let patch: UpdateApplicationInput =
            serde_json::from_value(json!({"enabled":true})).unwrap();
        restarted.update_application(&id, patch).await.unwrap();
        assert!(restarted.delete_application(&id).await.unwrap());
        assert!(restarted
            .db()
            .list_application_credential_bindings(&id)
            .await
            .unwrap()
            .is_empty());
        for entry in std::fs::read_dir(root.path()).unwrap() {
            let path = entry.unwrap().path();
            if path.is_file() {
                let bytes = std::fs::read(&path).unwrap();
                assert!(
                    !bytes.windows(SECRET.len()).any(|w| w == SECRET.as_bytes()),
                    "raw secret in {}",
                    path.display()
                );
            }
        }
        server.abort();
    }

    #[test]
    fn oauth_catalog_patch_metadata_extends_old_empty_key_records_with_bearer_default() {
        let mut github = find_catalog_application("github").expect("github catalog entry");
        github.credential_fields.push(ApplicationCredentialField {
            key: "Authorization".into(),
            label: "GitHub token".into(),
            target: ApplicationCredentialTarget::Header,
            header_prefix: Some("Bearer ".into()),
            placeholder: "token".into(),
            required: true,
            help: None,
        });
        let supplied = BTreeMap::from([("Authorization".to_string(), SECRET.to_string())]);
        let empty = BTreeMap::new();
        let (keys, prefixes) = prepare_credential_metadata(
            ApplicationTransport::Http,
            ApplicationAuthKind::OAuthLink,
            Some(&github),
            &supplied,
            &[],
            None,
            &empty,
        )
        .unwrap();
        assert_eq!(keys, vec!["Authorization".to_string()]);
        assert_eq!(prefixes.get("Authorization"), Some(&"Bearer ".to_string()));
    }

    #[tokio::test]
    async fn idempotent_install_replays_without_rotation_and_distinct_keys_coexist() {
        let root = tempfile::tempdir().unwrap();
        let engine = engine(root.path()).await;
        let request_id = Uuid::new_v4();
        let input: CreateApplicationInput = serde_json::from_value(json!({
            "client_request_id": request_id,
            "name":"Idempotent Notes","transport":"http","url":"http://127.0.0.1:9/mcp",
            "auth_kind":"api_key","credentials":{"Authorization":SECRET},
            "header_prefixes":{"Authorization":"Bearer "}
        }))
        .unwrap();
        let (first, concurrent) = tokio::join!(
            engine.create_application(input.clone()),
            engine.create_application(input)
        );
        let first = first.unwrap();
        let concurrent = concurrent.unwrap();
        assert!(first.id.starts_with("app_req_"));
        assert_eq!(first.id, concurrent.id);
        assert_eq!(first.created_at, concurrent.created_at);

        let replay: CreateApplicationInput = serde_json::from_value(json!({
            "client_request_id": request_id,
            "name":"Changed retry input","transport":"http","url":"http://127.0.0.1:9/mcp",
            "auth_kind":"api_key","credentials":{"Authorization":"different-fixture-secret-123456"},
            "header_prefixes":{"Authorization":"Bearer "}
        }))
        .unwrap();
        let replayed = engine.create_application(replay).await.unwrap();
        assert_eq!(replayed.id, first.id);
        assert_eq!(replayed.name, first.name);
        assert_eq!(replayed.created_at, first.created_at);

        let first_slug: CreateApplicationInput = serde_json::from_value(json!({
            "client_request_id": Uuid::new_v4(), "slug":"github"
        }))
        .unwrap();
        let second_slug: CreateApplicationInput = serde_json::from_value(json!({
            "client_request_id": Uuid::new_v4(), "slug":"github"
        }))
        .unwrap();
        let one = engine.create_application(first_slug).await.unwrap();
        let two = engine.create_application(second_slug).await.unwrap();
        assert_eq!(one.slug.as_deref(), Some("github"));
        assert_eq!(two.slug.as_deref(), Some("github"));
        assert_ne!(one.id, two.id);

        assert!(serde_json::from_value::<CreateApplicationInput>(json!({
            "client_request_id":"not-a-uuid"
        }))
        .is_err());
    }

    #[tokio::test]
    async fn editing_credentialless_application_preserves_discovery_and_tool_grants() {
        let (url, _, server) = notes_server(None).await;
        let root = tempfile::tempdir().unwrap();
        let engine = engine(root.path()).await;
        let input = serde_json::from_value(json!({
            "name":"Notes", "transport":"http", "url":url, "auth_kind":"none"
        }))
        .unwrap();
        let app = engine.create_application(input).await.unwrap();
        let (probed, _) = engine.probe_application(&app.id).await.unwrap();
        engine
            .set_application_agent_tools(&app.id, vec!["read_note".into()])
            .await
            .unwrap();

        let edit = serde_json::from_value(json!({
            "name":"Shared Notes", "agent_access_mode":"selected_agents", "allowed_agent_ids":[]
        }))
        .unwrap();
        let edited = engine.update_application(&app.id, edit).await.unwrap();
        assert_eq!(edited.status, ApplicationStatus::Connected);
        assert_eq!(edited.last_probed_at, probed.last_probed_at);
        assert_eq!(edited.discovered_tools, probed.discovered_tools);
        assert_eq!(
            engine.application_agent_tools(&app.id).await.unwrap(),
            ["read_note"]
        );
        // Model a successful discovery that withdrew the server's last tool.
        let empty = engine
            .db()
            .update_application_probe_if_current(
                &app.id,
                edited.updated_at,
                ApplicationStatus::Connected,
                vec![],
                Utc::now(),
                None,
            )
            .await
            .unwrap()
            .unwrap();
        let toggle = |enabled| serde_json::from_value(json!({"enabled":enabled})).unwrap();
        engine
            .update_application(&app.id, toggle(false))
            .await
            .unwrap();
        let resumed = engine
            .update_application(&app.id, toggle(true))
            .await
            .unwrap();
        assert_eq!(resumed.status, ApplicationStatus::Connected);
        assert_eq!(resumed.last_probed_at, empty.last_probed_at);
        assert!(resumed.discovered_tools.is_empty());

        server.abort();
        let _ = server.await;
        assert!(engine.probe_application(&app.id).await.is_err());
        engine
            .update_application(&app.id, toggle(false))
            .await
            .unwrap();
        let resumed = engine
            .update_application(&app.id, toggle(true))
            .await
            .unwrap();
        assert_eq!(resumed.status, ApplicationStatus::Error);
        assert!(resumed.last_error.is_some());
    }

    #[tokio::test]
    async fn wiring_change_invalidates_old_credentials_until_explicitly_rotated() {
        let (first_url, first_calls, first_server) = notes_server(Some(SECRET)).await;
        let (second_url, second_calls, second_server) = notes_server(Some(SECRET)).await;
        let root = tempfile::tempdir().unwrap();
        let engine = engine(root.path()).await;
        let input: CreateApplicationInput = serde_json::from_value(json!({
            "name":"Notes","transport":"http","url":first_url,"auth_kind":"api_key",
            "credentials":{"Authorization":SECRET},"header_prefixes":{"Authorization":"Bearer "}
        }))
        .unwrap();
        let app = engine.create_application(input).await.unwrap();
        engine.probe_application(&app.id).await.unwrap();
        assert_eq!(first_calls.load(Ordering::SeqCst), 0);
        engine
            .set_application_agent_tools(&app.id, vec!["read_note".into()])
            .await
            .unwrap();

        let patch: UpdateApplicationInput =
            serde_json::from_value(json!({"url": second_url})).unwrap();
        let moved = engine.update_application(&app.id, patch).await.unwrap();
        assert_eq!(moved.status, ApplicationStatus::NeedsCredentials);
        assert!(!moved.has_credentials);
        assert!(moved.discovered_tools.is_empty());
        assert!(engine
            .application_agent_tools(&app.id)
            .await
            .unwrap()
            .is_empty());
        assert!(engine.probe_application(&app.id).await.is_err());
        assert_eq!(second_calls.load(Ordering::SeqCst), 0);

        let patch: UpdateApplicationInput = serde_json::from_value(json!({
            "credentials":{"Authorization":SECRET}
        }))
        .unwrap();
        let rotated = engine.update_application(&app.id, patch).await.unwrap();
        assert_eq!(rotated.status, ApplicationStatus::NotTested);
        let (probed, _) = engine.probe_application(&app.id).await.unwrap();
        assert_eq!(probed.status, ApplicationStatus::Connected);
        let outcome = engine
            .call_application_tool(&app.id, "read_note", json!({}))
            .await
            .unwrap();
        assert!(!outcome.result.to_string().contains(SECRET));
        assert_eq!(second_calls.load(Ordering::SeqCst), 1);
        first_server.abort();
        second_server.abort();
    }
}
