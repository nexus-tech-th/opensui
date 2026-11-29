use opensui_protocol::{
    ApplicationStdioAvailability, ApplicationStdioAvailabilityStatus, ApplicationStdioProvisioning,
};
use opensui_sandbox::backend::probe_binary_on_path;

pub const MCP_STDIO_INSTALL_ROOT: &str = "/usr/local/lib/opensui/mcp";
pub const MCP_STDIO_MIN_NODE_VERSION: &str = "22.0.0";
pub const MCP_STDIO_PROVISION_COMMAND: &str = "sudo sh scripts/provision-mcp-stdio.sh";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProvisionedStdioMcp {
    pub slug: &'static str,
    pub npm_package: &'static str,
    pub npm_version: &'static str,
    pub npm_bin_name: &'static str,
    pub npm_bin_path: &'static str,
}

pub const PROVISIONED_STDIO_MCPS: &[ProvisionedStdioMcp] = &[
    ProvisionedStdioMcp {
        slug: "playwright",
        npm_package: "@playwright/mcp",
        npm_version: "0.0.86",
        npm_bin_name: "playwright-mcp",
        npm_bin_path: "cli.js",
    },
    ProvisionedStdioMcp {
        slug: "postgresql",
        npm_package: "@microsoft/postgres-mcp",
        npm_version: "0.3.1",
        npm_bin_name: "postgres-mcp",
        npm_bin_path: "bin/postgres-mcp.js",
    },
    ProvisionedStdioMcp {
        slug: "discord",
        npm_package: "@pasympa/discord-mcp",
        npm_version: "2.6.2",
        npm_bin_name: "discord-mcp",
        npm_bin_path: "dist/index.js",
    },
    ProvisionedStdioMcp {
        slug: "brave-search",
        npm_package: "@brave/brave-search-mcp-server",
        npm_version: "2.2.0",
        npm_bin_name: "brave-search-mcp-server",
        npm_bin_path: "dist/index.js",
    },
];

impl ProvisionedStdioMcp {
    pub fn install_dir(&self) -> String {
        format!(
            "{MCP_STDIO_INSTALL_ROOT}/{}/{}",
            self.slug, self.npm_version
        )
    }

    pub fn executable_path(&self) -> String {
        format!(
            "{}/node_modules/{}/{}",
            self.install_dir(),
            self.npm_package,
            self.npm_bin_path
        )
    }

    pub fn package_spec(&self) -> String {
        format!("{}@{}", self.npm_package, self.npm_version)
    }

    pub fn provisioning(&self) -> ApplicationStdioProvisioning {
        ApplicationStdioProvisioning {
            npm_package: self.npm_package.into(),
            npm_version: self.npm_version.into(),
            npm_bin_name: self.npm_bin_name.into(),
            npm_bin_path: self.npm_bin_path.into(),
            install_root: MCP_STDIO_INSTALL_ROOT.into(),
            install_dir: self.install_dir(),
            executable_path: self.executable_path(),
            minimum_node_version: MCP_STDIO_MIN_NODE_VERSION.into(),
            provision_command: format!("{MCP_STDIO_PROVISION_COMMAND} --app {}", self.slug),
        }
    }
}

pub fn provisioned_stdio_spec(slug: &str) -> Option<&'static ProvisionedStdioMcp> {
    PROVISIONED_STDIO_MCPS.iter().find(|spec| spec.slug == slug)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedProvisionedStdio {
    pub command: String,
    pub args: Vec<String>,
    pub package_spec: String,
}

/// Map the exact pinned canonical `npx -y package@version` form to the same
/// package's pre-provisioned executable. Arguments after the package spec are
/// package arguments and are preserved exactly. This intentionally does not
/// mutate durable wiring: credential-binding hashes remain tied to operator input.
pub fn resolve_canonical_npx(command: &str, args: &[String]) -> Option<ResolvedProvisionedStdio> {
    if command != "npx" || args.len() < 2 || args[0] != "-y" {
        return None;
    }
    for spec in PROVISIONED_STDIO_MCPS {
        if args[1] == spec.package_spec() {
            return Some(ResolvedProvisionedStdio {
                command: spec.executable_path(),
                args: args[2..].to_vec(),
                package_spec: spec.package_spec(),
            });
        }
    }
    None
}

fn executable_file(path: &str) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .map(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        std::path::Path::new(path).is_file()
    }
}

fn parse_semver(version: &str) -> Option<(u64, u64, u64)> {
    let version = version.strip_prefix('v').unwrap_or(version);
    let mut parts = version.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch_text = parts.next()?;
    let patch_end = patch_text
        .find(|ch: char| !ch.is_ascii_digit())
        .unwrap_or(patch_text.len());
    let patch = patch_text[..patch_end].parse().ok()?;
    Some((major, minor, patch))
}

fn version_at_least(actual: &str, minimum: &str) -> bool {
    match (parse_semver(actual), parse_semver(minimum)) {
        (Some(actual), Some(minimum)) => actual >= minimum,
        _ => false,
    }
}

#[derive(Clone)]
pub struct HostProbe {
    node_version: Option<String>,
    node_meets_minimum: bool,
    bubblewrap_available: bool,
    prlimit_available: bool,
    user_namespaces_available: bool,
    missing: Vec<String>,
}

pub async fn probe_stdio_host() -> HostProbe {
    if !cfg!(target_os = "linux") {
        return HostProbe {
            node_version: None,
            node_meets_minimum: false,
            bubblewrap_available: false,
            prlimit_available: false,
            user_namespaces_available: false,
            missing: vec!["Linux daemon host".into()],
        };
    }
    let fixed_path = std::ffi::OsStr::new("/usr/local/bin:/usr/bin:/bin");
    let node = probe_binary_on_path("node", "node", &["--version"], Some(fixed_path)).await;
    let node_version = node.version.filter(|_| node.available);
    let node_meets_minimum = node_version
        .as_deref()
        .is_some_and(|version| version_at_least(version, MCP_STDIO_MIN_NODE_VERSION));
    let bubblewrap = probe_binary_on_path("bwrap", "bwrap", &["--version"], Some(fixed_path)).await;
    let prlimit =
        probe_binary_on_path("prlimit", "prlimit", &["--version"], Some(fixed_path)).await;
    let mut user_namespaces_available = false;
    if bubblewrap.available {
        if let Some(bwrap_path) = bubblewrap.path.clone() {
            user_namespaces_available = tokio::time::timeout(
                std::time::Duration::from_secs(3),
                tokio::process::Command::new(bwrap_path)
                    .args([
                        "--unshare-user",
                        "--die-with-parent",
                        "--new-session",
                        "--ro-bind",
                        "/",
                        "/",
                        "/bin/true",
                    ])
                    .output(),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .is_some_and(|output| output.status.success());
        }
    }
    let mut missing = Vec::new();
    if node_version.is_none() {
        missing.push(format!(
            "Node.js {MCP_STDIO_MIN_NODE_VERSION}+ in the fixed system path"
        ));
    } else if !node_meets_minimum {
        missing.push(format!("Node.js {MCP_STDIO_MIN_NODE_VERSION}+ (daemon host has an older or unparseable version)"));
    }
    if !bubblewrap.available {
        missing.push("Bubblewrap (bwrap)".into());
    }
    if !prlimit.available {
        missing.push("prlimit".into());
    }
    if bubblewrap.available && !user_namespaces_available {
        missing.push("Linux user namespaces usable by Bubblewrap".into());
    }
    HostProbe {
        node_version,
        node_meets_minimum,
        bubblewrap_available: bubblewrap.available,
        prlimit_available: prlimit.available,
        user_namespaces_available,
        missing,
    }
}

pub async fn stdio_availability(spec: &ProvisionedStdioMcp) -> ApplicationStdioAvailability {
    let host = probe_stdio_host().await;
    stdio_availability_with_host(spec, &host)
}

pub fn stdio_availability_with_host(
    spec: &ProvisionedStdioMcp,
    host: &HostProbe,
) -> ApplicationStdioAvailability {
    let executable_present = executable_file(&spec.executable_path());
    let (status, detail) = if !cfg!(target_os = "linux") {
        (
            ApplicationStdioAvailabilityStatus::UnsupportedPlatform,
            "Local stdio MCP apps run only on a Linux OpenSUI daemon host; run provisioning and probes there, not on this client device.".to_string(),
        )
    } else if !executable_present {
        (
            ApplicationStdioAvailabilityStatus::MissingProvisioning,
            format!(
                "Provisioned executable is missing on the daemon host. Run `{}` from an OpenSUI source checkout; probes never run npx or download packages.",
                spec.provisioning().provision_command
            ),
        )
    } else if !host.missing.is_empty() {
        (
            ApplicationStdioAvailabilityStatus::MissingRuntime,
            format!(
                "Daemon host is missing: {}. Install the requirement, then run `{}` and Save & Test Connection.",
                host.missing.join(", "),
                spec.provisioning().provision_command
            ),
        )
    } else {
        (
            ApplicationStdioAvailabilityStatus::Available,
            "Provisioned executable, Node.js, Bubblewrap, prlimit, and user namespaces are available on the daemon host.".to_string(),
        )
    };
    ApplicationStdioAvailability {
        status,
        executable_present,
        node_version: host.node_version.clone(),
        node_meets_minimum: host.node_meets_minimum,
        bubblewrap_available: host.bubblewrap_available,
        prlimit_available: host.prlimit_available,
        user_namespaces_available: host.user_namespaces_available,
        detail,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn executable_paths_match_the_npm_package_bin_layout() {
        let expected = [
            ("playwright", "/usr/local/lib/opensui/mcp/playwright/0.0.86/node_modules/@playwright/mcp/cli.js"),
            ("postgresql", "/usr/local/lib/opensui/mcp/postgresql/0.3.1/node_modules/@microsoft/postgres-mcp/bin/postgres-mcp.js"),
            ("discord", "/usr/local/lib/opensui/mcp/discord/2.6.2/node_modules/@pasympa/discord-mcp/dist/index.js"),
            ("brave-search", "/usr/local/lib/opensui/mcp/brave-search/2.2.0/node_modules/@brave/brave-search-mcp-server/dist/index.js"),
        ];
        for (slug, path) in expected {
            assert_eq!(
                provisioned_stdio_spec(slug).unwrap().executable_path(),
                path
            );
        }
    }

    #[test]
    fn canonical_npx_mapping_preserves_only_package_arguments() {
        let args = vec![
            "-y".to_string(),
            "@brave/brave-search-mcp-server@2.2.0".to_string(),
            "--transport".to_string(),
            "stdio".to_string(),
        ];
        let resolved = resolve_canonical_npx("npx", &args).unwrap();
        assert_eq!(
            resolved.command,
            provisioned_stdio_spec("brave-search")
                .unwrap()
                .executable_path()
        );
        assert_eq!(resolved.args, ["--transport", "stdio"]);
        assert!(resolve_canonical_npx(
            "npx",
            &["-y".into(), "@brave/brave-search-mcp-server@2.1.0".into()]
        )
        .is_none());
        assert!(resolve_canonical_npx("/usr/bin/npx", &args).is_none());
    }

    #[test]
    fn manifest_values_match_committed_provisioning_manifest() {
        let manifest: serde_json::Value =
            serde_json::from_str(include_str!("../../../packaging/mcp-stdio/apps.json")).unwrap();
        assert_eq!(manifest["installRoot"], MCP_STDIO_INSTALL_ROOT);
        assert_eq!(manifest["minimumNodeVersion"], MCP_STDIO_MIN_NODE_VERSION);
        for spec in PROVISIONED_STDIO_MCPS {
            let item = manifest["applications"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["slug"] == spec.slug)
                .unwrap();
            assert_eq!(item["npmPackage"], spec.npm_package);
            assert_eq!(item["version"], spec.npm_version);
            assert_eq!(item["binName"], spec.npm_bin_name);
            assert_eq!(item["binPath"], spec.npm_bin_path);
        }
    }
}
