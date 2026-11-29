use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvironmentProfile {
    HeadlessServer,
    Desktop,
    Wsl,
    Container,
}

impl EnvironmentProfile {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HeadlessServer => "HeadlessServer",
            Self::Desktop => "Desktop",
            Self::Wsl => "Wsl",
            Self::Container => "Container",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvironmentProbe {
    pub os: String,
    pub arch: String,
    pub env: BTreeMap<String, String>,
    pub proc_version: Option<String>,
    pub proc_1_cgroup: Option<String>,
    pub dockerenv_exists: bool,
    pub containerenv_exists: bool,
    pub systemd_available: bool,
    pub launchctl_available: bool,
}

impl EnvironmentProbe {
    pub fn new(os: impl Into<String>, arch: impl Into<String>) -> Self {
        Self {
            os: os.into(),
            arch: arch.into(),
            env: BTreeMap::new(),
            proc_version: None,
            proc_1_cgroup: None,
            dockerenv_exists: false,
            containerenv_exists: false,
            systemd_available: false,
            launchctl_available: false,
        }
    }

    pub fn capture() -> Self {
        let mut probe = Self::new(std::env::consts::OS, std::env::consts::ARCH);
        for key in [
            "OPENSUI_INSTALL_PROFILE",
            "WSL_DISTRO_NAME",
            "WSL_INTEROP",
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "SSH_CONNECTION",
            "SSH_CLIENT",
            "SSH_TTY",
            "CI",
        ] {
            if let Ok(value) = std::env::var(key) {
                probe.env.insert(key.to_string(), value);
            }
        }
        probe.proc_version = std::fs::read_to_string("/proc/version").ok();
        probe.proc_1_cgroup = std::fs::read_to_string("/proc/1/cgroup").ok();
        probe.dockerenv_exists = std::path::Path::new("/.dockerenv").exists();
        probe.containerenv_exists = std::path::Path::new("/run/.containerenv").exists();
        probe.systemd_available = std::path::Path::new("/run/systemd/system").is_dir();
        probe.launchctl_available = std::path::Path::new("/bin/launchctl").is_file()
            || std::path::Path::new("/sbin/launchctl").is_file();
        probe
    }

    pub fn with_env(mut self, key: &str, value: &str) -> Self {
        self.env.insert(key.to_string(), value.to_string());
        self
    }

    pub fn with_proc_version(mut self, value: &str) -> Self {
        self.proc_version = Some(value.to_string());
        self
    }

    pub fn with_proc_1_cgroup(mut self, value: &str) -> Self {
        self.proc_1_cgroup = Some(value.to_string());
        self
    }

    pub fn with_dockerenv(mut self, exists: bool) -> Self {
        self.dockerenv_exists = exists;
        self
    }

    pub fn with_systemd(mut self, available: bool) -> Self {
        self.systemd_available = available;
        self
    }

    pub fn with_launchctl(mut self, available: bool) -> Self {
        self.launchctl_available = available;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvironmentReport {
    pub profile: EnvironmentProfile,
    pub os: String,
    pub arch: String,
    pub target_triple: String,
    pub is_ssh: bool,
    pub has_display: bool,
    pub is_container: bool,
    pub is_wsl: bool,
    pub has_systemd: bool,
    pub has_launchd: bool,
    pub recommended_install_mode: &'static str,
}

pub fn detect_environment() -> EnvironmentReport {
    detect_environment_from(EnvironmentProbe::capture())
}

pub fn detect_environment_from<P: std::borrow::Borrow<EnvironmentProbe>>(
    inputs: P,
) -> EnvironmentReport {
    let inputs = inputs.borrow();
    let os = inputs.os.to_ascii_lowercase();
    let arch = inputs.arch.to_ascii_lowercase();
    let env = &inputs.env;
    let explicit_profile = env
        .get("OPENSUI_INSTALL_PROFILE")
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty());
    let is_ssh = ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"]
        .iter()
        .any(|key| non_empty_env(env, key));
    let raw_display = non_empty_env(env, "DISPLAY") || non_empty_env(env, "WAYLAND_DISPLAY");
    let ci = env.get("CI").is_some_and(|value| truthy(value));
    let is_wsl = os == "linux"
        && (non_empty_env(env, "WSL_DISTRO_NAME")
            || non_empty_env(env, "WSL_INTEROP")
            || inputs
                .proc_version
                .as_deref()
                .is_some_and(|version| version.to_ascii_lowercase().contains("microsoft")));
    let is_container = inputs.dockerenv_exists
        || inputs.containerenv_exists
        || inputs.proc_1_cgroup.as_deref().is_some_and(|cgroup| {
            let lower = cgroup.to_ascii_lowercase();
            lower.contains("docker")
                || lower.contains("containerd")
                || lower.contains("kubepods")
                || lower.contains("podman")
        });
    let has_display =
        raw_display || ((os == "macos" || os == "windows") && !ci && !(is_ssh && !raw_display));
    let profile = match explicit_profile.as_deref() {
        Some("server") => EnvironmentProfile::HeadlessServer,
        Some("desktop") => EnvironmentProfile::Desktop,
        _ if is_container => EnvironmentProfile::Container,
        _ if is_wsl => EnvironmentProfile::Wsl,
        _ if os == "linux" => {
            if raw_display && !ci {
                EnvironmentProfile::Desktop
            } else {
                EnvironmentProfile::HeadlessServer
            }
        }
        _ if os == "macos" => {
            if ci || (is_ssh && !raw_display) {
                EnvironmentProfile::HeadlessServer
            } else {
                EnvironmentProfile::Desktop
            }
        }
        _ if os == "windows" => EnvironmentProfile::Desktop,
        _ if has_display && !ci => EnvironmentProfile::Desktop,
        _ => EnvironmentProfile::HeadlessServer,
    };
    EnvironmentReport {
        profile,
        target_triple: target_triple_for(&os, &arch).to_string(),
        os,
        arch,
        is_ssh,
        has_display,
        is_container,
        is_wsl,
        has_systemd: inputs.systemd_available && inputs.os.eq_ignore_ascii_case("linux"),
        has_launchd: inputs.launchctl_available && inputs.os.eq_ignore_ascii_case("macos"),
        recommended_install_mode: if profile == EnvironmentProfile::Desktop {
            "desktop"
        } else {
            "server"
        },
    }
}

pub fn target_triple_for(os: &str, arch: &str) -> &'static str {
    match (os, arch) {
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("windows", "x86_64") => "x86_64-pc-windows-msvc",
        _ => "unknown",
    }
}

fn non_empty_env(env: &BTreeMap<String, String>, key: &str) -> bool {
    env.get(key).is_some_and(|value| !value.trim().is_empty())
}

fn truthy(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn linux() -> EnvironmentProbe {
        EnvironmentProbe::new("linux", "x86_64")
    }

    #[test]
    fn linux_without_display_is_headless_server() {
        let report = detect_environment_from(linux().with_systemd(true));
        assert_eq!(report.profile, EnvironmentProfile::HeadlessServer);
        assert_eq!(report.recommended_install_mode, "server");
        assert!(!report.has_display);
        assert!(report.has_systemd);
        assert_eq!(report.target_triple, "x86_64-unknown-linux-gnu");
    }

    #[test]
    fn ssh_session_without_display_is_headless() {
        let report = detect_environment_from(linux().with_env("SSH_CONNECTION", "10 1 2"));
        assert_eq!(report.profile, EnvironmentProfile::HeadlessServer);
        assert!(report.is_ssh);
    }

    #[test]
    fn dockerenv_and_cgroup_mark_container() {
        let report = detect_environment_from(linux().with_dockerenv(true));
        assert_eq!(report.profile, EnvironmentProfile::Container);
        assert!(report.is_container);
        let report =
            detect_environment_from(linux().with_proc_1_cgroup("0::/kubepods/burstable/pod123"));
        assert_eq!(report.profile, EnvironmentProfile::Container);
    }

    #[test]
    fn wsl_env_and_proc_version_are_detected() {
        let report = detect_environment_from(linux().with_env("WSL_DISTRO_NAME", "Ubuntu"));
        assert_eq!(report.profile, EnvironmentProfile::Wsl);
        assert!(report.is_wsl);
        let report = detect_environment_from(
            linux().with_proc_version("Linux version 5.15.90.1-microsoft-standard-WSL2"),
        );
        assert_eq!(report.profile, EnvironmentProfile::Wsl);
    }

    #[test]
    fn linux_display_is_desktop_outside_containers() {
        let report = detect_environment_from(linux().with_env("WAYLAND_DISPLAY", "wayland-0"));
        assert_eq!(report.profile, EnvironmentProfile::Desktop);
        assert_eq!(report.recommended_install_mode, "desktop");
    }

    #[test]
    fn macos_local_is_desktop_but_ssh_or_ci_is_headless() {
        let probe = EnvironmentProbe::new("macos", "aarch64").with_launchctl(true);
        let report = detect_environment_from(probe.clone());
        assert_eq!(report.profile, EnvironmentProfile::Desktop);
        assert!(report.has_launchd);
        assert_eq!(report.target_triple, "aarch64-apple-darwin");

        let report = detect_environment_from(probe.clone().with_env("SSH_TTY", "/dev/ttys001"));
        assert_eq!(report.profile, EnvironmentProfile::HeadlessServer);
        let report = detect_environment_from(probe.with_env("CI", "true"));
        assert_eq!(report.profile, EnvironmentProfile::HeadlessServer);
    }

    #[test]
    fn ci_forces_linux_headless_even_with_display() {
        let report =
            detect_environment_from(linux().with_env("DISPLAY", ":0").with_env("CI", "true"));
        assert_eq!(report.profile, EnvironmentProfile::HeadlessServer);
    }

    #[test]
    fn explicit_profile_override_wins() {
        let server = detect_environment_from(
            linux()
                .with_env("DISPLAY", ":0")
                .with_env("OPENSUI_INSTALL_PROFILE", "server"),
        );
        assert_eq!(server.profile, EnvironmentProfile::HeadlessServer);
        let desktop =
            detect_environment_from(linux().with_env("OPENSUI_INSTALL_PROFILE", "desktop"));
        assert_eq!(desktop.profile, EnvironmentProfile::Desktop);
    }

    #[test]
    fn windows_is_desktop_by_default() {
        let report = detect_environment_from(EnvironmentProbe::new("windows", "x86_64"));
        assert_eq!(report.profile, EnvironmentProfile::Desktop);
        assert_eq!(report.target_triple, "x86_64-pc-windows-msvc");
        assert_eq!(report.recommended_install_mode, "desktop");
    }
}
