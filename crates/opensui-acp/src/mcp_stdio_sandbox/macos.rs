//! Tier 1 for single-process, read-only MCP servers. All application code,
//! including scripts and credential handling, runs after sandbox-exec.
use super::StdioSandboxPlan;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
#[cfg(target_os = "macos")]
use std::io;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

const LAUNCHER: &str = "/usr/bin/sandbox-exec";
const BASH: &str = "/bin/bash";
const PROFILE: &str = include_str!("seatbelt.sb");
const TCP: &str = "(allow network-outbound (remote tcp))\n";

// A fixed program, never generated shell source. The first byte confirms that
// the trusted bootstrap cannot open the known-readable launcher. The second
// separates the credential records from MCP, even for a buffering reader.
// Privileged mode disables startup files and imported shell functions.
const BOOTSTRAP: &str = r#"
builtin true < /bin/bash 2>/dev/null || exit 125
if { builtin true < /usr/bin/sandbox-exec; } 2>/dev/null; then exit 125; fi
builtin printf S || exit 125
while IFS= builtin read -r binding; do
    if [[ -z $binding ]]; then
        builtin printf R || exit 125
        exec -- "$@"
        exit 125
    fi
    builtin export -- "$binding" || exit 125
done
exit 125
"#;

fn require_system_tool(path: &Path) -> Result<(), String> {
    let unavailable = || {
        format!(
            "macOS stdio MCP requires a trusted system executable at {}. Execution refused.",
            path.display()
        )
    };
    for item in path.ancestors() {
        let meta = fs::symlink_metadata(item).map_err(|_| unavailable())?;
        if meta.uid() != 0
            || meta.mode() & 0o6022 != 0
            || (item == path && (!meta.is_file() || meta.mode() & 0o111 == 0))
            || (item != path && !meta.is_dir())
        {
            return Err(unavailable());
        }
    }
    fs::File::open(path).map_err(|_| unavailable())?;
    Ok(())
}

#[cfg(target_os = "macos")]
pub(crate) fn build_stdio_sandbox_plan(
    command: &str,
    args: &[String],
    allow_network: bool,
) -> Result<StdioSandboxPlan, String> {
    // Per-user process limits do not constrain root.
    if unsafe { libc::geteuid() == 0 || libc::getuid() == 0 } {
        return Err("macOS stdio MCP requires an unprivileged daemon account".into());
    }
    require_system_tool(Path::new(LAUNCHER))?;
    require_system_tool(Path::new(BASH))?;
    plan_server(command, args, allow_network)
}

fn plan_server(
    command: &str,
    args: &[String],
    allow_network: bool,
) -> Result<StdioSandboxPlan, String> {
    let path = Path::new(command);
    let unsupported = "macOS stdio MCP requires an absolute path to a standalone Mach-O executable or an executable #!/bin/sh or #!/bin/bash script";
    if !path.is_absolute() || path.starts_with(crate::mcp_provisioned::MCP_STDIO_INSTALL_ROOT) {
        return Err(unsupported.into());
    }
    let invalid = "macOS stdio MCP requires a regular, executable, non-privileged server file outside package caches";
    if !fs::symlink_metadata(path).is_ok_and(|m| m.is_file()) {
        return Err(invalid.into());
    }
    let canonical = path.canonicalize().map_err(|_| invalid)?;
    let server = canonical.to_str().ok_or(invalid)?;
    if server == LAUNCHER
        || server.chars().any(char::is_control)
        || super::cache_like_path(path)
        || super::cache_like_path(&canonical)
        || canonical.starts_with(crate::mcp_provisioned::MCP_STDIO_INSTALL_ROOT)
    {
        return Err(invalid.into());
    }
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&canonical)
        .map_err(|_| invalid)?;
    let meta = file.metadata().map_err(|_| invalid)?;
    if !meta.is_file() || meta.mode() & 0o111 == 0 || meta.mode() & 0o6022 != 0 {
        return Err(invalid.into());
    }
    let mut header = [0u8; 16];
    let len = file.read(&mut header).map_err(|_| invalid)?;
    let mut profile = PROFILE.to_owned();
    if allow_network {
        profile.push_str(TCP);
    }
    // The selected file is a literal parameter, never SBPL source. Arguments
    // are data only: an absolute argument cannot grant host-file access.
    let mut argv = vec![
        OsString::from("-D"),
        format!("MCP_SERVER={server}").into(),
        "-p".into(),
        profile.into(),
        BASH.into(),
        "--noprofile".into(),
        "--norc".into(),
        "-p".into(),
        "-c".into(),
        BOOTSTRAP.into(),
        "opensui-mcp".into(),
    ];
    match &header[..len] {
        // 64-bit little-endian Mach-O and universal binaries.
        [0xcf, 0xfa, 0xed, 0xfe, ..] | [0xca, 0xfe, 0xba, 0xbe | 0xbf, ..] => {}
        script if script.starts_with(b"#!/bin/sh\n") || script.starts_with(b"#!/bin/bash\n") => {
            argv.extend([BASH, "--noprofile", "--norc"].map(OsString::from));
            if script.starts_with(b"#!/bin/sh\n") {
                argv.push("--posix".into());
            }
            argv.extend(["-p", "--"].map(OsString::from));
        }
        _ => return Err(unsupported.into()),
    }
    argv.push(server.into());
    argv.extend(args.iter().map(OsString::from));

    Ok(StdioSandboxPlan {
        program: LAUNCHER.into(),
        args: argv,
        env: BTreeMap::from([
            ("PATH".into(), "/usr/bin:/bin".into()),
            ("HOME".into(), "/private/var/empty".into()),
            ("TMPDIR".into(), "/private/var/empty".into()),
            ("LANG".into(), "C".into()),
            ("USER".into(), "opensui".into()),
            ("LOGNAME".into(), "opensui".into()),
        ]),
    })
}

// The shared environment key checks run first. Also exclude shell special
// variables (some perform arithmetic evaluation) and bound the whole transfer.
pub(crate) fn validate_credentials(env: &BTreeMap<String, String>) -> Result<(), &'static str> {
    let mut bytes = 0usize;
    for (key, value) in env {
        if !matches!(
            key.rsplit('_').next(),
            Some(
                "TOKEN"
                    | "KEY"
                    | "SECRET"
                    | "PASSWORD"
                    | "CREDENTIAL"
                    | "CREDENTIALS"
                    | "DSN"
                    | "URL"
            )
        ) || key.starts_with("BASH")
        {
            return Err("macOS stdio MCP only accepts credential variable names ending in TOKEN, KEY, SECRET, PASSWORD, CREDENTIAL, CREDENTIALS, DSN or URL");
        }
        bytes = bytes.saturating_add(key.len() + value.len() + 2);
        if bytes > 64 * 1024
            || value.contains(['\r', '\n', '\0'])
            || !opensui_vault::has_minimum_secret_entropy(value)
        {
            return Err("invalid or excessive macOS stdio MCP credentials");
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
pub(crate) async fn pass_app_environment(
    child: &mut tokio::process::Child,
    env: &BTreeMap<String, String>,
) -> io::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let refused = || io::Error::from(io::ErrorKind::PermissionDenied);
    let stdin = child.stdin.as_mut().ok_or_else(refused)?;
    let stdout = child.stdout.as_mut().ok_or_else(refused)?;
    if stdout.read_u8().await? != b'S' {
        return Err(refused());
    }
    for (key, value) in env {
        stdin.write_all(key.as_bytes()).await?;
        stdin.write_all(b"=").await?;
        stdin.write_all(value.as_bytes()).await?;
        stdin.write_all(b"\n").await?;
    }
    stdin.write_all(b"\n").await?;
    if stdout.read_u8().await? != b'R' {
        return Err(refused());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
pub(crate) fn restrict_child(process: &mut tokio::process::Command) -> io::Result<()> {
    // A daemon may have inherited open files or sockets above its current
    // soft limit. Scan to the kernel ceiling before lowering RLIMIT_NOFILE.
    let mut max_fd: libc::c_int = 0;
    let mut size = std::mem::size_of_val(&max_fd);
    // SAFETY: sysctl writes only into max_fd, with its size supplied by value.
    if unsafe {
        libc::sysctlbyname(
            c"kern.maxfilesperproc".as_ptr(),
            std::ptr::from_mut(&mut max_fd).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    if size != std::mem::size_of_val(&max_fd) || !(3..=1_048_576).contains(&max_fd) {
        return Err(io::ErrorKind::Unsupported.into());
    }
    // SAFETY: after fork use only descriptor/rlimit syscalls, no allocation
    // or locks. CLOEXEC preserves Rust's internal error pipe until exec.
    unsafe {
        process.pre_exec(move || {
            for fd in 3..max_fd {
                if libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) == -1 {
                    let err = io::Error::last_os_error();
                    if err.raw_os_error() != Some(libc::EBADF) {
                        return Err(err);
                    }
                }
            }
            for (resource, cap) in [
                (libc::RLIMIT_CORE, 0),
                (libc::RLIMIT_FSIZE, 0),
                (libc::RLIMIT_NOFILE, super::STDIO_RLIMIT_NOFILE),
                (libc::RLIMIT_CPU, 15),
                (libc::RLIMIT_NPROC, 1),
            ] {
                let mut limit = libc::rlimit {
                    rlim_cur: 0,
                    rlim_max: 0,
                };
                if libc::getrlimit(resource, &mut limit) != 0 {
                    return Err(io::Error::last_os_error());
                }
                limit.rlim_cur = limit.rlim_cur.min(cap);
                limit.rlim_max = limit.rlim_max.min(cap);
                if libc::setrlimit(resource, &limit) != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::write_executable_file;
    use std::os::unix::fs::symlink;

    #[test]
    fn missing_or_user_supplied_sandbox_is_never_trusted() {
        let dir = tempfile::tempdir().unwrap();
        let spoof = dir.path().join("sandbox-exec");
        assert!(require_system_tool(&spoof).is_err());
        write_executable_file(&spoof, "#!/bin/sh\nexit 0\n", 0o755).unwrap();
        assert!(require_system_tool(&spoof).is_err());
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn readable_launcher_stops_the_bootstrap_before_any_credential_transfer() {
        use std::process::Stdio;
        use std::time::Duration;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("never-run.sh");
        write_executable_file(&script, "#!/bin/sh\nexit 42\n", 0o700).unwrap();
        let mut plan = build_stdio_sandbox_plan(script.to_str().unwrap(), &[], false).unwrap();
        // Exercise the fail-closed check while still under Seatbelt.
        plan.args[3].push("(allow file-read* (literal \"/usr/bin/sandbox-exec\"))\n");
        let mut process = tokio::process::Command::new(plan.program);
        process
            .args(plan.args)
            .current_dir("/")
            .env_clear()
            .envs(plan.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        restrict_child(&mut process).unwrap();
        let mut child = process.spawn().unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            let credentials = BTreeMap::from([("MCP_TOKEN".into(), "synthetic-value".into())]);
            assert!(pass_app_environment(&mut child, &credentials)
                .await
                .is_err());
            assert_eq!(child.wait().await.unwrap().code(), Some(125));
        })
        .await
        .unwrap();
    }

    #[test]
    fn profile_is_static_and_command_arguments_never_grant_access() {
        let dir = tempfile::tempdir().unwrap();
        let server = dir.path().join(r#"server") (allow default) ;"#);
        let host = dir.path().join("host-secret");
        fs::write(&host, "private-fixture").unwrap();
        write_executable_file(&server, "#!/bin/sh\nexit 0\n", 0o700).unwrap();
        let args = [host.to_str().unwrap().to_owned(), "$(exit 42)".to_owned()];
        let path = server.to_str().unwrap();
        let offline = plan_server(path, &args, false).unwrap();
        assert_eq!(offline.program, Path::new(LAUNCHER));
        assert_eq!(offline.args[0], "-D");
        assert_eq!(
            offline.args[1],
            OsString::from(format!(
                "MCP_SERVER={}",
                server.canonicalize().unwrap().display()
            ))
        );
        assert_eq!(offline.args[2], "-p");
        assert_eq!(offline.args[3], PROFILE);
        assert!(offline
            .args
            .ends_with(&[host.into_os_string(), "$(exit 42)".into()]));
        assert_eq!(offline.env["HOME"], "/private/var/empty");
        assert!(PROFILE.contains("(deny default"));
        assert!(!PROFILE.contains("(allow network"));
        assert!(!PROFILE.contains("(allow process-fork"));
        assert!(!PROFILE.contains("(subpath \"/\")"));
        let online = plan_server(path, &args, true).unwrap();
        assert_eq!(online.args[3], OsString::from(format!("{PROFILE}{TCP}")));
    }

    #[test]
    fn unsupported_interpreters_and_unsafe_paths_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let server = dir.path().join("server");
        for command in ["node", "./relative", "/usr/local/lib/opensui/mcp/fake"] {
            assert!(plan_server(command, &[], true).is_err());
        }
        for (contents, mode) in [
            ("#!/usr/bin/env node\n", 0o700),
            ("#!/bin/sh -x\n", 0o700),
            ("#!/bin/bash\n", 0o600),
            ("#!/bin/bash\n", 0o777),
            ("#!/bin/bash\n", 0o4700),
        ] {
            write_executable_file(&server, contents, mode).unwrap();
            assert!(plan_server(server.to_str().unwrap(), &[], false).is_err());
        }
        write_executable_file(&server, "#!/bin/bash\n", 0o700).unwrap();
        let link = dir.path().join("link");
        symlink(&server, &link).unwrap();
        assert!(plan_server(link.to_str().unwrap(), &[], false).is_err());
        let cache = dir.path().join(".npm");
        fs::create_dir(&cache).unwrap();
        let cached = cache.join("server");
        fs::rename(server, &cached).unwrap();
        assert!(plan_server(cached.to_str().unwrap(), &[], false).is_err());
    }

    #[test]
    fn only_bounded_single_line_credentials_can_enter_the_bootstrap() {
        let check = |key: &str, value: &str| {
            validate_credentials(&BTreeMap::from([(key.into(), value.into())]))
        };
        assert!(check("SERVICE_API_KEY", r"literal $x ' a=b \ value").is_ok());
        for key in [
            "BASH_ENV",
            "BASH_SECRET",
            "RANDOM",
            "SECONDS",
            "PATH",
            "ENV",
        ] {
            assert!(check(key, "fixture-value").is_err());
        }
        for value in [
            "short",
            "line-1\nENV=x",
            "line-1\r",
            "zero\0byte",
            &"x".repeat(16_385),
        ] {
            assert!(check("MCP_TOKEN", value).is_err());
        }
    }
}
