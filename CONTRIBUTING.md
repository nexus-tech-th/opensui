# Contributing to OpenSUI (水)

Thank you for contributing to **OpenSUI (水)** — the open, MIT-licensed Rust control plane for persistent AI coding teammates. OpenSUI Core is 100% MIT forever with zero artificial limits.

Before making architectural or UI changes, read:

- [AGENTS.md](AGENTS.md) — crate layering, engineering invariants, and UI covenant
- [docs/SPEC.md](docs/SPEC.md) — Master Specification v3.0
- [docs/UI_ADDENDUM.md](docs/UI_ADDENDUM.md) — UI/UX and 3D Sui Droplet design rules

## Local Setup

### Prerequisites

- **Rust** pinned in [rust-toolchain.toml](rust-toolchain.toml) (`1.97.1` with `rustfmt` and `clippy`; `rustup` selects it automatically)
- **Git**
- **Node.js 20+** and **`pnpm`** (for `apps/web-ui`, `apps/desktop`, and README asset tooling)
- **Optional:** [`just`](justfile) for task shortcuts, `ffmpeg` + `ffprobe` for README asset rendering/validation (`scripts/readme/render-readme-assets.mjs`), `bubblewrap` + `prlimit` for Linux Sandbox Tier 1, `podman`/`docker` for Sandbox Tier 2, and Tauri Linux dependencies (`libwebkit2gtk-4.1-dev`, `libgtk-3-dev`, etc.) if working on `apps/desktop`

### Bootstrap the workspace

Using `just`:

```bash
just setup
```

Or step by step:

```bash
cargo fetch
pnpm --dir apps/web-ui install --frozen-lockfile
cargo run -p opensui-cli -- init
```

Run the daemon and Web UI dev server in separate terminals:

```bash
cargo run -p opensui-cli -- serve --bind 127.0.0.1:4310
pnpm --dir apps/web-ui dev
```

## Key Engineering Invariants

All contributions must preserve the invariants in [AGENTS.md](AGENTS.md):

1. **Strictly acyclic crate layers.** Respect the dependency hierarchy from Layer 0 (`opensui-protocol`, `opensui-db`) through Layer 4 (`opensui-engine`, `opensui-server`, `opensui-cli`). Never introduce circular dependencies.
2. **LLM decides; Rust remembers and verifies.** Durable truth lives in SQLite WAL and Git, never only in chat context.
3. **Pure core + outbox only.** Never perform blocking network or subprocess I/O inside state transition locks; emit events and outbox intents in one transaction.
4. **Zero secret leakage.** Secrets go through `opensui-vault` and `RedactionRegistry`. Never persist raw secrets, tokens, or `daemon.token` values to SQLite, transcripts, diffs, logs, memory, or error strings.
5. **Prompt is not policy.** Permission ceilings, sandbox tiers, target-path locks, and budget guards are enforced in Rust control-plane code — child agents can never exceed parents.
6. **SQLite performance discipline.** Coalesce streamed token deltas in memory (`stream_batcher`) and batch commits under `WAL + synchronous=NORMAL + temp_store=MEMORY`. Store large logs and artifacts on disk, not in SQLite.
7. **Separate activity timestamps.** Keep `last_user_activity_at`, `last_turn_activity_at`, and `last_background_wakeup_at` distinct so background wakeups never break idle compaction or presence suppression.
8. **Never fake the user.** System, recovery, and routine wake messages must set `created_by = "system"` or `"routine"`, never `"user"`.
9. **Dirty-check before cleanup.** Never delete a Git worktree with uncommitted or untracked changes without capturing a hidden checkpoint ref or explicit approval.
10. **Additive SQLite migrations only.** Never edit an already-applied migration in place; always add a new numbered migration.
11. **3D UI performance.** In `apps/web-ui`, use a single shared WebGL2 `<Canvas>` with `@react-three/drei` `<View>` scissoring and adaptive frame rates.

## Verification Before Opening a PR

Run these checks locally before submitting:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
pnpm --dir apps/web-ui test && pnpm --dir apps/web-ui typecheck
```

Additional checks when relevant:

- **Desktop host (`apps/desktop`):**
  ```bash
  cargo clippy --manifest-path apps/desktop/src-tauri/Cargo.toml --all-targets -- -D warnings
  cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml
  ```
- **README or editorial assets:**
  ```bash
  node scripts/readme/render-readme-assets.mjs --validate
  ```
- **Convenience shortcut:** `just check` runs formatting, clippy, and Rust workspace tests; `just test-all` runs Rust workspace, desktop host, and Web UI tests.

## Pull Request Etiquette

- Keep pull requests focused on one clear change and include focused unit or integration tests (using temp Git repos and temp/in-memory SQLite WAL databases where applicable).
- Fill out [.github/PULL_REQUEST_TEMPLATE.md](.github/PULL_REQUEST_TEMPLATE.md) with exact verification commands and results observed after your final edit.
- Never commit `.env` files, `daemon.token`, vault keys, or local state directories.

## Security Vulnerabilities

Do **not** report security vulnerabilities in public issues, pull requests, or discussions. Follow [SECURITY.md](SECURITY.md) and submit reports privately via [GitHub Security Advisories](https://github.com/nexus-tech-th/opensui/security/advisories/new).
