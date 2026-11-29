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

If settlement itself is uncertain, the store path reasserts the pending intent before rolling back the unreturned ciphertext. As with ordinary commit-before-response storage systems, a crash after a mutation has been durably settled but before the caller receives the response is indistinguishable from a successful committed mutation; the broker preserves that committed ciphertext rather than risking deletion of a credential whose handle may have been delivered.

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
