use std::collections::HashSet;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

use ignore::WalkBuilder;

use crate::error::{IndexError, IndexResult};
use crate::types::{FileInventory, RepoFreshness, RepoScan};

const DEFAULT_MAX_SIGNATURE_ENTRIES: usize = 512;

/// L0 zero-LLM repository scanner: ignore-aware inventory, BLAKE3 content hashes,
/// language classification, generated/vendor detection, and bounded freshness probes
/// without any external API.
#[derive(Debug, Clone)]
pub struct RepoScanner {
    max_hash_file_bytes: u64,
    max_signature_entries: usize,
}

impl Default for RepoScanner {
    fn default() -> Self {
        Self {
            max_hash_file_bytes: 64 * 1024 * 1024,
            max_signature_entries: DEFAULT_MAX_SIGNATURE_ENTRIES,
        }
    }
}

impl RepoScanner {
    pub fn new(max_hash_file_bytes: u64) -> Self {
        Self {
            max_hash_file_bytes,
            ..Self::default()
        }
    }

    pub fn with_max_signature_entries(mut self, max_signature_entries: usize) -> Self {
        self.max_signature_entries = max_signature_entries.max(1);
        self
    }

    pub fn scan(&self, root: impl AsRef<Path>) -> IndexResult<RepoScan> {
        let root = root.as_ref().canonicalize()?;
        let mut errors = Vec::new();
        let mut relative_files = self.walk_files(&root, &mut errors);
        relative_files.sort();
        relative_files.dedup();

        let mut files = Vec::new();
        for relative in relative_files {
            if is_ignored_path(&relative) {
                continue;
            }
            let absolute = root.join(&relative);
            match self.inventory_file(&root, &absolute, &relative) {
                Ok(Some(file)) => files.push(file),
                Ok(None) => {}
                Err(err) => errors.push(format!("{}: {err}", relative.display())),
            }
        }

        let freshness = match self.freshness_probe(&root) {
            Ok(freshness) => freshness,
            Err(_) => {
                errors.push(
                    "freshness probe failed; persisted index reuse is disabled for this scan"
                        .to_string(),
                );
                RepoFreshness {
                    indexed_branch: "worktree".to_string(),
                    head_sha: None,
                    tree_signature: blake3::hash(b"opensui-index-incomplete-freshness")
                        .to_hex()
                        .to_string(),
                    is_git: false,
                    complete: false,
                    signature_entries: 0,
                }
            }
        };
        let branch = freshness.indexed_branch.clone();
        let head_sha = freshness.head_sha.clone().unwrap_or_else(|| {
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
            freshness,
            files,
            errors,
        })
    }

    /// Compute the persisted-index freshness identity without parsing or chunking the tree.
    ///
    /// Git repositories use HEAD plus a bounded signature of status entries and path metadata.
    /// Non-git directories use a bounded metadata walk. Oversized/incomplete signatures are
    /// deliberately marked incomplete and must not be reused as proof of freshness.
    pub fn freshness_probe(&self, root: impl AsRef<Path>) -> IndexResult<RepoFreshness> {
        let root = root.as_ref().canonicalize()?;
        if is_git_worktree(&root) {
            self.git_freshness_probe(&root)
        } else {
            self.mtime_freshness_probe(&root)
        }
    }

    fn git_freshness_probe(&self, root: &Path) -> IndexResult<RepoFreshness> {
        let indexed_branch = git_stdout(root, &["branch", "--show-current"])
            .filter(|branch| !branch.is_empty())
            .unwrap_or_else(|| "worktree".to_string());
        let head_sha = git_stdout(root, &["rev-parse", "HEAD"]).filter(|sha| !sha.is_empty());
        let output = Command::new("git")
            .arg("-C")
            .arg(root)
            .args([
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--",
                ".",
                ":(exclude).opensui/wiki",
            ])
            .output()
            .map_err(|err| IndexError::Git(format!("failed to execute git status: {err}")))?;
        if !output.status.success() {
            return Err(IndexError::Git(
                String::from_utf8_lossy(&output.stderr).trim().to_string(),
            ));
        }

        let paths: Vec<String> = parse_porcelain_z_paths(&output.stdout)
            .into_iter()
            .filter(|relative| !is_ignored_path(Path::new(relative)))
            .collect();
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"opensui-index-freshness-git-v1\0");
        for relative in &paths {
            hasher.update(relative.as_bytes());
            hasher.update(b"\0");
        }
        let complete = paths.len() <= self.max_signature_entries;
        for relative in paths.iter().take(self.max_signature_entries) {
            add_metadata_signature(&mut hasher, root, relative);
        }
        Ok(RepoFreshness {
            indexed_branch,
            head_sha,
            tree_signature: hasher.finalize().to_hex().to_string(),
            is_git: true,
            complete,
            signature_entries: paths.len(),
        })
    }

    fn mtime_freshness_probe(&self, root: &Path) -> IndexResult<RepoFreshness> {
        let mut walk_errors = Vec::new();
        let mut paths = self
            .walk_files(root, &mut walk_errors)
            .into_iter()
            .map(|path| path.to_string_lossy().replace('\\', "/"))
            .collect::<Vec<_>>();
        paths.sort();
        paths.dedup();

        let mut hasher = blake3::Hasher::new();
        hasher.update(b"opensui-index-freshness-mtime-v1\0");
        let complete = walk_errors.is_empty() && paths.len() <= self.max_signature_entries;
        for relative in paths.iter().take(self.max_signature_entries) {
            add_metadata_signature(&mut hasher, root, relative);
        }
        Ok(RepoFreshness {
            indexed_branch: "worktree".to_string(),
            head_sha: None,
            tree_signature: hasher.finalize().to_hex().to_string(),
            is_git: false,
            complete,
            signature_entries: paths.len(),
        })
    }

    fn walk_files(&self, root: &Path, errors: &mut Vec<String>) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let root_for_filter = root.to_path_buf();
        let mut builder = WalkBuilder::new(root);
        builder
            .hidden(false)
            .ignore(true)
            .git_ignore(true)
            .git_global(true)
            .git_exclude(true)
            .parents(true)
            .require_git(false)
            .follow_links(false);
        builder.filter_entry(move |entry| {
            if entry.depth() == 0 {
                return true;
            }
            let relative = entry
                .path()
                .strip_prefix(&root_for_filter)
                .unwrap_or_else(|_| entry.path());
            !is_ignored_path(relative)
        });

        for entry in builder.build() {
            let entry = match entry {
                Ok(entry) => entry,
                Err(err) => {
                    errors.push(format!("walk error: {err}"));
                    continue;
                }
            };
            let Some(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() || !file_type.is_file() {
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
        let metadata = std::fs::symlink_metadata(absolute)?;
        if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
            return Ok(None);
        }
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

fn is_git_worktree(root: &Path) -> bool {
    git_stdout(root, &["rev-parse", "--is-inside-work-tree"]).as_deref() == Some("true")
}

fn git_stdout(root: &Path, args: &[&str]) -> Option<String> {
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

fn parse_porcelain_z_paths(bytes: &[u8]) -> Vec<String> {
    let mut paths = Vec::new();
    let mut expect_rename_partner = false;
    for part in bytes.split(|byte| *byte == 0) {
        if part.is_empty() {
            continue;
        }
        if expect_rename_partner {
            paths.push(String::from_utf8_lossy(part).to_string());
            expect_rename_partner = false;
            continue;
        }
        if part.len() >= 3 && part[2] == b' ' {
            let status = &part[..2];
            paths.push(String::from_utf8_lossy(&part[3..]).to_string());
            expect_rename_partner = status.contains(&b'R') || status.contains(&b'C');
        } else {
            paths.push(String::from_utf8_lossy(part).to_string());
        }
    }
    paths.sort();
    paths.dedup();
    paths
}

fn add_metadata_signature(hasher: &mut blake3::Hasher, root: &Path, relative: &str) {
    let path = root.join(relative);
    let Ok(metadata) = std::fs::symlink_metadata(&path) else {
        hasher.update(b"missing\0");
        hasher.update(relative.as_bytes());
        hasher.update(b"\0");
        return;
    };
    let modified_nanos = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    hasher.update(relative.as_bytes());
    hasher.update(b"\0");
    hasher.update(&metadata.len().to_le_bytes());
    hasher.update(&modified_nanos.to_le_bytes());
    hasher.update(&[u8::from(metadata.file_type().is_symlink())]);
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
    let mut prev_opensui = false;
    for component in path.components() {
        if let Component::Normal(name) = component {
            let s = name.to_str();
            if matches!(s, Some(".git" | "target" | "node_modules")) {
                return true;
            }
            if prev_opensui && s == Some("wiki") {
                return true;
            }
            prev_opensui = s == Some(".opensui");
        } else {
            prev_opensui = false;
        }
    }
    false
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
    fn respects_root_and_nested_gitignore_files_without_git_metadata() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir_all(root.join("src/nested/deeper")).unwrap();
        fs::write(root.join(".gitignore"), "root-ignored.rs\n").unwrap();
        fs::write(root.join("src/.gitignore"), "nested/\n").unwrap();
        fs::write(root.join("root-ignored.rs"), "pub fn ignored() {}\n").unwrap();
        fs::write(root.join("src/nested/ignored.rs"), "pub fn ignored() {}\n").unwrap();
        fs::write(
            root.join("src/nested/deeper/also_ignored.rs"),
            "pub fn ignored() {}\n",
        )
        .unwrap();
        fs::write(root.join("src/kept.rs"), "pub fn kept() {}\n").unwrap();

        let scan = RepoScanner::default().scan(root).unwrap();
        let paths = scan
            .files
            .iter()
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>();
        assert!(paths.contains(&"src/kept.rs"));
        assert!(!paths.contains(&"root-ignored.rs"));
        assert!(!paths.contains(&"src/nested/ignored.rs"));
        assert!(!paths.contains(&"src/nested/deeper/also_ignored.rs"));
    }

    #[cfg(unix)]
    #[test]
    fn never_includes_symlinked_files_or_directories() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir_all(root.join("real")).unwrap();
        fs::write(root.join("real/kept.rs"), "pub fn kept() {}\n").unwrap();
        fs::write(root.join("outside.rs"), "pub fn outside() {}\n").unwrap();
        symlink(root.join("real/kept.rs"), root.join("linked.rs")).unwrap();
        symlink(root.join("real"), root.join("linked-dir")).unwrap();

        let scan = RepoScanner::default().scan(root).unwrap();
        let paths = scan
            .files
            .iter()
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>();
        assert!(paths.contains(&"real/kept.rs"));
        assert!(!paths.contains(&"linked.rs"));
        assert!(!paths.iter().any(|path| path.starts_with("linked-dir/")));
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
