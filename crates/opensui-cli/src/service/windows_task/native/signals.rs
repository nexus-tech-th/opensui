//! Task Scheduler reports running before the daemon binds. Two private kernel
//! events distinguish readiness from launch and request a normal server drain.
use super::{current, Task};
use crate::windows_user::Descriptor;
use anyhow::{ensure, Context, Result};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use tokio::sync::watch;
use windows::core::HSTRING;
use windows::Win32::Foundation::{
    GetLastError, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::System::Console::FreeConsole;
use windows::Win32::System::Threading::{
    CreateEventW, OpenEventW, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE, INFINITE,
    SYNCHRONIZATION_ACCESS_RIGHTS, SYNCHRONIZATION_SYNCHRONIZE,
};

impl Task {
    fn event(&self, suffix: &str) -> HSTRING {
        HSTRING::from(format!("Global\\{}.{}", self.name, suffix))
    }

    fn open_event(
        &self,
        suffix: &str,
        access: SYNCHRONIZATION_ACCESS_RIGHTS,
    ) -> Result<Option<OwnedHandle>> {
        // SAFETY: OpenEventW returns an owned handle on success, with no inheritance.
        unsafe {
            match OpenEventW(access, false, &self.event(suffix)) {
                Ok(handle) => Ok(Some(OwnedHandle::from_raw_handle(handle.0))),
                Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => Ok(None),
                Err(e) => Err(e.into()),
            }
        }
    }

    pub(super) fn ready(&self) -> Result<bool> {
        let Some(event) = self.open_event("ready", SYNCHRONIZATION_SYNCHRONIZE)? else {
            return Ok(false);
        };
        // SAFETY: the event stays open for this nonblocking wait.
        match unsafe { WaitForSingleObject(HANDLE(event.as_raw_handle()), 0) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(std::io::Error::last_os_error().into()),
        }
    }

    pub(super) fn request_stop(&self) -> Result<bool> {
        let Some(event) = self.open_event("stop", EVENT_MODIFY_STATE)? else {
            return Ok(false);
        };
        // SAFETY: the handle has EVENT_MODIFY_STATE and is still owned here.
        unsafe { SetEvent(HANDLE(event.as_raw_handle()))? };
        Ok(true)
    }
}

pub struct LogonSession {
    ready: OwnedHandle,
    pub shutdown: watch::Receiver<bool>,
}

impl LogonSession {
    pub fn begin() -> Result<Self> {
        let task = current(false)?;
        let sd = Descriptor::user_only(&task.sid)?;
        let create = |suffix| -> Result<OwnedHandle> {
            // SAFETY: the descriptor lives across creation. A preexisting object
            // might have another owner or ACL, so never attach the daemon to it.
            unsafe {
                let name = task.event(suffix);
                let h = CreateEventW(Some(&sd.attributes()), true, false, &name)?;
                let already_exists = GetLastError() == ERROR_ALREADY_EXISTS;
                let event = OwnedHandle::from_raw_handle(h.0);
                ensure!(!already_exists, "Windows logon task event already exists");
                Ok(event)
            }
        };
        let ready = create("ready")?;
        let stop = create("stop")?;
        let (tx, shutdown) = watch::channel(false);
        // A dedicated waiter sleeps in the kernel. It owns no server resources
        // and exits with this daemon if startup fails or Windows signs out.
        std::thread::Builder::new()
            .name("opensui-logon-stop".into())
            .spawn(move || {
                // SAFETY: this thread is the sole owner of the stop event.
                if unsafe { WaitForSingleObject(HANDLE(stop.as_raw_handle()), INFINITE) }
                    == WAIT_OBJECT_0
                {
                    let _ = tx.send(true);
                }
            })
            .context("start Windows logon task shutdown listener")?;
        // Detach only this process. Scheduled sessions never mint terminal links.
        unsafe {
            let _ = FreeConsole();
        }
        Ok(Self { ready, shutdown })
    }

    pub fn signal_ready(&self) -> Result<()> {
        // SAFETY: held until the daemon exits.
        unsafe { SetEvent(HANDLE(self.ready.as_raw_handle()))? };
        Ok(())
    }
}
