use std::collections::HashMap;
use std::io::{Cursor, Write};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use opensui_cli::env_detect::target_triple_for;
use opensui_cli::self_update::{
    archive_file_name, archive_kind_for_triple, extract_release_binary, perform_self_update,
    sha256_hex, ArchiveKind, SelfUpdateOptions, DEFAULT_RELEASE_REPOSITORY,
};
use tokio::task::JoinHandle;

#[derive(Clone)]
struct ReleaseState {
    files: Arc<HashMap<String, Vec<u8>>>,
    requests: Arc<Mutex<Vec<String>>>,
}

struct ReleaseServer {
    url: String,
    requests: Arc<Mutex<Vec<String>>>,
    join: JoinHandle<()>,
}

impl Drop for ReleaseServer {
    fn drop(&mut self) {
        self.join.abort();
    }
}

async fn spawn_release_server(files: HashMap<String, Vec<u8>>) -> ReleaseServer {
    let state = ReleaseState {
        files: Arc::new(files),
        requests: Arc::new(Mutex::new(Vec::new())),
    };
    let requests = Arc::clone(&state.requests);
    let app = Router::new()
        .route("/{*path}", get(release_file_handler))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let join = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    ReleaseServer {
        url: format!("http://{addr}"),
        requests,
        join,
    }
}

async fn release_file_handler(
    State(state): State<ReleaseState>,
    AxumPath(path): AxumPath<String>,
) -> Response {
    let key = format!("/{path}");
    state.requests.lock().unwrap().push(key.clone());
    if let Some(bytes) = state.files.get(&key) {
        (StatusCode::OK, bytes.clone()).into_response()
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}

fn make_tar_gz_with_binary(binary: &[u8]) -> Vec<u8> {
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut builder = tar::Builder::new(encoder);
    append_tar_file(&mut builder, "opensui", binary, 0o755);
    let encoder = builder.into_inner().unwrap();
    encoder.finish().unwrap()
}

fn append_tar_file<W: Write>(builder: &mut tar::Builder<W>, path: &str, bytes: &[u8], mode: u32) {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Regular);
    header.set_size(bytes.len() as u64);
    header.set_mode(mode);
    header.set_mtime(1_700_000_000);
    header.set_cksum();
    builder.append_data(&mut header, path, bytes).unwrap();
}

fn make_tar_gz_with_symlink(binary: &[u8]) -> Vec<u8> {
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut builder = tar::Builder::new(encoder);
    append_tar_file(&mut builder, "opensui", binary, 0o755);
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Symlink);
    header.set_size(0);
    header.set_mode(0o777);
    header.set_mtime(1_700_000_000);
    header.set_cksum();
    builder
        .append_link(&mut header, "evil-link", "/tmp/opensui-evil-target")
        .unwrap();
    let encoder = builder.into_inner().unwrap();
    encoder.finish().unwrap()
}

fn make_zip_with_binary(binary: &[u8]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .start_file(
            "opensui.exe",
            zip::write::SimpleFileOptions::default().unix_permissions(0o755),
        )
        .unwrap();
    writer.write_all(binary).unwrap();
    writer.finish().unwrap().into_inner()
}

fn make_zip_with_path_traversal() -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .start_file("../evil.txt", zip::write::SimpleFileOptions::default())
        .unwrap();
    writer.write_all(b"zip-slip").unwrap();
    writer.finish().unwrap().into_inner()
}

fn target_triple() -> &'static str {
    target_triple_for(std::env::consts::OS, std::env::consts::ARCH)
}

fn update_options(
    server: &ReleaseServer,
    target_executable: std::path::PathBuf,
    target_version: Option<String>,
    check_only: bool,
) -> SelfUpdateOptions {
    SelfUpdateOptions {
        current_version: "0.1.0".to_string(),
        target_version,
        repository: DEFAULT_RELEASE_REPOSITORY.to_string(),
        release_base_url: Some(server.url.clone()),
        target_executable,
        check_only,
    }
}

fn release_archive_and_manifest(binary: &[u8]) -> (String, Vec<u8>, Vec<u8>) {
    let archive_name = archive_file_name("v0.2.0", target_triple());
    let kind = archive_kind_for_triple(target_triple());
    let archive = match kind {
        ArchiveKind::TarGz => make_tar_gz_with_binary(binary),
        ArchiveKind::Zip => make_zip_with_binary(binary),
    };
    let manifest = format!("{}  {}\n", sha256_hex(&archive), archive_name).into_bytes();
    (archive_name, archive, manifest)
}

fn update_target_path(temp: &tempfile::TempDir) -> std::path::PathBuf {
    if cfg!(windows) {
        temp.path().join("opensui.exe")
    } else {
        temp.path().join("opensui")
    }
}

fn updated_binary_payload() -> &'static [u8] {
    if cfg!(windows) {
        b"opensui-test-v2-windows-binary"
    } else {
        b"#!/bin/sh\necho opensui-test-v2\n"
    }
}

#[tokio::test]
async fn loopback_release_update_verifies_extracts_and_installs_executable_atomically() {
    let new_binary = updated_binary_payload();
    let (archive_name, archive, manifest) = release_archive_and_manifest(new_binary);
    let tag = "v0.2.0";
    let files = HashMap::from([
        (format!("/{tag}/SHA256SUMS.txt"), manifest),
        (format!("/{tag}/{archive_name}"), archive),
    ]);
    let server = spawn_release_server(files).await;
    let temp = tempfile::tempdir().unwrap();
    let target = update_target_path(&temp);
    std::fs::write(&target, b"opensui-test-v1").unwrap();

    let options = update_options(&server, target.clone(), Some(tag.to_string()), false);
    let outcome = perform_self_update(&options).await.unwrap();
    assert!(outcome.updated);
    assert_eq!(outcome.check.target_version, tag);
    assert_eq!(outcome.installed_bytes, new_binary.len());
    assert_eq!(std::fs::read(&target).unwrap(), new_binary);

    #[cfg(unix)]
    {
        let output = std::process::Command::new(&target).output().unwrap();
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "opensui-test-v2"
        );

        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }
    assert!(!std::fs::read_dir(temp.path()).unwrap().any(|entry| entry
        .unwrap()
        .file_name()
        .to_string_lossy()
        .contains("opensui-update")));

    let requests = server.requests.lock().unwrap().clone();
    assert!(requests.contains(&format!("/{tag}/SHA256SUMS.txt")));
    assert!(requests.contains(&format!("/{tag}/{archive_name}")));
}

#[tokio::test]
async fn tampered_archive_fails_closed_and_leaves_original_binary_untouched() {
    let valid_binary = b"valid-binary-payload";
    let (archive_name, mut archive, manifest) = release_archive_and_manifest(valid_binary);
    archive.push(0x42);
    let tag = "v0.2.0";
    let files = HashMap::from([
        (format!("/{tag}/SHA256SUMS.txt"), manifest),
        (format!("/{tag}/{archive_name}"), archive),
    ]);
    let server = spawn_release_server(files).await;
    let temp = tempfile::tempdir().unwrap();
    let target = update_target_path(&temp);
    let original = b"original-binary-payload";
    std::fs::write(&target, original).unwrap();

    let options = update_options(&server, target.clone(), Some(tag.to_string()), false);
    let err = perform_self_update(&options).await.unwrap_err();
    assert!(
        err.to_string().contains("sha256 mismatch"),
        "unexpected error: {err}"
    );
    assert_eq!(std::fs::read(&target).unwrap(), original);
}

#[tokio::test]
async fn missing_checksum_entry_fails_before_replacing_binary() {
    let valid_binary = b"valid-binary-payload";
    let (archive_name, archive, _) = release_archive_and_manifest(valid_binary);
    let tag = "v0.2.0";
    let files = HashMap::from([
        (
            format!("/{tag}/SHA256SUMS.txt"),
            format!("{}  other-file.tar.gz\n", "0".repeat(64)).into_bytes(),
        ),
        (format!("/{tag}/{archive_name}"), archive),
    ]);
    let server = spawn_release_server(files).await;
    let temp = tempfile::tempdir().unwrap();
    let target = update_target_path(&temp);
    std::fs::write(&target, b"original").unwrap();

    let options = update_options(&server, target.clone(), Some(tag.to_string()), false);
    let err = perform_self_update(&options).await.unwrap_err();
    assert!(
        err.to_string().contains("does not contain an entry"),
        "unexpected error: {err}"
    );
    assert_eq!(std::fs::read(&target).unwrap(), b"original");
}

#[tokio::test]
async fn check_only_uses_loopback_latest_metadata_without_downloading_assets() {
    let files = HashMap::from([(
        "/latest.json".to_string(),
        br#"{"tag_name":"v0.3.0"}"#.to_vec(),
    )]);
    let server = spawn_release_server(files).await;
    let temp = tempfile::tempdir().unwrap();
    let target = update_target_path(&temp);
    std::fs::write(&target, b"original").unwrap();

    let options = update_options(&server, target.clone(), None, true);
    let outcome = perform_self_update(&options).await.unwrap();
    assert!(outcome.checked_only);
    assert!(!outcome.updated);
    assert_eq!(outcome.check.target_version, "v0.3.0");
    assert!(outcome.check.update_available);
    assert_eq!(std::fs::read(&target).unwrap(), b"original");
    let requests = server.requests.lock().unwrap().clone();
    assert_eq!(requests, vec!["/latest.json".to_string()]);
}

#[test]
fn zip_slip_entries_are_rejected_fail_closed() {
    let zip = make_zip_with_path_traversal();
    let err = extract_release_binary(&zip, ArchiveKind::Zip, "opensui.exe").unwrap_err();
    assert!(
        err.to_string().contains("path traversal") || err.to_string().contains("unsafe archive"),
        "unexpected error: {err}"
    );
}

#[test]
fn symlink_tar_entries_are_rejected_even_with_a_valid_binary_present() {
    let tar = make_tar_gz_with_symlink(b"#!/bin/sh\necho valid\n");
    let err = extract_release_binary(&tar, ArchiveKind::TarGz, "opensui").unwrap_err();
    assert!(
        err.to_string().contains("links are rejected"),
        "unexpected error: {err}"
    );
}

#[test]
fn tar_extraction_reads_only_the_top_level_expected_binary() {
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut builder = tar::Builder::new(encoder);
    append_tar_file(&mut builder, "opensui", b"expected-binary", 0o755);
    append_tar_file(
        &mut builder,
        "docs/readme.txt",
        b"must not be extracted",
        0o644,
    );
    let archive = builder.into_inner().unwrap().finish().unwrap();
    let extracted = extract_release_binary(&archive, ArchiveKind::TarGz, "opensui").unwrap();
    assert_eq!(extracted, b"expected-binary");
}

#[tokio::test]
async fn newer_dev_build_is_not_offered_a_downgrade_but_explicit_version_allows_one() {
    let files = HashMap::from([(
        "/latest.json".to_string(),
        br#"{"tag_name":"v0.3.0"}"#.to_vec(),
    )]);
    let server = spawn_release_server(files).await;
    let temp = tempfile::tempdir().unwrap();
    let target = update_target_path(&temp);
    std::fs::write(&target, b"original").unwrap();

    let mut options = update_options(&server, target.clone(), None, true);
    options.current_version = "0.4.0-dev.1+dirty".to_string();
    let outcome = perform_self_update(&options).await.unwrap();
    assert!(!outcome.check.update_available);

    let mut options = update_options(&server, target, Some("v0.2.0".to_string()), true);
    options.current_version = "0.3.0".to_string();
    let outcome = perform_self_update(&options).await.unwrap();
    assert!(outcome.check.update_available);
}

#[tokio::test]
async fn build_metadata_does_not_make_the_same_release_look_like_an_update() {
    let files = HashMap::from([(
        "/latest.json".to_string(),
        br#"{"tag_name":"v0.3.0"}"#.to_vec(),
    )]);
    let server = spawn_release_server(files).await;
    let temp = tempfile::tempdir().unwrap();
    let target = update_target_path(&temp);
    std::fs::write(&target, b"original").unwrap();

    let mut options = update_options(&server, target, None, true);
    options.current_version = "0.3.0+localbuild".to_string();
    let outcome = perform_self_update(&options).await.unwrap();
    assert!(!outcome.check.update_available);
}

#[tokio::test]
async fn package_manager_owned_binary_fails_before_mutating_or_downloading() {
    let server = spawn_release_server(HashMap::new()).await;
    let temp = tempfile::tempdir().unwrap();
    let target = temp
        .path()
        .join("homebrew")
        .join("Cellar")
        .join("opensui")
        .join("0.1.0")
        .join("bin")
        .join("opensui");
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, b"brew-owned").unwrap();
    let mut options = update_options(&server, target.clone(), Some("v0.2.0".to_string()), false);
    options.current_version = "0.1.0".to_string();
    let err = perform_self_update(&options).await.unwrap_err();
    assert!(err.to_string().contains("brew upgrade opensui"), "{err}");
    assert_eq!(std::fs::read(&target).unwrap(), b"brew-owned");
    assert!(server.requests.lock().unwrap().is_empty());
}
