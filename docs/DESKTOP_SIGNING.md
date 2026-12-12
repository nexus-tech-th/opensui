# Desktop release signing

The `build-desktop` job in [release.yml](../.github/workflows/release.yml) supports
independent macOS and Windows signing. Both switches default to off. An unset
switch or the literal `false` keeps the existing unsigned build. Set the switch
to `true` only after provisioning that platform. Other nonempty values fail
the corresponding tag build.

Signing runs only on a release tag push after the release version and main
ancestry checks. Pull requests, manual dispatches (including dispatches from a
tag), Linux builds and standalone CLI archives get no native signing credentials.
The Tauri updater has its own key and configuration.

## Prepare the release

Use trusted, disposable hosted runners. Restrict release tag creation and changes
to release workflows, scripts and dependencies to trusted maintainers. Review
the exact tagged commit. A tag can run code with access to signing identities.
Keep certificate exports and passwords in a secure provisioning environment.
Never commit them, put them in workflow inputs, print them or enable shell
tracing. Use the repository's Actions secrets for private values and Actions
variables for the public settings below.

### macOS

Supply a valid **Developer ID Application** identity, its private key and
the required intermediate certificate chain. Use an App Store Connect team
API key with the Developer role for notarization. See the
[Tauri macOS signing guide](https://v2.tauri.app/distribute/sign/macos/)
and [Apple's notarization workflow](https://developer.apple.com/documentation/security/customizing-the-notarization-workflow).

| Kind | Name | Value |
| --- | --- | --- |
| Secret | `APPLE_CERTIFICATE` | Single-line base64 of the password-protected PKCS#12 (.p12) export |
| Secret | `APPLE_CERTIFICATE_PASSWORD` | Nonempty, single-line export password |
| Secret | `APPLE_API_KEY_BASE64` | Single-line base64 of the complete App Store Connect .p8 file |
| Variable | `MACOS_CERTIFICATE_SHA1` | 40 hexadecimal digits for the intended Developer ID Application leaf from `security find-identity -v -p codesigning` |
| Variable | `APPLE_API_KEY` | Ten-character key ID |
| Variable | `APPLE_API_ISSUER` | Issuer UUID for that key |
| Variable | `ENABLE_MACOS_SIGNING` | `true` enables both Apple Silicon and Intel targets |

The setup step imports the identity into a temporary keychain. It sends the
export password to OpenSSL over stdin and removes the private import files
immediately. Tauri signs the nested executables and app with hardened runtime,
submits the app and staples it before creating any updater archive.

The job checks the Apple chain, Developer ID Application certificate type,
pinned leaf, app integrity, both executables, stapled ticket and Gatekeeper
assessment. The Unix packager builds a separate DMG. The job signs that DMG,
requires an `Accepted` notary result, staples and validates the image, and
rechecks the app inside a read-only mount. Cleanup restores the keychain
search list and removes the temporary keychain and .p8. When updates are
enabled, the job then archives the verified app as `.app.tar.gz`, extracts
the final archive in a temporary directory and repeats the app checks,
including ticket validation, before upload.

### Windows

Use a code signing identity that your issuer permits you to provision as a
PFX on the runner. Hardware-only or remote signing providers need a different
integration. See [Tauri Windows signing](https://v2.tauri.app/distribute/sign/windows/)
and [Microsoft SignTool](https://learn.microsoft.com/en-us/windows-hardware/drivers/devtest/signtool).

| Kind | Name | Value |
| --- | --- | --- |
| Secret | `WINDOWS_CERTIFICATE` | Single-line base64 of a password-protected PFX with one signing private key |
| Secret | `WINDOWS_CERTIFICATE_PASSWORD` | Nonempty PFX password |
| Variable | `WINDOWS_CERTIFICATE_SHA1` | 40 hexadecimal digits from the intended signing certificate's Thumbprint property, without separators |
| Variable | `ENABLE_WINDOWS_SIGNING` | `true` enables the x64 NSIS build |

The SHA-1 thumbprints select certificates. Windows file and RFC 3161 timestamp
digests use SHA-256. The job needs the Windows SDK, 7-Zip and access to the
DigiCert timestamp service. Setup checks the PFX in memory, refuses to replace
an existing certificate and imports the leaf into the current user's personal
store. It checks both sidecar copies before signing and keeps them identical.
Tauri signs the patched desktop host and NSIS installer. Cleanup removes the
temporary certificate and private key before verification.

Tauri restores the unpatched host after bundling. The job verifies the installer
and extracts the actual installed host and sidecar with 7-Zip. Each must pass
SignTool verification and have a valid timestamped Authenticode signature from
the pinned certificate. The extracted sidecar must match the signed staged
file by SHA-256. The Windows packager compares the SHA-256 of the canonical
`-setup.exe` with the verified NSIS installer before upload.

## Operate and troubleshoot

1. Confirm the two switches and certificate pins before tagging. Rotate the
   secret material and corresponding pin together, with release creation paused.
2. A manual run checks the unsigned path only. On an authorized tag release,
   confirm both macOS jobs and the Windows job that you enabled completed their
   verification and cleanup steps before upload. The initial
   `tauri build --no-bundle` and final `tauri bundle` commands inherit the same
   [updater public key](DESKTOP_UPDATER.md). Only the dedicated signer in
   `stage-release` receives the encrypted updater private key and password,
   after packaging and all native checks have succeeded.
3. Missing inputs, an expired or mismatched identity, unavailable timestamping,
   failed notarization, missing tickets or verification errors stop release staging.
   Inspect the failed phase and Apple's submission status privately. A notary
   submission can exceed the job timeout. Resolve the failure before retrying.
   Never re-sign the setup executable, re-staple the archived app or regenerate
   an archive after updater signing.
4. For an independent distribution check, test the downloads on clean systems.
   Follow [Apple's Gatekeeper test](https://developer.apple.com/forums/thread/130560)
   and compare Windows `Get-AuthenticodeSignature` results for the installer and
   both installed executables with the configured publisher thumbprint.

Run the local regressions from the repository root with
`python3 -m unittest discover -s scripts/release -p 'test_desktop_signing.py' -v`.
Use a POSIX environment with PowerShell 7.1 or later on PATH to include the
Windows tests. These tests use mock tools and synthetic files. A real signed
release still needs verification on the native runners.
