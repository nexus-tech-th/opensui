# @opensui/cli

OpenSUI (水) — the open control plane for persistent autonomous software organizations.

This npm package is a zero-runtime-dependency launcher for the native `opensui` Rust binary. It behaves like the Codex CLI wrapper: install the small JavaScript shim once, and it resolves the correct verified native binary for your platform.

## Installation

Check the [installation guide](https://github.com/nexus-tech-th/opensui/blob/main/docs/INSTALL.md#5-npm) for registry availability. The v0.3.0 launch included verified downloads and a [Homebrew tap](https://github.com/nexus-tech-th/homebrew-tap). Use either if the package is unavailable on npm.

Once the package is published, you can install it globally.

```sh
npm install -g @opensui/cli
opensui init
opensui serve
```

You can also run the published package without installing it globally.

```sh
npx @opensui/cli --help
```

Then open the built-in Web UI PWA at <http://127.0.0.1:4310/>.

## What the launcher does

On first run it resolves the native binary in this order:

1. `OPENSUI_BIN`, when that points at an executable file.
2. The installed platform package (`@opensui/cli-linux-x64`, `@opensui/cli-darwin-arm64`, and friends).
3. The previously verified cache in `~/.opensui/bin/`.
4. A release archive downloaded from `https://github.com/nexus-tech-th/opensui/releases`, checked against the exact `SHA256SUMS.txt` entry before extraction.

Unsupported archives, checksum mismatches, path traversal entries, links inside archives, and non-HTTPS release URLs are rejected fail-closed. Loopback HTTP is accepted only when `OPENSUI_INSTALL_BASE_URL` is explicitly set to `http://127.0.0.1` or `http://localhost` for local tests.

## Environment overrides

- `OPENSUI_BIN` — use an existing native `opensui` binary.
- `OPENSUI_VERSION` — select a release version such as `v0.3.0` instead of the package-pinned version.
- `OPENSUI_INSTALL_BASE_URL` — release asset base URL for mirrors or local loopback tests.

For servers without Node.js, use the universal installer instead:

```sh
curl -fsSL https://raw.githubusercontent.com/nexus-tech-th/opensui/main/scripts/install.sh | sh
```
