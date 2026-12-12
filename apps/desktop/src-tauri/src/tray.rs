use crate::config::DaemonConnectionInfo;
use crate::loopback_http;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use url::Url;

pub const TRAY_ICON_ID: &str = "opensui-main-tray";
pub const TRAY_TOOLTIP: &str = "OpenSUI (水) — Your Autonomous AI Team";
pub const PAUSE_ALL_AGENTS_PATH: &str = "/api/agents/pause-all";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrayMenuItemId {
    ShowOpenSui,
    ToggleFloatingDeskPet,
    NeedsYouInbox,
    PauseAllAgents,
    DesktopUpdates,
    Quit,
}

impl TrayMenuItemId {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ShowOpenSui => "show-opensui",
            Self::ToggleFloatingDeskPet => "toggle-floating-desk-pet",
            Self::NeedsYouInbox => "needs-you-inbox",
            Self::PauseAllAgents => "pause-all-agents",
            Self::DesktopUpdates => "desktop-updates",
            Self::Quit => "quit",
        }
    }

    pub fn from_menu_id(id: &str) -> Option<Self> {
        match id {
            "show-opensui" => Some(Self::ShowOpenSui),
            "toggle-floating-desk-pet" => Some(Self::ToggleFloatingDeskPet),
            "needs-you-inbox" => Some(Self::NeedsYouInbox),
            "pause-all-agents" => Some(Self::PauseAllAgents),
            "desktop-updates" => Some(Self::DesktopUpdates),
            "quit" => Some(Self::Quit),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrayMenuItemSpec {
    pub id: TrayMenuItemId,
    pub label: &'static str,
    pub enabled: bool,
}

pub fn tray_menu() -> [TrayMenuItemSpec; 6] {
    [
        TrayMenuItemSpec {
            id: TrayMenuItemId::ShowOpenSui,
            label: "Show OpenSUI",
            enabled: true,
        },
        TrayMenuItemSpec {
            id: TrayMenuItemId::ToggleFloatingDeskPet,
            label: "Toggle Floating Desk Pet",
            enabled: true,
        },
        TrayMenuItemSpec {
            id: TrayMenuItemId::NeedsYouInbox,
            label: "Needs You Inbox",
            enabled: true,
        },
        TrayMenuItemSpec {
            id: TrayMenuItemId::PauseAllAgents,
            label: "Pause All Agents",
            enabled: true,
        },
        TrayMenuItemSpec {
            id: TrayMenuItemId::DesktopUpdates,
            label: "Desktop Updates…",
            enabled: true,
        },
        TrayMenuItemSpec {
            id: TrayMenuItemId::Quit,
            label: "Quit",
            enabled: true,
        },
    ]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrayAction {
    ShowMainWindow,
    ToggleDeskPet,
    OpenNeedsYouInbox,
    OpenDesktopUpdates,
    PauseAllAgents,
    QuitApplication,
}

impl From<TrayMenuItemId> for TrayAction {
    fn from(value: TrayMenuItemId) -> Self {
        match value {
            TrayMenuItemId::ShowOpenSui => Self::ShowMainWindow,
            TrayMenuItemId::ToggleFloatingDeskPet => Self::ToggleDeskPet,
            TrayMenuItemId::NeedsYouInbox => Self::OpenNeedsYouInbox,
            TrayMenuItemId::DesktopUpdates => Self::OpenDesktopUpdates,
            TrayMenuItemId::PauseAllAgents => Self::PauseAllAgents,
            TrayMenuItemId::Quit => Self::QuitApplication,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrayEffect {
    ShowMainWindow,
    ToggleDeskPetWindow,
    OpenNeedsYouInbox,
    OpenDesktopUpdates,
    PauseAllAgents,
    QuitApplication,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrayDispatch {
    pub action: TrayAction,
    pub effects: Vec<TrayEffect>,
    pub next_desk_pet_visible: Option<bool>,
}

pub fn dispatch_tray_action(action: TrayAction, desk_pet_visible: bool) -> TrayDispatch {
    match action {
        TrayAction::ShowMainWindow => TrayDispatch {
            action,
            effects: vec![TrayEffect::ShowMainWindow],
            next_desk_pet_visible: None,
        },
        TrayAction::ToggleDeskPet => TrayDispatch {
            action,
            effects: vec![TrayEffect::ToggleDeskPetWindow],
            next_desk_pet_visible: Some(!desk_pet_visible),
        },
        TrayAction::OpenNeedsYouInbox => TrayDispatch {
            action,
            effects: vec![TrayEffect::ShowMainWindow, TrayEffect::OpenNeedsYouInbox],
            next_desk_pet_visible: None,
        },
        TrayAction::PauseAllAgents => TrayDispatch {
            action,
            effects: vec![TrayEffect::PauseAllAgents],
            next_desk_pet_visible: None,
        },
        TrayAction::OpenDesktopUpdates => TrayDispatch {
            action,
            effects: vec![TrayEffect::ShowMainWindow, TrayEffect::OpenDesktopUpdates],
            next_desk_pet_visible: None,
        },
        TrayAction::QuitApplication => TrayDispatch {
            action,
            effects: vec![TrayEffect::QuitApplication],
            next_desk_pet_visible: None,
        },
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PauseAllAgentsOutcome {
    pub success: bool,
    pub status_code: Option<u16>,
    pub error: Option<String>,
}

impl PauseAllAgentsOutcome {
    fn success(status_code: u16) -> Self {
        Self {
            success: true,
            status_code: Some(status_code),
            error: None,
        }
    }

    pub fn failure(error: impl Into<String>) -> Self {
        Self {
            success: false,
            status_code: None,
            error: Some(error.into()),
        }
    }

    fn http_failure(status_code: u16) -> Self {
        Self {
            success: false,
            status_code: Some(status_code),
            error: Some(format!("daemon returned HTTP {status_code}")),
        }
    }
}

pub fn pause_all_agents(connection: &DaemonConnectionInfo) -> PauseAllAgentsOutcome {
    pause_all_agents_with_timeout(connection, loopback_http::LOOPBACK_HTTP_TIMEOUT)
}

pub fn pause_all_agents_with_timeout(
    connection: &DaemonConnectionInfo,
    timeout: Duration,
) -> PauseAllAgentsOutcome {
    let url = match Url::parse(&format!(
        "{}{}",
        connection.base_url.trim_end_matches('/'),
        PAUSE_ALL_AGENTS_PATH
    )) {
        Ok(url) => url,
        Err(error) => {
            return PauseAllAgentsOutcome::failure(format!(
                "invalid daemon pause-all URL: {error}"
            ));
        }
    };

    match loopback_http::post_empty(&url, connection.token.as_deref(), timeout) {
        Ok(response) if response.is_success() => PauseAllAgentsOutcome::success(response.status),
        Ok(response) => PauseAllAgentsOutcome::http_failure(response.status),
        Err(error) => PauseAllAgentsOutcome::failure(error.to_string()),
    }
}

pub fn action_for_menu_id(menu_id: &str) -> Option<TrayAction> {
    TrayMenuItemId::from_menu_id(menu_id).map(TrayAction::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_menu_contains_exact_primary_actions_in_order() {
        let labels = tray_menu().map(|item| item.label);
        assert_eq!(
            labels,
            [
                "Show OpenSUI",
                "Toggle Floating Desk Pet",
                "Needs You Inbox",
                "Pause All Agents",
                "Desktop Updates…",
                "Quit",
            ]
        );
        assert!(tray_menu().iter().all(|item| item.enabled));
    }

    #[test]
    fn menu_ids_round_trip_to_tray_actions() {
        for item in tray_menu() {
            let action = action_for_menu_id(item.id.as_str()).expect("menu id resolves");
            assert_eq!(action, TrayAction::from(item.id));
        }
        assert_eq!(action_for_menu_id("unknown-menu-item"), None);
    }

    #[test]
    fn toggle_dispatch_computes_next_visibility_without_touching_gui() {
        let show = dispatch_tray_action(TrayAction::ToggleDeskPet, false);
        assert_eq!(show.next_desk_pet_visible, Some(true));
        assert_eq!(show.effects, [TrayEffect::ToggleDeskPetWindow]);

        let hide = dispatch_tray_action(TrayAction::ToggleDeskPet, true);
        assert_eq!(hide.next_desk_pet_visible, Some(false));
    }

    #[test]
    fn needs_you_dispatch_also_raises_main_window() {
        let dispatch = dispatch_tray_action(TrayAction::OpenNeedsYouInbox, false);
        assert_eq!(
            dispatch.effects,
            [TrayEffect::ShowMainWindow, TrayEffect::OpenNeedsYouInbox]
        );
        assert_eq!(dispatch.next_desk_pet_visible, None);
    }

    #[test]
    fn updates_shortcut_only_opens_settings_in_the_main_window() {
        let dispatch = dispatch_tray_action(TrayAction::OpenDesktopUpdates, true);
        assert_eq!(
            dispatch.effects,
            [TrayEffect::ShowMainWindow, TrayEffect::OpenDesktopUpdates]
        );
        assert_eq!(dispatch.next_desk_pet_visible, None);
    }

    #[test]
    fn pause_and_quit_dispatch_are_explicit_effects() {
        assert_eq!(
            dispatch_tray_action(TrayAction::PauseAllAgents, false).effects,
            [TrayEffect::PauseAllAgents]
        );
        assert_eq!(
            dispatch_tray_action(TrayAction::QuitApplication, false).effects,
            [TrayEffect::QuitApplication]
        );
    }

    fn capture_post_server(response: &'static [u8]) -> (u16, std::sync::mpsc::Receiver<String>) {
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .expect("loopback tray test listener binds");
        let port = listener
            .local_addr()
            .expect("listener address is available")
            .port();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("test server accepts one request");
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .expect("read timeout is set");
            let mut captured = Vec::new();
            let mut buffer = [0_u8; 1024];
            while !captured.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = stream
                    .read(&mut buffer)
                    .expect("request bytes are readable");
                assert!(read > 0, "connection closed before headers completed");
                captured.extend_from_slice(&buffer[..read]);
            }
            tx.send(String::from_utf8_lossy(&captured).into_owned())
                .expect("captured request is sent to test");
            stream.write_all(response).expect("response is written");
        });
        (port, rx)
    }

    fn connection_for_port(port: u16, token: Option<&str>) -> DaemonConnectionInfo {
        DaemonConnectionInfo {
            base_url: format!("http://127.0.0.1:{port}"),
            ws_url: format!("ws://127.0.0.1:{port}/ws"),
            token: token.map(str::to_owned),
        }
    }

    #[test]
    fn pause_all_agents_posts_to_daemon_with_bearer_token() {
        let (port, rx) = capture_post_server(
            b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        let outcome = pause_all_agents_with_timeout(
            &connection_for_port(port, Some("tray-unit-token")),
            Duration::from_millis(500),
        );
        assert_eq!(
            outcome,
            PauseAllAgentsOutcome {
                success: true,
                status_code: Some(202),
                error: None,
            }
        );
        let captured = rx
            .recv_timeout(Duration::from_secs(1))
            .expect("request was captured");
        assert!(captured.starts_with("POST /api/agents/pause-all HTTP/1.1\r\n"));
        assert!(captured.contains("Authorization: Bearer tray-unit-token\r\n"));
        assert!(captured.contains("Content-Length: 0\r\n"));
    }

    #[test]
    fn pause_all_agents_reports_non_success_http_status() {
        let (port, _rx) = capture_post_server(
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        let outcome = pause_all_agents_with_timeout(
            &connection_for_port(port, None),
            Duration::from_millis(500),
        );
        assert!(!outcome.success);
        assert_eq!(outcome.status_code, Some(404));
        assert_eq!(outcome.error.as_deref(), Some("daemon returned HTTP 404"));
    }

    #[test]
    fn pause_all_agents_refuses_non_loopback_without_leaking_token() {
        let outcome = pause_all_agents_with_timeout(
            &DaemonConnectionInfo {
                base_url: "http://8.8.8.8:4310".to_owned(),
                ws_url: "ws://8.8.8.8:4310/ws".to_owned(),
                token: Some("secret-tray-token".to_owned()),
            },
            Duration::from_millis(10),
        );
        assert!(!outcome.success);
        let error = outcome.error.expect("non-loopback failure is reported");
        assert!(error.contains("not loopback"));
        assert!(!error.contains("secret-tray-token"));
    }
}
