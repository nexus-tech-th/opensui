# OpenSUI Mobile — App Store & Google Play Guide

This document describes how to develop, prebuild, sign, review-prepare, and publish the official **100% Native React Native (Expo Router)** mobile app (`dev.opensui.mobile`) from [`apps/mobile`](../apps/mobile).

For wire-protocol details, Noise E2EE transport, and sealed notification payloads, see [docs/research/01-connectivity-relay-mobile.md](research/01-connectivity-relay-mobile.md) (§11), [docs/UI_ADDENDUM.md](UI_ADDENDUM.md), and [docs/SPEC.md](SPEC.md).

## Identity & Runtime Contract

| Field | Value |
| --- | --- |
| App Name | `OpenSUI` |
| Bundle ID / Application ID | `dev.opensui.mobile` |
| URL Scheme | `opensui` |
| Framework | React Native `0.88.2` + Expo SDK `~58.1.4` + Expo Router `~58.1.1` |
| React / TypeScript | React `19.3.0` + TypeScript `~6.0.3` (`strict: true`, `typedRoutes: true`) |
| Keychain / Keystore | `expo-secure-store` (iOS Keychain / Android Keystore) |
| Camera / QR Pairing | `expo-camera` (`opensui://pair?...`) |
| Native UX Libraries | `@expo/vector-icons` (`Ionicons`), `expo-haptics`, `expo-blur`, `react-native-safe-area-context`, `react-native-screens`, `react-native-svg` |
| Expo Config & Privacy Manifest | [`apps/mobile/app.json`](../apps/mobile/app.json) (`ios.privacyManifests`) |

### Native App Structure

```text
apps/mobile/
├── app.json                         # Bundle ID, permissions, Privacy Manifest, typedRoutes
├── app/
│   ├── _layout.tsx                  # Root Stack + SafeAreaProvider + OpenSuiProvider
│   ├── (tabs)/
│   │   ├── _layout.tsx              # 5-tab native bottom bar (blur on iOS, haptics, live badge)
│   │   ├── index.tsx                # Chats master list (Needs You banner, Working Now droplets)
│   │   ├── attention.tsx            # Needs You approval inbox (PR, command, SAS pairing, vault secrets)
│   │   ├── missions.tsx             # Autonomous mission DAG progress & verification evidence
│   │   ├── quota.tsx                # Per-provider budgets & 20% Interactive Human Reserve guard
│   │   └── connect.tsx              # Live/Demo status, QR pairing, manual setup, Day/Onsen themes
│   └── chat/
│       └── [threadId].tsx           # Native push chat screen, thread tabs, 60s PR guide, inspector
└── src/
    ├── types.ts                     # Strict shared domain contracts
    ├── theme.ts                     # Day Water & Onsen Night palettes
    ├── state/OpenSuiContext.tsx     # State provider, demo fixtures, daemon sync & secure storage
    └── components/                  # SuiDropletAvatar, WorkspaceInspectorModal, PrReviewSheet, QrPairingModal
```

Verify TypeScript integrity at any time with:

```bash
pnpm --dir apps/mobile typecheck
```

Production `app.json` must never commit loopback endpoints, bearer tokens, or secret values.

---

## 1. Local Development & `expo prebuild`

```bash
cd apps/mobile
pnpm install

# Start Metro bundler for Simulator / Emulator / Dev Client
pnpm start

# Generate clean native ios/ and android/ projects from app.json (CNG)
pnpm prebuild

# Build and run native binaries locally
pnpm ios       # requires macOS + Xcode
pnpm android   # requires Android SDK + Java 21
```

Because `apps/mobile` uses **Continuous Native Generation (CNG)** via `expo prebuild`, prefer updating [`apps/mobile/app.json`](../apps/mobile/app.json) and config plugins instead of hand-editing generated `ios/` or `android/` files.

---

## 2. Apple App Store (iOS — Xcode / TestFlight / App Store Connect)

### Prerequisites

- macOS with current Xcode and Command Line Tools.
- Active Apple Developer Program membership.
- CocoaPods (`pod --version`).
- An App Store Connect app record with Bundle ID `dev.opensui.mobile`.

### Generate iOS project & configure signing

```bash
cd apps/mobile
pnpm install
pnpm typecheck
pnpm prebuild
open ios/OpenSUI.xcworkspace
```

1. Confirm `PrivacyInfo.xcprivacy` is generated from `expo.ios.privacyManifests` in [`apps/mobile/app.json`](../apps/mobile/app.json) and included under **App -> Build Phases -> Copy Bundle Resources**.
2. In **Signing & Capabilities**:
   - Select your Apple Developer Team.
   - Confirm **Bundle Identifier** is `dev.opensui.mobile`.
   - Enable **Keychain Sharing** (for `expo-secure-store` and future Notification Service Extension handoff).
   - Enable **Push Notifications** and **Background Modes -> Remote notifications** once APNs push is wired.
   - Add **App Groups** (`group.dev.opensui.mobile`) when the Notification Service Extension and ActivityKit Live Activities land (see §5).
3. Verify `Info.plist` includes `NSCameraUsageDescription`: *"OpenSUI uses the camera to scan your OpenSUI daemon pairing QR code."*

### Build, archive & upload to TestFlight

1. Run `pnpm --dir apps/mobile typecheck`.
2. Bump `expo.version` in `apps/mobile/app.json` (aligned with `package.json`) and increment `expo.ios.buildNumber` before each upload.
3. Re-run `pnpm --dir apps/mobile prebuild` so generated `Info.plist` matches `app.json`.
4. In Xcode, select **Any iOS Device (arm64)** and run **Product -> Archive**.
5. In **Organizer**, select **Distribute App -> App Store Connect -> Upload**.
6. For CI automation, export with `xcodebuild -archivePath ... -exportArchive -exportOptionsPlist ...` (or EAS Build) using an App Store Connect API key (`.p8` + Key ID + Issuer ID) stored strictly in CI secrets — matching [docs/DESKTOP_SIGNING.md](DESKTOP_SIGNING.md).
7. Verify cold launch, Demo Mode, Day Water & Onsen Night themes, haptics, QR camera permission prompt, native swipe-back navigation, and safe-area layout on a physical iPhone via **TestFlight**.

### App Store submission checklist

- [ ] 1024×1024 RGB PNG app icon (no alpha channel) and required iPhone/iPad screenshots.
- [ ] Privacy Manifest (`PrivacyInfo.xcprivacy`) bundled in the archive and matching App Store Connect App Privacy answers.
- [ ] Export compliance (`ITSAppUsesNonExemptEncryption`): accurately declare standard TLS + Noise/AEAD encryption usage.
- [ ] Support URL, Privacy Policy URL, and App Review Notes explaining Demo Mode (see §4).

---

## 3. Google Play Store (Android — Gradle AAB / Play Console)

### Prerequisites

- Android Studio with Android SDK (`ANDROID_HOME` configured) and Java 21.
- Google Play Console developer account and app entry for `dev.opensui.mobile`.
- Upload keystore (`.jks`) stored strictly outside Git in a secure vault / CI secret store. Never commit `.jks`, `.keystore`, or `local.properties`.

### Generate Android project & configure signing

```bash
cd apps/mobile
pnpm install
pnpm typecheck
pnpm prebuild
```

1. Confirm `applicationId "dev.opensui.mobile"` in `android/app/build.gradle` (generated from `expo.android.package`).
2. Configure **Play App Signing** in Google Play Console and create an upload key:
   ```bash
   keytool -genkeypair -v -storetype PKCS12 \
     -keystore opensui-upload.jks -alias opensui-upload \
     -keyalg RSA -keysize 4096 -validity 10000
   ```
3. Wire `signingConfigs.release` reading credentials exclusively from environment variables or CI-injected Gradle properties (never hardcoded).
4. Keep `android:usesCleartextTraffic="false"` in release builds (`https://` / Tailscale HTTPS endpoints).
5. Permissions in `AndroidManifest.xml`: `android.permission.CAMERA` (QR pairing via `expo-camera`), plus `POST_NOTIFICATIONS` once Android 13+ push alerts are added.

### Build signed App Bundle (AAB)

```bash
cd apps/mobile/android
./gradlew bundleRelease
```

Output: `apps/mobile/android/app/build/outputs/bundle/release/app-release.aab`.

### Play Console upload & checks

1. Upload the `.aab` to **Internal testing** first, then promote through **Closed testing** to **Production**.
2. Complete **Data safety**:
   - No advertising ID, no cross-app tracking, no third-party analytics SDKs.
   - All host data remains user-owned on the paired self-hosted OpenSUI daemon; push relay forwards opaque ciphertext only.
3. Verify adaptive icon, splash screen, translucent/edge-to-edge navigation bars, soft-keyboard avoidance (`KeyboardAvoidingView`), and haptics on a physical Android device.
4. Test ProGuard/R8 release build to verify Expo modules (`expo-secure-store`, `expo-camera`, `expo-blur`, `react-native-svg`) remain intact.

---

## 4. App Store Review Guidelines 2.1 & 4.2 Compliance

Self-hosted developer control planes are closely reviewed under **Guideline 2.1 (App Completeness)** and **Guideline 4.2 (Minimum Functionality)**. Address both proactively:

### Guideline 2.1 — App Completeness (Zero-Account Demo Mode)

- **Instant Demo Mode:** When no live daemon is paired, the app launches directly into a full interactive **Demo Mode** featuring living Sui Droplet agents, multi-thread chats, a 60-second PR review sheet, workspace inspector, autonomous mission DAGs, quota & 20% human reserve bars, and Day Water / Onsen Night themes. **No account, login, paid subscription, or external server is required for reviewers.**
- **Suggested App Review Notes:**
  - *"OpenSUI is an open-source (MIT) control plane for self-hosted autonomous software teams."*
  - *"On first launch with no paired daemon, the app opens directly into an interactive offline Demo Mode showing all five tabs and full native navigation without requiring sign-up or a remote server."*
  - *"Users running `opensui serve` can pair via Connect using a short-lived QR code (`opensui://pair?...`) or a daemon URL + bearer token stored in iOS Keychain."*
- Never ship broken buttons, "Coming Soon" placeholder tabs, or unreachable hardcoded localhost endpoints.

### Guideline 4.2 — Minimum Functionality (True Native Experience)

The app is built with **100% native React Native views and platform APIs** — not a wrapped WebView:

- Native stack navigation with iOS swipe-back gestures (`expo-router` + `react-native-screens`).
- Translucent iOS `BlurView` tab bar with live numeric `Needs You` badge (`expo-blur`).
- Tactile native haptics on taps, tab switches, message sends, and approvals (`expo-haptics`).
- Hardware-backed credential storage (`expo-secure-store` -> iOS Keychain / Android Keystore).
- Native camera QR code pairing (`expo-camera`) with strict URI validation.
- Animated SVG **Sui Droplet** companions (`react-native-svg` + native `Animated` driver).
- Safe-area handling, pull-to-refresh `RefreshControl`, and `KeyboardAvoidingView` composers.

### Privacy & Secret-Handling Compliance

- **Privacy Manifest (`apps/mobile/app.json` -> `expo.ios.privacyManifests`):**
  - `NSPrivacyTracking`: `false`
  - `NSPrivacyTrackingDomains`: `[]`
  - `NSPrivacyCollectedDataTypes`: `[]`
  - `NSPrivacyAccessedAPITypes`: `NSPrivacyAccessedAPICategoryUserDefaults` with reason `CA92.1` (app-local non-secret preferences only).
- **Zero raw secret leakage:**
  - `opensui://pair?...` QR payloads carry short-lived pairing secrets — never log them or attach them to crash reports.
  - Bearer tokens and vault secret submissions are **write-only** (`secureTextEntry`, cleared from component state immediately on submit, never echoed in UI or logs).
  - Sealed push notifications that fail local decryption must fall back to generic `"OpenSUI"` / `"Notification"` text only.

---

## 5. Native Extension Roadmap

1. **Milestone 1 — Hardware-Backed Pairing & Noise E2EE** (Current foundation live)
   - `expo-secure-store` credential persistence + `expo-camera` `opensui://pair` scanner.
   - Extend with native X25519/Ed25519 Noise keypair generation in iOS Keychain (`afterFirstUnlockThisDeviceOnly`) and Android Keystore AES-GCM.

2. **Milestone 2 — Sealed E2EE Push Notifications**
   - Add an Expo config plugin generating an **iOS Notification Service Extension (`UNNotificationServiceExtension`)** sharing an App Group Keychain item to decrypt `XChaCha20-Poly1305` sealed envelopes before display.
   - Add an **Android `FirebaseMessagingService`** receiving opaque high-priority data messages, decrypting on-device, and respecting away/presence suppression rules.
   - High-risk approvals always open the app for explicit user confirmation.

3. **Milestone 3 — iOS Live Activities (ActivityKit)**
   - Add an Expo Widget Extension config plugin rendering coarse live progress (active droplets, PR ready, `Needs You` count) within host push-budget policy (§11.4): max 1 update/second, priority `10` only for critical transitions, priority `5` for routine updates, ~10-minute stale-date refresh, and immediate end when idle.
