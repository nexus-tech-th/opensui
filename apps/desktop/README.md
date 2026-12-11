# OpenSUI Desktop

`apps/desktop` is the Tauri v2 desktop shell for OpenSUI (水). It is intentionally thin: the product UI remains in `../web-ui`, while this crate adds native windows, the system tray, local daemon endpoint policy, and the floating Sui Droplet desk-pet shell.

## What it wraps

- **Development:** `tauri dev` loads `http://127.0.0.1:5173`. The configured `beforeDevCommand` runs `pnpm --dir ../web-ui dev` from `apps/desktop`, starting the Vite UI and its proxy to the daemon.
- **Production:** `tauri build` runs `pnpm --dir ../web-ui build` and embeds the configured `../../web-ui/dist` frontend. Release builds pass `--config src-tauri/tauri.sidecar.conf.json` after staging the `opensui` CLI binary into `src-tauri/binaries/`, bundling the self-contained `opensui` sidecar alongside the desktop executable without breaking fast CI `cargo check` when binaries are absent.
- **Daemon:** the desktop control plane expects the local Rust daemon from `opensui serve` at `http://127.0.0.1:4310` by default. The health probe is `GET /health`; realtime traffic uses `/ws`. The Rust desktop state model refuses accidental non-loopback daemon binds unless remote access is explicitly enabled.

Tauri resolves `build.frontendDist` relative to `src-tauri/tauri.conf.json`. The direct `../../web-ui/dist` path resolves to the real `apps/web-ui/dist` identically on Linux, macOS, and Windows; no Unix-only symlink or copied frontend is required.

## Release installers

Release builds produce these canonical artifacts for each `v*.*.*` tag:

- `opensui-desktop-v<version>-aarch64-apple-darwin.dmg`
- `opensui-desktop-v<version>-x86_64-apple-darwin.dmg`
- `opensui-desktop-v<version>-x86_64-pc-windows-msvc-setup.exe`
- `opensui-desktop-v<version>-x86_64-unknown-linux-gnu.deb`
- `opensui-desktop-v<version>-x86_64-unknown-linux-gnu.AppImage`

They are currently unsigned alpha installers. macOS Gatekeeper and Windows SmartScreen may therefore require an explicit first-launch confirmation after the user verifies the release checksum and provenance attestation. The Linux `.deb` uses Tauri's distribution package integration; the `.AppImage` is the portable Linux artifact.

The release workflow builds macOS `.dmg` files with `tauri build --bundles dmg --target <apple-target>`, the Windows installer with `tauri build --bundles nsis --target x86_64-pc-windows-msvc`, and both Linux artifacts with `tauri build --bundles deb,appimage --target x86_64-unknown-linux-gnu`. Tauri v2 synthesizes the macOS `.icns` bundle icon from the configured PNG icons, so `icons/icon.icns` is intentionally not a required source file.

## Commands

Run from `apps/desktop`:

```bash
pnpm install
pnpm check
pnpm dev
pnpm build
```

- `pnpm check` parses `tauri.conf.json`, `tauri.sidecar.conf.json`, and `capabilities/default.json`, validates them (and the merged sidecar config) against the pinned Tauri v2 JSON schema shipped by `@tauri-apps/cli`, checks the exact OpenSUI window contract, verifies least-privilege capability constraints, and validates the SVG/PNG icons plus the cross-platform `../../web-ui/dist` frontend path.
- `pnpm dev` runs the same check, starts the web UI dev server, and launches the native shell.
- `pnpm build` runs the same check, builds the web UI, compiles the Rust host, and creates platform bundles. For a sidecar-bundled build, stage `opensui-<target>[.exe]` first with `scripts/release/stage-desktop-sidecar.sh` (or `Stage-DesktopSidecar.ps1`) and pass `--config src-tauri/tauri.sidecar.conf.json` to `tauri build`.

Daemon lifecycle uses **smart loopback attach-or-autostart** by default:

- **Default on loopback (`OPENSUI_AUTOSTART_DAEMON` unset):** When the endpoint is loopback (`127.0.0.1`, `localhost`, or `::1`), the Tauri host first probes `GET /health` and verifies daemon ownership via `/api/auth/adoption-proof` using the local `daemon.token`.
  - If a healthy OpenSUI daemon is already running, the desktop shell attaches to it (`Adopted`) without spawning a duplicate child process and leaves it running when the desktop app exits.
  - If no daemon is listening on the loopback endpoint, the host resolves `opensui` in priority order — `OPENSUI_CLI_PATH`, bundled/sibling executable next to the desktop binary (`.app/Contents/MacOS/opensui` on macOS, sibling `opensui` on Linux, `opensui.exe` on Windows), source checkout `target/{debug,release}`, then `PATH` — spawns `opensui serve --bind <loopback-address>`, waits for `/health` readiness and `daemon.token` availability, and terminates then reaps that child on exit (falling back to a force kill after the grace period).
- **Attach-only opt-out (`OPENSUI_AUTOSTART_DAEMON=false` / `0` / `no`):** Strictly disables local spawning while still attaching if a verified local daemon is already running. Start the daemon manually instead with:

```bash
OPENSUI_AUTOSTART_DAEMON=false pnpm dev
# in another terminal:
cargo run -p opensui-cli -- serve --bind 127.0.0.1:4310
```

- **Remote endpoint boundary:** Non-loopback endpoints are refused unless `OPENSUI_ALLOW_REMOTE_DAEMON=true` is explicitly set, and the desktop host **never** spawns a local daemon for remote endpoints (even if `OPENSUI_AUTOSTART_DAEMON=true`).

The renderer obtains its connection through the audited `get_daemon_connection` IPC command, which returns `{ base_url, ws_url, token }`. The optional bearer token is read at invocation time from `<OPENSUI_DATA_DIR or ~/.opensui>/daemon.token`, trimmed, and never written to desktop logs or persistent Rust state. A missing or empty token file is represented as `null` so first-run development remains possible before the daemon creates its per-install token.

## Windows and desk pet contract

Two windows are declared in `src-tauri/tauri.conf.json`:

1. `main` — the warm rounded desktop control center, `1280x840` with a `960x640` minimum.
2. `desk-pet` — a hidden-at-start `180x180` transparent, frameless, always-on-top overlay that loads `index.html?mode=desk-pet` and skips the taskbar.

The query-string contract is deliberate: `apps/web-ui` owns all rendering and can choose the floating Sui Droplet scene when `mode=desk-pet` is present. The desktop host owns only native visibility, mood state, tray actions, and daemon endpoint policy.

Rust IPC commands exposed by the scaffold:

- `toggle_desk_pet`
- `set_desk_pet_mood`
- `get_daemon_endpoint`
- `get_daemon_connection`
- `get_desktop_status`

The system tray model contains exactly the primary actions `Show OpenSUI`, `Toggle Floating Desk Pet`, `Needs You Inbox`, `Pause All Agents`, and `Quit`.

## Rust host and verification

`src-tauri` is deliberately a standalone Cargo workspace (`[workspace]` in its own `Cargo.toml`). It does not join the root workspace, so GUI system dependencies never interfere with `cargo test --workspace` on headless servers.

This host was checked before finalizing the crate: `webkit2gtk-4.1`, `javascriptcoregtk-4.1`, and GTK 3 are installed, so full Tauri support is enabled rather than hiding it behind an optional feature. On another Linux machine install the usual Tauri prerequisites (including WebKitGTK 4.1 development files) before running the desktop shell.

The pure state and policy modules are separated from GUI work:

- `config.rs` — daemon endpoint validation, data-dir/token resolution, redacted connection DTO, and `DeskPetState` / `DeskPetPosition` / `DeskPetMood` models.
- `daemon.rs` — loopback-only launch policy, real child-process supervision, health polling, lifecycle transitions, and graceful/force shutdown.
- `loopback_http.rs` — dependency-free bounded HTTP requests restricted to loopback hosts, with bearer-header injection protection.
- `tray.rs` — tray menu definition, pure action-to-effect dispatch, and the loopback pause-all daemon API call.
- `lib.rs` / `main.rs` — Tauri builder, IPC commands, daemon autostart/exit supervision, tray wiring, and native window effects.

Verify the host crate directly with:

```bash
cargo clippy --manifest-path apps/desktop/src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml
```

No secrets belong in this package. Remote daemon endpoints are opt-in configuration, never silent defaults.
