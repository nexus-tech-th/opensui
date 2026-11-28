use std::collections::HashMap;
use std::path::{Component, Path};
use std::sync::{Arc, RwLock};

use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[error("target path lock conflict on repo '{repo}': '{requested}' overlaps with '{existing}' held by '{holder_id}'")]
pub struct LockConflict {
    pub repo: String,
    pub requested: String,
    pub existing: String,
    pub holder_id: String,
}

#[derive(Debug, Clone)]
struct HeldLock {
    holder_id: String,
    normalized_paths: Vec<String>,
}

/// Prevents parallel delegated tasks / droplets from mutating overlapping paths in the same repo.
#[derive(Debug, Default, Clone)]
pub struct TargetPathLockRegistry {
    locks: Arc<RwLock<HashMap<String, Vec<HeldLock>>>>,
}

impl TargetPathLockRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Acquire path locks for `holder_id` on `repo_key`.
    /// An empty `paths` slice represents a repo-wide exclusive lock only if `exclusive_if_empty` is true.
    pub fn acquire(
        &self,
        repo_key: &str,
        holder_id: &str,
        paths: &[String],
    ) -> Result<(), LockConflict> {
        if paths.is_empty() {
            return Ok(());
        }
        let normalized: Vec<String> = paths.iter().map(|p| normalize_rel_path(p)).collect();
        let mut guard = self.locks.write().expect("lock registry");
        let repo_locks = guard.entry(repo_key.to_string()).or_default();

        for held in repo_locks.iter() {
            if held.holder_id == holder_id {
                continue;
            }
            for req in &normalized {
                for existing in &held.normalized_paths {
                    if paths_overlap(req, existing) {
                        return Err(LockConflict {
                            repo: repo_key.to_string(),
                            requested: req.clone(),
                            existing: existing.clone(),
                            holder_id: held.holder_id.clone(),
                        });
                    }
                }
            }
        }

        repo_locks.retain(|h| h.holder_id != holder_id);
        repo_locks.push(HeldLock {
            holder_id: holder_id.to_string(),
            normalized_paths: normalized,
        });
        Ok(())
    }

    pub fn release(&self, repo_key: &str, holder_id: &str) {
        let mut guard = self.locks.write().expect("lock registry");
        if let Some(repo_locks) = guard.get_mut(repo_key) {
            repo_locks.retain(|h| h.holder_id != holder_id);
        }
    }
}

fn normalize_rel_path(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .trim_end_matches("/**")
        .trim_end_matches("/*")
        .trim_end_matches('/');
    let mut parts = Vec::new();
    for comp in Path::new(trimmed).components() {
        if let Component::Normal(os) = comp {
            parts.push(os.to_string_lossy().to_string());
        }
    }
    if parts.is_empty() {
        ".".to_string()
    } else {
        parts.join("/")
    }
}

fn paths_overlap(a: &str, b: &str) -> bool {
    if a == "." || b == "." || a == b {
        return true;
    }
    let a_prefix = format!("{a}/");
    let b_prefix = format!("{b}/");
    b.starts_with(&a_prefix) || a.starts_with(&b_prefix)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_overlapping_paths_and_allows_disjoint_parallel_tasks() {
        let reg = TargetPathLockRegistry::new();
        reg.acquire("repo1", "task_a", &["src/auth/**".into()])
            .unwrap();
        // Disjoint path succeeds.
        reg.acquire("repo1", "task_b", &["src/home/**".into()])
            .unwrap();
        // Nested file under src/auth conflicts.
        let err = reg
            .acquire("repo1", "task_c", &["src/auth/login.rs".into()])
            .unwrap_err();
        assert_eq!(err.holder_id, "task_a");
        // Releasing task_a allows task_c to acquire.
        reg.release("repo1", "task_a");
        reg.acquire("repo1", "task_c", &["src/auth/login.rs".into()])
            .unwrap();
    }
}
