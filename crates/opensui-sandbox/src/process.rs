use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use crate::backend::ShellCommandInvocation;
use crate::error::SandboxResult;

const POST_KILL_WAIT_TIMEOUT: Duration = Duration::from_millis(500);
const POST_KILL_DRAIN_TIMEOUT: Duration = Duration::from_millis(500);

#[cfg(windows)]
mod windows_job {
    use std::ffi::c_void;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::PathBuf;
    use std::process::Stdio;

    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: u32 = 9;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    #[allow(dead_code)]
    #[repr(C)]
    #[derive(Default)]
    struct JobObjectBasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[allow(dead_code)]
    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[allow(dead_code)]
    #[repr(C)]
    #[derive(Default)]
    struct JobObjectExtendedLimitInformation {
        basic_limit_information: JobObjectBasicLimitInformation,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(lp_job_attributes: *const c_void, lp_name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(
            h_job: *mut c_void,
            job_object_information_class: u32,
            lp_job_object_information: *const c_void,
            cb_job_object_information_length: u32,
        ) -> i32;
        fn AssignProcessToJobObject(h_job: *mut c_void, h_process: *mut c_void) -> i32;
        fn TerminateJobObject(h_job: *mut c_void, exit_code: u32) -> i32;
    }

    /// Windows Job Object guard configured with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`
    /// so every descendant spawned by a child process is terminated on timeout,
    /// cancellation, or handle drop.
    pub struct WindowsJobGuard {
        handle: OwnedHandle,
    }

    impl WindowsJobGuard {
        /// Create a kill-on-close Job Object and assign `child` to it. Returns `Some(guard)`
        /// only when both job setup and `AssignProcessToJobObject` succeed so callers can
        /// never mistake an empty/unassigned job for authoritative tree ownership.
        pub fn attach_child(child: &tokio::process::Child) -> Option<Self> {
            let job = Self::create_kill_on_close()?;
            if job.assign_child(child) {
                Some(job)
            } else {
                None
            }
        }

        fn create_kill_on_close() -> Option<Self> {
            // SAFETY: null security attributes and null name create a private, unnamed Job Object.
            let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if raw.is_null() {
                return None;
            }
            // SAFETY: `CreateJobObjectW` returned a non-null owned kernel handle.
            let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
            let mut info = JobObjectExtendedLimitInformation::default();
            info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let info_len =
                u32::try_from(std::mem::size_of::<JobObjectExtendedLimitInformation>()).ok()?;
            // SAFETY: `handle` is valid and `info` is a properly aligned
            // `JOBOBJECT_EXTENDED_LIMIT_INFORMATION` struct of size `info_len`.
            let configured = unsafe {
                SetInformationJobObject(
                    handle.as_raw_handle(),
                    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                    (&info as *const JobObjectExtendedLimitInformation).cast(),
                    info_len,
                )
            };
            if configured == 0 {
                return None;
            }
            Some(Self { handle })
        }

        fn assign_child(&self, child: &tokio::process::Child) -> bool {
            let Some(raw_process_handle) = child.raw_handle() else {
                return false;
            };
            // SAFETY: `self.handle` is a valid Job Object handle and `child.raw_handle()` is a
            // live borrowed process handle owned by `child` during this call.
            unsafe {
                AssignProcessToJobObject(self.handle.as_raw_handle(), raw_process_handle) != 0
            }
        }

        pub fn terminate(&self, exit_code: u32) -> bool {
            // SAFETY: `self.handle` is a valid Job Object handle.
            unsafe { TerminateJobObject(self.handle.as_raw_handle(), exit_code) != 0 }
        }
    }

    /// Terminate a Windows process tree using `taskkill /PID <pid> /T /F` from
    /// `%SystemRoot%\System32` without flashing a console window.
    pub fn terminate_windows_process_tree(pid: u32) -> bool {
        use std::os::windows::process::CommandExt;

        if pid == 0 {
            return false;
        }
        let taskkill = std::env::var_os("SystemRoot")
            .or_else(|| std::env::var_os("WINDIR"))
            .map(PathBuf::from)
            .map(|root| root.join("System32").join("taskkill.exe"))
            .filter(|candidate| candidate.is_file())
            .unwrap_or_else(|| PathBuf::from("taskkill.exe"));

        std::process::Command::new(taskkill)
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }

    /// Authoritatively terminate a Windows child process tree. Runs `taskkill /PID <pid> /T /F`
    /// first while the direct child may still be alive (catching any descendant spawned before
    /// `AssignProcessToJobObject` completed), then terminates the Job Object (catching every
    /// member including orphans whose intermediate parent already exited).
    pub fn terminate_windows_child_tree(job: Option<&WindowsJobGuard>, pid: Option<u32>) -> bool {
        let tree_killed = pid.is_some_and(terminate_windows_process_tree);
        let job_killed = job.is_some_and(|guard| guard.terminate(1));
        tree_killed || job_killed
    }
}

#[cfg(windows)]
pub use windows_job::{
    terminate_windows_child_tree, terminate_windows_process_tree, WindowsJobGuard,
};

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
    run_process_streaming_inner(
        program,
        args,
        None,
        cwd,
        env,
        timeout_duration,
        max_output_bytes,
        None,
        |_, _| {},
    )
    .await
}

pub(crate) async fn run_process_invocation(
    invocation: &ShellCommandInvocation,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    timeout_duration: Duration,
    max_output_bytes: usize,
) -> SandboxResult<RawProcessOutput> {
    run_process_streaming_inner(
        &invocation.program,
        &invocation.args,
        invocation.raw_windows_arg.as_deref(),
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
    run_process_streaming_inner(
        program,
        args,
        None,
        cwd,
        env,
        timeout_duration,
        max_output_bytes,
        stdin_bytes,
        on_output,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_process_streaming_invocation<F>(
    invocation: &ShellCommandInvocation,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    timeout_duration: Duration,
    max_output_bytes: usize,
    stdin_bytes: Option<Vec<u8>>,
    on_output: F,
) -> SandboxResult<RawProcessOutput>
where
    F: Fn(SandboxStream, &[u8]) + Send + Sync + 'static,
{
    run_process_streaming_inner(
        &invocation.program,
        &invocation.args,
        invocation.raw_windows_arg.as_deref(),
        cwd,
        env,
        timeout_duration,
        max_output_bytes,
        stdin_bytes,
        on_output,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_process_streaming_inner<I, S, F>(
    program: &Path,
    args: I,
    raw_windows_arg: Option<&str>,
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
    let mut std_command = std::process::Command::new(program);
    std_command
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .envs(env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        if let Some(raw_arg) = raw_windows_arg {
            std_command.raw_arg(raw_arg);
        }
    }
    #[cfg(not(windows))]
    let _ = raw_windows_arg;

    let mut command = Command::from(std_command);
    command.kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);

    let mut child = command.spawn()?;
    let child_pid = child.id();
    let deadline = Instant::now() + timeout_duration;
    #[cfg(windows)]
    let windows_job = WindowsJobGuard::attach_child(&child);

    let stdout = child.stdout.take().ok_or_else(|| {
        io::Error::new(io::ErrorKind::BrokenPipe, "child stdout pipe unavailable")
    })?;
    let stderr = child.stderr.take().ok_or_else(|| {
        io::Error::new(io::ErrorKind::BrokenPipe, "child stderr pipe unavailable")
    })?;

    let stdout_captured = Arc::new(Mutex::new(CapturedOutput::default()));
    let stderr_captured = Arc::new(Mutex::new(CapturedOutput::default()));
    let on_output = Arc::new(on_output);
    let mut stdout_task = tokio::spawn(read_bounded_streaming(
        stdout,
        max_output_bytes,
        SandboxStream::Stdout,
        Arc::clone(&stdout_captured),
        Arc::clone(&on_output),
    ));
    let mut stderr_task = tokio::spawn(read_bounded_streaming(
        stderr,
        max_output_bytes,
        SandboxStream::Stderr,
        Arc::clone(&stderr_captured),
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
    let (exit_code, initial_timed_out) = match wait_result {
        Ok(Ok(status)) => (status.code(), false),
        Ok(Err(err)) => return Err(err.into()),
        Err(_) => {
            let needs_direct_kill = !kill_spawned_tree(
                child_pid,
                #[cfg(windows)]
                windows_job.as_ref(),
            );
            if needs_direct_kill {
                child.start_kill().ok();
            }
            let _ = tokio::time::timeout(POST_KILL_WAIT_TIMEOUT, child.wait()).await;
            (None, true)
        }
    };

    let (stdout, stderr, timed_out) = if initial_timed_out {
        let stdout =
            join_capture(stdout_task, stdout_captured, Some(POST_KILL_DRAIN_TIMEOUT)).await?;
        let stderr =
            join_capture(stderr_task, stderr_captured, Some(POST_KILL_DRAIN_TIMEOUT)).await?;
        (stdout, stderr, true)
    } else {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let drain_both = tokio::time::timeout(remaining, async {
            tokio::join!(&mut stdout_task, &mut stderr_task)
        })
        .await;
        match drain_both {
            Ok((out_res, err_res)) => {
                let stdout = finish_capture(Some(out_res), stdout_captured)?;
                let stderr = finish_capture(Some(err_res), stderr_captured)?;
                (stdout, stderr, false)
            }
            Err(_) => {
                // The direct child exited naturally, but a surviving background grandchild
                // held stdout/stderr open past the ExecSpec wall-clock timeout. Terminate
                // the entire process group / Windows Job Object and finish a bounded drain.
                let _ = kill_spawned_tree(
                    child_pid,
                    #[cfg(windows)]
                    windows_job.as_ref(),
                );
                let stdout =
                    join_capture(stdout_task, stdout_captured, Some(POST_KILL_DRAIN_TIMEOUT))
                        .await?;
                let stderr =
                    join_capture(stderr_task, stderr_captured, Some(POST_KILL_DRAIN_TIMEOUT))
                        .await?;
                (stdout, stderr, true)
            }
        }
    };
    let stdin_limit = if timed_out {
        Some(POST_KILL_DRAIN_TIMEOUT)
    } else {
        Some(
            deadline
                .saturating_duration_since(Instant::now())
                .max(POST_KILL_DRAIN_TIMEOUT),
        )
    };
    if let Some(mut task) = stdin_task {
        let stdin_join = match stdin_limit {
            Some(limit) => match tokio::time::timeout(limit, &mut task).await {
                Ok(res) => Some(res),
                Err(_) => {
                    task.abort();
                    None
                }
            },
            None => Some(task.await),
        };
        if let Some(result) = stdin_join {
            match result {
                Ok(Ok(())) => {}
                Ok(Err(err)) if err.kind() == io::ErrorKind::BrokenPipe => {}
                Ok(Err(err)) => return Err(err.into()),
                Err(err) => {
                    return Err(io::Error::other(format!("stdin writer task failed: {err}")).into())
                }
            }
        }
    }

    #[cfg(windows)]
    drop(windows_job);

    Ok(RawProcessOutput {
        exit_code,
        timed_out,
        duration_ms: started.elapsed().as_millis() as u64,
        stdout,
        stderr,
    })
}

fn kill_spawned_tree(
    child_pid: Option<u32>,
    #[cfg(windows)] windows_job: Option<&WindowsJobGuard>,
) -> bool {
    #[cfg(unix)]
    {
        if let Some(pid) = child_pid {
            // The child is spawned as a process-group leader. Kill the complete
            // group so shell grandchildren cannot survive holding stdout/stderr open.
            if pid > 0 && pid <= libc::pid_t::MAX as u32 {
                let result = unsafe { libc::kill(-(pid as libc::pid_t), libc::SIGKILL) };
                return result == 0
                    || std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
            }
        }
        false
    }
    #[cfg(windows)]
    {
        terminate_windows_child_tree(windows_job, child_pid)
    }
    #[cfg(all(not(unix), not(windows)))]
    {
        let _ = child_pid;
        false
    }
}

async fn read_bounded_streaming<R, F>(
    mut reader: R,
    max_bytes: usize,
    stream: SandboxStream,
    captured: Arc<Mutex<CapturedOutput>>,
    on_output: Arc<F>,
) -> io::Result<()>
where
    R: AsyncRead + Unpin,
    F: Fn(SandboxStream, &[u8]) + Send + Sync + 'static,
{
    let mut buf = [0_u8; 8192];
    loop {
        let read = reader.read(&mut buf).await?;
        if read == 0 {
            break;
        }
        on_output(stream, &buf[..read]);
        let mut guard = captured.lock().unwrap_or_else(|err| err.into_inner());
        let remaining = max_bytes.saturating_sub(guard.bytes.len());
        if remaining > 0 {
            let keep = remaining.min(read);
            guard.bytes.extend_from_slice(&buf[..keep]);
        }
        if read > remaining {
            guard.truncated = true;
        }
    }
    Ok(())
}

async fn join_capture(
    mut task: tokio::task::JoinHandle<io::Result<()>>,
    captured: Arc<Mutex<CapturedOutput>>,
    drain_limit: Option<Duration>,
) -> io::Result<CapturedOutput> {
    let join_result = match drain_limit {
        Some(limit) => match tokio::time::timeout(limit, &mut task).await {
            Ok(result) => Some(result),
            Err(_) => {
                task.abort();
                None
            }
        },
        None => Some(task.await),
    };
    finish_capture(join_result, captured)
}

fn finish_capture(
    join_result: Option<Result<io::Result<()>, tokio::task::JoinError>>,
    captured: Arc<Mutex<CapturedOutput>>,
) -> io::Result<CapturedOutput> {
    let take_captured = || {
        let mut guard = captured.lock().unwrap_or_else(|err| err.into_inner());
        std::mem::take(&mut *guard)
    };
    match join_result {
        None => Ok(take_captured()),
        Some(Ok(Ok(()))) => Ok(take_captured()),
        Some(Ok(Err(err))) => Err(err),
        Some(Err(err)) => Err(io::Error::other(format!("capture task failed: {err}"))),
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
        let invocation = host_shell_invocation("echo abcdefghijklmnopqrstuvwxyz").unwrap();
        let output = run_process_invocation(
            &invocation,
            tmp.path(),
            &safe_inherited_env(),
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
        let invocation = host_shell_invocation(long_running_command()).unwrap();
        let output = run_process_invocation(
            &invocation,
            tmp.path(),
            &safe_inherited_env(),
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
        let invocation = host_shell_invocation(script).unwrap();
        let output = run_process_streaming_invocation(
            &invocation,
            tmp.path(),
            &safe_inherited_env(),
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

    #[tokio::test]
    async fn post_kill_capture_drain_is_bounded_and_preserves_partial_bytes() {
        let captured = Arc::new(Mutex::new(CapturedOutput {
            bytes: b"partial-output".to_vec(),
            truncated: false,
        }));
        let hung_task = tokio::spawn(async { std::future::pending::<io::Result<()>>().await });
        let started = Instant::now();
        let drained = join_capture(hung_task, captured, Some(Duration::from_millis(40)))
            .await
            .unwrap();
        assert_eq!(drained.bytes, b"partial-output");
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn background_grandchild_holding_stdout_cannot_exceed_timeout() {
        let tmp = tempfile::tempdir().unwrap();
        let invocation = host_shell_invocation("sleep 30 & echo shell-exited").unwrap();
        let output = run_process_invocation(
            &invocation,
            tmp.path(),
            &safe_inherited_env(),
            Duration::from_millis(250),
            1024,
        )
        .await
        .unwrap();
        assert!(output.timed_out);
        assert!(
            output.duration_ms < 2_000,
            "background grandchild holding stdout exceeded timeout: {}ms",
            output.duration_ms
        );
        assert!(String::from_utf8_lossy(&output.stdout.bytes).contains("shell-exited"));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_timeout_kills_cmd_grandchild_tree() {
        let tmp = tempfile::tempdir().unwrap();
        let invocation =
            host_shell_invocation("cmd /c ping -n 20 127.0.0.1 >NUL & echo done").unwrap();
        let output = run_process_invocation(
            &invocation,
            tmp.path(),
            &safe_inherited_env(),
            Duration::from_millis(100),
            1024,
        )
        .await
        .unwrap();
        assert!(output.timed_out);
        assert!(
            output.duration_ms < 2_000,
            "Windows grandchild tree delayed timeout return to {}ms",
            output.duration_ms
        );
    }
}
