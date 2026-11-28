use std::path::{Path, PathBuf};

use thiserror::Error;
use tokio::process::Command;

#[derive(Debug, Error)]
pub enum WorktreeError {
    #[error("git command failed ({cmd}): {stderr}")]
    GitFailed { cmd: String, stderr: String },
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("worktree at '{path}' has uncommitted changes; create a checkpoint or pass force=true before removing")]
    DirtyWorktree { path: String },
}

#[derive(Debug, Clone)]
pub struct WorktreeHandle {
    pub repo_root: PathBuf,
    pub worktree_path: PathBuf,
    pub branch: String,
    pub base_ref: String,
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

    pub async fn create_worktree(
        &self,
        repo_root: impl AsRef<Path>,
        task_slug: &str,
        base_ref: Option<&str>,
    ) -> Result<WorktreeHandle, WorktreeError> {
        let repo_root = repo_root.as_ref().to_path_buf();
        tokio::fs::create_dir_all(&self.worktrees_base_dir).await?;

        let base = base_ref.unwrap_or("HEAD").to_string();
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
        let worktree_path = self.worktrees_base_dir.join(&safe_slug);

        run_git(
            &repo_root,
            &[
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

    /// Safely remove a worktree. Refuses to delete dirty worktrees unless `force` is explicitly true
    /// (preventing the accidental data loss bug seen in naive worktree cleanup routines).
    pub async fn remove_worktree(
        &self,
        handle: &WorktreeHandle,
        force: bool,
    ) -> Result<(), WorktreeError> {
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
