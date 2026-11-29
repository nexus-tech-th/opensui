use std::path::Path;

use crate::manager::{run_git, run_git_with_env, validate_git_ref_name, WorktreeError};

pub(crate) const CHECKPOINT_EXCLUDED_PATHSPECS: &[&str] = &[
    ":(exclude).env",
    ":(exclude)**/.env",
    ":(exclude).env.*",
    ":(exclude)**/.env.*",
    ":(exclude)*.pem",
    ":(exclude)**/*.pem",
    ":(exclude)*.key",
    ":(exclude)**/*.key",
    ":(exclude)*.p12",
    ":(exclude)**/*.p12",
    ":(exclude)*.pfx",
    ":(exclude)**/*.pfx",
    ":(exclude)id_rsa",
    ":(exclude)**/id_rsa",
    ":(exclude)id_ed25519",
    ":(exclude)**/id_ed25519",
];

#[derive(Debug, Clone)]
pub struct CheckpointResult {
    pub git_ref: String,
    pub commit_sha: String,
    pub tree_sha: String,
    pub base_sha: String,
}

/// Captures per-turn hidden Git checkpoints (`refs/opensui/checkpoints/<thread>/<turn>`)
/// using a temporary `GIT_INDEX_FILE` so the user's real staging index is NEVER modified.
pub struct CheckpointManager;

impl CheckpointManager {
    pub async fn capture(
        worktree_path: impl AsRef<Path>,
        thread_id: &str,
        turn_seq: i64,
    ) -> Result<CheckpointResult, WorktreeError> {
        let cwd = worktree_path.as_ref();
        let base_sha = run_git(cwd, &["rev-parse", "HEAD"])
            .await?
            .trim()
            .to_string();

        // Build snapshot tree in an isolated temporary index file.
        let tmp_dir = tempfile::tempdir()?;
        let tmp_index = tmp_dir.path().join("index");
        let tmp_index_s = tmp_index.to_string_lossy().to_string();

        run_git_with_env(
            cwd,
            &["read-tree", "HEAD"],
            &[("GIT_INDEX_FILE", &tmp_index_s)],
        )
        .await?;
        let mut add_args = vec!["add", "-A", "--", "."];
        add_args.extend(CHECKPOINT_EXCLUDED_PATHSPECS.iter().copied());
        run_git_with_env(cwd, &add_args, &[("GIT_INDEX_FILE", &tmp_index_s)]).await?;
        let tree_sha = run_git_with_env(cwd, &["write-tree"], &[("GIT_INDEX_FILE", &tmp_index_s)])
            .await?
            .trim()
            .to_string();

        let msg = format!("opensui checkpoint thread={thread_id} turn={turn_seq}");
        let commit_sha = run_git_with_env(
            cwd,
            &["commit-tree", &tree_sha, "-p", &base_sha, "-m", &msg],
            &[
                ("GIT_AUTHOR_NAME", "OpenSUI Checkpoint"),
                ("GIT_AUTHOR_EMAIL", "checkpoint@opensui.local"),
                ("GIT_COMMITTER_NAME", "OpenSUI Checkpoint"),
                ("GIT_COMMITTER_EMAIL", "checkpoint@opensui.local"),
            ],
        )
        .await?
        .trim()
        .to_string();

        let git_ref = format!("refs/opensui/checkpoints/{thread_id}/{turn_seq}");
        validate_git_ref_name(&git_ref)?;
        run_git(cwd, &["update-ref", &git_ref, &commit_sha]).await?;

        Ok(CheckpointResult {
            git_ref,
            commit_sha,
            tree_sha,
            base_sha,
        })
    }

    /// Restore the working tree to a previously captured hidden checkpoint ref.
    pub async fn rollback_to_ref(
        worktree_path: impl AsRef<Path>,
        git_ref: &str,
    ) -> Result<(), WorktreeError> {
        let cwd = worktree_path.as_ref();
        validate_git_ref_name(git_ref)?;
        run_git(cwd, &["read-tree", "--reset", "-u", git_ref]).await?;
        // Remove untracked files created after the checkpoint.
        run_git(cwd, &["clean", "-fd"]).await?;
        Ok(())
    }
}
