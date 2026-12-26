use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use opensui_server::validate_allowed_host;

use crate::bootstrap::binary_available;
use crate::env_detect::detect_environment;

#[cfg(any(windows, test))]
mod windows_task;
#[cfg(windows)]
pub(crate) use windows_task::local_path as windows_local_path;
#[cfg(windows)]
pub use windows_task::native::LogonSession;
#[cfg(windows)]
use windows_task::native::{self as scheduler, Control};

pub const SERVICE_NAME: &str = "opensui";
pub const SYSTEMD_UNIT_FILE: &str = "opensui.service";
pub const LAUNCHD_LABEL: &str = "dev.opensui.daemon";
pub const LAUNCHD_PLIST_FILE: &str = "dev.opensui.daemon.plist";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceInstallConfig {
    pub executable_path: PathBuf,
    pub data_dir: PathBuf,
    pub bind: SocketAddr,
    pub allow_remote: bool,
    pub tailscale_off: bool,
    pub relay_url: Option<String>,
    pub system: bool,
    pub allowed_hosts: Vec<String>,
    pub service_user: Option<String>,
    pub service_group: Option<String>,
    pub system_data_dir_default: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServiceInstallExtraOptions {
    pub allowed_hosts: Vec<String>,
    pub service_user: Option<String>,
    pub service_group: Option<String>,
    pub use_system_data_dir_default: bool,
    pub tailscale_off: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServicePlatform {
    Systemd,
    Launchd,
    #[cfg(windows)]
    WindowsLogonTask,
    Unsupported,
}

pub fn service_platform() -> ServicePlatform {
    #[cfg(windows)]
    return ServicePlatform::WindowsLogonTask;
    #[cfg(not(windows))]
    if cfg!(target_os = "macos") {
        ServicePlatform::Launchd
    } else if cfg!(target_os = "linux") {
        ServicePlatform::Systemd
    } else {
        ServicePlatform::Unsupported
    }
}

pub fn install_config_from_host(
    data_dir: &Path,
    bind: SocketAddr,
    allow_remote: bool,
    relay_url: Option<String>,
    system: bool,
) -> Result<ServiceInstallConfig> {
    install_config_from_host_with_options(
        data_dir,
        bind,
        allow_remote,
        relay_url,
        system,
        ServiceInstallExtraOptions::default(),
    )
}

pub fn install_config_from_host_with_options(
    data_dir: &Path,
    bind: SocketAddr,
    allow_remote: bool,
    relay_url: Option<String>,
    system: bool,
    options: ServiceInstallExtraOptions,
) -> Result<ServiceInstallConfig> {
    #[cfg(windows)]
    {
        if system || options.service_user.is_some() || options.service_group.is_some() {
            bail!("Windows logon tasks use the current user. Omit --system, --service-user and --service-group");
        }
        if !data_dir.is_absolute() {
            bail!("Windows logon tasks require an absolute --data-dir on a fixed local drive");
        }
    }
    let executable_path = std::env::current_exe().context("locate current opensui executable")?;
    let mut allowed_hosts = Vec::new();
    for host in options.allowed_hosts {
        let canonical = validate_allowed_host(&host)
            .map_err(|err| anyhow!("invalid --allowed-host '{host}': {err}"))?;
        if !allowed_hosts.contains(&canonical) {
            allowed_hosts.push(canonical);
        }
    }
    let system_data_dir_default = system && options.use_system_data_dir_default;
    let data_dir = if system_data_dir_default {
        PathBuf::from("/var/lib/opensui")
    } else {
        absolutize_path(data_dir)
    };
    let config = ServiceInstallConfig {
        executable_path,
        data_dir,
        bind,
        allow_remote,
        tailscale_off: options.tailscale_off,
        relay_url,
        system,
        allowed_hosts,
        service_user: options.service_user,
        service_group: options.service_group,
        system_data_dir_default,
    };
    validate_service_install_config(&config)?;
    Ok(config)
}

pub fn validate_service_install_config(config: &ServiceInstallConfig) -> Result<()> {
    if !config.bind.ip().is_loopback() && !config.allow_remote {
        bail!(
            "refusing non-loopback service bind {}; pass --allow-remote explicitly to install a remote-exposed daemon",
            config.bind
        );
    }
    validate_service_path(&config.executable_path, "executable path")?;
    validate_service_path(&config.data_dir, "data directory")?;
    if let Some(relay_url) = &config.relay_url {
        validate_relay_url(relay_url)?;
    }
    for host in &config.allowed_hosts {
        validate_allowed_host(host)
            .map_err(|err| anyhow!("invalid --allowed-host '{host}': {err}"))?;
    }
    if config.system {
        effective_system_service_account(config)?;
    } else if config.service_user.is_some() || config.service_group.is_some() {
        bail!("--service-user and --service-group require --system");
    }
    Ok(())
}

fn effective_system_service_account(config: &ServiceInstallConfig) -> Result<(&str, &str)> {
    let user = config.service_user.as_deref().unwrap_or("opensui");
    let group = config.service_group.as_deref().unwrap_or(user);
    validate_unix_service_account(user, "service user")?;
    validate_unix_service_account(group, "service group")?;
    Ok((user, group))
}

fn validate_unix_service_account(value: &str, field: &str) -> Result<()> {
    let valid = !value.is_empty()
        && value.len() <= 32
        && value
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte == b'_')
        && value.bytes().skip(1).all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        });
    if !valid || value == "root" || value == "0" {
        bail!(
            "{field} must be an unprivileged Unix account matching ^[a-z_][a-z0-9_-]{{0,31}}$ and must not be root"
        );
    }
    Ok(())
}

pub fn validate_relay_url(value: &str) -> Result<()> {
    reject_control_and_quotes(value, "relay URL")?;
    if value.chars().any(char::is_whitespace) {
        bail!("relay URL must not contain whitespace");
    }
    let parsed = reqwest::Url::parse(value)
        .map_err(|_| anyhow!("relay URL must be a valid ws:// or wss:// URL"))?;
    if !matches!(parsed.scheme(), "ws" | "wss") || parsed.host_str().is_none() {
        bail!("relay URL must use ws:// or wss:// and include a host");
    }
    Ok(())
}

fn validate_service_path(path: &Path, field: &str) -> Result<()> {
    let value = path
        .to_str()
        .ok_or_else(|| anyhow!("{field} must be valid UTF-8"))?;
    reject_control_and_quotes(value, field)
}

fn reject_control_and_quotes(value: &str, field: &str) -> Result<()> {
    if value.trim().is_empty() {
        bail!("{field} must not be empty");
    }
    if value
        .chars()
        .any(|ch| ch.is_control() || ch == '"' || ch == '\'')
    {
        bail!("{field} must not contain control characters, newlines, or quotes");
    }
    Ok(())
}

pub fn render_systemd_unit(config: &ServiceInstallConfig) -> Result<String> {
    validate_service_install_config(config)?;
    let args = service_command_args(config)?;
    let exec_start = args
        .iter()
        .map(|arg| systemd_quote_arg(arg))
        .collect::<Result<Vec<_>>>()?
        .join(" ");
    let wanted_by = if config.system {
        "multi-user.target"
    } else {
        "default.target"
    };
    let mut service_directives = String::new();
    if config.system {
        let (service_user, service_group) = effective_system_service_account(config)?;
        service_directives.push_str(&format!(
            "User={service_user}\nGroup={service_group}\nStateDirectory=opensui\nStateDirectoryMode=0700\n"
        ));
        if config.system_data_dir_default {
            service_directives.push_str("Environment=OPENSUI_DATA_DIR=/var/lib/opensui\n");
        }
    }
    Ok(format!(
        "[Unit]\nDescription=OpenSUI (水) daemon\nAfter=network-online.target\nWants=network-online.target\n\n[Service]\nType=simple\n{service_directives}ExecStart={exec_start}\nRestart=on-failure\nRestartSec=3\nNoNewPrivileges=yes\nPrivateTmp=yes\nUMask=0077\n\n[Install]\nWantedBy={wanted_by}\n"
    ))
}

fn join_posix_log_path(log_dir: &Path, filename: &str) -> Result<String> {
    let dir = log_dir
        .to_str()
        .ok_or_else(|| anyhow!("launchd log directory path must be valid UTF-8"))?;
    let trimmed = dir.trim_end_matches('/');
    if trimmed.is_empty() {
        Ok(format!("/{filename}"))
    } else {
        Ok(format!("{trimmed}/{filename}"))
    }
}

pub fn render_launchd_plist(config: &ServiceInstallConfig, log_dir: &Path) -> Result<String> {
    validate_service_install_config(config)?;
    validate_service_path(log_dir, "launchd log directory")?;
    let args = service_command_args(config)?;
    let program_arguments = args
        .iter()
        .map(|arg| format!("        <string>{}</string>", xml_escape(arg)))
        .collect::<Vec<_>>()
        .join("\n");
    let stdout = xml_escape(&join_posix_log_path(log_dir, "opensui.stdout.log")?);
    let stderr = xml_escape(&join_posix_log_path(log_dir, "opensui.stderr.log")?);
    Ok(format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n  <dict>\n    <key>Label</key>\n    <string>{LAUNCHD_LABEL}</string>\n    <key>ProgramArguments</key>\n    <array>\n{program_arguments}\n    </array>\n    <key>RunAtLoad</key>\n    <true/>\n    <key>KeepAlive</key>\n    <true/>\n    <key>StandardOutPath</key>\n    <string>{stdout}</string>\n    <key>StandardErrorPath</key>\n    <string>{stderr}</string>\n  </dict>\n</plist>\n"
    ))
}

fn service_command_args(config: &ServiceInstallConfig) -> Result<Vec<String>> {
    let executable = config
        .executable_path
        .to_str()
        .ok_or_else(|| anyhow!("executable path must be valid UTF-8"))?
        .to_string();
    let data_dir = config
        .data_dir
        .to_str()
        .ok_or_else(|| anyhow!("data directory must be valid UTF-8"))?
        .to_string();
    let mut args = vec![
        executable,
        "--data-dir".to_string(),
        data_dir,
        "serve".to_string(),
        "--bind".to_string(),
        config.bind.to_string(),
    ];
    if config.allow_remote {
        args.push("--allow-remote".to_string());
    }
    if config.tailscale_off {
        args.push("--tailscale".to_string());
        args.push("off".to_string());
    }
    if let Some(relay_url) = &config.relay_url {
        args.push("--relay-url".to_string());
        args.push(relay_url.clone());
    }
    for allowed_host in &config.allowed_hosts {
        args.push("--allowed-host".to_string());
        args.push(allowed_host.clone());
    }
    Ok(args)
}

fn systemd_quote_arg(value: &str) -> Result<String> {
    if value.chars().any(char::is_control) {
        bail!("systemd arguments must not contain control characters");
    }
    let mut escaped = String::with_capacity(value.len() + 2);
    for ch in value.chars() {
        match ch {
            '%' => escaped.push_str("%%"),
            '$' => escaped.push_str("$$"),
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            _ => escaped.push(ch),
        }
    }
    Ok(format!("\"{escaped}\""))
}

fn xml_escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

#[cfg(windows)]
pub async fn windows_user_service_state() -> Result<(bool, bool)> {
    let status = scheduler::status(false).await?;
    Ok((status.installed, status.active))
}

#[cfg(not(windows))]
pub fn user_service_installed() -> bool {
    #[cfg(target_os = "macos")]
    {
        return launchd_plist_path(false)
            .map(|path| path.exists())
            .unwrap_or(false);
    }
    #[cfg(not(target_os = "macos"))]
    {
        systemd_unit_path(false)
            .map(|path| path.is_file())
            .unwrap_or(false)
    }
}

#[cfg(not(windows))]
pub fn nonlinux_user_service_active() -> bool {
    #[cfg(target_os = "macos")]
    {
        let uid = std::process::Command::new("id")
            .arg("-u")
            .output()
            .ok()
            .and_then(|out| String::from_utf8(out.stdout).ok())
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        return !uid.is_empty()
            && std::process::Command::new("launchctl")
                .args(["print", &format!("gui/{uid}/dev.opensui.daemon")])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .map(|status| status.success())
                .unwrap_or(false);
    }
    #[allow(unreachable_code)]
    false
}

pub async fn install_service(
    config: &ServiceInstallConfig,
    start: bool,
    print_unit: bool,
) -> Result<Vec<String>> {
    validate_service_install_config(config)?;
    match service_platform() {
        ServicePlatform::Systemd => install_systemd_service(config, start, print_unit).await,
        ServicePlatform::Launchd => install_launchd_service(config, start, print_unit).await,
        #[cfg(windows)]
        ServicePlatform::WindowsLogonTask => scheduler::install(config, start, print_unit).await,
        ServicePlatform::Unsupported => bail!(
            "background service installation is not supported on this operating system; run `opensui serve` directly"
        ),
    }
}

async fn install_systemd_service(
    config: &ServiceInstallConfig,
    start: bool,
    print_unit: bool,
) -> Result<Vec<String>> {
    let unit = render_systemd_unit(config)?;
    if print_unit {
        return Ok(vec![unit]);
    }
    let environment = detect_environment();
    if environment.is_container {
        bail!(
            "systemd is unavailable inside this container; run `opensui serve --bind {}` as the container process instead",
            config.bind
        );
    }
    if !environment.has_systemd || !binary_available("systemctl") {
        bail!(
            "systemd was not detected on this host; run `opensui serve --bind {}` directly or use your init system",
            config.bind
        );
    }
    let unit_path = systemd_unit_path(config.system)?;
    if let Some(parent) = unit_path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("create systemd unit directory {}", parent.display()))?;
    }
    std::fs::write(&unit_path, unit)
        .with_context(|| format!("write systemd unit {}", unit_path.display()))?;
    systemctl_checked(config.system, &["daemon-reload"], "systemd daemon-reload").await?;
    systemctl_checked(
        config.system,
        &["enable", SYSTEMD_UNIT_FILE],
        "enable opensui.service",
    )
    .await?;
    let restarted = if start {
        let already_active = systemctl(config.system, &["is-active", "--quiet", SYSTEMD_UNIT_FILE])
            .await
            .map(|output| output.status.success())
            .unwrap_or(false);
        let action = if already_active { "restart" } else { "start" };
        systemctl_checked(
            config.system,
            &[action, SYSTEMD_UNIT_FILE],
            &format!("{action} opensui.service"),
        )
        .await?;
        already_active
    } else {
        false
    };
    Ok(vec![
        format!("Installed systemd service: {}", unit_path.display()),
        if start && restarted {
            "OpenSUI service restarted with updated configuration. Check: opensui service status"
                .to_string()
        } else if start {
            "OpenSUI service is running. Check: opensui service status".to_string()
        } else {
            "Start it with: opensui service start".to_string()
        },
    ])
}

async fn install_launchd_service(
    config: &ServiceInstallConfig,
    start: bool,
    print_unit: bool,
) -> Result<Vec<String>> {
    if config.system {
        bail!("system LaunchDaemons are not supported by the user installer; omit --system");
    }
    let log_dir = default_launchd_log_dir()?;
    let plist = render_launchd_plist(config, &log_dir)?;
    if print_unit {
        return Ok(vec![plist]);
    }
    if !binary_available("launchctl") {
        bail!("launchd was not detected on this host; run `opensui serve` directly");
    }
    std::fs::create_dir_all(&log_dir)
        .with_context(|| format!("create launchd log directory {}", log_dir.display()))?;
    let plist_path = launchd_plist_path(false)?;
    if let Some(parent) = plist_path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("create LaunchAgents directory {}", parent.display()))?;
    }
    std::fs::write(&plist_path, plist)
        .with_context(|| format!("write launchd plist {}", plist_path.display()))?;
    if start {
        let plist = plist_path.to_string_lossy().to_string();
        let _ = run_command("launchctl", &["unload", "-w", &plist]).await;
        run_checked(
            "launchctl",
            &["load", "-w", &plist],
            "load OpenSUI LaunchAgent",
        )
        .await?;
    }
    Ok(vec![
        format!("Installed launchd agent: {}", plist_path.display()),
        if start {
            "OpenSUI service is running. Check: opensui service status".to_string()
        } else {
            "Start it with: opensui service start".to_string()
        },
    ])
}

pub async fn start_service(system: bool) -> Result<Vec<String>> {
    match service_platform() {
        ServicePlatform::Systemd => {
            ensure_systemd_operable()?;
            systemctl_checked(
                system,
                &["start", SYSTEMD_UNIT_FILE],
                "start opensui.service",
            )
            .await?;
            Ok(vec!["OpenSUI service started".to_string()])
        }
        ServicePlatform::Launchd => {
            let plist_path = launchd_plist_path(system)?;
            if plist_path.is_file() {
                let plist = plist_path.to_string_lossy().to_string();
                let _ = run_command("launchctl", &["load", "-w", &plist]).await;
            }
            run_checked("launchctl", &["start", LAUNCHD_LABEL], "start OpenSUI").await?;
            Ok(vec!["OpenSUI service started".to_string()])
        }
        #[cfg(windows)]
        ServicePlatform::WindowsLogonTask => scheduler::control(system, Control::Start).await,
        ServicePlatform::Unsupported => bail!(unsupported_service_message()),
    }
}

pub async fn stop_service(system: bool) -> Result<Vec<String>> {
    match service_platform() {
        ServicePlatform::Systemd => {
            ensure_systemd_operable()?;
            systemctl_checked(system, &["stop", SYSTEMD_UNIT_FILE], "stop opensui.service").await?;
            Ok(vec!["OpenSUI service stopped".to_string()])
        }
        ServicePlatform::Launchd => {
            run_checked("launchctl", &["stop", LAUNCHD_LABEL], "stop OpenSUI").await?;
            Ok(vec!["OpenSUI service stopped".to_string()])
        }
        #[cfg(windows)]
        ServicePlatform::WindowsLogonTask => scheduler::control(system, Control::Stop).await,
        ServicePlatform::Unsupported => bail!(unsupported_service_message()),
    }
}

pub async fn restart_service(system: bool) -> Result<Vec<String>> {
    match service_platform() {
        ServicePlatform::Systemd => {
            ensure_systemd_operable()?;
            systemctl_checked(
                system,
                &["restart", SYSTEMD_UNIT_FILE],
                "restart opensui.service",
            )
            .await?;
            Ok(vec!["OpenSUI service restarted".to_string()])
        }
        ServicePlatform::Launchd => {
            let _ = run_command("launchctl", &["stop", LAUNCHD_LABEL]).await;
            run_checked("launchctl", &["start", LAUNCHD_LABEL], "restart OpenSUI").await?;
            Ok(vec!["OpenSUI service restarted".to_string()])
        }
        #[cfg(windows)]
        ServicePlatform::WindowsLogonTask => scheduler::control(system, Control::Restart).await,
        ServicePlatform::Unsupported => bail!(unsupported_service_message()),
    }
}

pub async fn service_status(system: bool) -> Result<String> {
    match service_platform() {
        ServicePlatform::Systemd => {
            if !binary_available("systemctl") {
                return Ok("systemd is not available on this host".to_string());
            }
            let unit_path = systemd_unit_path(system)?;
            if !unit_path.is_file() {
                return Ok(format!(
                    "systemd service is not installed ({})",
                    unit_path.display()
                ));
            }
            let output = systemctl(system, &["status", SYSTEMD_UNIT_FILE, "--no-pager"]).await?;
            Ok(command_output_text(&output))
        }
        ServicePlatform::Launchd => {
            let plist_path = launchd_plist_path(system)?;
            if !plist_path.is_file() {
                return Ok(format!(
                    "launchd agent is not installed ({})",
                    plist_path.display()
                ));
            }
            let output = run_command("launchctl", &["list", LAUNCHD_LABEL]).await?;
            if output.status.success() {
                Ok(command_output_text(&output))
            } else {
                Ok("launchd agent is installed but not running".to_string())
            }
        }
        #[cfg(windows)]
        ServicePlatform::WindowsLogonTask => Ok(scheduler::status(system).await?.message),
        ServicePlatform::Unsupported => Ok(unsupported_service_message()),
    }
}

pub async fn service_logs(system: bool, lines: u32) -> Result<String> {
    let line_count = lines.clamp(1, 10_000).to_string();
    match service_platform() {
        ServicePlatform::Systemd => {
            if !binary_available("journalctl") {
                bail!("journalctl is not available on this host");
            }
            let output = systemctl_journal(
                system,
                &["-u", SYSTEMD_UNIT_FILE, "-n", &line_count, "--no-pager"],
            )
            .await?;
            Ok(command_output_text(&output))
        }
        ServicePlatform::Launchd => {
            let log = default_launchd_log_dir()?.join("opensui.stdout.log");
            if !log.is_file() {
                return Ok(format!("no launchd log yet at {}", log.display()));
            }
            let output = run_command("tail", &["-n", &line_count, &log.to_string_lossy()]).await?;
            Ok(command_output_text(&output))
        }
        #[cfg(windows)]
        ServicePlatform::WindowsLogonTask => scheduler::logs(system),
        ServicePlatform::Unsupported => bail!(unsupported_service_message()),
    }
}

pub async fn uninstall_service(system: bool) -> Result<Vec<String>> {
    match service_platform() {
        ServicePlatform::Systemd => {
            let unit_path = systemd_unit_path(system)?;
            if !unit_path.is_file() {
                return Ok(vec![format!(
                    "systemd service is not installed ({})",
                    unit_path.display()
                )]);
            }
            if binary_available("systemctl") {
                let _ = systemctl(system, &["disable", "--now", SYSTEMD_UNIT_FILE]).await;
            }
            std::fs::remove_file(&unit_path)
                .with_context(|| format!("remove systemd unit {}", unit_path.display()))?;
            if binary_available("systemctl") {
                let _ = systemctl(system, &["daemon-reload"]).await;
            }
            Ok(vec![format!(
                "Removed systemd service: {}",
                unit_path.display()
            )])
        }
        ServicePlatform::Launchd => {
            let plist_path = launchd_plist_path(system)?;
            if !plist_path.is_file() {
                return Ok(vec![format!(
                    "launchd agent is not installed ({})",
                    plist_path.display()
                )]);
            }
            let plist = plist_path.to_string_lossy().to_string();
            let _ = run_command("launchctl", &["unload", "-w", &plist]).await;
            std::fs::remove_file(&plist_path)
                .with_context(|| format!("remove launchd plist {}", plist_path.display()))?;
            Ok(vec![format!(
                "Removed launchd agent: {}",
                plist_path.display()
            )])
        }
        #[cfg(windows)]
        ServicePlatform::WindowsLogonTask => scheduler::control(system, Control::Uninstall).await,
        ServicePlatform::Unsupported => Ok(vec![unsupported_service_message()]),
    }
}

pub async fn background_service_status() -> String {
    match service_platform() {
        ServicePlatform::Systemd => {
            let scope = if detect_environment().has_systemd {
                "systemd"
            } else {
                "systemd (not running)"
            };
            match systemd_unit_path(false) {
                Ok(path) if path.is_file() => {
                    if binary_available("systemctl") {
                        match systemctl(false, &["is-active", SYSTEMD_UNIT_FILE]).await {
                            Ok(output) if output.status.success() => format!(
                                "{scope} user service: {}",
                                String::from_utf8_lossy(&output.stdout).trim()
                            ),
                            Ok(output) => format!(
                                "{scope} user service: installed ({})",
                                String::from_utf8_lossy(&output.stdout)
                                    .trim()
                                    .parse::<String>()
                                    .unwrap_or_else(|_| "inactive".to_string())
                            ),
                            Err(_) => {
                                format!("{scope} user service: installed (status unavailable)")
                            }
                        }
                    } else {
                        format!("{scope} user service: installed (systemctl missing)")
                    }
                }
                Ok(_) => format!("{scope} user service: not installed"),
                Err(_) => format!("{scope} user service: status unavailable"),
            }
        }
        ServicePlatform::Launchd => match launchd_plist_path(false) {
            Ok(path) if path.is_file() => {
                match run_command("launchctl", &["list", LAUNCHD_LABEL]).await {
                    Ok(output) if output.status.success() => "launchd agent: running".to_string(),
                    _ => "launchd agent: installed (not running)".to_string(),
                }
            }
            _ => "launchd agent: not installed".to_string(),
        },
        #[cfg(windows)]
        ServicePlatform::WindowsLogonTask => scheduler::status(false)
            .await
            .map(|status| status.message)
            .unwrap_or_else(|err| format!("Windows logon task status unavailable ({err:#})")),
        ServicePlatform::Unsupported => "background service: unsupported on this OS".to_string(),
    }
}

pub fn systemd_unit_path(system: bool) -> Result<PathBuf> {
    if system {
        return Ok(PathBuf::from("/etc/systemd/system").join(SYSTEMD_UNIT_FILE));
    }
    if let Ok(xdg_config) = std::env::var("XDG_CONFIG_HOME") {
        if !xdg_config.trim().is_empty() {
            return Ok(PathBuf::from(xdg_config)
                .join("systemd/user")
                .join(SYSTEMD_UNIT_FILE));
        }
    }
    Ok(home_dir()?
        .join(".config/systemd/user")
        .join(SYSTEMD_UNIT_FILE))
}

pub fn launchd_plist_path(system: bool) -> Result<PathBuf> {
    if system {
        return Ok(PathBuf::from("/Library/LaunchDaemons").join(LAUNCHD_PLIST_FILE));
    }
    Ok(home_dir()?
        .join("Library/LaunchAgents")
        .join(LAUNCHD_PLIST_FILE))
}

fn default_launchd_log_dir() -> Result<PathBuf> {
    Ok(home_dir()?.join("Library/Logs/opensui"))
}

fn ensure_systemd_operable() -> Result<()> {
    let environment = detect_environment();
    if environment.is_container {
        bail!("systemd is unavailable inside this container; run `opensui serve` directly");
    }
    if !environment.has_systemd || !binary_available("systemctl") {
        bail!("systemd was not detected on this host; run `opensui serve` directly");
    }
    Ok(())
}

async fn systemctl(system: bool, args: &[&str]) -> Result<Output> {
    let mut full_args = Vec::new();
    if !system {
        full_args.push("--user");
    }
    full_args.extend_from_slice(args);
    run_command("systemctl", &full_args).await
}

async fn systemctl_checked(system: bool, args: &[&str], action: &str) -> Result<()> {
    let output = systemctl(system, args).await?;
    if output.status.success() {
        Ok(())
    } else {
        bail!("{action} failed: {}", command_output_text(&output))
    }
}

async fn systemctl_journal(system: bool, args: &[&str]) -> Result<Output> {
    let mut full_args = Vec::new();
    if !system {
        full_args.push("--user");
    }
    full_args.extend_from_slice(args);
    run_command("journalctl", &full_args).await
}

async fn run_checked(program: &str, args: &[&str], action: &str) -> Result<()> {
    let output = run_command(program, args).await?;
    if output.status.success() {
        Ok(())
    } else {
        bail!("{action} failed: {}", command_output_text(&output))
    }
}

async fn run_command(program: &str, args: &[&str]) -> Result<Output> {
    let future = tokio::process::Command::new(program).args(args).output();
    tokio::time::timeout(Duration::from_secs(10), future)
        .await
        .with_context(|| format!("timed out running {program}"))?
        .with_context(|| format!("run {program}"))
}

fn command_output_text(output: &Output) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    match (stdout.is_empty(), stderr.is_empty()) {
        (false, false) => format!("{stdout}\n{stderr}"),
        (false, true) => stdout,
        (true, false) => stderr,
        (true, true) => format!("command exited with {}", output.status),
    }
}

fn absolutize_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    }
}

fn home_dir() -> Result<PathBuf> {
    if let Ok(home) = std::env::var("HOME") {
        if !home.trim().is_empty() {
            return Ok(PathBuf::from(home));
        }
    }
    if let Ok(home) = std::env::var("USERPROFILE") {
        if !home.trim().is_empty() {
            return Ok(PathBuf::from(home));
        }
    }
    Err(anyhow!("could not determine user home directory"))
}

fn unsupported_service_message() -> String {
    "background services are not supported on this operating system; run `opensui serve` directly"
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> ServiceInstallConfig {
        ServiceInstallConfig {
            executable_path: PathBuf::from("/opt/opensui/bin/opensui"),
            data_dir: PathBuf::from("/home/alice/.opensui"),
            bind: "127.0.0.1:4310".parse().unwrap(),
            allow_remote: false,
            tailscale_off: false,
            relay_url: Some("wss://relay.example.com/opensui".to_string()),
            system: false,
            allowed_hosts: vec![],
            service_user: None,
            service_group: None,
            system_data_dir_default: false,
        }
    }

    #[test]
    fn systemd_unit_is_hardened_and_quotes_arguments() {
        let mut cfg = config();
        cfg.data_dir = PathBuf::from("/home/alice/.opensui 100%");
        let unit = render_systemd_unit(&cfg).unwrap();
        assert!(unit.contains("ExecStart=\"/opt/opensui/bin/opensui\""));
        assert!(unit.contains("\"/home/alice/.opensui 100%%\""));
        assert!(unit.contains("\"wss://relay.example.com/opensui\""));
        assert!(unit.contains("NoNewPrivileges=yes"));
        assert!(unit.contains("PrivateTmp=yes"));
        assert!(unit.contains("UMask=0077"));
        assert!(!unit.contains("--tailscale"));
        cfg.tailscale_off = true;
        let off_unit = render_systemd_unit(&cfg).unwrap();
        assert!(off_unit.contains("\"--tailscale\" \"off\""), "{off_unit}");
        assert!(unit.contains("Restart=on-failure"));
        assert!(unit.contains("RestartSec=3"));
        assert!(unit.contains("WantedBy=default.target"));
    }

    #[test]
    fn launchd_plist_is_xml_escaped_and_persistent() {
        let cfg = config();
        let plist =
            render_launchd_plist(&cfg, Path::new("/Users/alice/Library/Logs/opensui")).unwrap();
        assert!(plist.contains("<string>dev.opensui.daemon</string>"));
        assert!(plist.contains("<key>KeepAlive</key>"));
        assert!(plist.contains("<key>RunAtLoad</key>"));
        assert!(
            plist.contains("<string>/Users/alice/Library/Logs/opensui/opensui.stdout.log</string>")
        );
        assert!(plist.contains("<string>wss://relay.example.com/opensui</string>"));
        assert!(!plist.contains("<string>--tailscale</string>"));
        let mut off_cfg = config();
        off_cfg.tailscale_off = true;
        let off_plist =
            render_launchd_plist(&off_cfg, Path::new("/Users/alice/Library/Logs/opensui")).unwrap();
        assert!(
            off_plist.contains(
                "<string>--tailscale</string>
        <string>off</string>"
            ),
            "{off_plist}"
        );
    }

    #[test]
    fn xml_escaping_handles_markup_characters() {
        assert_eq!(
            xml_escape("<tag attr=\"x\">&'</tag>"),
            "&lt;tag attr=&quot;x&quot;&gt;&amp;&apos;&lt;/tag&gt;"
        );
    }

    #[test]
    fn control_character_and_quote_injection_are_rejected() {
        let mut cfg = config();
        cfg.relay_url = Some("wss://relay.example.com/\nmalicious".to_string());
        assert!(render_systemd_unit(&cfg).is_err());
        cfg.relay_url = Some("wss://relay.example.com/\"malicious".to_string());
        assert!(render_systemd_unit(&cfg).is_err());
        cfg.relay_url = Some("https://relay.example.com".to_string());
        assert!(render_systemd_unit(&cfg).is_err());
        cfg = config();
        cfg.data_dir = PathBuf::from("/home/alice/.opensui\nevil");
        assert!(render_launchd_plist(&cfg, Path::new("/tmp/logs")).is_err());
    }

    #[test]
    fn non_loopback_bind_requires_allow_remote() {
        let mut cfg = config();
        cfg.bind = "0.0.0.0:4310".parse().unwrap();
        let err = render_systemd_unit(&cfg).unwrap_err().to_string();
        assert!(err.contains("--allow-remote"));
        cfg.allow_remote = true;
        assert!(render_systemd_unit(&cfg).is_ok());
    }

    #[test]
    fn system_unit_uses_unprivileged_account_state_directory_and_allowed_hosts() {
        let mut cfg = config();
        cfg.system = true;
        cfg.system_data_dir_default = true;
        cfg.data_dir = PathBuf::from("/var/lib/opensui");
        cfg.allowed_hosts = vec![
            "my-vps.ts.net".to_string(),
            "my-vps.ts.net:4310".to_string(),
        ];
        let unit = render_systemd_unit(&cfg).unwrap();
        assert!(unit.contains("User=opensui"));
        assert!(unit.contains("Group=opensui"));
        assert!(unit.contains("StateDirectory=opensui"));
        assert!(unit.contains("StateDirectoryMode=0700"));
        assert!(unit.contains("Environment=OPENSUI_DATA_DIR=/var/lib/opensui"));
        assert!(unit.contains("\"/var/lib/opensui\""));
        assert!(unit.contains("\"--allowed-host\" \"my-vps.ts.net\""));
        assert!(unit.contains("\"--allowed-host\" \"my-vps.ts.net:4310\""));
        assert!(unit.contains("WantedBy=multi-user.target"));
    }

    #[test]
    fn system_unit_rejects_root_and_invalid_service_accounts() {
        for account in ["root", "0", "", "Root", "opensui user", "-opensui"] {
            let mut cfg = config();
            cfg.system = true;
            cfg.service_user = Some(account.to_string());
            assert!(
                render_systemd_unit(&cfg).is_err(),
                "system service accepted invalid account {account:?}"
            );
        }

        let mut cfg = config();
        cfg.system = true;
        cfg.service_user = Some("opensui-ops".to_string());
        let unit = render_systemd_unit(&cfg).unwrap();
        assert!(unit.contains("User=opensui-ops"));
        assert!(unit.contains("Group=opensui-ops"));

        let mut cfg = config();
        cfg.service_user = Some("opensui".to_string());
        let err = render_systemd_unit(&cfg).unwrap_err().to_string();
        assert!(err.contains("require --system"));
    }

    #[test]
    fn invalid_allowed_hosts_fail_closed_and_valid_hosts_are_xml_arguments() {
        let mut cfg = config();
        cfg.allowed_hosts = vec!["https://evil.example".to_string()];
        assert!(render_systemd_unit(&cfg).is_err());

        let mut cfg = config();
        cfg.allowed_hosts = vec!["my-vps.ts.net".to_string()];
        let plist =
            render_launchd_plist(&cfg, Path::new("/Users/alice/Library/Logs/opensui")).unwrap();
        assert!(plist.contains("<string>--allowed-host</string>"));
        assert!(plist.contains("<string>my-vps.ts.net</string>"));
    }
}
