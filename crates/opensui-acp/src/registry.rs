use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, OnceLock, RwLock};

use async_trait::async_trait;
use chrono::Utc;
use opensui_protocol::ModelTarget;
use opensui_vault::RedactionRegistry;

use crate::acp_protocol::{sanitize_model_id, AcpProtocolClient};
use crate::acp_registry::{host_target_key, AcpRegistryAgent, AcpRegistryManager};

use crate::adapter::{
    ProviderAdapter, ProviderCapabilities, ProviderError, ProviderModelInfo,
    ProviderModelProbeResult, ProviderTurnRequest, ProviderTurnResponse,
};
use crate::providers::{
    ClaudeCliAdapter, CodexCliAdapter, DevinCliAdapter, GeminiCliAdapter, LocalOpenAiAdapter,
    OpenCodeAcpAdapter,
};

fn intern_acp_provider_id(value: String) -> &'static str {
    static IDS: OnceLock<RwLock<HashMap<String, &'static str>>> = OnceLock::new();
    let ids = IDS.get_or_init(|| RwLock::new(HashMap::new()));
    if let Some(existing) = ids.read().expect("ACP provider intern lock").get(&value) {
        return existing;
    }
    let mut guard = ids.write().expect("ACP provider intern lock");
    if let Some(existing) = guard.get(&value) {
        return existing;
    }
    let leaked: &'static str = Box::leak(value.clone().into_boxed_str());
    guard.insert(value, leaked);
    leaked
}

/// Dynamic catalog metadata exposed alongside the intentionally stable
/// `ProviderCapabilities` API. Keeping this side-channel separate preserves
/// backwards compatibility while letting OpenSUI display registry version,
/// icon, description, installability, and distribution kind.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AcpRegistryProviderMetadata {
    pub provider_id: String,
    pub agent_id: String,
    pub display_name: String,
    pub version: String,
    pub description: String,
    #[serde(default)]
    pub icon: Option<String>,
    pub distribution_type: String,
    pub installable: bool,
    pub installed: bool,
}

/// Universal adapter that exposes any official ACP registry agent through the
/// same OpenSUI provider interface. Registry IDs are canonicalized as
/// `acp:<id>` so they cannot silently replace the hand-written local adapters.
pub struct AcpRegistryAdapter {
    provider_id: &'static str,
    agent_id: String,
    display_name: String,
    version: String,
    description: String,
    icon: Option<String>,
    distribution_available: bool,
    manager: AcpRegistryManager,
}

impl AcpRegistryAdapter {
    pub fn new(manager: AcpRegistryManager, agent: AcpRegistryAgent) -> Self {
        let canonical = format!("acp:{}", agent.id);
        let provider_id = intern_acp_provider_id(canonical);
        let distribution_available = agent
            .distribution
            .binary
            .as_ref()
            .map(|binary| binary.contains_key(host_target_key()))
            .unwrap_or(false)
            || agent.distribution.npx.is_some()
            || agent.distribution.uvx.is_some();
        Self {
            provider_id,
            agent_id: agent.id,
            display_name: agent.name,
            version: agent.version,
            description: agent.description,
            icon: agent.icon,
            distribution_available,
            manager,
        }
    }

    pub fn catalog_metadata(&self) -> AcpRegistryProviderMetadata {
        AcpRegistryProviderMetadata {
            provider_id: self.provider_id.to_string(),
            agent_id: self.agent_id.clone(),
            display_name: self.display_name.clone(),
            version: self.version.clone(),
            description: self.description.clone(),
            icon: self.icon.clone(),
            distribution_type: "resolved".to_string(),
            installable: self.distribution_available,
            installed: self.manager.installed_launch(&self.agent_id).is_ok(),
        }
    }

    pub fn agent_id(&self) -> &str {
        &self.agent_id
    }

    pub fn registry_version(&self) -> &str {
        &self.version
    }

    pub fn registry_description(&self) -> &str {
        &self.description
    }

    pub fn registry_icon(&self) -> Option<&str> {
        self.icon.as_deref()
    }
}

#[async_trait]
impl ProviderAdapter for AcpRegistryAdapter {
    fn provider_id(&self) -> &'static str {
        self.provider_id
    }

    fn capabilities(&self) -> ProviderCapabilities {
        let installed = self.manager.installed_launch(&self.agent_id).is_ok();
        let binary_available = self.distribution_available || installed;
        let cached = self.manager.cached_models(&self.agent_id);
        let (models, model_details, models_source) = match cached {
            Some(entry) if !entry.models.is_empty() => (
                entry.models.iter().map(|m| m.id.clone()).collect(),
                entry.models,
                Some("acp_cached".to_string()),
            ),
            _ => (
                vec!["default".to_string()],
                Vec::new(),
                Some("static".to_string()),
            ),
        };
        ProviderCapabilities {
            provider_id: self.provider_id.to_string(),
            display_name: self.display_name.clone(),
            models,
            supports_resume: true,
            supports_native_compact: false,
            supports_mcp: true,
            binary_available,
            installed,
            model_details,
            models_source,
        }
    }

    async fn probe_models(
        &self,
        cwd: &Path,
        refresh: bool,
        install_if_missing: bool,
        redaction: &RedactionRegistry,
    ) -> Result<ProviderModelProbeResult, ProviderError> {
        self.probe_models_with_home(cwd, refresh, install_if_missing, None, redaction)
            .await
    }

    async fn probe_models_with_home(
        &self,
        cwd: &Path,
        refresh: bool,
        install_if_missing: bool,
        credential_home: Option<&Path>,
        redaction: &RedactionRegistry,
    ) -> Result<ProviderModelProbeResult, ProviderError> {
        self.probe_models_inner(
            cwd,
            refresh,
            install_if_missing,
            credential_home,
            true,
            redaction,
        )
        .await
    }

    async fn probe_models_isolated(
        &self,
        cwd: &Path,
        refresh: bool,
        credential_home: &Path,
        redaction: &RedactionRegistry,
    ) -> Result<ProviderModelProbeResult, ProviderError> {
        self.probe_models_inner(cwd, refresh, false, Some(credential_home), false, redaction)
            .await
    }

    async fn execute_turn(
        &self,
        req: ProviderTurnRequest,
    ) -> Result<ProviderTurnResponse, ProviderError> {
        self.execute_turn_inner(req).await
    }
}

impl AcpRegistryAdapter {
    async fn probe_models_inner(
        &self,
        cwd: &Path,
        refresh: bool,
        install_if_missing: bool,
        credential_home: Option<&Path>,
        use_global_cache: bool,
        redaction: &RedactionRegistry,
    ) -> Result<ProviderModelProbeResult, ProviderError> {
        let now = Utc::now();
        let manager = self.manager.clone();
        let agent_id = self.agent_id.clone();
        let (cached, existing_launch) = tokio::task::spawn_blocking(move || {
            (
                if use_global_cache {
                    manager.cached_models(&agent_id)
                } else {
                    None
                },
                manager.installed_launch(&agent_id),
            )
        })
        .await
        .map_err(|err| ProviderError::ExecutionFailed {
            provider: self.provider_id.into(),
            message: format!("ACP registry lookup task failed: {err}"),
        })?;
        let installed = existing_launch.is_ok();
        let binary_available = self.distribution_available || installed;

        if use_global_cache && !refresh {
            if let Some(entry) = cached.as_ref() {
                if !entry.models.is_empty() && entry.is_fresh(now) {
                    return Ok(ProviderModelProbeResult {
                        provider_id: self.provider_id.to_string(),
                        models: entry.models.iter().map(|m| m.id.clone()).collect(),
                        model_details: entry.models.clone(),
                        source: "acp_cached".into(),
                        cached_at: Some(entry.cached_at),
                        binary_available,
                        installed,
                        auth_required: false,
                        warning: None,
                    });
                }
            }
        }

        let fallback = |installed_flag: bool,
                        auth_required: bool,
                        warning: String|
         -> ProviderModelProbeResult {
            if let Some(entry) = cached.as_ref().filter(|e| !e.models.is_empty()) {
                ProviderModelProbeResult {
                    provider_id: self.provider_id.to_string(),
                    models: entry.models.iter().map(|m| m.id.clone()).collect(),
                    model_details: entry.models.clone(),
                    source: "acp_cached".into(),
                    cached_at: Some(entry.cached_at),
                    binary_available: self.distribution_available || installed_flag,
                    installed: installed_flag,
                    auth_required,
                    warning: Some(redaction.redact_text(&warning)),
                }
            } else {
                ProviderModelProbeResult {
                    provider_id: self.provider_id.to_string(),
                    models: vec!["default".to_string()],
                    model_details: Vec::new(),
                    source: "static".into(),
                    cached_at: None,
                    binary_available: self.distribution_available || installed_flag,
                    installed: installed_flag,
                    auth_required,
                    warning: Some(redaction.redact_text(&warning)),
                }
            }
        };

        let launch = match existing_launch {
            Ok(existing) => {
                let verify_copy = existing.clone();
                let verified = tokio::task::spawn_blocking(move || {
                    crate::acp_registry::verify_launch_integrity(&verify_copy)
                })
                .await
                .map_err(|err| ProviderError::ExecutionFailed {
                    provider: self.provider_id.into(),
                    message: format!("ACP integrity check task failed: {err}"),
                })?;
                if let Err(reason) = verified {
                    return Ok(fallback(
                        true,
                        false,
                        format!(
                            "ACP registry binary failed integrity validation and will not execute: {reason}"
                        ),
                    ));
                }
                existing
            }
            Err(crate::acp_registry::AcpRegistryError::NotInstalled(_)) => {
                if !install_if_missing {
                    return Ok(fallback(
                        false,
                        false,
                        format!(
                            "ACP agent '{}' is not installed yet. Install it to discover live models.",
                            self.display_name
                        ),
                    ));
                }
                if !self.manager.auto_install_on_use() {
                    return Ok(fallback(
                        false,
                        false,
                        format!(
                            "ACP agent '{}' is not installed yet and auto_install_on_use is disabled. Install it from the ACP Registry picker or enable OPENSUI_ACP_AUTO_INSTALL_ON_USE=true.",
                            self.display_name
                        ),
                    ));
                }
                let installed_launch =
                    match self.manager.install_or_update_agent(&self.agent_id).await {
                        Ok(launch) => launch,
                        Err(err) => {
                            return Ok(fallback(
                                false,
                                false,
                                format!("Failed to install '{}': {err}", self.display_name),
                            ));
                        }
                    };
                let verify_copy = installed_launch.clone();
                let verified = tokio::task::spawn_blocking(move || {
                    crate::acp_registry::verify_launch_integrity(&verify_copy)
                })
                .await
                .map_err(|err| ProviderError::ExecutionFailed {
                    provider: self.provider_id.into(),
                    message: format!("ACP integrity check task failed: {err}"),
                })?;
                if let Err(reason) = verified {
                    return Ok(fallback(
                        false,
                        false,
                        format!(
                            "Installed ACP binary failed integrity validation and will not execute: {reason}"
                        ),
                    ));
                }
                installed_launch
            }
            Err(err) => {
                return Ok(fallback(
                    false,
                    false,
                    format!("Failed to read installed ACP registry agent: {err}"),
                ));
            }
        };

        let spec = launch.command_spec();
        match AcpProtocolClient::new()
            .probe_models_with_home(&spec, cwd, credential_home, redaction)
            .await
        {
            Ok(catalog) if !catalog.models.is_empty() => {
                let cached_at = if use_global_cache {
                    let manager = self.manager.clone();
                    let agent_id = self.agent_id.clone();
                    let catalog_to_store = catalog.clone();
                    match tokio::task::spawn_blocking(move || {
                        manager.store_cached_models(&agent_id, &catalog_to_store)
                    })
                    .await
                    {
                        Ok(Ok(entry)) => Some(entry.cached_at),
                        Ok(Err(err)) => {
                            tracing::debug!(
                                agent_id = %self.agent_id,
                                error = %err,
                                "failed to persist ACP model cache"
                            );
                            Some(Utc::now())
                        }
                        Err(err) => {
                            tracing::debug!(
                                agent_id = %self.agent_id,
                                error = %err,
                                "ACP model cache task failed"
                            );
                            Some(Utc::now())
                        }
                    }
                } else {
                    None
                };
                Ok(ProviderModelProbeResult {
                    provider_id: self.provider_id.to_string(),
                    models: catalog.models.iter().map(|m| m.id.clone()).collect(),
                    model_details: catalog.models,
                    source: "acp_live".into(),
                    cached_at,
                    binary_available: true,
                    installed: true,
                    auth_required: false,
                    warning: None,
                })
            }
            Ok(_) => Ok(fallback(
                true,
                false,
                format!(
                    "ACP session for '{}' did not advertise any models.",
                    self.display_name
                ),
            )),
            Err(ProviderError::AuthRequired { .. }) => Ok(fallback(
                true,
                true,
                format!("Sign in to {} to discover live models.", self.display_name),
            )),
            Err(err) => Ok(fallback(true, false, err.to_string())),
        }
    }

    async fn execute_turn_inner(
        &self,
        req: ProviderTurnRequest,
    ) -> Result<ProviderTurnResponse, ProviderError> {
        // Respect OPENSUI_ACP_AUTO_UPDATE=sync_only/disabled: normal turn execution
        // uses an existing verified install as-is and never silently upgrades behind
        // the operator's back. Only missing agents trigger first-time installation;
        // corrupted installs fail closed.
        let manager = self.manager.clone();
        let agent_id = self.agent_id.clone();
        let existing_launch =
            tokio::task::spawn_blocking(move || manager.installed_launch(&agent_id))
                .await
                .map_err(|err| ProviderError::ExecutionFailed {
                    provider: self.provider_id.into(),
                    message: format!("ACP registry lookup task failed: {err}"),
                })?;
        let launch = match existing_launch {
            Ok(existing) => {
                let verify_copy = existing.clone();
                tokio::task::spawn_blocking(move || {
                    crate::acp_registry::verify_launch_integrity(&verify_copy)
                })
                .await
                .map_err(|err| ProviderError::ExecutionFailed {
                    provider: self.provider_id.into(),
                    message: format!("ACP integrity check task failed: {err}"),
                })?
                .map_err(|reason| ProviderError::ExecutionFailed {
                    provider: self.provider_id.into(),
                    message: format!(
                        "ACP registry binary failed integrity validation and will not execute: {reason}"
                    ),
                })?;
                existing
            }
            Err(crate::acp_registry::AcpRegistryError::NotInstalled(_)) => {
                if !self.manager.auto_install_on_use() {
                    return Err(ProviderError::ExecutionFailed {
                        provider: self.provider_id.into(),
                        message: format!(
                            "ACP registry agent '{}' is not installed; install it explicitly before use (auto_install_on_use is disabled)",
                            self.agent_id
                        ),
                    });
                }
                let installed = self
                    .manager
                    .install_or_update_agent(&self.agent_id)
                    .await
                    .map_err(|err| ProviderError::ExecutionFailed {
                        provider: self.provider_id.into(),
                        message: format!(
                            "failed to install ACP registry agent on first execution: {err}"
                        ),
                    })?;
                let verify_copy = installed.clone();
                tokio::task::spawn_blocking(move || {
                    crate::acp_registry::verify_launch_integrity(&verify_copy)
                })
                .await
                .map_err(|err| ProviderError::ExecutionFailed {
                    provider: self.provider_id.into(),
                    message: format!("ACP integrity check task failed: {err}"),
                })?
                .map_err(|reason| ProviderError::ExecutionFailed {
                    provider: self.provider_id.into(),
                    message: format!(
                        "ACP registry binary failed integrity validation and will not execute: {reason}"
                    ),
                })?;
                installed
            }
            Err(err) => {
                return Err(ProviderError::ExecutionFailed {
                    provider: self.provider_id.into(),
                    message: format!("failed to read installed ACP registry agent: {err}"),
                });
            }
        };
        let spec = launch.command_spec();
        let req_redaction = req.redaction.clone();
        let resp = AcpProtocolClient::new()
            .execute_turn(&spec, req)
            .await
            .map_err(|err| match err {
                ProviderError::ExecutionFailed { message, .. } => ProviderError::ExecutionFailed {
                    provider: self.provider_id.into(),
                    message,
                },
                other => other,
            })?;
        if let Some(discovered) = resp
            .metadata
            .get("discovered_models")
            .and_then(|value| serde_json::from_value::<Vec<ProviderModelInfo>>(value.clone()).ok())
        {
            let mut seen = std::collections::HashSet::new();
            let validated: Vec<ProviderModelInfo> = discovered
                .into_iter()
                .filter_map(|m| {
                    let id = sanitize_model_id(&m.id, &req_redaction)?;
                    if !seen.insert(id.clone()) {
                        return None;
                    }
                    Some(ProviderModelInfo {
                        id,
                        name: crate::acp_protocol::sanitize_model_text(
                            m.name.as_deref(),
                            160,
                            &req_redaction,
                        ),
                        description: crate::acp_protocol::sanitize_model_text(
                            m.description.as_deref(),
                            400,
                            &req_redaction,
                        ),
                    })
                })
                .collect();
            if !validated.is_empty() {
                let manager = self.manager.clone();
                let agent_id = self.agent_id.clone();
                match tokio::task::spawn_blocking(move || {
                    manager.update_cached_models_preserving_meta(&agent_id, validated)
                })
                .await
                {
                    Ok(Ok(_)) => {}
                    Ok(Err(err)) => {
                        tracing::debug!(
                            agent_id = %self.agent_id,
                            error = %err,
                            "failed to refresh ACP model cache from execute_turn"
                        );
                    }
                    Err(err) => {
                        tracing::debug!(
                            agent_id = %self.agent_id,
                            error = %err,
                            "ACP model cache refresh task failed"
                        );
                    }
                }
            }
        }
        Ok(resp)
    }
}

/// Registry of live provider adapters with automatic resume-fallback and backup-chain failover.
#[derive(Clone, Default)]
pub struct ProviderRegistry {
    adapters: Arc<RwLock<HashMap<String, Arc<dyn ProviderAdapter>>>>,
    acp_metadata: Arc<RwLock<BTreeMap<String, AcpRegistryProviderMetadata>>>,
}

impl ProviderRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register default local CLI & HTTP adapters (`claude-code`, `codex`, `gemini`, `opencode`, `local`).
    pub fn with_default_local_providers() -> Self {
        let reg = Self::new();
        reg.register(Arc::new(ClaudeCliAdapter));
        reg.register(Arc::new(CodexCliAdapter));
        reg.register(Arc::new(GeminiCliAdapter));
        reg.register(Arc::new(OpenCodeAcpAdapter));
        reg.register(Arc::new(DevinCliAdapter));
        reg.register(Arc::new(LocalOpenAiAdapter::default()));
        reg
    }

    /// Register every currently cached official ACP registry agent as a
    /// universal `acp:<id>` provider. Entries absent because the registry has
    /// not synced yet are simply skipped; callers can invoke this again after
    /// `AcpRegistryManager::sync_registry`.
    pub fn register_acp_registry_agents(&self, manager: &AcpRegistryManager) {
        let Ok(agents) = manager.list_agents() else {
            return;
        };
        let mut prepared = Vec::new();
        let mut active_provider_ids = std::collections::HashSet::new();
        for agent in agents {
            let distribution_type = if agent
                .distribution
                .binary
                .as_ref()
                .map(|binary| binary.contains_key(host_target_key()))
                .unwrap_or(false)
            {
                "binary"
            } else if agent.distribution.npx.is_some() {
                "npx"
            } else if agent.distribution.uvx.is_some() {
                "uvx"
            } else {
                "unavailable"
            };
            let adapter = AcpRegistryAdapter::new(manager.clone(), agent);
            let mut metadata = adapter.catalog_metadata();
            metadata.distribution_type = distribution_type.to_string();
            active_provider_ids.insert(metadata.provider_id.clone());
            prepared.push((metadata, adapter));
        }

        // Refresh is atomic and authoritative for the dynamic `acp:` namespace:
        // upsert all active entries and prune stale entries under a single write
        // lock so concurrent lookups never observe transient `UnknownProvider`
        // gaps. Hand-written non-ACP providers are never touched.
        {
            let mut metadata_guard = self
                .acp_metadata
                .write()
                .expect("ACP metadata registry lock");
            let mut adapter_guard = self.adapters.write().expect("provider registry lock");
            for (metadata, adapter) in prepared {
                let provider_id = metadata.provider_id.clone();
                metadata_guard.insert(provider_id.clone(), metadata);
                adapter_guard.insert(provider_id, Arc::new(adapter));
            }
            adapter_guard.retain(|provider_id, _| {
                !provider_id.starts_with("acp:") || active_provider_ids.contains(provider_id)
            });
            metadata_guard.retain(|provider_id, _| active_provider_ids.contains(provider_id));
        }
    }

    /// Construct the normal local provider registry and dynamically layer all
    /// cached official ACP registry agents on top without replacing existing
    /// `claude-code`, `codex`, `opencode`, `gemini`, `local`, or `mock` entries.
    pub fn with_acp_registry(manager: &AcpRegistryManager) -> Self {
        let registry = Self::with_default_local_providers();
        registry.register_acp_registry_agents(manager);
        registry
    }

    pub fn register(&self, adapter: Arc<dyn ProviderAdapter>) {
        let mut guard = self.adapters.write().expect("provider registry lock");
        guard.insert(adapter.provider_id().to_string(), adapter);
    }

    pub fn get(&self, provider_id: &str) -> Result<Arc<dyn ProviderAdapter>, ProviderError> {
        let guard = self.adapters.read().expect("provider registry lock");
        if let Some(adapter) = guard.get(provider_id) {
            return Ok(Arc::clone(adapter));
        }
        if !provider_id.starts_with("acp:") {
            if let Some(adapter) = guard.get(&format!("acp:{provider_id}")) {
                return Ok(Arc::clone(adapter));
            }
        }
        Err(ProviderError::UnknownProvider {
            provider: provider_id.to_string(),
        })
    }

    /// Metadata for dynamically registered official ACP catalog providers.
    pub fn acp_registry_metadata(&self) -> Vec<AcpRegistryProviderMetadata> {
        self.acp_metadata
            .read()
            .expect("ACP metadata registry lock")
            .values()
            .cloned()
            .collect()
    }

    pub fn list_capabilities(&self) -> Vec<ProviderCapabilities> {
        let guard = self.adapters.read().expect("provider registry lock");
        let mut caps: Vec<ProviderCapabilities> =
            guard.values().map(|a| a.capabilities()).collect();
        caps.sort_by(|a, b| {
            capability_sort_tier(a)
                .cmp(&capability_sort_tier(b))
                .then_with(|| {
                    a.display_name
                        .to_ascii_lowercase()
                        .cmp(&b.display_name.to_ascii_lowercase())
                })
                .then_with(|| a.provider_id.cmp(&b.provider_id))
        });
        caps
    }

    /// Probe live or cached model choices for a registered provider outside any lock.
    pub async fn probe_provider_models(
        &self,
        provider_id: &str,
        cwd: &Path,
        refresh: bool,
        install_if_missing: bool,
        redaction: &RedactionRegistry,
    ) -> Result<ProviderModelProbeResult, ProviderError> {
        self.probe_provider_models_with_home(
            provider_id,
            cwd,
            refresh,
            install_if_missing,
            None,
            redaction,
        )
        .await
    }

    /// Probe live or cached model choices using an optional caller-owned credential HOME.
    pub async fn probe_provider_models_with_home(
        &self,
        provider_id: &str,
        cwd: &Path,
        refresh: bool,
        install_if_missing: bool,
        credential_home: Option<&Path>,
        redaction: &RedactionRegistry,
    ) -> Result<ProviderModelProbeResult, ProviderError> {
        let adapter = self.get(provider_id)?;
        adapter
            .probe_models_with_home(cwd, refresh, install_if_missing, credential_home, redaction)
            .await
    }

    /// Execute a turn with automatic resume-expired fallback (using `handoff_builder`)
    /// and cross-provider backup-chain failover when the primary hits a usage limit.
    pub async fn execute_with_failover<F>(
        &self,
        mut req: ProviderTurnRequest,
        backup_chain: &[ModelTarget],
        handoff_builder: F,
    ) -> Result<(String, String, ProviderTurnResponse, bool), ProviderError>
    where
        F: Fn() -> String,
    {
        let primary_adapter = self.get(&req.provider)?;
        match primary_adapter.execute_turn(req.clone()).await {
            Ok(resp) => Ok((req.provider, req.model, resp, false)),
            Err(ProviderError::SessionExpired { .. }) => {
                // Retry fresh on the same provider with deterministic Portable Handoff.
                req.resume_session_id = None;
                let handoff = handoff_builder();
                crate::instructions::upsert_portable_handoff_delta(
                    &mut req.turn_context_deltas,
                    &handoff,
                );
                req.portable_handoff = Some(handoff);
                let resp = primary_adapter.execute_turn(req.clone()).await?;
                Ok((req.provider, req.model, resp, false))
            }
            Err(ProviderError::UsageLimitExceeded {
                provider,
                resets_at,
                message,
            }) => {
                if backup_chain.is_empty() {
                    return Err(ProviderError::UsageLimitExceeded {
                        provider,
                        resets_at,
                        message,
                    });
                }
                let handoff = handoff_builder();
                let mut last_err = ProviderError::UsageLimitExceeded {
                    provider,
                    resets_at,
                    message,
                };
                for backup in backup_chain {
                    let Ok(adapter) = self.get(&backup.provider) else {
                        continue;
                    };
                    let mut backup_req = req.clone();
                    backup_req.provider = backup.provider.clone();
                    backup_req.model = backup.model.clone();
                    backup_req.reasoning_effort = backup.reasoning_effort.clone();
                    backup_req.resume_session_id = None;
                    crate::instructions::upsert_portable_handoff_delta(
                        &mut backup_req.turn_context_deltas,
                        &handoff,
                    );
                    backup_req.portable_handoff = Some(handoff.clone());
                    match adapter.execute_turn(backup_req).await {
                        Ok(resp) => {
                            return Ok((backup.provider.clone(), backup.model.clone(), resp, true));
                        }
                        Err(e) => last_err = e,
                    }
                }
                Err(last_err)
            }
            Err(other) => Err(other),
        }
    }
}

fn capability_sort_tier(cap: &ProviderCapabilities) -> u8 {
    let is_acp = cap.provider_id.starts_with("acp:");
    if !is_acp && cap.binary_available && cap.installed {
        0
    } else if is_acp && cap.installed {
        1
    } else if is_acp && cap.binary_available && !cap.installed {
        2
    } else {
        3
    }
}
