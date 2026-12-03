pub mod config;
pub mod daemon;
pub mod external_open;
pub mod loopback_http;
pub mod ssh_deploy;
pub mod tray;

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
                daemon_binary: None,
                daemon_binary_source: None,
                daemon_lifecycle: DaemonLifecycleState::Stopped,
                agents_paused: false,
            }),
            ssh_tunnels: Arc::new(SshTunnelSupervisor::new()),
        }
    }

    pub fn from_environment() -> Self {
        let config = DesktopConfig::from_env().unwrap_or_else(|error| {
            eprintln!("OpenSUI desktop configuration error; using safe loopback defaults: {error}");
            DesktopConfig::default()
        });
        Self::new(config)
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

    pub fn daemon_endpoint(&self) -> String {
        self.lock().config.daemon_endpoint.origin()
    }

    pub fn autostart_daemon(&self) -> bool {
        self.lock().config.autostart_daemon
    }

    pub fn daemon_connection(&self) -> Result<DaemonConnectionInfo, String> {
        let config = self.lock().config.clone();
        config
            .daemon_connection()
            .map_err(|error| format!("failed to read daemon token: {error}"))
    }

    pub fn daemon_launch_plan(&self) -> Result<Option<DaemonLaunchPlan>, String> {
        let mut core = self.lock();
        if !core.config.autostart_daemon || !core.config.daemon_endpoint.is_loopback() {
            return Ok(None);
        }
        let resolution = resolve_opensui_binary_from_environment()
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
async fn probe_ssh_host(target: String) -> Result<SshHostProbeResult, String> {
    tauri::async_runtime::spawn_blocking(move || ssh_deploy::probe_ssh_host(&target))
        .await
        .map_err(|error| format!("SSH probe worker failed: {error}"))
}

#[tauri::command]
async fn install_opensui_over_ssh(
    app: AppHandle,
    request: SshInstallRequest,
) -> Result<SshInstallResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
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
    state: tauri::State<'_, DesktopState>,
    target: String,
    local_port: Option<u16>,
    remote_port: Option<u16>,
) -> Result<SshTunnelInfo, String> {
    let tunnels = state.ssh_tunnels_arc();
    tauri::async_runtime::spawn_blocking(move || {
        tunnels.start_tunnel(&target, local_port, remote_port)
    })
    .await
    .map_err(|error| format!("SSH tunnel startup worker failed: {error}"))?
}

#[tauri::command]
async fn stop_ssh_tunnel(
    state: tauri::State<'_, DesktopState>,
    target: String,
) -> Result<bool, String> {
    let tunnels = state.ssh_tunnels_arc();
    tauri::async_runtime::spawn_blocking(move || tunnels.stop_tunnel(&target))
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
            TrayEffect::QuitApplication => app.exit(0),
        }
    }
}

#[cfg(desktop)]
fn setup_tray(app: &mut tauri::App) -> tauri::Result<()> {
    use tauri::menu::{Menu, MenuItem};
    use tauri::tray::TrayIconBuilder;

    let menu = Menu::new(app)?;
    for spec in tray::tray_menu() {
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
fn setup_tray(_app: &mut tauri::App) -> tauri::Result<()> {
    Ok(())
}

fn setup_daemon(app: &mut tauri::App) -> tauri::Result<()> {
    if !app.state::<DesktopState>().autostart_daemon() {
        return Ok(());
    }

    let plan = match app.state::<DesktopState>().daemon_launch_plan() {
        Ok(Some(plan)) => plan,
        Ok(None) => {
            eprintln!(
                "OpenSUI daemon autostart is enabled, but the configured endpoint is remote; not spawning a local daemon"
            );
            return Ok(());
        }
        Err(error) => {
            app.state::<DesktopState>()
                .set_daemon_lifecycle(DaemonLifecycleState::Failed {
                    reason: format!("invalid local daemon launch policy: {error}"),
                });
            eprintln!("OpenSUI daemon autostart is disabled by invalid launch policy: {error}");
            return Ok(());
        }
    };

    let supervisor = match DaemonProcessSupervisor::new(plan) {
        Ok(supervisor) => Arc::new(supervisor),
        Err(error) => {
            app.state::<DesktopState>()
                .set_daemon_lifecycle(DaemonLifecycleState::Failed {
                    reason: format!("unsafe local daemon bind: {error}"),
                });
            eprintln!("OpenSUI daemon autostart refused an unsafe bind: {error}");
            return Ok(());
        }
    };

    match supervisor.launch_or_adopt() {
        Ok(outcome) => {
            app.state::<DesktopState>()
                .set_daemon_lifecycle(supervisor.lifecycle());
            app.manage(Arc::clone(&supervisor));
            let app_handle = app.handle().clone();
            daemon::spawn_health_monitor(
                &supervisor,
                Duration::from_millis(250),
                move |lifecycle| {
                    app_handle
                        .state::<DesktopState>()
                        .set_daemon_lifecycle(lifecycle);
                },
            );
            match outcome {
                DaemonAttachOutcome::Adopted => {
                    eprintln!("OpenSUI daemon autostart adopted an already healthy local daemon");
                }
                DaemonAttachOutcome::Spawned(pid) => {
                    eprintln!("OpenSUI daemon autostart launched local child process pid {pid}");
                }
            }
        }
        Err(error) => {
            app.state::<DesktopState>()
                .set_daemon_lifecycle(supervisor.lifecycle());
            app.manage(Arc::clone(&supervisor));
            eprintln!("failed to autostart OpenSUI daemon: {error}");
        }
    }
    Ok(())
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
    let app = tauri::Builder::default()
        .manage(DesktopState::from_environment())
        .invoke_handler(tauri::generate_handler![
            toggle_desk_pet,
            set_desk_pet_mood,
            get_daemon_endpoint,
            get_daemon_connection,
            get_desktop_status,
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
            setup_tray(app)?;
            setup_daemon(app)?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building the OpenSUI desktop application");

    app.run(|app_handle, event| match event {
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
}
