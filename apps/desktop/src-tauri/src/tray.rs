use serde::{Deserialize, Serialize};

pub const TRAY_ICON_ID: &str = "opensui-main-tray";
pub const TRAY_TOOLTIP: &str = "OpenSUI (水) — Your Autonomous AI Team";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrayMenuItemId {
    ShowOpenSui,
    ToggleFloatingDeskPet,
    NeedsYouInbox,
    PauseAllAgents,
    Quit,
}

impl TrayMenuItemId {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ShowOpenSui => "show-opensui",
            Self::ToggleFloatingDeskPet => "toggle-floating-desk-pet",
            Self::NeedsYouInbox => "needs-you-inbox",
            Self::PauseAllAgents => "pause-all-agents",
            Self::Quit => "quit",
        }
    }

    pub fn from_menu_id(id: &str) -> Option<Self> {
        match id {
            "show-opensui" => Some(Self::ShowOpenSui),
            "toggle-floating-desk-pet" => Some(Self::ToggleFloatingDeskPet),
            "needs-you-inbox" => Some(Self::NeedsYouInbox),
            "pause-all-agents" => Some(Self::PauseAllAgents),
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

pub fn tray_menu() -> [TrayMenuItemSpec; 5] {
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
    PauseAllAgents,
    QuitApplication,
}

impl From<TrayMenuItemId> for TrayAction {
    fn from(value: TrayMenuItemId) -> Self {
        match value {
            TrayMenuItemId::ShowOpenSui => Self::ShowMainWindow,
            TrayMenuItemId::ToggleFloatingDeskPet => Self::ToggleDeskPet,
            TrayMenuItemId::NeedsYouInbox => Self::OpenNeedsYouInbox,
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
        TrayAction::QuitApplication => TrayDispatch {
            action,
            effects: vec![TrayEffect::QuitApplication],
            next_desk_pet_visible: None,
        },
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
}
