# OpenSUI (水)

> **The open, secure control plane for persistent autonomous software organizations.**
> Devin-class 24/7 autonomy, full-session cross-provider orchestration, and warm 3D Sui Droplet teammates — with an MIT-licensed core.

OpenSUI is a Rust control plane for running durable AI coding agents with SQLite-backed memory, authenticated local daemon APIs, isolated Git worktrees, sandbox tiers, quota awareness, missions, pull-request review guides, and zero-knowledge Connect pairing. The web UI is a mobile-first React/PWA experience; the desktop app is a thin Tauri shell with a floating Sui Droplet desk pet.

The long-form product and architecture blueprint lives in [docs/SPEC.md](docs/SPEC.md). The implementation is active alpha software: the control-plane foundations are real and tested, while several advanced roadmap surfaces are still being completed. Treat the specification as the destination and this README as the current zero-to-working path.

## What Works Today vs Roadmap

The current daily-driver slice already includes:

- **Bring the projects you already have:** **Add project** lists the git repositories already on the daemon host, or lets you browse to any folder. It adds the folder where it is, and you can then summon a droplet to work in it.
- **Chat with Queue / Steer / Restart:** queue follow-ups first-in-first-out, steer the active turn, or restart with fresh provider context while keeping durable thread history.
- **Provider Accounts Hub:** Settings → Providers & Accounts supports in-app browser OAuth, device-code sign-in, and vault-backed API keys rather than hand-editing daemon environment files.
- **46-Agent ACP Registry:** sync, inspect, install, and auto-update the official cross-provider ACP agent catalog.
- **Applications** connect Droplets to MCP tools over HTTP or a local stdio process. Open **Apps → App Directory** to choose from 25 integrations or add a custom server. On a phone, open **More → Applications**.
- **Per-Thread Model / Effort Switching:** choose the provider, model, and reasoning effort for each thread without rewriting the agent.
- **Projects + LINE OA Multi-Agent:** group repositories into projects, assign agent rosters, and route LINE OA group or channel work to the right teammates.
- **Missions DAG:** durable long-running mission graphs with visible dependencies, progress, and recovery state.
- **Quota Guard:** provider/account quota telemetry with a protected interactive human reserve.
- **Connect Pairing + Remote SSH Tunnel Deploy:** zero-knowledge device pairing, plus desktop-assisted headless server install and loopback SSH tunnels.
- **Checkpoints + Safe Worktree Recovery:** hidden Git checkpoints and dirty-worktree protection before cleanup or recovery actions.

Still on the roadmap:

- **Native iOS/Android Capacitor apps:** the mobile-first PWA and Connect pairing are real today; native store-ready shells are upcoming.
- **Hosted zero-knowledge relay:** OpenSUI can run or use a relay today; a managed hosted relay service is upcoming.

## One-command install

Release builds are single self-contained `opensui` binaries with the Web UI embedded; Rust and Node.js are **not** required on the machine that runs them.

```bash
# macOS / Linux — auto-detect headless server vs desktop
curl -fsSL https://raw.githubusercontent.com/nexus-tech-th/opensui/main/scripts/install.sh | sh

# Headless Linux server + hardened systemd service
curl -fsSL https://raw.githubusercontent.com/nexus-tech-th/opensui/main/scripts/install.sh | sh -s -- --mode server --service
```

```powershell
# Windows PowerShell — experimental in v0.1.0; the test suite does not run on Windows yet
irm https://raw.githubusercontent.com/nexus-tech-th/opensui/main/scripts/install.ps1 | iex
```

Other channels:

- **npm (coming later):** `npm i -g @opensui/cli` and `npx @opensui/cli doctor` are not available because the package is not published for v0.1.0.
- **Docker:** a checkout-based compose file exists, but it is **not verified for v0.1.0**. Use a release installer or the source build instead; see [docs/INSTALL.md](docs/INSTALL.md#4-docker-headless-installation).

### Packaging Templates (Pre-Tap)

[packaging/homebrew/opensui.rb](packaging/homebrew/opensui.rb) is a maintainer formula template prepared for the future `nexus-tech-th/tap` publication. It is **not** a published Homebrew tap yet, so `brew install nexus-tech-th/tap/opensui` is not a current one-line install command. Once the tap is live, maintainers can publish the formula after replacing its zero-filled SHA-256 placeholders with the real release checksums.

The installer detects headless servers, containers, WSL, SSH sessions, and GUI desktops; `--mode auto|server|desktop|cli` can override it. After installation use the printed one-click sign-in link, then manage the lifecycle with `opensui service status`, `opensui update`, and `opensui uninstall`. Read the full matrix, headless server playbook, Tailscale/Connect access patterns, security model, and fallback source build in [docs/INSTALL.md](docs/INSTALL.md).

## Prerequisites

Required for building and developing the headless daemon and CLI from source:

- Rust **1.97 or newer**. With rustup, the checkout's [rust-toolchain.toml](rust-toolchain.toml) automatically selects the pinned Rust 1.97.1 toolchain.
- Git
- Node.js **20+** and `pnpm` (only required to build or develop the web UI)

Optional but recommended:

- `just` for repository shortcuts
- `bubblewrap` for Linux Sandbox Tier 1
- `podman` or `docker` for Sandbox Tier 2
- One or more AI coding CLIs: `claude`, `codex`, `opencode`, `gemini`, or `ollama`
- Tauri's Linux system dependencies (including WebKitGTK 4.1 development files) for the desktop app

## Quick start: fresh clone to working PWA

Run every command below from the repository root:

```bash
git clone https://github.com/nexus-tech-th/opensui.git
cd opensui

# Creates ~/.opensui with owner-only permissions, initializes SQLite migrations,
# creates the daemon token, installs web dependencies, and builds the PWA.
cargo run -p opensui-cli -- init --build-ui

# Starts the authenticated daemon and serves the built PWA.
# Keep this process running in terminal 1.
cargo run -p opensui-cli -- serve --bind 127.0.0.1:4310
```

`opensui serve` prints one-click sign-in links when attached to a terminal. Open the **On this computer** link; it works once, expires after 15 minutes, and creates a 30-day sliding browser session. If the machine is connected to Tailscale, the link for your other devices is printed too. To mint a fresh link later, run:

```bash
cargo run -p opensui-cli -- link
```

You never need to paste the daemon token into the browser. API/WS access remains authenticated.

Next, choose **Add existing project** and pick a folder you already work in. OpenSUI lists the git repositories it finds on the daemon host, or you can browse to any folder. Then choose **Summon a droplet here**. See [Add your first project](docs/INSTALL.md#add-your-first-project).

Check the machine at any time with:

```bash
cargo run -p opensui-cli -- doctor
```

## Where Things Run (Daemon Host vs Browser / Desktop App)

OpenSUI deliberately separates the durable control plane from the client surface.

**Runs on the daemon host** — the machine running `opensui serve`:

- AI provider CLI processes and local/OpenAI-compatible model calls
- Git worktrees, commits, hidden checkpoints, and safe worktree recovery checks
- Vault encryption, secret brokering, and redaction enforcement
- Repository indexing, wiki/context packing, mission state, quota accounting, and SQLite durable state

**Runs in the browser or desktop client** — the device you are holding:

- The mobile-first UI, 3D Sui Droplet rendering, notifications, approvals, and review guides
- External-browser opening and copy/paste handoff for provider sign-in
- On the macOS/Linux desktop app, SSH host discovery, remote headless-server deployment, and loopback SSH tunnels using the desktop user's own SSH client/configuration

A browser-only client cannot access local SSH keys or spawn provider CLIs by itself; it remains a control surface for the authenticated daemon. Closing a tab does not move execution away from the daemon host.

## Desktop app

Keep the daemon running, then open a second terminal in the repository root:

```bash
pnpm --dir apps/desktop install
pnpm --dir apps/desktop dev
```

`pnpm dev` validates the Tauri configuration, starts the Vite development server, and opens the native shell. The desktop host expects the daemon at `http://127.0.0.1:4310` by default.

If the `opensui` binary is installed on `PATH`, the desktop shell can alternatively supervise the daemon itself:

```bash
cargo install --path crates/opensui-cli --locked
OPENSUI_AUTOSTART_DAEMON=true pnpm --dir apps/desktop dev
```

Manual `cargo run -p opensui-cli -- serve ...` remains the simplest development mode because it does not depend on install PATH setup.

## Daemon token and data directory

By default OpenSUI stores local state in `$HOME/.opensui/` on Linux and macOS, and in `%USERPROFILE%\.opensui\` on native Windows. User services created by the installer use the same per-user directory. A Linux system service installed with `--system` uses `/var/lib/opensui`.

Important files in that data directory include (Linux/macOS paths shown):

```text
~/.opensui/state.sqlite       # WAL-mode control-plane database
~/.opensui/daemon.token       # local daemon bearer token; owner-only file
~/.opensui/connect-identity.json
~/.opensui/vault.key
```

The data directory is created with mode `0700`; the token and SQLite database are owner-only (`0600` on Unix). Override the location for tests or separate installations with:

```bash
export OPENSUI_DATA_DIR=/path/to/opensui-data
```

The daemon token is for the CLI and scripts. The CLI reads `<data-dir>/daemon.token` automatically and uses it as a bearer token for daemon API requests, including minting browser sign-in links. It does not print the token. Do not commit, paste, or share this file; browser sign-in should use `opensui link` instead. For a daemon on another loopback-compatible endpoint, set:

```bash
export OPENSUI_DAEMON_URL=http://127.0.0.1:4310
```

## CLI tour

Start the daemon first. Operational commands are live daemon client operations rather than throwaway local engines:

```bash
opensui status
opensui apps catalog
opensui apps install github
opensui apps list
opensui apps probe <application-id>
opensui apps permissions <application-id> --allow <tool-name>
opensui agent list
opensui agent create --name Mizu
opensui thread list
opensui thread create --agent <agent-id> --title "First mission thread"
opensui chat <thread-id> "Hello Mizu" --mode steer
opensui mission list
opensui mission create --title "Build OpenSUI" --goal "Ship the first useful slice"
opensui mission dag <mission-id>
opensui quota status
opensui quota probe
opensui index scan /path/to/repo
opensui index pack /path/to/repo "authentication flow" --budget 8000
opensui wiki list /path/to/repo
opensui wiki refresh /path/to/repo
opensui pr list
opensui pr guide <pr-id>
opensui pr review <pr-id> --decision approve --comment "Looks good"
```

For an application that requires a key or access token, obtain it from the provider and save it in the application's Vault field. Run **Test & Discover**, choose which Droplets may use the application, and grant them the individual tools they need. The daemon checks both permissions on each Droplet call.

`opensui apps permissions <id>` lists the current grants. To replace them, repeat `--allow` for every tool that should keep access. Use `--clear` to revoke all tool grants.

The Apps screen asks you to reload if another operator changes the application or its grants while you are editing permissions. REST clients can use the same check on `PUT /api/applications/{id}/agent-tools` by sending `if_current` with the application's `updated_at` as `application_revision` and the previously loaded grant list as `tools`. A stale selection returns HTTP 409.

Local stdio apps run on the daemon host. They require Linux with Bubblewrap, `prlimit` and user namespaces enabled. Playwright, PostgreSQL, Discord and Brave Search use version-locked executables provisioned once on that host. See the [stdio provisioning guide](packaging/mcp-stdio/README.md).

Local commands start with a private network namespace and a 64 MiB temporary home. To connect a trusted command to external services, enable **Allow this command to use the daemon host's network** in its settings, or send `"allow_stdio_network": true` in its operator configuration. This grants access to local services and the internet, including the ability to send credentials to any destination. Changing the command or arguments requires fresh network consent. Changing network access clears previous Vault bindings, tool discovery, and Droplet permissions.

If an install receipt is lost, repeat `apps install` or `apps add` with the same `--request-id <UUID>` to recover the installation. After uninstalling, use a new request ID to reinstall.

The web editor and `apps update` check the application revision before saving. REST clients read `GET /api/applications/{id}` and send the returned `application.updated_at` as `base_revision` in the PATCH body. HTTP 409 means another edit or probe advanced the revision. Review the current settings before retrying.

When developing from a checkout without installing the binary, prefix these as `cargo run -p opensui-cli -- ...`. If a command reports that an endpoint is missing, restart the daemon from the same commit as the CLI; the client intentionally fails closed instead of emulating control-plane writes offline.

The only direct-SQLite inspection escape hatch is:

```bash
opensui agent list --offline
```

It is intended for diagnostics when the daemon is stopped. Pairing, chat, missions, quota, indexing, wiki, connect, status, and pull-request operations default to the live daemon.

## Pairing and Connect devices

Create a one-time pairing offer on the daemon host:

```bash
opensui pair start --device-name "My Phone"
```

The CLI prints only the session ID, short code, expiry, and SAS verification reminder. It deliberately does **not** print the QR URI because that URI contains the one-time pairing pre-shared key. The graphical client is responsible for rendering the QR matrix without turning the secret into terminal scrollback.

Useful device commands:

```bash
opensui connect devices
opensui connect complete <session-id> --code <short-code> --device-name "My Phone"
opensui connect revoke <device-id>
```

To use a relay, run or use a zero-knowledge relay and pass its WebSocket URL when starting the daemon:

```bash
opensui relay --bind 127.0.0.1:4320
opensui serve --bind 127.0.0.1:4310 --relay-url ws://127.0.0.1:4320/ws
```

Use `wss://` for a production relay. Never expose the daemon on a non-loopback interface unless you understand the threat model and pass `--allow-remote` deliberately.

## Repository shortcuts with `just`

The root [justfile](justfile) provides the common workflows:

```bash
just setup         # fetch Rust deps, install UI deps, initialize OpenSUI
just build-ui      # install and build apps/web-ui
just build-release # build the release binary with embedded Web UI
just install-local # install that binary to ~/.local/bin/opensui
just serve         # run the daemon on 127.0.0.1:4310
just dev-desktop   # run the Tauri desktop development shell
just doctor        # environment and daemon readiness report
just test          # cargo test --workspace
just test-all      # Rust workspace, desktop host, and web UI tests
just clippy        # strict workspace clippy
just fmt           # format Rust workspace and desktop host
just check         # fmt check + strict clippy + workspace tests
```

## Verification

Core verification commands are:

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo run -p opensui-cli -- doctor
```

Desktop-host verification is documented in [apps/desktop/README.md](apps/desktop/README.md). Web UI verification uses `pnpm --dir apps/web-ui test` and `pnpm --dir apps/web-ui typecheck`.

## Documentation

- [Installation, Headless Server Playbook & Upgrade/Uninstall Lifecycle](docs/INSTALL.md)
- [Security policy and private vulnerability reporting](SECURITY.md)
- [Master Product, Architecture & 3-Year Startup Specification (v3.0)](docs/SPEC.md)
- [UI/UX and 3D Sui Droplet Addendum](docs/UI_ADDENDUM.md)
- [T3 Code Orchestrator V2 Research Notes](docs/RESEARCH_T3CODE.md)
- Deep-dive design tracks in `docs/research/`:
  - [01 — OpenSUI Connect, E2EE Relay & Mobile Sync](docs/research/01-connectivity-relay-mobile.md)
  - [02 — Devin-Class 24/7 Active Engine](docs/research/02-devin-active-engine.md)
  - [03 — Autonomous GitHub, Issues, CI/PR Lifecycle & Review Guides](docs/research/03-github-pr-issue-lifecycle.md)
  - [04 — AI Quota Telemetry, Cost Governance & Smart Routing](docs/research/04-quota-cost-routing.md)
  - [05 — OpenBot UX, Tiered Sandboxing, Ecosystem & 3-Year Roadmap](docs/research/05-openbot-ux-security-roadmap.md)

## License

MIT License — see [LICENSE](LICENSE). The OpenSUI core covenant is 100% MIT with no artificial feature limits.
