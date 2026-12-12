<p align="center">
  <a href="https://github.com/nexus-tech-th/opensui">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/hero-dark.webp" />
      <source media="(prefers-color-scheme: light)" srcset="docs/assets/readme/hero.webp" />
      <img src="docs/assets/readme/hero.webp" alt="Meet OpenSUI — open-source Rust control plane for persistent AI coding teammates" width="100%" />
    </picture>
  </a>
</p>

<p align="center">
  <strong>Persistent AI coding teammates that work in isolated Git worktrees — and ask before they act.</strong><br />
  OpenSUI runs on your machine or server with the providers, models, secrets, and approval rules you choose.
</p>

<p align="center">
  <a href="#get-opensui">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/button-install-dark.webp" />
      <source media="(prefers-color-scheme: light)" srcset="docs/assets/readme/button-install.webp" />
      <img src="docs/assets/readme/button-install.webp" alt="One-Line Install" width="210" height="44" />
    </picture>
  </a>&nbsp;&nbsp;
  <a href="#quick-start">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/button-quickstart-dark.webp" />
      <source media="(prefers-color-scheme: light)" srcset="docs/assets/readme/button-quickstart.webp" />
      <img src="docs/assets/readme/button-quickstart.webp" alt="Quick Start" width="186" height="44" />
    </picture>
  </a>&nbsp;&nbsp;
  <a href="docs/INSTALL.md">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/button-docs-dark.webp" />
      <source media="(prefers-color-scheme: light)" srcset="docs/assets/readme/button-docs.webp" />
      <img src="docs/assets/readme/button-docs.webp" alt="Read the Docs" width="198" height="44" />
    </picture>
  </a>
</p>

<p align="center">
  <sub>Linux · macOS · Headless Ubuntu (systemd) · Windows · Docker · Mobile PWA</sub>
</p>

<p align="center">
  <a href="https://github.com/nexus-tech-th/opensui/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/nexus-tech-th/opensui?style=flat-square&labelColor=0f172a&color=0ea5e9&label=release" /></a>
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-0ea5e9?style=flat-square&labelColor=0f172a" /></a>
  <a href="rust-toolchain.toml"><img alt="Rust 1.97" src="https://img.shields.io/badge/rust-1.97+-0ea5e9?style=flat-square&labelColor=0f172a&logo=rust&logoColor=white" /></a>
  <img alt="Official ACP agent registry" src="https://img.shields.io/badge/ACP_registry-live-0ea5e9?style=flat-square&labelColor=0f172a" />
  <img alt="25 curated MCP applications" src="https://img.shields.io/badge/MCP_apps-25-0ea5e9?style=flat-square&labelColor=0f172a" />
</p>

<p align="center">
  <sub><a href="#live-demo">Live Demo</a> · <a href="#what-opensui-does">Features</a> · <a href="#capabilities">Capabilities</a> · <a href="#your-rules">Security</a> · <a href="#under-the-hood">Architecture</a> · <a href="#straight-answers">FAQ</a> · <a href="#get-opensui">Install</a></sub>
</p>

<br />

<a name="live-demo"></a>

<p align="center">
  <a href="#quick-start"><img src="docs/assets/readme/live-demo.webp" alt="Live walkthrough of OpenSUI recorded from the compiled binary and embedded Web UI: 3D Sui Droplet Studio, per-thread model switching, live streaming chat, Needs You 60-second PR review guide and approvals, 25 MCP apps, and Quota Guard with 20% human reserve" width="100%" /></a>
</p>

<p align="center">
  <sub><strong>Watch OpenSUI live</strong> — recorded from the compiled <code>opensui</code> binary &amp; embedded Web UI: 3D Sui Droplet Studio, per-thread model &amp; effort switching, <code>Needs You</code> approval gates &amp; 60-second PR review guides, 25 MCP apps, and Quota Guard.</sub>
</p>

<br />

<a name="what-opensui-does"></a>

<p align="center">
  <a href="#what-opensui-does">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/heading-workspace-dark.webp" />
      <source media="(prefers-color-scheme: light)" srcset="docs/assets/readme/heading-workspace.webp" />
      <img src="docs/assets/readme/heading-workspace.webp" alt="On your machine, under your control" width="760" />
    </picture>
  </a>
</p>

<p align="center">OpenSUI turns repositories already on your machine into durable threads with isolated worktrees,<br />visible progress, and recovery checkpoints. Every Droplet report returns with its branch,<br />verification evidence, and next approval decision in one calm surface.</p>

<p align="center">
  <a href="#quick-start"><img src="docs/assets/readme/showcase-chat-droplets.webp" alt="Mizu, an OpenSUI Sui Droplet, reports an isolated worktree completion with a model badge and queued follow-up" width="100%" /></a>
</p>

<p align="center">Durable threads keep the plan, provider context, and verification state after a restart.<br />Git worktrees keep each turn away from your checkout until you approve the result.</p>

<p align="center">
  <a href="#your-rules"><img src="docs/assets/readme/showcase-needs-you.webp" alt="An OpenSUI Needs You approval card with a 60-second PR brief, Vault isolation badge, and merge actions" width="100%" /></a>
</p>

<p align="center">When the work can change something, OpenSUI stops at a reviewable boundary:<br />a concise PR brief, a command approval, or a scoped tool grant.</p>

<br />

<a name="capabilities"></a>

<p align="center">
  <a href="#capabilities">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/heading-capabilities-dark.webp" />
      <source media="(prefers-color-scheme: light)" srcset="docs/assets/readme/heading-capabilities.webp" />
      <img src="docs/assets/readme/heading-capabilities.webp" alt="Hand it the hard engineering" width="760" />
    </picture>
  </a>
</p>

<p align="center">Long-running engineering work needs more than a prompt. OpenSUI combines durable state,<br />cross-provider agents, project channels, missions, and sandboxed tools in one control plane.</p>

<p align="center">
  <img src="docs/assets/readme/use-cases.webp" alt="Six OpenSUI use cases: existing repositories, multi-provider threads, LINE OA team channels, missions with DAG state, secrets isolation, and phone access" width="100%" />
</p>

<details>
<summary><strong>What works today, at a glance</strong></summary>
<br />

The current daily-driver slice already includes:

- **Bring the projects you already have:** **Add project** scans the daemon user's home folder up to four levels deep for existing Git repositories, or lets you browse to any directory on the host. It registers the project in place, and you can then summon a droplet to work in it.
- **Chat with Queue / Steer / Restart:** queue follow-ups first-in-first-out, steer the active turn, or restart with fresh provider context while keeping durable thread history.
- **Provider Accounts Hub:** Settings → Providers & Accounts supports in-app browser OAuth, device-code sign-in, and vault-backed API keys rather than hand-editing daemon environment files.
- **Official ACP Registry:** sync, inspect, install, and auto-update the live official cross-provider ACP agent catalog.
- **Applications** connect Droplets to MCP tools over HTTP or a local stdio process. Open **Apps → App Directory** to choose from 25 integrations or add a custom server. On a phone, open **More → Applications**.
- **Per-Thread Model / Effort Switching:** choose the provider, model, and reasoning effort for each thread without rewriting the agent.
- **Projects + LINE OA Multi-Agent:** group repositories into projects, assign agent rosters, and route LINE OA group or channel work to the right teammates.
- **Missions DAG:** durable long-running mission graphs with visible dependencies, progress, and recovery state.
- **Quota Guard:** provider/account quota telemetry with a protected interactive human reserve.
- **Connect Pairing + Remote SSH Tunnel Deploy:** zero-knowledge device pairing, plus desktop-assisted headless server install and loopback SSH tunnels.
- **Checkpoints + Safe Worktree Recovery:** hidden Git checkpoints and dirty-worktree protection before cleanup or recovery actions.

</details>

<br />

<a name="easy-access"></a>

<p align="center">
  <a href="#easy-access">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/heading-access-dark.webp" />
      <source media="(prefers-color-scheme: light)" srcset="docs/assets/readme/heading-access.webp" />
      <img src="docs/assets/readme/heading-access.webp" alt="Open from Mac or phone in one tap" width="760" />
    </picture>
  </a>
</p>

<p align="center">Run the daemon on the machine that should do the work, then open a one-click<br /><code>#signin=</code> link from this computer or through Tailscale. Browser sessions slide for 30 days;<br />the raw daemon token stays out of the browser flow.</p>

<p align="center">
  <a href="#quick-start"><img src="docs/assets/readme/showcase-easy-access.webp" alt="Terminal output from opensui link beside a session card for MacBook and iPhone connected through Tailscale" width="100%" /></a>
</p>

<br />

<a name="applications"></a>

<p align="center">
  <a href="#applications">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/heading-apps-dark.webp" />
      <source media="(prefers-color-scheme: light)" srcset="docs/assets/readme/heading-apps.webp" />
      <img src="docs/assets/readme/heading-apps.webp" alt="Connected to your stack, vault-isolated" width="760" />
    </picture>
  </a>
</p>

<p align="center">Choose the provider, model, and reasoning effort per thread across the official ACP registry.<br />Connect MCP applications over HTTP or sandboxed stdio, then grant each Droplet only the tools it needs.</p>

<p align="center">
  <a href="#your-rules"><img src="docs/assets/readme/showcase-apps-providers.webp" alt="OpenSUI Applications and Providers panel with Claude, Codex, Devin, Gemini, Ollama, GitHub, Linear, Notion, and Playwright" width="100%" /></a>
</p>

<table>
  <tr>
    <td width="50%"><strong>Durable memory &amp; checkpoints</strong><br />SQLite WAL state, hidden Git checkpoints, thread history, and recovery evidence survive restarts.</td>
    <td width="50%"><strong>Queue, Steer &amp; Restart</strong><br />Queue follow-ups, redirect an active turn, or restart provider context without losing the thread.</td>
  </tr>
  <tr>
    <td><strong>Quota Guard</strong><br />Provider and account telemetry protects a configurable interactive human reserve (20% by default) instead of exhausting automation first.</td>
    <td><strong>Zero-knowledge Connect &amp; SSH deploy</strong><br />Pair devices without exposing pairing secrets, and use the desktop shell for guided headless server access.</td>
  </tr>
</table>

<br />

<a name="your-rules"></a>

<p align="center">
  <a href="#your-rules">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/heading-rules-dark.webp" />
      <source media="(prefers-color-scheme: light)" srcset="docs/assets/readme/heading-rules.webp" />
      <img src="docs/assets/readme/heading-rules.webp" alt="Your machine. Your models. Your rules." width="760" />
    </picture>
  </a>
</p>

- **SQLite WAL + Git are the durable truth.** Control-plane state, outbox intents, worktree commits, and checkpoints live on the daemon host — never only in chat context.
- **Rust enforces policy outside the prompt.** Permission ceilings, target-path locks, budget guards, and sandbox decisions are checked by the control plane; child agents cannot widen them.
- **The Vault brokers secrets.** Provider keys and application tokens are encrypted locally, redacted from transcripts and logs, and never placed into prompts as raw secrets.
- **Sandbox tiers are explicit.** Linux Tier 1 uses Bubblewrap where available; Tier 2 uses container isolation; trusted host-network access for stdio MCP commands requires fresh operator consent.
- **Dirty worktrees are protected.** Cleanup and recovery paths account for uncommitted or untracked work through hidden checkpoints before destructive action.
- **OpenSUI Core is 100% MIT.** No artificial feature limits, no hosted-control-plane requirement, and no provider lock-in.

<p align="center">
  <a href="SECURITY.md">Security policy</a> · <a href="docs/VAULT_DURABILITY.md">Vault durability</a> · <a href="docs/SPEC.md">Master specification</a>
</p>

<br />

<a name="verified"></a>

<p align="center">
  <a href="#verified">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/heading-verified-dark.webp" />
      <source media="(prefers-color-scheme: light)" srcset="docs/assets/readme/heading-verified.webp" />
      <img src="docs/assets/readme/heading-verified.webp" alt="Engineered and verified, not promised" width="760" />
    </picture>
  </a>
</p>

<p align="center">OpenSUI is active alpha software. The control-plane foundations are real and tested;<br />advanced roadmap surfaces are called out honestly rather than silently implied.</p>

<table align="center">
  <tr>
    <td align="center" valign="top" width="25%"><h1>21</h1><strong>Rust workspace crates</strong><br /><sub>layered, acyclic control plane</sub></td>
    <td align="center" valign="top" width="25%"><h1>ACP</h1><strong>Official agent registry</strong><br /><sub>live cross-provider catalog</sub></td>
    <td align="center" valign="top" width="25%"><h1>25</h1><strong>Curated MCP applications</strong><br /><sub>HTTP and sandboxed stdio</sub></td>
    <td align="center" valign="top" width="25%"><h1>100% MIT</h1><strong>Open core</strong><br /><sub>zero artificial limits</sub></td>
  </tr>
</table>

<p align="center">
  <a href="#verification">Verification commands</a> · <a href="docs/testing/playbook-secret-guard-vectors.json">Secret-guard vectors</a> · <a href="docs/releases/v0.3.0.md">v0.3.0 release notes</a>
</p>

<br />

<a name="under-the-hood"></a>

<p align="center">
  <a href="#under-the-hood">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/heading-hood-dark.webp" />
      <source media="(prefers-color-scheme: light)" srcset="docs/assets/readme/heading-hood.webp" />
      <img src="docs/assets/readme/heading-hood.webp" alt="Under the hood" width="760" />
    </picture>
  </a>
</p>

<p align="center">One authenticated Rust daemon owns durable state and execution. Browsers, desktop shells,<br />phones, and chat channels are control surfaces — not the source of truth.</p>

```mermaid
flowchart TB
  you(["You<br/>Browser PWA · Desktop · LINE OA"]):::aqua
  daemon["OpenSUI daemon host<br/>Rust engine · authenticated API<br/>Vault · quota guard · sandbox policy"]:::aqua
  sqlite[("SQLite WAL<br/>durable state + outbox")]:::aqua
  worktrees["Git worktrees<br/>isolation · checkpoints · recovery"]:::aqua
  providers["ACP providers<br/>Claude · Codex · Devin · Gemini · Ollama"]:::aqua
  apps["MCP applications<br/>HTTP · sandboxed stdio"]:::aqua
  relay["Zero-knowledge relay<br/>optional, self-hosted today"]:::aqua

  you -->|"HTTPS / WebSocket"| daemon
  daemon --> sqlite
  daemon --> worktrees
  daemon --> providers
  daemon --> apps
  you -.->|"pairing / remote access"| relay
  relay -.-> daemon

  classDef aqua fill:#e0f2fe,stroke:#0284c7,stroke-width:2px,color:#0f172a
  linkStyle default stroke:#0ea5e9,stroke-width:1.5px
```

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

<br />

<a name="roadmap"></a>

<p align="center">
  <a href="#roadmap">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/heading-next-dark.webp" />
      <source media="(prefers-color-scheme: light)" srcset="docs/assets/readme/heading-next.webp" />
      <img src="docs/assets/readme/heading-next.webp" alt="On the roadmap" width="760" />
    </picture>
  </a>
</p>

- **Native iOS/Android Capacitor store shells.** The mobile-first PWA, Connect pairing, and Tailscale access are real today; store-ready native shells are upcoming.
- **Managed hosted zero-knowledge relay.** OpenSUI can run or use a self-hosted relay today; a managed hosted relay service is upcoming.

<br />

<a name="straight-answers"></a>

<p align="center">
  <a href="#straight-answers">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/heading-answers-dark.webp" />
      <source media="(prefers-color-scheme: light)" srcset="docs/assets/readme/heading-answers.webp" />
      <img src="docs/assets/readme/heading-answers.webp" alt="Straight answers" width="760" />
    </picture>
  </a>
</p>

<details>
<summary><strong>How is OpenSUI different from running Claude, Codex, or another CLI directly?</strong></summary>
<br />

OpenSUI is the control plane around those agents. It keeps durable thread and mission state, isolates work in Git worktrees, records verification evidence, brokers secrets through the Vault, enforces sandbox and approval rules in Rust, routes across providers/models/effort levels, and gives you one mobile-first surface for approvals and recovery.

</details>

<details>
<summary><strong>Does my code or do my secrets leave my machine?</strong></summary>
<br />

The daemon, SQLite state, Vault key, Git worktrees, and provider CLI execution live on the machine running `opensui serve`. Your chosen model provider receives the task context needed for that model call. Vault-brokered secrets are redacted from prompts, transcripts, logs, and diffs; MCP applications receive only the bindings and tool grants an operator explicitly configures.

</details>

<details>
<summary><strong>How do I access an Ubuntu box from a Mac or iPhone?</strong></summary>
<br />

Install or run the daemon on the Ubuntu machine, connect it to Tailscale, then run `opensui link`. It prints an **On this computer** one-click sign-in link and, when Tailscale is available, a tailnet URL for your Mac or phone. Links are one-time and expire after 15 minutes; successful sign-in creates a 30-day sliding browser session. OpenSUI Connect pairing and a self-hosted zero-knowledge relay are also available today.

</details>

<details>
<summary><strong>Can I use existing repositories without cloning them again?</strong></summary>
<br />

Yes. **Add project** scans the daemon user's home folder up to four levels deep for existing Git repositories, or lets you browse to any directory on the host and register it in place. OpenSUI then uses isolated Git worktrees for agent execution so the checkout you are using is not the same working tree the Droplet edits.

</details>

<details>
<summary><strong>How does stdio MCP sandboxing work?</strong></summary>
<br />

Local stdio MCP commands run on the daemon host and currently require Linux with Bubblewrap, `prlimit`, and user namespaces enabled. They start with a private network namespace and a 64 MiB temporary home. Trusted commands can be granted host-network access only through explicit operator consent; changing the command or arguments requires fresh consent, and changing network access clears previous Vault bindings, discovered tools, and Droplet permissions.

</details>

<details>
<summary><strong>What about Windows, npm, Homebrew, and Docker?</strong></summary>
<br />

Windows x64 (`scripts/install.ps1` and the NSIS desktop installer) compiles and passes the full workspace Rust test suite in CI alongside PowerShell 5.1/7 installer proofs, though desktop installers are unsigned alpha builds and local stdio MCP sandboxing requires Linux. Container images (`ghcr.io/nexus-tech-th/opensui:v0.3.0` / `:latest`) are verified end-to-end in CI with hardened `docker run` smoke checks alongside `docker compose config --quiet` validation for `docker-compose.yml`. [packaging/homebrew/opensui.rb](packaging/homebrew/opensui.rb) and [packaging/homebrew/Casks/opensui.rb](packaging/homebrew/Casks/opensui.rb) are rendered into the `homebrew-tap` release artifact on every release, and `@opensui/cli` (`0.3.0`) is tested in CI, though publishing to the external `nexus-tech-th/tap` repo and public npm registry requires maintainer publish steps.

</details>

<br />

<a name="get-opensui"></a>

<p align="center">
  <a href="#get-opensui">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/heading-get-dark.webp" />
      <source media="(prefers-color-scheme: light)" srcset="docs/assets/readme/heading-get.webp" />
      <img src="docs/assets/readme/heading-get.webp" alt="Get OpenSUI" width="760" />
    </picture>
  </a>
</p>

<p align="center">Release builds are single self-contained <code>opensui</code> binaries with the Web UI embedded.<br />Rust and Node.js are <strong>not</strong> required on the machine that runs them.</p>

```bash
# macOS / Linux — auto-detect headless server vs desktop
curl -fsSL https://raw.githubusercontent.com/nexus-tech-th/opensui/main/scripts/install.sh | sh

# Headless Linux server + hardened systemd service
curl -fsSL https://raw.githubusercontent.com/nexus-tech-th/opensui/main/scripts/install.sh | sh -s -- --mode server --service
```

```powershell
# Windows PowerShell (PowerShell 5.1+ / pwsh 7+)
irm https://raw.githubusercontent.com/nexus-tech-th/opensui/main/scripts/install.ps1 | iex
```

The installer detects headless servers, containers, WSL, SSH sessions, and GUI desktops; `--mode auto|server|desktop|cli` can override it. On supported non-CI, non-container desktop and headless hosts with `systemd` or `launchd`, it installs and starts the operating-system service automatically; pass `--no-service` to opt out. Re-running the installer is the upgrade path: after it replaces the binary for an active service, run `opensui service restart` and `opensui link` for a user service, or `sudo opensui service restart --system` and `sudo opensui --data-dir /var/lib/opensui link` for a `--system` service. After installation use the printed one-click sign-in link, then manage the lifecycle with `opensui service status`, `opensui update`, and `opensui uninstall`. Read the full matrix, headless server playbook, Tailscale/Connect access patterns, security model, and fallback source build in [docs/INSTALL.md](docs/INSTALL.md).

#### Desktop app installers

Native desktop installers are published with the CLI archives on [GitHub Releases](https://github.com/nexus-tech-th/opensui/releases/latest):

- **macOS Apple Silicon:** `.dmg`
- **macOS Intel:** `.dmg`
- **Windows x64:** `-setup.exe`
- **Linux x64:** `.deb` / `.AppImage`

These are unsigned alpha artifacts, so macOS Gatekeeper or Windows SmartScreen may require an explicit first-launch confirmation after you verify the release checksum and provenance. Release desktop installers bundle the `opensui` CLI sidecar and default to smart loopback attach-or-autostart (reusing a healthy local daemon or supervising the bundled sidecar automatically; set `OPENSUI_AUTOSTART_DAEMON=false` for attach-only mode); installation details are in [docs/INSTALL.md](docs/INSTALL.md#desktop-app-installers).

Other channels:

- **Docker (verified):** pull `ghcr.io/nexus-tech-th/opensui:v0.3.0` (`:latest`) or run `docker compose up -d` from a checkout; see [docs/INSTALL.md](docs/INSTALL.md#4-docker-headless-installation).
- **Homebrew (`homebrew-tap` release artifact):** each release renders verified `Formula/opensui.rb` and `Casks/opensui.rb` into the `homebrew-tap` artifact from [packaging/homebrew/opensui.rb](packaging/homebrew/opensui.rb) and [packaging/homebrew/Casks/opensui.rb](packaging/homebrew/Casks/opensui.rb); until `nexus-tech-th/tap` is published externally, use the universal installer or render locally with `scripts/release/render_homebrew.py`.
- **npm (`@opensui/cli` `0.3.0`, release-gated):** tested in CI, with npm publishing gated behind `ENABLE_NPM_PUBLISH`; until published on npm, use the universal installer or see [docs/INSTALL.md](docs/INSTALL.md#5-npm--npx-installation-coming-later).

<a name="quick-start"></a>

### Quick start: fresh clone to working PWA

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

Next, choose **Add existing project** and pick a folder you already work in. **Add project** scans the daemon user's home folder up to four levels deep for existing Git repositories, or lets you browse to any directory on the host. Then choose **Summon a droplet here**. See [Add your first project](docs/INSTALL.md#add-your-first-project).

Check the machine at any time with:

```bash
cargo run -p opensui-cli -- doctor
```

<details>
<summary><strong>Run from source: prerequisites and build notes</strong></summary>
<br />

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

If you prefer repository shortcuts, `just setup` fetches Rust dependencies, installs UI dependencies, and initializes OpenSUI. `just build-release` builds the release binary with the embedded Web UI, and `just install-local` installs that binary to `~/.local/bin/opensui`.

</details>

<details>
<summary><strong>Desktop app</strong></summary>
<br />

Keep the daemon running, then open a second terminal in the repository root:

```bash
pnpm --dir apps/desktop install
pnpm --dir apps/desktop dev
```

`pnpm dev` validates the Tauri configuration, starts the Vite development server, and opens the native shell. The desktop host defaults to smart loopback attach-or-autostart at `http://127.0.0.1:4310` (reusing a healthy local daemon or spawning `opensui` when available on `PATH`, `OPENSUI_CLI_PATH`, or workspace `target/{debug,release}`).

To strictly disable local spawning and connect only to a manually run daemon:

```bash
OPENSUI_AUTOSTART_DAEMON=false pnpm --dir apps/desktop dev
```

Manual `cargo run -p opensui-cli -- serve ...` remains the simplest development mode because it does not depend on install PATH setup.

</details>

<details>
<summary><strong>Daemon token and data directory</strong></summary>
<br />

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

</details>

<details>
<summary><strong>CLI tour and Applications / Permissions API</strong></summary>
<br />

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

</details>

<details>
<summary><strong>Pairing and Connect devices</strong></summary>
<br />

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

</details>

<a name="verification"></a>

<details>
<summary><strong>Repository shortcuts with just and verification commands</strong></summary>
<br />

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

Core verification commands are:

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo run -p opensui-cli -- doctor
```

Desktop-host verification is documented in [apps/desktop/README.md](apps/desktop/README.md). Web UI verification uses `pnpm --dir apps/web-ui test` and `pnpm --dir apps/web-ui typecheck`.

</details>

<details>
<summary><strong>Documentation index</strong></summary>
<br />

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

</details>

<br />

<a name="build-with-us"></a>

<p align="center">
  <a href="#build-with-us">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/heading-build-dark.webp" />
      <source media="(prefers-color-scheme: light)" srcset="docs/assets/readme/heading-build.webp" />
      <img src="docs/assets/readme/heading-build.webp" alt="Build with us" width="760" />
    </picture>
  </a>
</p>

<p align="center">OpenSUI is open source and MIT licensed, with a Rust control plane designed for auditability.<br />Read <a href="docs/SPEC.md">the specification</a>, run the verification suite, and send a focused pull request.</p>

<p align="center">
  <a href="https://github.com/nexus-tech-th/opensui/issues">Report a bug</a> · <a href="https://github.com/nexus-tech-th/opensui/discussions">Share an idea</a> · <a href="SECURITY.md">Security</a> · <a href="docs/INSTALL.md">Install guide</a>
</p>

<p align="center">
  <sub>Copyright 2026 OpenSUI contributors · <a href="LICENSE">MIT License</a><br />The OpenSUI core covenant is 100% MIT with no artificial feature limits.</sub>
</p>
