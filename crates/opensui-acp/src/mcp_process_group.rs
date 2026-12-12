use std::time::Duration;

use tokio::process::{Child, Command};

/// Owns a child process and the process group it created. The leader is never
/// reaped before group termination; after a successful reap no signal is ever
/// sent to the numeric PID/PGID again, avoiding PID-reuse accidents.
pub(crate) struct ProcessGroupSupervisor {
    child: Option<Child>,
    #[cfg(windows)]
    windows_job: opensui_sandbox::WindowsJobGuard,
    reaped: bool,
}

impl ProcessGroupSupervisor {
    pub(crate) fn spawn(command: &mut Command) -> std::io::Result<Self> {
        #[cfg(windows)]
        let (child, windows_job) = opensui_sandbox::spawn_in_windows_job(command)?;
        #[cfg(not(windows))]
        let child = command.spawn()?;
        Ok(Self {
            child: Some(child),
            #[cfg(windows)]
            windows_job,
            reaped: false,
        })
    }

    pub(crate) fn child_mut(&mut self) -> &mut Child {
        self.child.as_mut().expect("process child missing")
    }

    /// Terminate the still-owned process group and reap the direct child.
    /// The grace period is a sleep rather than a wait so a leader that exits
    /// during the grace period remains an unreaped zombie owned by this process
    /// until after the group signal decision has been made.
    pub(crate) async fn terminate(&mut self, grace: Duration, reap_timeout: Duration) {
        if self.reaped {
            return;
        }
        if !grace.is_zero() {
            tokio::time::sleep(grace).await;
        }
        self.signal_group_if_owned();
        let Some(child) = self.child.as_mut() else {
            self.reaped = true;
            return;
        };
        let _ = child.start_kill();
        if matches!(
            tokio::time::timeout(reap_timeout, child.wait()).await,
            Ok(Ok(_))
        ) {
            self.reaped = true;
        }
    }

    fn signal_group_if_owned(&self) {
        if self.reaped {
            return;
        }
        #[cfg(unix)]
        if let Some(pid) = self.child.as_ref().and_then(Child::id) {
            if pid > 1 && pid <= i32::MAX as u32 {
                unsafe {
                    libc::kill(-(pid as i32), libc::SIGKILL);
                }
            }
        }
        #[cfg(windows)]
        {
            let _ = opensui_sandbox::terminate_windows_child_tree(
                Some(&self.windows_job),
                self.child.as_ref().and_then(Child::id),
            );
        }
    }
}

impl Drop for ProcessGroupSupervisor {
    fn drop(&mut self) {
        if self.reaped {
            return;
        }
        self.signal_group_if_owned();
        let Some(mut child) = self.child.take() else {
            return;
        };
        let _ = child.start_kill();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = child.wait().await;
            });
        } else {
            // Command::kill_on_drop(true) is the non-runtime fallback; Tokio's
            // orphan reaper then reaps best-effort. This branch should be rare
            // because sessions are created and dropped inside the runtime.
            drop(child);
        }
    }
}
