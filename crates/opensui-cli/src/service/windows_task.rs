//! The task action is a direct Exec of this installation, scoped to one Windows SID.
//! Keep rendering independent of COM so the security boundary is tested on every OS.
use super::{
    service_command_args, validate_service_install_config, xml_escape, ServiceInstallConfig,
};
use anyhow::{bail, ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::path::Path;
use uuid::Uuid;

mod definition;
#[cfg(windows)]
pub(super) mod native;

struct Task {
    name: String,
    sid: String,
    exe: String,
}

impl Task {
    fn new(sid: String, executable: &Path) -> Result<Self> {
        ensure!(
            sid.starts_with("S-1-")
                && sid[4..].split('-').all(|part| part.parse::<u64>().is_ok())
                && !matches!(sid.as_str(), "S-1-5-18" | "S-1-5-19" | "S-1-5-20"),
            "the Windows logon task requires a user account"
        );
        let exe = local_path(executable)?;
        ensure!(
            exe.to_ascii_lowercase().ends_with(".exe"),
            "Windows logon task command must be an .exe file"
        );
        let id = format!(
            "{:x}",
            Sha256::digest(format!("{sid}\0{}", exe.to_lowercase()))
        );
        Ok(Self {
            name: format!("OpenSUI Logon {}", &id[..32]),
            sid,
            exe,
        })
    }

    // The source identifies the precise command OpenSUI registered. Identity and
    // the actual action are checked separately, never trust a name/marker alone.
    fn source(&self, arguments: &str) -> String {
        let digest = Sha256::digest(format!(
            "{}\0{}\0{arguments}",
            self.sid,
            self.exe.to_lowercase()
        ));
        format!("dev.opensui.logon.v1/{digest:x}")
    }

    fn arguments(&self, config: &ServiceInstallConfig) -> Result<String> {
        validate_service_install_config(config)?;
        ensure!(
            !config.system && !config.system_data_dir_default,
            "Windows supports only a per-user logon task. Omit --system"
        );
        ensure!(
            self.exe == local_path(&config.executable_path)?,
            "unexpected task executable"
        );
        ensure!(
            config.bind.port() != 0,
            "Windows logon tasks need a fixed, non-zero --bind port"
        );
        if let Some(url) = &config.relay_url {
            let parsed = reqwest::Url::parse(url)?;
            ensure!(
                parsed.username().is_empty()
                    && parsed.password().is_none()
                    && parsed.query().is_none()
                    && parsed.fragment().is_none()
                    && !url.contains('\\'),
                "task relay URL must not include credentials, query, fragment or backslashes"
            );
        }

        // Task Scheduler expands environment strings and $(ArgN) even without a
        // shell. Forbid both, along with quotes and controls. No argument ends
        // in a backslash after path normalization, so quotes cannot be escaped.
        let mut args = service_command_args(config)?;
        args[2] = local_path(&config.data_dir)?;
        args.push("--windows-logon-task".into());
        if !config.tailscale_off {
            args.extend(["--tailscale".into(), "auto".into()]);
        }
        let mut quoted = Vec::new();
        for arg in &args[1..] {
            ensure!(
                !unsafe_text(arg) && !arg.ends_with('\\'),
                "unsafe Windows task argument"
            );
            quoted.push(format!("\"{arg}\""));
        }
        let arguments = quoted.join(" ");
        ensure!(
            self.exe.encode_utf16().count() + arguments.encode_utf16().count() + 4 <= 32767,
            "Windows task command exceeds the command-line limit"
        );
        Ok(arguments)
    }

    fn xml(&self, arguments: &str) -> String {
        self.render_xml(arguments, None)
    }

    // Only a real create gets a unique registration marker and starts disabled.
    // The deterministic preview describes the enabled task, including its stable Source.
    fn render_xml(&self, arguments: &str, attempt: Option<Uuid>) -> String {
        let Self { name, sid, exe } = self;
        let source = self.source(arguments);
        let exe = xml_escape(exe);
        let arguments = xml_escape(arguments);
        let (marker, disabled) = match attempt {
            Some(id) => (
                format!("\n    <Documentation>{id}</Documentation>"),
                "\n    <Enabled>false</Enabled>",
            ),
            None => (String::new(), ""),
        };
        format!(
            r#"<Task version="1.3" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <URI>\{name}</URI>
    <Source>{source}</Source>
    <Description>OpenSUI per-user daemon at sign-in</Description>{marker}
  </RegistrationInfo>
  <Triggers><LogonTrigger>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <UserId>{sid}</UserId>
  </LogonTrigger></Triggers>
  <Principals><Principal id="User">
    <UserId>{sid}</UserId>
    <LogonType>InteractiveToken</LogonType>
    <RunLevel>LeastPrivilege</RunLevel>
  </Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>{disabled}
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
  </Settings>
  <Actions Context="User"><Exec>
    <Command>{exe}</Command>
    <Arguments>{arguments}</Arguments>
  </Exec></Actions>
</Task>"#
        )
    }
}

fn unsafe_text(text: &str) -> bool {
    text.contains(['"', '%', '\u{fffe}', '\u{ffff}'])
        || text.contains("$(")
        || text.chars().any(char::is_control)
}

pub(crate) fn local_path(path: &Path) -> Result<String> {
    let raw = path.to_str().context("Windows task path must be Unicode")?;
    // Rust can return the verbatim drive prefix for an ordinary local path.
    let raw = raw.strip_prefix(r"\\?\").unwrap_or(raw);
    let normalized = raw.replace('/', "\\");
    let value = normalized.trim_end_matches('\\');
    ensure!(
        value.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            && value.get(1..3) == Some(":\\")
            && value.encode_utf16().count() < 260
            && !unsafe_text(value),
        "Windows tasks require an absolute local drive path under 260 characters without expansions"
    );
    for part in value[3..].split('\\') {
        let device = part
            .split('.')
            .next()
            .unwrap_or("")
            .trim_end()
            .to_ascii_uppercase();
        if part.is_empty()
            || part.ends_with(['.', ' '])
            || part.contains([':', '*', '?', '<', '>', '|'])
            || matches!(
                device.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            )
            || device
                .strip_prefix("COM")
                .or_else(|| device.strip_prefix("LPT"))
                .is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
        {
            bail!("unsafe or ambiguous Windows task path component");
        }
    }
    Ok(value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const SID: &str = "S-1-5-21-111-222-333-1001";

    fn config() -> ServiceInstallConfig {
        ServiceInstallConfig {
            executable_path: PathBuf::from(r"C:\Tools & 水\opensui.exe"),
            data_dir: PathBuf::from(r"C:\Users\Alice\Data & Files\"),
            bind: "127.0.0.1:4310".parse().unwrap(),
            allow_remote: false,
            tailscale_off: true,
            relay_url: Some("wss://relay.example.org/path".to_owned()),
            system: false,
            allowed_hosts: vec!["host.example:4310".to_owned()],
            service_user: None,
            service_group: None,
            system_data_dir_default: false,
        }
    }

    fn render(cfg: &ServiceInstallConfig) -> Result<String> {
        let task = Task::new(SID.into(), &cfg.executable_path)?;
        Ok(task.xml(&task.arguments(cfg)?))
    }

    #[test]
    fn renders_one_direct_user_scoped_exec_with_literal_arguments() {
        let mut cfg = config();
        let xml = render(&cfg).unwrap();
        assert_eq!(xml.matches(&format!("<UserId>{SID}</UserId>")).count(), 2);
        assert_eq!(xml.matches("<Exec>").count(), 1);
        assert!(xml.contains(r"<Command>C:\Tools &amp; 水\opensui.exe</Command>"));
        assert!(xml.contains(
            r"&quot;--data-dir&quot; &quot;C:\Users\Alice\Data &amp; Files&quot; &quot;serve&quot;"
        ));
        for required in [
            "<LogonType>InteractiveToken</LogonType>",
            "<RunLevel>LeastPrivilege</RunLevel>",
            "<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>",
            "<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>",
            "&quot;--bind&quot; &quot;127.0.0.1:4310&quot;",
            "&quot;--tailscale&quot; &quot;off&quot;",
            "&quot;--allowed-host&quot; &quot;host.example:4310&quot;",
            "&quot;--relay-url&quot; &quot;wss://relay.example.org/path&quot;",
            "&quot;--windows-logon-task&quot;",
        ] {
            assert!(xml.contains(required), "{required}");
        }
        for forbidden in [
            "--allow-remote",
            "cmd.exe",
            "powershell",
            "Password",
            "daemon.token",
            "BootTrigger",
        ] {
            assert!(!xml.contains(forbidden), "{forbidden}");
        }
        cfg.allow_remote = true;
        cfg.bind = "[::]:4310".parse().unwrap();
        cfg.tailscale_off = false;
        let xml = render(&cfg).unwrap();
        assert!(xml.contains("&quot;--allow-remote&quot;"));
        assert!(xml.contains("&quot;--tailscale&quot; &quot;auto&quot;"));
    }

    #[test]
    fn registered_definition_accepts_equivalent_scheduler_defaults() {
        let xml = render(&config()).unwrap();
        definition::verify(&xml).unwrap();
        let normalized = xml
            .replace("<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>", "")
            .replace("<Settings>", "<Settings><Enabled>true</Enabled><RunOnlyIfIdle>false</RunOnlyIfIdle><IdleSettings/><AllowStartOnDemand>1</AllowStartOnDemand>")
            .replace("<LogonTrigger>", "<LogonTrigger><Enabled>1</Enabled>")
            .replace("</LogonTrigger>", "<Delay>PT0M</Delay></LogonTrigger>")
            .replace("PT0S", "PT0H0M0S");
        definition::verify(&normalized).unwrap();
    }

    #[test]
    fn staged_registration_binds_one_attempt_without_weakening_normal_verification() {
        let cfg = config();
        let task = Task::new(SID.into(), &cfg.executable_path).unwrap();
        let args = task.arguments(&cfg).unwrap();
        let id = Uuid::from_u128(1);
        let staged = task.render_xml(&args, Some(id));
        let preview = task.xml(&args);
        assert!(!preview.contains("Documentation") && !preview.contains("<Enabled>"));
        assert!(definition::verify(&staged).is_err());
        assert!(definition::registration_body(&preview, id, true).is_err());
        assert!(definition::registration_body(&staged, Uuid::from_u128(2), false).is_err());
        assert!(definition::registration_body(&staged, id, true).is_err());
        let body = definition::registration_body(&staged, id, false).unwrap();
        definition::verify(&body).unwrap();
        for value in ["1", "true"] {
            let enabled = staged.replace("<Enabled>false", &format!("<Enabled>{value}"));
            assert!(definition::registration_body(&enabled, id, true).unwrap() == body);
            assert!(definition::registration_body(&enabled, id, false).is_err());
            definition::verify(&enabled).unwrap();
        }
        assert!(definition::registration_body(&body, id, true).unwrap() == body);
        assert!(definition::registration_body(&body, id, false).is_err());

        // A policy mismatch is still a failed install. A later edit, even one
        // keeping the random marker, must no longer match the original snapshot.
        let different = staged.replace("IgnoreNew", "Parallel");
        let rejected = definition::registration_body(&different, id, false).unwrap();
        assert!(definition::verify(&rejected).is_err());
        assert!(rejected != body);
        for (before, after) in [
            ("<Settings>", "<Settings><Enabled>false</Enabled>"),
            ("<Enabled>false", "<Enabled>false<nested/>"),
            ("<Enabled>false", "<Enabled>unknown"),
            (
                "<Documentation>",
                "<Documentation>canary</Documentation><Documentation>",
            ),
            ("<Documentation>", "<Documentation>canary"),
            ("<Principals>", r#"<Principals><Principal id="Other"/>"#),
            ("<Triggers>", "<Triggers><BootTrigger/>"),
        ] {
            let edited = staged.replace(before, after);
            let Err(error) = definition::registration_body(&edited, id, false) else {
                panic!("invalid registration accepted");
            };
            assert!(!format!("{error:#}").contains("canary"));
        }
    }

    #[test]
    fn scheduler_engine_selection_preserves_logon_policy() {
        let xml = render(&config()).unwrap();
        let registered = |engine: &str| {
            xml.replace(
                "<Settings>",
                &format!(
                    "<Settings><UseUnifiedSchedulingEngine>{engine}</UseUnifiedSchedulingEngine>"
                ),
            )
        };
        for value in ["true", "1", "false", "0"] {
            definition::verify(&registered(value)).unwrap();
        }
        for invalid in ["", "2", "True", "false<nested/>", "not-a-boolean"] {
            assert!(definition::verify(&registered(invalid)).is_err());
        }
        let unified = registered("true");
        for extra in [
            "<UseUnifiedSchedulingEngine>false</UseUnifiedSchedulingEngine>",
            "<StartWhenAvailable>true</StartWhenAvailable>",
            "<DisallowStartOnRemoteAppSession>1</DisallowStartOnRemoteAppSession>",
            "<MaintenanceSettings/>",
            "<UnknownSetting>false</UnknownSetting>",
        ] {
            let modified = unified.replace("<Settings>", &format!("<Settings>{extra}"));
            assert!(definition::verify(&modified).is_err(), "{extra}");
        }
    }

    #[test]
    fn settings_diagnostics_only_identify_known_fields() {
        let xml = render(&config()).unwrap();
        for (field, expected) in [
            (
                "<UseUnifiedSchedulingEngine>canary</UseUnifiedSchedulingEngine>",
                "unexpected logon task setting (UseUnifiedSchedulingEngine)",
            ),
            (
                r#"<Enabled xmlns="urn:canary">true</Enabled>"#,
                "unexpected logon task setting (Enabled)",
            ),
            ("<canary>false</canary>", "unrecognized logon task setting"),
        ] {
            let modified = xml.replace("<Settings>", &format!("<Settings>{field}"));
            let error = definition::verify(&modified).unwrap_err();
            assert_eq!(format!("{error:#}"), expected);
        }
    }

    #[test]
    fn registered_definition_rejects_single_field_edits_with_the_same_source() {
        let xml = render(&config()).unwrap();
        for (from, to) in [
            (r#"id="User""#, r#"id="Other""#),
            (r#"Context="User""#, r#"Context="Other""#),
            ("</Principals>", r#"<Principal id="Other"/></Principals>"#),
            ("</Triggers>", "<BootTrigger/></Triggers>"),
            ("<LogonTrigger>", "<LogonTrigger><Enabled>false</Enabled>"),
            ("<LogonTrigger>", "<LogonTrigger><StartBoundary>2050-01-01T00:00:00</StartBoundary>"),
            ("<LogonTrigger>", "<LogonTrigger><EndBoundary>2050-01-01T00:00:00</EndBoundary>"),
            ("<LogonTrigger>", "<LogonTrigger><Repetition><Interval>PT1M</Interval></Repetition>"),
            ("</LogonTrigger>", "<Delay>PT1M</Delay></LogonTrigger>"),
            ("PT0S", "PT1H"),
            ("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>", ""),
            ("IgnoreNew", "Parallel"),
            ("<DisallowStartIfOnBatteries>false", "<DisallowStartIfOnBatteries>true"),
            ("<StopIfGoingOnBatteries>false", "<StopIfGoingOnBatteries>true"),
            ("<Settings>", "<Settings><RunOnlyIfIdle>true</RunOnlyIfIdle>"),
            ("<Settings>", "<Settings><RunOnlyIfNetworkAvailable>true</RunOnlyIfNetworkAvailable>"),
            ("<Settings>", "<Settings><Enabled>false</Enabled>"),
            ("<Settings>", "<Settings><AllowStartOnDemand>false</AllowStartOnDemand>"),
            ("<Settings>", "<Settings><WakeToRun>true</WakeToRun>"),
            ("<Settings>", "<Settings><RestartOnFailure><Interval>PT1M</Interval><Count>1</Count></RestartOnFailure>"),
        ] {
            let edited = xml.replacen(from, to, 1);
            assert!(definition::verify(&edited).is_err(), "{to}");
            let unified = edited.replace(
                "<Settings>",
                "<Settings><UseUnifiedSchedulingEngine>true</UseUnifiedSchedulingEngine>",
            );
            assert!(definition::verify(&unified).is_err(), "{to}");
        }
        let (trigger, settings) = xml.split_once("<Settings>").unwrap();
        for limit in ["", "<ExecutionTimeLimit>PT1H</ExecutionTimeLimit>"] {
            let edited = settings.replace("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>", limit);
            assert!(definition::verify(&format!("{trigger}<Settings>{edited}")).is_err());
        }
    }

    #[test]
    fn rejects_expansion_devices_ambiguous_paths_and_non_executables() {
        for bad in [
            r"relative\opensui.exe",
            r"C:relative",
            r"\rooted",
            r"\\host\share\data",
            r"\\.\pipe\socket",
            r"\\?\UNC\host\share",
            r"C:\folder\..\data",
            r"C:\a\nul.txt",
            r"C:\lpt1",
            r"C:\COM²",
            r"C:\bad.\name",
            r"C:\bad ",
            r"C:\x:stream",
            r"C:\%TEMP%\oops",
            r"C:\$(Arg0)\oops",
            "C:\\bad\nname",
            r#"C:\data" --allow-remote "#,
            r"C:\",
            "",
            r"C:\file*",
        ] {
            assert!(local_path(Path::new(bad)).is_err(), "{bad}");
        }
        assert_eq!(
            local_path(Path::new(r"\\?\C:\a b\dir")).unwrap(),
            r"C:\a b\dir"
        );
        let mut cfg = config();
        cfg.executable_path = PathBuf::from(r"C:\tools\opensui.cmd");
        assert!(render(&cfg).is_err());
        cfg.executable_path = PathBuf::from(format!("C:\\{}\\opensui.exe", "a".repeat(251)));
        assert!(render(&cfg).is_err());
    }

    #[test]
    fn rejects_ambiguous_exposure_options_accounts_and_relay_secrets() {
        let mut cfg = config();
        cfg.bind = "0.0.0.0:4310".parse().unwrap();
        assert!(render(&cfg).is_err());
        cfg = config();
        cfg.bind = "127.0.0.1:0".parse().unwrap();
        assert!(render(&cfg).is_err());
        cfg = config();
        cfg.system = true;
        assert!(render(&cfg).is_err());
        cfg = config();
        cfg.service_user = Some("admin".to_string());
        assert!(render(&cfg).is_err());
        cfg = config();
        cfg.allowed_hosts = vec!["*.invalid".to_string()];
        assert!(render(&cfg).is_err());
        cfg = config();
        for url in [
            "http://relay",
            "wss://relay/?key=canary",
            "wss://relay/#canary",
            "wss://alice:canary@relay/",
            "wss://relay/$(Arg1)",
            "wss://relay/%VAR%",
            "wss://relay/a\\",
            "wss://relay/\r\n<Exec>",
        ] {
            cfg.relay_url = Some(url.into());
            let err = render(&cfg).unwrap_err().to_string();
            assert!(!err.contains("canary"));
        }
    }

    #[test]
    fn stable_scope_and_action_marker_distinguish_other_users_installs_and_edits() {
        let cfg = config();
        let task = Task::new(SID.into(), &cfg.executable_path).unwrap();
        let other_user =
            Task::new("S-1-5-21-111-222-333-1002".into(), &cfg.executable_path).unwrap();
        let other_bin = Task::new(SID.into(), Path::new(r"C:\Other\opensui.exe")).unwrap();
        assert_ne!(task.name, other_user.name);
        assert_ne!(task.name, other_bin.name);
        assert_eq!(
            task.name,
            Task::new(SID.into(), Path::new(r"c:\Tools & 水\OpenSUI.exe"))
                .unwrap()
                .name
        );
        let args = task.arguments(&cfg).unwrap();
        assert_ne!(
            task.source(&args),
            task.source(&format!("{args} --allow-remote"))
        );
        assert_ne!(task.source(&args), other_user.source(&args));
        assert_ne!(task.source(&args), other_bin.source(&args));
        for bad in ["", "S-1-5-18", "S-1-5-19", "S-1-5-20", "S-1-5-123<Exec>"] {
            assert!(Task::new(bad.into(), &cfg.executable_path).is_err());
        }
    }
}
