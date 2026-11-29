use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, HeaderValue, Method, Request, StatusCode};
use axum::response::Response;

include!(concat!(env!("OUT_DIR"), "/embedded_web_ui.rs"));

pub fn embedded_web_ui_available() -> bool {
    cfg!(feature = "embed-web-ui") && !EMBEDDED_WEB_UI_FILES.is_empty()
}

pub fn resolve_web_dist_dir(data_dir: Option<&Path>) -> Option<PathBuf> {
    if let Some(candidate) = std::env::var("OPENSUI_WEB_DIST")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from)
        .filter(|path| path.join("index.html").is_file())
    {
        return Some(candidate);
    }

    if embedded_web_ui_available() {
        return None;
    }

    let repository_dist = PathBuf::from("./apps/web-ui/dist");
    if repository_dist.join("index.html").is_file() {
        return Some(repository_dist);
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            let installed_dist = exe_dir
                .join("..")
                .join("share")
                .join("opensui")
                .join("web-ui");
            if installed_dist.join("index.html").is_file() {
                return Some(installed_dist);
            }
        }
    }

    if let Some(data_dir) = data_dir {
        let data_dist = data_dir.join("web-ui");
        if data_dist.join("index.html").is_file() {
            return Some(data_dist);
        }
    }

    None
}

pub(crate) async fn embedded_web_ui_fallback(req: Request<Body>) -> Response {
    if !matches!(req.method(), &Method::GET | &Method::HEAD) {
        return empty_response(StatusCode::NOT_FOUND);
    }
    let raw_path = req.uri().path().to_string();
    if is_reserved_control_plane_path(&raw_path) {
        return empty_response(StatusCode::NOT_FOUND);
    }
    let Some(normalized) = normalize_embedded_path(&raw_path) else {
        return empty_response(StatusCode::NOT_FOUND);
    };

    let mut key = normalized.clone();
    let mut spa_fallback = false;
    if embedded_asset(&key).is_none() {
        if !should_use_spa_fallback(&req, &normalized) {
            return empty_response(StatusCode::NOT_FOUND);
        }
        key = "index.html".to_string();
        spa_fallback = true;
    }
    let Some(bytes) = embedded_asset(&key) else {
        return empty_response(StatusCode::NOT_FOUND);
    };
    embedded_asset_response(&key, bytes, req.method() == Method::HEAD, spa_fallback)
}

enum DiskAssetResolution {
    File(PathBuf),
    Missing,
    Rejected,
}

pub(crate) async fn disk_web_ui_fallback(req: Request<Body>, dist_root: Arc<PathBuf>) -> Response {
    if !matches!(req.method(), &Method::GET | &Method::HEAD) {
        return empty_response(StatusCode::NOT_FOUND);
    }
    let raw_path = req.uri().path().to_string();
    if is_reserved_control_plane_path(&raw_path) {
        return empty_response(StatusCode::NOT_FOUND);
    }
    let Some(normalized) = normalize_embedded_path(&raw_path) else {
        return empty_response(StatusCode::NOT_FOUND);
    };
    let Ok(dist_root) = tokio::fs::canonicalize(dist_root.as_ref()).await else {
        return empty_response(StatusCode::NOT_FOUND);
    };
    let root_is_dir = tokio::fs::metadata(&dist_root)
        .await
        .map(|metadata| metadata.is_dir())
        .unwrap_or(false);
    if !root_is_dir {
        return empty_response(StatusCode::NOT_FOUND);
    }

    let mut key = normalized.clone();
    let mut spa_fallback = false;
    let file = match resolve_disk_asset(&dist_root, &key).await {
        DiskAssetResolution::File(path) => Some(path),
        DiskAssetResolution::Rejected => return empty_response(StatusCode::NOT_FOUND),
        DiskAssetResolution::Missing => {
            if !should_use_spa_fallback(&req, &normalized) {
                return empty_response(StatusCode::NOT_FOUND);
            }
            key = "index.html".to_string();
            spa_fallback = true;
            match resolve_disk_asset(&dist_root, &key).await {
                DiskAssetResolution::File(path) => Some(path),
                DiskAssetResolution::Missing | DiskAssetResolution::Rejected => None,
            }
        }
    };
    let Some(file) = file else {
        return empty_response(StatusCode::NOT_FOUND);
    };
    disk_asset_response(&key, &file, req.method() == Method::HEAD, spa_fallback).await
}

async fn resolve_disk_asset(dist_root: &Path, normalized: &str) -> DiskAssetResolution {
    let candidate = dist_root.join(normalized);
    let metadata = match tokio::fs::symlink_metadata(&candidate).await {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return DiskAssetResolution::Missing
        }
        Err(_) => return DiskAssetResolution::Rejected,
    };
    if metadata.file_type().is_dir() {
        return DiskAssetResolution::Missing;
    }
    let canonical = match tokio::fs::canonicalize(&candidate).await {
        Ok(path) => path,
        Err(err)
            if err.kind() == std::io::ErrorKind::NotFound && metadata.file_type().is_symlink() =>
        {
            return DiskAssetResolution::Rejected
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return DiskAssetResolution::Missing
        }
        Err(_) => return DiskAssetResolution::Rejected,
    };
    if !canonical.starts_with(dist_root) {
        return DiskAssetResolution::Rejected;
    }
    match tokio::fs::metadata(&canonical).await {
        Ok(metadata) if metadata.is_file() => DiskAssetResolution::File(canonical),
        Ok(_) => DiskAssetResolution::Missing,
        Err(_) => DiskAssetResolution::Rejected,
    }
}

async fn disk_asset_response(key: &str, path: &Path, head: bool, spa_fallback: bool) -> Response {
    let bytes = match tokio::fs::read(path).await {
        Ok(bytes) => bytes,
        Err(_) => return empty_response(StatusCode::NOT_FOUND),
    };
    let body = if head {
        Body::empty()
    } else {
        Body::from(bytes.clone())
    };
    let mut response = Response::new(body);
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(content_type_for_path(key)) {
        headers.insert(header::CONTENT_TYPE, value);
    }
    if let Ok(value) = HeaderValue::from_str(&bytes.len().to_string()) {
        headers.insert(header::CONTENT_LENGTH, value);
    }
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    let cache = if key == "index.html" || key == "sw.js" || spa_fallback {
        "no-cache"
    } else if key.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "public, max-age=3600"
    };
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    response
}

fn embedded_asset(key: &str) -> Option<&'static [u8]> {
    EMBEDDED_WEB_UI_FILES
        .binary_search_by(|(candidate, _)| (*candidate).cmp(key))
        .ok()
        .map(|index| EMBEDDED_WEB_UI_FILES[index].1)
}

fn embedded_asset_response(
    key: &str,
    bytes: &'static [u8],
    head: bool,
    spa_fallback: bool,
) -> Response {
    let body = if head {
        Body::empty()
    } else {
        Body::from(bytes)
    };
    let mut response = Response::new(body);
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(content_type_for_path(key)) {
        headers.insert(header::CONTENT_TYPE, value);
    }
    if let Ok(value) = HeaderValue::from_str(&bytes.len().to_string()) {
        headers.insert(header::CONTENT_LENGTH, value);
    }
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    let cache = if key == "index.html" || key == "sw.js" || spa_fallback {
        "no-cache"
    } else if key.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "public, max-age=3600"
    };
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    response
}

fn empty_response(status: StatusCode) -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response
}

fn should_use_spa_fallback(req: &Request<Body>, normalized: &str) -> bool {
    if normalized == "index.html" || normalized.starts_with("assets/") {
        return false;
    }
    let leaf = normalized.rsplit('/').next().unwrap_or(normalized);
    if !leaf.contains('.') {
        return true;
    }
    req.headers()
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .map(|accept| {
            accept.split(',').any(|entry| {
                entry
                    .split(';')
                    .next()
                    .map(str::trim)
                    .is_some_and(|mime| mime.eq_ignore_ascii_case("text/html"))
            })
        })
        .unwrap_or(false)
}

fn is_reserved_control_plane_path(path: &str) -> bool {
    path == "/api"
        || path.starts_with("/api/")
        || path == "/ws"
        || path.starts_with("/ws/")
        || path == "/mcp"
        || path.starts_with("/mcp/")
        || path == "/routines"
        || path.starts_with("/routines/")
}

pub(crate) fn normalize_embedded_path(raw_path: &str) -> Option<String> {
    let decoded = percent_decode_path(raw_path)?;
    let without_leading = decoded.trim_start_matches('/');
    if without_leading.contains('\0') || without_leading.contains('\\') {
        return None;
    }
    let mut parts = Vec::new();
    for part in without_leading.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return None;
        }
        parts.push(part);
    }
    if parts.is_empty() {
        return Some("index.html".to_string());
    }
    Some(parts.join("/"))
}

fn percent_decode_path(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return None;
            }
            let high = hex_value(bytes[index + 1])?;
            let low = hex_value(bytes[index + 2])?;
            decoded.push((high << 4) | low);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn content_type_for_path(path: &str) -> &'static str {
    let extension = path
        .rsplit('/')
        .next()
        .and_then(|leaf| leaf.rsplit_once('.'))
        .map(|(_, extension)| extension)
        .unwrap_or("")
        .to_ascii_lowercase();
    match extension.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "webp" => "image/webp",
        "woff2" => "font/woff2",
        "wasm" => "application/wasm",
        "webmanifest" => "application/manifest+json",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalized_paths_strip_leading_slashes_and_reject_traversal() {
        assert_eq!(normalize_embedded_path("/"), Some("index.html".into()));
        assert_eq!(
            normalize_embedded_path("//assets/app.js"),
            Some("assets/app.js".into())
        );
        assert_eq!(
            normalize_embedded_path("/a/./b.txt"),
            Some("a/b.txt".into())
        );
        assert_eq!(normalize_embedded_path("/../secret"), None);
        assert_eq!(normalize_embedded_path("/%2e%2e/secret"), None);
        assert_eq!(normalize_embedded_path("/a\\b"), None);
        assert_eq!(normalize_embedded_path("/bad%zz"), None);
    }

    #[test]
    fn content_types_cover_web_assets() {
        assert_eq!(
            content_type_for_path("index.html"),
            "text/html; charset=utf-8"
        );
        assert_eq!(
            content_type_for_path("assets/app.mjs"),
            "text/javascript; charset=utf-8"
        );
        assert_eq!(
            content_type_for_path("assets/app.css"),
            "text/css; charset=utf-8"
        );
        assert_eq!(
            content_type_for_path("app.webmanifest"),
            "application/manifest+json"
        );
        assert_eq!(
            content_type_for_path("data.bin"),
            "application/octet-stream"
        );
    }
}
