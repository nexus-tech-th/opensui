//! Only the main window can advance this session. The webview never receives
//! package bytes, a Tauri resource ID, an installer path or an update URL.
mod activity;
mod package;

use crate::config::{DESKTOP_VERSION, MAIN_WINDOW_LABEL};
use package::Package;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, MutexGuard};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};
use tauri_plugin_updater::Update;

const EVENT: &str = "opensui:desktop-update";

fn public_key() -> Option<&'static str> {
    let key = env!("OPENSUI_PINNED_UPDATER_KEY");
    (!key.is_empty()).then_some(key)
}

pub fn configure(
    builder: tauri::Builder<tauri::Wry>,
    context: &mut tauri::Context<tauri::Wry>,
) -> tauri::Builder<tauri::Wry> {
    let Some(key) = public_key() else {
        return builder;
    };
    package::configure(context, key);
    builder.plugin(tauri_plugin_updater::Builder::new().build())
}

pub fn setup(app: &AppHandle) -> bool {
    let package = public_key().and_then(|_| Package::current(app));
    app.manage(Session::new(package));
    package.is_some()
}

pub fn installing(app: &AppHandle) -> bool {
    app.try_state::<Session>()
        .is_some_and(|s| s.lock().status.phase == Phase::Installing)
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Disabled,
    Idle,
    Checking,
    Current,
    Available,
    Downloading,
    Verifying,
    Ready,
    Installing,
    Installed,
    Restarting,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Problem {
    Feed,
    Network,
    TooLarge,
    Signature,
    Active,
    Daemon,
    Ssh,
    Install,
    Worker,
}

#[derive(Clone, Serialize)]
pub struct Status {
    phase: Phase,
    current: &'static str,
    version: Option<String>,
    windows: bool,
    downloaded: usize,
    total: Option<u64>,
    problem: Option<Problem>,
    revision: u64,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Status {},
    Check {},
    Download { version: String },
    Install { version: String },
    Restart { version: String },
    Dismiss { version: String },
}

enum Operation {
    Check(Package),
    Download(Arc<Update>),
    Install(Arc<Update>, Arc<Vec<u8>>),
    Restart,
}

struct Session(Mutex<Inner>);

struct Inner {
    package: Option<Package>,
    status: Status,
    candidate: Option<Arc<Update>>,
    bytes: Option<Arc<Vec<u8>>>,
    ssh_jobs: usize,
}

impl Session {
    fn new(package: Option<Package>) -> Self {
        Self(Mutex::new(Inner {
            package,
            status: Status {
                phase: if package.is_some() {
                    Phase::Idle
                } else {
                    Phase::Disabled
                },
                current: DESKTOP_VERSION,
                version: None,
                windows: cfg!(windows),
                downloaded: 0,
                total: None,
                problem: None,
                revision: 0,
            },
            candidate: None,
            bytes: None,
            ssh_jobs: 0,
        }))
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Inner {
    fn checked(&mut self, candidate: Option<Update>) -> Status {
        self.status.version = candidate.as_ref().map(|update| update.version.clone());
        self.candidate = candidate.map(Arc::new);
        self.set(
            if self.candidate.is_some() {
                Phase::Available
            } else {
                Phase::Current
            },
            None,
        )
    }

    fn verified(&mut self, bytes: Vec<u8>) -> Status {
        self.bytes = Some(Arc::new(bytes));
        self.set(Phase::Ready, None)
    }

    fn installed(&mut self) -> Status {
        self.bytes = None;
        self.candidate = None;
        self.set(Phase::Installed, None)
    }

    fn set(&mut self, phase: Phase, problem: Option<Problem>) -> Status {
        self.status.phase = phase;
        self.status.problem = problem;
        self.status.revision += 1;
        self.status.clone()
    }

    fn begin(&mut self, request: Request) -> Result<Option<Operation>, &'static str> {
        use Phase::*;
        let phase = self.status.phase;
        let same = |version: &str| self.status.version.as_deref() == Some(version);
        let (next, op) = match request {
            Request::Status {} => return Ok(None),
            Request::Check {} if matches!(phase, Idle | Current) => (
                Checking,
                Operation::Check(self.package.ok_or("Updater unavailable")?),
            ),
            Request::Download { version } if phase == Available && same(&version) => {
                self.status.downloaded = 0;
                self.status.total = None;
                (
                    Downloading,
                    Operation::Download(self.candidate.clone().ok_or("No update")?),
                )
            }
            Request::Install { version } if phase == Ready && same(&version) => (
                Installing,
                Operation::Install(
                    self.candidate.clone().ok_or("No update")?,
                    self.bytes.clone().ok_or("No verified download")?,
                ),
            ),
            Request::Restart { version } if phase == Installed && same(&version) => {
                (Restarting, Operation::Restart)
            }
            Request::Dismiss { version }
                if matches!(phase, Available | Ready) && same(&version) =>
            {
                self.candidate = None;
                self.bytes = None;
                self.status.version = None;
                self.set(Idle, None);
                return Ok(None);
            }
            _ => return Err("Update state changed"),
        };
        if matches!(next, Installing | Restarting) && self.ssh_jobs > 0 {
            self.set(phase, Some(Problem::Ssh));
            return Ok(None);
        }
        self.set(next, None);
        Ok(Some(op))
    }

    fn fail(&mut self, problem: Problem) -> Status {
        use Phase::*;
        let retry = match self.status.phase {
            Downloading | Verifying => Available,
            Installing => Ready,
            Restarting => Installed,
            _ => Idle,
        };
        self.set(retry, Some(problem))
    }
}

// Protect SSH operations in both directions. No state lock
// is held while spawning SSH, doing I/O, or invoking the platform installer.
pub struct SshJob(AppHandle);
impl Drop for SshJob {
    fn drop(&mut self) {
        self.0.state::<Session>().lock().ssh_jobs -= 1;
    }
}

pub fn begin_ssh_job(app: &AppHandle) -> Result<SshJob, String> {
    let session = app.state::<Session>();
    let mut inner = session.lock();
    if matches!(inner.status.phase, Phase::Installing | Phase::Restarting) {
        return Err("Wait for the desktop update to finish.".into());
    }
    inner.ssh_jobs += 1;
    Ok(SshJob(app.clone()))
}

fn change(app: &AppHandle, transform: impl FnOnce(&mut Inner) -> Status) {
    let status = transform(&mut app.state::<Session>().lock());
    let _ = app.emit_to(MAIN_WINDOW_LABEL, EVENT, status);
}

#[tauri::command]
pub fn desktop_update(window: WebviewWindow, request: Request) -> Result<Status, &'static str> {
    if window.label() != MAIN_WINDOW_LABEL {
        return Err("Desktop updates require the main window");
    }
    let app = window.app_handle().clone();
    let (status, operation) = {
        let session = app.state::<Session>();
        let mut inner = session.lock();
        let op = inner.begin(request)?;
        (inner.status.clone(), op)
    };
    if let Some(op) = operation {
        tauri::async_runtime::spawn(async move {
            if let Err(problem) = run(&app, op).await {
                change(&app, |inner| inner.fail(problem));
            }
        });
    }
    Ok(status)
}

async fn run(app: &AppHandle, operation: Operation) -> Result<(), Problem> {
    use Phase::*;
    match operation {
        Operation::Check(package) => {
            let candidate = package.check(app).await?;
            change(app, |inner| inner.checked(candidate));
        }
        Operation::Download(update) => {
            let bytes = package::download(&update, |downloaded, total| {
                change(app, |inner| {
                    inner.status.downloaded = downloaded;
                    inner.status.total = total;
                    inner.set(Downloading, None)
                });
            })
            .await?;
            change(app, |inner| inner.set(Verifying, None));
            let verified = tauri::async_runtime::spawn_blocking(move || {
                update.verify(&bytes).map_err(|_| Problem::Signature)?;
                Ok::<_, Problem>(bytes)
            })
            .await
            .map_err(|_| Problem::Worker)??;
            change(app, |inner| inner.verified(verified));
        }
        Operation::Install(update, bytes) => {
            let handle = app.clone();
            tauri::async_runtime::spawn_blocking(move || {
                activity::require_idle(&handle)?;
                install(&handle, &update, &bytes)
            })
            .await
            .map_err(|_| Problem::Worker)??;
            change(app, Inner::installed);
        }
        Operation::Restart => {
            let handle = app.clone();
            tauri::async_runtime::spawn_blocking(move || activity::require_idle(&handle))
                .await
                .map_err(|_| Problem::Worker)??;
            // Goes through the normal Exit event, including daemon ownership checks.
            app.request_restart();
        }
    }
    Ok(())
}

fn install(_app: &AppHandle, update: &Update, bytes: &[u8]) -> Result<(), Problem> {
    // NSIS needs the sidecar executable unlocked and exits directly, bypassing
    // RunEvent::Exit. Only stop an idle child we own, never an adopted process.
    #[cfg(windows)]
    let owned = _app
        .try_state::<Arc<crate::DaemonProcessSupervisor>>()
        .filter(|daemon| daemon.lifecycle().pid().is_some());
    #[cfg(windows)]
    if let Some(daemon) = &owned {
        let stopped = daemon.shutdown();
        _app.state::<crate::DesktopState>()
            .set_daemon_lifecycle(daemon.lifecycle());
        stopped.map_err(|_| Problem::Daemon)?;
    }
    // Tauri verifies the in-memory bytes AGAIN before extracting or executing.
    if update.install(bytes).is_ok() {
        return Ok(());
    }
    #[cfg(windows)]
    if let Some(daemon) = owned {
        // Only reached on installer launch failure.
        let handle = _app.clone();
        let restored = daemon.launch_or_adopt();
        handle
            .state::<crate::DesktopState>()
            .set_daemon_lifecycle(daemon.lifecycle());
        restored.map_err(|_| Problem::Daemon)?;
        let interval = std::time::Duration::from_millis(250);
        let _monitor = crate::daemon::spawn_health_monitor(&daemon, interval, move |lifecycle| {
            handle
                .state::<crate::DesktopState>()
                .set_daemon_lifecycle(lifecycle);
        });
    }
    Err(Problem::Install)
}
