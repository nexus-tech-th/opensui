# AGENTS.md — OpenSUI (水) Engineering & Aesthetic Covenant

Welcome to **OpenSUI (水)** — *the open, secure control plane for persistent autonomous software organizations*.  
Every human and AI contributor (Claude, Codex, Gemini, Devin, OpenCode, Local LLMs) working in this repository **MUST** follow these rules.

## 1. Master Specification & Research Context
- Read [docs/SPEC.md](docs/SPEC.md) (Master Specification v3.0) before making architectural changes.
- Deep-dive reference blueprints live in [docs/RESEARCH_T3CODE.md](docs/RESEARCH_T3CODE.md) and `docs/research/01..05-*.md`.
- Core Covenant: **OpenSUI Core is 100% MIT forever** with zero artificial limits.

## 2. Layered Crate Dependency Rules (Strictly Acyclic)
Never introduce circular dependencies across workspace layers:
- **Layer 0:** `opensui-protocol` (types + `ts-rs`), `opensui-db` (SQLite WAL + migrations + stream batcher)
- **Layer 1:** `opensui-vault` (secret broker + redaction + risk classifier + audit), `opensui-worktree` (git worktrees + locks + hidden checkpoints), `opensui-sandbox`
- **Layer 2:** `opensui-knowledge`, `opensui-index`, `opensui-acp` (provider adapters + portable handoff), `opensui-quota`, `opensui-router`
- **Layer 3:** `opensui-missions`, `opensui-forge`, `opensui-github`, `opensui-verify`, `opensui-mcp` (built-in control-plane MCP server)
- **Layer 4:** `opensui-engine` (pure command→event→outbox core), `opensui-connect`, `opensui-notify`, `opensui-server`, `opensui-relay`, `opensui-cli`

## 3. Non-Negotiable Engineering Invariants
1. **LLM decides; Rust remembers and verifies.** Durable truth lives in SQLite + Git, never only in chat context.
2. **Pure Core + Outbox Only.** Never perform blocking network/subprocess I/O inside state transition locks. Emit events and outbox intents in one transaction.
3. **Zero Secret Leakage.** Secrets go through `opensui-vault` and `RedactionRegistry`. Never persist raw secrets to SQLite, transcripts, diffs, logs, memory, or error strings.
4. **Prompt Is Not Policy.** Permission ceilings, sandbox tiers, target-path locks, and budget guards are enforced in Rust control plane code — children can never exceed parents.
5. **SQLite Performance Discipline.** Never commit per streamed token delta. Coalesce deltas in memory (`stream_batcher`) and batch commits under `WAL + synchronous=NORMAL + temp_store=MEMORY`. Store large logs/artifacts on disk, not in SQLite.
6. **Separate Activity Timestamps.** Keep `last_user_activity_at`, `last_turn_activity_at`, and `last_background_wakeup_at` separate so background child wakeups never break idle compaction or presence suppression.
7. **Never Fake the User.** System/recovery/routine wake messages MUST set `created_by = "system"` or `"routine"`, never `"user"`.
8. **Dirty-Check Before Cleanup.** Never delete a Git worktree with uncommitted/untracked changes without capturing a hidden checkpoint ref or explicit approval.
9. **Additive Migrations Only.** Never edit an already-applied SQL migration in place; always add a new numbered migration.
10. **No Monologue Noise.** Agents report outcomes, verification evidence, commit/PR refs, and blockers concisely.

## 4. UI & Visual Aesthetic Covenant (Cute, Warm, 3D-First — OpenBot Spirit)
- Read [docs/UI_ADDENDUM.md](docs/UI_ADDENDUM.md) alongside [docs/SPEC.md](docs/SPEC.md) before designing or editing frontend screens.
- OpenSUI UI (`apps/web-ui`, `apps/desktop`, `apps/mobile`) **MUST feel warm, adorable, tactile, and alive** — never a cold, sterile corporate DevOps panel. Mirror OpenBot's 1:1 layout ergonomics (56px Left Rail + Nested Sidebar `Needs You` → `Working Now` → `Pinned` → 3-Level Folders + Per-Agent Colored Chat Bubbles + Header Thread Tabs + Animated Water Backdrops).
- The **3D "น้องหยดน้ำ" (Sui Droplet)** companion (`aqua_glass`, `jelly_slime`, `plush_felt`, `cyber_mercury`) is the emotional centerpiece of every view: soft rounded forms, friendly resting expressions, cursor tracking, natural spring bounce, orbital mini-droplets when delegating, and gentle sleeping `Zzz` bubbles when paused.
- **3D Performance Rule:** Always use a **Single Shared WebGL2 `<Canvas>` with `@react-three/drei <View>` scissoring** (never spawn 10+ separate `<Canvas>` WebGL contexts) and **Adaptive Frame Rate** (24–30 FPS idle breathing, 60–120 FPS on hover/active) to protect mobile and laptop battery life.
- Pair cute tactile aesthetics (soft rounded radii, frosted pastel water-glass surfaces, gentle motion) with **crystal-clear engineering ergonomics** (60-second mobile PR review guides, live quota bars with 20% human reserve, one-tap `Needs You` approvals, honest trust/sandbox tier badges).

## 5. Verification Before Completing Work
- Always run `cargo test --workspace` and `cargo clippy --workspace --all-targets` before finishing Rust changes.
- Write focused unit tests and real end-to-end integration tests (using temp Git repos and in-memory/temp SQLite WAL databases) for every state machine transition and security invariant.

## 6. Multi-Model Delegation & Routing Policy (Owner Preference)
When delegating work across agent providers in this repository:
- **Devin (`acpRegistry_devin`):** Use **ONLY `swe-2-1-medium` with `thought_level: "max"`** (unlimited usage). Never select non-SWE-2.1 models (such as Opus/Sonnet/GPT) under Devin because other models on Devin have limited quota. Use Devin SWE 2.1 Max as the primary workhorse for Rust backend crates, engine/server wiring, migrations, tests, per-component frontend craft, and **mandatory fresh independent peer-audits after every worker finishes**.
- **Mandatory Maker → Independent Checker Gate:** Every time a worker finishes implementing a feature/component, spawn a fresh, independent `Devin SWE 2.1 Max` reviewer (`role: "review"`, `isolation: "shared"`) to audit that worker's exact diff/commit for bugs, security regressions, edge cases, and contract mismatches before considering it settled.
- **Claude Code (`claudeAgent`):**
  - **Core UX / UI Art Direction & Design Systems (`apps/web-ui`, `apps/desktop`):** Use **`claude-sonnet-5-5` with `effort: "xhigh"`** to establish the visual design system and 3D art direction, then scale out per-component polishing using unlimited Devin SWE 2.1 Max craftsmen.
  - **Deep Architecture / Adversarial Security Review / Hardest Decisions:** When Opus is needed, use **`claude-opus-5-5` with `effort: "max"`** directly on `claudeAgent` (never via Devin).
