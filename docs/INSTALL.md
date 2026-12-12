# OpenSUI Installation Guide

OpenSUI ships as a single self-contained `opensui` binary with the Web UI PWA embedded in release builds. You do **not** need Rust, Node.js, or pnpm on the machine that runs a released binary.

## 1. One-command install matrix

| Platform / use case | Command |
| --- | --- |
| macOS or Linux, automatic desktop/headless detection | `curl -fsSL https://raw.githubusercontent.com/nexus-tech-th/opensui/main/scripts/install.sh \| sh` |
| Headless Linux server with systemd service | `curl -fsSL https://raw.githubusercontent.com/nexus-tech-th/opensui/main/scripts/install.sh \| sh -s -- --mode server --service` |
| Windows PowerShell 5.1+ / pwsh 7+ (full CI Rust test suite verified; local stdio MCP requires Linux) | `irm https://raw.githubusercontent.com/nexus-tech-th/opensui/main/scripts/install.ps1 \| iex` |
| Homebrew (pre-tap) | Tap files rendered per release (`homebrew-tap` artifact); tap repo not published yet — see [Homebrew Packaging Template](#6-homebrew-packaging-template-pre-tap) |
| Docker headless server | Pull `ghcr.io/nexus-tech-th/opensui:v0.3.0` (`:latest`, published on `v*.*.*` releases) or run `docker compose up -d`; see [Docker headless installation](#4-docker-headless-installation) |
| From source | See [From source](#7-from-source) |

The `@opensui/cli` npm package (`0.3.0`) is tested in CI and release-wired (gated behind `ENABLE_NPM_PUBLISH`), not yet published to the public npm registry for v0.3.0, so npm and npx installation remain upcoming options.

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

## Desktop app installers

Every `v*.*.*` release publishes unsigned alpha desktop installers alongside the CLI archives and `SHA256SUMS.txt`:

| Platform | Release artifact (e.g. `v0.3.0`) | Installation |
| --- | --- | --- |
| macOS Apple Silicon | `opensui-desktop-v0.3.0-aarch64-apple-darwin.dmg` | Open the DMG and drag **OpenSUI** into Applications. |
| macOS Intel | `opensui-desktop-v0.3.0-x86_64-apple-darwin.dmg` | Open the DMG and drag **OpenSUI** into Applications. |
| Windows x64 | `opensui-desktop-v0.3.0-x86_64-pc-windows-msvc-setup.exe` | Run the NSIS installer. |
| Linux x64, Debian/Ubuntu | `opensui-desktop-v0.3.0-x86_64-unknown-linux-gnu.deb` | Install with `sudo apt install ./opensui-desktop-v0.3.0-x86_64-unknown-linux-gnu.deb`. |
| Linux x64, portable | `opensui-desktop-v0.3.0-x86_64-unknown-linux-gnu.AppImage` | Make it executable with `chmod +x` and run it. If the host has no FUSE, run it with `--appimage-extract-and-run`. |

These macOS and Windows installers are **unsigned alpha artifacts**. macOS Gatekeeper may require an explicit confirmation (for example, right-click **Open** after verifying the download), and Windows SmartScreen may show a publisher warning on first launch. Before overriding either warning, verify the exact file SHA-256 against the release `SHA256SUMS.txt` and, when possible, verify the GitHub build-provenance attestation with `gh attestation verify <downloaded-file> --repo nexus-tech-th/opensui`.

Release desktop installers bundle both the desktop shell (with embedded Web UI) and the `opensui` CLI daemon sidecar for a 1-click local launch. The desktop app connects to `http://127.0.0.1:4310` by default and reads the owner-only daemon token from `<OPENSUI_DATA_DIR or ~/.opensui>/daemon.token` at invocation time.

By default on loopback endpoints (`127.0.0.1`, `localhost`, or `::1`), the desktop host uses **smart attach-or-autostart**:

- If a healthy OpenSUI daemon is already listening on the loopback endpoint (verified via `/health` and the local `daemon.token` adoption proof), the desktop app attaches to it cleanly without spawning a duplicate process and does not kill it on exit.
- Otherwise, it resolves `opensui` from `OPENSUI_CLI_PATH`, the bundled sibling executable next to the desktop binary, a source checkout, or `PATH`; starts `opensui serve --bind <loopback-address>`; waits for `/health` readiness and token availability; and terminates then reaps that child on application exit.
- Set `OPENSUI_AUTOSTART_DAEMON=false` (or `0`/`no`) to strictly disable local spawning and run in attach-only mode (for example if you manage the daemon separately with `opensui service` or `opensui serve`).
- **Security boundary:** Non-loopback endpoints are refused unless both `OPENSUI_DAEMON_URL` and `OPENSUI_ALLOW_REMOTE_DAEMON=true` are deliberately set, and remote daemon endpoints are never spawned locally by the desktop app.

## First browser sign-in

Start OpenSUI, then run:

```bash
opensui link
```

Open the printed **On this computer** link on the daemon host, or the **From your other devices (Tailscale)** link from another tailnet device. Each link is single-use, expires after 15 minutes, and creates a 30-day sliding browser session. `opensui serve` prints the same block when it starts in a terminal. You do not need to paste the daemon token into the browser.

For a Linux `--system` service, use:

```bash
sudo opensui --data-dir /var/lib/opensui link
```

On a desktop machine, `opensui open` mints the same links and also opens the local one in the default browser. Run `opensui signout --all` (or **Sign out of all browsers** in the web UI) to revoke every browser session, including the current one, and every sign-in link that has not been used yet. If sign-in-link generation is impossible, the owner-only daemon token remains a CLI/script credential and browser-sign-in fallback; read the exact path shown by `opensui doctor`, but never paste it into chats, issues, or logs.

## Open OpenSUI from your other devices

Automatic Tailscale access exposes only this machine's own Tailscale IPs. Those listeners accept TCP peers only from Tailscale address ranges, while OpenSUI's normal Host/Origin checks and browser credentials still apply. Tailscale membership is not authentication. Use `--tailscale off` or `OPENSUI_TAILSCALE=off` to disable the extra listeners.

On macOS, allow inbound connections for `opensui` if the application firewall asks; this permission applies only to the automatically detected Tailscale addresses and the loopback listener, not to a public `0.0.0.0` bind.

Without Tailscale, keep OpenSUI on loopback and use SSH forwarding:

```bash
ssh -N -L 4310:127.0.0.1:4310 <user>@<server>
```

Then open `http://127.0.0.1:4310/` after obtaining a link with `opensui link` on the server.

## Add your first project

OpenSUI works in folders you already have. After you unlock, choose **Add existing project**. It is on the empty chat screen, in the sidebar, on the Projects page, and in the command palette.

- **Found on this computer** lists the git repositories in the daemon user's home folder, up to four levels deep. The scan skips:
  - hidden folders;
  - dependency and build folders such as `node_modules` and `target`;
  - repositories inside other repositories;
  - on macOS, Desktop, Documents, Downloads and the media folders, so a background scan never triggers a macOS privacy prompt. Browse into those folders yourself instead.
- **Browse folders…** walks the folders of the machine running the daemon. You can also paste a path such as `~/code/app`, or create a new folder for a fresh project.

The folders always belong to the machine running the daemon. That may not be the device your browser runs on, for example when you connect through an SSH tunnel. Your files stay where they are: OpenSUI moves and copies nothing.

After adding a project, choose **Summon a droplet here** to start working in that folder. A folder can belong to only one active project, and OpenSUI's own data folder cannot be a project.

## Day-1 Provider Sign-In (Zero Terminal Required)

After the daemon is running, open the Web UI (or the desktop app) and go to **Settings → Providers & Accounts**. Provider processes and secrets remain on the daemon host, while the browser or device-code portion of sign-in can happen on the phone, tablet, or computer you are actually holding. OpenSUI supports three sign-in paths:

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

Service installation is non-interactive: on supported desktop and headless hosts with `systemd` or `launchd` (outside containers and CI), the installer installs and starts the operating-system service by default. Pass `--no-service` to install only the binary and initialize the data directory, or `--service` to require service installation explicitly.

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

The generated systemd unit is hardened with `NoNewPrivileges=yes`, `PrivateTmp=yes`, `UMask=0077`, `Restart=on-failure`, and `RestartSec=3`. The daemon binds to `127.0.0.1:4310` by default; a non-loopback bind needs both `--bind <address>` and `--allow-remote`.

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

### 3.4 SSH port forwarding fallback

Keep OpenSUI on loopback and forward the port only inside your SSH session:

```bash
ssh -N -L 4310:127.0.0.1:4310 <user>@<server>
```

Then open:

```text
http://127.0.0.1:4310/
```

### 3.5 Automatic Tailscale access

When the daemon machine is running Tailscale, `opensui serve` automatically probes the `tailscale` CLI, listens on this node's own Tailscale IPs, accepts TCP peers only from Tailscale ranges, and adds the node's exact Tailscale names and IPs to the Host/Origin allowlist. No Tailscale Serve proxy, SSH tunnel, or manual `--allowed-host` entry is needed. Use `opensui link` and open the printed Tailscale sign-in link from another tailnet device.

The automatic listener is on by default (`--tailscale auto` / `OPENSUI_TAILSCALE=auto`) and can be disabled with `--tailscale off` or `OPENSUI_TAILSCALE=off`. OpenSUI never starts, stops, or reconfigures Tailscale. Keep tailnet ACLs restrictive; Tailscale membership alone is not authentication, and the sign-in credential is still required.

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

CI builds the [Dockerfile](../Dockerfile) on native `linux/amd64` and `linux/arm64` runners. The [smoke test](../scripts/ci/test-docker.sh) starts each image with both `docker run` and an isolated [Docker Compose](../docker-compose.yml) project. The container runs as the non-root `opensui` user (UID 10001), stores state in `/data` and checks its health at `http://127.0.0.1:4310/health`.

### Choose a GHCR image for your architecture

**The published v0.3.0 image supports `linux/amd64` only.** On ARM64, or if GHCR denies access, [build from a checkout with Docker Compose](#build-and-run-from-a-checkout-with-docker-compose).

Releases built with the [new workflow](testing/docker-release.md) publish one image index for `linux/amd64` and `linux/arm64`. Docker selects the matching image automatically. The signed provenance covers the index. Each release gets `v<version>` and `<version>` tags. Only stable releases update `latest`.

If you have package access, you can pull and verify the v0.3.0 image on Linux x86-64.

```bash
docker pull ghcr.io/nexus-tech-th/opensui:v0.3.0
# Or track the latest stable release tag:
# docker pull ghcr.io/nexus-tech-th/opensui:latest

# Optional: verify the container image's GitHub build-provenance attestation
gh attestation verify oci://ghcr.io/nexus-tech-th/opensui:v0.3.0 --owner nexus-tech-th
```

Run the published image with the same hardened loopback-first configuration as [docker-compose.yml](../docker-compose.yml) (Linux host networking):

```bash
docker run -d \
  --name opensui \
  --restart unless-stopped \
  --init \
  --network host \
  --read-only \
  --cap-drop=ALL \
  --security-opt=no-new-privileges:true \
  --tmpfs /tmp:rw,nosuid,nodev,mode=1777,size=1g \
  -e OPENSUI_DATA_DIR=/data \
  -e HOME=/home/opensui \
  -e TMPDIR=/tmp \
  -v opensui-data:/data \
  -v opensui-home:/home/opensui \
  ghcr.io/nexus-tech-th/opensui:v0.3.0
```

### Build and run from a checkout with Docker Compose

To build and run directly from a repository checkout instead:

```bash
git clone https://github.com/nexus-tech-th/opensui.git
cd opensui
docker compose up -d
```

Then check container health and mint a one-click browser sign-in link:

```bash
curl -fsS http://127.0.0.1:4310/health
docker exec opensui opensui link
```

Hardening and networking notes:

- **Default hardening:** `docker-compose.yml` uses `read_only: true`, `cap_drop: [ALL]`, `security_opt: [no-new-privileges:true]`, `init: true`, a `nosuid,nodev` `/tmp` `tmpfs`, and persistent named volumes `opensui-data` (`/data`, mode `0700`, `0600` `daemon.token`, SQLite WAL database) and `opensui-home` (`/home/opensui`).
- **Reverse proxy, bridge network, or Docker Desktop (macOS/Windows):** `network_mode: host` is Linux-only. On non-Linux hosts or isolated bridge networks, follow the commented reverse-proxy example in [docker-compose.yml](../docker-compose.yml) to bind `--bind 0.0.0.0:4310 --allow-remote --allowed-host <exact-hostname>`, publish `127.0.0.1:4310:4310`, and place TLS termination and access control in front of OpenSUI.

## 5. npm / npx installation (coming later)

`@opensui/cli` (`0.3.0`) is tested in CI and wired for release publishing behind `ENABLE_NPM_PUBLISH`, but is not published to the public npm registry for v0.3.0 by default. These commands are planned once npm publishing is enabled rather than current install commands today:

```bash
npm i -g @opensui/cli
npx @opensui/cli doctor
```

Use the release installer or the [from-source installation](#7-from-source) instead.

## 6. Homebrew Packaging Template (Pre-Tap)

The public `nexus-tech-th/tap` Homebrew tap is **not live yet**, so `brew install nexus-tech-th/tap/opensui` is not a published install command today. See [packaging/homebrew/README.md](../packaging/homebrew/README.md) for the full Homebrew packaging and tap usage guide.

The repository maintains both tap templates:

- [packaging/homebrew/opensui.rb](../packaging/homebrew/opensui.rb) — CLI Formula template (`Formula/opensui.rb` in the tap; macOS Apple Silicon, macOS Intel, Linux ARM64, and Linux x86_64).
- [packaging/homebrew/Casks/opensui.rb](../packaging/homebrew/Casks/opensui.rb) — macOS Desktop App Cask template (`Casks/opensui.rb` in the tap; Apple Silicon and Intel DMGs, with full macOS `zap` cleanup paths).

Both checked-in templates intentionally use zero-filled `sha256` placeholders that fail verification if copied unchanged. Do not edit checksums by hand; render real tap files deterministically from a release's verified `SHA256SUMS.txt` using [scripts/release/render_homebrew.py](../scripts/release/render_homebrew.py):

```bash
python3 scripts/release/render_homebrew.py \
  --version <version> \
  --checksums path/to/SHA256SUMS.txt \
  --out-dir dist/homebrew
```

Every `.github/workflows/release.yml` run (`render-homebrew` job) automatically runs `scripts/release/render_homebrew.py` against the verified `SHA256SUMS.txt` (`--include-cask` when desktop DMGs are built, `--no-include-cask` otherwise), verifies every generated `.rb` file with `ruby -c`, and uploads the `homebrew-tap` workflow artifact (30-day retention) containing `Formula/opensui.rb` and (when desktop builds are included) `Casks/opensui.rb`.

Once `nexus-tech-th/tap` is published, the intended user flow will be:

```bash
# CLI Formula (macOS & Linux)
brew install nexus-tech-th/tap/opensui
brew services start opensui

# Optional: macOS Desktop App Cask (unsigned alpha; connects to local daemon)
brew install --cask nexus-tech-th/tap/opensui
```

Or use OpenSUI's own service commands for the same loopback-first configuration:

```bash
opensui service install --start
opensui service status
```

## 7. From source

Use this path when developing OpenSUI itself or when you prefer to build rather than download a release archive. You need Rust **1.97 or newer**, Git, Node.js **20 or newer**, and pnpm. With rustup, the checkout's `rust-toolchain.toml` automatically selects the pinned Rust 1.97.1 toolchain.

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

The universal installer can also attempt this path when given `--from-source`. Release-binary installations do not need Rust, Node.js, or pnpm.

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
opensui update --version v0.3.0
```

If OpenSUI is running as a user service, restart it after an upgrade:

```bash
opensui service restart
opensui service status
```

For a system-wide installation in `/usr/local/bin` with a system systemd unit, run the upgrade and restart with root privileges (or re-run the installer with `sudo sh -s -- --mode server --service --system` and then restart the unit):

```bash
sudo opensui update
sudo opensui service restart --system
sudo opensui service status --system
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
