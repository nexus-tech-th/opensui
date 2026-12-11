# Pairing protocol follow-ups

This note records the remaining device-pairing protocol work deliberately left out of the
cancellation/provenance hardening change. It is a design note only; none of these items are
implemented here.

## 1. Success after device acknowledgement or first authenticated reconnect

Today the host treats the committed enrollment transaction as pairing success. That is durable,
but it is still host-side evidence: the phone may crash, lose the relay connection, or fail to
store its keys immediately after the host commits. A future protocol step should distinguish:

1. `enrollment_committed`: the host atomically persisted the trusted device and outcome;
2. `device_acknowledged`: the device proved possession of the newly enrolled keys and acknowledged
   the exact enrollment generation; and
3. `ready`: optionally, the first authenticated reconnect/resume succeeded.

The user-facing success state should wait for acknowledgement or first authenticated reconnect,
while the existing committed outcome remains the recovery floor after a restart. The ack must be
cryptographically bound to the device keys, pairing session, enrollment generation, and transcript;
it must not be a self-asserted boolean.

## 2. Typed short-code fallback

The typed short code currently has no consumer outside local TOFU. If it becomes a real fallback,
it needs its own explicit ceremony rather than silently becoming another QR equivalent:

- display the exact risk copy before accepting the code;
- bind the attempt to the same one-time session, attempt cap, expiry, and approval machinery;
- require the same pairing approval and SAS comparison as relay pairing;
- rate-limit typed attempts independently of network scan attempts; and
- never log or persist the normalized code or PSK-derived material.

Until that consumer exists, `begin_code_attempt` should remain narrow and should not be treated as
proof of possession by itself.

## 3. A per-session actor for state transitions

Session checks, winner claims, waiter disappearance, expiry, cancellation, and outcome resolution
currently meet across the in-memory pairing engine, SQLite transactions, relay tasks, and HTTP
handlers. The individual generation/transaction guards are intentionally conservative, but the
interleavings are becoming difficult to reason about.

A small actor per pairing session could serialize the session lifecycle: scan/claim, approval,
cancellation, expiry, enrollment start, enrollment commit, disconnect, and terminal outcome. The
actor would not replace SQLite as truth; it would order decisions before writing them. Messages
need generation and correlation IDs so stale relay tasks cannot act after a retry or recovery.

## 4. Generation-aware cancellation races

Cancellation is now generation-safe for new attempts because it uses the same in-memory mutex as
claims and the same durable terminal-claim race as enrollment. A more subtle legacy race remains
for future retries: an older cancellation resolution can be observed after a newer retry has already
committed, and must not invalidate that newer generation.

Cancellation records therefore need a session generation/epoch in durable state, not only a session
ID. Every cancellation, claim, enrollment outcome, and recovery event should carry that generation;
stale generations become no-ops. This should be designed together with the per-session actor so the
epoch transition has exactly one writer.

---

## Phase 2 Implementation Status (2026-12-11)

Items **1, 3, and 4** above are implemented in Phase 2 (`0031_connect_pairing_phase2_hardening.sql`), while **Item 2** (`begin_code_attempt` / typed short-code fallback) remains intentionally narrow and non-authoritative pending future consumer UI work:

- **Item 1 — Cryptographic Device Acknowledgement & Readiness Progression:**
  - `PairingPostCommitStage` (`enrollment_committed` -> `device_acknowledged` -> `ready`) is tracked durably across `connect_pairing_sessions`, `connect_devices`, `connect_pairing_outcomes`, and `connect_pairing_acknowledgements`, and exposed cleanly on `/api/connect/pairing/{session_id}/outcome`, `/cancel`, `/ack`, and `/api/connect/devices` without leaking verification secrets.
  - `DevicePairingAckV1` binds `(device_id, device_signing_public_key, pairing_session_id, enrollment_generation, transcript_hash_b64)` under `DEVICE_PAIRING_ACK_DOMAIN` and is strictly verified in Rust via Ed25519 (`verify_strict`), never self-asserted.
  - Host disconnects after `SecureHostHelloV1` leave the durable recovery floor at `enrollment_committed`; receiving the signed `DevicePairingAckV1` promotes to `device_acknowledged`; authenticated Noise reconnect/resume promotes either `enrollment_committed` or `device_acknowledged` monotonically to `ready`.
- **Item 2 — Typed Short-Code Fallback:**
  - Intentionally scoped narrowly (`PairingEngine::begin_code_attempt`, rate-limited constant-time/hashed lookup, never logging or persisting normalized codes, PSKs, or private keys); operator confirmation / consumer UI work remains documented above for a later consumer-focused pass.
- **Item 3 — Per-Session Pairing Actor:**
  - Implemented in `crates/opensui-connect/src/pairing_actor.rs` (`PairingActorRegistry`, `PairingSessionActor`), serializing scan/claim, approval/rejection resolution, generation advance, cancellation, local-TOFU & remote Noise commit, cryptographic acknowledgement, reconnect readiness, delayed disconnects/failures, and expiry without holding mutexes or blocking I/O across `.await` points.
  - Commands carry `PairingCommandHeader { session_generation, correlation_id }` so superseded relay tasks, delayed disconnects, and stale HTTP requests are deterministic no-ops, and actors enforce bounded shutdown/drain with automatic cleanup when sessions reach terminal outcomes, `ready`, or expiry.
- **Item 4 — Generation-Aware Durable Cancellation & Lifecycle Epochs:**
  - Implemented in `crates/opensui-db/migrations/0031_connect_pairing_phase2_hardening.sql` and `crates/opensui-connect/src/repo.rs` (`connect_pairing_cancellations`, `connect_pairing_outcomes`, `connect_pairing_acknowledgements`, and epoch columns on `connect_pairing_sessions` / `connect_devices`).
  - Older generation cancellations or delayed disconnect outcomes arriving after a retry bump or committed enrollment are rejected as idempotent no-ops both in memory and SQLite, and recovery hydrates cleanly across daemon restarts.
