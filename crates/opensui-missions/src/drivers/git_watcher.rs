use std::path::{Path, PathBuf};
use std::process::Command;

use chrono::Utc;

use crate::driver::SourceGitDelta;
use crate::error::{MissionError, MissionResult};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitWatcherCheck {
    Uninitialized { head_sha: String },
    NoChange { head_sha: String },
    Changed(SourceGitDelta),
}

impl GitWatcherCheck {
    pub fn burns_zero_tokens(&self) -> bool {
        matches!(self, Self::NoChange { .. })
    }
}

#[derive(Debug, Clone)]
pub struct ZeroLlmGitWatcher {
    repo_path: PathBuf,
    remote: Option<String>,
    branch: Option<String>,
}

impl ZeroLlmGitWatcher {
    pub fn new(repo_path: impl Into<PathBuf>) -> Self {
        Self {
            repo_path: repo_path.into(),
            remote: None,
            branch: None,
        }
    }

    pub fn with_remote(mut self, remote: impl Into<String>, branch: impl Into<String>) -> Self {
        self.remote = Some(remote.into());
        self.branch = Some(branch.into());
        self
    }

    pub fn check(&self, last_synced_sha: Option<&str>) -> MissionResult<GitWatcherCheck> {
        let watched_ref = if let (Some(remote), Some(branch)) = (&self.remote, &self.branch) {
            run_git(&self.repo_path, &["fetch", remote, branch])?;
            "FETCH_HEAD"
        } else {
            "HEAD"
        };
        let head_sha = run_git(&self.repo_path, &["rev-parse", watched_ref])?
            .trim()
            .to_string();
        let Some(previous_sha) = last_synced_sha else {
            return Ok(GitWatcherCheck::Uninitialized { head_sha });
        };
        if previous_sha == head_sha {
            return Ok(GitWatcherCheck::NoChange { head_sha });
        }

        let range = format!("{previous_sha}..{head_sha}");
        let names = run_git(&self.repo_path, &["diff", "--name-only", &range])?;
        let unified_diff = run_git(&self.repo_path, &["diff", "--unified=3", &range])?;
        let changed_paths = names
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(ToOwned::to_owned)
            .collect();

        Ok(GitWatcherCheck::Changed(SourceGitDelta {
            repo_path: self.repo_path.to_string_lossy().to_string(),
            previous_sha: previous_sha.to_string(),
            head_sha,
            changed_paths,
            unified_diff,
            observed_at: Utc::now(),
        }))
    }
}

fn run_git(cwd: &Path, args: &[&str]) -> MissionResult<String> {
    let output = Command::new("git").args(args).current_dir(cwd).output()?;
    if !output.status.success() {
        return Err(MissionError::Git(format!(
            "git {} failed in '{}': {}",
            args.join(" "),
            cwd.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    String::from_utf8(output.stdout)
        .map_err(|error| MissionError::Git(format!("git output was not valid UTF-8: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn git(repo: &Path, args: &[&str]) {
        let output = Command::new("git")
            .args(args)
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn commit_file(repo: &Path, path: &str, contents: &str, message: &str) -> String {
        let file = repo.join(path);
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(file, contents).unwrap();
        git(repo, &["add", path]);
        git(repo, &["commit", "-m", message]);
        let output = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(repo)
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    }

    #[test]
    fn no_change_is_zero_llm_and_new_commit_produces_targeted_diff() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path();
        git(repo, &["init"]);
        git(repo, &["config", "user.name", "OpenSUI Test"]);
        git(repo, &["config", "user.email", "test@opensui.local"]);
        let first = commit_file(
            repo,
            "Features/Auth/LoginView.swift",
            "struct A {}\n",
            "initial",
        );

        let watcher = ZeroLlmGitWatcher::new(repo);
        let check = watcher.check(Some(&first)).unwrap();
        assert!(matches!(check, GitWatcherCheck::NoChange { .. }));
        assert!(check.burns_zero_tokens());

        let head = commit_file(
            repo,
            "Features/Auth/LoginView.swift",
            "struct A { let x = 1 }\n",
            "change login",
        );
        let check = watcher.check(Some(&first)).unwrap();
        let GitWatcherCheck::Changed(delta) = check else {
            panic!("expected changed delta");
        };
        assert_eq!(delta.head_sha, head);
        assert_eq!(delta.changed_paths, vec!["Features/Auth/LoginView.swift"]);
        assert!(delta.unified_diff.contains("struct A"));
    }
}
