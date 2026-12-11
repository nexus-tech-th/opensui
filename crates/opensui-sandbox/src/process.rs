use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use crate::error::SandboxResult;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxStream {
    Stdout,
    Stderr,
}

#[derive(Debug, Default)]
pub(crate) struct CapturedOutput {
    pub(crate) bytes: Vec<u8>,
    pub(crate) truncated: bool,
}

#[derive(Debug, Default)]
pub(crate) struct RawProcessOutput {
    pub(crate) exit_code: Option<i32>,
    pub(crate) timed_out: bool,
    pub(crate) duration_ms: u64,
    pub(crate) stdout: CapturedOutput,
    pub(crate) stderr: CapturedOutput,
}

/// Environment keys that are safe to inherit without copying ambient API tokens
/// or provider credentials into untrusted child processes.
pub(crate) fn safe_inherited_env() -> BTreeMap<String, String> {
    const SAFE_KEYS: &[&str] = &[
        "PATH",
        "HOME",
        "USER",
        "LOGNAME",
        "LANG",
        "LC_ALL",
        "TERM",
        "TMPDIR",
        "SHELL",
        "XDG_RUNTIME_DIR",
        "APPDATA",
        "COMSPEC",
        "LOCALAPPDATA",
        "OS",
        "PATHEXT",
        "PROGRAMDATA",
        "SystemRoot",
        "TEMP",
        "TMP",
        "USERPROFILE",
    ];

    let mut env = BTreeMap::new();
    for key in SAFE_KEYS {
        if let Ok(value) = std::env::var(key) {
            env.insert((*key).to_string(), value);
        }
    }
    #[cfg(unix)]
    if !env.contains_key("PATH") {
        env.insert(
            "PATH".to_string(),
            "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".to_string(),
        );
    }
    #[cfg(windows)]
    if !env.contains_key("SystemRoot") {
        env.insert("SystemRoot".to_string(), r"C:\Windows".to_string());
    }
    env
}

/// Environment for the trusted host-side container runtime launcher only.
/// `DOCKER_HOST`/`CONTAINER_HOST` may be needed to reach the rootless daemon, but
/// they are deliberately never part of the scrubbed environment exposed to sandboxed children.
pub(crate) fn container_launcher_env() -> BTreeMap<String, String> {
    let mut env = safe_inherited_env();
    for key in ["DOCKER_HOST", "CONTAINER_HOST"] {
        if let Ok(value) = std::env::var(key) {
            env.insert(key.to_string(), value);
        }
    }
    env
}

pub(crate) async fn run_process<I, S>(
    program: &Path,
    args: I,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    timeout_duration: Duration,
    max_output_bytes: usize,
) -> SandboxResult<RawProcessOutput>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    run_process_streaming(
        program,
        args,
        cwd,
        env,
        timeout_duration,
        max_output_bytes,
        None,
        |_, _| {},
    )
    .await
}

/// Spawn a bounded-output child process, optionally feeding stdin and invoking
/// `on_output` for every stdout/stderr chunk as soon as it arrives. The retained
/// output remains bounded even though streaming observers see the live chunks.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_process_streaming<I, S, F>(
    program: &Path,
    args: I,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    timeout_duration: Duration,
    max_output_bytes: usize,
    stdin_bytes: Option<Vec<u8>>,
    on_output: F,
) -> SandboxResult<RawProcessOutput>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
    F: Fn(SandboxStream, &[u8]) + Send + Sync + 'static,
{
    let started = Instant::now();
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .envs(env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);

    let mut child = command.spawn()?;
    let stdout = child.stdout.take().ok_or_else(|| {
        io::Error::new(io::ErrorKind::BrokenPipe, "child stdout pipe unavailable")
    })?;
    let stderr = child.stderr.take().ok_or_else(|| {
        io::Error::new(io::ErrorKind::BrokenPipe, "child stderr pipe unavailable")
    })?;

    let on_output = Arc::new(on_output);
    let stdout_task = tokio::spawn(read_bounded_streaming(
        stdout,
        max_output_bytes,
        SandboxStream::Stdout,
        Arc::clone(&on_output),
    ));
    let stderr_task = tokio::spawn(read_bounded_streaming(
        stderr,
        max_output_bytes,
        SandboxStream::Stderr,
        on_output,
    ));

    let stdin_task = child.stdin.take().map(|mut stdin| {
        tokio::spawn(async move {
            if let Some(bytes) = stdin_bytes {
                stdin.write_all(&bytes).await?;
            }
            stdin.shutdown().await
        })
    });

    let wait_result = tokio::time::timeout(timeout_duration, child.wait()).await;
    let (exit_code, timed_out) = match wait_result {
        Ok(Ok(status)) => (status.code(), false),
        Ok(Err(err)) => return Err(err.into()),
        Err(_) => {
            #[cfg(unix)]
            let mut process_group_needs_fallback = true;
            #[cfg(unix)]
            if let Some(pid) = child.id() {
                // The child is spawned as a process-group leader. Kill the complete
                // group so shell grandchildren cannot survive holding stdout/stderr open.
                // Guard the conversion before negation; ESRCH simply means the process
                // group already exited between timeout and cleanup.
                if pid > 0 && pid <= libc::pid_t::MAX as u32 {
                    let result = unsafe { libc::kill(-(pid as libc::pid_t), libc::SIGKILL) };
                    process_group_needs_fallback = result != 0
                        && std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH);
                }
            }
            #[cfg(not(unix))]
            let process_group_needs_fallback = true;
            if process_group_needs_fallback {
                child.start_kill().ok();
            }
            let _ = child.wait().await;
            (None, true)
        }
    };

    let stdout = join_capture(stdout_task).await?;
    let stderr = join_capture(stderr_task).await?;
    if let Some(task) = stdin_task {
        match task.await {
            Ok(Ok(())) => {}
            Ok(Err(err)) if err.kind() == io::ErrorKind::BrokenPipe => {}
            Ok(Err(err)) => return Err(err.into()),
            Err(err) => {
                return Err(io::Error::other(format!("stdin writer task failed: {err}")).into())
            }
        }
    }

    Ok(RawProcessOutput {
        exit_code,
        timed_out,
        duration_ms: started.elapsed().as_millis() as u64,
        stdout,
        stderr,
    })
}

async fn read_bounded_streaming<R, F>(
    mut reader: R,
    max_bytes: usize,
    stream: SandboxStream,
    on_output: Arc<F>,
) -> io::Result<CapturedOutput>
where
    R: AsyncRead + Unpin,
    F: Fn(SandboxStream, &[u8]) + Send + Sync + 'static,
{
    let mut captured = CapturedOutput::default();
    let mut buf = [0_u8; 8192];
    loop {
        let read = reader.read(&mut buf).await?;
        if read == 0 {
            break;
        }
        on_output(stream, &buf[..read]);
        let remaining = max_bytes.saturating_sub(captured.bytes.len());
        if remaining > 0 {
            let keep = remaining.min(read);
            captured.bytes.extend_from_slice(&buf[..keep]);
        }
        if read > remaining {
            captured.truncated = true;
        }
    }
    Ok(captured)
}

async fn join_capture(
    task: tokio::task::JoinHandle<io::Result<CapturedOutput>>,
) -> io::Result<CapturedOutput> {
    match task.await {
        Ok(result) => result,
        Err(err) => Err(io::Error::other(format!("capture task failed: {err}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::host_shell_invocation;

    fn long_running_command() -> &'static str {
        if cfg!(windows) {
            "ping -n 6 127.0.0.1 >NUL"
        } else {
            "sleep 5"
        }
    }

    #[tokio::test]
    async fn captures_bounded_output_without_blocking_process() {
        let tmp = tempfile::tempdir().unwrap();
        let (shell, args) = host_shell_invocation("echo abcdefghijklmnopqrstuvwxyz");
        let output = run_process(
            &shell,
            args,
            tmp.path(),
            &BTreeMap::new(),
            Duration::from_secs(5),
            8,
        )
        .await
        .unwrap();

        assert_eq!(output.exit_code, Some(0));
        assert_eq!(output.stdout.bytes, b"abcdefgh");
        assert!(output.stdout.truncated);
    }

    #[tokio::test]
    async fn timeout_kills_child_process() {
        let tmp = tempfile::tempdir().unwrap();
        let (shell, args) = host_shell_invocation(long_running_command());
        let output = run_process(
            &shell,
            args,
            tmp.path(),
            &BTreeMap::new(),
            Duration::from_millis(50),
            1024,
        )
        .await
        .unwrap();

        assert!(output.timed_out);
        assert_eq!(output.exit_code, None);
    }

    #[test]
    fn sandbox_child_environment_excludes_container_host_control_variables() {
        let env = safe_inherited_env();
        assert!(!env.contains_key("DOCKER_HOST"));
        assert!(!env.contains_key("CONTAINER_HOST"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn timeout_kills_process_group_including_pipe_holding_grandchild() {
        let tmp = tempfile::tempdir().unwrap();
        let script = "sleep 30 & echo $! > grandchild.pid; wait";
        let output = run_process(
            Path::new("/bin/sh"),
            [OsStr::new("-c"), OsStr::new(script)],
            tmp.path(),
            &BTreeMap::new(),
            Duration::from_millis(100),
            1024,
        )
        .await
        .unwrap();

        assert!(output.timed_out);
        assert!(
            output.duration_ms < 2_000,
            "grandchild kept output pipes open for {}ms",
            output.duration_ms
        );
        let pid_text = std::fs::read_to_string(tmp.path().join("grandchild.pid")).unwrap();
        let pid: libc::pid_t = pid_text.trim().parse().unwrap();
        let mut reaped = false;
        for _ in 0..20 {
            let proc_stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok();
            if proc_stat.is_none() || proc_stat.is_some_and(|stat| stat.contains(") Z")) {
                reaped = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            reaped,
            "grandchild process {pid} survived process-group kill"
        );
    }

    #[tokio::test]
    async fn streams_stdout_chunks_and_delivers_stdin() {
        let tmp = tempfile::tempdir().unwrap();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen_clone = Arc::clone(&seen);
        let script = if cfg!(windows) {
            r#"findstr "^" & echo done"#
        } else {
            "cat; printf done"
        };
        let (shell, args) = host_shell_invocation(script);
        let output = run_process_streaming(
            &shell,
            args,
            tmp.path(),
            &BTreeMap::new(),
            Duration::from_secs(5),
            1024,
            Some(b"stdin-payload\n".to_vec()),
            move |stream, bytes| {
                if stream == SandboxStream::Stdout {
                    seen_clone
                        .lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(bytes).to_string());
                }
            },
        )
        .await
        .unwrap();

        assert_eq!(output.exit_code, Some(0));
        assert!(String::from_utf8_lossy(&output.stdout.bytes).contains("stdin-payload"));
        assert!(seen.lock().unwrap().join("").contains("stdin-payload"));
    }
}
