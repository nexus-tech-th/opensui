//! A feed can suggest a version. It cannot choose a channel, installer, key,
//! local destination, or even the name of the file to install.
use super::Problem;
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::{redirect, Client, StatusCode};
use semver::Version;
use std::time::Duration;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use tauri::Manager;
use tauri::{utils::config::BundleType, AppHandle, Runtime};
use tauri_plugin_updater::{Update, UpdaterExt};
use url::Url;

const RELEASES: &str = "https://github.com/nexus-tech-th/opensui/releases";
const ENDPOINT: &str =
    "https://github.com/nexus-tech-th/opensui/releases/latest/download/latest.json";
const MAX_MANIFEST: usize = 64 * 1024;
const MAX_PACKAGE: usize = 512 * 1024 * 1024;

pub(super) fn configure<R: Runtime>(context: &mut tauri::Context<R>, key: &str) {
    context.config_mut().plugins.0.insert(
        "updater".into(),
        serde_json::json!({
            "pubkey": key,
            "endpoints": [ENDPOINT],
            "requireSignedVersion": true,
            "allowDowngrades": false
        }),
    );
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Package {
    pub target: &'static str,
    suffix: &'static str,
}

impl Package {
    pub(super) fn current(app: &AppHandle) -> Option<Self> {
        let bundle = tauri::utils::platform::bundle_type()?;
        #[cfg(target_os = "linux")]
        if (bundle == BundleType::AppImage) != app.env().appimage.is_some() {
            return None;
        }
        #[cfg(target_os = "macos")]
        {
            let binary = tauri::process::current_binary(&app.env()).ok()?;
            let directory = binary.parent()?;
            if !directory.ends_with("Contents/MacOS")
                || directory.parent()?.parent()?.extension()? != "app"
            {
                return None;
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let _ = app;
        Self::select(&tauri_plugin_updater::target()?, bundle)
    }

    fn select(os_arch: &str, bundle: BundleType) -> Option<Self> {
        let (target, suffix) = match (os_arch, bundle) {
            ("darwin-aarch64", BundleType::App) => {
                ("darwin-aarch64", "aarch64-apple-darwin.app.tar.gz")
            }
            ("darwin-x86_64", BundleType::App) => {
                ("darwin-x86_64", "x86_64-apple-darwin.app.tar.gz")
            }
            ("windows-x86_64", BundleType::Nsis) => {
                ("windows-x86_64", "x86_64-pc-windows-msvc-setup.exe")
            }
            ("linux-x86_64", BundleType::AppImage) => {
                ("linux-x86_64-appimage", "x86_64-unknown-linux-gnu.AppImage")
            }
            ("linux-x86_64", BundleType::Deb) => {
                ("linux-x86_64-deb", "x86_64-unknown-linux-gnu.deb")
            }
            _ => return None,
        };
        Some(Self { target, suffix })
    }

    pub(super) async fn check(self, app: &AppHandle) -> Result<Option<Update>, Problem> {
        let bytes = fetch(ENDPOINT, MAX_MANIFEST, 20, |_, _| {}).await?;
        let feed = serde_json::from_slice(&bytes).map_err(|_| Problem::Feed)?;
        self.resolve(app, feed)
    }

    fn resolve<R: Runtime>(
        self,
        app: &AppHandle<R>,
        feed: serde_json::Value,
    ) -> Result<Option<Update>, Problem> {
        let version = feed["version"].as_str().ok_or(Problem::Feed)?;
        let parsed = Version::parse(version).map_err(|_| Problem::Feed)?;
        if !parsed.pre.is_empty()
            || !parsed.build.is_empty()
            || !feed["platforms"][self.target].is_object()
            || feed.get("url").is_some()
            || feed.get("signature").is_some()
        {
            return Err(Problem::Feed);
        }

        // restore_update applies Tauri's strict upgrade comparison and *always*
        // requires a signed version. Use our bounded transport for both requests.
        let builder = app.updater_builder().target(self.target);
        // The default Windows hook hides all windows and removes the tray even
        // if ShellExecute fails. Keep the UI usable until the installer starts.
        #[cfg(windows)]
        let builder = builder.on_before_exit(|| {});
        let update = builder
            .build()
            .and_then(|updater| updater.restore_update(feed))
            .map_err(|_| Problem::Feed)?;
        if let Some(candidate) = &update {
            let name = format!("opensui-desktop-v{}-{}", candidate.version, self.suffix);
            let expected = format!("{RELEASES}/download/v{}/{name}", candidate.version);
            if candidate.download_url.as_str() != expected {
                return Err(Problem::Feed);
            }
            // Only a preliminary format check. Tauri verifies the signature
            // over the package AND this exact trusted comment before install.
            let signature = STANDARD
                .decode(&candidate.signature)
                .map_err(|_| Problem::Signature)?;
            let signature = std::str::from_utf8(&signature).map_err(|_| Problem::Signature)?;
            let signature =
                minisign_verify::Signature::decode(signature).map_err(|_| Problem::Signature)?;
            let mut fields = signature.trusted_comment().split('\t');
            if !fields
                .next()
                .is_some_and(|field| field.starts_with("timestamp:"))
                || fields.next() != Some(&format!("file:{name}"))
                || fields.next() != Some(&format!("version:{}", candidate.version))
                || fields.next().is_some()
            {
                return Err(Problem::Signature);
            }
        }
        Ok(update)
    }
}

fn allowed_redirect(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && match url.host_str() {
            Some("github.com") => url
                .path()
                .starts_with("/nexus-tech-th/opensui/releases/download/"),
            Some("release-assets.githubusercontent.com") => true,
            _ => false,
        }
}

async fn fetch(
    url: &str,
    limit: usize,
    seconds: u64,
    mut progress: impl FnMut(usize, Option<u64>),
) -> Result<Vec<u8>, Problem> {
    let mut response = Client::builder()
        .https_only(true)
        .user_agent(concat!("OpenSUI/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(seconds))
        .connect_timeout(Duration::from_secs(10))
        .redirect(redirect::Policy::custom(|attempt| {
            if attempt.previous().len() <= 4 && allowed_redirect(attempt.url()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .map_err(|_| Problem::Network)?
        .get(url)
        .send()
        .await
        .map_err(|_| Problem::Network)?;
    if response.status() != StatusCode::OK {
        return Err(Problem::Network);
    }
    let total = response.content_length();
    if total.is_some_and(|n| n > limit as u64) {
        return Err(Problem::TooLarge);
    }
    let mut bytes = Vec::new();
    let mut last = 0;
    while let Some(chunk) = response.chunk().await.map_err(|_| Problem::Network)? {
        if chunk.len() > limit - bytes.len() {
            return Err(Problem::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
        if bytes.len() - last >= 512 * 1024 || total == Some(bytes.len() as u64) {
            progress(bytes.len(), total);
            last = bytes.len();
        }
    }
    Ok(bytes)
}

pub(super) async fn download(
    candidate: &Update,
    progress: impl FnMut(usize, Option<u64>),
) -> Result<Vec<u8>, Problem> {
    fetch(candidate.download_url.as_str(), MAX_PACKAGE, 600, progress).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updater::{Operation, Phase, Request, Session};
    use serde_json::json;

    // Public test vector from a disposable Tauri key. The payload is never run.
    const PAYLOAD: &[u8] = b"\x7fELF inert fixture for a temporary file replacement test only";
    const KEY: &str = "untrusted comment: minisign public key: 68B8849594F5C569\nRWRpxfWUlYS4aAhZyw/M+MyeNZh3GWCtcjc8WWpOmvW883hS3n9JXlwu\n";
    const SIGNATURE: &str = concat!(
        "untrusted comment: signature from tauri secret key\n",
        "RURpxfWUlYS4aHpFCPUYO5W2oX0MD1AKMpAWmnEEy/lRuS6anR6ykdjGWWdqjtJqWrLuUnEEcxuDLrXmn6vGy7sGoKvY9D2hQAk=\n",
        "trusted comment: timestamp:1797065009\tfile:opensui-desktop-v2.0.0-x86_64-unknown-linux-gnu.AppImage\tversion:2.0.0\n",
        "EtFcSCjKvKf5gNXepja0ZkCoxJ/JygpfcLzwN44DsdvMc/LWaGBbwSx7f0UWa29DtLyx5COnBFbhAKn6PQ7UBw==\n",
    );
    const URL: &str = "https://github.com/nexus-tech-th/opensui/releases/download/v2.0.0/opensui-desktop-v2.0.0-x86_64-unknown-linux-gnu.AppImage";

    fn fixture() -> (
        tauri::App<tauri::test::MockRuntime>,
        Package,
        serde_json::Value,
    ) {
        let mut ctx = tauri::test::mock_context(tauri::test::noop_assets());
        configure(&mut ctx, &STANDARD.encode(KEY));
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_updater::Builder::new().build())
            .build(ctx)
            .unwrap();
        let package = Package::select("linux-x86_64", BundleType::AppImage).unwrap();
        let feed = json!({"version": "2.0.0", "platforms": {
            "linux-x86_64-appimage": {"url": URL, "signature": STANDARD.encode(SIGNATURE)}
        }});
        (app, package, feed)
    }

    #[test]
    fn tauri_checks_real_package_version_and_signature_offline() {
        let (app, package, mut feed) = fixture();
        let update = package
            .resolve(app.handle(), feed.clone())
            .unwrap()
            .unwrap();
        update.verify(PAYLOAD).unwrap();
        assert!(update.verify(b"tampered").is_err());
        for version in ["0.0.1", "0.1.0"] {
            feed["version"] = json!(version);
            assert!(package
                .resolve(app.handle(), feed.clone())
                .unwrap()
                .is_none());
        }
        for version in ["2.0.0+build", "3.0.0-rc.1", "2.0.0/other"] {
            feed["version"] = json!(version);
            assert!(package.resolve(app.handle(), feed.clone()).is_err());
        }
        // Replaying signed bytes under an inflated version, even after
        // rewriting the filename and trusted comment, must fail.
        feed["version"] = json!("3.0.0");
        let item = &mut feed["platforms"][package.target];
        item["url"] = json!(URL.replace("2.0.0", "3.0.0"));
        assert!(package.resolve(app.handle(), feed.clone()).is_err());
        feed["platforms"][package.target]["signature"] =
            json!(STANDARD.encode(SIGNATURE.replace("2.0.0", "3.0.0")));
        let forged = package.resolve(app.handle(), feed).unwrap().unwrap();
        assert!(forged.verify(PAYLOAD).is_err());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn tauri_installs_only_the_signed_bytes_into_a_temporary_appimage() {
        use std::os::unix::fs::PermissionsExt;

        let (app, package, feed) = fixture();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.AppImage");
        std::fs::write(&path, b"old contents").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o750)).unwrap();
        let update = app
            .updater_builder()
            .target(package.target)
            .executable_path(&path)
            .build()
            .unwrap()
            .restore_update(feed)
            .unwrap()
            .unwrap();
        let mut corrupt = PAYLOAD.to_vec();
        corrupt[10] ^= 1;
        assert!(update.install(corrupt).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"old contents");
        update.install(PAYLOAD).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), PAYLOAD);
        let permissions = std::fs::metadata(&path).unwrap().permissions();
        assert_eq!(permissions.mode() & 0o777, 0o750);
    }

    #[test]
    fn rejects_untrusted_targets_unsigned_feeds_and_redirects() {
        let (app, package, feed) = fixture();
        for url in [
            URL.replace("https:", "http:"),
            URL.replace("github.com", "other.example"),
            URL.replace("nexus-tech-th", "other"),
            URL.replace(".AppImage", ".deb"),
            format!("{URL}?override"),
            format!("{URL}#fragment"),
        ] {
            let mut bad = feed.clone();
            bad["platforms"][package.target]["url"] = json!(url);
            assert!(package.resolve(app.handle(), bad).is_err());
        }
        for sig in ["", "garbage", &STANDARD.encode("unsigned")] {
            let mut bad = feed.clone();
            bad["platforms"][package.target]["signature"] = json!(sig);
            assert!(package.resolve(app.handle(), bad).is_err());
        }
        let mut hybrid = feed.clone();
        hybrid["url"] = json!(URL);
        hybrid["signature"] = json!(STANDARD.encode(SIGNATURE));
        assert!(package.resolve(app.handle(), hybrid).is_err());
        assert!(Package::select("linux-x86_64", BundleType::Deb)
            .unwrap()
            .resolve(app.handle(), feed)
            .is_err());
        assert!(Package::select("linux-aarch64", BundleType::AppImage).is_none());
        assert!(Package::select("windows-x86_64", BundleType::Msi).is_none());
        assert!(allowed_redirect(&URL.parse().unwrap()));
        assert!(allowed_redirect(
            &"https://release-assets.githubusercontent.com/f?sig=a"
                .parse()
                .unwrap()
        ));
        for url in [
            "http://release-assets.githubusercontent.com/a",
            "https://github.com/a",
            "https://user@release-assets.githubusercontent.com/a",
            "https://release-assets.githubusercontent.com:8080/a",
            "https://release-assets.githubusercontent.com.evil.invalid/a",
            "http://localhost/",
        ] {
            assert!(!allowed_redirect(&url.parse().unwrap()));
        }
    }

    #[test]
    fn rejects_disabled_stale_or_out_of_order_requests_and_arbitrary_options() {
        let disabled = Session::new(None);
        let check = || Request::Check {};
        assert_eq!(disabled.lock().status.phase, Phase::Disabled);
        assert!(disabled.lock().begin(check()).is_err());
        for request in [
            json!({"action":"check", "endpoints":["https://other.invalid"]}),
            json!({"action":"install", "version":"2.0.0", "pubkey":"other"}),
            json!({"action":"restart"}),
            json!({"action":"download_and_install"}),
        ] {
            assert!(serde_json::from_value::<Request>(request).is_err());
        }
        let (app, package, feed) = fixture();
        let session = Session::new(Some(package));
        let mut s = session.lock();
        let version = || "2.0.0".to_string();
        let download = || Request::Download { version: version() };
        let install = || Request::Install { version: version() };
        let restart = || Request::Restart { version: version() };
        assert!(s.begin(download()).is_err());
        assert!(s.begin(install()).is_err());
        assert!(s.begin(restart()).is_err());
        assert!(matches!(s.begin(check()), Ok(Some(Operation::Check(_)))));
        assert!(s.begin(check()).is_err());
        assert_eq!(s.fail(Problem::Network).phase, Phase::Idle);
        s.begin(check()).unwrap();
        assert_eq!(s.checked(None).phase, Phase::Current);
        s.begin(check()).unwrap();
        s.checked(package.resolve(app.handle(), feed.clone()).unwrap());
        assert!(s
            .begin(Request::Download {
                version: "3.0.0".into()
            })
            .is_err());
        assert!(s.begin(install()).is_err());
        s.begin(Request::Dismiss { version: version() }).unwrap();
        assert!(s.candidate.is_none());
        s.begin(check()).unwrap();
        s.checked(package.resolve(app.handle(), feed).unwrap());
        s.begin(download()).unwrap();
        assert!(s.begin(download()).is_err());
        s.set(Phase::Verifying, None);
        assert_eq!(s.fail(Problem::Signature).phase, Phase::Available);
        assert!(s.begin(install()).is_err());
        s.begin(download()).unwrap();
        let snapshot = s.verified(b"test".to_vec());
        let wire = serde_json::to_string(&snapshot).unwrap();
        assert!(!wire.contains("test") && !wire.contains("https:") && !wire.contains("signature"));
        s.ssh_jobs = 1;
        assert!(s.begin(install()).unwrap().is_none());
        assert_eq!(s.status.problem, Some(Problem::Ssh));
        s.ssh_jobs = 0;
        s.begin(install()).unwrap();
        assert!(s.begin(restart()).is_err());
        assert_eq!(s.fail(Problem::Active).phase, Phase::Ready);
        s.begin(install()).unwrap();
        assert!(s.begin(install()).is_err());
        s.installed();
        assert!(s.bytes.is_none() && s.candidate.is_none());
        assert!(s.begin(check()).is_err());
        s.begin(restart()).unwrap();
        assert_eq!(s.fail(Problem::Daemon).phase, Phase::Installed);
        s.begin(restart()).unwrap();
        assert!(s.begin(restart()).is_err());
    }
}
