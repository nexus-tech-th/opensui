# OpenSUI (水)

> **The open, secure control plane for persistent autonomous software organizations.**  
> Devin 24/7 Active Autonomy + T3 Code Full-Session Cross-Provider Orchestration + OpenBot Cute 3D Persistent Teammates — **100% MIT Core**.

## Vision
OpenSUI is designed as **the best home for every AI coding agent** (Claude Code, Codex, Gemini, Devin, OpenCode, Local LLMs) so that **the human caretaker's life becomes effortless, calm, and joyful**.

- **Full-Session Cross-Provider Orchestration:** One Primary Orchestrator delegates to real full-session child threads across different providers in isolated `git worktree`s via a built-in Control-Plane MCP server (`opensui-mcp`), with zero-polling reactive wakeups.
- **6-Layer Session Continuity:** App-owned durable threads, context hygiene via delegation, deterministic budgeted Portable Handoff (`16k` default cap), live context metering & compaction, `fork`/`merge_back`, and hidden per-turn Git checkpoints (`refs/opensui/checkpoints/...`).
- **Devin-Class 24/7 Active Engine:** Unified Mission Framework (`CROSS_PLATFORM_PARITY_SYNC`, `GREENFIELD_BUILD`, `BACKLOG_DRAIN`, `CONTINUOUS_MAINTENANCE`, `INCIDENT_TRIAGE`, `COGNITION_MAINTENANCE`), Git-backed `MEMORY.md` + `SKILL.md` Directives, Deep Repo Indexing, Control-Plane Verification Independence, and Stuck Detection.
- **Sandbox-First & Zero Secret Leakage:** Tier 0–3 execution sandboxing, encrypted `opensui-vault` broker, `RedactionRegistry`, and hash-chained audit logs.
- **Cute 3D "Sui Droplet" (น้องหยดน้ำ) Companions:** Expressive WebGL2/Three.js 3D droplets (`aqua_glass`, `jelly_slime`, `plush_felt`, `cyber_mercury`) with orbital child droplets and a warm, mobile-first PWA.

## Documentation
- [Master Product, Architecture & 3-Year Startup Specification (v3.0)](docs/SPEC.md)
- [T3 Code Orchestrator V2 Research Notes](docs/RESEARCH_T3CODE.md)
- Deep-dive design tracks in `docs/research/`:
  - [01 — OpenSUI Connect, E2EE Relay & Mobile Sync](docs/research/01-connectivity-relay-mobile.md)
  - [02 — Devin-Class 24/7 Active Engine](docs/research/02-devin-active-engine.md)
  - [03 — Autonomous GitHub, Issues, CI/PR Lifecycle & Review Guides](docs/research/03-github-pr-issue-lifecycle.md)
  - [04 — AI Quota Telemetry, Cost Governance & Smart Routing](docs/research/04-quota-cost-routing.md)
  - [05 — OpenBot UX, Tiered Sandboxing, Ecosystem & 3-Year Roadmap](docs/research/05-openbot-ux-security-roadmap.md)

## Quick Start (Phase 1 Core)
```bash
cargo test --workspace
cargo run -p opensui-cli -- doctor
cargo run -p opensui-cli -- serve
```

## License
MIT License — see [LICENSE](LICENSE).
