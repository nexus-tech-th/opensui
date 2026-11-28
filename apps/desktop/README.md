# OpenSUI Desktop

`apps/desktop` is the Tauri v2 desktop shell for OpenSUI (水). It is intentionally thin: the product UI remains in `../web-ui`, while this crate adds native windows, the system tray, local daemon endpoint policy, and the floating Sui Droplet desk-pet shell.

## What it wraps

- **Development:** `tauri dev` loads `http://localhost:5173`. The configured `beforeDevCommand` runs `pnpm --dir ../web-ui dev` from `apps/desktop`, starting the Vite UI and its proxy to the daemon.
- **Production:** `tauri build` runs `pnpm --dir ../web-ui build` and embeds the configured `../web-ui/dist` frontend.
- **Daemon:** the desktop control plane expects the local Rust daemon from `opensui serve` at `http://127.0.0.1:4310` by default. The health probe is `GET /health`; realtime traffic uses `/ws`. The Rust desktop state model refuses accidental non-loopback daemon binds unless remote access is explicitly enabled.

Tauri resolves `build.frontendDist` relative to `src-tauri/tauri.conf.json`. Because the specification keeps the stable path string `../web-ui/dist`, this directory contains the committed symlink `apps/desktop/web-ui -> ../web-ui`. Through that shim, `src-tauri/../web-ui/dist` resolves to the real `apps/web-ui/dist` without copying or editing the web UI. The same shim also makes the configured hook commands unambiguous if they are ever invoked from `src-tauri`.

## Commands

Run from `apps/desktop`:

```bash
pnpm install
pnpm check
pnpm dev
pnpm build
```

- `pnpm check` parses `tauri.conf.json` and `capabilities/default.json`, validates them against the pinned Tauri v2 JSON schema shipped by `@tauri-apps/cli`, checks the exact OpenSUI window contract, verifies least-privilege capability constraints, and validates the SVG/PNG icons plus the `web-ui` path shim.
- `pnpm dev` runs the same check, starts the web UI dev server, and launches the native shell.
- `pnpm build` runs the same check, builds the web UI, compiles the Rust host, and creates platform bundles.

The daemon is started separately during this scaffold phase:

```bash
cargo run -p opensui-cli -- serve --bind 127.0.0.1:4310
```

## Windows and desk pet contract

Two windows are declared in `src-tauri/tauri.conf.json`:

1. `main` — the warm rounded desktop control center, `1280x840` with a `960x640` minimum.
2. `desk-pet` — a hidden-at-start `180x180` transparent, frameless, always-on-top overlay that loads `index.html?mode=desk-pet` and skips the taskbar.

The query-string contract is deliberate: `apps/web-ui` owns all rendering and can choose the floating Sui Droplet scene when `mode=desk-pet` is present. The desktop host owns only native visibility, mood state, tray actions, and daemon endpoint policy.

Rust IPC commands exposed by the scaffold:

- `toggle_desk_pet`
- `set_desk_pet_mood`
- `get_daemon_endpoint`
- `get_desktop_status`

The system tray model contains exactly the primary actions `Show OpenSUI`, `Toggle Floating Desk Pet`, `Needs You Inbox`, `Pause All Agents`, and `Quit`.

## Rust host and verification

`src-tauri` is deliberately a standalone Cargo workspace (`[workspace]` in its own `Cargo.toml`). It does not join the root workspace, so GUI system dependencies never interfere with `cargo test --workspace` on headless servers.

This host was checked before finalizing the crate: `webkit2gtk-4.1`, `javascriptcoregtk-4.1`, and GTK 3 are installed, so full Tauri support is enabled rather than hiding it behind an optional feature. On another Linux machine install the usual Tauri prerequisites (including WebKitGTK 4.1 development files) before running the desktop shell.

The pure state and policy modules are separated from GUI work:

- `config.rs` — daemon endpoint validation and `DeskPetState` / `DeskPetPosition` / `DeskPetMood` models.
- `daemon.rs` — launch plan, loopback bind validation, health URL construction, lifecycle transitions, graceful shutdown plan.
- `tray.rs` — tray menu definition and pure action-to-effect dispatch.
- `lib.rs` / `main.rs` — Tauri builder, IPC commands, tray wiring, and native window effects.

Verify the host crate directly with:

```bash
cargo clippy --manifest-path apps/desktop/src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml
```

No secrets belong in this package. Remote daemon endpoints are opt-in configuration, never silent defaults.
