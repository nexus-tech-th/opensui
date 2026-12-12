use std::path::Path;

use tokio::process::Command;

fn hermetic_tailscale_bin(data_dir: &Path) -> std::path::PathBuf {
    let bin_dir = data_dir.join(".test-tailscale-bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    #[cfg(unix)]
    let stub = {
        use std::os::unix::fs::PermissionsExt;
        let stub = bin_dir.join("tailscale-stub");
        std::fs::write(
            &stub,
            "#!/bin/sh\nprintf '%s\n' '{\"BackendState\":\"NeedsLogin\"}'\n",
        )
        .unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        stub
    };
    #[cfg(not(unix))]
    let stub = {
        let stub = bin_dir.join("tailscale-stub.cmd");
        std::fs::write(
            &stub,
            "@echo off\r\necho {\"BackendState\":\"NeedsLogin\"}\r\n",
        )
        .unwrap();
        stub
    };
    assert!(stub.is_absolute());
    stub
}

fn add_hermetic_tailscale(command: &mut Command, data_dir: &Path) {
    command.env("OPENSUI_TAILSCALE_BIN", hermetic_tailscale_bin(data_dir));
}

async fn run_cli(data_dir: &Path, args: &[&str]) -> std::process::Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_opensui"));
    command.env("OPENSUI_DATA_DIR", data_dir).args(args);
    add_hermetic_tailscale(&mut command, data_dir);
    command.output().await.expect("run opensui cli")
}

fn stdout_success(output: &std::process::Output) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(
        output.status.success(),
        "CLI failed\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    stdout
}

#[tokio::test]
async fn two_daemons_on_different_ports_cannot_write_the_same_vault() {
    use std::process::Stdio;
    use std::time::Duration;

    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let homes = data.join("provider-credentials");
    let persistent = homes.join("pinst-fixture");
    let abandoned = homes.join(".opensui-dispatch-pinst-fixture-00000000000040008000000000000001");
    for home in [&persistent, &abandoned] {
        std::fs::create_dir_all(home).unwrap();
        std::fs::write(home.join("marker"), "offline fixture").unwrap();
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let daemon = |bind: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_opensui"));
        command
            .env("OPENSUI_DATA_DIR", &data)
            .env("HOME", temp.path())
            .env("TOKIO_WORKER_THREADS", "2")
            .args(["serve", "--bind", bind])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .kill_on_drop(true);
        add_hermetic_tailscale(&mut command, &data);
        command
    };
    let mut first = daemon(&address.to_string())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(1))
        .build()
        .unwrap();
    let health = format!("http://{address}/health");
    tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            assert!(
                first.try_wait().unwrap().is_none(),
                "first daemon exited during startup"
            );
            if client
                .get(&health)
                .send()
                .await
                .is_ok_and(|response| response.status().is_success())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("first daemon did not become ready");
    assert!(persistent.join("marker").exists());
    assert!(!abandoned.exists());
    let active = homes.join(".opensui-dispatch-pinst-fixture-00000000000040008000000000000002");
    std::fs::create_dir(&active).unwrap();

    let second = tokio::time::timeout(Duration::from_secs(5), daemon("127.0.0.1:0").output())
        .await
        .expect("second daemon accepted concurrent vault access")
        .unwrap();
    assert!(!second.status.success());
    assert!(String::from_utf8_lossy(&second.stderr).contains("another OpenSUI daemon already uses"));
    assert!(
        active.is_dir(),
        "a competing startup must leave active turns alone"
    );
    assert!(client
        .get(&health)
        .send()
        .await
        .unwrap()
        .status()
        .is_success());
    first.kill().await.unwrap();
    // `kill().await` reaps the direct child, but process/thread-file-table teardown is not
    // a userspace synchronization point for the last close of a flock-held descriptor.
    // Treat the release as the condition being awaited and fail closed after a bounded
    // outage-level grace instead of assuming waitpid ordering that POSIX does not give.
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let _next_writer = loop {
        match opensui_cli::bootstrap::lock_daemon_data_dir(&data) {
            Ok(lock) => break lock,
            Err(error) => {
                let busy = error
                    .to_string()
                    .contains("another OpenSUI daemon already uses data directory");
                if !busy || std::time::Instant::now() >= deadline {
                    panic!("daemon lock was not released after child exit: {error:#}");
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
    };
}

#[tokio::test]
async fn version_prints_package_version() {
    let temp = tempfile::tempdir().unwrap();
    let version = run_cli(temp.path(), &["--version"]).await;
    let stdout = stdout_success(&version);
    assert!(stdout.starts_with(concat!("opensui ", env!("CARGO_PKG_VERSION"))));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn service_print_unit_exposes_systemd_installer_contract() {
    let temp = tempfile::tempdir().unwrap();
    let unit = run_cli(
        temp.path(),
        &[
            "service",
            "install",
            "--print-unit",
            "--relay-url",
            "wss://relay.example.com/opensui",
        ],
    )
    .await;
    let stdout = stdout_success(&unit);
    assert!(stdout.contains("ExecStart="));
    assert!(stdout.contains("NoNewPrivileges=yes"));
    assert!(stdout.contains("PrivateTmp=yes"));
    assert!(stdout.contains("UMask=0077"));
    assert!(stdout.contains("Restart=on-failure"));
    assert!(stdout.contains("wss://relay.example.com/opensui"));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn system_service_print_unit_uses_dedicated_account_state_dir_and_allowed_hosts() {
    let temp = tempfile::tempdir().unwrap();
    let output = run_cli(
        temp.path(),
        &[
            "service",
            "install",
            "--print-unit",
            "--system",
            "--allowed-host",
            "my-vps.ts.net",
            "--allowed-host",
            "my-vps.ts.net:4310",
        ],
    )
    .await;
    let stdout = stdout_success(&output);
    assert!(stdout.contains("User=opensui"), "{stdout}");
    assert!(stdout.contains("Group=opensui"), "{stdout}");
    assert!(stdout.contains("StateDirectory=opensui"), "{stdout}");
    assert!(stdout.contains("StateDirectoryMode=0700"), "{stdout}");
    assert!(
        stdout.contains("Environment=OPENSUI_DATA_DIR=/var/lib/opensui"),
        "{stdout}"
    );
    assert!(stdout.contains("\"/var/lib/opensui\""), "{stdout}");
    assert!(
        stdout.contains("\"--allowed-host\" \"my-vps.ts.net\""),
        "{stdout}"
    );
    assert!(
        stdout.contains("\"--allowed-host\" \"my-vps.ts.net:4310\""),
        "{stdout}"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn system_service_install_rejects_root_service_user_and_invalid_allowed_host() {
    let temp = tempfile::tempdir().unwrap();
    let root = run_cli(
        temp.path(),
        &[
            "service",
            "install",
            "--print-unit",
            "--system",
            "--service-user",
            "root",
        ],
    )
    .await;
    assert!(!root.status.success());
    let stderr = String::from_utf8_lossy(&root.stderr);
    assert!(stderr.contains("service user"), "stderr: {stderr}");

    let invalid_host = run_cli(
        temp.path(),
        &[
            "service",
            "install",
            "--print-unit",
            "--allowed-host",
            "https://evil.example",
        ],
    )
    .await;
    assert!(!invalid_host.status.success());
    let stderr = String::from_utf8_lossy(&invalid_host.stderr);
    assert!(
        stderr.contains("invalid --allowed-host"),
        "stderr: {stderr}"
    );
}

#[tokio::test]
async fn service_install_rejects_remote_bind_without_explicit_opt_in() {
    let temp = tempfile::tempdir().unwrap();
    let output = run_cli(
        temp.path(),
        &[
            "service",
            "install",
            "--print-unit",
            "--bind",
            "0.0.0.0:4310",
        ],
    )
    .await;
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("--allow-remote"), "stderr: {stderr}");
}

#[tokio::test]
async fn init_prints_detected_profile_web_ui_mode_and_headless_next_steps() {
    let temp = tempfile::tempdir().unwrap();
    let output = run_cli(temp.path(), &["init", "--profile", "server"]).await;
    let stdout = stdout_success(&output);
    assert!(
        stdout.contains("Environment profile:  HeadlessServer"),
        "{stdout}"
    );
    assert!(stdout.contains("Web UI PWA:          ["), "{stdout}");
    assert!(
        stdout.contains("opensui service install --start"),
        "{stdout}"
    );
    assert!(stdout.contains("opensui link"), "{stdout}");
    assert!(!stdout.contains("ssh -N -L"), "{stdout}");
    assert!(!stdout.contains("opensui pair start"), "{stdout}");
}

#[tokio::test]
async fn init_desktop_profile_prints_local_browser_next_steps() {
    let temp = tempfile::tempdir().unwrap();
    let output = run_cli(temp.path(), &["init", "--profile", "desktop"]).await;
    let stdout = stdout_success(&output);
    assert!(stdout.contains("Environment profile:  Desktop"), "{stdout}");
    assert!(stdout.contains("opensui serve"), "{stdout}");
    assert!(stdout.contains("opensui link"), "{stdout}");
    assert!(!stdout.contains("ssh -N -L"), "{stdout}");
}

#[tokio::test]
async fn doctor_prints_version_binary_environment_web_ui_and_service_status() {
    let temp = tempfile::tempdir().unwrap();
    let output = run_cli(temp.path(), &["doctor"]).await;
    let stdout = stdout_success(&output);
    assert!(
        stdout.contains(concat!("Version:              ", env!("CARGO_PKG_VERSION"))),
        "{stdout}"
    );
    assert!(stdout.contains("Binary:               "), "{stdout}");
    assert!(stdout.contains("Environment profile:  "), "{stdout}");
    assert!(stdout.contains("Background service:   "), "{stdout}");
    assert!(stdout.contains("Web UI PWA:          ["), "{stdout}");
    assert!(
        stdout.contains("Tailscale:            [NOT CONNECTED] NeedsLogin"),
        "doctor must use the injected hermetic Tailscale stub: {stdout}"
    );
}

#[cfg(unix)]
async fn assert_serve_exits_cleanly_on_unix_signal(signal: libc::c_int, label: &str) {
    use std::process::Stdio;
    use std::time::Duration;

    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);

    let mut command = Command::new(env!("CARGO_BIN_EXE_opensui"));
    command
        .env("OPENSUI_DATA_DIR", &data)
        .env("HOME", temp.path())
        .env("TOKIO_WORKER_THREADS", "2")
        .args(["serve", "--bind", &address.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    add_hermetic_tailscale(&mut command, &data);

    let mut child = command.spawn().unwrap();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(1))
        .build()
        .unwrap();
    let health = format!("http://{address}/health");
    tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            assert!(
                child.try_wait().unwrap().is_none(),
                "daemon exited before becoming healthy"
            );
            if client
                .get(&health)
                .send()
                .await
                .is_ok_and(|response| response.status().is_success())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("daemon did not become ready");

    let pid = child.id().expect("child pid") as libc::pid_t;
    let rc = unsafe { libc::kill(pid, signal) };
    assert_eq!(rc, 0, "failed to send {label} to opensui serve");

    let status = tokio::time::timeout(Duration::from_secs(10), child.wait())
        .await
        .unwrap_or_else(|_| panic!("opensui serve did not shut down within 10s after {label}"))
        .expect("wait on opensui serve");
    assert!(
        status.success(),
        "expected clean exit 0 on {label}, got {status:?}"
    );

    let _lock = opensui_cli::bootstrap::lock_daemon_data_dir(&data).unwrap_or_else(|err| {
        panic!("daemon lock must be released after graceful {label} exit: {err}")
    });
}

#[cfg(unix)]
#[tokio::test]
async fn serve_exits_cleanly_on_sigterm_and_releases_daemon_lock() {
    assert_serve_exits_cleanly_on_unix_signal(libc::SIGTERM, "SIGTERM").await;
}

#[cfg(unix)]
#[tokio::test]
async fn serve_exits_cleanly_on_sigint_and_releases_daemon_lock() {
    assert_serve_exits_cleanly_on_unix_signal(libc::SIGINT, "SIGINT").await;
}
