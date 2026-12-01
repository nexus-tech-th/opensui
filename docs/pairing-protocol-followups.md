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
