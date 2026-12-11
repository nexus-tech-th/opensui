use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs;
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use url::{Host, Url};

pub const PRODUCT_NAME: &str = "OpenSUI";
pub const DESKTOP_VERSION: &str = env!("CARGO_PKG_VERSION");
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

    pub fn is_plain_http(&self) -> bool {
        self.0.scheme() == "http"
    }

    pub fn supports_local_supervision(&self) -> bool {
        self.is_loopback() && self.is_plain_http()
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

    pub fn port_or_known_default(&self) -> Option<u16> {
        self.0.port_or_known_default()
    }

    pub fn loopback_socket_addr(&self) -> Option<SocketAddr> {
        if !self.is_loopback() {
            return None;
        }
        let port = self.port_or_known_default()?;
        match self.0.host()? {
            Host::Ipv4(address) => Some(SocketAddr::new(address.into(), port)),
            Host::Ipv6(address) => Some(SocketAddr::new(address.into(), port)),
            Host::Domain(domain) if domain.eq_ignore_ascii_case("localhost") => {
                Some(SocketAddr::new(std::net::Ipv4Addr::LOCALHOST.into(), port))
            }
            Host::Domain(_) => None,
        }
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

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonConnectionInfo {
    pub base_url: String,
    pub ws_url: String,
    pub token: Option<String>,
}

impl DaemonConnectionInfo {
    pub fn new(endpoint: &DaemonEndpoint, token: Option<String>) -> Self {
        Self {
            base_url: endpoint.origin(),
            ws_url: endpoint.websocket_url().as_str().to_owned(),
            token,
        }
    }
}

impl fmt::Debug for DaemonConnectionInfo {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DaemonConnectionInfo")
            .field("base_url", &self.base_url)
            .field("ws_url", &self.ws_url)
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

pub fn data_dir_from_env() -> PathBuf {
    let data_dir = std::env::var("OPENSUI_DATA_DIR").ok();
    let home = std::env::var("HOME").ok();
    let userprofile = std::env::var("USERPROFILE").ok();
    resolve_data_dir(data_dir.as_deref(), home.as_deref(), userprofile.as_deref())
}

pub fn resolve_data_dir(
    data_dir: Option<&str>,
    home: Option<&str>,
    userprofile: Option<&str>,
) -> PathBuf {
    if let Some(data_dir) = present(data_dir) {
        return PathBuf::from(data_dir);
    }
    let home = present(home).or_else(|| present(userprofile));
    PathBuf::from(home.unwrap_or(".")).join(".opensui")
}

fn present(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.trim().is_empty())
}

pub fn daemon_token_path(data_dir: &Path) -> PathBuf {
    data_dir.join("daemon.token")
}

pub fn read_daemon_token(data_dir: &Path) -> io::Result<Option<String>> {
    let Some(mut file) = open_daemon_token_file(&daemon_token_path(data_dir))? else {
        return Ok(None);
    };
    let mut contents = String::new();
    use std::io::Read as _;
    file.read_to_string(&mut contents)?;
    let token = contents.trim();
    Ok((!token.is_empty()).then(|| token.to_owned()))
}

#[cfg(unix)]
fn open_daemon_token_file(path: &Path) -> io::Result<Option<fs::File>> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

    let symlink_metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if symlink_metadata.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "daemon token must be a regular file, not a symlink",
        ));
    }

    let file = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if !metadata.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "daemon token must be a regular file",
        ));
    }
    if metadata.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "daemon token permissions must not allow group or other access",
        ));
    }
    Ok(Some(file))
}

#[cfg(not(unix))]
fn open_daemon_token_file(path: &Path) -> io::Result<Option<fs::File>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "daemon token must be a regular file, not a symlink or special file",
        ));
    }
    fs::File::open(path).map(Some)
}

#[cfg(test)]
pub(crate) fn write_test_daemon_token(path: &Path, contents: &str) {
    fs::write(path, contents).expect("test daemon token is written");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .expect("test daemon token permissions are secured");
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
    pub data_dir: PathBuf,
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
        let mut autostart_override = None;
        let mut data_dir = None;
        let mut home = None;
        let mut userprofile = None;
        for (key, value) in vars {
            let key = key.as_ref();
            let value = value.as_ref();
            match key {
                "OPENSUI_DAEMON_URL" => endpoint_override = Some(value.to_owned()),
                "OPENSUI_ALLOW_REMOTE_DAEMON" => {
                    config.allow_remote_daemon = parse_bool(value, key)?;
                }
                "OPENSUI_AUTOSTART_DAEMON" => {
                    autostart_override = Some(parse_bool(value, key)?);
                }
                "OPENSUI_DATA_DIR" => data_dir = Some(value.to_owned()),
                "HOME" => home = Some(value.to_owned()),
                "USERPROFILE" => userprofile = Some(value.to_owned()),
                _ => {}
            }
        }
        config.data_dir =
            resolve_data_dir(data_dir.as_deref(), home.as_deref(), userprofile.as_deref());

        if let Some(endpoint) = endpoint_override {
            config.daemon_endpoint = DaemonEndpoint::parse(&endpoint)
                .map_err(|error| DesktopConfigError::InvalidDaemonEndpoint(error.to_string()))?;
        }
        config
            .daemon_endpoint
            .validate(config.allow_remote_daemon)
            .map_err(DesktopConfigError::InvalidDaemonEndpointPolicy)?;
        config.autostart_daemon = autostart_override
            .unwrap_or_else(|| config.daemon_endpoint.supports_local_supervision());
        Ok(config)
    }

    pub fn daemon_connection(&self) -> io::Result<DaemonConnectionInfo> {
        let token = read_daemon_token(&self.data_dir)?;
        Ok(DaemonConnectionInfo::new(&self.daemon_endpoint, token))
    }
}

impl Default for DesktopConfig {
    fn default() -> Self {
        let endpoint = DaemonEndpoint::default_local();
        debug_assert!(endpoint.validate(false).is_ok());
        Self {
            daemon_endpoint: endpoint,
            allow_remote_daemon: false,
            autostart_daemon: true,
            data_dir: data_dir_from_env(),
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
    fn environment_config_enables_autostart_by_default_only_for_loopback() {
        assert!(DesktopConfig::default().autostart_daemon);

        for endpoint in [
            "http://127.0.0.1:4310",
            "http://localhost:4310",
            "http://[::1]:4310",
        ] {
            let config = DesktopConfig::from_env_iter([("OPENSUI_DAEMON_URL", endpoint)])
                .expect("loopback endpoint defaults autostart on");
            assert!(config.autostart_daemon, "endpoint {endpoint}");
        }

        let remote = DesktopConfig::from_env_iter([
            ("OPENSUI_ALLOW_REMOTE_DAEMON", "true"),
            ("OPENSUI_DAEMON_URL", "https://daemon.example.com"),
        ])
        .expect("explicit remote config is valid");
        assert!(!remote.autostart_daemon);
    }

    #[test]
    fn environment_config_allows_explicit_autostart_opt_out_on_loopback() {
        for flag in ["false", "0", "no", "off", "FALSE"] {
            let config = DesktopConfig::from_env_iter([("OPENSUI_AUTOSTART_DAEMON", flag)])
                .expect("explicit autostart opt-out is valid");
            assert!(!config.autostart_daemon, "flag {flag}");
        }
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

    fn temp_data_dir(label: &str) -> PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system time is after Unix epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "opensui-desktop-config-{label}-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("temporary data directory is created");
        path
    }

    #[test]
    fn loopback_endpoint_resolves_launch_socket_for_ipv4_ipv6_and_localhost() {
        let ipv4 = DaemonEndpoint::parse("http://127.0.0.2:4310").expect("endpoint parses");
        assert_eq!(
            ipv4.loopback_socket_addr(),
            Some("127.0.0.2:4310".parse().expect("socket address parses"))
        );

        let ipv6 = DaemonEndpoint::parse("http://[::1]:4310").expect("endpoint parses");
        assert_eq!(
            ipv6.loopback_socket_addr(),
            Some("[::1]:4310".parse().expect("socket address parses"))
        );

        let localhost = DaemonEndpoint::parse("http://localhost:4310").expect("endpoint parses");
        assert_eq!(
            localhost.loopback_socket_addr(),
            Some("127.0.0.1:4310".parse().expect("socket address parses"))
        );

        let remote =
            DaemonEndpoint::parse("https://daemon.example.com:443").expect("endpoint parses");
        assert_eq!(remote.loopback_socket_addr(), None);
    }

    #[test]
    fn data_dir_resolution_prefers_explicit_env_then_home_fallbacks() {
        assert_eq!(
            resolve_data_dir(Some("/tmp/opensui-explicit"), Some("/home/alice"), None),
            PathBuf::from("/tmp/opensui-explicit")
        );
        assert_eq!(
            resolve_data_dir(None, Some("/home/alice"), None),
            PathBuf::from("/home/alice/.opensui")
        );
        assert_eq!(
            resolve_data_dir(None, None, Some("C:\\Users\\alice")),
            PathBuf::from("C:\\Users\\alice").join(".opensui")
        );
        assert_eq!(
            resolve_data_dir(Some("   "), None, None),
            PathBuf::from(".").join(".opensui")
        );
    }

    #[test]
    fn environment_config_uses_opensui_data_dir_before_home() {
        let config = DesktopConfig::from_env_iter([
            ("OPENSUI_DATA_DIR", "/tmp/opensui-data-override"),
            ("HOME", "/home/ignored"),
        ])
        .expect("environment config is valid");
        assert_eq!(config.data_dir, PathBuf::from("/tmp/opensui-data-override"));
    }

    #[test]
    fn missing_or_empty_daemon_token_is_not_an_error() {
        let data_dir = temp_data_dir("missing-token");
        assert_eq!(
            read_daemon_token(&data_dir).expect("missing token is optional"),
            None
        );
        write_test_daemon_token(&daemon_token_path(&data_dir), " \n\t");
        assert_eq!(
            read_daemon_token(&data_dir).expect("empty token is optional"),
            None
        );
        fs::remove_dir_all(data_dir).expect("temporary data directory is removed");
    }

    #[test]
    fn daemon_connection_contains_urls_and_trimmed_token_while_debug_redacts_it() {
        let data_dir = temp_data_dir("token");
        let secret = "daemon-token-for-unit-test";
        write_test_daemon_token(&daemon_token_path(&data_dir), &format!("  {secret}\n\n"));

        let config = DesktopConfig {
            data_dir: data_dir.clone(),
            ..DesktopConfig::default()
        };
        let connection = config
            .daemon_connection()
            .expect("daemon connection is available");
        assert_eq!(connection.base_url, DEFAULT_DAEMON_ENDPOINT);
        assert_eq!(connection.ws_url, "ws://127.0.0.1:4310/ws");
        assert_eq!(connection.token.as_deref(), Some(secret));

        let serialized = serde_json::to_value(&connection).expect("connection serializes");
        assert_eq!(
            serialized,
            serde_json::json!({
                "base_url": DEFAULT_DAEMON_ENDPOINT,
                "ws_url": "ws://127.0.0.1:4310/ws",
                "token": secret,
            })
        );
        let debug = format!("{connection:?}");
        assert!(!debug.contains(secret));
        assert!(debug.contains("<redacted>"));

        fs::remove_dir_all(data_dir).expect("temporary data directory is removed");
    }
    #[cfg(unix)]
    #[test]
    fn daemon_token_symlink_is_rejected_on_unix() {
        let data_dir = temp_data_dir("token-symlink");
        let target = data_dir.join("real-daemon-token");
        write_test_daemon_token(&target, "target-token");
        std::os::unix::fs::symlink(&target, daemon_token_path(&data_dir))
            .expect("test token symlink is created");

        let error = read_daemon_token(&data_dir).expect_err("token symlink must be rejected");
        assert!(error.to_string().contains("symlink"));
        fs::remove_dir_all(data_dir).expect("temporary data directory is removed");
    }

    #[cfg(unix)]
    #[test]
    fn daemon_token_group_or_other_permissions_are_rejected_on_unix() {
        use std::os::unix::fs::PermissionsExt;

        let data_dir = temp_data_dir("token-permissions");
        let token_path = daemon_token_path(&data_dir);
        write_test_daemon_token(&token_path, "permission-test-token");
        fs::set_permissions(&token_path, fs::Permissions::from_mode(0o640))
            .expect("test token permissions are weakened");

        let error =
            read_daemon_token(&data_dir).expect_err("group-readable daemon token must be rejected");
        assert!(error.to_string().contains("permissions"));

        fs::set_permissions(&token_path, fs::Permissions::from_mode(0o600))
            .expect("test token permissions are restored");
        assert_eq!(
            read_daemon_token(&data_dir).expect("owner-only token is accepted"),
            Some("permission-test-token".to_owned())
        );
        fs::remove_dir_all(data_dir).expect("temporary data directory is removed");
    }
}
