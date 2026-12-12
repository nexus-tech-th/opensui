//! Use the actual process token for both the scheduled principal and the daemon
//! credential. Environment variables such as USERNAME are not identities.
use std::fs::{File, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;

use anyhow::{ensure, Context, Result};
use windows::core::{HSTRING, PWSTR};
use windows::Win32::Foundation::{LocalFree, HANDLE, HLOCAL};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows::Win32::Security::{
    GetAce, GetSecurityDescriptorControl, GetSecurityDescriptorDacl, GetTokenInformation,
    LookupAccountNameW, TokenUser, ACCESS_ALLOWED_ACE, ACE_HEADER, DACL_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
    SE_DACL_PROTECTED, TOKEN_QUERY, TOKEN_USER,
};
use windows::Win32::Storage::FileSystem::{
    GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_GENERIC_WRITE, WRITE_DAC,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

fn sid_string(sid: PSID) -> Result<String> {
    let mut text = PWSTR::null();
    // SAFETY: the callers keep the token/account backing storage alive. The
    // conversion allocates a nul-terminated string with LocalAlloc.
    unsafe {
        ConvertSidToStringSidW(sid, &mut text)?;
        let value = text.to_string();
        let _ = LocalFree(Some(HLOCAL(text.0.cast())));
        Ok(value?)
    }
}

pub(crate) fn current_sid() -> Result<String> {
    // DWORD/pointer aligned and large enough for TOKEN_USER plus SECURITY_MAX_SID_SIZE.
    let mut buffer = [0usize; 32];
    let mut token = HANDLE::default();
    // SAFETY: OpenProcessToken returns a new handle owned by this scope.
    // GetTokenInformation checks the buffer length and fills it before any read.
    unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let _guard = OwnedHandle::from_raw_handle(token.0);
        GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            size_of_val(&buffer) as u32,
            &mut 0,
        )?;
        sid_string((*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid)
    }
}

// Task Scheduler can return a DOMAIN\name instead of the SID supplied in XML.
pub(crate) fn is_account(account: &str, sid: &str) -> Result<bool> {
    if account == sid {
        return Ok(true);
    }
    if account.is_empty() || account.contains('\0') || account.starts_with("S-1-") {
        return Ok(false);
    }
    let mut buffer = [0u32; 32];
    let mut domain = [0u16; 256];
    let user = PSID(buffer.as_mut_ptr().cast());
    // SAFETY: both output buffers are passed with their actual capacities.
    unsafe {
        LookupAccountNameW(
            None,
            &HSTRING::from(account),
            Some(user),
            &mut (size_of_val(&buffer) as u32),
            Some(PWSTR(domain.as_mut_ptr())),
            &mut (domain.len() as u32),
            &mut Default::default(),
        )?;
    }
    Ok(sid_string(user)? == sid)
}

pub(crate) struct Descriptor(PSECURITY_DESCRIPTOR);

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: both constructors receive a LocalAlloc-owned security descriptor.
        unsafe {
            let _ = LocalFree(Some(HLOCAL(self.0 .0)));
        }
    }
}

impl Descriptor {
    pub(crate) fn user_only(sid: &str) -> Result<Self> {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        let sddl = HSTRING::from(format!("D:P(A;;GA;;;{sid})"));
        // SAFETY: the SDDL contains only the OS-provided SID. The returned
        // descriptor remains allocated for the lifetime of this wrapper.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &sddl,
                SDDL_REVISION_1,
                &mut sd,
                None,
            )?;
        }
        Ok(Self(sd))
    }

    pub(crate) fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0 .0,
            bInheritHandle: false.into(),
        }
    }
}

pub(crate) fn open_private_token(path: &Path) -> Result<File> {
    // Lock out other openers until the DACL is protected and the token written.
    // A new file is empty during setup. Never reopen a checked path for writing.
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .access_mode((FILE_GENERIC_READ | FILE_GENERIC_WRITE | WRITE_DAC).0)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
        .context("open private Windows daemon token")?;
    let handle = HANDLE(file.as_raw_handle());
    let sid = current_sid()?;
    let descriptor = Descriptor::user_only(&sid)?;
    // SAFETY: the file, ACL and security descriptors outlive every call.
    unsafe {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        GetFileInformationByHandle(handle, &mut info)?;
        ensure!(
            info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0 && info.nNumberOfLinks == 1,
            "refusing a linked Windows daemon token"
        );
        let mut acl = std::ptr::null_mut();
        let mut present = Default::default();
        GetSecurityDescriptorDacl(
            descriptor.0,
            &mut present,
            &mut acl,
            &mut Default::default(),
        )?;
        ensure!(
            present.as_bool() && !acl.is_null(),
            "missing user-only token ACL"
        );
        SetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(acl),
            None,
        )
        .ok()
        .context("apply user-only Windows daemon token permissions")?;
    }
    verify_token_acl(&file, &sid)?;
    Ok(file)
}

fn verify_token_acl(file: &File, sid: &str) -> Result<()> {
    let handle = HANDLE(file.as_raw_handle());
    // SAFETY: Windows validates the returned DACL. Its ACL and ACE pointers
    // stay within actual_sd until this scope ends.
    unsafe {
        // A filesystem without persistent ACLs must fail before writing a secret.
        let mut sd = PSECURITY_DESCRIPTOR::default();
        let mut actual = std::ptr::null_mut();
        GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut actual),
            None,
            Some(&mut sd),
        )
        .ok()?;
        ensure!(!sd.0.is_null(), "missing daemon token security descriptor");
        let actual_sd = Descriptor(sd);
        let mut flags = 0;
        GetSecurityDescriptorControl(actual_sd.0, &mut flags, &mut 0)?;
        ensure!(
            flags & SE_DACL_PROTECTED.0 != 0 && !actual.is_null() && (*actual).AceCount == 1,
            "Windows daemon token requires a protected user-only ACL"
        );
        let mut raw = std::ptr::null_mut();
        GetAce(actual, 0, &mut raw)?;
        const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
        let header = &*raw.cast::<ACE_HEADER>();
        ensure!(
            header.AceType == ACCESS_ALLOWED_ACE_TYPE
                && header.AceFlags == 0
                && header.AceSize as usize >= size_of::<ACCESS_ALLOWED_ACE>(),
            "unexpected Windows daemon token permission entry"
        );
        let user =
            PSID(std::ptr::addr_of_mut!((*raw.cast::<ACCESS_ALLOWED_ACE>()).SidStart).cast());
        ensure!(
            sid_string(user)? == sid,
            "Windows daemon token permission is for a different user"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bootstrap::load_or_create_daemon_token;

    #[test]
    fn initialized_and_existing_tokens_have_only_the_process_user_ace() {
        let temp = tempfile::tempdir().unwrap();
        let first = load_or_create_daemon_token(temp.path()).unwrap();
        assert!(first.repaired());
        let sid = current_sid().unwrap();
        verify_token_acl(&File::open(first.path()).unwrap(), &sid).unwrap();
        let second = load_or_create_daemon_token(temp.path()).unwrap();
        assert!(!second.repaired() && first.token() == second.token());
        verify_token_acl(&File::open(second.path()).unwrap(), &sid).unwrap();
    }

    #[test]
    fn linked_token_cannot_change_another_file() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("unrelated");
        std::fs::write(&target, "untouched").unwrap();
        std::fs::hard_link(&target, temp.path().join("daemon.token")).unwrap();
        assert!(load_or_create_daemon_token(temp.path()).is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "untouched");
    }
}
