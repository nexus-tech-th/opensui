#[path = "../src/test_support.rs"]
mod test_support;

use std::collections::HashMap;
use std::io::{Cursor, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use flate2::write::GzEncoder;
use flate2::Compression;
use opensui_acp::{
    AcpCommandSpec, AcpProtocolClient, AcpRegistryAdapter, AcpRegistryManager, AcpRegistrySource,
    ProviderAdapter, ProviderRegistry, ProviderTurnRequest,
};
use opensui_protocol::{AccessPolicy, RuntimeInstructionsProfile, SandboxTier};
use serde_json::{json, Value};

#[derive(Clone)]
struct MockHttp {
    base_url: String,
    state: Arc<MockState>,
    shutdown: Arc<AtomicBool>,
}

struct MockState {
    registry_body: RwLock<String>,
    etag: RwLock<String>,
    routes: RwLock<HashMap<String, Vec<u8>>>,
    requests: Mutex<Vec<(String, Option<String>)>>,
    full_registry_responses: Mutex<usize>,
}

impl MockHttp {
    fn start(registry_body: String, etag: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(MockState {
            registry_body: RwLock::new(registry_body),
            etag: RwLock::new(etag.to_string()),
            routes: RwLock::new(HashMap::new()),
            requests: Mutex::new(Vec::new()),
            full_registry_responses: Mutex::new(0),
        });
        let shutdown = Arc::new(AtomicBool::new(false));
        let thread_state = Arc::clone(&state);
        let thread_shutdown = Arc::clone(&shutdown);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if thread_shutdown.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(mut stream) = stream else { continue };
                let state = Arc::clone(&thread_state);
                std::thread::spawn(move || handle_http_connection(&mut stream, &state));
            }
        });
        Self {
            base_url: format!("http://127.0.0.1:{port}"),
            state,
            shutdown,
        }
    }

    fn set_registry(&self, body: String, etag: &str) {
        *self.state.registry_body.write().unwrap() = body;
        *self.state.etag.write().unwrap() = etag.to_string();
    }

    fn add_route(&self, path: &str, bytes: Vec<u8>) {
        self.state
            .routes
            .write()
            .unwrap()
            .insert(path.to_string(), bytes);
    }

    fn requests(&self) -> Vec<(String, Option<String>)> {
        self.state.requests.lock().unwrap().clone()
    }

    fn full_registry_responses(&self) -> usize {
        *self.state.full_registry_responses.lock().unwrap()
    }

    fn stop(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let _ = std::net::TcpStream::connect(self.base_url.trim_start_matches("http://"));
    }
}

impl Drop for MockHttp {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let _ = std::net::TcpStream::connect(self.base_url.trim_start_matches("http://"));
    }
}

fn handle_http_connection(stream: &mut std::net::TcpStream, state: &MockState) {
    let mut request = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let Ok(read) = stream.read(&mut buf) else {
            return;
        };
        if read == 0 {
            return;
        }
        request.extend_from_slice(&buf[..read]);
        if request.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
        if request.len() > 64 * 1024 {
            return;
        }
    }
    let text = String::from_utf8_lossy(&request);
    let path = text
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("/")
        .split('?')
        .next()
        .unwrap_or("/")
        .to_string();
    let if_none_match = text.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        if name.eq_ignore_ascii_case("if-none-match") {
            Some(value.trim().to_string())
        } else {
            None
        }
    });
    state
        .requests
        .lock()
        .unwrap()
        .push((path.clone(), if_none_match.clone()));

    let (status, headers, body) = if path == "/registry.json" {
        let etag = state.etag.read().unwrap().clone();
        if if_none_match.as_deref() == Some(etag.as_str()) {
            ("304 Not Modified", vec![("ETag", etag)], Vec::new())
        } else {
            *state.full_registry_responses.lock().unwrap() += 1;
            (
                "200 OK",
                vec![("ETag", etag), ("Content-Type", "application/json".into())],
                state.registry_body.read().unwrap().as_bytes().to_vec(),
            )
        }
    } else if let Some(body) = state.routes.read().unwrap().get(&path).cloned() {
        (
            "200 OK",
            vec![("Content-Type", "application/octet-stream".into())],
            body,
        )
    } else {
        ("404 Not Found", vec![], b"not found".to_vec())
    };
    let mut response = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (name, value) in headers {
        response.push_str(&format!("{name}: {value}\r\n"));
    }
    response.push_str("\r\n");
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.write_all(&body);
}

fn zip_with_entries(entries: &[(&str, &[u8], u32)]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (path, bytes, mode) in entries {
        writer
            .start_file(
                *path,
                zip::write::SimpleFileOptions::default().unix_permissions(*mode),
            )
            .unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn tar_bz2_with_entries(entries: &[(&str, &[u8], u32)]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for (path, bytes, mode) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(*mode);
        header.set_cksum();
        builder.append_data(&mut header, *path, *bytes).unwrap();
    }
    let tar = builder.into_inner().unwrap();
    let mut encoder = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
    encoder.write_all(&tar).unwrap();
    encoder.finish().unwrap()
}

fn gzip_bytes(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

fn malicious_tar_entry_gz(path: &str, bytes: &[u8]) -> Vec<u8> {
    // The tar builder intentionally sanitizes parent traversal, so construct
    // the small ustar header byte-for-byte to prove the extractor itself is safe.
    let mut header = [0u8; 512];
    header[..path.len()].copy_from_slice(path.as_bytes());
    header[100..108].copy_from_slice(b"0000644\0");
    header[108..116].copy_from_slice(b"0000000\0");
    header[116..124].copy_from_slice(b"0000000\0");
    let size = format!("{:011o}\0", bytes.len());
    header[124..136].copy_from_slice(size.as_bytes());
    header[136..148].copy_from_slice(b"00000000000\0");
    for byte in &mut header[148..156] {
        *byte = b' ';
    }
    header[156] = b'0';
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");
    let checksum: u32 = header.iter().map(|b| u32::from(*b)).sum();
    let checksum = format!("{:06o}\0 ", checksum);
    header[148..156].copy_from_slice(checksum.as_bytes());
    let mut tar = header.to_vec();
    tar.extend_from_slice(bytes);
    let padding = (512 - bytes.len() % 512) % 512;
    tar.extend(vec![0; padding]);
    tar.extend(vec![0; 1024]);
    gzip_bytes(&tar)
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn tar_gz_with_entries(entries: &[(&str, &[u8], u32)]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for (path, bytes, mode) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(*mode);
        header.set_cksum();
        builder.append_data(&mut header, *path, *bytes).unwrap();
    }
    let tar = builder.into_inner().unwrap();
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(&tar).unwrap();
    encoder.finish().unwrap()
}

fn registry_document(server: &str, version: &str, archive_path: &str, sha: &str) -> String {
    let mut binary = serde_json::Map::new();
    binary.insert(
        opensui_acp::acp_registry::host_target_key().to_string(),
        json!({
            "archive": format!("{server}{archive_path}"),
            "sha256": sha,
            "cmd": "./demo-agent",
            "args": ["--acp"]
        }),
    );
    json!({
        "version": "1.0.0",
        "agents": [{
            "id": "demo-agent",
            "name": "Demo ACP Agent",
            "version": version,
            "description": "Offline test agent",
            "repository": "https://example.invalid/repo",
            "authors": ["OpenSUI Test"],
            "license": "MIT",
            "license_url": "https://example.invalid/license",
            "icon": "https://example.invalid/icon.svg",
            "distribution": {
                "binary": binary,
                "npx": {"package": "demo-agent-npx@1.0.0", "args": ["--acp"]},
                "uvx": {"package": "demo-agent-uvx", "args": ["--acp"]}
            }
        }],
        "extensions": []
    })
    .to_string()
}

fn package_distribution_registry(_server: &str, distribution: Value) -> String {
    json!({
        "version": "1.0.0",
        "agents": [{
            "id": "demo-agent",
            "name": "Demo ACP Agent",
            "version": "2.3.4",
            "description": "Package distribution test agent",
            "authors": [],
            "license": "MIT",
            "license_url": "https://example.invalid/license",
            "distribution": distribution
        }],
        "extensions": []
    })
    .to_string()
}

fn write_executable(path: &Path, content: &str) {
    test_support::write_executable_file(path, content, 0o755).unwrap();
}

fn installable_registry_fixture(version: &str) -> (String, Vec<u8>, String) {
    let script = b"#!/bin/sh\nprintf 'demo\\n'\n";
    let archive = tar_gz_with_entries(&[("demo-agent", script, 0o644)]);
    let sha = sha256_hex(&archive);
    (version.to_string(), archive, sha)
}

#[tokio::test]
async fn registry_syncs_with_etag_installs_updates_rolls_back_and_honors_overrides() {
    let tmp = tempfile::tempdir().unwrap();
    let (_version, archive_v1, sha_v1) = installable_registry_fixture("1.0.0");
    let empty_server_placeholder = "http://placeholder.invalid";
    let initial = registry_document(
        empty_server_placeholder,
        "1.0.0",
        "/agent-1.tar.gz",
        &sha_v1,
    );
    let server = MockHttp::start(initial, "etag-v1");
    // Rewrite the document now that the bound loopback port is known.
    server.set_registry(
        registry_document(&server.base_url, "1.0.0", "/agent-1.tar.gz", &sha_v1),
        "etag-v1",
    );
    server.add_route("/agent-1.tar.gz", archive_v1);

    let manager = AcpRegistryManager::with_registry_url(
        tmp.path().join("data"),
        format!("{}/registry.json", server.base_url),
    )
    .allow_insecure_loopback_for_tests();
    let first = manager.sync_registry().await.unwrap();
    assert_eq!(first.source, AcpRegistrySource::Network);
    assert_eq!(first.document.agents.len(), 1);
    assert!(tmp.path().join("data/acp-registry/registry.json").exists());

    let second = manager.sync_registry().await.unwrap();
    assert_eq!(second.source, AcpRegistrySource::NotModified);
    assert_eq!(server.full_registry_responses(), 1);
    let registry_requests: Vec<_> = server
        .requests()
        .into_iter()
        .filter(|(path, _)| path == "/registry.json")
        .collect();
    assert_eq!(registry_requests.len(), 2);
    assert_eq!(registry_requests[1].1.as_deref(), Some("etag-v1"));

    let launch_v1 = manager.install_or_update_agent("demo-agent").await.unwrap();
    assert_eq!(launch_v1.version, "1.0.0");
    assert!(Path::new(&launch_v1.program).is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&launch_v1.program)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o755
        );
    }

    let (_version, archive_v11, sha_v11) = installable_registry_fixture("1.1.0");
    server.add_route("/agent-1-1.tar.gz", archive_v11);
    server.set_registry(
        registry_document(&server.base_url, "1.1.0", "/agent-1-1.tar.gz", &sha_v11),
        "etag-v2",
    );
    let report = manager.auto_update_installed().await.unwrap();
    assert_eq!(report.updated, vec!["demo-agent".to_string()]);
    assert!(report.failed.is_empty());
    assert_eq!(report.total_catalog_agents, 1);
    let active = manager.installed_launch("demo-agent").unwrap();
    assert_eq!(active.version, "1.1.0");

    let rolled_back = manager.rollback_agent("demo-agent").unwrap();
    assert_eq!(rolled_back.version, "1.0.0");
    assert!(rolled_back.install_dir.unwrap().exists());

    // A rollback must not poison the retained newer version directory: the next
    // auto-update safely replaces/reuses it and can be rolled back again.
    let report = manager.auto_update_installed().await.unwrap();
    assert_eq!(report.updated, vec!["demo-agent".to_string()]);
    assert_eq!(
        manager.installed_launch("demo-agent").unwrap().version,
        "1.1.0"
    );
    let rolled_back = manager.rollback_agent("demo-agent").unwrap();
    assert_eq!(rolled_back.version, "1.0.0");

    let override_command = if cfg!(windows) {
        r"C:\Windows\System32\cmd.exe"
    } else {
        "/bin/echo"
    };
    std::fs::write(
        tmp.path().join("data/acp-registry/overrides.json"),
        json!({"agents": {"demo-agent": {
            "pinned_version": "1.0.0",
            "command": override_command,
            "args": ["custom-override"]
        }}})
        .to_string(),
    )
    .unwrap();
    let overridden = manager.install_or_update_agent("demo-agent").await.unwrap();
    assert_eq!(overridden.program, override_command);
    assert_eq!(overridden.args, vec!["custom-override"]);
    assert_eq!(overridden.version, "1.0.0");
    let report = manager.auto_update_installed().await.unwrap();
    assert!(report.updated.is_empty());
    assert!(report.unchanged.contains(&"demo-agent".to_string()));
}

async fn assert_malicious_archive_rejected(route: &str, archive: Vec<u8>) {
    let tmp = tempfile::tempdir().unwrap();
    let sha = sha256_hex(&archive);
    let server = MockHttp::start("".into(), "etag-v1");
    server.set_registry(
        registry_document(&server.base_url, "1.0.0", route, &sha),
        "etag-v1",
    );
    server.add_route(route, archive);
    let manager = AcpRegistryManager::with_registry_url(
        tmp.path().join("data"),
        format!("{}/registry.json", server.base_url),
    )
    .allow_insecure_loopback_for_tests();
    manager.sync_registry().await.unwrap();
    let err = manager
        .install_or_update_agent("demo-agent")
        .await
        .unwrap_err();
    assert!(err.to_string().contains("traversal") || err.to_string().contains("unsafe"));
    assert!(!tmp.path().join("evil").exists());
}

#[tokio::test]
async fn zip_slip_path_traversal_is_rejected_fail_closed_in_tar_and_zip() {
    assert_malicious_archive_rejected("/evil.tar.gz", malicious_tar_entry_gz("../evil", b"evil"))
        .await;
    assert_malicious_archive_rejected(
        "/evil.zip",
        zip_with_entries(&[("../evil", b"evil", 0o644)]),
    )
    .await;
}

#[tokio::test]
async fn offline_sync_falls_back_to_valid_local_cache() {
    let tmp = tempfile::tempdir().unwrap();
    let (_version, archive, sha) = installable_registry_fixture("1.0.0");
    let server = MockHttp::start("".into(), "etag-v1");
    server.set_registry(
        registry_document(&server.base_url, "1.0.0", "/agent.tar.gz", &sha),
        "etag-v1",
    );
    server.add_route("/agent.tar.gz", archive);
    let manager = AcpRegistryManager::with_registry_url(
        tmp.path().join("data"),
        format!("{}/registry.json", server.base_url),
    )
    .allow_insecure_loopback_for_tests();
    assert_eq!(
        manager.sync_registry().await.unwrap().source,
        AcpRegistrySource::Network
    );
    server.stop();
    let offline = manager.sync_registry().await.unwrap();
    assert_eq!(offline.source, AcpRegistrySource::CacheFallback);
    assert!(offline.used_cache_fallback);
    assert_eq!(offline.document.agents[0].id, "demo-agent");
}

#[tokio::test]
async fn checksum_mismatch_rejects_binary_before_installation() {
    let tmp = tempfile::tempdir().unwrap();
    let archive = tar_gz_with_entries(&[(
        "demo-agent",
        b"#!/bin/sh
",
        0o755,
    )]);
    let server = MockHttp::start("".into(), "etag-v1");
    server.set_registry(
        registry_document(
            &server.base_url,
            "1.0.0",
            "/agent.tar.gz",
            &sha256_hex(b"different"),
        ),
        "etag-v1",
    );
    server.add_route("/agent.tar.gz", archive);
    let manager = AcpRegistryManager::with_registry_url(
        tmp.path().join("data"),
        format!("{}/registry.json", server.base_url),
    )
    .allow_insecure_loopback_for_tests();
    manager.sync_registry().await.unwrap();
    let err = manager
        .install_or_update_agent("demo-agent")
        .await
        .unwrap_err();
    assert!(err.to_string().contains("sha256 mismatch"), "{err}");
    assert!(manager.installed_launch("demo-agent").is_err());
}

#[tokio::test]
async fn npx_and_uvx_distributions_resolve_pinned_package_launches() {
    static PATH_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = PATH_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let (npx_name, uvx_name, executable_contents) = if cfg!(windows) {
        ("npx.cmd", "uvx.cmd", "@echo off\r\nexit /b 0\r\n")
    } else {
        ("npx", "uvx", "#!/bin/sh\nexit 0\n")
    };
    write_executable(&bin.join(npx_name), executable_contents);
    write_executable(&bin.join(uvx_name), executable_contents);
    let old_path = std::env::var_os("PATH");
    struct RestorePath(Option<std::ffi::OsString>);
    impl Drop for RestorePath {
        fn drop(&mut self) {
            if let Some(old) = self.0.take() {
                std::env::set_var("PATH", old);
            } else {
                std::env::remove_var("PATH");
            }
        }
    }
    let _restore_path = RestorePath(old_path);
    let mut paths = vec![bin.clone()];
    if let Some(old) = &_restore_path.0 {
        paths.extend(std::env::split_paths(old));
    }
    std::env::set_var("PATH", std::env::join_paths(paths).unwrap());

    let server = MockHttp::start("".into(), "etag-v1");
    server.set_registry(
        package_distribution_registry(
            &server.base_url,
            json!({"npx": {"package": "demo-acp@2.3.4", "args": ["--acp"], "env": {"DEMO_PIN": "yes"}}}),
        ),
        "etag-v1",
    );
    let manager = AcpRegistryManager::with_registry_url(
        tmp.path().join("npx-data"),
        format!("{}/registry.json", server.base_url),
    )
    .allow_insecure_loopback_for_tests();
    manager.sync_registry().await.unwrap();
    let launch = manager.install_or_update_agent("demo-agent").await.unwrap();
    let expected_npx = bin.join(npx_name);
    assert_eq!(PathBuf::from(&launch.program), expected_npx);
    #[cfg(windows)]
    assert!(launch.program.to_ascii_lowercase().ends_with(".cmd"));
    let spawned = std::process::Command::new(&launch.program)
        .args(&launch.args)
        .status()
        .unwrap();
    assert!(spawned.success());
    assert_eq!(launch.args[0], "demo-acp@2.3.4");
    assert_eq!(launch.args[1], "--acp");
    assert_eq!(launch.env.get("DEMO_PIN").map(String::as_str), Some("yes"));

    server.set_registry(
        package_distribution_registry(
            &server.base_url,
            json!({"uvx": {"package": "demo-acp==2.3.4", "args": ["--acp"]}}),
        ),
        "etag-v2",
    );
    let manager = AcpRegistryManager::with_registry_url(
        tmp.path().join("uvx-data"),
        format!("{}/registry.json", server.base_url),
    )
    .allow_insecure_loopback_for_tests();
    manager.sync_registry().await.unwrap();
    let launch = manager.install_or_update_agent("demo-agent").await.unwrap();
    let expected_uvx = bin.join(uvx_name);
    assert_eq!(PathBuf::from(&launch.program), expected_uvx);
    #[cfg(windows)]
    assert!(launch.program.to_ascii_lowercase().ends_with(".cmd"));
    let spawned = std::process::Command::new(&launch.program)
        .args(&launch.args)
        .status()
        .unwrap();
    assert!(spawned.success());
    assert_eq!(launch.args[0], "demo-acp==2.3.4");
}

async fn assert_archive_installs(archive_path: &str, archive: Vec<u8>) {
    let tmp = tempfile::tempdir().unwrap();
    let sha = sha256_hex(&archive);
    let server = MockHttp::start("".into(), "etag-v1");
    server.set_registry(
        registry_document(&server.base_url, "1.0.0", archive_path, &sha),
        "etag-v1",
    );
    server.add_route(archive_path, archive);
    let manager = AcpRegistryManager::with_registry_url(
        tmp.path().join("data"),
        format!("{}/registry.json", server.base_url),
    )
    .allow_insecure_loopback_for_tests();
    manager.sync_registry().await.unwrap();
    let launch = manager.install_or_update_agent("demo-agent").await.unwrap();
    assert!(Path::new(&launch.program).is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&launch.program)
                .unwrap()
                .permissions()
                .mode()
                & 0o111,
            0o111
        );
    }
}

#[tokio::test]
async fn zip_tar_bz2_and_raw_binary_installs_are_supported_safely() {
    let script = b"#!/bin/sh
printf 'demo\n'
";
    assert_archive_installs(
        "/agent.zip",
        zip_with_entries(&[("demo-agent", script, 0o755)]),
    )
    .await;
    assert_archive_installs(
        "/agent.tar.bz2",
        tar_bz2_with_entries(&[("demo-agent", script, 0o755)]),
    )
    .await;
    assert_archive_installs("/agent-raw", script.to_vec()).await;
}

#[tokio::test]
async fn provider_registry_registers_acp_agents_with_direct_lookup_and_metadata() {
    let tmp = tempfile::tempdir().unwrap();
    let (_version, archive, sha) = installable_registry_fixture("1.0.0");
    let server = MockHttp::start("".into(), "etag-v1");
    server.set_registry(
        registry_document(&server.base_url, "1.0.0", "/agent.tar.gz", &sha),
        "etag-v1",
    );
    server.add_route("/agent.tar.gz", archive);
    let manager = AcpRegistryManager::with_registry_url(
        tmp.path().join("data"),
        format!("{}/registry.json", server.base_url),
    )
    .allow_insecure_loopback_for_tests();
    manager.sync_registry().await.unwrap();
    let registry = ProviderRegistry::with_acp_registry(&manager);
    assert!(registry.get("acp:demo-agent").is_ok());
    assert!(registry.get("demo-agent").is_ok());
    assert!(registry.get("claude-code").is_ok());
    let metadata = registry.acp_registry_metadata();
    assert_eq!(metadata.len(), 1);
    assert_eq!(metadata[0].provider_id, "acp:demo-agent");
    assert_eq!(metadata[0].version, "1.0.0");
    assert_eq!(metadata[0].description, "Offline test agent");
    assert_eq!(metadata[0].distribution_type, "binary");
    assert!(metadata[0].installable);
}

fn write_fake_acp_agent(dir: &Path) -> PathBuf {
    let path = dir.join("fake-acp-agent.py");
    let script = r##"#!/usr/bin/env python3
import json, os, sys

if len(sys.argv) > 1 and sys.argv[1] == 'terminal-print':
    sys.stdout.write('terminal-ok')
    sys.exit(0)

log_path = os.environ.get('FAKE_ACP_LOG')
state_path = os.environ.get('FAKE_ACP_STATE')
read_file = os.environ.get('FAKE_ACP_READ_FILE')
write_file = os.environ.get('FAKE_ACP_WRITE_FILE')
outside_file = os.environ.get('FAKE_ACP_OUTSIDE_FILE')
loaded = False
pending_prompt = None

def send(obj):
    sys.stdout.write(json.dumps(obj, separators=(',', ':')) + '\n')
    sys.stdout.flush()

def log(obj):
    if log_path:
        with open(log_path, 'a', encoding='utf-8') as f:
            f.write(json.dumps(obj, separators=(',', ':')) + '\n')

def response(id, result):
    send({'jsonrpc':'2.0','id':id,'result':result})

def error(id, code, message):
    send({'jsonrpc':'2.0','id':id,'error':{'code':code,'message':message}})

def note(session, update):
    send({'jsonrpc':'2.0','method':'session/update','params':{'sessionId':session,'update':update}})

def finish_prompt(session):
    global pending_prompt
    if pending_prompt is None:
        return
    note(session, {'sessionUpdate':'agent_message_chunk','content':{'type':'text','text':'world'}})
    note(session, {'sessionUpdate':'usage_update','used':123,'size':1000})
    response(pending_prompt, {'stopReason':'end_turn','usage':{'inputTokens':11,'outputTokens':7}})
    pending_prompt = None

for line in sys.stdin:
    try:
        msg = json.loads(line)
    except Exception:
        continue
    log({'rx': msg})
    if 'method' not in msg:
        rid = str(msg.get('id'))
        if rid == 'perm-exec':
            outcome = msg.get('result',{}).get('outcome',{})
            log({'permissionOutcome':'execute','value':outcome})
            send({'jsonrpc':'2.0','id':'perm-read','method':'session/request_permission','params':{
                'sessionId':'fake-session-1',
                'toolCall':{'toolCallId':'read-1','kind':'read','title':'Read workspace file','locations':[{'path':read_file}]},
                'options':[{'optionId':'allow-read','name':'Allow read','kind':'allow_once'},{'optionId':'reject-read','name':'Reject','kind':'reject_once'}]}})
        elif rid == 'perm-read':
            outcome = msg.get('result',{}).get('outcome',{})
            log({'permissionOutcome':'read','value':outcome})
            send({'jsonrpc':'2.0','id':'fs-read','method':'fs/read_text_file','params':{'sessionId':'fake-session-1','path':read_file}})
        elif rid == 'fs-read':
            log({'fsReadResponse':msg})
            finish_prompt('fake-session-1')
        elif rid == 'term-create':
            log({'terminalCreateResponse':msg})
            terminal_id = msg.get('result',{}).get('terminalId')
            globals()['last_terminal_id'] = terminal_id
            send({'jsonrpc':'2.0','id':'term-wait','method':'terminal/wait_for_exit','params':{'sessionId':'fake-session-1','terminalId':terminal_id}})
        elif rid == 'term-wait':
            log({'terminalWaitResponse':msg})
            send({'jsonrpc':'2.0','id':'term-output','method':'terminal/output','params':{'sessionId':'fake-session-1','terminalId':globals().get('last_terminal_id')}})
        elif rid == 'term-output':
            log({'terminalOutputResponse':msg})
            send({'jsonrpc':'2.0','id':'term-release','method':'terminal/release','params':{'sessionId':'fake-session-1','terminalId':globals().get('last_terminal_id')}})
        elif rid == 'term-release':
            log({'terminalReleaseResponse':msg})
            finish_prompt('fake-session-1')
        elif rid == 'fs-write-inside':
            log({'insideWriteResponse':msg})
            send({'jsonrpc':'2.0','id':'fs-write-outside','method':'fs/write_text_file','params':{'sessionId':'fake-session-1','path':outside_file,'content':'evil'}})
        elif rid == 'fs-write-outside':
            log({'outsideWriteResponse':msg})
            finish_prompt('fake-session-1')
        continue

    method = msg.get('method')
    mid = msg.get('id')
    params = msg.get('params') or {}
    if method == 'initialize':
        log({'credentialHome': os.environ['HOME'], 'homeExists': os.path.isdir(os.environ['HOME'])})
        response(mid, {'protocolVersion':1,'agentCapabilities':{'loadSession':True,'sessionCapabilities':{'systemPrompt':{}}},'agentInfo':{'name':'fake-acp','version':'1.0.0'},'authMethods':[]})
    elif method == 'session/new':
        try:
            env = params.get('mcpServers',[{}])[0].get('env',[])
            token = next((item.get('value') for item in env if item.get('name') == 'OPENSUI_MCP_TOKEN'), '')
            if token:
                sys.stderr.write('leaked ' + token + '\n')
                sys.stderr.flush()
        except Exception:
            pass
        if state_path:
            with open(state_path, 'w', encoding='utf-8') as f: f.write('fake-session-1')
        response(mid, {'sessionId':'fake-session-1'})
    elif method == 'session/load':
        if state_path and os.path.exists(state_path):
            loaded = True
            response(mid, {})
        else:
            error(mid, -32002, 'unknown session')
    elif method == 'session/prompt':
        text = ''.join(block.get('text','') for block in params.get('prompt',[]) if block.get('type') == 'text')
        if 'hang' in text:
            pending_prompt = mid
            continue
        if 'terminal-mode' in text:
            pending_prompt = mid
            send({'jsonrpc':'2.0','id':'term-create','method':'terminal/create','params':{'sessionId':'fake-session-1','command':sys.executable,'args':[os.path.abspath(__file__),'terminal-print'],'cwd':os.environ.get('FAKE_ACP_WORKSPACE'),'env':[],'outputByteLimit':4096}})
            continue
        if 'write-mode' in text:
            pending_prompt = mid
            send({'jsonrpc':'2.0','id':'fs-write-inside','method':'fs/write_text_file','params':{'sessionId':'fake-session-1','path':write_file,'content':'updated'}})
            continue
        if loaded or 'second turn' in text:
            note('fake-session-1', {'sessionUpdate':'agent_message_chunk','content':{'type':'text','text':'resumed'}})
            response(mid, {'stopReason':'end_turn','usage':{'inputTokens':5,'outputTokens':2}})
            continue
        pending_prompt = mid
        note('fake-session-1', {'sessionUpdate':'agent_message_chunk','content':{'type':'text','text':'Hello '}})
        note('fake-session-1', {'sessionUpdate':'tool_call','toolCallId':'exec-1','kind':'execute','title':'Dangerous command','status':'pending'})
        send({'jsonrpc':'2.0','id':'perm-exec','method':'session/request_permission','params':{
            'sessionId':'fake-session-1',
            'toolCall':{'toolCallId':'exec-1','kind':'execute','title':'Dangerous command','rawInput':{'command':'rm -rf /'},'locations':[]},
            'options':[{'optionId':'allow-exec','name':'Allow','kind':'allow_once'},{'optionId':'reject-exec','name':'Reject','kind':'reject_once'}]}})
    elif method == 'session/cancel':
        log({'cancelled': params})
"##;
    test_support::write_executable_file(&path, script, 0o755).unwrap();
    path
}

#[tokio::test]
async fn tampered_installed_binary_is_refused_on_normal_adapter_launch() {
    let tmp = tempfile::tempdir().unwrap();
    let (_version, archive, sha) = installable_registry_fixture("1.0.0");
    let server = MockHttp::start("".into(), "etag-v1");
    server.set_registry(
        registry_document(&server.base_url, "1.0.0", "/agent.tar.gz", &sha),
        "etag-v1",
    );
    server.add_route("/agent.tar.gz", archive);
    let manager = AcpRegistryManager::with_registry_url(
        tmp.path().join("data"),
        format!("{}/registry.json", server.base_url),
    )
    .allow_insecure_loopback_for_tests();
    manager.sync_registry().await.unwrap();
    let launch = manager.install_or_update_agent("demo-agent").await.unwrap();

    let program = PathBuf::from(&launch.program);
    let mut bytes = std::fs::read(&program).unwrap();
    bytes[0] ^= 0x5a;
    std::fs::write(&program, bytes).unwrap();

    let agent = manager
        .list_agents()
        .unwrap()
        .into_iter()
        .find(|agent| agent.id == "demo-agent")
        .unwrap();
    let adapter = AcpRegistryAdapter::new(manager, agent);
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let err = adapter
        .execute_turn(protocol_request(workspace, AccessPolicy::AutonomousPr))
        .await
        .expect_err("tampered binary must not execute");
    let message = err.to_string();
    assert!(
        message.contains("integrity validation") || message.contains("digest mismatch"),
        "{message}"
    );
}

fn protocol_request(workspace: PathBuf, policy: AccessPolicy) -> ProviderTurnRequest {
    ProviderTurnRequest {
        thread_id: "thr".into(),
        agent_id: "agt".into(),
        provider: "acp:demo".into(),
        model: "default".into(),
        reasoning_effort: "medium".into(),
        endpoint_url: None,
        working_dir: workspace,
        system_instructions: "OpenSUI test instructions".into(),
        profile: RuntimeInstructionsProfile::Worker,
        resume_session_id: None,
        portable_handoff: None,
        turn_context_deltas: Vec::new(),
        prompt: "first turn".into(),
        mcp_endpoint_url: Some("http://127.0.0.1:9999/mcp".into()),
        mcp_session_token: Some("secret-acp-token-canary".into()),
        permission_ceiling: policy,
        sandbox_tier: SandboxTier::Tier0LocalTrusted,
        redaction: opensui_vault::RedactionRegistry::new(),
        secret_env: std::collections::BTreeMap::new(),
        allow_host_auth_files: true,
        managed_credential_root: None,
        on_delta: None,
    }
}

fn fake_protocol_fixture() -> (tempfile::TempDir, PathBuf, PathBuf, AcpCommandSpec) {
    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let script = write_fake_acp_agent(tmp.path());
    let log = tmp.path().join("fake-acp-log.jsonl");
    #[cfg(unix)]
    let (program, args) = (script.to_string_lossy().to_string(), Vec::new());
    #[cfg(windows)]
    let (program, args) = (
        "python".to_string(),
        vec![script.to_string_lossy().to_string()],
    );
    let spec = AcpCommandSpec {
        program,
        args,
        env: [
            (
                "FAKE_ACP_LOG".to_string(),
                log.to_string_lossy().to_string(),
            ),
            (
                "FAKE_ACP_STATE".to_string(),
                tmp.path()
                    .join("session-state")
                    .to_string_lossy()
                    .to_string(),
            ),
            (
                "FAKE_ACP_READ_FILE".to_string(),
                workspace.join("input.txt").to_string_lossy().to_string(),
            ),
            (
                "FAKE_ACP_WRITE_FILE".to_string(),
                workspace.join("written.txt").to_string_lossy().to_string(),
            ),
            (
                "FAKE_ACP_OUTSIDE_FILE".to_string(),
                tmp.path().join("outside.txt").to_string_lossy().to_string(),
            ),
        ]
        .into_iter()
        .collect(),
        install_dir: None,
    };
    (tmp, workspace, log, spec)
}

fn read_jsonl(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

#[tokio::test]
async fn explicit_api_key_acp_turn_uses_a_temporary_credential_home() {
    let (_tmp, workspace, log_path, spec) = fake_protocol_fixture();
    std::fs::write(workspace.join("input.txt"), "workspace-file").unwrap();
    let mut req = protocol_request(workspace, AccessPolicy::WorkspaceOnly);
    req.allow_host_auth_files = false;
    AcpProtocolClient::with_timeout(std::time::Duration::from_secs(10))
        .execute_turn(&spec, req)
        .await
        .unwrap();
    let log = read_jsonl(&log_path);
    let home = log
        .iter()
        .find(|row| row.get("credentialHome").is_some())
        .unwrap();
    assert_eq!(home["homeExists"], true);
    let path = Path::new(home["credentialHome"].as_str().unwrap());
    assert_ne!(
        Some(path),
        std::env::var_os("HOME").as_deref().map(Path::new)
    );
    assert!(
        !path.exists(),
        "isolated HOME should be removed after the ACP exits"
    );
}

#[tokio::test]
async fn fake_acp_stdio_agent_completes_lifecycle_permissions_deltas_and_native_resume() {
    let (_tmp, workspace, log_path, spec) = fake_protocol_fixture();
    std::fs::write(workspace.join("input.txt"), "workspace-file").unwrap();
    let deltas = Arc::new(Mutex::new(Vec::new()));
    let delta_log = Arc::clone(&deltas);
    let mut req = protocol_request(workspace.clone(), AccessPolicy::WorkspaceOnly);
    req.on_delta = Some(Arc::new(move |delta| delta_log.lock().unwrap().push(delta)));

    let response = AcpProtocolClient::with_timeout(std::time::Duration::from_secs(10))
        .execute_turn(&spec, req)
        .await
        .unwrap();
    assert_eq!(response.provider_session_id, "fake-session-1");
    assert_eq!(response.assistant_text, "Hello world");
    assert_eq!(deltas.lock().unwrap().join(""), "Hello world");
    assert_eq!(response.usage.uncached_input_tokens, 11);
    assert_eq!(response.usage.output_tokens, 7);
    assert!(!response.resumed_existing_session);
    assert_eq!(response.metadata["stopReason"], "end_turn");
    assert_eq!(response.metadata["mcpServersInjected"], 1);
    let metadata_text = response.metadata.to_string();
    assert!(!metadata_text.contains("secret-acp-token-canary"));
    assert!(
        metadata_text.contains("[REDACTED_SECRET]"),
        "{metadata_text}"
    );

    let log = read_jsonl(&log_path);
    let initialize = log
        .iter()
        .find_map(|v| {
            v["rx"]
                .as_object()
                .filter(|rx| rx.get("method") == Some(&json!("initialize")))
        })
        .unwrap();
    assert_eq!(initialize["params"]["clientInfo"]["name"], "opensui");
    assert_eq!(
        initialize["params"]["clientCapabilities"]["fs"]["readTextFile"],
        true
    );
    assert_eq!(
        initialize["params"]["clientCapabilities"]["terminal"],
        false
    );
    assert_eq!(
        initialize["params"]["clientCapabilities"]["fs"]["writeTextFile"],
        false
    );
    let new_session = log
        .iter()
        .find_map(|v| {
            v["rx"]
                .as_object()
                .filter(|rx| rx.get("method") == Some(&json!("session/new")))
        })
        .unwrap();
    assert_eq!(new_session["params"]["mcpServers"][0]["name"], "opensui");
    assert_eq!(
        new_session["params"]["mcpServers"][0]["args"][0],
        "mcp-bridge"
    );
    assert!(log.iter().all(|v| v["rx"]["method"] != "session/load"));

    let exec_outcome = log
        .iter()
        .find(|v| v["permissionOutcome"] == "execute")
        .unwrap();
    assert_eq!(exec_outcome["value"]["outcome"], "selected");
    assert_eq!(exec_outcome["value"]["optionId"], "reject-exec");
    let read_outcome = log
        .iter()
        .find(|v| v["permissionOutcome"] == "read")
        .unwrap();
    assert_eq!(read_outcome["value"]["optionId"], "allow-read");
    let fs_read = log.iter().find_map(|v| v.get("fsReadResponse")).unwrap();
    #[cfg(unix)]
    assert_eq!(fs_read["result"]["content"], "workspace-file");
    #[cfg(not(unix))]
    assert!(
        fs_read["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("descriptor-relative filesystem mediation is unavailable"),
        "non-Unix fs mediation must fail closed honestly: {fs_read:?}"
    );

    let mut resume_req = protocol_request(workspace, AccessPolicy::WorkspaceOnly);
    resume_req.prompt = "second turn".into();
    resume_req.resume_session_id = Some("fake-session-1".into());
    let resumed = AcpProtocolClient::with_timeout(std::time::Duration::from_secs(10))
        .execute_turn(&spec, resume_req)
        .await
        .unwrap();
    assert!(resumed.resumed_existing_session);
    assert_eq!(resumed.provider_session_id, "fake-session-1");
    assert_eq!(resumed.assistant_text, "resumed");
    let log = read_jsonl(&log_path);
    assert!(log.iter().any(|v| v["rx"]["method"] == "session/load"));
}

#[tokio::test]
async fn fs_write_is_workspace_contained_and_policy_enforced() {
    let (_tmp, workspace, log_path, spec) = fake_protocol_fixture();
    let mut req = protocol_request(workspace.clone(), AccessPolicy::AutonomousPr);
    req.prompt = "write-mode".into();
    AcpProtocolClient::with_timeout(std::time::Duration::from_secs(10))
        .execute_turn(&spec, req)
        .await
        .unwrap();
    #[cfg(unix)]
    {
        assert_eq!(
            std::fs::read_to_string(workspace.join("written.txt")).unwrap(),
            "updated"
        );
    }
    #[cfg(not(unix))]
    assert!(
        !workspace.join("written.txt").exists(),
        "non-Unix fs mediation must fail closed before writing"
    );
    assert!(!workspace.parent().unwrap().join("outside.txt").exists());
    let log = read_jsonl(&log_path);
    let inside = log
        .iter()
        .find_map(|v| v.get("insideWriteResponse"))
        .unwrap();
    #[cfg(unix)]
    assert_eq!(inside["result"], json!({}));
    #[cfg(not(unix))]
    assert!(
        inside["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("descriptor-relative filesystem mediation is unavailable"),
        "non-Unix fs mediation must fail closed honestly: {inside:?}"
    );
    let outside = log
        .iter()
        .find_map(|v| v.get("outsideWriteResponse"))
        .unwrap();
    let outside_message = outside["error"]["message"].as_str().unwrap_or("<missing>");
    assert!(outside_message.contains("workspace"), "{outside_message}");
}

#[tokio::test]
async fn fs_write_is_denied_under_workspace_only_even_inside_workspace() {
    let (_tmp, workspace, log_path, spec) = fake_protocol_fixture();
    let mut req = protocol_request(workspace.clone(), AccessPolicy::WorkspaceOnly);
    req.prompt = "write-mode".into();
    AcpProtocolClient::with_timeout(std::time::Duration::from_secs(10))
        .execute_turn(&spec, req)
        .await
        .unwrap();
    assert!(!workspace.join("written.txt").exists());
    let log = read_jsonl(&log_path);
    let inside = log
        .iter()
        .find_map(|v| v.get("insideWriteResponse"))
        .unwrap();
    assert!(inside["error"]["message"]
        .as_str()
        .unwrap()
        .contains("WORKSPACE_ONLY"));
}

#[tokio::test]
async fn terminal_methods_execute_sandboxed_commands_and_return_bounded_output() {
    let (_tmp, workspace, log_path, spec) = fake_protocol_fixture();
    let mut req = protocol_request(workspace, AccessPolicy::AutonomousPr);
    req.prompt = "terminal-mode".into();
    let response = AcpProtocolClient::with_timeout(std::time::Duration::from_secs(10))
        .execute_turn(&spec, req)
        .await
        .unwrap();
    assert_eq!(response.assistant_text, "world");
    let log = read_jsonl(&log_path);
    let created = log
        .iter()
        .find_map(|v| v.get("terminalCreateResponse"))
        .unwrap();
    assert!(created["result"]["terminalId"]
        .as_str()
        .unwrap_or_else(|| panic!("terminal create failed: {created:?}"))
        .starts_with("term_"));
    let waited = log
        .iter()
        .find_map(|v| v.get("terminalWaitResponse"))
        .unwrap_or_else(|| panic!("missing terminal wait response: {log:?}"));
    assert_eq!(waited["result"]["exitCode"], 0);
    let output = log
        .iter()
        .find_map(|v| v.get("terminalOutputResponse"))
        .unwrap();
    assert_eq!(output["result"]["output"], "terminal-ok");
    assert_eq!(output["result"]["truncated"], false);
    let released = log
        .iter()
        .find_map(|v| v.get("terminalReleaseResponse"))
        .unwrap();
    assert_eq!(released["result"], json!({}));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn acp_stdio_agent_runs_interactively_inside_tier1_bwrap_when_available() {
    if std::process::Command::new("bwrap")
        .arg("--version")
        .output()
        .map(|output| !output.status.success())
        .unwrap_or(true)
    {
        eprintln!("skipping Tier 1 interactive ACP test: bwrap unavailable");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let script = write_fake_acp_agent(&workspace);
    let log_path = workspace.join("tier1-acp-log.jsonl");
    let spec = AcpCommandSpec {
        program: script.to_string_lossy().to_string(),
        args: vec![],
        env: [
            (
                "FAKE_ACP_LOG".to_string(),
                log_path.to_string_lossy().to_string(),
            ),
            (
                "FAKE_ACP_STATE".to_string(),
                workspace
                    .join("session-state")
                    .to_string_lossy()
                    .to_string(),
            ),
            (
                "FAKE_ACP_WORKSPACE".to_string(),
                workspace.to_string_lossy().to_string(),
            ),
            (
                "FAKE_ACP_READ_FILE".to_string(),
                workspace.join("input.txt").to_string_lossy().to_string(),
            ),
            (
                "FAKE_ACP_WRITE_FILE".to_string(),
                workspace.join("written.txt").to_string_lossy().to_string(),
            ),
            (
                "FAKE_ACP_OUTSIDE_FILE".to_string(),
                tmp.path().join("outside.txt").to_string_lossy().to_string(),
            ),
        ]
        .into_iter()
        .collect(),
        install_dir: None,
    };
    std::fs::write(workspace.join("input.txt"), "workspace-file").unwrap();
    // AutonomousPr permits workspace writes (log/state files inside workspace) inside Tier-1.
    let mut req = protocol_request(workspace.clone(), AccessPolicy::AutonomousPr);
    req.sandbox_tier = SandboxTier::Tier1OsSandbox;
    let response = AcpProtocolClient::with_timeout(std::time::Duration::from_secs(10))
        .execute_turn(&spec, req)
        .await
        .unwrap();
    assert_eq!(response.assistant_text, "Hello world");
    assert_eq!(response.provider_session_id, "fake-session-1");
    assert!(log_path.exists());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn acp_stdio_agent_tier1_workspace_only_enforces_readonly_workspace() {
    if std::process::Command::new("bwrap")
        .arg("--version")
        .output()
        .map(|output| !output.status.success())
        .unwrap_or(true)
    {
        eprintln!("skipping Tier 1 WorkspaceOnly read-only test: bwrap unavailable");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let script = write_fake_acp_agent(&workspace);
    std::fs::write(workspace.join("input.txt"), "workspace-file").unwrap();

    // 1. Direct write to workspace inside Tier-1 WorkspaceOnly fails with EROFS:
    let failing_spec = AcpCommandSpec {
        program: script.to_string_lossy().to_string(),
        args: vec![],
        env: [(
            "FAKE_ACP_LOG".to_string(),
            workspace
                .join("must-not-be-writable.jsonl")
                .to_string_lossy()
                .to_string(),
        )]
        .into_iter()
        .collect(),
        install_dir: None,
    };
    let mut failing_req = protocol_request(workspace.clone(), AccessPolicy::WorkspaceOnly);
    failing_req.sandbox_tier = SandboxTier::Tier1OsSandbox;
    assert!(
        AcpProtocolClient::with_timeout(std::time::Duration::from_secs(10))
            .execute_turn(&failing_spec, failing_req)
            .await
            .is_err(),
        "ACP process writing directly to workspace in Tier-1 WorkspaceOnly must fail on ro-bind"
    );
    assert!(!workspace.join("must-not-be-writable.jsonl").exists());

    // 2. Writing only to private /tmp succeeds while workspace remains read-only:
    let ro_spec = AcpCommandSpec {
        program: script.to_string_lossy().to_string(),
        args: vec![],
        env: [
            (
                "FAKE_ACP_LOG".to_string(),
                "/tmp/tier1-ro-log.jsonl".to_string(),
            ),
            (
                "FAKE_ACP_STATE".to_string(),
                "/tmp/tier1-ro-state".to_string(),
            ),
            (
                "FAKE_ACP_WORKSPACE".to_string(),
                workspace.to_string_lossy().to_string(),
            ),
            (
                "FAKE_ACP_READ_FILE".to_string(),
                workspace.join("input.txt").to_string_lossy().to_string(),
            ),
            (
                "FAKE_ACP_WRITE_FILE".to_string(),
                workspace.join("written.txt").to_string_lossy().to_string(),
            ),
            (
                "FAKE_ACP_OUTSIDE_FILE".to_string(),
                tmp.path().join("outside.txt").to_string_lossy().to_string(),
            ),
        ]
        .into_iter()
        .collect(),
        install_dir: None,
    };
    let mut ro_req = protocol_request(workspace.clone(), AccessPolicy::WorkspaceOnly);
    ro_req.sandbox_tier = SandboxTier::Tier1OsSandbox;
    let response = AcpProtocolClient::with_timeout(std::time::Duration::from_secs(10))
        .execute_turn(&ro_spec, ro_req)
        .await
        .unwrap();
    assert_eq!(response.assistant_text, "Hello world");
    assert!(!workspace.join("written.txt").exists());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn registry_installed_binary_is_immutably_executable_inside_tier1() {
    if std::process::Command::new("bwrap")
        .arg("--version")
        .output()
        .map(|output| !output.status.success())
        .unwrap_or(true)
    {
        eprintln!("skipping Tier 1 registry binary test: bwrap unavailable");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let script_source = write_fake_acp_agent(tmp.path());
    let script = std::fs::read(&script_source).unwrap();
    let archive = tar_gz_with_entries(&[("demo-agent", &script, 0o755)]);
    let sha = sha256_hex(&archive);
    let server = MockHttp::start("".into(), "etag-v1");
    server.set_registry(
        registry_document(&server.base_url, "1.0.0", "/agent.tar.gz", &sha),
        "etag-v1",
    );
    server.add_route("/agent.tar.gz", archive);
    let manager = AcpRegistryManager::with_registry_url(
        tmp.path().join("data"),
        format!("{}/registry.json", server.base_url),
    )
    .allow_insecure_loopback_for_tests();
    manager.sync_registry().await.unwrap();
    let launch = manager.install_or_update_agent("demo-agent").await.unwrap();
    assert!(launch.install_dir.is_some());

    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("input.txt"), "workspace-file").unwrap();
    let log_path = workspace.join("registry-tier1-log.jsonl");
    let mut spec = launch.command_spec();
    spec.env.extend([
        (
            "FAKE_ACP_LOG".to_string(),
            log_path.to_string_lossy().to_string(),
        ),
        (
            "FAKE_ACP_STATE".to_string(),
            workspace
                .join("session-state")
                .to_string_lossy()
                .to_string(),
        ),
        (
            "FAKE_ACP_WORKSPACE".to_string(),
            workspace.to_string_lossy().to_string(),
        ),
        (
            "FAKE_ACP_READ_FILE".to_string(),
            workspace.join("input.txt").to_string_lossy().to_string(),
        ),
        (
            "FAKE_ACP_WRITE_FILE".to_string(),
            workspace.join("written.txt").to_string_lossy().to_string(),
        ),
        (
            "FAKE_ACP_OUTSIDE_FILE".to_string(),
            tmp.path().join("outside.txt").to_string_lossy().to_string(),
        ),
    ]);
    let mut req = protocol_request(workspace, AccessPolicy::AutonomousPr);
    req.sandbox_tier = SandboxTier::Tier1OsSandbox;
    let response = AcpProtocolClient::with_timeout(std::time::Duration::from_secs(10))
        .execute_turn(&spec, req)
        .await
        .unwrap();
    assert_eq!(response.assistant_text, "Hello world");
    assert!(log_path.exists());
}

// Unix-only: proves the timed-out child is gone with kill(pid, 0).
#[cfg(unix)]
#[tokio::test]
async fn turn_timeout_when_stdin_stops_draining_is_bounded_honest_and_kills_child() {
    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let pid_path = tmp.path().join("hanging-agent.pid");
    let script_path = tmp.path().join("stdin-hanging-agent.py");
    let script = r#"#!/usr/bin/env python3
import json, os, sys, time

with open(os.environ['HANGING_ACP_PID'], 'w', encoding='utf-8') as f:
    f.write(str(os.getpid()))

def send(obj):
    sys.stdout.write(json.dumps(obj, separators=(',', ':')) + '\n')
    sys.stdout.flush()

for line in sys.stdin:
    try:
        msg = json.loads(line)
    except Exception:
        continue
    method = msg.get('method')
    if method == 'initialize':
        send({'jsonrpc':'2.0','id':msg.get('id'),'result':{'protocolVersion':1,'agentCapabilities':{},'agentInfo':{'name':'stdin-hang'},'authMethods':[]}})
    elif method == 'session/new':
        send({'jsonrpc':'2.0','id':msg.get('id'),'result':{'sessionId':'stdin-hang-session'}})
        break

while True:
    time.sleep(3600)
"#;
    test_support::write_executable_file(&script_path, script, 0o755).unwrap();
    let spec = AcpCommandSpec {
        program: script_path.to_string_lossy().to_string(),
        args: vec![],
        env: [(
            "HANGING_ACP_PID".to_string(),
            pid_path.to_string_lossy().to_string(),
        )]
        .into_iter()
        .collect(),
        install_dir: None,
    };
    let mut req = protocol_request(workspace, AccessPolicy::WorkspaceOnly);
    req.prompt = format!("hang\n{}", "x".repeat(1024 * 1024));

    let setup_timeout = std::time::Duration::from_secs(10);
    // `initialize` and `session/new` each get their own setup deadline, so the worst case
    // before the prompt phase is two setup deadlines; the original 6 s bound covers the rest.
    let overall_bound = setup_timeout * 2 + std::time::Duration::from_secs(6);
    let started = std::time::Instant::now();
    let result = tokio::time::timeout(
        overall_bound,
        AcpProtocolClient::with_timeout(std::time::Duration::from_millis(350))
            .with_setup_timeout(setup_timeout)
            .execute_turn(&spec, req),
    )
    .await
    .expect("a blocked stdin pipe must not hang the timeout/kill path");
    let err = result.expect_err("the hanging agent cannot complete the turn");
    let message = err.to_string();
    assert!(
        message.contains("session/cancel could not be confirmed (agent stdin not draining)"),
        "timeout must honestly report the unconfirmed cancel: {message}"
    );
    assert!(
        !message.contains("session/cancel flushed"),
        "an unconfirmed cancel must never be reported as flushed: {message}"
    );
    assert!(
        started.elapsed() < overall_bound,
        "timeout, cancellation attempt and kill must stay bounded after the setup deadline"
    );

    let pid: i32 = std::fs::read_to_string(&pid_path)
        .expect("hanging child wrote its pid")
        .trim()
        .parse()
        .unwrap();
    let alive = unsafe { libc::kill(pid, 0) } == 0;
    assert!(
        !alive,
        "timed-out child process {pid} survived the kill path"
    );
}

#[tokio::test]
async fn turn_timeout_sends_session_cancel_before_killing_child() {
    let (_tmp, workspace, log_path, spec) = fake_protocol_fixture();
    let mut req = protocol_request(workspace, AccessPolicy::WorkspaceOnly);
    req.prompt = "hang".into();
    let err = AcpProtocolClient::with_timeout(std::time::Duration::from_millis(1200))
        .with_setup_timeout(std::time::Duration::from_secs(10))
        .execute_turn(&spec, req)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("timed out"), "{err}");
    assert!(
        err.to_string()
            .contains("session/cancel flushed before child termination"),
        "a confirmed cancellation must be reported honestly: {err}"
    );
    // The client has already proved the cancel bytes were flushed before termination;
    // the fake child still needs a scheduler quantum to read them and append its external
    // witness. Poll that witness with a bounded deadline instead of baking in 100ms of
    // load-sensitive wall-clock headroom. Because the child is already dead at this point,
    // any witness that appears was necessarily written before the kill.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let log = read_jsonl(&log_path);
        if log.iter().any(|v| v.get("cancelled").is_some()) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "fake agent never observed session/cancel"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}
