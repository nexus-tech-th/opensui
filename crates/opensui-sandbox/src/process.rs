use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

use crate::error::SandboxResult;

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
        "DOCKER_HOST",
        "CONTAINER_HOST",
    ];

    let mut env = BTreeMap::new();
    for key in SAFE_KEYS {
        if let Ok(value) = std::env::var(key) {
            env.insert((*key).to_string(), value);
        }
    }
    if !env.contains_key("PATH") {
        env.insert(
            "PATH".to_string(),
            "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".to_string(),
        );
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
    let started = Instant::now();
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .envs(env)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = command.spawn()?;
    let stdout = child.stdout.take().ok_or_else(|| {
        io::Error::new(io::ErrorKind::BrokenPipe, "child stdout pipe unavailable")
    })?;
    let stderr = child.stderr.take().ok_or_else(|| {
        io::Error::new(io::ErrorKind::BrokenPipe, "child stderr pipe unavailable")
    })?;

    let stdout_task = tokio::spawn(read_bounded(stdout, max_output_bytes));
    let stderr_task = tokio::spawn(read_bounded(stderr, max_output_bytes));

    let wait_result = tokio::time::timeout(timeout_duration, child.wait()).await;
    let (exit_code, timed_out) = match wait_result {
        Ok(Ok(status)) => (status.code(), false),
        Ok(Err(err)) => return Err(err.into()),
        Err(_) => {
            child.start_kill().ok();
            let _ = child.wait().await;
            (None, true)
        }
    };

    let stdout = join_capture(stdout_task).await?;
    let stderr = join_capture(stderr_task).await?;

    Ok(RawProcessOutput {
        exit_code,
        timed_out,
        duration_ms: started.elapsed().as_millis() as u64,
        stdout,
        stderr,
    })
}

async fn read_bounded<R>(mut reader: R, max_bytes: usize) -> io::Result<CapturedOutput>
where
    R: AsyncRead + Unpin,
{
    let mut captured = CapturedOutput::default();
    let mut buf = [0_u8; 8192];
    loop {
        let read = reader.read(&mut buf).await?;
        if read == 0 {
            break;
        }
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

    #[tokio::test]
    async fn captures_bounded_output_without_blocking_process() {
        let tmp = tempfile::tempdir().unwrap();
        let output = run_process(
            Path::new("/bin/sh"),
            [OsStr::new("-c"), OsStr::new("printf 'abcdefghijklmnopqrstuvwxyz'")],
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
        let output = run_process(
            Path::new("/bin/sh"),
            [OsStr::new("-c"), OsStr::new("sleep 5")],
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
}
