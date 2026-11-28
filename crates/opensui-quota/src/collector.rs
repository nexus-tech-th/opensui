use opensui_db::Database;

use crate::error::QuotaResult;
use crate::probe::{ProbeReason, ProbeRegistry, QuotaProbeInput};
use crate::repository::QuotaRepository;
use crate::types::{ProviderAccount, ProviderHealthState};
use crate::QuotaProbeOutput;

/// Coordinates registered probes with durable snapshot persistence. The collector
/// intentionally performs network I/O outside any state-transition lock and stores
/// only normalized, secret-free quota evidence.
pub struct QuotaCollector {
    registry: ProbeRegistry,
    repository: QuotaRepository,
}

impl QuotaCollector {
    pub fn new(registry: ProbeRegistry, db: Database) -> Self {
        Self {
            registry,
            repository: QuotaRepository::new(db),
        }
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
            instance_environment: Default::default(),
            active_model: None,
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
                    .record_probe_failure(&account.id, ProviderHealthState::ProbeFailed, &error.to_string())
                    .await?;
                Err(error)
            }
        }
    }
}
