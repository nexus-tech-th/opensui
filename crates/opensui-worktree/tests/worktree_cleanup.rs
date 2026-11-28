use std::path::Path;
use std::process::Command;

use opensui_worktree::{WorktreeCleanupMode, WorktreeManager};

fn git(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn init_repo() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init"]);
    git(&repo, &["config", "user.name", "OpenSUI Test"]);
    git(&repo, &["config", "user.email", "test@example.com"]);
    std::fs::write(repo.join("README.md"), "base\n").unwrap();
    git(&repo, &["add", "README.md"]);
    git(&repo, &["commit", "-m", "initial"]);
    tmp
}

#[tokio::test]
async fn dirty_worktree_cleanup_captures_hidden_checkpoint_removes_and_deletes_merged_branch() {
    let tmp = init_repo();
    let repo = tmp.path().join("repo");
    let manager = WorktreeManager::new(tmp.path().join("worktrees"));
    let handle = manager
        .create_worktree(&repo, "dirty-cleanup", Some("HEAD"))
        .await
        .unwrap();
    std::fs::write(
        handle.worktree_path.join("work.txt"),
        "precious dirty data\n",
    )
    .unwrap();

    let outcome = manager
        .cleanup_worktree_safely(&handle, WorktreeCleanupMode::CheckpointIfDirty)
        .await
        .unwrap();

    assert!(outcome.removed_worktree);
    assert!(outcome.branch_deleted);
    let checkpoint = outcome.checkpoint.expect("dirty checkpoint");
    assert!(!handle.worktree_path.exists());
    let sha = git(&repo, &["rev-parse", &checkpoint.git_ref]);
    assert_eq!(sha, checkpoint.commit_sha);
    let branches = git(&repo, &["branch", "--list", &handle.branch]);
    assert!(branches.is_empty());
}

#[tokio::test]
async fn dirty_worktree_cleanup_can_refuse_without_deleting() {
    let tmp = init_repo();
    let repo = tmp.path().join("repo");
    let manager = WorktreeManager::new(tmp.path().join("worktrees"));
    let handle = manager
        .create_worktree(&repo, "refuse-cleanup", Some("HEAD"))
        .await
        .unwrap();
    std::fs::write(handle.worktree_path.join("dirty.txt"), "dirty").unwrap();

    let err = manager
        .cleanup_worktree_safely(&handle, WorktreeCleanupMode::RefuseIfDirty)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("uncommitted changes"));
    assert!(handle.worktree_path.exists());
}

#[tokio::test]
async fn checkpoint_cleanup_refuses_dirty_env_but_force_with_approval_removes_it() {
    let tmp = init_repo();
    let repo = tmp.path().join("repo");
    std::fs::write(repo.join(".gitignore"), ".env\n").unwrap();
    git(&repo, &["add", ".gitignore"]);
    git(&repo, &["commit", "-m", "ignore env"]);
    let manager = WorktreeManager::new(tmp.path().join("worktrees"));
    let handle = manager
        .create_worktree(&repo, "secret-cleanup", Some("HEAD"))
        .await
        .unwrap();
    std::fs::write(handle.worktree_path.join(".env"), "SECRET=value").unwrap();

    let err = manager
        .cleanup_worktree_safely(&handle, WorktreeCleanupMode::CheckpointIfDirty)
        .await
        .unwrap_err();
    let text = err.to_string();
    assert!(text.contains(".env"));
    assert!(!text.contains("SECRET=value"));
    assert!(handle.worktree_path.join(".env").exists());

    let outcome = manager
        .cleanup_worktree_safely(&handle, WorktreeCleanupMode::ForceWithApproval)
        .await
        .unwrap();
    assert!(outcome.removed_worktree);
    assert!(!handle.worktree_path.exists());
}

#[tokio::test]
async fn ignored_directory_secret_cleanup_is_refused() {
    let tmp = init_repo();
    let repo = tmp.path().join("repo");
    std::fs::write(repo.join(".gitignore"), "secrets/\n").unwrap();
    git(&repo, &["add", ".gitignore"]);
    git(&repo, &["commit", "-m", "ignore secrets directory"]);
    let manager = WorktreeManager::new(tmp.path().join("worktrees"));
    let handle = manager
        .create_worktree(&repo, "ignored-secret-cleanup", Some("HEAD"))
        .await
        .unwrap();
    std::fs::create_dir_all(handle.worktree_path.join("secrets")).unwrap();
    std::fs::write(handle.worktree_path.join("secrets/.env"), "SECRET=value").unwrap();

    let err = manager
        .cleanup_worktree_safely(&handle, WorktreeCleanupMode::CheckpointIfDirty)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("secrets/.env"), "{err}");
    assert!(handle.worktree_path.join("secrets/.env").exists());
}

#[tokio::test]
async fn legacy_remove_worktree_also_refuses_excluded_secret_files() {
    let tmp = init_repo();
    let repo = tmp.path().join("repo");
    std::fs::write(repo.join(".gitignore"), ".env\n").unwrap();
    git(&repo, &["add", ".gitignore"]);
    git(&repo, &["commit", "-m", "ignore env"]);
    let manager = WorktreeManager::new(tmp.path().join("worktrees"));
    let handle = manager
        .create_worktree(&repo, "legacy-secret-cleanup", Some("HEAD"))
        .await
        .unwrap();
    std::fs::write(handle.worktree_path.join(".env"), "SECRET=value").unwrap();

    let err = manager.remove_worktree(&handle, false).await.unwrap_err();
    assert!(err.to_string().contains(".env"));
    assert!(handle.worktree_path.join(".env").exists());

    manager.remove_worktree(&handle, true).await.unwrap();
    assert!(!handle.worktree_path.exists());
}
