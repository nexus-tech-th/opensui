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

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum LockRekeyError {
    #[error("target path lock rekey failed on repo '{repo}': holder '{holder_id}' does not hold the requested paths")]
    HolderDoesNotHold { repo: String, holder_id: String },
    #[error("target path lock rekey failed on repo '{repo}': destination holder '{holder_id}' already holds paths")]
    DestinationAlreadyHolds { repo: String, holder_id: String },
    #[error(transparent)]
    Conflict(#[from] LockConflict),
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

    pub fn rekey(
        &self,
        repo_key: &str,
        from_holder: &str,
        to_holder: &str,
        paths: &[String],
    ) -> Result<(), LockRekeyError> {
        let normalized: Vec<String> = paths.iter().map(|p| normalize_rel_path(p)).collect();
        let mut requested_set = normalized.clone();
        requested_set.sort();
        requested_set.dedup();
        let mut guard = self.locks.write().expect("lock registry");
        let repo_locks =
            guard
                .get_mut(repo_key)
                .ok_or_else(|| LockRekeyError::HolderDoesNotHold {
                    repo: repo_key.to_string(),
                    holder_id: from_holder.to_string(),
                })?;
        let Some(source) = repo_locks.iter().find(|held| held.holder_id == from_holder) else {
            return Err(LockRekeyError::HolderDoesNotHold {
                repo: repo_key.to_string(),
                holder_id: from_holder.to_string(),
            });
        };
        let mut held_set = source.normalized_paths.clone();
        held_set.sort();
        held_set.dedup();
        if held_set != requested_set {
            return Err(LockRekeyError::HolderDoesNotHold {
                repo: repo_key.to_string(),
                holder_id: from_holder.to_string(),
            });
        }
        if repo_locks.iter().any(|held| held.holder_id == to_holder) {
            return Err(LockRekeyError::DestinationAlreadyHolds {
                repo: repo_key.to_string(),
                holder_id: to_holder.to_string(),
            });
        }

        for held in repo_locks.iter() {
            if held.holder_id == from_holder {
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
                        }
                        .into());
                    }
                }
            }
        }

        repo_locks.retain(|held| held.holder_id != from_holder && held.holder_id != to_holder);
        repo_locks.push(HeldLock {
            holder_id: to_holder.to_string(),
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

    #[test]
    fn rekey_transfers_owned_paths_to_the_durable_holder() {
        let reg = TargetPathLockRegistry::new();
        let paths = vec!["src/auth/**".to_string(), "src/shared/mod.rs".to_string()];
        reg.acquire("repo1", "hold_temp", &paths).unwrap();

        reg.rekey("repo1", "hold_temp", "task_durable", &paths)
            .unwrap();

        let guard = reg.locks.read().expect("lock registry");
        let repo_locks = guard.get("repo1").unwrap();
        assert_eq!(repo_locks.len(), 1);
        assert_eq!(repo_locks[0].holder_id, "task_durable");
        assert_eq!(repo_locks[0].normalized_paths.len(), 2);
        drop(guard);
        let err = reg
            .acquire("repo1", "task_other", &["src/auth/login.rs".into()])
            .unwrap_err();
        assert_eq!(err.holder_id, "task_durable");
    }

    #[test]
    fn rekey_requires_the_temporary_holder_to_own_the_requested_paths() {
        let reg = TargetPathLockRegistry::new();
        let paths = vec!["src/auth/**".to_string()];
        reg.acquire("repo1", "hold_temp", &paths).unwrap();

        let missing = reg
            .rekey("repo1", "hold_missing", "task_durable", &paths)
            .unwrap_err();
        assert!(matches!(missing, LockRekeyError::HolderDoesNotHold { .. }));
        let wrong_paths = reg
            .rekey(
                "repo1",
                "hold_temp",
                "task_durable",
                &["src/other/**".to_string()],
            )
            .unwrap_err();
        assert!(matches!(
            wrong_paths,
            LockRekeyError::HolderDoesNotHold { .. }
        ));

        let err = reg
            .acquire("repo1", "task_probe", &["src/auth/login.rs".into()])
            .unwrap_err();
        assert_eq!(err.holder_id, "hold_temp");
        let guard = reg.locks.read().expect("lock registry");
        assert!(!guard
            .get("repo1")
            .unwrap()
            .iter()
            .any(|held| held.holder_id == "task_durable"));
    }

    #[test]
    fn rekey_overlap_failure_changes_nothing() {
        let reg = TargetPathLockRegistry::new();
        let paths = vec!["src/auth/**".to_string()];
        reg.acquire("repo1", "hold_temp", &paths).unwrap();
        {
            let mut guard = reg.locks.write().expect("lock registry");
            guard.get_mut("repo1").unwrap().push(HeldLock {
                holder_id: "task_other".to_string(),
                normalized_paths: vec!["src".to_string()],
            });
        }

        let err = reg
            .rekey("repo1", "hold_temp", "task_durable", &paths)
            .unwrap_err();
        assert!(matches!(err, LockRekeyError::Conflict(_)));

        let guard = reg.locks.read().expect("lock registry");
        let repo_locks = guard.get("repo1").unwrap();
        assert_eq!(repo_locks.len(), 2);
        assert!(repo_locks.iter().any(|held| held.holder_id == "hold_temp"));
        assert!(repo_locks.iter().any(|held| held.holder_id == "task_other"));
        assert!(!repo_locks
            .iter()
            .any(|held| held.holder_id == "task_durable"));
    }

    #[test]
    fn rekey_rejects_an_existing_destination_holder_without_mutation() {
        let reg = TargetPathLockRegistry::new();
        let paths = vec!["src/auth/**".to_string()];
        reg.acquire("repo1", "hold_temp", &paths).unwrap();
        reg.acquire("repo1", "task_durable", &["src/docs/**".into()])
            .unwrap();

        let err = reg
            .rekey("repo1", "hold_temp", "task_durable", &paths)
            .unwrap_err();
        assert!(matches!(
            err,
            LockRekeyError::DestinationAlreadyHolds { .. }
        ));

        let guard = reg.locks.read().expect("lock registry");
        let repo_locks = guard.get("repo1").unwrap();
        assert_eq!(repo_locks.len(), 2);
        assert!(repo_locks.iter().any(|held| held.holder_id == "hold_temp"));
        assert!(repo_locks
            .iter()
            .any(|held| held.holder_id == "task_durable"
                && held.normalized_paths == vec!["src/docs".to_string()]));
    }

    #[test]
    fn concurrent_rekeys_never_leave_an_ownership_gap() {
        let reg = TargetPathLockRegistry::new();
        let paths = vec!["src/**".to_string()];
        reg.acquire("repo1", "holder_a", &paths).unwrap();

        let reg_ref = &reg;
        let paths_ref = &paths;
        std::thread::scope(|scope| {
            scope.spawn(move || {
                for _ in 0..512 {
                    reg_ref
                        .rekey("repo1", "holder_a", "holder_b", paths_ref)
                        .unwrap();
                    reg_ref
                        .rekey("repo1", "holder_b", "holder_a", paths_ref)
                        .unwrap();
                }
            });
            for attacker in 0..3 {
                scope.spawn(move || {
                    for attempt in 0..512 {
                        let holder = format!("attacker_{attacker}_{attempt}");
                        assert!(
                            reg_ref.acquire("repo1", &holder, paths_ref).is_err(),
                            "overlapping acquire succeeded in the rekey ownership gap"
                        );
                    }
                });
            }
        });

        let err = reg
            .acquire("repo1", "final_probe", &["src/lib.rs".into()])
            .unwrap_err();
        assert_eq!(err.holder_id, "holder_a");
    }
}
