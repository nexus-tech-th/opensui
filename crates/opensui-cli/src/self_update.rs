use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::io::{Cursor, Read, Write};
use std::path::{Component, Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use opensui_acp::acp_registry::compare_versions;
use rand::Rng;
use sha2::{Digest, Sha256};

use crate::env_detect::target_triple_for;

pub const DEFAULT_RELEASE_REPOSITORY: &str = "nexus-tech-th/opensui";
pub const MAX_ARCHIVE_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_BINARY_BYTES: usize = 256 * 1024 * 1024;
pub const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
pub const MAX_METADATA_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_ARCHIVE_ENTRIES: usize = 4_096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfUpdateOptions {
    pub current_version: String,
    pub target_version: Option<String>,
    pub repository: String,
    pub release_base_url: Option<String>,
    pub target_executable: PathBuf,
    pub check_only: bool,
}

impl SelfUpdateOptions {
    pub fn for_current_executable(
        target_version: Option<String>,
        repository: String,
        check_only: bool,
    ) -> Result<Self> {
        Ok(Self {
            current_version: env!("CARGO_PKG_VERSION").to_string(),
            target_version,
            repository,
            release_base_url: std::env::var("OPENSUI_RELEASE_BASE_URL")
                .ok()
                .filter(|value| !value.trim().is_empty()),
            target_executable: std::env::current_exe()
                .context("locate current opensui executable")?,
            check_only,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateCheck {
    pub current_version: String,
    pub target_version: String,
    pub update_available: bool,
    pub target_triple: String,
    pub archive_name: String,
    pub archive_url: String,
    pub checksum_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateOutcome {
    pub check: UpdateCheck,
    pub checked_only: bool,
    pub updated: bool,
    pub installed_bytes: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveKind {
    TarGz,
    Zip,
}

pub async fn check_for_update(options: &SelfUpdateOptions) -> Result<UpdateCheck> {
    let client = release_client()?;
    check_for_update_with_client(&client, options).await
}

pub async fn perform_self_update(options: &SelfUpdateOptions) -> Result<UpdateOutcome> {
    validate_update_options(options)?;
    if !options.check_only {
        if let Some(notice) = package_manager_install_notice(&options.target_executable) {
            bail!(notice);
        }
    }
    let client = release_client()?;
    let check = check_for_update_with_client(&client, options).await?;
    if options.check_only {
        return Ok(UpdateOutcome {
            check,
            checked_only: true,
            updated: false,
            installed_bytes: 0,
        });
    }
    if !check.update_available {
        return Ok(UpdateOutcome {
            check,
            checked_only: false,
            updated: false,
            installed_bytes: 0,
        });
    }

    let checksum_bytes = download_capped(&client, &check.checksum_url, MAX_MANIFEST_BYTES).await?;
    let checksum_text =
        String::from_utf8(checksum_bytes).context("SHA256SUMS.txt is not valid UTF-8")?;
    let manifest = parse_sha256_manifest(&checksum_text)?;
    let expected = manifest
        .get(&check.archive_name)
        .ok_or_else(|| {
            anyhow!(
                "SHA256SUMS.txt does not contain an entry for {}",
                check.archive_name
            )
        })?
        .clone();
    let archive_bytes = download_capped(&client, &check.archive_url, MAX_ARCHIVE_BYTES).await?;
    let actual = sha256_hex(&archive_bytes);
    if !constant_time_hex_eq(actual.as_bytes(), expected.as_bytes()) {
        bail!(
            "archive sha256 mismatch for {}: expected {expected}, got {actual}",
            check.archive_name
        );
    }
    let kind = archive_kind_for_triple(&check.target_triple);
    let binary = extract_release_binary(&archive_bytes, kind, expected_binary_name(kind))?;
    install_binary_atomically(&options.target_executable, &binary)?;
    Ok(UpdateOutcome {
        check,
        checked_only: false,
        updated: true,
        installed_bytes: binary.len(),
    })
}

async fn check_for_update_with_client(
    client: &reqwest::Client,
    options: &SelfUpdateOptions,
) -> Result<UpdateCheck> {
    validate_update_options(options)?;
    let target_version = resolve_target_version(client, options).await?;
    let target_triple = target_triple_for(std::env::consts::OS, std::env::consts::ARCH);
    if target_triple == "unknown" {
        bail!(
            "unsupported self-update target {}-{}; supported targets are Linux/macOS/Windows release triples",
            std::env::consts::OS,
            std::env::consts::ARCH
        );
    }
    let archive_name = archive_file_name(&target_version, target_triple);
    let base = release_download_base(&options.repository, options.release_base_url.as_deref())?;
    let archive_url = release_file_url(&base, &target_version, &archive_name)?;
    let checksum_url = release_file_url(&base, &target_version, "SHA256SUMS.txt")?;
    let ordering = compare_versions(
        semver_without_build_metadata(&target_version),
        semver_without_build_metadata(&options.current_version),
    );
    let update_available = if options.target_version.is_some() {
        ordering != Ordering::Equal
    } else {
        ordering == Ordering::Greater
    };
    Ok(UpdateCheck {
        current_version: options.current_version.clone(),
        target_version,
        update_available,
        target_triple: target_triple.to_string(),
        archive_name,
        archive_url,
        checksum_url,
    })
}

fn semver_without_build_metadata(version: &str) -> &str {
    version
        .trim_start_matches('v')
        .split_once('+')
        .map(|(version, _)| version)
        .unwrap_or_else(|| version.trim_start_matches('v'))
}

fn validate_update_options(options: &SelfUpdateOptions) -> Result<()> {
    validate_repository(&options.repository)?;
    if let Some(version) = &options.target_version {
        validate_release_tag(version)?;
    }
    if let Some(base) = &options.release_base_url {
        validate_release_base_url(base)?;
    }
    if options.current_version.trim().is_empty() {
        bail!("current version must not be empty");
    }
    Ok(())
}

async fn resolve_target_version(
    client: &reqwest::Client,
    options: &SelfUpdateOptions,
) -> Result<String> {
    if let Some(version) = &options.target_version {
        validate_release_tag(version)?;
        return Ok(version.clone());
    }
    if let Some(base) = &options.release_base_url {
        let base = validate_release_base_url(base)?;
        let candidates = [format!("{base}/latest.json"), format!("{base}/latest")];
        let mut errors = Vec::new();
        for url in candidates {
            match download_capped(client, &url, MAX_METADATA_BYTES).await {
                Ok(bytes) => match parse_release_tag_metadata(&bytes) {
                    Ok(tag) => return Ok(tag),
                    Err(err) => errors.push(format!("{url}: {err}")),
                },
                Err(err) => errors.push(format!("{url}: {err}")),
            }
        }
        bail!(
            "could not resolve latest release metadata: {}",
            errors.join("; ")
        );
    }
    let url = format!(
        "https://api.github.com/repos/{}/releases/latest",
        options.repository
    );
    let bytes = download_capped(client, &url, MAX_METADATA_BYTES).await?;
    parse_release_tag_metadata(&bytes)
}

fn parse_release_tag_metadata(bytes: &[u8]) -> Result<String> {
    let text = String::from_utf8(bytes.to_vec()).context("release metadata is not UTF-8")?;
    let candidate = if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
        value
            .get("tag_name")
            .or_else(|| value.get("tag"))
            .or_else(|| value.get("version"))
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .ok_or_else(|| anyhow!("release metadata JSON does not contain tag_name"))?
    } else {
        text.trim().to_string()
    };
    validate_release_tag(&candidate)?;
    Ok(candidate)
}

pub fn archive_file_name(tag: &str, target_triple: &str) -> String {
    let extension = if target_triple.contains("windows") {
        "zip"
    } else {
        "tar.gz"
    };
    format!("opensui-{tag}-{target_triple}.{extension}")
}

pub fn archive_kind_for_triple(target_triple: &str) -> ArchiveKind {
    if target_triple.contains("windows") {
        ArchiveKind::Zip
    } else {
        ArchiveKind::TarGz
    }
}

pub fn expected_binary_name(kind: ArchiveKind) -> &'static str {
    match kind {
        ArchiveKind::TarGz => "opensui",
        ArchiveKind::Zip => "opensui.exe",
    }
}

fn release_download_base(repository: &str, override_base: Option<&str>) -> Result<String> {
    validate_repository(repository)?;
    if let Some(base) = override_base {
        let base = validate_release_base_url(base)?;
        if base.ends_with("/releases") {
            Ok(format!("{base}/download"))
        } else {
            Ok(base)
        }
    } else {
        Ok(format!("https://github.com/{repository}/releases/download"))
    }
}

fn release_file_url(base: &str, tag: &str, filename: &str) -> Result<String> {
    validate_release_tag(tag)?;
    let url = if base.contains("{tag}") || base.contains("{version}") || base.contains("{file}") {
        base.replace("{tag}", tag)
            .replace("{version}", tag.trim_start_matches('v'))
            .replace("{file}", filename)
    } else if base.ends_with(&format!("/{tag}")) {
        format!("{base}/{filename}")
    } else {
        format!("{base}/{tag}/{filename}")
    };
    validate_download_url(&url)?;
    Ok(url)
}

fn validate_repository(repository: &str) -> Result<()> {
    let parts = repository.split('/').collect::<Vec<_>>();
    if parts.len() != 2
        || parts.iter().any(|part| {
            part.is_empty()
                || !part
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
        })
    {
        bail!("repository must use the owner/name form");
    }
    Ok(())
}

fn validate_release_tag(tag: &str) -> Result<()> {
    let valid = regex::Regex::new(
        r"^v(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$",
    )
    .expect("release tag regex")
    .is_match(tag);
    if !valid {
        bail!("release version must use the v<semver> tag format");
    }
    Ok(())
}

fn validate_release_base_url(value: &str) -> Result<String> {
    if value.trim() != value || value.is_empty() {
        bail!("release base URL must not be empty or padded with whitespace");
    }
    if value
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace() || ch == '"' || ch == '\'')
    {
        bail!("release base URL must not contain whitespace, control characters, or quotes");
    }
    let parsed = reqwest::Url::parse(value).context("release base URL is not a valid URL")?;
    validate_url_security(&parsed)?;
    Ok(value.trim_end_matches('/').to_string())
}

fn validate_download_url(value: &str) -> Result<()> {
    let parsed = reqwest::Url::parse(value).context("release download URL is invalid")?;
    validate_url_security(&parsed)
}

fn validate_url_security(url: &reqwest::Url) -> Result<()> {
    match url.scheme() {
        "https" => Ok(()),
        "http" if url.host_str().is_some_and(is_loopback_host) => Ok(()),
        _ => bail!(
            "release downloads require HTTPS except on loopback test servers (got {})",
            url.scheme()
        ),
    }
}

fn is_loopback_host(host: &str) -> bool {
    host == "localhost"
        || host == "::1"
        || host == "[::1]"
        || host
            .parse::<std::net::Ipv4Addr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false)
}

fn release_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(concat!("opensui-self-update/", env!("CARGO_PKG_VERSION")))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if match attempt.url().scheme() {
                "https" => true,
                "http" => attempt.url().host_str().is_some_and(is_loopback_host),
                _ => false,
            } {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .context("build release HTTP client")
}

async fn download_capped(client: &reqwest::Client, url: &str, max_bytes: usize) -> Result<Vec<u8>> {
    validate_download_url(url)?;
    let response = client
        .get(url)
        .send()
        .await
        .with_context(|| format!("download {url}"))?;
    validate_url_security(response.url())?;
    if !response.status().is_success() {
        bail!("download {url} returned HTTP {}", response.status());
    }
    if response
        .content_length()
        .is_some_and(|length| length as usize > max_bytes)
    {
        bail!("download {url} exceeds the {max_bytes} byte cap");
    }
    let mut response = response;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if bytes.len().saturating_add(chunk.len()) > max_bytes {
            bail!("download {url} exceeds the {max_bytes} byte cap");
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

pub fn parse_sha256_manifest(text: &str) -> Result<BTreeMap<String, String>> {
    let mut entries = BTreeMap::new();
    for (line_index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let fields = line.split_whitespace().collect::<Vec<_>>();
        if fields.len() != 2 || !is_lower_hex_sha256(fields[0]) {
            bail!(
                "SHA256SUMS.txt line {} is malformed; expected '<64-hex-lowercase>  <filename>'",
                line_index + 1
            );
        }
        if fields[1].contains('/')
            || fields[1].contains('\\')
            || fields[1].starts_with('.')
            || fields[1].is_empty()
        {
            bail!(
                "SHA256SUMS.txt line {} has an unsafe filename",
                line_index + 1
            );
        }
        if entries
            .insert(fields[1].to_string(), fields[0].to_string())
            .is_some()
        {
            bail!(
                "SHA256SUMS.txt contains a duplicate entry for {}",
                fields[1]
            );
        }
    }
    if entries.is_empty() {
        bail!("SHA256SUMS.txt does not contain any checksum entries");
    }
    Ok(entries)
}

fn is_lower_hex_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn constant_time_hex_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != 64 || right.len() != 64 {
        return false;
    }
    left.iter()
        .zip(right.iter())
        .fold(0u8, |acc, (a, b)| acc | (a ^ b))
        == 0
}

pub fn extract_release_binary(
    archive: &[u8],
    kind: ArchiveKind,
    expected_name: &str,
) -> Result<Vec<u8>> {
    match kind {
        ArchiveKind::TarGz => extract_tar_gz_binary(archive, expected_name),
        ArchiveKind::Zip => extract_zip_binary(archive, expected_name),
    }
}

fn extract_tar_gz_binary(archive: &[u8], expected_name: &str) -> Result<Vec<u8>> {
    let decoder = flate2::read::GzDecoder::new(Cursor::new(archive));
    let mut archive = tar::Archive::new(decoder);
    let entries = archive
        .entries()
        .context("invalid tar.gz release archive")?;
    let mut count = 0usize;
    let mut total_size = 0u64;
    let mut found: Option<Vec<u8>> = None;
    for entry in entries {
        let mut entry = entry.context("invalid tar entry in release archive")?;
        count += 1;
        if count > MAX_ARCHIVE_ENTRIES {
            bail!("release archive contains too many entries");
        }
        let entry_type = entry.header().entry_type();
        if entry_type.is_symlink() || entry_type.is_hard_link() {
            bail!("release archive links are rejected fail-closed");
        }
        let raw_path = entry
            .path()
            .context("invalid tar entry path")?
            .to_string_lossy()
            .to_string();
        if entry_type.is_dir() {
            if !is_root_archive_dir(&raw_path) {
                safe_archive_path(&raw_path)?;
            }
            continue;
        }
        let relative = safe_archive_path(&raw_path)?;
        if !(entry_type.is_file() || entry_type.is_contiguous()) {
            bail!("release archive contains a non-regular file entry");
        }
        let size = entry.header().size().unwrap_or(0);
        total_size = total_size.saturating_add(size);
        if total_size as usize > MAX_BINARY_BYTES {
            bail!("release archive expands beyond the size cap");
        }
        if relative != Path::new(expected_name) {
            continue;
        }
        if found.is_some() {
            bail!("release archive contains duplicate opensui binaries");
        }
        if size as usize > MAX_BINARY_BYTES {
            bail!("opensui binary exceeds the {MAX_BINARY_BYTES} byte cap");
        }
        found = Some(read_entry_capped(&mut entry, MAX_BINARY_BYTES)?);
    }
    found.ok_or_else(|| anyhow!("release archive does not contain top-level {expected_name}"))
}

fn extract_zip_binary(archive: &[u8], expected_name: &str) -> Result<Vec<u8>> {
    let mut archive = zip::ZipArchive::new(Cursor::new(archive))
        .map_err(|err| anyhow!("invalid zip release archive: {err}"))?;
    if archive.len() > MAX_ARCHIVE_ENTRIES {
        bail!("release archive contains too many entries");
    }
    let mut total_size = 0u64;
    let mut found: Option<Vec<u8>> = None;
    for index in 0..archive.len() {
        let mut file = archive
            .by_index(index)
            .map_err(|err| anyhow!("invalid zip entry in release archive: {err}"))?;
        if file.is_symlink() {
            bail!("release archive symlinks are rejected fail-closed");
        }
        if file.is_dir() {
            if !is_root_archive_dir(file.name()) {
                safe_archive_path(file.name())?;
            }
            continue;
        }
        let relative = safe_archive_path(file.name())?;
        total_size = total_size.saturating_add(file.size());
        if total_size as usize > MAX_BINARY_BYTES {
            bail!("release archive expands beyond the size cap");
        }
        if relative != Path::new(expected_name) {
            continue;
        }
        if found.is_some() {
            bail!("release archive contains duplicate opensui binaries");
        }
        if file.size() as usize > MAX_BINARY_BYTES {
            bail!("opensui binary exceeds the {MAX_BINARY_BYTES} byte cap");
        }
        found = Some(read_entry_capped(&mut file, MAX_BINARY_BYTES)?);
    }
    found.ok_or_else(|| anyhow!("release archive does not contain top-level {expected_name}"))
}

fn read_entry_capped<R: Read>(reader: &mut R, max_bytes: usize) -> Result<Vec<u8>> {
    let mut limited = reader.take((max_bytes as u64).saturating_add(1));
    let mut bytes = Vec::new();
    limited
        .read_to_end(&mut bytes)
        .context("read release binary from archive")?;
    if bytes.len() > max_bytes {
        bail!("opensui binary exceeds the {max_bytes} byte cap");
    }
    Ok(bytes)
}

fn is_root_archive_dir(raw: &str) -> bool {
    matches!(raw.trim_matches('/'), "" | ".")
}

fn safe_archive_path(raw: &str) -> Result<PathBuf> {
    if raw.is_empty() || raw.len() > 1024 || raw.contains('\0') || raw.contains('\\') {
        bail!("unsafe archive path '{raw}'");
    }
    if raw.starts_with('/') {
        bail!("absolute archive path '{raw}'");
    }
    let mut out = PathBuf::new();
    for part in raw.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            bail!("path traversal archive entry '{raw}'");
        }
        if part.len() >= 2 && part.as_bytes()[1] == b':' {
            bail!("drive-qualified archive entry '{raw}'");
        }
        out.push(part);
    }
    if out.as_os_str().is_empty() {
        bail!("archive entry does not name a file");
    }
    if out.components().any(|component| {
        matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        bail!("unsafe normalized archive path '{raw}'");
    }
    Ok(out)
}

pub fn package_manager_install_notice(path: &Path) -> Option<String> {
    let components = path
        .components()
        .map(|component| component.as_os_str().to_string_lossy().to_ascii_lowercase())
        .collect::<Vec<_>>();
    let normalized = path
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    if components.iter().any(|component| component == "cellar")
        || components.iter().any(|component| component == "homebrew")
        || normalized.contains("/cellar/")
        || normalized.contains("/homebrew/")
    {
        return Some(format!(
            "this OpenSUI binary appears to be managed by Homebrew ({}); use `brew upgrade opensui` instead of `opensui update`",
            path.display()
        ));
    }
    if components
        .windows(2)
        .any(|pair| pair == ["node_modules", "@opensui"])
        || normalized.contains("/node_modules/@opensui/")
    {
        return Some(format!(
            "this OpenSUI binary appears to be managed by npm ({}); use `npm i -g @opensui/cli@latest` instead of `opensui update`",
            path.display()
        ));
    }
    None
}

pub fn install_binary_atomically(target: &Path, bytes: &[u8]) -> Result<()> {
    if bytes.is_empty() {
        bail!("refusing to install an empty opensui binary");
    }
    if bytes.len() > MAX_BINARY_BYTES {
        bail!("opensui binary exceeds the {MAX_BINARY_BYTES} byte cap");
    }
    let parent = target
        .parent()
        .ok_or_else(|| anyhow!("target executable path has no parent directory"))?;
    if !parent.is_dir() {
        bail!(
            "target executable directory {} does not exist",
            parent.display()
        );
    }
    let file_name = target
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| anyhow!("target executable filename is invalid"))?;
    #[cfg(windows)]
    cleanup_rename_aside_backup(target);
    let random: u64 = rand::thread_rng().gen();
    let temp = parent.join(format!(
        ".{file_name}.opensui-update-{}-{random:016x}.tmp",
        std::process::id()
    ));
    let write_result = (|| -> Result<()> {
        {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)
                .with_context(|| format!("create temporary executable {}", temp.display()))?;
            file.write_all(bytes)
                .with_context(|| format!("write temporary executable {}", temp.display()))?;
            file.sync_all()
                .with_context(|| format!("sync temporary executable {}", temp.display()))?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o755))
                .with_context(|| format!("mark {} executable", temp.display()))?;
        }
        replace_staged_binary(&temp, target)?;
        #[cfg(unix)]
        if let Ok(dir) = std::fs::File::open(parent) {
            let _ = dir.sync_all();
        }
        Ok(())
    })();
    if write_result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    write_result
}

#[cfg(not(windows))]
fn replace_staged_binary(staged: &Path, target: &Path) -> Result<()> {
    std::fs::rename(staged, target).with_context(|| {
        format!(
            "atomically replace {} with the verified update",
            target.display()
        )
    })
}

#[cfg(windows)]
fn replace_staged_binary(staged: &Path, target: &Path) -> Result<()> {
    replace_binary_with_rename_aside(staged, target)
}

#[cfg(any(windows, test))]
fn rename_aside_backup_path(target: &Path) -> Result<PathBuf> {
    let parent = target
        .parent()
        .ok_or_else(|| anyhow!("target executable path has no parent directory"))?;
    let mut backup_name = target
        .file_name()
        .ok_or_else(|| anyhow!("target executable filename is invalid"))?
        .to_os_string();
    backup_name.push(".old");
    Ok(parent.join(backup_name))
}

#[cfg(any(windows, test))]
fn cleanup_rename_aside_backup(target: &Path) {
    if let Ok(backup) = rename_aside_backup_path(target) {
        let _ = std::fs::remove_file(backup);
    }
}

#[cfg(any(windows, test))]
fn replace_binary_with_rename_aside(staged: &Path, target: &Path) -> Result<()> {
    let backup = rename_aside_backup_path(target)?;
    if backup.exists() {
        let _ = std::fs::remove_file(&backup);
    }
    let had_target = target.exists();
    if had_target {
        std::fs::rename(target, &backup).with_context(|| {
            format!(
                "rename existing executable {} aside to {}",
                target.display(),
                backup.display()
            )
        })?;
    }
    if let Err(move_err) = std::fs::rename(staged, target) {
        if had_target {
            if let Err(rollback_err) = std::fs::rename(&backup, target) {
                bail!(
                    "move verified update into {} failed ({move_err}); rollback from {} also failed ({rollback_err})",
                    target.display(),
                    backup.display()
                );
            }
        }
        return Err(move_err)
            .with_context(|| format!("move verified update into {}", target.display()));
    }
    Ok(())
}

pub fn binary_inside_cargo_target(path: &Path) -> bool {
    path.components()
        .any(|component| component.as_os_str() == "target")
}

pub fn remove_installed_binary(target: &Path, force: bool) -> Result<bool> {
    if !target.exists() {
        return Ok(false);
    }
    if binary_inside_cargo_target(target) && !force {
        bail!(
            "refusing to remove a cargo target/ build binary at {}; pass --force only if you really intend to delete this development executable",
            target.display()
        );
    }
    let parent = target
        .parent()
        .ok_or_else(|| anyhow!("binary path has no parent directory"))?;
    if !force && !parent_writable(parent)? {
        bail!(
            "binary directory {} is not writable; uninstall manually or pass --force to attempt removal anyway",
            parent.display()
        );
    }
    #[cfg(windows)]
    {
        remove_binary_with_windows_delete_helper(target)
    }
    #[cfg(not(windows))]
    {
        match std::fs::remove_file(target) {
            Ok(()) => Ok(true),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(err).with_context(|| {
                format!(
                    "remove current opensui binary {}; the running OS may prevent deleting a live executable",
                    target.display()
                )
            }),
        }
    }
}

#[cfg(any(windows, test))]
fn windows_delete_temp_path(target: &Path) -> Result<PathBuf> {
    let parent = target
        .parent()
        .ok_or_else(|| anyhow!("binary path has no parent directory"))?;
    let file_name = target
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| anyhow!("binary filename is invalid UTF-8"))?;
    let random: u64 = rand::thread_rng().gen();
    let candidate = parent.join(format!(
        ".{file_name}.opensui-delete-{}-{random:016x}.old",
        std::process::id()
    ));
    validate_windows_delete_helper_path(&candidate)?;
    Ok(candidate)
}

#[cfg(any(windows, test))]
fn validate_windows_delete_helper_path(path: &Path) -> Result<()> {
    let value = path
        .to_str()
        .ok_or_else(|| anyhow!("Windows delete-helper path must be valid UTF-8"))?;
    if value.is_empty()
        || value.chars().any(|ch| {
            ch.is_control() || matches!(ch, '"' | '&' | '<' | '>' | '|' | '%' | '!' | '^')
        })
    {
        bail!("Windows delete-helper path must not contain quotes or cmd.exe metacharacters");
    }
    Ok(())
}

#[cfg(any(windows, test))]
fn windows_delete_helper_command(renamed: &Path) -> Result<String> {
    validate_windows_delete_helper_path(renamed)?;
    let path = renamed
        .to_str()
        .ok_or_else(|| anyhow!("Windows delete-helper path must be valid UTF-8"))?;
    Ok(format!("ping 127.0.0.1 -n 2 >NUL & del /F /Q \"{path}\""))
}

#[cfg(any(windows, test))]
fn format_windows_delete_helper_raw_arg(helper_command: &str) -> Result<String> {
    if helper_command.contains(['\0', '\r', '\n']) {
        bail!("Windows delete-helper command must not contain NUL, CR, or LF characters");
    }
    Ok(format!("\"{helper_command}\""))
}

#[cfg(windows)]
fn remove_binary_with_windows_delete_helper(target: &Path) -> Result<bool> {
    let renamed = windows_delete_temp_path(target)?;
    let helper_command = windows_delete_helper_command(&renamed)?;
    let raw_helper_arg = format_windows_delete_helper_raw_arg(&helper_command)?;
    std::fs::rename(target, &renamed).with_context(|| {
        format!(
            "rename running Windows executable {} aside to {}",
            target.display(),
            renamed.display()
        )
    })?;
    let spawn_result = {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("cmd.exe")
            .arg("/D")
            .arg("/S")
            .arg("/C")
            .raw_arg(raw_helper_arg)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(0x00000008 | 0x08000000)
            .spawn()
    };
    if let Err(err) = spawn_result {
        let _ = std::fs::rename(&renamed, target);
        return Err(err)
            .with_context(|| format!("spawn delayed delete helper for {}", renamed.display()));
    }
    Ok(true)
}

fn parent_writable(parent: &Path) -> Result<bool> {
    let random: u64 = rand::thread_rng().gen();
    let probe = parent.join(format!(
        ".opensui-uninstall-write-probe-{}-{random:016x}",
        std::process::id()
    ));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            Ok(true)
        }
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => Ok(false),
        Err(err) => Err(err).with_context(|| {
            format!(
                "probe write access in binary directory {}",
                parent.display()
            )
        }),
    }
}

pub fn purge_data_dir(data_dir: &Path) -> Result<bool> {
    if !data_dir.exists() {
        return Ok(false);
    }
    let metadata = std::fs::symlink_metadata(data_dir)
        .with_context(|| format!("inspect data directory {}", data_dir.display()))?;
    if metadata.file_type().is_symlink() {
        bail!(
            "refusing to purge symlinked data directory {}",
            data_dir.display()
        );
    }
    let canonical = std::fs::canonicalize(data_dir)
        .with_context(|| format!("canonicalize data directory {}", data_dir.display()))?;
    let prohibited = [
        PathBuf::from("/"),
        PathBuf::from("/home"),
        PathBuf::from("/Users"),
        PathBuf::from("/etc"),
        PathBuf::from("/usr"),
        PathBuf::from("/var"),
        PathBuf::from("/bin"),
        PathBuf::from("/sbin"),
        PathBuf::from("/opt"),
    ];
    if prohibited.contains(&canonical) {
        bail!(
            "refusing to purge unsafe data directory {}",
            canonical.display()
        );
    }
    // Windows has no HOME in native sessions; the user's profile lives in
    // USERPROFILE (with HOMEDRIVE+HOMEPATH as the legacy fallback). The purge
    // guard must cover every spelling of the user's home on every platform.
    let home_vars: Vec<std::ffi::OsString> = ["HOME", "USERPROFILE"]
        .iter()
        .filter_map(std::env::var_os)
        .collect();
    let home_vars = if home_vars.is_empty() {
        match (std::env::var_os("HOMEDRIVE"), std::env::var_os("HOMEPATH")) {
            (Some(drive), Some(path)) => {
                let mut combined = drive;
                combined.push(path);
                vec![combined]
            }
            _ => Vec::new(),
        }
    } else {
        home_vars
    };
    for home in home_vars {
        if let Ok(home_canonical) = std::fs::canonicalize(&home) {
            if canonical == home_canonical {
                bail!("refusing to purge the user's home directory");
            }
        }
    }
    let ownership_markers = [
        "state.sqlite",
        "daemon.token",
        "vault.key",
        "connect-identity.json",
    ];
    if !ownership_markers
        .iter()
        .any(|marker| canonical.join(marker).is_file())
    {
        bail!(
            "refusing to purge {} because it does not contain an OpenSUI ownership marker",
            canonical.display()
        );
    }
    std::fs::remove_dir_all(&canonical)
        .with_context(|| format!("purge OpenSUI data directory {}", canonical.display()))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_asset_names_match_canonical_contract() {
        assert_eq!(
            archive_file_name("v0.1.0", "x86_64-unknown-linux-gnu"),
            "opensui-v0.1.0-x86_64-unknown-linux-gnu.tar.gz"
        );
        assert_eq!(
            archive_file_name("v0.1.0", "x86_64-pc-windows-msvc"),
            "opensui-v0.1.0-x86_64-pc-windows-msvc.zip"
        );
    }

    #[test]
    fn checksum_manifest_is_strict_and_lowercase() {
        let digest = "a".repeat(64);
        let parsed = parse_sha256_manifest(&format!(
            "{digest}  opensui-v0.1.0-x86_64-unknown-linux-gnu.tar.gz\n"
        ))
        .unwrap();
        assert_eq!(
            parsed.get("opensui-v0.1.0-x86_64-unknown-linux-gnu.tar.gz"),
            Some(&digest)
        );
        assert!(parse_sha256_manifest(&format!("{}  file.tar.gz\n", "A".repeat(64))).is_err());
        assert!(parse_sha256_manifest("not-a-checksum  file.tar.gz\n").is_err());
        assert!(parse_sha256_manifest(&format!("{digest}  ../file.tar.gz\n")).is_err());
    }

    #[test]
    fn release_base_url_requires_https_outside_loopback() {
        assert!(validate_release_base_url("https://mirror.example.com/releases").is_ok());
        assert!(validate_release_base_url("http://127.0.0.1:4310").is_ok());
        assert!(validate_release_base_url("http://localhost:4310").is_ok());
        assert!(validate_release_base_url("http://example.com").is_err());
        assert!(validate_release_base_url("file:///tmp/releases").is_err());
    }

    #[test]
    fn cargo_target_binary_is_detected() {
        assert!(binary_inside_cargo_target(Path::new(
            "/repo/target/debug/opensui"
        )));
        assert!(!binary_inside_cargo_target(Path::new(
            "/home/alice/.cargo/bin/opensui"
        )));
    }

    #[test]
    fn release_base_url_matches_installer_download_contract() {
        let releases = release_download_base(
            DEFAULT_RELEASE_REPOSITORY,
            Some("https://mirror.example.com/releases"),
        )
        .unwrap();
        assert_eq!(
            release_file_url(&releases, "v0.2.0", "opensui.tar.gz").unwrap(),
            "https://mirror.example.com/releases/download/v0.2.0/opensui.tar.gz"
        );
        let direct = release_download_base(
            DEFAULT_RELEASE_REPOSITORY,
            Some("https://mirror.example.com/releases/download"),
        )
        .unwrap();
        assert_eq!(
            release_file_url(&direct, "v0.2.0", "opensui.tar.gz").unwrap(),
            "https://mirror.example.com/releases/download/v0.2.0/opensui.tar.gz"
        );
        let loopback =
            release_download_base(DEFAULT_RELEASE_REPOSITORY, Some("http://127.0.0.1:4310"))
                .unwrap();
        assert_eq!(
            release_file_url(&loopback, "v0.2.0", "opensui.tar.gz").unwrap(),
            "http://127.0.0.1:4310/v0.2.0/opensui.tar.gz"
        );
    }

    #[test]
    fn semver_build_metadata_is_ignored_and_latest_never_downgrades() {
        assert_eq!(semver_without_build_metadata("v1.2.3+build.7"), "1.2.3");
        assert_eq!(
            semver_without_build_metadata("1.2.3-rc.1+dirty"),
            "1.2.3-rc.1"
        );
        assert_eq!(
            compare_versions(
                semver_without_build_metadata("v1.2.3+other"),
                semver_without_build_metadata("1.2.3+build")
            ),
            Ordering::Equal
        );
    }

    #[test]
    fn package_manager_owned_binaries_redirect_to_owner_update_command() {
        assert!(package_manager_install_notice(Path::new(
            "/opt/homebrew/Cellar/opensui/0.1.0/bin/opensui"
        ))
        .unwrap()
        .contains("brew upgrade opensui"));
        assert!(package_manager_install_notice(Path::new(
            "/usr/local/node_modules/@opensui/cli/bin/opensui"
        ))
        .unwrap()
        .contains("npm i -g @opensui/cli@latest"));
        assert!(package_manager_install_notice(Path::new(
            "C:\\Users\\alice\\node_modules\\@opensui\\cli\\opensui.exe"
        ))
        .is_some());
        assert!(
            package_manager_install_notice(Path::new("/home/alice/.local/bin/opensui")).is_none()
        );
    }

    #[test]
    fn purge_requires_an_opensui_ownership_marker() {
        let temp = tempfile::tempdir().unwrap();
        let unowned = temp.path().join("unowned");
        std::fs::create_dir_all(&unowned).unwrap();
        let err = purge_data_dir(&unowned).unwrap_err().to_string();
        assert!(err.contains("ownership marker"), "{err}");
        assert!(unowned.is_dir());

        std::fs::write(unowned.join("daemon.token"), "token").unwrap();
        assert!(purge_data_dir(&unowned).unwrap());
        assert!(!unowned.exists());
    }

    #[test]
    fn rename_aside_replacement_preserves_backup_and_rolls_back_failed_moves() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("opensui.exe");
        let staged = temp.path().join("staged.exe");
        std::fs::write(&target, b"old-binary").unwrap();
        std::fs::write(&staged, b"new-binary").unwrap();
        replace_binary_with_rename_aside(&staged, &target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new-binary");
        let backup = rename_aside_backup_path(&target).unwrap();
        assert_eq!(std::fs::read(&backup).unwrap(), b"old-binary");
        cleanup_rename_aside_backup(&target);
        assert!(!backup.exists());

        std::fs::write(&target, b"original-binary").unwrap();
        let missing_staged = temp.path().join("missing-staged.exe");
        let err = replace_binary_with_rename_aside(&missing_staged, &target).unwrap_err();
        assert!(err.to_string().contains("move verified update"), "{err}");
        assert_eq!(std::fs::read(&target).unwrap(), b"original-binary");
        assert!(!rename_aside_backup_path(&target).unwrap().exists());
    }

    #[test]
    fn windows_delete_helper_is_delayed_minimal_and_rejects_cmd_metacharacters() {
        let command = windows_delete_helper_command(Path::new("C:\\OpenSUI\\opensui.old")).unwrap();
        assert_eq!(
            command,
            "ping 127.0.0.1 -n 2 >NUL & del /F /Q \"C:\\OpenSUI\\opensui.old\""
        );
        let temp = tempfile::tempdir().unwrap();
        let renamed = windows_delete_temp_path(&temp.path().join("opensui.exe")).unwrap();
        assert!(renamed
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(".opensui.exe.opensui-delete-"));
        assert!(windows_delete_helper_command(&renamed).is_ok());
        assert!(windows_delete_helper_command(Path::new("C:\\evil%path%\\opensui.old")).is_err());
        assert!(windows_delete_helper_command(Path::new("C:\\evil&del\\opensui.old")).is_err());
        let raw = format_windows_delete_helper_raw_arg(&command).unwrap();
        assert!(raw.starts_with('"') && raw.ends_with('"'));
        assert!(format_windows_delete_helper_raw_arg("ping\necho evil").is_err());
        assert!(format_windows_delete_helper_raw_arg("ping\recho evil").is_err());
        assert!(format_windows_delete_helper_raw_arg("ping\0evil").is_err());
    }
}
