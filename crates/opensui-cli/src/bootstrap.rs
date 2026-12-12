use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use opensui_db::Database;
use zeroize::Zeroize;

#[derive(Debug)]
pub struct InitReport {
    pub data_dir: PathBuf,
    pub db_path: PathBuf,
    pub token_path: PathBuf,
    pub token_repaired: bool,
    pub migration_count: i64,
    pub web_ui_dist: PathBuf,
    pub web_ui_ready: bool,
    pub web_ui_build_attempted: bool,
}

pub struct DaemonTokenFile {
    path: PathBuf,
    token: String,
    repaired: bool,
}

impl DaemonTokenFile {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn repaired(&self) -> bool {
        self.repaired
    }
}

impl fmt::Debug for DaemonTokenFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DaemonTokenFile")
            .field("path", &self.path)
            .field("token", &"[redacted]")
            .field("repaired", &self.repaired)
            .finish()
    }
}

impl Drop for DaemonTokenFile {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

pub fn resolve_data_dir(override_dir: Option<PathBuf>) -> PathBuf {
    if let Some(dir) = override_dir {
        return dir;
    }
    if let Ok(dir) = std::env::var("OPENSUI_DATA_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    let home = std::env::var("HOME")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| std::env::var("USERPROFILE").ok())
        .unwrap_or_else(|| ".".to_string());
    PathBuf::from(home).join(".opensui")
}

pub fn secure_data_dir(data_dir: &Path) -> Result<()> {
    std::fs::create_dir_all(data_dir)
        .with_context(|| format!("create OpenSUI data dir {}", data_dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(data_dir, std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("secure data dir permissions on {}", data_dir.display()))?;
    }
    Ok(())
}

/// Hold the returned file for the daemon lifetime. The lock belongs to the OS
/// handle, so even an abrupt exit releases it without deleting the lock file.
pub fn lock_daemon_data_dir(data_dir: &Path) -> Result<std::fs::File> {
    secure_data_dir(data_dir)?;
    let path = data_dir.join("daemon.lock");
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let busy = || {
        anyhow!(
            "another OpenSUI daemon already uses data directory {}",
            data_dir.display()
        )
    };
    let lock = match options.open(&path) {
        #[cfg(windows)]
        Err(error) if error.raw_os_error() == Some(32) => return Err(busy()),
        result => result.with_context(|| format!("open daemon lock {}", path.display()))?,
    };
    if !lock.metadata()?.is_file() {
        anyhow::bail!("daemon lock must be a regular file");
    }
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        loop {
            // The descriptor is owned by lock for the whole call and until daemon shutdown.
            if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                break;
            }
            let error = std::io::Error::last_os_error();
            match error.kind() {
                std::io::ErrorKind::Interrupted => continue,
                std::io::ErrorKind::WouldBlock => return Err(busy()),
                _ => return Err(error).context("lock OpenSUI data directory"),
            }
        }
    }
    #[cfg(not(any(unix, windows)))]
    anyhow::bail!("exclusive daemon data-directory locks are unavailable on this platform");
    Ok(lock)
}

pub fn load_or_create_daemon_token(data_dir: &Path) -> Result<DaemonTokenFile> {
    use rand::RngCore;

    secure_data_dir(data_dir)?;
    let path = data_dir.join("daemon.token");
    #[cfg(windows)]
    let mut file = crate::windows_user::open_private_token(&path)?;
    #[cfg(windows)]
    let existing = {
        use std::io::Read;
        let mut bytes = zeroize::Zeroizing::new(Vec::new());
        file.read_to_end(&mut bytes)?;
        std::str::from_utf8(&bytes).map(str::to_owned)
    };
    #[cfg(not(windows))]
    let existing = std::fs::read_to_string(&path);
    if let Ok(existing) = existing {
        let trimmed = existing.trim();
        if trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
            secure_token_file(&path)?;
            return Ok(DaemonTokenFile {
                path,
                token: trimmed.to_string(),
                repaired: false,
            });
        }
    }

    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let token = bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    #[cfg(windows)]
    {
        use std::io::{Seek, Write};
        file.rewind()?;
        file.set_len(0)?;
        writeln!(file, "{token}")?;
        file.sync_all()?;
    }
    #[cfg(not(windows))]
    std::fs::write(&path, format!("{token}\n"))
        .with_context(|| format!("write daemon token file {}", path.display()))?;
    secure_token_file(&path)?;
    Ok(DaemonTokenFile {
        path,
        token,
        repaired: true,
    })
}

#[cfg(unix)]
fn secure_token_file(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .with_context(|| format!("secure daemon token permissions on {}", path.display()))?;
    Ok(())
}

#[cfg(not(unix))]
fn secure_token_file(_path: &Path) -> Result<()> {
    Ok(())
}

pub async fn initialize_data_dir(data_dir: &Path, build_ui: bool) -> Result<InitReport> {
    secure_data_dir(data_dir)?;
    let db_path = data_dir.join("state.sqlite");
    let db = Database::connect_file(&db_path)
        .await
        .with_context(|| format!("initialize SQLite database {}", db_path.display()))?;
    let migrations = migration_count(&db).await?;
    let token = load_or_create_daemon_token(data_dir)?;
    let token_path = token.path().to_path_buf();
    let token_repaired = token.repaired();
    drop(token);

    let web_ui_dist = web_dist_dir();
    let mut web_ui_build_attempted = false;
    if build_ui {
        web_ui_build_attempted = true;
        build_web_ui().await?;
    }

    Ok(InitReport {
        data_dir: data_dir.to_path_buf(),
        db_path,
        token_path,
        token_repaired,
        migration_count: migrations,
        web_ui_ready: web_ui_dist.join("index.html").is_file(),
        web_ui_dist,
        web_ui_build_attempted,
    })
}

pub async fn migration_count(db: &Database) -> Result<i64> {
    let count = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM _sqlx_migrations")
        .fetch_one(db.pool())
        .await
        .context("count applied SQLite migrations")?;
    Ok(count)
}

pub async fn inspect_migration_count(db_path: &Path) -> Result<Option<i64>> {
    if !db_path.exists() {
        return Ok(None);
    }
    let db = Database::connect_file(db_path)
        .await
        .with_context(|| format!("open SQLite database {}", db_path.display()))?;
    migration_count(&db).await.map(Some)
}

pub fn web_dist_dir() -> PathBuf {
    std::env::var("OPENSUI_WEB_DIST")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("./apps/web-ui/dist"))
}

pub async fn build_web_ui() -> Result<()> {
    run_pnpm_web_command("install").await?;
    run_pnpm_web_command("build").await?;
    Ok(())
}

async fn run_pnpm_web_command(script: &str) -> Result<()> {
    let output = tokio::process::Command::new("pnpm")
        .arg("--dir")
        .arg("apps/web-ui")
        .arg(script)
        .output()
        .await
        .with_context(|| format!("run `pnpm --dir apps/web-ui {script}`"))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = tail_text(&String::from_utf8_lossy(&output.stderr), 2_000);
    let stdout = tail_text(&String::from_utf8_lossy(&output.stdout), 1_000);
    Err(anyhow!(
        "`pnpm --dir apps/web-ui {script}` failed with status {}. Run OpenSUI commands from the repository root after installing pnpm.{}{}",
        output.status,
        if stderr.is_empty() { String::new() } else { format!("\nstderr:\n{stderr}") },
        if stdout.is_empty() { String::new() } else { format!("\nstdout:\n{stdout}") },
    ))
}

fn tail_text(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.trim().to_string();
    }
    text.chars()
        .skip(text.chars().count().saturating_sub(max_chars))
        .collect::<String>()
        .trim()
        .to_string()
}

pub fn binary_available(binary: &str) -> bool {
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&paths).any(|dir| {
        let candidate = dir.join(binary);
        let exact_candidate_is_executable_name =
            !cfg!(windows) || Path::new(binary).extension().is_some();
        if exact_candidate_is_executable_name && is_executable(&candidate) {
            return true;
        }
        #[cfg(windows)]
        {
            let path_exts =
                std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
            for ext in path_exts.split(';').filter(|ext| !ext.trim().is_empty()) {
                let ext = ext.trim_start_matches('.');
                if is_executable(&dir.join(format!("{binary}.{ext}"))) {
                    return true;
                }
            }
        }
        false
    })
}

fn is_executable(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .map(|meta| meta.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

pub fn ai_cli_probes() -> Vec<(&'static str, bool)> {
    ["claude", "codex", "opencode", "gemini", "ollama"]
        .into_iter()
        .map(|name| (name, binary_available(name)))
        .collect()
}

pub fn git_available() -> bool {
    binary_available("git")
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::*;

    #[cfg(unix)]
    #[test]
    fn token_file_uses_owner_only_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let token = load_or_create_daemon_token(temp.path()).unwrap();
        let dir_mode = std::fs::metadata(temp.path()).unwrap().permissions().mode() & 0o777;
        let file_mode = std::fs::metadata(token.path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(file_mode, 0o600);
        assert_eq!(token.token().len(), 64);
    }
}
