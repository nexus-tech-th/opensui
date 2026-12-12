use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::manager::{run_git, WorktreeError};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffSummary {
    pub changed_files: Vec<String>,
    pub insertions: u64,
    pub deletions: u64,
    pub unified_diff: String,
}

/// Extracts structured per-turn diff stats and bounded unified diffs from a worktree.
pub struct DiffLedger;

impl DiffLedger {
    pub async fn capture_diff(
        worktree_path: impl AsRef<Path>,
        max_diff_bytes: usize,
    ) -> Result<DiffSummary, WorktreeError> {
        let cwd = worktree_path.as_ref();
        let status_out = run_git(cwd, &["status", "--porcelain"]).await?;
        let mut changed_files = Vec::new();
        for line in status_out.lines() {
            if line.len() >= 4 {
                let path = line[3..].trim().to_string();
                if !path.is_empty() {
                    changed_files.push(path);
                }
            }
        }

        let numstat = run_git(cwd, &["diff", "HEAD", "--numstat"])
            .await
            .unwrap_or_default();
        let mut insertions = 0u64;
        let mut deletions = 0u64;
        for line in numstat.lines() {
            let mut parts = line.split('\t');
            if let (Some(add), Some(del)) = (parts.next(), parts.next()) {
                insertions += add.parse::<u64>().unwrap_or(0);
                deletions += del.parse::<u64>().unwrap_or(0);
            }
        }

        let mut unified_diff = run_git(cwd, &["diff", "HEAD"]).await.unwrap_or_default();
        if unified_diff.len() > max_diff_bytes {
            unified_diff.truncate(max_diff_bytes);
            unified_diff.push_str("\n... [diff truncated]");
        }

        Ok(DiffSummary {
            changed_files,
            insertions,
            deletions,
            unified_diff,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoints::CheckpointManager;
    use crate::manager::WorktreeManager;

    #[tokio::test]
    async fn worktree_dirty_guard_and_hidden_checkpoint_rollback_work() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let wts = tmp.path().join("worktrees");
        tokio::fs::create_dir_all(&repo).await.unwrap();

        run_git(&repo, &["init", "-b", "main"]).await.unwrap();
        run_git(&repo, &["config", "core.autocrlf", "false"])
            .await
            .unwrap();
        run_git(&repo, &["config", "user.name", "Test"])
            .await
            .unwrap();
        run_git(&repo, &["config", "user.email", "test@opensui.local"])
            .await
            .unwrap();
        tokio::fs::write(repo.join("hello.txt"), "v1\n")
            .await
            .unwrap();
        run_git(&repo, &["add", "."]).await.unwrap();
        run_git(&repo, &["commit", "-m", "init"]).await.unwrap();

        let mgr = WorktreeManager::new(&wts);
        let wt = mgr
            .create_worktree(&repo, "task-01", Some("HEAD"))
            .await
            .unwrap();

        // Capture checkpoint at v2
        tokio::fs::write(wt.worktree_path.join("hello.txt"), "v2\n")
            .await
            .unwrap();
        let chk = CheckpointManager::capture(&wt.worktree_path, "thr_1", 1)
            .await
            .unwrap();
        assert!(chk.git_ref.starts_with("refs/opensui/checkpoints/thr_1/1"));

        let diff = DiffLedger::capture_diff(&wt.worktree_path, 8192)
            .await
            .unwrap();
        assert!(diff.changed_files.contains(&"hello.txt".to_string()));
        assert_eq!(diff.insertions, 1);

        // Dirty guard refuses non-forced removal
        assert!(matches!(
            mgr.remove_worktree(&wt, false).await,
            Err(WorktreeError::DirtyWorktree { .. })
        ));

        // Mutate further to v3 + extra file, then rollback to checkpoint v2
        tokio::fs::write(wt.worktree_path.join("hello.txt"), "v3-bad\n")
            .await
            .unwrap();
        tokio::fs::write(wt.worktree_path.join("extra.tmp"), "junk")
            .await
            .unwrap();
        CheckpointManager::rollback_to_ref(&wt.worktree_path, &chk.git_ref)
            .await
            .unwrap();

        let restored = tokio::fs::read_to_string(wt.worktree_path.join("hello.txt"))
            .await
            .unwrap();
        assert_eq!(restored, "v2\n");
        assert!(!wt.worktree_path.join("extra.tmp").exists());

        // Forced removal succeeds
        mgr.remove_worktree(&wt, true).await.unwrap();
    }
}
