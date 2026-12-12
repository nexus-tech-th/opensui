use std::collections::BTreeMap;
use std::ffi::OsString;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::path::Path;
use std::path::PathBuf;

#[cfg(target_os = "linux")]
use opensui_sandbox::{detect_os_roots, validate_extra_mount, ExtraBindMount};

#[cfg(any(target_os = "macos", all(test, target_os = "linux")))]
pub(crate) mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::build_stdio_sandbox_plan;

#[cfg(target_os = "linux")]
pub(crate) const STDIO_RLIMIT_NPROC: u64 = 64;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) const STDIO_RLIMIT_NOFILE: u64 = 256;

#[derive(Debug, Clone)]
pub(crate) struct StdioSandboxPlan {
    pub(crate) program: PathBuf,
    pub(crate) args: Vec<OsString>,
    pub(crate) env: BTreeMap<String, String>,
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn build_stdio_sandbox_plan(
    _command: &str,
    _args: &[String],
    _allow_network: bool,
) -> Result<StdioSandboxPlan, String> {
    Err("stdio MCP applications require Linux Bubblewrap or macOS Seatbelt. No supported sandbox is available on this platform. Execution refused.".into())
}

#[cfg(target_os = "linux")]
pub(crate) fn build_stdio_sandbox_plan(
    command: &str,
    args: &[String],
    allow_network: bool,
) -> Result<StdioSandboxPlan, String> {
    let bwrap = trusted_system_binary("/usr/bin/bwrap")?;
    let home = Path::new("/tmp/opensui-home");
    let executable = resolve_executable(command)?;
    let mut mounts = Vec::new();
    let prlimit = sandbox_prlimit(&mut mounts)?;
    let node_interpreter = collect_executable_mounts(&executable, &mut mounts, 0)?;
    for arg in args {
        collect_file_argument_mount(arg, &mut mounts)?;
    }

    let mut argv = vec![
        OsString::from("--unshare-all"),
        OsString::from("--die-with-parent"),
        OsString::from("--new-session"),
    ];
    push_os_runtime_mounts(&mut argv);
    argv.extend([
        OsString::from("--proc"),
        OsString::from("/proc"),
        OsString::from("--dev"),
        OsString::from("/dev"),
        OsString::from("--size"),
        OsString::from("16777216"),
        OsString::from("--tmpfs"),
        OsString::from("/dev/shm"),
        OsString::from("--size"),
        OsString::from("67108864"),
        OsString::from("--tmpfs"),
        OsString::from("/tmp"),
        OsString::from("--perms"),
        OsString::from("0700"),
        OsString::from("--dir"),
        home.as_os_str().to_os_string(),
    ]);
    for mount in mounts {
        argv.push(OsString::from("--ro-bind"));
        argv.push(mount.source.into_os_string());
        argv.push(mount.target.into_os_string());
    }
    argv.extend(["--remount-ro", "/", "--remount-ro", "/dev"].map(OsString::from));
    if allow_network {
        argv.push(OsString::from("--share-net"));
    }
    argv.push(OsString::from("--chdir"));
    argv.push(home.as_os_str().to_os_string());
    argv.push(OsString::from("--"));
    // Bubblewrap must create the user namespace before the tighter process ceiling
    // can apply (the host user already exceeds it). `prlimit` is therefore the
    // first in-namespace program and execs the pinned MCP executable directly,
    // without shell expansion or implicit host paths.
    argv.push(prlimit.into_os_string());
    argv.push(OsString::from(format!("--nproc={STDIO_RLIMIT_NPROC}")));
    argv.push(OsString::from(format!("--nofile={STDIO_RLIMIT_NOFILE}")));
    argv.push(OsString::from("--core=0"));
    argv.push(OsString::from("--"));
    // env's fixed-path Node may traverse host symlinks outside the namespace.
    // Run the exact interpreter whose canonical path we mounted.
    argv.extend(node_interpreter.map(PathBuf::into_os_string));
    argv.push(executable.into_os_string());
    argv.extend(args.iter().map(OsString::from));

    let env = BTreeMap::from([
        ("PATH".into(), safe_child_path().to_string()),
        ("HOME".into(), home.to_string_lossy().into_owned()),
        ("TMPDIR".into(), "/tmp".into()),
        (
            "XDG_CACHE_HOME".into(),
            home.join(".cache").to_string_lossy().into_owned(),
        ),
        (
            "XDG_CONFIG_HOME".into(),
            home.join(".config").to_string_lossy().into_owned(),
        ),
        ("LANG".into(), "C.UTF-8".into()),
        ("USER".into(), "opensui".into()),
        ("LOGNAME".into(), "opensui".into()),
    ]);

    Ok(StdioSandboxPlan {
        program: bwrap,
        args: argv,
        env,
    })
}

#[cfg(target_os = "linux")]
pub(crate) fn sandbox_prlimit(mounts: &mut Vec<ExtraBindMount>) -> Result<PathBuf, String> {
    let path = trusted_system_binary("/usr/bin/prlimit")?;
    push_read_only_mount(mounts, path.clone(), path.clone())?;
    Ok(path)
}

#[cfg(target_os = "linux")]
pub(crate) fn trusted_system_binary(location: &str) -> Result<PathBuf, String> {
    use std::os::unix::fs::MetadataExt;
    let unavailable = || {
        format!("Local stdio apps require a root-owned system executable at {location}. Install Bubblewrap and util-linux on the daemon host.")
    };
    let path = Path::new(location);
    let canonical = path.canonicalize().map_err(|_| unavailable())?;
    for item in path.ancestors().chain(canonical.ancestors()) {
        let metadata = std::fs::metadata(item).map_err(|_| unavailable())?;
        if metadata.uid() != 0 || metadata.mode() & 0o022 != 0 {
            return Err(unavailable());
        }
    }
    if !executable_file(&canonical) {
        return Err(unavailable());
    }
    Ok(canonical)
}

/// Bubblewrap reads the app's environment from an anonymous descriptor. Its own
/// executable starts with only the sandbox runtime environment.
#[cfg(target_os = "linux")]
pub(crate) fn pass_app_environment(
    launcher: &mut tokio::process::Command,
    credentials: &BTreeMap<String, String>,
) -> std::io::Result<Option<std::fs::File>> {
    use std::io::{Seek, Write};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    if credentials.is_empty() {
        return Ok(None);
    }
    let fd = unsafe { libc::memfd_create(c"opensui-mcp-env".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // Tokio installs pipes at descriptors 0..=2 during spawn. Keep the credential
    // descriptor outside that range even if the daemon started with a closed stream.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    let mut file = if fd < 3 {
        let safe_fd = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3) };
        if safe_fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        unsafe { std::fs::File::from_raw_fd(safe_fd) }
    } else {
        std::fs::File::from(owned)
    };
    for (key, value) in credentials {
        if key.as_bytes().contains(&0) || value.as_bytes().contains(&0) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid credential field",
            ));
        }
        file.write_all(b"--setenv\0")?;
        file.write_all(key.as_bytes())?;
        file.write_all(b"\0")?;
        file.write_all(value.as_bytes())?;
        file.write_all(b"\0")?;
    }
    file.rewind()?;
    let fd = file.as_raw_fd();
    launcher.arg("--args").arg(fd.to_string());
    // Only the child inherits this descriptor. fcntl is async-signal-safe.
    unsafe {
        launcher.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(Some(file))
}

#[cfg(target_os = "linux")]
fn safe_child_path() -> &'static str {
    "/usr/local/bin:/usr/bin:/bin"
}

#[cfg(target_os = "linux")]
fn push_os_runtime_mounts(args: &mut Vec<OsString>) {
    // Reuse OpenSUI's verified merged-/usr-aware OS root detection, but do not
    // inherit its broad /etc mount. Network/TLS resolution needs only a small
    // verified set of config files and certificate roots.
    for root in detect_os_roots()
        .into_iter()
        .filter(|root| root.target != Path::new("/etc"))
    {
        if let Some(target) = root.symlink_target {
            args.push(OsString::from("--symlink"));
            args.push(OsString::from(target));
            args.push(root.target.into_os_string());
        } else {
            args.push(OsString::from("--ro-bind"));
            args.push(root.source.into_os_string());
            args.push(root.target.into_os_string());
        }
    }

    args.push(OsString::from("--dir"));
    args.push(OsString::from("/etc"));
    for file in [
        "/etc/passwd",
        "/etc/group",
        "/etc/nsswitch.conf",
        "/etc/resolv.conf",
        "/etc/hosts",
        "/etc/host.conf",
        "/etc/gai.conf",
        "/etc/localtime",
        "/etc/ld.so.cache",
        "/etc/ld.so.conf",
        "/etc/ssl/openssl.cnf",
    ] {
        push_verified_etc_path(args, Path::new(file));
    }
    for directory in [
        "/etc/ssl/certs",
        "/etc/ca-certificates",
        "/etc/pki/tls/certs",
    ] {
        push_verified_etc_path(args, Path::new(directory));
    }
}

#[cfg(target_os = "linux")]
fn push_verified_etc_path(args: &mut Vec<OsString>, path: &Path) {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return;
    };
    let canonical = if metadata.file_type().is_symlink() {
        path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
    } else {
        path.to_path_buf()
    };
    if !(canonical.is_file() || canonical.is_dir()) {
        return;
    }
    args.push(OsString::from("--ro-bind"));
    args.push(canonical.into_os_string());
    args.push(path.as_os_str().to_os_string());
}

#[cfg(target_os = "linux")]
pub(crate) fn resolve_executable(command: &str) -> Result<PathBuf, String> {
    let candidate = if command.contains('/') {
        let path = PathBuf::from(command);
        if !path.is_absolute() {
            return Err(
                "stdio command paths must be absolute inside the sandboxed execution policy".into(),
            );
        }
        path
    } else {
        let mut found = None;
        for directory in ["/usr/local/bin", "/usr/bin", "/bin"] {
            let candidate = Path::new(directory).join(command);
            if executable_file(&candidate) {
                found = Some(candidate);
                break;
            }
        }
        found.ok_or_else(|| {
            format!(
                "stdio command '{command}' was not found on the fixed sandbox executable path; use an absolute trusted executable path"
            )
        })?
    };
    if !executable_file(&candidate) {
        return Err(format!(
            "stdio command '{}' is not an executable regular file",
            candidate.display()
        ));
    }
    let canonical = candidate
        .canonicalize()
        .map_err(|err| format!("failed to resolve stdio command path safely: {err}"))?;
    if !executable_file(&canonical) {
        return Err(format!(
            "resolved stdio command '{}' is not an executable regular file",
            canonical.display()
        ));
    }
    Ok(canonical)
}

#[cfg(target_os = "linux")]
fn executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn collect_executable_mounts(
    executable: &Path,
    mounts: &mut Vec<ExtraBindMount>,
    depth: u8,
) -> Result<Option<PathBuf>, String> {
    if depth > 4 {
        return Err("stdio executable interpreter chain is too deep".into());
    }
    push_executable_mount(executable, mounts)?;
    if let Some((command, plain_env_node)) = read_shebang_interpreter(executable) {
        let interpreter = resolve_executable(&command)?;
        if interpreter != executable {
            collect_executable_mounts(&interpreter, mounts, depth + 1)?;
            if plain_env_node {
                return Ok(Some(interpreter));
            }
        }
    }
    Ok(None)
}

#[cfg(target_os = "linux")]
fn push_executable_mount(
    executable: &Path,
    mounts: &mut Vec<ExtraBindMount>,
) -> Result<(), String> {
    if covered_by_os_runtime(executable) {
        return Ok(());
    }
    if let Some(root) = runtime_package_root(executable) {
        return push_read_only_mount(mounts, root.clone(), root);
    }
    push_read_only_mount(mounts, executable.to_path_buf(), executable.to_path_buf())
}

#[cfg(target_os = "linux")]
fn collect_file_argument_mount(arg: &str, mounts: &mut Vec<ExtraBindMount>) -> Result<(), String> {
    if !arg.starts_with('/') {
        return Ok(());
    }
    let path = Path::new(arg);
    let Ok(metadata) = std::fs::metadata(path) else {
        return Ok(());
    };
    if !metadata.is_file() {
        return Ok(());
    }
    let canonical = path
        .canonicalize()
        .map_err(|err| format!("failed to resolve file argument safely: {err}"))?;
    if canonical == path && covered_by_os_runtime(&canonical) {
        return Ok(());
    }
    push_read_only_mount(mounts, canonical, path.to_path_buf())
}

#[cfg(target_os = "linux")]
fn push_read_only_mount(
    mounts: &mut Vec<ExtraBindMount>,
    source: PathBuf,
    target: PathBuf,
) -> Result<(), String> {
    if source == target && covered_by_os_runtime(&source) {
        return Ok(());
    }
    if cache_like_path(&source) || cache_like_path(&target) {
        return Err(format!(
            "stdio sandbox refuses to mount writable package cache path {}",
            source.display()
        ));
    }
    let mount = ExtraBindMount::read_only(source, target);
    validate_extra_mount(&mount).map_err(|err| format!("unsafe stdio sandbox mount: {err}"))?;
    if !mounts
        .iter()
        .any(|existing| existing.source == mount.source && existing.target == mount.target)
    {
        mounts.push(mount);
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn covered_by_os_runtime(path: &Path) -> bool {
    ["/usr", "/bin", "/sbin", "/lib", "/lib64"]
        .iter()
        .any(|root| path.starts_with(root))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn cache_like_path(path: &Path) -> bool {
    path.components().any(|component| {
        matches!(
            component.as_os_str().to_str(),
            Some(".cache" | ".npm" | "_cacache" | "pnpm-store" | ".pnpm-store")
        )
    })
}

#[cfg(target_os = "linux")]
fn runtime_package_root(executable: &Path) -> Option<PathBuf> {
    if covered_by_os_runtime(executable) || cache_like_path(executable) {
        return None;
    }
    for ancestor in executable.ancestors().skip(1) {
        if ancestor == Path::new("/") || cache_like_path(ancestor) {
            continue;
        }
        let has_runtime_binary = ["node", "python3", "python", "ruby"]
            .iter()
            .any(|name| executable_file(&ancestor.join("bin").join(name)));
        if has_runtime_binary && ancestor.join("lib").is_dir() {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn read_shebang_interpreter(path: &Path) -> Option<(String, bool)> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).ok()?;
    let mut buf = [0u8; 256];
    let read = file.read(&mut buf).ok()?;
    let line = buf[..read].split(|byte| *byte == b'\n').next()?;
    let first_line = std::str::from_utf8(line).ok()?;
    let rest = first_line.strip_prefix("#!")?.trim();
    let mut parts = rest.split_whitespace();
    let interpreter = parts.next()?;
    if interpreter.ends_with("/env") || interpreter == "env" {
        let plain_env_node =
            matches!(interpreter, "/usr/bin/env" | "/bin/env") && parts.clone().eq(["node"]);
        let command = parts.find(|part| !part.starts_with('-') && !part.contains('='))?;
        Some((command.to_string(), plain_env_node))
    } else {
        Some((interpreter.to_string(), false))
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn plain_node_shebang_launches_the_canonical_interpreter_with_script_arguments() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("server.js");
        let entry = dir.path().join("catalog-bin");
        crate::test_support::write_executable_file(
            &script,
            "#!/usr/bin/env -S node --no-warnings\n",
            0o755,
        )
        .unwrap();
        assert_eq!(
            read_shebang_interpreter(&script),
            Some(("node".into(), false))
        );
        crate::test_support::write_executable_file(&script, "#!/usr/bin/env node\n", 0o755)
            .unwrap();
        assert_eq!(
            read_shebang_interpreter(&script),
            Some(("node".into(), true))
        );
        symlink(&script, &entry).unwrap();
        let Ok(node) = resolve_executable("node") else {
            return;
        };
        if trusted_system_binary("/usr/bin/bwrap").is_err()
            || trusted_system_binary("/usr/bin/prlimit").is_err()
        {
            return;
        }
        let plan =
            build_stdio_sandbox_plan(entry.to_str().unwrap(), &["run".into()], false).unwrap();
        assert!(plan.args.ends_with(&[
            OsString::from("--"),
            node.into_os_string(),
            script.canonicalize().unwrap().into_os_string(),
            OsString::from("run")
        ]));
        assert!(!plan.args.iter().any(|arg| arg == "--share-net"));
    }

    #[test]
    fn app_credentials_are_absent_from_the_launcher_arguments_and_environment() {
        use std::io::Read;
        let mut launcher = tokio::process::Command::new("bwrap");
        let token = "fixture-sandbox-access";
        let mut file = pass_app_environment(
            &mut launcher,
            &BTreeMap::from([("APP_TOKEN".into(), token.into())]),
        )
        .unwrap()
        .unwrap();
        let args: Vec<_> = launcher.as_std().get_args().collect();
        assert_eq!(args.len(), 2);
        assert_eq!(args[0], "--args");
        assert!(args[1].to_str().unwrap().parse::<i32>().is_ok());
        assert_eq!(launcher.as_std().get_envs().count(), 0);
        let mut payload = Vec::new();
        file.read_to_end(&mut payload).unwrap();
        assert_eq!(payload, b"--setenv\0APP_TOKEN\0fixture-sandbox-access\0");
    }

    #[test]
    fn credential_descriptor_survives_closed_standard_streams() {
        use std::os::fd::AsRawFd;
        const MARK: &str = "OPENSUI_TEST_CLOSED_STDIO";
        if std::env::var_os(MARK).is_some() {
            // This branch runs only in a separate test process.
            unsafe {
                libc::close(0);
                libc::close(2);
            }
            let mut launcher = tokio::process::Command::new("/usr/bin/bwrap");
            let file = pass_app_environment(
                &mut launcher,
                &BTreeMap::from([("APP_TOKEN".into(), "fixture".into())]),
            )
            .unwrap()
            .unwrap();
            assert!(file.as_raw_fd() >= 3);
            return;
        }
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "mcp_stdio_sandbox::tests::credential_descriptor_survives_closed_standard_streams",
                "--quiet",
            ])
            .env(MARK, "1")
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn bare_commands_resolve_only_from_the_fixed_system_path() {
        let sh = resolve_executable("sh").unwrap();
        assert!(sh.starts_with("/usr") || sh.starts_with("/bin"));
        assert!(resolve_executable("definitely-not-an-opensui-mcp-command").is_err());
        assert!(resolve_executable("relative/path").is_err());
    }

    #[test]
    fn cache_like_mounts_are_refused_even_when_read_only() {
        let mut mounts = Vec::new();
        let source = PathBuf::from("/home/example/.cache/package/bin/tool");
        let err = push_read_only_mount(&mut mounts, source.clone(), source).unwrap_err();
        assert!(err.contains("package cache"), "{err}");
    }
}
