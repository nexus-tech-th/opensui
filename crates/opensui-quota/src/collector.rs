use std::collections::BTreeMap;
use std::path::PathBuf;

use chrono::Utc;
use opensui_db::Database;
use serde::{Deserialize, Serialize};

use crate::error::QuotaResult;
use crate::probe::{ProbeReason, ProbeRegistry, QuotaProbeInput};
use crate::probes::util;
use crate::repository::QuotaRepository;
use crate::types::{AuthKind, PoolStrategy, ProviderAccount, ProviderHealthState};
use crate::QuotaProbeOutput;

/// Result for one account in a batch collection. Probe failures are captured per
/// account so one broken provider cannot prevent telemetry for every other provider.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountCollectionOutcome {
    pub account: ProviderAccount,
    #[serde(default)]
    pub output: Option<QuotaProbeOutput>,
    #[serde(default)]
    pub error: Option<String>,
}

/// Coordinates registered probes with durable snapshot persistence. The collector
/// intentionally performs network I/O outside any state-transition lock and stores
/// only normalized, secret-free quota evidence.
pub struct QuotaCollector {
    registry: ProbeRegistry,
    repository: QuotaRepository,
    instance_environment: BTreeMap<String, String>,
    active_model: Option<String>,
}

impl QuotaCollector {
    pub fn new(registry: ProbeRegistry, db: Database) -> Self {
        let instance_environment = capture_local_instance_environment();
        let active_model = util::env_value(
            &instance_environment,
            &["OPENSUI_ACTIVE_MODEL", "ACTIVE_MODEL"],
        );
        Self {
            registry,
            repository: QuotaRepository::new(db),
            instance_environment,
            active_model,
        }
    }

    pub fn new_with_environment(
        registry: ProbeRegistry,
        db: Database,
        instance_environment: BTreeMap<String, String>,
        active_model: Option<String>,
    ) -> Self {
        Self {
            registry,
            repository: QuotaRepository::new(db),
            instance_environment,
            active_model,
        }
    }

    pub fn with_instance_environment(mut self, environment: BTreeMap<String, String>) -> Self {
        self.instance_environment.extend(environment);
        self
    }

    pub fn with_active_model(mut self, model: impl Into<String>) -> Self {
        self.active_model = Some(model.into());
        self
    }

    pub fn repository(&self) -> &QuotaRepository {
        &self.repository
    }

    pub async fn collect_account(
        &self,
        account: ProviderAccount,
        reason: ProbeReason,
        cheap_local_only: bool,
    ) -> QuotaResult<QuotaProbeOutput> {
        let input = QuotaProbeInput {
            provider_account: account.clone(),
            instance_environment: self.instance_environment.clone(),
            active_model: self.active_model.clone(),
            probe_reason: reason,
            cheap_local_only,
        };
        match self.registry.probe(input).await {
            Ok(output) => {
                if output.snapshot.unavailable.is_none() {
                    self.repository.record_snapshot(&output.snapshot).await?;
                    self.repository
                        .mark_probe_success(&account.id, output.snapshot.checked_at)
                        .await?;
                } else {
                    self.repository
                        .record_probe_failure(
                            &account.id,
                            ProviderHealthState::ProbeFailed,
                            output
                                .snapshot
                                .unavailable
                                .as_ref()
                                .and_then(|unavailable| unavailable.message.as_deref())
                                .unwrap_or("quota probe unavailable"),
                        )
                        .await?;
                }
                Ok(output)
            }
            Err(error) => {
                self.repository
                    .record_probe_failure(
                        &account.id,
                        ProviderHealthState::ProbeFailed,
                        &error.to_string(),
                    )
                    .await?;
                Err(error)
            }
        }
    }

    /// Collect every enabled account already registered in SQLite. This is the
    /// daemon startup/background-worker entry point; no manual POST is required.
    pub async fn collect_all_registered_accounts(
        &self,
        reason: ProbeReason,
        cheap_local_only: bool,
    ) -> QuotaResult<Vec<AccountCollectionOutcome>> {
        let accounts = self.repository.list_provider_accounts(None, true).await?;
        let mut outcomes = Vec::new();
        for account in accounts {
            let result = self
                .collect_account(account.clone(), reason, cheap_local_only)
                .await;
            outcomes.push(collection_outcome(account, result));
        }
        Ok(outcomes)
    }

    /// Discover local transcript/endpoints, upsert deterministic account rows, and
    /// collect them immediately. Existing operator enablement/reserve settings are preserved.
    pub async fn collect_discovered_accounts(
        &self,
        reason: ProbeReason,
        cheap_local_only: bool,
    ) -> QuotaResult<Vec<AccountCollectionOutcome>> {
        let discovered = discover_local_accounts(&self.instance_environment);
        let mut outcomes = Vec::new();
        for mut account in discovered {
            if let Ok(existing) = self.repository.get_provider_account(&account.id).await {
                account.enabled = existing.enabled;
                account.interactive_reserve_percent = existing.interactive_reserve_percent;
                account.pool_strategy = existing.pool_strategy;
                account.label = existing.label.or(account.label);
            }
            self.repository.upsert_provider_account(&account).await?;
            let result = self
                .collect_account(account.clone(), reason, cheap_local_only)
                .await;
            outcomes.push(collection_outcome(account, result));
        }
        Ok(outcomes)
    }
}

fn collection_outcome(
    account: ProviderAccount,
    result: QuotaResult<QuotaProbeOutput>,
) -> AccountCollectionOutcome {
    match result {
        Ok(output) => AccountCollectionOutcome {
            account,
            output: Some(output),
            error: None,
        },
        Err(error) => AccountCollectionOutcome {
            account,
            output: None,
            error: Some(error.to_string()),
        },
    }
}

/// Capture only non-secret local probe configuration. API keys and credential
/// material are deliberately never copied into probe inputs or diagnostics.
pub fn capture_local_instance_environment() -> BTreeMap<String, String> {
    let mut environment = BTreeMap::new();
    for key in [
        "HOME",
        "USERPROFILE",
        "CLAUDE_CONFIG_DIR",
        "CLAUDE_PROJECTS_DIR",
        "CODEX_HOME",
        "CODEX_SESSIONS_DIR",
        "OLLAMA_HOST",
        "OLLAMA_URL",
        "OPENSUI_OLLAMA_URL",
        "VLLM_METRICS_URL",
        "OPENSUI_ACTIVE_MODEL",
        "ACTIVE_MODEL",
        "OPENSUI_TRANSCRIPT_SCAN_MAX_FILES",
        "OPENSUI_TRANSCRIPT_SCAN_MAX_BYTES_PER_FILE",
        "OPENSUI_TRANSCRIPT_SCAN_MAX_FILE_AGE_DAYS",
    ] {
        if let Ok(value) = std::env::var(key) {
            if !value.trim().is_empty() {
                environment.insert(key.to_string(), value);
            }
        }
    }
    environment
}

fn discovered_account(provider: &str, auth_kind: AuthKind, label: &str) -> ProviderAccount {
    let now = Utc::now();
    ProviderAccount {
        id: format!("local:{provider}"),
        provider: provider.to_string(),
        environment_id: "local".into(),
        label: Some(label.into()),
        email: None,
        workspace_id: None,
        plan: None,
        auth_kind,
        credential_ref: None,
        credential_fingerprint: Some(format!("discovered:{provider}:local")),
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

fn claude_projects_root(environment: &BTreeMap<String, String>) -> Option<PathBuf> {
    if let Some(direct) =
        util::env_value(environment, &["CLAUDE_PROJECTS_DIR", "claude_projects_dir"])
    {
        return Some(PathBuf::from(direct));
    }
    if let Some(config) = util::env_value(environment, &["CLAUDE_CONFIG_DIR", "claude_config_dir"])
    {
        let config = PathBuf::from(config);
        return Some(
            if config.file_name().and_then(|name| name.to_str()) == Some("projects") {
                config
            } else {
                config.join("projects")
            },
        );
    }
    util::env_value(environment, &["HOME", "USERPROFILE"])
        .map(|home| PathBuf::from(home).join(".claude").join("projects"))
}

fn codex_sessions_root(environment: &BTreeMap<String, String>) -> Option<PathBuf> {
    if let Some(direct) =
        util::env_value(environment, &["CODEX_SESSIONS_DIR", "codex_sessions_dir"])
    {
        return Some(PathBuf::from(direct));
    }
    if let Some(home) = util::env_value(environment, &["CODEX_HOME", "codex_home"]) {
        let home = PathBuf::from(home);
        return Some(
            if home.file_name().and_then(|name| name.to_str()) == Some("sessions") {
                home
            } else {
                home.join("sessions")
            },
        );
    }
    util::env_value(environment, &["HOME", "USERPROFILE"])
        .map(|home| PathBuf::from(home).join(".codex").join("sessions"))
}

/// Discover local provider accounts without probing upstream APIs or reading secrets.
pub fn discover_local_accounts(environment: &BTreeMap<String, String>) -> Vec<ProviderAccount> {
    let mut accounts = Vec::new();
    if claude_projects_root(environment).is_some_and(|path| path.is_dir()) {
        accounts.push(discovered_account(
            "claude-code",
            AuthKind::SubscriptionOAuth,
            "Claude Code (local transcripts)",
        ));
    }
    if codex_sessions_root(environment).is_some_and(|path| path.is_dir()) {
        accounts.push(discovered_account(
            "codex",
            AuthKind::SubscriptionOAuth,
            "Codex (local sessions)",
        ));
    }
    if util::env_value(
        environment,
        &["OPENSUI_OLLAMA_URL", "OLLAMA_HOST", "OLLAMA_URL"],
    )
    .is_some()
        || util::env_value(environment, &["VLLM_METRICS_URL"]).is_some()
    {
        accounts.push(discovered_account(
            "local",
            AuthKind::LocalServer,
            "Local GPU inference",
        ));
    }
    accounts
}
