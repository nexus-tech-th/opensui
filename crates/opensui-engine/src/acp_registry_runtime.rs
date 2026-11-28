use opensui_acp::{
    auto_update_mode_from_env, AcpAutoUpdateMode, AcpRegistryCatalogSnapshot, AcpRegistrySource,
};
use opensui_protocol::WsServerEvent;
use serde_json::{json, Value};

use crate::error::{EngineError, EngineResult};
use crate::orchestrator::OrchestratorEngine;

fn registry_missing() -> EngineError {
    EngineError::InvalidState("ACP registry manager is not attached to this engine".into())
}

impl OrchestratorEngine {
    pub fn acp_catalog_snapshot(&self) -> EngineResult<AcpRegistryCatalogSnapshot> {
        let manager = self.acp_registry().ok_or_else(registry_missing)?;
        Ok(manager.catalog_snapshot())
    }

    /// Refresh dynamic providers after a catalog/install mutation. Registration is local and
    /// non-blocking, so it is safe both in HTTP handlers and background maintenance.
    pub fn acp_refresh_providers(&self) {
        self.refresh_acp_registry_providers();
    }

    pub async fn acp_sync_registry_now(&self) -> EngineResult<Value> {
        let manager = self.acp_registry().ok_or_else(registry_missing)?;
        let result = manager.sync_registry().await?;
        self.acp_refresh_providers();
        let agent_count = result.document.agents.len();
        let not_modified = result.source == AcpRegistrySource::NotModified;
        let payload = json!({
            "synced": true,
            "not_modified": not_modified,
            "agent_count": agent_count,
            "updated_at": chrono::Utc::now(),
            "source": result.source,
            "used_cache_fallback": result.used_cache_fallback,
        });
        let _ = self
            .audit()
            .record(
                "system",
                "opensui-daemon",
                "acp_registry.sync",
                Some("acp_registry"),
                None,
                None,
                None,
                payload.clone(),
            )
            .await;
        self.broadcast_ws(WsServerEvent::AcpRegistryUpdated {
            action: "sync".into(),
            agent_id: None,
            version: None,
            details: payload.clone(),
        });
        Ok(payload)
    }

    pub async fn acp_install_agent_now(
        &self,
        agent_id: &str,
        allow_unverified_hashless: bool,
    ) -> EngineResult<Value> {
        let manager = self.acp_registry().ok_or_else(registry_missing)?;
        let before = manager.installed_launch(agent_id).ok();
        let launch = manager
            .install_or_update_agent_with_options(agent_id, allow_unverified_hashless)
            .await?;
        self.acp_refresh_providers();
        let action = match before.as_ref() {
            Some(old) if old.version != launch.version => "agent_upgraded",
            Some(_) => "agent_reinstalled",
            None => "agent_installed",
        };
        let payload = json!({
            "id": agent_id,
            "provider_id": format!("acp:{agent_id}"),
            "installed": true,
            "version": launch.version,
            "previous_version": before.as_ref().map(|old| old.version.clone()),
            "distribution_kind": launch.distribution_kind,
            "checksum_verified": launch.checksum_verified,
            "observed_sha256": launch.observed_sha256,
            "allow_unverified_hashless": allow_unverified_hashless,
        });
        let _ = self
            .audit()
            .record(
                "system",
                "opensui-daemon",
                &format!("acp_registry.{action}"),
                Some("acp_agent"),
                Some(agent_id),
                None,
                None,
                payload.clone(),
            )
            .await;
        self.broadcast_ws(WsServerEvent::AcpRegistryUpdated {
            action: action.into(),
            agent_id: Some(agent_id.into()),
            version: payload
                .get("version")
                .and_then(Value::as_str)
                .map(str::to_string),
            details: payload.clone(),
        });
        Ok(payload)
    }

    pub async fn acp_update_agent_now(&self, agent_id: &str) -> EngineResult<Value> {
        self.acp_install_agent_now(agent_id, false).await
    }

    pub async fn acp_rollback_agent_now(&self, agent_id: &str) -> EngineResult<Value> {
        let manager = self.acp_registry().ok_or_else(registry_missing)?;
        let launch = manager.rollback_agent(agent_id)?;
        self.acp_refresh_providers();
        let previous_version = manager.installed_agents().ok().and_then(|records| {
            records
                .into_iter()
                .find(|record| record.agent_id == agent_id)
                .and_then(|record| record.previous.map(|previous| previous.version))
        });
        let payload = json!({
            "id": agent_id,
            "provider_id": format!("acp:{agent_id}"),
            "rolled_back": true,
            "active_version": launch.version,
            "previous_version": previous_version,
            "distribution_kind": launch.distribution_kind,
            "checksum_verified": launch.checksum_verified,
        });
        let active_version = payload
            .get("active_version")
            .and_then(Value::as_str)
            .map(str::to_string);
        let _ = self
            .audit()
            .record(
                "system",
                "opensui-daemon",
                "acp_registry.agent_rolled_back",
                Some("acp_agent"),
                Some(agent_id),
                None,
                None,
                payload.clone(),
            )
            .await;
        self.broadcast_ws(WsServerEvent::AcpRegistryUpdated {
            action: "agent_rolled_back".into(),
            agent_id: Some(agent_id.into()),
            version: active_version,
            details: payload.clone(),
        });
        Ok(payload)
    }

    /// Run one manual auto-update sweep. `sync_only` refreshes catalog metadata but never
    /// installs upgrades; `disabled` affects only the background loop and does not block this
    /// explicit operator-requested sweep.
    pub async fn acp_auto_update_now(&self) -> EngineResult<Value> {
        let manager = self.acp_registry().ok_or_else(registry_missing)?;
        let mode = auto_update_mode_from_env();
        if mode == AcpAutoUpdateMode::SyncOnly {
            let sync = self.acp_sync_registry_now().await?;
            let installed_count = manager.installed_agents()?.len();
            return Ok(json!({
                "checked": installed_count,
                "updated": 0,
                "skipped": installed_count,
                "failed": 0,
                "mode": mode.as_str(),
                "sync": sync,
                "updated_agents": Vec::<String>::new(),
                "failed_agents": Vec::<Value>::new(),
            }));
        }
        let report = manager.auto_update_installed().await?;
        self.acp_refresh_providers();
        for agent_id in &report.updated {
            if let Ok(launch) = manager.installed_launch(agent_id) {
                let details = json!({
                    "id": agent_id,
                    "version": launch.version,
                    "checksum_verified": launch.checksum_verified,
                    "source": "auto_update",
                });
                let _ = self
                    .audit()
                    .record(
                        "system",
                        "opensui-daemon",
                        "acp_registry.agent_upgraded",
                        Some("acp_agent"),
                        Some(agent_id),
                        None,
                        None,
                        details.clone(),
                    )
                    .await;
                self.broadcast_ws(WsServerEvent::AcpRegistryUpdated {
                    action: "agent_upgraded".into(),
                    agent_id: Some(agent_id.clone()),
                    version: Some(launch.version),
                    details,
                });
            }
        }
        let checked = report.updated.len() + report.unchanged.len() + report.failed.len();
        Ok(json!({
            "checked": checked,
            "updated": report.updated.len(),
            "skipped": report.unchanged.len(),
            "failed": report.failed.len(),
            "mode": mode.as_str(),
            "total_catalog_agents": report.total_catalog_agents,
            "updated_agents": report.updated,
            "skipped_agents": report.unchanged,
            "failed_agents": report.failed,
        }))
    }
}
