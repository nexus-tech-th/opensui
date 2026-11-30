# OpenSUI Installation Guide

OpenSUI ships as a single self-contained `opensui` binary with the Web UI PWA embedded in release builds. You do **not** need Rust, Node.js, or pnpm on the machine that runs a released binary.

If no tagged release has been published yet, use the [from-source installation](#7-from-source) path; the installers intentionally fail closed with a clear fallback message rather than installing an unverified binary.

## 1. One-command install matrix

| Platform / use case | Command |
| --- | --- |
| macOS or Linux, automatic desktop/headless detection | `curl -fsSL https://raw.githubusercontent.com/nexus-tech-th/opensui/main/scripts/install.sh \| sh` |
| Headless Linux server with systemd service | `curl -fsSL https://raw.githubusercontent.com/nexus-tech-th/opensui/main/scripts/install.sh \| sh -s -- --mode server --service` |
| Windows PowerShell 5.1+ / pwsh 7+ | `irm https://raw.githubusercontent.com/nexus-tech-th/opensui/main/scripts/install.ps1 \| iex` |
| npm global install | `npm i -g @opensui/cli` |
| npm one-shot run | `npx @opensui/cli doctor` |
| Homebrew (pre-tap) | Not published yet; see [Homebrew Packaging Template](#6-homebrew-packaging-template-pre-tap) |
| Docker headless server | `docker compose up -d` from a checkout containing [docker-compose.yml](../docker-compose.yml) |
| From source | See [From source](#7-from-source) |

After installation, verify the binary:

```bash
opensui --version
opensui doctor
```

Release binaries serve the bundled Web UI, including **Apps → App Directory**. To serve a development build, point `OPENSUI_WEB_DIST` at a directory containing its `index.html`.

When a source build has no embedded UI and no valid `OPENSUI_WEB_DIST` override, the daemon checks these directories in order.

1. `./apps/web-ui/dist`
2. `<current executable directory>/../share/opensui/web-ui`
3. `<OPENSUI_DATA_DIR>/web-ui`

## Day-1 Provider Sign-In (Zero Terminal Required)

After the daemon is running, open the Web UI or desktop app and go to **Settings → Providers & Accounts**. Provider processes and secrets remain on the daemon host, while the browser or device-code portion of sign-in can happen on the phone, tablet, or computer you are actually holding. OpenSUI supports three sign-in paths:

### 1. Browser OAuth / Device Code Login

1. Choose the provider account and start sign-in.
2. Use **Open in Browser** when the current device can open the provider authorization page, or **Copy Link** to move that link to another trusted device. If the provider uses a device-code flow, copy the code shown in the **Device Code** chip into the provider page.
3. For a headless or remote VPS, the final browser redirect may point at a loopback port that exists only on the daemon host. Copy the full callback URL and paste it into **Paste Callback URL**. OpenSUI's loopback OAuth Tunnel validates the callback transaction and replays it only to the registered `http://127.0.0.1:<port>/callback` on the daemon host — no SSH port forwarding or manual terminal login is required.

Each managed CLI turn gets a private copy of the selected account’s credential files. Signing in to a different account affects subsequent turns. If the provider expires the managed login, sign in again under **Providers & Accounts**. Tokens refreshed inside a running turn stay with that turn.

Background turns on metered providers need quota data from the last five minutes. For a managed account, OpenSUI checks the signed-in account’s own headroom before dispatch, failover, and session retry. A deferred turn enters the rate-limit waiting state and resumes the same input when headroom is available. If a turn is deferred for missing or stale data, run `opensui quota probe` to request a new reading. Interactive turns remain available.

### 2. Vault API Keys

Choose API-key authentication and paste the key once. Keys such as `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `GEMINI_API_KEY`, and `DEVIN_API_KEY` are stored write-only through `opensui-vault`; raw values are never persisted in SQLite, transcripts, or logs, and the UI does not read them back after saving.

On Windows, store the daemon data directory on a fixed local NTFS volume. The Vault recovers interrupted writes when the daemon starts. [Vault recovery and storage requirements](VAULT_DURABILITY.md)

### 3. Local / OpenAI-Compatible Endpoints

Choose the local/OpenAI-compatible provider and enter its `base_url` — for example `http://127.0.0.1:11434/v1` for Ollama, `http://127.0.0.1:8000/v1` for a typical vLLM server, or `http://127.0.0.1:1234/v1` for LM Studio; custom OpenAI-compatible servers use the same `base_url` field. OpenSUI uses live `/models` discovery so the selectable model list reflects the endpoint that is actually running. If a private endpoint requires a token, store that token through the vault rather than pasting it into chat.

### Devin workspace trust

Devin turns with Workspace Only, Ask First, or Autonomous PR permissions honor the CLI's workspace trust setting. Devin print mode requires an already trusted working directory. Before launch, OpenSUI checks for permission settings, hooks, MCP configuration, and skills under both `.devin/` and its older name, `.cognition/`. It also checks `.agents/skills`. The search runs from the working directory to the nearest repository or linked-worktree root. Outside a repository it covers the working directory alone. These sources can grant tools permission to run. If a source is present, the daemon reports its path.

## 2. Installer modes and smart environment detection

Mode selection is a convenience, not a security boundary. You can always choose the mode explicitly.

| Precedence | Signal detected by the installer | Profile | Default mode | Result |
| --- | --- | --- | --- | --- |
| 1 | `--mode server`, `--mode desktop`, `--mode cli`, or `--mode auto`; `OPENSUI_INSTALL_MODE` is the equivalent environment override | explicit override | selected mode | Auto-detection is bypassed except for `auto` |
| 2 | `/.dockerenv`, `/run/.containerenv`, or container runtime markers in `/proc/1/cgroup` | `container` | `server` | Single binary only; no desktop bundle |
| 3 | `WSL_DISTRO_NAME`, `WSL_INTEROP`, or `microsoft` in `/proc/version` | `wsl` | `server` | Linux binary; open the PWA from the Windows browser at `http://127.0.0.1:4310/` |
| 4 | `CI=true` | `headless-server` | `server` | Single binary only; service installation is skipped unless explicitly requested |
| 5 | `SSH_CONNECTION`, `SSH_CLIENT`, or `SSH_TTY` is set and no GUI display is available | `headless-server` | `server` | Single binary plus server-oriented next steps |
| 6 | Linux with neither `DISPLAY` nor `WAYLAND_DISPLAY` | `headless-server` | `server` | Single binary plus server-oriented next steps |
| 7 | Linux with `DISPLAY` or `WAYLAND_DISPLAY`, outside a container | `desktop` | `desktop` | CLI binary; checks for optional desktop bundles, while the PWA remains built in |
| 8 | Local macOS session | `desktop` | `desktop` | CLI binary; checks for optional desktop bundle |
| 9 | macOS over SSH without a GUI, or macOS with `CI=true` | `headless-server` | `server` | Single binary only |
| 10 | Windows x86_64 | `desktop` | `desktop` | `opensui.exe`; use `-Mode server` or `-Mode cli` to suppress desktop-oriented behavior |

### Mode reference

- `--mode auto` (default): applies the table above.
- `--mode server`: installs the single server/CLI binary and never installs a desktop bundle. Pair with `--service` for unattended headless setup.
- `--mode desktop`: installs the `opensui` binary and checks whether the release also published an optional desktop bundle (`.dmg` on macOS or `.AppImage` on Linux). The embedded Web UI is still available even when no desktop bundle exists.
- `--mode cli`: installs only the command-line binary and skips desktop-oriented behavior. Use `--no-service` if you also want to suppress service prompts.

Useful installer flags:

```text
--version vX.Y.Z     install a specific release
--prefix DIR         install into DIR instead of ~/.local/bin
--system             install into /usr/local/bin and use system systemd when supported
--service            install and start the OS service
--no-service         never install a service
--from-source        build instead of downloading a release archive
--dry-run            print the full plan without downloading or mutating the host
--detect-only        print detected key=value environment facts and exit
--no-modify-path     do not edit shell profile files
--yes, -y            accept non-interactive defaults
```

On an interactive headless systemd host the installer may offer service installation. In a non-interactive pipe it skips that prompt unless `--service` is explicit.

## 3. Headless Linux server playbook

### 3.1 Install and start

For a user-level systemd service:

```bash
curl -fsSL https://raw.githubusercontent.com/nexus-tech-th/opensui/main/scripts/install.sh \
  | sh -s -- --mode server --service
```

For a system-wide installation and system systemd unit, run the installer with sufficient privileges (or directly as root):

```bash
curl -fsSL https://raw.githubusercontent.com/nexus-tech-th/opensui/main/scripts/install.sh \
  | sudo sh -s -- --mode server --service --system
```

When `--system` and `--service` are combined, run the installer as root. It creates or reuses a dedicated unprivileged `opensui` system account (home `/var/lib/opensui`, nologin shell) and installs the system unit through `opensui service install --system --service-user opensui --start`. The system daemon must not run as root.

The generated systemd unit is hardened with `NoNewPrivileges=yes`, `PrivateTmp=yes`, `UMask=0077`, `Restart=on-failure`, and `RestartSec=3`. The daemon binds to `127.0.0.1:4310` unless you deliberately pass `--allow-remote`.

### 3.2 Provision built-in local stdio MCP apps (optional)

The Playwright, PostgreSQL, Discord, and Brave Search directory entries are local stdio servers. They run on this daemon host, not in the browser or phone used to open OpenSUI. From an OpenSUI source checkout on the Linux daemon host, install their pinned runtimes once:

```bash
sudo sh scripts/provision-mcp-stdio.sh
sudo sh scripts/provision-mcp-stdio.sh --check
```

Host prerequisites are Linux user namespaces usable by Bubblewrap, `bwrap`, `prlimit`, Node.js 22 or newer as a system interpreter, npm for the one-time setup, and write access to `/usr/local/lib/opensui/mcp`. OpenSUI verifies exact npm bins and transitive lockfile integrity, disables package lifecycle scripts, and never runs `npx` or resolves packages during probes/tool calls. See [packaging/mcp-stdio/README.md](../packaging/mcp-stdio/README.md) for the full compatibility and Playwright-browser notes.

### 3.3 Keep a user service running after logout

User systemd services normally stop when the final login session ends. Enable lingering for the service account:

```bash
sudo loginctl enable-linger "$USER"
```

Then check the service:

```bash
opensui service status
opensui service logs --lines 100
```

Other service commands:

```bash
opensui service start
opensui service stop
opensui service restart
opensui service uninstall
opensui service install --print-unit
```

On macOS the same CLI manages a user LaunchAgent at `~/Library/LaunchAgents/dev.opensui.daemon.plist` and writes logs under `~/Library/Logs/opensui/`.

### 3.4 Access through SSH port forwarding (recommended)

Keep OpenSUI on loopback and forward the port only inside your SSH session:

```bash
ssh -N -L 4310:127.0.0.1:4310 <user>@<server>
```

Then open:

```text
http://127.0.0.1:4310/
```

### 3.5 Access through Tailscale Serve

Tailscale Serve can terminate HTTPS and expose the loopback daemon only inside your tailnet. OpenSUI's DNS-rebinding protection accepts loopback `Host` headers by default, so allowlist the exact tailnet hostname (without a scheme or wildcard) before using the Tailscale URL:

```bash
opensui service install --start --allowed-host <machine>.<tailnet>.ts.net
# or, for a foreground daemon:
opensui serve --bind 127.0.0.1:4310 --allowed-host <machine>.<tailnet>.ts.net
```

Use one `--allowed-host <hostname>` flag per exact hostname, or set `OPENSUI_ALLOWED_HOSTS` to a comma-separated exact-host list such as `<machine>.<tailnet>.ts.net`. Then start Tailscale Serve:

```bash
tailscale serve --bg http://127.0.0.1:4310
```

Open the `https://<machine>.<tailnet>.ts.net` URL printed by Tailscale. To remove the proxy later:

```bash
tailscale serve off
```

Keep tailnet ACLs restrictive. This still does not require changing OpenSUI's loopback bind.

### 3.6 OpenSUI Connect zero-port E2EE pairing

OpenSUI Connect is the zero-inbound-port option. The daemon makes an outbound WebSocket connection to a zero-knowledge relay; the relay forwards opaque ciphertext and does not need a public OpenSUI daemon port.

Install or select a relay, then install the service with its WebSocket URL:

```bash
opensui service install --start --relay-url wss://<relay-host>/ws
```

Or run in the foreground:

```bash
opensui serve --bind 127.0.0.1:4310 --relay-url wss://<relay-host>/ws
```

Pair a phone or trusted device:

```bash
opensui pair start --device-name "My Phone"
```

The CLI prints the session ID, short code, expiry, and SAS verification reminder. It intentionally does not print the QR URI because that URI contains the one-time pairing pre-shared key; use the graphical pairing surface to render it.

### 3.7 Reverse proxy or direct non-loopback access

Only use a non-loopback bind when a TLS reverse proxy and network access control are deliberately configured:

```bash
opensui service install \
  --bind 0.0.0.0:4310 \
  --allow-remote \
  --allowed-host <public-hostname> \
  --start
```

Replace `<public-hostname>` with the exact DNS hostname clients use (for example `opensui.example.com`), without a scheme or wildcard. Repeat `--allowed-host` for additional exact proxy hostnames, or set `OPENSUI_ALLOWED_HOSTS` to a comma-separated exact-host list. This is required even behind a trusted reverse proxy because the daemon validates the `Host` header on every route to defeat DNS rebinding.

Never expose `0.0.0.0:4310` directly on a public interface merely to make the port reachable. Prefer SSH, Tailscale Serve, or OpenSUI Connect.

## 4. Docker headless installation

Build and start the container from a checkout:

```bash
docker compose up -d --build
docker compose ps
curl -fsS http://127.0.0.1:4310/health
```

The image is multi-stage:

1. Node 22 builds `apps/web-ui/dist` with pnpm.
2. Rust 1.85 builds `opensui` with `--release --locked --features embed-web-ui`.
3. A small Debian runtime contains only the release binary plus `ca-certificates`, `git`, `bubblewrap`, and `curl`, running as non-root UID 10001.

The compose file uses Linux host networking by default because Docker-published ports cannot reach a process bound to the container's own loopback interface. This preserves the safe `127.0.0.1:4310` daemon bind while making it available on the Docker host loopback. SSH tunnels, Tailscale Serve, and outbound OpenSUI Connect relays work without opening an inbound port.

For Docker Desktop or a reverse-proxy network, follow the comments in [docker-compose.yml](../docker-compose.yml): remove `network_mode: host`, uncomment the host-loopback port mapping, and explicitly use:

```bash
opensui serve --bind 0.0.0.0:4310 --allow-remote --allowed-host <proxy-hostname>
# or: OPENSUI_ALLOWED_HOSTS=<proxy-hostname> opensui serve --bind 0.0.0.0:4310 --allow-remote
```

Only use that non-loopback container bind behind a reverse proxy or controlled private network. The exact proxy hostname must be allowlisted because DNS-rebinding protection rejects non-loopback `Host` headers by default. The compose service uses a read-only root filesystem, drops all Linux capabilities, sets `no-new-privileges`, stores durable control-plane state in the `opensui-data` volume at `/data`, and restarts unless stopped.

## 5. npm / npx installation

```bash
npm i -g @opensui/cli
opensui doctor
```

Or without installing globally:

```bash
npx @opensui/cli doctor
```

`@opensui/cli` is a small Node launcher with zero runtime dependencies. It selects the correct optional platform package when available, otherwise downloads the canonical GitHub release archive, verifies it against `SHA256SUMS.txt`, caches it under `~/.opensui/bin`, and forwards your terminal signals and exit code to the native binary. Node.js 18 or newer is required for the launcher only; the underlying OpenSUI runtime is the native binary.

## 6. Homebrew Packaging Template (Pre-Tap)

The public `nexus-tech-th/tap` Homebrew tap is **not live yet**, so `brew install nexus-tech-th/tap/opensui` is not a published install command today.

The canonical formula template is maintained in [packaging/homebrew/opensui.rb](../packaging/homebrew/opensui.rb) for maintainers preparing that tap. Tap maintainers must copy the real lowercase SHA-256 values from the release `SHA256SUMS.txt`; the repository template uses zero-filled placeholders that intentionally fail verification if copied unchanged.

Once the tap is published, the intended user flow will be:

```bash
brew install nexus-tech-th/tap/opensui
brew services start opensui
```

Or use OpenSUI's own service commands for the same loopback-first configuration:

```bash
opensui service install --start
opensui service status
```

## 7. From source

Use this path before the first tagged release or when developing OpenSUI itself:

```bash
git clone https://github.com/nexus-tech-th/opensui.git
cd opensui

# Build apps/web-ui and the release binary with the embedded PWA.
just build-release

# Install to ~/.local/bin/opensui.
just install-local
```

Without `just`:

```bash
pnpm --dir apps/web-ui install
pnpm --dir apps/web-ui build
cargo build --release --locked --bin opensui --features embed-web-ui
mkdir -p "$HOME/.local/bin"
cp target/release/opensui "$HOME/.local/bin/opensui"
chmod 0755 "$HOME/.local/bin/opensui"
```

The universal installer can also attempt this path when given `--from-source`. A source build needs Rust, Git, Node.js, and pnpm; release-binary installations do not.

## 8. Upgrading

Check whether a newer verified release exists:

```bash
opensui update --check
```

Upgrade in place:

```bash
opensui update
```

Upgrade or pin to a specific version:

```bash
opensui update --version v0.1.0
```

If OpenSUI is running as a service, restart it after an upgrade:

```bash
opensui service restart
opensui service status
```

`opensui update` downloads only the archive for the current target triple plus `SHA256SUMS.txt`, verifies the exact lowercase 64-character SHA-256 entry before extraction, rejects archive path traversal and links, writes the replacement in the destination directory, and atomically renames it into place. A missing or mismatched checksum is a hard failure; the existing binary is left untouched.

## 9. Uninstalling

Stop the service and remove the installed binary:

```bash
opensui uninstall
```

Non-interactive form:

```bash
opensui uninstall --yes
```

By design this preserves `~/.opensui`, including SQLite state, worktrees, Connect identity, and vault material. To delete that data too, make a backup and then explicitly pass:

```bash
opensui uninstall --yes --purge-data
```

`--purge-data` is destructive and irreversible. If OpenSUI was started through Homebrew services, also run `brew services stop opensui` before removing the package.

## 10. Security model

- **HTTPS-only release downloads.** Installers enforce TLS and HTTPS GitHub release URLs. Loopback HTTP is allowed only when an explicit local-test override such as `OPENSUI_INSTALL_BASE_URL` or `OPENSUI_RELEASE_BASE_URL` is set.
- **Fail-closed checksum verification.** Every binary archive must have an exact filename entry in `SHA256SUMS.txt` in the format `<64 lowercase hex>  <filename>`. Missing entries and mismatches abort installation.
- **Safe extraction.** Installers and `opensui update` reject absolute paths, `..` traversal, symlinks, and hard links. Installer extraction also fails closed above the 16-entry or 256 MiB uncompressed safety caps. Unix `.tar.gz` releases contain exactly top-level `opensui`; the Windows `.zip` contains exactly top-level `opensui.exe`.
- **Loopback by default.** The daemon refuses non-loopback binds unless `--allow-remote` is explicitly present. Host-header validation also defeats DNS rebinding: non-loopback exact hostnames must be deliberately allowlisted with `--allowed-host <hostname>` or `OPENSUI_ALLOWED_HOSTS`. Prefer SSH forwarding, Tailscale Serve, or OpenSUI Connect instead of public bind exposure.
- **Owner-only state.** `~/.opensui` is created with mode `0700`; daemon tokens, vault keys, and SQLite state files are owner-only (`0600` on Unix). The CLI reads the daemon token without printing it.
- **Hardened services.** systemd units use `NoNewPrivileges=yes`, `PrivateTmp=yes`, `UMask=0077`, and restart-on-failure. macOS LaunchAgents use XML-escaped arguments and user-log-hosted logs.
- **No desktop requirement on servers.** Headless/server/CLI modes install only the native binary. The embedded PWA means a VPS does not need Node.js, a browser toolchain, or a desktop bundle.

For architectural details, read [docs/SPEC.md](SPEC.md). For development workflows, return to [README.md](../README.md).
