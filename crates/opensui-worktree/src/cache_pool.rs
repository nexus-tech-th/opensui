use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Manages shared build/dependency caches across parallel `git worktree` checkouts
/// so 3–4 concurrent child workers do not exhaust disk space or contend on duplicate downloads.
#[derive(Debug, Clone)]
pub struct SharedToolchainCachePool {
    root_dir: PathBuf,
}

impl SharedToolchainCachePool {
    pub fn new(root_dir: impl Into<PathBuf>) -> Self {
        Self {
            root_dir: root_dir.into(),
        }
    }

    pub fn default_home() -> Self {
        let home = std::env::var("HOME")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| std::env::var("USERPROFILE").ok())
            .unwrap_or_else(|| ".".to_string());
        Self::new(PathBuf::from(home).join(".opensui").join("caches"))
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    /// Ensure shared cache subdirectories exist and return environment overrides
    /// for Rust (`CARGO_HOME` + optional `sccache`), Gradle (`GRADLE_USER_HOME`),
    /// and JS/TS (`pnpm_config_store_dir`, `npm_config_cache`, `BUN_INSTALL_CACHE_DIR`).
    pub async fn prepare_env(&self) -> Result<BTreeMap<String, String>, std::io::Error> {
        let cargo_dir = self.root_dir.join("cargo");
        let cargo_target_dir = self.root_dir.join("cargo-target");
        let sccache_dir = self.root_dir.join("sccache");
        let gradle_dir = self.root_dir.join("gradle");
        let pnpm_dir = self.root_dir.join("pnpm-store");
        let npm_dir = self.root_dir.join("npm-cache");
        let bun_dir = self.root_dir.join("bun-cache");

        for dir in [
            &cargo_dir,
            &cargo_target_dir,
            &sccache_dir,
            &gradle_dir,
            &pnpm_dir,
            &npm_dir,
            &bun_dir,
        ] {
            tokio::fs::create_dir_all(dir).await?;
        }

        let mut env = BTreeMap::new();
        env.insert(
            "CARGO_HOME".to_string(),
            cargo_dir.to_string_lossy().to_string(),
        );
        env.insert(
            "CARGO_TARGET_DIR".to_string(),
            cargo_target_dir.to_string_lossy().to_string(),
        );
        env.insert(
            "SCCACHE_DIR".to_string(),
            sccache_dir.to_string_lossy().to_string(),
        );
        if has_binary("sccache") {
            env.insert("RUSTC_WRAPPER".to_string(), "sccache".to_string());
        }
        env.insert(
            "GRADLE_USER_HOME".to_string(),
            gradle_dir.to_string_lossy().to_string(),
        );
        let pnpm_value = pnpm_dir.to_string_lossy().to_string();
        env.insert("PNPM_STORE_DIR".to_string(), pnpm_value.clone());
        env.insert("pnpm_config_store_dir".to_string(), pnpm_value);
        let npm_value = npm_dir.to_string_lossy().to_string();
        env.insert("NPM_CONFIG_CACHE".to_string(), npm_value.clone());
        env.insert("npm_config_cache".to_string(), npm_value);
        env.insert(
            "BUN_INSTALL_CACHE_DIR".to_string(),
            bun_dir.to_string_lossy().to_string(),
        );
        Ok(env)
    }
}

fn has_binary(bin: &str) -> bool {
    std::process::Command::new("which")
        .arg(bin)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn prepares_shared_cache_directories_and_env_vars() {
        let tmp = tempfile::tempdir().unwrap();
        let pool = SharedToolchainCachePool::new(tmp.path().join("caches"));
        let env = pool.prepare_env().await.unwrap();

        assert!(env.contains_key("CARGO_HOME"));
        assert!(env.contains_key("CARGO_TARGET_DIR"));
        assert!(env.contains_key("GRADLE_USER_HOME"));
        assert!(env.contains_key("PNPM_STORE_DIR"));
        assert!(env.contains_key("NPM_CONFIG_CACHE"));
        assert!(env.contains_key("pnpm_config_store_dir"));
        assert!(env.contains_key("BUN_INSTALL_CACHE_DIR"));
        assert!(tmp.path().join("caches/cargo").exists());
        assert!(tmp.path().join("caches/gradle").exists());
    }
}
