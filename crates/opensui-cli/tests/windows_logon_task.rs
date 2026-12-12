#![cfg(windows)]

use std::path::Path;
use std::process::{Command, Output};
use std::time::Duration;

use windows::core::{Interface, BSTR};
use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::TaskScheduler::{
    IExecAction, ITaskFolder, ITaskService, TaskScheduler, TASK_CREATE,
    TASK_LOGON_INTERACTIVE_TOKEN,
};
use windows::Win32::System::Variant::VARIANT;

fn run(exe: &Path, data: &Path, args: &[&str]) -> Output {
    Command::new(exe)
        .env("OPENSUI_DATA_DIR", data)
        .env_remove("OPENSUI_ALLOWED_HOSTS")
        .env_remove("OPENSUI_RELAY_URL")
        .env("OPENSUI_TAILSCALE", "off")
        .args(args)
        .output()
        .expect("spawn isolated Windows CLI")
}

fn success(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn print_and_dry_run_are_identical_and_never_register_or_initialize() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("private & 水");
    let executable = temp.path().join("opensui.exe");
    std::fs::copy(env!("CARGO_BIN_EXE_opensui"), &executable).unwrap();
    let exe = executable.as_path();
    let print = |flag| success(run(exe, &data, &["service", "install", "--start", flag]));
    let xml = print("--print-unit");
    assert_eq!(print("--dry-run"), xml);
    assert!(xml.contains("<LogonTrigger>"));
    assert!(xml.contains("private &amp; 水"));
    assert!(!data.exists());
    for command in [
        "start",
        "stop",
        "restart",
        "status",
        "logs",
        "uninstall",
        "install",
    ] {
        let output = run(exe, &data, &["service", command, "--system"]);
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("--system"));
    }
    let logs = success(run(exe, &data, &["service", "logs", "--lines", "5"]));
    assert!(logs.contains("TaskScheduler") && logs.contains("History"));
    let invalid = run(
        exe,
        &data,
        &[
            "service",
            "install",
            "--print-unit",
            "--relay-url",
            "wss://relay.example/?token=canary",
        ],
    );
    assert!(!invalid.status.success());
    assert!(!String::from_utf8_lossy(&invalid.stderr).contains("canary"));
    assert!(!data.exists());
}

struct Com;
impl Drop for Com {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

// Cleanup on assertion failure, including failures after registration but before
// CLI verification. Never stop/delete by a name alone, even in this test.
struct TestTask<'a> {
    root: ITaskFolder,
    name: BSTR,
    exe: &'a Path,
    source: String,
}

impl Drop for TestTask<'_> {
    fn drop(&mut self) {
        // SAFETY: this guard is entirely local to the test's COM apartment.
        unsafe {
            let Ok(task) = self.root.GetTask(&self.name) else {
                return;
            };
            let Ok(def) = task.Definition() else { return };
            let mut source = BSTR::new();
            let mut path = BSTR::new();
            let mut count = 0;
            let Ok(actions) = def.Actions() else { return };
            if def
                .RegistrationInfo()
                .and_then(|r| r.Source(&mut source))
                .is_err()
                || source != self.source
                || actions.Count(&mut count).is_err()
                || count != 1
                || actions
                    .get_Item(1)
                    .and_then(|a| a.cast::<IExecAction>())
                    .and_then(|e| e.Path(&mut path))
                    .is_err()
                || Path::new(&path.to_string()) != self.exe
            {
                return;
            }
            let _ = task.Stop(0);
            let _ = self.root.DeleteTask(&self.name, 0);
        }
    }
}

fn field<'a>(xml: &'a str, tag: &str) -> &'a str {
    xml.split_once(&format!("<{tag}>"))
        .unwrap()
        .1
        .split_once(&format!("</{tag}>"))
        .unwrap()
        .0
}

#[tokio::test(flavor = "current_thread")]
async fn real_logon_task_lifecycle_and_foreign_task_refusal() {
    // A developer's ordinary cargo test must never register a logon task.
    let hosted = std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
        && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted");
    if !hosted && std::env::var("OPENSUI_TEST_WINDOWS_LOGON_TASK").as_deref() != Ok("1") {
        eprintln!("Windows logon task mutation test requires hosted Windows CI or explicit opt-in");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let bin = temp.path().join("OpenSUI & 水");
    std::fs::create_dir(&bin).unwrap();
    let exe = bin.join("opensui.exe");
    std::fs::copy(env!("CARGO_BIN_EXE_opensui"), &exe).unwrap();
    let data = temp.path().join("task data & 水");
    let cli = |args: &[&str]| success(run(&exe, &data, args));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let bind = addr.to_string();
    let install = ["service", "install", "--tailscale", "off", "--bind", &bind];
    let xml = cli(&[&install[..], &["--print-unit"]].concat());
    let name = field(&xml, "URI").strip_prefix('\\').unwrap();
    assert!(name.starts_with("OpenSUI Logon "));
    // SAFETY: no COM interface leaves the current-thread runtime. Drop order
    // releases task and scheduler resources before the apartment and TempDir.
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap() };
    let _com = Com;
    let empty = VARIANT::default();
    let root = unsafe {
        let svc: ITaskService =
            CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER).unwrap();
        svc.Connect(&empty, &empty, &empty, &empty).unwrap();
        svc.GetFolder(&BSTR::from("\\")).unwrap()
    };
    let name = BSTR::from(name);
    assert_eq!(
        unsafe { root.GetTask(&name) }.unwrap_err().code(),
        ERROR_FILE_NOT_FOUND.to_hresult()
    );
    let mut task = TestTask {
        root,
        name,
        exe: &exe,
        source: field(&xml, "Source").to_owned(),
    };
    assert!(!data.exists());
    assert!(cli(&["service", "status"]).contains("not installed"));
    assert!(cli(&install).contains("per-user logon task"));
    assert!(cli(&["service", "status"]).contains("stopped"));
    let conflict = run(
        &exe,
        &data,
        &["service", "install", "--bind", "127.0.0.1:1"],
    );
    assert!(!conflict.status.success());
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("different options"));
    drop(listener);
    let health = format!("http://{addr}/health");
    let client = reqwest::Client::builder()
        .no_proxy()
        .pool_max_idle_per_host(0)
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    cli(&["service", "start"]);
    assert!(cli(&["service", "status"]).contains(": running,"));
    assert!(client
        .get(&health)
        .send()
        .await
        .unwrap()
        .status()
        .is_success());
    let token = data.join("daemon.token");
    let initial = std::fs::read(&token).unwrap();
    let sentinel = data.join("keep.txt");
    std::fs::write(&sentinel, "keep").unwrap();
    cli(&["service", "restart"]);
    assert!(client
        .get(&health)
        .send()
        .await
        .unwrap()
        .status()
        .is_success());
    cli(&["service", "stop"]);
    assert!(cli(&["service", "status"]).contains("stopped"));
    assert!(client.get(&health).send().await.is_err());
    cli(&[&install[..], &["--start"]].concat());
    assert!(client
        .get(&health)
        .send()
        .await
        .unwrap()
        .status()
        .is_success());
    cli(&["service", "uninstall"]);
    assert!(cli(&["service", "uninstall"]).contains("not installed"));
    assert!(client.get(&health).send().await.is_err());
    assert!(std::fs::read(&token).unwrap() == initial);
    assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "keep");
    assert!(data.join("state.sqlite").is_file());

    // Same name and action, different ownership marker. Even top-level
    // uninstall must leave the task, test binary and data intact.
    let foreign = format!("test.fixture.{}", uuid::Uuid::new_v4());
    let changed = xml
        .replace(&task.source, &foreign)
        .replace("<Settings>", "<Settings><Enabled>false</Enabled>");
    unsafe {
        task.root
            .RegisterTask(
                &task.name,
                &BSTR::from(changed),
                TASK_CREATE.0,
                &empty,
                &empty,
                TASK_LOGON_INTERACTIVE_TOKEN,
                &empty,
            )
            .unwrap();
    }
    task.source = foreign;
    for args in [
        &install[..],
        &["service", "start"],
        &["service", "uninstall"],
        &["uninstall", "--yes"],
    ] {
        let output = run(&exe, &data, args);
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("foreign or modified"));
        assert!(unsafe { task.root.GetTask(&task.name) }.is_ok());
        assert!(exe.is_file() && sentinel.is_file());
    }
    drop(task);
    assert!(cli(&["service", "status"]).contains("not installed"));
}
