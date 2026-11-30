# OpenSUI Vault File Durability

Each OpenSUI data directory has one daemon writer. `opensui serve` acquires an operating-system lock on `daemon.lock` before opening SQLite or the Vault, including when two daemons select different ports. The OS releases the lock when the daemon exits. Library callers opening a file-backed broker directly must also arrange a single writer.

## Snapshot and reconciliation protocol

The encrypted entries snapshot is replaced only with a complete temporary file written in the same directory, file-synced, atomically moved over the target, and followed by a parent-directory synchronization. The master key is published the same way, except first publication is no-clobber so concurrent first-openers cannot overwrite another complete key.

Every file-backed snapshot mutation is preceded by a fixed broker-owned mutation journal beside the entries file (`<entries-file>.journal`). The journal records only:

- journal format version and state;
- mutation kind (`store` or `remove`);
- the opaque `sec_...` secret ID.

It must never contain a plaintext secret, master key, bearer MAC, or serialized `SecretRef`.

A `pending` journal means the identified secret must be absent before the broker may use or replace the journal:

- for an uncommitted store, removal undoes ciphertext whose handle was never returned;
- for revoke and one-use consumption, removal completes the destruction operation.

After a directory-synchronization error, the broker immediately attempts operation-specific cleanup. Cleanup completion is deliberately not advertised as durable until the parent directory has been synchronized and the journal has been settled. Startup reconciliation and the next mutation retry unfinished reconciliation, including when caller-visible metadata for a revoked secret has already been removed. A fixed journal slot is never overwritten while an earlier pending mutation remains unresolved.

If settlement itself is uncertain, the store path first attempts to make a durable rollback decision and then to undo ciphertext whose `SecretRef` was never returned. A plain uncertain persistence error is returned only when one of those recovery facts is durable: either the pending rollback intent will reconcile the ciphertext after restart, or the visible snapshot without that ciphertext is itself durable. If neither fact can be proven, the broker must not describe the store as an ordinary failed no-op.

## Caller-visible persistence error contract

`VaultError::Persistence` is a definite pre-publication or pre-snapshot result. It is returned only when the mutation never became visible, or when a pending intent may have become visible before the snapshot but a cancellation of that intent was subsequently written and directory-synchronized. Only then may callers treat the operation as a no-op: a store published no ciphertext, and a revoke or one-use consumption left the previous binding intact.

`VaultError::PersistenceUncertain` means the broker could not prove the outcome. Revoke and one-use consumption fail closed: plaintext is not released, and an unresolved pre-snapshot cancellation is tracked by the live broker. Before any later secret use or mutation, the broker reconciles the fixed journal. A surviving `pending` journal completes destruction; a durable cancellation or the durable absence of that pending intent instead proves that the original binding was not consumed. A restart applies the same rule to whichever journal state survived, so the live broker cannot continue redeeming a credential that restart recovery will erase.

`VaultError::PersistenceRecoveryRequired(handle)` is the store-specific case in which encrypted ciphertext may have become visible or durable even though no `SecretRef` was returned and neither rollback nor the rollback intent could be proven durable. The opaque handle is an AEAD-sealed token keyed by the vault master key. It contains no plaintext secret, bearer MAC, or directly redeemable secret reference, and it cannot be used to resolve the secret. A caller that needs recovery may persist `handle.as_str()` as opaque text, later reconstruct it with `VaultRecoveryHandle::from_token`, and pass it to `SecretBroker::reconcile_uncertain_store`. That method durably removes any ciphertext published for the failed store, returning `true` when a record was present and `false` when rollback had already left it absent. Handles are bound to the vault key; malformed or foreign handles fail closed.

This handle is not a promise that storage can be written while the volume is offline. It is only an honest recovery capability for a mutation whose outcome cannot be decided locally at the time of the error. Reconciliation can itself return a persistence error and must be retried after the vault directory is repaired or the daemon is restarted. If the handle is discarded before reconciliation, ciphertext may remain in the encrypted snapshot even though the store did not return a usable secret reference; preserve the vault directory for operator recovery rather than deleting evidence.

## Control-plane recovery ticket integration

Every production vault store in the engine (application credentials, provider API-key creation/rotation, interactive secret requests, notification webhook URLs, forge webhook signing secrets, LINE channel secrets, and direct operator secret creation) uses the central `store_secret_recoverable` control-plane path rather than discarding `PersistenceRecoveryRequired`.

For each store the broker first mints a deletion-only `VaultStoreRecoveryTicket`. Before the risky vault publication is opened, the engine durably reserves that ticket's opaque handle in the private SQLite `vault_recovery_tickets` table (migration `0022`). Ticket reservation, disarm, and resealing commits temporarily use SQLite `synchronous=FULL` on their short connection rather than relying on the workspace-wide WAL/NORMAL crash behavior; ordinary high-frequency control-plane writes are unchanged. Rows contain only a random ticket ID, the sealed handle, retry count/time, and timestamps. They deliberately do **not** contain plaintext, a bearer MAC, a usable `SecretRef`, a scope, an application/provider identity, or a producer/storage error string. Handles are not emitted to API responses, events/outbox payloads, UI metadata, logs, or prompts; recovery failure crosses the operator boundary as the fixed error `vault storage recovery is required; the credential operation was not applied`.

The store result is then reconciled strictly before any reference may be used:

- On success, the reservation is removed before the `SecretRef` is returned. If that removal itself is uncertain, the reference is **not** exposed; the engine treats the ciphertext as unreturned and immediately reconciles it instead of falsely claiming a usable credential.
- On `PersistenceRecoveryRequired`, the engine immediately calls `reconcile_uncertain_store`. If reconciliation cannot finish, the pre-reserved row remains due for retry. Ordinary definite/uncertain journal failures do not mint additional lost-handle work because the broker already proves absence or durable journal recovery for those outcomes.
- `opensui serve` retries due tickets once at startup and in a bounded background batch while storage recovers. Rows are deleted only after broker reconciliation proves that the unreturned ciphertext is absent (or already was absent). Failed attempts use bounded exponential backoff, and admission is capped at 256 outstanding tickets so recovery state cannot grow without bound. Reaching the cap fails new credential stores closed until reconciliation drains the queue.
- A single engine-local recovery lock serializes pre-reserved writes against background cleanup, so an in-flight ticket cannot be mistaken for an abandoned one. Because a reference is never returned while its ticket exists, later reconciliation cannot deliberately remove a credential that the helper exposed as valid.

This is a fail-closed integration boundary, not a distributed transaction across SQLite and the vault filesystem. SQLite and the vault snapshot cannot commit atomically as one resource. The protocol therefore chooses the safe direction: when ticket persistence or removal is uncertain, the operation reports failure and ciphertext is treated as unreturned. Producers continue their existing best-effort revocation when a later non-secret metadata commit fails. A crash or power loss in the narrow interval after a ticket has been removed but before the caller commits/uses the returned reference can still leave an unreferenced ciphertext, as with any local resource pair without a shared transaction; this is distinct from the recovery-required case and must be handled by operator vault maintenance if ever observed. Corrupt or foreign handles fail closed and retained tickets must not be edited manually.

## Windows requirements

On Windows the vault directory containing the master key and the directory containing the entries snapshot must each be on a **fixed local NTFS volume**. OpenSUI checks this when opening a file-backed vault and refuses network, removable, RAM-disk, FAT/exFAT, ReFS, and other non-NTFS locations. If startup fails with this error, move the OpenSUI private data directory to a local NTFS-backed path (for example the normal per-user application data directory on the system drive) and retry. Do not place the vault on SMB/WebDAV/cloud-synced folders, removable flash media, or RAM disks.

Windows publication uses the supported Unicode [`MoveFileExW`](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-movefileexw) API:

- temporary files are created in the same directory as their final target, so publication is a same-volume move and `MOVEFILE_COPY_ALLOWED` is never enabled;
- snapshot and journal replacement use `MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH`;
- first master-key publication uses `MOVEFILE_WRITE_THROUGH` without replacement, preserving no-clobber behavior;
- Microsoft documents `MOVEFILE_WRITE_THROUGH` as not returning until the file is actually moved on disk.

[`ReplaceFileW`](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-replacefilew) is intentionally not used for durability: Microsoft documents its `REPLACEFILE_WRITE_THROUGH` flag as unsupported. The master-key and snapshot file contents are still explicitly file-synced before their names are published, and directory handles are synchronized after namespace changes.

### Native Windows limits

These guarantees are best-effort operating-system and device contracts, not absolute power-loss proof. They depend on NTFS, storage drivers, hypervisors, and devices honoring flush/write-through requests. They do not protect against hardware that lies about durability, loss of the underlying volume, filesystem corruption, or a host/VM configuration that discards acknowledged writes. Windows runtime verification in this Linux development workspace is limited to MSVC-target type checking; behavioral power-loss validation requires native Windows testing.

## Operational recovery

If vault startup reports that mutation recovery could not be completed:

1. Do not copy, edit, or delete `vault.key`, the entries snapshot, or `<entries-file>.journal` while the daemon is stopped unless a backup exists.
2. Confirm the data directory is on a supported local filesystem and is not full, read-only, network-backed, or owned by another active daemon.
3. Restart the daemon. Recovery is idempotent and retries the pending removal.
4. If the journal is malformed or the filesystem remains unable to synchronize, preserve the directory for operator recovery; deleting it can destroy the only evidence needed to distinguish hidden unreturned ciphertext from valid credentials.

The journal and snapshots contain only AEAD ciphertext or opaque IDs, but they must still remain inside the private OpenSUI data directory with restrictive permissions.
