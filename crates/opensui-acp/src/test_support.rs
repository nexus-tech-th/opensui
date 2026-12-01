use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_TEMP_EXECUTABLE: AtomicUsize = AtomicUsize::new(0);

/// Install test executables atomically so a parallel fork cannot exec a still-open writer (ETXTBSY).
pub(crate) fn write_executable_file(path: &Path, contents: &str, mode: u32) -> std::io::Result<()> {
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy())
        .unwrap_or_else(|| "executable".into());
    let temp = path.with_file_name(format!(
        ".{file_name}.tmp-{}-{}",
        std::process::id(),
        NEXT_TEMP_EXECUTABLE.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)?;
            file.write_all(contents.as_bytes())?;
            file.sync_all()?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(mode))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}
