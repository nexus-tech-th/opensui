use serde::{Deserialize, Serialize};
use std::str::FromStr;
use url::{Host, Url};

pub const PRODUCT_NAME: &str = "OpenSUI";
pub const DESKTOP_VERSION: &str = "0.1.0";
pub const MAIN_WINDOW_LABEL: &str = "main";
pub const DESK_PET_WINDOW_LABEL: &str = "desk-pet";
pub const DEFAULT_DAEMON_ENDPOINT: &str = "http://127.0.0.1:4310";
pub const DESK_PET_SIZE_PX: i32 = 180;

#[derive(Debug, thiserror::Error)]
pub enum DaemonEndpointParseError {
    #[error("invalid daemon endpoint URL: {0}")]
    InvalidUrl(#[from] url::ParseError),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EndpointValidationError {
    #[error("daemon endpoint scheme `{0}` is unsupported; use http or https")]
    UnsupportedScheme(String),
    #[error("daemon endpoint must include a host")]
    MissingHost,
    #[error("daemon endpoint must not embed credentials")]
    CredentialsNotAllowed,
    #[error("daemon endpoint must not contain a query string or fragment")]
    QueryOrFragmentNotAllowed,
    #[error("daemon endpoint must be the service origin, not path `{0}`")]
    NonRootPath(String),
    #[error("daemon endpoint host `{0}` is not loopback; set OPENSUI_ALLOW_REMOTE_DAEMON=true to opt in")]
    NonLoopbackHost(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DaemonEndpoint(Url);

impl DaemonEndpoint {
    pub fn default_local() -> Self {
        Self::parse(DEFAULT_DAEMON_ENDPOINT)
            .expect("the built-in loopback daemon endpoint must remain a valid URL")
    }

    pub fn parse(value: &str) -> Result<Self, DaemonEndpointParseError> {
        Ok(Self(Url::parse(value)?))
    }

    pub fn validate(&self, allow_remote: bool) -> Result<(), EndpointValidationError> {
        if !matches!(self.0.scheme(), "http" | "https") {
            return Err(EndpointValidationError::UnsupportedScheme(
                self.0.scheme().to_owned(),
            ));
        }
        if !self.0.username().is_empty() || self.0.password().is_some() {
            return Err(EndpointValidationError::CredentialsNotAllowed);
        }
        let host = self.0.host().ok_or(EndpointValidationError::MissingHost)?;
        if self.0.query().is_some() || self.0.fragment().is_some() {
            return Err(EndpointValidationError::QueryOrFragmentNotAllowed);
        }
        if !matches!(self.0.path(), "" | "/") {
            return Err(EndpointValidationError::NonRootPath(
                self.0.path().to_owned(),
            ));
        }
        if !allow_remote && !is_loopback_host(&host) {
            return Err(EndpointValidationError::NonLoopbackHost(host.to_string()));
        }
        Ok(())
    }

    pub fn is_loopback(&self) -> bool {
        self.0.host().is_some_and(|host| is_loopback_host(&host))
    }

    pub fn origin(&self) -> String {
        self.0.as_str().trim_end_matches('/').to_owned()
    }

    pub fn health_url(&self) -> Url {
        let mut url = self.0.clone();
        url.set_path("/health");
        url.set_query(None);
        url.set_fragment(None);
        url
    }

    pub fn websocket_url(&self) -> Url {
        let mut url = self.0.clone();
        let scheme = if self.0.scheme() == "https" {
            "wss"
        } else {
            "ws"
        };
        debug_assert!(url.set_scheme(scheme).is_ok());
        url.set_path("/ws");
        url.set_query(None);
        url.set_fragment(None);
        url
    }
}

impl FromStr for DaemonEndpoint {
    type Err = DaemonEndpointParseError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

fn is_loopback_host(host: &Host<&str>) -> bool {
    match host {
        Host::Ipv4(address) => address.is_loopback(),
        Host::Ipv6(address) => address.is_loopback(),
        Host::Domain(domain) => domain.eq_ignore_ascii_case("localhost"),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeskPetMood {
    #[default]
    Resting,
    Thinking,
    Coding,
    Verifying,
    Delegating,
    NeedsYou,
    Sleeping,
    Paused,
    Celebrating,
    Error,
}

impl DeskPetMood {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Resting => "resting",
            Self::Thinking => "thinking",
            Self::Coding => "coding",
            Self::Verifying => "verifying",
            Self::Delegating => "delegating",
            Self::NeedsYou => "needs_you",
            Self::Sleeping => "sleeping",
            Self::Paused => "paused",
            Self::Celebrating => "celebrating",
            Self::Error => "error",
        }
    }

    pub fn needs_attention(self) -> bool {
        matches!(self, Self::NeedsYou | Self::Error)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeskPetAnchor {
    #[default]
    BottomRight,
    BottomLeft,
    TopRight,
    TopLeft,
    Free,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeskPetPosition {
    pub x: i32,
    pub y: i32,
    pub anchor: DeskPetAnchor,
}

impl DeskPetPosition {
    pub const fn new(x: i32, y: i32, anchor: DeskPetAnchor) -> Self {
        Self { x, y, anchor }
    }

    pub fn clamped_to_viewport(self, viewport_width: i32, viewport_height: i32) -> Self {
        if viewport_width <= 0 || viewport_height <= 0 {
            return self;
        }
        let max_x = (viewport_width - DESK_PET_SIZE_PX).max(0);
        let max_y = (viewport_height - DESK_PET_SIZE_PX).max(0);
        Self {
            x: self.x.clamp(0, max_x),
            y: self.y.clamp(0, max_y),
            anchor: self.anchor,
        }
    }

    pub fn resolve_top_left(self, viewport_width: i32, viewport_height: i32) -> (i32, i32) {
        let position = self.clamped_to_viewport(viewport_width, viewport_height);
        let max_x = (viewport_width - DESK_PET_SIZE_PX).max(0);
        let max_y = (viewport_height - DESK_PET_SIZE_PX).max(0);
        match position.anchor {
            DeskPetAnchor::BottomRight => (max_x - position.x, max_y - position.y),
            DeskPetAnchor::BottomLeft => (position.x, max_y - position.y),
            DeskPetAnchor::TopRight => (max_x - position.x, position.y),
            DeskPetAnchor::TopLeft | DeskPetAnchor::Free => (position.x, position.y),
        }
    }
}

impl Default for DeskPetPosition {
    fn default() -> Self {
        Self::new(32, 32, DeskPetAnchor::BottomRight)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeskPetState {
    pub visible: bool,
    pub mood: DeskPetMood,
    pub position: DeskPetPosition,
    pub active_agent_count: u32,
    pub needs_you_count: u32,
}

impl DeskPetState {
    pub fn toggle_visible(&mut self) -> bool {
        self.visible = !self.visible;
        self.visible
    }

    pub fn set_visible(&mut self, visible: bool) -> bool {
        self.visible = visible;
        self.visible
    }

    pub fn set_mood(&mut self, mood: DeskPetMood) {
        self.mood = mood;
    }

    pub fn record_agent_counts(&mut self, active_agent_count: u32, needs_you_count: u32) {
        self.active_agent_count = active_agent_count;
        self.needs_you_count = needs_you_count;
        if needs_you_count > 0 {
            self.mood = DeskPetMood::NeedsYou;
        } else if active_agent_count > 0
            && matches!(self.mood, DeskPetMood::NeedsYou | DeskPetMood::Resting)
        {
            self.mood = DeskPetMood::Coding;
        } else if active_agent_count == 0
            && matches!(
                self.mood,
                DeskPetMood::NeedsYou
                    | DeskPetMood::Coding
                    | DeskPetMood::Thinking
                    | DeskPetMood::Verifying
                    | DeskPetMood::Delegating
            )
        {
            self.mood = DeskPetMood::Resting;
        }
    }
}

impl Default for DeskPetState {
    fn default() -> Self {
        Self {
            visible: false,
            mood: DeskPetMood::Resting,
            position: DeskPetPosition::default(),
            active_agent_count: 0,
            needs_you_count: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DesktopConfig {
    pub daemon_endpoint: DaemonEndpoint,
    pub allow_remote_daemon: bool,
    pub autostart_daemon: bool,
    pub desk_pet: DeskPetState,
}

impl DesktopConfig {
    pub fn from_env() -> Result<Self, DesktopConfigError> {
        Self::from_env_iter(std::env::vars())
    }

    pub fn from_env_iter<I, K, V>(vars: I) -> Result<Self, DesktopConfigError>
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<str>,
        V: AsRef<str>,
    {
        let mut config = Self::default();
        let mut endpoint_override = None;
        for (key, value) in vars {
            let key = key.as_ref();
            let value = value.as_ref();
            match key {
                "OPENSUI_DAEMON_URL" => endpoint_override = Some(value.to_owned()),
                "OPENSUI_ALLOW_REMOTE_DAEMON" => {
                    config.allow_remote_daemon = parse_bool(value, key)?;
                }
                "OPENSUI_AUTOSTART_DAEMON" => {
                    config.autostart_daemon = parse_bool(value, key)?;
                }
                _ => {}
            }
        }

        if let Some(endpoint) = endpoint_override {
            config.daemon_endpoint = DaemonEndpoint::parse(&endpoint)
                .map_err(|error| DesktopConfigError::InvalidDaemonEndpoint(error.to_string()))?;
        }
        config
            .daemon_endpoint
            .validate(config.allow_remote_daemon)
            .map_err(DesktopConfigError::InvalidDaemonEndpointPolicy)?;
        Ok(config)
    }
}

impl Default for DesktopConfig {
    fn default() -> Self {
        let endpoint = DaemonEndpoint::default_local();
        debug_assert!(endpoint.validate(false).is_ok());
        Self {
            daemon_endpoint: endpoint,
            allow_remote_daemon: false,
            autostart_daemon: false,
            desk_pet: DeskPetState::default(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DesktopConfigError {
    #[error("invalid daemon endpoint: {0}")]
    InvalidDaemonEndpoint(String),
    #[error("invalid daemon endpoint policy: {0}")]
    InvalidDaemonEndpointPolicy(#[from] EndpointValidationError),
    #[error("environment variable {name} must be a boolean, received `{value}`")]
    InvalidBoolean { name: String, value: String },
}

fn parse_bool(value: &str, name: &str) -> Result<bool, DesktopConfigError> {
    match value.to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        _ => Err(DesktopConfigError::InvalidBoolean {
            name: name.to_owned(),
            value: value.to_owned(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_daemon_endpoint_is_loopback_and_builds_health_and_websocket_urls() {
        let endpoint = DaemonEndpoint::default_local();
        endpoint.validate(false).expect("default endpoint is valid");
        assert!(endpoint.is_loopback());
        assert_eq!(endpoint.origin(), DEFAULT_DAEMON_ENDPOINT);
        assert_eq!(
            endpoint.health_url().as_str(),
            "http://127.0.0.1:4310/health"
        );
        assert_eq!(endpoint.websocket_url().as_str(), "ws://127.0.0.1:4310/ws");
    }

    #[test]
    fn loopback_variants_are_accepted_without_remote_opt_in() {
        for endpoint in [
            "http://localhost:4310",
            "http://127.0.0.2:4310",
            "http://[::1]:4310",
        ] {
            let endpoint = DaemonEndpoint::parse(endpoint).expect("endpoint parses");
            endpoint
                .validate(false)
                .expect("loopback endpoint is valid");
        }
    }

    #[test]
    fn non_loopback_endpoint_is_refused_unless_explicitly_enabled() {
        let endpoint =
            DaemonEndpoint::parse("https://daemon.example.com:443").expect("endpoint parses");
        assert!(matches!(
            endpoint.validate(false),
            Err(EndpointValidationError::NonLoopbackHost(_))
        ));
        endpoint
            .validate(true)
            .expect("explicit remote opt-in is accepted");
    }

    #[test]
    fn unsafe_or_ambiguous_endpoint_shapes_are_rejected() {
        for (value, expected) in [
            (
                "ftp://127.0.0.1:4310",
                EndpointValidationError::UnsupportedScheme("ftp".into()),
            ),
            (
                "http://user@127.0.0.1:4310",
                EndpointValidationError::CredentialsNotAllowed,
            ),
            (
                "http://127.0.0.1:4310?x=1",
                EndpointValidationError::QueryOrFragmentNotAllowed,
            ),
            (
                "http://127.0.0.1:4310/api",
                EndpointValidationError::NonRootPath("/api".into()),
            ),
        ] {
            let endpoint = DaemonEndpoint::parse(value).expect("endpoint parses");
            assert_eq!(endpoint.validate(false), Err(expected), "endpoint {value}");
        }
    }

    #[test]
    fn desk_pet_mood_serializes_to_stable_frontend_strings() {
        let mood = serde_json::to_value(DeskPetMood::NeedsYou).expect("mood serializes");
        assert_eq!(mood, serde_json::json!("needs_you"));
        assert!(DeskPetMood::NeedsYou.needs_attention());
        assert!(!DeskPetMood::Resting.needs_attention());
    }

    #[test]
    fn desk_pet_state_tracks_visibility_mood_and_attention_counts() {
        let mut state = DeskPetState::default();
        assert!(!state.visible);
        assert!(state.toggle_visible());
        state.record_agent_counts(2, 1);
        assert_eq!(state.mood, DeskPetMood::NeedsYou);
        state.record_agent_counts(2, 0);
        assert_eq!(state.mood, DeskPetMood::Coding);
        state.record_agent_counts(0, 0);
        assert_eq!(state.mood, DeskPetMood::Resting);
        state.set_mood(DeskPetMood::Sleeping);
        assert_eq!(state.mood.as_str(), "sleeping");
    }

    #[test]
    fn desk_pet_position_clamps_inside_known_viewport() {
        let position =
            DeskPetPosition::new(-20, 5000, DeskPetAnchor::Free).clamped_to_viewport(800, 600);
        assert_eq!(position.x, 0);
        assert_eq!(position.y, 420);
        assert_eq!(
            DeskPetPosition::new(24, 32, DeskPetAnchor::BottomRight).resolve_top_left(800, 600),
            (596, 388)
        );
    }

    #[test]
    fn environment_config_accepts_loopback_endpoint_and_boolean_flags() {
        let config = DesktopConfig::from_env_iter([
            ("OPENSUI_DAEMON_URL", "http://127.0.0.1:4310"),
            ("OPENSUI_ALLOW_REMOTE_DAEMON", "false"),
            ("OPENSUI_AUTOSTART_DAEMON", "true"),
        ])
        .expect("environment config is valid");
        assert_eq!(config.daemon_endpoint.origin(), DEFAULT_DAEMON_ENDPOINT);
        assert!(config.autostart_daemon);
        assert!(!config.allow_remote_daemon);
    }

    #[test]
    fn environment_config_rejects_remote_endpoint_without_opt_in() {
        let error = DesktopConfig::from_env_iter([("OPENSUI_DAEMON_URL", "http://10.0.0.5:4310")])
            .expect_err("remote endpoint must require explicit opt-in");
        assert!(matches!(
            error,
            DesktopConfigError::InvalidDaemonEndpointPolicy(
                EndpointValidationError::NonLoopbackHost(_)
            )
        ));
    }

    #[test]
    fn environment_config_rejects_non_boolean_flags() {
        let error = DesktopConfig::from_env_iter([("OPENSUI_AUTOSTART_DAEMON", "sometimes")])
            .expect_err("invalid boolean must fail closed");
        assert!(matches!(error, DesktopConfigError::InvalidBoolean { .. }));
    }
}
