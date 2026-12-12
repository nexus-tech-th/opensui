//! Local Task Scheduler 2.0. All COM objects stay on one blocking thread, and
//! task management needs no helper executable or localized CLI output.
use super::{definition, local_path, Task};
use crate::service::ServiceInstallConfig;
use crate::windows_user::{current_sid, is_account, verify_task_descriptor};
use anyhow::{bail, ensure, Context, Result};
use std::os::windows::fs::MetadataExt;
use std::time::{Duration, Instant};
use windows::core::{Interface, BSTR, HSTRING};
use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::Security::{DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION};
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, FILE_ATTRIBUTE_REPARSE_POINT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::TaskScheduler::{
    IExecAction, ILogonTrigger, IRegisteredTask, ITaskFolder, ITaskService, TaskScheduler,
    TASK_CREATE, TASK_DONT_ADD_PRINCIPAL_ACE, TASK_LOGON_INTERACTIVE_TOKEN, TASK_RUNLEVEL_LUA,
    TASK_STATE_DISABLED, TASK_STATE_QUEUED, TASK_STATE_READY, TASK_STATE_RUNNING,
};
use windows::Win32::System::Variant::VARIANT;

mod signals;
pub use signals::LogonSession;

pub(crate) enum Control {
    Start,
    Stop,
    Restart,
    Uninstall,
}

pub(crate) struct Status {
    pub installed: bool,
    pub active: bool,
    pub message: String,
}

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: instantiated only after a successful CoInitializeEx on this thread.
        unsafe { CoUninitialize() }
    }
}

fn current(system: bool) -> Result<Task> {
    ensure!(
        !system,
        "Windows supports only a per-user logon task. Omit --system"
    );
    Task::new(current_sid()?, &std::env::current_exe()?)
}

async fn with_scheduler<T: Send + 'static>(
    task: Task,
    action: impl FnOnce(&Task, &ITaskFolder) -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(move || {
        // SAFETY: no interfaces escape this thread or outlive the COM apartment.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            let _apartment = Apartment;
            let scheduler: ITaskService =
                CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
            let empty = VARIANT::default();
            scheduler
                .Connect(&empty, &empty, &empty, &empty)
                .context("connect to the local Windows Task Scheduler")?;
            let root = scheduler.GetFolder(&BSTR::from("\\"))?;
            action(&task, &root)
        }
    })
    .await?
}

impl Task {
    fn find(&self, root: &ITaskFolder) -> Result<Option<IRegisteredTask>> {
        // SAFETY: root belongs to the current thread's live COM apartment.
        match unsafe { root.GetTask(&BSTR::from(&self.name)) } {
            Ok(task) => {
                self.verify(&task).with_context(|| {
                    format!(
                        "refusing to manage a foreign or modified Windows logon task ({})",
                        self.name
                    )
                })?;
                Ok(Some(task))
            }
            Err(err) if err.code() == ERROR_FILE_NOT_FOUND.to_hresult() => Ok(None),
            Err(err) => Err(err).context("inspect Windows logon task"),
        }
    }

    fn verify(&self, task: &IRegisteredTask) -> Result<String> {
        // SAFETY: all COM output parameters point to initialized values, and
        // cast() uses QueryInterface to require the specific action/trigger.
        unsafe {
            // The registration's ACL can change independently of its definition.
            let security = (OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION).0 as i32;
            verify_task_descriptor(
                &String::try_from(task.GetSecurityDescriptor(security)?)?,
                &self.sid,
            )?;
            definition::verify(&String::try_from(task.Xml()?)?)?;
            ensure!(task.Enabled()?.as_bool(), "Windows logon task is disabled");
            let definition = task.Definition()?;
            let principal = definition.Principal()?;
            let mut id = BSTR::new();
            let mut user = BSTR::new();
            let mut logon = Default::default();
            let mut level = Default::default();
            principal.Id(&mut id)?;
            principal.UserId(&mut user)?;
            principal.LogonType(&mut logon)?;
            principal.RunLevel(&mut level)?;
            ensure!(
                id == "User"
                    && logon == TASK_LOGON_INTERACTIVE_TOKEN
                    && level == TASK_RUNLEVEL_LUA
                    && is_account(&String::try_from(user)?, &self.sid)?,
                "unexpected task principal"
            );
            let triggers = definition.Triggers()?;
            let mut count = 0;
            triggers.Count(&mut count)?;
            ensure!(count == 1, "unexpected task triggers");
            let mut target = BSTR::new();
            let trigger = triggers.get_Item(1)?.cast::<ILogonTrigger>()?;
            let mut enabled = Default::default();
            trigger.Enabled(&mut enabled)?;
            trigger.UserId(&mut target)?;
            ensure!(
                enabled.as_bool() && is_account(&String::try_from(target)?, &self.sid)?,
                "disabled logon trigger or unexpected logon identity"
            );

            let actions = definition.Actions()?;
            let mut context = BSTR::new();
            actions.Context(&mut context)?;
            actions.Count(&mut count)?;
            ensure!(count == 1 && context == "User", "unexpected task actions");
            let exec = actions.get_Item(1)?.cast::<IExecAction>()?;
            let mut path = BSTR::new();
            let mut arguments = BSTR::new();
            let mut directory = BSTR::new();
            let mut source = BSTR::new();
            exec.Path(&mut path)?;
            exec.Arguments(&mut arguments)?;
            exec.WorkingDirectory(&mut directory)?;
            definition.RegistrationInfo()?.Source(&mut source)?;
            let arguments = String::try_from(arguments)?;
            ensure!(
                String::try_from(path)?.eq_ignore_ascii_case(&self.exe)
                    && directory.is_empty()
                    && source == self.source(&arguments),
                "unexpected logon task command or ownership marker"
            );
            Ok(arguments)
        }
    }

    fn start(&self, task: &IRegisteredTask) -> Result<()> {
        // SAFETY: validated task, no runtime arguments or credentials.
        unsafe {
            let initial = task.State()?;
            ensure!(
                matches!(
                    initial,
                    TASK_STATE_READY | TASK_STATE_RUNNING | TASK_STATE_QUEUED
                ),
                "Windows logon task is disabled or its state is unavailable"
            );
            if initial == TASK_STATE_READY {
                task.Run(&VARIANT::default())
                    .context("start Windows logon task")?;
            }
            let started = Instant::now();
            loop {
                let state = task.State()?;
                if state == TASK_STATE_RUNNING && self.ready()? {
                    return Ok(());
                }
                // Run can return before the scheduler transitions out of Ready.
                let launching =
                    state == TASK_STATE_READY && started.elapsed() < Duration::from_secs(3);
                ensure!(
                    (launching || matches!(state, TASK_STATE_QUEUED | TASK_STATE_RUNNING))
                        && started.elapsed() < Duration::from_secs(30),
                    "Windows logon task did not become ready (last result 0x{:08x}). Check `opensui service logs`",
                    task.LastTaskResult()? as u32
                );
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }

    fn stop(&self, task: &IRegisteredTask) -> Result<()> {
        // Ask only this installation's daemon to drain. Task Scheduler's Stop
        // can terminate a process abruptly. Never fall back to a process kill.
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut sent = false;
        loop {
            if stopped(task)? {
                return Ok(());
            }
            ensure!(
                Instant::now() < deadline,
                "Windows logon task did not stop. Check Task Scheduler before retrying"
            );
            if !sent {
                sent = self.request_stop()?;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

fn stopped(task: &IRegisteredTask) -> Result<bool> {
    // Disabling a registration does not necessarily end an existing instance.
    // SAFETY: caller holds a verified local task in the current COM apartment.
    unsafe {
        match task.State()? {
            TASK_STATE_READY | TASK_STATE_DISABLED => Ok(task.GetInstances(0)?.Count()? == 0),
            TASK_STATE_RUNNING | TASK_STATE_QUEUED => Ok(false),
            _ => bail!("cannot verify Windows logon task state"),
        }
    }
}

pub(crate) async fn install(
    config: &ServiceInstallConfig,
    start: bool,
    print: bool,
) -> Result<Vec<String>> {
    let task = current(config.system)?;
    let arguments = task.arguments(config)?;
    let xml = task.xml(&arguments);
    if print {
        return Ok(vec![xml]);
    }
    let command =
        std::fs::symlink_metadata(&task.exe).context("inspect Windows task executable")?;
    ensure!(
        command.is_file() && command.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0,
        "Windows logon tasks require a regular executable without reparse points"
    );
    let resolved = local_path(&std::fs::canonicalize(&task.exe)?)?;
    if config.data_dir.try_exists()? {
        ensure!(config.data_dir.is_dir(), "--data-dir must be a directory");
    }
    for path in [&task.exe, &resolved, &local_path(&config.data_dir)?] {
        const DRIVE_FIXED: u32 = 3;
        // SAFETY: validated drive-absolute paths have an ASCII drive prefix.
        let kind = unsafe { GetDriveTypeW(&HSTRING::from(&path[..3])) };
        ensure!(
            kind == DRIVE_FIXED,
            "Windows logon tasks require fixed local drives"
        );
    }
    with_scheduler(task, move |task, root| {
        let registration = if let Some(existing) = task.find(root)? {
            ensure!(
                task.verify(&existing)? == arguments,
                "Windows logon task already has different options. Run `opensui service uninstall` first"
            );
            existing
        } else {
            // TASK_CREATE cannot replace a task created since lookup. The
            // scheduler needs SYSTEM access, the daemon itself does not.
            let acl = format!("O:{0}D:P(A;;FA;;;SY)(A;;FA;;;{0})", task.sid);
            // SAFETY: local folder, validated XML, no credentials or runtime arguments.
            let registered = unsafe {
                root.RegisterTask(
                    &BSTR::from(&task.name),
                    &BSTR::from(xml),
                    TASK_CREATE.0 | TASK_DONT_ADD_PRINCIPAL_ACE.0,
                    &VARIANT::default(),
                    &VARIANT::default(),
                    TASK_LOGON_INTERACTIVE_TOKEN,
                    &VARIANT::from(acl.as_str()),
                )
            }
            .context("register the per-user Windows logon task. Check Task Scheduler policy and permissions")?;
            ensure!(
                task.verify(&registered)? == arguments,
                "scheduler returned a different logon action"
            );
            registered
        };
        let hint = if start {
            task.start(&registration)
                .context("logon task is installed, but startup failed")?;
            "Daemon ready. Check `opensui service status`."
        } else {
            "Starts at sign-in. To run now use `opensui service start`."
        };
        Ok(vec![
            format!("Installed Windows Task Scheduler per-user logon task ({})", task.name),
            hint.to_owned(),
        ])
    })
    .await
}

pub(crate) async fn control(system: bool, action: Control) -> Result<Vec<String>> {
    with_scheduler(current(system)?, move |task, root| {
        let Some(registered) = task.find(root)? else {
            if matches!(action, Control::Uninstall) {
                return Ok(vec!["Windows logon task is not installed".into()]);
            }
            bail!("Windows logon task is not installed. Run `opensui service install` first");
        };
        let outcome = match action {
            Control::Start => {
                task.start(&registered)?;
                "running"
            }
            Control::Stop => {
                task.stop(&registered)?;
                "stopped"
            }
            Control::Restart => {
                task.stop(&registered)?;
                let checked = task.find(root)?.context("logon task disappeared")?;
                task.start(&checked)?;
                "restarted"
            }
            Control::Uninstall => {
                task.stop(&registered)?;
                let checked = task.find(root)?.context("logon task disappeared")?;
                ensure!(stopped(&checked)?, "Windows logon task is still active");
                // SAFETY: the freshly verified registration is stopped, and
                // the only name passed is the one derived from our SID and exe.
                unsafe { root.DeleteTask(&BSTR::from(&task.name), 0)? };
                "removed. OpenSUI data preserved"
            }
        };
        Ok(vec![format!(
            "Windows logon task ({}) {outcome}",
            task.name
        )])
    })
    .await
}

pub(crate) async fn status(system: bool) -> Result<Status> {
    with_scheduler(current(system)?, |task, root| {
        let Some(registered) = task.find(root)? else {
            return Ok(Status {
                installed: false,
                active: false,
                message: format!("Windows logon task is not installed ({})", task.name),
            });
        };
        // SAFETY: both reads are from the verified interface on this thread.
        let (state, result) = unsafe { (registered.State()?, registered.LastTaskResult()?) };
        let label = match state {
            TASK_STATE_RUNNING if task.ready()? => "running",
            TASK_STATE_RUNNING => "running (daemon not ready)",
            TASK_STATE_QUEUED => "queued",
            TASK_STATE_READY => "stopped",
            TASK_STATE_DISABLED => "disabled",
            _ => "unknown",
        };
        Ok(Status {
            installed: true,
            active: state == TASK_STATE_RUNNING,
            message: format!(
                "Windows Task Scheduler logon task ({}): {label}, last result 0x{:08x}",
                task.name, result as u32
            ),
        })
    })
    .await
}

pub(crate) fn logs(system: bool) -> Result<String> {
    let name = current(system)?.name;
    Ok(format!(
        "Open Task Scheduler Library → {name} → History, or Event Viewer → Applications and Services Logs → Microsoft → Windows → TaskScheduler → Operational. History may be disabled. Task Scheduler does not capture daemon output (--lines has no effect). For foreground diagnostics, stop the task and run `opensui serve` with the same options."
    ))
}
