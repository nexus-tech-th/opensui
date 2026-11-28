use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use opensui_protocol::ModelTarget;

use crate::adapter::{
    ProviderAdapter, ProviderCapabilities, ProviderError, ProviderTurnRequest, ProviderTurnResponse,
};
use crate::providers::{
    ClaudeCliAdapter, CodexCliAdapter, GeminiCliAdapter, LocalOpenAiAdapter, OpenCodeAcpAdapter,
};

/// Registry of live provider adapters with automatic resume-fallback and backup-chain failover.
#[derive(Clone, Default)]
pub struct ProviderRegistry {
    adapters: Arc<RwLock<HashMap<String, Arc<dyn ProviderAdapter>>>>,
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
        reg.register(Arc::new(LocalOpenAiAdapter::default()));
        reg
    }

    pub fn register(&self, adapter: Arc<dyn ProviderAdapter>) {
        let mut guard = self.adapters.write().expect("provider registry lock");
        guard.insert(adapter.provider_id().to_string(), adapter);
    }

    pub fn get(&self, provider_id: &str) -> Result<Arc<dyn ProviderAdapter>, ProviderError> {
        let guard = self.adapters.read().expect("provider registry lock");
        guard
            .get(provider_id)
            .cloned()
            .ok_or_else(|| ProviderError::UnknownProvider {
                provider: provider_id.to_string(),
            })
    }

    pub fn list_capabilities(&self) -> Vec<ProviderCapabilities> {
        let guard = self.adapters.read().expect("provider registry lock");
        let mut caps: Vec<ProviderCapabilities> =
            guard.values().map(|a| a.capabilities()).collect();
        caps.sort_by(|a, b| a.provider_id.cmp(&b.provider_id));
        caps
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
                req.portable_handoff = Some(handoff_builder());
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
