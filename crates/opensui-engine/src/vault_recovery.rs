use chrono::Utc;
use opensui_vault::{SecretRef, SecretScope, VaultError, VaultRecoveryHandle};
use uuid::Uuid;

use crate::error::{EngineError, EngineResult};
use crate::orchestrator::OrchestratorEngine;

pub(crate) const MAX_VAULT_RECOVERY_TICKETS: i64 = 256;
const RECONCILE_BATCH_LIMIT: i64 = 32;

pub(crate) struct ReservedVaultStore {
    pub(crate) ticket_id: String,
    pub(crate) reference: SecretRef,
    handle: VaultRecoveryHandle,
}

pub(crate) fn new_recovery_ticket_id() -> String {
    format!("vrt_{}", Uuid::new_v4().simple())
}

fn operator_failure() -> EngineError {
    EngineError::VaultRecoveryRequired
}

fn retry_delay_seconds(attempt_count: i64) -> i64 {
    match attempt_count {
        0 | 1 => 5,
        2 => 10,
        3 => 20,
        4 => 30,
        _ => 60,
    }
}

impl OrchestratorEngine {
    /// Store one secret only after a deletion-only cleanup capability has been durably
    /// reserved in private control-plane storage. The ticket row never contains plaintext,
    /// a bearer MAC, scope, producer identity, or provider error text. A reference is
    /// returned only after its cleanup reservation has been removed; when removal is
    /// uncertain the reference is deliberately treated as unreturned and destroyed instead
    /// of being falsely exposed as usable.
    pub async fn store_secret_recoverable(
        &self,
        scope: SecretScope,
        plaintext: &str,
        ttl: chrono::Duration,
        one_use: bool,
    ) -> EngineResult<SecretRef> {
        let guard = self.vault_recovery_lock.lock().await;
        let stored = self
            .stage_secret_for_publication(&guard, scope, plaintext, ttl, one_use)
            .await?;
        if matches!(
            self.db()
                .delete_vault_recovery_ticket(&stored.ticket_id)
                .await,
            Ok(true)
        ) {
            return Ok(stored.reference);
        }
        // Direct stores return the bearer to the caller. If disarming is uncertain,
        // that bearer has not escaped yet and its ciphertext can still be destroyed.
        self.reconcile_unreturned_store(&stored.ticket_id, &stored.handle)
            .await;
        Err(operator_failure())
    }

    /// Keep the recovery worker excluded until the caller disarms the ticket
    /// or commits the binding and its ticket changes in one transaction.
    pub(crate) async fn stage_secret_for_publication(
        &self,
        _guard: &tokio::sync::MutexGuard<'_, ()>,
        scope: SecretScope,
        plaintext: &str,
        ttl: chrono::Duration,
        one_use: bool,
    ) -> EngineResult<ReservedVaultStore> {
        let ticket = self.vault().prepare_store_recovery_ticket();
        let reserved_handle = ticket.recovery_handle().clone();
        let ticket_id = new_recovery_ticket_id();
        let reserved = self
            .db()
            .reserve_vault_recovery_ticket(
                &ticket_id,
                reserved_handle.as_str(),
                MAX_VAULT_RECOVERY_TICKETS,
            )
            .await
            .map_err(|_| operator_failure())?;
        if !reserved {
            return Err(operator_failure());
        }

        let store_result = self
            .vault()
            .store_secret_with_recovery_ticket(ticket, scope, plaintext, ttl, one_use);
        match store_result {
            Ok(reference) => Ok(ReservedVaultStore {
                ticket_id,
                reference,
                handle: reserved_handle,
            }),
            Err(VaultError::PersistenceRecoveryRequired(handle)) => {
                self.reconcile_unreturned_store(&ticket_id, &handle).await;
                Err(operator_failure())
            }
            Err(error) => {
                // Ordinary broker failures either prove that no hidden ciphertext was
                // published or leave broker-owned journal recovery durable. They do not
                // mint unnecessary lost-handle tickets; stale rows from an uncertain SQLite
                // delete reconcile to absent and are removed by the background worker.
                let _ = self.db().delete_vault_recovery_ticket(&ticket_id).await;
                Err(EngineError::Vault(error))
            }
        }
    }

    async fn reconcile_unreturned_store(&self, id: &str, handle: &VaultRecoveryHandle) {
        match self.vault().reconcile_uncertain_store(handle) {
            Ok(_) => {
                let _ = self.db().delete_vault_recovery_ticket(id).await;
            }
            Err(_) => {
                let _ = self
                    .db()
                    .upsert_vault_recovery_ticket(id, handle.as_str())
                    .await;
            }
        }
    }

    /// A publication error can arrive after SQLite committed. Only an armed
    /// ticket authorizes immediate cleanup of a possibly published reference.
    pub(crate) async fn reconcile_armed_vault_ticket(
        &self,
        _guard: &tokio::sync::MutexGuard<'_, ()>,
        id: &str,
    ) -> EngineResult<()> {
        if let Some(token) = self.db().vault_recovery_handle_if_armed(id).await? {
            self.vault()
                .reconcile_uncertain_store(&VaultRecoveryHandle::from_token(token))?;
            self.db().delete_vault_recovery_ticket(id).await?;
        }
        Ok(())
    }

    /// Reconcile a bounded batch of due private cleanup tickets. This method is safe to
    /// call repeatedly after restart or storage repair; rows are deleted only after the
    /// broker proves the unreturned ciphertext is absent (or already was absent).
    pub async fn reconcile_vault_recovery_tickets(&self) -> EngineResult<usize> {
        let _recovery_guard = self.vault_recovery_lock.lock().await;
        let tickets = self
            .db()
            .list_due_vault_recovery_tickets(Utc::now().timestamp(), RECONCILE_BATCH_LIMIT)
            .await?;
        let mut reconciled = 0usize;
        for ticket in tickets {
            let handle = VaultRecoveryHandle::from_token(ticket.sealed_handle().to_owned());
            match self.vault().reconcile_uncertain_store(&handle) {
                Ok(_) => {
                    self.db().delete_vault_recovery_ticket(ticket.id()).await?;
                    reconciled += 1;
                }
                Err(_) => {
                    let attempt_count = ticket.attempt_count().saturating_add(1);
                    let next_retry_at = Utc::now().timestamp() + retry_delay_seconds(attempt_count);
                    self.db()
                        .schedule_vault_recovery_retry(ticket.id(), attempt_count, next_retry_at)
                        .await?;
                }
            }
        }
        Ok(reconciled)
    }
}
