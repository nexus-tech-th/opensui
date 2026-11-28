use std::collections::HashSet;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use walkdir::WalkDir;

use crate::error::{IndexError, IndexResult};
use crate::types::{FileInventory, RepoScan};

/// L0 zero-LLM repository scanner: git-aware inventory, BLAKE3 content hashes,
/// language classification, and generated/vendor detection without any external API.
#[derive(Debug, Clone)]
pub struct RepoScanner {
    max_hash_file_bytes: u64,
}

impl Default for RepoScanner {
    fn default() -> Self {
        Self {
            max_hash_file_bytes: 64 * 1024 * 1024,
        }
    }
}

impl RepoScanner {
    pub fn new(max_hash_file_bytes: u64) -> Self {
        Self {
            max_hash_file_bytes,
        }
    }

    pub fn scan(&self, root: impl AsRef<Path>) -> IndexResult<RepoScan> {
        let root = root.as_ref().canonicalize()?;
        let mut errors = Vec::new();
        let mut relative_files = self.git_ls_files(&root).unwrap_or_default();
        if relative_files.is_empty() {
            relative_files = self.walk_files(&root, &mut errors);
        }
        relative_files.sort();
        relative_files.dedup();

        let mut files = Vec::new();
        for relative in relative_files {
            if is_ignored_path(&relative) {
                continue;
            }
            let absolute = root.join(&relative);
            if !absolute.is_file() {
                continue;
            }
            match self.inventory_file(&root, &absolute, &relative) {
                Ok(Some(file)) => files.push(file),
                Ok(None) => {}
                Err(err) => errors.push(format!("{}: {err}", relative.display())),
            }
        }

        let branch = git_stdout(&root, ["branch", "--show-current"])
            .filter(|branch| !branch.is_empty())
            .unwrap_or_else(|| "worktree".to_string());
        let head_sha = git_stdout(&root, ["rev-parse", "HEAD"]).unwrap_or_else(|| {
            let mut hasher = blake3::Hasher::new();
            for file in &files {
                hasher.update(file.path.as_bytes());
                hasher.update(file.content_hash.as_bytes());
            }
            format!("nogit_{}", hasher.finalize().to_hex())
        });

        Ok(RepoScan {
            root,
            indexed_branch: branch,
            head_sha,
            files,
            errors,
        })
    }

    fn git_ls_files(&self, root: &Path) -> IndexResult<Vec<PathBuf>> {
        let output = Command::new("git")
            .arg("-C")
            .arg(root)
            .args([
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
            ])
            .output()
            .map_err(|err| IndexError::Git(format!("failed to execute git ls-files: {err}")))?;
        if !output.status.success() {
            return Err(IndexError::Git(
                String::from_utf8_lossy(&output.stderr).trim().to_string(),
            ));
        }
        Ok(output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|part| !part.is_empty())
            .filter_map(|part| std::str::from_utf8(part).ok())
            .map(PathBuf::from)
            .collect())
    }

    fn walk_files(&self, root: &Path, errors: &mut Vec<String>) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for entry in WalkDir::new(root).follow_links(false) {
            let entry = match entry {
                Ok(entry) => entry,
                Err(err) => {
                    errors.push(format!("walk error: {err}"));
                    continue;
                }
            };
            if !entry.file_type().is_file() {
                continue;
            }
            let Ok(relative) = entry.path().strip_prefix(root) else {
                continue;
            };
            if !is_ignored_path(relative) {
                out.push(relative.to_path_buf());
            }
        }
        out
    }

    fn inventory_file(
        &self,
        root: &Path,
        absolute: &Path,
        relative: &Path,
    ) -> IndexResult<Option<FileInventory>> {
        let metadata = std::fs::metadata(absolute)?;
        if metadata.len() > self.max_hash_file_bytes {
            return Ok(None);
        }
        let content_hash = hash_file_streaming(absolute)?;
        let prefix = read_prefix(absolute, 4096)?;
        let is_binary = prefix.contains(&0);
        let path_string = relative.to_string_lossy().replace('\\', "/");
        let language = classify_language(&path_string).map(str::to_string);
        let path_generated = is_generated_path(&path_string);
        let content_generated = !is_binary && generated_marker_present(&prefix);
        let is_vendored = is_vendored_path(&path_string);
        let package_path = find_package_manifest(root, relative)
            .map(|path| path.to_string_lossy().replace('\\', "/"));
        Ok(Some(FileInventory {
            path: path_string,
            language,
            size_bytes: metadata.len(),
            content_hash,
            is_generated: path_generated || content_generated,
            is_vendored,
            is_binary,
            package_path,
        }))
    }
}

fn git_stdout(root: &Path, args: [&str; 2]) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .ok()?;
    if output.status.success() {
        Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
    } else {
        None
    }
}

fn hash_file_streaming(path: &Path) -> IndexResult<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

fn read_prefix(path: &Path, bytes: usize) -> IndexResult<Vec<u8>> {
    let mut file = std::fs::File::open(path)?;
    let mut out = vec![0u8; bytes];
    let read = file.read(&mut out)?;
    out.truncate(read);
    Ok(out)
}

pub fn is_ignored_path(path: &Path) -> bool {
    path.components().any(|component| {
        matches!(
            component,
            Component::Normal(name)
                if matches!(name.to_str(), Some(".git" | "target" | "node_modules"))
        )
    })
}

pub fn classify_language(path: &str) -> Option<&'static str> {
    let lower = path.to_lowercase();
    if lower.ends_with(".rs") {
        Some("rust")
    } else if lower.ends_with(".ts") || lower.ends_with(".tsx") {
        Some("typescript")
    } else if lower.ends_with(".js")
        || lower.ends_with(".jsx")
        || lower.ends_with(".mjs")
        || lower.ends_with(".cjs")
    {
        Some("javascript")
    } else if lower.ends_with(".swift") {
        Some("swift")
    } else if lower.ends_with(".kt") || lower.ends_with(".kts") {
        Some("kotlin")
    } else if lower.ends_with(".py") {
        Some("python")
    } else if lower.ends_with(".go") {
        Some("go")
    } else {
        None
    }
}

fn is_generated_path(path: &str) -> bool {
    let lower = path.to_lowercase();
    lower.contains(".generated.")
        || lower.contains(".pb.")
        || lower.contains(".g.")
        || lower.ends_with(".min.js")
        || lower.ends_with("package-lock.json")
        || lower.ends_with("cargo.lock")
        || lower.contains("/generated/")
        || lower.contains("/gen/")
}

fn generated_marker_present(prefix: &[u8]) -> bool {
    let text = String::from_utf8_lossy(prefix).to_lowercase();
    text.contains("@generated") || text.contains("do not edit") || text.contains("generated by")
}

fn is_vendored_path(path: &str) -> bool {
    let lower = path.to_lowercase();
    lower.split('/').any(|part| {
        matches!(
            part,
            "vendor" | "vendored" | "third_party" | "third-party" | "external" | "pods"
        )
    })
}

fn find_package_manifest(root: &Path, relative: &Path) -> Option<PathBuf> {
    let mut dir = relative.parent();
    while let Some(current) = dir {
        for manifest in [
            "Cargo.toml",
            "package.json",
            "build.gradle.kts",
            "build.gradle",
            "go.mod",
            "pyproject.toml",
        ] {
            if root.join(current).join(manifest).is_file() {
                return Some(current.join(manifest));
            }
        }
        if current.as_os_str().is_empty() {
            break;
        }
        dir = current.parent();
    }
    for manifest in ["Cargo.toml", "package.json", "go.mod", "pyproject.toml"] {
        if root.join(manifest).is_file() {
            return Some(PathBuf::from(manifest));
        }
    }
    None
}

pub fn unique_languages(files: &[FileInventory]) -> HashSet<String> {
    files
        .iter()
        .filter_map(|file| file.language.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn scans_walked_files_hashes_languages_and_ignores_heavy_dirs() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("target/debug")).unwrap();
        fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
        fs::write(root.join("src/lib.rs"), "pub fn hello() {}\n").unwrap();
        fs::write(root.join("target/debug/out.rs"), "ignored").unwrap();
        fs::write(root.join("node_modules/pkg/index.js"), "ignored").unwrap();

        let scan = RepoScanner::default().scan(root).unwrap();
        assert_eq!(scan.files.len(), 1);
        assert_eq!(scan.files[0].path, "src/lib.rs");
        assert_eq!(scan.files[0].language.as_deref(), Some("rust"));
        assert_eq!(scan.files[0].content_hash.len(), 64);
        assert!(scan.head_sha.starts_with("nogit_"));
    }

    #[test]
    fn flags_generated_and_vendored_files() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir_all(root.join("src/generated")).unwrap();
        fs::create_dir_all(root.join("vendor/pkg")).unwrap();
        fs::write(
            root.join("src/generated/api.rs"),
            "// @generated\npub fn x() {}\n",
        )
        .unwrap();
        fs::write(root.join("vendor/pkg/lib.go"), "package pkg\n").unwrap();
        let scan = RepoScanner::default().scan(root).unwrap();
        let generated = scan
            .files
            .iter()
            .find(|f| f.path.contains("generated"))
            .unwrap();
        let vendored = scan
            .files
            .iter()
            .find(|f| f.path.contains("vendor"))
            .unwrap();
        assert!(generated.is_generated);
        assert!(vendored.is_vendored);
    }
}
