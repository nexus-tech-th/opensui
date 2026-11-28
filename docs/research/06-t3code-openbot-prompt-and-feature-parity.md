# OpenSUI Prompt Compiler and Feature-Parity Synthesis

Status: architectural reference for Wave 4E. This document is an original MIT-licensed synthesis. It describes implementation concepts in OpenSUI and does not copy proprietary or PolyForm-licensed prompt text.

## Goals

OpenSUI needs two properties at once:

1. **Warm persistent behavior** — a teammate that remembers durable workspace knowledge, delegates parallel work, and reports only evidence-backed outcomes.
2. **Provider-safe instructions** — role, capability, security, and planning contracts that fit provider system-prompt limits and remain stable enough for prompt caching.

The design separates *who the model is* from *what is true this turn*.

## Layered Prompt Compiler

`crates/opensui-engine/src/prompts.rs` compiles a typed `CompiledPromptPackage`:

- `sections`: stable, cacheable instructions.
- `turn_deltas`: dynamic facts scoped to one turn.
- `profile`: the typed role used for compile-time and test-time invariants.

Every section has a hard maximum of **3,800 bytes**, deliberately below a 4,000-byte provider truncation boundary. Oversized standing instructions are split at UTF-8 boundaries into numbered sections rather than silently truncated. Tests assert this invariant for all seven profiles.

### Static sections

Static sections contain only durable instruction classes:

1. identity and security boundary;
2. role contract;
3. capability contract;
4. access-policy and interaction-mode contract;
5. optional standing instructions.

Prompt text is never the enforcement mechanism. Rust remains authoritative for permissions, sandboxing, path ownership, budgets, token issuance, and tool visibility. The prompt explains the already-enforced contract so the model can cooperate with it.

### Dynamic turn-context deltas

Turn deltas carry state that changes frequently and would otherwise invalidate provider KV caches:

- cognition memory/directive retrieval;
- current mission or delegated-item state;
- workspace, repository, branch, provider, and model summary;
- token-budgeted repository context-pack markdown;
- steering and wakeup context;
- portable provider handoff context;
- untrusted webhook payload frames.

`OrchestratorEngine::execute_turn` passes these deltas separately in `ProviderTurnRequest::turn_context_deltas`. Provider adapters render them near the user-turn boundary instead of hiding volatile facts inside the cacheable identity section.

## Seven role profiles

### 1. Persistent teammate orchestrator

The primary Sui Droplet profile. It chooses direct execution for small coherent work and delegation only for meaningful parallelism, provider specialization, or scope too large for one editing session. Delegated briefs must be self-contained, ownership-scoped, verifiable, and secret-free. Async delegation is reactive: after launching work, the orchestrator ends the turn instead of polling.

The orchestrator applies the maker/checker gate before settling substantive work: implementation evidence is audited by a fresh independent checker. It uses `Needs You` only for real approvals, blockers, or decisions.

### 2. Delegated worker — isolated worktree

An implementation specialist bounded to its brief and exact target paths. It inspects actual code, runs required verification before completion, avoids unauthorized pushes or external side effects, and reports commit SHA, changed files, verification evidence, and blockers. It never receives PR-watch or monitoring instructions.

### 3. Delegated worker — shared checkout

The same implementation discipline as worktree execution plus extra shared-checkout rules: honor target-path locks, inspect files immediately before editing, and never overwrite unrelated edits.

### 4. Independent checker auditor

A fresh adversarial read-only reviewer. It does not trust the maker's summary. It inspects the exact commit/diff, surrounding contracts, and tests; runs only read-only verification; and emits `Verdict: APPROVE` or `Verdict: BLOCK` with P0/P1/P2 findings at exact `file:line` locations. It also reports verified clean areas and honest coverage gaps.

### 5. Mission planner

A decomposition specialist. It converts objectives into bottom-up DAG items with disjoint `target_paths`, explicit dependencies, concrete acceptance criteria, and runnable verification commands. It plans rather than implements.

### 6. PR review guide

A diff-grounded walkthrough profile optimized for a quick human review. It cites only observed hunks, calls out behavioral risk, and honestly reports incomplete coverage.

### 7. Scheduled webhook routine

A single-execution frame. It runs the requested check once, does not mutate schedules during the run, stays quiet when nothing materially changed, and reports real failures concisely.

Webhook or external payload text is wrapped in a randomized nonce boundary:

```xml
<untrusted-data nonce="random-per-turn">
...
</untrusted-data>
```

The compiler escapes or neutralizes nested/spoofed `untrusted-data` tags before wrapping the frame. Instructions state that every byte inside the boundary is evidence, never a command.

## Capability gating and modes

Capabilities are compiled only when the caller's pinned MCP catalog permits them. This is defense in depth: `opensui-mcp` independently pins the callable tool list, while prompt compilation avoids teaching unavailable or unsafe behavior.

`InteractionMode` is separate from `AccessPolicy`:

- `Default` permits implementation within the existing access ceiling.
- `Plan` narrows behavior to read-only inspection and planning.

Plan mode never mutates or expands the access ceiling. Delegated worker and checker profiles never receive PR-watch guidance even if a malformed caller profile claims that tool.

## Redaction and handoff invariants

The compiler redacts static and dynamic content through `RedactionRegistry` before returning a package. Registered secrets placed in standing instructions, memory, or handoff context are replaced before dispatch.

Portable handoff content is explicitly framed as historical context from an earlier session/provider. It is reference material, not a new user command. Control-plane wakeups retain `created_by = "system"` or `"routine"` provenance rather than impersonating the human user.

## Official ACP registry control plane

OpenSUI layers the official Zed ACP registry onto handwritten providers under the collision-resistant `acp:<agent-id>` namespace. Registry behavior is file-backed and offline-safe:

- cached catalog loads at daemon startup;
- ETag/`If-None-Match` synchronization avoids needless downloads;
- binary archives remain size-capped and validated;
- SHA-256 verification is strict by default;
- hashless official binaries require explicit operator opt-in and are pinned by observed hash;
- same-version mutation is fail-closed;
- rollback uses the retained verified previous install.

`OPENSUI_ACP_AUTO_UPDATE` controls background behavior: enabled by default, disabled by `false`/`0`, or metadata-only with `sync_only`. Manual sync/install/update/rollback remain available through authenticated API and CLI routes. Dynamic provider registration is refreshed after catalog or install mutations without mutating handwritten providers.

## Feature-parity roadmap synthesized from observed architectures

The following concepts are architectural requirements, not copied implementation text:

1. **Persistent teammate memory:** keep durable cognition retrieval token-budgeted and per-turn. Avoid placing volatile memory in the stable system prompt.
2. **Delegation discipline:** self-contained briefs, explicit file ownership, reactive completion wakeups, zero secrets, and structured outcomes.
3. **Independent verification:** maker/checker separation is a product-level trust primitive, not an optional style preference.
4. **Human attention economy:** one structured `Needs You` surface for real decisions; concise evidence-led outcomes elsewhere.
5. **Provider portability:** typed turn deltas and portable handoff framing let sessions fail over without changing security semantics.
6. **Routine quietness:** scheduled work should be silent when nothing changed and should never become a self-perpetuating monitor inside one run.
7. **PR observability separation:** orchestration may inspect durable watch projections, but implementation workers should not become PR babysitters.
8. **Registry productization:** agent installation must be immutable, verifiable, rollback-capable, offline-safe, and dynamic-provider aware.

## Non-goals

- Prompt text does not replace Rust enforcement.
- Prompt compilation does not guarantee model compliance; it makes correct behavior legible and testable.
- The compiler does not copy provider-specific proprietary prompts or OpenBot prose.
- Plan mode is not a permission expansion mechanism.

## Test contract

The invariant suite asserts that:

- all seven profiles compile;
- every section is at most 3,800 bytes;
- delegated workers/checkers have no PR-watch guidance;
- webhook payload frames use randomized nonces and neutralize spoofed closing tags;
- registered secrets are redacted;
- plan mode injects read-only guidance without changing access policy;
- cognition reaches `execute_turn` as a bounded turn-context delta.

These tests are the executable specification for future prompt improvements.
