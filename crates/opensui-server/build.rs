use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

fn main() {
    if let Err(err) = run() {
        panic!("opensui-server embedded web UI build script failed: {err}");
    }
}

fn run() -> Result<(), String> {
    println!("cargo:rerun-if-env-changed=OPENSUI_EMBED_WEB_DIST");
    let out_dir = std::env::var("OUT_DIR").map_err(|err| err.to_string())?;
    let output = if std::env::var_os("CARGO_FEATURE_EMBED_WEB_UI").is_some() {
        generate_embedded_table()?
    } else {
        "pub(crate) static EMBEDDED_WEB_UI_FILES: &[(&str, &[u8])] = &[];\n".to_string()
    };
    let output_path = PathBuf::from(out_dir).join("embedded_web_ui.rs");
    std::fs::write(&output_path, output)
        .map_err(|err| format!("write {}: {err}", output_path.display()))?;
    Ok(())
}

fn generate_embedded_table() -> Result<String, String> {
    let manifest_dir =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").map_err(|err| err.to_string())?);
    let configured = std::env::var("OPENSUI_EMBED_WEB_DIST")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "../../apps/web-ui/dist".to_string());
    let configured_path = PathBuf::from(configured);
    let dist_path = if configured_path.is_absolute() {
        configured_path
    } else {
        manifest_dir.join(configured_path)
    };
    println!("cargo:rerun-if-changed={}", dist_path.display());
    let dist_root = std::fs::canonicalize(&dist_path).map_err(|err| {
        format!(
            "embedded web UI dist {} is unavailable: {err}",
            dist_path.display()
        )
    })?;
    if !dist_root.join("index.html").is_file() {
        return Err(format!(
            "embedded web UI dist {} does not contain index.html; build apps/web-ui first",
            dist_root.display()
        ));
    }

    let mut files = BTreeMap::new();
    walk_dist(&dist_root, &dist_root, &mut files)?;
    let mut generated =
        String::from("pub(crate) static EMBEDDED_WEB_UI_FILES: &[(&str, &[u8])] = &[\n");
    for (relative, source) in files {
        println!("cargo:rerun-if-changed={}", source.display());
        let source_string = source.to_str().ok_or_else(|| {
            format!(
                "embedded web UI path is not valid UTF-8: {}",
                source.display()
            )
        })?;
        generated.push_str(&format!(
            "    ({}, include_bytes!({})),\n",
            rust_string_literal(&relative),
            rust_string_literal(source_string)
        ));
    }
    generated.push_str("];\n");
    Ok(generated)
}

fn walk_dist(
    dir: &Path,
    dist_root: &Path,
    files: &mut BTreeMap<String, PathBuf>,
) -> Result<(), String> {
    let mut entries = std::fs::read_dir(dir)
        .map_err(|err| format!("read embedded web UI dir {}: {err}", dir.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| format!("read embedded web UI dir {}: {err}", dir.display()))?;
    entries.sort_by_key(|entry| entry.file_name());

    for entry in entries {
        let path = entry.path();
        println!("cargo:rerun-if-changed={}", path.display());
        let metadata = std::fs::symlink_metadata(&path)
            .map_err(|err| format!("inspect embedded web UI path {}: {err}", path.display()))?;
        let file_type = metadata.file_type();
        let source = if file_type.is_symlink() {
            let canonical = std::fs::canonicalize(&path).map_err(|err| {
                format!("resolve embedded web UI symlink {}: {err}", path.display())
            })?;
            if !canonical.starts_with(dist_root) {
                return Err(format!(
                    "embedded web UI symlink {} escapes the dist directory",
                    path.display()
                ));
            }
            if canonical.is_dir() {
                return Err(format!(
                    "embedded web UI directory symlink {} is unsupported",
                    path.display()
                ));
            }
            if !canonical.is_file() {
                continue;
            }
            canonical
        } else if file_type.is_dir() {
            walk_dist(&path, dist_root, files)?;
            continue;
        } else if file_type.is_file() {
            std::fs::canonicalize(&path)
                .map_err(|err| format!("resolve embedded web UI file {}: {err}", path.display()))?
        } else {
            continue;
        };

        let relative = normalized_relative_path(&path, dist_root)?;
        if files.insert(relative.clone(), source).is_some() {
            return Err(format!("duplicate embedded web UI asset path '{relative}'"));
        }
    }
    Ok(())
}

fn normalized_relative_path(path: &Path, dist_root: &Path) -> Result<String, String> {
    let relative = path.strip_prefix(dist_root).map_err(|_| {
        format!(
            "embedded web UI path {} escapes {}",
            path.display(),
            dist_root.display()
        )
    })?;
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => parts.push(
                part.to_str()
                    .ok_or_else(|| {
                        format!(
                            "embedded web UI path is not valid UTF-8: {}",
                            path.display()
                        )
                    })?
                    .to_string(),
            ),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("unsafe embedded web UI path {}", path.display()));
            }
        }
    }
    if parts.is_empty() {
        return Err(format!(
            "embedded web UI path {} does not name a file",
            path.display()
        ));
    }
    Ok(parts.join("/"))
}

fn rust_string_literal(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len() + 2);
    escaped.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            c if c.is_control() => escaped.push_str(&format!("\\u{{{:x}}}", c as u32)),
            c => escaped.push(c),
        }
    }
    escaped.push('"');
    escaped
}
