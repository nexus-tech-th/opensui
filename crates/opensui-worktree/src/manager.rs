use std::path::{Path, PathBuf};

use thiserror::Error;
use tokio::process::Command;
use uuid::Uuid;

use crate::checkpoints::{CheckpointManager, CheckpointResult};

#[derive(Debug, Error)]
pub enum WorktreeError {
    #[error("git command failed ({cmd}): {stderr}")]
    GitFailed { cmd: String, stderr: String },
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid git ref name: {0}")]
    InvalidGitRef(String),
    #[error("worktree at '{path}' has uncommitted changes; create a checkpoint or pass force=true before removing")]
    DirtyWorktree { path: String },
    #[error("worktree at '{path}' contains dirty or untracked excluded secret files that checkpoints cannot preserve: {}", files.join(", "))]
    DirtySecretFiles { path: String, files: Vec<String> },
}

#[derive(Debug, Clone)]
pub struct WorktreeHandle {
    pub repo_root: PathBuf,
    pub worktree_path: PathBuf,
    pub branch: String,
    pub base_ref: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorktreeCleanupMode {
    /// Never remove a dirty worktree.
    RefuseIfDirty,
    /// Capture a hidden checkpoint ref before removing a dirty worktree.
    CheckpointIfDirty,
    /// Explicit owner-approved destructive cleanup without a checkpoint.
    ForceWithApproval,
}

#[derive(Debug, Clone)]
pub struct WorktreeCleanupOutcome {
    pub checkpoint: Option<CheckpointResult>,
    pub removed_worktree: bool,
    pub branch_deleted: bool,
    pub branch_retained_reason: Option<String>,
}

pub(crate) fn validate_git_ref_name(ref_name: &str) -> Result<(), WorktreeError> {
    let reject = |reason: &str| Err(WorktreeError::InvalidGitRef(reason.to_string()));
    if ref_name.is_empty() {
        return reject("ref must not be empty");
    }
    if ref_name.starts_with('-') {
        return reject("ref must not start with '-'");
    }
    if ref_name.contains("..") || ref_name.contains("@{") {
        return reject("ref must not contain '..' or '@{' sequences");
    }
    if ref_name.starts_with('/')
        || ref_name.ends_with('/')
        || ref_name.ends_with('.')
        || ref_name.contains("//")
    {
        return reject("ref has invalid slash or trailing-dot structure");
    }
    if ref_name == "@" {
        return reject("bare '@' is not a valid ref");
    }
    if ref_name.chars().any(|ch| {
        ch.is_control()
            || ch.is_whitespace()
            || matches!(ch, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
    }) {
        return reject("ref contains forbidden whitespace, control, or glob characters");
    }
    if ref_name.split('/').any(|component| {
        component.is_empty() || component.starts_with('.') || component.ends_with(".lock")
    }) {
        return reject("ref contains an invalid path component");
    }
    Ok(())
}

fn is_checkpoint_excluded_secret_path(path: &str) -> bool {
    let normalized = path.replace('\\', "/");
    let file_name = normalized.rsplit('/').next().unwrap_or(&normalized);
    file_name == ".env"
        || file_name.starts_with(".env.")
        || file_name.ends_with(".pem")
        || file_name.ends_with(".key")
        || file_name.ends_with(".p12")
        || file_name.ends_with(".pfx")
        || file_name == "id_rsa"
        || file_name == "id_ed25519"
}

fn parse_porcelain_z_paths(output: &str) -> Vec<String> {
    let records: Vec<&str> = output.split('\0').collect();
    let mut paths = Vec::new();
    let mut index = 0usize;
    while index < records.len() {
        let record = records[index];
        index += 1;
        if record.len() <= 3 {
            continue;
        }
        let status = &record[..2];
        let path = &record[3..];
        if !path.is_empty() {
            paths.push(path.to_string());
        }
        // Porcelain v1 `-z` emits rename/copy entries as two NUL-terminated records:
        // `XY destination\0source\0`. The source record has no status prefix and must
        // not be reinterpreted as another path entry.
        if status.contains('R') || status.contains('C') {
            index += 1;
        }
    }
    paths
}

async fn dirty_checkpoint_excluded_secret_files(
    worktree_path: &Path,
) -> Result<Vec<String>, WorktreeError> {
    let output = run_git(
        worktree_path,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignored=traditional",
        ],
    )
    .await?;
    let mut files: Vec<String> = parse_porcelain_z_paths(&output)
        .into_iter()
        .filter(|path| is_checkpoint_excluded_secret_path(path))
        .collect();
    files.sort();
    files.dedup();
    Ok(files)
}

/// Manages isolated `git worktree` checkouts per delegated task with dirty-check cleanup protection.
#[derive(Debug, Clone)]
pub struct WorktreeManager {
    worktrees_base_dir: PathBuf,
}

impl WorktreeManager {
    pub fn new(worktrees_base_dir: impl Into<PathBuf>) -> Self {
        Self {
            worktrees_base_dir: worktrees_base_dir.into(),
        }
    }

    pub fn base_dir(&self) -> &Path {
        &self.worktrees_base_dir
    }

    pub async fn create_worktree(
        &self,
        repo_root: impl AsRef<Path>,
        task_slug: &str,
        base_ref: Option<&str>,
    ) -> Result<WorktreeHandle, WorktreeError> {
        let repo_root = repo_root.as_ref().to_path_buf();
        tokio::fs::create_dir_all(&self.worktrees_base_dir).await?;

        let base = base_ref.unwrap_or("HEAD").to_string();
        validate_git_ref_name(&base)?;
        let safe_slug: String = task_slug
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        let branch = format!("opensui/{safe_slug}");
        validate_git_ref_name(&branch)?;
        let worktree_path = self.worktrees_base_dir.join(&safe_slug);

        run_git(
            &repo_root,
            &[
                "-c",
                "core.autocrlf=false",
                "worktree",
                "add",
                "-b",
                &branch,
                worktree_path.to_str().unwrap_or_default(),
                &base,
                "--",
            ],
        )
        .await?;

        Ok(WorktreeHandle {
            repo_root,
            worktree_path,
            branch,
            base_ref: base,
        })
    }

    pub async fn is_dirty(&self, worktree_path: impl AsRef<Path>) -> Result<bool, WorktreeError> {
        let out = run_git(worktree_path.as_ref(), &["status", "--porcelain"]).await?;
        Ok(!out.trim().is_empty())
    }

    /// Full lifecycle cleanup: dirty-check first, optionally capture a hidden
    /// checkpoint, remove the worktree, then delete the local branch only when it
    /// is merged into its base (`git branch -d`, never forced).
    pub async fn cleanup_worktree_safely(
        &self,
        handle: &WorktreeHandle,
        mode: WorktreeCleanupMode,
    ) -> Result<WorktreeCleanupOutcome, WorktreeError> {
        validate_git_ref_name(&handle.branch)?;
        validate_git_ref_name(&handle.base_ref)?;
        let secret_files = if handle.worktree_path.exists() {
            dirty_checkpoint_excluded_secret_files(&handle.worktree_path).await?
        } else {
            Vec::new()
        };
        if !secret_files.is_empty() && mode != WorktreeCleanupMode::ForceWithApproval {
            return Err(WorktreeError::DirtySecretFiles {
                path: handle.worktree_path.display().to_string(),
                files: secret_files,
            });
        }
        let dirty = handle.worktree_path.exists()
            && (self.is_dirty(&handle.worktree_path).await? || !secret_files.is_empty());
        let mut checkpoint = None;
        if dirty {
            match mode {
                WorktreeCleanupMode::RefuseIfDirty => {
                    return Err(WorktreeError::DirtyWorktree {
                        path: handle.worktree_path.display().to_string(),
                    });
                }
                WorktreeCleanupMode::CheckpointIfDirty => {
                    let namespace = format!(
                        "cleanup-{}-{}",
                        handle.branch.replace('/', "-"),
                        Uuid::new_v4().simple()
                    );
                    validate_git_ref_name(&namespace)?;
                    checkpoint = Some(
                        CheckpointManager::capture(&handle.worktree_path, &namespace, 0).await?,
                    );
                }
                WorktreeCleanupMode::ForceWithApproval => {}
            }
        }

        let mut args = vec!["worktree", "remove"];
        if dirty {
            args.push("--force");
        }
        args.push(handle.worktree_path.to_str().unwrap_or_default());
        run_git(&handle.repo_root, &args).await?;

        let merged = git_status(
            &handle.repo_root,
            &[
                "merge-base",
                "--is-ancestor",
                &handle.branch,
                &handle.base_ref,
            ],
        )
        .await?;
        let (branch_deleted, branch_retained_reason) = if merged {
            run_git(&handle.repo_root, &["branch", "-d", &handle.branch]).await?;
            (true, None)
        } else {
            (
                false,
                Some(format!(
                    "branch {} is not merged into {}; retaining it",
                    handle.branch, handle.base_ref
                )),
            )
        };

        Ok(WorktreeCleanupOutcome {
            checkpoint,
            removed_worktree: true,
            branch_deleted,
            branch_retained_reason,
        })
    }

    /// Safely remove a worktree. Refuses to delete dirty worktrees unless `force` is explicitly true
    /// (preventing the accidental data loss bug seen in naive worktree cleanup routines).
    pub async fn remove_worktree(
        &self,
        handle: &WorktreeHandle,
        force: bool,
    ) -> Result<(), WorktreeError> {
        let secret_files = if handle.worktree_path.exists() {
            dirty_checkpoint_excluded_secret_files(&handle.worktree_path).await?
        } else {
            Vec::new()
        };
        if !secret_files.is_empty() && !force {
            return Err(WorktreeError::DirtySecretFiles {
                path: handle.worktree_path.display().to_string(),
                files: secret_files,
            });
        }
        if !force && handle.worktree_path.exists() && self.is_dirty(&handle.worktree_path).await? {
            return Err(WorktreeError::DirtyWorktree {
                path: handle.worktree_path.display().to_string(),
            });
        }
        let mut args = vec!["worktree", "remove"];
        if force {
            args.push("--force");
        }
        args.push(handle.worktree_path.to_str().unwrap_or_default());
        run_git(&handle.repo_root, &args).await?;
        Ok(())
    }
}

pub(crate) async fn git_status(cwd: &Path, args: &[&str]) -> Result<bool, WorktreeError> {
    let output = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .kill_on_drop(true)
        .output()
        .await?;
    Ok(output.status.success())
}

pub(crate) async fn run_git(cwd: &Path, args: &[&str]) -> Result<String, WorktreeError> {
    let output = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .kill_on_drop(true)
        .output()
        .await?;
    if !output.status.success() {
        return Err(WorktreeError::GitFailed {
            cmd: format!("git {}", args.join(" ")),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

pub(crate) async fn run_git_with_env(
    cwd: &Path,
    args: &[&str],
    envs: &[(&str, &str)],
) -> Result<String, WorktreeError> {
    let mut cmd = Command::new("git");
    cmd.current_dir(cwd).args(args).kill_on_drop(true);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let output = cmd.output().await?;
    if !output.status.success() {
        return Err(WorktreeError::GitFailed {
            cmd: format!("git {}", args.join(" ")),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn porcelain_rename_source_record_is_not_reparsed() {
        let parsed = parse_porcelain_z_paths("R  .env\0a.txt\0?? secrets/.env\0");
        assert_eq!(parsed, vec![".env", "secrets/.env"]);
    }
    #[test]
    fn git_ref_validation_rejects_option_injection_and_forbidden_shapes() {
        for bad in [
            "",
            "--upload-pack=evil",
            "-branch",
            "main..evil",
            "main@{upstream}",
            "white space",
            "tilde~1",
            "caret^1",
            "colon:ref",
            "glob*ref",
            "question?ref",
            "bracket[ref",
            "back\\slash",
            "trailing.",
            "trailing/",
            "/leading",
            "double//slash",
            ".hidden/component",
            "refs/heads/foo.lock",
        ] {
            assert!(validate_git_ref_name(bad).is_err(), "{bad}");
        }
        for good in [
            "HEAD",
            "main",
            "origin/main",
            "opensui/worker-1",
            "refs/opensui/checkpoints/thr_abc/0",
        ] {
            assert!(validate_git_ref_name(good).is_ok(), "{good}");
        }
    }
}
