# OpenSUI Homebrew Packaging

The public [`nexus-tech-th/tap`](https://github.com/nexus-tech-th/homebrew-tap) provides the OpenSUI CLI and Mac app. The [v0.3.0 tap files](https://github.com/nexus-tech-th/homebrew-tap/tree/319227ea3807829856ccd22a9bad6b95e85dc277) match the formula and cask generated from the [release checksums](https://github.com/nexus-tech-th/opensui/releases/download/v0.3.0/SHA256SUMS.txt) byte for byte.

## Install the CLI on macOS or Linux

The formula supports ARM64 and x86-64 on both systems.

```sh
brew install --formula nexus-tech-th/tap/opensui
opensui --version
opensui doctor
opensui serve
```

Open the [sign-in link](../../docs/INSTALL.md#first-browser-sign-in) printed by `opensui serve`. For a persistent background service on a host with launchd or systemd, stop the foreground process with Ctrl+C, then start the service on `127.0.0.1:4310`.

```sh
brew services start opensui
opensui link --wait 30
```

Use `brew services stop opensui` to stop it. See the installation guide for [upgrades](../../docs/INSTALL.md#8-upgrading) and [removal](../../docs/INSTALL.md#9-uninstalling).

## Install the Mac app on Apple Silicon or Intel

```sh
brew install --cask nexus-tech-th/tap/opensui
```

Open **OpenSUI** from Applications. The app connects to a healthy local daemon or starts its own bundled daemon. The CLI formula is optional.

The desktop builds are **unsigned alpha releases**. [Verify the checksum and build provenance](../../docs/releases/v0.3.0.md#verify-a-download) before confirming any first-launch warning from Gatekeeper.

To remove the app, choose one of the following commands. The `--zap` option also deletes the app's support files, preferences, caches and saved state.

```sh
brew uninstall --cask opensui
# Or remove app support and caches as well:
brew uninstall --zap --cask opensui
```

## Rendering Real Checksums From `SHA256SUMS.txt`

The [formula](opensui.rb) and [cask](Casks/opensui.rb) in this directory are **maintainer templates**. Their zero-filled `sha256` placeholders intentionally fail checksum verification. Install from the public tap above.

The [release workflow](../../.github/workflows/release.yml) renders the files, checks them with `ruby -c` and uploads a `homebrew-tap` workflow artifact. Publishing those files to the tap is a separate step. To reproduce the files locally, run the [renderer](../../scripts/release/render_homebrew.py) from the repository root with a verified release manifest.

```sh
python3 scripts/release/render_homebrew.py \
  --version 0.3.0 \
  --checksums path/to/SHA256SUMS.txt \
  --out-dir dist/homebrew
```

This writes:

- `dist/homebrew/Formula/opensui.rb` with the exact lowercase SHA-256 checksums for:
  - `opensui-v<version>-aarch64-apple-darwin.tar.gz`
  - `opensui-v<version>-x86_64-apple-darwin.tar.gz`
  - `opensui-v<version>-aarch64-unknown-linux-gnu.tar.gz`
  - `opensui-v<version>-x86_64-unknown-linux-gnu.tar.gz`
- `dist/homebrew/Casks/opensui.rb` when macOS desktop DMGs are present in `SHA256SUMS.txt` (or forced with `--include-cask`):
  - `opensui-desktop-v<version>-aarch64-apple-darwin.dmg`
  - `opensui-desktop-v<version>-x86_64-apple-darwin.dmg`

### Optional flags & fail-closed behavior

- `--repo owner/name`: override the GitHub repository slug (defaults to `nexus-tech-th/opensui`).
- `--include-cask` / `--no-include-cask`: require `Casks/opensui.rb` (failing if either macOS DMG is missing) or skip generating `Casks/opensui.rb`. When omitted, `Casks/opensui.rb` is generated automatically if both macOS DMGs are present, skipped if neither is present, and rejected if only one of the two DMGs is present.
- **Fail-closed checks:** `render_homebrew.py` rejects non-semver versions, malformed or duplicate `SHA256SUMS.txt` lines, missing target archives, non-hex/uppercase digests, and zero-filled (`0000...`) placeholder checksums before writing any output file.
