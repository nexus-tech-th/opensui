pub mod config;
pub mod daemon;
pub mod external_open;
pub mod loopback_http;
pub mod ssh_deploy;
pub mod tray;
mod updater;

use config::{
    DaemonConnectionInfo, DeskPetMood, DeskPetState, DesktopConfig, DESKTOP_VERSION,
    DESK_PET_WINDOW_LABEL, MAIN_WINDOW_LABEL, PRODUCT_NAME,
};
use daemon::{
    resolve_opensui_binary_from_environment, DaemonAttachOutcome, DaemonBinaryResolution,
    DaemonBinarySource, DaemonBind, DaemonLaunchPlan, DaemonLifecycleState,
    DaemonProcessSupervisor,
};
use serde::Serialize;
use ssh_deploy::{
    SshHostEntry, SshHostProbeResult, SshInstallRequest, SshInstallResult, SshTunnelInfo,
    SshTunnelSupervisor,
};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use tray::{TrayAction, TrayEffect};

const EVENT_DESK_PET_STATE: &str = "opensui:desk-pet-state";
const EVENT_OPEN_NEEDS_YOU: &str = "opensui://open-needs-you";
const EVENT_OPEN_ROUTE: &str = "opensui://open-route";
const EVENT_AGENTS_PAUSED: &str = "opensui://agents-paused";
const EVENT_SSH_INSTALL_LOG: &str = "opensui:ssh-install-log";

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DesktopStatus {
    pub product_name: String,
    pub version: String,
    pub daemon_endpoint: String,
    pub daemon_data_dir: std::path::PathBuf,
    pub daemon_binary: Option<String>,
    pub daemon_binary_source: Option<DaemonBinarySource>,
    pub daemon_lifecycle: DaemonLifecycleState,
    pub desk_pet: DeskPetState,
    pub agents_paused: bool,
    pub main_window_label: String,
    pub desk_pet_window_label: String,
}

#[derive(Debug)]
struct DesktopCore {
    config: DesktopConfig,
    config_error: Option<String>,
    daemon_binary: Option<String>,
    daemon_binary_source: Option<DaemonBinarySource>,
    daemon_lifecycle: DaemonLifecycleState,
    agents_paused: bool,
}

#[derive(Debug)]
pub struct DesktopState {
    inner: Mutex<DesktopCore>,
    ssh_tunnels: Arc<SshTunnelSupervisor>,
}

impl DesktopState {
    pub fn new(config: DesktopConfig) -> Self {
        Self {
            inner: Mutex::new(DesktopCore {
                config,
                config_error: None,
                daemon_binary: None,
                daemon_binary_source: None,
                daemon_lifecycle: DaemonLifecycleState::Stopped,
                agents_paused: false,
            }),
            ssh_tunnels: Arc::new(SshTunnelSupervisor::new()),
        }
    }

    pub fn from_env_iter<I, K, V>(vars: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<str>,
        V: AsRef<str>,
    {
        match DesktopConfig::from_env_iter(vars) {
            Ok(config) => Self::new(config),
            Err(error) => {
                let message = format!("OpenSUI desktop configuration error: {error}");
                eprintln!("{message}; local daemon attach and autostart are disabled");
                let config = DesktopConfig {
                    autostart_daemon: false,
                    ..DesktopConfig::default()
                };
                Self {
                    inner: Mutex::new(DesktopCore {
                        config,
                        config_error: Some(message.clone()),
                        daemon_binary: None,
                        daemon_binary_source: None,
                        daemon_lifecycle: DaemonLifecycleState::Failed { reason: message },
                        agents_paused: false,
                    }),
                    ssh_tunnels: Arc::new(SshTunnelSupervisor::new()),
                }
            }
        }
    }

    pub fn from_environment() -> Self {
        Self::from_env_iter(std::env::vars())
    }

    pub fn config_error(&self) -> Option<String> {
        self.lock().config_error.clone()
    }

    fn lock(&self) -> MutexGuard<'_, DesktopCore> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn ssh_tunnels(&self) -> &SshTunnelSupervisor {
        self.ssh_tunnels.as_ref()
    }

    pub fn ssh_tunnels_arc(&self) -> Arc<SshTunnelSupervisor> {
        Arc::clone(&self.ssh_tunnels)
    }

    pub fn desk_pet(&self) -> DeskPetState {
        self.lock().config.desk_pet.clone()
    }

    pub fn toggle_desk_pet(&self) -> DeskPetState {
        let mut core = self.lock();
        core.config.desk_pet.toggle_visible();
        core.config.desk_pet.clone()
    }

    pub fn set_desk_pet_visible(&self, visible: bool) -> DeskPetState {
        let mut core = self.lock();
        core.config.desk_pet.set_visible(visible);
        core.config.desk_pet.clone()
    }

    pub fn set_desk_pet_mood(&self, mood: DeskPetMood) -> DeskPetState {
        let mut core = self.lock();
        core.config.desk_pet.set_mood(mood);
        core.config.desk_pet.clone()
    }

    pub fn config_snapshot(&self) -> DesktopConfig {
        self.lock().config.clone()
    }

    pub fn daemon_endpoint(&self) -> String {
        self.lock().config.daemon_endpoint.origin()
    }

    pub fn autostart_daemon(&self) -> bool {
        self.lock().config.autostart_daemon
    }

    pub fn daemon_connection(&self) -> Result<DaemonConnectionInfo, String> {
        let core = self.lock();
        if let Some(error) = &core.config_error {
            return Err(error.clone());
        }
        let config = core.config.clone();
        drop(core);
        config
            .daemon_connection()
            .map_err(|error| format!("failed to read daemon token: {error}"))
    }

    pub fn daemon_launch_plan(&self) -> Result<Option<DaemonLaunchPlan>, String> {
        self.daemon_launch_plan_with(resolve_opensui_binary_from_environment)
    }

    fn daemon_launch_plan_with<R>(
        &self,
        resolve_binary: R,
    ) -> Result<Option<DaemonLaunchPlan>, String>
    where
        R: FnOnce() -> Result<DaemonBinaryResolution, daemon::DaemonBinaryResolutionError>,
    {
        let mut core = self.lock();
        if let Some(error) = &core.config_error {
            return Err(error.clone());
        }
        if !core.config.autostart_daemon || !core.config.daemon_endpoint.is_loopback() {
            return Ok(None);
        }
        if !core.config.daemon_endpoint.is_plain_http() {
            return Err(
                "local daemon supervision only supports plain http loopback endpoints".to_owned(),
            );
        }
        let resolution = resolve_binary()
            .map_err(|error| format!("failed to resolve OpenSUI CLI binary: {error}"))?;
        core.daemon_binary = Some(resolution.binary.clone());
        core.daemon_binary_source = Some(resolution.source);
        daemon_launch_plan_for_config(&core.config, &resolution)
    }

    pub fn set_daemon_lifecycle(&self, lifecycle: DaemonLifecycleState) {
        self.lock().daemon_lifecycle = lifecycle;
    }

    pub fn set_agents_paused(&self, paused: bool) {
        self.lock().agents_paused = paused;
    }

    pub fn status(&self) -> DesktopStatus {
        let core = self.lock();
        DesktopStatus {
            product_name: PRODUCT_NAME.to_owned(),
            version: DESKTOP_VERSION.to_owned(),
            daemon_endpoint: core.config.daemon_endpoint.origin(),
            daemon_data_dir: core.config.data_dir.clone(),
            daemon_binary: core.daemon_binary.clone(),
            daemon_binary_source: core.daemon_binary_source,
            daemon_lifecycle: core.daemon_lifecycle.clone(),
            desk_pet: core.config.desk_pet.clone(),
            agents_paused: core.agents_paused,
            main_window_label: MAIN_WINDOW_LABEL.to_owned(),
            desk_pet_window_label: DESK_PET_WINDOW_LABEL.to_owned(),
        }
    }
}

impl Default for DesktopState {
    fn default() -> Self {
        Self::new(DesktopConfig::default())
    }
}

fn daemon_launch_plan_for_config(
    config: &DesktopConfig,
    binary: &DaemonBinaryResolution,
) -> Result<Option<DaemonLaunchPlan>, String> {
    if !config.autostart_daemon || !config.daemon_endpoint.is_loopback() {
        return Ok(None);
    }
    if !config.daemon_endpoint.is_plain_http() {
        return Err(
            "local daemon supervision only supports plain http loopback endpoints".to_owned(),
        );
    }
    let socket_addr = config
        .daemon_endpoint
        .loopback_socket_addr()
        .ok_or_else(|| {
            "daemon endpoint does not resolve to a concrete loopback socket".to_owned()
        })?;
    let plan = DaemonLaunchPlan::new(
        binary.binary.clone(),
        DaemonBind::new(socket_addr),
        false,
        daemon::DEFAULT_SHUTDOWN_GRACE,
        &config.data_dir,
    )
    .map_err(|error| format!("invalid local daemon launch plan: {error}"))?;
    Ok(Some(plan))
}

#[tauri::command]
fn toggle_desk_pet(
    app: AppHandle,
    state: tauri::State<'_, DesktopState>,
) -> Result<DeskPetState, String> {
    let next = state.toggle_desk_pet();
    apply_desk_pet_visibility(&app, next.visible)?;
    emit_desk_pet_state(&app, &next);
    Ok(next)
}

#[tauri::command]
fn set_desk_pet_mood(
    mood: DeskPetMood,
    app: AppHandle,
    state: tauri::State<'_, DesktopState>,
) -> Result<DeskPetState, String> {
    let next = state.set_desk_pet_mood(mood);
    emit_desk_pet_state(&app, &next);
    Ok(next)
}

#[tauri::command]
fn get_daemon_endpoint(state: tauri::State<'_, DesktopState>) -> String {
    state.daemon_endpoint()
}

#[tauri::command]
fn get_daemon_connection(
    state: tauri::State<'_, DesktopState>,
) -> Result<DaemonConnectionInfo, String> {
    state.daemon_connection()
}

#[tauri::command]
fn get_desktop_status(state: tauri::State<'_, DesktopState>) -> DesktopStatus {
    state.status()
}

fn valid_internal_route(hash: &str) -> bool {
    hash.starts_with("#/")
        && hash
            .chars()
            .all(|ch| !ch.is_control() && !ch.is_whitespace())
}

fn validated_internal_route(hash: Option<String>) -> Result<Option<String>, String> {
    match hash {
        Some(route) if !route.is_empty() => {
            if valid_internal_route(&route) {
                Ok(Some(route))
            } else {
                Err("open_main_window only accepts an internal `#/…` route".to_owned())
            }
        }
        _ => Ok(None),
    }
}

#[tauri::command]
fn open_main_window(app: AppHandle, hash: Option<String>) -> Result<(), String> {
    let route = validated_internal_route(hash)?;
    show_main_window(&app);
    if let Some(route) = route {
        app.emit(EVENT_OPEN_ROUTE, route)
            .map_err(|error| format!("failed to emit main-window route: {error}"))?;
    }
    Ok(())
}

#[tauri::command]
async fn open_external_url(url: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || external_open::open_external_url_blocking(&url))
        .await
        .map_err(|error| format!("external URL opener worker failed: {error}"))?
}

#[derive(Clone, Debug, Serialize)]
struct SshInstallLogEvent {
    target: String,
    stream: String,
    line: String,
}

#[tauri::command]
fn list_ssh_hosts() -> Result<Vec<SshHostEntry>, String> {
    ssh_deploy::list_ssh_hosts()
}

#[tauri::command]
async fn probe_ssh_host(app: AppHandle, target: String) -> Result<SshHostProbeResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _job = updater::begin_ssh_job(&app)?;
        Ok(ssh_deploy::probe_ssh_host(&target))
    })
    .await
    .map_err(|error| format!("SSH probe worker failed: {error}"))?
}

#[tauri::command]
async fn install_opensui_over_ssh(
    app: AppHandle,
    request: SshInstallRequest,
) -> Result<SshInstallResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _job = updater::begin_ssh_job(&app)?;
        let target = request.target.clone();
        ssh_deploy::install_opensui_over_ssh(&request, move |stream, line| {
            let event = SshInstallLogEvent {
                target: target.clone(),
                stream: stream.to_owned(),
                line: line.to_owned(),
            };
            if let Err(error) = app.emit(EVENT_SSH_INSTALL_LOG, event) {
                eprintln!("failed to emit SSH installer log event: {error}");
            }
        })
    })
    .await
    .map_err(|error| format!("SSH installer worker failed: {error}"))?
}

#[tauri::command]
async fn start_ssh_tunnel(
    app: AppHandle,
    state: tauri::State<'_, DesktopState>,
    target: String,
    local_port: Option<u16>,
    remote_port: Option<u16>,
) -> Result<SshTunnelInfo, String> {
    let tunnels = state.ssh_tunnels_arc();
    tauri::async_runtime::spawn_blocking(move || {
        let _job = updater::begin_ssh_job(&app)?;
        tunnels.start_tunnel(&target, local_port, remote_port)
    })
    .await
    .map_err(|error| format!("SSH tunnel startup worker failed: {error}"))?
}

#[tauri::command]
async fn stop_ssh_tunnel(
    app: AppHandle,
    state: tauri::State<'_, DesktopState>,
    target: String,
) -> Result<bool, String> {
    let tunnels = state.ssh_tunnels_arc();
    tauri::async_runtime::spawn_blocking(move || {
        let _job = updater::begin_ssh_job(&app)?;
        tunnels.stop_tunnel(&target)
    })
    .await
    .map_err(|error| format!("SSH tunnel stop worker failed: {error}"))?
}

#[tauri::command]
fn list_ssh_tunnels(state: tauri::State<'_, DesktopState>) -> Vec<SshTunnelInfo> {
    state.ssh_tunnels().list_tunnels()
}

fn emit_desk_pet_state(app: &AppHandle, state: &DeskPetState) {
    if let Err(error) = app.emit(EVENT_DESK_PET_STATE, state) {
        eprintln!("failed to emit desk pet state: {error}");
    }
}

fn apply_desk_pet_visibility(app: &AppHandle, visible: bool) -> Result<(), String> {
    let window = app
        .get_webview_window(DESK_PET_WINDOW_LABEL)
        .ok_or_else(|| format!("window `{DESK_PET_WINDOW_LABEL}` is not registered"))?;
    let result = if visible {
        window.show()
    } else {
        window.hide()
    };
    result.map_err(|error| format!("failed to update desk pet visibility: {error}"))
}

fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        if window.is_minimized().unwrap_or(false) {
            let _ = window.unminimize();
        }
        if let Err(error) = window.show().and_then(|()| window.set_focus()) {
            eprintln!("failed to show main OpenSUI window: {error}");
        }
    }
}

fn spawn_pause_all_agents_request(app: &AppHandle) {
    let connection = app.state::<DesktopState>().daemon_connection();
    let app_handle = app.clone();
    std::thread::spawn(move || {
        let outcome = match connection {
            Ok(connection) => tray::pause_all_agents(&connection),
            Err(error) => tray::PauseAllAgentsOutcome::failure(error),
        };
        if outcome.success {
            app_handle.state::<DesktopState>().set_agents_paused(true);
        }
        if let Err(error) = app_handle.emit(EVENT_AGENTS_PAUSED, outcome) {
            eprintln!("failed to emit agents-paused result: {error}");
        }
    });
}

fn handle_tray_action(app: &AppHandle, action: TrayAction) {
    let state = app.state::<DesktopState>();
    let current = state.desk_pet();
    let dispatch = tray::dispatch_tray_action(action, current.visible);

    if let Some(next_visible) = dispatch.next_desk_pet_visible {
        let next = state.set_desk_pet_visible(next_visible);
        if let Err(error) = apply_desk_pet_visibility(app, next.visible) {
            eprintln!("{error}");
        } else {
            emit_desk_pet_state(app, &next);
        }
    }

    for effect in dispatch.effects {
        match effect {
            TrayEffect::ShowMainWindow => show_main_window(app),
            TrayEffect::ToggleDeskPetWindow => {}
            TrayEffect::OpenNeedsYouInbox => {
                if let Err(error) = app.emit(EVENT_OPEN_NEEDS_YOU, "needs-you") {
                    eprintln!("failed to emit Needs You navigation: {error}");
                }
            }
            TrayEffect::PauseAllAgents => spawn_pause_all_agents_request(app),
            TrayEffect::OpenDesktopUpdates => {
                let _ = app.emit_to(
                    MAIN_WINDOW_LABEL,
                    EVENT_OPEN_ROUTE,
                    "#/settings/general/desktop-updates",
                );
            }
            TrayEffect::QuitApplication => app.exit(0),
        }
    }
}

#[cfg(desktop)]
fn setup_tray(app: &mut tauri::App, updates: bool) -> tauri::Result<()> {
    use tauri::menu::{Menu, MenuItem};
    use tauri::tray::TrayIconBuilder;

    let menu = Menu::new(app)?;
    for spec in tray::tray_menu() {
        if !updates && spec.id == tray::TrayMenuItemId::DesktopUpdates {
            continue;
        }
        let item = MenuItem::with_id(
            app,
            spec.id.as_str(),
            spec.label,
            spec.enabled,
            None::<&str>,
        )?;
        menu.append(&item)?;
    }

    let mut builder = TrayIconBuilder::with_id(tray::TRAY_ICON_ID)
        .menu(&menu)
        .tooltip(tray::TRAY_TOOLTIP)
        .show_menu_on_left_click(true)
        .on_menu_event(|app, event| {
            if let Some(action) = tray::action_for_menu_id(event.id.as_ref()) {
                handle_tray_action(app, action);
            }
        });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }

    builder.build(app)?;
    Ok(())
}

#[cfg(not(desktop))]
fn setup_tray(_app: &mut tauri::App, _updates: bool) -> tauri::Result<()> {
    Ok(())
}

fn setup_daemon(app: &mut tauri::App) -> tauri::Result<()> {
    let state = app.state::<DesktopState>();
    let app_handle = app.handle().clone();
    if let Some((supervisor, _monitor)) = initialize_daemon_supervisor(
        &state,
        resolve_opensui_binary_from_environment,
        Duration::from_millis(150),
        Duration::from_millis(250),
        move |lifecycle| {
            app_handle
                .state::<DesktopState>()
                .set_daemon_lifecycle(lifecycle);
        },
    ) {
        app.manage(supervisor);
    }
    Ok(())
}

fn initialize_daemon_supervisor<R, F>(
    state: &DesktopState,
    resolve_binary: R,
    readiness_poll_interval: Duration,
    monitor_interval: Duration,
    on_state: F,
) -> Option<(
    Arc<DaemonProcessSupervisor>,
    Option<std::thread::JoinHandle<()>>,
)>
where
    R: FnOnce() -> Result<DaemonBinaryResolution, daemon::DaemonBinaryResolutionError>,
    F: FnMut(DaemonLifecycleState) + Send + 'static,
{
    if let Some(error) = state.config_error() {
        state.set_daemon_lifecycle(DaemonLifecycleState::Failed {
            reason: error.clone(),
        });
        eprintln!("OpenSUI daemon initialization skipped due to configuration error: {error}");
        return None;
    }

    let config = state.config_snapshot();
    if !config.daemon_endpoint.is_loopback() {
        if config.autostart_daemon {
            eprintln!(
                "OpenSUI daemon autostart is disabled for non-loopback endpoint; not spawning a local daemon"
            );
        }
        return None;
    }

    if !config.daemon_endpoint.is_plain_http() {
        if config.autostart_daemon {
            state.set_daemon_lifecycle(DaemonLifecycleState::Failed {
                reason: "local daemon supervision only supports plain http loopback endpoints; refusing to spawn a plain HTTP daemon for an https endpoint".to_owned(),
            });
            eprintln!(
                "OpenSUI daemon autostart refused: cannot spawn a plain HTTP daemon for an https loopback endpoint"
            );
        }
        return None;
    }

    let Some(socket_addr) = config.daemon_endpoint.loopback_socket_addr() else {
        state.set_daemon_lifecycle(DaemonLifecycleState::Failed {
            reason: "invalid local daemon launch policy: daemon endpoint does not resolve to a concrete loopback socket".to_owned(),
        });
        eprintln!(
            "OpenSUI daemon startup disabled: loopback endpoint does not resolve to a socket address"
        );
        return None;
    };
    let bind = DaemonBind::new(socket_addr);

    let attach_supervisor = match DaemonProcessSupervisor::new_attach_only(bind, &config.data_dir) {
        Ok(supervisor) => supervisor,
        Err(error) => {
            state.set_daemon_lifecycle(DaemonLifecycleState::Failed {
                reason: format!("unsafe local daemon bind: {error}"),
            });
            eprintln!("OpenSUI daemon startup refused an unsafe bind: {error}");
            return None;
        }
    };

    match attach_supervisor.try_attach_existing() {
        Ok(true) => {
            let supervisor = Arc::new(attach_supervisor);
            state.set_daemon_lifecycle(supervisor.lifecycle());
            let monitor = daemon::spawn_health_monitor(&supervisor, monitor_interval, on_state);
            eprintln!("OpenSUI desktop attached to an already healthy local daemon");
            return Some((supervisor, Some(monitor)));
        }
        Ok(false) => {
            if !config.autostart_daemon {
                state.set_daemon_lifecycle(DaemonLifecycleState::Stopped);
                return None;
            }
        }
        Err(error) => {
            state.set_daemon_lifecycle(attach_supervisor.lifecycle());
            eprintln!("OpenSUI desktop refused to attach to local daemon endpoint: {error}");
            return None;
        }
    }

    let plan = match state.daemon_launch_plan_with(resolve_binary) {
        Ok(Some(plan)) => plan,
        Ok(None) => return None,
        Err(error) => {
            state.set_daemon_lifecycle(DaemonLifecycleState::Failed {
                reason: format!("invalid local daemon launch policy: {error}"),
            });
            eprintln!("OpenSUI daemon autostart is disabled by invalid launch policy: {error}");
            return None;
        }
    };

    let supervisor = match DaemonProcessSupervisor::new(plan) {
        Ok(supervisor) => Arc::new(supervisor),
        Err(error) => {
            state.set_daemon_lifecycle(DaemonLifecycleState::Failed {
                reason: format!("unsafe local daemon bind: {error}"),
            });
            eprintln!("OpenSUI daemon autostart refused an unsafe bind: {error}");
            return None;
        }
    };

    match supervisor.launch_or_adopt() {
        Ok(DaemonAttachOutcome::Adopted) => {
            state.set_daemon_lifecycle(supervisor.lifecycle());
            let monitor = daemon::spawn_health_monitor(&supervisor, monitor_interval, on_state);
            eprintln!("OpenSUI daemon autostart adopted an already healthy local daemon");
            Some((supervisor, Some(monitor)))
        }
        Ok(DaemonAttachOutcome::Spawned(pid)) => {
            state.set_daemon_lifecycle(supervisor.lifecycle());
            eprintln!("OpenSUI daemon autostart launched local child process pid {pid}");
            let ready_state = supervisor.wait_until_ready(readiness_poll_interval);
            state.set_daemon_lifecycle(ready_state.clone());
            if ready_state.is_ready() {
                let monitor = daemon::spawn_health_monitor(&supervisor, monitor_interval, on_state);
                eprintln!("OpenSUI daemon local child process pid {pid} is healthy and ready");
                Some((supervisor, Some(monitor)))
            } else {
                eprintln!(
                    "OpenSUI daemon local child process pid {pid} did not become ready: {ready_state:?}"
                );
                Some((supervisor, None))
            }
        }
        Err(error) => {
            state.set_daemon_lifecycle(supervisor.lifecycle());
            eprintln!("failed to autostart OpenSUI daemon: {error}");
            Some((supervisor, None))
        }
    }
}

fn shutdown_daemon(app: &AppHandle) {
    if let Some(supervisor) = app.try_state::<Arc<DaemonProcessSupervisor>>() {
        let shutdown_result = supervisor.shutdown();
        app.state::<DesktopState>()
            .set_daemon_lifecycle(supervisor.lifecycle());
        if let Err(error) = shutdown_result {
            eprintln!("failed to stop OpenSUI daemon cleanly: {error}");
        }
    }
}

fn shutdown_ssh_tunnels(app: &AppHandle) {
    if let Some(state) = app.try_state::<DesktopState>() {
        state.ssh_tunnels().stop_all();
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let mut context = tauri::generate_context!();
    let app = updater::configure(tauri::Builder::default(), &mut context)
        .manage(DesktopState::from_environment())
        .invoke_handler(tauri::generate_handler![
            toggle_desk_pet,
            set_desk_pet_mood,
            get_daemon_endpoint,
            get_daemon_connection,
            get_desktop_status,
            updater::desktop_update,
            open_main_window,
            open_external_url,
            list_ssh_hosts,
            probe_ssh_host,
            install_opensui_over_ssh,
            start_ssh_tunnel,
            stop_ssh_tunnel,
            list_ssh_tunnels,
        ])
        .setup(|app| {
            let updates = updater::setup(app.handle());
            setup_tray(app, updates)?;
            setup_daemon(app)?;
            Ok(())
        })
        .build(context)
        .expect("error while building the OpenSUI desktop application");

    app.run(|app_handle, event| match event {
        tauri::RunEvent::ExitRequested { api, .. } if updater::installing(app_handle) => {
            api.prevent_exit();
        }
        tauri::RunEvent::ExitRequested { .. } => {
            shutdown_ssh_tunnels(app_handle);
        }
        tauri::RunEvent::Exit => {
            shutdown_ssh_tunnels(app_handle);
            shutdown_daemon(app_handle);
        }
        _ => {}
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_binary_resolution() -> DaemonBinaryResolution {
        DaemonBinaryResolution {
            binary: "opensui".to_owned(),
            source: DaemonBinarySource::Path,
        }
    }

    #[test]
    fn desktop_state_starts_hidden_on_safe_loopback_defaults() {
        let state = DesktopState::default();
        let status = state.status();
        assert_eq!(status.product_name, PRODUCT_NAME);
        assert_eq!(status.version, DESKTOP_VERSION);
        assert_eq!(status.daemon_endpoint, config::DEFAULT_DAEMON_ENDPOINT);
        assert!(!status.desk_pet.visible);
        assert_eq!(status.daemon_lifecycle, DaemonLifecycleState::Stopped);
        assert!(!status.agents_paused);
    }

    #[test]
    fn desktop_state_mutations_are_serialized_for_ipc_snapshots() {
        let state = DesktopState::default();
        let visible = state.toggle_desk_pet();
        assert!(visible.visible);
        let mood = state.set_desk_pet_mood(DeskPetMood::Delegating);
        assert_eq!(mood.mood, DeskPetMood::Delegating);
        state.set_agents_paused(true);

        let json = serde_json::to_value(state.status()).expect("status serializes");
        assert_eq!(
            json["daemon_endpoint"],
            serde_json::json!(config::DEFAULT_DAEMON_ENDPOINT)
        );
        assert_eq!(json["desk_pet"]["mood"], serde_json::json!("delegating"));
        assert_eq!(json["agents_paused"], serde_json::json!(true));
        assert_eq!(json["main_window_label"], serde_json::json!("main"));
        assert_eq!(json["desk_pet_window_label"], serde_json::json!("desk-pet"));
    }

    #[test]
    fn tray_event_names_match_desktop_bridge_contract() {
        assert_eq!(EVENT_AGENTS_PAUSED, "opensui://agents-paused");
        assert_eq!(EVENT_OPEN_NEEDS_YOU, "opensui://open-needs-you");
    }

    #[test]
    fn autostart_launch_plan_spawns_opensui_serve_on_configured_loopback_port() {
        let config = DesktopConfig::from_env_iter([
            ("OPENSUI_AUTOSTART_DAEMON", "true"),
            ("OPENSUI_DAEMON_URL", "http://127.0.0.2:4410"),
        ])
        .expect("loopback autostart config is valid");
        let plan = daemon_launch_plan_for_config(&config, &test_binary_resolution())
            .expect("launch plan is valid")
            .expect("loopback autostart produces a launch plan");
        assert_eq!(plan.binary, "opensui");
        let data_dir = config.data_dir.to_string_lossy().into_owned();
        assert_eq!(
            plan.args,
            [
                "--data-dir".to_owned(),
                data_dir.clone(),
                "serve".to_owned(),
                "--bind".to_owned(),
                "127.0.0.2:4410".to_owned(),
            ]
        );
        assert_eq!(plan.data_dir, config.data_dir);
        assert_eq!(
            plan.health_check_url.as_str(),
            "http://127.0.0.2:4410/health"
        );
        plan.bind
            .validate(false)
            .expect("launch plan remains loopback-only");
    }

    #[test]
    fn autostart_does_not_spawn_a_local_daemon_for_remote_or_disabled_config() {
        let mut remote = DesktopConfig::from_env_iter([
            ("OPENSUI_AUTOSTART_DAEMON", "true"),
            ("OPENSUI_ALLOW_REMOTE_DAEMON", "true"),
            ("OPENSUI_DAEMON_URL", "https://daemon.example.com"),
        ])
        .expect("explicit remote config is valid");
        assert_eq!(
            daemon_launch_plan_for_config(&remote, &test_binary_resolution())
                .expect("policy evaluates"),
            None
        );

        remote.autostart_daemon = false;
        remote.daemon_endpoint = config::DaemonEndpoint::default_local();
        assert_eq!(
            daemon_launch_plan_for_config(&remote, &test_binary_resolution())
                .expect("policy evaluates"),
            None
        );
    }

    #[test]
    fn desktop_state_reads_daemon_connection_without_exposing_token_in_debug() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system time is after Unix epoch")
            .as_nanos();
        let data_dir = std::env::temp_dir().join(format!(
            "opensui-desktop-state-token-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(&data_dir).expect("temporary data directory is created");
        config::write_test_daemon_token(&data_dir.join("daemon.token"), " state-test-token\n");

        let config = DesktopConfig {
            data_dir: data_dir.clone(),
            ..DesktopConfig::default()
        };
        let state = DesktopState::new(config);
        let connection = state
            .daemon_connection()
            .expect("daemon connection is available");
        assert_eq!(connection.base_url, config::DEFAULT_DAEMON_ENDPOINT);
        assert_eq!(connection.ws_url, "ws://127.0.0.1:4310/ws");
        assert_eq!(connection.token.as_deref(), Some("state-test-token"));
        assert!(!format!("{connection:?}").contains("state-test-token"));

        std::fs::remove_dir_all(data_dir).expect("temporary data directory is removed");
    }

    #[test]
    fn default_loopback_config_enables_autostart_launch_plan_when_unset() {
        for endpoint in [
            "http://127.0.0.1:4310",
            "http://localhost:4310",
            "http://[::1]:4310",
        ] {
            let config = DesktopConfig::from_env_iter([("OPENSUI_DAEMON_URL", endpoint)])
                .expect("loopback config is valid");
            assert!(config.autostart_daemon, "endpoint {endpoint}");
            assert!(
                daemon_launch_plan_for_config(&config, &test_binary_resolution())
                    .expect("policy evaluates")
                    .is_some(),
                "endpoint {endpoint} must produce a launch plan by default"
            );
        }
    }

    #[test]
    fn initialize_daemon_supervisor_never_resolves_or_spawns_for_remote_endpoint() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let config = DesktopConfig::from_env_iter([
            ("OPENSUI_AUTOSTART_DAEMON", "true"),
            ("OPENSUI_ALLOW_REMOTE_DAEMON", "true"),
            ("OPENSUI_DAEMON_URL", "https://daemon.example.com"),
        ])
        .expect("explicit remote config is valid");
        let state = DesktopState::new(config);
        let resolve_calls = AtomicUsize::new(0);
        let result = initialize_daemon_supervisor(
            &state,
            || {
                resolve_calls.fetch_add(1, Ordering::SeqCst);
                Ok(test_binary_resolution())
            },
            Duration::from_millis(10),
            Duration::from_millis(20),
            |_| {},
        );
        assert!(result.is_none());
        assert_eq!(resolve_calls.load(Ordering::SeqCst), 0);
        assert_eq!(
            state.status().daemon_lifecycle,
            DaemonLifecycleState::Stopped
        );
    }

    #[cfg(unix)]
    mod supervisor_integration_tests {
        use super::*;
        use hmac::{Hmac, Mac};
        use sha2::Sha256;
        use std::io::{Read, Write};
        use std::net::{Ipv4Addr, TcpListener, TcpStream};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        const TEST_TOKEN: &str = "lib-test-daemon-token-0123456789abcdef";

        fn temp_dir(label: &str) -> std::path::PathBuf {
            let unique = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system time is after Unix epoch")
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "opensui-desktop-lib-{label}-{}-{unique}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).expect("temp dir is created");
            dir
        }

        fn reserve_closed_loopback_port() -> u16 {
            let listener =
                TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("ephemeral listener binds");
            let port = listener.local_addr().expect("listener addr").port();
            drop(listener);
            port
        }

        fn hex_encode(bytes: &[u8]) -> String {
            const HEX: &[u8; 16] = b"0123456789abcdef";
            let mut out = String::with_capacity(bytes.len() * 2);
            for &b in bytes {
                out.push(HEX[usize::from(b >> 4)] as char);
                out.push(HEX[usize::from(b & 0x0f)] as char);
            }
            out
        }

        fn spawn_test_daemon_server(
            bind_addr: Option<u16>,
            token: &str,
        ) -> (u16, Arc<AtomicBool>, std::thread::JoinHandle<()>) {
            let addr = (Ipv4Addr::LOCALHOST, bind_addr.unwrap_or(0));
            let listener = TcpListener::bind(addr).expect("test daemon server binds");
            listener.set_nonblocking(true).expect("nonblocking");
            let port = listener.local_addr().expect("server addr").port();
            let stop = Arc::new(AtomicBool::new(false));
            let stop_flag = Arc::clone(&stop);
            let token = token.to_owned();
            let handle = std::thread::spawn(move || {
                while !stop_flag.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                            let mut buf = Vec::new();
                            let mut chunk = [0_u8; 1024];
                            while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                                match stream.read(&mut chunk) {
                                    Ok(0) | Err(_) => break,
                                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                                }
                            }
                            let req = String::from_utf8_lossy(&buf);
                            let mut parts = req.split_whitespace();
                            let method = parts.next();
                            let target = parts.next();
                            let (status, body) = if method == Some("GET")
                                && target == Some("/health")
                            {
                                (
                                    "200 OK",
                                    r#"{"service":"opensui-server","status":"ok"}"#.to_owned(),
                                )
                            } else if method == Some("POST")
                                && target == Some("/api/auth/adoption-proof")
                            {
                                let body_start =
                                    req.find("\r\n\r\n").map(|idx| idx + 4).unwrap_or(req.len());
                                let content_length = req[..body_start]
                                    .lines()
                                    .find_map(|line| {
                                        let (k, v) = line.split_once(':')?;
                                        k.trim()
                                            .eq_ignore_ascii_case("content-length")
                                            .then(|| v.trim().parse::<usize>().ok())?
                                    })
                                    .unwrap_or(0);
                                while buf.len() < body_start + content_length {
                                    match stream.read(&mut chunk) {
                                        Ok(0) | Err(_) => break,
                                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                                    }
                                }
                                let json_body =
                                    std::str::from_utf8(&buf[body_start..]).ok().and_then(|s| {
                                        serde_json::from_str::<serde_json::Value>(s).ok()
                                    });
                                let nonce = json_body
                                    .as_ref()
                                    .and_then(|v| v.get("nonce"))
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("");
                                type HmacSha256 = Hmac<Sha256>;
                                let mut mac =
                                    HmacSha256::new_from_slice(token.as_bytes()).expect("hmac key");
                                mac.update(format!("opensui-adoption-v1:{nonce}").as_bytes());
                                let proof = hex_encode(&mac.finalize().into_bytes());
                                (
                                    "200 OK",
                                    serde_json::json!({
                                        "service": "opensui-server",
                                        "version": "test",
                                        "nonce": nonce,
                                        "proof": proof,
                                    })
                                    .to_string(),
                                )
                            } else {
                                ("404 Not Found", r#"{"error":"not_found"}"#.to_owned())
                            };
                            let response = format!(
                                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = stream.write_all(response.as_bytes());
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(2));
                        }
                        Err(_) => break,
                    }
                }
            });
            (port, stop, handle)
        }

        #[test]
        fn initialize_daemon_supervisor_attaches_to_existing_loopback_daemon_without_spawning_or_killing(
        ) {
            let data_dir = temp_dir("attach-existing");
            config::write_test_daemon_token(
                &config::daemon_token_path(&data_dir),
                &format!("{TEST_TOKEN}\n"),
            );
            let (port, stop, server_handle) = spawn_test_daemon_server(None, TEST_TOKEN);
            let url = format!("http://127.0.0.1:{port}");
            let config = DesktopConfig::from_env_iter([
                ("OPENSUI_DAEMON_URL", url.as_str()),
                ("OPENSUI_DATA_DIR", data_dir.to_string_lossy().as_ref()),
            ])
            .expect("default loopback config is valid");
            assert!(config.autostart_daemon);

            let state = DesktopState::new(config);
            let resolve_calls = AtomicUsize::new(0);
            let (supervisor, monitor) = initialize_daemon_supervisor(
                &state,
                || {
                    resolve_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(test_binary_resolution())
                },
                Duration::from_millis(15),
                Duration::from_millis(20),
                |_| {},
            )
            .expect("existing healthy daemon is attached");

            assert_eq!(resolve_calls.load(Ordering::SeqCst), 0);
            assert!(matches!(
                state.status().daemon_lifecycle,
                DaemonLifecycleState::Adopted {
                    healthy: true,
                    consecutive_failures: 0
                }
            ));
            assert_eq!(state.status().daemon_binary, None);

            supervisor
                .shutdown()
                .expect("detaching adopted daemon succeeds");
            if let Some(monitor) = monitor {
                monitor.join().expect("monitor exits after detach");
            }
            assert_eq!(supervisor.lifecycle(), DaemonLifecycleState::Stopped);

            // External daemon must still be alive and serving /health after desktop exit.
            let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
                .expect("adopted daemon must remain listening after desktop exit");
            stream
                .write_all(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
                .expect("write health check");
            let mut reply = String::new();
            stream
                .read_to_string(&mut reply)
                .expect("read health response");
            assert!(reply.contains("200 OK") && reply.contains("opensui-server"));

            stop.store(true, Ordering::SeqCst);
            server_handle.join().expect("mock daemon server exits");
            let _ = std::fs::remove_dir_all(data_dir);
        }

        #[test]
        fn initialize_daemon_supervisor_respects_explicit_autostart_opt_out() {
            let data_dir = temp_dir("opt-out");
            let port = reserve_closed_loopback_port();
            let url = format!("http://127.0.0.1:{port}");
            let config = DesktopConfig::from_env_iter([
                ("OPENSUI_DAEMON_URL", url.as_str()),
                ("OPENSUI_DATA_DIR", data_dir.to_string_lossy().as_ref()),
                ("OPENSUI_AUTOSTART_DAEMON", "false"),
            ])
            .expect("opt-out config is valid");
            assert!(!config.autostart_daemon);

            let state = DesktopState::new(config);
            let resolve_calls = AtomicUsize::new(0);
            let result = initialize_daemon_supervisor(
                &state,
                || {
                    resolve_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(test_binary_resolution())
                },
                Duration::from_millis(15),
                Duration::from_millis(20),
                |_| {},
            );
            assert!(result.is_none());
            assert_eq!(resolve_calls.load(Ordering::SeqCst), 0);
            assert_eq!(
                state.status().daemon_lifecycle,
                DaemonLifecycleState::Stopped
            );
            let _ = std::fs::remove_dir_all(data_dir);
        }

        #[test]
        fn initialize_daemon_supervisor_spawns_waits_for_readiness_and_reaps_child_on_exit() {
            use std::os::unix::fs::PermissionsExt;

            let data_dir = temp_dir("spawn-and-reap");
            let port = reserve_closed_loopback_port();
            let sentinel = data_dir.join("child-started");
            let fake_cli = data_dir.join("opensui");
            let script = format!(
                "#!/bin/sh\ntouch \"{}\"\nexec sleep 30\n",
                sentinel.display()
            );
            std::fs::write(&fake_cli, script).expect("write fake opensui script");
            std::fs::set_permissions(&fake_cli, std::fs::Permissions::from_mode(0o755))
                .expect("chmod fake opensui");

            let watcher_data_dir = data_dir.clone();
            let watcher_sentinel = sentinel.clone();
            let (server_tx, server_rx) = std::sync::mpsc::channel();
            let watcher = std::thread::spawn(move || {
                let deadline = std::time::Instant::now() + Duration::from_secs(3);
                while !watcher_sentinel.exists() {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "spawned fake cli did not touch sentinel"
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
                let (_bound_port, stop, handle) = spawn_test_daemon_server(Some(port), TEST_TOKEN);
                config::write_test_daemon_token(
                    &config::daemon_token_path(&watcher_data_dir),
                    &format!("{TEST_TOKEN}\n"),
                );
                let _ = server_tx.send((stop, handle));
            });

            let url = format!("http://127.0.0.1:{port}");
            let config = DesktopConfig::from_env_iter([
                ("OPENSUI_DAEMON_URL", url.as_str()),
                ("OPENSUI_DATA_DIR", data_dir.to_string_lossy().as_ref()),
            ])
            .expect("default loopback config is valid");
            assert!(config.autostart_daemon);
            let state = DesktopState::new(config);
            let fake_cli_str = fake_cli.to_string_lossy().into_owned();

            let (supervisor, monitor) = initialize_daemon_supervisor(
                &state,
                || {
                    Ok(DaemonBinaryResolution {
                        binary: fake_cli_str,
                        source: DaemonBinarySource::Sibling,
                    })
                },
                Duration::from_millis(20),
                Duration::from_millis(20),
                |_| {},
            )
            .expect("autostart spawns and waits until healthy");

            let pid = match state.status().daemon_lifecycle {
                DaemonLifecycleState::Healthy { pid } => pid,
                other => {
                    panic!("expected Healthy lifecycle after startup readiness, got {other:?}")
                }
            };
            assert_eq!(
                state.status().daemon_binary_source,
                Some(DaemonBinarySource::Sibling)
            );

            supervisor
                .shutdown()
                .expect("spawned child shuts down and is reaped");
            if let Some(monitor) = monitor {
                monitor.join().expect("monitor exits after shutdown");
            }
            assert_eq!(supervisor.lifecycle(), DaemonLifecycleState::Stopped);
            #[cfg(target_os = "linux")]
            assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());

            watcher.join().expect("watcher exits");
            let (stop, server_handle) = server_rx
                .recv_timeout(Duration::from_secs(1))
                .expect("mock daemon server handle");
            stop.store(true, Ordering::SeqCst);
            server_handle.join().expect("mock daemon server exits");
            let _ = std::fs::remove_dir_all(data_dir);
        }

        #[test]
        fn rejected_remote_endpoint_and_invalid_env_fail_closed_without_spawning() {
            for env_vars in [
                vec![("OPENSUI_DAEMON_URL", "http://10.0.0.5:4310")],
                vec![("OPENSUI_AUTOSTART_DAEMON", "not-a-bool")],
                vec![("OPENSUI_DAEMON_URL", "ftp://127.0.0.1:4310")],
            ] {
                let state = DesktopState::from_env_iter(env_vars);
                assert!(state.config_error().is_some());
                assert!(!state.autostart_daemon());
                assert!(state.daemon_connection().is_err());
                assert!(state.daemon_launch_plan().is_err());
                assert!(matches!(
                    state.status().daemon_lifecycle,
                    DaemonLifecycleState::Failed { .. }
                ));

                let called = AtomicBool::new(false);
                let result = initialize_daemon_supervisor(
                    &state,
                    || {
                        called.store(true, Ordering::SeqCst);
                        Ok(DaemonBinaryResolution {
                            binary: "/should/not/be/called".to_owned(),
                            source: DaemonBinarySource::Sibling,
                        })
                    },
                    Duration::from_millis(10),
                    Duration::from_millis(10),
                    |_| {},
                );
                assert!(result.is_none());
                assert!(
                    !called.load(Ordering::SeqCst),
                    "binary resolution must never run after a config error"
                );
            }
        }

        #[test]
        fn loopback_https_disables_default_autostart_and_refuses_explicit_plain_http_spawn() {
            let default_https =
                DesktopConfig::from_env_iter([("OPENSUI_DAEMON_URL", "https://127.0.0.1:4310")])
                    .expect("loopback https endpoint parses");
            assert!(
                !default_https.autostart_daemon,
                "loopback https must not default to plain-HTTP autostart"
            );

            let explicit_https = DesktopConfig::from_env_iter([
                ("OPENSUI_DAEMON_URL", "https://127.0.0.1:4310"),
                ("OPENSUI_AUTOSTART_DAEMON", "true"),
            ])
            .expect("explicit autostart on loopback https parses");
            let state = DesktopState::new(explicit_https);
            let called = AtomicBool::new(false);
            let result = initialize_daemon_supervisor(
                &state,
                || {
                    called.store(true, Ordering::SeqCst);
                    Ok(DaemonBinaryResolution {
                        binary: "/should/not/be/called".to_owned(),
                        source: DaemonBinarySource::Sibling,
                    })
                },
                Duration::from_millis(10),
                Duration::from_millis(10),
                |_| {},
            );
            assert!(result.is_none());
            assert!(!called.load(Ordering::SeqCst));
            assert!(matches!(
                state.status().daemon_lifecycle,
                DaemonLifecycleState::Failed { ref reason }
                    if reason.contains("plain http loopback")
            ));
        }

        #[cfg(unix)]
        #[test]
        fn concurrent_first_launch_adopts_winner_when_losing_child_exits_early() {
            use std::os::unix::fs::PermissionsExt;

            let data_dir = temp_dir("concurrent-adopt");
            config::write_test_daemon_token(
                &config::daemon_token_path(&data_dir),
                &format!("{TEST_TOKEN}\n"),
            );

            // Reserve a free port, release it, then spawn a fake losing child that exits immediately
            // while a simulated concurrent winning daemon binds the port shortly after.
            let port = reserve_closed_loopback_port();

            let fake_loser = data_dir.join("opensui");
            std::fs::write(&fake_loser, "#!/bin/sh\nexit 1\n").expect("write losing fake cli");
            std::fs::set_permissions(&fake_loser, std::fs::Permissions::from_mode(0o755))
                .expect("chmod losing fake cli");

            let (winner_tx, winner_rx) = std::sync::mpsc::channel();
            let winner_thread = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(45));
                let (_bound_port, stop, handle) = spawn_test_daemon_server(Some(port), TEST_TOKEN);
                let _ = winner_tx.send((stop, handle));
            });

            let config = DesktopConfig::from_env_iter([
                ("OPENSUI_DAEMON_URL", format!("http://127.0.0.1:{port}")),
                ("OPENSUI_DATA_DIR", data_dir.to_string_lossy().into_owned()),
            ])
            .expect("loopback config");
            let state = DesktopState::new(config);
            let fake_loser_str = fake_loser.to_string_lossy().into_owned();
            let (supervisor, monitor) = initialize_daemon_supervisor(
                &state,
                || {
                    Ok(DaemonBinaryResolution {
                        binary: fake_loser_str,
                        source: DaemonBinarySource::Sibling,
                    })
                },
                Duration::from_millis(20),
                Duration::from_millis(20),
                |_| {},
            )
            .expect("losing desktop adopts concurrent winner");

            assert!(
                matches!(
                    state.status().daemon_lifecycle,
                    DaemonLifecycleState::Adopted { healthy: true, .. }
                ),
                "expected Adopted lifecycle after concurrent launch race, got {:?}",
                state.status().daemon_lifecycle
            );

            supervisor
                .shutdown()
                .expect("detaching from adopted winner succeeds");
            if let Some(monitor) = monitor {
                monitor.join().expect("monitor exits after detach");
            }
            winner_thread.join().expect("winner starter exits");
            let (stop, server_handle) = winner_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("winner server handle");
            stop.store(true, Ordering::SeqCst);
            server_handle.join().expect("winner server exits");
            let _ = std::fs::remove_dir_all(data_dir);
        }
    }
}
