# Signed desktop updates

Open **Settings → General & appearance → Desktop updates**, or choose **Desktop Updates…** in the tray. OpenSUI contacts the release service only when you choose **Check for updates** or **Download update**. There is no startup check, timer or unattended installation. Builds without an updater key and unsupported packages show an unavailable message and omit the tray shortcut. The browser, PWA and desk pet have no updater controls.

1. **Check for updates** compares the running desktop version with the latest stable release. Choose **Not now** or **Download update**.
2. OpenSUI shows download progress and checks the package signature, signed filename and signed version. A verified download stays in this process until discarded, installed or the app exits. You can leave Settings and return.
3. Save your work. On macOS and Linux, choose **Install update** and then **Restart now** when convenient. A normal quit and relaunch also picks up the installed version. Debian installs can request system authorization.
4. On Windows, **Install and restart** is one explicit decision. The NSIS updater exits the desktop process and requests a relaunch. Finish any installer dialogs before opening OpenSUI again.

Installation and restart both check active SSH operations, desktop tunnels, and the authenticated local daemon's missions, agents and threads. An unreadable response from a supervised daemon blocks the operation. Finish active turns, pause ongoing missions or reconnect, then retry. The updater never requests a pause or stops an independently started daemon. The desktop's own sidecar stops on normal exit, or just before Windows starts its installer to release the executable. Remote daemons are independent. These checks are point-in-time observations. Avoid starting more work on other clients during the restart. A separate CLI installation or system service still needs its own upgrade.

## Supported packages

The release job signs these final artifacts with the pinned [Tauri updater](https://v2.tauri.app/plugin/updater/). Linux distinguishes package types explicitly. An unrecognized bundle never falls back to a different installer.

| Feed entry | Input to the Tauri signer |
| --- | --- |
| `darwin-aarch64` | Apple Silicon `OpenSUI.app` in a single-root `.app.tar.gz` |
| `darwin-x86_64` | Intel `OpenSUI.app` in a single-root `.app.tar.gz` |
| `windows-x86_64` | Final x64 NSIS `-setup.exe` |
| `linux-x86_64-appimage` | Final x64 `.AppImage` |
| `linux-x86_64-deb` | Final x64 `.deb` |

macOS archives are made from the same verified app as the DMG, after any macOS app signing and stapling. They must contain the correct bundle ID, version, executable and matching CLI sidecar. Keep the DMG as the first-install artifact. The updater does not cover Linux arm64, RPM, MSI, source checkouts or unpacked binaries. Tauri package signatures are separate from Apple Developer ID, notarization, Windows code signing and provenance attestations.

## Enabling releases

The default release contract remains five CLI archives and five desktop installers, or five CLI archives for a desktop-free dry run. Manual dispatch always skips updater signing, even with the opt-in set. Use protected release tags, require reviewed commits on main, and keep release secrets restricted to trusted release workflows.

1. Generate a dedicated, password-protected Tauri key pair once on a trusted machine using the pinned CLI. Store it outside the repository, restrict filesystem access and keep a secure backup. Enter a strong password at the interactive prompt. Keep command tracing and terminal recording off.

   ```sh
   umask 077
   pnpm --dir apps/desktop install --frozen-lockfile
   pnpm --dir apps/desktop exec tauri signer generate -w "$HOME/.opensui-updater.key"
   ```

2. Set the repository variable `OPENSUI_UPDATER_PUBLIC_KEY` to the single-line base64 **contents** of the generated `.pub` file. Set the Actions secrets `TAURI_SIGNING_PRIVATE_KEY` to the encrypted private file's contents and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` to its password. Do not put secrets in build arguments, config, project files, pull requests or logs.
3. Set the repository variable `ENABLE_DESKTOP_UPDATER` to exactly `true`. Leave it unset or `false` to disable. Only pushes of release tags in `nexus-tech-th/opensui` that pass the existing ancestry and version gates use this path. An invalid opt-in, missing or mismatched keys, missing packages, invalid signature or inconsistent feed fails the release.
4. Install the first enabled release manually. It pins the public key at compile time and uses only `https://github.com/nexus-tech-th/opensui/releases/latest/download/latest.json`. Earlier builds have no key to trust. Keep using the same signing key. Changing or losing it requires manual reinstallation unless a bridge release trusted by the old key is shipped first.

The release workflow passes the validated public key to each desktop build. Only the dedicated signing step in `stage-release` gets the two secrets, after dependency installation and packaging. It runs the locked CLI's `signer sign --app-version` against each canonical package and builds the static feed from the resulting signatures. The two macOS archives, five detached `.sig` files and `latest.json` join the ten standard artifacts in the exact `SHA256SUMS.txt` manifest. The validator rechecks the Ed25519 signatures, signed comments, filenames, versions and feed bytes before staging and again before draft publication. Existing installer checks, attestation and exact uploaded-asset checks still apply. Prerelease tags do not replace the latest stable feed.

[Homebrew and npm publication](distribution/homebrew-and-npm.md) check the published release against the verified manifest on tag runs. Repacking a signed release for npm also requires the matching repository public key, even if updates are disabled for future builds.

The Rust client bounds the manifest to 64 KiB and package to 512 MiB, permits only HTTPS release redirects, and checks the exact repository, tag, platform and package filename. It uses Tauri's `restore_update` to apply the version and target checks to the fetched manifest. `Update::verify` authenticates downloaded bytes and `Update::install` checks them again. The manifest itself is untrusted. No update URL, key, install path, package bytes or downgrade option crosses IPC. No webview network or plugin permissions are required.

## Local proof

With the locked desktop and web dependencies installed, run the checks below. The Python suite uses a disposable key in a temporary directory when the pinned local CLI is installed. It exercises all five signing paths with test packages and rejects tampering. The Rust tests use a public test vector with a mock Tauri runtime and loopback daemon. On Linux, Tauri also replaces an inert AppImage fixture in a temporary directory. These checks do not publish a release or launch an OS installer.

```sh
python3 -m unittest discover -s scripts/release -p 'test_*.py' -v
pnpm --dir apps/desktop check
pnpm --dir apps/web-ui exec vitest run src/features/settings/DesktopUpdatesCard.test.tsx
cargo test --locked --manifest-path apps/desktop/src-tauri/Cargo.toml
cargo clippy --locked --manifest-path apps/desktop/src-tauri/Cargo.toml --all-targets -- -D warnings
```

Before rolling out a new signing configuration, use disposable installations of two successive signed builds on each platform. Confirm that an active thread blocks installation, a corrupted download leaves the old app running, and an idle update relaunches the new version with its sidecar. For an adopted daemon, check that its process ID stays unchanged.
