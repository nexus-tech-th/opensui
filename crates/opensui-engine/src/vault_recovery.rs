use chrono::Utc;
use opensui_vault::{SecretRef, SecretScope, VaultError, VaultRecoveryHandle};
use uuid::Uuid;

use crate::error::{EngineError, EngineResult};
use crate::orchestrator::OrchestratorEngine;

pub(crate) const MAX_VAULT_RECOVERY_TICKETS: i64 = 256;
const RECONCILE_BATCH_LIMIT: i64 = 32;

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
        let _recovery_guard = self.vault_recovery_lock.lock().await;
        let ticket = self.vault().prepare_store_recovery_ticket();
        let reserved_handle = ticket.recovery_handle().clone();
        let ticket_id = format!("vrt_{}", Uuid::new_v4().simple());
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
            Ok(secret_ref) => {
                if matches!(
                    self.db().delete_vault_recovery_ticket(&ticket_id).await,
                    Ok(true)
                ) {
                    return Ok(secret_ref);
                }

                // The reference cannot be exposed while a cleanup ticket may still exist:
                // a later reconciler would correctly interpret that ticket as proof that
                // the ciphertext was never safely returned. Destroy it instead and keep or
                // restore the opaque ticket if even that cleanup cannot finish.
                match self.vault().reconcile_uncertain_store(&reserved_handle) {
                    Ok(_) => {
                        let _ = self.db().delete_vault_recovery_ticket(&ticket_id).await;
                    }
                    Err(_) => {
                        let _ = self
                            .db()
                            .upsert_vault_recovery_ticket(&ticket_id, reserved_handle.as_str())
                            .await;
                    }
                }
                Err(operator_failure())
            }
            Err(VaultError::PersistenceRecoveryRequired(handle)) => {
                match self.vault().reconcile_uncertain_store(&handle) {
                    Ok(_) => {
                        let _ = self.db().delete_vault_recovery_ticket(&ticket_id).await;
                    }
                    Err(_) => {
                        // The row was reserved before publication, so even a scheduling
                        // failure normally leaves it due immediately (`next_retry_at = 0`).
                        // Refreshing it is best-effort; returning operator detail would
                        // risk leaking storage internals without making cleanup safer.
                        let _ = self
                            .db()
                            .upsert_vault_recovery_ticket(&ticket_id, handle.as_str())
                            .await;
                    }
                }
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
