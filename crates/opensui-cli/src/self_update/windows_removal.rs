//! Prefer unlinking the exact file opened during preflight. Some Windows
//! filesystems refuse to unlink the last name of a running executable.
use anyhow::{ensure, Context, Result};
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use windows::core::HSTRING;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{
    FileDispositionInfoEx, MoveFileW, SetFileInformationByHandle, DELETE,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_FLAG_DELETE,
    FILE_DISPOSITION_FLAG_POSIX_SEMANTICS, FILE_DISPOSITION_INFO_EX,
    FILE_DISPOSITION_INFO_EX_FLAGS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    FILE_SHARE_READ,
};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

pub(super) struct Removal {
    file: File,
    target: PathBuf,
    aside: PathBuf,
    cleanup: Command,
}

impl Removal {
    pub(super) fn prepare(target: &Path) -> Result<Self> {
        let target = PathBuf::from(crate::service::windows_local_path(target)?);
        let file = OpenOptions::new()
            .access_mode((DELETE | FILE_READ_ATTRIBUTES).0)
            .share_mode(FILE_SHARE_READ.0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(&target)
            .context("open installed executable for removal")?;
        let metadata = file.metadata()?;
        ensure!(
            metadata.is_file()
                && !metadata.permissions().readonly()
                && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0,
            "refusing to remove a read-only or linked Windows executable"
        );
        // Fit the random ASCII sibling into the same supported MAX_PATH limit.
        // MoveFileW never replaces an existing destination, including on rollback.
        let name = format!(".{:032x}.opensui-delete", rand::random::<u128>());
        let candidate = target.with_file_name(&name);
        let excess = candidate
            .as_os_str()
            .encode_wide()
            .count()
            .saturating_sub(259);
        let aside = target.with_file_name(&name[..name.len() - excess]);
        ensure!(!aside.try_exists()?, "Windows cleanup path already exists");
        let cleanup = cleanup_command(&aside)?;
        Ok(Self {
            file,
            target,
            aside,
            cleanup,
        })
    }

    pub(super) fn remove(mut self) -> Result<()> {
        let disposition = FILE_DISPOSITION_INFO_EX {
            Flags: FILE_DISPOSITION_INFO_EX_FLAGS(
                FILE_DISPOSITION_FLAG_DELETE.0 | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS.0,
            ),
        };
        // SAFETY: this is a live DELETE handle. The initialized structure and
        // its exact size match FileDispositionInfoEx and outlive the call.
        let unlinked = unsafe {
            SetFileInformationByHandle(
                HANDLE(self.file.as_raw_handle()),
                FileDispositionInfoEx,
                std::ptr::from_ref(&disposition).cast(),
                size_of_val(&disposition) as u32,
            )
        };
        drop(self.file);
        if unlinked.is_ok() {
            return Ok(());
        }
        let target = HSTRING::from(self.target.as_os_str());
        let aside = HSTRING::from(self.aside.as_os_str());
        // SAFETY: the two same-directory paths are valid NUL-terminated strings.
        unsafe { MoveFileW(&target, &aside) }.context("rename running executable for cleanup")?;
        if let Err(err) = self.cleanup.spawn() {
            // SAFETY: these are the same two paths, in reverse.
            unsafe { MoveFileW(&aside, &target) }.with_context(|| {
                format!(
                    "could not start cleanup or restore {}",
                    self.aside.display()
                )
            })?;
            return Err(err).context("start delayed executable cleanup");
        }
        Ok(())
    }
}

// The fallback command is constant. Never pass a path as program text, a
// wildcard, or a cmd.exe argument. File.Delete takes the literal Unicode name.
// Retry only the random sibling, never a new installation at the original path.
const CLEANUP: &str = r#"
$path = [Environment]::GetEnvironmentVariable('OPENSUI_DELETE_FILE')
for ($i = 0; $i -lt 200; $i++) {
    try { [IO.File]::Delete($path); exit 0 }
    catch { [Threading.Thread]::Sleep(100) }
}
exit 1"#;

fn cleanup_command(aside: &Path) -> Result<Command> {
    let mut buf = [0u16; 260];
    // SAFETY: the slice supplies the writable buffer and its actual length.
    let len = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    ensure!(
        len > 0 && len < buf.len(),
        "cannot locate the Windows system directory"
    );
    let system = PathBuf::from(OsString::from_wide(&buf[..len]));
    let powershell = system.join(r"WindowsPowerShell\v1.0\powershell.exe");
    ensure!(
        powershell.is_file(),
        "Windows PowerShell is unavailable for delayed cleanup"
    );
    let mut command = Command::new(powershell);
    command
        .current_dir(system)
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            CLEANUP,
        ])
        .env("OPENSUI_DELETE_FILE", aside)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0);
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locked_image_fallback_passes_only_literal_path_data() {
        let temp = tempfile::tempdir().unwrap();
        let aside = temp.path().join("水 & !value! ^ [1].old");
        let other = temp.path().join("水 & !value! ^ 1.old");
        std::fs::write(&aside, b"remove").unwrap();
        std::fs::write(&other, b"keep").unwrap();
        let mut command = cleanup_command(&aside).unwrap();
        assert!(Path::new(command.get_program()).is_absolute());
        assert_eq!(command.get_args().last().unwrap(), CLEANUP);
        assert!(command.status().unwrap().success());
        assert!(!aside.exists());
        assert_eq!(std::fs::read(other).unwrap(), b"keep");
    }
}
