# OpenSUI Homebrew Packaging

This directory holds the repository templates for the OpenSUI Homebrew tap (`nexus-tech-th/tap`):

- `opensui.rb` — CLI Formula template (`Formula/opensui.rb` in the tap; macOS Apple Silicon, macOS Intel, Linux ARM64, Linux x86_64)
- `Casks/opensui.rb` — macOS Desktop App Cask template (`Casks/opensui.rb` in the tap; Apple Silicon + Intel DMGs)

> **Important:** The repository templates intentionally contain zero-filled `sha256` placeholders so copying them unchanged fails Homebrew checksum verification. Always render real tap files from a release's verified `SHA256SUMS.txt` using `scripts/release/render_homebrew.py`.

## User Installation (Once `nexus-tech-th/tap` Is Published)

### Tap the repository

```sh
brew tap nexus-tech-th/tap
```

### Install the CLI Formula (macOS & Linux)

```sh
brew install nexus-tech-th/tap/opensui
# Or, after `brew tap nexus-tech-th/tap`:
brew install opensui
```

Start the background daemon bound to loopback (`127.0.0.1:4310`):

```sh
brew services start opensui
opensui --version
opensui doctor
opensui link
```

### Install the Desktop App Cask (macOS)

```sh
brew install --cask nexus-tech-th/tap/opensui
# Or, after `brew tap nexus-tech-th/tap`:
brew install --cask opensui
```

Notes for macOS Desktop users:

- The desktop `.dmg` builds are **unsigned alpha releases**. On first launch, macOS Gatekeeper may require right-clicking **OpenSUI.app** and choosing **Open** (after confirming the release checksum / provenance attestation).
- The desktop app bundles the `opensui` sidecar and defaults to smart loopback attach-or-autostart on `http://127.0.0.1:4310`: it reuses a healthy local daemon if one is already running, or automatically starts and supervises the bundled sidecar. If you prefer a separately managed background CLI daemon that stays running when the desktop app closes, you can optionally install and start it with `brew install nexus-tech-th/tap/opensui && brew services start opensui`.
- To uninstall and zap desktop app state (`~/Library/Application Support/dev.opensui.desktop`, `~/Library/Caches/dev.opensui.desktop`, `~/Library/HTTPStorages/dev.opensui.desktop`, `~/Library/Preferences/dev.opensui.desktop.plist`, `~/Library/Saved Application State/dev.opensui.desktop.savedState`, and `~/Library/WebKit/dev.opensui.desktop`):

```sh
brew uninstall --cask opensui
# Or remove app support and caches as well:
brew uninstall --zap --cask opensui
```

## Rendering Real Checksums From `SHA256SUMS.txt`

Generate deterministic, syntax-valid tap files directly from a release's `SHA256SUMS.txt`:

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
