pub mod config;
pub mod daemon;
pub mod tray;

use config::{
    DeskPetMood, DeskPetState, DesktopConfig, DESKTOP_VERSION, DESK_PET_WINDOW_LABEL,
    MAIN_WINDOW_LABEL, PRODUCT_NAME,
};
use daemon::DaemonLifecycleState;
use serde::Serialize;
use std::sync::{Mutex, MutexGuard};
use tauri::{AppHandle, Emitter, Manager};
use tray::{TrayAction, TrayEffect};

const EVENT_DESK_PET_STATE: &str = "opensui:desk-pet-state";
const EVENT_NAVIGATE: &str = "opensui:navigate";
const EVENT_PAUSE_ALL_AGENTS: &str = "opensui:pause-all-agents";

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DesktopStatus {
    pub product_name: String,
    pub version: String,
    pub daemon_endpoint: String,
    pub daemon_lifecycle: DaemonLifecycleState,
    pub desk_pet: DeskPetState,
    pub agents_paused: bool,
    pub main_window_label: String,
    pub desk_pet_window_label: String,
}

#[derive(Debug)]
struct DesktopCore {
    config: DesktopConfig,
    daemon_lifecycle: DaemonLifecycleState,
    agents_paused: bool,
}

#[derive(Debug)]
pub struct DesktopState {
    inner: Mutex<DesktopCore>,
}

impl DesktopState {
    pub fn new(config: DesktopConfig) -> Self {
        Self {
            inner: Mutex::new(DesktopCore {
                config,
                daemon_lifecycle: DaemonLifecycleState::Stopped,
                agents_paused: false,
            }),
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

    pub fn set_agents_paused(&self, paused: bool) {
        self.lock().agents_paused = paused;
    }

    pub fn status(&self) -> DesktopStatus {
        let core = self.lock();
        DesktopStatus {
            product_name: PRODUCT_NAME.to_owned(),
            version: DESKTOP_VERSION.to_owned(),
            daemon_endpoint: core.config.daemon_endpoint.origin(),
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
fn get_desktop_status(state: tauri::State<'_, DesktopState>) -> DesktopStatus {
    state.status()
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
                if let Err(error) = app.emit(EVENT_NAVIGATE, "needs-you") {
                    eprintln!("failed to emit Needs You navigation: {error}");
                }
            }
            TrayEffect::PauseAllAgents => {
                state.set_agents_paused(true);
                if let Err(error) = app.emit(EVENT_PAUSE_ALL_AGENTS, true) {
                    eprintln!("failed to emit pause-all-agents request: {error}");
                }
            }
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

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(DesktopState::from_environment())
        .invoke_handler(tauri::generate_handler![
            toggle_desk_pet,
            set_desk_pet_mood,
            get_daemon_endpoint,
            get_desktop_status,
        ])
        .setup(|app| {
            setup_tray(app)?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running the OpenSUI desktop application");
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
